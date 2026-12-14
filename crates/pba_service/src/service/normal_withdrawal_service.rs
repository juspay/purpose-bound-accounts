//! Normal-account withdrawals: money leaves a normal account for a bank
//! account outside PBA, at once or behind a hold. What PB and normal-account
//! withdrawals share is in `service::withdrawal_common`.

use std::sync::Arc;

use uuid::Uuid;

use crate::domain::account::AccountUse;
use crate::domain::account_kind::AccountKind;
use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::normal_account_repo::NormalAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::hold::HoldAction;
use crate::service::withdrawal_common::{
    check_available, record_withdrawal, replay, resolve_withdrawal, Debit, NewWithdrawal,
    WithdrawalAccounts, WithdrawalResult,
};

/// TigerBeetle transfer code of normal-account withdrawals, holds and
/// withdrawals made at once alike.
const NORMAL_WITHDRAWAL_TRANSFER_CODE: u16 = 310;

pub struct NormalWithdrawalService {
    pub normal_account_repo: Arc<NormalAccountRepo>,
    pub ledger_repo: Arc<LedgerRepo>,
    pub transaction_repo: Arc<TransactionRepo>,
    pub default_timeout_seconds: u32,
}

impl NormalWithdrawalService {
    pub fn new(
        normal_account_repo: Arc<NormalAccountRepo>,
        ledger_repo: Arc<LedgerRepo>,
        transaction_repo: Arc<TransactionRepo>,
        default_timeout_seconds: u32,
    ) -> Self {
        Self {
            normal_account_repo,
            ledger_repo,
            transaction_repo,
            default_timeout_seconds,
        }
    }

    /// Withdraws `request.amount` from the normal account `account_id`: at
    /// once (`settled`), or behind a hold (`pending`) when `request.pending`.
    /// A timeout without `pending` or out of range is `Validation`.
    pub async fn withdraw(
        &self,
        account_id: Uuid,
        request: NewWithdrawal<'_>,
    ) -> Result<WithdrawalResult, AppError> {
        let timeout = request.hold_timeout(self.default_timeout_seconds)?;

        // A key already used replays, whatever the account's status now.
        if let Some(key) = request.idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key(AccountKind::Normal, account_id, key)
                .await?
            {
                return replay(
                    &existing,
                    AccountKind::Normal,
                    account_id,
                    None,
                    &request,
                    key,
                );
            }
        }

        let account = self.normal_account_repo.get_account(account_id).await?;
        account
            .status
            .check(account_id, AccountUse::MoneyOut)
            .map_err(AppError::NormalAccountNotActive)?;
        let debit = Debit {
            account_kind: AccountKind::Normal,
            account_id,
            pool: None,
            tb_account_id: account.tb_account_id,
            code: NORMAL_WITHDRAWAL_TRANSFER_CODE,
        };
        check_available(&self.ledger_repo, &debit, request.amount).await?;
        let row = record_withdrawal(
            &self.ledger_repo,
            &self.transaction_repo,
            &debit,
            &request,
            timeout,
        )
        .await?;
        tracing::info!(
            withdrawal_id = %row.id,
            account_id = %account_id,
            amount = row.amount,
            status = row.status.as_str(),
            "Normal-account withdrawal recorded"
        );
        Ok(WithdrawalResult::from_row(&row))
    }

    pub async fn post_withdrawal(
        &self,
        account_id: Uuid,
        withdrawal_id: Uuid,
    ) -> Result<WithdrawalResult, AppError> {
        self.resolve(account_id, withdrawal_id, HoldAction::Post)
            .await
    }

    pub async fn void_withdrawal(
        &self,
        account_id: Uuid,
        withdrawal_id: Uuid,
    ) -> Result<WithdrawalResult, AppError> {
        self.resolve(account_id, withdrawal_id, HoldAction::Void)
            .await
    }

    /// Posts or voids a normal-account withdrawal hold under a lock on its
    /// row (`resolve_withdrawal`).
    async fn resolve(
        &self,
        account_id: Uuid,
        withdrawal_id: Uuid,
        action: HoldAction,
    ) -> Result<WithdrawalResult, AppError> {
        resolve_withdrawal(
            &self.ledger_repo,
            &self.transaction_repo,
            WithdrawalAccounts::Normal(&self.normal_account_repo),
            account_id,
            withdrawal_id,
            action,
        )
        .await
    }
}
