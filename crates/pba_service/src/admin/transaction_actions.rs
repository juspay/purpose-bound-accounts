//! Post and Void on a transaction's page, and on the refunds a deposit's
//! page lists. The service that posts or voids a pending row depends on the
//! row's kind (`HoldKind`).

use axum::extract::rejection::FormRejection;
use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use uuid::Uuid;

use super::handlers::{prefixed, render_transaction_detail};
use super::hold_action::{self, HoldActionForm};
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
}

impl HoldKind {
    /// `None` for rows this page doesn't post or void: transfer legs and
    /// reversals (the transfer page does), payment refunds (their own
    /// buttons), payments and withdrawals.
    pub fn of(txn: &TransactionRecord) -> Option<Self> {
        if txn.is_deposit() {
            return Some(match txn.account_kind {
                AccountKind::Pb => Self::PbDeposit,
                AccountKind::Normal => Self::NormalDeposit,
            });
        }
        txn.is_deposit_refund().then_some(Self::DepositRefund)
    }
}

/// Posts or voids `txn` through the service of its kind.
async fn resolve(
    state: &AppState,
    kind: HoldKind,
    txn: &TransactionRecord,
    action: HoldAction,
) -> Result<(), AppError> {
    let (account_id, id) = (txn.account_id, txn.id);
    match (kind, action) {
        (HoldKind::PbDeposit, HoldAction::Post) => state
            .pb_deposit_service
            .post_deposit(account_id, id)
            .await
            .map(drop),
        (HoldKind::PbDeposit, HoldAction::Void) => state
            .pb_deposit_service
            .void_deposit(account_id, id, None)
            .await
            .map(drop),
        (HoldKind::NormalDeposit, HoldAction::Post) => state
            .normal_deposit_service
            .post_deposit(account_id, id)
            .await
            .map(drop),
        (HoldKind::NormalDeposit, HoldAction::Void) => state
            .normal_deposit_service
            .void_deposit(account_id, id)
            .await
            .map(drop),
        (HoldKind::DepositRefund, HoldAction::Post) => state
            .deposit_refund_service
            .post_refund(account_id, id)
            .await
            .map(drop),
        (HoldKind::DepositRefund, HoldAction::Void) => state
            .deposit_refund_service
            .void_refund(account_id, id)
            .await
            .map(drop),
    }
}

/// Posts or voids the pending row `transaction_id`, then goes back to the
/// page the action came from (`return_to`, when it is a valid admin path) or
/// to the row's own page. A failure is shown on that page, as the transfer
/// pages show one.
async fn transaction_page_action(
    state: AppState,
    transaction_id: Uuid,
    action: HoldAction,
    form: Result<Form<HoldActionForm>, FormRejection>,
) -> Response {
    let form = form.map(|Form(form)| form).unwrap_or_default();
    let return_to = hold_action::return_path(form.return_to.as_deref());
    let txn = match state.transaction_repo.get_transaction(transaction_id).await {
        Ok(t) => t,
        Err(_) => return (StatusCode::NOT_FOUND, "Transaction not found").into_response(),
    };
    let Some(kind) = HoldKind::of(&txn) else {
        tracing::warn!(
            transaction_id = %transaction_id,
            "This row is not posted or voided from its transaction page"
        );
        return render_transaction_detail(&state, transaction_id, None).await;
    };
    match resolve(&state, kind, &txn, action).await {
        Ok(()) => {
            let own_page = format!("/admin/transactions/{transaction_id}");
            Redirect::to(&prefixed(&state, return_to.unwrap_or(&own_page))).into_response()
        }
        Err(e) => {
            let failure = hold_action::action_failure(action, transaction_id, &e);
            let page = return_to
                .and_then(hold_action::transaction_page)
                .unwrap_or(transaction_id);
            render_transaction_detail(&state, page, Some(failure)).await
        }
    }
}

pub async fn post_transaction(
    State(state): State<AppState>,
    Path(transaction_id): Path<Uuid>,
    form: Result<Form<HoldActionForm>, FormRejection>,
) -> Response {
    transaction_page_action(state, transaction_id, HoldAction::Post, form).await
}

pub async fn void_transaction(
    State(state): State<AppState>,
    Path(transaction_id): Path<Uuid>,
    form: Result<Form<HoldActionForm>, FormRejection>,
) -> Response {
    transaction_page_action(state, transaction_id, HoldAction::Void, form).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::transaction::{TransactionDirection, TransactionStatus, TransactionType};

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
    fn transfer_legs_payment_refunds_and_withdrawals_are_not_posted_from_this_page() {
        use AccountKind::{Normal, Pb};
        use TransactionDirection::{Inbound, Outbound};
        use TransactionType::{Deposit, Payment, Transfer, Withdrawal};
        let correlation = Some(Uuid::from_u128(4));
        let link = Some(Uuid::from_u128(3));
        for r in [
            // the PB-side and the normal-side legs of a transfer
            row(Pb, Deposit, Inbound, correlation, None),
            row(Normal, Transfer, Outbound, correlation, None),
            // a reversal's normal-side row
            row(Normal, Transfer, Inbound, correlation, link),
            // a payment refund leg
            row(Pb, Payment, Inbound, correlation, link),
            row(Pb, Withdrawal, Outbound, None, None),
        ] {
            assert_eq!(HoldKind::of(&r), None, "{r:?}");
        }
    }
}
