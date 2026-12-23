#![allow(dead_code)]

use uuid::Uuid;

use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::TransactionRecord;
use crate::error::AppError;

#[derive(Debug, Clone)]
pub struct TransferLegs {
    pub source_txn_id: Uuid,
    pub destination_txn_id: Uuid,
    pub correlation_id: Uuid,
}

impl TransferLegs {
    pub fn new() -> Self {
        Self {
            source_txn_id: Uuid::now_v7(),
            destination_txn_id: Uuid::now_v7(),
            correlation_id: Uuid::now_v7(),
        }
    }
}

impl Default for TransferLegs {
    fn default() -> Self {
        Self::new()
    }
}

/// The two rows of one transfer or reversal, which share a correlation id:
/// the normal account's leg and the PB account's leg.
#[derive(Debug, Clone)]
pub struct LegPair {
    pub normal: TransactionRecord,
    pub pb: TransactionRecord,
}

/// The rows of one correlation id, in any order. Anything but one normal
/// leg and one PB leg is a `DatabaseError`.
impl TryFrom<Vec<TransactionRecord>> for LegPair {
    type Error = AppError;

    fn try_from(legs: Vec<TransactionRecord>) -> Result<Self, Self::Error> {
        let incomplete = |found: String| {
            AppError::DatabaseError(format!("expected a normal leg and a pb leg, found {found}"))
        };
        let [first, second] = <[TransactionRecord; 2]>::try_from(legs)
            .map_err(|legs| incomplete(format!("{} legs", legs.len())))?;
        match (first.account_kind, second.account_kind) {
            (AccountKind::Normal, AccountKind::Pb) => Ok(Self {
                normal: first,
                pb: second,
            }),
            (AccountKind::Pb, AccountKind::Normal) => Ok(Self {
                normal: second,
                pb: first,
            }),
            (kind, _) => Err(incomplete(format!("two {} legs", kind.as_str()))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::destination::Destination;
    use crate::domain::transaction::{TransactionDirection, TransactionStatus, TransactionType};

    fn leg(account_kind: AccountKind) -> TransactionRecord {
        TransactionRecord {
            id: Uuid::now_v7(),
            account_id: Uuid::now_v7(),
            account_kind,
            transaction_type: TransactionType::Transfer,
            status: TransactionStatus::Posted,
            amount: 1000,
            pool: None,
            direction: TransactionDirection::Outbound,
            source_ifsc: None,
            source_account: None,
            gateway_ref: None,
            timeout_seconds: None,
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: None,
            tb_transfer_id: 0,
            idempotency_key: None,
            correlation_id: Some(Uuid::from_u128(1)),
            reverses_transaction_id: None,
            destination: Destination::default(),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn a_normal_and_a_pb_leg_pair_up_in_either_order() {
        let (normal, pb) = (leg(AccountKind::Normal), leg(AccountKind::Pb));
        for legs in [
            vec![normal.clone(), pb.clone()],
            vec![pb.clone(), normal.clone()],
        ] {
            let pair = LegPair::try_from(legs).unwrap();
            assert_eq!((pair.normal.id, pair.pb.id), (normal.id, pb.id));
        }
    }

    #[test]
    fn anything_but_one_leg_of_each_kind_is_refused() {
        for legs in [
            vec![],
            vec![leg(AccountKind::Normal)],
            vec![leg(AccountKind::Normal), leg(AccountKind::Normal)],
            vec![leg(AccountKind::Pb), leg(AccountKind::Pb)],
            vec![
                leg(AccountKind::Normal),
                leg(AccountKind::Pb),
                leg(AccountKind::Pb),
            ],
        ] {
            let count = legs.len();
            assert!(
                matches!(LegPair::try_from(legs), Err(AppError::DatabaseError(_))),
                "{count} legs"
            );
        }
    }

    #[test]
    fn legs_have_distinct_ids() {
        let legs = TransferLegs::new();
        assert_ne!(legs.source_txn_id, legs.destination_txn_id);
        assert_ne!(legs.source_txn_id, legs.correlation_id);
        assert_ne!(legs.destination_txn_id, legs.correlation_id);
    }
}
