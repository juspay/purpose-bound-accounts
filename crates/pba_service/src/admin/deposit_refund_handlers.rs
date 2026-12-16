//! Admin pages for deposit refunds: the refund form, and the refunds a
//! deposit's transaction page lists. Post and Void of a pending refund go
//! through the transaction page's buttons (`transaction_actions`).

use askama::Template;
use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use uuid::Uuid;

use super::form_key;
use super::page::{prefixed, render};
use super::refund_form::FormValues;
use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{TransactionRecord, TransactionStatus};
use crate::error::AppError;
use crate::service::deposit_refund::refund_route;
use crate::service::reversal::remaining_reversible;
use crate::AppState;

fn fmt_paisa(amount: u64) -> String {
    format!("{}.{:02}", amount / 100, amount % 100)
}

/// A solo deposit on a PB account: the rows that can have refunds.
fn is_pb_deposit(txn: &TransactionRecord) -> bool {
    txn.account_kind == AccountKind::Pb && txn.is_deposit()
}

// ---------------------------------------------------------------------------
// The transaction page
// ---------------------------------------------------------------------------

/// One refund of a deposit, as the deposit's page lists it.
pub struct DepositRefundRow {
    pub id: String,
    pub amount: String,
    pub status: String,
    pub status_class: &'static str,
    pub created_at: String,
    pub is_pending: bool,
}

impl DepositRefundRow {
    fn from_record(refund: &TransactionRecord) -> Self {
        Self {
            id: refund.id.to_string(),
            amount: refund.amount_display(),
            status: refund.status.as_str().to_string(),
            status_class: refund.status.css_class(),
            created_at: refund.created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
            is_pending: refund.status == TransactionStatus::Pending,
        }
    }
}

/// The deposit-refund part of a transaction's page.
pub struct DepositRefundPanel {
    /// On a deposit refund: the deposit it refunds. Empty otherwise.
    pub refund_of: String,
    /// On a deposit: its refunds, oldest first.
    pub refunds: Vec<DepositRefundRow>,
    /// What is left to refund of the deposit, for display.
    pub remaining: String,
    /// Show the Refund deposit button: a posted deposit that can go back to
    /// its funding source, with some of it left to refund.
    pub can_refund: bool,
    /// The refunds couldn't be read: what is left is unknown, so the button
    /// is hidden.
    pub load_failed: bool,
}

/// The panel for `txn`'s page; `None` unless `txn` is a solo PB deposit or a
/// deposit refund.
pub async fn deposit_refund_panel(
    state: &AppState,
    txn: &TransactionRecord,
) -> Option<DepositRefundPanel> {
    if txn.is_deposit_refund() {
        return Some(DepositRefundPanel {
            refund_of: txn
                .reverses_transaction_id
                .map(|id| id.to_string())
                .unwrap_or_default(),
            refunds: Vec::new(),
            remaining: String::new(),
            can_refund: false,
            load_failed: false,
        });
    }
    if !is_pb_deposit(txn) {
        return None;
    }
    let (refunds, load_failed) = match state.transaction_repo.find_reversals_of(txn.id).await {
        Ok(rows) => (rows, false),
        Err(e) => {
            tracing::warn!(
                transaction_id = %txn.id,
                error = %e,
                "Failed to load the refunds of a deposit"
            );
            (Vec::new(), true)
        }
    };
    let remaining = remaining_reversible(txn.amount, &refunds);
    Some(DepositRefundPanel {
        refund_of: String::new(),
        refunds: refunds.iter().map(DepositRefundRow::from_record).collect(),
        remaining: fmt_paisa(remaining),
        can_refund: !load_failed && remaining > 0 && refund_route(txn).is_ok(),
        load_failed,
    })
}

// ---------------------------------------------------------------------------
// The refund form
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "admin/deposit_refund.html")]
struct DepositRefundTemplate {
    prefix: String,
    account_id: String,
    deposit_id: String,
    deposit_id_short: String,
    pool: String,
    funding_type: String,
    original_amount: String,
    remaining: String,
    remaining_paisa: u64,
    /// Sent back with the form, so a resubmit replays the first refund.
    idempotency_key: String,
    error: Option<String>,
    /// What the fields show: a new form's defaults, or what was entered.
    values: FormValues,
}

#[derive(Deserialize)]
pub struct DepositRefundForm {
    amount_paisa: u64,
    description: Option<String>,
    gateway_ref: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    // A string, so an empty field reads as "not given" instead of failing to
    // parse; parsed in the handler.
    #[serde(default)]
    timeout_seconds: Option<String>,
    #[serde(default)]
    idempotency_key: Option<String>,
}

/// A form field the operator filled in, trimmed; `None` when left empty.
fn filled(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// The hold timeout the operator typed, in seconds: `None` when left empty
/// (the service's default), the form's error when it isn't a whole number.
/// The service checks the range.
fn typed_timeout(value: Option<&str>) -> Result<Option<i64>, String> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(text) => text
            .parse()
            .map(Some)
            .map_err(|_| "Timeout must be a whole number of seconds".to_string()),
    }
}

/// The solo PB deposit `deposit_id` on `account_id`, or the page to answer
/// with: 404 for any other row, 500 when it can't be read.
async fn load_deposit(
    state: &AppState,
    account_id: Uuid,
    deposit_id: Uuid,
) -> Result<TransactionRecord, Response> {
    match state
        .transaction_repo
        .get_by_id(deposit_id, account_id)
        .await
    {
        Ok(row) if is_pb_deposit(&row) => Ok(row),
        Ok(_) | Err(AppError::TransactionNotFound(_)) => {
            Err((StatusCode::NOT_FOUND, "Deposit not found").into_response())
        }
        Err(e) => {
            tracing::error!(deposit_id = %deposit_id, error = %e, "Failed to load a deposit");
            Err((StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response())
        }
    }
}

/// The form for refunding `deposit_id`, showing `values`, or a new form's
/// values when `None`.
async fn build_form(
    state: &AppState,
    account_id: Uuid,
    deposit_id: Uuid,
    error: Option<String>,
    values: Option<FormValues>,
) -> Result<DepositRefundTemplate, Response> {
    let deposit = load_deposit(state, account_id, deposit_id).await?;
    let refunds = state
        .transaction_repo
        .find_reversals_of(deposit.id)
        .await
        .map_err(|e| {
            tracing::error!(deposit_id = %deposit_id, error = %e, "Failed to load the refunds of a deposit");
            (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response()
        })?;
    let remaining = remaining_reversible(deposit.amount, &refunds);
    let id = deposit.id.to_string();
    Ok(DepositRefundTemplate {
        prefix: state.path_prefix.clone(),
        account_id: account_id.to_string(),
        deposit_id_short: id.chars().take(8).collect(),
        deposit_id: id,
        pool: deposit.pool.unwrap_or_default(),
        funding_type: deposit.funding_type.unwrap_or_default(),
        original_amount: fmt_paisa(deposit.amount),
        remaining: fmt_paisa(remaining),
        remaining_paisa: remaining,
        idempotency_key: form_key::fresh(),
        error,
        values: values.unwrap_or_else(|| FormValues::new_form(remaining)),
    })
}

async fn render_form(
    state: &AppState,
    account_id: Uuid,
    deposit_id: Uuid,
    error: Option<String>,
    values: Option<FormValues>,
) -> Response {
    match build_form(state, account_id, deposit_id, error, values).await {
        Ok(tmpl) => render(tmpl),
        Err(resp) => resp,
    }
}

pub async fn deposit_refund_form(
    State(state): State<AppState>,
    Path((account_id, deposit_id)): Path<(Uuid, Uuid)>,
) -> Response {
    render_form(&state, account_id, deposit_id, None, None).await
}

pub async fn process_deposit_refund(
    State(state): State<AppState>,
    Path((account_id, deposit_id)): Path<(Uuid, Uuid)>,
    Form(form): Form<DepositRefundForm>,
) -> Response {
    let values = FormValues::entered(
        form.amount_paisa,
        form.description.as_deref(),
        form.gateway_ref.as_deref(),
        form.mode.as_deref(),
        form.timeout_seconds.as_deref(),
    );
    let timeout_seconds = match typed_timeout(form.timeout_seconds.as_deref()) {
        Ok(timeout_seconds) => timeout_seconds,
        Err(message) => {
            return render_form(&state, account_id, deposit_id, Some(message), Some(values)).await;
        }
    };
    let pending = values.pending;
    let description = filled(form.description);
    let gateway_ref = filled(form.gateway_ref);
    let result = state
        .deposit_refund_service
        .refund_deposit(
            account_id,
            deposit_id,
            form.amount_paisa,
            pending,
            timeout_seconds,
            description.as_deref(),
            gateway_ref.as_deref(),
            form_key::submitted(form.idempotency_key.as_deref()),
        )
        .await;
    match result {
        Ok(_) => Redirect::to(&prefixed(
            &state,
            &format!("/admin/transactions/{deposit_id}"),
        ))
        .into_response(),
        Err(e) => {
            tracing::warn!(deposit_id = %deposit_id, error = %e, "Deposit refund refused");
            render_form(
                &state,
                account_id,
                deposit_id,
                Some(e.to_string()),
                Some(values),
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_timeout_is_the_default() {
        assert_eq!(typed_timeout(None), Ok(None));
        assert_eq!(typed_timeout(Some("")), Ok(None));
        assert_eq!(typed_timeout(Some("  ")), Ok(None));
    }

    #[test]
    fn a_typed_timeout_is_read_as_seconds() {
        assert_eq!(typed_timeout(Some("90")), Ok(Some(90)));
        assert_eq!(typed_timeout(Some(" 90 ")), Ok(Some(90)));
        // Out of range, but a number: the service's check answers.
        assert_eq!(typed_timeout(Some("0")), Ok(Some(0)));
    }

    #[test]
    fn a_timeout_that_is_not_a_whole_number_is_refused() {
        for typed in ["soon", "1.5", "90s", "99999999999999999999"] {
            let message = typed_timeout(Some(typed)).unwrap_err();
            assert!(
                message.contains("Timeout must be a whole number of seconds"),
                "{typed}: {message}"
            );
        }
    }

    fn form(values: FormValues) -> DepositRefundTemplate {
        DepositRefundTemplate {
            prefix: String::new(),
            account_id: "acc".into(),
            deposit_id: "dep".into(),
            deposit_id_short: "dep".into(),
            pool: "self".into(),
            funding_type: "self".into(),
            original_amount: "50.00".into(),
            remaining: "50.00".into(),
            remaining_paisa: 5000,
            idempotency_key: "key".into(),
            error: None,
            values,
        }
    }

    #[test]
    fn a_new_refund_form_offers_everything_left_refunded_at_once() {
        let html = form(FormValues::new_form(5000)).render().unwrap();
        assert!(
            html.contains(r#"name="amount_paisa" min="1" max="5000" value="5000""#),
            "{html}"
        );
        assert!(html.contains(r#"value="settle" checked"#), "{html}");
        assert!(!html.contains(r#"value="pending" checked"#), "{html}");
    }

    #[test]
    fn a_refused_refund_form_shows_what_was_entered() {
        let values = FormValues::entered(
            2000,
            Some("part \"one\""),
            Some("gw-1"),
            Some("pending"),
            Some("90"),
        );
        let html = form(values).render().unwrap();
        assert!(html.contains(r#"value="2000""#), "{html}");
        assert!(html.contains(r#"value="part &#34;one&#34;""#), "{html}");
        assert!(html.contains(r#"value="gw-1""#), "{html}");
        assert!(html.contains(r#"value="pending" checked"#), "{html}");
        assert!(!html.contains(r#"value="settle" checked"#), "{html}");
        assert!(
            html.contains(r#"name="timeout_seconds" min="1" placeholder="default" value="90""#),
            "{html}"
        );
    }
}
