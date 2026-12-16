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
    begin_status_change, close_in_ledger, run_to_completion, settle_failed_write, LedgerClose,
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

    /// Changes the account's status under a row lock, so concurrent changes
    /// run one at a time. Setting the current status again returns the
    /// account unchanged; a move the transition table forbids is refused. A
    /// close first closes the account in TigerBeetle (`close_in_ledger`). If
    /// the PG write then fails, the account is read again under its row lock
    /// and reopened in TigerBeetle unless PG has it closed
    /// (`settle_failed_write`). The change runs to completion even if the
    /// caller stops waiting.
    pub async fn update_status(
        &self,
        id: Uuid,
        to: AccountStatus,
    ) -> Result<NormalAccount, AppError> {
        let accounts = Arc::clone(&self.normal_account_repo);
        let ledger = Arc::clone(&self.ledger_repo);
        run_to_completion(async move { change_status(&accounts, &ledger, id, to).await }).await
    }
}

async fn change_status(
    accounts: &NormalAccountRepo,
    ledger: &LedgerRepo,
    id: Uuid,
    to: AccountStatus,
) -> Result<NormalAccount, AppError> {
    let (tx, account) = lock_account(accounts, id).await?;
    if account.status == to {
        return Ok(account);
    }
    if !account.status.can_transition_to(to) {
        return Err(AppError::InvalidStatusTransition {
            from: account.status,
            to,
        });
    }
    let close = if to == AccountStatus::Closed {
        close_in_ledger(ledger, &[account.tb_account_id]).await?
    } else {
        LedgerClose::default()
    };
    match write_status(accounts, tx, id, to).await {
        Ok(updated) => Ok(updated),
        Err(e) => {
            // Decide under the row lock, so no other status change acts on
            // the account between the read-back and a reopen.
            let locked = lock_account(accounts, id).await;
            settle_failed_write(ledger, &close, to, e, locked, |a| a.status).await
        }
    }
}

/// The account, locked for a status change in a transaction of its own.
async fn lock_account(
    accounts: &NormalAccountRepo,
    id: Uuid,
) -> Result<(Transaction<'static, Postgres>, NormalAccount), AppError> {
    let mut tx = begin_status_change(accounts.pool()).await?;
    let account = accounts.get_account_for_update_in_tx(&mut tx, id).await?;
    Ok((tx, account))
}

async fn write_status(
    accounts: &NormalAccountRepo,
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    to: AccountStatus,
) -> Result<NormalAccount, AppError> {
    let updated = accounts.update_status_in_tx(&mut tx, id, to).await?;
    tx.commit().await?;
    Ok(updated)
}
