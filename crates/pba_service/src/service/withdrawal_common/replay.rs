//! The replay check: whether a request with an idempotency key already used
//! matches the withdrawal that key made.

use uuid::Uuid;

use super::{NewWithdrawal, WithdrawalResult};
use crate::domain::account_kind::AccountKind;
use crate::domain::destination::Destination;
use crate::domain::transaction::{TransactionRecord, TransactionType};
use crate::error::AppError;
use crate::service::idempotency::{check_replay, ReplayFingerprint};

impl NewWithdrawal<'_> {
    /// Returns `existing`, the row `key` already made, if this request,
    /// sent with `key` to the account `account_id` of `account_kind`, matches
    /// it: the same account, amount and destination. The settlement and
    /// `gateway_ref` are not compared. A key another operation used (a
    /// deposit, a payment …) differs by its type. Anything else is
    /// `IdempotencyKeyConflict`, naming the field.
    pub(super) fn replay(
        &self,
        existing: TransactionRecord,
        account_kind: AccountKind,
        account_id: Uuid,
        key: &str,
    ) -> Result<WithdrawalResult, AppError> {
        check_replay(
            &stored_fingerprint(&existing),
            &self.fingerprint(account_kind, account_id),
            key,
        )?;
        Ok(existing.into())
    }

    /// What this request is, for the replay check.
    fn fingerprint(&self, account_kind: AccountKind, account_id: Uuid) -> ReplayFingerprint {
        ReplayFingerprint {
            transaction_type: TransactionType::Withdrawal,
            account_kind,
            account_id,
            reference: None,
            amount: self.amount,
            extra: destination_fields(&self.destination),
        }
    }
}

/// What the row an idempotency key already made was, for the replay check.
fn stored_fingerprint(row: &TransactionRecord) -> ReplayFingerprint {
    ReplayFingerprint {
        transaction_type: row.transaction_type,
        account_kind: row.account_kind,
        account_id: row.account_id,
        reference: row.reverses_transaction_id,
        amount: row.amount,
        extra: destination_fields(&row.destination),
    }
}

/// Each part of the destination, one field each, so two destinations match
/// only when every part does, whatever characters the parts hold. A part not
/// given is empty; a given part never is (`Destination::parse`). The pool
/// isn't compared: the account kind decides it.
fn destination_fields(destination: &Destination) -> Vec<(&'static str, String)> {
    [
        ("destination_ifsc", destination.ifsc_str()),
        (
            "destination_account_masked",
            destination.account_masked.as_deref(),
        ),
        ("destination_vpa", destination.vpa.as_deref()),
    ]
    .into_iter()
    .map(|(field, value)| (field, value.unwrap_or_default().to_string()))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::super::tests::{bank_account, same_request, withdrawal_row, ACCOUNT, WITHDRAWAL};
    use super::*;
    use crate::domain::transaction::{Settlement, TransactionDirection, TransactionStatus};

    fn replay_pb(
        existing: TransactionRecord,
        request: &NewWithdrawal<'_>,
    ) -> Result<WithdrawalResult, AppError> {
        request.replay(existing, AccountKind::Pb, ACCOUNT, "k-1")
    }

    fn conflict(result: Result<WithdrawalResult, AppError>) -> String {
        match result {
            Err(AppError::IdempotencyKeyConflict(message)) => message,
            other => panic!("expected IdempotencyKeyConflict, got {other:?}"),
        }
    }

    #[test]
    fn the_same_request_replays_the_first_withdrawal() {
        let replayed = replay_pb(withdrawal_row(), &same_request()).unwrap();
        assert_eq!(replayed.withdrawal_id, WITHDRAWAL);
        assert_eq!(replayed.status, TransactionStatus::Settled);
    }

    #[test]
    fn the_settlement_and_the_payout_reference_are_not_compared() {
        let request = NewWithdrawal {
            settlement: Settlement::Pending {
                timeout_seconds: Some(60),
            },
            gateway_ref: Some("payout-2"),
            ..same_request()
        };
        assert!(replay_pb(withdrawal_row(), &request).is_ok());
    }

    #[test]
    fn a_different_amount_conflicts() {
        let request = NewWithdrawal {
            amount: 2500,
            ..same_request()
        };
        let message = conflict(replay_pb(withdrawal_row(), &request));
        assert!(message.contains("amount differs"), "{message}");
    }

    #[test]
    fn a_different_destination_conflicts() {
        let request = NewWithdrawal {
            destination: Destination::parse(None, None, Some("holder@okbank")).unwrap(),
            ..same_request()
        };
        let message = conflict(replay_pb(withdrawal_row(), &request));
        assert!(message.contains("destination_ifsc differs"), "{message}");
    }

    /// Joined into one string with `|`, both would read
    /// `HDFC0001234|X|a@b|`.
    #[test]
    fn destinations_that_would_join_into_the_same_string_conflict() {
        let row = TransactionRecord {
            destination: Destination {
                account_masked: Some("X|a@b".into()),
                ..bank_account()
            },
            ..withdrawal_row()
        };
        let request = NewWithdrawal {
            destination: Destination::parse(Some("HDFC0001234"), Some("X"), Some("a@b|")).unwrap(),
            ..same_request()
        };
        let message = conflict(replay_pb(row, &request));
        assert!(
            message.contains("destination_account_masked differs"),
            "{message}"
        );
    }

    #[test]
    fn a_key_another_operation_used_conflicts() {
        let deposit = TransactionRecord {
            transaction_type: TransactionType::Deposit,
            direction: TransactionDirection::Inbound,
            destination: Destination::default(),
            ..withdrawal_row()
        };
        let request = NewWithdrawal {
            destination: Destination::default(),
            ..same_request()
        };
        let message = conflict(replay_pb(deposit, &request));
        assert!(message.contains("operation differs"), "{message}");
    }

    #[test]
    fn a_withdrawal_made_before_destinations_replays_a_request_without_one() {
        let older = TransactionRecord {
            destination: Destination::default(),
            ..withdrawal_row()
        };
        let request = NewWithdrawal {
            destination: Destination::default(),
            ..same_request()
        };
        assert!(replay_pb(older, &request).is_ok());
    }

    #[test]
    fn a_normal_account_withdrawal_replays_on_its_own_account_kind() {
        let row = TransactionRecord {
            account_kind: AccountKind::Normal,
            pool: None,
            ..withdrawal_row()
        };
        assert!(same_request()
            .replay(row.clone(), AccountKind::Normal, ACCOUNT, "k-1")
            .is_ok());
        let message = conflict(replay_pb(row, &same_request()));
        assert!(message.contains("account differs"), "{message}");
    }
}
