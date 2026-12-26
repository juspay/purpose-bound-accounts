//! PB withdrawals: money leaves a PB account's self pool for a bank account
//! outside PBA. Only the self pool can be withdrawn. What PB and
//! normal-account withdrawals share is in `service::withdrawal_common`.

use std::sync::Arc;

use uuid::Uuid;

use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::withdrawal_common::{
    NewWithdrawal, WithdrawalAccounts, WithdrawalResult, Withdrawals,
};

pub struct PbWithdrawalService {
    pub account_repo: Arc<PbAccountRepo>,
    pub ledger_repo: Arc<LedgerRepo>,
    pub transaction_repo: Arc<TransactionRepo>,
}

impl PbWithdrawalService {
    pub fn new(
        account_repo: Arc<PbAccountRepo>,
        ledger_repo: Arc<LedgerRepo>,
        transaction_repo: Arc<TransactionRepo>,
    ) -> Self {
        Self {
            account_repo,
            ledger_repo,
            transaction_repo,
        }
    }

    fn withdrawals(&self) -> Withdrawals<'_> {
        Withdrawals {
            ledger: &self.ledger_repo,
            transactions: &self.transaction_repo,
            accounts: WithdrawalAccounts::Pb(&self.account_repo),
        }
    }

    /// Withdraws `request.amount` from the self pool of `account_id`
    /// (`Withdrawals::withdraw`).
    pub async fn withdraw(
        &self,
        account_id: Uuid,
        request: NewWithdrawal<'_>,
    ) -> Result<WithdrawalResult, AppError> {
        self.withdrawals().withdraw(account_id, request).await
    }
}
