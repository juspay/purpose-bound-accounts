$version: "2"
namespace com.ppi.pba

/// Transfer money from one pool of a PB account to a normal account.
///
/// The caller picks the pool (`self` or `others`) and the amount; PBA
/// doesn't know why the money moves and checks no link between the
/// holders. Debits the pool and credits the normal account. Others-pool
/// money can leave PBA this way: moved to a normal account, then withdrawn
/// from it.
///
/// The PB account must allow money out (active or settling); the normal
/// account must allow money in (active). If the pool can give less than the
/// amount now (its balance minus open holds), returns InsufficientFunds with
/// the available amount.
///
/// Without `pending`, the transfer is made at once and is `posted`. With
/// `pending`, it is a hold that reserves the money in the pool: post it with
/// PostPBAccountTransfer, void it with VoidPBAccountTransfer. A hold neither
/// posted nor voided within `timeout_seconds` (default: the service's hold
/// timeout) expires and is voided. A transfer to a normal account is never
/// reversed.
///
/// `category` is free text stored with the transfer; PBA never interprets
/// it. Repeating a request with the same `idempotency_key` returns the first
/// transfer as it is now, whatever `pending`, `timeout_seconds`,
/// `description` and `gateway_ref` the repeat sends. The same key with a
/// different destination, pool, amount or category returns
/// IdempotencyKeyConflict.
@http(method: "POST", uri: "/pb-accounts/{account_id}/transfers", code: 201)
operation TransferFromPBAccount with [MoneyMovementOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        destination_normal_account_id: String

        @required
        pool: PoolType

        /// More than 0.
        @required
        amount: Money

        /// Free text, at most 256 characters.
        category: String

        /// Place a hold instead of transferring at once.
        pending: Boolean

        /// Seconds until the hold expires, from 1 to 2147483647; only with
        /// `pending: true`. Defaults to the service's hold timeout.
        timeout_seconds: Integer

        /// At most 256 characters.
        description: String

        gateway_ref: String

        /// 1 to 255 characters.
        idempotency_key: String
    }
    output := with [PbTransferResponseMixin] {}
    errors: [
        InsufficientFundsError
        ValidationError
    ]
}

/// Post a pending transfer to a normal account: the money leaves the pool
/// and reaches the normal account. Posting a posted transfer returns it
/// unchanged; posting a voided or expired one returns TransactionNotPending.
@http(method: "POST", uri: "/pb-accounts/{account_id}/transfers/{transfer_id}/post", code: 200)
operation PostPBAccountTransfer with [HoldOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        transfer_id: String
    }
    output := with [PbTransferResponseMixin] {}
}

/// Void a pending transfer to a normal account: the hold is released and
/// the money stays in the pool. Voiding a voided or expired transfer returns
/// it voided; voiding a posted one returns TransactionNotPending.
@http(method: "POST", uri: "/pb-accounts/{account_id}/transfers/{transfer_id}/void", code: 200)
operation VoidPBAccountTransfer with [HoldOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        transfer_id: String
    }
    output := with [PbTransferResponseMixin] {}
}

/// A transfer from a PB account's pool to a normal account.
@mixin
structure PbTransferResponseMixin {
    /// The PB-side row: post or void the transfer with this id.
    @required
    transfer_id: String

    /// The PB account.
    @required
    source_account_id: String

    /// The normal account.
    @required
    destination_account_id: String

    @required
    pool: PoolType

    @required
    amount: Money

    category: String

    /// `pending`, `posted` or `voided`.
    @required
    status: String

    @required
    correlation_id: String

    @required
    created_at: DateTime
}
