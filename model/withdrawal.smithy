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
/// Without `pending`, the withdrawal is made at once and is `settled`. With
/// `pending`, it is a hold that reserves the money: post it with
/// PostPBAccountWithdrawal when the payout succeeds, void it with
/// VoidPBAccountWithdrawal when it fails. A hold neither posted nor voided
/// within `timeout_seconds` (default: the service's hold timeout) expires
/// and is voided.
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

        /// Place a hold instead of withdrawing at once. A hold's `amount`
        /// must be more than 0.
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

/// Post a pending PB withdrawal: the money leaves the self pool. Call it when
/// the payout succeeds. Posting a settled withdrawal returns it unchanged;
/// posting a voided or expired one returns TransactionNotPending.
@http(method: "POST", uri: "/pb-accounts/{account_id}/withdrawals/{withdrawal_id}/post", code: 200)
operation PostPBAccountWithdrawal with [HoldOperation] {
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

/// Void a pending PB withdrawal: the hold is released and the money stays in
/// the self pool. Call it when the payout fails. Voiding a voided or expired
/// withdrawal returns it voided; voiding a settled one returns
/// TransactionNotPending.
@http(method: "POST", uri: "/pb-accounts/{account_id}/withdrawals/{withdrawal_id}/void", code: 200)
operation VoidPBAccountWithdrawal with [HoldOperation] {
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
    /// Post or void a pending withdrawal with this id.
    @required
    withdrawal_id: String

    @required
    account_id: String

    @required
    amount: Money

    /// `pending`, `settled` or `voided`.
    @required
    status: String

    gateway_ref: String

    destination_ifsc: String

    destination_account_masked: String

    destination_vpa: String

    @required
    created_at: DateTime
}
