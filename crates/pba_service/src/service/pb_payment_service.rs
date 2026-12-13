use std::sync::Arc;
use uuid::Uuid;

use crate::domain::account::AccountUse;
use crate::domain::account_kind::AccountKind;
use crate::domain::pool::PaymentSplit;
use crate::domain::transaction::{
    TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};
use crate::error::AppError;
use crate::repository::ledger_repo::{LedgerRepo, MERCHANT_SETTLEMENT_TB_ID};
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::hold::{check_rows, plan_hold_update, resolve_holds, HoldAction, RowCheck};
use crate::service::idempotency::{
    check_replay, committed_row_or_err, ensure_refund_row, ReplayFingerprint,
};

const PAYMENT_TRANSFER_CODE: u16 = 200;
const MAX_SPLIT_RETRIES: u32 = 3;

/// What resolving a refund's legs left behind.
struct RefundLegsOutcome {
    /// Every leg's status afterwards; legs that weren't pending keep theirs.
    statuses: Vec<TransactionStatus>,
    /// Whether the caller gets a 409 (TigerBeetle had gone the other way, or
    /// the hold expired before a post).
    conflict: bool,
}

/// A refund leg on the PB account `pb_account_id`: a payment-type row that
/// undoes an earlier payment.
fn is_refund_leg_of(row: &TransactionRecord, pb_account_id: Uuid) -> bool {
    row.account_kind == AccountKind::Pb
        && row.account_id == pb_account_id
        && row.transaction_type == TransactionType::Payment
        && row.reverses_transaction_id.is_some()
}

pub struct PbPaymentService {
    pub account_repo: Arc<PbAccountRepo>,
    pub ledger_repo: Arc<LedgerRepo>,
    pub transaction_repo: Arc<TransactionRepo>,
    pub default_timeout_seconds: u32,
}

impl PbPaymentService {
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

    #[allow(clippy::too_many_arguments)]
    pub async fn make_payment(
        &self,
        account_id: Uuid,
        amount: u64,
        merchant_mcc: &str,
        merchant_id: &str,
        description: &str,
        idempotency_key: Option<&str>,
        gateway_ref: Option<&str>,
    ) -> Result<PaymentResult, AppError> {
        // Idempotency check
        if let Some(key) = idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key(
                    crate::domain::account_kind::AccountKind::Pb,
                    account_id,
                    key,
                )
                .await?
            {
                return self.replay_payment(existing).await;
            }
        }

        let recorded = self
            .record_payment(
                account_id,
                amount,
                merchant_mcc,
                merchant_id,
                description,
                idempotency_key,
                gateway_ref,
            )
            .await;
        match (recorded, idempotency_key) {
            (Err(error), Some(key)) => {
                let existing = committed_row_or_err(
                    &self.transaction_repo,
                    AccountKind::Pb,
                    account_id,
                    key,
                    error,
                )
                .await?;
                self.replay_payment(existing).await
            }
            (recorded, _) => recorded,
        }
    }

    /// The payment a replayed key returns. The key is on the payment's first
    /// row; a payment split across both pools has a second row with the same
    /// `correlation_id`, so the result adds up every leg.
    async fn replay_payment(&self, existing: TransactionRecord) -> Result<PaymentResult, AppError> {
        // payment_id is correlation_id (also = primary row's id for payments
        // written by this service). Fall back to id for legacy rows.
        let payment_id = existing.correlation_id.unwrap_or(existing.id);
        let legs = match existing.correlation_id {
            Some(correlation_id) => {
                self.transaction_repo
                    .find_by_correlation_id(correlation_id)
                    .await?
            }
            None => vec![existing.clone()],
        };
        let from_pool = |pool: &str| -> u64 {
            legs.iter()
                .filter(|leg| leg.pool.as_deref() == Some(pool))
                .map(|leg| leg.amount)
                .sum()
        };
        let from_others = from_pool("others");
        let from_self = from_pool("self");
        Ok(PaymentResult {
            payment_id,
            account_id: existing.account_id,
            amount: from_others + from_self,
            from_others,
            from_self,
            merchant_id: existing.merchant_id.unwrap_or_default(),
            merchant_mcc: existing.merchant_mcc.unwrap_or_default(),
            gateway_ref: existing.gateway_ref,
        })
    }

    /// Records a new payment. On an error, the caller looks the idempotency
    /// key up again: a concurrent request may have committed it meanwhile.
    #[allow(clippy::too_many_arguments)]
    async fn record_payment(
        &self,
        account_id: Uuid,
        amount: u64,
        merchant_mcc: &str,
        merchant_id: &str,
        description: &str,
        idempotency_key: Option<&str>,
        gateway_ref: Option<&str>,
    ) -> Result<PaymentResult, AppError> {
        let account = self.account_repo.get_account(account_id).await?;

        account
            .status
            .check(account_id, AccountUse::Spending)
            .map_err(AppError::PbAccountNotActive)?;

        // Validate MCC
        let mcc_allowed = self
            .account_repo
            .is_mcc_allowed(&account.purpose_code, merchant_mcc)
            .await?;
        if !mcc_allowed {
            return Err(AppError::InvalidMcc {
                mcc: merchant_mcc.to_string(),
                purpose_code: account.purpose_code.clone(),
            });
        }

        // Retry loop for stale balance
        let mut last_err = None;
        for attempt in 0..MAX_SPLIT_RETRIES {
            if attempt > 0 {
                tracing::info!(account_id = %account_id, attempt, "Retrying payment with fresh balance");
            }

            let balance = self
                .ledger_repo
                .get_balance(account.tb_self_account_id, account.tb_others_account_id)
                .await?;

            let split = match PaymentSplit::calculate(&balance, amount) {
                Some(s) => s,
                None => {
                    return Err(AppError::InsufficientFunds {
                        requested: amount,
                        available: balance.available_total(),
                    });
                }
            };

            // Begin PG transaction
            let mut tx = self.transaction_repo.pool().begin().await?;

            // Single payment_id, used as both the primary row's id and the
            // correlation_id linking split legs. Lookup-by-payment_id can use
            // either column.
            let payment_id = Uuid::now_v7();

            // Insert transaction row(s). The "primary" row (idempotency-key holder)
            // gets id=payment_id; the secondary split leg gets a fresh id but shares
            // correlation_id=payment_id.
            if split.from_others > 0 {
                self.transaction_repo
                    .insert_in_tx(
                        &mut tx,
                        payment_id,
                        account_id,
                        crate::domain::account_kind::AccountKind::Pb,
                        TransactionType::Payment,
                        TransactionStatus::Settled,
                        split.from_others,
                        Some("others"),
                        TransactionDirection::Outbound,
                        None,
                        None,
                        gateway_ref,
                        None,
                        Some(merchant_id),
                        Some(merchant_mcc),
                        Some(description),
                        None, // funding_type
                        0,
                        idempotency_key,
                        Some(payment_id),
                        None,
                    )
                    .await?;
            }
            if split.from_self > 0 {
                // For split payments, only the first row gets the idempotency key
                // (unique constraint) and the payment_id-as-row-id.
                let (row_id, idem_key) = if split.from_others > 0 {
                    (Uuid::now_v7(), None)
                } else {
                    (payment_id, idempotency_key)
                };
                self.transaction_repo
                    .insert_in_tx(
                        &mut tx,
                        row_id,
                        account_id,
                        crate::domain::account_kind::AccountKind::Pb,
                        TransactionType::Payment,
                        TransactionStatus::Settled,
                        split.from_self,
                        Some("self"),
                        TransactionDirection::Outbound,
                        None,
                        None,
                        gateway_ref,
                        None,
                        Some(merchant_id),
                        Some(merchant_mcc),
                        Some(description),
                        None, // funding_type
                        0,
                        idem_key,
                        Some(payment_id),
                        None,
                    )
                    .await?;
            }

            // Execute TB transfer(s)
            let tb_result = self.execute_transfer(&account, &split).await;

            match tb_result {
                Ok(()) => {
                    tx.commit().await?;
                    tracing::info!(
                        payment_id = %payment_id, account_id = %account_id,
                        merchant_id, merchant_mcc,
                        amount, from_others = split.from_others, from_self = split.from_self,
                        "Payment processed"
                    );
                    return Ok(PaymentResult {
                        payment_id,
                        account_id,
                        amount,
                        from_others: split.from_others,
                        from_self: split.from_self,
                        merchant_id: merchant_id.to_string(),
                        merchant_mcc: merchant_mcc.to_string(),
                        gateway_ref: gateway_ref.map(|s| s.to_string()),
                    });
                }
                Err(AppError::ExceedsBalance) => {
                    // Rollback happens automatically when tx is dropped
                    last_err = Some(AppError::ExceedsBalance);
                }
                Err(e) => return Err(e),
            }
        }

        let balance = self
            .ledger_repo
            .get_balance(account.tb_self_account_id, account.tb_others_account_id)
            .await?;

        Err(last_err.unwrap_or(AppError::InsufficientFunds {
            requested: amount,
            available: balance.available_total(),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn refund_payment(
        &self,
        pb_account_id: Uuid,
        original_payment_id: Uuid,
        amount: u64,
        pending: bool,
        timeout_seconds: Option<u32>,
        description: Option<&str>,
        gateway_ref: Option<&str>,
        idempotency_key: Option<&str>,
    ) -> Result<RefundResult, AppError> {
        // Step 1: a key that is already committed replays without taking the
        // payment's row lock.
        if let Some(key) = idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key(AccountKind::Pb, pb_account_id, key)
                .await?
            {
                return self
                    .replay_refund(existing, pb_account_id, original_payment_id, amount, key)
                    .await;
            }
        }

        // Step 2: load the PB account before taking the lock, so no query
        // needs a second pool connection while the lock is held. Its result
        // is checked in step 8, after the payment checks, as before.
        let account = self.account_repo.get_account(pb_account_id).await;

        // Step 3: open a PG transaction and load the original payment rows
        // under `SELECT … FOR UPDATE`. The lock is held until commit (after the
        // TB transfer below), so a concurrent refund of the same payment blocks
        // here instead of racing the remaining-amount check. Every query below
        // runs on this transaction's connection.
        let mut tx = self.transaction_repo.pool().begin().await?;
        let original_rows = self
            .transaction_repo
            .find_by_correlation_id_for_update(&mut tx, original_payment_id)
            .await?;

        // Step 4: check the key again under the lock. A concurrent request for
        // the same payment with the same key waits on the lock above until the
        // first one commits, then finds its key here. Roll back first, so the
        // replay's reads don't run while this connection holds the lock. A
        // same-key request for a different payment locks other rows; if it
        // races this one, the unique index on the key turns the later insert
        // into `IdempotencyKeyConflict`.
        if let Some(key) = idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key_in_tx(&mut tx, AccountKind::Pb, pb_account_id, key)
                .await?
            {
                tx.rollback().await?;
                return self
                    .replay_refund(existing, pb_account_id, original_payment_id, amount, key)
                    .await;
            }
        }

        // Step 5: the original must be a settled payment on this account.
        if original_rows.is_empty() {
            return Err(AppError::TransactionNotFound(
                original_payment_id.to_string(),
            ));
        }
        for row in &original_rows {
            if row.account_id != pb_account_id {
                return Err(AppError::RefundNotRefundable(
                    original_payment_id.to_string(),
                    "wrong_account".into(),
                ));
            }
            if row.transaction_type != TransactionType::Payment {
                return Err(AppError::RefundNotRefundable(
                    original_payment_id.to_string(),
                    "wrong_type".into(),
                ));
            }
            if row.status != TransactionStatus::Settled {
                return Err(AppError::RefundNotRefundable(
                    original_payment_id.to_string(),
                    "not_settled".into(),
                ));
            }
            if row.reverses_transaction_id.is_some() {
                return Err(AppError::RefundNotRefundable(
                    original_payment_id.to_string(),
                    "is_itself_a_refund".into(),
                ));
            }
        }

        let p_self = original_rows
            .iter()
            .find(|r| r.pool.as_deref() == Some("self"));
        let p_others = original_rows
            .iter()
            .find(|r| r.pool.as_deref() == Some("others"));

        // Step 6: per-pool remaining (reads run inside the locked transaction so
        // they observe every committed refund against these original rows).
        let self_remaining = match p_self {
            Some(r) => r.amount.saturating_sub(
                self.transaction_repo
                    .sum_refunds_of_in_tx(&mut tx, r.id)
                    .await?,
            ),
            None => 0,
        };
        let others_remaining = match p_others {
            Some(r) => r.amount.saturating_sub(
                self.transaction_repo
                    .sum_refunds_of_in_tx(&mut tx, r.id)
                    .await?,
            ),
            None => 0,
        };
        let total_remaining = self_remaining + others_remaining;

        // Step 7: amount validation.
        if amount == 0 || amount > total_remaining {
            if total_remaining == 0 {
                return Err(AppError::PaymentFullyRefunded(
                    original_payment_id.to_string(),
                ));
            }
            return Err(AppError::RefundAmountInvalid {
                requested: amount,
                remaining: total_remaining,
            });
        }

        // Step 8: the PB account must allow refunds in (loaded in step 2).
        let account = account?;
        account
            .status
            .check(pb_account_id, AccountUse::RefundIn)
            .map_err(AppError::PbAccountNotActive)?;

        // Step 9: compute row status and timeout once.
        let row_status = if pending {
            TransactionStatus::Pending
        } else {
            TransactionStatus::Settled
        };
        let timeout = if pending {
            Some(timeout_seconds.unwrap_or(self.default_timeout_seconds))
        } else {
            None
        };

        // Step 10: allocate self-first.
        let take_self = amount.min(self_remaining);
        let take_others = amount - take_self;

        let original_amount: u64 = original_rows.iter().map(|r| r.amount).sum();
        let remaining_refundable = total_remaining - amount;

        // Step 11: insert refund rows in the locked transaction.
        let refund_correlation_id = Uuid::now_v7();

        // Primary leg gets row_id == refund_correlation_id (mirrors make_payment's
        // payment_id pattern so /admin/transactions/{correlation_id} resolves to a
        // real row). Secondary leg gets a fresh id.
        if take_self > 0 {
            let row_id = refund_correlation_id;
            let p_self_row = p_self.expect("take_self>0 requires p_self");
            self.transaction_repo
                .insert_in_tx(
                    &mut tx,
                    row_id,
                    pb_account_id,
                    crate::domain::account_kind::AccountKind::Pb,
                    TransactionType::Payment,
                    row_status,
                    take_self,
                    Some("self"),
                    TransactionDirection::Inbound,
                    None,
                    None,
                    gateway_ref,
                    timeout,
                    p_self_row.merchant_id.as_deref(),
                    p_self_row.merchant_mcc.as_deref(),
                    description,
                    p_self_row.funding_type.as_deref(),
                    0,
                    idempotency_key,
                    Some(refund_correlation_id),
                    Some(p_self_row.id),
                )
                .await?;
        }

        if take_others > 0 {
            let row_id = if take_self > 0 {
                Uuid::now_v7()
            } else {
                refund_correlation_id
            };
            let p_others_row = p_others.expect("take_others>0 requires p_others");
            // idempotency_key lives on the primary row (self if present, else others).
            let idem = if take_self > 0 { None } else { idempotency_key };
            self.transaction_repo
                .insert_in_tx(
                    &mut tx,
                    row_id,
                    pb_account_id,
                    crate::domain::account_kind::AccountKind::Pb,
                    TransactionType::Payment,
                    row_status,
                    take_others,
                    Some("others"),
                    TransactionDirection::Inbound,
                    None,
                    None,
                    gateway_ref,
                    timeout,
                    p_others_row.merchant_id.as_deref(),
                    p_others_row.merchant_mcc.as_deref(),
                    description,
                    p_others_row.funding_type.as_deref(),
                    0,
                    idem,
                    Some(refund_correlation_id),
                    Some(p_others_row.id),
                )
                .await?;
        }

        // Step 12: TB transfer(s).
        let (tb_self_id, tb_others_id): (Option<u128>, Option<u128>) =
            if take_self > 0 && take_others > 0 {
                if pending {
                    let (s, o) = self
                        .ledger_repo
                        .create_pending_payment_refund_split(
                            account.tb_self_account_id,
                            account.tb_others_account_id,
                            take_self,
                            take_others,
                            timeout.expect("timeout populated when pending=true"),
                        )
                        .await?;
                    (Some(s), Some(o))
                } else {
                    self.ledger_repo
                        .create_payment_refund_split(
                            account.tb_self_account_id,
                            account.tb_others_account_id,
                            take_self,
                            take_others,
                        )
                        .await?;
                    (None, None)
                }
            } else if take_self > 0 {
                if pending {
                    let id = self
                        .ledger_repo
                        .create_pending_payment_refund(
                            account.tb_self_account_id,
                            take_self,
                            timeout.expect("timeout populated when pending=true"),
                        )
                        .await?;
                    (Some(id), None)
                } else {
                    self.ledger_repo
                        .create_payment_refund(account.tb_self_account_id, take_self)
                        .await?;
                    (None, None)
                }
            } else if pending {
                let id = self
                    .ledger_repo
                    .create_pending_payment_refund(
                        account.tb_others_account_id,
                        take_others,
                        timeout.expect("timeout populated when pending=true"),
                    )
                    .await?;
                (None, Some(id))
            } else {
                self.ledger_repo
                    .create_payment_refund(account.tb_others_account_id, take_others)
                    .await?;
                (None, None)
            };

        // Step 13: persist returned TB ids when pending.
        if pending {
            if let Some(tb_id) = tb_self_id {
                sqlx::query(
                    r#"UPDATE transactions
                       SET tb_transfer_id = $1::numeric, updated_at = now()
                       WHERE correlation_id = $2 AND pool = 'self'"#,
                )
                .bind(tb_id.to_string())
                .bind(refund_correlation_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| AppError::DatabaseError(e.to_string()))?;
            }
            if let Some(tb_id) = tb_others_id {
                sqlx::query(
                    r#"UPDATE transactions
                       SET tb_transfer_id = $1::numeric, updated_at = now()
                       WHERE correlation_id = $2 AND pool = 'others'"#,
                )
                .bind(tb_id.to_string())
                .bind(refund_correlation_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| AppError::DatabaseError(e.to_string()))?;
            }
        }

        tx.commit().await?;

        tracing::info!(
            refund_id = %refund_correlation_id,
            original_payment_id = %original_payment_id,
            pb_account_id = %pb_account_id,
            amount,
            take_self,
            take_others,
            remaining_refundable,
            "Payment refund processed"
        );

        Ok(RefundResult {
            refund_id: refund_correlation_id,
            original_payment_id,
            account_id: pb_account_id,
            amount,
            amount_to_self: take_self,
            amount_to_others: take_others,
            original_amount,
            remaining_refundable,
            status: row_status,
            correlation_id: refund_correlation_id,
            created_at: chrono::Utc::now(),
        })
    }

    pub async fn post_refund(
        &self,
        pb_account_id: Uuid,
        refund_id: Uuid,
    ) -> Result<RefundResult, AppError> {
        self.resolve_refund(pb_account_id, refund_id, HoldAction::Post)
            .await
    }

    pub async fn void_refund(
        &self,
        pb_account_id: Uuid,
        refund_id: Uuid,
    ) -> Result<RefundResult, AppError> {
        self.resolve_refund(pb_account_id, refund_id, HoldAction::Void)
            .await
    }

    /// Posts or voids a pending refund. Each leg is its own TigerBeetle transfer,
    /// so each row takes the state TigerBeetle reports for its leg. Posted
    /// refunds are `settled`, like the payments they undo.
    ///
    /// The pending legs go to TigerBeetle as one linked batch, so they end in
    /// the same state. Legs left half resolved before this rule existed can
    /// still disagree; a warning is logged when they do.
    ///
    /// The rows are checked before the account: a repeat of what was already
    /// applied answers with the refund, and legs that went the other way
    /// answer 409, whatever the account's status now.
    async fn resolve_refund(
        &self,
        pb_account_id: Uuid,
        refund_id: Uuid,
        action: HoldAction,
    ) -> Result<RefundResult, AppError> {
        // Lock the refund rows so concurrent post/void calls serialise here.
        let mut tx = self.transaction_repo.pool().begin().await?;
        let rows = self
            .transaction_repo
            .find_by_correlation_id_for_update(&mut tx, refund_id)
            .await?;
        if rows.is_empty() || !rows.iter().all(|r| is_refund_leg_of(r, pb_account_id)) {
            return Err(AppError::TransactionNotFound(refund_id.to_string()));
        }
        let statuses: Vec<TransactionStatus> = rows.iter().map(|r| r.status).collect();
        match check_rows(&statuses, action, TransactionStatus::Settled) {
            RowCheck::AlreadyDone => {
                tx.commit().await?;
                return self.current_refund(pb_account_id, refund_id).await;
            }
            RowCheck::Conflict => {
                return Err(AppError::TransactionNotPending(refund_id.to_string()))
            }
            RowCheck::Pending => self.check_hold_resolution(pb_account_id).await?,
        }

        let outcome = self.resolve_refund_legs(&mut tx, &rows, action).await?;
        tx.commit().await?;

        let legs_differ = outcome
            .statuses
            .split_first()
            .is_some_and(|(first, rest)| rest.iter().any(|s| s != first));
        if legs_differ {
            tracing::warn!(
                refund_id = %refund_id,
                statuses = ?outcome.statuses,
                "refund legs ended in different states"
            );
        }
        if outcome.conflict {
            return Err(AppError::TransactionNotPending(refund_id.to_string()));
        }
        self.current_refund(pb_account_id, refund_id).await
    }

    /// Post and void of a refund still pending need a PB account that allows
    /// them (not closed).
    async fn check_hold_resolution(&self, pb_account_id: Uuid) -> Result<(), AppError> {
        self.account_repo
            .get_account(pb_account_id)
            .await?
            .status
            .check(pb_account_id, AccountUse::HoldResolution)
            .map_err(AppError::PbAccountNotActive)
    }

    /// The refund `refund_id` as its rows stand now.
    async fn current_refund(
        &self,
        pb_account_id: Uuid,
        refund_id: Uuid,
    ) -> Result<RefundResult, AppError> {
        let rows = self
            .transaction_repo
            .find_by_correlation_id(refund_id)
            .await?;
        self.build_refund_result_from_rows(pb_account_id, refund_id, &rows)
            .await
    }

    /// Posts or voids a refund's pending legs as one linked TigerBeetle batch
    /// (`resolve_holds`) and writes the state TigerBeetle reports to each
    /// leg's row in `tx`.
    async fn resolve_refund_legs(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        rows: &[TransactionRecord],
        action: HoldAction,
    ) -> Result<RefundLegsOutcome, AppError> {
        // Every pending refund leg is a TigerBeetle hold. A leg without one
        // can't be resolved safely, so refuse before asking TigerBeetle about
        // any leg (the caller's transaction rolls back).
        if let Some(r) = rows
            .iter()
            .find(|r| r.status == TransactionStatus::Pending && r.tb_transfer_id == 0)
        {
            return Err(AppError::DatabaseError(format!(
                "refund leg {} has no TigerBeetle transfer",
                r.id
            )));
        }

        let pending: Vec<&TransactionRecord> = rows
            .iter()
            .filter(|r| r.status == TransactionStatus::Pending)
            .collect();
        let tb_ids: Vec<u128> = pending.iter().map(|r| r.tb_transfer_id).collect();
        let resolutions = resolve_holds(&self.ledger_repo, &tb_ids, action).await?;

        let mut conflict = false;
        let mut written: Vec<(Uuid, TransactionStatus)> = Vec::with_capacity(pending.len());
        for (row, resolution) in pending.iter().zip(resolutions) {
            let update = plan_hold_update(action, resolution, TransactionStatus::Settled);
            self.transaction_repo
                .update_status_in_tx(tx, row.id, update.row_status)
                .await?;
            conflict |= update.conflict;
            written.push((row.id, update.row_status));
        }
        let statuses = rows
            .iter()
            .map(|r| {
                written
                    .iter()
                    .find(|(id, _)| *id == r.id)
                    .map_or(r.status, |(_, status)| *status)
            })
            .collect();
        Ok(RefundLegsOutcome { statuses, conflict })
    }

    /// Returns the refund an idempotency key already made, if this request
    /// matches it. Refuses the key if it was used for anything else.
    async fn replay_refund(
        &self,
        existing: TransactionRecord,
        pb_account_id: Uuid,
        original_payment_id: Uuid,
        amount: u64,
        key: &str,
    ) -> Result<RefundResult, AppError> {
        let reverses_id = ensure_refund_row(&existing, TransactionType::Payment, key)?;
        let refund_id = existing.correlation_id.unwrap_or(existing.id);
        let refund_rows = self
            .transaction_repo
            .find_by_correlation_id(refund_id)
            .await?;
        let original_row = self.transaction_repo.get_transaction(reverses_id).await?;
        let stored_original = original_row.correlation_id.unwrap_or(original_row.id);
        let stored_amount: u64 = refund_rows.iter().map(|r| r.amount).sum();

        check_replay(
            &ReplayFingerprint::refund(
                TransactionType::Payment,
                AccountKind::Pb,
                existing.account_id,
                stored_original,
                stored_amount,
            ),
            &ReplayFingerprint::refund(
                TransactionType::Payment,
                AccountKind::Pb,
                pb_account_id,
                original_payment_id,
                amount,
            ),
            key,
        )?;
        self.build_refund_result_from_rows(pb_account_id, refund_id, &refund_rows)
            .await
    }

    async fn build_refund_result_from_rows(
        &self,
        pb_account_id: Uuid,
        refund_id: Uuid,
        rows: &[TransactionRecord],
    ) -> Result<RefundResult, AppError> {
        let amount_to_self: u64 = rows
            .iter()
            .filter(|r| r.pool.as_deref() == Some("self"))
            .map(|r| r.amount)
            .sum();
        let amount_to_others: u64 = rows
            .iter()
            .filter(|r| r.pool.as_deref() == Some("others"))
            .map(|r| r.amount)
            .sum();
        let total_amount = amount_to_self + amount_to_others;

        // Derive original_payment_id and original_amount via reverses_transaction_id.
        let reverses_id = rows
            .first()
            .and_then(|r| r.reverses_transaction_id)
            .ok_or_else(|| {
                AppError::DatabaseError("refund row missing reverses_transaction_id".into())
            })?;
        let original_row = self.transaction_repo.get_transaction(reverses_id).await?;
        let original_payment_id = original_row.correlation_id.unwrap_or(original_row.id);
        let originals = self
            .transaction_repo
            .find_by_correlation_id(original_payment_id)
            .await?;
        let original_amount: u64 = originals.iter().map(|r| r.amount).sum();

        let mut total_refunded: u64 = 0;
        for o in &originals {
            total_refunded += self.transaction_repo.sum_refunds_of(o.id).await?;
        }
        let remaining_refundable = original_amount.saturating_sub(total_refunded);

        let status = rows
            .first()
            .map(|r| r.status)
            .unwrap_or(TransactionStatus::Settled);
        let created_at = rows
            .first()
            .map(|r| r.created_at)
            .unwrap_or_else(chrono::Utc::now);

        Ok(RefundResult {
            refund_id,
            original_payment_id,
            account_id: pb_account_id,
            amount: total_amount,
            amount_to_self,
            amount_to_others,
            original_amount,
            remaining_refundable,
            status,
            correlation_id: refund_id,
            created_at,
        })
    }

    async fn execute_transfer(
        &self,
        account: &crate::domain::account::PurposeBoundAccount,
        split: &PaymentSplit,
    ) -> Result<(), AppError> {
        if split.from_others > 0 && split.from_self > 0 {
            self.ledger_repo
                .create_linked_transfers(
                    account.tb_others_account_id,
                    account.tb_self_account_id,
                    MERCHANT_SETTLEMENT_TB_ID,
                    split.from_others,
                    split.from_self,
                    PAYMENT_TRANSFER_CODE,
                )
                .await
        } else if split.from_others > 0 {
            self.ledger_repo
                .create_transfer(
                    account.tb_others_account_id,
                    MERCHANT_SETTLEMENT_TB_ID,
                    split.from_others,
                    PAYMENT_TRANSFER_CODE,
                )
                .await
        } else {
            self.ledger_repo
                .create_transfer(
                    account.tb_self_account_id,
                    MERCHANT_SETTLEMENT_TB_ID,
                    split.from_self,
                    PAYMENT_TRANSFER_CODE,
                )
                .await
        }
    }
}

pub struct PaymentResult {
    pub payment_id: Uuid,
    pub account_id: Uuid,
    pub amount: u64,
    pub from_others: u64,
    pub from_self: u64,
    pub merchant_id: String,
    pub merchant_mcc: String,
    pub gateway_ref: Option<String>,
}

pub struct RefundResult {
    pub refund_id: Uuid,
    pub original_payment_id: Uuid,
    pub account_id: Uuid,
    pub amount: u64,
    pub amount_to_self: u64,
    pub amount_to_others: u64,
    pub original_amount: u64,
    pub remaining_refundable: u64,
    pub status: crate::domain::transaction::TransactionStatus,
    pub correlation_id: Uuid,
    pub created_at: chrono::DateTime<chrono::Utc>,
}
