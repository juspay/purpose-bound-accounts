//! PB withdrawals: money leaves a PB account's self pool for a bank account
//! outside PBA, at once or behind a hold. Only the self pool can be
//! withdrawn. What PB and normal-account withdrawals share is in
//! `service::withdrawal_common`.

use std::sync::Arc;

use uuid::Uuid;

use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::hold::HoldAction;
use crate::service::withdrawal_common::{
    NewWithdrawal, WithdrawalAccounts, WithdrawalResult, Withdrawals,
};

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

    fn withdrawals(&self) -> Withdrawals<'_> {
        Withdrawals {
            ledger: &self.ledger_repo,
            transactions: &self.transaction_repo,
            accounts: WithdrawalAccounts::Pb(&self.account_repo),
            default_timeout_seconds: self.default_timeout_seconds,
        }
    }

    /// Withdraws `request.amount` from the self pool of `account_id`, at once
    /// or behind a hold (`Withdrawals::withdraw`).
    pub async fn withdraw(
        &self,
        account_id: Uuid,
        request: NewWithdrawal<'_>,
    ) -> Result<WithdrawalResult, AppError> {
        self.withdrawals().withdraw(account_id, request).await
    }

    pub async fn post_withdrawal(
        &self,
        account_id: Uuid,
        withdrawal_id: Uuid,
    ) -> Result<WithdrawalResult, AppError> {
        self.withdrawals()
            .resolve(account_id, withdrawal_id, HoldAction::Post)
            .await
    }

    pub async fn void_withdrawal(
        &self,
        account_id: Uuid,
        withdrawal_id: Uuid,
    ) -> Result<WithdrawalResult, AppError> {
        self.withdrawals()
            .resolve(account_id, withdrawal_id, HoldAction::Void)
            .await
    }
}
