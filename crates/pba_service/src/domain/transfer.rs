use uuid::Uuid;

use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{TransactionDirection, TransactionRecord, TransactionType};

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

/// What a transfer records, told from its legs: the rows sharing its
/// `correlation_id`, one on a normal account and one on a PB account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferKind {
    /// Normal account → PB others pool: the normal-side row is an outbound
    /// `transfer`, the PB-side row an inbound `deposit`.
    NormalToPb,
    /// PB others pool → normal account, undoing part of a normal → PB
    /// transfer: the normal-side row is an inbound `transfer` linked to it.
    Reversal,
    /// A PB account's pool → normal account: the normal-side row is an
    /// inbound `transfer` linked to nothing.
    PbToNormal,
}

impl TransferKind {
    /// The kind of transfer a normal-account `transfer` row is a leg of,
    /// from the row alone; `None` for any other row. A PB-side row can't
    /// say: a reversal's and a transfer to a normal account's look alike.
    pub fn of_normal_leg(row: &TransactionRecord) -> Option<Self> {
        if row.account_kind != AccountKind::Normal
            || row.transaction_type != TransactionType::Transfer
        {
            return None;
        }
        Some(match (row.direction, row.reverses_transaction_id) {
            (TransactionDirection::Outbound, _) => Self::NormalToPb,
            (TransactionDirection::Inbound, Some(_)) => Self::Reversal,
            (TransactionDirection::Inbound, None) => Self::PbToNormal,
        })
    }

    /// The kind of transfer `legs` record, in any order; `None` unless
    /// they are one normal-side and one PB-side row that fit together.
    pub fn of(legs: &[TransactionRecord]) -> Option<Self> {
        let [a, b] = legs else { return None };
        let (normal, pb) = match (a.account_kind, b.account_kind) {
            (AccountKind::Normal, AccountKind::Pb) => (a, b),
            (AccountKind::Pb, AccountKind::Normal) => (b, a),
            _ => return None,
        };
        let kind = Self::of_normal_leg(normal)?;
        let pb_side = match kind {
            Self::NormalToPb => (TransactionType::Deposit, TransactionDirection::Inbound),
            Self::Reversal | Self::PbToNormal => {
                (TransactionType::Transfer, TransactionDirection::Outbound)
            }
        };
        ((pb.transaction_type, pb.direction) == pb_side).then_some(kind)
    }

    /// The leg whose id is the id of the transfer `legs` record, the one its
    /// routes and the admin transfer page take: the PB-side row of a
    /// transfer to a normal account, the normal-side row of a normal → PB
    /// transfer or a reversal. `None` unless `legs` are a transfer's.
    pub fn id_leg(legs: &[TransactionRecord]) -> Option<&TransactionRecord> {
        let side = match Self::of(legs)? {
            Self::PbToNormal => AccountKind::Pb,
            Self::NormalToPb | Self::Reversal => AccountKind::Normal,
        };
        legs.iter().find(|leg| leg.account_kind == side)
    }

    /// Whether `/normal-accounts/{id}/transfers/{row}/post|void` handles
    /// `row`: a normal → PB transfer's normal-side row or a reversal's.
    /// A transfer to a normal account has its own routes on the PB account,
    /// and no PB-side row goes through these.
    pub fn uses_normal_account_routes(row: &TransactionRecord) -> bool {
        matches!(
            Self::of_normal_leg(row),
            Some(Self::NormalToPb | Self::Reversal)
        )
    }

    /// How the admin pages name the way the money went.
    pub fn label(self) -> &'static str {
        match self {
            Self::NormalToPb => "Normal → PB transfer",
            Self::Reversal => "Reversal: PB → normal",
            Self::PbToNormal => "PB → normal transfer",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::transaction::TransactionStatus;

    fn leg(
        account_kind: AccountKind,
        transaction_type: TransactionType,
        direction: TransactionDirection,
        reverses: Option<Uuid>,
    ) -> TransactionRecord {
        TransactionRecord {
            id: Uuid::now_v7(),
            account_id: Uuid::now_v7(),
            account_kind,
            transaction_type,
            status: TransactionStatus::Pending,
            amount: 1000,
            pool: None,
            direction,
            source_ifsc: None,
            source_account: None,
            gateway_ref: None,
            timeout_seconds: None,
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: None,
            tb_transfer_id: 7,
            idempotency_key: None,
            correlation_id: Some(Uuid::from_u128(9)),
            reverses_transaction_id: reverses,
            destination_ifsc: None,
            destination_account_masked: None,
            destination_vpa: None,
            category: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    fn normal_to_pb() -> Vec<TransactionRecord> {
        vec![
            leg(
                AccountKind::Normal,
                TransactionType::Transfer,
                TransactionDirection::Outbound,
                None,
            ),
            leg(
                AccountKind::Pb,
                TransactionType::Deposit,
                TransactionDirection::Inbound,
                None,
            ),
        ]
    }

    fn reversal() -> Vec<TransactionRecord> {
        vec![
            leg(
                AccountKind::Pb,
                TransactionType::Transfer,
                TransactionDirection::Outbound,
                None,
            ),
            leg(
                AccountKind::Normal,
                TransactionType::Transfer,
                TransactionDirection::Inbound,
                Some(Uuid::from_u128(3)),
            ),
        ]
    }

    fn pb_to_normal() -> Vec<TransactionRecord> {
        vec![
            leg(
                AccountKind::Pb,
                TransactionType::Transfer,
                TransactionDirection::Outbound,
                None,
            ),
            leg(
                AccountKind::Normal,
                TransactionType::Transfer,
                TransactionDirection::Inbound,
                None,
            ),
        ]
    }

    #[test]
    fn each_kind_is_told_from_its_legs_in_any_order() {
        for (mut legs, kind) in [
            (normal_to_pb(), TransferKind::NormalToPb),
            (reversal(), TransferKind::Reversal),
            (pb_to_normal(), TransferKind::PbToNormal),
        ] {
            assert_eq!(TransferKind::of(&legs), Some(kind));
            legs.reverse();
            assert_eq!(TransferKind::of(&legs), Some(kind));
        }
    }

    #[test]
    fn a_normal_side_row_alone_tells_the_kind() {
        assert_eq!(
            TransferKind::of_normal_leg(&normal_to_pb()[0]),
            Some(TransferKind::NormalToPb)
        );
        assert_eq!(
            TransferKind::of_normal_leg(&reversal()[1]),
            Some(TransferKind::Reversal)
        );
        assert_eq!(
            TransferKind::of_normal_leg(&pb_to_normal()[1]),
            Some(TransferKind::PbToNormal)
        );
    }

    #[test]
    fn pb_rows_and_other_rows_are_no_normal_side_leg() {
        assert_eq!(TransferKind::of_normal_leg(&pb_to_normal()[0]), None);
        let deposit = leg(
            AccountKind::Normal,
            TransactionType::Deposit,
            TransactionDirection::Inbound,
            None,
        );
        assert_eq!(TransferKind::of_normal_leg(&deposit), None);
    }

    #[test]
    fn anything_but_one_leg_on_each_side_is_no_transfer() {
        assert_eq!(TransferKind::of(&pb_to_normal()[..1]), None);
        let mut three = pb_to_normal();
        three.push(three[0].clone());
        assert_eq!(TransferKind::of(&three), None);
        let mut pb_side_deposit = pb_to_normal();
        pb_side_deposit[0].transaction_type = TransactionType::Deposit;
        assert_eq!(TransferKind::of(&pb_side_deposit), None);
        let both_normal = vec![pb_to_normal()[1].clone(), normal_to_pb()[0].clone()];
        assert_eq!(TransferKind::of(&both_normal), None);
    }

    #[test]
    fn a_transfer_to_a_normal_account_goes_by_its_pb_side_row() {
        let mut legs = pb_to_normal();
        let pb_row = legs[0].id;
        assert_eq!(TransferKind::id_leg(&legs).map(|l| l.id), Some(pb_row));
        legs.reverse();
        assert_eq!(TransferKind::id_leg(&legs).map(|l| l.id), Some(pb_row));
    }

    #[test]
    fn a_normal_to_pb_transfer_and_a_reversal_go_by_their_normal_side_row() {
        let normal_to_pb = normal_to_pb();
        assert_eq!(
            TransferKind::id_leg(&normal_to_pb).map(|l| l.id),
            Some(normal_to_pb[0].id)
        );
        let reversal = reversal();
        assert_eq!(
            TransferKind::id_leg(&reversal).map(|l| l.id),
            Some(reversal[1].id)
        );
    }

    #[test]
    fn rows_that_are_no_transfer_have_no_id_leg() {
        assert!(TransferKind::id_leg(&pb_to_normal()[..1]).is_none());
        let both_normal = vec![pb_to_normal()[1].clone(), normal_to_pb()[0].clone()];
        assert!(TransferKind::id_leg(&both_normal).is_none());
    }

    #[test]
    fn legs_have_distinct_ids() {
        let legs = TransferLegs::new();
        assert_ne!(legs.source_txn_id, legs.destination_txn_id);
        assert_ne!(legs.source_txn_id, legs.correlation_id);
        assert_ne!(legs.destination_txn_id, legs.correlation_id);
    }

    #[test]
    fn only_normal_to_pb_transfers_and_reversals_use_the_normal_account_routes() {
        let (normal_to_pb, reversal, pb_to_normal) = (normal_to_pb(), reversal(), pb_to_normal());
        assert!(TransferKind::uses_normal_account_routes(&normal_to_pb[0]));
        assert!(TransferKind::uses_normal_account_routes(&reversal[1]));
        // The normal side of a transfer to a normal account, and every PB-side row.
        for row in [
            &pb_to_normal[1],
            &pb_to_normal[0],
            &reversal[0],
            &normal_to_pb[1],
        ] {
            assert!(!TransferKind::uses_normal_account_routes(row), "{row:?}");
        }
    }

    #[test]
    fn each_kind_names_the_way_the_money_went() {
        assert_eq!(TransferKind::NormalToPb.label(), "Normal → PB transfer");
        assert_eq!(TransferKind::Reversal.label(), "Reversal: PB → normal");
        assert_eq!(TransferKind::PbToNormal.label(), "PB → normal transfer");
    }
}
