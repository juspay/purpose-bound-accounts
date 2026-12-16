use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::banking::{AccountNumber, Ifsc};
use crate::domain::pool::PoolType;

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

/// What an operation asks of one account. Each leg of an operation checks
/// its own account: the debited one for spending or money out, the credited
/// one for money in or refunds in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountUse {
    /// Deposits; the credit of a transfer into the account.
    MoneyIn,
    /// Payments; the debit of a transfer out of a normal account.
    Spending,
    /// Payment refunds; the credit of a transfer reversal.
    RefundIn,
    /// Withdrawals and deposit refunds; the debit of a transfer reversal and
    /// of a transfer to a normal account.
    MoneyOut,
    /// Posting or voiding a hold that already exists.
    HoldResolution,
}

impl AccountUse {
    fn describe(self) -> &'static str {
        match self {
            Self::MoneyIn => "money in",
            Self::Spending => "spending",
            Self::RefundIn => "refunds in",
            Self::MoneyOut => "money out",
            Self::HoldResolution => "posting or voiding holds",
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

    /// Whether this status allows `account_use`:
    ///
    /// |                  | Active | Settling | Frozen | Closed |
    /// |------------------|--------|----------|--------|--------|
    /// | money in         | yes    | no       | no     | no     |
    /// | spending         | yes    | no       | no     | no     |
    /// | refunds in       | yes    | yes      | no     | no     |
    /// | money out        | yes    | yes      | no     | no     |
    /// | post/void holds  | yes    | yes      | yes    | no     |
    pub fn allows(self, account_use: AccountUse) -> bool {
        match account_use {
            AccountUse::MoneyIn => self.allows_money_in(),
            AccountUse::Spending => self.allows_spending(),
            AccountUse::RefundIn => self.allows_refund_in(),
            AccountUse::MoneyOut => self.allows_money_out(),
            AccountUse::HoldResolution => self.allows_hold_resolution(),
        }
    }

    pub fn allows_money_in(self) -> bool {
        self == Self::Active
    }

    pub fn allows_spending(self) -> bool {
        self == Self::Active
    }

    pub fn allows_refund_in(self) -> bool {
        matches!(self, Self::Active | Self::Settling)
    }

    pub fn allows_money_out(self) -> bool {
        matches!(self, Self::Active | Self::Settling)
    }

    pub fn allows_hold_resolution(self) -> bool {
        self != Self::Closed
    }

    /// `Ok` when this status allows `account_use` on `account_id`; otherwise
    /// the message for `PbAccountNotActive` / `NormalAccountNotActive`, naming
    /// the status and what it refuses.
    pub fn check(self, account_id: Uuid, account_use: AccountUse) -> Result<(), String> {
        if self.allows(account_use) {
            Ok(())
        } else {
            Err(format!(
                "{account_id} is {}, which does not allow {}",
                self.as_str(),
                account_use.describe()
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
    use crate::domain::account::AccountUse::{
        HoldResolution, MoneyIn, MoneyOut, RefundIn, Spending,
    };

    /// The rule table of design C1, row by row.
    #[test]
    fn each_status_allows_what_the_table_says() {
        let table = [
            (MoneyIn, [true, false, false, false]),
            (Spending, [true, false, false, false]),
            (RefundIn, [true, true, false, false]),
            (MoneyOut, [true, true, false, false]),
            (HoldResolution, [true, true, true, false]),
        ];
        for (account_use, expected) in table {
            for (status, allowed) in [Active, Settling, Frozen, Closed].into_iter().zip(expected) {
                assert_eq!(
                    status.allows(account_use),
                    allowed,
                    "{status:?} × {account_use:?}"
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
    fn a_refusal_names_the_account_the_status_and_the_use() {
        let id = Uuid::nil();
        assert_eq!(
            Settling.check(id, MoneyIn).unwrap_err(),
            format!("{id} is settling, which does not allow money in")
        );
        assert!(Active.check(id, MoneyIn).is_ok());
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
