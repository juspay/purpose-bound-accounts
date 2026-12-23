use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use uuid::Uuid;

use crate::api::dto::{
    PbTransferRequest, PbTransferResponse, TransferResponse, TransferToPBAccountRequest,
};
use crate::domain::transaction::Settlement;
use crate::error::AppError;
use crate::service::pb_transfer::NewPbTransfer;
use crate::service::reversal::ReversalRequest;
use crate::AppState;

pub async fn initiate_transfer(
    State(state): State<AppState>,
    Path(source_id): Path<Uuid>,
    Json(req): Json<TransferToPBAccountRequest>,
) -> Result<(StatusCode, Json<TransferResponse>), AppError> {
    if req.amount == 0 {
        return Err(AppError::Validation("amount must be positive".into()));
    }
    if !req.pending && req.timeout_seconds.is_some() {
        return Err(AppError::Validation(
            "timeout_seconds is only valid when pending=true".into(),
        ));
    }
    if let Some(d) = req.description.as_deref() {
        if d.len() > 256 {
            return Err(AppError::Validation(
                "description must be \u{2264} 256 chars".into(),
            ));
        }
    }

    let result = state
        .transfer_service
        .transfer(
            source_id,
            req.destination_pb_account_id,
            req.amount,
            req.pending,
            req.gateway_ref.as_deref(),
            req.timeout_seconds,
            req.description.as_deref(),
            req.idempotency_key.as_deref(),
        )
        .await?;

    Ok((StatusCode::CREATED, Json(result.into())))
}

pub async fn post_transfer(
    State(state): State<AppState>,
    Path((source_id, transfer_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<TransferResponse>, AppError> {
    let result = state
        .transfer_service
        .post_transfer(source_id, transfer_id)
        .await?;
    Ok(Json(result.into()))
}

pub async fn void_transfer(
    State(state): State<AppState>,
    Path((source_id, transfer_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<TransferResponse>, AppError> {
    let result = state
        .transfer_service
        .void_transfer(source_id, transfer_id)
        .await?;
    Ok(Json(result.into()))
}

pub async fn reverse_transfer(
    State(state): State<AppState>,
    Path((source_id, transfer_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<crate::api::dto::ReverseTransferRequest>,
) -> Result<(StatusCode, Json<crate::api::dto::ReversalResponse>), AppError> {
    if let Some(d) = req.description.as_deref() {
        if d.len() > 256 {
            return Err(AppError::Validation(
                "description must be ≤ 256 chars".into(),
            ));
        }
    }
    let result = state
        .transfer_service
        .reverse_transfer(ReversalRequest {
            source_normal_id: source_id,
            original_transfer_id: transfer_id,
            amount: req.amount,
            settlement: Settlement::new(req.pending, req.timeout_seconds),
            gateway_ref: req.gateway_ref.as_deref(),
            description: req.description.as_deref(),
            idempotency_key: req.idempotency_key.as_deref(),
        })
        .await?;
    Ok((StatusCode::CREATED, Json(result.into())))
}

// ── Transfer from a PB account to a normal account ──

pub async fn transfer_to_normal(
    State(state): State<AppState>,
    Path(pb_account_id): Path<Uuid>,
    Json(req): Json<PbTransferRequest>,
) -> Result<(StatusCode, Json<PbTransferResponse>), AppError> {
    let result = state
        .pb_transfer_service
        .transfer_to_normal(pb_account_id, NewPbTransfer::try_from(&req)?)
        .await?;
    Ok((StatusCode::CREATED, Json(result.into())))
}

pub async fn post_pb_transfer(
    State(state): State<AppState>,
    Path((pb_account_id, transfer_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<PbTransferResponse>, AppError> {
    let result = state
        .pb_transfer_service
        .post_transfer(pb_account_id, transfer_id)
        .await?;
    Ok(Json(result.into()))
}

pub async fn void_pb_transfer(
    State(state): State<AppState>,
    Path((pb_account_id, transfer_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<PbTransferResponse>, AppError> {
    let result = state
        .pb_transfer_service
        .void_transfer(pb_account_id, transfer_id)
        .await?;
    Ok(Json(result.into()))
}
