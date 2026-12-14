//! Transfers from a PB account's pool to a normal account: made at once or
//! behind a hold, and post or void of the hold. What a transfer is, and the
//! replay check, are in `service::pb_transfer`.
//!
//! This file holds the flow and the checks before any row is written;
//! `record` records a transfer (or replays the one a concurrent request with
//! the same key committed first), `resolve` posts or voids a hold.

// Called from the API in a later commit, which removes this attribute.
#![allow(dead_code)]

mod record;
mod resolve;

use std::sync::Arc;

use uuid::Uuid;

use crate::domain::account::AccountUse;
use crate::domain::account_kind::AccountKind;
use crate::domain::pool::PoolType;
use crate::domain::transaction::TransactionRecord;
use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::normal_account_repo::NormalAccountRepo;
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::hold::HoldAction;
use crate::service::pb_transfer::{replay, NewPbTransfer, PbTransferResult};

/// The accounts a transfer moves money between, checked.
#[derive(Debug, Clone, Copy)]
struct Route {
    pb_account_id: Uuid,
    normal_account_id: Uuid,
    pool: PoolType,
    /// The pool's TigerBeetle account.
    debit_tb_id: u128,
    /// The normal account's TigerBeetle account.
    credit_tb_id: u128,
}
pub struct PbTransferService {
    pub pb_account_repo: Arc<PbAccountRepo>,
    pub normal_account_repo: Arc<NormalAccountRepo>,
    pub ledger_repo: Arc<LedgerRepo>,
    pub transaction_repo: Arc<TransactionRepo>,
    pub default_timeout_seconds: u32,
}

impl PbTransferService {
    pub fn new(
        pb_account_repo: Arc<PbAccountRepo>,
        normal_account_repo: Arc<NormalAccountRepo>,
        ledger_repo: Arc<LedgerRepo>,
        transaction_repo: Arc<TransactionRepo>,
        default_timeout_seconds: u32,
    ) -> Self {
        Self {
            pb_account_repo,
            normal_account_repo,
            ledger_repo,
            transaction_repo,
            default_timeout_seconds,
        }
    }

    /// Transfers `request.amount` from a pool of `pb_account_id` to a normal
    /// account: at once (`posted`), or behind a hold (`pending`) when
    /// `request.pending`. A zero amount, free text over 256 characters, or a
    /// timeout without `pending` or out of range, is `Validation`. A key
    /// already used replays, even one a concurrent request committed first.
    pub async fn transfer_to_normal(
        &self,
        pb_account_id: Uuid,
        request: NewPbTransfer<'_>,
    ) -> Result<PbTransferResult, AppError> {
        request.validate()?;
        let timeout = request.hold_timeout(self.default_timeout_seconds)?;
        // A key already used replays, whatever the accounts' status now.
        if let Some(key) = request.idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key(AccountKind::Pb, pb_account_id, key)
                .await?
            {
                let legs = self.legs_of(&existing).await?;
                return replay(&existing, &legs, pb_account_id, &request, key);
            }
        }
        let route = self.route(pb_account_id, &request).await?;
        self.check_available(&route, request.amount).await?;
        self.record_or_replay(route, &request, timeout).await
    }

    pub async fn post_transfer(
        &self,
        pb_account_id: Uuid,
        transfer_id: Uuid,
    ) -> Result<PbTransferResult, AppError> {
        self.resolve(pb_account_id, transfer_id, HoldAction::Post)
            .await
    }

    pub async fn void_transfer(
        &self,
        pb_account_id: Uuid,
        transfer_id: Uuid,
    ) -> Result<PbTransferResult, AppError> {
        self.resolve(pb_account_id, transfer_id, HoldAction::Void)
            .await
    }

    /// The two accounts, checked: the PB account must allow money out, the
    /// normal account money in. A missing one is `…AccountNotFound`.
    async fn route(
        &self,
        pb_account_id: Uuid,
        request: &NewPbTransfer<'_>,
    ) -> Result<Route, AppError> {
        let source = self.pb_account_repo.get_account(pb_account_id).await?;
        source
            .status
            .check(pb_account_id, AccountUse::MoneyOut)
            .map_err(AppError::PbAccountNotActive)?;
        let normal_account_id = request.destination_normal_account_id;
        let destination = self
            .normal_account_repo
            .get_account(normal_account_id)
            .await?;
        destination
            .status
            .check(normal_account_id, AccountUse::MoneyIn)
            .map_err(AppError::NormalAccountNotActive)?;
        Ok(Route {
            pb_account_id,
            normal_account_id,
            pool: request.pool,
            debit_tb_id: source.tb_pool_account_id(request.pool),
            credit_tb_id: destination.tb_account_id,
        })
    }

    /// Refuses a transfer larger than what the pool can give now: its
    /// posted balance minus open holds. TigerBeetle stays the final guard.
    async fn check_available(&self, route: &Route, amount: u64) -> Result<(), AppError> {
        let available = self.available(route).await?;
        if available < amount {
            return Err(AppError::InsufficientFunds {
                requested: amount,
                available,
            });
        }
        Ok(())
    }

    /// What the pool can give now: its posted balance minus open holds.
    async fn available(&self, route: &Route) -> Result<u64, AppError> {
        Ok(self
            .ledger_repo
            .get_single_balance(route.debit_tb_id)
            .await?
            .available())
    }

    /// The rows sharing `row`'s correlation_id, or `row` alone when it has
    /// none.
    async fn legs_of(&self, row: &TransactionRecord) -> Result<Vec<TransactionRecord>, AppError> {
        match row.correlation_id {
            Some(correlation_id) => {
                self.transaction_repo
                    .find_by_correlation_id(correlation_id)
                    .await
            }
            None => Ok(vec![row.clone()]),
        }
    }
}
