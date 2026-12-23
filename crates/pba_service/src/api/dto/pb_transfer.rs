//! Transfers from a PB account to a normal account: the request and the
//! response.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::pool::PoolType;
use crate::domain::transaction::Settlement;
use crate::error::AppError;
use crate::input::{check_idempotency_key, filled};
use crate::service::pb_transfer::{NewPbTransfer, PbTransferResult};

#[derive(Debug, Deserialize)]
pub struct PbTransferRequest {
    pub destination_normal_account_id: Uuid,
    pub pool: String,
    pub amount: u64,
    pub category: Option<String>,
    #[serde(default)]
    pub pending: bool,
    /// Wider than a timeout can be, so an out-of-range value reaches the
    /// range check (`Settlement::try_new`, 400) instead of failing to parse.
    pub timeout_seconds: Option<i64>,
    pub description: Option<String>,
    pub gateway_ref: Option<String>,
    pub idempotency_key: Option<String>,
}

/// The transfer a request asks for. An unknown pool, an idempotency key
/// that is empty or over 255 characters (as for normal-account creates), or
/// a timeout without `pending` or out of range, is a `ValidationError`;
/// blank free text counts as not given. The service checks the rest.
impl<'a> TryFrom<&'a PbTransferRequest> for NewPbTransfer<'a> {
    type Error = AppError;

    fn try_from(req: &'a PbTransferRequest) -> Result<Self, AppError> {
        let pool = req.pool.parse::<PoolType>().map_err(|_| {
            AppError::Validation(format!(
                "pool must be \"self\" or \"others\", got {:?}",
                req.pool
            ))
        })?;
        let idempotency_key = req.idempotency_key.as_deref();
        check_idempotency_key(idempotency_key).map_err(AppError::Validation)?;
        Ok(Self {
            destination_normal_account_id: req.destination_normal_account_id,
            pool,
            amount: req.amount,
            category: filled(req.category.as_deref()),
            settlement: Settlement::try_new(req.pending, req.timeout_seconds)?,
            description: filled(req.description.as_deref()),
            gateway_ref: filled(req.gateway_ref.as_deref()),
            idempotency_key,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct PbTransferResponse {
    pub transfer_id: Uuid,
    pub source_account_id: Uuid,
    pub destination_account_id: Uuid,
    pub pool: String,
    pub amount: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub status: String,
    pub correlation_id: Uuid,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl From<PbTransferResult> for PbTransferResponse {
    fn from(r: PbTransferResult) -> Self {
        Self {
            transfer_id: r.transfer_id,
            source_account_id: r.source_account_id,
            destination_account_id: r.destination_account_id,
            pool: r.pool.as_str().to_string(),
            amount: r.amount,
            category: r.category,
            status: r.status.as_str().to_string(),
            correlation_id: r.correlation_id,
            created_at: r.created_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transfer_request_names_its_pool_and_drops_blank_text() {
        let req: PbTransferRequest = serde_json::from_str(
            r#"{"destination_normal_account_id": "00000000-0000-0000-0000-000000000005",
                "pool": "others", "amount": 100, "category": " "}"#,
        )
        .unwrap();
        let t = NewPbTransfer::try_from(&req).unwrap();
        assert_eq!(t.pool, PoolType::OthersContribution);
        assert_eq!(
            (t.amount, t.settlement, t.category, t.idempotency_key),
            (100, Settlement::Immediate, None, None)
        );
    }

    #[test]
    fn a_transfer_from_an_unknown_pool_is_a_validation_error() {
        let req: PbTransferRequest = serde_json::from_str(
            r#"{"destination_normal_account_id": "00000000-0000-0000-0000-000000000005",
                "pool": "both", "amount": 100}"#,
        )
        .unwrap();
        assert!(matches!(
            NewPbTransfer::try_from(&req),
            Err(AppError::Validation(message)) if message.contains("pool")
        ));
    }

    /// A request to the self pool with `key`, as JSON.
    fn keyed(key: &str) -> PbTransferRequest {
        serde_json::from_value(serde_json::json!({
            "destination_normal_account_id": "00000000-0000-0000-0000-000000000005",
            "pool": "self", "amount": 100, "idempotency_key": key
        }))
        .unwrap()
    }

    #[test]
    fn an_empty_or_over_long_idempotency_key_is_a_validation_error() {
        for key in [String::new(), "k".repeat(256)] {
            assert!(
                matches!(
                    NewPbTransfer::try_from(&keyed(&key)),
                    Err(AppError::Validation(message)) if message.contains("idempotency_key")
                ),
                "{} characters",
                key.len()
            );
        }
    }

    #[test]
    fn an_idempotency_key_of_1_to_255_characters_is_passed_on() {
        for key in ["k".to_string(), "k".repeat(255)] {
            let req = keyed(&key);
            let t = NewPbTransfer::try_from(&req).unwrap();
            assert_eq!(t.idempotency_key, Some(key.as_str()));
        }
    }

    #[test]
    fn a_timeout_out_of_range_still_parses_so_the_range_check_answers() {
        let req: PbTransferRequest = serde_json::from_str(
            r#"{"destination_normal_account_id": "00000000-0000-0000-0000-000000000005",
                "pool": "self", "amount": 100, "pending": true, "timeout_seconds": 3000000000}"#,
        )
        .unwrap();
        assert!(matches!(
            NewPbTransfer::try_from(&req),
            Err(AppError::Validation(message)) if message.contains("timeout_seconds")
        ));
    }

    #[test]
    fn a_hold_takes_its_timeout() {
        let req: PbTransferRequest = serde_json::from_str(
            r#"{"destination_normal_account_id": "00000000-0000-0000-0000-000000000005",
                "pool": "self", "amount": 100, "pending": true, "timeout_seconds": 60}"#,
        )
        .unwrap();
        assert_eq!(
            NewPbTransfer::try_from(&req).unwrap().settlement,
            Settlement::Pending {
                timeout_seconds: Some(60)
            }
        );
    }
}
