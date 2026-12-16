//! Post and Void on a transaction's page, and on the refunds a deposit's
//! page lists. The service that posts or voids a pending row depends on the
//! row's kind (`HoldKind`, in `hold_kind`).

use axum::extract::rejection::FormRejection;
use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use uuid::Uuid;

use super::handlers::render_transaction_detail;
use super::hold_action::{self, HoldActionForm};
use super::hold_kind::HoldKind;
use super::page::prefixed;
use crate::domain::transaction::TransactionRecord;
use crate::error::AppError;
use crate::service::hold::HoldAction;
use crate::AppState;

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
        (HoldKind::PbWithdrawal, HoldAction::Post) => state
            .pb_withdrawal_service
            .post_withdrawal(account_id, id)
            .await
            .map(drop),
        (HoldKind::PbWithdrawal, HoldAction::Void) => state
            .pb_withdrawal_service
            .void_withdrawal(account_id, id)
            .await
            .map(drop),
        (HoldKind::NormalWithdrawal, HoldAction::Post) => state
            .normal_withdrawal_service
            .post_withdrawal(account_id, id)
            .await
            .map(drop),
        (HoldKind::NormalWithdrawal, HoldAction::Void) => state
            .normal_withdrawal_service
            .void_withdrawal(account_id, id)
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
