//! What a deposit refund may do: which requests and deposits it takes, where
//! the money goes, and how much is left. A posted deposit goes back to where
//! it came from: its pool is debited and its funding source credited. It can
//! be refunded in parts, more than once, until its whole amount is refunded;
//! pending and posted refunds count toward that amount, a voided refund frees
//! its share.

use uuid::Uuid;

use crate::domain::account::PurposeBoundAccount;
use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{
    TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};
use crate::error::AppError;
use crate::repository::ledger_repo::{
    SELF_FUNDING_SOURCE_TB_ID, THIRD_PARTY_FUNDING_SOURCE_TB_ID, TRUST_FUNDING_SOURCE_TB_ID,
};

/// Where a refund of one deposit takes money from and returns it to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefundRoute {
    /// The deposit's pool, debited: `self` or `others`.
    pub pool: &'static str,
    /// The deposit's funding source sentinel, credited.
    pub sentinel: u128,
}

impl RefundRoute {
    /// The TigerBeetle account of `account`'s pool that the refund debits.
    pub fn debit_account(&self, account: &PurposeBoundAccount) -> u128 {
        if self.pool == "self" {
            account.tb_self_account_id
        } else {
            account.tb_others_account_id
        }
    }
}

/// Where a refund of `deposit` goes, if `deposit` can be refunded: a posted
/// deposit on a PB account, funded by self, a third party, or trust when it
/// was made directly (before trust money had to come through a normal-account
/// transfer). Anything else is `DepositNotRefundable`, naming the reason:
/// `wrong_type`, `is_itself_a_refund`, `not_posted`, `use_transfer_reversal`
/// (the PB-side leg of a normal-account transfer, which has a
/// `correlation_id`) or `unknown_funding_type`. The route comes from the
/// deposit's stored `funding_type` and `pool`, never from the request.
pub fn refund_route(deposit: &TransactionRecord) -> Result<RefundRoute, AppError> {
    let refused = |reason: &str| -> Result<RefundRoute, AppError> {
        Err(AppError::DepositNotRefundable(
            deposit.id.to_string(),
            reason.to_string(),
        ))
    };
    if deposit.account_kind != AccountKind::Pb
        || deposit.transaction_type != TransactionType::Deposit
    {
        return refused("wrong_type");
    }
    if deposit.reverses_transaction_id.is_some() {
        return refused("is_itself_a_refund");
    }
    if deposit.direction != TransactionDirection::Inbound {
        return refused("wrong_type");
    }
    if deposit.status != TransactionStatus::Posted {
        return refused("not_posted");
    }
    match (deposit.funding_type.as_deref(), deposit.pool.as_deref()) {
        (Some("self"), Some("self")) => Ok(RefundRoute {
            pool: "self",
            sentinel: SELF_FUNDING_SOURCE_TB_ID,
        }),
        (Some("third_party"), Some("others")) => Ok(RefundRoute {
            pool: "others",
            sentinel: THIRD_PARTY_FUNDING_SOURCE_TB_ID,
        }),
        // The PB-side leg of a normal-account transfer: its money came from
        // the normal account, and goes back by reversing the transfer.
        (Some("trust"), _) if deposit.correlation_id.is_some() => refused("use_transfer_reversal"),
        // A trust-funded deposit made directly debited the trust funding
        // source.
        (Some("trust"), Some("others")) => Ok(RefundRoute {
            pool: "others",
            sentinel: TRUST_FUNDING_SOURCE_TB_ID,
        }),
        _ => refused("unknown_funding_type"),
    }
}

/// The longest description a refund takes, in characters, as for transfer
/// reversals.
pub const MAX_DESCRIPTION_CHARS: usize = 256;

/// The longest hold timeout, in seconds: the most the row's
/// `timeout_seconds` column (a Postgres `integer`) holds.
const MAX_TIMEOUT_SECONDS: i64 = i32::MAX as i64;

/// The timeout of the hold a refund request asks for: `None` for a refund
/// made at once, the request's `timeout_seconds` or `default_seconds` for a
/// hold. A timeout without `pending`, or outside 1 to `i32::MAX` seconds, is
/// `Validation`.
pub fn hold_timeout(
    pending: bool,
    timeout_seconds: Option<i64>,
    default_seconds: u32,
) -> Result<Option<u32>, AppError> {
    match (pending, timeout_seconds) {
        (false, None) => Ok(None),
        (false, Some(_)) => Err(AppError::Validation(
            "timeout_seconds is only valid when pending=true".into(),
        )),
        (true, None) => Ok(Some(default_seconds)),
        (true, Some(seconds)) => (1..=MAX_TIMEOUT_SECONDS)
            .contains(&seconds)
            .then_some(Some(seconds as u32))
            .ok_or_else(|| {
                AppError::Validation(format!(
                    "timeout_seconds must be between 1 and {MAX_TIMEOUT_SECONDS}"
                ))
            }),
    }
}

/// Refuses a description longer than `MAX_DESCRIPTION_CHARS` characters
/// (`Validation`).
pub fn check_description(description: Option<&str>) -> Result<(), AppError> {
    match description {
        Some(text) if text.chars().count() > MAX_DESCRIPTION_CHARS => Err(AppError::Validation(
            format!("description must be \u{2264} {MAX_DESCRIPTION_CHARS} chars"),
        )),
        _ => Ok(()),
    }
}

/// What is left to refund after refunding `requested` of a deposit of
/// `deposit_amount`, of which `already_refunded` is refunded (pending and
/// posted refunds). Refuses a deposit with nothing left
/// (`DepositFullyRefunded`), whatever the amount, and an amount that is zero
/// or more than what is left (`RefundAmountInvalid`).
pub fn remaining_after(
    deposit_id: Uuid,
    deposit_amount: u64,
    already_refunded: u64,
    requested: u64,
) -> Result<u64, AppError> {
    let remaining = deposit_amount.saturating_sub(already_refunded);
    if remaining == 0 {
        return Err(AppError::DepositFullyRefunded(deposit_id.to_string()));
    }
    if requested == 0 || requested > remaining {
        return Err(AppError::RefundAmountInvalid {
            requested,
            remaining,
        });
    }
    Ok(remaining - requested)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEPOSIT: Uuid = Uuid::from_u128(7);

    /// A posted, self-funded solo deposit on a PB account.
    fn deposit() -> TransactionRecord {
        TransactionRecord {
            id: DEPOSIT,
            account_id: Uuid::from_u128(1),
            account_kind: AccountKind::Pb,
            transaction_type: TransactionType::Deposit,
            status: TransactionStatus::Posted,
            amount: 5000,
            pool: Some("self".into()),
            direction: TransactionDirection::Inbound,
            source_ifsc: Some("HDFC0000001".into()),
            source_account: Some("1000000001".into()),
            gateway_ref: None,
            timeout_seconds: None,
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: Some("self".into()),
            tb_transfer_id: 0,
            idempotency_key: None,
            correlation_id: None,
            reverses_transaction_id: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    fn account() -> PurposeBoundAccount {
        PurposeBoundAccount {
            id: Uuid::from_u128(1),
            holder_id: "holder".into(),
            purpose_code: "health".into(),
            origin_ifsc: None,
            origin_account_number: None,
            vpa: None,
            virtual_ifsc: None,
            virtual_account_number: None,
            tb_self_account_id: 11,
            tb_others_account_id: 12,
            kyc_tier: "minimum".into(),
            status: crate::domain::account::AccountStatus::Active,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    /// The reason `row` can't be refunded.
    fn refused_because(row: &TransactionRecord) -> String {
        match refund_route(row) {
            Err(AppError::DepositNotRefundable(id, reason)) => {
                assert_eq!(id, DEPOSIT.to_string());
                reason
            }
            other => panic!("expected DepositNotRefundable, got {other:?}"),
        }
    }

    #[test]
    fn a_self_funded_deposit_goes_back_from_the_self_pool_to_the_self_funding_source() {
        assert_eq!(
            refund_route(&deposit()).unwrap(),
            RefundRoute {
                pool: "self",
                sentinel: SELF_FUNDING_SOURCE_TB_ID
            }
        );
    }

    #[test]
    fn a_third_party_deposit_goes_back_from_the_others_pool_to_the_third_party_funding_source() {
        let row = TransactionRecord {
            pool: Some("others".into()),
            funding_type: Some("third_party".into()),
            ..deposit()
        };
        assert_eq!(
            refund_route(&row).unwrap(),
            RefundRoute {
                pool: "others",
                sentinel: THIRD_PARTY_FUNDING_SOURCE_TB_ID
            }
        );
    }

    #[test]
    fn a_route_debits_the_pool_it_names() {
        let to_self = refund_route(&deposit()).unwrap();
        let to_third_party = RefundRoute {
            pool: "others",
            sentinel: THIRD_PARTY_FUNDING_SOURCE_TB_ID,
        };
        assert_eq!(to_self.debit_account(&account()), 11);
        assert_eq!(to_third_party.debit_account(&account()), 12);
    }

    #[test]
    fn a_trust_funded_deposit_made_directly_goes_back_to_the_trust_funding_source() {
        let row = TransactionRecord {
            pool: Some("others".into()),
            funding_type: Some("trust".into()),
            ..deposit()
        };
        assert_eq!(
            refund_route(&row).unwrap(),
            RefundRoute {
                pool: "others",
                sentinel: TRUST_FUNDING_SOURCE_TB_ID
            }
        );
    }

    #[test]
    fn the_pb_side_leg_of_a_transfer_is_undone_by_reversing_the_transfer() {
        let leg = TransactionRecord {
            pool: Some("others".into()),
            funding_type: Some("trust".into()),
            correlation_id: Some(Uuid::from_u128(9)),
            ..deposit()
        };
        assert_eq!(refused_because(&leg), "use_transfer_reversal");
    }

    #[test]
    fn an_unknown_or_mismatched_funding_source_is_refused() {
        for (funding_type, pool) in [
            (None, Some("self")),
            (Some("gift"), Some("self")),
            (Some("self"), Some("others")),
            (Some("third_party"), Some("self")),
            (Some("third_party"), None),
            (Some("trust"), Some("self")),
            (Some("trust"), None),
        ] {
            let row = TransactionRecord {
                funding_type: funding_type.map(str::to_string),
                pool: pool.map(str::to_string),
                ..deposit()
            };
            assert_eq!(
                refused_because(&row),
                "unknown_funding_type",
                "{funding_type:?} / {pool:?}"
            );
        }
    }

    #[test]
    fn only_a_posted_deposit_can_be_refunded() {
        for status in [TransactionStatus::Pending, TransactionStatus::Voided] {
            let row = TransactionRecord {
                status,
                ..deposit()
            };
            assert_eq!(refused_because(&row), "not_posted", "{status:?}");
        }
    }

    #[test]
    fn a_refund_cannot_be_refunded() {
        let refund = TransactionRecord {
            direction: TransactionDirection::Outbound,
            correlation_id: Some(DEPOSIT),
            reverses_transaction_id: Some(Uuid::from_u128(8)),
            ..deposit()
        };
        assert_eq!(refused_because(&refund), "is_itself_a_refund");
    }

    #[test]
    fn rows_that_are_not_pb_deposits_are_the_wrong_type() {
        let payment = TransactionRecord {
            transaction_type: TransactionType::Payment,
            direction: TransactionDirection::Outbound,
            ..deposit()
        };
        let withdrawal = TransactionRecord {
            transaction_type: TransactionType::Withdrawal,
            direction: TransactionDirection::Outbound,
            ..deposit()
        };
        let normal_account_deposit = TransactionRecord {
            account_kind: AccountKind::Normal,
            pool: None,
            funding_type: Some("trust".into()),
            ..deposit()
        };
        for row in [payment, withdrawal, normal_account_deposit] {
            assert_eq!(refused_because(&row), "wrong_type", "{row:?}");
        }
    }

    /// The message of a `Validation` error, or a panic.
    fn validation_message<T: std::fmt::Debug>(result: Result<T, AppError>) -> String {
        match result {
            Err(AppError::Validation(message)) => message,
            other => panic!("expected Validation, got {other:?}"),
        }
    }

    #[test]
    fn a_hold_takes_the_timeout_it_names_or_the_default() {
        assert_eq!(hold_timeout(true, Some(30), 600).unwrap(), Some(30));
        assert_eq!(hold_timeout(true, Some(1), 600).unwrap(), Some(1));
        assert_eq!(
            hold_timeout(true, Some(i64::from(i32::MAX)), 600).unwrap(),
            Some(i32::MAX as u32)
        );
        assert_eq!(hold_timeout(true, None, 600).unwrap(), Some(600));
    }

    #[test]
    fn a_refund_made_at_once_has_no_timeout() {
        assert_eq!(hold_timeout(false, None, 600).unwrap(), None);
    }

    #[test]
    fn a_timeout_without_a_hold_is_refused() {
        let message = validation_message(hold_timeout(false, Some(60), 600));
        assert!(
            message.contains("only valid when pending=true"),
            "{message}"
        );
    }

    #[test]
    fn a_timeout_out_of_range_is_refused() {
        for timeout in [
            0,
            -1,
            i64::from(i32::MAX) + 1,
            i64::from(u32::MAX),
            i64::from(u32::MAX) + 1,
        ] {
            let message = validation_message(hold_timeout(true, Some(timeout), 600));
            assert!(
                message.contains("timeout_seconds must be between 1 and 2147483647"),
                "{timeout}: {message}"
            );
        }
    }

    #[test]
    fn a_description_of_up_to_256_characters_is_taken() {
        assert!(check_description(None).is_ok());
        assert!(check_description(Some("")).is_ok());
        // 256 characters of two bytes each: the limit counts characters.
        assert!(check_description(Some(&"é".repeat(256))).is_ok());
    }

    #[test]
    fn a_longer_description_is_refused() {
        let message = validation_message(check_description(Some(&"x".repeat(257))));
        assert!(message.contains("256"), "{message}");
    }

    #[test]
    fn a_first_partial_refund_leaves_the_rest() {
        assert_eq!(remaining_after(DEPOSIT, 5000, 0, 2000).unwrap(), 3000);
    }

    #[test]
    fn refunding_exactly_what_is_left_leaves_nothing() {
        assert_eq!(remaining_after(DEPOSIT, 5000, 3000, 2000).unwrap(), 0);
    }

    #[test]
    fn more_than_what_is_left_is_refused_and_names_what_is_left() {
        match remaining_after(DEPOSIT, 5000, 3000, 2001) {
            Err(AppError::RefundAmountInvalid {
                requested,
                remaining,
            }) => assert_eq!((requested, remaining), (2001, 2000)),
            other => panic!("expected RefundAmountInvalid, got {other:?}"),
        }
    }

    #[test]
    fn zero_is_refused() {
        assert!(matches!(
            remaining_after(DEPOSIT, 5000, 0, 0),
            Err(AppError::RefundAmountInvalid {
                requested: 0,
                remaining: 5000
            })
        ));
    }

    #[test]
    fn a_fully_refunded_deposit_is_refused_whatever_the_amount() {
        for requested in [0, 1, 5000] {
            assert!(matches!(
                remaining_after(DEPOSIT, 5000, 5000, requested),
                Err(AppError::DepositFullyRefunded(id)) if id == DEPOSIT.to_string()
            ));
        }
    }
}
