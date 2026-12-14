use std::sync::Arc;
use uuid::Uuid;

use crate::domain::account::AccountUse;
use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{
    TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};
use crate::domain::transfer::{TransferKind, TransferLegs};
use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::normal_account_repo::NormalAccountRepo;
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::hold::{check_row, plan_hold_update, resolve_hold, HoldAction, RowCheck};
use crate::service::idempotency::committed_row_or;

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
    /// Only the normal account's own legs go through these routes: a normal
    /// → PB transfer's source row and a reversal's normal-side row. Any
    /// other row, a transfer to a normal account's included, is reported as
    /// not found, the rule the deposit routes apply to rows that aren't
    /// deposits.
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
        if !TransferKind::uses_normal_account_routes(&source_row) {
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
}
