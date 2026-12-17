# Refunds, Payouts and Account Status — Design

**Date:** 2026-12-10
**Status:** Draft. Nothing implemented.

## Goal

Give PBA a complete, consistent set of ways to move money **out** of an account:

- **Refunds** undo one specific earlier transaction.
- **Payouts** move money out without reference to any earlier transaction.
- A new **`settling`** account status stops new money and spending while money is being moved out.

Every money-out operation is two-phase (hold, then post or void) and allows multiple partial amounts. Supporting changes: an available balance that counts holds, idempotent normal-account creation with a holder lookup, and hardening of existing code paths.

## Principles

1. **PBA is a generic ledger.** It checks only what's intrinsic to an operation:
   - the account status;
   - the balance (TigerBeetle enforces it);
   - for a refund, the original transaction's amount minus what's already been refunded.

   Everything else belongs to the caller: who may be paid, how much each party is owed, the order of operations, holder relationships, per-category limits.
2. **Two-phase everywhere.** Every money-out operation can be placed as a pending hold and then posted or voided, and allows multiple partial amounts.
3. **Refunds return money to where it came from.** Payouts send money to the withdrawal sentinel (leaving PBA) or to a normal account (staying in PBA).
4. **Idempotent.** Same key and same request → same result. Same key and a different request → 409.

## Non-goals

- **Real bank movement.** PBA records ledger entries. The caller moves real money and posts or voids the hold.
- **Attribution inside a pool.** The others pool stays fungible. PBA doesn't track how much of it came from which funding type or contributor.
- **Business limits.** No per-holder, per-category or per-period limits.
- **Partial post or partial void** of a single hold. Same as today.

---

## 1. Current state

### 1.1 Accounts and pools

| Account | TigerBeetle accounts | Flags |
|---|---|---|
| PB account | Self pool (code 1) and others pool (code 2) | `DEBITS_MUST_NOT_EXCEED_CREDITS \| HISTORY` |
| Normal account | One account (code 3) | Same |
| Sentinel | One account each (code 99) | No balance constraint |

TigerBeetle counts pending debits against `DEBITS_MUST_NOT_EXCEED_CREDITS`. **A pending debit reserves funds**, which is what makes hold-first operations safe.

### 1.2 Sentinel accounts

Created at startup by `init_sentinel_accounts` (`crates/pba_service/src/repository/ledger_repo.rs:16-20, 60-92`).

| Sentinel | id | Debited by (today) | Credited by (today) |
|---|---|---|---|
| Self Funding Source | `u128::MAX-10` | PB deposit, `funding_type=self` | — |
| Merchant Settlement | `MAX-11` | Payment refund | Payment |
| Withdrawal Settlement | `MAX-12` | — | PB withdrawal, normal withdrawal |
| Trust Funding Source | `MAX-13` | Normal-account deposit | — |
| Third Party Funding Source | `MAX-14` | PB deposit, `funding_type=third_party` | — |

**PB deposit funding** (`crates/pba_service/src/service/pb_deposit_service.rs:264-277`):
- `self` → self pool, debits Self Funding Source.
- `third_party` → others pool, debits Third Party Funding Source.
- `trust` → rejected (`TrustDepositRequiresTransfer`). Trust money reaches a PB account only through a normal → PB transfer.

### 1.3 Operations today

| Operation | Endpoint | Ledger | Two-phase | Multiple partial | Linked to original |
|---|---|---|---|---|---|
| PB deposit | `POST /pb-accounts/{id}/deposits`, `…/deposits/{id}/post\|void` | Funding sentinel → pool | ✅ | n/a | n/a |
| Normal deposit | `POST /normal-accounts/{id}/deposits`, `…/post\|void` | Trust Funding Source → normal | ✅ | n/a | n/a |
| Payment | `POST /pb-accounts/{id}/payments` | Pools (others first, then self) → Merchant Settlement | ❌ single-phase | n/a | n/a |
| Payment refund | `POST /pb-accounts/{id}/payments/{pid}/refund`, `/refunds/{rid}/post\|void` | Merchant Settlement → pools (self first, then others) | ✅ | ✅ (sum ≤ original, row lock) | ✅ |
| Transfer, normal → PB | `POST /normal-accounts/{id}/transfers`, `…/transfers/{tid}/post\|void` | Normal → PB others pool | ✅ | n/a | n/a |
| Transfer reversal | `POST /normal-accounts/{id}/transfers/{tid}/reverse`; post/void via `…/transfers/{reversal_id}/post\|void` | PB others pool → normal | ✅ | ❌ **at most one** | ✅ |
| PB withdrawal | `POST /pb-accounts/{id}/withdrawals` | Self pool → Withdrawal Settlement | ❌ single-phase | n/a | ❌ |
| Normal withdrawal | `POST /normal-accounts/{id}/withdrawals` | Normal → Withdrawal Settlement | ❌ single-phase | n/a | ❌ |
| **Deposit refund** | — | — | — | — | **❌ missing** |
| **PB → normal transfer** (other than reversal) | — | — | — | — | **❌ missing** |

**TigerBeetle transfer codes in use**

| Code | Used for |
|---|---|
| 100 / 101 | PB deposit / pending PB deposit |
| 110 / 111 | normal deposit / pending normal deposit |
| 200 | payment |
| 210 | payment refund (pending and posted) |
| 300 | PB withdrawal |
| 310 | normal withdrawal |
| 400 / 401 | transfer / pending transfer |
| 410 | transfer reversal (pending and posted) |

**Rows.** Refund-like rows keep the original's `type` and link to it with `reverses_transaction_id`: payment refunds stay `type='payment'`, reversals stay `type='transfer'`. Idempotency is unique on `(account_kind, account_id, idempotency_key)`, whatever the transaction type. `type`, `status` and `direction` are free `TEXT` columns.

### 1.4 Two-phase mechanics today

- `pending=true` creates a TigerBeetle pending transfer and a row with `status='pending'`.
- `post` commits it; `void` releases it.
- **Timeout:** optional per-request `timeout_seconds`, falling back to `PENDING_TIMEOUT_SECONDS` (default 1800, `crates/pba_service/src/config.rs:74-77`). TigerBeetle auto-voids the transfer, and the poller in `service/pending_timeout.rs` marks the rows `voided` by `correlation_id`.
- **Status vocabulary isn't uniform.** Deposits and transfers post to `posted`; payments and payment refunds post to `settled`.

### 1.5 Account status today

- `AccountStatus` is `Active | Frozen | Closed`, stored as `VARCHAR(10)` with no check constraint (`crates/pba_service/src/domain/account.rs:9-36`).
- The only check anywhere is `is_active()`. So Frozen and Closed behave the same: every new operation is rejected.
  - Call sites: `pb_deposit_service.rs:79`, `normal_deposit_service.rs:59`, `pb_payment_service.rs:107, 422`, `pb_withdrawal_service.rs:59`, `normal_withdrawal_service.rs:52`, `transfer_service.rs:113, 118, 545, 550`.
- Post and void of existing holds don't check status.
- `PATCH /pb-accounts/{id}/status` and `PATCH /normal-accounts/{id}/status` allow **any** transition (`pb_account_service.rs:63-71`, `normal_account_service.rs:53-60`). That includes Closed → Active, and closing an account that still holds money or open holds.
- The admin UI has Close / Freeze / Activate buttons with no confirmation (`templates/admin/account_detail.html:49-68`).

### 1.6 Known issues

| # | Where | Issue |
|---|---|---|
| K1 | `ledger_repo.rs:166-200, 538-556` | Balance reads ignore pending **debits**. Once holds exist, "balance" overstates what can be spent, and `PaymentSplit` picks splits that TigerBeetle then rejects. |
| K2 | `pb_payment_service.rs:273-306` | Payment-refund idempotency replay doesn't verify the request, and returns a 500 when the key belongs to another row type. |
| K3 | `pb_payment_service.rs:711` | `TbPendingAlreadyResolved` doesn't distinguish "already posted" from "already voided". A post that finds the transfer voided marks the rows `settled`. |
| K4 | TigerBeetle error mapping | Posting an expired pending transfer (`PendingTransferExpired`) returns a generic 500 instead of 409 `TransactionNotPending`. |
| K5 | `pb_withdrawal_service.rs:42`, `normal_withdrawal_service.rs:44` | Withdrawal idempotency replay returns any row with the same key, even a deposit, and doesn't compare the amount. |
| K6 | `pb_withdrawal_service.rs:65`, `normal_withdrawal_service.rs:58` | Withdrawal balance pre-check reads the posted balance without a lock and ignores holds. TigerBeetle still prevents overdrafts; a request that loses the race gets `422 InsufficientFunds` with a generic message and no `available`. |
| K7 | `api/handlers/pb.rs:76-77` | An unknown status on `PATCH /pb-accounts/{id}/status` returns a 500 `DatabaseError`. The normal-account handler correctly returns a validation error. |
| K8 | `transfer_service.rs` (reversal) | No row lock on the original transfer. Safe today only because of the at-most-one unique index. |
| K9 | Normal-account create | No idempotency; `holder_id` not unique; the TigerBeetle account is created before the PG row, so a crash in between leaves an orphan. `GET /normal-accounts` is unfiltered and unpaginated. |
| K10 | Smithy models | Some errors the server returns (account-not-active, transaction-not-found, insufficient-funds) aren't listed, so clients can't rely on the model for error codes. |
| K11 | Withdrawals | Single-phase and final; no id returned (response is `account_id`, `amount`, `gateway_ref`); no destination recorded. |

---

## 2. Operation model

### 2.1 Refund vs payout

| | Refund | Payout |
|---|---|---|
| Purpose | Undo a specific earlier transaction | Move money out, not tied to any transaction |
| Linked to an original | Yes, `reverses_transaction_id` | No |
| Credit side | Where the money came from (the original sentinel, the original normal account, or the pools) | Withdrawal Settlement (leaves PBA) or a normal account (stays in PBA) |
| Limit | Original − already refunded, **and** the balance | The balance only |

Why the credit sides differ: the funding sentinels then show money that came in net of undone mistakes, and Withdrawal Settlement shows money paid out. Reports stay readable without inspecting row metadata.

### 2.2 Money-out operations after this change

| Operation | Kind | Debit | Credit | Change |
|---|---|---|---|---|
| Payment refund | Refund | Merchant Settlement | Pools, self first | Exists; hardening only (C8) |
| Transfer reversal | Refund | PB others pool | Original normal account | Multiple partial (C4) |
| **Deposit refund** | Refund | The deposit's pool | The deposit's funding sentinel | **New** (C3) |
| PB withdrawal | Payout | Self pool | Withdrawal Settlement | Two-phase (C5) |
| Normal withdrawal | Payout | Normal account | Withdrawal Settlement | Two-phase (C5) |
| **PB → normal transfer** | Payout | Self or others pool (caller picks) | Any normal account | **New** (C6) |

All of them honour the status rules in C1 and use the common contract in §3.

---

## 3. Common two-phase contract

Applies to every operation in §2.2.

**Request fields:** `amount`, `pending` (default `false`), `timeout_seconds`, `idempotency_key`, `description`, `gateway_ref`.
- `pending=false` creates and posts in one call, so existing callers keep today's behaviour.
- `pending=true` places a hold, and returns an id to post or void.

**Lifecycle**
- `post` commits the hold; `void` releases it. Both are idempotent: posting an already-posted hold returns the posted row, voiding an already-voided hold returns the voided row.
- Posting a voided or expired hold → 409 `TransactionNotPending`. Voiding a posted hold → 409 `TransactionNotPending`.
- `timeout_seconds` falls back to `PENDING_TIMEOUT_SECONDS`. The existing poller handles expiry for any row type; no new worker.

**Idempotency**
- Same key, same operation, same account(s), same original (for refunds), same amount → return the existing row.
- Anything else with the same key → 409 `IdempotencyKeyConflict`.

**Recommended caller pattern** when real money moves outside PBA:
1. Place the hold (`pending=true`). It reserves the funds, so they can't be spent while the external movement runs.
2. Move the real money.
3. Post on success, void on failure.
4. If the hold expired before the external movement succeeded, re-debit with a new idempotency key and `pending=false`. If the balance is now short, the caller handles it.

---

## 4. Changes

### C1. Account status: `settling`, per-operation rules, close rules

**New status `settling`.** Fits the existing `VARCHAR(10)` column; no migration needed. Add it to `AccountStatus`, the Smithy enum and the admin UI.

**What each status allows.** Each leg of an operation checks its own account: the debited account must allow money out, the credited account must allow money in (or refunds in).

| Status | Money in (deposits, transfers in, PB → normal credits) | Spending (payments, normal → PB transfers) | Refunds in (payment refunds, reversal credits) | Money out (withdrawals, deposit refunds, reversal debits, PB → normal debits) | Post/void existing holds |
|---|---|---|---|---|---|
| Active | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Settling** | ❌ | ❌ | ✅ | ✅ | ✅ |
| Frozen | ❌ | ❌ | ❌ | ❌ | ✅ |
| Closed | ❌ | ❌ | ❌ | ❌ | ❌ |

Implementation: replace `is_active()` with `allows_money_in()`, `allows_spending()`, `allows_refund_in()` and `allows_money_out()`, and use the right one at each call site in §1.5. Keep the error codes `PbAccountNotActive` / `NormalAccountNotActive` (clients match on them), and name the status and the operation in the message.

**Transitions**

| From → To | Allowed |
|---|---|
| Active ↔ Settling, Active ↔ Frozen, Settling ↔ Frozen | ✅ |
| Any → Closed | ✅ if the close rules pass |
| Closed → anything | ❌ terminal |

**Close rules.** Zero posted balance and zero pending credits and debits, on both pools for a PB account. Otherwise 409 `AccountNotEmpty` or `AccountHasPendingTransactions`.

**Also:** an invalid transition → 409 `InvalidStatusTransition`; an unknown status string → 400 `ValidationError` (fixes K7); admin UI confirmation for Close and Freeze, and the reason shown when a close is refused.

### C2. Available balance

- Balance responses for PB pools and normal accounts gain `pending_debits` and `available = posted − pending_debits` (fixes K1).
- Use `available` in `PaymentSplit::calculate`, the transfer pre-check, the withdrawal pre-check (K6) and C6.

### C3. Deposit refund (new)

**Endpoints**
- `POST /pb-accounts/{account_id}/deposits/{deposit_id}/refund` → 201.
- `POST /pb-accounts/{account_id}/deposit-refunds/{refund_id}/post|void`. A separate path is recommended over reusing `/refunds/{id}`, because the payment-refund response carries payment-only required fields (`original_payment_id`, `amount_to_self`, `amount_to_others`).

**Body:** the common fields (§3).

**Validation, in one PG transaction**
1. Lock the deposit row (`SELECT … FOR UPDATE`).
2. The row must be `account_kind=pb`, `type=deposit`, `direction=inbound`, `status=posted`, `reverses_transaction_id IS NULL`.
3. `funding_type` must be `self` or `third_party`. Reject `trust` rows: they are the PB leg of a normal → PB transfer and are undone by the transfer reversal (`DepositNotRefundable`, reason `use_transfer_reversal`).
4. The PB account allows money out (C1).
5. `0 < amount ≤ deposit.amount − Σ(non-voided refunds of this deposit)`. Otherwise `RefundAmountInvalid` or `DepositFullyRefunded`.

**Ledger:** debit the deposit's pool (self or others), credit the deposit's funding sentinel (Self Funding Source or Third Party Funding Source). New code **150**, used for pending and posted, like 210 and 410. A short pool → TigerBeetle rejects → 422 `InsufficientFunds{available}`.

**Row:** `type=deposit`, `direction=outbound`, `pool` and `funding_type` copied from the deposit, `reverses_transaction_id = deposit.id`, `correlation_id = refund id`. The refund sum counts these rows with `status <> 'voided'`.

**Visible effects:** outbound deposit rows appear in transaction lists. Add the `type_label` "Deposit refund", and on the admin transaction detail page show the refund history with Post/Void buttons.

### C4. Multiple partial transfer reversals

1. Replace the at-most-one gate (`find_reversal_of` plus the unique index `uq_transactions_reverses_transfer`) with a `FOR UPDATE` lock on the original (fixes K8) and the check `Σ(non-voided reversals) + amount ≤ original`.
2. Migration: drop `uq_transactions_reverses_transfer`; keep the plain index on `reverses_transaction_id`.
3. Rename `TransferAlreadyReversed` to `TransferFullyReversed` (or keep the code string for compatibility). Add `remaining_reversible` to the response.
4. Status checks per C1: the PB side needs money out, the normal side refunds in.

### C5. Two-phase withdrawals (PB and normal)

- `pending` and `timeout_seconds` per §3, plus `POST /pb-accounts/{id}/withdrawals/{withdrawal_id}/post|void` and `POST /normal-accounts/{id}/withdrawals/{withdrawal_id}/post|void`.
- Codes 300 and 310 are used for pending and posted alike.
- The response returns `withdrawal_id` and `status` (fixes K11).
- Optional destination fields, stored for reconciliation: IFSC with a masked account number, or a VPA, plus a payout reference.
- Idempotency replay checks `type=withdrawal`, the account and the amount (fixes K5).
- Pre-check on the available balance (C2). TigerBeetle stays the final guard; return `InsufficientFunds{available}` in both paths.
- The account must allow money out (C1).
- The PB withdrawal stays **self pool only**. Others-pool money leaves through C6 or a reversal.

### C6. PB → normal transfer (new)

**Endpoints**
- `POST /pb-accounts/{account_id}/transfers` → 201.
- `POST /pb-accounts/{account_id}/transfers/{transfer_id}/post|void`.

**Body:** `destination_normal_account_id`, `pool` (`self` | `others`), `category` (optional free text), plus the common fields (§3).

**Validation**
- The PB account allows money out; the destination exists and allows money in (C1).
- `amount > 0`. No other limit: a short pool → TigerBeetle rejects → 422 `InsufficientFunds{available}`.
- No holder check and no link to an earlier transaction. `category` is stored for reporting and never interpreted.

**Ledger:** debit the chosen pool, credit the normal account. New code **420**, used for pending and posted.

**Rows:** two rows sharing a `correlation_id`. PB side `type=transfer`, `direction=outbound`, `pool=<pool>`; normal side `type=transfer`, `direction=inbound`. `category` on both. Idempotency replay checks the type, both accounts, the pool and the amount.

### C7. Idempotent normal-account create and holder lookup

- `CreateNormalAccount` accepts an `idempotency_key`. Same key with the same fields → the existing account; same key with different fields → 409.
- Optional free-text `label`, stored and returned, never interpreted.
- `GET /normal-accounts?holder_id=…` with pagination (fixes K9).
- Make create re-runnable: reuse the PG row and the TigerBeetle account if a previous attempt crashed between the two writes.

### C8. Hardening

Fix in the payment-refund code, and build the same way into C3–C6:
- Idempotency replay verifies the request (fixes K2; see §3).
- Split `TbPendingAlreadyResolved` into "already posted" and "already voided"; never mark a voided transfer `settled` (fixes K3).
- Map `PendingTransferExpired` to 409 `TransactionNotPending` (fixes K4).
- List every error the server returns in Smithy (fixes K10).

### C9. Model, SDK and rollout

- Smithy for C1, C3–C7; regenerate `pba_client` and the OpenAPI document; tag a release.
- Migration only for C4 (drop the unique index). No schema change for C1 (`VARCHAR(10)` already fits `settling`), C3, C5 or C6 (existing columns), or C7 beyond an optional unique index on the normal-account idempotency key and a `label` column.
- Feature flags if needed per operation.

---

## 5. API summary

| Method and path | Change |
|---|---|
| `PATCH /pb-accounts/{id}/status`, `PATCH /normal-accounts/{id}/status` | Accept `settling`; validate transitions and close rules (C1) |
| `GET /pb-accounts/{id}/balance`, `GET /normal-accounts/{id}/balance` | Add `pending_debits`, `available` (C2) |
| `POST /pb-accounts/{id}/deposits/{deposit_id}/refund` | **New** (C3) |
| `POST /pb-accounts/{id}/deposit-refunds/{refund_id}/post\|void` | **New** (C3) |
| `POST /normal-accounts/{id}/transfers/{tid}/reverse` | Multiple partial; `remaining_reversible` (C4) |
| `POST /pb-accounts/{id}/withdrawals`, `POST /normal-accounts/{id}/withdrawals` | `pending`, `timeout_seconds`, destination fields; returns `withdrawal_id`, `status` (C5) |
| `POST /pb-accounts/{id}/withdrawals/{wid}/post\|void`, `POST /normal-accounts/{id}/withdrawals/{wid}/post\|void` | **New** (C5) |
| `POST /pb-accounts/{id}/transfers` | **New** (C6) |
| `POST /pb-accounts/{id}/transfers/{tid}/post\|void` | **New** (C6) |
| `POST /normal-accounts` | `idempotency_key`, `label` (C7) |
| `GET /normal-accounts?holder_id=` | Filter and pagination (C7) |

## 6. Errors

| Code | Status | Raised by |
|---|---|---|
| `DepositNotRefundable` | 409 | C3: wrong type, status or funding type (`use_transfer_reversal` for trust rows) |
| `DepositFullyRefunded` | 409 | C3 |
| `RefundAmountInvalid` (existing) | 400 | C3: zero, negative, or above the remaining amount |
| `TransferFullyReversed` (or existing `TransferAlreadyReversed`) | 409 | C4 |
| `ReversalAmountInvalid` (existing) | 400 | C4 |
| `InsufficientFunds` (existing), now always with `available` | 422 | C3–C6 |
| `AccountNotEmpty`, `AccountHasPendingTransactions` | 409 | C1 close |
| `InvalidStatusTransition` | 409 | C1 |
| `IdempotencyKeyConflict` | 409 | All new and hardened operations |
| `TransactionNotPending` (existing) | 409 | Post or void of a resolved or expired hold (C8) |
| `PbAccountNotActive`, `NormalAccountNotActive` (existing) | 409 | C1 status rules; the message names the status |

## 7. Testing

New or updated BDD features, following `payment_refund*.feature` and `transfer_reversal*.feature`:

- **`account_status.feature`** (new): every cell of the C1 table, transitions, close refused with balance or holds, Closed is terminal, unknown status → 400.
- **`deposit_refund.feature`** (new): full, multiple partial, over-amount, zero, pool short, concurrent partials, pending → post/void, timeout, trust row rejected, settling allowed, frozen rejected, idempotency replay and conflict.
- **`transfer_reversal*.feature`**: replace the one-reversal assertions with multiple partial, over-amount and concurrent cases.
- **`withdrawals.feature`, `normal_account_lifecycle.feature`**: pending → post/void, timeout, returned id, destination stored, idempotency replay and conflict.
- **`pb_to_normal_transfer.feature`** (new): self pool, others pool, partial, repeated, pool short, concurrent, pending → post/void, timeout, settling source allowed, settling or frozen destination rejected.
- **`normal_account_lifecycle.feature`**: idempotent create, holder lookup, pagination.
- **Balance:** `available` and `pending_debits` with holds in place; `PaymentSplit` uses `available`.

## 8. Suggested order

1. C8 hardening and C2 available balance: the new operations build on both.
2. C1 status rules.
3. C3 deposit refund and C4 multiple partial reversals.
4. C5 two-phase withdrawals and C6 PB → normal transfer.
5. C7 normal-account create and lookup.
6. C9 Smithy, SDK, release.

## 9. Open questions

| # | Question | Default proposed |
|---|---|---|
| O1 | Undo a posted PB → normal transfer made by mistake? | Not in v1. Void covers the pending phase. |
| O2 | Transfers into a PB account always carry `funding_type=trust`. Should a generic ledger let the caller choose? | Leave as is for now. Revisit if another consumer needs it. |
| O3 | One TigerBeetle code for pending and posted (as 210, 410), or a separate pending code (as 101, 111, 401)? | One code, matching the newer refund-like operations. |
| O4 | Should `category` (C6) and `label` (C7) be free text or an enum? | Free text; PBA never interprets them. |
| O5 | Should Frozen still allow post/void of existing holds? | Yes, as today. |

## 10. References

| Topic | Location |
|---|---|
| Sentinels, ledger, codes | `crates/pba_service/src/repository/ledger_repo.rs:16-33, 60-92, 143-200, 400-535` |
| PB deposit, funding resolution | `crates/pba_service/src/service/pb_deposit_service.rs:46-278` |
| Normal deposit | `crates/pba_service/src/service/normal_deposit_service.rs` |
| Payment, payment refund | `crates/pba_service/src/service/pb_payment_service.rs:261-800`; split `crates/pba_service/src/domain/pool.rs:37-53` |
| Transfer, reversal | `crates/pba_service/src/service/transfer_service.rs:71-724` |
| Refund sums, locks | `crates/pba_service/src/repository/transaction_repo.rs:545-659` |
| Withdrawals | `crates/pba_service/src/service/{pb,normal}_withdrawal_service.rs`, `model/withdrawal.smithy`, `model/normal_account.smithy:190-215` |
| Pending timeout poller | `crates/pba_service/src/service/pending_timeout.rs` |
| Account status | `crates/pba_service/src/domain/account.rs:9-36`; `service/pb_account_service.rs:63-71`; `service/normal_account_service.rs:53-60`; `api/handlers/pb.rs:71-83` |
| Routes | `crates/pba_service/src/api/routes.rs` |
| Error mapping | `crates/pba_service/src/error.rs:128-168` |
| Migrations | `crates/pba_service/src/db/migrations/` (`20260530000001_payment_refund.sql`, `20260622000001_two_phase_reversal_uniqueness.sql`) |
| Admin account page | `templates/admin/account_detail.html:49-68` |
| Related designs | `docs/superpowers/specs/2026-05-21-transfer-reversal-design.md`, `2026-05-30-payment-refund-design.md`, `2026-06-22-two-phase-reversal-refund-design.md` |
