//! The admin form that transfers money from a PB account's pool to a
//! normal account. The transfer's own page (`/admin/transfers/{id}`) posts
//! and voids it.

use askama::Template;
use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use uuid::Uuid;

use super::form_key;
use super::form_mode::Mode;
use super::page::{prefixed, render};
use crate::domain::pool::PoolType;
use crate::domain::transaction::{format_paisa, Settlement};
use crate::error::AppError;
use crate::input::{filled, typed_timeout_seconds};
use crate::service::pb_transfer::NewPbTransfer;
use crate::AppState;

/// How many of the PB account holder's normal accounts the form suggests.
const SUGGESTED_ACCOUNTS: i64 = 50;

/// A normal account the form suggests as the destination.
struct NormalAccountOption {
    id: String,
    label: String,
}

#[derive(Template)]
#[template(path = "admin/pb_transfer.html")]
struct PbTransferTemplate {
    prefix: String,
    account_id: String,
    holder_id: String,
    available_self: String,
    available_others: String,
    suggestions: Vec<NormalAccountOption>,
    /// Sent back with the form, so a resubmit replays the first transfer.
    idempotency_key: String,
    error: Option<String>,
    /// What the fields show: a new form's, or what was entered.
    values: PbTransferFormValues,
}

/// The fields the form posts.
#[derive(Debug, Deserialize)]
pub struct PbTransferForm {
    destination_normal_account_id: String,
    pool: String,
    amount: u64,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    mode: Mode,
    // A string, so an empty field reads as "not given" instead of failing to
    // parse; parsed in the conversion to `NewPbTransfer`.
    #[serde(default)]
    timeout_seconds: Option<String>,
    #[serde(default)]
    gateway_ref: Option<String>,
    #[serde(default)]
    description: Option<String>,
    /// The key of the form's rendering, so a resubmit replays the first
    /// transfer (`form_key`).
    #[serde(default)]
    idempotency_key: Option<String>,
}

/// The transfer the form asks for. A bad destination id or pool, or a
/// timeout that isn't a whole number, is out of range or without "Hold as
/// pending", is a `ValidationError` naming the field, shown on the form; the
/// service checks the rest.
impl<'a> TryFrom<&'a PbTransferForm> for NewPbTransfer<'a> {
    type Error = AppError;

    fn try_from(form: &'a PbTransferForm) -> Result<Self, AppError> {
        let destination_normal_account_id = form
            .destination_normal_account_id
            .trim()
            .parse::<Uuid>()
            .map_err(|_| {
                AppError::Validation(
                    "destination_normal_account_id must be a normal account id".to_string(),
                )
            })?;
        let pool = form
            .pool
            .parse::<PoolType>()
            .map_err(|_| AppError::Validation("pool must be self or others".to_string()))?;
        let timeout_seconds = typed_timeout_seconds(form.timeout_seconds.as_deref())?;
        Ok(Self {
            destination_normal_account_id,
            pool,
            amount: form.amount,
            category: filled(form.category.as_deref()),
            settlement: Settlement::try_new(form.mode.is_pending(), timeout_seconds)?,
            description: filled(form.description.as_deref()),
            gateway_ref: filled(form.gateway_ref.as_deref()),
            idempotency_key: form_key::submitted(form.idempotency_key.as_deref()),
        })
    }
}

/// What the operator entered, as the fields show it again on a refused form.
impl From<&PbTransferForm> for PbTransferFormValues {
    fn from(form: &PbTransferForm) -> Self {
        let text = |value: &Option<String>| value.clone().unwrap_or_default();
        Self {
            destination: form.destination_normal_account_id.trim().to_string(),
            pool: form.pool.parse().ok(),
            amount: form.amount.to_string(),
            category: text(&form.category),
            mode: form.mode,
            timeout_seconds: text(&form.timeout_seconds),
            gateway_ref: text(&form.gateway_ref),
            description: text(&form.description),
        }
    }
}

/// What the form's fields show: empty on a new form, which transfers from
/// the self pool at once; what was entered on a refused one, so a second
/// submit doesn't lose the pool, the hold or its timeout.
#[derive(Debug, Default)]
struct PbTransferFormValues {
    destination: String,
    /// The pool selected; the self pool when none is.
    pool: Option<PoolType>,
    amount: String,
    category: String,
    mode: Mode,
    /// As typed: a refused form shows a timeout that isn't a number too.
    timeout_seconds: String,
    gateway_ref: String,
    description: String,
}

/// The holder's normal accounts the form suggests; none when they can't be
/// read (the operator can still type any account's id).
async fn suggestions(
    state: &AppState,
    account_id: Uuid,
    holder_id: &str,
) -> Vec<NormalAccountOption> {
    match state
        .normal_account_repo
        .list_accounts_page(Some(holder_id), 0, SUGGESTED_ACCOUNTS)
        .await
    {
        Ok(accounts) => accounts
            .into_iter()
            .map(|a| NormalAccountOption {
                id: a.id.to_string(),
                label: a.label.unwrap_or_default(),
            })
            .collect(),
        Err(e) => {
            tracing::warn!(account_id = %account_id, error = %e, "Failed to list the holder's normal accounts");
            Vec::new()
        }
    }
}

/// The form for `account_id`, showing `values`: a new form's or what was
/// entered, with a fresh key either way.
async fn build_form(
    state: &AppState,
    account_id: Uuid,
    error: Option<String>,
    values: PbTransferFormValues,
) -> Result<PbTransferTemplate, Response> {
    let account = state
        .pb_account_repo
        .get_account(account_id)
        .await
        .map_err(|_| (StatusCode::NOT_FOUND, "Account not found").into_response())?;
    let balance = state
        .ledger_repo
        .get_balance(account.tb_self_account_id, account.tb_others_account_id)
        .await
        .map_err(|e| {
            tracing::error!(account_id = %account_id, error = %e, "Failed to read the pools for the transfer form");
            (StatusCode::INTERNAL_SERVER_ERROR, "Ledger error").into_response()
        })?;
    Ok(PbTransferTemplate {
        prefix: state.path_prefix.clone(),
        account_id: account_id.to_string(),
        suggestions: suggestions(state, account_id, &account.holder_id).await,
        holder_id: account.holder_id,
        available_self: format_paisa(balance.self_pool.available()),
        available_others: format_paisa(balance.others_pool.available()),
        idempotency_key: form_key::fresh(),
        error,
        values,
    })
}

async fn render_form(
    state: &AppState,
    account_id: Uuid,
    error: Option<String>,
    values: PbTransferFormValues,
) -> Response {
    match build_form(state, account_id, error, values).await {
        Ok(tmpl) => render(tmpl),
        Err(resp) => resp,
    }
}

pub async fn pb_transfer_form(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
) -> Response {
    render_form(&state, account_id, None, PbTransferFormValues::default()).await
}

/// Makes the transfer and opens its page, where a hold is posted or
/// voided; a refused one shows the form again with the reason and what was
/// entered.
pub async fn process_pb_transfer(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
    Form(form): Form<PbTransferForm>,
) -> Response {
    let result = match NewPbTransfer::try_from(&form) {
        Ok(request) => {
            state
                .pb_transfer_service
                .transfer_to_normal(account_id, request)
                .await
        }
        Err(e) => Err(e),
    };
    match result {
        Ok(transfer) => Redirect::to(&prefixed(
            &state,
            &format!("/admin/transfers/{}", transfer.transfer_id),
        ))
        .into_response(),
        Err(e) => {
            tracing::warn!(account_id = %account_id, error = %e, "Transfer to a normal account refused");
            let values = PbTransferFormValues::from(&form);
            render_form(&state, account_id, Some(e.to_string()), values).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The form as the browser sends it with the required fields filled.
    fn form() -> PbTransferForm {
        PbTransferForm {
            destination_normal_account_id: " 00000000-0000-0000-0000-000000000005 ".into(),
            pool: "self".into(),
            amount: 2500,
            category: Some(String::new()),
            mode: Mode::Settle,
            timeout_seconds: Some(String::new()),
            gateway_ref: Some(String::new()),
            description: Some(String::new()),
            idempotency_key: Some("key-1".into()),
        }
    }

    #[test]
    fn a_form_with_the_required_fields_transfers_at_once() {
        let f = form();
        let t = NewPbTransfer::try_from(&f).unwrap();
        assert_eq!(t.destination_normal_account_id, Uuid::from_u128(5));
        assert_eq!(t.pool, PoolType::SelfContribution);
        assert_eq!((t.amount, t.settlement), (2500, Settlement::Immediate));
        assert_eq!(
            (t.category, t.description, t.gateway_ref),
            (None, None, None)
        );
        assert_eq!(t.idempotency_key, Some("key-1"));
    }

    #[test]
    fn hold_as_pending_with_a_timeout_and_a_category() {
        let f = PbTransferForm {
            pool: "others".into(),
            mode: Mode::Pending,
            timeout_seconds: Some(" 120 ".into()),
            category: Some("reimbursement".into()),
            ..form()
        };
        let t = NewPbTransfer::try_from(&f).unwrap();
        assert_eq!(t.pool, PoolType::OthersContribution);
        assert_eq!(
            t.settlement,
            Settlement::Pending {
                timeout_seconds: Some(120)
            }
        );
        assert_eq!(t.category, Some("reimbursement"));
    }

    #[test]
    fn a_destination_that_is_not_an_id_is_refused_and_named() {
        let f = PbTransferForm {
            destination_normal_account_id: "holder-1".into(),
            ..form()
        };
        assert!(matches!(
            NewPbTransfer::try_from(&f),
            Err(AppError::Validation(message)) if message.contains("destination_normal_account_id")
        ));
    }

    #[test]
    fn an_unknown_pool_or_a_timeout_that_is_not_a_number_is_refused() {
        let pool = PbTransferForm {
            pool: "both".into(),
            ..form()
        };
        assert!(matches!(
            NewPbTransfer::try_from(&pool),
            Err(AppError::Validation(message)) if message.contains("pool")
        ));
        let timeout = PbTransferForm {
            mode: Mode::Pending,
            timeout_seconds: Some("soon".into()),
            ..form()
        };
        assert!(matches!(
            NewPbTransfer::try_from(&timeout),
            Err(AppError::Validation(message)) if message.contains("timeout_seconds")
        ));
    }

    /// The form page with `values`, for the render tests.
    fn page(values: PbTransferFormValues, error: Option<String>) -> String {
        PbTransferTemplate {
            prefix: String::new(),
            account_id: "acc".into(),
            holder_id: "holder-1".into(),
            available_self: "10.00".into(),
            available_others: "50.00".into(),
            suggestions: vec![NormalAccountOption {
                id: "n-1".into(),
                label: "household".into(),
            }],
            idempotency_key: "key-2".into(),
            error,
            values,
        }
        .render()
        .unwrap()
    }

    #[test]
    fn a_new_form_carries_its_key_and_transfers_from_the_self_pool_at_once() {
        let html = page(PbTransferFormValues::default(), None);
        assert!(
            html.contains(r#"name="idempotency_key" value="key-2""#),
            "{html}"
        );
        assert!(html.contains(r#"value="self" checked"#), "{html}");
        assert!(html.contains(r#"value="settle" checked"#), "{html}");
        assert!(
            html.contains(r#"<option value="n-1">household</option>"#),
            "{html}"
        );
        assert!(!html.contains(r#"id="form-error""#), "{html}");
    }

    #[test]
    fn a_refused_form_shows_the_error_and_what_was_entered() {
        let f = PbTransferForm {
            pool: "others".into(),
            mode: Mode::Pending,
            timeout_seconds: Some("90".into()),
            category: Some("house \"hold\"".into()),
            ..form()
        };
        let html = page(
            PbTransferFormValues::from(&f),
            Some("Insufficient funds".into()),
        );
        for needle in [
            r#"id="form-error""#,
            r#"value="00000000-0000-0000-0000-000000000005""#,
            r#"value="2500""#,
            r#"value="house &#34;hold&#34;""#,
            r#"value="others" checked"#,
            r#"value="pending" checked"#,
            r#"value="90""#,
        ] {
            assert!(html.contains(needle), "{needle}: {html}");
        }
        assert!(!html.contains(r#"value="self" checked"#), "{html}");
    }
}
