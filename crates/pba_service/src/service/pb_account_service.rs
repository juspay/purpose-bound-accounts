use sqlx::{Postgres, Transaction};
use std::sync::Arc;
use uuid::Uuid;

use crate::domain::account::{tb_others_id, tb_self_id, AccountStatus, PurposeBoundAccount};
use crate::domain::banking::{AccountNumber, Ifsc};
use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::service::account_close::{
    begin_status_change, run_to_completion, Locked, StatusAccount, StatusStore,
};

pub struct PbAccountService {
    pub account_repo: Arc<PbAccountRepo>,
    pub ledger_repo: Arc<LedgerRepo>,
}

impl PbAccountService {
    pub fn new(account_repo: Arc<PbAccountRepo>, ledger_repo: Arc<LedgerRepo>) -> Self {
        Self {
            account_repo,
            ledger_repo,
        }
    }

    pub async fn create_account(
        &self,
        holder_id: &str,
        purpose_code: &str,
        origin_ifsc: Option<&Ifsc>,
        origin_account_number: Option<&AccountNumber>,
    ) -> Result<PurposeBoundAccount, AppError> {
        // Validate purpose code exists
        self.account_repo.get_purpose_type(purpose_code).await?;

        let account_id = Uuid::now_v7();
        let self_tb_id = tb_self_id(account_id);
        let others_tb_id = tb_others_id(account_id);

        // Create linked TB account pair atomically
        self.ledger_repo
            .create_account_pair(self_tb_id, others_tb_id)
            .await?;

        // Persist account metadata in Postgres
        let account = self
            .account_repo
            .create_account(
                account_id,
                holder_id,
                purpose_code,
                origin_ifsc,
                origin_account_number,
                self_tb_id,
                others_tb_id,
            )
            .await?;

        Ok(account)
    }

    pub async fn get_account(&self, id: Uuid) -> Result<PurposeBoundAccount, AppError> {
        self.account_repo.get_account(id).await
    }

    /// Changes the account's status (`StatusStore::change_status`); a close
    /// closes both pools in TigerBeetle. The change runs to completion even
    /// if the caller stops waiting.
    pub async fn update_status(
        &self,
        id: Uuid,
        to: AccountStatus,
    ) -> Result<PurposeBoundAccount, AppError> {
        let accounts = Arc::clone(&self.account_repo);
        let ledger = Arc::clone(&self.ledger_repo);
        run_to_completion(async move { accounts.change_status(&ledger, id, to).await }).await
    }
}

impl StatusAccount for PurposeBoundAccount {
    fn status(&self) -> AccountStatus {
        self.status
    }

    fn tb_account_ids(&self) -> Vec<u128> {
        vec![self.tb_self_account_id, self.tb_others_account_id]
    }
}

impl StatusStore for PbAccountRepo {
    type Account = PurposeBoundAccount;

    async fn lock(&self, id: Uuid) -> Result<Locked<PurposeBoundAccount>, AppError> {
        let mut tx = begin_status_change(self.pool()).await?;
        let account = self.get_account_for_update_in_tx(&mut tx, id).await?;
        Ok((tx, account))
    }

    async fn commit_status(
        &self,
        mut tx: Transaction<'static, Postgres>,
        id: Uuid,
        to: AccountStatus,
    ) -> Result<PurposeBoundAccount, AppError> {
        let updated = self.update_status_in_tx(&mut tx, id, to).await?;
        tx.commit().await?;
        Ok(updated)
    }
}
