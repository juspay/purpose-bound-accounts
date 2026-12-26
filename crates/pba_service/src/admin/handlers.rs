use askama::Template;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use std::collections::BTreeMap;
use uuid::Uuid;

use crate::domain::banking::{AccountNumber, Ifsc};
use crate::domain::purpose::PurposeType;
use crate::domain::transaction::{TransactionRecord, TransactionStatus};
use crate::error::AppError;
use crate::service::withdrawal_common::{NewWithdrawal, WithdrawalResult};
use crate::AppState;

use super::deposit_refund_handlers::DepositRefundPanel;
use super::form_key;
use super::form_mode::Mode;
use super::hold_action::ActionFailure;
use super::hold_kind::HoldKind;
use super::page::{prefixed, render};
use super::refund_form::FormValues;
use super::transfer_page::transfer_page_of;
use super::withdrawal_form::{next_page, WithdrawalForm, WithdrawalFormValues};

#[derive(Template)]
#[template(path = "admin/login.html")]
struct LoginTemplate {
    prefix: String,
}

pub async fn login_page(State(state): State<AppState>) -> impl IntoResponse {
    render(LoginTemplate {
        prefix: state.path_prefix.clone(),
    })
}

#[derive(Template)]
#[template(path = "admin/dashboard.html")]
struct DashboardTemplate {
    prefix: String,
    total_accounts: i64,
    total_pb_accounts: i64,
    active_pb_accounts: i64,
    frozen_pb_accounts: i64,
    closed_pb_accounts: i64,
    total_normal_accounts: i64,
    active_normal_accounts: i64,
    frozen_normal_accounts: i64,
    purpose_counts: Vec<(String, i64)>,
}

pub async fn dashboard(State(state): State<AppState>) -> Response {
    let pb_status_counts = match state.pb_account_repo.count_accounts_by_status().await {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("Failed to count pb accounts: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
    };

    let purpose_counts = match state.pb_account_repo.count_accounts_by_purpose().await {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("Failed to count by purpose: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
    };

    let normal_status_counts = match state.normal_account_repo.count_accounts_by_status().await {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("Failed to count normal accounts: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
    };

    let mut pb_active = 0i64;
    let mut pb_frozen = 0i64;
    let mut pb_closed = 0i64;
    for (status, count) in &pb_status_counts {
        match status.as_str() {
            "active" => pb_active = *count,
            "frozen" => pb_frozen = *count,
            "closed" => pb_closed = *count,
            _ => {}
        }
    }

    let mut normal_active = 0i64;
    let mut normal_frozen = 0i64;
    for (status, count) in &normal_status_counts {
        match status.as_str() {
            "active" => normal_active = *count,
            "frozen" => normal_frozen = *count,
            _ => {}
        }
    }

    // Totals count every status, settling and closed included.
    let total_pb: i64 = pb_status_counts.iter().map(|(_, count)| count).sum();
    let total_normal: i64 = normal_status_counts.iter().map(|(_, count)| count).sum();
    render(DashboardTemplate {
        prefix: state.path_prefix.clone(),
        total_accounts: total_pb + total_normal,
        total_pb_accounts: total_pb,
        active_pb_accounts: pb_active,
        frozen_pb_accounts: pb_frozen,
        closed_pb_accounts: pb_closed,
        total_normal_accounts: total_normal,
        active_normal_accounts: normal_active,
        frozen_normal_accounts: normal_frozen,
        purpose_counts,
    })
}

#[derive(Template)]
#[template(path = "admin/accounts.html")]
struct AccountsListTemplate {
    prefix: String,
    accounts: Vec<AccountRow>,
    purpose_codes: Vec<String>,
    error: Option<String>,
    success: Option<String>,
    optional_origin_enabled: bool,
}

struct AccountRow {
    id: String,
    holder_id: String,
    purpose_code: String,
    status: String,
    status_class: String,
    created_at: String,
}

pub async fn accounts_list(State(state): State<AppState>) -> Response {
    render_accounts_list(&state, None, None).await
}

async fn render_accounts_list(
    state: &AppState,
    error: Option<String>,
    success: Option<String>,
) -> Response {
    let accounts = match state.pb_account_repo.list_accounts().await {
        Ok(a) => a,
        Err(e) => {
            tracing::error!("Failed to list accounts: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
    };

    let purpose_codes = match state.pb_account_repo.list_purpose_types().await {
        Ok(pts) => pts.into_iter().map(|p| p.purpose_code).collect(),
        Err(_) => vec![],
    };

    let rows: Vec<AccountRow> = accounts
        .into_iter()
        .map(|a| {
            let status_str = a.status.as_str().to_string();
            let status_class = a.status.css_class().to_string();
            AccountRow {
                id: a.id.to_string(),
                holder_id: a.holder_id,
                purpose_code: a.purpose_code,
                status: status_str,
                status_class,
                created_at: a.created_at.format("%Y-%m-%d %H:%M").to_string(),
            }
        })
        .collect();

    render(AccountsListTemplate {
        prefix: state.path_prefix.clone(),
        accounts: rows,
        purpose_codes,
        error,
        success,
        optional_origin_enabled: state.optional_origin_enabled,
    })
}

/// Parses a trimmed form input, treating an empty string as absent (`None`).
fn parse_optional<T, E>(input: &str, parse: impl Fn(&str) -> Result<T, E>) -> Result<Option<T>, E> {
    if input.is_empty() {
        Ok(None)
    } else {
        parse(input).map(Some)
    }
}

#[derive(Deserialize)]
pub struct CreateAccountForm {
    holder_id: String,
    purpose_code: String,
    #[serde(default)]
    origin_ifsc: String,
    #[serde(default)]
    origin_account_number: String,
}

pub async fn create_account(
    State(state): State<AppState>,
    axum::extract::Form(form): axum::extract::Form<CreateAccountForm>,
) -> Response {
    let holder_id = form.holder_id.trim();
    if holder_id.is_empty() {
        return render_accounts_list(&state, Some("Holder ID is required".to_string()), None).await;
    }
    if holder_id.len() > 255 {
        return render_accounts_list(
            &state,
            Some("Holder ID must be at most 255 characters".to_string()),
            None,
        )
        .await;
    }

    // Blank inputs mean "omitted". When the optional-origin feature is off,
    // both remain mandatory (mirrors the JSON API handler).
    let ifsc_input = form.origin_ifsc.trim();
    let account_input = form.origin_account_number.trim();
    if !state.optional_origin_enabled && (ifsc_input.is_empty() || account_input.is_empty()) {
        return render_accounts_list(
            &state,
            Some("origin_ifsc and origin_account_number are required".to_string()),
            None,
        )
        .await;
    }

    let origin_ifsc = match parse_optional(ifsc_input, Ifsc::parse) {
        Ok(v) => v,
        Err(e) => return render_accounts_list(&state, Some(e.to_string()), None).await,
    };
    let origin_account_number = match parse_optional(account_input, AccountNumber::parse) {
        Ok(v) => v,
        Err(e) => return render_accounts_list(&state, Some(e.to_string()), None).await,
    };

    match state
        .pb_account_service
        .create_account(
            holder_id,
            &form.purpose_code,
            origin_ifsc.as_ref(),
            origin_account_number.as_ref(),
        )
        .await
    {
        Ok(account) => Redirect::to(&prefixed(
            &state,
            &format!("/admin/accounts/{}", account.id),
        ))
        .into_response(),
        Err(e) => render_accounts_list(&state, Some(format!("{e}")), None).await,
    }
}

#[derive(Deserialize)]
pub struct UpdateStatusForm {
    status: String,
}

pub async fn update_account_status(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
    axum::extract::Form(form): axum::extract::Form<UpdateStatusForm>,
) -> Response {
    let status = match crate::domain::account::AccountStatus::from_str(&form.status) {
        Some(s) => s,
        None => {
            return (StatusCode::BAD_REQUEST, "Invalid status").into_response();
        }
    };

    match state
        .pb_account_service
        .update_status(account_id, status)
        .await
    {
        Ok(_) => Redirect::to(&prefixed(&state, &format!("/admin/accounts/{account_id}")))
            .into_response(),
        Err(e) => {
            let message = super::status_error::status_change_message(account_id, &e);
            render_account_detail(&state, account_id, Some(message)).await
        }
    }
}

struct PendingDepositRow {
    id: String,
    amount: String,
    pool: String,
    source: String,
    gateway_ref: String,
    created_at: String,
}

#[derive(Template)]
#[template(path = "admin/account_detail.html")]
struct AccountDetailTemplate {
    prefix: String,
    id: String,
    holder_id: String,
    purpose_code: String,
    status: String,
    status_class: String,
    origin_ifsc: String,
    origin_account_number: String,
    vpa: String,
    self_balance: String,
    others_balance: String,
    total_balance: String,
    pending_self: String,
    pending_others: String,
    available_self: String,
    available_others: String,
    available_total: String,
    /// Why the last status change was refused, shown above the cards.
    status_error: Option<String>,
    created_at: String,
    updated_at: String,
    pending_deposits: Vec<PendingDepositRow>,
}

pub async fn account_detail(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
) -> Response {
    render_account_detail(&state, account_id, None).await
}

async fn render_account_detail(
    state: &AppState,
    account_id: Uuid,
    status_error: Option<String>,
) -> Response {
    let account = match state.pb_account_repo.get_account(account_id).await {
        Ok(a) => a,
        Err(e) => {
            tracing::error!("Account not found: {e}");
            return (StatusCode::NOT_FOUND, "Account not found").into_response();
        }
    };

    let balance = match state
        .ledger_repo
        .get_balance(account.tb_self_account_id, account.tb_others_account_id)
        .await
    {
        Ok(b) => b,
        Err(e) => {
            tracing::error!("Failed to get balance: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Ledger error").into_response();
        }
    };

    let fmt = |amt: u64| format!("{}.{:02}", amt / 100, amt % 100);
    let status_str = account.status.as_str().to_string();
    let status_class = account.status.css_class().to_string();

    let pending_deposits = match state
        .transaction_repo
        .list_pending_by_account(account_id)
        .await
    {
        // Only solo deposits: the Post and Void buttons go to the deposit
        // routes. Pending transfer legs and refunds have their own pages.
        Ok(deps) => deps
            .into_iter()
            .filter(|d| d.is_deposit())
            .map(|d| PendingDepositRow {
                id: d.id.to_string(),
                amount: d.amount_display(),
                pool: if d.pool.as_deref() == Some("self") {
                    "Self".to_string()
                } else {
                    "Others".to_string()
                },
                source: format!(
                    "{} / {}",
                    d.source_ifsc.as_deref().unwrap_or("—"),
                    d.source_account.as_deref().unwrap_or("—")
                ),
                gateway_ref: d.gateway_ref.unwrap_or_else(|| "—".to_string()),
                created_at: d.created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
            })
            .collect(),
        Err(e) => {
            tracing::error!("Failed to list pending deposits: {e}");
            vec![]
        }
    };

    render(AccountDetailTemplate {
        prefix: state.path_prefix.clone(),
        id: account.id.to_string(),
        holder_id: account.holder_id,
        purpose_code: account.purpose_code,
        status: status_str,
        status_class,
        origin_ifsc: account
            .origin_ifsc
            .map(|v| v.to_string())
            .unwrap_or_else(|| "—".to_string()),
        origin_account_number: account
            .origin_account_number
            .map(|v| v.to_string())
            .unwrap_or_else(|| "—".to_string()),
        vpa: account.vpa.unwrap_or_else(|| "N/A".to_string()),
        self_balance: fmt(balance.self_pool.posted),
        others_balance: fmt(balance.others_pool.posted),
        total_balance: fmt(balance.total()),
        pending_self: fmt(balance.self_pool.pending),
        pending_others: fmt(balance.others_pool.pending),
        available_self: fmt(balance.self_pool.available()),
        available_others: fmt(balance.others_pool.available()),
        available_total: fmt(balance.available_total()),
        status_error,
        created_at: account.created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
        updated_at: account.updated_at.format("%Y-%m-%d %H:%M:%S").to_string(),
        pending_deposits,
    })
}

#[derive(Template)]
#[template(path = "admin/transfers_fragment.html")]
struct TransfersFragmentTemplate {
    prefix: String,
    account_id: String,
    transfers: Vec<TransferRow>,
    total: i64,
    offset: i64,
    limit: i64,
    count: i64,
    prev_offset: i64,
    next_offset: i64,
    has_next: bool,
}

struct TransferRow {
    id: String,
    timestamp: String,
    transfer_type: String,
    direction: String,
    direction_class: String,
    pool: String,
    amount: String,
}

#[derive(Deserialize)]
pub struct TransfersFragmentQuery {
    offset: Option<i64>,
    limit: Option<i64>,
}

pub async fn account_transfers_fragment(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
    axum::extract::Query(query): axum::extract::Query<TransfersFragmentQuery>,
) -> Response {
    let offset = query.offset.unwrap_or(0).max(0);
    let limit = query.limit.unwrap_or(50).clamp(1, 100);

    let transactions: Vec<TransactionRecord> = match state
        .transaction_repo
        .list_by_account(
            crate::domain::account_kind::AccountKind::Pb,
            account_id,
            offset,
            limit,
            None,
            None,
        )
        .await
    {
        Ok(t) => t,
        Err(e) => {
            tracing::error!("Failed to get transactions: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
    };

    let total = match state
        .transaction_repo
        .count_by_account(account_id, None, None)
        .await
    {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("Failed to count transactions: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
    };

    let count = transactions.len() as i64;
    let rows: Vec<TransferRow> = transactions
        .into_iter()
        .map(|t| {
            let pool = if t.pool.as_deref() == Some("self") {
                "Self"
            } else {
                "Others"
            };
            TransferRow {
                id: t.id.to_string(),
                timestamp: t.created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
                transfer_type: t.type_label().to_string(),
                direction: t.direction.label().to_string(),
                direction_class: t.direction.css_class().to_string(),
                pool: pool.to_string(),
                amount: t.amount_display(),
            }
        })
        .collect();

    render(TransfersFragmentTemplate {
        prefix: state.path_prefix.clone(),
        account_id: account_id.to_string(),
        transfers: rows,
        total,
        offset,
        limit,
        count,
        prev_offset: (offset - limit).max(0),
        next_offset: offset + limit,
        has_next: offset + count < total,
    })
}

#[derive(Template)]
#[template(path = "admin/deposit.html")]
struct DepositTemplate {
    prefix: String,
    account_id: String,
    purpose_code: String,
    error: Option<String>,
}

pub async fn deposit_form(State(state): State<AppState>, Path(account_id): Path<Uuid>) -> Response {
    let account = match state.pb_account_repo.get_account(account_id).await {
        Ok(a) => a,
        Err(_) => return (StatusCode::NOT_FOUND, "Account not found").into_response(),
    };
    render(DepositTemplate {
        prefix: state.path_prefix.clone(),
        account_id: account_id.to_string(),
        purpose_code: account.purpose_code,
        error: None,
    })
}

#[derive(Deserialize)]
pub struct DepositForm {
    amount: u64,
    source_ifsc: String,
    source_account_number: String,
    funding_type: Option<String>,
    #[serde(default)]
    pending: Option<String>,
    gateway_ref: Option<String>,
}

pub async fn process_deposit(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
    axum::extract::Form(form): axum::extract::Form<DepositForm>,
) -> Response {
    let is_pending = form.pending.as_deref() == Some("true");
    let gateway_ref = form.gateway_ref.as_deref().filter(|s| !s.is_empty());
    let funding_type = form.funding_type.as_deref().filter(|s| !s.is_empty());
    match state
        .pb_deposit_service
        .deposit(
            account_id,
            &form.source_ifsc,
            &form.source_account_number,
            funding_type,
            form.amount,
            is_pending,
            gateway_ref,
            None,
            None,
        )
        .await
    {
        Ok(_) => Redirect::to(&prefixed(&state, &format!("/admin/accounts/{account_id}")))
            .into_response(),
        Err(e) => {
            let purpose_code = state
                .pb_account_repo
                .get_account(account_id)
                .await
                .map(|a| a.purpose_code)
                .unwrap_or_default();
            render(DepositTemplate {
                prefix: state.path_prefix.clone(),
                account_id: account_id.to_string(),
                purpose_code,
                error: Some(format!("{e}")),
            })
        }
    }
}

pub async fn post_deposit(
    State(state): State<AppState>,
    Path((account_id, deposit_id)): Path<(Uuid, Uuid)>,
) -> Response {
    match state
        .pb_deposit_service
        .post_deposit(account_id, deposit_id)
        .await
    {
        Ok(_) => Redirect::to(&prefixed(&state, &format!("/admin/accounts/{account_id}")))
            .into_response(),
        Err(e) => {
            tracing::error!("Failed to post deposit: {e}");
            Redirect::to(&prefixed(&state, &format!("/admin/accounts/{account_id}")))
                .into_response()
        }
    }
}

pub async fn void_deposit(
    State(state): State<AppState>,
    Path((account_id, deposit_id)): Path<(Uuid, Uuid)>,
) -> Response {
    match state
        .pb_deposit_service
        .void_deposit(account_id, deposit_id, None)
        .await
    {
        Ok(_) => Redirect::to(&prefixed(&state, &format!("/admin/accounts/{account_id}")))
            .into_response(),
        Err(e) => {
            tracing::error!("Failed to void deposit: {e}");
            Redirect::to(&prefixed(&state, &format!("/admin/accounts/{account_id}")))
                .into_response()
        }
    }
}

#[derive(Template)]
#[template(path = "admin/payment.html")]
struct PaymentTemplate {
    prefix: String,
    account_id: String,
    purpose_code: String,
    error: Option<String>,
}

pub async fn payment_form(State(state): State<AppState>, Path(account_id): Path<Uuid>) -> Response {
    let account = match state.pb_account_repo.get_account(account_id).await {
        Ok(a) => a,
        Err(_) => return (StatusCode::NOT_FOUND, "Account not found").into_response(),
    };
    render(PaymentTemplate {
        prefix: state.path_prefix.clone(),
        account_id: account_id.to_string(),
        purpose_code: account.purpose_code,
        error: None,
    })
}

#[derive(Deserialize)]
pub struct PaymentForm {
    amount: u64,
    merchant_id: String,
    merchant_mcc: String,
    description: String,
    gateway_ref: Option<String>,
}

pub async fn process_payment(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
    axum::extract::Form(form): axum::extract::Form<PaymentForm>,
) -> Response {
    let gateway_ref = form.gateway_ref.as_deref().filter(|s| !s.is_empty());
    match state
        .pb_payment_service
        .make_payment(
            account_id,
            form.amount,
            &form.merchant_mcc,
            &form.merchant_id,
            &form.description,
            None,
            gateway_ref,
        )
        .await
    {
        Ok(_) => Redirect::to(&prefixed(&state, &format!("/admin/accounts/{account_id}")))
            .into_response(),
        Err(e) => {
            let purpose_code = state
                .pb_account_repo
                .get_account(account_id)
                .await
                .map(|a| a.purpose_code)
                .unwrap_or_default();
            render(PaymentTemplate {
                prefix: state.path_prefix.clone(),
                account_id: account_id.to_string(),
                purpose_code,
                error: Some(format!("{e}")),
            })
        }
    }
}

#[derive(Template)]
#[template(path = "admin/withdrawal.html")]
struct WithdrawalTemplate {
    prefix: String,
    account_id: String,
    purpose_code: String,
    /// Sent back with the form, so a resubmit replays the first withdrawal.
    idempotency_key: String,
    error: Option<String>,
    /// What the fields show: a new form's, or what was entered.
    values: WithdrawalFormValues,
}

pub async fn withdrawal_form(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
) -> Response {
    let account = match state.pb_account_repo.get_account(account_id).await {
        Ok(a) => a,
        Err(_) => return (StatusCode::NOT_FOUND, "Account not found").into_response(),
    };
    render(WithdrawalTemplate {
        prefix: state.path_prefix.clone(),
        account_id: account_id.to_string(),
        purpose_code: account.purpose_code,
        idempotency_key: form_key::fresh(),
        error: None,
        values: WithdrawalFormValues::default(),
    })
}

/// Withdraws from the PB account's self pool, at once or behind a hold. A
/// hold opens its own page, where Post and Void are; a withdrawal made at
/// once returns to the account. A refused form comes back with the error and
/// what was entered.
pub async fn process_withdrawal(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
    axum::extract::Form(form): axum::extract::Form<WithdrawalForm>,
) -> Response {
    match withdraw(&state, account_id, &form).await {
        Ok(withdrawal) => {
            let account_page = format!("/admin/accounts/{account_id}");
            Redirect::to(&prefixed(&state, &next_page(&withdrawal, &account_page))).into_response()
        }
        Err(e) => {
            tracing::warn!(account_id = %account_id, error = %e, "PB withdrawal refused");
            let purpose_code = state
                .pb_account_repo
                .get_account(account_id)
                .await
                .map(|a| a.purpose_code)
                .unwrap_or_default();
            render(WithdrawalTemplate {
                prefix: state.path_prefix.clone(),
                account_id: account_id.to_string(),
                purpose_code,
                idempotency_key: form_key::fresh(),
                error: Some(format!("{e}")),
                values: WithdrawalFormValues::from(&form),
            })
        }
    }
}

/// Asks the PB withdrawal service for the withdrawal `form` describes.
async fn withdraw(
    state: &AppState,
    account_id: Uuid,
    form: &WithdrawalForm,
) -> Result<WithdrawalResult, AppError> {
    state
        .pb_withdrawal_service
        .withdraw(account_id, NewWithdrawal::try_from(form)?)
        .await
}

#[derive(Template)]
#[template(path = "admin/transactions.html")]
struct TransactionsPageTemplate {
    prefix: String,
    self_balance: String,
    others_balance: String,
    total_balance: String,
    pending_self: String,
    pending_others: String,
    transactions: Vec<AllTransactionRow>,
    total: i64,
    offset: i64,
    limit: i64,
    count: i64,
    prev_offset: i64,
    next_offset: i64,
    has_next: bool,
    active_kind: String,
}

struct AllTransactionRow {
    id: String,
    timestamp: String,
    account_id: String,
    account_kind: String,
    account_kind_class: String,
    account_href: String,
    transfer_type: String,
    status: String,
    status_class: String,
    pool: String,
    funding_type: String,
    direction: String,
    direction_class: String,
    amount: String,
}

#[derive(Deserialize)]
pub struct TransactionsPageQuery {
    offset: Option<i64>,
    limit: Option<i64>,
    kind: Option<String>,
}

pub async fn transactions_page(
    State(state): State<AppState>,
    axum::extract::Query(query): axum::extract::Query<TransactionsPageQuery>,
) -> Response {
    let offset = query.offset.unwrap_or(0).max(0);
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let kind_filter = match query.kind.as_deref() {
        Some("pb") => Some(crate::domain::account_kind::AccountKind::Pb),
        Some("normal") => Some(crate::domain::account_kind::AccountKind::Normal),
        _ => None,
    };
    let active_kind = query.kind.clone().unwrap_or_else(|| "all".to_string());

    let pool_summary = match state.transaction_repo.pool_summary().await {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("Failed to get pool summary: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
    };

    let transactions = match state
        .transaction_repo
        .list_all(offset, limit, None, None, kind_filter)
        .await
    {
        Ok(t) => t,
        Err(e) => {
            tracing::error!("Failed to list transactions: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
    };

    let total = match state
        .transaction_repo
        .count_all(None, None, kind_filter)
        .await
    {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("Failed to count transactions: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
    };

    let count = transactions.len() as i64;
    let rows: Vec<AllTransactionRow> = transactions
        .into_iter()
        .map(|t| {
            let pool = if t.pool.as_deref() == Some("self") {
                "Self"
            } else {
                "Others"
            };
            let status_class = match t.status {
                TransactionStatus::Pending => "status-frozen",
                TransactionStatus::Posted | TransactionStatus::Settled => "status-active",
                TransactionStatus::Voided => "status-closed",
            };
            let is_normal = t.account_kind == crate::domain::account_kind::AccountKind::Normal;
            let account_href = if is_normal {
                format!("/admin/normal-accounts/{}", t.account_id)
            } else {
                format!("/admin/accounts/{}", t.account_id)
            };
            AllTransactionRow {
                id: t.id.to_string(),
                timestamp: t.created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
                account_id: t.account_id.to_string(),
                account_kind: if is_normal {
                    "Normal".to_string()
                } else {
                    "PB".to_string()
                },
                account_kind_class: if is_normal {
                    "badge pill-pending".to_string()
                } else {
                    "badge pill-sentinel".to_string()
                },
                account_href,
                transfer_type: t.type_label().to_string(),
                status: t.status.as_str().to_string(),
                status_class: status_class.to_string(),
                pool: pool.to_string(),
                funding_type: t.funding_type.as_deref().unwrap_or("—").to_string(),
                direction: t.direction.label().to_string(),
                direction_class: t.direction.css_class().to_string(),
                amount: t.amount_display(),
            }
        })
        .collect();

    let fmt = |amt: u64| format!("{}.{:02}", amt / 100, amt % 100);

    render(TransactionsPageTemplate {
        prefix: state.path_prefix.clone(),
        self_balance: fmt(pool_summary.self_balance()),
        others_balance: fmt(pool_summary.others_balance()),
        total_balance: fmt(pool_summary.total_balance()),
        pending_self: fmt(pool_summary.pending_self),
        pending_others: fmt(pool_summary.pending_others),
        transactions: rows,
        total,
        offset,
        limit,
        count,
        prev_offset: (offset - limit).max(0),
        next_offset: offset + limit,
        has_next: offset + count < total,
        active_kind,
    })
}

#[derive(Template)]
#[template(path = "admin/system_accounts.html")]
struct SystemAccountsTemplate {
    prefix: String,
    sentinel_accounts: Vec<SentinelAccountRow>,
    pool_balances: Vec<PoolBalanceRow>,
}

struct SentinelAccountRow {
    name: String,
    credits_posted: String,
    debits_posted: String,
    credits_pending: String,
    debits_pending: String,
    balance_posted: String,
    balance_pending: String,
}

struct PoolBalanceRow {
    name: String,
    credits_posted: String,
    debits_posted: String,
    credits_pending: String,
    debits_pending: String,
    balance_posted: String,
    balance_pending: String,
}

pub async fn system_accounts_page(State(state): State<AppState>) -> Response {
    let fmt = |amt: u64| format!("{}.{:02}", amt / 100, amt % 100);
    let fmt_signed = |credits: u64, debits: u64| -> String {
        if credits >= debits {
            let diff = credits - debits;
            format!("{}.{:02}", diff / 100, diff % 100)
        } else {
            let diff = debits - credits;
            format!("-{}.{:02}", diff / 100, diff % 100)
        }
    };

    // Sentinel accounts from TigerBeetle
    let sentinel_accounts = match state.ledger_repo.lookup_sentinel_accounts().await {
        Ok(accounts) => accounts
            .into_iter()
            .map(|(name, cp, dp, cpend, dpend)| SentinelAccountRow {
                name,
                credits_posted: fmt(cp),
                debits_posted: fmt(dp),
                credits_pending: fmt(cpend),
                debits_pending: fmt(dpend),
                balance_posted: fmt_signed(cp, dp),
                balance_pending: fmt_signed(cpend, dpend),
            })
            .collect(),
        Err(e) => {
            tracing::error!("Failed to lookup sentinel accounts: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "TigerBeetle error").into_response();
        }
    };

    // PBA pool balances from Postgres
    let pool_summary = match state.transaction_repo.pool_summary_extended().await {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("Failed to get pool summary: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
    };

    let pool_balances = vec![
        PoolBalanceRow {
            name: "Self Pool (all accounts)".to_string(),
            credits_posted: fmt(pool_summary.self_inbound),
            debits_posted: fmt(pool_summary.self_outbound),
            credits_pending: fmt(pool_summary.pending_self_inbound),
            debits_pending: fmt(pool_summary.pending_self_outbound),
            balance_posted: fmt_signed(pool_summary.self_inbound, pool_summary.self_outbound),
            balance_pending: fmt_signed(
                pool_summary.pending_self_inbound,
                pool_summary.pending_self_outbound,
            ),
        },
        PoolBalanceRow {
            name: "Others Pool (all accounts)".to_string(),
            credits_posted: fmt(pool_summary.others_inbound),
            debits_posted: fmt(pool_summary.others_outbound),
            credits_pending: fmt(pool_summary.pending_others_inbound),
            debits_pending: fmt(pool_summary.pending_others_outbound),
            balance_posted: fmt_signed(pool_summary.others_inbound, pool_summary.others_outbound),
            balance_pending: fmt_signed(
                pool_summary.pending_others_inbound,
                pool_summary.pending_others_outbound,
            ),
        },
    ];

    render(SystemAccountsTemplate {
        prefix: state.path_prefix.clone(),
        sentinel_accounts,
        pool_balances,
    })
}

#[derive(Template)]
#[template(path = "admin/purpose_types.html")]
struct PurposeTypesTemplate {
    prefix: String,
    purpose_types: Vec<PurposeType>,
}

pub async fn purpose_types_page(State(state): State<AppState>) -> Response {
    let purpose_types = match state.pb_account_repo.list_purpose_types().await {
        Ok(pts) => pts,
        Err(e) => {
            tracing::error!("Failed to list purpose types: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
    };
    render(PurposeTypesTemplate {
        prefix: state.path_prefix.clone(),
        purpose_types,
    })
}

struct RefundHistoryRow {
    correlation_id: String,
    correlation_id_short: String,
    created_at: String,
    amount_to_self_display: String,
    amount_to_others_display: String,
    total_display: String,
    status: String,
    is_voided: bool,
}

#[derive(Template)]
#[template(path = "admin/transaction_detail.html")]
struct TransactionDetailTemplate {
    prefix: String,
    id: String,
    id_short: String,
    account_id: String,
    account_href: String,
    account_kind_label: String,
    holder_id: String,
    purpose_code: String,
    tb_transfer_id: String,
    idempotency_key: String,
    transaction_type_label: String,
    status: String,
    status_class: String,
    direction: String,
    direction_class: String,
    pool: String,
    funding_type: String,
    amount: String,
    source_ifsc: String,
    source_account: String,
    gateway_ref: String,
    /// Where a withdrawal pays out (`Destination`'s `Display`); "—" when
    /// unknown.
    destination: String,
    merchant_id: String,
    merchant_mcc: String,
    description: String,
    created_at: String,
    updated_at: String,
    timeout_seconds: String,
    is_deposit: bool,
    is_payment: bool,
    is_withdrawal: bool,
    can_post_or_void: bool,
    // Refund-related (Payment rows only)
    can_refund: bool,
    is_refund: bool,
    is_pending_refund: bool,
    refund_history: Vec<RefundHistoryRow>,
    remaining_refundable_display: String,
    refund_of_payment_id: String,
    /// Set when refund-row DB queries fail; the template shows a banner and
    /// hides the Refund button so the admin doesn't act on a wrong remaining.
    refund_load_failed: bool,
    /// Deposit refunds: on a solo PB deposit, its refunds and the Refund
    /// deposit button; on a deposit refund, the deposit it refunds. `None`
    /// for other rows.
    deposit_refunds: Option<DepositRefundPanel>,
    /// Why the last post or void from this page failed.
    action_error: Option<ActionFailure>,
    /// The row id that opens, on the transfer page, the transfer this row
    /// is a leg of; `None` for any other row.
    transfer_page: Option<String>,
}

pub async fn transaction_detail(
    State(state): State<AppState>,
    Path(transaction_id): Path<Uuid>,
) -> Response {
    render_transaction_detail(&state, transaction_id, None).await
}

/// The page of the transaction `transaction_id`, with `action_error` shown
/// when a post or void from it failed.
pub(super) async fn render_transaction_detail(
    state: &AppState,
    transaction_id: Uuid,
    action_error: Option<ActionFailure>,
) -> Response {
    let txn = match state.transaction_repo.get_transaction(transaction_id).await {
        Ok(t) => t,
        Err(crate::error::AppError::TransactionNotFound(_)) => {
            return (StatusCode::NOT_FOUND, "Transaction not found").into_response();
        }
        Err(e) => {
            tracing::error!("Failed to get transaction: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response();
        }
    };

    let dash = "—".to_string();
    let is_normal_txn = txn.account_kind == crate::domain::account_kind::AccountKind::Normal;
    let account_href = if is_normal_txn {
        format!("/admin/normal-accounts/{}", txn.account_id)
    } else {
        format!("/admin/accounts/{}", txn.account_id)
    };
    let account_kind_label = if is_normal_txn {
        "Normal".to_string()
    } else {
        "PB".to_string()
    };

    let (holder_id, purpose_code) = if is_normal_txn {
        match state.normal_account_repo.get_account(txn.account_id).await {
            Ok(a) => (a.holder_id, dash.clone()),
            Err(e) => {
                tracing::warn!(
                    "Failed to load normal account for transaction {transaction_id}: {e}"
                );
                (dash.clone(), dash.clone())
            }
        }
    } else {
        match state.pb_account_repo.get_account(txn.account_id).await {
            Ok(a) => (a.holder_id, a.purpose_code),
            Err(e) => {
                tracing::warn!("Failed to load pb account for transaction {transaction_id}: {e}");
                (dash.clone(), dash.clone())
            }
        }
    };

    let id_str = txn.id.to_string();
    let id_short = id_str.chars().take(8).collect::<String>();

    let status_class = match txn.status {
        TransactionStatus::Pending => "status-frozen",
        TransactionStatus::Posted | TransactionStatus::Settled => "status-active",
        TransactionStatus::Voided => "status-closed",
    }
    .to_string();

    let pool = if txn.pool.as_deref() == Some("self") {
        "Self".to_string()
    } else {
        "Others".to_string()
    };

    // Post and Void here go to the service of the row's kind (`HoldKind`):
    // solo deposits, deposit refunds and withdrawals. Transfers of every
    // kind, reversals included, are posted, voided and reversed from the
    // transfer page (/admin/transfers/{id}), which a leg's "Open transfer"
    // link opens by the row the transfer goes by (`transfer_page`); payment
    // refunds have their own buttons below.
    let can_post_or_void = HoldKind::of(&txn).is_some() && txn.status == TransactionStatus::Pending;
    let deposit_refunds = DepositRefundPanel::load(state, &txn).await;
    let transfer_page = transfer_page_of(state, &txn).await.map(|id| id.to_string());

    // Collect all non-ownership-taking fields first
    let transaction_type_label = txn.type_label().to_string();
    let status = txn.status.as_str().to_string();
    let direction = txn.direction.label().to_string();
    let direction_class = txn.direction.css_class().to_string();
    let amount = txn.amount_display();
    let created_at = txn.created_at.format("%Y-%m-%d %H:%M:%S").to_string();
    let updated_at = txn.updated_at.format("%Y-%m-%d %H:%M:%S").to_string();
    let is_deposit = matches!(
        txn.transaction_type,
        crate::domain::transaction::TransactionType::Deposit
    );
    let is_payment = matches!(
        txn.transaction_type,
        crate::domain::transaction::TransactionType::Payment
    );
    let is_withdrawal = matches!(
        txn.transaction_type,
        crate::domain::transaction::TransactionType::Withdrawal
    );

    // Now do the ownership-taking operations
    let account_id = txn.account_id.to_string();
    let tb_transfer_id = txn.tb_transfer_id.to_string();
    let idempotency_key = txn.idempotency_key.unwrap_or_else(|| dash.clone());
    let funding_type = txn.funding_type.unwrap_or_else(|| dash.clone());
    let source_ifsc = txn.source_ifsc.unwrap_or_else(|| dash.clone());
    let source_account = txn.source_account.unwrap_or_else(|| dash.clone());
    let gateway_ref = txn.gateway_ref.unwrap_or_else(|| dash.clone());
    let destination = if txn.destination.is_empty() {
        dash.clone()
    } else {
        txn.destination.to_string()
    };
    let merchant_id = txn.merchant_id.unwrap_or_else(|| dash.clone());
    let merchant_mcc = txn.merchant_mcc.unwrap_or_else(|| dash.clone());
    let description = txn.description.unwrap_or_else(|| dash.clone());
    let timeout_seconds = txn
        .timeout_seconds
        .map(|s| s.to_string())
        .unwrap_or_else(|| dash.clone());

    // Refund-related fields (Payment rows only).
    let is_refund = is_payment && txn.reverses_transaction_id.is_some();
    let is_pending_refund = is_refund && matches!(txn.status, TransactionStatus::Pending);

    let fmt_paisa = |a: u64| format!("{}.{:02}", a / 100, a % 100);

    let (
        can_refund,
        refund_history,
        remaining_refundable_paisa,
        refund_of_payment_id,
        refund_load_failed,
    ) = if is_payment && !is_refund {
        // Original payment — load its rows + each row's refunds. If any read
        // fails the remaining-refundable figure would be unsafe to display, so
        // we surface the failure to the template rather than guess.
        let correlation_id = txn.correlation_id.unwrap_or(txn.id);
        match state
            .transaction_repo
            .find_by_correlation_id(correlation_id)
            .await
        {
            Ok(originals) => {
                let mut total_original = 0u64;
                let mut total_refunded = 0u64;
                // (earliest_ts, amount_to_self, amount_to_others, status)
                let mut by_corr: BTreeMap<
                    Uuid,
                    (chrono::DateTime<chrono::Utc>, u64, u64, TransactionStatus),
                > = BTreeMap::new();
                let mut load_failed = false;

                for o in &originals {
                    total_original += o.amount;
                    match state.transaction_repo.find_reversals_of(o.id).await {
                        Ok(refs) => {
                            for r in refs {
                                if !matches!(r.status, TransactionStatus::Voided) {
                                    total_refunded += r.amount;
                                }
                                let cid = r.correlation_id.unwrap_or(r.id);
                                let entry =
                                    by_corr.entry(cid).or_insert((r.created_at, 0, 0, r.status));
                                if r.created_at < entry.0 {
                                    entry.0 = r.created_at;
                                }
                                match r.pool.as_deref() {
                                    Some("self") => entry.1 += r.amount,
                                    Some("others") => entry.2 += r.amount,
                                    _ => {}
                                }
                            }
                        }
                        Err(e) => {
                            tracing::warn!(
                                transaction_id = %txn.id,
                                original_row_id = %o.id,
                                error = %e,
                                "Failed to load refunds for original payment row"
                            );
                            load_failed = true;
                        }
                    }
                }

                if load_failed {
                    (false, Vec::new(), 0, String::new(), true)
                } else {
                    let remaining = total_original.saturating_sub(total_refunded);
                    let history: Vec<RefundHistoryRow> = by_corr
                        .into_iter()
                        .map(|(cid, (ts, to_self, to_others, row_status))| {
                            let cid_str = cid.to_string();
                            let cid_short = cid_str.chars().take(8).collect::<String>();
                            let is_voided = matches!(row_status, TransactionStatus::Voided);
                            RefundHistoryRow {
                                correlation_id: cid_str,
                                correlation_id_short: cid_short,
                                created_at: ts.format("%Y-%m-%d %H:%M:%S").to_string(),
                                amount_to_self_display: fmt_paisa(to_self),
                                amount_to_others_display: fmt_paisa(to_others),
                                total_display: fmt_paisa(to_self + to_others),
                                status: row_status.as_str().to_string(),
                                is_voided,
                            }
                        })
                        .collect();

                    (remaining > 0, history, remaining, String::new(), false)
                }
            }
            Err(e) => {
                tracing::warn!(
                    transaction_id = %txn.id,
                    error = %e,
                    "Failed to load original payment rows for refund history"
                );
                (false, Vec::new(), 0, String::new(), true)
            }
        }
    } else if is_refund {
        // Refund row — resolve link back to the original payment id.
        let original_payment_id = match txn.reverses_transaction_id {
            Some(id) => state
                .transaction_repo
                .get_transaction(id)
                .await
                .ok()
                .and_then(|r| r.correlation_id)
                .map(|c| c.to_string())
                .unwrap_or_default(),
            None => String::new(),
        };
        (false, Vec::new(), 0, original_payment_id, false)
    } else {
        (false, Vec::new(), 0, String::new(), false)
    };

    let remaining_refundable_display = fmt_paisa(remaining_refundable_paisa);

    render(TransactionDetailTemplate {
        prefix: state.path_prefix.clone(),
        id: id_str,
        id_short,
        account_id,
        account_href,
        account_kind_label,
        holder_id,
        purpose_code,
        tb_transfer_id,
        idempotency_key,
        transaction_type_label,
        status,
        status_class,
        direction,
        direction_class,
        pool,
        funding_type,
        amount,
        source_ifsc,
        source_account,
        gateway_ref,
        destination,
        merchant_id,
        merchant_mcc,
        description,
        created_at,
        updated_at,
        timeout_seconds,
        is_deposit,
        is_payment,
        is_withdrawal,
        can_post_or_void,
        can_refund,
        is_refund,
        is_pending_refund,
        refund_history,
        remaining_refundable_display,
        refund_of_payment_id,
        refund_load_failed,
        deposit_refunds,
        action_error,
        transfer_page,
    })
}

// ─── Refund payment handlers ──────────────────────────────────────────────────

#[derive(Template)]
#[template(path = "admin/payment_refund.html")]
struct PaymentRefundTemplate {
    prefix: String,
    account_id: String,
    payment_id: String,
    payment_id_short: String,
    original_amount_display: String,
    remaining_refundable_paisa: u64,
    remaining_refundable_display: String,
    /// Sent back with the form, so a resubmit replays the first refund.
    idempotency_key: String,
    error: Option<String>,
    /// What the fields show: a new form's defaults, or what was entered.
    values: FormValues,
}

#[derive(Deserialize)]
pub struct RefundPaymentForm {
    pub amount_paisa: u64,
    pub description: Option<String>,
    #[serde(default)]
    pub mode: Mode,
    // Option<String> instead of Option<u32> so an empty form value
    // ("timeout_seconds=") deserialises to None rather than failing with
    // "cannot parse integer from empty string". Parsed in the handler.
    #[serde(default)]
    pub timeout_seconds: Option<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

/// What the operator sent: the form's fields as they came.
impl From<&RefundPaymentForm> for FormValues {
    fn from(form: &RefundPaymentForm) -> Self {
        Self {
            amount_paisa: form.amount_paisa,
            description: form.description.clone().unwrap_or_default(),
            gateway_ref: String::new(),
            mode: form.mode,
            timeout_seconds: form.timeout_seconds.clone().unwrap_or_default(),
        }
    }
}

/// The form for refunding `payment_id`, showing `values`, or a new form's
/// values when `None`.
async fn build_refund_template(
    state: &AppState,
    account_id: Uuid,
    payment_id: Uuid,
    error: Option<String>,
    values: Option<FormValues>,
) -> Result<PaymentRefundTemplate, Response> {
    // Load original payment rows.
    let originals = state
        .transaction_repo
        .find_by_correlation_id(payment_id)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response())?;
    if originals.is_empty() {
        return Err((StatusCode::NOT_FOUND, "Payment not found").into_response());
    }

    // Validate account_id matches.
    if !originals.iter().all(|r| r.account_id == account_id) {
        return Err((StatusCode::NOT_FOUND, "Payment not found for that account").into_response());
    }

    let mut total_original = 0u64;
    let mut total_refunded = 0u64;
    for o in &originals {
        total_original += o.amount;
        total_refunded += state
            .transaction_repo
            .sum_refunds_of(o.id)
            .await
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response())?;
    }
    let remaining = total_original.saturating_sub(total_refunded);

    let fmt = |a: u64| format!("{}.{:02}", a / 100, a % 100);
    let payment_id_str = payment_id.to_string();
    let payment_id_short: String = payment_id_str.chars().take(8).collect();

    Ok(PaymentRefundTemplate {
        prefix: state.path_prefix.clone(),
        account_id: account_id.to_string(),
        payment_id: payment_id_str,
        payment_id_short,
        original_amount_display: fmt(total_original),
        remaining_refundable_paisa: remaining,
        remaining_refundable_display: fmt(remaining),
        idempotency_key: super::form_key::fresh(),
        error,
        values: values.unwrap_or_else(|| FormValues::new_form(remaining)),
    })
}

pub async fn refund_payment_form(
    State(state): State<AppState>,
    Path((account_id, payment_id)): Path<(Uuid, Uuid)>,
) -> Response {
    match build_refund_template(&state, account_id, payment_id, None, None).await {
        Ok(tmpl) => render(tmpl),
        Err(resp) => resp,
    }
}

pub async fn process_refund_payment(
    State(state): State<AppState>,
    Path((account_id, payment_id)): Path<(Uuid, Uuid)>,
    axum::extract::Form(form): axum::extract::Form<RefundPaymentForm>,
) -> Response {
    let values = FormValues::from(&form);
    let timeout_seconds: Option<u32> = form
        .timeout_seconds
        .as_deref()
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse().ok());
    match state
        .pb_payment_service
        .refund_payment(
            account_id,
            payment_id,
            form.amount_paisa,
            form.mode.is_pending(),
            timeout_seconds,
            form.description.as_deref(),
            None,
            super::form_key::submitted(form.idempotency_key.as_deref()),
        )
        .await
    {
        Ok(_) => Redirect::to(&prefixed(
            &state,
            &format!("/admin/transactions/{payment_id}"),
        ))
        .into_response(),
        Err(e) => {
            tracing::error!("Failed to refund payment {payment_id}: {e}");
            let error = Some(e.to_string());
            match build_refund_template(&state, account_id, payment_id, error, Some(values)).await {
                Ok(tmpl) => render(tmpl),
                Err(resp) => resp,
            }
        }
    }
}

pub async fn admin_post_refund(
    State(state): State<AppState>,
    Path((account_id, refund_id)): Path<(Uuid, Uuid)>,
) -> Result<Redirect, impl IntoResponse> {
    match state
        .pb_payment_service
        .post_refund(account_id, refund_id)
        .await
    {
        Ok(_) => Ok(Redirect::to(&format!(
            "{}/admin/transactions/{}",
            state.path_prefix, refund_id
        ))),
        Err(e) => Err((StatusCode::BAD_REQUEST, format!("post failed: {e:?}")).into_response()),
    }
}

pub async fn admin_void_refund(
    State(state): State<AppState>,
    Path((account_id, refund_id)): Path<(Uuid, Uuid)>,
) -> Result<Redirect, impl IntoResponse> {
    match state
        .pb_payment_service
        .void_refund(account_id, refund_id)
        .await
    {
        Ok(_) => Ok(Redirect::to(&format!(
            "{}/admin/transactions/{}",
            state.path_prefix, refund_id
        ))),
        Err(e) => Err((StatusCode::BAD_REQUEST, format!("void failed: {e:?}")).into_response()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::deposit_refund_handlers::{DepositRefundRow, DepositRefunds};
    use askama::Template;

    fn deposit_pending_fixture() -> TransactionDetailTemplate {
        TransactionDetailTemplate {
            prefix: "".to_string(),
            id: "11111111-1111-1111-1111-111111111111".to_string(),
            id_short: "11111111".to_string(),
            account_id: "22222222-2222-2222-2222-222222222222".to_string(),
            account_href: "/admin/accounts/22222222-2222-2222-2222-222222222222".to_string(),
            account_kind_label: "PB".to_string(),
            holder_id: "holder-xyz".to_string(),
            purpose_code: "health".to_string(),
            tb_transfer_id: "9999999999".to_string(),
            idempotency_key: "idem-123".to_string(),
            transaction_type_label: "Deposit (Pending)".to_string(),
            status: "pending".to_string(),
            status_class: "status-frozen".to_string(),
            direction: "Inbound".to_string(),
            direction_class: "inbound".to_string(),
            pool: "Self".to_string(),
            funding_type: "origin".to_string(),
            amount: "50.00".to_string(),
            source_ifsc: "HDFC0001234".to_string(),
            source_account: "1234567890".to_string(),
            gateway_ref: "gw-ref-77".to_string(),
            destination: "—".to_string(),
            merchant_id: "—".to_string(),
            merchant_mcc: "—".to_string(),
            description: "—".to_string(),
            created_at: "2026-04-30 12:00:00".to_string(),
            updated_at: "2026-04-30 12:00:00".to_string(),
            timeout_seconds: "—".to_string(),
            is_deposit: true,
            is_payment: false,
            is_withdrawal: false,
            can_post_or_void: true,
            can_refund: false,
            is_refund: false,
            is_pending_refund: false,
            refund_history: vec![],
            remaining_refundable_display: "0.00".to_string(),
            refund_of_payment_id: String::new(),
            refund_load_failed: false,
            deposit_refunds: None,
            action_error: None,
            transfer_page: None,
        }
    }

    fn payment_posted_fixture() -> TransactionDetailTemplate {
        TransactionDetailTemplate {
            prefix: "".to_string(),
            id: "33333333-3333-3333-3333-333333333333".to_string(),
            id_short: "33333333".to_string(),
            account_id: "22222222-2222-2222-2222-222222222222".to_string(),
            account_href: "/admin/accounts/22222222-2222-2222-2222-222222222222".to_string(),
            account_kind_label: "PB".to_string(),
            holder_id: "holder-xyz".to_string(),
            purpose_code: "health".to_string(),
            tb_transfer_id: "8888888888".to_string(),
            idempotency_key: "—".to_string(),
            transaction_type_label: "Payment".to_string(),
            status: "posted".to_string(),
            status_class: "status-active".to_string(),
            direction: "Outbound".to_string(),
            direction_class: "outbound".to_string(),
            pool: "Others".to_string(),
            funding_type: "—".to_string(),
            amount: "12.34".to_string(),
            source_ifsc: "—".to_string(),
            source_account: "—".to_string(),
            gateway_ref: "gw-pay-123".to_string(),
            destination: "—".to_string(),
            merchant_id: "MERCH-1".to_string(),
            merchant_mcc: "8011".to_string(),
            description: "Doctor visit".to_string(),
            created_at: "2026-04-30 12:00:00".to_string(),
            updated_at: "2026-04-30 12:00:00".to_string(),
            timeout_seconds: "—".to_string(),
            is_deposit: false,
            is_payment: true,
            is_withdrawal: false,
            can_post_or_void: false,
            can_refund: true,
            is_refund: false,
            is_pending_refund: false,
            refund_history: vec![],
            remaining_refundable_display: "12.34".to_string(),
            refund_of_payment_id: String::new(),
            refund_load_failed: false,
            deposit_refunds: None,
            action_error: None,
            transfer_page: None,
        }
    }

    fn withdrawal_posted_fixture() -> TransactionDetailTemplate {
        TransactionDetailTemplate {
            prefix: "".to_string(),
            id: "44444444-4444-4444-4444-444444444444".to_string(),
            id_short: "44444444".to_string(),
            account_id: "22222222-2222-2222-2222-222222222222".to_string(),
            account_href: "/admin/accounts/22222222-2222-2222-2222-222222222222".to_string(),
            account_kind_label: "PB".to_string(),
            holder_id: "holder-xyz".to_string(),
            purpose_code: "health".to_string(),
            tb_transfer_id: "7777777777".to_string(),
            idempotency_key: "—".to_string(),
            transaction_type_label: "Withdrawal".to_string(),
            status: "settled".to_string(),
            status_class: "status-active".to_string(),
            direction: "Outbound".to_string(),
            direction_class: "outbound".to_string(),
            pool: "Self".to_string(),
            funding_type: "—".to_string(),
            amount: "20.00".to_string(),
            source_ifsc: "—".to_string(),
            source_account: "—".to_string(),
            gateway_ref: "gw-wd-456".to_string(),
            destination: "HDFC0009999 · XXXXXX1234".to_string(),
            merchant_id: "—".to_string(),
            merchant_mcc: "—".to_string(),
            description: "—".to_string(),
            created_at: "2026-04-30 12:00:00".to_string(),
            updated_at: "2026-04-30 12:00:00".to_string(),
            timeout_seconds: "—".to_string(),
            is_deposit: false,
            is_payment: false,
            is_withdrawal: true,
            can_post_or_void: false,
            can_refund: false,
            is_refund: false,
            is_pending_refund: false,
            refund_history: vec![],
            remaining_refundable_display: "0.00".to_string(),
            refund_of_payment_id: String::new(),
            refund_load_failed: false,
            deposit_refunds: None,
            action_error: None,
            transfer_page: None,
        }
    }

    fn withdrawal_no_gateway_ref_fixture() -> TransactionDetailTemplate {
        let mut f = withdrawal_posted_fixture();
        f.gateway_ref = "—".to_string();
        f
    }

    #[test]
    fn renders_all_deposit_fields() {
        let html = deposit_pending_fixture().render().expect("render");
        for needle in [
            "11111111-1111-1111-1111-111111111111",
            "22222222-2222-2222-2222-222222222222",
            "holder-xyz",
            "health",
            "9999999999",
            "idem-123",
            "Deposit (Pending)",
            "pending",
            "Inbound",
            "Self",
            "origin",
            "50.00",
            "HDFC0001234",
            "1234567890",
            "gw-ref-77",
        ] {
            assert!(
                html.contains(needle),
                "expected `{}` in rendered HTML, got:\n{}",
                needle,
                html
            );
        }
    }

    #[test]
    fn shows_post_and_void_when_pending_deposit() {
        let html = deposit_pending_fixture().render().expect("render");
        assert!(
            html.contains("/admin/transactions/11111111-1111-1111-1111-111111111111/post"),
            "expected Post form action in HTML:\n{}",
            html
        );
        assert!(
            html.contains("/admin/transactions/11111111-1111-1111-1111-111111111111/void"),
            "expected Void form action in HTML:\n{}",
            html
        );
    }

    #[test]
    fn a_transfer_leg_links_to_its_transfer_page() {
        let mut page = payment_posted_fixture();
        page.prefix = "/pba".to_string();
        page.transfer_page = Some("44444444-4444-4444-4444-444444444444".to_string());
        let html = page.render().expect("render");
        assert!(
            html.contains(
                r#"href="/pba/admin/transfers/44444444-4444-4444-4444-444444444444" role="button" id="open-transfer""#
            ),
            "expected the Open transfer link:\n{html}"
        );
    }

    #[test]
    fn a_row_that_is_no_transfer_leg_has_no_transfer_link() {
        let html = deposit_pending_fixture().render().expect("render");
        assert!(!html.contains("open-transfer"), "{html}");
        assert!(!html.contains("/admin/transfers/"), "{html}");
    }

    #[test]
    fn hides_actions_when_not_pending() {
        let html = payment_posted_fixture().render().expect("render");
        assert!(
            !html.contains("/post"),
            "did not expect Post form when can_post_or_void is false:\n{}",
            html
        );
        assert!(
            !html.contains("/void"),
            "did not expect Void form when can_post_or_void is false:\n{}",
            html
        );
    }

    #[test]
    fn renders_merchant_section_for_payment() {
        let html = payment_posted_fixture().render().expect("render");
        assert!(html.contains("MERCH-1"), "merchant_id missing: {}", html);
        assert!(html.contains("8011"), "merchant_mcc missing: {}", html);
        assert!(
            html.contains("Doctor visit"),
            "description missing: {}",
            html
        );
        assert!(
            html.contains("gw-pay-123"),
            "gateway_ref missing on payment detail: {}",
            html
        );
        assert!(
            html.contains("Gateway Ref:"),
            "Gateway Ref label missing on payment detail: {}",
            html
        );
        // For a payment, source IFSC value should not appear (we render "—"
        // for the absent source fields, so check the original value isn't there).
        assert!(
            !html.contains("HDFC0001234"),
            "payment should not show deposit-only source IFSC: {}",
            html
        );
    }

    #[test]
    fn renders_reference_section_for_withdrawal() {
        let html = withdrawal_posted_fixture().render().expect("render");
        assert!(
            html.contains("<strong>Reference</strong>"),
            "Reference card header missing on withdrawal detail: {}",
            html
        );
        assert!(
            html.contains("gw-wd-456"),
            "gateway_ref missing on withdrawal detail: {}",
            html
        );
        assert!(
            html.contains("Gateway Ref:"),
            "Gateway Ref label missing on withdrawal detail: {}",
            html
        );
        assert!(
            !html.contains("Withdrawals have no external source"),
            "old placeholder still present on withdrawal detail: {}",
            html
        );
    }

    #[test]
    fn renders_dash_for_absent_gateway_ref_on_withdrawal() {
        let html = withdrawal_no_gateway_ref_fixture()
            .render()
            .expect("render");
        let marker = "Gateway Ref:</strong>";
        let idx = html
            .find(marker)
            .expect("Gateway Ref label not found on withdrawal detail");
        let after = &html[idx + marker.len()..];
        let snippet = &after[..after.len().min(40)];
        assert!(
            snippet.contains("—"),
            "expected `—` after Gateway Ref label, got: {}",
            snippet
        );
    }

    #[test]
    fn renders_the_destination_of_a_withdrawal() {
        let html = withdrawal_posted_fixture().render().expect("render");
        let marker = "Destination:</strong>";
        let at = html
            .find(marker)
            .expect("Destination label not found on withdrawal detail");
        let after: String = html[at + marker.len()..].chars().take(80).collect();
        assert!(after.contains("HDFC0009999 · XXXXXX1234"), "{after}");
    }

    #[test]
    fn a_pending_withdrawal_shows_post_and_void() {
        let mut f = withdrawal_posted_fixture();
        f.status = "pending".to_string();
        f.can_post_or_void = true;
        let html = f.render().expect("render");
        for action in ["post", "void"] {
            let needle =
                format!("/admin/transactions/44444444-4444-4444-4444-444444444444/{action}");
            assert!(html.contains(&needle), "expected `{needle}` in:\n{html}");
        }
    }

    fn pb_withdrawal_form(values: WithdrawalFormValues) -> WithdrawalTemplate {
        WithdrawalTemplate {
            prefix: String::new(),
            account_id: "acc".into(),
            purpose_code: "health".into(),
            idempotency_key: "form-key-1".into(),
            error: None,
            values,
        }
    }

    #[test]
    fn a_new_pb_withdrawal_form_carries_its_key_and_withdraws_at_once() {
        let html = pb_withdrawal_form(WithdrawalFormValues::default())
            .render()
            .expect("render");
        assert!(
            html.contains(r#"name="idempotency_key" value="form-key-1""#),
            "{html}"
        );
        assert!(html.contains(r#"value="settle" checked"#), "{html}");
        assert!(!html.contains(r#"value="pending" checked"#), "{html}");
    }

    #[test]
    fn a_refused_pb_withdrawal_form_shows_what_was_entered() {
        let values = WithdrawalFormValues {
            amount: "1000".into(),
            gateway_ref: "gw \"1\"".into(),
            mode: Mode::Pending,
            timeout_seconds: "90".into(),
            destination_ifsc: "HDFC1234".into(),
            destination_account_masked: "XXXXXX1234".into(),
            destination_vpa: "holder@okbank".into(),
        };
        let html = pb_withdrawal_form(values).render().expect("render");
        for needle in [
            r#"value="1000""#,
            r#"value="gw &#34;1&#34;""#,
            r#"value="pending" checked"#,
            r#"value="90""#,
            r#"value="HDFC1234""#,
            r#"value="XXXXXX1234""#,
            r#"value="holder@okbank""#,
        ] {
            assert!(html.contains(needle), "expected `{needle}` in:\n{html}");
        }
        assert!(!html.contains(r#"value="settle" checked"#), "{html}");
    }

    #[test]
    fn renders_the_refunds_of_a_deposit_with_their_actions() {
        let mut f = deposit_pending_fixture();
        f.status = "posted".to_string();
        f.can_post_or_void = false;
        f.deposit_refunds = Some(DepositRefundPanel::OfDeposit(Some(DepositRefunds {
            refunds: vec![DepositRefundRow {
                id: "55555555-5555-5555-5555-555555555555".to_string(),
                amount: "20.00".to_string(),
                status: "pending".to_string(),
                status_class: "status-frozen",
                created_at: "2026-12-14 10:00:00".to_string(),
                is_pending: true,
            }],
            remaining: "30.00".to_string(),
            can_refund: true,
        })));
        let html = f.render().expect("render");
        for needle in [
            "/admin/accounts/22222222-2222-2222-2222-222222222222/deposits/11111111-1111-1111-1111-111111111111/refund",
            "data-deposit-refund-id=\"55555555-5555-5555-5555-555555555555\"",
            "/admin/transactions/55555555-5555-5555-5555-555555555555/post",
            "/admin/transactions/55555555-5555-5555-5555-555555555555/void",
            "id=\"remaining-refundable\">30.00<",
        ] {
            assert!(html.contains(needle), "expected `{needle}` in:\n{html}");
        }
    }

    #[test]
    fn a_deposit_refund_links_to_its_deposit_and_offers_no_refund() {
        let mut f = deposit_pending_fixture();
        f.deposit_refunds = Some(DepositRefundPanel::OfRefund {
            deposit_id: "66666666-6666-6666-6666-666666666666".parse().unwrap(),
        });
        let html = f.render().expect("render");
        assert!(html.contains("Refund of deposit"), "{html}");
        assert!(
            html.contains("/admin/transactions/66666666-6666-6666-6666-666666666666"),
            "{html}"
        );
        assert!(
            !html.contains("/deposits/11111111-1111-1111-1111-111111111111/refund"),
            "{html}"
        );
    }

    fn accounts_list_fixture(optional_origin_enabled: bool) -> AccountsListTemplate {
        AccountsListTemplate {
            prefix: String::new(),
            accounts: vec![],
            purpose_codes: vec!["health".to_string()],
            error: None,
            success: None,
            optional_origin_enabled,
        }
    }

    #[test]
    fn origin_inputs_required_when_flag_off() {
        let html = accounts_list_fixture(false).render().expect("render");
        assert_eq!(
            html.matches("required").count(),
            4,
            "holder_id, purpose_code, origin_ifsc, origin_account_number should all be required"
        );
        assert!(!html.contains("(optional)"));
    }

    #[test]
    fn origin_inputs_optional_when_flag_on() {
        let html = accounts_list_fixture(true).render().expect("render");
        // Only holder_id and purpose_code stay required; the two origin fields drop it.
        assert_eq!(html.matches("required").count(), 2);
        assert_eq!(
            html.matches("(optional)").count(),
            2,
            "both origin fields should be labelled optional"
        );
    }

    #[test]
    fn parse_optional_treats_empty_as_none() {
        assert!(parse_optional("", Ifsc::parse).unwrap().is_none());
        assert_eq!(
            parse_optional("HDFC0001234", Ifsc::parse)
                .unwrap()
                .map(|v| v.as_str().to_string()),
            Some("HDFC0001234".to_string())
        );
        assert!(parse_optional("not-an-ifsc", Ifsc::parse).is_err());
    }
}
