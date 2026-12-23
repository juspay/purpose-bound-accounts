use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use uuid::Uuid;

use crate::api::dto::*;
use crate::domain::account::AccountStatus;
use crate::domain::account_kind::AccountKind;
use crate::domain::normal_account::NewNormalAccount;
use crate::error::AppError;
use crate::service::withdrawal_common::NewWithdrawal;
use crate::AppState;

pub async fn create_normal_account(
    State(state): State<AppState>,
    Json(req): Json<CreateNormalAccountRequest>,
) -> Result<(StatusCode, Json<NormalAccountResponse>), AppError> {
    let account = state
        .normal_account_service
        .create_account(&NewNormalAccount::try_from(&req)?)
        .await?;

    Ok((StatusCode::CREATED, Json(account.into())))
}

pub async fn get_normal_account(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<NormalAccountResponse>, AppError> {
    let account = state.normal_account_service.get_account(id).await?;
    Ok(Json(account.into()))
}

/// One page of normal accounts, newest first, with how many match in all;
/// only the holder's when `holder_id` is given.
pub async fn list_normal_accounts(
    State(state): State<AppState>,
    Query(q): Query<ListNormalAccountsQuery>,
) -> Result<Json<ListNormalAccountsResponse>, AppError> {
    let (offset, limit) = q.page()?;
    let accounts = state
        .normal_account_repo
        .list_accounts_page(q.holder(), offset, limit)
        .await?;
    let total = state.normal_account_repo.count_accounts(q.holder()).await?;
    Ok(Json(ListNormalAccountsResponse {
        accounts: accounts.into_iter().map(Into::into).collect(),
        total,
        offset,
        limit,
    }))
}

pub async fn update_normal_account_status(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateStatusRequest>,
) -> Result<Json<NormalAccountResponse>, AppError> {
    let status = AccountStatus::from_str(&req.status)
        .ok_or_else(|| AppError::Validation(format!("invalid status: {}", req.status)))?;
    let account = state
        .normal_account_service
        .update_status(id, status)
        .await?;
    Ok(Json(account.into()))
}

pub async fn get_normal_account_balance(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<NormalAccountBalanceResponse>, AppError> {
    let account = state.normal_account_service.get_account(id).await?;
    let balance = state
        .ledger_repo
        .get_single_balance(account.tb_account_id)
        .await?;
    Ok(Json(NormalAccountBalanceResponse {
        account_id: id,
        balance: balance.posted,
        pending: balance.pending,
        pending_debits: balance.pending_debits,
        available: balance.available(),
    }))
}

pub async fn deposit_to_normal_account(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(req): Json<DepositToNormalAccountRequest>,
) -> Result<(StatusCode, Json<NormalDepositResponse>), AppError> {
    if req.amount == 0 {
        return Err(AppError::Validation("amount must be positive".into()));
    }
    if !req.pending && req.timeout_seconds.is_some() {
        return Err(AppError::Validation(
            "timeout_seconds is only valid when pending=true".into(),
        ));
    }
    let record = state
        .normal_deposit_service
        .deposit(
            id,
            req.amount,
            req.pending,
            req.gateway_ref.as_deref(),
            req.timeout_seconds,
            req.idempotency_key.as_deref(),
        )
        .await?;

    Ok((
        StatusCode::CREATED,
        Json(NormalDepositResponse {
            deposit_id: record.id,
            account_id: id,
            amount: record.amount,
            status: record.status.as_str().to_string(),
            gateway_ref: record.gateway_ref,
            timeout_seconds: record.timeout_seconds,
        }),
    ))
}

pub async fn post_normal_account_deposit(
    State(state): State<AppState>,
    Path((id, deposit_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<NormalDepositResponse>, AppError> {
    let record = state
        .normal_deposit_service
        .post_deposit(id, deposit_id)
        .await?;
    Ok(Json(NormalDepositResponse {
        deposit_id: record.id,
        account_id: id,
        amount: record.amount,
        status: record.status.as_str().to_string(),
        gateway_ref: record.gateway_ref,
        timeout_seconds: record.timeout_seconds,
    }))
}

pub async fn void_normal_account_deposit(
    State(state): State<AppState>,
    Path((id, deposit_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<NormalDepositResponse>, AppError> {
    let record = state
        .normal_deposit_service
        .void_deposit(id, deposit_id)
        .await?;
    Ok(Json(NormalDepositResponse {
        deposit_id: record.id,
        account_id: id,
        amount: record.amount,
        status: record.status.as_str().to_string(),
        gateway_ref: record.gateway_ref,
        timeout_seconds: record.timeout_seconds,
    }))
}

pub async fn withdraw_from_normal_account(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(req): Json<WithdrawalRequest>,
) -> Result<(StatusCode, Json<WithdrawalResponse>), AppError> {
    let result = state
        .normal_withdrawal_service
        .withdraw(id, NewWithdrawal::try_from(&req)?)
        .await?;
    Ok((StatusCode::CREATED, Json(result.into())))
}

pub async fn post_normal_account_withdrawal(
    State(state): State<AppState>,
    Path((id, withdrawal_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<WithdrawalResponse>, AppError> {
    let result = state
        .normal_withdrawal_service
        .post_withdrawal(id, withdrawal_id)
        .await?;
    Ok(Json(result.into()))
}

pub async fn void_normal_account_withdrawal(
    State(state): State<AppState>,
    Path((id, withdrawal_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<WithdrawalResponse>, AppError> {
    let result = state
        .normal_withdrawal_service
        .void_withdrawal(id, withdrawal_id)
        .await?;
    Ok(Json(result.into()))
}

pub async fn list_normal_account_transactions(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    axum::extract::Query(q): axum::extract::Query<ListTransactionsQuery>,
) -> Result<Json<ListTransactionsResponse>, AppError> {
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(50);
    let txns = state
        .transaction_repo
        .list_by_account(
            AccountKind::Normal,
            id,
            offset,
            limit,
            q.from_date,
            q.to_date,
        )
        .await?;
    let total = state
        .transaction_repo
        .count_by_account(id, q.from_date, q.to_date)
        .await?;
    Ok(Json(ListTransactionsResponse {
        transactions: txns.into_iter().map(Into::into).collect(),
        total,
        offset,
        limit,
    }))
}
