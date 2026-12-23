//! Recording a withdrawal: the balance check, then its row, its destination
//! and its TigerBeetle transfer, at once or behind a hold, in one PG
//! transaction; or, when a concurrent request with the same key committed
//! first, replaying it.

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use super::{Debit, NewWithdrawal, WithdrawalResult, Withdrawals};
use crate::domain::transaction::{
    Settlement, TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};
use crate::error::AppError;
use crate::repository::ledger_repo::WITHDRAWAL_SETTLEMENT_TB_ID;
use crate::service::idempotency::committed_row_or_err;

impl Withdrawals<'_> {
    /// Checks the balance and records the withdrawal `request` asks for
    /// (`record`), or replays the one a concurrent request with the same key
    /// committed first.
    ///
    /// Both requests can find the key unused before either commits. Once the
    /// first commits, the later one fails before any money moves: the unique
    /// index on the key makes its insert wait and then refuses it, or the
    /// balance check sees what the first one took. Its transaction is rolled
    /// back by then, so the key is looked up again on the pool, with no
    /// connection or lock held (`committed_row_or_err`), and the row it finds
    /// is replayed: the first withdrawal when the requests match,
    /// `IdempotencyKeyConflict` when they don't. With no row, the error
    /// stands.
    pub(super) async fn record_or_replay(
        &self,
        debit: &Debit,
        request: &NewWithdrawal<'_>,
    ) -> Result<WithdrawalResult, AppError> {
        let kind = self.accounts.kind();
        match (self.record(debit, request).await, request.idempotency_key) {
            (Ok(row), _) => {
                tracing::info!(
                    withdrawal_id = %row.id,
                    account_kind = kind.as_str(),
                    account_id = %debit.account_id,
                    amount = row.amount,
                    status = row.status.as_str(),
                    "Withdrawal recorded"
                );
                Ok(row.into())
            }
            (Err(error), Some(key)) => {
                let existing =
                    committed_row_or_err(self.transactions, kind, debit.account_id, key, error)
                        .await?;
                request.replay(existing, kind, debit.account_id, key)
            }
            (Err(error), None) => Err(error),
        }
    }

    /// Refuses a withdrawal larger than what the account can give now (its
    /// posted balance minus open holds), then records it: its row, its
    /// destination and its TigerBeetle transfer in one PG transaction, then
    /// commits. TigerBeetle stays the final guard on the balance. A hold is
    /// `pending`, with its own id as `correlation_id`; a withdrawal made at
    /// once is `settled`. Either way the row records its transfer's id. Every
    /// query until commit runs on the transaction's connection. A refused
    /// insert rolls the transaction back before returning, so a caller that
    /// replays the key holds no connection; any other error before
    /// TigerBeetle moves the money drops the transaction, which rolls the row
    /// back.
    async fn record(
        &self,
        debit: &Debit,
        request: &NewWithdrawal<'_>,
    ) -> Result<TransactionRecord, AppError> {
        self.check_available(debit, request.amount).await?;
        let timeout = request
            .settlement
            .timeout_seconds(self.default_timeout_seconds);
        let mut tx = self.transactions.pool().begin().await?;
        let row = match self.insert_row(&mut tx, debit, request, timeout).await {
            Ok(row) => row,
            Err(e) => return Err(roll_back(tx, e).await),
        };
        if !request.destination.is_empty() {
            self.transactions
                .set_destination_in_tx(&mut tx, row.id, &request.destination)
                .await?;
        }
        let tb_transfer_id = self.move_money(debit, request.amount, timeout).await?;
        // TigerBeetle has moved the money: a failure from here leaves the
        // transfer with no row.
        if let Err(e) = self.commit_row(tx, row.id, tb_transfer_id).await {
            tracing::error!(
                withdrawal_id = %row.id,
                tb_transfer_id = %tb_transfer_id,
                error = %e,
                "Withdrawal moved money in TigerBeetle, but its row was not committed"
            );
            return Err(e);
        }
        Ok(TransactionRecord {
            tb_transfer_id,
            destination: request.destination.clone(),
            ..row
        })
    }

    /// Refuses a withdrawal of more than the debited account can give now:
    /// its posted balance minus open holds.
    async fn check_available(&self, debit: &Debit, amount: u64) -> Result<(), AppError> {
        let available = self.available(debit).await?;
        if available < amount {
            return Err(AppError::InsufficientFunds {
                requested: amount,
                available,
            });
        }
        Ok(())
    }

    /// What the debited account can give now.
    async fn available(&self, debit: &Debit) -> Result<u64, AppError> {
        Ok(self
            .ledger
            .get_single_balance(debit.tb_account_id)
            .await?
            .available())
    }

    /// The withdrawal's row, in `tx`: `pending` for a hold that times out
    /// after `timeout`, with its own id as `correlation_id`, so the timeout
    /// poller groups it; `settled` otherwise, with no `correlation_id`, as
    /// withdrawals made at once always were.
    async fn insert_row(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        debit: &Debit,
        request: &NewWithdrawal<'_>,
        timeout: Option<u32>,
    ) -> Result<TransactionRecord, AppError> {
        let id = Uuid::now_v7();
        let (status, correlation_id) = match request.settlement {
            Settlement::Immediate => (TransactionType::Withdrawal.posted_status(), None),
            Settlement::Pending { .. } => (TransactionStatus::Pending, Some(id)),
        };
        self.transactions
            .insert_in_tx(
                tx,
                id,
                debit.account_id,
                self.accounts.kind(),
                TransactionType::Withdrawal,
                status,
                request.amount,
                self.accounts.pool(),
                TransactionDirection::Outbound,
                None,
                None,
                request.gateway_ref,
                timeout,
                None,
                None,
                None,
                None,
                0,
                request.idempotency_key,
                correlation_id,
                None,
            )
            .await
    }

    /// Records the withdrawal's TigerBeetle transfer on its row, in `tx`, and
    /// commits.
    async fn commit_row(
        &self,
        mut tx: PgTransaction<'_, Postgres>,
        id: Uuid,
        tb_transfer_id: u128,
    ) -> Result<(), AppError> {
        self.transactions
            .update_tb_transfer_id_in_tx(&mut tx, id, tb_transfer_id)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Moves the money in TigerBeetle, from the debited account to the
    /// withdrawal settlement account: a pending transfer when `timeout` is
    /// set, a posted one otherwise. Returns the transfer's id. An account
    /// that holds less is `InsufficientFunds` with what it can give now.
    async fn move_money(
        &self,
        debit: &Debit,
        amount: u64,
        timeout: Option<u32>,
    ) -> Result<u128, AppError> {
        let (from, code) = (debit.tb_account_id, self.accounts.transfer_code());
        let moved = match timeout {
            Some(timeout) => {
                self.ledger
                    .create_pending_transfer(
                        from,
                        WITHDRAWAL_SETTLEMENT_TB_ID,
                        amount,
                        code,
                        timeout,
                    )
                    .await
            }
            None => {
                self.ledger
                    .create_posted_transfer(from, WITHDRAWAL_SETTLEMENT_TB_ID, amount, code)
                    .await
            }
        };
        match moved {
            Err(AppError::ExceedsBalance) => Err(AppError::InsufficientFunds {
                requested: amount,
                available: self.available(debit).await?,
            }),
            Err(e) => {
                tracing::error!(error = %e, "TigerBeetle refused the withdrawal; rolling back its row");
                Err(e)
            }
            moved => moved,
        }
    }
}

/// Rolls `tx` back and returns `error`. A failed rollback is logged, and
/// dropping `tx` leaves the rollback to the pool.
async fn roll_back(tx: PgTransaction<'_, Postgres>, error: AppError) -> AppError {
    if let Err(e) = tx.rollback().await {
        tracing::warn!(error = %e, "Failed to roll back a refused withdrawal row");
    }
    error
}
