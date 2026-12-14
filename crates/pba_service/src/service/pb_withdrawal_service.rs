//! PB withdrawals: money leaves a PB account's self pool for a bank account
//! outside PBA, at once or behind a hold. Only the self pool can be
//! withdrawn. What PB and normal-account withdrawals share is in
//! `service::withdrawal_common`.

use std::sync::Arc;

use uuid::Uuid;

use crate::domain::account::AccountUse;
use crate::domain::account_kind::AccountKind;
use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::hold::HoldAction;
use crate::service::withdrawal_common::{
    check_available, record_withdrawal, replay, resolve_withdrawal, Debit, NewWithdrawal,
    WithdrawalAccounts, WithdrawalResult,
};

/// TigerBeetle transfer code of PB withdrawals, holds and withdrawals made
/// at once alike.
const WITHDRAWAL_TRANSFER_CODE: u16 = 300;
/// PB withdrawals come from the self pool only.
const POOL: &str = "self";

pub struct PbWithdrawalService {
    pub account_repo: Arc<PbAccountRepo>,
    pub ledger_repo: Arc<LedgerRepo>,
    pub transaction_repo: Arc<TransactionRepo>,
    pub default_timeout_seconds: u32,
}

impl PbWithdrawalService {
    pub fn new(
        account_repo: Arc<PbAccountRepo>,
        ledger_repo: Arc<LedgerRepo>,
        transaction_repo: Arc<TransactionRepo>,
        default_timeout_seconds: u32,
    ) -> Self {
        Self {
            account_repo,
            ledger_repo,
            transaction_repo,
            default_timeout_seconds,
        }
    }

    /// Withdraws `request.amount` from the self pool of `account_id`: at once
    /// (`settled`), or behind a hold (`pending`) when `request.pending`. A
    /// timeout without `pending` or out of range is `Validation`.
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
                .find_by_idempotency_key(AccountKind::Pb, account_id, key)
                .await?
            {
                return replay(
                    &existing,
                    AccountKind::Pb,
                    account_id,
                    Some(POOL),
                    &request,
                    key,
                );
            }
        }

        let account = self.account_repo.get_account(account_id).await?;
        account
            .status
            .check(account_id, AccountUse::MoneyOut)
            .map_err(AppError::PbAccountNotActive)?;
        let debit = Debit {
            account_kind: AccountKind::Pb,
            account_id,
            pool: Some(POOL),
            tb_account_id: account.tb_self_account_id,
            code: WITHDRAWAL_TRANSFER_CODE,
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
            "PB withdrawal recorded"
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

    /// Posts or voids a PB withdrawal hold under a lock on its row
    /// (`resolve_withdrawal`).
    async fn resolve(
        &self,
        account_id: Uuid,
        withdrawal_id: Uuid,
        action: HoldAction,
    ) -> Result<WithdrawalResult, AppError> {
        resolve_withdrawal(
            &self.ledger_repo,
            &self.transaction_repo,
            WithdrawalAccounts::Pb(&self.account_repo),
            account_id,
            withdrawal_id,
            action,
        )
        .await
    }
}
