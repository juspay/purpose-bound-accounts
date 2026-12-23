//! What a deposit refund may do: which requests and deposits it takes, where
//! the money goes, and how much is left. A posted deposit goes back to where
//! it came from: its pool is debited and its funding source credited. It can
//! be refunded in parts, more than once, until its whole amount is refunded;
//! pending and posted refunds count toward that amount, a voided refund frees
//! its share.

use std::fmt;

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

/// Why a deposit can't be refunded. `Display` gives the reason
/// `DepositNotRefundable` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotRefundable {
    /// Not a deposit into a PB account.
    WrongType,
    /// The row is itself a deposit refund.
    IsItselfARefund,
    /// The deposit isn't posted.
    NotPosted,
    /// The PB-side leg of a normal-account transfer (it has a
    /// `correlation_id`): its money goes back by reversing the transfer.
    UseTransferReversal,
    /// The deposit's funding type and pool name no funding source a refund
    /// can go back to.
    UnknownFundingType,
}

impl fmt::Display for NotRefundable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::WrongType => "wrong_type",
            Self::IsItselfARefund => "is_itself_a_refund",
            Self::NotPosted => "not_posted",
            Self::UseTransferReversal => "use_transfer_reversal",
            Self::UnknownFundingType => "unknown_funding_type",
        })
    }
}

/// Where a refund of one deposit takes money from and returns it to. The
/// route comes from the deposit's stored `funding_type` and `pool`, never
/// from the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefundRoute {
    /// From the self pool back to the self funding source.
    SelfFunded,
    /// From the others pool back to the third-party funding source.
    ThirdParty,
    /// From the others pool back to the trust funding source: a trust-funded
    /// deposit made directly, before trust money had to come through a
    /// normal-account transfer.
    DirectTrust,
}

impl RefundRoute {
    /// The deposit's pool, debited: `self` or `others`.
    pub fn pool(self) -> &'static str {
        match self {
            Self::SelfFunded => "self",
            Self::ThirdParty | Self::DirectTrust => "others",
        }
    }

    /// The deposit's funding source sentinel, credited.
    pub fn sentinel(self) -> u128 {
        match self {
            Self::SelfFunded => SELF_FUNDING_SOURCE_TB_ID,
            Self::ThirdParty => THIRD_PARTY_FUNDING_SOURCE_TB_ID,
            Self::DirectTrust => TRUST_FUNDING_SOURCE_TB_ID,
        }
    }

    /// The TigerBeetle account of `account`'s pool that the refund debits.
    pub fn debit_account(self, account: &PurposeBoundAccount) -> u128 {
        match self {
            Self::SelfFunded => account.tb_self_account_id,
            Self::ThirdParty | Self::DirectTrust => account.tb_others_account_id,
        }
    }

    /// Where a refund of `deposit` goes, or why it can't go anywhere.
    fn of(deposit: &TransactionRecord) -> Result<Self, NotRefundable> {
        if deposit.account_kind != AccountKind::Pb
            || deposit.transaction_type != TransactionType::Deposit
        {
            return Err(NotRefundable::WrongType);
        }
        if deposit.reverses_transaction_id.is_some() {
            return Err(NotRefundable::IsItselfARefund);
        }
        if deposit.direction != TransactionDirection::Inbound {
            return Err(NotRefundable::WrongType);
        }
        if deposit.status != TransactionStatus::Posted {
            return Err(NotRefundable::NotPosted);
        }
        match (deposit.funding_type.as_deref(), deposit.pool.as_deref()) {
            (Some("self"), Some("self")) => Ok(Self::SelfFunded),
            (Some("third_party"), Some("others")) => Ok(Self::ThirdParty),
            // The PB-side leg of a normal-account transfer: its money came
            // from the normal account, and goes back by reversing the
            // transfer.
            (Some("trust"), _) if deposit.correlation_id.is_some() => {
                Err(NotRefundable::UseTransferReversal)
            }
            // A trust-funded deposit made directly debited the trust funding
            // source.
            (Some("trust"), Some("others")) => Ok(Self::DirectTrust),
            _ => Err(NotRefundable::UnknownFundingType),
        }
    }
}

/// Where a refund of `deposit` goes, if `deposit` can be refunded: a posted
/// deposit on a PB account, funded by self, a third party, or trust when it
/// was made directly. Anything else is `DepositNotRefundable`, naming the
/// reason.
impl TryFrom<&TransactionRecord> for RefundRoute {
    type Error = AppError;

    fn try_from(deposit: &TransactionRecord) -> Result<Self, AppError> {
        Self::of(deposit).map_err(|reason| AppError::DepositNotRefundable {
            deposit_id: deposit.id.to_string(),
            reason,
        })
    }
}

/// The longest description a refund takes, in characters, as for transfer
/// reversals.
pub const MAX_DESCRIPTION_CHARS: usize = 256;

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
    use crate::domain::destination::Destination;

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
            destination: Destination::default(),
            category: None,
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
    fn refused_because(row: &TransactionRecord) -> NotRefundable {
        match RefundRoute::try_from(row) {
            Err(AppError::DepositNotRefundable { deposit_id, reason }) => {
                assert_eq!(deposit_id, DEPOSIT.to_string());
                reason
            }
            other => panic!("expected DepositNotRefundable, got {other:?}"),
        }
    }

    #[test]
    fn a_self_funded_deposit_goes_back_from_the_self_pool_to_the_self_funding_source() {
        let route = RefundRoute::try_from(&deposit()).unwrap();
        assert_eq!(route, RefundRoute::SelfFunded);
        assert_eq!(route.pool(), "self");
        assert_eq!(route.sentinel(), SELF_FUNDING_SOURCE_TB_ID);
    }

    #[test]
    fn a_third_party_deposit_goes_back_from_the_others_pool_to_the_third_party_funding_source() {
        let row = TransactionRecord {
            pool: Some("others".into()),
            funding_type: Some("third_party".into()),
            ..deposit()
        };
        let route = RefundRoute::try_from(&row).unwrap();
        assert_eq!(route, RefundRoute::ThirdParty);
        assert_eq!(route.pool(), "others");
        assert_eq!(route.sentinel(), THIRD_PARTY_FUNDING_SOURCE_TB_ID);
    }

    #[test]
    fn a_route_debits_the_pool_it_names() {
        assert_eq!(RefundRoute::SelfFunded.debit_account(&account()), 11);
        assert_eq!(RefundRoute::ThirdParty.debit_account(&account()), 12);
        assert_eq!(RefundRoute::DirectTrust.debit_account(&account()), 12);
    }

    #[test]
    fn a_trust_funded_deposit_made_directly_goes_back_to_the_trust_funding_source() {
        let row = TransactionRecord {
            pool: Some("others".into()),
            funding_type: Some("trust".into()),
            ..deposit()
        };
        let route = RefundRoute::try_from(&row).unwrap();
        assert_eq!(route, RefundRoute::DirectTrust);
        assert_eq!(route.pool(), "others");
        assert_eq!(route.sentinel(), TRUST_FUNDING_SOURCE_TB_ID);
    }

    #[test]
    fn the_pb_side_leg_of_a_transfer_is_undone_by_reversing_the_transfer() {
        let leg = TransactionRecord {
            pool: Some("others".into()),
            funding_type: Some("trust".into()),
            correlation_id: Some(Uuid::from_u128(9)),
            ..deposit()
        };
        assert_eq!(refused_because(&leg), NotRefundable::UseTransferReversal);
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
                NotRefundable::UnknownFundingType,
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
            assert_eq!(
                refused_because(&row),
                NotRefundable::NotPosted,
                "{status:?}"
            );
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
        assert_eq!(refused_because(&refund), NotRefundable::IsItselfARefund);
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
            assert_eq!(refused_because(&row), NotRefundable::WrongType, "{row:?}");
        }
    }

    #[test]
    fn each_reason_names_itself_as_the_api_does() {
        for (reason, wire) in [
            (NotRefundable::WrongType, "wrong_type"),
            (NotRefundable::IsItselfARefund, "is_itself_a_refund"),
            (NotRefundable::NotPosted, "not_posted"),
            (NotRefundable::UseTransferReversal, "use_transfer_reversal"),
            (NotRefundable::UnknownFundingType, "unknown_funding_type"),
        ] {
            assert_eq!(reason.to_string(), wire);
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
