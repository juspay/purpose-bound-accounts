use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::banking::{AccountNumber, Ifsc};
use crate::domain::pool::PoolType;
use crate::error::AppError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountStatus {
    Active,
    /// Money is being moved out: no new money in and no spending; refunds,
    /// payouts and post or void of holds still work.
    Settling,
    Frozen,
    Closed,
}

/// An operation on an account. An operation that touches two accounts
/// checks each for its own side: a transfer checks the sending account for
/// the transfer out and the receiving one for the transfer in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// A deposit into the account.
    Deposit,
    /// A payment from a PB account.
    Payment,
    /// A transfer arriving in the account.
    TransferIn,
    /// A normal account sending a transfer to a PB account.
    TransferToPb,
    /// A PB account sending a transfer to a normal account.
    TransferToNormal,
    /// A refund of a payment, back into the PB account.
    PaymentRefund,
    /// A refund of a deposit, out of the PB account.
    DepositRefund,
    /// A withdrawal out of the account.
    Withdrawal,
    /// A transfer reversal taking money back out of the PB account.
    ReversalOut,
    /// A transfer reversal returning money to the normal account.
    ReversalIn,
    /// Posting or voiding a hold that already exists.
    PostOrVoidHold,
}

impl Operation {
    fn describe(self) -> &'static str {
        match self {
            Self::Deposit => "deposits",
            Self::Payment => "payments",
            Self::TransferIn => "transfers in",
            Self::TransferToPb => "transfers to PB accounts",
            Self::TransferToNormal => "transfers to normal accounts",
            Self::PaymentRefund => "payment refunds",
            Self::DepositRefund => "deposit refunds",
            Self::Withdrawal => "withdrawals",
            Self::ReversalOut => "transfer reversals out",
            Self::ReversalIn => "transfer reversals in",
            Self::PostOrVoidHold => "posting or voiding holds",
        }
    }
}

impl AccountStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Settling => "settling",
            Self::Frozen => "frozen",
            Self::Closed => "closed",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "active" => Some(Self::Active),
            "settling" => Some(Self::Settling),
            "frozen" => Some(Self::Frozen),
            "closed" => Some(Self::Closed),
            _ => None,
        }
    }

    /// Whether this status allows `operation`:
    ///
    /// |                              | Active | Settling | Frozen | Closed |
    /// |------------------------------|--------|----------|--------|--------|
    /// | deposits                     | yes    | no       | no     | no     |
    /// | payments                     | yes    | no       | no     | no     |
    /// | transfers in                 | yes    | no       | no     | no     |
    /// | transfers to PB accounts     | yes    | no       | no     | no     |
    /// | transfers to normal accounts | yes    | yes      | no     | no     |
    /// | payment refunds              | yes    | yes      | no     | no     |
    /// | deposit refunds              | yes    | yes      | no     | no     |
    /// | withdrawals                  | yes    | yes      | no     | no     |
    /// | transfer reversals out       | yes    | yes      | no     | no     |
    /// | transfer reversals in        | yes    | yes      | no     | no     |
    /// | posting or voiding holds     | yes    | yes      | yes    | no     |
    pub fn allows(self, operation: Operation) -> bool {
        match operation {
            Operation::Deposit
            | Operation::Payment
            | Operation::TransferIn
            | Operation::TransferToPb => self == Self::Active,
            Operation::TransferToNormal
            | Operation::PaymentRefund
            | Operation::DepositRefund
            | Operation::Withdrawal
            | Operation::ReversalOut
            | Operation::ReversalIn => matches!(self, Self::Active | Self::Settling),
            Operation::PostOrVoidHold => self != Self::Closed,
        }
    }

    /// `Ok` when this status allows `operation` on `account_id`; otherwise
    /// the message for `PbAccountNotActive` / `NormalAccountNotActive`, naming
    /// the status and what it refuses.
    pub fn check(self, account_id: Uuid, operation: Operation) -> Result<(), String> {
        if self.allows(operation) {
            Ok(())
        } else {
            Err(format!(
                "{account_id} is {}, which does not allow {}",
                self.as_str(),
                operation.describe()
            ))
        }
    }

    /// Whether an account may move from this status to `to`. Active,
    /// Settling and Frozen move freely among themselves, and any of them may
    /// close. Closed is final. Moving to the current status is a no-op and
    /// allowed.
    pub fn can_transition_to(self, to: AccountStatus) -> bool {
        self == to || self != Self::Closed
    }

    /// The admin pages' CSS class for this status.
    pub fn css_class(&self) -> &'static str {
        match self {
            Self::Active => "status-active",
            Self::Settling => "status-settling",
            Self::Frozen => "status-frozen",
            Self::Closed => "status-closed",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PurposeBoundAccount {
    pub id: Uuid,
    pub holder_id: String,
    pub purpose_code: String,
    pub origin_ifsc: Option<Ifsc>,
    pub origin_account_number: Option<AccountNumber>,
    pub vpa: Option<String>,
    pub virtual_ifsc: Option<Ifsc>,
    pub virtual_account_number: Option<AccountNumber>,
    pub tb_self_account_id: u128,
    pub tb_others_account_id: u128,
    pub kyc_tier: String,
    pub status: AccountStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl PurposeBoundAccount {
    /// Check if a deposit source matches the origin bank details.
    ///
    /// Returns `false` when origin details are absent — an account with no
    /// origin can never be matched as a self source, so callers must pass an
    /// explicit `funding_type` (e.g. `self`) to reach the self pool.
    pub fn is_origin_source(&self, source_ifsc: &str, source_account_number: &str) -> bool {
        match (&self.origin_ifsc, &self.origin_account_number) {
            (Some(ifsc), Some(account_number)) => {
                ifsc.as_str() == source_ifsc && account_number.as_str() == source_account_number
            }
            _ => false,
        }
    }

    /// `Ok` when the account's status allows `operation`; otherwise
    /// `PbAccountNotActive`, naming the status and what it refuses.
    pub fn check_status_for(&self, operation: Operation) -> Result<(), AppError> {
        self.status
            .check(self.id, operation)
            .map_err(AppError::PbAccountNotActive)
    }

    /// The TigerBeetle account behind `pool`.
    pub fn tb_pool_account_id(&self, pool: PoolType) -> u128 {
        match pool {
            PoolType::SelfContribution => self.tb_self_account_id,
            PoolType::OthersContribution => self.tb_others_account_id,
        }
    }
}

/// Deterministic u128 ID derivation from UUID for TigerBeetle accounts.
pub fn tb_self_id(account_id: Uuid) -> u128 {
    u128::from_be_bytes(*account_id.as_bytes())
}

/// Derives the others-contribution TB account ID by flipping the high bit.
pub fn tb_others_id(account_id: Uuid) -> u128 {
    let mut bytes = *account_id.as_bytes();
    bytes[0] ^= 0x80;
    u128::from_be_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tb_pool_account_id_picks_the_pools_account() {
        let account = PurposeBoundAccount {
            id: Uuid::now_v7(),
            holder_id: "test-holder".to_string(),
            purpose_code: "health".to_string(),
            origin_ifsc: None,
            origin_account_number: None,
            vpa: None,
            virtual_ifsc: None,
            virtual_account_number: None,
            tb_self_account_id: 1,
            tb_others_account_id: 2,
            kyc_tier: "minimum".to_string(),
            status: AccountStatus::Active,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        assert_eq!(account.tb_pool_account_id(PoolType::SelfContribution), 1);
        assert_eq!(account.tb_pool_account_id(PoolType::OthersContribution), 2);
    }

    #[test]
    fn tb_ids_are_distinct() {
        let id = Uuid::now_v7();
        assert_ne!(tb_self_id(id), tb_others_id(id));
    }

    #[test]
    fn tb_ids_are_deterministic() {
        let id = Uuid::now_v7();
        assert_eq!(tb_self_id(id), tb_self_id(id));
        assert_eq!(tb_others_id(id), tb_others_id(id));
    }

    #[test]
    fn origin_source_match() {
        let account = PurposeBoundAccount {
            id: Uuid::now_v7(),
            holder_id: "test-holder".to_string(),
            purpose_code: "health".to_string(),
            origin_ifsc: Some(Ifsc::parse("HDFC0001234").unwrap()),
            origin_account_number: Some(AccountNumber::parse("1234567890").unwrap()),
            vpa: None,
            virtual_ifsc: None,
            virtual_account_number: None,
            tb_self_account_id: 1,
            tb_others_account_id: 2,
            kyc_tier: "minimum".to_string(),
            status: AccountStatus::Active,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };

        assert!(account.is_origin_source("HDFC0001234", "1234567890"));
        assert!(!account.is_origin_source("ICIC0005678", "1234567890"));
        assert!(!account.is_origin_source("HDFC0001234", "9999999999"));
    }

    #[test]
    fn origin_source_never_matches_when_origin_absent() {
        let account = PurposeBoundAccount {
            id: Uuid::now_v7(),
            holder_id: "test-holder".to_string(),
            purpose_code: "health".to_string(),
            origin_ifsc: None,
            origin_account_number: None,
            vpa: None,
            virtual_ifsc: None,
            virtual_account_number: None,
            tb_self_account_id: 1,
            tb_others_account_id: 2,
            kyc_tier: "minimum".to_string(),
            status: AccountStatus::Active,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };

        assert!(!account.is_origin_source("HDFC0001234", "1234567890"));
    }

    use crate::domain::account::AccountStatus::{Active, Closed, Frozen, Settling};
    use crate::domain::account::Operation::{
        Deposit, DepositRefund, Payment, PaymentRefund, PostOrVoidHold, ReversalIn, ReversalOut,
        TransferIn, TransferToNormal, TransferToPb, Withdrawal,
    };

    /// The rule table of design C1, row by row.
    #[test]
    fn each_status_allows_what_the_table_says() {
        let table = [
            (Deposit, [true, false, false, false]),
            (Payment, [true, false, false, false]),
            (TransferIn, [true, false, false, false]),
            (TransferToPb, [true, false, false, false]),
            (TransferToNormal, [true, true, false, false]),
            (PaymentRefund, [true, true, false, false]),
            (DepositRefund, [true, true, false, false]),
            (Withdrawal, [true, true, false, false]),
            (ReversalOut, [true, true, false, false]),
            (ReversalIn, [true, true, false, false]),
            (PostOrVoidHold, [true, true, true, false]),
        ];
        for (operation, expected) in table {
            for (status, allowed) in [Active, Settling, Frozen, Closed].into_iter().zip(expected) {
                assert_eq!(
                    status.allows(operation),
                    allowed,
                    "{status:?} × {operation:?}"
                );
            }
        }
    }

    #[test]
    fn settling_round_trips() {
        assert_eq!(Settling.as_str(), "settling");
        assert_eq!(AccountStatus::from_str("settling"), Some(Settling));
        assert_eq!(AccountStatus::from_str("SETTLING"), Some(Settling));
    }

    #[test]
    fn an_unknown_status_is_none() {
        assert_eq!(AccountStatus::from_str("paused"), None);
    }

    #[test]
    fn a_refusal_names_the_account_the_status_and_the_operation() {
        let id = Uuid::nil();
        assert_eq!(
            Settling.check(id, Deposit).unwrap_err(),
            format!("{id} is settling, which does not allow deposits")
        );
        assert!(Active.check(id, Deposit).is_ok());
    }

    #[test]
    fn transitions_follow_the_table() {
        // (from, to, allowed): every pair, written out.
        let table = [
            (Active, Active, true),
            (Active, Settling, true),
            (Active, Frozen, true),
            (Active, Closed, true),
            (Settling, Active, true),
            (Settling, Settling, true),
            (Settling, Frozen, true),
            (Settling, Closed, true),
            (Frozen, Active, true),
            (Frozen, Settling, true),
            (Frozen, Frozen, true),
            (Frozen, Closed, true),
            (Closed, Active, false),
            (Closed, Settling, false),
            (Closed, Frozen, false),
            (Closed, Closed, true),
        ];
        for (from, to, allowed) in table {
            assert_eq!(from.can_transition_to(to), allowed, "{from:?} → {to:?}");
        }
    }

    #[test]
    fn each_status_has_its_css_class() {
        assert_eq!(Active.css_class(), "status-active");
        assert_eq!(Settling.css_class(), "status-settling");
        assert_eq!(Frozen.css_class(), "status-frozen");
        assert_eq!(Closed.css_class(), "status-closed");
    }
}
