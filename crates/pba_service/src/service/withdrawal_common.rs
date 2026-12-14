//! What PB and normal-account withdrawals share: the request, the result,
//! the replay check, recording a withdrawal (at once or behind a hold), and
//! posting or voiding a hold.
//!
//! A withdrawal is one `transactions` row (`type=withdrawal`,
//! `direction=outbound`) and one TigerBeetle transfer from the account to the
//! withdrawal settlement account: code 300 from a PB account's self pool,
//! code 310 from a normal account, for holds and withdrawals made at once
//! alike. The row records the transfer's id. A withdrawal made at once is
//! `settled`. A hold is `pending`, with a `timeout_seconds` and a
//! `correlation_id` (its own id), so the timeout poller expires it like any
//! other hold. Posting it makes it `settled`, voiding it `voided`.
//!
//! This file holds the request, the result and the replay check; `record`
//! records a withdrawal (or replays the one a concurrent request with the
//! same key committed first), `resolve` posts or voids a hold.

mod record;
mod resolve;

pub use record::{check_available, record_or_replay, Debit};
pub use resolve::{resolve_withdrawal, WithdrawalAccounts};

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::domain::account_kind::AccountKind;
use crate::domain::destination::Destination;
use crate::domain::transaction::{TransactionRecord, TransactionStatus, TransactionType};
use crate::error::AppError;
use crate::service::hold_request::hold_timeout;
use crate::service::idempotency::{check_replay, ReplayFingerprint};

/// One withdrawal a caller asks for, from a PB account's self pool or a
/// normal account.
#[derive(Debug, Clone, Default)]
pub struct NewWithdrawal<'a> {
    pub amount: u64,
    /// Place a hold instead of withdrawing at once.
    pub pending: bool,
    /// The hold's timeout in seconds, as sent; the service's default when
    /// `None`. Only valid with `pending` (`hold_timeout`).
    pub timeout_seconds: Option<i64>,
    pub destination: Destination,
    /// The caller's payout reference.
    pub gateway_ref: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
}

impl NewWithdrawal<'_> {
    /// The timeout of the hold this request asks for: `None` when withdrawing
    /// at once; for a hold, the requested one or `default_seconds`. A timeout
    /// without `pending`, or outside 1 to `i32::MAX` seconds, is `Validation`
    /// (`service::hold_request`).
    pub fn hold_timeout(&self, default_seconds: u32) -> Result<Option<u32>, AppError> {
        hold_timeout(self.pending, self.timeout_seconds, default_seconds)
    }
}

/// A withdrawal as the API and the admin return it.
#[derive(Debug, Clone, PartialEq)]
pub struct WithdrawalResult {
    pub withdrawal_id: Uuid,
    pub account_id: Uuid,
    pub amount: u64,
    /// `pending`, `settled` or `voided`.
    pub status: TransactionStatus,
    pub gateway_ref: Option<String>,
    pub destination_ifsc: Option<String>,
    pub destination_account_masked: Option<String>,
    pub destination_vpa: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl WithdrawalResult {
    pub fn from_row(row: &TransactionRecord) -> Self {
        Self {
            withdrawal_id: row.id,
            account_id: row.account_id,
            amount: row.amount,
            status: row.status,
            gateway_ref: row.gateway_ref.clone(),
            destination_ifsc: row.destination_ifsc.clone(),
            destination_account_masked: row.destination_account_masked.clone(),
            destination_vpa: row.destination_vpa.clone(),
            created_at: row.created_at,
        }
    }
}

/// Returns the withdrawal an idempotency key already made, if `request`
/// matches it: the same account, amount and destination (and pool, `self`
/// for a PB account). `pending`, the timeout and `gateway_ref` are not
/// compared. A key another operation used (a deposit, a payment …) differs
/// by its type. Anything else is `IdempotencyKeyConflict`, naming the field.
pub fn replay(
    existing: &TransactionRecord,
    account_kind: AccountKind,
    account_id: Uuid,
    pool: Option<&str>,
    request: &NewWithdrawal<'_>,
    key: &str,
) -> Result<WithdrawalResult, AppError> {
    check_replay(
        &stored_fingerprint(existing),
        &requested_fingerprint(account_kind, account_id, pool, request),
        key,
    )?;
    Ok(WithdrawalResult::from_row(existing))
}

/// What the row an idempotency key already made was, for the replay check.
fn stored_fingerprint(row: &TransactionRecord) -> ReplayFingerprint {
    ReplayFingerprint {
        transaction_type: row.transaction_type,
        account_kind: row.account_kind,
        account_id: row.account_id,
        reference: row.reverses_transaction_id,
        amount: row.amount,
        extra: vec![
            ("pool", row.pool.clone().unwrap_or_default()),
            (
                "destination",
                destination_key(
                    row.destination_ifsc.as_deref(),
                    row.destination_account_masked.as_deref(),
                    row.destination_vpa.as_deref(),
                ),
            ),
        ],
    }
}

/// What a withdrawal request is, for the replay check.
fn requested_fingerprint(
    account_kind: AccountKind,
    account_id: Uuid,
    pool: Option<&str>,
    request: &NewWithdrawal<'_>,
) -> ReplayFingerprint {
    let destination = &request.destination;
    ReplayFingerprint {
        transaction_type: TransactionType::Withdrawal,
        account_kind,
        account_id,
        reference: None,
        amount: request.amount,
        extra: vec![
            ("pool", pool.unwrap_or_default().to_string()),
            (
                "destination",
                destination_key(
                    destination.ifsc_str(),
                    destination.account_masked.as_deref(),
                    destination.vpa.as_deref(),
                ),
            ),
        ],
    }
}

/// One string for a destination, so the replay check compares it as a whole.
fn destination_key(ifsc: Option<&str>, account_masked: Option<&str>, vpa: Option<&str>) -> String {
    format!(
        "{}|{}|{}",
        ifsc.unwrap_or_default(),
        account_masked.unwrap_or_default(),
        vpa.unwrap_or_default()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCOUNT: Uuid = Uuid::from_u128(1);
    const WITHDRAWAL: Uuid = Uuid::from_u128(7);

    /// A settled PB withdrawal of 2000 to a bank account, made with key "k-1".
    fn withdrawal_row() -> TransactionRecord {
        TransactionRecord {
            id: WITHDRAWAL,
            account_id: ACCOUNT,
            account_kind: AccountKind::Pb,
            transaction_type: TransactionType::Withdrawal,
            status: TransactionStatus::Settled,
            amount: 2000,
            pool: Some("self".into()),
            direction: crate::domain::transaction::TransactionDirection::Outbound,
            source_ifsc: None,
            source_account: None,
            gateway_ref: Some("payout-1".into()),
            timeout_seconds: None,
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: None,
            tb_transfer_id: 0,
            idempotency_key: Some("k-1".into()),
            correlation_id: None,
            reverses_transaction_id: None,
            destination_ifsc: Some("HDFC0001234".into()),
            destination_account_masked: Some("XXXXXX1234".into()),
            destination_vpa: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    /// The request that made `withdrawal_row`.
    fn same_request() -> NewWithdrawal<'static> {
        NewWithdrawal {
            amount: 2000,
            destination: Destination::parse(Some("HDFC0001234"), Some("XXXXXX1234"), None).unwrap(),
            idempotency_key: Some("k-1"),
            ..NewWithdrawal::default()
        }
    }

    fn replay_pb(
        existing: &TransactionRecord,
        request: &NewWithdrawal<'_>,
    ) -> Result<WithdrawalResult, AppError> {
        replay(
            existing,
            AccountKind::Pb,
            ACCOUNT,
            Some("self"),
            request,
            "k-1",
        )
    }

    fn conflict(result: Result<WithdrawalResult, AppError>) -> String {
        match result {
            Err(AppError::IdempotencyKeyConflict(message)) => message,
            other => panic!("expected IdempotencyKeyConflict, got {other:?}"),
        }
    }

    fn validation(result: Result<Option<u32>, AppError>) -> String {
        match result {
            Err(AppError::Validation(message)) => message,
            other => panic!("expected Validation, got {other:?}"),
        }
    }

    #[test]
    fn the_same_request_replays_the_first_withdrawal() {
        let replayed = replay_pb(&withdrawal_row(), &same_request()).unwrap();
        assert_eq!(replayed.withdrawal_id, WITHDRAWAL);
        assert_eq!(replayed.status, TransactionStatus::Settled);
    }

    #[test]
    fn pending_the_timeout_and_the_payout_reference_are_not_compared() {
        let request = NewWithdrawal {
            pending: true,
            timeout_seconds: Some(60),
            gateway_ref: Some("payout-2"),
            ..same_request()
        };
        assert!(replay_pb(&withdrawal_row(), &request).is_ok());
    }

    #[test]
    fn a_different_amount_conflicts() {
        let request = NewWithdrawal {
            amount: 2500,
            ..same_request()
        };
        let message = conflict(replay_pb(&withdrawal_row(), &request));
        assert!(message.contains("amount differs"), "{message}");
    }

    #[test]
    fn a_different_destination_conflicts() {
        let request = NewWithdrawal {
            destination: Destination::parse(None, None, Some("holder@okbank")).unwrap(),
            ..same_request()
        };
        let message = conflict(replay_pb(&withdrawal_row(), &request));
        assert!(message.contains("destination differs"), "{message}");
    }

    #[test]
    fn a_key_another_operation_used_conflicts() {
        let deposit = TransactionRecord {
            transaction_type: TransactionType::Deposit,
            direction: crate::domain::transaction::TransactionDirection::Inbound,
            destination_ifsc: None,
            destination_account_masked: None,
            ..withdrawal_row()
        };
        let request = NewWithdrawal {
            destination: Destination::default(),
            ..same_request()
        };
        let message = conflict(replay_pb(&deposit, &request));
        assert!(message.contains("operation differs"), "{message}");
    }

    #[test]
    fn a_withdrawal_made_before_destinations_replays_a_request_without_one() {
        let older = TransactionRecord {
            destination_ifsc: None,
            destination_account_masked: None,
            ..withdrawal_row()
        };
        let request = NewWithdrawal {
            destination: Destination::default(),
            ..same_request()
        };
        assert!(replay_pb(&older, &request).is_ok());
    }

    #[test]
    fn a_normal_account_withdrawal_has_no_pool() {
        let row = TransactionRecord {
            account_kind: AccountKind::Normal,
            pool: None,
            ..withdrawal_row()
        };
        assert!(replay(
            &row,
            AccountKind::Normal,
            ACCOUNT,
            None,
            &same_request(),
            "k-1"
        )
        .is_ok());
    }

    #[test]
    fn a_result_shows_the_row() {
        let result = WithdrawalResult::from_row(&withdrawal_row());
        assert_eq!(result.withdrawal_id, WITHDRAWAL);
        assert_eq!(result.account_id, ACCOUNT);
        assert_eq!(result.amount, 2000);
        assert_eq!(result.status, TransactionStatus::Settled);
        assert_eq!(result.gateway_ref.as_deref(), Some("payout-1"));
        assert_eq!(result.destination_ifsc.as_deref(), Some("HDFC0001234"));
        assert_eq!(
            result.destination_account_masked.as_deref(),
            Some("XXXXXX1234")
        );
        assert_eq!(result.destination_vpa, None);
    }

    #[test]
    fn withdrawing_at_once_has_no_timeout() {
        assert_eq!(same_request().hold_timeout(1800).unwrap(), None);
    }

    #[test]
    fn a_timeout_without_a_hold_is_refused() {
        let request = NewWithdrawal {
            timeout_seconds: Some(60),
            ..same_request()
        };
        let message = validation(request.hold_timeout(1800));
        assert!(
            message.contains("only valid when pending=true"),
            "{message}"
        );
    }

    #[test]
    fn a_hold_takes_the_requested_timeout_or_the_default() {
        let hold = NewWithdrawal {
            pending: true,
            ..same_request()
        };
        let with_timeout = NewWithdrawal {
            timeout_seconds: Some(60),
            ..hold.clone()
        };
        assert_eq!(with_timeout.hold_timeout(1800).unwrap(), Some(60));
        assert_eq!(hold.hold_timeout(1800).unwrap(), Some(1800));
    }

    #[test]
    fn a_hold_with_a_zero_timeout_is_refused() {
        let request = NewWithdrawal {
            pending: true,
            timeout_seconds: Some(0),
            ..same_request()
        };
        let message = validation(request.hold_timeout(1800));
        assert!(message.contains("timeout_seconds"), "{message}");
    }
}
