use sqlx::{Postgres, Transaction};
use std::sync::Arc;
use uuid::Uuid;

use crate::domain::account::AccountStatus;
use crate::domain::normal_account::{tb_normal_id, NewNormalAccount, NormalAccount};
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

    /// Creates a normal account, or returns the one the request's
    /// idempotency key already made. The PG row comes first and holds the
    /// key, then the TigerBeetle account (D10). A retry with the same key
    /// reuses the row and creates the TigerBeetle account if the attempt
    /// that wrote the row stopped before it. Without a key, a failure after
    /// the row leaves the row unused and returns the error.
    pub async fn create_account(
        &self,
        request: &NewNormalAccount<'_>,
    ) -> Result<NormalAccount, AppError> {
        request.validate().map_err(AppError::Validation)?;
        if let Some(key) = request.idempotency_key {
            if let Some(existing) = self
                .normal_account_repo
                .find_by_idempotency_key(key)
                .await?
            {
                return self.replay(existing, request, key).await;
            }
        }
        let account_id = Uuid::now_v7();
        let created = self
            .normal_account_repo
            .create_account(account_id, request, tb_normal_id(account_id))
            .await?;
        match (created, request.idempotency_key) {
            (Some(account), _) => {
                self.ledger_repo
                    .create_normal_account(account.tb_account_id)
                    .await?;
                tracing::info!(
                    account_id = %account.id,
                    holder_id = %account.holder_id,
                    "Normal account created"
                );
                Ok(account)
            }
            // A concurrent create with the same key inserted first.
            (None, Some(key)) => self.replay_winner(request, key).await,
            // The insert skips only a key another account holds.
            (None, None) => Err(AppError::DatabaseError(
                "a normal-account insert without a key conflicted".to_string(),
            )),
        }
    }

    /// Replays `request` against the account a concurrent create with the
    /// same `key` inserted. The insert that found the key taken holds no
    /// connection or lock, so the winner is read on the pool.
    async fn replay_winner(
        &self,
        request: &NewNormalAccount<'_>,
        key: &str,
    ) -> Result<NormalAccount, AppError> {
        let existing = self
            .normal_account_repo
            .find_by_idempotency_key(key)
            .await?
            .ok_or_else(|| {
                AppError::DatabaseError(format!("no normal account holds idempotency key '{key}'"))
            })?;
        tracing::info!(
            account_id = %existing.id,
            "A concurrent create committed the normal account's key first; replaying it"
        );
        self.replay(existing, request, key).await
    }

    /// Returns the account `key` already made if `request` matches it;
    /// otherwise `IdempotencyKeyConflict`, naming the first field that
    /// differs. Creates the TigerBeetle account in case the attempt that
    /// wrote the row stopped before it. A closed account is returned as it
    /// is: it exists in TigerBeetle, which would report the closed one as
    /// existing with different flags.
    async fn replay(
        &self,
        existing: NormalAccount,
        request: &NewNormalAccount<'_>,
        key: &str,
    ) -> Result<NormalAccount, AppError> {
        if let Some(field) = request.first_difference(&existing) {
            return Err(AppError::key_reused(key, field));
        }
        if existing.status != AccountStatus::Closed {
            self.ledger_repo
                .create_normal_account(existing.tb_account_id)
                .await?;
        }
        Ok(existing)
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
