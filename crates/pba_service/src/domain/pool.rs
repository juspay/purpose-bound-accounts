use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum PoolType {
    SelfContribution,
    OthersContribution,
}

/// One TigerBeetle account's balance.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct SingleBalance {
    /// Posted credits minus posted debits.
    pub posted: u64,
    /// Pending credits: holds that will bring money in.
    pub pending: u64,
    /// Pending debits: holds that will take money out.
    pub pending_debits: u64,
}

impl SingleBalance {
    /// Money that can be spent now: posted minus pending debits.
    pub fn available(&self) -> u64 {
        self.posted.saturating_sub(self.pending_debits)
    }
}

/// The balances of both pools of an account, from TigerBeetle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct PoolBalance {
    pub self_pool: SingleBalance,
    pub others_pool: SingleBalance,
}

impl PoolBalance {
    /// Posted money in both pools.
    pub fn total(&self) -> u64 {
        self.self_pool.posted + self.others_pool.posted
    }

    /// Money in both pools that can be spent now.
    pub fn available_total(&self) -> u64 {
        self.self_pool.available() + self.others_pool.available()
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
        let others = balance.others_pool.available();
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

    fn pool(posted: u64, pending_debits: u64) -> SingleBalance {
        SingleBalance {
            posted,
            pending_debits,
            ..Default::default()
        }
    }

    fn posted(self_posted: u64, others_posted: u64) -> PoolBalance {
        PoolBalance {
            self_pool: pool(self_posted, 0),
            others_pool: pool(others_posted, 0),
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
            self_pool: pool(3000, 500),
            others_pool: pool(2000, 1500),
        };
        assert_eq!(balance.self_pool.available(), 2500);
        assert_eq!(balance.others_pool.available(), 500);
        assert_eq!(balance.available_total(), 3000);
    }

    #[test]
    fn available_is_never_negative() {
        assert_eq!(pool(1000, 1500).available(), 0);
    }

    #[test]
    fn payment_split_takes_from_self_what_a_hold_reserves_on_others() {
        let balance = PoolBalance {
            self_pool: pool(4000, 0),
            others_pool: pool(3000, 2000),
        };
        let split = PaymentSplit::calculate(&balance, 2000).unwrap();
        assert_eq!(split.from_others, 1000);
        assert_eq!(split.from_self, 1000);
    }

    #[test]
    fn payment_split_counts_holds_when_checking_the_total() {
        let balance = PoolBalance {
            self_pool: pool(1000, 500),
            others_pool: pool(1000, 0),
        };
        assert!(PaymentSplit::calculate(&balance, 2000).is_none());
    }
}
