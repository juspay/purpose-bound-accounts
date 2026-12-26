//! Steps 8 and 9 of a reversal, in the transaction that holds the original's
//! row lock: insert the two rows, move the money in TigerBeetle, commit.

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use super::{Accounts, ReversalRequest};
use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{TransactionDirection, TransactionType};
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
        request: &ReversalRequest<'_>,
        accounts: &Accounts,
    ) -> Result<Uuid, AppError> {
        // Step 8: the two rows, under a fresh correlation id. A pending
        // reversal's timeout is worked out once, for both rows and the TB
        // transfer.
        let legs = TransferLegs::new();
        let timeout = request
            .settlement
            .timeout_seconds(self.default_timeout_seconds);
        self.insert_pb_leg(&mut tx, request, &legs, accounts.destination.id, timeout)
            .await?;
        self.insert_normal_leg(&mut tx, request, &legs, timeout)
            .await?;

        // Step 9: the TB transfer (code 410), then commit.
        let pending_transfer_id = match self
            .move_reversal_money(request.amount, timeout, accounts)
            .await
        {
            Err(AppError::ExceedsBalance) => {
                // Roll back PG, fetch fresh balance, surface InsufficientFunds.
                drop(tx);
                return Err(self.insufficient_others_pool(request, accounts).await);
            }
            moved => moved?,
        };
        if let Some(tb_transfer_id) = pending_transfer_id {
            self.transaction_repo
                .update_tb_transfer_id_by_correlation_in_tx(
                    &mut tx,
                    legs.correlation_id,
                    tb_transfer_id,
                )
                .await?;
        }
        tx.commit().await?;
        Ok(legs.correlation_id)
    }

    /// The PB-side debit row. It carries no key and no link.
    async fn insert_pb_leg(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        request: &ReversalRequest<'_>,
        legs: &TransferLegs,
        destination_pb_id: Uuid,
        timeout: Option<u32>,
    ) -> Result<(), AppError> {
        self.transaction_repo
            .insert_in_tx(
                tx,
                legs.source_txn_id,
                destination_pb_id,
                AccountKind::Pb,
                TransactionType::Transfer,
                request.settlement.row_status(),
                request.amount,
                Some("others"),
                TransactionDirection::Outbound,
                None,
                None,
                request.gateway_ref,
                timeout,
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
        request: &ReversalRequest<'_>,
        legs: &TransferLegs,
        timeout: Option<u32>,
    ) -> Result<(), AppError> {
        self.transaction_repo
            .insert_in_tx(
                tx,
                legs.destination_txn_id,
                request.source_normal_id,
                AccountKind::Normal,
                TransactionType::Transfer,
                request.settlement.row_status(),
                request.amount,
                None,
                TransactionDirection::Inbound,
                None,
                None,
                request.gateway_ref,
                timeout,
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
    /// for `timeout` seconds (returns its id), or posted at once when there
    /// is no timeout (returns `None`).
    async fn move_reversal_money(
        &self,
        amount: u64,
        timeout: Option<u32>,
        accounts: &Accounts,
    ) -> Result<Option<u128>, AppError> {
        let debit = accounts.destination.tb_others_account_id;
        let credit = accounts.source.tb_account_id;
        match timeout {
            Some(timeout) => self
                .ledger_repo
                .create_pending_transfer(
                    debit,
                    credit,
                    amount,
                    INTERNAL_TRANSFER_REVERSAL_CODE,
                    timeout,
                )
                .await
                .map(Some),
            None => self
                .ledger_repo
                .create_internal_transfer_reversal(debit, credit, amount)
                .await
                .map(|()| None),
        }
    }

    /// `InsufficientFunds` with what the PB others pool has now.
    async fn insufficient_others_pool(
        &self,
        request: &ReversalRequest<'_>,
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
