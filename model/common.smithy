$version: "2"
namespace com.ppi.pba

/// Monetary amount in the smallest currency unit (e.g., paise for INR).
long Money

/// ISO 8601 date-time.
@timestampFormat("date-time")
timestamp DateTime

/// Transaction type.
@enum([
    { value: "deposit", name: "DEPOSIT" },
    { value: "payment", name: "PAYMENT" },
    { value: "withdrawal", name: "WITHDRAWAL" },
])
string TransactionType

/// Transaction status.
@enum([
    { value: "pending", name: "PENDING" },
    { value: "posted", name: "POSTED" },
    { value: "voided", name: "VOIDED" },
    { value: "settled", name: "SETTLED" },
])
string TransactionStatus

/// Pool type indicating the source of funds.
@enum([
    { value: "self", name: "SELF_POOL" },
    { value: "others", name: "OTHERS_POOL" },
])
string PoolType

/// Transaction direction.
@enum([
    { value: "inbound", name: "INBOUND" },
    { value: "outbound", name: "OUTBOUND" },
])
string TransactionDirection

/// Funding source type for deposits.
@enum([
    { value: "trust", name: "TRUST" },
    { value: "third_party", name: "THIRD_PARTY" },
    { value: "self", name: "SELF" },
])
string FundingType

/// Account status.
enum Status {
    ACTIVE
    FROZEN
    CLOSED
}

/// KYC tier level.
enum KycTier {
    MINIMUM
    FULL
}

/// Standard error structure.
structure ErrorResponse {
    @required
    error: String
    @required
    message: String
}

/// The request is malformed or a field is out of range.
@error("client")
@httpError(400)
structure ValidationError {
    @required
    error: String
    @required
    message: String
}

/// Missing or invalid credentials.
@error("client")
@httpError(401)
structure UnauthorizedError {
    @required
    error: String
    @required
    message: String
}

/// The caller is authenticated but may not do this.
@error("client")
@httpError(403)
structure ForbiddenError {
    @required
    error: String
    @required
    message: String
}

/// An unexpected failure in the service, its database or its ledger.
/// Retry with the same idempotency key where the operation takes one.
@error("server")
@httpError(500)
structure InternalServerError {
    @required
    error: String
    @required
    message: String
}

/// The idempotency key was already used for a different request. The message
/// names what differs. Use a new key for a new request.
@error("client")
@httpError(409)
structure IdempotencyKeyConflictError {
    @required
    error: String
    @required
    message: String
}
