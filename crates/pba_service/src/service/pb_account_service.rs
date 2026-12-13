use std::sync::Arc;
use uuid::Uuid;

use crate::domain::account::{tb_others_id, tb_self_id, AccountStatus, PurposeBoundAccount};
use crate::domain::banking::{AccountNumber, Ifsc};
use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::service::account_close::{
    begin_status_change, close_in_ledger, reopen_or_log, run_to_completion, LedgerClose,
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

    /// Changes the account's status under a row lock, so concurrent changes
    /// run one at a time. Setting the current status again returns the
    /// account unchanged; a move the transition table forbids is refused. A
    /// close first closes both pools in TigerBeetle (`close_in_ledger`), and
    /// reopens them if the PG write then fails. The change runs to completion
    /// even if the caller stops waiting.
    pub async fn update_status(
        &self,
        id: Uuid,
        to: AccountStatus,
    ) -> Result<PurposeBoundAccount, AppError> {
        let accounts = Arc::clone(&self.account_repo);
        let ledger = Arc::clone(&self.ledger_repo);
        run_to_completion(async move { change_status(&accounts, &ledger, id, to).await }).await
    }
}

async fn change_status(
    accounts: &PbAccountRepo,
    ledger: &LedgerRepo,
    id: Uuid,
    to: AccountStatus,
) -> Result<PurposeBoundAccount, AppError> {
    let mut tx = begin_status_change(accounts.pool()).await?;
    let account = accounts.get_account_for_update_in_tx(&mut tx, id).await?;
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
        close_in_ledger(
            ledger,
            &[account.tb_self_account_id, account.tb_others_account_id],
        )
        .await?
    } else {
        LedgerClose::default()
    };
    match write_status(accounts, tx, id, to).await {
        Ok(updated) => Ok(updated),
        Err(e) => match accounts.get_account(id).await {
            // The COMMIT landed and only its answer was lost: PG has the new
            // status, and TigerBeetle stays closed with it.
            Ok(account) if account.status == to => Ok(account),
            _ => {
                reopen_or_log(ledger, &close).await;
                Err(e)
            }
        },
    }
}

async fn write_status(
    accounts: &PbAccountRepo,
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    to: AccountStatus,
) -> Result<PurposeBoundAccount, AppError> {
    let updated = accounts.update_status_in_tx(&mut tx, id, to).await?;
    tx.commit().await?;
    Ok(updated)
}
