//! Recording a transfer to a normal account: both legs, the category and
//! the TigerBeetle transfer, at once or behind a hold, in one PG
//! transaction; or, when a concurrent request with the same key committed
//! first, replaying it.

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use super::{PbTransferService, Route};
use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{
    TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};
use crate::domain::transfer::TransferLegs;
use crate::error::AppError;
use crate::repository::ledger_repo::PB_TO_NORMAL_TRANSFER_CODE;
use crate::service::money_out::{available, roll_back};
use crate::service::pb_transfer::{replay, NewPbTransfer, PbTransferResult};

/// What both legs of a new transfer share.
struct NewLegs<'a> {
    ids: TransferLegs,
    route: Route,
    request: &'a NewPbTransfer<'a>,
    status: TransactionStatus,
    timeout: Option<u32>,
}

impl PbTransferService {
    /// Records the transfer (`record`), or replays the one a concurrent
    /// request with the same key committed first.
    ///
    /// Both requests can find the key unused before either commits. The
    /// unique index on the key then makes the later insert wait for the
    /// first request and refuse its row once that request commits, before
    /// any money moves. That request's transaction is rolled back by then,
    /// so the key's row is read on the pool, with no connection or lock
    /// held, and replayed.
    pub(super) async fn record_or_replay(
        &self,
        route: Route,
        request: &NewPbTransfer<'_>,
        timeout: Option<u32>,
    ) -> Result<PbTransferResult, AppError> {
        match self.record(route, request, timeout).await {
            Ok(legs) => {
                let result = PbTransferResult::from_legs(&legs)?;
                tracing::info!(
                    transfer_id = %result.transfer_id,
                    pb_account_id = %route.pb_account_id,
                    normal_account_id = %route.normal_account_id,
                    pool = route.pool.as_str(),
                    amount = result.amount,
                    status = result.status.as_str(),
                    "Transfer to a normal account recorded"
                );
                Ok(result)
            }
            Err(AppError::IdempotencyKeyConflict(message)) => match request.idempotency_key {
                Some(key) => {
                    self.replay_committed(route.pb_account_id, request, key)
                        .await
                }
                None => Err(AppError::IdempotencyKeyConflict(message)),
            },
            Err(e) => Err(e),
        }
    }

    /// Replays `request` against the transfer a concurrent request committed
    /// with `key`. A key the unique index refused but no row has is a
    /// `DatabaseError`.
    async fn replay_committed(
        &self,
        pb_account_id: Uuid,
        request: &NewPbTransfer<'_>,
        key: &str,
    ) -> Result<PbTransferResult, AppError> {
        let existing = self
            .transaction_repo
            .find_by_idempotency_key(AccountKind::Pb, pb_account_id, key)
            .await?
            .ok_or_else(|| {
                AppError::DatabaseError(format!(
                    "idempotency key '{key}' was refused as used, but no row has it"
                ))
            })?;
        tracing::info!(
            transfer_id = %existing.id,
            pb_account_id = %pb_account_id,
            "A concurrent request committed the transfer's key first; replaying it"
        );
        let legs = self.legs_of(&existing).await?;
        replay(&existing, &legs, pb_account_id, request, key)
    }

    /// Records the transfer: both legs, the category and the TigerBeetle
    /// transfer, in one PG transaction, then commits. With `timeout` it is a
    /// hold (both rows `pending`, with the timeout); otherwise it is made at
    /// once (`posted`). Either way both rows record the transfer's id. Every
    /// query until commit runs on the transaction's connection. A refused
    /// insert rolls the transaction back before returning, so a caller that
    /// replays the key holds no connection; any other error before
    /// TigerBeetle moves the money drops the transaction, which rolls the
    /// rows back. Returns the legs, PB side first.
    async fn record(
        &self,
        route: Route,
        request: &NewPbTransfer<'_>,
        timeout: Option<u32>,
    ) -> Result<Vec<TransactionRecord>, AppError> {
        let legs = NewLegs {
            ids: TransferLegs::new(),
            route,
            request,
            status: if timeout.is_some() {
                TransactionStatus::Pending
            } else {
                TransactionStatus::Posted
            },
            timeout,
        };
        let mut tx = self.transaction_repo.pool().begin().await?;
        let rows = match self.insert_legs(&mut tx, &legs).await {
            Ok(rows) => rows,
            Err(e) => return Err(roll_back(tx, e).await),
        };
        let tb_transfer_id = self.move_money(&route, request.amount, timeout).await?;
        // TigerBeetle has moved the money: a failure from here leaves the
        // transfer with no rows.
        if let Err(e) = self.commit_legs(tx, &rows, tb_transfer_id).await {
            tracing::error!(
                transfer_id = %legs.ids.source_txn_id,
                tb_transfer_id = %tb_transfer_id,
                error = %e,
                "Transfer to a normal account moved money in TigerBeetle, but its rows were not committed"
            );
            return Err(e);
        }
        Ok(rows
            .into_iter()
            .map(|row| TransactionRecord {
                category: request.category.map(str::to_string),
                tb_transfer_id,
                ..row
            })
            .collect())
    }

    /// Inserts both legs in `tx`, PB side first, and records the category
    /// on both.
    async fn insert_legs(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        legs: &NewLegs<'_>,
    ) -> Result<Vec<TransactionRecord>, AppError> {
        let rows = vec![
            self.insert_leg(tx, legs, AccountKind::Pb).await?,
            self.insert_leg(tx, legs, AccountKind::Normal).await?,
        ];
        if let Some(category) = legs.request.category {
            for row in &rows {
                self.transaction_repo
                    .set_category_in_tx(tx, row.id, category)
                    .await?;
            }
        }
        Ok(rows)
    }

    /// Inserts one leg in `tx`: the PB side (`outbound`, the pool and the
    /// idempotency key; its id is the transfer's id) or the normal side
    /// (`inbound`).
    async fn insert_leg(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        legs: &NewLegs<'_>,
        side: AccountKind,
    ) -> Result<TransactionRecord, AppError> {
        let (id, account_id, pool, direction, key) = match side {
            AccountKind::Pb => (
                legs.ids.source_txn_id,
                legs.route.pb_account_id,
                Some(legs.route.pool.as_str()),
                TransactionDirection::Outbound,
                legs.request.idempotency_key,
            ),
            AccountKind::Normal => (
                legs.ids.destination_txn_id,
                legs.route.normal_account_id,
                None,
                TransactionDirection::Inbound,
                None,
            ),
        };
        self.transaction_repo
            .insert_in_tx(
                tx,
                id,
                account_id,
                side,
                TransactionType::Transfer,
                legs.status,
                legs.request.amount,
                pool,
                direction,
                None,
                None,
                legs.request.gateway_ref,
                legs.timeout,
                None,
                None,
                legs.request.description,
                None,
                0,
                key,
                Some(legs.ids.correlation_id),
                None,
            )
            .await
    }

    /// Records the TigerBeetle transfer on both legs, in `tx`, and commits.
    async fn commit_legs(
        &self,
        mut tx: PgTransaction<'_, Postgres>,
        rows: &[TransactionRecord],
        tb_transfer_id: u128,
    ) -> Result<(), AppError> {
        for row in rows {
            self.transaction_repo
                .update_tb_transfer_id_in_tx(&mut tx, row.id, tb_transfer_id)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Moves the money in TigerBeetle, from the pool to the normal account,
    /// code 420: a pending transfer when `timeout` is set, a posted one
    /// otherwise. Returns the transfer's id. A pool that holds less is
    /// `InsufficientFunds` with what it can give now. A refusal the caller
    /// is told about (a 4xx, such as a closed account) is logged at `warn`,
    /// a failure of TigerBeetle at `error`.
    async fn move_money(
        &self,
        route: &Route,
        amount: u64,
        timeout: Option<u32>,
    ) -> Result<u128, AppError> {
        let (debit, credit, code) = (
            route.debit_tb_id,
            route.credit_tb_id,
            PB_TO_NORMAL_TRANSFER_CODE,
        );
        let moved = match timeout {
            Some(seconds) => {
                self.ledger_repo
                    .create_pending_transfer(debit, credit, amount, code, seconds)
                    .await
            }
            None => {
                self.ledger_repo
                    .create_posted_transfer(debit, credit, amount, code)
                    .await
            }
        };
        match moved {
            Err(AppError::ExceedsBalance) => Err(AppError::InsufficientFunds {
                requested: amount,
                available: available(&self.ledger_repo, route.debit_tb_id).await?,
            }),
            Err(e) if e.is_server_error() => {
                tracing::error!(error = %e, "TigerBeetle failed the transfer to a normal account; rolling back its rows");
                Err(e)
            }
            Err(e) => {
                tracing::warn!(error = %e, "TigerBeetle refused the transfer to a normal account; rolling back its rows");
                Err(e)
            }
            moved => moved,
        }
    }
}
