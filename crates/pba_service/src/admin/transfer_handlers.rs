use askama::Template;
use axum::extract::rejection::FormRejection;
use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use serde::Deserialize;
use uuid::Uuid;

use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{
    TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};
use crate::domain::transfer::TransferKind;
use crate::error::AppError;
use crate::service::hold::HoldAction;
use crate::service::reversal::remaining_reversible;
use crate::AppState;

use super::hold_action::{self, ActionFailure, HoldActionForm};
use super::refund_form::FormValues;

fn render<T: Template>(tmpl: T) -> Response {
    match tmpl.render() {
        Ok(html) => Html(html).into_response(),
        Err(e) => {
            tracing::error!("Template render error: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "Template render error").into_response()
        }
    }
}

fn prefixed(state: &AppState, path: &str) -> String {
    format!("{}{path}", state.path_prefix)
}

/// The CSS class the admin pages give a transaction status.
fn status_css_class(status: TransactionStatus) -> &'static str {
    match status {
        TransactionStatus::Pending => "status-frozen",
        TransactionStatus::Posted | TransactionStatus::Settled => "status-active",
        TransactionStatus::Voided => "status-closed",
    }
}

/// Which side each account is on, as (the normal account, the PB account).
/// A normal → PB transfer sends from the normal account; a reversal and a
/// transfer to a normal account send from the PB account.
fn roles(kind: Option<TransferKind>) -> (&'static str, &'static str) {
    match kind {
        Some(TransferKind::Reversal | TransferKind::PbToNormal) => ("Destination", "Source"),
        Some(TransferKind::NormalToPb) | None => ("Source", "Destination"),
    }
}

/// The account the transfer page leads back to, in its breadcrumb and its
/// "Back to account" button.
#[derive(Debug, PartialEq, Eq)]
struct BackLink {
    /// The account list the breadcrumb names, and its name.
    list_path: &'static str,
    list_label: &'static str,
    /// The account's page, and its id.
    account_path: String,
    account_id: String,
}

/// Where the transfer page leads back to: the PB account for a transfer
/// to a normal account, which the PB account's page made; the normal
/// account for a normal → PB transfer and a reversal, which the normal
/// account's routes post, void and reverse.
fn back_link(kind: Option<TransferKind>, normal_account_id: Uuid, pb_account_id: Uuid) -> BackLink {
    match kind {
        Some(TransferKind::PbToNormal) => BackLink {
            list_path: "/admin/accounts",
            list_label: "Accounts",
            account_path: format!("/admin/accounts/{pb_account_id}"),
            account_id: pb_account_id.to_string(),
        },
        Some(TransferKind::NormalToPb | TransferKind::Reversal) | None => BackLink {
            list_path: "/admin/normal-accounts",
            list_label: "Normal Accounts",
            account_path: format!("/admin/normal-accounts/{normal_account_id}"),
            account_id: normal_account_id.to_string(),
        },
    }
}

// ---------------------------------------------------------------------------
// Transfer form
// ---------------------------------------------------------------------------

struct PbAccountOption {
    id: String,
    holder_id: String,
    purpose_code: String,
}

#[derive(Template)]
#[template(path = "admin/normal_transfer.html")]
struct NormalTransferTemplate {
    prefix: String,
    account_id: String,
    holder_id: String,
    pb_accounts: Vec<PbAccountOption>,
    error: Option<String>,
}

pub async fn normal_transfer_form(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
) -> Response {
    let account = match state.normal_account_repo.get_account(account_id).await {
        Ok(a) => a,
        Err(_) => return (StatusCode::NOT_FOUND, "Account not found").into_response(),
    };

    let pb_accounts = match state.pb_account_repo.list_accounts().await {
        Ok(accts) => accts
            .into_iter()
            .map(|a| PbAccountOption {
                id: a.id.to_string(),
                holder_id: a.holder_id,
                purpose_code: a.purpose_code,
            })
            .collect(),
        Err(e) => {
            tracing::error!("Failed to list PB accounts: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
    };

    render(NormalTransferTemplate {
        prefix: state.path_prefix.clone(),
        account_id: account_id.to_string(),
        holder_id: account.holder_id,
        pb_accounts,
        error: None,
    })
}

#[derive(Deserialize)]
pub struct NormalTransferForm {
    destination_pb_account_id: String,
    amount: u64,
    #[serde(default)]
    pending: Option<String>,
    gateway_ref: Option<String>,
    #[serde(default)]
    timeout_seconds: Option<String>,
    description: Option<String>,
}

pub async fn process_normal_transfer(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
    axum::extract::Form(form): axum::extract::Form<NormalTransferForm>,
) -> Response {
    let dest_pb_id = match form.destination_pb_account_id.trim().parse::<Uuid>() {
        Ok(id) => id,
        Err(_) => {
            return render_transfer_form_error(
                &state,
                account_id,
                "Invalid destination PB account ID".to_string(),
            )
            .await;
        }
    };

    let is_pending = form.pending.as_deref() == Some("true");
    let gateway_ref = form.gateway_ref.as_deref().filter(|s| !s.is_empty());
    let timeout_seconds: Option<u32> = form
        .timeout_seconds
        .as_deref()
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse().ok());
    let description = form.description.as_deref().filter(|s| !s.is_empty());

    match state
        .transfer_service
        .transfer(
            account_id,
            dest_pb_id,
            form.amount,
            is_pending,
            gateway_ref,
            timeout_seconds,
            description,
            None,
        )
        .await
    {
        Ok(result) => Redirect::to(&prefixed(
            &state,
            &format!("/admin/transfers/{}", result.source_txn_id),
        ))
        .into_response(),
        Err(e) => render_transfer_form_error(&state, account_id, format!("{e}")).await,
    }
}

async fn render_transfer_form_error(state: &AppState, account_id: Uuid, error: String) -> Response {
    let holder_id = state
        .normal_account_repo
        .get_account(account_id)
        .await
        .map(|a| a.holder_id)
        .unwrap_or_default();

    let pb_accounts = state
        .pb_account_repo
        .list_accounts()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|a| PbAccountOption {
            id: a.id.to_string(),
            holder_id: a.holder_id,
            purpose_code: a.purpose_code,
        })
        .collect();

    render(NormalTransferTemplate {
        prefix: state.path_prefix.clone(),
        account_id: account_id.to_string(),
        holder_id,
        pb_accounts,
        error: Some(error),
    })
}

// ---------------------------------------------------------------------------
// Transfer detail
// ---------------------------------------------------------------------------

/// One reversal of a transfer, as the transfer's page lists it.
struct ReversalRow {
    id: String,
    amount: String,
    status: String,
    status_class: String,
    created_at: String,
    is_pending: bool,
}

#[derive(Template)]
#[template(path = "admin/transfer_detail.html")]
struct TransferDetailTemplate {
    prefix: String,
    transfer_id: String,
    correlation_id: String,
    status: String,
    status_class: String,
    amount: String,
    normal_account_id: String,
    normal_holder_id: String,
    pb_account_id: String,
    pb_holder_id: String,
    pb_purpose: String,
    /// Where the breadcrumb and "Back to account" lead.
    back: BackLink,
    /// Which way the money went (`TransferKind::label`).
    direction_label: String,
    /// "Source" or "Destination", for the normal and the PB account.
    normal_role: String,
    pb_role: String,
    /// The PB leg's pool, and the transfer's category ("—" when none).
    pool: String,
    category: String,
    gateway_ref: String,
    description: String,
    created_at: String,
    can_post_or_void: bool,
    can_reverse: bool,
    is_reversal: bool,
    reversals: Vec<ReversalRow>,
    reversals_unavailable: bool,
    remaining: String,
    /// Why the last post or void from this page failed.
    action_error: Option<ActionFailure>,
}

pub async fn transfer_detail(
    State(state): State<AppState>,
    Path(transfer_id): Path<Uuid>,
) -> Response {
    render_transfer_detail(&state, transfer_id, None).await
}

/// The row that opens, on the transfer page, the transfer `txn` is a leg
/// of: the transfer's id (`TransferKind::id_leg`), which is what the page's
/// Post, Void and Reverse act by. `None` when `txn` is no leg of a
/// transfer, or its legs can't be read.
pub(super) async fn transfer_page_of(state: &AppState, txn: &TransactionRecord) -> Option<Uuid> {
    // Transfer legs are `transfer` rows, and the PB-side `deposit` of a
    // normal → PB transfer.
    if !matches!(
        txn.transaction_type,
        TransactionType::Transfer | TransactionType::Deposit
    ) {
        return None;
    }
    let correlation_id = txn.correlation_id?;
    match state
        .transaction_repo
        .find_by_correlation_id(correlation_id)
        .await
    {
        Ok(legs) => TransferKind::id_leg(&legs).map(|leg| leg.id),
        Err(e) => {
            tracing::warn!(transaction_id = %txn.id, error = %e, "Failed to read a transfer's legs");
            None
        }
    }
}

async fn render_transfer_detail(
    state: &AppState,
    transfer_id: Uuid,
    action_error: Option<ActionFailure>,
) -> Response {
    // The row the page is opened by, on either account (get_transaction
    // doesn't scope by account).
    let page_row = match state.transaction_repo.get_transaction(transfer_id).await {
        Ok(row) => row,
        Err(e) => {
            tracing::error!("Transfer row not found: {e}");
            return (StatusCode::NOT_FOUND, "Transfer not found").into_response();
        }
    };

    let correlation_id = match page_row.correlation_id {
        Some(cid) => cid,
        None => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Transfer has no correlation_id",
            )
                .into_response()
        }
    };

    // Fetch both legs
    let legs = match state
        .transaction_repo
        .find_by_correlation_id(correlation_id)
        .await
    {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("Failed to fetch transfer legs: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
    };

    // The normal-side leg and the PB-side leg. Which one sends depends on the
    // transfer's kind (`roles`).
    let normal_leg = legs.iter().find(|l| l.account_kind == AccountKind::Normal);
    let pb_leg = legs.iter().find(|l| l.account_kind == AccountKind::Pb);

    let (normal_leg, pb_leg) = match (normal_leg, pb_leg) {
        (Some(normal), Some(pb)) => (normal, pb),
        _ => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Transfer legs incomplete",
            )
                .into_response()
        }
    };
    let kind = TransferKind::of(&legs);
    let (normal_role, pb_role) = roles(kind);
    let direction_label = kind.map_or("Transfer", TransferKind::label).to_string();
    let pool = pb_leg.pool.clone().unwrap_or_else(|| "—".to_string());
    let category = pb_leg.category.clone().unwrap_or_else(|| "—".to_string());

    // The normal account's holder.
    let normal_holder_id = match state
        .normal_account_repo
        .get_account(normal_leg.account_id)
        .await
    {
        Ok(a) => a.holder_id,
        Err(_) => normal_leg.account_id.to_string(),
    };

    // The PB account's holder and purpose.
    let (pb_holder_id, pb_purpose) =
        match state.pb_account_repo.get_account(pb_leg.account_id).await {
            Ok(a) => (a.holder_id, a.purpose_code),
            Err(_) => (pb_leg.account_id.to_string(), "—".to_string()),
        };

    let fmt_amount = |amt: u64| format!("{}.{:02}", amt / 100, amt % 100);
    let status_str = normal_leg.status.as_str().to_string();
    let status_class = status_css_class(normal_leg.status).to_string();

    let can_post_or_void = normal_leg.status == TransactionStatus::Pending;

    let is_reversal = normal_leg.reverses_transaction_id.is_some();
    // The normal-side leg of an original transfer, not of a reversal.
    let is_original = normal_leg.direction == TransactionDirection::Outbound && !is_reversal;

    // Every reversal of an original transfer, oldest first. If they can't be
    // read, what is left to reverse is unknown, so Reverse is hidden.
    let (reversal_rows, reversals_unavailable) = if is_original {
        match state
            .transaction_repo
            .find_reversals_of(normal_leg.id)
            .await
        {
            Ok(rows) => (rows, false),
            Err(e) => {
                tracing::warn!(
                    transfer_id = %transfer_id,
                    error = %e,
                    "Failed to load the reversals of a transfer"
                );
                (Vec::new(), true)
            }
        }
    } else {
        (Vec::new(), false)
    };
    let remaining = remaining_reversible(normal_leg.amount, &reversal_rows);

    // Reversible while the transfer is posted and some of it is left.
    let can_reverse = normal_leg.status == TransactionStatus::Posted
        && is_original
        && !reversals_unavailable
        && remaining > 0;

    let reversals: Vec<ReversalRow> = reversal_rows
        .iter()
        .map(|r| ReversalRow {
            id: r.id.to_string(),
            amount: r.amount_display(),
            status: r.status.as_str().to_string(),
            status_class: status_css_class(r.status).to_string(),
            created_at: r.created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
            is_pending: r.status == TransactionStatus::Pending,
        })
        .collect();

    render(TransferDetailTemplate {
        prefix: state.path_prefix.clone(),
        transfer_id: transfer_id.to_string(),
        correlation_id: correlation_id.to_string(),
        status: status_str,
        status_class,
        amount: fmt_amount(normal_leg.amount),
        normal_account_id: normal_leg.account_id.to_string(),
        normal_holder_id,
        pb_account_id: pb_leg.account_id.to_string(),
        pb_holder_id,
        pb_purpose,
        back: back_link(kind, normal_leg.account_id, pb_leg.account_id),
        direction_label,
        normal_role: normal_role.to_string(),
        pb_role: pb_role.to_string(),
        pool,
        category,
        gateway_ref: normal_leg
            .gateway_ref
            .clone()
            .unwrap_or_else(|| "—".to_string()),
        description: normal_leg
            .description
            .clone()
            .unwrap_or_else(|| "—".to_string()),
        created_at: normal_leg
            .created_at
            .format("%Y-%m-%d %H:%M:%S")
            .to_string(),
        can_post_or_void,
        can_reverse,
        is_reversal,
        reversals,
        reversals_unavailable,
        remaining: fmt_amount(remaining),
        action_error,
    })
}

// ---------------------------------------------------------------------------
// Post and void a transfer hold
// ---------------------------------------------------------------------------

pub async fn post_transfer(
    State(state): State<AppState>,
    Path(transfer_id): Path<Uuid>,
    form: Result<Form<HoldActionForm>, FormRejection>,
) -> Response {
    resolve_from_page(&state, transfer_id, HoldAction::Post, form).await
}

pub async fn void_transfer(
    State(state): State<AppState>,
    Path(transfer_id): Path<Uuid>,
    form: Result<Form<HoldActionForm>, FormRejection>,
) -> Response {
    resolve_from_page(&state, transfer_id, HoldAction::Void, form).await
}

/// Posts or voids the pending transfer or reversal `transfer_id`, then goes
/// back to the page the action came from (`return_to`, when it is a valid
/// admin path) or to the transfer's own page. A failure is shown on that
/// page, as the account pages show a refused status change.
async fn resolve_from_page(
    state: &AppState,
    transfer_id: Uuid,
    action: HoldAction,
    form: Result<Form<HoldActionForm>, FormRejection>,
) -> Response {
    let form = form.map(|Form(form)| form).unwrap_or_default();
    let return_to = hold_action::return_path(form.return_to.as_deref());
    let source_row = match state.transaction_repo.get_transaction(transfer_id).await {
        Ok(row) => row,
        Err(e) => {
            tracing::error!("Transfer source row not found for {action:?}: {e}");
            return (StatusCode::NOT_FOUND, "Transfer not found").into_response();
        }
    };
    match resolve_by_kind(state, &source_row, action).await {
        Ok(_) => {
            let own_page = format!("/admin/transfers/{transfer_id}");
            Redirect::to(&prefixed(state, return_to.unwrap_or(&own_page))).into_response()
        }
        Err(e) => {
            let failure = hold_action::action_failure(action, transfer_id, &e);
            let page = return_to
                .and_then(hold_action::transfer_page)
                .unwrap_or(transfer_id);
            render_transfer_detail(state, page, Some(failure)).await
        }
    }
}

/// Posts or voids the transfer whose row is `row` through the service of
/// its kind: a transfer to a normal account through the PB transfer
/// service, by its PB-side row; a normal → PB transfer or a reversal through
/// the transfer service, by the row on the page, as before.
async fn resolve_by_kind(
    state: &AppState,
    row: &TransactionRecord,
    action: HoldAction,
) -> Result<(), AppError> {
    let legs = match row.correlation_id {
        Some(correlation_id) => {
            state
                .transaction_repo
                .find_by_correlation_id(correlation_id)
                .await?
        }
        None => vec![row.clone()],
    };
    if TransferKind::of(&legs) == Some(TransferKind::PbToNormal) {
        let pb_leg = legs
            .iter()
            .find(|leg| leg.account_kind == AccountKind::Pb)
            .ok_or_else(|| AppError::TransactionNotFound(row.id.to_string()))?;
        let service = &state.pb_transfer_service;
        let resolved = match action {
            HoldAction::Post => service.post_transfer(pb_leg.account_id, pb_leg.id).await,
            HoldAction::Void => service.void_transfer(pb_leg.account_id, pb_leg.id).await,
        };
        return resolved.map(drop);
    }
    let service = &state.transfer_service;
    let resolved = match action {
        HoldAction::Post => service.post_transfer(row.account_id, row.id).await,
        HoldAction::Void => service.void_transfer(row.account_id, row.id).await,
    };
    resolved.map(drop)
}

// ---------------------------------------------------------------------------
// Reverse transfer
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "admin/transfer_reverse.html")]
struct TransferReverseTemplate {
    prefix: String,
    transfer_id: String,
    source_account_id: String,
    destination_account_id: String,
    original_amount: String,
    remaining: String,
    remaining_paisa: u64,
    /// Sent back with the form, so a resubmit replays the first reversal.
    idempotency_key: String,
    error: Option<String>,
    /// What the fields show: a new form's defaults, or what was entered.
    values: FormValues,
}

#[derive(Deserialize)]
pub struct ReverseTransferForm {
    pub amount_paisa: u64,
    pub description: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    // Option<String> instead of Option<u32> so an empty form value
    // ("timeout_seconds=") deserialises to None rather than failing with
    // "cannot parse integer from empty string". Parsed in the handler.
    #[serde(default)]
    pub timeout_seconds: Option<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

/// The form for reversing `transfer_id`, showing `values`, or a new form's
/// values when `None`.
async fn build_reverse_template(
    state: &AppState,
    transfer_id: Uuid,
    error: Option<String>,
    values: Option<FormValues>,
) -> Result<TransferReverseTemplate, Response> {
    let source_row = state
        .transaction_repo
        .get_transaction(transfer_id)
        .await
        .map_err(|_| (StatusCode::NOT_FOUND, "Transfer not found").into_response())?;

    let correlation_id = source_row.correlation_id.ok_or_else(|| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Transfer has no correlation_id",
        )
            .into_response()
    })?;

    let legs = state
        .transaction_repo
        .find_by_correlation_id(correlation_id)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response())?;

    let dest_leg = legs
        .iter()
        .find(|l| l.account_kind == AccountKind::Pb)
        .ok_or_else(|| {
            (StatusCode::INTERNAL_SERVER_ERROR, "Destination leg missing").into_response()
        })?;
    let reversals = state
        .transaction_repo
        .find_reversals_of(source_row.id)
        .await
        .map_err(|e| {
            tracing::error!("Failed to load the reversals of transfer {transfer_id}: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response()
        })?;
    let remaining = remaining_reversible(source_row.amount, &reversals);

    let fmt_amount = |amt: u64| format!("{}.{:02}", amt / 100, amt % 100);

    Ok(TransferReverseTemplate {
        prefix: state.path_prefix.clone(),
        transfer_id: transfer_id.to_string(),
        source_account_id: source_row.account_id.to_string(),
        destination_account_id: dest_leg.account_id.to_string(),
        original_amount: fmt_amount(source_row.amount),
        remaining: fmt_amount(remaining),
        remaining_paisa: remaining,
        idempotency_key: super::form_key::fresh(),
        error,
        values: values.unwrap_or_else(|| FormValues::new_form(remaining)),
    })
}

pub async fn reverse_transfer_form(
    State(state): State<AppState>,
    Path(transfer_id): Path<Uuid>,
) -> Response {
    match build_reverse_template(&state, transfer_id, None, None).await {
        Ok(tmpl) => render(tmpl),
        Err(resp) => resp,
    }
}

pub async fn process_reverse_transfer(
    State(state): State<AppState>,
    Path(transfer_id): Path<Uuid>,
    axum::extract::Form(form): axum::extract::Form<ReverseTransferForm>,
) -> Response {
    let source_row = match state.transaction_repo.get_transaction(transfer_id).await {
        Ok(row) => row,
        Err(_) => return (StatusCode::NOT_FOUND, "Transfer not found").into_response(),
    };

    let values = FormValues::entered(
        form.amount_paisa,
        form.description.as_deref(),
        None,
        form.mode.as_deref(),
        form.timeout_seconds.as_deref(),
    );
    let is_pending = values.pending;
    let timeout_seconds: Option<u32> = form
        .timeout_seconds
        .as_deref()
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse().ok());
    match state
        .transfer_service
        .reverse_transfer(
            source_row.account_id,
            transfer_id,
            form.amount_paisa,
            is_pending,
            timeout_seconds,
            None,
            form.description.as_deref(),
            super::form_key::submitted(form.idempotency_key.as_deref()),
        )
        .await
    {
        Ok(_) => Redirect::to(&prefixed(
            &state,
            &format!("/admin/transfers/{transfer_id}"),
        ))
        .into_response(),
        Err(e) => {
            tracing::error!("Failed to reverse transfer {transfer_id}: {e}");
            let error = Some(e.to_string());
            match build_reverse_template(&state, transfer_id, error, Some(values)).await {
                Ok(tmpl) => render(tmpl),
                Err(resp) => resp,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pb_account_sends_in_reversals_and_transfers_to_a_normal_account() {
        assert_eq!(
            roles(Some(TransferKind::NormalToPb)),
            ("Source", "Destination")
        );
        assert_eq!(
            roles(Some(TransferKind::Reversal)),
            ("Destination", "Source")
        );
        assert_eq!(
            roles(Some(TransferKind::PbToNormal)),
            ("Destination", "Source")
        );
        assert_eq!(roles(None), ("Source", "Destination"));
    }

    #[test]
    fn a_transfer_to_a_normal_account_leads_back_to_its_pb_account() {
        let (normal, pb) = (Uuid::from_u128(1), Uuid::from_u128(2));
        assert_eq!(
            back_link(Some(TransferKind::PbToNormal), normal, pb),
            BackLink {
                list_path: "/admin/accounts",
                list_label: "Accounts",
                account_path: format!("/admin/accounts/{pb}"),
                account_id: pb.to_string(),
            }
        );
    }

    #[test]
    fn the_other_transfers_lead_back_to_their_normal_account() {
        let (normal, pb) = (Uuid::from_u128(1), Uuid::from_u128(2));
        for kind in [
            Some(TransferKind::NormalToPb),
            Some(TransferKind::Reversal),
            None,
        ] {
            assert_eq!(
                back_link(kind, normal, pb),
                BackLink {
                    list_path: "/admin/normal-accounts",
                    list_label: "Normal Accounts",
                    account_path: format!("/admin/normal-accounts/{normal}"),
                    account_id: normal.to_string(),
                },
                "{kind:?}"
            );
        }
    }
}
