//! Posting or voiding a withdrawal hold, under a lock on its row.

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use super::WithdrawalResult;
use crate::domain::account::AccountUse;
use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{TransactionRecord, TransactionType};
use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::normal_account_repo::NormalAccountRepo;
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::hold::{
    check_row, plan_hold_update, resolve_hold, HoldAction, HoldUpdate, RowCheck,
};

/// The accounts of the kind a withdrawal comes from, read to check the
/// account's status while its withdrawal's row is locked.
#[derive(Clone, Copy)]
pub enum WithdrawalAccounts<'a> {
    Pb(&'a PbAccountRepo),
    Normal(&'a NormalAccountRepo),
}

impl WithdrawalAccounts<'_> {
    fn kind(self) -> AccountKind {
        match self {
            Self::Pb(_) => AccountKind::Pb,
            Self::Normal(_) => AccountKind::Normal,
        }
    }

    /// Reads the account on `tx`'s connection (no second pool connection
    /// while a row lock is held) and checks that it allows `account_use`.
    async fn check_in_tx(
        self,
        tx: &mut PgTransaction<'_, Postgres>,
        account_id: Uuid,
        account_use: AccountUse,
    ) -> Result<(), AppError> {
        match self {
            Self::Pb(repo) => repo
                .get_account_in_tx(tx, account_id)
                .await?
                .status
                .check(account_id, account_use)
                .map_err(AppError::PbAccountNotActive),
            Self::Normal(repo) => repo
                .get_account_in_tx(tx, account_id)
                .await?
                .status
                .check(account_id, account_use)
                .map_err(AppError::NormalAccountNotActive),
        }
    }
}

/// Posts or voids the withdrawal `withdrawal_id` of the account `account_id`
/// under a lock on its row, and writes the state TigerBeetle reports.
///
/// The row comes first: a withdrawal already in the asked state answers as
/// it is, and one in the other final state answers `TransactionNotPending`,
/// whatever the account's status now. Only a hold still pending reads the
/// account, under the lock on the same connection, and needs it to allow
/// hold resolution (not closed) before TigerBeetle is asked. A post of an
/// expired hold is `TransactionNotPending`. A row that isn't a withdrawal of
/// this account kind is `TransactionNotFound`.
pub async fn resolve_withdrawal(
    ledger: &LedgerRepo,
    transactions: &TransactionRepo,
    accounts: WithdrawalAccounts<'_>,
    account_id: Uuid,
    withdrawal_id: Uuid,
    action: HoldAction,
) -> Result<WithdrawalResult, AppError> {
    let mut tx = transactions.pool().begin().await?;
    let row = transactions
        .get_by_id_for_update(&mut tx, withdrawal_id, account_id)
        .await?;
    if !row.is_withdrawal() || row.account_kind != accounts.kind() {
        return Err(AppError::TransactionNotFound(withdrawal_id.to_string()));
    }
    let posted = TransactionType::Withdrawal.posted_status();
    let status = match check_row(row.status, action, posted) {
        RowCheck::AlreadyDone => row.status,
        RowCheck::Conflict => {
            return Err(AppError::TransactionNotPending(withdrawal_id.to_string()));
        }
        RowCheck::Pending => {
            let update =
                resolve_pending(ledger, transactions, &mut tx, accounts, &row, action).await?;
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
    Ok(WithdrawalResult::from_row(&TransactionRecord {
        status,
        ..row
    }))
}

/// Posts or voids the pending withdrawal `row` in TigerBeetle and writes the
/// state it reports in `tx`. The account, read on `tx`'s connection, must
/// allow hold resolution (not closed).
async fn resolve_pending(
    ledger: &LedgerRepo,
    transactions: &TransactionRepo,
    tx: &mut PgTransaction<'_, Postgres>,
    accounts: WithdrawalAccounts<'_>,
    row: &TransactionRecord,
    action: HoldAction,
) -> Result<HoldUpdate, AppError> {
    accounts
        .check_in_tx(tx, row.account_id, AccountUse::HoldResolution)
        .await?;
    if row.tb_transfer_id == 0 {
        return Err(AppError::DatabaseError(format!(
            "withdrawal {} has no TigerBeetle transfer",
            row.id
        )));
    }
    let posted = TransactionType::Withdrawal.posted_status();
    let resolution = resolve_hold(ledger, row.tb_transfer_id, action).await?;
    let update = plan_hold_update(action, resolution, posted);
    transactions
        .update_status_in_tx(tx, row.id, update.row_status)
        .await?;
    Ok(update)
}
