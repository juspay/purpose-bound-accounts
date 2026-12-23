use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use crate::domain::account::AccountStatus;
use crate::service::deposit_refund::NotRefundable;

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
    /// A deposit can't be refunded, for `reason`.
    DepositNotRefundable {
        deposit_id: String,
        reason: NotRefundable,
    },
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
    AccountClosed,
    /// Transfer rejected by TigerBeetle because debit would exceed credits (overdraft).
    /// This is retryable with a fresh balance read.
    ExceedsBalance,
    /// TigerBeetle: the pending transfer was already posted. Internal: the
    /// hold helpers fold it into a resolution; if it escapes it is a 409.
    PendingAlreadyPosted,
    /// TigerBeetle: the pending transfer was already voided. Internal, as above.
    PendingAlreadyVoided,
    /// TigerBeetle: the pending transfer timed out and its funds were released.
    /// Internal, as above.
    PendingExpired,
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
            Self::DepositNotRefundable { deposit_id, reason } => {
                write!(f, "Deposit {deposit_id} cannot be refunded: {reason}")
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
            Self::AccountClosed => write!(f, "Account is closed in the ledger"),
            Self::ExceedsBalance => write!(f, "Transfer exceeds available balance"),
            Self::PendingAlreadyPosted => write!(f, "Pending transfer already posted"),
            Self::PendingAlreadyVoided => write!(f, "Pending transfer already voided"),
            Self::PendingExpired => write!(f, "Pending transfer expired"),
            Self::TigerBeetleError(msg) => write!(f, "TigerBeetle error: {msg}"),
            Self::DatabaseError(msg) => write!(f, "Database error: {msg}"),
            Self::Unauthorized(msg) => write!(f, "Unauthorized: {msg}"),
            Self::Forbidden(msg) => write!(f, "Forbidden: {msg}"),
            Self::Validation(msg) => write!(f, "{msg}"),
        }
    }
}

impl AppError {
    /// `IdempotencyKeyConflict`: `key` was already used for a request that
    /// differs from this one in `field`.
    pub fn key_reused(key: &str, field: &str) -> Self {
        Self::IdempotencyKeyConflict(format!(
            "idempotency key '{key}' was already used for a different request: {field} differs"
        ))
    }

    /// How this error is answered: the HTTP status and the error's name. The
    /// name is the Smithy error shape. It is sent in the body's `error` field
    /// and in the `x-amzn-errortype` header, which generated SDK clients use
    /// to return a typed error. The match has no wildcard: a new variant does
    /// not compile until it is mapped here.
    pub fn response_parts(&self) -> (StatusCode, &'static str) {
        match self {
            Self::PbAccountNotFound(_) | Self::NormalAccountNotFound(_) => {
                (StatusCode::NOT_FOUND, "AccountNotFoundError")
            }
            Self::PbAccountNotActive(_) | Self::NormalAccountNotActive(_) | Self::AccountClosed => {
                (StatusCode::CONFLICT, "AccountNotActiveError")
            }
            Self::PurposeTypeNotFound(_) => (StatusCode::NOT_FOUND, "PurposeTypeNotFoundError"),
            Self::InsufficientFunds { .. } | Self::ExceedsBalance => {
                (StatusCode::UNPROCESSABLE_ENTITY, "InsufficientFundsError")
            }
            Self::InvalidMcc { .. } => (StatusCode::UNPROCESSABLE_ENTITY, "InvalidMccError"),
            Self::TransactionNotFound(_) => (StatusCode::NOT_FOUND, "TransactionNotFoundError"),
            Self::TransactionNotPending(_)
            | Self::PendingAlreadyPosted
            | Self::PendingAlreadyVoided
            | Self::PendingExpired => (StatusCode::CONFLICT, "TransactionNotPendingError"),
            Self::FundingTypeRequired => (StatusCode::BAD_REQUEST, "FundingTypeRequiredError"),
            Self::TrustDepositRequiresTransfer => {
                (StatusCode::BAD_REQUEST, "TrustDepositRequiresTransferError")
            }
            Self::TransferNotReversible(_, _) => {
                (StatusCode::CONFLICT, "TransferNotReversibleError")
            }
            Self::TransferFullyReversed(_) => (StatusCode::CONFLICT, "TransferFullyReversedError"),
            Self::ReversalAmountInvalid { .. } => {
                (StatusCode::BAD_REQUEST, "ReversalAmountInvalidError")
            }
            Self::RefundNotRefundable(_, _) => (StatusCode::CONFLICT, "RefundNotRefundableError"),
            Self::RefundAmountInvalid { .. } => {
                (StatusCode::BAD_REQUEST, "RefundAmountInvalidError")
            }
            Self::PaymentFullyRefunded(_) => (StatusCode::CONFLICT, "PaymentFullyRefundedError"),
            Self::DepositNotRefundable { .. } => {
                (StatusCode::CONFLICT, "DepositNotRefundableError")
            }
            Self::DepositFullyRefunded(_) => (StatusCode::CONFLICT, "DepositFullyRefundedError"),
            Self::IdempotencyKeyConflict(_) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "IdempotencyKeyConflictError",
            ),
            Self::InvalidStatusTransition { .. } => {
                (StatusCode::CONFLICT, "InvalidStatusTransitionError")
            }
            Self::AccountNotEmpty { .. } => (StatusCode::CONFLICT, "AccountNotEmptyError"),
            Self::AccountHasPendingTransactions { .. } => {
                (StatusCode::CONFLICT, "AccountHasPendingTransactionsError")
            }
            Self::StatusChangeInProgress | Self::TigerBeetleError(_) | Self::DatabaseError(_) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "InternalServerError")
            }
            Self::Unauthorized(_) => (StatusCode::UNAUTHORIZED, "UnauthorizedError"),
            Self::Forbidden(_) => (StatusCode::FORBIDDEN, "ForbiddenError"),
            Self::Validation(_) => (StatusCode::BAD_REQUEST, "ValidationError"),
        }
    }

    /// Whether this is a failure on the server's side (a 5xx): the database
    /// or TigerBeetle failed. `false` for every refusal the caller is told
    /// about with a 4xx, such as a closed account or a pool that holds too
    /// little.
    pub fn is_server_error(&self) -> bool {
        self.response_parts().1 == "InternalServerError"
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, name) = self.response_parts();

        let body = ErrorBody {
            error: name.to_string(),
            message: self.to_string(),
        };

        let mut response = (status, axum::Json(body)).into_response();
        response.headers_mut().insert(
            HeaderName::from_static("x-amzn-errortype"),
            HeaderValue::from_static(name),
        );
        response
    }
}

/// The unique index that allows one idempotency key per account. It covers
/// only rows with a key.
const IDEMPOTENCY_KEY_INDEX: &str = "uq_transactions_idempotency";

/// SQLSTATE `lock_not_available`: a lock wait ran past `lock_timeout`.
const LOCK_NOT_AVAILABLE: &str = "55P03";

/// A database error is a server error, except:
/// - a used idempotency key. Requests that don't serialise on a row lock
///   check the key, find nothing, and insert; if two carry the same key, the
///   unique index rejects the one that commits second. That is a conflict
///   for the caller.
/// - a lock wait that ran past `lock_timeout`. Only status changes set one
///   (`lock_timeout::set_lock_timeout`), so another status change holds the
///   account: `StatusChangeInProgress`.
impl From<sqlx::Error> for AppError {
    fn from(err: sqlx::Error) -> Self {
        match &err {
            sqlx::Error::Database(db) if db.constraint() == Some(IDEMPOTENCY_KEY_INDEX) => {
                AppError::IdempotencyKeyConflict(
                    "idempotency key was already used by another request".into(),
                )
            }
            sqlx::Error::Database(db) if db.code().as_deref() == Some(LOCK_NOT_AVAILABLE) => {
                AppError::StatusChangeInProgress
            }
            _ => AppError::DatabaseError(err.to_string()),
        }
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
        assert_eq!(body["error"], "TransferNotReversibleError");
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
        assert_eq!(body["error"], "TransferFullyReversedError");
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
        assert_eq!(body["error"], "ReversalAmountInvalidError");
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
        assert_eq!(body["error"], "RefundNotRefundableError");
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
        assert_eq!(body["error"], "RefundAmountInvalidError");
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
        assert_eq!(body["error"], "PaymentFullyRefundedError");
        assert!(body["message"].as_str().unwrap().contains("xyz"));
    }

    #[tokio::test]
    async fn deposit_not_refundable_returns_409_and_names_the_reason() {
        let err = AppError::DepositNotRefundable {
            deposit_id: "dep-1".into(),
            reason: NotRefundable::UseTransferReversal,
        };
        let resp = err.into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);
        assert_eq!(
            resp.headers().get("x-amzn-errortype").unwrap(),
            "DepositNotRefundableError"
        );
        let body = body_json(resp).await;
        assert_eq!(body["error"], "DepositNotRefundableError");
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
        assert_eq!(body["error"], "DepositFullyRefundedError");
        let msg = body["message"].as_str().unwrap();
        assert!(
            msg.contains("dep-2") && msg.contains("fully refunded"),
            "{msg}"
        );
    }
}

#[cfg(test)]
mod response_parts_tests {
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
            AppError::PbAccountNotActive("a".into()).response_parts().1,
            "AccountNotActiveError"
        );
        assert_eq!(
            AppError::NormalAccountNotActive("a".into())
                .response_parts()
                .1,
            "AccountNotActiveError"
        );
    }

    #[test]
    fn exceeds_balance_is_insufficient_funds() {
        assert_eq!(
            AppError::ExceedsBalance.response_parts().1,
            "InsufficientFundsError"
        );
    }

    #[test]
    fn database_and_ledger_failures_are_internal_server_errors() {
        assert_eq!(
            AppError::DatabaseError("x".into()).response_parts().1,
            "InternalServerError"
        );
        assert_eq!(
            AppError::TigerBeetleError("x".into()).response_parts().1,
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
        assert_eq!(body["error"], "InternalServerError");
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
    async fn body_and_header_carry_the_same_name() {
        let resp = AppError::PbAccountNotActive("acc-1".into()).into_response();
        assert_eq!(
            resp.headers().get("x-amzn-errortype").unwrap(),
            "AccountNotActiveError"
        );
        let body = body_json(resp).await;
        assert_eq!(body["error"], "AccountNotActiveError");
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
            AppError::DepositNotRefundable {
                deposit_id: "d".into(),
                reason: NotRefundable::NotPosted,
            },
            AppError::DepositFullyRefunded("d".into()),
            AppError::IdempotencyKeyConflict("k".into()),
            AppError::InvalidStatusTransition {
                from: AccountStatus::Closed,
                to: AccountStatus::Active,
            },
            AppError::AccountNotEmpty { posted: 1 },
            AppError::AccountHasPendingTransactions { pending: 1 },
            AppError::StatusChangeInProgress,
            AppError::AccountClosed,
            AppError::ExceedsBalance,
            AppError::PendingAlreadyPosted,
            AppError::PendingAlreadyVoided,
            AppError::PendingExpired,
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
            let shape = err.response_parts().1;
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

#[cfg(test)]
mod sqlx_error_tests {
    use super::*;
    use sqlx::error::{DatabaseError, ErrorKind};
    use std::borrow::Cow;
    use std::error::Error as StdError;
    use std::fmt;

    /// A database error with a SQLSTATE code and, for a violation, the
    /// constraint it violated.
    #[derive(Debug)]
    struct FakeDbError {
        code: &'static str,
        constraint: Option<&'static str>,
    }

    impl fmt::Display for FakeDbError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "database error {}", self.code)
        }
    }

    impl StdError for FakeDbError {}

    impl DatabaseError for FakeDbError {
        fn message(&self) -> &str {
            "database error"
        }
        fn code(&self) -> Option<Cow<'_, str>> {
            Some(Cow::Borrowed(self.code))
        }
        fn constraint(&self) -> Option<&str> {
            self.constraint
        }
        fn as_error(&self) -> &(dyn StdError + Send + Sync + 'static) {
            self
        }
        fn as_error_mut(&mut self) -> &mut (dyn StdError + Send + Sync + 'static) {
            self
        }
        fn into_error(self: Box<Self>) -> Box<dyn StdError + Send + Sync + 'static> {
            self
        }
        fn kind(&self) -> ErrorKind {
            ErrorKind::Other
        }
    }

    /// A unique violation of `constraint`.
    fn violation(constraint: &'static str) -> sqlx::Error {
        sqlx::Error::Database(Box::new(FakeDbError {
            code: "23505",
            constraint: Some(constraint),
        }))
    }

    /// A database error with SQLSTATE `code` and no constraint.
    fn coded(code: &'static str) -> sqlx::Error {
        sqlx::Error::Database(Box::new(FakeDbError {
            code,
            constraint: None,
        }))
    }

    #[test]
    fn used_idempotency_key_is_a_conflict() {
        assert!(matches!(
            AppError::from(violation(IDEMPOTENCY_KEY_INDEX)),
            AppError::IdempotencyKeyConflict(_)
        ));
    }

    #[test]
    fn other_constraint_is_a_database_error() {
        assert!(matches!(
            AppError::from(violation("transactions_pkey")),
            AppError::DatabaseError(_)
        ));
    }

    #[test]
    fn non_database_error_is_a_database_error() {
        assert!(matches!(
            AppError::from(sqlx::Error::RowNotFound),
            AppError::DatabaseError(_)
        ));
    }

    #[test]
    fn a_lock_wait_that_timed_out_is_a_status_change_in_progress() {
        assert!(matches!(
            AppError::from(coded(LOCK_NOT_AVAILABLE)),
            AppError::StatusChangeInProgress
        ));
    }

    #[test]
    fn any_other_coded_error_is_a_database_error() {
        assert!(matches!(
            AppError::from(coded("40P01")),
            AppError::DatabaseError(_)
        ));
    }
}
