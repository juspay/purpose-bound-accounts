use uuid::Uuid;

use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{
    TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};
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

impl LegPair {
    /// The leg on the `side` account.
    pub fn leg(&self, side: AccountKind) -> &TransactionRecord {
        match side {
            AccountKind::Normal => &self.normal,
            AccountKind::Pb => &self.pb,
        }
    }

    /// The kind of transfer the legs record; `None` unless the PB-side row
    /// fits the kind the normal-side row tells.
    pub fn kind(&self) -> Option<TransferKind> {
        let kind = TransferKind::of_normal_leg(&self.normal)?;
        let pb_side = match kind {
            TransferKind::NormalToPb => (TransactionType::Deposit, TransactionDirection::Inbound),
            TransferKind::Reversal | TransferKind::PbToNormal => {
                (TransactionType::Transfer, TransactionDirection::Outbound)
            }
        };
        ((self.pb.transaction_type, self.pb.direction) == pb_side).then_some(kind)
    }

    /// The leg whose id is the transfer's id, the one its routes and the
    /// admin transfer page take (`TransferKind::home`). `None` unless the
    /// legs are a transfer's.
    pub fn id_leg(&self) -> Option<&TransactionRecord> {
        self.kind().map(|kind| self.leg(kind.home()))
    }

    /// The legs, both in `status`.
    pub fn with_status(self, status: TransactionStatus) -> Self {
        Self {
            normal: TransactionRecord {
                status,
                ..self.normal
            },
            pb: TransactionRecord { status, ..self.pb },
        }
    }
}

/// Both legs, the PB leg first.
impl<'a> IntoIterator for &'a LegPair {
    type Item = &'a TransactionRecord;
    type IntoIter = std::array::IntoIter<&'a TransactionRecord, 2>;

    fn into_iter(self) -> Self::IntoIter {
        [&self.pb, &self.normal].into_iter()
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

    /// The account the money leaves: the normal account in a normal → PB
    /// transfer, the PB account in a reversal and in a transfer to a normal
    /// account.
    pub fn sender(self) -> AccountKind {
        match self {
            Self::NormalToPb => AccountKind::Normal,
            Self::Reversal | Self::PbToNormal => AccountKind::Pb,
        }
    }

    /// The side the transfer goes by: its row's id is the transfer's id, and
    /// its account's routes and page act on it. The PB side of a transfer to
    /// a normal account, which the PB account made; the normal side of a
    /// normal → PB transfer and of a reversal.
    pub fn home(self) -> AccountKind {
        match self {
            Self::PbToNormal => AccountKind::Pb,
            Self::NormalToPb | Self::Reversal => AccountKind::Normal,
        }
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
    use crate::domain::destination::Destination;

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
            destination: Destination::default(),
            category: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    /// An outbound transfer leg on `account_kind`.
    fn transfer_leg(account_kind: AccountKind) -> TransactionRecord {
        leg(
            account_kind,
            TransactionType::Transfer,
            TransactionDirection::Outbound,
            None,
        )
    }

    fn normal_to_pb() -> LegPair {
        LegPair {
            normal: transfer_leg(AccountKind::Normal),
            pb: leg(
                AccountKind::Pb,
                TransactionType::Deposit,
                TransactionDirection::Inbound,
                None,
            ),
        }
    }

    fn reversal() -> LegPair {
        LegPair {
            normal: leg(
                AccountKind::Normal,
                TransactionType::Transfer,
                TransactionDirection::Inbound,
                Some(Uuid::from_u128(3)),
            ),
            pb: transfer_leg(AccountKind::Pb),
        }
    }

    fn pb_to_normal() -> LegPair {
        LegPair {
            normal: leg(
                AccountKind::Normal,
                TransactionType::Transfer,
                TransactionDirection::Inbound,
                None,
            ),
            pb: transfer_leg(AccountKind::Pb),
        }
    }

    #[test]
    fn a_normal_and_a_pb_leg_pair_up_in_either_order() {
        let (normal, pb) = (
            transfer_leg(AccountKind::Normal),
            transfer_leg(AccountKind::Pb),
        );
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
            vec![transfer_leg(AccountKind::Normal)],
            vec![
                transfer_leg(AccountKind::Normal),
                transfer_leg(AccountKind::Normal),
            ],
            vec![transfer_leg(AccountKind::Pb), transfer_leg(AccountKind::Pb)],
            vec![
                transfer_leg(AccountKind::Normal),
                transfer_leg(AccountKind::Pb),
                transfer_leg(AccountKind::Pb),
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
    fn each_kind_is_told_from_its_legs() {
        for (legs, kind) in [
            (normal_to_pb(), TransferKind::NormalToPb),
            (reversal(), TransferKind::Reversal),
            (pb_to_normal(), TransferKind::PbToNormal),
        ] {
            assert_eq!(legs.kind(), Some(kind));
        }
    }

    #[test]
    fn a_normal_side_row_alone_tells_the_kind() {
        assert_eq!(
            TransferKind::of_normal_leg(&normal_to_pb().normal),
            Some(TransferKind::NormalToPb)
        );
        assert_eq!(
            TransferKind::of_normal_leg(&reversal().normal),
            Some(TransferKind::Reversal)
        );
        assert_eq!(
            TransferKind::of_normal_leg(&pb_to_normal().normal),
            Some(TransferKind::PbToNormal)
        );
    }

    #[test]
    fn pb_rows_and_other_rows_are_no_normal_side_leg() {
        assert_eq!(TransferKind::of_normal_leg(&pb_to_normal().pb), None);
        let deposit = leg(
            AccountKind::Normal,
            TransactionType::Deposit,
            TransactionDirection::Inbound,
            None,
        );
        assert_eq!(TransferKind::of_normal_leg(&deposit), None);
    }

    #[test]
    fn a_pb_side_row_that_does_not_fit_is_no_transfer() {
        let mut pb_side_deposit = pb_to_normal();
        pb_side_deposit.pb.transaction_type = TransactionType::Deposit;
        assert_eq!(pb_side_deposit.kind(), None);
        assert!(pb_side_deposit.id_leg().is_none());
        let mut normal_side_deposit = normal_to_pb();
        normal_side_deposit.normal.transaction_type = TransactionType::Deposit;
        assert_eq!(normal_side_deposit.kind(), None);
    }

    #[test]
    fn the_legs_take_one_status_and_iterate_pb_first() {
        let legs = pb_to_normal().with_status(TransactionStatus::Voided);
        let ids: Vec<Uuid> = (&legs).into_iter().map(|leg| leg.id).collect();
        assert_eq!(ids, [legs.pb.id, legs.normal.id]);
        assert!((&legs)
            .into_iter()
            .all(|leg| leg.status == TransactionStatus::Voided));
    }

    #[test]
    fn a_transfer_to_a_normal_account_goes_by_its_pb_side_row() {
        let legs = pb_to_normal();
        assert_eq!(legs.id_leg().map(|l| l.id), Some(legs.pb.id));
    }

    #[test]
    fn a_normal_to_pb_transfer_and_a_reversal_go_by_their_normal_side_row() {
        for legs in [normal_to_pb(), reversal()] {
            assert_eq!(legs.id_leg().map(|l| l.id), Some(legs.normal.id));
        }
    }

    #[test]
    fn the_pb_account_sends_in_reversals_and_transfers_to_a_normal_account() {
        assert_eq!(TransferKind::NormalToPb.sender(), AccountKind::Normal);
        assert_eq!(TransferKind::Reversal.sender(), AccountKind::Pb);
        assert_eq!(TransferKind::PbToNormal.sender(), AccountKind::Pb);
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
        assert!(TransferKind::uses_normal_account_routes(
            &normal_to_pb.normal
        ));
        assert!(TransferKind::uses_normal_account_routes(&reversal.normal));
        // The normal side of a transfer to a normal account, and every PB-side row.
        for row in [
            &pb_to_normal.normal,
            &pb_to_normal.pb,
            &reversal.pb,
            &normal_to_pb.pb,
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
