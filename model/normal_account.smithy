$version: "2"
namespace com.ppi.pba

/// Create a new normal (non-purpose-bound) account.
///
/// With an `idempotency_key`, repeating the request returns the account the
/// key first made, and completes it if an earlier attempt stopped part way.
/// The same key with a different holder, origin or label returns
/// IdempotencyKeyConflict. Without a key, every request makes a new account.
@http(method: "POST", uri: "/normal-accounts", code: 201)
operation CreateNormalAccount with [AuthenticatedOperation] {
    input := {
        /// 1 to 255 characters, not blank.
        @required
        holder_id: String

        origin_ifsc: String

        origin_account_number: String

        /// Free text stored with the account and returned; PBA never
        /// interprets it. At most 256 characters.
        label: String

        /// 1 to 255 characters, unique across normal accounts.
        idempotency_key: String
    }
    output := with [NormalAccountMixin] {}
    errors: [
        ValidationError
        IdempotencyKeyConflictError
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

/// List normal accounts, newest first, a page at a time. With `holder_id`,
/// only that holder's accounts; a holder may have several. A page holds at
/// most 100 accounts: to read them all, page with `offset` until `total`.
/// A negative `offset` or `limit` returns ValidationError.
@readonly
@http(method: "GET", uri: "/normal-accounts")
operation ListNormalAccounts with [AuthenticatedOperation] {
    input := {
        /// Only this holder's accounts (exact match).
        @httpQuery("holder_id")
        holder_id: String

        /// Accounts to skip; default 0.
        @httpQuery("offset")
        offset: Long

        /// Accounts to return at most: default 50, read as 1 to 100 as the
        /// transaction lists read theirs (0 as 1, more than 100 as 100). The
        /// output's `limit` is the one applied.
        @httpQuery("limit")
        limit: Long
    }
    output := {
        @required
        accounts: NormalAccountList

        /// All the accounts that match, over every page.
        @required
        total: Long

        @required
        offset: Long

        @required
        limit: Long
    }
    errors: [
        ValidationError
    ]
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

/// Withdraw money from a normal account to a bank account outside PBA.
///
/// Debits the normal account and credits the withdrawal settlement account.
/// The account must allow money out (active or settling). If it can give
/// less than the amount now (its balance minus open holds), returns
/// InsufficientFunds with the available amount.
///
/// Without `pending`, the withdrawal is made at once and is `settled`. With
/// `pending`, it is a hold that reserves the money: post it with
/// PostNormalAccountWithdrawal when the payout succeeds, void it with
/// VoidNormalAccountWithdrawal when it fails. A hold neither posted nor
/// voided within `timeout_seconds` (default: the service's hold timeout)
/// expires and is voided.
///
/// The destination fields record where the money goes; PBA stores and
/// returns them and moves no real money. Put the payout reference in
/// `gateway_ref`.
///
/// Repeating a request with the same `idempotency_key` returns the first
/// withdrawal as it is now, whatever `pending`, `timeout_seconds` and
/// `gateway_ref` the repeat sends. A hold may since have been posted,
/// voided or expired, so read `status`. The same key with a different
/// amount or destination returns IdempotencyKeyConflict.
@http(method: "POST", uri: "/normal-accounts/{account_id}/withdrawals", code: 201)
operation WithdrawFromNormalAccount with [MoneyMovementOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        /// Monetary amount in the smallest currency unit (e.g., paise for
        /// INR); more than 0.
        @required
        amount: Money

        gateway_ref: String

        idempotency_key: String

        /// Place a hold instead of withdrawing at once.
        pending: Boolean

        /// Seconds until the hold expires, from 1 to 2147483647; only with
        /// `pending: true`. Defaults to the service's hold timeout.
        timeout_seconds: Integer

        /// IFSC of the bank account the money goes to. Give it with
        /// `destination_account_masked`.
        destination_ifsc: String

        /// That bank account's number, masked (at most 20 characters).
        destination_account_masked: String

        /// The VPA the money goes to (`name@handle`, at most 255 characters).
        destination_vpa: String
    }
    output := with [WithdrawalResponseMixin] {}
    errors: [
        InsufficientFundsError
        ValidationError
    ]
}

/// Post a pending normal-account withdrawal: the money leaves the account.
/// Call it when the payout succeeds. Posting a settled withdrawal returns it
/// unchanged; posting a voided or expired one returns TransactionNotPending.
@http(method: "POST", uri: "/normal-accounts/{account_id}/withdrawals/{withdrawal_id}/post", code: 200)
operation PostNormalAccountWithdrawal with [HoldOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        withdrawal_id: String
    }
    output := with [WithdrawalResponseMixin] {}
}

/// Void a pending normal-account withdrawal: the hold is released and the
/// money stays in the account. Call it when the payout fails. Voiding a
/// voided or expired withdrawal returns it voided; voiding a settled one
/// returns TransactionNotPending.
@http(method: "POST", uri: "/normal-accounts/{account_id}/withdrawals/{withdrawal_id}/void", code: 200)
operation VoidNormalAccountWithdrawal with [HoldOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        withdrawal_id: String
    }
    output := with [WithdrawalResponseMixin] {}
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

    /// Free text given at create; PBA never interprets it.
    label: String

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
