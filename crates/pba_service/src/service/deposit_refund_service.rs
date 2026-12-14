//! Deposit refunds: a posted deposit goes back to where it came from, in
//! whole or in parts, more than once, behind an optional hold.
//!
//! A refund is one `transactions` row (`type=deposit`, `direction=outbound`,
//! the deposit's `pool` and `funding_type`, `reverses_transaction_id` = the
//! deposit, `correlation_id` = its own id) and one TigerBeetle transfer, code
//! 150, from the deposit's pool to its funding source; the row records the
//! transfer's id, pending or posted. Refunds of one deposit are checked one
//! at a time, under a row lock on the deposit, as payment refunds and
//! transfer reversals are. What may be refunded is decided in
//! `service::deposit_refund`.

use std::sync::Arc;

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use crate::domain::account::AccountUse;
use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{
    TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};
use crate::error::AppError;
use crate::repository::ledger_repo::{LedgerRepo, DEPOSIT_REFUND_CODE};
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::deposit_refund::{refund_route, remaining_after, RefundRoute};
use crate::service::hold::{
    check_row, plan_hold_update, resolve_hold, HoldAction, HoldUpdate, RowCheck,
};
use crate::service::hold_request::{check_description, hold_timeout};
use crate::service::idempotency::{check_replay, ensure_refund_row, ReplayFingerprint};
use crate::service::reversal::remaining_reversible;

/// A deposit refund as the API returns it.
#[derive(Debug, Clone)]
pub struct DepositRefundResult {
    pub refund_id: Uuid,
    pub original_deposit_id: Uuid,
    pub account_id: Uuid,
    /// The pool the refund debits: the deposit's.
    pub pool: String,
    /// The deposit's funding type: the refund credits that funding source.
    pub funding_type: String,
    pub amount: u64,
    pub original_amount: u64,
    /// What is left to refund of the deposit: after this refund when it is
    /// made, now for a replay, a post or a void.
    pub remaining_refundable: u64,
    pub status: TransactionStatus,
    pub gateway_ref: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl DepositRefundResult {
    fn new(
        refund: &TransactionRecord,
        deposit: &TransactionRecord,
        remaining_refundable: u64,
    ) -> Self {
        Self {
            refund_id: refund.id,
            original_deposit_id: deposit.id,
            account_id: refund.account_id,
            pool: refund.pool.clone().unwrap_or_default(),
            funding_type: refund.funding_type.clone().unwrap_or_default(),
            amount: refund.amount,
            original_amount: deposit.amount,
            remaining_refundable,
            status: refund.status,
            gateway_ref: refund.gateway_ref.clone(),
            created_at: refund.created_at,
        }
    }
}

/// One refund request, as `refund_deposit` takes it.
struct Request<'a> {
    account_id: Uuid,
    deposit_id: Uuid,
    amount: u64,
    /// `Some` for a hold: its timeout in seconds.
    timeout: Option<u32>,
    description: Option<&'a str>,
    gateway_ref: Option<&'a str>,
    idempotency_key: Option<&'a str>,
}

/// What the checks under the deposit's row lock found.
enum Locked {
    /// The request's key was committed while it waited for the lock.
    Replay(TransactionRecord),
    /// The refund may go ahead.
    Ready(Checked),
}

/// A refund that passed every check under the deposit's row lock.
struct Checked {
    deposit: TransactionRecord,
    route: RefundRoute,
    /// The TigerBeetle account the refund debits: the deposit's pool.
    debit: u128,
    /// What is left to refund after this refund.
    remaining: u64,
}

pub struct DepositRefundService {
    pub account_repo: Arc<PbAccountRepo>,
    pub ledger_repo: Arc<LedgerRepo>,
    pub transaction_repo: Arc<TransactionRepo>,
    pub default_timeout_seconds: u32,
}

impl DepositRefundService {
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

    /// Refunds `amount` of the posted deposit `deposit_id` on the PB account
    /// `account_id`: at once, or with `pending` behind a hold that expires
    /// after `timeout_seconds` (default: the service's). A timeout without
    /// `pending` or out of range, or a description over 256 characters, is
    /// `Validation`.
    #[allow(clippy::too_many_arguments)]
    pub async fn refund_deposit(
        &self,
        account_id: Uuid,
        deposit_id: Uuid,
        amount: u64,
        pending: bool,
        timeout_seconds: Option<i64>,
        description: Option<&str>,
        gateway_ref: Option<&str>,
        idempotency_key: Option<&str>,
    ) -> Result<DepositRefundResult, AppError> {
        // Step 0: the request's own fields, before anything is read.
        let timeout = hold_timeout(pending, timeout_seconds, self.default_timeout_seconds)?;
        check_description(description)?;
        let request = Request {
            account_id,
            deposit_id,
            amount,
            timeout,
            description,
            gateway_ref,
            idempotency_key,
        };

        // Step 1: a key that is already committed replays without taking the
        // deposit's row lock.
        if let Some(key) = idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key(AccountKind::Pb, account_id, key)
                .await?
            {
                return self.replay(existing, &request).await;
            }
        }

        // Step 2: an unknown account is `PbAccountNotFound`. Its status is
        // read again under the lock (step 5).
        self.account_repo.get_account(account_id).await?;
        self.refund_under_lock(&request).await
    }

    /// Steps 3 to 7, under the deposit's row lock, which is held until commit
    /// (after the TigerBeetle transfer), so refunds of one deposit are checked
    /// one at a time. Every query until commit runs on this transaction's
    /// connection.
    async fn refund_under_lock(
        &self,
        request: &Request<'_>,
    ) -> Result<DepositRefundResult, AppError> {
        let mut tx = self.transaction_repo.pool().begin().await?;
        let checked = match self.lock_and_check(&mut tx, request).await? {
            Locked::Replay(existing) => {
                // Roll back first, so the replay's reads don't run while this
                // connection holds the lock.
                tx.rollback().await?;
                return self.replay(existing, request).await;
            }
            Locked::Ready(checked) => checked,
        };

        // Step 7: the refund's row and its TigerBeetle transfer, then commit.
        let row = self.record(tx, &checked, request).await?;
        tracing::info!(
            refund_id = %row.id,
            deposit_id = %checked.deposit.id,
            account_id = %request.account_id,
            tb_transfer_id = %row.tb_transfer_id,
            amount = request.amount,
            remaining_refundable = checked.remaining,
            status = row.status.as_str(),
            "Deposit refund recorded"
        );
        Ok(DepositRefundResult::new(
            &row,
            &checked.deposit,
            checked.remaining,
        ))
    }

    /// Steps 3 to 6, in `tx`: lock the deposit, look for the key again, check
    /// the deposit, the account's status and what is left to refund.
    async fn lock_and_check(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        request: &Request<'_>,
    ) -> Result<Locked, AppError> {
        // Step 3: lock the deposit's row until commit.
        let deposit = self
            .transaction_repo
            .get_by_id_for_update(tx, request.deposit_id, request.account_id)
            .await?;

        // Step 4: the key again, under the lock: a concurrent request with the
        // same key waited here for the first one to commit.
        if let Some(key) = request.idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key_in_tx(tx, AccountKind::Pb, request.account_id, key)
                .await?
            {
                return Ok(Locked::Replay(existing));
            }
        }

        // Step 5: a posted deposit that can go back to its funding source, on
        // an account that allows money out now: read on this connection under
        // the lock, so a status change made while this request waited counts.
        let route = refund_route(&deposit)?;
        let account = self
            .account_repo
            .get_account_in_tx(tx, request.account_id)
            .await?;
        account
            .status
            .check(account.id, AccountUse::MoneyOut)
            .map_err(AppError::PbAccountNotActive)?;

        // Step 6: what is left to refund, summed under the lock. Pending and
        // posted refunds count; a voided one frees its amount.
        let already_refunded = self
            .transaction_repo
            .sum_reversals_of_in_tx(tx, deposit.id)
            .await?;
        let remaining =
            remaining_after(deposit.id, deposit.amount, already_refunded, request.amount)?;
        Ok(Locked::Ready(Checked {
            debit: route.debit_account(&account),
            deposit,
            route,
            remaining,
        }))
    }

    pub async fn post_refund(
        &self,
        account_id: Uuid,
        refund_id: Uuid,
    ) -> Result<DepositRefundResult, AppError> {
        self.resolve(account_id, refund_id, HoldAction::Post).await
    }

    pub async fn void_refund(
        &self,
        account_id: Uuid,
        refund_id: Uuid,
    ) -> Result<DepositRefundResult, AppError> {
        self.resolve(account_id, refund_id, HoldAction::Void).await
    }

    /// Posts or voids the refund `refund_id` under a lock on its row, and
    /// writes the state TigerBeetle reports. The row is checked before the
    /// account: a refund already in the asked state answers as it is, one in
    /// the other final state answers `TransactionNotPending`, whatever the
    /// account's status now. A post of an expired hold is
    /// `TransactionNotPending` too.
    async fn resolve(
        &self,
        account_id: Uuid,
        refund_id: Uuid,
        action: HoldAction,
    ) -> Result<DepositRefundResult, AppError> {
        let mut tx = self.transaction_repo.pool().begin().await?;
        let row = self
            .transaction_repo
            .get_by_id_for_update(&mut tx, refund_id, account_id)
            .await?;
        if !row.is_deposit_refund() {
            return Err(AppError::TransactionNotFound(refund_id.to_string()));
        }
        let status = match check_row(row.status, action, TransactionType::Deposit.posted_status()) {
            RowCheck::AlreadyDone => row.status,
            RowCheck::Conflict => {
                return Err(AppError::TransactionNotPending(refund_id.to_string()));
            }
            RowCheck::Pending => {
                let update = self.resolve_pending(&mut tx, &row, action).await?;
                if update.conflict {
                    tx.commit().await?;
                    return Err(AppError::TransactionNotPending(refund_id.to_string()));
                }
                update.row_status
            }
        };
        tx.commit().await?;
        tracing::info!(
            refund_id = %refund_id,
            account_id = %account_id,
            action = ?action,
            status = status.as_str(),
            "Deposit refund resolved"
        );
        self.result_for(TransactionRecord { status, ..row }).await
    }

    /// Posts or voids the pending refund `row` in TigerBeetle and writes the
    /// state it reports in `tx`. The account, read on `tx`'s connection, must
    /// allow hold resolution (not closed).
    async fn resolve_pending(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        row: &TransactionRecord,
        action: HoldAction,
    ) -> Result<HoldUpdate, AppError> {
        self.account_repo
            .get_account_in_tx(tx, row.account_id)
            .await?
            .status
            .check(row.account_id, AccountUse::HoldResolution)
            .map_err(AppError::PbAccountNotActive)?;
        if row.tb_transfer_id == 0 {
            return Err(AppError::DatabaseError(format!(
                "deposit refund {} has no TigerBeetle transfer",
                row.id
            )));
        }
        let resolution = resolve_hold(&self.ledger_repo, row.tb_transfer_id, action).await?;
        let update = plan_hold_update(action, resolution, TransactionType::Deposit.posted_status());
        self.transaction_repo
            .update_status_in_tx(tx, row.id, update.row_status)
            .await?;
        Ok(update)
    }

    /// Inserts the refund's row and moves the money in TigerBeetle inside
    /// `tx`, then records the transfer's id on the row and commits. Any error
    /// drops `tx`, which rolls the row back.
    async fn record(
        &self,
        mut tx: PgTransaction<'_, Postgres>,
        checked: &Checked,
        request: &Request<'_>,
    ) -> Result<TransactionRecord, AppError> {
        let row = self.insert_row(&mut tx, checked, request).await?;
        let tb_transfer_id = self
            .move_money(
                checked.debit,
                checked.route,
                request.amount,
                request.timeout,
            )
            .await?;
        // TigerBeetle has moved the money: a failure from here leaves the
        // transfer with no row, and a retry would refund again.
        if let Err(e) = self.commit_row(tx, row.id, tb_transfer_id).await {
            tracing::error!(
                refund_id = %row.id,
                tb_transfer_id = %tb_transfer_id,
                error = %e,
                "Deposit refund moved money in TigerBeetle, but its row was not committed"
            );
            return Err(e);
        }
        Ok(TransactionRecord {
            tb_transfer_id,
            ..row
        })
    }

    /// Records the refund's TigerBeetle transfer on its row, in `tx`, and
    /// commits.
    async fn commit_row(
        &self,
        mut tx: PgTransaction<'_, Postgres>,
        refund_id: Uuid,
        tb_transfer_id: u128,
    ) -> Result<(), AppError> {
        self.transaction_repo
            .update_tb_transfer_id_in_tx(&mut tx, refund_id, tb_transfer_id)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The refund's row, in `tx`: pending for a hold, posted otherwise. It
    /// carries the deposit's pool and funding type, the link to the deposit,
    /// its own id as `correlation_id`, and the request's key.
    async fn insert_row(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        checked: &Checked,
        request: &Request<'_>,
    ) -> Result<TransactionRecord, AppError> {
        let refund_id = Uuid::now_v7();
        let status = if request.timeout.is_some() {
            TransactionStatus::Pending
        } else {
            TransactionStatus::Posted
        };
        self.transaction_repo
            .insert_in_tx(
                tx,
                refund_id,
                request.account_id,
                AccountKind::Pb,
                TransactionType::Deposit,
                status,
                request.amount,
                Some(checked.route.pool),
                TransactionDirection::Outbound,
                None,
                None,
                request.gateway_ref,
                request.timeout,
                None,
                None,
                request.description,
                checked.deposit.funding_type.as_deref(),
                0,
                request.idempotency_key,
                Some(refund_id),
                Some(checked.deposit.id),
            )
            .await
    }

    /// Debits `debit` (the deposit's pool) and credits the route's funding
    /// source in TigerBeetle, code 150: a pending transfer when `timeout` is
    /// set, a posted one otherwise. Returns the transfer's id. A pool that
    /// holds less is `InsufficientFunds` with what it can give now.
    async fn move_money(
        &self,
        debit: u128,
        route: RefundRoute,
        amount: u64,
        timeout: Option<u32>,
    ) -> Result<u128, AppError> {
        let moved = match timeout {
            Some(timeout) => {
                self.ledger_repo
                    .create_pending_transfer(
                        debit,
                        route.sentinel,
                        amount,
                        DEPOSIT_REFUND_CODE,
                        timeout,
                    )
                    .await
            }
            None => {
                self.ledger_repo
                    .create_posted_transfer(debit, route.sentinel, amount, DEPOSIT_REFUND_CODE)
                    .await
            }
        };
        match moved {
            Err(AppError::ExceedsBalance) => {
                let available = self
                    .ledger_repo
                    .get_single_balance(debit)
                    .await?
                    .available();
                Err(AppError::InsufficientFunds {
                    requested: amount,
                    available,
                })
            }
            other => other,
        }
    }

    /// Returns the refund an idempotency key already made, if this request
    /// matches it; `IdempotencyKeyConflict` if the key was used for anything
    /// else. A refund's pool comes from its deposit, so the deposit and the
    /// amount are all there is to compare. Only a request with a key gets
    /// here.
    async fn replay(
        &self,
        existing: TransactionRecord,
        request: &Request<'_>,
    ) -> Result<DepositRefundResult, AppError> {
        let key = request.idempotency_key.unwrap_or_default();
        let stored_deposit = ensure_refund_row(&existing, TransactionType::Deposit, key)?;
        check_replay(
            &ReplayFingerprint::refund(
                TransactionType::Deposit,
                AccountKind::Pb,
                existing.account_id,
                stored_deposit,
                existing.amount,
            ),
            &ReplayFingerprint::refund(
                TransactionType::Deposit,
                AccountKind::Pb,
                request.account_id,
                request.deposit_id,
                request.amount,
            ),
            key,
        )?;
        self.result_for(existing).await
    }

    /// The result for a refund row, with what is left to refund of its
    /// deposit now. Read without the deposit's lock, as payment refund and
    /// transfer reversal replays are.
    async fn result_for(&self, refund: TransactionRecord) -> Result<DepositRefundResult, AppError> {
        let deposit_id = refund.reverses_transaction_id.ok_or_else(|| {
            AppError::DatabaseError(format!("deposit refund {} has no deposit", refund.id))
        })?;
        let deposit = self.transaction_repo.get_transaction(deposit_id).await?;
        let refunds = self.transaction_repo.find_reversals_of(deposit.id).await?;
        Ok(DepositRefundResult::new(
            &refund,
            &deposit,
            remaining_reversible(deposit.amount, &refunds),
        ))
    }
}
