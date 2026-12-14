use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum PoolType {
    SelfContribution,
    OthersContribution,
}

impl PoolType {
    /// The pool's name in requests and rows: `self` or `others`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SelfContribution => "self",
            Self::OthersContribution => "others",
        }
    }

    /// The pool a request or a row names; `None` for any other name.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "self" => Some(Self::SelfContribution),
            "others" => Some(Self::OthersContribution),
            _ => None,
        }
    }
}

/// The balances of both pools of an account, from TigerBeetle.
#[derive(Debug, Clone, Default, Serialize)]
pub struct PoolBalance {
    /// Posted credits minus posted debits.
    pub self_contribution: u64,
    pub others_contribution: u64,
    /// Pending credits: holds that will bring money in.
    pub pending_self: u64,
    pub pending_others: u64,
    /// Pending debits: holds that will take money out.
    pub pending_debits_self: u64,
    pub pending_debits_others: u64,
}

impl PoolBalance {
    pub fn total(&self) -> u64 {
        self.self_contribution + self.others_contribution
    }

    /// Self-pool money that can be spent now: posted minus pending debits.
    pub fn available_self(&self) -> u64 {
        self.self_contribution
            .saturating_sub(self.pending_debits_self)
    }

    /// Others-pool money that can be spent now: posted minus pending debits.
    pub fn available_others(&self) -> u64 {
        self.others_contribution
            .saturating_sub(self.pending_debits_others)
    }

    pub fn available_total(&self) -> u64 {
        self.available_self() + self.available_others()
    }
}

/// Determines the debit split across pools for a payment.
/// Others-contribution is used first, then self-contribution.
#[derive(Debug, Clone)]
pub struct PaymentSplit {
    pub from_others: u64,
    pub from_self: u64,
}

impl PaymentSplit {
    /// Splits a payment across the pools by what each can spend now: the
    /// others pool first, the rest from self. `None` if the available total
    /// is short.
    pub fn calculate(balance: &PoolBalance, amount: u64) -> Option<Self> {
        if balance.available_total() < amount {
            return None;
        }
        let others = balance.available_others();
        if others >= amount {
            Some(Self {
                from_others: amount,
                from_self: 0,
            })
        } else {
            Some(Self {
                from_others: others,
                from_self: amount - others,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_names_round_trip() {
        for pool in [PoolType::SelfContribution, PoolType::OthersContribution] {
            assert_eq!(PoolType::parse(pool.as_str()), Some(pool));
        }
        assert_eq!(PoolType::SelfContribution.as_str(), "self");
        assert_eq!(PoolType::OthersContribution.as_str(), "others");
    }

    #[test]
    fn an_unknown_pool_name_is_none() {
        for name in ["both", "Self", ""] {
            assert_eq!(PoolType::parse(name), None, "{name:?}");
        }
    }

    fn posted(self_contribution: u64, others_contribution: u64) -> PoolBalance {
        PoolBalance {
            self_contribution,
            others_contribution,
            ..Default::default()
        }
    }

    #[test]
    fn payment_split_others_sufficient() {
        let split = PaymentSplit::calculate(&posted(1000, 5000), 3000).unwrap();
        assert_eq!(split.from_others, 3000);
        assert_eq!(split.from_self, 0);
    }

    #[test]
    fn payment_split_mixed() {
        let split = PaymentSplit::calculate(&posted(3000, 2000), 4000).unwrap();
        assert_eq!(split.from_others, 2000);
        assert_eq!(split.from_self, 2000);
    }

    #[test]
    fn payment_split_self_only() {
        let split = PaymentSplit::calculate(&posted(5000, 0), 3000).unwrap();
        assert_eq!(split.from_others, 0);
        assert_eq!(split.from_self, 3000);
    }

    #[test]
    fn payment_split_insufficient() {
        assert!(PaymentSplit::calculate(&posted(1000, 1000), 3000).is_none());
    }

    #[test]
    fn available_is_posted_minus_pending_debits() {
        let balance = PoolBalance {
            pending_debits_self: 500,
            pending_debits_others: 1500,
            ..posted(3000, 2000)
        };
        assert_eq!(balance.available_self(), 2500);
        assert_eq!(balance.available_others(), 500);
        assert_eq!(balance.available_total(), 3000);
    }

    #[test]
    fn available_is_never_negative() {
        let balance = PoolBalance {
            pending_debits_others: 1500,
            ..posted(0, 1000)
        };
        assert_eq!(balance.available_others(), 0);
    }

    #[test]
    fn payment_split_takes_from_self_what_a_hold_reserves_on_others() {
        let balance = PoolBalance {
            pending_debits_others: 2000,
            ..posted(4000, 3000)
        };
        let split = PaymentSplit::calculate(&balance, 2000).unwrap();
        assert_eq!(split.from_others, 1000);
        assert_eq!(split.from_self, 1000);
    }

    #[test]
    fn payment_split_counts_holds_when_checking_the_total() {
        let balance = PoolBalance {
            pending_debits_self: 500,
            ..posted(1000, 1000)
        };
        assert!(PaymentSplit::calculate(&balance, 2000).is_none());
    }
}
