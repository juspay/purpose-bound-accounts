$version: "2"
namespace com.ppi.pba

/// Deposit funds into a purpose-bound account.
/// Automatically routes to self-contribution or others-contribution pool
/// based on whether the source matches the account's origin bank.
/// Set `pending` to true for two-phase deposits (pending → post/void).
@http(method: "POST", uri: "/pb-accounts/{account_id}/deposits", code: 201)
operation DepositToPBAccount with [MoneyMovementOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        source_ifsc: String

        @required
        source_account_number: String

        funding_type: FundingType

        @required
        amount: Money

        pending: Boolean

        gateway_ref: String

        timeout_seconds: Integer

        idempotency_key: String
    }
    output := {
        @required
        deposit_id: String

        @required
        account_id: String

        @required
        amount: Money

        @required
        pool: String

        @required
        funding_type: String

        @required
        status: String

        gateway_ref: String

        timeout_seconds: Integer
    }
    errors: [
        FundingTypeRequiredError
        TrustDepositRequiresTransferError
    ]
}

@deprecated(message: "Use DepositToPBAccount.", since: "2026-05-08")
@http(method: "POST", uri: "/accounts/{account_id}/deposits", code: 201)
operation Deposit with [MoneyMovementOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        source_ifsc: String

        @required
        source_account_number: String

        funding_type: FundingType

        @required
        amount: Money

        pending: Boolean

        gateway_ref: String

        timeout_seconds: Integer

        idempotency_key: String
    }
    output := {
        @required
        deposit_id: String

        @required
        account_id: String

        @required
        amount: Money

        @required
        pool: String

        @required
        funding_type: String

        @required
        status: String

        gateway_ref: String

        timeout_seconds: Integer
    }
    errors: [
        FundingTypeRequiredError
        TrustDepositRequiresTransferError
    ]
}

/// Confirm a pending deposit (post the held funds).
@http(method: "POST", uri: "/pb-accounts/{account_id}/deposits/{deposit_id}/post")
operation PostPBAccountDeposit with [LegacyDepositErrors, HoldOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        deposit_id: String
    }
    output := {
        @required
        deposit_id: String

        @required
        account_id: String

        @required
        amount: Money

        @required
        pool: String

        funding_type: String

        @required
        status: String

        gateway_ref: String

        timeout_seconds: Integer
    }
}

@deprecated(message: "Use PostPBAccountDeposit.", since: "2026-05-08")
@http(method: "POST", uri: "/accounts/{account_id}/deposits/{deposit_id}/post")
operation PostDeposit with [LegacyDepositErrors, HoldOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        deposit_id: String
    }
    output := {
        @required
        deposit_id: String

        @required
        account_id: String

        @required
        amount: Money

        @required
        pool: String

        funding_type: String

        @required
        status: String

        gateway_ref: String

        timeout_seconds: Integer
    }
}

/// Cancel a pending deposit (void the held funds).
@http(method: "POST", uri: "/pb-accounts/{account_id}/deposits/{deposit_id}/void")
operation VoidPBAccountDeposit with [LegacyDepositErrors, HoldOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        deposit_id: String

        reason: String
    }
    output := {
        @required
        deposit_id: String

        @required
        account_id: String

        @required
        amount: Money

        @required
        pool: String

        funding_type: String

        @required
        status: String

        gateway_ref: String

        timeout_seconds: Integer
    }
}

@deprecated(message: "Use VoidPBAccountDeposit.", since: "2026-05-08")
@http(method: "POST", uri: "/accounts/{account_id}/deposits/{deposit_id}/void")
operation VoidDeposit with [LegacyDepositErrors, HoldOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        deposit_id: String

        reason: String
    }
    output := {
        @required
        deposit_id: String

        @required
        account_id: String

        @required
        amount: Money

        @required
        pool: String

        funding_type: String

        @required
        status: String

        gateway_ref: String

        timeout_seconds: Integer
    }
}

/// Not returned by the server: deposit post and void return TransactionNotFoundError / TransactionNotPendingError.
/// Kept so existing SDK code that matches it still compiles.
@error("client")
@httpError(404)
structure DepositNotFoundError {
    @required
    error: String
    @required
    message: String
}

/// Not returned by the server: deposit post and void return TransactionNotFoundError / TransactionNotPendingError.
/// Kept so existing SDK code that matches it still compiles.
@error("client")
@httpError(409)
structure DepositNotPendingError {
    @required
    error: String
    @required
    message: String
}

/// A deposit without origin bank details must say who funded it (`funding_type`).
@error("client")
@httpError(400)
structure FundingTypeRequiredError {
    @required
    error: String
    @required
    message: String
}

/// Trust-funded money reaches a PB account through a normal-account transfer, not a deposit.
@error("client")
@httpError(400)
structure TrustDepositRequiresTransferError {
    @required
    error: String
    @required
    message: String
}

/// Refund a posted deposit to where it came from, in whole or in part.
///
/// Debits the deposit's pool and credits the deposit's funding source: a
/// self-funded deposit goes back to the self funding source, a third-party
/// deposit to the third-party funding source, and a trust-funded deposit made
/// directly (before trust money had to come through a normal-account
/// transfer) to the trust funding source. Records one new outbound deposit
/// row that links to the deposit; the deposit itself is not changed.
///
/// A deposit can be refunded in parts, more than once, until its whole amount
/// is refunded: pending and posted refunds count toward it, a voided one frees
/// its amount. Only posted deposits can be refunded; the PB-side leg of a
/// normal-account transfer (funding type `trust`, with a `correlation_id`) is
/// undone with ReverseNormalAccountTransfer. The account must allow money out
/// (active or settling). If the pool holds less than the amount, returns
/// InsufficientFunds with the available amount.
///
/// Set `pending` to place a hold, then post or void it with
/// PostPBAccountDepositRefund or VoidPBAccountDepositRefund. Repeating a
/// request with the same `idempotency_key` returns the first refund; a retry
/// without a key makes a second refund.
///
/// In transaction lists the refund is a `deposit` row with `direction:
/// outbound` that names the deposit in `reverses_transaction_id`.
@http(method: "POST", uri: "/pb-accounts/{account_id}/deposits/{deposit_id}/refund", code: 201)
operation RefundPBAccountDeposit with [MoneyMovementOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        deposit_id: String

        @required
        amount: Money

        pending: Boolean

        /// Seconds until the hold expires, from 1 to 2147483647; only with
        /// `pending: true`. Defaults to the service's hold timeout.
        timeout_seconds: Integer

        /// At most 256 characters.
        description: String

        gateway_ref: String

        idempotency_key: String
    }
    output := with [DepositRefundResponseMixin] {}
    errors: [
        TransactionNotFoundError
        DepositNotRefundableError
        DepositFullyRefundedError
        RefundAmountInvalidError
        InsufficientFundsError
        ValidationError
    ]
}

/// Post a pending deposit refund: the money leaves the pool. Posting a posted
/// refund returns it unchanged; posting a voided or expired one returns
/// TransactionNotPending.
@http(method: "POST", uri: "/pb-accounts/{account_id}/deposit-refunds/{refund_id}/post", code: 200)
operation PostPBAccountDepositRefund with [HoldOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        refund_id: String
    }
    output := with [DepositRefundResponseMixin] {}
}

/// Void a pending deposit refund: the hold is released and its amount can be
/// refunded again. Voiding a voided or expired refund returns it voided;
/// voiding a posted one returns TransactionNotPending.
@http(method: "POST", uri: "/pb-accounts/{account_id}/deposit-refunds/{refund_id}/void", code: 200)
operation VoidPBAccountDepositRefund with [HoldOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        refund_id: String
    }
    output := with [DepositRefundResponseMixin] {}
}

@mixin
structure DepositRefundResponseMixin {
    /// Post or void a pending refund with this id.
    @required
    refund_id: String

    @required
    original_deposit_id: String

    @required
    account_id: String

    /// The pool the refund debits: the deposit's (`self` or `others`).
    @required
    pool: String

    /// The deposit's funding type (`self`, `third_party`, or `trust` for a
    /// trust-funded deposit made directly): the refund credits that funding
    /// source.
    @required
    funding_type: String

    @required
    amount: Money

    /// The deposit's amount.
    @required
    original_amount: Money

    /// What is left to refund of the deposit after this refund. A replay, a
    /// post or a void reports what is left now.
    @required
    remaining_refundable: Money

    /// `pending`, `posted` or `voided`.
    @required
    status: String

    gateway_ref: String

    @required
    created_at: DateTime
}

/// The deposit can't be refunded. The message names the reason: `not_posted`,
/// `is_itself_a_refund`, `wrong_type`, `use_transfer_reversal` (the PB-side
/// leg of a normal-account transfer: reverse the transfer instead) or
/// `unknown_funding_type`.
@error("client")
@httpError(409)
structure DepositNotRefundableError {
    @required
    error: String
    @required
    message: String
}

/// The whole deposit has been refunded: its pending and posted refunds add up
/// to it. Voiding a pending refund frees its amount.
@error("client")
@httpError(409)
structure DepositFullyRefundedError {
    @required
    error: String
    @required
    message: String
}
