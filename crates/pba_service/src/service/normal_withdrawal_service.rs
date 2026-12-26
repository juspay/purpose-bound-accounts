//! Normal-account withdrawals: money leaves a normal account for a bank
//! account outside PBA. What PB and normal-account withdrawals share is in
//! `service::withdrawal_common`.

use std::sync::Arc;

use uuid::Uuid;

use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::normal_account_repo::NormalAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::withdrawal_common::{
    NewWithdrawal, WithdrawalAccounts, WithdrawalResult, Withdrawals,
};

pub struct NormalWithdrawalService {
    pub normal_account_repo: Arc<NormalAccountRepo>,
    pub ledger_repo: Arc<LedgerRepo>,
    pub transaction_repo: Arc<TransactionRepo>,
}

impl NormalWithdrawalService {
    pub fn new(
        normal_account_repo: Arc<NormalAccountRepo>,
        ledger_repo: Arc<LedgerRepo>,
        transaction_repo: Arc<TransactionRepo>,
    ) -> Self {
        Self {
            normal_account_repo,
            ledger_repo,
            transaction_repo,
        }
    }

    fn withdrawals(&self) -> Withdrawals<'_> {
        Withdrawals {
            ledger: &self.ledger_repo,
            transactions: &self.transaction_repo,
            accounts: WithdrawalAccounts::Normal(&self.normal_account_repo),
        }
    }

    /// Withdraws `request.amount` from the normal account `account_id`
    /// (`Withdrawals::withdraw`).
    pub async fn withdraw(
        &self,
        account_id: Uuid,
        request: NewWithdrawal<'_>,
    ) -> Result<WithdrawalResult, AppError> {
        self.withdrawals().withdraw(account_id, request).await
    }
}
