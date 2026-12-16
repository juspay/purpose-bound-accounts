//! Posting or voiding a transfer to a normal account, under a lock on both
//! legs.

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use super::PbTransferService;
use crate::domain::transaction::{TransactionRecord, TransactionType};
use crate::error::AppError;
use crate::service::hold::{
    check_row, legs_allow_hold_resolution, plan_hold_update, resolve_hold, HoldAction, HoldUpdate,
    RowCheck,
};
use crate::service::pb_transfer::{pb_leg_of, PbTransferResult};

impl PbTransferService {
    /// Posts or voids the transfer `transfer_id` of `pb_account_id` under a
    /// lock on both legs, and writes the state TigerBeetle reports to both.
    ///
    /// The row comes first: a transfer already in the asked state answers as
    /// it is, and one in the other final state answers
    /// `TransactionNotPending`, whatever the accounts' status now. Only a
    /// hold still pending reads the accounts, under the lock on the same
    /// connection, and needs both to allow hold resolution (not closed)
    /// before TigerBeetle is asked. Any row that isn't the PB side of a
    /// transfer to a normal account is `TransactionNotFound`.
    pub(super) async fn resolve(
        &self,
        pb_account_id: Uuid,
        transfer_id: Uuid,
        action: HoldAction,
    ) -> Result<PbTransferResult, AppError> {
        // Read before the lock, for the correlation id alone, which never
        // changes once written.
        let row = self
            .transaction_repo
            .get_by_id(transfer_id, pb_account_id)
            .await?;
        let not_found = || AppError::TransactionNotFound(transfer_id.to_string());
        let correlation_id = row.correlation_id.ok_or_else(not_found)?;
        let mut tx = self.transaction_repo.pool().begin().await?;
        let legs = self
            .transaction_repo
            .find_by_correlation_id_for_update(&mut tx, correlation_id)
            .await?;
        let pb_leg = pb_leg_of(&legs, transfer_id).ok_or_else(not_found)?;
        let posted = TransactionType::Transfer.posted_status();
        let status = match check_row(pb_leg.status, action, posted) {
            RowCheck::AlreadyDone => pb_leg.status,
            RowCheck::Conflict => {
                return Err(AppError::TransactionNotPending(transfer_id.to_string()))
            }
            RowCheck::Pending => {
                let update = self.resolve_pending(&mut tx, &legs, pb_leg, action).await?;
                if update.conflict {
                    tx.commit().await?;
                    return Err(AppError::TransactionNotPending(transfer_id.to_string()));
                }
                update.row_status
            }
        };
        tx.commit().await?;
        tracing::info!(
            transfer_id = %transfer_id,
            pb_account_id = %pb_account_id,
            action = ?action,
            status = status.as_str(),
            "Transfer to a normal account resolved"
        );
        let resolved: Vec<TransactionRecord> = legs
            .into_iter()
            .map(|leg| TransactionRecord { status, ..leg })
            .collect();
        PbTransferResult::from_legs(&resolved)
    }

    /// Posts or voids the pending transfer in TigerBeetle and writes the
    /// state it reports to both legs, in `tx`. Both accounts, read on `tx`'s
    /// connection, must allow hold resolution (not closed).
    async fn resolve_pending(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        legs: &[TransactionRecord],
        pb_leg: &TransactionRecord,
        action: HoldAction,
    ) -> Result<HoldUpdate, AppError> {
        legs_allow_hold_resolution(tx, &self.pb_account_repo, &self.normal_account_repo, legs)
            .await?;
        if pb_leg.tb_transfer_id == 0 {
            return Err(AppError::DatabaseError(format!(
                "transfer {} has no TigerBeetle transfer",
                pb_leg.id
            )));
        }
        let posted = TransactionType::Transfer.posted_status();
        let resolution = resolve_hold(&self.ledger_repo, pb_leg.tb_transfer_id, action).await?;
        let update = plan_hold_update(action, resolution, posted);
        for leg in legs {
            self.transaction_repo
                .update_status_in_tx(tx, leg.id, update.row_status)
                .await?;
        }
        Ok(update)
    }
}
