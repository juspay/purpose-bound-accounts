//! Posting or voiding a withdrawal hold, under a lock on its row.

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use super::{WithdrawalResult, Withdrawals};
use crate::domain::account::Operation;
use crate::domain::transaction::{TransactionRecord, TransactionStatus, TransactionType};
use crate::error::AppError;
use crate::service::hold::{check_row, plan_hold_update, HoldAction, HoldUpdate, RowCheck};

impl Withdrawals<'_> {
    /// Posts or voids the withdrawal `withdrawal_id` of the account
    /// `account_id` under a lock on its row, and writes the state TigerBeetle
    /// reports.
    ///
    /// The row comes first: a withdrawal already in the asked state answers
    /// as it is, and one in the other final state answers
    /// `TransactionNotPending`, whatever the account's status now. Only a
    /// hold still pending reads the account, under the lock on the same
    /// connection, and needs it to allow hold resolution (not closed) before
    /// TigerBeetle is asked. A post of an expired hold is
    /// `TransactionNotPending`. A row that isn't a withdrawal of this account
    /// kind is `TransactionNotFound`.
    pub async fn resolve(
        &self,
        account_id: Uuid,
        withdrawal_id: Uuid,
        action: HoldAction,
    ) -> Result<WithdrawalResult, AppError> {
        let mut tx = self.transactions.pool().begin().await?;
        let row = self
            .transactions
            .get_by_id_for_update(&mut tx, withdrawal_id, account_id)
            .await?;
        if !row.is_withdrawal() || row.account_kind != self.accounts.kind() {
            return Err(AppError::TransactionNotFound(withdrawal_id.to_string()));
        }
        let posted = TransactionType::Withdrawal.posted_status();
        let status = match check_row(row.status, action, posted) {
            RowCheck::AlreadyDone => row.status,
            RowCheck::Conflict => {
                return Err(AppError::TransactionNotPending(withdrawal_id.to_string()));
            }
            RowCheck::Pending => {
                let update = self.resolve_pending(&mut tx, &row, action, posted).await?;
                if update.conflict {
                    tx.commit().await?;
                    return Err(AppError::TransactionNotPending(withdrawal_id.to_string()));
                }
                update.row_status
            }
        };
        tx.commit().await?;
        tracing::info!(
            withdrawal_id = %withdrawal_id,
            account_id = %account_id,
            action = ?action,
            status = status.as_str(),
            "Withdrawal resolved"
        );
        Ok(TransactionRecord { status, ..row }.into())
    }

    /// Posts or voids the pending withdrawal `row` in TigerBeetle and writes
    /// the state it reports in `tx`; `posted` is the status a posted
    /// withdrawal takes. The account, read on `tx`'s connection, must allow
    /// hold resolution (not closed).
    async fn resolve_pending(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        row: &TransactionRecord,
        action: HoldAction,
        posted: TransactionStatus,
    ) -> Result<HoldUpdate, AppError> {
        self.accounts
            .check_status_for_in_tx(tx, row.account_id, Operation::PostOrVoidHold)
            .await?;
        if row.tb_transfer_id == 0 {
            return Err(AppError::DatabaseError(format!(
                "withdrawal {} has no TigerBeetle transfer",
                row.id
            )));
        }
        let resolution = self.ledger.resolve_hold(row.tb_transfer_id, action).await?;
        let update = plan_hold_update(action, resolution, posted);
        self.transactions
            .update_status_in_tx(tx, row.id, update.row_status)
            .await?;
        Ok(update)
    }
}
