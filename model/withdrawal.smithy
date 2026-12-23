$version: "2"
namespace com.ppi.pba

/// Withdraw money from the self pool to a bank account outside PBA.
///
/// Only the self pool can be withdrawn. Debits the self pool and credits the
/// withdrawal settlement account. The account must allow money out (active
/// or settling). If the self pool can give less than the amount now (its
/// balance minus open holds), returns InsufficientFunds with the available
/// amount.
///
/// The destination fields record where the money goes; PBA stores and
/// returns them and moves no real money. Put the payout reference in
/// `gateway_ref`.
///
/// Repeating a request with the same `idempotency_key` returns the first
/// withdrawal, whatever `gateway_ref` the repeat sends. The same key with a
/// different amount or destination returns IdempotencyKeyConflict.
@http(method: "POST", uri: "/pb-accounts/{account_id}/withdrawals", code: 201)
operation WithdrawFromPBAccount with [MoneyMovementOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        amount: Money

        idempotency_key: String

        gateway_ref: String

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

@deprecated(message: "Use WithdrawFromPBAccount.", since: "2026-05-08")
@http(method: "POST", uri: "/accounts/{account_id}/withdrawals", code: 201)
operation Withdraw with [MoneyMovementOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        amount: Money

        idempotency_key: String

        gateway_ref: String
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
    ]
}

/// A withdrawal, from a PB account's self pool or a normal account.
@mixin
structure WithdrawalResponseMixin {
    /// The withdrawal's transaction id.
    @required
    withdrawal_id: String

    @required
    account_id: String

    @required
    amount: Money

    /// `settled`: a withdrawal is made at once.
    @required
    status: String

    gateway_ref: String

    destination_ifsc: String

    destination_account_masked: String

    destination_vpa: String

    @required
    created_at: DateTime
}
