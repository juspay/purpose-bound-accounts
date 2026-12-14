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
/// - ACTIVE: every operation allowed.
/// - SETTLING: money is being moved out. Refunds in, money out (withdrawals,
///   reversals, deposit refunds, transfers from a PB account to a normal
///   account) and post or void of holds are allowed; deposits, transfers in,
///   payments and transfers from a normal account to a PB account are
///   refused.
/// - FROZEN: only post or void of existing holds.
/// - CLOSED: nothing. Final.
enum Status {
    ACTIVE
    SETTLING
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

/// The idempotency key was already used for a different request; the message
/// names what differs. Also returned when a concurrent request with the same
/// key commits first: retrying with the same key returns that request's
/// result if the two requests match. Use a new key for a new request.
@error("client")
@httpError(409)
structure IdempotencyKeyConflictError {
    @required
    error: String
    @required
    message: String
}

// An operation behind API-key auth.
@mixin
operation AuthenticatedOperation {
    errors: [
        UnauthorizedError
    ]
}

// An operation on one account, addressed by id.
@mixin
operation AccountOperation with [AuthenticatedOperation] {
    errors: [
        AccountNotFoundError
    ]
}

// Moves money into, out of or between accounts. Takes an idempotency key.
@mixin
operation MoneyMovementOperation with [AccountOperation] {
    errors: [
        IdempotencyKeyConflictError
        AccountNotActiveError
    ]
}

// Posts or voids a hold (a pending TigerBeetle transfer). Refused on a closed
// account. AccountNotActiveError comes first: OpenAPI keeps the last error
// listed for each status, and TransactionNotPendingError is the 409 most
// callers handle.
@mixin
operation HoldOperation with [AccountOperation] {
    errors: [
        AccountNotActiveError
        TransactionNotFoundError
        TransactionNotPendingError
    ]
}

// Deposit-specific shapes that older SDK code matches on. The server returns
// the Transaction* errors instead; listed first so OpenAPI keeps those.
@mixin
operation LegacyDepositErrors {
    errors: [
        DepositNotFoundError
        DepositNotPendingError
    ]
}
