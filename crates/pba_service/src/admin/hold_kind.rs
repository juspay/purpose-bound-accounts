//! The kinds of pending row the transaction page posts and voids. The page
//! reads a row's kind to show Post and Void; `transaction_actions` sends them
//! to that kind's service.

use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::TransactionRecord;
use crate::error::AppError;
use crate::service::hold::HoldAction;
use crate::AppState;

/// Which service posts and voids a pending row from its transaction page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldKind {
    PbDeposit,
    NormalDeposit,
    DepositRefund,
    PbWithdrawal,
    NormalWithdrawal,
}

impl HoldKind {
    /// `None` for rows this page doesn't post or void: transfer legs and
    /// reversals (the transfer page does), payment refunds (their own
    /// buttons) and payments.
    pub fn of(txn: &TransactionRecord) -> Option<Self> {
        if txn.is_deposit() {
            return Some(match txn.account_kind {
                AccountKind::Pb => Self::PbDeposit,
                AccountKind::Normal => Self::NormalDeposit,
            });
        }
        if txn.is_withdrawal() {
            return Some(match txn.account_kind {
                AccountKind::Pb => Self::PbWithdrawal,
                AccountKind::Normal => Self::NormalWithdrawal,
            });
        }
        txn.is_deposit_refund().then_some(Self::DepositRefund)
    }

    /// Posts or voids `txn`, a row of this kind, through this kind's service.
    pub async fn resolve(
        self,
        state: &AppState,
        txn: &TransactionRecord,
        action: HoldAction,
    ) -> Result<(), AppError> {
        let (account_id, id) = (txn.account_id, txn.id);
        match (self, action) {
            (Self::PbDeposit, HoldAction::Post) => state
                .pb_deposit_service
                .post_deposit(account_id, id)
                .await
                .map(drop),
            (Self::PbDeposit, HoldAction::Void) => state
                .pb_deposit_service
                .void_deposit(account_id, id, None)
                .await
                .map(drop),
            (Self::NormalDeposit, HoldAction::Post) => state
                .normal_deposit_service
                .post_deposit(account_id, id)
                .await
                .map(drop),
            (Self::NormalDeposit, HoldAction::Void) => state
                .normal_deposit_service
                .void_deposit(account_id, id)
                .await
                .map(drop),
            (Self::DepositRefund, HoldAction::Post) => state
                .deposit_refund_service
                .post_refund(account_id, id)
                .await
                .map(drop),
            (Self::DepositRefund, HoldAction::Void) => state
                .deposit_refund_service
                .void_refund(account_id, id)
                .await
                .map(drop),
            (Self::PbWithdrawal, HoldAction::Post) => state
                .pb_withdrawal_service
                .post_withdrawal(account_id, id)
                .await
                .map(drop),
            (Self::PbWithdrawal, HoldAction::Void) => state
                .pb_withdrawal_service
                .void_withdrawal(account_id, id)
                .await
                .map(drop),
            (Self::NormalWithdrawal, HoldAction::Post) => state
                .normal_withdrawal_service
                .post_withdrawal(account_id, id)
                .await
                .map(drop),
            (Self::NormalWithdrawal, HoldAction::Void) => state
                .normal_withdrawal_service
                .void_withdrawal(account_id, id)
                .await
                .map(drop),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::destination::Destination;
    use crate::domain::transaction::{TransactionDirection, TransactionStatus, TransactionType};
    use uuid::Uuid;

    /// A pending row with the fields `HoldKind::of` looks at.
    fn row(
        account_kind: AccountKind,
        transaction_type: TransactionType,
        direction: TransactionDirection,
        correlation_id: Option<Uuid>,
        reverses: Option<Uuid>,
    ) -> TransactionRecord {
        TransactionRecord {
            id: Uuid::from_u128(1),
            account_id: Uuid::from_u128(2),
            account_kind,
            transaction_type,
            status: TransactionStatus::Pending,
            amount: 100,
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
            tb_transfer_id: 0,
            idempotency_key: None,
            correlation_id,
            reverses_transaction_id: reverses,
            destination: Destination::default(),
            category: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn solo_deposits_go_to_their_account_kinds_deposit_service() {
        let pb = row(
            AccountKind::Pb,
            TransactionType::Deposit,
            TransactionDirection::Inbound,
            None,
            None,
        );
        let normal = row(
            AccountKind::Normal,
            TransactionType::Deposit,
            TransactionDirection::Inbound,
            None,
            None,
        );
        assert_eq!(HoldKind::of(&pb), Some(HoldKind::PbDeposit));
        assert_eq!(HoldKind::of(&normal), Some(HoldKind::NormalDeposit));
    }

    #[test]
    fn a_deposit_refund_goes_to_the_deposit_refund_service() {
        let refund = row(
            AccountKind::Pb,
            TransactionType::Deposit,
            TransactionDirection::Outbound,
            Some(Uuid::from_u128(1)),
            Some(Uuid::from_u128(3)),
        );
        assert_eq!(HoldKind::of(&refund), Some(HoldKind::DepositRefund));
    }

    #[test]
    fn transfer_legs_and_payment_refunds_are_not_posted_from_this_page() {
        use AccountKind::{Normal, Pb};
        use TransactionDirection::{Inbound, Outbound};
        use TransactionType::{Deposit, Payment, Transfer};
        let correlation = Some(Uuid::from_u128(4));
        let link = Some(Uuid::from_u128(3));
        for r in [
            // the PB-side and the normal-side legs of a transfer
            row(Pb, Deposit, Inbound, correlation, None),
            row(Normal, Transfer, Outbound, correlation, None),
            // a reversal's normal-side row
            row(Normal, Transfer, Inbound, correlation, link),
            // the PB-side and the normal-side legs of a transfer to a normal account
            row(Pb, Transfer, Outbound, correlation, None),
            row(Normal, Transfer, Inbound, correlation, None),
            // a payment refund leg
            row(Pb, Payment, Inbound, correlation, link),
        ] {
            assert_eq!(HoldKind::of(&r), None, "{r:?}");
        }
    }

    #[test]
    fn withdrawals_go_to_their_account_kinds_withdrawal_service() {
        let pb = row(
            AccountKind::Pb,
            TransactionType::Withdrawal,
            TransactionDirection::Outbound,
            None,
            None,
        );
        let normal = row(
            AccountKind::Normal,
            TransactionType::Withdrawal,
            TransactionDirection::Outbound,
            Some(Uuid::from_u128(5)),
            None,
        );
        assert_eq!(HoldKind::of(&pb), Some(HoldKind::PbWithdrawal));
        assert_eq!(HoldKind::of(&normal), Some(HoldKind::NormalWithdrawal));
    }
}
