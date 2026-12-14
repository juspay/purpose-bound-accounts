use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use crate::domain::account::AccountStatus;

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: String,
    message: String,
}

#[derive(Debug)]
pub enum AppError {
    PbAccountNotFound(String),
    PbAccountNotActive(String),
    NormalAccountNotFound(String),
    NormalAccountNotActive(String),
    PurposeTypeNotFound(String),
    InsufficientFunds {
        requested: u64,
        available: u64,
    },
    InvalidMcc {
        mcc: String,
        purpose_code: String,
    },
    TransactionNotFound(String),
    TransactionNotPending(String),
    FundingTypeRequired,
    TrustDepositRequiresTransfer,
    /// The transfer cannot be reversed in its current state.
    /// `reason` is one of: "not_posted", "is_itself_a_reversal", "wrong_type".
    TransferNotReversible(String, String),
    /// The whole amount of the transfer is reversed: its pending and posted
    /// reversals add up to it.
    TransferFullyReversed(String),
    /// Requested reversal amount is zero or more than what is left to reverse.
    ReversalAmountInvalid {
        requested: u64,
        remaining: u64,
    },
    /// A payment cannot be refunded. `reason` is one of: not_settled,
    /// is_itself_a_refund, wrong_type, wrong_account.
    RefundNotRefundable(String, String),
    /// Refund amount is invalid (0 or exceeds remaining).
    RefundAmountInvalid {
        requested: u64,
        remaining: u64,
    },
    /// Payment has already been fully refunded (sum of refunds == original).
    PaymentFullyRefunded(String),
    /// A deposit can't be refunded. `reason` is one of: not_posted,
    /// is_itself_a_refund, wrong_type, use_transfer_reversal,
    /// unknown_funding_type.
    DepositNotRefundable(String, String),
    /// The deposit's pending and posted refunds add up to its whole amount.
    DepositFullyRefunded(String),
    /// An idempotency key was reused for a different request. The message
    /// names the key and what differs.
    IdempotencyKeyConflict(String),
    /// The account can't move from `from` to `to` (nothing leaves Closed).
    InvalidStatusTransition {
        from: AccountStatus,
        to: AccountStatus,
    },
    /// Closing refused: the account still holds `posted` across its
    /// TigerBeetle accounts.
    AccountNotEmpty {
        posted: u64,
    },
    /// Closing refused: `pending` is held in open holds (pending credits and
    /// debits) on the account.
    AccountHasPendingTransactions {
        pending: u64,
    },
    /// A status change waited too long for the account's row lock: another
    /// status change holds it. A server error the caller retries.
    StatusChangeInProgress,
    /// TigerBeetle refused a transfer because an account in it is closed there:
    /// the transfer raced the account's close.
    TbAccountClosed,
    /// Transfer rejected by TigerBeetle because debit would exceed credits (overdraft).
    /// This is retryable with a fresh balance read.
    ExceedsBalance,
    /// TigerBeetle: the pending transfer was already posted. Internal: the
    /// hold helpers fold it into a resolution; if it escapes it is a 409.
    TbPendingAlreadyPosted,
    /// TigerBeetle: the pending transfer was already voided. Internal, as above.
    TbPendingAlreadyVoided,
    /// TigerBeetle: the pending transfer timed out and its funds were released.
    /// Internal, as above.
    TbPendingExpired,
    TigerBeetleError(String),
    DatabaseError(String),
    Unauthorized(String),
    Forbidden(String),
    Validation(String),
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PbAccountNotFound(id) => write!(f, "PB account not found: {id}"),
            Self::PbAccountNotActive(id) => write!(f, "PB account not active: {id}"),
            Self::NormalAccountNotFound(id) => write!(f, "Normal account not found: {id}"),
            Self::NormalAccountNotActive(id) => write!(f, "Normal account not active: {id}"),
            Self::PurposeTypeNotFound(code) => {
                write!(f, "Purpose type not found: {code}")
            }
            Self::InsufficientFunds {
                requested,
                available,
            } => write!(
                f,
                "Insufficient funds: requested {requested}, available {available}"
            ),
            Self::InvalidMcc { mcc, purpose_code } => {
                write!(f, "MCC {mcc} not allowed for purpose {purpose_code}")
            }
            Self::TransactionNotFound(id) => write!(f, "Transaction not found: {id}"),
            Self::TransactionNotPending(id) => {
                write!(f, "Transaction is not in pending state: {id}")
            }
            Self::FundingTypeRequired => write!(f, "funding_type is required for non-origin deposits (must be 'third_party', or 'self' when self-funding is enabled)"),
            Self::TrustDepositRequiresTransfer => write!(
                f,
                "Trust-funded deposits to PB accounts have been removed. Use POST /normal-accounts/{{id}}/transfers instead."
            ),
            Self::TransferNotReversible(id, reason) => {
                write!(f, "Transfer {id} cannot be reversed: {reason}")
            }
            Self::TransferFullyReversed(id) => {
                write!(f, "Transfer {id} has been fully reversed")
            }
            Self::ReversalAmountInvalid {
                requested,
                remaining,
            } => write!(
                f,
                "Reversal amount {requested} is invalid: {remaining} is left to reverse"
            ),
            Self::RefundNotRefundable(id, reason) => {
                write!(f, "Payment {id} cannot be refunded: {reason}")
            }
            Self::RefundAmountInvalid { requested, remaining } => write!(
                f,
                "Refund amount invalid: requested {requested}, remaining refundable {remaining}"
            ),
            Self::PaymentFullyRefunded(id) => {
                write!(f, "Payment {id} has already been fully refunded")
            }
            Self::DepositNotRefundable(id, reason) => {
                write!(f, "Deposit {id} cannot be refunded: {reason}")
            }
            Self::DepositFullyRefunded(id) => {
                write!(f, "Deposit {id} has already been fully refunded")
            }
            Self::IdempotencyKeyConflict(msg) => write!(f, "{msg}"),
            Self::InvalidStatusTransition { from, to } => write!(
                f,
                "Cannot change account status from {} to {}",
                from.as_str(),
                to.as_str()
            ),
            Self::AccountNotEmpty { posted } => {
                write!(f, "Account still holds {posted}; move it out before closing")
            }
            Self::AccountHasPendingTransactions { pending } => write!(
                f,
                "Account has {pending} in open holds; post or void them before closing"
            ),
            Self::StatusChangeInProgress => write!(
                f,
                "another status change on this account is in progress; retry"
            ),
            Self::TbAccountClosed => write!(f, "Account is closed in the ledger"),
            Self::ExceedsBalance => write!(f, "Transfer exceeds available balance"),
            Self::TbPendingAlreadyPosted => write!(f, "Pending TB transfer already posted"),
            Self::TbPendingAlreadyVoided => write!(f, "Pending TB transfer already voided"),
            Self::TbPendingExpired => write!(f, "Pending TB transfer expired"),
            Self::TigerBeetleError(msg) => write!(f, "TigerBeetle error: {msg}"),
            Self::DatabaseError(msg) => write!(f, "Database error: {msg}"),
            Self::Unauthorized(msg) => write!(f, "Unauthorized: {msg}"),
            Self::Forbidden(msg) => write!(f, "Forbidden: {msg}"),
            Self::Validation(msg) => write!(f, "{msg}"),
        }
    }
}

impl AppError {
    /// Name of the Smithy error shape for this error. It is sent in the
    /// `x-amzn-errortype` header, which generated SDK clients use to return a
    /// typed error. The match has no wildcard: a new variant does not compile
    /// until it is mapped here.
    pub fn smithy_error_type(&self) -> &'static str {
        match self {
            Self::PbAccountNotFound(_) | Self::NormalAccountNotFound(_) => "AccountNotFoundError",
            Self::PbAccountNotActive(_)
            | Self::NormalAccountNotActive(_)
            | Self::TbAccountClosed => "AccountNotActiveError",
            Self::PurposeTypeNotFound(_) => "PurposeTypeNotFoundError",
            Self::InsufficientFunds { .. } | Self::ExceedsBalance => "InsufficientFundsError",
            Self::InvalidMcc { .. } => "InvalidMccError",
            Self::TransactionNotFound(_) => "TransactionNotFoundError",
            Self::TransactionNotPending(_)
            | Self::TbPendingAlreadyPosted
            | Self::TbPendingAlreadyVoided
            | Self::TbPendingExpired => "TransactionNotPendingError",
            Self::FundingTypeRequired => "FundingTypeRequiredError",
            Self::TrustDepositRequiresTransfer => "TrustDepositRequiresTransferError",
            Self::TransferNotReversible(_, _) => "TransferNotReversibleError",
            Self::TransferFullyReversed(_) => "TransferFullyReversedError",
            Self::ReversalAmountInvalid { .. } => "ReversalAmountInvalidError",
            Self::RefundNotRefundable(_, _) => "RefundNotRefundableError",
            Self::RefundAmountInvalid { .. } => "RefundAmountInvalidError",
            Self::PaymentFullyRefunded(_) => "PaymentFullyRefundedError",
            Self::DepositNotRefundable(_, _) => "DepositNotRefundableError",
            Self::DepositFullyRefunded(_) => "DepositFullyRefundedError",
            Self::IdempotencyKeyConflict(_) => "IdempotencyKeyConflictError",
            Self::InvalidStatusTransition { .. } => "InvalidStatusTransitionError",
            Self::AccountNotEmpty { .. } => "AccountNotEmptyError",
            Self::AccountHasPendingTransactions { .. } => "AccountHasPendingTransactionsError",
            Self::Validation(_) => "ValidationError",
            Self::Unauthorized(_) => "UnauthorizedError",
            Self::Forbidden(_) => "ForbiddenError",
            Self::StatusChangeInProgress | Self::TigerBeetleError(_) | Self::DatabaseError(_) => {
                "InternalServerError"
            }
        }
    }

    /// Whether this is a failure on the server's side (a 5xx): the database
    /// or TigerBeetle failed. `false` for every refusal the caller is told
    /// about with a 4xx, such as a closed account or a pool that holds too
    /// little.
    pub fn is_server_error(&self) -> bool {
        self.smithy_error_type() == "InternalServerError"
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, error_type) = match &self {
            AppError::PbAccountNotFound(_) => (StatusCode::NOT_FOUND, "PbAccountNotFound"),
            AppError::PbAccountNotActive(_) => (StatusCode::CONFLICT, "PbAccountNotActive"),
            AppError::NormalAccountNotFound(_) => (StatusCode::NOT_FOUND, "NormalAccountNotFound"),
            AppError::NormalAccountNotActive(_) => (StatusCode::CONFLICT, "NormalAccountNotActive"),
            AppError::PurposeTypeNotFound(_) => (StatusCode::NOT_FOUND, "PurposeTypeNotFound"),
            AppError::InsufficientFunds { .. } => {
                (StatusCode::UNPROCESSABLE_ENTITY, "InsufficientFunds")
            }
            AppError::InvalidMcc { .. } => (StatusCode::UNPROCESSABLE_ENTITY, "InvalidMcc"),
            AppError::TransactionNotFound(_) => (StatusCode::NOT_FOUND, "TransactionNotFound"),
            AppError::TransactionNotPending(_) => (StatusCode::CONFLICT, "TransactionNotPending"),
            AppError::FundingTypeRequired => (StatusCode::BAD_REQUEST, "FundingTypeRequired"),
            AppError::TrustDepositRequiresTransfer => {
                (StatusCode::BAD_REQUEST, "TrustDepositRequiresTransfer")
            }
            AppError::TransferNotReversible(_, _) => {
                (StatusCode::CONFLICT, "TransferNotReversible")
            }
            AppError::TransferFullyReversed(_) => (StatusCode::CONFLICT, "TransferFullyReversed"),
            AppError::ReversalAmountInvalid { .. } => {
                (StatusCode::BAD_REQUEST, "ReversalAmountInvalid")
            }
            AppError::RefundNotRefundable(_, _) => (StatusCode::CONFLICT, "RefundNotRefundable"),
            AppError::RefundAmountInvalid { .. } => {
                (StatusCode::BAD_REQUEST, "RefundAmountInvalid")
            }
            AppError::PaymentFullyRefunded(_) => (StatusCode::CONFLICT, "PaymentFullyRefunded"),
            AppError::DepositNotRefundable(_, _) => (StatusCode::CONFLICT, "DepositNotRefundable"),
            AppError::DepositFullyRefunded(_) => (StatusCode::CONFLICT, "DepositFullyRefunded"),
            AppError::IdempotencyKeyConflict(_) => (StatusCode::CONFLICT, "IdempotencyKeyConflict"),
            AppError::InvalidStatusTransition { .. } => {
                (StatusCode::CONFLICT, "InvalidStatusTransition")
            }
            AppError::AccountNotEmpty { .. } => (StatusCode::CONFLICT, "AccountNotEmpty"),
            AppError::AccountHasPendingTransactions { .. } => {
                (StatusCode::CONFLICT, "AccountHasPendingTransactions")
            }
            AppError::StatusChangeInProgress => {
                (StatusCode::INTERNAL_SERVER_ERROR, "StatusChangeInProgress")
            }
            AppError::TbAccountClosed => (StatusCode::CONFLICT, "AccountNotActive"),
            AppError::ExceedsBalance => (StatusCode::UNPROCESSABLE_ENTITY, "InsufficientFunds"),
            AppError::TbPendingAlreadyPosted
            | AppError::TbPendingAlreadyVoided
            | AppError::TbPendingExpired => (StatusCode::CONFLICT, "TransactionNotPending"),
            AppError::TigerBeetleError(_) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "TigerBeetleError")
            }
            AppError::DatabaseError(_) => (StatusCode::INTERNAL_SERVER_ERROR, "DatabaseError"),
            AppError::Unauthorized(_) => (StatusCode::UNAUTHORIZED, "Unauthorized"),
            AppError::Forbidden(_) => (StatusCode::FORBIDDEN, "Forbidden"),
            AppError::Validation(_) => (StatusCode::BAD_REQUEST, "ValidationError"),
        };

        let shape = self.smithy_error_type();
        let body = ErrorBody {
            error: error_type.to_string(),
            message: self.to_string(),
        };

        let mut response = (status, axum::Json(body)).into_response();
        response.headers_mut().insert(
            HeaderName::from_static("x-amzn-errortype"),
            HeaderValue::from_static(shape),
        );
        response
    }
}

impl From<sqlx::Error> for AppError {
    fn from(err: sqlx::Error) -> Self {
        AppError::DatabaseError(err.to_string())
    }
}

impl From<crate::domain::banking::BankingValidationError> for AppError {
    fn from(err: crate::domain::banking::BankingValidationError) -> Self {
        AppError::Validation(err.to_string())
    }
}

#[cfg(test)]
mod reversal_error_tests {
    use super::*;
    use axum::response::IntoResponse;
    use http_body_util::BodyExt;

    async fn body_json(resp: axum::response::Response) -> serde_json::Value {
        let (_parts, body) = resp.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn transfer_not_reversible_returns_409_with_pascal_case_kind() {
        let err = AppError::TransferNotReversible("abc".into(), "not_posted".into());
        let resp = err.into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);
        let body = body_json(resp).await;
        assert_eq!(body["error"], "TransferNotReversible");
        assert!(body["message"].as_str().unwrap().contains("not_posted"));
    }

    #[tokio::test]
    async fn transfer_fully_reversed_returns_409() {
        let err = AppError::TransferFullyReversed("xyz".into());
        let resp = err.into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);
        assert_eq!(
            resp.headers().get("x-amzn-errortype").unwrap(),
            "TransferFullyReversedError"
        );
        let body = body_json(resp).await;
        assert_eq!(body["error"], "TransferFullyReversed");
        assert!(body["message"].as_str().unwrap().contains("fully reversed"));
    }

    #[tokio::test]
    async fn reversal_amount_invalid_returns_400_with_amounts_in_message() {
        let err = AppError::ReversalAmountInvalid {
            requested: 1500,
            remaining: 1000,
        };
        let resp = err.into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::BAD_REQUEST);
        let body = body_json(resp).await;
        assert_eq!(body["error"], "ReversalAmountInvalid");
        let msg = body["message"].as_str().unwrap();
        assert!(msg.contains("1500"));
        assert!(msg.contains("1000"));
        assert!(msg.contains("1000 is left to reverse"));
    }

    #[tokio::test]
    async fn refund_not_refundable_error_response() {
        let err = AppError::RefundNotRefundable("abc".into(), "is_itself_a_refund".into());
        let resp = err.into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);
        let body = body_json(resp).await;
        assert_eq!(body["error"], "RefundNotRefundable");
        assert!(body["message"].as_str().unwrap().contains("abc"));
    }

    #[tokio::test]
    async fn refund_amount_invalid_error_response() {
        let err = AppError::RefundAmountInvalid {
            requested: 1500,
            remaining: 1000,
        };
        let resp = err.into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::BAD_REQUEST);
        let body = body_json(resp).await;
        assert_eq!(body["error"], "RefundAmountInvalid");
        let msg = body["message"].as_str().unwrap();
        assert!(msg.contains("1500"));
        assert!(msg.contains("1000"));
    }

    #[tokio::test]
    async fn payment_fully_refunded_error_response() {
        let err = AppError::PaymentFullyRefunded("xyz".into());
        let resp = err.into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);
        let body = body_json(resp).await;
        assert_eq!(body["error"], "PaymentFullyRefunded");
        assert!(body["message"].as_str().unwrap().contains("xyz"));
    }

    #[tokio::test]
    async fn deposit_not_refundable_returns_409_and_names_the_reason() {
        let err = AppError::DepositNotRefundable("dep-1".into(), "use_transfer_reversal".into());
        let resp = err.into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);
        assert_eq!(
            resp.headers().get("x-amzn-errortype").unwrap(),
            "DepositNotRefundableError"
        );
        let body = body_json(resp).await;
        assert_eq!(body["error"], "DepositNotRefundable");
        let msg = body["message"].as_str().unwrap();
        assert!(
            msg.contains("dep-1") && msg.contains("use_transfer_reversal"),
            "{msg}"
        );
    }

    #[tokio::test]
    async fn deposit_fully_refunded_returns_409() {
        let err = AppError::DepositFullyRefunded("dep-2".into());
        let resp = err.into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);
        assert_eq!(
            resp.headers().get("x-amzn-errortype").unwrap(),
            "DepositFullyRefundedError"
        );
        let body = body_json(resp).await;
        assert_eq!(body["error"], "DepositFullyRefunded");
        let msg = body["message"].as_str().unwrap();
        assert!(
            msg.contains("dep-2") && msg.contains("fully refunded"),
            "{msg}"
        );
    }
}

#[cfg(test)]
mod smithy_error_type_tests {
    use super::*;
    use axum::response::IntoResponse;
    use http_body_util::BodyExt;

    async fn body_json(resp: axum::response::Response) -> serde_json::Value {
        let (_parts, body) = resp.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn pb_and_normal_not_active_share_one_shape() {
        assert_eq!(
            AppError::PbAccountNotActive("a".into()).smithy_error_type(),
            "AccountNotActiveError"
        );
        assert_eq!(
            AppError::NormalAccountNotActive("a".into()).smithy_error_type(),
            "AccountNotActiveError"
        );
    }

    #[test]
    fn exceeds_balance_is_insufficient_funds() {
        assert_eq!(
            AppError::ExceedsBalance.smithy_error_type(),
            "InsufficientFundsError"
        );
    }

    #[test]
    fn database_and_ledger_failures_are_internal_server_errors() {
        assert_eq!(
            AppError::DatabaseError("x".into()).smithy_error_type(),
            "InternalServerError"
        );
        assert_eq!(
            AppError::TigerBeetleError("x".into()).smithy_error_type(),
            "InternalServerError"
        );
    }

    #[tokio::test]
    async fn a_status_change_that_waited_too_long_for_the_account_is_a_retryable_server_error() {
        let resp = AppError::StatusChangeInProgress.into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            resp.headers().get("x-amzn-errortype").unwrap(),
            "InternalServerError"
        );
        let body = body_json(resp).await;
        assert_eq!(body["error"], "StatusChangeInProgress");
        assert_eq!(
            body["message"],
            "another status change on this account is in progress; retry"
        );
    }

    #[tokio::test]
    async fn response_names_the_shape_in_the_errortype_header() {
        let resp = AppError::PbAccountNotActive("acc-1".into()).into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);
        assert_eq!(
            resp.headers().get("x-amzn-errortype").unwrap(),
            "AccountNotActiveError"
        );
    }

    #[tokio::test]
    async fn json_body_is_unchanged() {
        let resp = AppError::PbAccountNotActive("acc-1".into()).into_response();
        let body = body_json(resp).await;
        assert_eq!(body["error"], "PbAccountNotActive");
        assert_eq!(body["message"], "PB account not active: acc-1");
    }

    /// Every Smithy model file, compiled in so the test can check shape names.
    const MODEL_FILES: [&str; 10] = [
        include_str!("../../../model/account.smithy"),
        include_str!("../../../model/common.smithy"),
        include_str!("../../../model/deposit.smithy"),
        include_str!("../../../model/main.smithy"),
        include_str!("../../../model/normal_account.smithy"),
        include_str!("../../../model/payment.smithy"),
        include_str!("../../../model/purpose.smithy"),
        include_str!("../../../model/transaction.smithy"),
        include_str!("../../../model/transfer.smithy"),
        include_str!("../../../model/withdrawal.smithy"),
    ];

    /// One value of every `AppError` variant. Add new variants here too.
    fn one_of_each() -> Vec<AppError> {
        vec![
            AppError::PbAccountNotFound("a".into()),
            AppError::PbAccountNotActive("a".into()),
            AppError::NormalAccountNotFound("a".into()),
            AppError::NormalAccountNotActive("a".into()),
            AppError::PurposeTypeNotFound("p".into()),
            AppError::InsufficientFunds {
                requested: 2,
                available: 1,
            },
            AppError::InvalidMcc {
                mcc: "1".into(),
                purpose_code: "p".into(),
            },
            AppError::TransactionNotFound("t".into()),
            AppError::TransactionNotPending("t".into()),
            AppError::FundingTypeRequired,
            AppError::TrustDepositRequiresTransfer,
            AppError::TransferNotReversible("t".into(), "not_posted".into()),
            AppError::TransferFullyReversed("t".into()),
            AppError::ReversalAmountInvalid {
                requested: 2,
                remaining: 1,
            },
            AppError::RefundNotRefundable("t".into(), "wrong_type".into()),
            AppError::RefundAmountInvalid {
                requested: 2,
                remaining: 1,
            },
            AppError::PaymentFullyRefunded("t".into()),
            AppError::DepositNotRefundable("d".into(), "not_posted".into()),
            AppError::DepositFullyRefunded("d".into()),
            AppError::IdempotencyKeyConflict("k".into()),
            AppError::InvalidStatusTransition {
                from: AccountStatus::Closed,
                to: AccountStatus::Active,
            },
            AppError::AccountNotEmpty { posted: 1 },
            AppError::AccountHasPendingTransactions { pending: 1 },
            AppError::StatusChangeInProgress,
            AppError::TbAccountClosed,
            AppError::ExceedsBalance,
            AppError::TbPendingAlreadyPosted,
            AppError::TbPendingAlreadyVoided,
            AppError::TbPendingExpired,
            AppError::TigerBeetleError("x".into()),
            AppError::DatabaseError("x".into()),
            AppError::Unauthorized("x".into()),
            AppError::Forbidden("x".into()),
            AppError::Validation("x".into()),
        ]
    }

    /// The `@httpError` status of a model shape that is also an `@error`.
    /// Looks at the trait lines directly above the `structure` line.
    fn shape_http_status(shape: &str) -> Option<u16> {
        let header = format!("structure {shape} {{");
        for file in MODEL_FILES {
            let lines: Vec<&str> = file.lines().collect();
            let Some(at) = lines.iter().position(|l| l.trim_end() == header) else {
                continue;
            };
            let traits: Vec<&str> = lines[..at]
                .iter()
                .rev()
                .take_while(|l| l.trim_start().starts_with('@'))
                .copied()
                .collect();
            if !traits.iter().any(|l| l.trim_start().starts_with("@error(")) {
                return None;
            }
            return traits.iter().find_map(|l| {
                l.trim()
                    .strip_prefix("@httpError(")?
                    .strip_suffix(')')?
                    .parse()
                    .ok()
            });
        }
        None
    }

    #[test]
    fn only_errors_answered_with_a_5xx_are_server_errors() {
        for err in one_of_each() {
            let label = format!("{err:?}");
            let server_error = err.is_server_error();
            let status = err.into_response().status();
            assert_eq!(server_error, status.is_server_error(), "{label}: {status}");
        }
    }

    #[test]
    fn every_error_maps_to_a_model_shape_with_the_same_status() {
        for err in one_of_each() {
            let shape = err.smithy_error_type();
            let label = format!("{err:?}");
            let server = err.into_response().status().as_u16();
            let model = shape_http_status(shape).unwrap_or_else(|| {
                panic!("{label} maps to {shape}, which model/*.smithy does not define as an @error with @httpError")
            });
            assert_eq!(
                model, server,
                "{label} maps to {shape}: model says {model}, server returns {server}"
            );
        }
    }
}
