//! Post and Void on a transaction's page, and on the refunds a deposit's
//! page lists. The service that posts or voids a pending row depends on the
//! row's kind (`HoldKind`, in `hold_kind`).

use axum::extract::rejection::FormRejection;
use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use uuid::Uuid;

use super::handlers::render_transaction_detail;
use super::hold_action::{self, ActionFailure, HoldActionForm};
use super::hold_kind::HoldKind;
use super::page::prefixed;
use crate::error::AppError;
use crate::service::hold::HoldAction;
use crate::AppState;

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
        Err(AppError::TransactionNotFound(_)) => {
            return (StatusCode::NOT_FOUND, "Transaction not found").into_response();
        }
        Err(e) => {
            tracing::error!(transaction_id = %transaction_id, error = %e, "Failed to load a transaction");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
    };
    let Some(kind) = HoldKind::of(&txn) else {
        tracing::warn!(
            transaction_id = %transaction_id,
            "This row is not posted or voided from its transaction page"
        );
        return render_transaction_detail(&state, transaction_id, None).await;
    };
    match kind.resolve(&state, &txn, action).await {
        Ok(()) => {
            let own_page = format!("/admin/transactions/{transaction_id}");
            Redirect::to(&prefixed(&state, return_to.unwrap_or(&own_page))).into_response()
        }
        Err(e) => {
            let failure = ActionFailure::new(action, transaction_id, &e);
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
