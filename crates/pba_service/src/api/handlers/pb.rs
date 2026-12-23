use axum::extract::{Path, State};
use axum::Json;
use uuid::Uuid;

use crate::api::dto::{
    AccountResponse, BalanceResponse, CreateAccountRequest, DepositRefundResponse, DepositRequest,
    DepositResponse, ListPurposeTypesResponse, ListTransactionsQuery, ListTransactionsResponse,
    PaymentRequest, PaymentResponse, PurposeTypeResponse, RefundDepositRequest,
    RefundPaymentRequest, RefundResponse, UpdateStatusRequest, VoidDepositRequest,
    WithdrawalRequest, WithdrawalResponse,
};
use crate::domain::account::AccountStatus;
use crate::domain::banking::{AccountNumber, Ifsc};
use crate::domain::transaction::Settlement;
use crate::error::AppError;
use crate::service::deposit_refund_service::RefundRequest;
use crate::service::withdrawal_common::NewWithdrawal;
use crate::AppState;

// ── Account ──

/// Origin bank details are mandatory unless the optional-origin feature is on.
/// Returns `true` when the request must be rejected for missing origin details.
fn origin_details_missing_but_required(
    optional_origin_enabled: bool,
    origin_ifsc: Option<&Ifsc>,
    origin_account_number: Option<&AccountNumber>,
) -> bool {
    !optional_origin_enabled && (origin_ifsc.is_none() || origin_account_number.is_none())
}

pub async fn create_account(
    State(state): State<AppState>,
    Json(req): Json<CreateAccountRequest>,
) -> Result<(axum::http::StatusCode, Json<AccountResponse>), AppError> {
    let origin_ifsc = req.origin_ifsc.as_deref().map(Ifsc::parse).transpose()?;
    let origin_account_number = req
        .origin_account_number
        .as_deref()
        .map(AccountNumber::parse)
        .transpose()?;

    // Unless the feature flag is on, origin bank details remain mandatory.
    if origin_details_missing_but_required(
        state.optional_origin_enabled,
        origin_ifsc.as_ref(),
        origin_account_number.as_ref(),
    ) {
        return Err(AppError::Validation(
            "origin_ifsc and origin_account_number are required".to_string(),
        ));
    }

    let account = state
        .pb_account_service
        .create_account(
            &req.holder_id,
            &req.purpose_code,
            origin_ifsc.as_ref(),
            origin_account_number.as_ref(),
        )
        .await?;

    Ok((axum::http::StatusCode::CREATED, Json(account.into())))
}

pub async fn get_account(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
) -> Result<Json<AccountResponse>, AppError> {
    let account = state.pb_account_service.get_account(account_id).await?;
    Ok(Json(account.into()))
}

pub async fn update_account_status(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
    Json(req): Json<UpdateStatusRequest>,
) -> Result<Json<AccountResponse>, AppError> {
    let status = AccountStatus::from_str(&req.status)
        .ok_or_else(|| AppError::Validation(format!("invalid status: {}", req.status)))?;
    let account = state
        .pb_account_service
        .update_status(account_id, status)
        .await?;
    Ok(Json(account.into()))
}

// ── Balance ──

pub async fn get_balance(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
) -> Result<Json<BalanceResponse>, AppError> {
    let account = state.pb_account_service.get_account(account_id).await?;
    let balance = state
        .ledger_repo
        .get_balance(account.tb_self_account_id, account.tb_others_account_id)
        .await?;

    Ok(Json(BalanceResponse {
        account_id,
        self_contribution: balance.self_pool.posted,
        others_contribution: balance.others_pool.posted,
        total: balance.total(),
        pending_self: balance.self_pool.pending,
        pending_others: balance.others_pool.pending,
        pending_debits_self: balance.self_pool.pending_debits,
        pending_debits_others: balance.others_pool.pending_debits,
        available_self: balance.self_pool.available(),
        available_others: balance.others_pool.available(),
        available_total: balance.available_total(),
    }))
}

// ── Deposit ──

pub async fn deposit(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
    Json(req): Json<DepositRequest>,
) -> Result<(axum::http::StatusCode, Json<DepositResponse>), AppError> {
    let result = state
        .pb_deposit_service
        .deposit(
            account_id,
            &req.source_ifsc,
            &req.source_account_number,
            req.funding_type.as_deref(),
            req.amount,
            req.pending,
            req.gateway_ref.as_deref(),
            req.timeout_seconds,
            req.idempotency_key.as_deref(),
        )
        .await?;

    Ok((
        axum::http::StatusCode::CREATED,
        Json(DepositResponse {
            deposit_id: result.id,
            account_id: result.account_id,
            amount: result.amount,
            pool: result.pool,
            funding_type: result.funding_type.unwrap_or_default(),
            status: result.status.as_str().to_string(),
            gateway_ref: result.gateway_ref,
            timeout_seconds: result.timeout_seconds,
        }),
    ))
}

pub async fn post_deposit(
    State(state): State<AppState>,
    Path((account_id, deposit_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<DepositResponse>, AppError> {
    let result = state
        .pb_deposit_service
        .post_deposit(account_id, deposit_id)
        .await?;

    Ok(Json(DepositResponse {
        deposit_id: result.id,
        account_id: result.account_id,
        amount: result.amount,
        pool: result.pool,
        funding_type: result.funding_type.unwrap_or_default(),
        status: result.status.as_str().to_string(),
        gateway_ref: result.gateway_ref,
        timeout_seconds: result.timeout_seconds,
    }))
}

pub async fn void_deposit(
    State(state): State<AppState>,
    Path((account_id, deposit_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<VoidDepositRequest>,
) -> Result<Json<DepositResponse>, AppError> {
    let result = state
        .pb_deposit_service
        .void_deposit(account_id, deposit_id, req.reason.as_deref())
        .await?;

    Ok(Json(DepositResponse {
        deposit_id: result.id,
        account_id: result.account_id,
        amount: result.amount,
        pool: result.pool,
        funding_type: result.funding_type.unwrap_or_default(),
        status: result.status.as_str().to_string(),
        gateway_ref: result.gateway_ref,
        timeout_seconds: result.timeout_seconds,
    }))
}

// ── Deposit refund ──

pub async fn refund_deposit(
    State(state): State<AppState>,
    Path((account_id, deposit_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<RefundDepositRequest>,
) -> Result<(axum::http::StatusCode, Json<DepositRefundResponse>), AppError> {
    let result = state
        .deposit_refund_service
        .refund_deposit(RefundRequest {
            account_id,
            deposit_id,
            amount: req.amount,
            settlement: Settlement::try_new(req.pending, req.timeout_seconds)?,
            description: req.description.as_deref(),
            gateway_ref: req.gateway_ref.as_deref(),
            idempotency_key: req.idempotency_key.as_deref(),
        })
        .await?;
    Ok((axum::http::StatusCode::CREATED, Json(result.into())))
}

pub async fn post_deposit_refund(
    State(state): State<AppState>,
    Path((account_id, refund_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<DepositRefundResponse>, AppError> {
    let result = state
        .deposit_refund_service
        .post_refund(account_id, refund_id)
        .await?;
    Ok(Json(result.into()))
}

pub async fn void_deposit_refund(
    State(state): State<AppState>,
    Path((account_id, refund_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<DepositRefundResponse>, AppError> {
    let result = state
        .deposit_refund_service
        .void_refund(account_id, refund_id)
        .await?;
    Ok(Json(result.into()))
}

// ── Payment ──

pub async fn make_payment(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
    Json(req): Json<PaymentRequest>,
) -> Result<(axum::http::StatusCode, Json<PaymentResponse>), AppError> {
    let result = state
        .pb_payment_service
        .make_payment(
            account_id,
            req.amount,
            &req.merchant_mcc,
            &req.merchant_id,
            &req.description,
            req.idempotency_key.as_deref(),
            req.gateway_ref.as_deref(),
        )
        .await?;

    Ok((
        axum::http::StatusCode::CREATED,
        Json(PaymentResponse {
            payment_id: result.payment_id,
            account_id: result.account_id,
            amount: result.amount,
            from_others: result.from_others,
            from_self: result.from_self,
            merchant_id: result.merchant_id,
            merchant_mcc: result.merchant_mcc,
            gateway_ref: result.gateway_ref,
        }),
    ))
}

pub async fn refund_payment(
    State(state): State<AppState>,
    Path((account_id, payment_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<RefundPaymentRequest>,
) -> Result<(axum::http::StatusCode, Json<RefundResponse>), AppError> {
    let result = state
        .pb_payment_service
        .refund_payment(
            account_id,
            payment_id,
            req.amount,
            req.pending,
            req.timeout_seconds,
            req.description.as_deref(),
            req.gateway_ref.as_deref(),
            req.idempotency_key.as_deref(),
        )
        .await?;

    Ok((axum::http::StatusCode::CREATED, Json(result.into())))
}

pub async fn post_refund(
    State(state): State<AppState>,
    Path((account_id, refund_id)): Path<(Uuid, Uuid)>,
) -> Result<(axum::http::StatusCode, Json<RefundResponse>), AppError> {
    let result = state
        .pb_payment_service
        .post_refund(account_id, refund_id)
        .await?;
    Ok((axum::http::StatusCode::OK, Json(result.into())))
}

pub async fn void_refund(
    State(state): State<AppState>,
    Path((account_id, refund_id)): Path<(Uuid, Uuid)>,
) -> Result<(axum::http::StatusCode, Json<RefundResponse>), AppError> {
    let result = state
        .pb_payment_service
        .void_refund(account_id, refund_id)
        .await?;
    Ok((axum::http::StatusCode::OK, Json(result.into())))
}

// ── Withdrawal ──

pub async fn withdraw(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
    Json(req): Json<WithdrawalRequest>,
) -> Result<(axum::http::StatusCode, Json<WithdrawalResponse>), AppError> {
    let result = state
        .pb_withdrawal_service
        .withdraw(account_id, NewWithdrawal::try_from(&req)?)
        .await?;
    Ok((axum::http::StatusCode::CREATED, Json(result.into())))
}

pub async fn post_withdrawal(
    State(state): State<AppState>,
    Path((account_id, withdrawal_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<WithdrawalResponse>, AppError> {
    let result = state
        .pb_withdrawal_service
        .post_withdrawal(account_id, withdrawal_id)
        .await?;
    Ok(Json(result.into()))
}

pub async fn void_withdrawal(
    State(state): State<AppState>,
    Path((account_id, withdrawal_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<WithdrawalResponse>, AppError> {
    let result = state
        .pb_withdrawal_service
        .void_withdrawal(account_id, withdrawal_id)
        .await?;
    Ok(Json(result.into()))
}

// ── Transactions ──

pub async fn list_transactions(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
    axum::extract::Query(query): axum::extract::Query<ListTransactionsQuery>,
) -> Result<Json<ListTransactionsResponse>, AppError> {
    // Verify account exists
    let _ = state.pb_account_service.get_account(account_id).await?;

    let offset = query.offset.unwrap_or(0).max(0);
    let limit = query.limit.unwrap_or(20).clamp(1, 100);

    let transactions = state
        .transaction_repo
        .list_by_account(
            crate::domain::account_kind::AccountKind::Pb,
            account_id,
            offset,
            limit,
            query.from_date,
            query.to_date,
        )
        .await?;
    let total = state
        .transaction_repo
        .count_by_account(account_id, query.from_date, query.to_date)
        .await?;

    Ok(Json(ListTransactionsResponse {
        transactions: transactions.into_iter().map(|t| t.into()).collect(),
        total,
        offset,
        limit,
    }))
}

// ── Purpose Types ──

pub async fn list_purpose_types(
    State(state): State<AppState>,
) -> Result<Json<ListPurposeTypesResponse>, AppError> {
    let types = state.pb_account_repo.list_purpose_types().await?;
    Ok(Json(ListPurposeTypesResponse {
        purpose_types: types.into_iter().map(|t| t.into()).collect(),
    }))
}

pub async fn get_purpose_type(
    State(state): State<AppState>,
    Path(purpose_code): Path<String>,
) -> Result<Json<PurposeTypeResponse>, AppError> {
    let purpose = state
        .pb_account_repo
        .get_purpose_type(&purpose_code)
        .await?;
    Ok(Json(purpose.into()))
}

// ── API Docs ──

// ── Health ──

pub async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({"status": "ok"}))
}

const OPENAPI_SPEC: &str = include_str!("../openapi.json");

pub async fn openapi_json() -> (
    axum::http::StatusCode,
    [(&'static str, &'static str); 1],
    &'static str,
) {
    (
        axum::http::StatusCode::OK,
        [("content-type", "application/json")],
        OPENAPI_SPEC,
    )
}

pub async fn swagger_ui() -> axum::response::Html<&'static str> {
    axum::response::Html(
        r##"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="utf-8">
    <meta name="viewport" content="width=device-width, initial-scale=1">
    <title>PBA Service — API Docs</title>
    <link rel="stylesheet" href="https://unpkg.com/swagger-ui-dist@5/swagger-ui.css">
</head>
<body>
    <div id="swagger-ui"></div>
    <script src="https://unpkg.com/swagger-ui-dist@5/swagger-ui-bundle.js"></script>
    <script>
        SwaggerUIBundle({
            url: "./docs/openapi.json",
            dom_id: "#swagger-ui",
            deepLinking: true,
            presets: [SwaggerUIBundle.presets.apis],
            layout: "BaseLayout"
        });
    </script>
</body>
</html>"##,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ifsc() -> Ifsc {
        Ifsc::parse("HDFC0001234").unwrap()
    }
    fn account_number() -> AccountNumber {
        AccountNumber::parse("1234567890").unwrap()
    }

    #[test]
    fn flag_off_requires_both_origin_fields() {
        let i = ifsc();
        let a = account_number();
        // Both present: allowed.
        assert!(!origin_details_missing_but_required(
            false,
            Some(&i),
            Some(&a)
        ));
        // Any missing: rejected.
        assert!(origin_details_missing_but_required(false, None, Some(&a)));
        assert!(origin_details_missing_but_required(false, Some(&i), None));
        assert!(origin_details_missing_but_required(false, None, None));
    }

    #[test]
    fn flag_on_allows_missing_origin() {
        let i = ifsc();
        let a = account_number();
        assert!(!origin_details_missing_but_required(true, None, None));
        assert!(!origin_details_missing_but_required(true, Some(&i), None));
        assert!(!origin_details_missing_but_required(
            true,
            Some(&i),
            Some(&a)
        ));
    }
}
