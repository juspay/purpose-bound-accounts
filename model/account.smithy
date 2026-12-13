$version: "2"
namespace com.ppi.pba

/// Create a new purpose-bound account.
@http(method: "POST", uri: "/pb-accounts", code: 201)
operation CreatePBAccount with [AuthenticatedOperation] {
    input := {
        @required
        holder_id: String

        @required
        purpose_code: String

        origin_ifsc: String

        origin_account_number: String
    }
    output := with [AccountMixin] {}
    errors: [
        PurposeTypeNotFoundError
        ValidationError
    ]
}

@deprecated(message: "Use CreatePBAccount.", since: "2026-05-08")
@http(method: "POST", uri: "/accounts", code: 201)
operation CreateAccount with [AuthenticatedOperation] {
    input := {
        @required
        holder_id: String

        @required
        purpose_code: String

        origin_ifsc: String

        origin_account_number: String
    }
    output := with [AccountMixin] {}
    errors: [
        PurposeTypeNotFoundError
        ValidationError
    ]
}

/// Get account metadata.
@readonly
@http(method: "GET", uri: "/pb-accounts/{account_id}")
operation GetPBAccount with [AccountOperation] {
    input := {
        @required
        @httpLabel
        account_id: String
    }
    output := with [AccountMixin] {}
}

@deprecated(message: "Use GetPBAccount.", since: "2026-05-08")
@readonly
@http(method: "GET", uri: "/accounts/{account_id}")
operation GetAccount with [AccountOperation] {
    input := {
        @required
        @httpLabel
        account_id: String
    }
    output := with [AccountMixin] {}
}

/// Get pool balances for an account.
@readonly
@http(method: "GET", uri: "/pb-accounts/{account_id}/balance")
operation GetPBAccountBalance with [AccountOperation] {
    input := {
        @required
        @httpLabel
        account_id: String
    }
    output := {
        @required
        account_id: String

        @required
        self_contribution: Money

        @required
        others_contribution: Money

        @required
        total: Money

        @required
        pending_self: Money

        @required
        pending_others: Money

        /// Pending debits on the self pool: holds that will take money out.
        @required
        pending_debits_self: Money

        /// Pending debits on the others pool.
        @required
        pending_debits_others: Money

        /// Self-pool money that can be spent now: posted minus pending debits.
        @required
        available_self: Money

        /// Others-pool money that can be spent now.
        @required
        available_others: Money

        /// available_self + available_others.
        @required
        available_total: Money
    }
}

@deprecated(message: "Use GetPBAccountBalance.", since: "2026-05-08")
@readonly
@http(method: "GET", uri: "/accounts/{account_id}/balance")
operation GetBalance with [AccountOperation] {
    input := {
        @required
        @httpLabel
        account_id: String
    }
    output := {
        @required
        account_id: String

        @required
        self_contribution: Money

        @required
        others_contribution: Money

        @required
        total: Money

        @required
        pending_self: Money

        @required
        pending_others: Money

        /// Pending debits on the self pool: holds that will take money out.
        @required
        pending_debits_self: Money

        /// Pending debits on the others pool.
        @required
        pending_debits_others: Money

        /// Self-pool money that can be spent now: posted minus pending debits.
        @required
        available_self: Money

        /// Others-pool money that can be spent now.
        @required
        available_others: Money

        /// available_self + available_others.
        @required
        available_total: Money
    }
}

/// Update account status (freeze, close, reactivate).
@http(method: "PATCH", uri: "/pb-accounts/{account_id}/status")
operation UpdatePBAccountStatus with [AccountOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        status: Status
    }
    output := with [AccountMixin] {}
    errors: [
        ValidationError
        InvalidStatusTransitionError
        AccountNotEmptyError
        AccountHasPendingTransactionsError
    ]
}

@deprecated(message: "Use UpdatePBAccountStatus.", since: "2026-05-08")
@http(method: "PATCH", uri: "/accounts/{account_id}/status")
operation UpdateAccountStatus with [AccountOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        status: Status
    }
    output := with [AccountMixin] {}
    errors: [
        ValidationError
        InvalidStatusTransitionError
        AccountNotEmptyError
        AccountHasPendingTransactionsError
    ]
}

/// Shared account fields.
@mixin
structure AccountMixin {
    @required
    id: String

    @required
    holder_id: String

    @required
    purpose_code: String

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

@error("client")
@httpError(404)
structure AccountNotFoundError {
    @required
    error: String
    @required
    message: String
}

@error("client")
@httpError(409)
structure AccountNotActiveError {
    @required
    error: String
    @required
    message: String
}

/// The account can't move to the requested status: a closed account stays
/// closed.
@error("client")
@httpError(409)
structure InvalidStatusTransitionError {
    @required
    error: String
    @required
    message: String
}

/// The account can't close: it still holds money. Move it out first.
@error("client")
@httpError(409)
structure AccountNotEmptyError {
    @required
    error: String
    @required
    message: String
}

/// The account can't close: it has open holds. Post or void them first.
@error("client")
@httpError(409)
structure AccountHasPendingTransactionsError {
    @required
    error: String
    @required
    message: String
}
