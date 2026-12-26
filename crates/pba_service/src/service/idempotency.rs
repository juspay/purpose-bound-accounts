//! Idempotency-key replays.
//!
//! The same key with the same request returns the first result. The same key
//! with a different request is refused with `IdempotencyKeyConflict`, which
//! names the first field that differs. A key is scoped to one account.
//!
//! Requests with the same key can arrive together. Each finds the key
//! unused and goes on to its own checks and insert. The first to insert its
//! row takes the key's lock until it commits, and the others fail: the unique
//! index on the key refuses their insert, before any money moves, or one of
//! their checks sees the balance or state the first request changed, which
//! can be before that request commits. A failed request with a key waits for
//! the key's lock, looks the key up again and replays the row it finds, as a
//! retry sent afterwards would (`committed_row_or_err`).

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{TransactionRecord, TransactionType};
use crate::error::AppError;
use crate::repository::transaction_repo::TransactionRepo;

/// What a create with `key` returns when it fails with `error`: the row a
/// concurrent request committed with the same key meanwhile, to replay, or
/// `error` when there is none. A request still writing a row with the key
/// finishes first (`TransactionRepo::wait_for_idempotency_key`). The failed
/// request's transaction is already dropped; sqlx rolls it back as its
/// connection returns to the pool, which frees its own hold on the key. So
/// waiting holds only this read's connection. A failed lookup is logged and
/// `error` is returned.
pub async fn committed_row_or_err(
    transactions: &TransactionRepo,
    account_kind: AccountKind,
    account_id: Uuid,
    key: &str,
    error: AppError,
) -> Result<TransactionRecord, AppError> {
    match transactions
        .wait_for_idempotency_key(account_kind, account_id, key)
        .await
    {
        Ok(Some(existing)) => {
            tracing::info!(
                transaction_id = %existing.id,
                account_kind = account_kind.as_str(),
                account_id = %account_id,
                error = %error,
                "A concurrent request committed the idempotency key first; replaying it"
            );
            Ok(existing)
        }
        Ok(None) => Err(error),
        Err(lookup) => {
            tracing::warn!(
                account_kind = account_kind.as_str(),
                account_id = %account_id,
                error = %error,
                lookup_error = %lookup,
                "Could not look the idempotency key up again after a failed request"
            );
            Err(error)
        }
    }
}

/// Rolls `tx` back and returns `error`, why its rows were refused, so a
/// caller that then looks the key up again (`committed_row_or_err`) holds
/// no connection. A failed rollback is logged, and dropping `tx` leaves the
/// rollback to the pool.
pub async fn roll_back(tx: PgTransaction<'_, Postgres>, error: AppError) -> AppError {
    if let Err(e) = tx.rollback().await {
        tracing::warn!(error = %e, refused_with = %error, "Failed to roll back refused rows");
    }
    error
}

/// What makes two requests "the same" for an idempotency key. `description`,
/// `gateway_ref`, `pending` and `timeout_seconds` are not part of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayFingerprint {
    pub transaction_type: TransactionType,
    pub account_kind: AccountKind,
    pub account_id: Uuid,
    /// For refunds and reversals: the transaction being undone.
    pub reference: Option<Uuid>,
    /// For multi-leg operations: the sum of the legs.
    pub amount: u64,
    /// Operation-specific fields (pool, destination, category …), in a fixed order.
    pub extra: Vec<(&'static str, String)>,
}

impl ReplayFingerprint {
    /// A request that undoes `amount` of the earlier transaction `original` on
    /// one account: a payment refund, a deposit refund or a transfer
    /// reversal.
    pub fn refund(
        transaction_type: TransactionType,
        account_kind: AccountKind,
        account_id: Uuid,
        original: Uuid,
        amount: u64,
    ) -> Self {
        Self {
            transaction_type,
            account_kind,
            account_id,
            reference: Some(original),
            amount,
            extra: Vec::new(),
        }
    }
}

/// Ok when `requested` matches what the key was first used for.
pub fn check_replay(
    stored: &ReplayFingerprint,
    requested: &ReplayFingerprint,
    key: &str,
) -> Result<(), AppError> {
    match first_difference(stored, requested) {
        None => Ok(()),
        Some(field) => Err(AppError::key_reused(key, field)),
    }
}

fn first_difference(a: &ReplayFingerprint, b: &ReplayFingerprint) -> Option<&'static str> {
    if a.transaction_type != b.transaction_type {
        return Some("operation");
    }
    if a.account_kind != b.account_kind || a.account_id != b.account_id {
        return Some("account");
    }
    if a.reference != b.reference {
        return Some("original transaction");
    }
    if a.amount != b.amount {
        return Some("amount");
    }
    if let Some((x, _)) = a.extra.iter().zip(&b.extra).find(|(x, y)| x != y) {
        return Some(x.0);
    }
    if a.extra.len() != b.extra.len() {
        return Some("extra fields");
    }
    None
}

/// For operations that undo an earlier transaction (payment refunds, deposit
/// refunds and transfer reversals): a replayed key must belong to a row of
/// `expected_type` that undoes something. Returns the id of the transaction
/// that row undoes. Anything else (a deposit, a payment, a normal transfer)
/// means the key was used for a different operation.
pub fn ensure_refund_row(
    existing: &TransactionRecord,
    expected_type: TransactionType,
    key: &str,
) -> Result<Uuid, AppError> {
    match existing.reverses_transaction_id {
        Some(original) if existing.transaction_type == expected_type => Ok(original),
        _ => Err(AppError::IdempotencyKeyConflict(format!(
            "idempotency key '{key}' was already used for a different operation"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::destination::Destination;
    use crate::domain::transaction::{TransactionDirection, TransactionStatus};

    fn base() -> ReplayFingerprint {
        ReplayFingerprint::refund(
            TransactionType::Payment,
            AccountKind::Pb,
            Uuid::from_u128(1),
            Uuid::from_u128(2),
            500,
        )
    }

    fn conflict_message(requested: ReplayFingerprint) -> String {
        match check_replay(&base(), &requested, "k-1") {
            Err(AppError::IdempotencyKeyConflict(msg)) => msg,
            other => panic!("expected IdempotencyKeyConflict, got {other:?}"),
        }
    }

    #[test]
    fn same_request_replays() {
        assert!(check_replay(&base(), &base(), "k-1").is_ok());
    }

    #[test]
    fn different_amount_conflicts_and_says_so() {
        let msg = conflict_message(ReplayFingerprint {
            amount: 600,
            ..base()
        });
        assert!(msg.contains("'k-1'"), "{msg}");
        assert!(msg.contains("amount differs"), "{msg}");
    }

    #[test]
    fn different_original_conflicts() {
        let msg = conflict_message(ReplayFingerprint {
            reference: Some(Uuid::from_u128(3)),
            ..base()
        });
        assert!(msg.contains("original transaction differs"), "{msg}");
    }

    #[test]
    fn different_operation_conflicts() {
        let msg = conflict_message(ReplayFingerprint {
            transaction_type: TransactionType::Transfer,
            ..base()
        });
        assert!(msg.contains("operation differs"), "{msg}");
    }

    #[test]
    fn different_account_conflicts() {
        let msg = conflict_message(ReplayFingerprint {
            account_id: Uuid::from_u128(9),
            ..base()
        });
        assert!(msg.contains("account differs"), "{msg}");
    }

    #[test]
    fn different_account_kind_alone_conflicts_as_account() {
        let msg = conflict_message(ReplayFingerprint {
            account_kind: AccountKind::Normal,
            ..base()
        });
        assert!(msg.contains("account differs"), "{msg}");
    }

    #[test]
    fn different_number_of_extra_fields_conflicts() {
        let stored = ReplayFingerprint {
            extra: vec![("pool", "self".into())],
            ..base()
        };
        let requested = ReplayFingerprint {
            extra: vec![("pool", "self".into()), ("category", "x".into())],
            ..base()
        };
        match check_replay(&stored, &requested, "k-1") {
            Err(AppError::IdempotencyKeyConflict(msg)) => {
                assert!(msg.contains("extra fields differs"), "{msg}")
            }
            other => panic!("expected IdempotencyKeyConflict, got {other:?}"),
        }
    }

    #[test]
    fn different_extra_field_is_named() {
        let stored = ReplayFingerprint {
            extra: vec![("pool", "self".into())],
            ..base()
        };
        let requested = ReplayFingerprint {
            extra: vec![("pool", "others".into())],
            ..base()
        };
        match check_replay(&stored, &requested, "k-1") {
            Err(AppError::IdempotencyKeyConflict(msg)) => assert!(msg.contains("pool differs")),
            other => panic!("expected IdempotencyKeyConflict, got {other:?}"),
        }
    }

    fn row(transaction_type: TransactionType, reverses: Option<Uuid>) -> TransactionRecord {
        TransactionRecord {
            id: Uuid::from_u128(10),
            account_id: Uuid::from_u128(1),
            account_kind: AccountKind::Pb,
            transaction_type,
            status: TransactionStatus::Settled,
            amount: 500,
            pool: Some("others".into()),
            direction: TransactionDirection::Inbound,
            source_ifsc: None,
            source_account: None,
            gateway_ref: None,
            timeout_seconds: None,
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: None,
            tb_transfer_id: 0,
            idempotency_key: Some("k-1".into()),
            correlation_id: Some(Uuid::from_u128(11)),
            reverses_transaction_id: reverses,
            destination: Destination::default(),
            category: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn refund_row_of_the_expected_type_is_accepted() {
        let r = row(TransactionType::Payment, Some(Uuid::from_u128(2)));
        assert_eq!(
            ensure_refund_row(&r, TransactionType::Payment, "k-1").ok(),
            Some(Uuid::from_u128(2))
        );
    }

    #[test]
    fn row_that_undoes_nothing_is_another_operation() {
        let r = row(TransactionType::Payment, None);
        assert!(matches!(
            ensure_refund_row(&r, TransactionType::Payment, "k-1"),
            Err(AppError::IdempotencyKeyConflict(msg)) if msg.contains("different operation")
        ));
    }

    #[test]
    fn row_of_another_type_is_another_operation() {
        let r = row(TransactionType::Deposit, Some(Uuid::from_u128(2)));
        assert!(matches!(
            ensure_refund_row(&r, TransactionType::Payment, "k-1"),
            Err(AppError::IdempotencyKeyConflict(_))
        ));
    }
}
