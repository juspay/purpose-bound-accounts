use sqlx::{Postgres, Transaction};
use std::sync::Arc;
use uuid::Uuid;

use crate::domain::account::AccountStatus;
use crate::domain::banking::{AccountNumber, Ifsc};
use crate::domain::normal_account::{tb_normal_id, NormalAccount};
use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::normal_account_repo::NormalAccountRepo;
use crate::service::account_close::{
    begin_status_change, run_to_completion, Locked, StatusAccount, StatusStore,
};

pub struct NormalAccountService {
    pub normal_account_repo: Arc<NormalAccountRepo>,
    pub ledger_repo: Arc<LedgerRepo>,
}

impl NormalAccountService {
    pub fn new(normal_account_repo: Arc<NormalAccountRepo>, ledger_repo: Arc<LedgerRepo>) -> Self {
        Self {
            normal_account_repo,
            ledger_repo,
        }
    }

    pub async fn create_account(
        &self,
        holder_id: &str,
        origin_ifsc: Option<&Ifsc>,
        origin_account_number: Option<&AccountNumber>,
    ) -> Result<NormalAccount, AppError> {
        let account_id = Uuid::now_v7();
        let tb_id = tb_normal_id(account_id);

        self.ledger_repo.create_normal_account(tb_id).await?;

        let account = self
            .normal_account_repo
            .create_account(
                account_id,
                holder_id,
                origin_ifsc,
                origin_account_number,
                tb_id,
            )
            .await?;

        Ok(account)
    }

    pub async fn get_account(&self, id: Uuid) -> Result<NormalAccount, AppError> {
        self.normal_account_repo.get_account(id).await
    }

    /// Changes the account's status (`StatusStore::change_status`); a close
    /// closes its account in TigerBeetle. The change runs to completion even
    /// if the caller stops waiting.
    pub async fn update_status(
        &self,
        id: Uuid,
        to: AccountStatus,
    ) -> Result<NormalAccount, AppError> {
        let accounts = Arc::clone(&self.normal_account_repo);
        let ledger = Arc::clone(&self.ledger_repo);
        run_to_completion(async move { accounts.change_status(&ledger, id, to).await }).await
    }
}

impl StatusAccount for NormalAccount {
    fn status(&self) -> AccountStatus {
        self.status
    }

    fn tb_account_ids(&self) -> Vec<u128> {
        vec![self.tb_account_id]
    }
}

impl StatusStore for NormalAccountRepo {
    type Account = NormalAccount;

    async fn lock(&self, id: Uuid) -> Result<Locked<NormalAccount>, AppError> {
        let mut tx = begin_status_change(self.pool()).await?;
        let account = self.get_account_for_update_in_tx(&mut tx, id).await?;
        Ok((tx, account))
    }

    async fn commit_status(
        &self,
        mut tx: Transaction<'static, Postgres>,
        id: Uuid,
        to: AccountStatus,
    ) -> Result<NormalAccount, AppError> {
        let updated = self.update_status_in_tx(&mut tx, id, to).await?;
        tx.commit().await?;
        Ok(updated)
    }
}
