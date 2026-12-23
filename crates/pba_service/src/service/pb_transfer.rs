//! What a transfer from a PB account to a normal account is: the request,
//! the result and the replay check. The flow is in
//! `service::pb_transfer_service`.
//!
//! A transfer debits one pool of the PB account, the caller's choice, and
//! credits a normal account: TigerBeetle code 420, for holds and transfers
//! made at once alike. It is two `transfer` rows sharing a `correlation_id`:
//! the PB-side row (`outbound`, the pool, the idempotency key; its id is the
//! transfer's id) and the normal-side row (`inbound`, linked to nothing).
//! `category` is on both; `funding_type` on neither. Both rows record the
//! TigerBeetle transfer's id.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::domain::account_kind::AccountKind;
use crate::domain::pool::PoolType;
use crate::domain::transaction::{
    Settlement, TransactionRecord, TransactionStatus, TransactionType,
};
use crate::domain::transfer::{LegPair, TransferKind};
use crate::error::AppError;
use crate::service::deposit_refund::{check_description, MAX_DESCRIPTION_CHARS};
use crate::service::idempotency::{check_replay, ReplayFingerprint};

/// A transfer to a normal account a caller asks for.
#[derive(Debug, Clone)]
pub struct NewPbTransfer<'a> {
    pub destination_normal_account_id: Uuid,
    pub pool: PoolType,
    pub amount: u64,
    /// Free text stored on both rows; PBA never interprets it.
    pub category: Option<&'a str>,
    /// At once, or behind a hold (`Settlement::try_new`).
    pub settlement: Settlement,
    pub description: Option<&'a str>,
    pub gateway_ref: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
}

impl NewPbTransfer<'_> {
    /// Refuses a zero amount, at once or as a hold, and a `category` or
    /// `description` over 256 characters (`Validation`, naming the field).
    pub fn validate(&self) -> Result<(), AppError> {
        if self.amount == 0 {
            return Err(AppError::Validation("amount must be positive".to_string()));
        }
        check_description(self.description)?;
        if self
            .category
            .is_some_and(|c| c.chars().count() > MAX_DESCRIPTION_CHARS)
        {
            return Err(AppError::Validation(format!(
                "category must be \u{2264} {MAX_DESCRIPTION_CHARS} chars"
            )));
        }
        Ok(())
    }
}

/// A transfer to a normal account as the API and the admin return it.
#[derive(Debug, Clone, PartialEq)]
pub struct PbTransferResult {
    /// The PB-side row's id: post or void the transfer with it.
    pub transfer_id: Uuid,
    pub source_account_id: Uuid,
    pub destination_account_id: Uuid,
    pub pool: PoolType,
    pub amount: u64,
    pub category: Option<String>,
    /// `pending`, `posted` or `voided`.
    pub status: TransactionStatus,
    pub correlation_id: Uuid,
    pub created_at: DateTime<Utc>,
}

/// What a read of the legs of a transfer to a normal account answers when
/// the rows are no such transfer.
fn not_a_transfer() -> AppError {
    AppError::DatabaseError("rows are not a transfer to a normal account".to_string())
}

/// The transfer `legs` record. Anything but the legs of a transfer to a
/// normal account is a `DatabaseError`: callers pass only rows they found to
/// be one.
impl TryFrom<LegPair> for PbTransferResult {
    type Error = AppError;

    fn try_from(legs: LegPair) -> Result<Self, AppError> {
        if legs.kind() != Some(TransferKind::PbToNormal) {
            return Err(not_a_transfer());
        }
        let LegPair { normal, pb } = legs;
        Ok(Self {
            transfer_id: pb.id,
            source_account_id: pb.account_id,
            destination_account_id: normal.account_id,
            pool: pb
                .pool
                .as_deref()
                .and_then(|pool| pool.parse().ok())
                .ok_or_else(not_a_transfer)?,
            amount: pb.amount,
            category: pb.category,
            status: pb.status,
            correlation_id: pb.correlation_id.ok_or_else(not_a_transfer)?,
            created_at: pb.created_at,
        })
    }
}

/// The legs of the transfer to a normal account `transfer_id`, from the
/// rows sharing its correlation id; `None` for the rows of anything else,
/// and when `transfer_id` is the normal-side row. Only the PB-side row
/// posts or voids the transfer.
pub fn transfer_legs(rows: Vec<TransactionRecord>, transfer_id: Uuid) -> Option<LegPair> {
    LegPair::try_from(rows)
        .ok()
        .filter(|legs| legs.kind() == Some(TransferKind::PbToNormal) && legs.pb.id == transfer_id)
}

/// Returns the transfer an idempotency key already made on `pb_account_id`
/// if `request` matches it: the same destination, pool, amount and
/// category. `pending`, the timeout, `description` and `gateway_ref` are
/// not compared. A key another operation used differs by its type.
/// Anything else is `IdempotencyKeyConflict`, naming the field. `existing`
/// is the row holding the key; `rows` the rows sharing its correlation_id
/// (`existing` alone when it has none).
pub fn replay(
    existing: &TransactionRecord,
    rows: Vec<TransactionRecord>,
    pb_account_id: Uuid,
    request: &NewPbTransfer<'_>,
    key: &str,
) -> Result<PbTransferResult, AppError> {
    let legs = LegPair::try_from(rows).map_err(|_| not_a_transfer());
    check_replay(
        &stored_fingerprint(existing, legs.as_ref().ok()),
        &requested_fingerprint(pb_account_id, request),
        key,
    )?;
    PbTransferResult::try_from(legs?)
}

/// What the row holding the key was, for the replay check. The destination
/// is the normal-side leg's account, when the row is a transfer's leg.
fn stored_fingerprint(row: &TransactionRecord, legs: Option<&LegPair>) -> ReplayFingerprint {
    let destination = legs
        .map(|legs| legs.normal.account_id.to_string())
        .unwrap_or_default();
    ReplayFingerprint {
        transaction_type: row.transaction_type,
        account_kind: row.account_kind,
        account_id: row.account_id,
        reference: row.reverses_transaction_id,
        amount: row.amount,
        extra: vec![
            ("destination", destination),
            ("pool", row.pool.clone().unwrap_or_default()),
            ("category", row.category.clone().unwrap_or_default()),
        ],
    }
}

/// What a transfer request is, for the replay check.
fn requested_fingerprint(pb_account_id: Uuid, request: &NewPbTransfer<'_>) -> ReplayFingerprint {
    ReplayFingerprint {
        transaction_type: TransactionType::Transfer,
        account_kind: AccountKind::Pb,
        account_id: pb_account_id,
        reference: None,
        amount: request.amount,
        extra: vec![
            (
                "destination",
                request.destination_normal_account_id.to_string(),
            ),
            ("pool", request.pool.as_str().to_string()),
            ("category", request.category.unwrap_or_default().to_string()),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::destination::Destination;
    use crate::domain::transaction::TransactionDirection;

    const PB: Uuid = Uuid::from_u128(1);
    const NORMAL: Uuid = Uuid::from_u128(2);
    const TRANSFER: Uuid = Uuid::from_u128(7);
    const CORRELATION: Uuid = Uuid::from_u128(9);

    fn leg(
        account_kind: AccountKind,
        account_id: Uuid,
        direction: TransactionDirection,
    ) -> TransactionRecord {
        TransactionRecord {
            id: Uuid::now_v7(),
            account_id,
            account_kind,
            transaction_type: TransactionType::Transfer,
            status: TransactionStatus::Posted,
            amount: 2000,
            pool: None,
            direction,
            source_ifsc: None,
            source_account: None,
            gateway_ref: Some("ref-1".into()),
            timeout_seconds: None,
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: None,
            tb_transfer_id: 11,
            idempotency_key: None,
            correlation_id: Some(CORRELATION),
            reverses_transaction_id: None,
            destination: Destination::default(),
            category: Some("reimbursement".into()),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    /// A posted transfer of 2000 from the others pool, made with key "k-1".
    fn legs() -> Vec<TransactionRecord> {
        vec![
            TransactionRecord {
                id: TRANSFER,
                pool: Some("others".into()),
                idempotency_key: Some("k-1".into()),
                ..leg(AccountKind::Pb, PB, TransactionDirection::Outbound)
            },
            leg(AccountKind::Normal, NORMAL, TransactionDirection::Inbound),
        ]
    }

    /// The request that made `legs`.
    fn same_request() -> NewPbTransfer<'static> {
        NewPbTransfer {
            destination_normal_account_id: NORMAL,
            pool: PoolType::OthersContribution,
            amount: 2000,
            category: Some("reimbursement"),
            settlement: Settlement::Immediate,
            description: None,
            gateway_ref: Some("ref-1"),
            idempotency_key: Some("k-1"),
        }
    }

    fn replay_of(request: &NewPbTransfer<'_>) -> Result<PbTransferResult, AppError> {
        let rows = legs();
        let existing = rows[0].clone();
        replay(&existing, rows, PB, request, "k-1")
    }

    fn conflict(result: Result<PbTransferResult, AppError>) -> String {
        match result {
            Err(AppError::IdempotencyKeyConflict(message)) => message,
            other => panic!("expected IdempotencyKeyConflict, got {other:?}"),
        }
    }

    #[test]
    fn a_zero_amount_is_refused_at_once_or_as_a_hold() {
        for settlement in [
            Settlement::Immediate,
            Settlement::Pending {
                timeout_seconds: None,
            },
        ] {
            let request = NewPbTransfer {
                amount: 0,
                settlement,
                ..same_request()
            };
            assert!(matches!(
                request.validate(),
                Err(AppError::Validation(message)) if message.contains("amount")
            ));
        }
    }

    #[test]
    fn a_category_or_description_over_256_characters_is_refused() {
        // Two-byte characters: the limit counts characters, not bytes.
        let longest = "é".repeat(256);
        let too_long = "x".repeat(257);
        assert!(NewPbTransfer {
            category: Some(longest.as_str()),
            description: Some(longest.as_str()),
            ..same_request()
        }
        .validate()
        .is_ok());
        for (request, field) in [
            (
                NewPbTransfer {
                    category: Some(too_long.as_str()),
                    ..same_request()
                },
                "category",
            ),
            (
                NewPbTransfer {
                    description: Some(too_long.as_str()),
                    ..same_request()
                },
                "description",
            ),
        ] {
            assert!(
                matches!(request.validate(), Err(AppError::Validation(ref m)) if m.contains(field)),
                "{field}"
            );
        }
    }

    #[test]
    fn a_transfer_shows_its_pb_side_row() {
        let result = PbTransferResult::try_from(LegPair::try_from(legs()).unwrap()).unwrap();
        assert_eq!(result.transfer_id, TRANSFER);
        assert_eq!(result.source_account_id, PB);
        assert_eq!(result.destination_account_id, NORMAL);
        assert_eq!(result.pool, PoolType::OthersContribution);
        assert_eq!(result.amount, 2000);
        assert_eq!(result.category.as_deref(), Some("reimbursement"));
        assert_eq!(result.status, TransactionStatus::Posted);
        assert_eq!(result.correlation_id, CORRELATION);
    }

    #[test]
    fn the_legs_of_a_reversal_are_not_a_transfer_to_a_normal_account() {
        let mut reversal = legs();
        reversal[1].reverses_transaction_id = Some(Uuid::from_u128(3));
        assert!(matches!(
            PbTransferResult::try_from(LegPair::try_from(reversal).unwrap()),
            Err(AppError::DatabaseError(_))
        ));
    }

    #[test]
    fn the_same_request_replays_the_first_transfer() {
        assert_eq!(replay_of(&same_request()).unwrap().transfer_id, TRANSFER);
    }

    #[test]
    fn pending_the_timeout_the_description_and_the_reference_are_not_compared() {
        let request = NewPbTransfer {
            settlement: Settlement::Pending {
                timeout_seconds: Some(60),
            },
            description: Some("another"),
            gateway_ref: Some("ref-2"),
            ..same_request()
        };
        assert!(replay_of(&request).is_ok());
    }

    #[test]
    fn a_different_amount_destination_pool_or_category_conflicts() {
        let cases = [
            (
                NewPbTransfer {
                    amount: 2500,
                    ..same_request()
                },
                "amount differs",
            ),
            (
                NewPbTransfer {
                    destination_normal_account_id: Uuid::from_u128(5),
                    ..same_request()
                },
                "destination differs",
            ),
            (
                NewPbTransfer {
                    pool: PoolType::SelfContribution,
                    ..same_request()
                },
                "pool differs",
            ),
            (
                NewPbTransfer {
                    category: None,
                    ..same_request()
                },
                "category differs",
            ),
        ];
        for (request, expected) in cases {
            let message = conflict(replay_of(&request));
            assert!(message.contains(expected), "{message}");
        }
    }

    #[test]
    fn only_the_pb_side_row_posts_or_voids_the_transfer() {
        let found = transfer_legs(legs(), TRANSFER).map(|legs| legs.pb.id);
        assert_eq!(found, Some(TRANSFER));
        let normal_side = legs()[1].id;
        assert!(transfer_legs(legs(), normal_side).is_none());
        let mut reversal = legs();
        reversal[1].reverses_transaction_id = Some(Uuid::from_u128(3));
        assert!(transfer_legs(reversal, TRANSFER).is_none());
    }

    #[test]
    fn a_key_a_withdrawal_used_conflicts() {
        let withdrawal = TransactionRecord {
            transaction_type: TransactionType::Withdrawal,
            pool: Some("self".into()),
            correlation_id: None,
            category: None,
            ..legs()[0].clone()
        };
        let rows = vec![withdrawal.clone()];
        let message = conflict(replay(&withdrawal, rows, PB, &same_request(), "k-1"));
        assert!(message.contains("operation differs"), "{message}");
    }
}
