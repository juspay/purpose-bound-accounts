//! Reversals of normal → PB transfers: money goes back from the PB account's
//! others pool to the normal account, in one or more parts, up to the
//! transfer's amount. The flow is split by step: this file loads, locks and
//! checks, and replays a key; `write` inserts the rows and moves the money;
//! `rules` says what may be reversed and how much is left.

mod rules;
mod write;

pub use rules::remaining_reversible;

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use crate::domain::account::{AccountUse, PurposeBoundAccount};
use crate::domain::account_kind::AccountKind;
use crate::domain::normal_account::NormalAccount;
use crate::domain::transaction::{TransactionRecord, TransactionStatus, TransactionType};
use crate::error::AppError;
use crate::service::idempotency::{
    check_replay, committed_row_or, ensure_refund_row, ReplayFingerprint,
};
use crate::service::transfer_service::TransferService;
use rules::{check_reversible, remaining_after};

#[derive(Debug, Clone)]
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

/// One reversal request, as `reverse_transfer` takes it.
struct Request<'a> {
    source_normal_id: Uuid,
    original_transfer_id: Uuid,
    amount: u64,
    pending: bool,
    timeout_seconds: Option<u32>,
    gateway_ref: Option<&'a str>,
    description: Option<&'a str>,
    idempotency_key: Option<&'a str>,
}

/// The accounts a reversal moves money between: it credits the normal
/// account (`source`, the original transfer's source) and debits the PB
/// account the original transfer credited (`destination`).
struct Accounts {
    source: NormalAccount,
    destination: PurposeBoundAccount,
}

/// What the checks under the original's row lock found.
enum Locked {
    /// The request's key was committed while it waited for the lock.
    Replay(TransactionRecord),
    /// The reversal may go ahead.
    Ready {
        accounts: Accounts,
        original_amount: u64,
        /// What is left to reverse after this reversal.
        remaining: u64,
    },
}

impl TransferService {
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
        let request = Request {
            source_normal_id,
            original_transfer_id,
            amount,
            pending,
            timeout_seconds,
            gateway_ref,
            description,
            idempotency_key,
        };

        // Step 1: a key that is already committed replays without taking the
        // original's row lock.
        if let Some(key) = request.idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key(AccountKind::Normal, source_normal_id, key)
                .await?
            {
                return self.replay_reversal(existing, &request).await;
            }
        }

        let accounts = self.load_accounts(&request).await;
        let reversed = self.reverse_under_lock(&request, accounts).await;
        match (reversed, request.idempotency_key) {
            (Err(error), Some(key)) => {
                let existing = committed_row_or(
                    &self.transaction_repo,
                    AccountKind::Normal,
                    source_normal_id,
                    key,
                    error,
                )
                .await?;
                self.replay_reversal(existing, &request).await
            }
            (reversed, _) => reversed,
        }
    }

    /// Steps 3 to 9, under the original's row lock, which is held until
    /// commit (after the TB transfer), so a concurrent reversal of the same
    /// transfer waits instead of racing the check on what is left. Every
    /// query until commit runs on this transaction's connection. On an
    /// error, `reverse_transfer` looks the idempotency key up again: a
    /// concurrent request may have committed it meanwhile.
    async fn reverse_under_lock(
        &self,
        request: &Request<'_>,
        accounts: Result<Accounts, AppError>,
    ) -> Result<ReversalResult, AppError> {
        let mut tx = self.transaction_repo.pool().begin().await?;
        let (accounts, original_amount, remaining) =
            match self.lock_and_check(&mut tx, request, accounts).await? {
                Locked::Replay(existing) => {
                    // Roll back first, so the replay's reads don't run while
                    // this connection holds the lock.
                    tx.rollback().await?;
                    return self.replay_reversal(existing, request).await;
                }
                Locked::Ready {
                    accounts,
                    original_amount,
                    remaining,
                } => (accounts, original_amount, remaining),
            };

        // Steps 8 and 9: the rows, the TB transfer, then commit.
        let correlation_id = self.write_reversal(tx, request, &accounts).await?;
        let legs = self
            .transaction_repo
            .find_by_correlation_id(correlation_id)
            .await?;
        Ok(reversal_result(
            &legs,
            request.source_normal_id,
            original_amount,
            remaining,
        ))
    }

    /// Step 2: both accounts, found before the lock, so no query needs a
    /// second pool connection while the lock is held. The PB account comes
    /// from the original's legs, which never change once written. Errors wait
    /// for step 7, so the checks on the original still come first; step 7
    /// reads both accounts again, on the locked connection, for their status.
    async fn load_accounts(&self, request: &Request<'_>) -> Result<Accounts, AppError> {
        let source = self
            .normal_account_repo
            .get_account(request.source_normal_id)
            .await;
        let destination = self
            .reversal_destination(request.original_transfer_id, request.source_normal_id)
            .await;
        Ok(Accounts {
            source: source?,
            destination: destination?,
        })
    }

    /// Steps 3 to 7, in `tx`: lock the original's normal-side row, look for
    /// the key again, check the original, what is left to reverse and the
    /// accounts' status.
    async fn lock_and_check(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        request: &Request<'_>,
        accounts: Result<Accounts, AppError>,
    ) -> Result<Locked, AppError> {
        // Step 3: lock the original.
        let original = self
            .transaction_repo
            .get_by_id_for_update(tx, request.original_transfer_id, request.source_normal_id)
            .await?;

        // Step 4: the key again, under the lock.
        if let Some(existing) = self.key_committed_meanwhile(tx, request).await? {
            return Ok(Locked::Replay(existing));
        }

        // Step 5: the original must be the normal-side leg of a posted transfer.
        check_reversible(&original)?;

        // Step 6: what is left to reverse, summed under the lock.
        let already_reversed = self
            .transaction_repo
            .sum_reversals_of_in_tx(tx, original.id)
            .await?;
        let remaining = remaining_after(
            original.id,
            original.amount,
            already_reversed,
            request.amount,
        )?;

        // Step 7: the accounts as they are now, read on this connection under
        // the lock, so a status change made while this request waited counts.
        let accounts = self.reread_accounts(tx, accounts?).await?;
        check_accounts(&accounts)?;
        Ok(Locked::Ready {
            accounts,
            original_amount: original.amount,
            remaining,
        })
    }

    /// `accounts` read again on `tx`'s connection.
    async fn reread_accounts(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        accounts: Accounts,
    ) -> Result<Accounts, AppError> {
        let source = self
            .normal_account_repo
            .get_account_in_tx(tx, accounts.source.id)
            .await?;
        let destination = self
            .pb_account_repo
            .get_account_in_tx(tx, accounts.destination.id)
            .await?;
        Ok(Accounts {
            source,
            destination,
        })
    }

    /// The row the request's key made, if a concurrent request with the same
    /// key committed it while this one waited for the lock. A same-key
    /// request for a different transfer locks another row; if it races this
    /// one, the unique index on the key refuses the later insert, and
    /// `reverse_transfer` replays the first request's row, which names
    /// another transfer: `IdempotencyKeyConflict`.
    async fn key_committed_meanwhile(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        request: &Request<'_>,
    ) -> Result<Option<TransactionRecord>, AppError> {
        let Some(key) = request.idempotency_key else {
            return Ok(None);
        };
        self.transaction_repo
            .find_by_idempotency_key_in_tx(tx, AccountKind::Normal, request.source_normal_id, key)
            .await
    }

    /// Returns the reversal an idempotency key already made, if this request
    /// matches it. Refuses the key if it was used for anything else. The key is
    /// stored on the normal-side reversal row, which links to the original.
    /// Only a request with a key gets here.
    async fn replay_reversal(
        &self,
        existing: TransactionRecord,
        request: &Request<'_>,
    ) -> Result<ReversalResult, AppError> {
        let key = request.idempotency_key.unwrap_or_default();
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
                request.source_normal_id,
                request.original_transfer_id,
                request.amount,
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
            .get_transaction(request.original_transfer_id)
            .await?;
        let reversals = self.transaction_repo.find_reversals_of(original.id).await?;
        Ok(reversal_result(
            &legs,
            request.source_normal_id,
            original.amount,
            remaining_reversible(original.amount, &reversals),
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
}

/// The normal account must allow refunds in, the PB account money out.
fn check_accounts(accounts: &Accounts) -> Result<(), AppError> {
    accounts
        .source
        .status
        .check(accounts.source.id, AccountUse::RefundIn)
        .map_err(AppError::NormalAccountNotActive)?;
    accounts
        .destination
        .status
        .check(accounts.destination.id, AccountUse::MoneyOut)
        .map_err(AppError::PbAccountNotActive)
}

/// The result for a reversal's two legs.
fn reversal_result(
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
