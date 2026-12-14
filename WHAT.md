HSA account is an account that holds INR (Indian Rupee) with the following characteristics:

1.  It is setup with an origin bank account i.e. a combination of IFSC code and bank account
2.  It has two internal pools
  1. self-contribution
  2. others-contribution
3.  But to the external world - the HSA account looks like one account with its own VPA / IFSC code + account number
4.  When remittances come from the origin bank account the money is deposited in the self-contribution pool
5.  When remittances come from any other bank account the money is deposited in the others-contribution pool
6.  When payments are made - the others-contribution pool funds are first depleted after which the self-contribution pool are utilized
7.  When withdrawals are made - only the funds in the self-contribution pool are utilized. Funds of either pool can move to a normal account and be withdrawn from there (see "Moving money to a normal account")
8.  When payments are made - the merchant MCCs are restricted to the ones that provide medical services / goods.

We would like to create a Axum based service that models the above HSA domain model but uses TigerBeetle as the transaction engine leveraging native TigerBeetle's linked accounts mechanisms.

The HSA account could be modelled something on the following lines:

hsa_wallets:
  id (UUID) ─── maps to TB account IDs
  holder_id (FK to identity/IAM)
  origin_ifsc
  origin_account_number
  vpa
  virtual_ifsc
  virtual_account_number
  kyc_tier
  status (active/frozen/closed)
  created_at

hsa_tb_accounts:
  hsa_wallet_id (FK)
  tb_account_id (u128)
  pool_type (self_contribution | others_contribution)


## Normal accounts and reversing a sponsor transfer

Normal accounts (introduced in the Phase 2/3 normal-accounts work) hold
trust-sourced funds and act as the inbound funding container for purpose-bound
accounts. A sponsor's bank deposit lands in a normal account, then moves into
a PB account's others-pool via an internal transfer.

If, after a posted transfer, the PB account holder turns out not to meet the
sponsor's matching requirements, an admin can reverse the transfer. The
reversal is recorded as a new compensating transaction pair (debit on the PB
others-pool, credit back to the normal account) plus a TigerBeetle transfer
in the opposite direction. The original transfer rows are not mutated; the
reversal links back via `reverses_transaction_id`.

Constraints:

- Only `posted` transfers are reversible. Pending transfers continue to be
  cancelled via `VoidNormalAccountTransfer`.
- A transfer can be reversed in parts, more than once, until its whole amount
  is reversed. Pending and posted reversals count toward that amount; a
  voided reversal frees its share. A reversal of a fully reversed transfer is
  rejected with `TransferFullyReversed`.
- The source normal account must allow refunds in and the destination PB
  account money out: each must be active or settling.
- The reversal amount must be greater than zero and at most what is left to
  reverse. The PB others-pool must have sufficient balance; if it does not
  (because earlier payments spent the pool down), the reversal is rejected
  with `InsufficientFunds` and the admin can retry with a smaller amount.
- After reversal, the funds sit in the source normal account. The admin can
  separately call `WithdrawFromNormalAccount` to return them to the sponsor's
  bank.

## Refunding a PB → merchant payment

Settled PB payments can be refunded by an admin in whole or in part. Each
refund is recorded as a new compensating transaction (1 or 2 rows
mirroring the payment's pool split) plus matching TigerBeetle transfers
in the opposite direction (debit the merchant settlement sentinel, credit
the PB pool). Original payment rows are never mutated; each refund row
links back via `reverses_transaction_id`.

- Multiple partial refunds are allowed per payment; the sum must not
  exceed the original payment amount.
- Refund credits self-pool first up to that pool's remaining-unrefunded
  amount, then others-pool. This restores the holder's self-pool
  flexibility first.
- The PB account must be Active to accept a refund. Refund rows
  themselves cannot be refunded.
- Refunds are admin-only via
  `POST /pb-accounts/{id}/payments/{id}/refund` and via the Refund
  button on the admin transaction-detail page.

The MCC is not re-validated on refund — the original payment already
passed MCC validation, and a refund restores state rather than
authorising new spend. The merchant settlement sentinel has no balance
constraint at TigerBeetle, so refunds never fail with `InsufficientFunds`;
over-amount cases are caught with `RefundAmountInvalid` before TigerBeetle
is touched.

## Refunding a deposit

A posted deposit can be refunded to where it came from. The refund debits
the deposit's pool and credits the deposit's funding source: a self-funded
deposit goes back to the self funding source, a third-party deposit to the
third-party funding source, and a trust-funded deposit made directly (before
trust money had to come through a normal-account transfer) to the trust
funding source. The refund is a new outbound deposit row that links back to
the deposit via `reverses_transaction_id`; the deposit row is never changed.

- A deposit can be refunded in parts, more than once, until its whole amount
  is refunded. Pending and posted refunds count toward that amount; a voided
  refund frees its share.
- Only posted deposits can be refunded. The PB-side leg of a normal-account
  transfer (funding type trust, with a `correlation_id`) is undone by
  reversing the transfer instead (`DepositNotRefundable`, reason
  `use_transfer_reversal`).
- The PB account must allow money out: active or settling.
- If the pool holds less than the amount, because payments or withdrawals
  spent it, the refund is rejected with `InsufficientFunds` and the amount
  available.
- With `pending`, the refund is a hold: posted or voided later through
  `POST /pb-accounts/{id}/deposit-refunds/{id}/post|void`, or voided by the
  timeout poller. `timeout_seconds` is taken only with `pending`, from 1 to
  2147483647 seconds; a description is at most 256 characters. Anything else
  is `ValidationError`.
- A retried request without an `idempotency_key` makes a second refund; send
  the same key to get the first one back.
- Admins refund from the deposit's transaction page, which lists its refunds
  with Post and Void for pending ones.
- In transaction lists a refund is a `deposit` row with `direction:
  outbound`, so a total of money in must look at `direction`, not at `type`
  alone.

## Withdrawing behind a hold

A withdrawal moves money out of PBA: from a PB account's self pool, or from
a normal account, to the withdrawal settlement account. PBA records it; the
caller moves the real money.

- Without `pending`, the withdrawal is made at once and recorded `settled`.
- With `pending`, it is a hold: the money is reserved, so payments and
  transfers can't spend it. The caller posts it when the bank payout
  succeeds (`settled`) and voids it when the payout fails (`voided`). A hold
  neither posted nor voided in time expires and is voided by the timeout
  poller. `timeout_seconds` is taken only with `pending`, from 1 to
  2147483647 seconds; anything else is `ValidationError`.
- The account must allow money out: active or settling. A hold can still be
  posted or voided on a frozen account, not on a closed one.
- Where the money goes (an IFSC with a masked account number, and/or a VPA)
  is stored with the withdrawal for reconciliation and never interpreted.
  The payout reference goes in `gateway_ref`.
- The same idempotency key with the same account, amount and destination
  returns the first withdrawal as it is now, even if the repeat differs in
  `pending`: a hold may since have been posted, voided or expired, so the
  caller reads its `status`. Anything else with that key is refused.

## Moving money to a normal account

A PB account can send money from either pool to any normal account. The
caller picks the pool and the amount; PBA doesn't know why the money moves
and checks no link between the holders.

- The transfer debits the chosen pool and credits the normal account. It is
  two `transfer` rows sharing a `correlation_id`: the PB-side row
  (outbound, with the pool) and the normal-side row (inbound). An optional
  free-text `category` is stored on both and never interpreted.
- Without `pending`, it is made at once and recorded `posted`. With
  `pending`, it is a hold: the money is reserved in the pool until the
  caller posts or voids it through
  `POST /pb-accounts/{id}/transfers/{id}/post|void`, and the timeout poller
  voids it if neither happens in time. `timeout_seconds` is taken only with
  `pending`, from 1 to 2147483647 seconds; the amount must be more than 0,
  `category` and `description` at most 256 characters, and
  `idempotency_key` 1 to 255 characters. Anything else is
  `ValidationError`.
- The PB account must allow money out (active or settling); the normal
  account must allow money in (active). A hold can still be posted or
  voided while either account is frozen, not once one is closed.
- A transfer larger than what the pool can give now (its balance minus
  open holds) is refused with `InsufficientFunds` and the available amount.
- A transfer to a normal account is never reversed; a pending one can be
  voided. The normal-account transfer routes don't post, void or reverse
  it.
- Others-pool money can leave PBA this way: moved to a normal account, then
  withdrawn from it. Payments still spend the others pool first.
- The same idempotency key with the same destination, pool, amount and
  category returns the first transfer as it is now; anything else with that
  key is refused.
