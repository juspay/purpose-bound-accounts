# Refunds, Payouts and Account Status — Implementation Plan (PR stack)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ship the PBA changes from the refunds/payouts/account-status design as a stack of 6 PRs. Each PR solves one or two flows and is green on its own.

**Architecture:** PR 1 lays the foundations every flow needs: safe post/void of holds, idempotency checks and typed errors. PR 2 adds available balance and account status (settling, transitions, close). PRs 3–6 each ship one refund or payout flow, API and admin UI together. The shared pieces (hold resolution, replay check, status predicates, available balance) are built once and reused by every later flow.

**Tech stack:** Rust, Axum, SQLx (PostgreSQL), TigerBeetle 0.16 (`tigerbeetle-unofficial` 0.14.28), Smithy model with the generated `pba_client` SDK, Askama admin templates, cucumber-rs API and UI end-to-end tests.

**Status:** Split and decisions approved (2026-12-11). D14 and D15 added (2026-12-13). PR 1 open as #50.
**Design:** `docs/superpowers/specs/2026-12-10-refunds-payouts-account-status-design.md` (defines the K and C codes used below)
**PR 1 step plan:** `docs/superpowers/plans/2026-12-11-pr1-foundations.md`

### How to read this plan

- This document fixes the split: what each PR solves, what it changes, how it is tested, and what it depends on.
- Each PR is built from a few commits, listed in review order. A reviewer can step through one commit at a time; each section's parts (A, B, C …) follow the same order.
- Before starting a PR, write a step-by-step TDD plan for that PR alone, with the code for each step: `docs/superpowers/plans/<date>-pr<N>-<name>.md`. Writing it just before the PR keeps it in line with the code merged so far.
- The decisions are in §4. Each PR section names the decisions it depends on.

---

## 1. The stack at a glance

| # | PR | Flows it solves | Main changes | Migration | Depends on | Size |
|---|---|---|---|---|---|---|
| 1 | Safe holds, idempotency and typed errors | Retrying or timing out a refund or reversal never corrupts rows or returns a 500 (K2, K3, K4). SDK clients match error types (K10). | One hold-resolution helper for every post/void; replay check with `IdempotencyKeyConflict`; `x-amzn-errortype` header and complete Smithy error lists | — | — | L |
| 2 | Holds that match TigerBeetle, available balance and account status | A refund's legs post or void together. The timeout poller records what TigerBeetle did. Pause an account while money moves out. Close it only when empty. (D14, D15, C1, K1, K6, K7) | Linked post/void of multi-leg holds; poller resolves through TigerBeetle; `available` balances; `settling` status and per-operation rules; transition table; race-free close; admin status controls | — | 1 | XL |
| 3 | Partial transfer reversals | Reverse a normal → PB transfer in parts, more than once (C4, K8) | Drop the unique index; lock and sum; `remaining_reversible`; admin lists every reversal | 1 | 1, 2 | M |
| 4 | Deposit refunds | Refund a posted deposit to its funding source, in parts, more than once (C3) | New endpoints, code 150; admin refund form; admin Post/Void by row type | — | 1, 2, 3 | L |
| 5 | Two-phase withdrawals | Withdraw self-pool money, or normal-account money, to a bank behind a hold (C5) | `pending`, post/void, id and status returned, destination stored, for PB and normal accounts; admin forms | 1 | 1, 2, 4 | L |
| 6 | PB → normal transfer | Move money from either pool to a normal account; create that normal account on demand (C6, C7, K9) | Idempotent normal-account create and holder lookup; new transfer endpoints, code 420, `category`; admin form | 2 | 1, 2, 4 | XL |

Size, counting hand-written lines only (generated SDK and OpenAPI excluded): **M** 300–700, **L** 700–1,200, **XL** over 1,200.

**Order.** The stack is linear: each branch starts from the previous one.
- PRs 5 and 6 need PR 4 only for the admin Post/Void dispatch.
- PRs 5 and 6 can't be built side by side: both add columns to `TransactionRecord` and to every `SELECT` list in `transaction_repo.rs`, so they would conflict.
- If payouts become more urgent than refunds, PRs 5 and 6 can move ahead of 3 and 4. The admin dispatch then moves into PR 5.

**Release points.** Tag a `pba_client` release after PR 4 (all refunds ready) and after PR 6 (all payouts ready), so clients can start using refunds before payouts land.

---

## 2. How the stack works

- **Branches.** `pba-stack/1-foundations`, `pba-stack/2-account-status`, `pba-stack/3-partial-reversals`, `pba-stack/4-deposit-refunds`, `pba-stack/5-withdrawals`, `pba-stack/6-pb-to-normal`. PR 1 targets `main`; PR N targets PR N−1's branch.
- **Green on its own.** Every PR passes `just fmt-check`, `just lint`, `just test` and `just api-e2e`. A PR that touches admin templates also passes `just ui-e2e`. A PR that touches `model/` also passes `just smithy-validate`.
- **Commits.**
  - Conventional commits (`feat(service):`, `fix(ledger):`, `test(e2e):`, `chore(sdk):`), in TDD order.
  - Every commit compiles; the full suite passes on the PR's last commit.
- **Generated code in its own commit.** `just smithy-build` regenerates `crates/pba_client/` and `crates/pba_service/src/api/openapi.json`. Each commit that changes `model/` is followed by a `chore(sdk): regenerate pba_client` commit, so reviewers can skip the generated output.
- **Squash merges.** After PR N merges into `main`, rebase the next branch onto `main` and retarget its PR:
  ```bash
  git fetch origin
  git rebase --onto origin/main pba-stack/<N-branch> pba-stack/<N+1-branch>
  git push --force-with-lease
  gh pr edit <N+1 PR number> --base main
  ```
  The `gh-stack` extension can do the same if the team prefers it.
- **README.** Each PR that adds or changes an endpoint updates the endpoint table in `README.md`.
- **Compatibility.** Every new request field is optional, and `pending` defaults to `false`, so existing callers keep today's behaviour. The only intentional behaviour changes:
  - PR 1 returns 200 instead of 409 when a deposit post or void is repeated (D13), and 404 when a transfer leg is posted or voided through a deposit endpoint.
  - PR 2 records a timed-out hold as posted when TigerBeetle posted it (today the poller marks it `voided`), and leaves rows `pending` while TigerBeetle can't be reached (today it voids them anyway) (D15).
  - PR 2 refuses post and void of holds on a Closed account (allowed today).
  - PR 2 refuses invalid status transitions and closing an account that isn't empty.
  - PR 3 renames one error code (D2).
  - PR 3 lets a retried reversal without an idempotency key make a second partial reversal while any amount is left.
  - PR 4 lists a deposit refund as a `deposit` row with `direction: outbound`, so a total of money in must count `direction: inbound` rows.
  - PR 5 answers 422 `IdempotencyKeyConflict` when a withdrawal's key comes with a different request. Before, it returned the old row. It also refuses `timeout_seconds` without `pending` with a 400.
  - PR 6 answers `GET /normal-accounts` with the object the model declares, `{accounts, total, offset, limit}`, instead of a bare array (decision 1 of its plan). Callers that read the raw JSON must read `accounts`. The list is now paged: 50 accounts by default and at most 100 a page, so a caller that relied on getting every account in one answer must page with `offset` until `total`.
  - PR 6 makes the normal-account transfer post and void routes (`/normal-accounts/{id}/transfers/{tid}/post|void`) refuse, with 404 `TransactionNotFound`, a PB account's rows (a PB account id put in the path) and both legs of a transfer from a PB account to a normal account. They still take a normal → PB transfer's and a reversal's normal-side row.

---

## 3. Shared building blocks

Built once and reused, so each flow PR stays focused on its flow.

| Building block | Where | Introduced | Used by |
|---|---|---|---|
| `AppError::smithy_error_type()` and the `x-amzn-errortype` header; the `error_kind()` test helper | `error.rs`, `tests/e2e.rs` | PR 1 | Every later PR adds its new errors to the mapping |
| `HoldAction`, `HoldResolution`, `resolve_hold()`, `plan_hold_update()` | new `service/hold.rs` | PR 1 | 3, 4, 5, 6 |
| `IdempotencyKeyConflict`, `ReplayFingerprint`, `check_replay()` | new `service/idempotency.rs` | PR 1 | 3, 4, 5, 6 |
| `resolve_holds()` (several TigerBeetle holds as one linked batch), `TransactionType::posted_status()` | `service/hold.rs`, `domain/transaction.rs` | PR 2 | the poller; any later hold with more than one TigerBeetle transfer |
| `available` balances (`PoolBalance::available_self/others/total`, `SingleBalance::available`) | `domain/pool.rs`, `repository/ledger_repo.rs` | PR 2 | 4, 5, 6 |
| `AccountStatus::allows_money_in/spending/refund_in/money_out/hold_resolution`, `can_transition_to()` | `domain/account.rs` | PR 2 | 3, 4, 5, 6 |
| `sum_reversals_of_in_tx()` (any type, `status <> 'voided'`), `get_by_id_for_update()` | `repository/transaction_repo.rs` | PR 3 | 4 |
| Admin `post_transaction` / `void_transaction` dispatch by row type: `HoldKind` (which rows, `admin/hold_kind.rs`) and `resolve` (which service, `admin/transaction_actions.rs`); `render` and `prefixed` for admin pages in `admin/page.rs` | `admin/hold_kind.rs`, `admin/transaction_actions.rs` | PR 4 | 5, 6 |
| `Destination`, `WithdrawalResult` | new `service/withdrawal_common.rs` | PR 5 | 5 (PB and normal) |

**Every new or changed money-out operation (PRs 3–6) follows the same rules:**
1. **`pending`:** defaults to `false`. With `pending=true`, the row stores `timeout_seconds` (falling back to `PENDING_TIMEOUT_SECONDS`) and a `correlation_id`, so the existing poller in `service/pending_timeout.rs` expires it with no new worker. From PR 2 the poller asks TigerBeetle, so it needs the row's `tb_transfer_id` (D15).
2. **Post and void:** go through `resolve_hold()` (or `resolve_holds()` when the hold has more than one TigerBeetle transfer, D14) and `plan_hold_update()`. The rows are locked first (`find_by_correlation_id_for_update`, as `resolve_refund` does today). Posting a posted hold, or voiding a voided one, returns the row with 200; the opposite returns 409 `TransactionNotPending`.
3. **Replays:** go through `check_replay()`.
4. **Status:** the debited account must pass `allows_money_out()`; the credited account must pass `allows_money_in()` or `allows_refund_in()`.
5. **Insufficient funds:** a short balance returns `InsufficientFunds` with `available` filled in.
6. **TigerBeetle codes:** one code for pending and posted, like 210 and 410 (spec O3).
7. **Smithy:** the operation's model lists every error it can return, and its errors are added to `smithy_error_type()`.
8. **Admin:** the flow's admin form and Post/Void ship in the same PR, as its last commit (D9).

---

## 4. Decisions

Approved on 2026-12-11. D14 and D15 were added on 2026-12-13, from the open questions on PR 1.

| # | Question | Decision | PR |
|---|---|---|---|
| D1 | Status a hold moves to on post | Deposit refunds and PB → normal transfers post to `posted`, like their families (deposits, transfers). Withdrawals keep `settled`, matching existing withdrawal rows, so no data change. | 4, 5, 6 |
| D2 | Rename `TransferAlreadyReversed` | Rename to `TransferFullyReversed`, since partial reversals become normal. A client that matches the old code must switch to the new one; the release notes say so. | 3 |
| D3 | Void of an expired hold | Return 200 with the row `voided`: that's the state the caller asked for. Post of an expired hold → 409 `TransactionNotPending`. | 1 |
| D4 | Where withdrawal destinations are stored | New nullable columns `destination_ifsc`, `destination_account_masked`, `destination_vpa`. The payout reference uses the existing `gateway_ref`. *Corrects the spec, which assumed no schema change.* | 5 |
| D5 | Where `category` (PB → normal) is stored | New nullable column `category`. *Corrects the spec, which assumed no schema change.* | 6 |
| D6 | Others-pool money leaving PBA | PB → normal transfer, then normal withdrawal, lets others-pool money reach a bank. `README.md` and `WHAT.md` say the others pool is "never withdrawn". The rule changes; PR 6 updates both docs. | 6 |
| D7 | Idempotency checks on deposits, payments and normal → PB transfers | Out of this stack. They keep today's replay behaviour; follow-up PR later. | — |
| D8 | When typed errors land | First commits of PR 1, so every later test asserts error types through the SDK instead of matching debug strings. | 1 |
| D9 | Admin UI placement | Each flow's admin UI ships in the same PR as its API, as the PR's last commit, so reviewers can read the API first. | 2–6 |
| D10 | Order of writes in normal-account create | PG row first (holding the idempotency key), then the TigerBeetle account. A retry with the same key reuses the row and treats TigerBeetle's "exists" as success. | 6 |
| D11 | How close is made race-free | After the balance checks pass, close the TigerBeetle account(s) with a pending closing transfer (TigerBeetle 0.16 supports `CLOSING_DEBIT`), re-check the balances, then write `closed`. Once closed, TigerBeetle rejects any late transfer. If the re-check fails, void the closing transfer, which reopens the account. | 2 |
| D12 | How new columns get written | Small setters (`set_destination_in_tx`, `set_category_in_tx`) instead of adding parameters to `insert_in_tx`, which already takes 20 positional arguments. This keeps the diffs small; a builder refactor can follow later. | 5, 6 |
| D13 | Repeating a deposit post or void | Return 200 with the row, like transfers and refunds (today 409). Needed so a void after expiry (D3) gets the same answer whether the timeout poller or the request records the expiry first. Added while planning PR 1. | 1 |
| D14 | Posting or voiding a hold made of several TigerBeetle transfers (a payment refund split across both pools) | Send the legs as one linked TigerBeetle batch, so they all apply or none do. Today each leg is a separate call, so a post that straddles the timeout can settle one leg while the other expires, leaving the refund half applied. If a leg can't go the requested way, void every leg still pending, so no leg is ever posted on its own. | 2 |
| D15 | How the timeout poller records an expiry | Void through TigerBeetle and write the state it reports, as the post/void endpoints do. Today the poller writes `voided` from its own clock, so a hold TigerBeetle posted whose PG write was lost (a crash after TigerBeetle answered) ends up `voided` while the money has moved. If TigerBeetle can't be reached, the rows stay `pending` until the next cycle. | 2 |

---

## 5. PR details

Paths are relative to `crates/pba_service/` unless they start with `model/`, `README.md` or `WHAT.md`.

---

### PR 1 — Safe holds, idempotency and typed errors

**Branch:** `pba-stack/1-foundations` · **Depends on:** — · **Size:** L (part A is mostly Smithy) · **Decisions:** D3, D7, D8, D13

**Solves**
- **Safe retries and timeouts.** Posting, voiding or retrying a hold, refund or reversal is safe:
  - the rows always match TigerBeetle;
  - an expired hold gets a clear answer instead of a 500;
  - the same key with the same request returns the first result; the same key with a different request gets 422, so a client bug that reuses a key fails loudly.
- **Typed errors.** SDK clients get a typed error for every error the server returns, so they can match error types instead of strings.

**Commits, in review order**
1. `feat(api): typed error header and complete Smithy error lists` (A), then `chore(sdk)`
2. `test(e2e): assert error types through the SDK` (A)
3. `fix(ledger): tell posted, voided and expired holds apart` (B)
4. `fix(service): resolve every post and void through one helper` (B)
5. `feat(service): check idempotency key replays on refunds and reversals` (C), then `chore(sdk)`

#### A. Typed errors

**Today**
- The server's error body is `{ "error": "...", "message": "..." }`.
- The SDK (restJson1) reads the error type from the `x-amzn-errortype` header or the body's `code` / `__type` fields (`crates/pba_client/src/json_errors.rs:49-86`). So every error reaches clients as "unhandled".
- The e2e steps work around this by matching debug strings (`tests/steps/payment_steps.rs:344`, `classify_refund_error`).
- Many operations don't list the errors they return. The transfer operations list only `AccountNotFoundError`, and reversal errors have no Smithy shapes at all (K10).

**Changes**
- **`src/error.rs`:**
  - `fn smithy_error_type(&self) -> &'static str` maps each `AppError` to a Smithy shape name;
  - `IntoResponse` sets `x-amzn-errortype` to that name;
  - the JSON body is unchanged, so clients that parse it keep working.

  | `AppError` | Smithy shape |
  |---|---|
  | `PbAccountNotFound`, `NormalAccountNotFound` | `AccountNotFoundError` |
  | `PbAccountNotActive`, `NormalAccountNotActive` | `AccountNotActiveError` |
  | `PurposeTypeNotFound` | `PurposeTypeNotFoundError` |
  | `InsufficientFunds`, `ExceedsBalance` | `InsufficientFundsError` |
  | `InvalidMcc` | `InvalidMccError` |
  | `TransactionNotFound` | `TransactionNotFoundError` |
  | `TransactionNotPending`, `TbPending*` | `TransactionNotPendingError` |
  | `RefundNotRefundable`, `RefundAmountInvalid`, `PaymentFullyRefunded` | same names + `Error` |
  | `TransferNotReversible`, `TransferAlreadyReversed`, `ReversalAmountInvalid` | same names + `Error` (**new shapes**) |
  | `FundingTypeRequired`, `TrustDepositRequiresTransfer` | same names + `Error` (**new shapes**) |
  | `IdempotencyKeyConflict` (added in part C) | `IdempotencyKeyConflictError` |
  | `Validation` | `ValidationError` (**new**, client) |
  | `Unauthorized`, `Forbidden` | `UnauthorizedError`, `ForbiddenError` (**new**) |
  | `DatabaseError`, `TigerBeetleError` | `InternalServerError` (**new**, `@error("server")`) |

- **`model/*.smithy`:**
  - every operation lists every shape its handler can return;
  - deposit post/void keep `DepositNotFoundError` and `DepositNotPendingError` for compatibility, and add `TransactionNotFoundError` and `TransactionNotPendingError`, which the server actually returns.
- **Test helpers:**
  - a new `error_kind()` in `tests/e2e.rs` reads `ProvideErrorMetadata::code()` from the SDK error;
  - it replaces `classify_refund_error` and the inline `contains("409")` checks;
  - feature assertions change where the shape name differs from today's string, for example `PbAccountNotActive` → `AccountNotActive`.

#### B. Safe post and void of holds

**Today**
- `src/repository/ledger_repo.rs:744-761`, `classify_pending_resolution_error`:
  - "already posted" and "already voided" are merged into `TbPendingAlreadyResolved`;
  - `PendingTransferExpired` falls through to `TigerBeetleError`, which is a 500.
- `src/service/pb_payment_service.rs:693-728`, `resolve_refund`:
  - accepts either "already" error, then writes the requested status;
  - so a post that finds the hold voided (TigerBeetle voided, PG still `pending` after a crash) marks the rows `settled` (K3).
- **Other post/void paths:** `src/service/pb_deposit_service.rs:198-251`, `src/service/normal_deposit_service.rs:166-205`, `src/service/transfer_service.rs:268-430`.
  - An expired hold returns a 500 (K4).
  - The row stays `pending` until the poller runs.

**Changes**
- **`src/error.rs`:** replace `TbPendingAlreadyResolved` with `PendingAlreadyPosted`, `PendingAlreadyVoided` and `PendingExpired`. They are internal; if one escapes, it maps to 409 `TransactionNotPending`.
- **`src/repository/ledger_repo.rs`:** move the kind → error mapping into a pure function `map_pending_resolution_kind(kind: CreateTransferErrorKind) -> Option<AppError>`, which also handles `PendingTransferExpired`. `classify_pending_resolution_error` calls it.
- **New `src/service/hold.rs`:**
  ```rust
  pub enum HoldAction { Post, Void }

  pub enum HoldResolution {
      Applied,                         // TigerBeetle did what was asked
      AlreadyApplied,                  // already in the requested state (retry after a crash)
      Opposite,                        // already posted when asked to void, or the reverse
      Expired,                         // TigerBeetle timed the hold out; funds released
  }

  /// Calls TigerBeetle and folds the "already …" and "expired" errors into a resolution.
  pub async fn resolve_hold(
      ledger: &LedgerRepo, tb_transfer_id: u128, action: HoldAction,
  ) -> Result<HoldResolution, AppError>;

  pub struct HoldUpdate { pub row_status: TransactionStatus, pub conflict: bool }

  /// Pure: what to write to PG and whether to answer 409.
  /// `posted_status` is `Settled` for the payment family, `Posted` otherwise.
  pub fn plan_hold_update(
      action: HoldAction, resolution: &HoldResolution, posted_status: TransactionStatus,
  ) -> HoldUpdate;
  ```

  | Asked | TigerBeetle says | Rows become | Response |
  |---|---|---|---|
  | Post | applied / already posted | posted (or `settled`) | 200 |
  | Post | already voided | `voided` | 409 `TransactionNotPending` |
  | Post | expired | `voided` | 409 `TransactionNotPending` |
  | Void | applied / already voided | `voided` | 200 |
  | Void | already posted | posted (or `settled`) | 409 `TransactionNotPending` |
  | Void | expired | `voided` | 200 (D3) |

- **Use the helper in:**
  - `resolve_refund`, per leg: when legs disagree, each row takes its own TigerBeetle state;
  - `post_deposit` and `void_deposit` (PB and normal), which also refuse rows that aren't deposits (today a transfer leg can be posted through them);
  - `post_transfer` and `void_transfer`.

  A row already in the requested state answers 200 without calling TigerBeetle; a row in the other final state answers 409. For deposits, a repeat returns 200 instead of today's 409 (D13).

  Every update writes the state TigerBeetle reports, with no `status = 'pending'` guard. A guard would leave a row `voided` when the poller ran a moment before TigerBeetle accepted a post.

#### C. Idempotency key checks

**Today**
- `src/repository/transaction_repo.rs:272-296` finds any row with the key on the account, whatever its type.
- `src/service/pb_payment_service.rs:273-335`, refund replay:
  - returns the earlier refund even if the original or the amount differs;
  - if the key belongs to a deposit or payment, it fails with `DatabaseError` (a 500).
- `src/service/transfer_service.rs:443-471`: the reversal replay has the same gap.

**Changes**
- **`src/error.rs`:** `IdempotencyKeyConflict(String)` → 422, code `IdempotencyKeyConflict`. The message names the key and the field that differs.
- **New `src/service/idempotency.rs`:**
  ```rust
  pub struct ReplayFingerprint {
      pub transaction_type: TransactionType,
      pub account_kind: AccountKind,
      pub account_id: Uuid,
      pub reference: Option<Uuid>,             // refunds: the original transaction
      pub amount: u64,                         // multi-leg: sum of the legs
      pub extra: Vec<(&'static str, String)>,  // pool, destination, category …
  }

  /// Ok if equal; otherwise IdempotencyKeyConflict naming the first differing field.
  pub fn check_replay(
      stored: &ReplayFingerprint, requested: &ReplayFingerprint, key: &str,
  ) -> Result<(), AppError>;
  ```
  `description`, `gateway_ref`, `pending` and `timeout_seconds` are not compared.
- **`refund_payment`:** on a key hit, build the stored fingerprint from the refund rows (`reference` = the original payment id from the `reverses_transaction_id` link) and compare. A row that isn't a refund → 409, never a 500. The replay check moves under the existing row lock on the original payment, so concurrent retries with one key get one refund instead of a 500 from the unique index.
- **`reverse_transfer`:** the same, with `reference` = the original transfer.
- **Smithy:** add `IdempotencyKeyConflictError` to `model/common.smithy` and list it on `RefundPBAccountPayment` and `ReverseNormalAccountTransfer`.

**Tests**
- **Unit:**
  - `error.rs`: every variant has a header value equal to a shape that exists in the model. The mapping is an exhaustive `match`, so adding a variant without a mapping fails to compile.
  - `service/hold.rs`: all six rows of the hold table.
  - `ledger_repo.rs`: `map_pending_resolution_kind` for already posted, already voided, expired, and an unrelated kind.
  - `service/idempotency.rs`: equal; each field different; `extra` differing.
- **New `tests/features/hold_expiry.feature`.** A pending refund, a pending deposit and a pending transfer, each with `timeout_seconds = 1`:
  - after 2 seconds, post → 409 `TransactionNotPending`, row `voided`, balances unchanged;
  - void → 200, row `voided`;
  - the scenarios pass whether the poller or the request voids the row first.
- **`payment_refund.feature` and `transfer_reversal.feature`**, each:
  - same key and different amount → 422 `IdempotencyKeyConflict`;
  - same key and different original → 422;
  - a key already used by a deposit on the account → 409;
  - the existing replay scenario still returns the same row.
- **Existing features** all stay green, now asserting through `error_kind()`.

**Not in this PR:** status checks on post/void (PR 2); posting or voiding a refund's legs as one batch (PR 2, D14); a poller that asks TigerBeetle (PR 2, D15); idempotency for deposits, payments and normal → PB transfers (D7); concurrent reversals with one key (PR 3, under its new row lock).

**Review focus**
- Header values match the shape names exactly; nothing changes in the JSON body.
- No path writes a status TigerBeetle doesn't have.
- Every row update writes the state TigerBeetle reported.

---

### PR 2 — Holds that match TigerBeetle, available balance and account status

**Branch:** `pba-stack/2-account-status` · **Depends on:** 1 · **Size:** XL (part A is about 400 lines; parts B–E as planned) · **Decisions:** D11, D14, D15

**Solves**
- **Holds that always match TigerBeetle.**
  - A refund split across both pools posts or voids as one unit, never half (D14).
  - The timeout poller records what TigerBeetle did. A hold TigerBeetle posted is never marked `voided` (D15).
- **Pause an account while money moves out.**
  - No new money in, no spending; refunds, payouts and post/void of holds still work.
  - Balances show what can really be spent while holds are open, so open holds no longer make payments fail.
- **Close only when empty.** Status changes follow a fixed set of transitions, and an account can only be closed when it holds no money and no holds. Closed is final.

**Commits, in review order**
1. `docs: plan for PR 2` (the step plan, and D14/D15 in this stack plan)
2. `fix(service): post and void a refund's legs as one linked batch` (A)
3. `fix(service): the timeout poller records what TigerBeetle reports` (A)
4. `feat(ledger): available balance` (B), then `chore(sdk)`
5. `feat(domain): settling status and per-operation rules` (C), then `chore(sdk)`
6. `feat(service): status transitions and race-free close` (D), then `chore(sdk)`
7. `feat(admin): available balance, settling controls and close confirmation` (E)

#### A. Holds that always match TigerBeetle

**Today**
- **Refund legs one at a time.** `resolve_refund_legs` (`src/service/pb_payment_service.rs`) posts or voids a two-leg refund with one TigerBeetle call per leg.
  - A post that straddles the timeout can settle one leg and find the other expired.
  - The refund is then half applied: rows `settled` and `voided`, answer 409.
  - The legs were created as one linked batch, but they are resolved separately.
- **The poller trusts its own clock.** `src/service/pending_timeout.rs` marks timed-out rows `voided` in PG without asking TigerBeetle.
  - Suppose TigerBeetle posted a hold but the PG write was lost (a crash after TigerBeetle answered). The row still says `pending`, so once the timeout passes, the poller marks it `voided` while the money has moved.
  - From then on every post answers 409, so the caller concludes the money didn't move.
  - It also voids rows while TigerBeetle is down.

**Changes**
- **D14 — `src/repository/ledger_repo.rs`:**
  - New `resolve_pending_transfers_linked(ids: &[u128], action) -> Result<Vec<Option<CreateTransferErrorKind>>, AppError>`.
  - It sends one batch, with every event but the last flagged `LINKED`, each carrying `POST_PENDING_TRANSFER` or `VOID_PENDING_TRANSFER`.
  - It returns each event's own error. `LinkedEventFailed` means "not applied because another event in the chain failed".
- **D14 — `src/service/hold.rs`:** a `LedgerRepo` method, `resolve_holds(&self, ids, action) -> Result<Vec<HoldResolution>, AppError>`.
  1. One id: same as `resolve_hold`.
  2. Several ids: send the linked batch. If it succeeds, every leg is `Applied`.
  3. If it fails, map each leg's own error with `resolution_from_error`. Legs that are already in the requested state are done, and so are expired legs on a void. Resend the batch for the rest.
  4. If any leg went the other way, or expired before a post, void every leg still pending in one linked batch, so no leg is posted alone.

  Put the decision for steps 3–4 in a pure function, `plan_linked_retry(action, per_leg_errors)`, so it can be unit-tested. Both legs are created in one linked batch with the same timeout, so they expire together; step 4 mostly covers refunds left half resolved before this change.
- **`resolve_refund_legs`:**
  - calls `resolve_holds` once with the refund's pending legs;
  - each row takes its own leg's resolution through `plan_hold_update`;
  - the "legs ended in different states" warning stays, for older refunds;
  - the "Known limitation" doc comment goes.
- **D15 — `src/domain/transaction.rs`:** `TransactionType::posted_status()` returns `Settled` for `Payment` and `Withdrawal` and `Posted` for `Deposit` and `Transfer`, the split the services use today. Payment refunds are `Payment` rows.
- **D15 — `src/service/pending_timeout.rs`:** the poller gets the `LedgerRepo`. For each timed-out group (one row, or the rows sharing a `correlation_id`), it:
  1. locks the group's rows with `FOR UPDATE SKIP LOCKED`, so a refund request resolving the same hold goes first and the poller tries again next cycle. Only refund post and void lock their rows; a deposit or transfer request in flight isn't seen (see 3). Rows that are no longer `pending` are skipped.
  2. voids the group's distinct non-zero `tb_transfer_id`s through `resolve_holds`;
  3. writes `plan_hold_update(Void, resolution, row.transaction_type.posted_status())` to each row:
     - expired, applied or already voided → `voided`;
     - already posted → the posted status, logged at `warn` with the ids: a lost PG write being repaired, or a deposit or transfer post request still writing the same status.
  4. leaves the rows `pending` if TigerBeetle doesn't answer, and tries again next cycle.
  - A pending row with `tb_transfer_id = 0` has no hold to void. Nothing can post it through the API, and any TigerBeetle transfer made for it expires on its own, so it is voided in PG with a warning.
  - The poller makes no account-status check. An expiry is TigerBeetle's decision; `allows_hold_resolution()` (part C) applies to callers.
- **`src/repository/transaction_repo.rs`:**
  - `lock_pending_group_in_tx(tx, id, correlation_id)` returns the locked rows;
  - `void_if_pending` and `void_pending_by_correlation` go once nothing uses them.

**Tests (A)**
- **Unit:**
  - `plan_linked_retry`: all applied; one leg already applied; one leg expired on a post (void the rest); one leg expired on a void (done); one leg posted on a void;
  - `posted_status()` for every type.
- **`hold_expiry.feature`:**
  - the existing two-leg refund post after the timeout still gives 409 with both legs `voided`;
  - new: a pending deposit, transfer or two-leg refund is posted, then its rows are put back to `pending` with a 1-second timeout (the DB step from PR 1). After 2 seconds the poller has recorded it as posted (`posted`, or `settled` for the refund legs), not `voided`, and the balances still include the money.
- **`payment_refund.feature`:** a two-leg pending refund posted in time settles both legs (exists; stays green).

#### B. Available balance

**Today**
- `src/repository/ledger_repo.rs:166-204` (`get_balance`) and `:538-556` (`get_single_balance`) read posted balances and pending credits, but ignore pending debits (K1).
- `PaymentSplit::calculate` (`src/domain/pool.rs:37-53`) splits on posted balances. With a hold on the others pool, it picks an others amount that TigerBeetle then rejects.
- The withdrawal pre-checks read posted balances (K6).
- `reverse_transfer` reports `available` as the posted balance (`transfer_service.rs:675-689`).

**Changes**
- **`src/domain/pool.rs`:** `PoolBalance` gains `pending_debits_self` and `pending_debits_others`, plus `available_self()`, `available_others()` and `available_total()` (posted − pending debits, saturating).
- **`src/repository/ledger_repo.rs`:**
  - `get_balance` fills the new fields from `debits_pending`;
  - `SingleBalance` gains `pending_debits` and `available()`.
- **`PaymentSplit::calculate`:** uses the available balances.
- **`InsufficientFunds`:** the withdrawal pre-checks (both services) and `reverse_transfer` use and report `available`.
- **API (`src/api/dto.rs`):**
  - `BalanceResponse` adds `pending_debits_self`, `pending_debits_others`, `available_self`, `available_others` and `available_total`;
  - `NormalAccountBalanceResponse` adds `pending_debits` and `available`;
  - the handlers fill them.
- **Smithy:** the outputs of `GetPBAccountBalance`, `GetBalance` (legacy, same handler) and `GetNormalAccountBalance` gain the fields.

#### C. Settling status and per-operation rules

**Today**
- `AccountStatus` is `Active | Frozen | Closed` (`src/domain/account.rs:9-36`). Only `is_active()` exists, so Frozen behaves like Closed.
- Post and void don't check status.
- An unknown status on `PATCH /pb-accounts/{id}/status` returns a 500 (`src/api/handlers/pb.rs:71-83`, K7).

**Changes**
- **`src/domain/account.rs`:**
  - add `Settling` (`"settling"`; fits the existing `VARCHAR(10)`, no migration);
  - replace `is_active()` with:

  | Predicate | Active | Settling | Frozen | Closed |
  |---|---|---|---|---|
  | `allows_money_in()` | ✅ | ❌ | ❌ | ❌ |
  | `allows_spending()` | ✅ | ❌ | ❌ | ❌ |
  | `allows_refund_in()` | ✅ | ✅ | ❌ | ❌ |
  | `allows_money_out()` | ✅ | ✅ | ❌ | ❌ |
  | `allows_hold_resolution()` | ✅ | ✅ | ✅ | ❌ |

- **The 10 call sites:**

  | Call site | Operation | Check |
  |---|---|---|
  | `pb_deposit_service.rs:79` | PB deposit | `allows_money_in` |
  | `normal_deposit_service.rs:59` | Normal deposit | `allows_money_in` |
  | `pb_payment_service.rs:107` | Payment | `allows_spending` |
  | `pb_payment_service.rs:422` | Payment refund | `allows_refund_in` |
  | `pb_withdrawal_service.rs:59` | PB withdrawal | `allows_money_out` |
  | `normal_withdrawal_service.rs:52` | Normal withdrawal | `allows_money_out` |
  | `transfer_service.rs:113` | Transfer: normal source | `allows_spending` |
  | `transfer_service.rs:118` | Transfer: PB destination | `allows_money_in` |
  | `transfer_service.rs:545` | Reversal: normal account credited | `allows_refund_in` |
  | `transfer_service.rs:550` | Reversal: PB account debited | `allows_money_out` |

- **Post and void** of deposits, transfers and refunds check `allows_hold_resolution()` on the account.
- **Error messages** keep the codes `PbAccountNotActive` / `NormalAccountNotActive` and name the status and the operation, for example "account is settling: deposits are not allowed".
- **K7:** an unknown status string → 400 `ValidationError` on both PATCH handlers.
- **Smithy:** the account status enum gains `SETTLING`.

#### D. Status transitions and close

**Today**
- `pb_account_service.rs:63-71` and `normal_account_service.rs:53-60` allow any transition. That includes Closed → Active, and closing an account that still holds money.

**Changes**
- **`src/domain/account.rs`:** `can_transition_to(to)`:
  - Active ↔ Settling ↔ Frozen, plus Active ↔ Frozen;
  - any non-closed status → Closed;
  - nothing out of Closed;
  - the same status → no-op 200.
- **New errors:**
  - `InvalidStatusTransition { from, to }` → 409;
  - `AccountNotEmpty { posted }` → 409;
  - `AccountHasPendingTransactions` → 409.
- **Close sequence** (PB: both pools; normal: the one account), in `pb_account_service::update_status` and `normal_account_service::update_status`:
  1. Read TigerBeetle balances. Any posted balance → `AccountNotEmpty`; any pending credit or debit → `AccountHasPendingTransactions`.
  2. Close the account(s) in TigerBeetle with a pending closing transfer, amount 0, flags `PENDING | CLOSING_DEBIT`, against a sentinel. For a PB account, the two closing transfers are linked. Add `ledger_repo::close_accounts(ids) -> Vec<u128>` and `reopen_accounts(pending_ids)`.
  3. Re-read the balances. If anything arrived in between, void the closing transfers (which reopens the accounts) and return the error from step 1.
  4. Write `closed` to PG.

  After step 2, TigerBeetle rejects any late transfer on the account. The step plan must confirm, against TigerBeetle 0.16.78, that a zero-amount closing transfer is accepted.
- **Smithy:** add the new errors to `UpdatePBAccountStatus`, `UpdateAccountStatus` (legacy) and `UpdateNormalAccountStatus`, and to `smithy_error_type()`.

#### E. Admin

**Today:** the admin Close / Freeze buttons have no confirmation (`templates/admin/account_detail.html:49-68`; `admin/normal_handlers.rs:253-300`).

**Changes**
- the account pages show Available next to Balance;
- a status badge style for `settling`;
- Settling / Resume buttons;
- confirmation dialogs for Close and Freeze;
- the refusal reason shown when a close or transition fails;
- the same on the normal-account page (Close added next to Freeze / Reactivate).

**Tests**
- **Unit:**
  - `pool.rs`: a split with a pending debit on others falls through to self; available is never negative;
  - `can_transition_to` for every pair.
- **`accounts.feature` and `normal_account_lifecycle.feature`:**
  - a pending reversal hold shows in `pending_debits_others` and lowers `available_others`;
  - a payment larger than the others pool's available amount takes the rest from self;
  - a pending normal → PB transfer lowers the normal account's `available`.
- **New `tests/features/account_status.feature`:**
  - a scenario outline over the predicate matrix: status × {deposit, normal deposit, payment, payment refund, withdrawal, transfer in, transfer out, reversal, post of an existing hold, void of an existing hold};
  - unknown status → 400;
  - each allowed and refused transition;
  - close refused with a balance; close refused with an open hold; close succeeds when empty;
  - Closed → Active refused; a deposit to a closed account fails.
- **New `tests/ui_features/account_status_admin.feature`:** Available shown; confirmation shown; refusal reason shown.

**Not in this PR:** the new operations (PRs 3–6) get their status checks in their own PRs.

**Review focus**
- No path, the poller included, writes a status TigerBeetle doesn't have. A refund's legs never end in different states through the new code.
- The close sequence's failure paths, for example the TigerBeetle close succeeds but the PG write fails, after which a retry must succeed.
- Every one of the 10 call sites uses the predicate the matrix says.

---

### PR 3 — Partial transfer reversals

**Branch:** `pba-stack/3-partial-reversals` · **Depends on:** 1, 2 · **Size:** M · **Decisions:** D2

**Solves**
- **Partial and repeated reversals.** A normal → PB transfer can be reversed in parts, more than once, up to its amount.

**Commits, in review order**
1. `feat(db): allow several reversals of one transfer` (migration and repository)
2. `feat(service): partial reversals with lock and remaining amount`, then `chore(sdk)`
3. `feat(admin): list every reversal of a transfer`

**Today**
- `transfer_service.rs:504-522` refuses a second reversal (`find_reversal_of`), backed by the unique index `uq_transactions_reverses_transfer` (migration `20260622000001`).
- No lock is taken on the original (K8).
- The admin transfer page shows one reversal and hides Reverse once one exists (`admin/transfer_handlers.rs:277-300`).

**Changes**
- **Migration `20261211000001_multiple_partial_reversals.sql`:** `DROP INDEX uq_transactions_reverses_transfer;`. The plain index `idx_transactions_reverses_transaction_id` stays.
- **`src/repository/transaction_repo.rs`:**
  - `get_by_id_for_update(tx, id, account_id)`;
  - `sum_reversals_of_in_tx(tx, original_id) -> u64`, summing rows with `reverses_transaction_id = $1 AND status <> 'voided'`, any type, so PR 4 can reuse it;
  - `find_reversals_of(original_id) -> Vec<TransactionRecord>` replaces `find_reversal_of`.
- **`reverse_transfer`:**
  - open the PG transaction first and lock the original;
  - validate the type, status and link as today;
  - `remaining = original − sum`;
  - `remaining == 0` → `TransferFullyReversed`;
  - `amount == 0 || amount > remaining` → `ReversalAmountInvalid { requested, remaining }`;
  - insert the legs and call TigerBeetle in the same PG transaction, as today.
- **Errors:** rename `TransferAlreadyReversed` → `TransferFullyReversed` (D2). `ReversalAmountInvalid` reports `remaining` instead of `original`.
- **API:**
  - `ReversalResult` and the response gain `remaining_reversible`;
  - Smithy: the output field, the renamed error shape, and the operation's error list.
- **Admin:**
  - the transfer detail page lists every reversal (amount, status, Post/Void for pending ones);
  - Reverse stays visible while `remaining > 0`;
  - the reverse form shows the remaining amount.

**Tests**
- **`transfer_reversal.feature`:** replace "Already-reversed transfer cannot be reversed again" with:
  - two partial reversals succeed;
  - a third that exceeds the remaining amount → 400;
  - reversing the remainder, then any further reversal → `TransferFullyReversed`;
  - a voided reversal frees its amount;
  - two concurrent partials that together exceed the original: one succeeds, one is refused.
- **`transfer_reversal_two_phase.feature`:** pending reversals count toward the sum.
- **`tests/ui_features/transfer_reversal_admin.feature`:** two reversals listed; Reverse hidden once fully reversed.

**Review focus**
- The lock is taken before the sum.
- The TigerBeetle call runs inside the PG transaction, the same pattern as payment refunds.

---

### PR 4 — Deposit refunds

**Branch:** `pba-stack/4-deposit-refunds` · **Depends on:** 1, 2, 3 · **Size:** L · **Decisions:** D1, D9

**Solves**
- **Refund a deposit to its funding source.** A posted self-funded or third-party-funded deposit can be refunded fully or in parts, more than once, behind an optional hold. Operators can do the same from the admin UI.

**Commits, in review order**
1. `feat(service): refund a posted deposit` (A)
2. `feat(api): deposit refund endpoints` (A), then `chore(sdk)`
3. `refactor(admin): dispatch post and void by row type` (B)
4. `feat(admin): deposit refund form and history` (B)

**Today:** no way to undo a posted deposit. Only a pending deposit can be voided, for its full amount.

#### A. API

**Changes**
- **`src/repository/ledger_repo.rs`:** `pub const DEPOSIT_REFUND_CODE: u16 = 150;`. Use the existing `create_transfer` and `create_pending_transfer` with this code.
- **New `src/service/deposit_refund_service.rs`** (keeps `pb_deposit_service.rs` small):
  - `refund_deposit(account_id, deposit_id, amount, pending, timeout_seconds, description, gateway_ref, idempotency_key)`, in one PG transaction:
    1. replay through `check_replay` (`reference` = deposit id, `extra` = pool);
    2. lock the deposit (`get_by_id_for_update`);
    3. the row must be `account_kind=pb`, `type=deposit`, `direction=inbound`, `status=posted` and not itself a refund;
    4. `funding_type` must be `self` or `third_party`; `trust` → `DepositNotRefundable(use_transfer_reversal)`; NULL → `DepositNotRefundable(unknown_funding_type)`;
    5. the account passes `allows_money_out()`;
    6. `remaining = amount − sum_reversals_of_in_tx`; `0` → `DepositFullyRefunded`; out of range → `RefundAmountInvalid`;
    7. debit the deposit's pool and credit its funding sentinel (`self` → `SELF_FUNDING_SOURCE_TB_ID`, `third_party` → `THIRD_PARTY_FUNDING_SOURCE_TB_ID`) with code 150; `ExceedsBalance` → `InsufficientFunds { available }`;
    8. one row: `type=deposit`, `direction=outbound`, `pool` and `funding_type` copied, `reverses_transaction_id = deposit.id`, `correlation_id = refund id`, the key on the row.
  - `post_deposit_refund` and `void_deposit_refund` go through `resolve_hold` and post to `posted` (D1).
- **`src/domain/transaction.rs`:** `type_label()` returns "Deposit refund" for `(Deposit, Outbound)`.
- **Errors:**
  - `DepositNotRefundable(id, reason)` → 409; the reasons are `not_posted`, `is_itself_a_refund`, `wrong_type`, `use_transfer_reversal` and `unknown_funding_type`;
  - `DepositFullyRefunded(id)` → 409;
  - both are added to `smithy_error_type()`.
- **Endpoints:**
  - `POST /pb-accounts/{account_id}/deposits/{deposit_id}/refund` → 201;
  - `POST /pb-accounts/{account_id}/deposit-refunds/{refund_id}/post|void` → 200;
  - DTOs:
    - `RefundDepositRequest`: `amount`, `pending`, `timeout_seconds`, `description`, `gateway_ref`, `idempotency_key`;
    - `DepositRefundResponse`: `refund_id`, `original_deposit_id`, `account_id`, `pool`, `funding_type`, `amount`, `original_amount`, `remaining_refundable`, `status`, `gateway_ref`, `created_at`.
- **Smithy:** `RefundPBAccountDeposit`, `PostPBAccountDepositRefund`, `VoidPBAccountDepositRefund`, `DepositNotRefundableError` and `DepositFullyRefundedError`.
- **`README.md`:** endpoint rows.

#### B. Admin

**Today:** admin `post_transaction` / `void_transaction` (`admin/handlers.rs:1378-1420`) always call the PB-deposit service, whatever the row's type.

**Changes**
- **`post_transaction` / `void_transaction`:** dispatch on row type (deposit, deposit refund). PRs 5 and 6 add their types to the same dispatch.
- **`src/admin/handlers.rs`, `transaction_detail`:** for deposit rows, show:
  - the refund history (reuse `RefundHistoryRow`);
  - the remaining refundable amount;
  - a Refund button, hidden for trust, pending or fully refunded deposits.
- **New template `templates/admin/deposit_refund.html`,** modelled on `payment_refund.html`: amount, description, gateway reference, and "Hold as pending".
- **Routes in `src/admin.rs`:**
  - `GET` and `POST` `/admin/accounts/{id}/deposits/{deposit_id}/refund`;
  - `POST /admin/accounts/{id}/deposit-refunds/{refund_id}/post|void`.

**Tests**
- **Unit:** funding type → sentinel; validation of row shape and status.
- **New `tests/features/deposit_refund.feature`:**
  - full refund; two partials; over the remaining amount; zero;
  - pool short (spent after the deposit) → `InsufficientFunds` with `available`;
  - concurrent partials;
  - pending → post; pending → void; pending → expiry;
  - trust row rejected with `use_transfer_reversal`;
  - pending deposit rejected (`not_posted`);
  - settling account allowed; frozen refused;
  - replay; key conflict;
  - the refund shows in the account's transaction list as "Deposit refund".
- **New `tests/ui_features/deposit_refund_admin.feature`:**
  - partial refund from the detail page appears in the history;
  - pending refund → Post; pending refund → Void;
  - no Refund button on a trust deposit;
  - Post/Void of a pending deposit still works (dispatch unchanged for deposits).

**Review focus**
- The sum counts only non-voided refunds of this deposit.
- The funding sentinel is chosen from the stored `funding_type`, never re-derived.

---

### PR 5 — Two-phase withdrawals

**Branch:** `pba-stack/5-withdrawals` · **Depends on:** 1, 2, 4 (admin dispatch) · **Size:** L · **Decisions:** D1, D4, D12

**Solves**
- **Self-pool withdrawal behind a hold.** The account holder's own money (self pool) can be paid out to a bank behind a hold. The hold is posted when the bank payout succeeds and voided when it fails.
- **Normal-account withdrawal behind a hold.** The same for normal accounts.

**Commits, in review order**
1. `feat(db): store withdrawal destination` (migration, record, setter, `withdrawal_common.rs`)
2. `feat(service): two-phase PB withdrawal`, then `chore(sdk)`
3. `feat(service): two-phase normal withdrawal`, then `chore(sdk)`
4. `feat(admin): pending withdrawals and destination`

**Today**
- `src/service/pb_withdrawal_service.rs:31-123`:
  - single-phase and final (K11);
  - returns only `account_id`, `amount` and `gateway_ref`; no id;
  - the replay returns any row with the key (K5);
  - the pre-check reads the posted balance (fixed in PR 2).
- `src/service/normal_withdrawal_service.rs` has the same shape.

**Changes**
- **Migration `20261211000002_withdrawal_destination.sql`:**
  ```sql
  ALTER TABLE transactions
      ADD COLUMN destination_ifsc           TEXT NULL,
      ADD COLUMN destination_account_masked TEXT NULL,
      ADD COLUMN destination_vpa            TEXT NULL;
  ```
  `TransactionRecord`, `TransactionRow` and every `SELECT` column list in `transaction_repo.rs` gain them. New setter: `set_destination_in_tx(tx, id, &Destination)` (D12).
- **New `src/service/withdrawal_common.rs`:**
  - `Destination { ifsc: Option<Ifsc>, account_masked: Option<String>, vpa: Option<String> }`, validated with `domain/banking.rs` for the IFSC; the masked account is at most 20 characters; the VPA must contain `@`;
  - `WithdrawalResult` builder.
- **PB `withdraw()`:**
  - replay through `check_replay` (`extra` = pool `self`);
  - `allows_money_out()`;
  - pre-check `available_self()`;
  - `pending` → `create_pending_transfer(code 300)`, row `pending` with `timeout_seconds`, `correlation_id = withdrawal id`, `tb_transfer_id`;
  - otherwise → `create_transfer`, row `settled` (D1).
- **New `post_withdrawal` and `void_withdrawal`:** through `resolve_hold`, `posted_status = Settled`.
- **Normal withdrawal:** the same flow in `normal_withdrawal_service.rs`, using `withdrawal_common.rs`, code 310 and `SingleBalance::available()`.
- **API:**
  - the request adds `pending`, `timeout_seconds`, `destination_ifsc`, `destination_account_masked` and `destination_vpa`;
  - the response adds `withdrawal_id`, `status`, the destination fields and `created_at`;
  - new routes `POST /pb-accounts/{account_id}/withdrawals/{withdrawal_id}/post|void` and `POST /normal-accounts/{account_id}/withdrawals/{withdrawal_id}/post|void`;
  - the legacy `/accounts/{id}/withdrawals` shares the PB handler and accepts the same optional fields; its Smithy operation stays unchanged.
- **Smithy:** `WithdrawFromPBAccount` and `WithdrawFromNormalAccount` inputs and outputs; new `PostPBAccountWithdrawal`, `VoidPBAccountWithdrawal`, `PostNormalAccountWithdrawal` and `VoidNormalAccountWithdrawal`.
- **Admin:**
  - withdrawal forms (`templates/admin/withdrawal.html`, `normal_withdrawal.html`, and their handlers in `admin/handlers.rs:719-812` and `admin/normal_handlers.rs:403-490`) gain "Hold as pending" and the destination fields;
  - the transaction detail page shows the destination, and Post/Void for pending withdrawals through the dispatch from PR 4.
- **`README.md`:** endpoint rows; the admin section mentions pending withdrawals.

**Tests**
- **Unit:** `Destination` validation.
- **`withdrawals.feature`:**
  - pending → post (the balance moves on post, the row becomes `settled`);
  - pending → void (balance restored);
  - pending → expiry;
  - id and status returned; destination stored and returned;
  - replay; same key with a different amount → 422; a key used by a deposit → 422;
  - settling allowed; frozen refused;
  - a pending withdrawal lowers `available_self`, so a payment can't spend it.
- **New `tests/features/normal_withdrawals.feature`:** the same list for a normal account.
- **New `tests/ui_features/withdrawals_admin.feature`:**
  - pending PB withdrawal → Post;
  - pending normal withdrawal → Void;
  - the destination shows on the detail page.

**Review focus**
- Existing callers that send no new fields get exactly today's behaviour (single-phase, row `settled`).
- The legacy endpoint keeps its Smithy contract.

---

### PR 6 — PB → normal transfer

**Branch:** `pba-stack/6-pb-to-normal` · **Depends on:** 1, 2, 4 (admin dispatch) · **Size:** XL (the largest; review by commit) · **Decisions:** D1, D5, D6, D10, D12

**Solves**
- **Move money to a normal account.** Money moves from either pool of a PB account to any normal account: any amount up to the balance, any number of times, behind an optional hold. The caller chooses the pool and the amount; PBA doesn't know why.
- **Create the destination account on demand.** A normal account can be created safely on retries and found again by holder.

**Commits, in review order**
1. `feat(service): idempotent normal-account create` (A)
2. `feat(api): list normal accounts by holder` (A), then `chore(sdk)`
3. `feat(service): PB to normal transfer` (B)
4. `fix(service): normal-account transfer endpoints refuse PB to normal legs` (B)
5. `feat(api): PB to normal transfer endpoints` (B), then `chore(sdk)`
6. `feat(admin): transfer to a normal account` (C)

#### A. Idempotent normal-account create and holder lookup

**Today**
- `normal_account_service.rs:24-47` creates the TigerBeetle account before the PG row, with no idempotency. A crash in between leaves an orphan (K9).
- `GET /normal-accounts` is unfiltered and unpaginated (`normal_account_repo.rs:104-119`).

**Changes**
- **Migration `20261211000003_normal_account_idempotency_label.sql`:**
  ```sql
  ALTER TABLE normal_accounts
      ADD COLUMN idempotency_key VARCHAR(255) NULL,
      ADD COLUMN label           TEXT NULL;
  CREATE UNIQUE INDEX uq_normal_accounts_idempotency
      ON normal_accounts (idempotency_key) WHERE idempotency_key IS NOT NULL;
  ```
- **`normal_account_repo.rs`:**
  - `find_by_idempotency_key`;
  - `list_accounts(holder_id: Option<&str>, offset, limit)` and `count_accounts(holder_id)`, matching the offset/limit style of the transaction lists.
- **`normal_account_service::create_account(holder_id, origin…, label, idempotency_key)`:**
  - **Key found:** compare `holder_id`, origin and `label`. Equal → make sure the TigerBeetle account exists, then return the row. Different → `IdempotencyKeyConflict`.
  - **New account:** insert the PG row first, then create the TigerBeetle account (D10).
  - **Concurrent create with the same key:** a unique violation → re-read and treat it as a replay.
- **`ledger_repo::create_normal_account`:** treat TigerBeetle's `Exists` as success. TigerBeetle reports `Exists` only when the flags and code match.
- **API and Smithy:**
  - `CreateNormalAccount` input gains `idempotency_key` and `label`; the output gains `label`;
  - `ListNormalAccounts` input gains `holder_id`, `offset` and `limit`; the output gains `total`.

#### B. PB → normal transfer

**Today:** only a reversal moves money PB → normal, capped at an earlier transfer.

**Changes**
- **Migration `20261211000004_transaction_category.sql`:** `ALTER TABLE transactions ADD COLUMN category TEXT NULL;`. Record, row and selects updated; setter `set_category_in_tx` (D12).
- **`src/repository/ledger_repo.rs`:** `pub const PB_TO_NORMAL_TRANSFER_CODE: u16 = 420;`.
- **New `src/service/pb_transfer_service.rs`** (`transfer_service.rs` is already 724 lines):
  - `transfer_to_normal(pb_account_id, destination_normal_account_id, pool, amount, pending, timeout_seconds, category, description, gateway_ref, idempotency_key)`:
    1. replay through `check_replay` (`extra` = destination, pool, category);
    2. the PB account passes `allows_money_out()`;
    3. the destination exists and passes `allows_money_in()`;
    4. `pool` is `self` or `others`;
    5. `amount > 0`;
    6. pre-check the chosen pool's available balance; TigerBeetle stays the final guard;
    7. TigerBeetle: debit the chosen pool, credit the normal account, code 420;
    8. rows:
       - PB leg: `type=transfer`, `direction=outbound`, `pool=<pool>`, key on this row;
       - normal leg: `type=transfer`, `direction=inbound`;
       - shared `correlation_id`; `category` on both; `funding_type` NULL.
  - `post_pb_transfer` and `void_pb_transfer`: through `resolve_hold`, `posted_status = Posted`.
- **Guard the existing normal-account transfer endpoints.** `post_transfer`, `void_transfer` and `reverse_transfer` in `transfer_service.rs` must refuse rows that aren't the normal-side *outbound* leg. Otherwise the normal leg of a PB → normal transfer could be posted or reversed through the wrong endpoint.
- **Lists:** the transfer fragments render direction from the legs, instead of assuming PB is the destination (`legs_to_result`).
- **API:**
  - `POST /pb-accounts/{account_id}/transfers` → 201;
  - `POST /pb-accounts/{account_id}/transfers/{transfer_id}/post|void` → 200;
  - DTOs:
    - `PbTransferRequest`: `destination_normal_account_id`, `pool`, `amount`, `category`, `pending`, `timeout_seconds`, `description`, `gateway_ref`, `idempotency_key`;
    - `PbTransferResponse`: `transfer_id`, `source_account_id`, `destination_account_id`, `pool`, `amount`, `category`, `status`, `correlation_id`, `created_at`.
- **Smithy:** `TransferFromPBAccount`, `PostPBAccountTransfer`, `VoidPBAccountTransfer`.
- **Docs:** `README.md` endpoint rows. `README.md` and `WHAT.md` say others-pool money can leave a PB account through a PB → normal transfer (D6).

#### C. Admin

**Changes**
- **New "Transfer to normal account" form** on the PB account page (new template `templates/admin/pb_transfer.html`): destination account, pool, amount, category, "Hold as pending".
- **Transfer detail page:** renders direction from the legs; no Reverse button on PB → normal transfers (spec O1); Post/Void for pending ones through the dispatch from PR 4.
- **Normal-account pages:** show `label`.

**Tests**
- **`normal_account_lifecycle.feature`:**
  - the same key twice → the same account;
  - the same key with a different holder → 422;
  - create without a key still works;
  - list by holder returns only that holder's accounts;
  - pagination.
- **New `tests/features/pb_to_normal_transfer.feature`:**
  - from self; from others;
  - partial; repeated;
  - pool short → `InsufficientFunds` with `available`;
  - concurrent transfers that together exceed the pool: one refused;
  - pending → post; pending → void; pending → expiry;
  - settling source allowed; settling or frozen destination refused;
  - replay; key conflict;
  - the normal-account transfer endpoints refuse this transfer's ids.
- **New `tests/ui_features/pb_transfer_admin.feature`:**
  - PB → normal transfer from the others pool → Post;
  - no Reverse button on it.

**Not in this PR:** making `holder_id` unique; a holder may own several normal accounts.

**Review focus**
- A PG row whose TigerBeetle account creation failed is completed by a retry with the same key. Without a key, the client gets an error and the row is left unused.
- The guard on the existing transfer endpoints: no PB → normal leg can be posted, voided or reversed through them.

---

## 6. Commands

| When | Command |
|---|---|
| Every PR | `just fmt-check && just lint && just test && just api-e2e` |
| Admin templates or handlers changed | `just ui-e2e` |
| `model/` changed | `just smithy-validate && just smithy-build`, then commit the generated output separately |
| New migration | `just migrate-new <name>`; the e2e start runs migrations (`DB_MIGRATION_MODE=run`) |

## 7. Next steps

1. ~~Settle the decisions in §4.~~ Done 2026-12-11.
2. ~~Write the step plan for PR 1.~~ `docs/superpowers/plans/2026-12-11-pr1-foundations.md`.
3. ~~Implement PR 1 on `pba-stack/1-foundations` and open it against `main`.~~ #50.
4. For each later PR: write its step plan from the code merged so far, implement it on a branch that starts from the previous one.

**Wording rule for the whole stack.** PBA is a generic ledger. Plans, code, comments, commit messages and PR descriptions describe flows in PBA terms (deposits, payments, transfers, pools, holds) and never name a client or a client's product flows.
