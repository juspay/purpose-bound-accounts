$version: "2"
namespace com.ppi.pba

/// List transactions for a purpose-bound account with offset/limit pagination.
///
/// A row's `type` names its kind of transaction, not which way the money
/// went: a deposit refund is a `deposit` row with `direction: outbound`. To
/// total the money that came in, count `inbound` rows only. Refund and
/// reversal rows name the row they undo in `reverses_transaction_id`.
@readonly
@http(method: "GET", uri: "/pb-accounts/{account_id}/transactions")
operation ListPBAccountTransactions with [AccountOperation] {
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

/// Same rows as ListPBAccountTransactions: read `direction` with `type`, as
/// a deposit refund is a `deposit` row with `direction: outbound`.
@deprecated(message: "Use ListPBAccountTransactions.", since: "2026-05-08")
@readonly
@http(method: "GET", uri: "/accounts/{account_id}/transactions")
operation ListTransactions with [AccountOperation] {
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

/// List all transactions across all accounts with offset/limit pagination.
///
/// As for ListPBAccountTransactions, read `direction` with `type`: a deposit
/// refund is a `deposit` row with `direction: outbound`.
@readonly
@http(method: "GET", uri: "/transactions")
operation ListAllTransactions with [AuthenticatedOperation] {
    input := {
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

list TransactionList {
    member: TransactionSummary
}

structure TransactionSummary {
    @required
    id: String

    @required
    account_id: String

    @required
    account_kind: String

    /// The kind of transaction the row belongs to. It doesn't say which way
    /// the money went: a `deposit` row is a deposit (`inbound`) or a deposit
    /// refund (`outbound`), a `payment` row a payment (`outbound`) or a
    /// payment refund (`inbound`). Read `direction` for that.
    @required
    type: TransactionType

    @required
    status: TransactionStatus

    @required
    amount: Money

    pool: PoolType

    /// Whether the money came into the account (`inbound`) or left it
    /// (`outbound`).
    @required
    direction: TransactionDirection

    description: String
    merchant_id: String
    merchant_mcc: String
    source_ifsc: String
    source_account: String
    gateway_ref: String
    funding_type: String
    correlation_id: String

    /// On a refund or reversal row: the row it undoes. A deposit refund
    /// names its deposit, a payment refund the payment row it refunds, and
    /// the normal account's row of a transfer reversal the transfer's row.
    /// Absent on other rows.
    reverses_transaction_id: String

    @required
    created_at: DateTime
}
