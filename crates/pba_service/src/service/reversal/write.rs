//! Steps 8 and 9 of a reversal, in the transaction that holds the original's
//! row lock: insert the two rows, move the money in TigerBeetle, commit.

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use super::{Accounts, Request};
use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{TransactionDirection, TransactionStatus, TransactionType};
use crate::domain::transfer::TransferLegs;
use crate::error::AppError;
use crate::repository::ledger_repo::INTERNAL_TRANSFER_REVERSAL_CODE;
use crate::service::transfer_service::TransferService;

impl TransferService {
    /// Writes the reversal and commits `tx`; returns the reversal's
    /// correlation id. A short PB others pool is `InsufficientFunds`, and
    /// nothing is written.
    pub(super) async fn write_reversal(
        &self,
        mut tx: PgTransaction<'_, Postgres>,
        request: &Request<'_>,
        accounts: &Accounts,
    ) -> Result<Uuid, AppError> {
        // Step 8: the two rows, under a fresh correlation id.
        let legs = TransferLegs::new();
        let row_status = if request.pending {
            TransactionStatus::Pending
        } else {
            TransactionStatus::Posted
        };
        self.insert_pb_leg(&mut tx, request, &legs, accounts.destination.id, row_status)
            .await?;
        self.insert_normal_leg(&mut tx, request, &legs, row_status)
            .await?;

        // Step 9: the TB transfer (code 410), then commit.
        match self.move_reversal_money(request, accounts).await {
            Ok(Some(tb_transfer_id)) if tb_transfer_id != 0 => {
                set_tb_transfer_id(&mut tx, legs.correlation_id, tb_transfer_id).await?;
            }
            Ok(_) => {}
            Err(AppError::ExceedsBalance) => {
                // Roll back PG, fetch fresh balance, surface InsufficientFunds.
                drop(tx);
                return Err(self.insufficient_others_pool(request, accounts).await);
            }
            Err(e) => return Err(e),
        }
        tx.commit().await?;
        Ok(legs.correlation_id)
    }

    /// The PB-side debit row. It carries no key and no link.
    async fn insert_pb_leg(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        request: &Request<'_>,
        legs: &TransferLegs,
        destination_pb_id: Uuid,
        row_status: TransactionStatus,
    ) -> Result<(), AppError> {
        self.transaction_repo
            .insert_in_tx(
                tx,
                legs.source_txn_id,
                destination_pb_id,
                AccountKind::Pb,
                TransactionType::Transfer,
                row_status,
                request.amount,
                Some("others"),
                TransactionDirection::Outbound,
                None,
                None,
                request.gateway_ref,
                self.reversal_timeout(request),
                None,
                None,
                request.description,
                Some("trust"),
                0,    // tb_transfer_id (filled in after the TB call when pending)
                None, // no idempotency key on the pb-side row
                Some(legs.correlation_id),
                None, // reverses_transaction_id NULL on pb-side
            )
            .await?;
        Ok(())
    }

    /// The normal-side credit row. It carries the idempotency key (as
    /// transfers do) and the link back to the original.
    async fn insert_normal_leg(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        request: &Request<'_>,
        legs: &TransferLegs,
        row_status: TransactionStatus,
    ) -> Result<(), AppError> {
        self.transaction_repo
            .insert_in_tx(
                tx,
                legs.destination_txn_id,
                request.source_normal_id,
                AccountKind::Normal,
                TransactionType::Transfer,
                row_status,
                request.amount,
                None,
                TransactionDirection::Inbound,
                None,
                None,
                request.gateway_ref,
                self.reversal_timeout(request),
                None,
                None,
                request.description,
                Some("trust"),
                0,
                request.idempotency_key,
                Some(legs.correlation_id),
                Some(request.original_transfer_id),
            )
            .await?;
        Ok(())
    }

    /// The TB transfer from the PB others pool to the normal account: pending
    /// (returns its id) or posted (returns `None`).
    async fn move_reversal_money(
        &self,
        request: &Request<'_>,
        accounts: &Accounts,
    ) -> Result<Option<u128>, AppError> {
        let debit = accounts.destination.tb_others_account_id;
        let credit = accounts.source.tb_account_id;
        match self.reversal_timeout(request) {
            Some(timeout) => self
                .ledger_repo
                .create_pending_transfer(
                    debit,
                    credit,
                    request.amount,
                    INTERNAL_TRANSFER_REVERSAL_CODE,
                    timeout,
                )
                .await
                .map(Some),
            None => self
                .ledger_repo
                .create_internal_transfer_reversal(debit, credit, request.amount)
                .await
                .map(|_| None),
        }
    }

    /// A pending reversal's timeout: the request's, or the default. `None`
    /// for a reversal posted at once.
    fn reversal_timeout(&self, request: &Request<'_>) -> Option<u32> {
        request.pending.then(|| {
            request
                .timeout_seconds
                .unwrap_or(self.default_timeout_seconds)
        })
    }

    /// `InsufficientFunds` with what the PB others pool has now.
    async fn insufficient_others_pool(
        &self,
        request: &Request<'_>,
        accounts: &Accounts,
    ) -> AppError {
        let balance = self
            .ledger_repo
            .get_single_balance(accounts.destination.tb_others_account_id)
            .await
            .unwrap_or_default();
        AppError::InsufficientFunds {
            requested: request.amount,
            available: balance.available(),
        }
    }
}

/// Records a pending reversal's TB transfer id on both of its rows.
async fn set_tb_transfer_id(
    tx: &mut PgTransaction<'_, Postgres>,
    correlation_id: Uuid,
    tb_transfer_id: u128,
) -> Result<(), AppError> {
    sqlx::query(
        r#"UPDATE transactions
           SET tb_transfer_id = $1::numeric, updated_at = now()
           WHERE correlation_id = $2"#,
    )
    .bind(tb_transfer_id.to_string())
    .bind(correlation_id)
    .execute(tx.as_mut())
    .await
    .map_err(|e| AppError::DatabaseError(e.to_string()))?;
    Ok(())
}
