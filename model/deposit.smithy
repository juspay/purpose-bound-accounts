$version: "2"
namespace com.ppi.pba

/// Deposit funds into a purpose-bound account.
/// Automatically routes to self-contribution or others-contribution pool
/// based on whether the source matches the account's origin bank.
/// Set `pending` to true for two-phase deposits (pending → post/void).
@http(method: "POST", uri: "/pb-accounts/{account_id}/deposits", code: 201)
operation DepositToPBAccount {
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
        AccountNotFoundError
        AccountNotActiveError
        FundingTypeRequiredError
        TrustDepositRequiresTransferError
        UnauthorizedError
        InternalServerError
    ]
}

@deprecated(message: "Use DepositToPBAccount.", since: "2026-05-08")
@http(method: "POST", uri: "/accounts/{account_id}/deposits", code: 201)
operation Deposit {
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
        AccountNotFoundError
        AccountNotActiveError
        FundingTypeRequiredError
        TrustDepositRequiresTransferError
        UnauthorizedError
        InternalServerError
    ]
}

/// Confirm a pending deposit (post the held funds).
@http(method: "POST", uri: "/pb-accounts/{account_id}/deposits/{deposit_id}/post")
operation PostPBAccountDeposit {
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
    errors: [
        AccountNotFoundError
        DepositNotFoundError
        DepositNotPendingError
        TransactionNotFoundError
        TransactionNotPendingError
        UnauthorizedError
        InternalServerError
    ]
}

@deprecated(message: "Use PostPBAccountDeposit.", since: "2026-05-08")
@http(method: "POST", uri: "/accounts/{account_id}/deposits/{deposit_id}/post")
operation PostDeposit {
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
    errors: [
        AccountNotFoundError
        DepositNotFoundError
        DepositNotPendingError
        TransactionNotFoundError
        TransactionNotPendingError
        UnauthorizedError
        InternalServerError
    ]
}

/// Cancel a pending deposit (void the held funds).
@http(method: "POST", uri: "/pb-accounts/{account_id}/deposits/{deposit_id}/void")
operation VoidPBAccountDeposit {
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
    errors: [
        AccountNotFoundError
        DepositNotFoundError
        DepositNotPendingError
        TransactionNotFoundError
        TransactionNotPendingError
        UnauthorizedError
        InternalServerError
    ]
}

@deprecated(message: "Use VoidPBAccountDeposit.", since: "2026-05-08")
@http(method: "POST", uri: "/accounts/{account_id}/deposits/{deposit_id}/void")
operation VoidDeposit {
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
    errors: [
        AccountNotFoundError
        DepositNotFoundError
        DepositNotPendingError
        TransactionNotFoundError
        TransactionNotPendingError
        UnauthorizedError
        InternalServerError
    ]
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
