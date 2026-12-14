//! The replay check: whether a request with an idempotency key already used
//! matches the withdrawal that key made.

use uuid::Uuid;

use super::{NewWithdrawal, WithdrawalResult};
use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{TransactionRecord, TransactionType};
use crate::error::AppError;
use crate::service::idempotency::{check_replay, ReplayFingerprint};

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
        extra: extra_fields(
            row.pool.as_deref(),
            row.destination_ifsc.as_deref(),
            row.destination_account_masked.as_deref(),
            row.destination_vpa.as_deref(),
        ),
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
        extra: extra_fields(
            pool,
            destination.ifsc_str(),
            destination.account_masked.as_deref(),
            destination.vpa.as_deref(),
        ),
    }
}

/// The pool and each part of the destination, one field each, so two
/// destinations match only when every part does, whatever characters the
/// parts hold. A part not given is empty; a given part never is
/// (`Destination::parse`).
fn extra_fields(
    pool: Option<&str>,
    ifsc: Option<&str>,
    account_masked: Option<&str>,
    vpa: Option<&str>,
) -> Vec<(&'static str, String)> {
    [
        ("pool", pool),
        ("destination_ifsc", ifsc),
        ("destination_account_masked", account_masked),
        ("destination_vpa", vpa),
    ]
    .into_iter()
    .map(|(field, value)| (field, value.unwrap_or_default().to_string()))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::super::tests::{same_request, withdrawal_row, ACCOUNT, WITHDRAWAL};
    use super::*;
    use crate::domain::destination::Destination;
    use crate::domain::transaction::TransactionStatus;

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
        assert!(message.contains("destination_ifsc differs"), "{message}");
    }

    /// Joined into one string with `|`, both would read
    /// `HDFC0001234|X|a@b|`.
    #[test]
    fn destinations_that_would_join_into_the_same_string_conflict() {
        let row = TransactionRecord {
            destination_account_masked: Some("X|a@b".into()),
            ..withdrawal_row()
        };
        let request = NewWithdrawal {
            destination: Destination::parse(Some("HDFC0001234"), Some("X"), Some("a@b|")).unwrap(),
            ..same_request()
        };
        let message = conflict(replay_pb(&row, &request));
        assert!(
            message.contains("destination_account_masked differs"),
            "{message}"
        );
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
}
