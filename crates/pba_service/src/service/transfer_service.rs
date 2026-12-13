#![allow(dead_code)]

use std::sync::Arc;
use uuid::Uuid;

use crate::domain::account::{AccountUse, PurposeBoundAccount};
use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{
    TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};
use crate::domain::transfer::TransferLegs;
use crate::error::AppError;
use crate::repository::ledger_repo::{LedgerRepo, INTERNAL_TRANSFER_REVERSAL_CODE};
use crate::repository::normal_account_repo::NormalAccountRepo;
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::hold::{check_row, plan_hold_update, resolve_hold, HoldAction, RowCheck};
use crate::service::idempotency::{
    check_replay, committed_row_or, ensure_refund_row, ReplayFingerprint,
};
use crate::service::reversal;

const MAX_RETRIES: u32 = 3;

pub struct TransferService {
    pub normal_account_repo: Arc<NormalAccountRepo>,
    pub pb_account_repo: Arc<PbAccountRepo>,
    pub ledger_repo: Arc<LedgerRepo>,
    pub transaction_repo: Arc<TransactionRepo>,
    pub default_timeout_seconds: u32,
}

#[derive(Debug, Clone)]
pub struct TransferResult {
    pub source_txn_id: Uuid,
    pub destination_txn_id: Uuid,
    pub source_account_id: Uuid,
    pub destination_account_id: Uuid,
    pub amount: u64,
    pub status: TransactionStatus,
    pub correlation_id: Uuid,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ReversalResult {
    pub reversal_id: Uuid,            // normal-side reversal row id
    pub original_transfer_id: Uuid,   // T_src.id of the original
    pub source_account_id: Uuid,      // the normal account being credited
    pub destination_account_id: Uuid, // the PB account being debited
    pub amount: u64,
    pub original_amount: u64,
    /// What is left to reverse after this reversal; for a replay, what is
    /// left now.
    pub remaining_reversible: u64,
    pub status: TransactionStatus,
    pub correlation_id: Uuid,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl TransferService {
    pub fn new(
        normal_account_repo: Arc<NormalAccountRepo>,
        pb_account_repo: Arc<PbAccountRepo>,
        ledger_repo: Arc<LedgerRepo>,
        transaction_repo: Arc<TransactionRepo>,
        default_timeout_seconds: u32,
    ) -> Self {
        Self {
            normal_account_repo,
            pb_account_repo,
            ledger_repo,
            transaction_repo,
            default_timeout_seconds,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn transfer(
        &self,
        source_normal_id: Uuid,
        destination_pb_id: Uuid,
        amount: u64,
        pending: bool,
        gateway_ref: Option<&str>,
        timeout_seconds: Option<u32>,
        description: Option<&str>,
        idempotency_key: Option<&str>,
    ) -> Result<TransferResult, AppError> {
        // Idempotency replay
        if let Some(key) = idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key(AccountKind::Normal, source_normal_id, key)
                .await?
            {
                return self
                    .replay_transfer(existing, source_normal_id, destination_pb_id)
                    .await;
            }
        }

        let recorded = self
            .record_transfer(
                source_normal_id,
                destination_pb_id,
                amount,
                pending,
                gateway_ref,
                timeout_seconds,
                description,
                idempotency_key,
            )
            .await;
        match (recorded, idempotency_key) {
            (Err(error), Some(key)) => {
                let existing = committed_row_or(
                    &self.transaction_repo,
                    AccountKind::Normal,
                    source_normal_id,
                    key,
                    error,
                )
                .await?;
                self.replay_transfer(existing, source_normal_id, destination_pb_id)
                    .await
            }
            (recorded, _) => recorded,
        }
    }

    /// The transfer a replayed key returns: both legs of the transfer whose
    /// source row carries the key.
    async fn replay_transfer(
        &self,
        existing: TransactionRecord,
        source_normal_id: Uuid,
        destination_pb_id: Uuid,
    ) -> Result<TransferResult, AppError> {
        let correlation_id = existing.correlation_id.ok_or_else(|| {
            AppError::DatabaseError("transfer source row missing correlation_id".to_string())
        })?;
        let legs = self
            .transaction_repo
            .find_by_correlation_id(correlation_id)
            .await?;
        if legs.len() != 2 {
            return Err(AppError::DatabaseError(
                "transfer correlation has != 2 legs".to_string(),
            ));
        }
        Ok(self.legs_to_result(&legs, source_normal_id, destination_pb_id))
    }

    /// Records a new transfer. On an error, the caller looks the idempotency
    /// key up again: a concurrent request may have committed it meanwhile.
    #[allow(clippy::too_many_arguments)]
    async fn record_transfer(
        &self,
        source_normal_id: Uuid,
        destination_pb_id: Uuid,
        amount: u64,
        pending: bool,
        gateway_ref: Option<&str>,
        timeout_seconds: Option<u32>,
        description: Option<&str>,
        idempotency_key: Option<&str>,
    ) -> Result<TransferResult, AppError> {
        let source = self
            .normal_account_repo
            .get_account(source_normal_id)
            .await?;
        let destination = self.pb_account_repo.get_account(destination_pb_id).await?;

        source
            .status
            .check(source_normal_id, AccountUse::Spending)
            .map_err(AppError::NormalAccountNotActive)?;
        destination
            .status
            .check(destination_pb_id, AccountUse::MoneyIn)
            .map_err(AppError::PbAccountNotActive)?;

        let mut last_err = None;
        for attempt in 0..MAX_RETRIES {
            if attempt > 0 {
                tracing::info!(
                    source_normal_id = %source_normal_id,
                    attempt,
                    "retrying transfer with fresh balance"
                );
            }

            let balance = self
                .ledger_repo
                .get_single_balance(source.tb_account_id)
                .await?;
            if balance.available() < amount {
                return Err(AppError::InsufficientFunds {
                    requested: amount,
                    available: balance.available(),
                });
            }

            let legs = TransferLegs::new();
            let mut tx = self.transaction_repo.pool().begin().await?;

            let source_status = if pending {
                TransactionStatus::Pending
            } else {
                TransactionStatus::Posted
            };
            let timeout = if pending {
                Some(timeout_seconds.unwrap_or(self.default_timeout_seconds))
            } else {
                None
            };

            // Source-side row (normal account, outbound transfer)
            self.transaction_repo
                .insert_in_tx(
                    &mut tx,
                    legs.source_txn_id,
                    source_normal_id,
                    AccountKind::Normal,
                    TransactionType::Transfer,
                    source_status,
                    amount,
                    None,
                    TransactionDirection::Outbound,
                    None,
                    None,
                    gateway_ref,
                    timeout,
                    None,
                    None,
                    description,
                    Some("trust"),
                    0,
                    idempotency_key,
                    Some(legs.correlation_id),
                    None,
                )
                .await?;

            // Destination-side row (PB account, inbound deposit, others pool, funding_type=trust)
            self.transaction_repo
                .insert_in_tx(
                    &mut tx,
                    legs.destination_txn_id,
                    destination_pb_id,
                    AccountKind::Pb,
                    TransactionType::Deposit,
                    source_status,
                    amount,
                    Some("others"),
                    TransactionDirection::Inbound,
                    None,
                    None,
                    gateway_ref,
                    timeout,
                    None,
                    None,
                    description,
                    Some("trust"),
                    0,
                    None,
                    Some(legs.correlation_id),
                    None,
                )
                .await?;

            // Execute the TB transfer
            let tb_result = if pending {
                self.ledger_repo
                    .create_pending_internal_transfer(
                        source.tb_account_id,
                        destination.tb_others_account_id,
                        amount,
                        timeout_seconds.unwrap_or(self.default_timeout_seconds),
                    )
                    .await
            } else {
                self.ledger_repo
                    .create_internal_transfer(
                        source.tb_account_id,
                        destination.tb_others_account_id,
                        amount,
                    )
                    .await
                    .map(|_| 0u128)
            };

            match tb_result {
                Ok(tb_transfer_id) => {
                    if pending && tb_transfer_id != 0 {
                        sqlx::query(
                            r#"UPDATE transactions
                               SET tb_transfer_id = $1::numeric, updated_at = now()
                               WHERE correlation_id = $2"#,
                        )
                        .bind(tb_transfer_id.to_string())
                        .bind(legs.correlation_id)
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| AppError::DatabaseError(e.to_string()))?;
                    }
                    tx.commit().await?;
                    let updated_legs = self
                        .transaction_repo
                        .find_by_correlation_id(legs.correlation_id)
                        .await?;
                    return Ok(self.legs_to_result(
                        &updated_legs,
                        source_normal_id,
                        destination_pb_id,
                    ));
                }
                Err(AppError::ExceedsBalance) => {
                    last_err = Some(AppError::ExceedsBalance);
                    // tx rolls back on drop
                }
                Err(e) => return Err(e),
            }
        }

        Err(last_err.unwrap_or(AppError::ExceedsBalance))
    }

    pub async fn post_transfer(
        &self,
        source_normal_id: Uuid,
        transfer_id: Uuid,
    ) -> Result<TransferResult, AppError> {
        self.resolve_transfer(source_normal_id, transfer_id, HoldAction::Post)
            .await
    }

    pub async fn void_transfer(
        &self,
        source_normal_id: Uuid,
        transfer_id: Uuid,
    ) -> Result<TransferResult, AppError> {
        self.resolve_transfer(source_normal_id, transfer_id, HoldAction::Void)
            .await
    }

    /// Posts or voids a pending transfer or reversal. Both legs share one
    /// TigerBeetle transfer, so both rows take the state TigerBeetle reports.
    /// A row on this account that isn't a transfer is reported as not found,
    /// the same rule the deposit routes apply to rows that aren't deposits.
    /// The accounts' status is checked only while the hold is still pending.
    async fn resolve_transfer(
        &self,
        source_normal_id: Uuid,
        transfer_id: Uuid,
        action: HoldAction,
    ) -> Result<TransferResult, AppError> {
        let source_row = self
            .transaction_repo
            .get_by_id(transfer_id, source_normal_id)
            .await?;
        if source_row.transaction_type != TransactionType::Transfer {
            return Err(AppError::TransactionNotFound(transfer_id.to_string()));
        }
        let correlation_id = source_row.correlation_id.ok_or_else(|| {
            AppError::DatabaseError("transfer source row missing correlation_id".to_string())
        })?;

        // The row first: a repeat answers whatever the accounts' status now.
        match check_row(source_row.status, action, TransactionStatus::Posted) {
            RowCheck::AlreadyDone => {
                return self
                    .transfer_result_for(correlation_id, source_normal_id)
                    .await
            }
            RowCheck::Conflict => {
                return Err(AppError::TransactionNotPending(transfer_id.to_string()))
            }
            RowCheck::Pending => {}
        }
        let legs = self
            .transaction_repo
            .find_by_correlation_id(correlation_id)
            .await?;
        self.check_hold_accounts(&legs).await?;

        let resolution = resolve_hold(&self.ledger_repo, source_row.tb_transfer_id, action).await?;
        let update = plan_hold_update(action, resolution, TransactionStatus::Posted);
        self.transaction_repo
            .update_status_by_correlation(correlation_id, update.row_status)
            .await?;
        if update.conflict {
            return Err(AppError::TransactionNotPending(transfer_id.to_string()));
        }
        self.transfer_result_for(correlation_id, source_normal_id)
            .await
    }

    /// Post and void of a pending transfer hold need both its accounts to
    /// allow them: a closed account on either side refuses.
    async fn check_hold_accounts(&self, legs: &[TransactionRecord]) -> Result<(), AppError> {
        for leg in legs {
            match leg.account_kind {
                AccountKind::Normal => {
                    let account = self.normal_account_repo.get_account(leg.account_id).await?;
                    account
                        .status
                        .check(leg.account_id, AccountUse::HoldResolution)
                        .map_err(AppError::NormalAccountNotActive)?;
                }
                AccountKind::Pb => {
                    let account = self.pb_account_repo.get_account(leg.account_id).await?;
                    account
                        .status
                        .check(leg.account_id, AccountUse::HoldResolution)
                        .map_err(AppError::PbAccountNotActive)?;
                }
            }
        }
        Ok(())
    }

    async fn transfer_result_for(
        &self,
        correlation_id: Uuid,
        source_normal_id: Uuid,
    ) -> Result<TransferResult, AppError> {
        let legs = self
            .transaction_repo
            .find_by_correlation_id(correlation_id)
            .await?;
        let dest_id = legs
            .iter()
            .find(|l| l.account_kind == AccountKind::Pb)
            .map(|l| l.account_id)
            .ok_or_else(|| AppError::DatabaseError("transfer missing pb leg".to_string()))?;
        Ok(self.legs_to_result(&legs, source_normal_id, dest_id))
    }

    fn legs_to_result(
        &self,
        legs: &[TransactionRecord],
        source_normal_id: Uuid,
        destination_pb_id: Uuid,
    ) -> TransferResult {
        let source_leg = legs
            .iter()
            .find(|l| l.account_kind == AccountKind::Normal)
            .expect("transfer correlation has a normal leg");
        let dest_leg = legs
            .iter()
            .find(|l| l.account_kind == AccountKind::Pb)
            .expect("transfer correlation has a pb leg");
        TransferResult {
            source_txn_id: source_leg.id,
            destination_txn_id: dest_leg.id,
            source_account_id: source_normal_id,
            destination_account_id: destination_pb_id,
            amount: source_leg.amount,
            status: source_leg.status,
            correlation_id: source_leg
                .correlation_id
                .expect("source leg has correlation_id"),
            created_at: source_leg.created_at,
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)]
    #[allow(clippy::too_many_arguments)]
    pub async fn reverse_transfer(
        &self,
        source_normal_id: Uuid,
        original_transfer_id: Uuid,
        amount: u64,
        pending: bool,
        timeout_seconds: Option<u32>,
        gateway_ref: Option<&str>,
        description: Option<&str>,
        idempotency_key: Option<&str>,
    ) -> Result<ReversalResult, AppError> {
        // Step 1: a key that is already committed replays without taking the
        // original's row lock.
        if let Some(key) = idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key(AccountKind::Normal, source_normal_id, key)
                .await?
            {
                return self
                    .replay_reversal(
                        existing,
                        source_normal_id,
                        original_transfer_id,
                        amount,
                        key,
                    )
                    .await;
            }
        }

        let recorded = self
            .record_reversal(
                source_normal_id,
                original_transfer_id,
                amount,
                pending,
                timeout_seconds,
                gateway_ref,
                description,
                idempotency_key,
            )
            .await;
        match (recorded, idempotency_key) {
            (Err(error), Some(key)) => {
                let existing = committed_row_or(
                    &self.transaction_repo,
                    AccountKind::Normal,
                    source_normal_id,
                    key,
                    error,
                )
                .await?;
                self.replay_reversal(
                    existing,
                    source_normal_id,
                    original_transfer_id,
                    amount,
                    key,
                )
                .await
            }
            (recorded, _) => recorded,
        }
    }

    /// Records a new reversal (steps 2 onwards). On an error, the caller
    /// looks the idempotency key up again: a concurrent request may have
    /// committed it meanwhile.
    #[allow(clippy::too_many_arguments)]
    async fn record_reversal(
        &self,
        source_normal_id: Uuid,
        original_transfer_id: Uuid,
        amount: u64,
        pending: bool,
        timeout_seconds: Option<u32>,
        gateway_ref: Option<&str>,
        description: Option<&str>,
        idempotency_key: Option<&str>,
    ) -> Result<ReversalResult, AppError> {
        // Step 2: load both accounts before taking the lock, so no query needs
        // a second pool connection while the lock is held. A transfer's legs
        // never change once written. Errors wait for step 7, so the checks on
        // the original still come first.
        let source = self.normal_account_repo.get_account(source_normal_id).await;
        let destination = self
            .reversal_destination(original_transfer_id, source_normal_id)
            .await;

        // Step 3: open a PG transaction and lock the original's normal-side
        // row. The lock is held until commit (after the TB transfer below), so
        // a concurrent reversal of the same transfer waits here instead of
        // racing the check on what is already reversed. Every query below runs
        // on this transaction's connection.
        let mut tx = self.transaction_repo.pool().begin().await?;
        let original = self
            .transaction_repo
            .get_by_id_for_update(&mut tx, original_transfer_id, source_normal_id)
            .await?;

        // Step 4: check the key again under the lock. A concurrent request with
        // the same key waits on the lock above until the first one commits,
        // then finds its key here. Roll back first, so the replay's reads don't
        // run while this connection holds the lock. A same-key request for a
        // different transfer locks another row; if it races this one, the
        // unique index on the key refuses the later insert, and
        // `reverse_transfer` replays the first request's row, which names
        // another transfer: `IdempotencyKeyConflict`.
        if let Some(key) = idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key_in_tx(&mut tx, AccountKind::Normal, source_normal_id, key)
                .await?
            {
                tx.rollback().await?;
                return self
                    .replay_reversal(
                        existing,
                        source_normal_id,
                        original_transfer_id,
                        amount,
                        key,
                    )
                    .await;
            }
        }

        // Step 5: the original must be the normal-side leg of a posted transfer.
        if original.account_kind != AccountKind::Normal
            || original.transaction_type != TransactionType::Transfer
            || original.direction != TransactionDirection::Outbound
        {
            return Err(AppError::TransferNotReversible(
                original_transfer_id.to_string(),
                "wrong_type".to_string(),
            ));
        }
        if original.status != TransactionStatus::Posted {
            return Err(AppError::TransferNotReversible(
                original_transfer_id.to_string(),
                "not_posted".to_string(),
            ));
        }
        if original.reverses_transaction_id.is_some() {
            return Err(AppError::TransferNotReversible(
                original_transfer_id.to_string(),
                "is_itself_a_reversal".to_string(),
            ));
        }

        // Step 6: what is left to reverse, summed under the lock. Pending and
        // posted reversals count; a voided one frees its amount.
        let already_reversed = self
            .transaction_repo
            .sum_reversals_of_in_tx(&mut tx, original.id)
            .await?;
        let remaining =
            reversal::remaining_after(original.id, original.amount, already_reversed, amount)?;

        // Step 7: the normal account must allow refunds in, the PB account
        // money out (both loaded in step 2).
        let source = source?;
        let destination = destination?;
        let destination_pb_id = destination.id;
        source
            .status
            .check(source_normal_id, AccountUse::RefundIn)
            .map_err(AppError::NormalAccountNotActive)?;
        destination
            .status
            .check(destination_pb_id, AccountUse::MoneyOut)
            .map_err(AppError::PbAccountNotActive)?;

        // Step 8: insert the two reversal rows under a fresh correlation_id, in
        // the locked transaction.
        let legs = TransferLegs::new();
        let pb_side_id = legs.source_txn_id;
        let normal_side_id = legs.destination_txn_id;
        let correlation_id = legs.correlation_id;

        let row_status = if pending {
            TransactionStatus::Pending
        } else {
            TransactionStatus::Posted
        };
        let timeout = if pending {
            Some(timeout_seconds.unwrap_or(self.default_timeout_seconds))
        } else {
            None
        };

        // PB-side debit row.
        self.transaction_repo
            .insert_in_tx(
                &mut tx,
                pb_side_id,
                destination_pb_id,
                AccountKind::Pb,
                TransactionType::Transfer,
                row_status,
                amount,
                Some("others"),
                TransactionDirection::Outbound,
                None,
                None,
                gateway_ref,
                timeout,
                None,
                None,
                description,
                Some("trust"),
                0,    // tb_transfer_id (filled in below when pending)
                None, // no idempotency key on the pb-side row
                Some(correlation_id),
                None, // reverses_transaction_id NULL on pb-side
            )
            .await?;

        // Normal-side credit row — carries the link back to the original.
        self.transaction_repo
            .insert_in_tx(
                &mut tx,
                normal_side_id,
                source_normal_id,
                AccountKind::Normal,
                TransactionType::Transfer,
                row_status,
                amount,
                None,
                TransactionDirection::Inbound,
                None,
                None,
                gateway_ref,
                timeout,
                None,
                None,
                description,
                Some("trust"),
                0,
                idempotency_key, // idempotency lives here, mirroring transfer()
                Some(correlation_id),
                Some(original_transfer_id), // <-- the link
            )
            .await?;

        // Step 9: Execute the TB transfer (code 410).
        let tb_result = if pending {
            self.ledger_repo
                .create_pending_transfer(
                    destination.tb_others_account_id,
                    source.tb_account_id,
                    amount,
                    INTERNAL_TRANSFER_REVERSAL_CODE,
                    timeout.expect("timeout populated when pending=true"),
                )
                .await
                .map(Some)
        } else {
            self.ledger_repo
                .create_internal_transfer_reversal(
                    destination.tb_others_account_id,
                    source.tb_account_id,
                    amount,
                )
                .await
                .map(|_| None)
        };

        match tb_result {
            Ok(maybe_tb_id) => {
                if let Some(tb_transfer_id) = maybe_tb_id {
                    if tb_transfer_id != 0 {
                        sqlx::query(
                            r#"UPDATE transactions
                               SET tb_transfer_id = $1::numeric, updated_at = now()
                               WHERE correlation_id = $2"#,
                        )
                        .bind(tb_transfer_id.to_string())
                        .bind(correlation_id)
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| AppError::DatabaseError(e.to_string()))?;
                    }
                }
                tx.commit().await?;
                let updated_legs = self
                    .transaction_repo
                    .find_by_correlation_id(correlation_id)
                    .await?;
                Ok(self.reversal_legs_to_result(
                    &updated_legs,
                    source_normal_id,
                    original.amount,
                    remaining,
                ))
            }
            Err(AppError::ExceedsBalance) => {
                // Roll back PG, fetch fresh balance, surface InsufficientFunds.
                drop(tx);
                let balance = self
                    .ledger_repo
                    .get_single_balance(destination.tb_others_account_id)
                    .await
                    .unwrap_or_default();
                Err(AppError::InsufficientFunds {
                    requested: amount,
                    available: balance.available(),
                })
            }
            Err(e) => Err(e),
        }
    }

    /// Returns the reversal an idempotency key already made, if this request
    /// matches it. Refuses the key if it was used for anything else. The key is
    /// stored on the normal-side reversal row, which links to the original.
    async fn replay_reversal(
        &self,
        existing: TransactionRecord,
        source_normal_id: Uuid,
        original_transfer_id: Uuid,
        amount: u64,
        key: &str,
    ) -> Result<ReversalResult, AppError> {
        let stored_original = ensure_refund_row(&existing, TransactionType::Transfer, key)?;
        check_replay(
            &ReplayFingerprint::refund(
                TransactionType::Transfer,
                AccountKind::Normal,
                existing.account_id,
                stored_original,
                existing.amount,
            ),
            &ReplayFingerprint::refund(
                TransactionType::Transfer,
                AccountKind::Normal,
                source_normal_id,
                original_transfer_id,
                amount,
            ),
            key,
        )?;

        let correlation_id = existing.correlation_id.ok_or_else(|| {
            AppError::DatabaseError("reversal source row missing correlation_id".to_string())
        })?;
        let legs = self
            .transaction_repo
            .find_by_correlation_id(correlation_id)
            .await?;
        if legs.len() != 2 {
            return Err(AppError::DatabaseError(
                "reversal correlation has != 2 legs".to_string(),
            ));
        }
        let original = self
            .transaction_repo
            .get_transaction(original_transfer_id)
            .await?;
        let reversals = self.transaction_repo.find_reversals_of(original.id).await?;
        Ok(self.reversal_legs_to_result(
            &legs,
            source_normal_id,
            original.amount,
            reversal::remaining_reversible(original.amount, &reversals),
        ))
    }

    /// The PB account a reversal of `original_transfer_id` debits: the account
    /// the transfer credited. Read without a lock: a transfer's legs never
    /// change once written.
    async fn reversal_destination(
        &self,
        original_transfer_id: Uuid,
        source_normal_id: Uuid,
    ) -> Result<PurposeBoundAccount, AppError> {
        let original = self
            .transaction_repo
            .get_by_id(original_transfer_id, source_normal_id)
            .await?;
        let correlation_id = original.correlation_id.ok_or_else(|| {
            AppError::DatabaseError("original transfer row missing correlation_id".to_string())
        })?;
        let legs = self
            .transaction_repo
            .find_by_correlation_id(correlation_id)
            .await?;
        let pb_leg = legs
            .iter()
            .find(|l| l.account_kind == AccountKind::Pb)
            .ok_or_else(|| {
                AppError::DatabaseError("original transfer missing pb leg".to_string())
            })?;
        self.pb_account_repo.get_account(pb_leg.account_id).await
    }

    fn reversal_legs_to_result(
        &self,
        legs: &[TransactionRecord],
        source_normal_id: Uuid,
        original_amount: u64,
        remaining_reversible: u64,
    ) -> ReversalResult {
        let normal_leg = legs
            .iter()
            .find(|l| l.account_kind == AccountKind::Normal)
            .expect("reversal correlation has a normal leg");
        let pb_leg = legs
            .iter()
            .find(|l| l.account_kind == AccountKind::Pb)
            .expect("reversal correlation has a pb leg");
        ReversalResult {
            reversal_id: normal_leg.id,
            original_transfer_id: normal_leg
                .reverses_transaction_id
                .expect("normal-side reversal row carries reverses_transaction_id"),
            source_account_id: source_normal_id,
            destination_account_id: pb_leg.account_id,
            amount: normal_leg.amount,
            original_amount,
            remaining_reversible,
            status: normal_leg.status,
            correlation_id: normal_leg
                .correlation_id
                .expect("reversal leg has correlation_id"),
            created_at: normal_leg.created_at,
        }
    }
}
