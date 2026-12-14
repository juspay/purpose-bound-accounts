use chrono::{DateTime, Utc};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionType {
    Deposit,
    Payment,
    Withdrawal,
    Transfer,
}

impl TransactionType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Deposit => "deposit",
            Self::Payment => "payment",
            Self::Withdrawal => "withdrawal",
            Self::Transfer => "transfer",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "deposit" => Some(Self::Deposit),
            "payment" => Some(Self::Payment),
            "withdrawal" => Some(Self::Withdrawal),
            "transfer" => Some(Self::Transfer),
            _ => None,
        }
    }

    /// The status a posted hold of this type takes: `settled` for payments
    /// (and payment refunds, which are payment rows) and withdrawals,
    /// `posted` for deposits and transfers (both legs, and reversals).
    pub fn posted_status(self) -> TransactionStatus {
        match self {
            Self::Payment | Self::Withdrawal => TransactionStatus::Settled,
            Self::Deposit | Self::Transfer => TransactionStatus::Posted,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionStatus {
    Pending,
    Posted,
    Voided,
    Settled,
}

impl TransactionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Posted => "posted",
            Self::Voided => "voided",
            Self::Settled => "settled",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "posted" => Some(Self::Posted),
            "voided" => Some(Self::Voided),
            "settled" => Some(Self::Settled),
            _ => None,
        }
    }

    /// The admin pages' CSS class for this status.
    pub fn css_class(&self) -> &'static str {
        match self {
            Self::Pending => "status-frozen",
            Self::Posted | Self::Settled => "status-active",
            Self::Voided => "status-closed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionDirection {
    Inbound,
    Outbound,
}

impl TransactionDirection {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Inbound => "inbound",
            Self::Outbound => "outbound",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "inbound" => Some(Self::Inbound),
            "outbound" => Some(Self::Outbound),
            _ => None,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Inbound => "Inbound",
            Self::Outbound => "Outbound",
        }
    }

    pub fn css_class(&self) -> &'static str {
        match self {
            Self::Inbound => "inbound",
            Self::Outbound => "outbound",
        }
    }
}

#[derive(Debug, Clone)]
pub struct TransactionRecord {
    pub id: Uuid,
    pub account_id: Uuid,
    pub account_kind: crate::domain::account_kind::AccountKind,
    pub transaction_type: TransactionType,
    pub status: TransactionStatus,
    pub amount: u64,
    pub pool: Option<String>,
    pub direction: TransactionDirection,
    pub source_ifsc: Option<String>,
    pub source_account: Option<String>,
    pub gateway_ref: Option<String>,
    pub timeout_seconds: Option<u32>,
    pub merchant_id: Option<String>,
    pub merchant_mcc: Option<String>,
    pub description: Option<String>,
    pub funding_type: Option<String>,
    pub tb_transfer_id: u128,
    pub idempotency_key: Option<String>,
    pub correlation_id: Option<Uuid>,
    pub reverses_transaction_id: Option<Uuid>,
    /// Where a withdrawal pays out, as its caller gave it: an IFSC with a
    /// masked account number, and/or a VPA. `None` on every other row.
    pub destination_ifsc: Option<String>,
    pub destination_account_masked: Option<String>,
    pub destination_vpa: Option<String>,
    /// Free text a transfer to a normal account carries on both legs;
    /// `None` on every other row. Never interpreted.
    pub category: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl TransactionRecord {
    /// A solo deposit: money into the account from outside PBA, recorded as one
    /// row with no `correlation_id`. The PB-side leg of a transfer is also an
    /// inbound `Deposit` row, but it shares its TigerBeetle transfer with the
    /// normal-account leg, so it carries a `correlation_id` and is not a
    /// deposit here. Only solo deposits can be posted or voided as deposits;
    /// transfer legs, payments and refunds go through their own routes.
    pub fn is_deposit(&self) -> bool {
        self.transaction_type == TransactionType::Deposit
            && self.direction == TransactionDirection::Inbound
            && self.correlation_id.is_none()
    }

    /// A deposit refund: one outbound `Deposit` row on a PB account that sends
    /// part of an earlier deposit back to where it came from, linked to it by
    /// `reverses_transaction_id`.
    pub fn is_deposit_refund(&self) -> bool {
        self.account_kind == crate::domain::account_kind::AccountKind::Pb
            && self.transaction_type == TransactionType::Deposit
            && self.direction == TransactionDirection::Outbound
            && self.reverses_transaction_id.is_some()
    }

    /// A withdrawal: money out of the account to outside PBA, one row with
    /// one TigerBeetle transfer. Posted and voided only through the
    /// withdrawal routes of its account kind.
    pub fn is_withdrawal(&self) -> bool {
        self.transaction_type == TransactionType::Withdrawal
            && self.direction == TransactionDirection::Outbound
    }

    pub fn amount_display(&self) -> String {
        format!("{}.{:02}", self.amount / 100, self.amount % 100)
    }

    pub fn type_label(&self) -> &'static str {
        match (self.transaction_type, self.status) {
            (TransactionType::Deposit, _) if self.is_deposit_refund() => "Deposit refund",
            (TransactionType::Deposit, TransactionStatus::Pending) => "Deposit (Pending)",
            (TransactionType::Deposit, TransactionStatus::Posted) => "Deposit",
            (TransactionType::Deposit, TransactionStatus::Voided) => "Deposit (Voided)",
            (TransactionType::Payment, _) if self.reverses_transaction_id.is_some() => "Refund",
            (TransactionType::Payment, _) => "Payment",
            (TransactionType::Withdrawal, TransactionStatus::Pending) => "Withdrawal (Pending)",
            (TransactionType::Withdrawal, TransactionStatus::Voided) => "Withdrawal (Voided)",
            (TransactionType::Withdrawal, _) => "Withdrawal",
            (TransactionType::Transfer, _) if self.reverses_transaction_id.is_some() => "Reversal",
            (TransactionType::Transfer, TransactionStatus::Pending) => "Transfer (Pending)",
            (TransactionType::Transfer, TransactionStatus::Posted)
            | (TransactionType::Transfer, TransactionStatus::Settled) => "Transfer",
            (TransactionType::Transfer, TransactionStatus::Voided) => "Transfer (Voided)",
            _ => "Unknown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::account_kind::AccountKind;
    use uuid::Uuid;

    fn make(transaction_type: TransactionType, reverses: Option<Uuid>) -> TransactionRecord {
        TransactionRecord {
            id: Uuid::now_v7(),
            account_id: Uuid::now_v7(),
            account_kind: AccountKind::Normal,
            transaction_type,
            status: TransactionStatus::Posted,
            amount: 0,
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
            correlation_id: None,
            reverses_transaction_id: reverses,
            destination_ifsc: None,
            destination_account_masked: None,
            destination_vpa: None,
            category: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn transfer_round_trips() {
        assert_eq!(TransactionType::Transfer.as_str(), "transfer");
        assert_eq!(
            TransactionType::from_str("transfer"),
            Some(TransactionType::Transfer)
        );
    }

    #[test]
    fn reversal_label_when_reverses_transaction_id_is_set() {
        let r = make(TransactionType::Transfer, Some(Uuid::now_v7()));
        assert_eq!(r.type_label(), "Reversal");
    }

    #[test]
    fn transfer_label_when_reverses_transaction_id_is_none() {
        let r = make(TransactionType::Transfer, None);
        assert_eq!(r.type_label(), "Transfer");
    }

    #[test]
    fn type_label_renders_refund_for_payment_with_reverses_link() {
        let r = make(TransactionType::Payment, Some(Uuid::now_v7()));
        assert_eq!(r.type_label(), "Refund");
    }

    #[test]
    fn type_label_renders_payment_when_no_reverses_link() {
        let r = make(TransactionType::Payment, None);
        assert_eq!(r.type_label(), "Payment");
    }

    /// A pending row with the fields `is_deposit` looks at.
    fn pending_row(
        account_kind: AccountKind,
        transaction_type: TransactionType,
        direction: TransactionDirection,
        correlation_id: Option<Uuid>,
        reverses: Option<Uuid>,
    ) -> TransactionRecord {
        TransactionRecord {
            account_kind,
            status: TransactionStatus::Pending,
            direction,
            correlation_id,
            ..make(transaction_type, reverses)
        }
    }

    #[test]
    fn solo_pb_deposit_is_a_deposit() {
        let r = pending_row(
            AccountKind::Pb,
            TransactionType::Deposit,
            TransactionDirection::Inbound,
            None,
            None,
        );
        assert!(r.is_deposit());
    }

    #[test]
    fn solo_normal_account_deposit_is_a_deposit() {
        let r = pending_row(
            AccountKind::Normal,
            TransactionType::Deposit,
            TransactionDirection::Inbound,
            None,
            None,
        );
        assert!(r.is_deposit());
    }

    #[test]
    fn pb_side_leg_of_a_transfer_is_not_a_deposit() {
        let r = pending_row(
            AccountKind::Pb,
            TransactionType::Deposit,
            TransactionDirection::Inbound,
            Some(Uuid::now_v7()),
            None,
        );
        assert!(!r.is_deposit());
    }

    #[test]
    fn normal_side_leg_of_a_transfer_is_not_a_deposit() {
        let r = pending_row(
            AccountKind::Normal,
            TransactionType::Transfer,
            TransactionDirection::Outbound,
            Some(Uuid::now_v7()),
            None,
        );
        assert!(!r.is_deposit());
    }

    #[test]
    fn refund_row_is_not_a_deposit() {
        let r = pending_row(
            AccountKind::Pb,
            TransactionType::Payment,
            TransactionDirection::Inbound,
            Some(Uuid::now_v7()),
            Some(Uuid::now_v7()),
        );
        assert!(!r.is_deposit());
    }

    #[test]
    fn a_deposit_refund_is_labelled_as_one_whatever_its_status() {
        let refund = TransactionRecord {
            account_kind: AccountKind::Pb,
            direction: TransactionDirection::Outbound,
            correlation_id: Some(Uuid::now_v7()),
            ..make(TransactionType::Deposit, Some(Uuid::now_v7()))
        };
        assert!(refund.is_deposit_refund());
        assert!(!refund.is_deposit());
        for status in [
            TransactionStatus::Pending,
            TransactionStatus::Posted,
            TransactionStatus::Voided,
        ] {
            let row = TransactionRecord {
                status,
                ..refund.clone()
            };
            assert_eq!(row.type_label(), "Deposit refund", "{status:?}");
        }
    }

    #[test]
    fn deposits_and_payment_refunds_are_not_deposit_refunds() {
        let deposit = pending_row(
            AccountKind::Pb,
            TransactionType::Deposit,
            TransactionDirection::Inbound,
            None,
            None,
        );
        let payment_refund = pending_row(
            AccountKind::Pb,
            TransactionType::Payment,
            TransactionDirection::Inbound,
            Some(Uuid::now_v7()),
            Some(Uuid::now_v7()),
        );
        assert!(!deposit.is_deposit_refund());
        assert_eq!(deposit.type_label(), "Deposit (Pending)");
        assert!(!payment_refund.is_deposit_refund());
    }

    #[test]
    fn payments_and_withdrawals_post_to_settled() {
        assert_eq!(
            TransactionType::Payment.posted_status(),
            TransactionStatus::Settled
        );
        assert_eq!(
            TransactionType::Withdrawal.posted_status(),
            TransactionStatus::Settled
        );
    }

    #[test]
    fn deposits_and_transfers_post_to_posted() {
        assert_eq!(
            TransactionType::Deposit.posted_status(),
            TransactionStatus::Posted
        );
        assert_eq!(
            TransactionType::Transfer.posted_status(),
            TransactionStatus::Posted
        );
    }

    #[test]
    fn every_status_has_its_admin_css_class() {
        assert_eq!(TransactionStatus::Pending.css_class(), "status-frozen");
        assert_eq!(TransactionStatus::Posted.css_class(), "status-active");
        assert_eq!(TransactionStatus::Settled.css_class(), "status-active");
        assert_eq!(TransactionStatus::Voided.css_class(), "status-closed");
    }

    #[test]
    fn a_withdrawal_row_is_a_withdrawal_and_nothing_else_is() {
        assert!(make(TransactionType::Withdrawal, None).is_withdrawal());
        for transaction_type in [
            TransactionType::Deposit,
            TransactionType::Payment,
            TransactionType::Transfer,
        ] {
            assert!(
                !make(transaction_type, None).is_withdrawal(),
                "{transaction_type:?}"
            );
        }
    }

    #[test]
    fn a_withdrawal_label_names_a_hold_and_a_voided_one() {
        for (status, label) in [
            (TransactionStatus::Pending, "Withdrawal (Pending)"),
            (TransactionStatus::Settled, "Withdrawal"),
            (TransactionStatus::Voided, "Withdrawal (Voided)"),
        ] {
            let row = TransactionRecord {
                status,
                ..make(TransactionType::Withdrawal, None)
            };
            assert_eq!(row.type_label(), label, "{status:?}");
        }
    }
}
