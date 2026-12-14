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
//! This file holds the request and the result; `replay` checks a request
//! against the withdrawal its key already made, `record` records a
//! withdrawal (or replays the one a concurrent request with the same key
//! committed first), `resolve` posts or voids a hold.

mod record;
mod replay;
mod resolve;

pub use record::{record_or_replay, Debit};
pub use replay::replay;
pub use resolve::{resolve_withdrawal, WithdrawalAccounts};

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::domain::account_kind::AccountKind;
use crate::domain::destination::Destination;
use crate::domain::transaction::{TransactionRecord, TransactionStatus};
use crate::error::AppError;
use crate::service::hold_request::hold_timeout;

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
    /// Refuses an amount of zero (`Validation`) for a hold, which reserves
    /// nothing, doesn't keep the account from closing and only the timeout
    /// poller clears, and for any normal-account withdrawal. A PB withdrawal
    /// of zero made at once is still accepted, as it always was.
    pub fn check_amount(&self, account_kind: AccountKind) -> Result<(), AppError> {
        let zero_refused = self.pending || account_kind == AccountKind::Normal;
        if self.amount == 0 && zero_refused {
            return Err(AppError::Validation("amount must be positive".into()));
        }
        Ok(())
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::transaction::TransactionType;

    pub(super) const ACCOUNT: Uuid = Uuid::from_u128(1);
    pub(super) const WITHDRAWAL: Uuid = Uuid::from_u128(7);

    /// A settled PB withdrawal of 2000 to a bank account, made with key "k-1".
    pub(super) fn withdrawal_row() -> TransactionRecord {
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
            category: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    /// The request that made `withdrawal_row`.
    pub(super) fn same_request() -> NewWithdrawal<'static> {
        NewWithdrawal {
            amount: 2000,
            destination: Destination::parse(Some("HDFC0001234"), Some("XXXXXX1234"), None).unwrap(),
            idempotency_key: Some("k-1"),
            ..NewWithdrawal::default()
        }
    }

    fn validation<T: std::fmt::Debug>(result: Result<T, AppError>) -> String {
        match result {
            Err(AppError::Validation(message)) => message,
            other => panic!("expected Validation, got {other:?}"),
        }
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

    /// A request for `amount`, at once or as a hold.
    fn asking(amount: u64, pending: bool) -> NewWithdrawal<'static> {
        NewWithdrawal {
            amount,
            pending,
            ..same_request()
        }
    }

    #[test]
    fn a_hold_of_zero_is_refused_for_either_account_kind() {
        for kind in [AccountKind::Pb, AccountKind::Normal] {
            let message = validation(asking(0, true).check_amount(kind));
            assert!(message.contains("amount must be positive"), "{message}");
        }
    }

    #[test]
    fn a_normal_account_withdrawal_of_zero_is_refused() {
        let message = validation(asking(0, false).check_amount(AccountKind::Normal));
        assert!(message.contains("amount must be positive"), "{message}");
    }

    #[test]
    fn a_pb_withdrawal_of_zero_made_at_once_is_still_accepted() {
        assert!(asking(0, false).check_amount(AccountKind::Pb).is_ok());
    }

    #[test]
    fn a_positive_amount_is_accepted_at_once_or_as_a_hold() {
        for kind in [AccountKind::Pb, AccountKind::Normal] {
            for pending in [false, true] {
                assert!(asking(1, pending).check_amount(kind).is_ok());
            }
        }
    }
}
