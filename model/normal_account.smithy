$version: "2"
namespace com.ppi.pba

/// Create a new normal (non-purpose-bound) account.
@http(method: "POST", uri: "/normal-accounts", code: 201)
operation CreateNormalAccount with [AuthenticatedOperation] {
    input := {
        @required
        holder_id: String

        origin_ifsc: String

        origin_account_number: String
    }
    output := with [NormalAccountMixin] {}
    errors: [
        ValidationError
    ]
}

/// Get normal account metadata.
@readonly
@http(method: "GET", uri: "/normal-accounts/{account_id}")
operation GetNormalAccount with [AccountOperation] {
    input := {
        @required
        @httpLabel
        account_id: String
    }
    output := with [NormalAccountMixin] {}
}

/// List all normal accounts.
@readonly
@http(method: "GET", uri: "/normal-accounts")
operation ListNormalAccounts with [AuthenticatedOperation] {
    output := {
        @required
        accounts: NormalAccountList

        @required
        total: Long

        @required
        offset: Long

        @required
        limit: Long
    }
}

/// Update normal account status (freeze, close, reactivate).
@http(method: "PATCH", uri: "/normal-accounts/{account_id}/status")
operation UpdateNormalAccountStatus with [AccountOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        status: String
    }
    output := with [NormalAccountMixin] {}
    errors: [
        ValidationError
        InvalidStatusTransitionError
        AccountNotEmptyError
        AccountHasPendingTransactionsError
    ]
}

/// Get balance for a normal account.
@readonly
@http(method: "GET", uri: "/normal-accounts/{account_id}/balance")
operation GetNormalAccountBalance with [AccountOperation] {
    input := {
        @required
        @httpLabel
        account_id: String
    }
    output := {
        @required
        account_id: String

        @required
        balance: Money

        @required
        pending: Money

        /// Pending debits: holds that will take money out.
        @required
        pending_debits: Money

        /// Money that can be spent now: balance minus pending debits.
        @required
        available: Money
    }
}

/// Deposit funds into a normal account.
@http(method: "POST", uri: "/normal-accounts/{account_id}/deposits", code: 201)
operation DepositToNormalAccount with [MoneyMovementOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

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
        status: String

        gateway_ref: String

        timeout_seconds: Integer
    }
    errors: [
        ValidationError
    ]
}

/// Confirm a pending normal-account deposit (post the held funds).
@http(method: "POST", uri: "/normal-accounts/{account_id}/deposits/{deposit_id}/post")
operation PostNormalAccountDeposit with [LegacyDepositErrors, HoldOperation] {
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
        status: String

        gateway_ref: String

        timeout_seconds: Integer
    }
}

/// Cancel a pending normal-account deposit (void the held funds).
@http(method: "POST", uri: "/normal-accounts/{account_id}/deposits/{deposit_id}/void")
operation VoidNormalAccountDeposit with [LegacyDepositErrors, HoldOperation] {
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
        status: String

        gateway_ref: String

        timeout_seconds: Integer
    }
}

/// Withdraw funds from a normal account.
@http(method: "POST", uri: "/normal-accounts/{account_id}/withdrawals", code: 201)
operation WithdrawFromNormalAccount with [MoneyMovementOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        amount: Money

        gateway_ref: String

        idempotency_key: String
    }
    output := {
        @required
        account_id: String

        @required
        amount: Money

        gateway_ref: String
    }
    errors: [
        InsufficientFundsError
        ValidationError
    ]
}

/// List transactions for a normal account with offset/limit pagination.
///
/// Read `direction` with `type`: a `transfer` row is money out (a transfer to
/// a PB account) or money in (a reversal of one, which names the transfer in
/// `reverses_transaction_id`).
@readonly
@http(method: "GET", uri: "/normal-accounts/{account_id}/transactions")
operation ListNormalAccountTransactions with [AccountOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @httpQuery("offset")
        offset: Long

        @httpQuery("limit")
        limit: Long

        @httpQuery("from_date")
        from_date: DateTime

        @httpQuery("to_date")
        to_date: DateTime
    }
    output := {
        @required
        transactions: TransactionList

        @required
        total: Long

        @required
        offset: Long

        @required
        limit: Long
    }
}

/// Shared normal account fields.
@mixin
structure NormalAccountMixin {
    @required
    id: String

    @required
    holder_id: String

    origin_ifsc: String

    origin_account_number: String

    vpa: String

    virtual_ifsc: String

    virtual_account_number: String

    @required
    kyc_tier: String

    @required
    status: String

    @required
    created_at: DateTime

    @required
    updated_at: DateTime
}

list NormalAccountList {
    member: NormalAccountSummary
}

structure NormalAccountSummary with [NormalAccountMixin] {}
