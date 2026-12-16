# PR 4 — Deposit Refunds: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let a posted self- or third-party-funded deposit be refunded to its funding source, in whole or in parts, more than once, behind an optional hold, through the API and the admin UI.

**Architecture:**
- **Lock, sum, move.** `DepositRefundService::refund_deposit` locks the deposit's row, checks the idempotency key again under the lock, and sums the deposit's pending and posted refunds (PR 3's `sum_reversals_of_in_tx`). In the same PG transaction it inserts one outbound `deposit` row and moves the money in TigerBeetle with code 150: debit the deposit's pool, credit its funding source. This is the pattern of `refund_payment` and of PR 3's `reverse_transfer`.
- **Pure rules.** A new `service/deposit_refund.rs` decides which deposits can be refunded and where the money goes (`refund_route`), and how much is left (`remaining_after`). Both are unit-tested without a database.
- **Holds.** Post and void lock the refund's row and go through `resolve_hold` and `plan_hold_update`. The timeout poller expires refunds with no change.
- **Admin.** The transaction page's Post and Void dispatch by row kind: PB deposit, normal-account deposit, deposit refund. A posted deposit's page lists its refunds and has a Refund deposit button and form.

**Tech stack:** Rust 1.94, Axum 0.8, SQLx 0.8 (PostgreSQL), TigerBeetle 0.16.78 (`tigerbeetle-unofficial` 0.14.28), Smithy with the generated `pba_client` SDK (restJson1), Askama 0.13 admin templates, cucumber-rs 0.22 API and UI end-to-end tests.

**Stack:** PR 4 of 6. See `docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-pr-stack.md` §5 PR 4.
**Branch:** `pba-stack/4-deposit-refunds`, from the tip of `pba-stack/3-partial-reversals` (PR 3, planned in `docs/superpowers/plans/2026-12-14-pr3-partial-reversals.md`, not implemented yet).
**Decisions applied:** D1, D9 (stack doc §4). Design code C3.
**Size:** L by the stack's measure for code (about 750 hand-written lines of service, API, model and admin code), plus about 800 lines of tests and feature files.

---

## What changes for API callers

| Area | Before | After |
|---|---|---|
| Refunding a posted deposit | Not possible. Only a pending deposit can be voided, for its full amount. | `POST /pb-accounts/{account_id}/deposits/{deposit_id}/refund` → 201. Refunds a posted self- or third-party-funded deposit, or a trust-funded one made directly before trust money had to come through a normal-account transfer, to its funding source, in whole or in parts, more than once. `pending: true` places a hold. |
| Post or void of a deposit refund hold | — | `POST /pb-accounts/{account_id}/deposit-refunds/{refund_id}/post` or `/void` → 200. Repeating the same action returns the refund unchanged; the opposite action, or a post of an expired hold, returns 409 `TransactionNotPending`. |
| Response | — | `refund_id`, `original_deposit_id`, `account_id`, `pool`, `funding_type`, `amount`, `original_amount`, `remaining_refundable`, `status`, `gateway_ref`, `created_at`. A replay, post or void reports what is left to refund now. |
| Errors | — | 409 `DepositNotRefundable` (reasons `not_posted`, `is_itself_a_refund`, `wrong_type`, `use_transfer_reversal`, `unknown_funding_type`); 409 `DepositFullyRefunded`; 400 `RefundAmountInvalid` (existing shape) for zero or more than is left; 422 `InsufficientFunds` with `available` when the pool holds less; 409 `AccountNotActive` on a frozen or closed account; 409 `IdempotencyKeyConflict`; 400 `ValidationError` for `timeout_seconds` without `pending`, outside 1 to 2147483647, or a description over 256 characters. |
| Transaction lists | Every `deposit` row is money in. The Smithy `TransactionSummary` has no `reverses_transaction_id`, though the JSON sends it. | A deposit refund is a `deposit` row with `direction: outbound`, the deposit's `pool` and `funding_type`, `correlation_id` = the refund id and `reverses_transaction_id` = the deposit. **Clients that treat every `deposit` row as money in must look at `direction`.** The Smithy `TransactionSummary` gains `reverses_transaction_id`, so SDK clients can link any refund or reversal row to the row it undoes. |
| Balances | — | A pending deposit refund is a pending debit on its pool: it shows in `pending_debits_self` or `pending_debits_others` and lowers `available_*`. |
| TigerBeetle | — | Transfer code 150, for pending and posted refunds. The self and third-party funding sources are now credited as well as debited. |
| Admin | Post and Void on a transaction page always went to the PB deposit service. Since PR 2 that refuses normal-account deposits, so a pending normal-account deposit can't be posted or voided there. | Post and Void dispatch by row kind: PB deposit, normal-account deposit, deposit refund. A posted deposit's page lists its refunds, with Post and Void for pending ones, and has a Refund deposit button and form. |

---

## Background the engineer needs

- **A solo deposit** is one `transactions` row: `account_kind=pb`, `type=deposit`, `direction=inbound`, `correlation_id` NULL, and a `pool` / `funding_type` pair of `self`/`self` or `others`/`third_party` (`resolve_funding`, `pb_deposit_service.rs:262-276`). It debits its funding source sentinel (`ledger_repo.rs:16-20`): `SELF_FUNDING_SOURCE_TB_ID` (`u128::MAX − 10`) or `THIRD_PARTY_FUNDING_SOURCE_TB_ID` (`u128::MAX − 14`).
- **The PB-side leg of a normal → PB transfer** is also an inbound `deposit` row on the PB account, with `funding_type=trust`, `pool=others` and a `correlation_id`. `TransactionRecord::is_deposit()` (`domain/transaction.rs:136-146`) is false for it. It is undone by the transfer reversal, never by a deposit refund (`use_transfer_reversal`).
- **A deposit refund** is one new row: `type=deposit`, `direction=outbound`, the deposit's `pool` and `funding_type`, `reverses_transaction_id` = the deposit's id, `correlation_id` = its own id, and the idempotency key. Its TigerBeetle transfer (code 150) debits the deposit's pool and credits the deposit's funding source. A pending one also has `timeout_seconds` and `tb_transfer_id`.
  - `is_deposit()` is false for a refund (outbound, has a `correlation_id`), so the deposit post/void routes answer 404 for it.
  - The poller (`service/pending_timeout.rs`) groups pending rows by `correlation_id` and posts to `TransactionType::Deposit.posted_status()` = `posted`. It expires refunds with no change.
  - The unique index `uq_transactions_reverses_transfer` covers only `type='transfer'` rows (`migrations/20260622000001_two_phase_reversal_uniqueness.sql`), so it never applied to deposit refunds. PR 3 drops it anyway.
- **TigerBeetle.** Pools carry `DEBITS_MUST_NOT_EXCEED_CREDITS`; a pending debit reserves funds. Sentinels carry no balance limit. So a refund larger than what the pool holds now fails in TigerBeetle with `ExceedsBalance`, which the service turns into `InsufficientFunds { available }`. A transfer that races an account close gets `TbAccountClosed` → 409 `AccountNotActive` (PR 2).
- **Code 150 is free.** Codes in use: 100, 101 (`pb_deposit_service.rs:17-18`), 110, 111 (`normal_deposit_service.rs:15-16`), 200 (`pb_payment_service.rs:17`), 210 (`ledger_repo.rs:33`), 300 (`pb_withdrawal_service.rs:11`), 310 (`normal_withdrawal_service.rs:14`), 400, 401, 410 (`ledger_repo.rs:30-32`), 900 (`ledger_repo.rs:37`). Nothing else uses 150.
- **The model to copy is `refund_payment`** (`pb_payment_service.rs:263-609`), and PR 3's `reverse_transfer`:
  1. a key that is already committed replays before any lock;
  2. everything that needs another pool connection is loaded before the lock;
  3. `BEGIN`, lock the original `FOR UPDATE`;
  4. check the key again under the lock (roll back, then replay);
  5. sum what is already refunded inside the transaction;
  6. insert the row and call TigerBeetle in the same transaction, then commit.
- **Why load before the lock.** The pool has 10 connections (`main.rs:132-136`). A request that holds the lock and waits for a second connection can wait forever when every connection is held by requests queued on that lock. So after `BEGIN`, every query runs on the transaction's connection.
- **Post and void** follow `resolve_refund` (`pb_payment_service.rs:636-697`): lock the rows, check the account allows hold resolution, `check_row`, then `resolve_hold` and `plan_hold_update` (`service/hold.rs:74-172`), write the status in the same transaction, commit. A deposit refund has one TigerBeetle transfer, so it uses `resolve_hold`, not `resolve_holds`. Deposits use `resolve_single_row_hold` (`hold.rs:305-326`), which takes no row lock; deposit refunds lock their row, as stack-plan rule 2 asks.
- **Replays** use `check_replay` and `ensure_refund_row` (`service/idempotency.rs:50-101`). `ensure_refund_row(row, TransactionType::Deposit, key)` accepts only a deposit-type row that links to a deposit, that is, a deposit refund.
- **Admin Post and Void today** (`admin/handlers.rs:1385-1427`) call `pb_deposit_service.post_deposit` / `void_deposit` for any row. Since PR 2 (`dc536b2`), those check the account through the PB account repo (`pb_deposit_service.rs:246-253`). A normal-account deposit's page shows Post and Void (`can_post_or_void`, `handlers.rs:1181-1184`), but clicking them fails silently with `PbAccountNotFound` in the log.
- **Crate layout.** `pba-service` is a binary crate; unit tests live in `#[cfg(test)]` modules. `just lint` is `cargo clippy -p pba-service -- -D warnings` on the binary, so code with no caller fails the lint. Integration tests (`tests/e2e.rs`, `tests/ui_e2e.rs`) can use the crate's dependencies (`sqlx`, `tigerbeetle_unofficial`, `futures`, `regex`).
- **File sizes.** `admin/handlers.rs` is 1,906 lines. New admin code goes into a new `admin/deposit_refund_handlers.rs`; `handlers.rs` gets only the dispatch and the call that builds the refunds panel.
- **E2E suites.**
  - `tests/e2e.rs` runs `tests/features` through the SDK.
  - `tests/ui_e2e.rs` runs `tests/ui_features` **and** every scenario of `tests/features` not tagged `@api`, through the browser; steps it doesn't define make it skip the scenario. Every new API scenario in this plan carries `@api`.
  - Postgres is recreated by every `just e2e-start`; the TigerBeetle data in `.tb_data/test` survives, so the funding-source checks compare TigerBeetle balances before and after, never absolute values. Scenarios run one at a time (`max_concurrent_scenarios(1)`).
  - cucumber matches `And` with the keyword before it. New action steps are `#[when]`, assertions `#[then]`; scenarios use `When` again after a `Then`.

---

## Code from PRs 2 and 3 this plan relies on

**PR 2 — committed on `pba-stack/2-account-status` (through `71ed931`, its part E), used as is.** PR 2's final verification was still in progress when this plan was written (uncommitted changes to `account_status.feature` and `account_status_steps.rs`), so Task 0 rechecks the step texts this plan reuses.
- `AccountStatus::check` with `AccountUse::MoneyOut` and `AccountUse::HoldResolution` (`domain/account.rs:21-119`).
- `SingleBalance::available()` and `LedgerRepo::get_single_balance` (`ledger_repo.rs:50-67, 647-668`).
- `TransactionType::posted_status()` (`domain/transaction.rs:32-40`).
- `check_row`, `RowCheck`, `resolve_hold`, `plan_hold_update`, `HoldAction` (`service/hold.rs`); `check_replay`, `ReplayFingerprint::refund`, `ensure_refund_row` (`service/idempotency.rs`).
- `TransactionRepo::find_by_idempotency_key_in_tx`, `update_status_in_tx`, `update_tb_transfer_id_in_tx`, `insert_in_tx` (`transaction_repo.rs:130-368`).
- The Smithy mixins `MoneyMovementOperation` and `HoldOperation` (`model/common.smithy:148-168`).
- `TbAccountClosed` → 409 `AccountNotActive` (`error.rs:72-74, 249`).
- The API e2e steps `I set the PB account status to "…"`, `the PB account's status is set to "…" directly in the database`, `the operation is allowed|refused` (`tests/steps/account_status_steps.rs:219-262, 441-459`), `the available self should be …` (`tests/steps/deposit_steps.rs:474-490`).
- The UI step `the PB account page shows available self as "…"` (`tests/ui_steps/status_steps.rs:149-159`, from part E).

**PR 3 — planned only. Recheck in Task 0 before starting:**

| PR 3 code (its plan's task) | Where this plan uses it | What to check |
|---|---|---|
| `TransactionRepo::get_by_id_for_update(tx, id, account_id) -> Result<TransactionRecord, AppError>`, `TransactionNotFound` when the row isn't on that account (Task 1) | locks the deposit in `refund_deposit` and the refund in `post_refund` / `void_refund` (Task 1) | name, arguments, error |
| `TransactionRepo::sum_reversals_of_in_tx(tx, original_row_id) -> Result<u64, AppError>`, summing rows with `reverses_transaction_id = $1 AND status <> 'voided'`, any type (Task 1) | what is already refunded, under the lock (Task 1) | name, the `status <> 'voided'` filter, no type filter |
| `TransactionRepo::find_reversals_of(original_row_id) -> Result<Vec<TransactionRecord>, AppError>`, oldest first, any type and status (Task 1; renamed from `find_refunds_of`) | replays and post/void results (Task 1); the admin refunds list and form (Task 4) | name, order |
| `service::reversal::remaining_reversible(original_amount: u64, reversals: &[TransactionRecord]) -> u64`, skipping voided rows (Task 2) | what is left, read without the lock (Tasks 1, 4) | name, path, signature |
| `pub mod reversal;` in `service.rs` (Task 2) | Task 1 adds two modules next to it | the module list |
| `PbaWorld::concurrent_failure_kinds: Option<Vec<String>>` in `tests/e2e.rs` (Task 1) | the concurrent deposit refund steps (Task 2) | the field and its type; if PR 3 named it otherwise, use its name, or add it as PR 3's Task 1 Step 1 shows |
| `pub mod reversal_steps;` in `tests/steps/mod.rs` and `tests/ui_steps/mod.rs` (Tasks 1, 3) | Tasks 2 and 4 add `deposit_refund_steps` | keep the lists alphabetical |
| `error.rs`: `TransferFullyReversed`, `ReversalAmountInvalid { requested, remaining }` (Task 2) | Tasks 1 and 2 edit the lines after each `PaymentFullyRefunded`, found by their text | none expected |
| `admin/handlers.rs`: `find_refunds_of` → `find_reversals_of` in `transaction_detail` (one line) | Tasks 3 and 4 edit other lines of the file | the line numbers below still hold |
| `README.md` reverse row, `WHAT.md` reversal constraints, `api/dto.rs` `ReversalResponse::remaining_reversible` (Task 2) | Tasks 2 and 4 edit other rows and sections, found by their text | none expected |

PR 3's migration and `build.rs` don't matter here: this PR adds no migration.

Line numbers in this plan are at `71ed931`. PR 3 doesn't touch `ledger_repo.rs`, `domain/transaction.rs`, `main.rs`, `api/routes.rs`, `api/handlers/pb.rs`, `admin.rs`, `templates/admin/transaction_detail.html`, `model/deposit.smithy`, `model/main.smithy` or the UI step files this plan edits, so their line numbers hold; Task 0 Step 2 confirms it. In files PR 3 changes, edits are anchored by their text.

### Decisions (taken 2026-12-14)

1. **The PR 2 regression in admin Post and Void is fixed in PR 2**, by a small commit that sends a normal-account deposit to the normal deposit service, with a UI scenario. Task 3's dispatch keeps that branch, and Task 0 rechecks the code and that scenario, since the fix landed after this plan was written. The Background paragraph above and Task 3's expected failures describe the code before that fix; where they disagree with the branch, follow the branch.
2. **Commit 1 keeps the stack plan's split.** It carries `#![allow(dead_code)]` at the top of the new service file, and commit 2 removes it.
3. **No dedicated admin post/void routes.** `POST /admin/transactions/{refund_id}/post|void` posts and voids a refund through the dispatch of commit 3, from the refund's page and from the deposit's list.
4. **Don't add a new `I click the Void button` step** (Task 3). `tests/ui_steps/transaction_steps.rs:141` already defines `^I click the (Post|Void) button$`, and a second match makes cucumber reject the step as ambiguous. Reuse the existing step; if it can't find the form on a page this plan adds, extend that step instead of adding another.

---

### Commands

`pbx` stands for `/private/tmp/claude-502/s/258118041517/scratchpad/pbx`. It runs `bash -c '<command>'` in `/src` (the repo) inside the Linux dev container `pba-dev`. Cargo, just and the e2e stack run only there; edits on the host are visible at once. Smithy runs on the host.

| What | Command |
|---|---|
| Unit tests, filtered | `pbx 'cargo test -p pba-service --bin pba-service <filter>'` |
| All unit tests | `pbx 'cargo test -p pba-service --bin pba-service'` |
| Format, lint | `pbx 'just fmt'` · `pbx 'just fmt-check'` · `pbx 'just lint'` |
| Build the service and every test binary | `pbx 'cargo build -p pba-service --tests'` |
| Start, stop the stack | `pbx 'just e2e-start'` · `pbx 'just e2e-stop'` |
| API scenarios by name (stack up) | `pbx 'set -a; . ./.env; set +a; PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name "<regex>"'` |
| UI scenarios by name (stack up) | the same with `--test ui_e2e` |
| Full API e2e, full UI e2e | `pbx 'just api-e2e'` · `pbx 'just ui-e2e'` (Task 5 only) |
| Smithy (host, repo root) | `just smithy-validate` · `just smithy-build` (regenerates `crates/pba_client/` and `crates/pba_service/src/api/openapi.json`) |

**After every `just smithy-build`**, delete the orphan files the generator leaves, such as `crates/pba_client/src/protocol_serde/shape_void_normal_account_deposit_input.rs`. They are never committed. This lists every new file under `protocol_serde/` that no `mod` declares:

```bash
for f in $(git ls-files --others --exclude-standard crates/pba_client/src/protocol_serde); do
  m=$(basename "$f" .rs)
  grep -q "mod $m;" crates/pba_client/src/protocol_serde.rs || echo "orphan: $f"
done
```

**Never compile while the stack is up.** The container runs out of memory and TigerBeetle dies. Every e2e run in this plan is the same sequence:
1. `pbx 'just e2e-stop'` if the stack is up;
2. `pbx 'cargo build -p pba-service --tests'` (builds the service binary and the test binaries, so the test command below compiles nothing);
3. `pbx 'just e2e-start'`;
4. the scenario command(s);
5. `pbx 'just e2e-stop'`.

Unit tests, `just lint` and `just fmt` compile too: run them only while the stack is down.

**Scenario names.** Every new API and UI scenario name contains `deposit refund`, and no existing one does, so `--name "deposit refund"` runs exactly the new ones. New API scenarios carry `@api`, so the UI runner skips them.

**Git.** Each task ends with commit steps. Run them only after the user has reviewed that task's working tree. Stage explicit paths, never `git add -A` or `git add .`; never stage `docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-tasks.md`. Commit messages carry no attribution lines.

---

## File map

| File | Change |
|---|---|
| `crates/pba_service/src/service/deposit_refund.rs` | **new**: `RefundRoute`, `refund_route`, `remaining_after` and their unit tests |
| `crates/pba_service/src/service/deposit_refund_service.rs` | **new**: `DepositRefundService` (`refund_deposit`, `post_refund`, `void_refund`), `DepositRefundResult` |
| `crates/pba_service/src/service.rs` | registers both |
| `crates/pba_service/src/repository/ledger_repo.rs` | `DEPOSIT_REFUND_CODE = 150` |
| `crates/pba_service/src/domain/transaction.rs` | `is_deposit_refund()`; "Deposit refund" in `type_label()`; `TransactionStatus::css_class()` (Task 4) |
| `crates/pba_service/src/error.rs` | `DepositNotRefundable`, `DepositFullyRefunded` |
| `crates/pba_service/src/main.rs` | `deposit_refund_service` in `AppState` |
| `crates/pba_service/src/api/dto.rs` | `RefundDepositRequest`, `DepositRefundResponse` |
| `crates/pba_service/src/api/handlers/pb.rs` | `refund_deposit`, `post_deposit_refund`, `void_deposit_refund` |
| `crates/pba_service/src/api/routes.rs` | three routes |
| `model/deposit.smithy`, `model/main.smithy` | `RefundPBAccountDeposit`, `PostPBAccountDepositRefund`, `VoidPBAccountDepositRefund`, `DepositRefundResponseMixin`, `DepositNotRefundableError`, `DepositFullyRefundedError` |
| `crates/pba_client/`, `crates/pba_service/src/api/openapi.json` | regenerated |
| `crates/pba_service/src/admin/handlers.rs` | `HoldKind` dispatch for Post and Void (Task 3); the refunds panel on the transaction page; `render` and `prefixed` become `pub(super)` (Task 4) |
| `crates/pba_service/src/admin/deposit_refund_handlers.rs` | **new**: refund form; `DepositRefundPanel` for the transaction page |
| `crates/pba_service/src/admin.rs` | module; refund form route |
| `crates/pba_service/templates/admin/deposit_refund.html` | **new**: refund form |
| `crates/pba_service/templates/admin/transaction_detail.html` | Refund deposit button; refunds list; "Refund of deposit" |
| `crates/pba_service/tests/e2e.rs` | World fields |
| `crates/pba_service/tests/steps/deposit_refund_steps.rs`, `tests/steps/mod.rs` | **new** steps; module list |
| `crates/pba_service/tests/features/deposit_refund.feature` | **new** |
| `crates/pba_service/tests/ui_steps/transaction_steps.rs` | open the newest deposit of an account; click Void |
| `crates/pba_service/tests/ui_steps/normal_account_steps.rs` | submit a pending normal-account deposit |
| `crates/pba_service/tests/ui_features/admin_ui.feature` | Post and Void of a pending normal-account deposit from its page |
| `crates/pba_service/tests/ui_steps/deposit_refund_steps.rs`, `tests/ui_steps/mod.rs` | **new** steps; module list |
| `crates/pba_service/tests/ui_features/deposit_refund_admin.feature` | **new** |
| `README.md` | endpoint rows; "Money out" column of the status table |
| `WHAT.md` | a "Refunding a deposit" section |

---

### Task 0: Branch and docs commit

**Files:** none changed.

- [ ] **Step 1: Check that PR 3 is complete**

Run: `git log --oneline -10 pba-stack/3-partial-reversals`
Expected: PR 3's commits, through `feat(admin): list every reversal of a transfer`, at or near the tip. If they are missing, stop: this plan starts from the finished PR 3.

Run: `git status --short`
Expected: only `?? docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-tasks.md` and this plan.

- [ ] **Step 2: Recheck the PR 3 dependencies**

```bash
git grep -n -A4 'pub async fn get_by_id_for_update\|pub async fn sum_reversals_of_in_tx\|pub async fn find_reversals_of' \
    pba-stack/3-partial-reversals -- crates/pba_service/src/repository/transaction_repo.rs
git grep -n -A2 'pub fn remaining_reversible' pba-stack/3-partial-reversals -- crates/pba_service/src/service/reversal.rs
git grep -n 'concurrent_failure_kinds' pba-stack/3-partial-reversals -- crates/pba_service/tests/e2e.rs
git show pba-stack/3-partial-reversals:crates/pba_service/src/service.rs
git show pba-stack/3-partial-reversals:crates/pba_service/tests/steps/mod.rs
git show pba-stack/3-partial-reversals:crates/pba_service/tests/ui_steps/mod.rs
git diff --stat 71ed931 pba-stack/3-partial-reversals -- \
    crates/pba_service/src/repository/ledger_repo.rs \
    crates/pba_service/src/domain/transaction.rs \
    crates/pba_service/src/main.rs \
    crates/pba_service/src/api/routes.rs \
    crates/pba_service/src/api/handlers/pb.rs \
    crates/pba_service/src/service/hold.rs \
    crates/pba_service/src/service/idempotency.rs \
    crates/pba_service/src/admin.rs \
    crates/pba_service/templates/admin/transaction_detail.html \
    model/deposit.smithy model/main.smithy \
    crates/pba_service/tests/steps/payment_steps.rs \
    crates/pba_service/tests/steps/hold_steps.rs \
    crates/pba_service/tests/ui_steps/transaction_steps.rs \
    crates/pba_service/tests/ui_steps/normal_account_steps.rs \
    crates/pba_service/tests/ui_features/admin_ui.feature
git diff 71ed931 pba-stack/3-partial-reversals -- crates/pba_service/src/admin/handlers.rs
git grep -n -F -e 'I set the (PB|normal) account status to' -e 'directly in the database' \
    -e 'the operation is (allowed|refused)' \
    pba-stack/3-partial-reversals -- crates/pba_service/tests/steps/account_status_steps.rs
git grep -n -F 'shows available (self|others|total|balance) as' \
    pba-stack/3-partial-reversals -- crates/pba_service/tests/ui_steps/status_steps.rs
```

Expected:
- the greps show the three repository functions, `remaining_reversible` and `concurrent_failure_kinds` with the signatures in the table under "Code from PRs 2 and 3 this plan relies on";
- the last two greps show the PR 2 status steps this plan reuses, with the step texts it uses (PR 2's final verification was still changing `account_status_steps.rs` when this plan was written);
- `service.rs` lists `pub mod reversal;`; both step `mod.rs` files list `reversal_steps`;
- the `git diff --stat` prints nothing, so the line numbers cited for those files hold;
- the `handlers.rs` diff is the one-line rename of `find_refunds_of`.

If anything differs, note it and adjust the step that uses it before writing code: a renamed function changes only its call sites here; a moved line is found by its text.

- [ ] **Step 3: Create the branch**

```bash
git checkout -b pba-stack/4-deposit-refunds pba-stack/3-partial-reversals
```

- [ ] **Step 4: Commit the plan**

```bash
git add docs/superpowers/plans/2026-12-14-pr4-deposit-refunds.md
git commit -m "docs: plan for PR 4"
```

---

### Task 1: Refund a posted deposit (service)

The rules, the errors, the transfer code and the service. Nothing calls the service until Task 2 adds the API, so its file starts with `#![allow(dead_code)]`, which Task 2 removes (open decision 2). Items the service uses (the rules, the error variants, the code) count as used through it.

**Files:**
- Create: `crates/pba_service/src/service/deposit_refund.rs`
- Create: `crates/pba_service/src/service/deposit_refund_service.rs`
- Modify: `crates/pba_service/src/service.rs`
- Modify: `crates/pba_service/src/repository/ledger_repo.rs:33`
- Modify: `crates/pba_service/src/domain/transaction.rs` (`is_deposit`, lines 136-146; `type_label`, lines 152-167; tests, after line 311)
- Modify: `crates/pba_service/src/error.rs` (after each `PaymentFullyRefunded`: enum line 53, `Display` lines 139-141, `smithy_error_type()` line 196, `IntoResponse` line 240; `reversal_error_tests`, after line 369)

- [ ] **Step 1: Write the failing unit tests**

Create `crates/pba_service/src/service/deposit_refund.rs` with the module doc and the tests only:

```rust
//! What a deposit refund may do: which deposits can be refunded, where the
//! money goes, and how much is left. A posted deposit goes back to where it
//! came from: its pool is debited and its funding source credited. It can be
//! refunded in parts, more than once, until its whole amount is refunded;
//! pending and posted refunds count toward that amount, a voided refund frees
//! its share.

#[cfg(test)]
mod tests {
    use super::*;

    const DEPOSIT: Uuid = Uuid::from_u128(7);

    /// A posted, self-funded solo deposit on a PB account.
    fn deposit() -> TransactionRecord {
        TransactionRecord {
            id: DEPOSIT,
            account_id: Uuid::from_u128(1),
            account_kind: AccountKind::Pb,
            transaction_type: TransactionType::Deposit,
            status: TransactionStatus::Posted,
            amount: 5000,
            pool: Some("self".into()),
            direction: TransactionDirection::Inbound,
            source_ifsc: Some("HDFC0000001".into()),
            source_account: Some("1000000001".into()),
            gateway_ref: None,
            timeout_seconds: None,
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: Some("self".into()),
            tb_transfer_id: 0,
            idempotency_key: None,
            correlation_id: None,
            reverses_transaction_id: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    fn account() -> PurposeBoundAccount {
        PurposeBoundAccount {
            id: Uuid::from_u128(1),
            holder_id: "holder".into(),
            purpose_code: "health".into(),
            origin_ifsc: None,
            origin_account_number: None,
            vpa: None,
            virtual_ifsc: None,
            virtual_account_number: None,
            tb_self_account_id: 11,
            tb_others_account_id: 12,
            kyc_tier: "minimum".into(),
            status: crate::domain::account::AccountStatus::Active,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    /// The reason `row` can't be refunded.
    fn refused_because(row: &TransactionRecord) -> String {
        match refund_route(row) {
            Err(AppError::DepositNotRefundable(id, reason)) => {
                assert_eq!(id, DEPOSIT.to_string());
                reason
            }
            other => panic!("expected DepositNotRefundable, got {other:?}"),
        }
    }

    #[test]
    fn a_self_funded_deposit_goes_back_from_the_self_pool_to_the_self_funding_source() {
        assert_eq!(
            refund_route(&deposit()).unwrap(),
            RefundRoute {
                pool: "self",
                sentinel: SELF_FUNDING_SOURCE_TB_ID
            }
        );
    }

    #[test]
    fn a_third_party_deposit_goes_back_from_the_others_pool_to_the_third_party_funding_source() {
        let row = TransactionRecord {
            pool: Some("others".into()),
            funding_type: Some("third_party".into()),
            ..deposit()
        };
        assert_eq!(
            refund_route(&row).unwrap(),
            RefundRoute {
                pool: "others",
                sentinel: THIRD_PARTY_FUNDING_SOURCE_TB_ID
            }
        );
    }

    #[test]
    fn a_route_debits_the_pool_it_names() {
        let to_self = refund_route(&deposit()).unwrap();
        let to_third_party = RefundRoute {
            pool: "others",
            sentinel: THIRD_PARTY_FUNDING_SOURCE_TB_ID,
        };
        assert_eq!(to_self.debit_account(&account()), 11);
        assert_eq!(to_third_party.debit_account(&account()), 12);
    }

    #[test]
    fn the_pb_side_leg_of_a_transfer_is_undone_by_reversing_the_transfer() {
        let leg = TransactionRecord {
            pool: Some("others".into()),
            funding_type: Some("trust".into()),
            correlation_id: Some(Uuid::from_u128(9)),
            ..deposit()
        };
        assert_eq!(refused_because(&leg), "use_transfer_reversal");
    }

    #[test]
    fn an_unknown_or_mismatched_funding_source_is_refused() {
        for (funding_type, pool) in [
            (None, Some("self")),
            (Some("gift"), Some("self")),
            (Some("self"), Some("others")),
            (Some("third_party"), Some("self")),
            (Some("third_party"), None),
        ] {
            let row = TransactionRecord {
                funding_type: funding_type.map(str::to_string),
                pool: pool.map(str::to_string),
                ..deposit()
            };
            assert_eq!(
                refused_because(&row),
                "unknown_funding_type",
                "{funding_type:?} / {pool:?}"
            );
        }
    }

    #[test]
    fn only_a_posted_deposit_can_be_refunded() {
        for status in [TransactionStatus::Pending, TransactionStatus::Voided] {
            let row = TransactionRecord {
                status,
                ..deposit()
            };
            assert_eq!(refused_because(&row), "not_posted", "{status:?}");
        }
    }

    #[test]
    fn a_refund_cannot_be_refunded() {
        let refund = TransactionRecord {
            direction: TransactionDirection::Outbound,
            correlation_id: Some(DEPOSIT),
            reverses_transaction_id: Some(Uuid::from_u128(8)),
            ..deposit()
        };
        assert_eq!(refused_because(&refund), "is_itself_a_refund");
    }

    #[test]
    fn rows_that_are_not_pb_deposits_are_the_wrong_type() {
        let payment = TransactionRecord {
            transaction_type: TransactionType::Payment,
            direction: TransactionDirection::Outbound,
            ..deposit()
        };
        let withdrawal = TransactionRecord {
            transaction_type: TransactionType::Withdrawal,
            direction: TransactionDirection::Outbound,
            ..deposit()
        };
        let normal_account_deposit = TransactionRecord {
            account_kind: AccountKind::Normal,
            pool: None,
            funding_type: Some("trust".into()),
            ..deposit()
        };
        for row in [payment, withdrawal, normal_account_deposit] {
            assert_eq!(refused_because(&row), "wrong_type", "{row:?}");
        }
    }

    #[test]
    fn a_first_partial_refund_leaves_the_rest() {
        assert_eq!(remaining_after(DEPOSIT, 5000, 0, 2000).unwrap(), 3000);
    }

    #[test]
    fn refunding_exactly_what_is_left_leaves_nothing() {
        assert_eq!(remaining_after(DEPOSIT, 5000, 3000, 2000).unwrap(), 0);
    }

    #[test]
    fn more_than_what_is_left_is_refused_and_names_what_is_left() {
        match remaining_after(DEPOSIT, 5000, 3000, 2001) {
            Err(AppError::RefundAmountInvalid {
                requested,
                remaining,
            }) => assert_eq!((requested, remaining), (2001, 2000)),
            other => panic!("expected RefundAmountInvalid, got {other:?}"),
        }
    }

    #[test]
    fn zero_is_refused() {
        assert!(matches!(
            remaining_after(DEPOSIT, 5000, 0, 0),
            Err(AppError::RefundAmountInvalid {
                requested: 0,
                remaining: 5000
            })
        ));
    }

    #[test]
    fn a_fully_refunded_deposit_is_refused_whatever_the_amount() {
        for requested in [0, 1, 5000] {
            assert!(matches!(
                remaining_after(DEPOSIT, 5000, 5000, requested),
                Err(AppError::DepositFullyRefunded(id)) if id == DEPOSIT.to_string()
            ));
        }
    }
}
```

In `crates/pba_service/src/service.rs`, after `pub mod account_close;` add:

```rust
pub mod deposit_refund;
pub mod deposit_refund_service;
```

Create `crates/pba_service/src/service/deposit_refund_service.rs` empty for now (Step 5 fills it), so the module list compiles.

In `crates/pba_service/src/domain/transaction.rs`, `mod tests`, after `refund_row_is_not_a_deposit` (ends line 311) add:

```rust

    #[test]
    fn a_deposit_refund_is_labelled_as_one_whatever_its_status() {
        let refund = TransactionRecord {
            account_kind: AccountKind::Pb,
            direction: TransactionDirection::Outbound,
            correlation_id: Some(Uuid::now_v7()),
            ..make(TransactionType::Deposit, Some(Uuid::now_v7()))
        };
        assert!(refund.is_deposit_refund());
        assert!(!refund.is_deposit());
        for status in [
            TransactionStatus::Pending,
            TransactionStatus::Posted,
            TransactionStatus::Voided,
        ] {
            let row = TransactionRecord {
                status,
                ..refund.clone()
            };
            assert_eq!(row.type_label(), "Deposit refund", "{status:?}");
        }
    }

    #[test]
    fn deposits_and_payment_refunds_are_not_deposit_refunds() {
        let deposit = pending_row(
            AccountKind::Pb,
            TransactionType::Deposit,
            TransactionDirection::Inbound,
            None,
            None,
        );
        let payment_refund = pending_row(
            AccountKind::Pb,
            TransactionType::Payment,
            TransactionDirection::Inbound,
            Some(Uuid::now_v7()),
            Some(Uuid::now_v7()),
        );
        assert!(!deposit.is_deposit_refund());
        assert_eq!(deposit.type_label(), "Deposit (Pending)");
        assert!(!payment_refund.is_deposit_refund());
    }
```

In `crates/pba_service/src/error.rs`, `mod reversal_error_tests`, after `payment_fully_refunded_error_response` (ends line 369) add:

```rust

    #[tokio::test]
    async fn deposit_not_refundable_returns_409_and_names_the_reason() {
        let err = AppError::DepositNotRefundable("dep-1".into(), "use_transfer_reversal".into());
        let resp = err.into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);
        assert_eq!(
            resp.headers().get("x-amzn-errortype").unwrap(),
            "DepositNotRefundableError"
        );
        let body = body_json(resp).await;
        assert_eq!(body["error"], "DepositNotRefundable");
        let msg = body["message"].as_str().unwrap();
        assert!(msg.contains("dep-1") && msg.contains("use_transfer_reversal"), "{msg}");
    }

    #[tokio::test]
    async fn deposit_fully_refunded_returns_409() {
        let err = AppError::DepositFullyRefunded("dep-2".into());
        let resp = err.into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);
        assert_eq!(
            resp.headers().get("x-amzn-errortype").unwrap(),
            "DepositFullyRefundedError"
        );
        let body = body_json(resp).await;
        assert_eq!(body["error"], "DepositFullyRefunded");
        let msg = body["message"].as_str().unwrap();
        assert!(msg.contains("dep-2") && msg.contains("fully refunded"), "{msg}");
    }
```

- [ ] **Step 2: Run them to see them fail**

Run: `pbx 'cargo test -p pba-service --bin pba-service deposit'`
Expected: compile errors: no `refund_route`, `RefundRoute`, `remaining_after`, `Uuid`, `TransactionRecord` … in `service::deposit_refund`; no method `is_deposit_refund`; no variants `AppError::DepositNotRefundable` and `AppError::DepositFullyRefunded`.

- [ ] **Step 3: Write the rules, the label, the errors and the code**

In `crates/pba_service/src/service/deposit_refund.rs`, between the module doc and `#[cfg(test)]`, add:

```rust
use uuid::Uuid;

use crate::domain::account::PurposeBoundAccount;
use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{
    TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};
use crate::error::AppError;
use crate::repository::ledger_repo::{SELF_FUNDING_SOURCE_TB_ID, THIRD_PARTY_FUNDING_SOURCE_TB_ID};

/// Where a refund of one deposit takes money from and returns it to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefundRoute {
    /// The deposit's pool, debited: `self` or `others`.
    pub pool: &'static str,
    /// The deposit's funding source sentinel, credited.
    pub sentinel: u128,
}

impl RefundRoute {
    /// The TigerBeetle account of `account`'s pool that the refund debits.
    pub fn debit_account(&self, account: &PurposeBoundAccount) -> u128 {
        if self.pool == "self" {
            account.tb_self_account_id
        } else {
            account.tb_others_account_id
        }
    }
}

/// Where a refund of `deposit` goes, if `deposit` can be refunded: a posted,
/// self- or third-party-funded deposit on a PB account. Anything else is
/// `DepositNotRefundable`, naming the reason: `wrong_type`,
/// `is_itself_a_refund`, `not_posted`, `use_transfer_reversal` (the PB-side
/// leg of a normal-account transfer, funded by trust) or
/// `unknown_funding_type`. The route comes from the deposit's stored
/// `funding_type` and `pool`, never from the request.
pub fn refund_route(deposit: &TransactionRecord) -> Result<RefundRoute, AppError> {
    let refused = |reason: &str| -> Result<RefundRoute, AppError> {
        Err(AppError::DepositNotRefundable(
            deposit.id.to_string(),
            reason.to_string(),
        ))
    };
    if deposit.account_kind != AccountKind::Pb
        || deposit.transaction_type != TransactionType::Deposit
    {
        return refused("wrong_type");
    }
    if deposit.reverses_transaction_id.is_some() {
        return refused("is_itself_a_refund");
    }
    if deposit.direction != TransactionDirection::Inbound {
        return refused("wrong_type");
    }
    if deposit.status != TransactionStatus::Posted {
        return refused("not_posted");
    }
    match (deposit.funding_type.as_deref(), deposit.pool.as_deref()) {
        (Some("self"), Some("self")) => Ok(RefundRoute {
            pool: "self",
            sentinel: SELF_FUNDING_SOURCE_TB_ID,
        }),
        (Some("third_party"), Some("others")) => Ok(RefundRoute {
            pool: "others",
            sentinel: THIRD_PARTY_FUNDING_SOURCE_TB_ID,
        }),
        (Some("trust"), _) => refused("use_transfer_reversal"),
        _ => refused("unknown_funding_type"),
    }
}

/// What is left to refund after refunding `requested` of a deposit of
/// `deposit_amount`, of which `already_refunded` is refunded (pending and
/// posted refunds). Refuses a deposit with nothing left
/// (`DepositFullyRefunded`), whatever the amount, and an amount that is zero
/// or more than what is left (`RefundAmountInvalid`).
pub fn remaining_after(
    deposit_id: Uuid,
    deposit_amount: u64,
    already_refunded: u64,
    requested: u64,
) -> Result<u64, AppError> {
    let remaining = deposit_amount.saturating_sub(already_refunded);
    if remaining == 0 {
        return Err(AppError::DepositFullyRefunded(deposit_id.to_string()));
    }
    if requested == 0 || requested > remaining {
        return Err(AppError::RefundAmountInvalid {
            requested,
            remaining,
        });
    }
    Ok(remaining - requested)
}
```

In `crates/pba_service/src/domain/transaction.rs`:

1. After `is_deposit` (ends line 146) add:

```rust

    /// A deposit refund: one outbound `Deposit` row on a PB account that sends
    /// part of an earlier deposit back to where it came from, linked to it by
    /// `reverses_transaction_id`.
    pub fn is_deposit_refund(&self) -> bool {
        self.account_kind == crate::domain::account_kind::AccountKind::Pb
            && self.transaction_type == TransactionType::Deposit
            && self.direction == TransactionDirection::Outbound
            && self.reverses_transaction_id.is_some()
    }
```

2. In `type_label`, add a first arm above `(TransactionType::Deposit, TransactionStatus::Pending) => "Deposit (Pending)",` (line 154):

```rust
            (TransactionType::Deposit, _) if self.is_deposit_refund() => "Deposit refund",
```

In `crates/pba_service/src/repository/ledger_repo.rs`, after `pub const PAYMENT_REFUND_CODE: u16 = 210;` (line 33) add:

```rust
/// Transfer code of deposit refunds, pending and posted: from a deposit's pool
/// back to its funding source.
pub const DEPOSIT_REFUND_CODE: u16 = 150;
```

In `crates/pba_service/src/error.rs`:

1. In `enum AppError`, after `PaymentFullyRefunded(String),` (line 53) add:

```rust
    /// A deposit can't be refunded. `reason` is one of: not_posted,
    /// is_itself_a_refund, wrong_type, use_transfer_reversal,
    /// unknown_funding_type.
    DepositNotRefundable(String, String),
    /// The deposit's pending and posted refunds add up to its whole amount.
    DepositFullyRefunded(String),
```

2. In `Display`, after the `Self::PaymentFullyRefunded(id) => { … }` arm (lines 139-141) add:

```rust
            Self::DepositNotRefundable(id, reason) => {
                write!(f, "Deposit {id} cannot be refunded: {reason}")
            }
            Self::DepositFullyRefunded(id) => {
                write!(f, "Deposit {id} has already been fully refunded")
            }
```

3. In `smithy_error_type()`, after `Self::PaymentFullyRefunded(_) => "PaymentFullyRefundedError",` (line 196) add:

```rust
            Self::DepositNotRefundable(_, _) => "DepositNotRefundableError",
            Self::DepositFullyRefunded(_) => "DepositFullyRefundedError",
```

4. In `IntoResponse`, after `AppError::PaymentFullyRefunded(_) => (StatusCode::CONFLICT, "PaymentFullyRefunded"),` (line 240) add:

```rust
            AppError::DepositNotRefundable(_, _) => (StatusCode::CONFLICT, "DepositNotRefundable"),
            AppError::DepositFullyRefunded(_) => (StatusCode::CONFLICT, "DepositFullyRefunded"),
```

`one_of_each()` and the model shapes come in Task 2, with the operations that return these errors.

- [ ] **Step 4: Run the unit tests**

Run: `pbx 'cargo test -p pba-service --bin pba-service'`
Expected: all pass, the new tests included.

- [ ] **Step 5: Write the service**

Fill `crates/pba_service/src/service/deposit_refund_service.rs`:

```rust
//! Deposit refunds: a posted deposit goes back to where it came from, in
//! whole or in parts, more than once, behind an optional hold.
//!
//! A refund is one `transactions` row (`type=deposit`, `direction=outbound`,
//! the deposit's `pool` and `funding_type`, `reverses_transaction_id` = the
//! deposit, `correlation_id` = its own id) and one TigerBeetle transfer, code
//! 150, from the deposit's pool to its funding source. Refunds of one deposit
//! are checked one at a time, under a row lock on the deposit, as payment
//! refunds and transfer reversals are. What may be refunded is decided in
//! `service::deposit_refund`.

// Nothing calls this service until the API handlers exist (next commit),
// which removes this attribute.
#![allow(dead_code)]

use std::sync::Arc;

use uuid::Uuid;

use crate::domain::account::{AccountUse, PurposeBoundAccount};
use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{
    TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};
use crate::error::AppError;
use crate::repository::ledger_repo::{LedgerRepo, DEPOSIT_REFUND_CODE};
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::deposit_refund::{refund_route, remaining_after, RefundRoute};
use crate::service::hold::{check_row, plan_hold_update, resolve_hold, HoldAction, RowCheck};
use crate::service::idempotency::{check_replay, ensure_refund_row, ReplayFingerprint};
use crate::service::reversal::remaining_reversible;

/// A deposit refund as the API returns it.
#[derive(Debug, Clone)]
pub struct DepositRefundResult {
    pub refund_id: Uuid,
    pub original_deposit_id: Uuid,
    pub account_id: Uuid,
    /// The pool the refund debits: the deposit's.
    pub pool: String,
    /// The deposit's funding type: the refund credits that funding source.
    pub funding_type: String,
    pub amount: u64,
    pub original_amount: u64,
    /// What is left to refund of the deposit: after this refund when it is
    /// made, now for a replay, a post or a void.
    pub remaining_refundable: u64,
    pub status: TransactionStatus,
    pub gateway_ref: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl DepositRefundResult {
    fn new(refund: &TransactionRecord, deposit: &TransactionRecord, remaining_refundable: u64) -> Self {
        Self {
            refund_id: refund.id,
            original_deposit_id: deposit.id,
            account_id: refund.account_id,
            pool: refund.pool.clone().unwrap_or_default(),
            funding_type: refund.funding_type.clone().unwrap_or_default(),
            amount: refund.amount,
            original_amount: deposit.amount,
            remaining_refundable,
            status: refund.status,
            gateway_ref: refund.gateway_ref.clone(),
            created_at: refund.created_at,
        }
    }
}

/// A refund that passed every check, ready to record.
struct NewRefund<'a> {
    amount: u64,
    /// `Some` for a hold: its timeout in seconds.
    timeout: Option<u32>,
    description: Option<&'a str>,
    gateway_ref: Option<&'a str>,
    idempotency_key: Option<&'a str>,
}

pub struct DepositRefundService {
    pub account_repo: Arc<PbAccountRepo>,
    pub ledger_repo: Arc<LedgerRepo>,
    pub transaction_repo: Arc<TransactionRepo>,
    pub default_timeout_seconds: u32,
}

impl DepositRefundService {
    pub fn new(
        account_repo: Arc<PbAccountRepo>,
        ledger_repo: Arc<LedgerRepo>,
        transaction_repo: Arc<TransactionRepo>,
        default_timeout_seconds: u32,
    ) -> Self {
        Self {
            account_repo,
            ledger_repo,
            transaction_repo,
            default_timeout_seconds,
        }
    }

    /// Refunds `amount` of the posted deposit `deposit_id` on the PB account
    /// `account_id`: at once, or with `pending` behind a hold that expires
    /// after `timeout_seconds` (default: the service's).
    #[allow(clippy::too_many_arguments)]
    pub async fn refund_deposit(
        &self,
        account_id: Uuid,
        deposit_id: Uuid,
        amount: u64,
        pending: bool,
        timeout_seconds: Option<u32>,
        description: Option<&str>,
        gateway_ref: Option<&str>,
        idempotency_key: Option<&str>,
    ) -> Result<DepositRefundResult, AppError> {
        // Step 1: a key that is already committed replays without taking the
        // deposit's row lock.
        if let Some(key) = idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key(AccountKind::Pb, account_id, key)
                .await?
            {
                return self.replay(existing, account_id, deposit_id, amount, key).await;
            }
        }

        // Step 2: load the account before taking the lock, so no query needs
        // a second pool connection while the lock is held.
        let account = self.account_repo.get_account(account_id).await?;

        // Step 3: lock the deposit's row until commit, so refunds of one
        // deposit are checked one at a time. Every query below runs on this
        // transaction's connection.
        let mut tx = self.transaction_repo.pool().begin().await?;
        let deposit = self
            .transaction_repo
            .get_by_id_for_update(&mut tx, deposit_id, account_id)
            .await?;

        // Step 4: check the key again under the lock: a concurrent request
        // with the same key waited here for the first one to commit. Roll back
        // first, so the replay's reads don't run while the lock is held.
        if let Some(key) = idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key_in_tx(&mut tx, AccountKind::Pb, account_id, key)
                .await?
            {
                tx.rollback().await?;
                return self.replay(existing, account_id, deposit_id, amount, key).await;
            }
        }

        // Step 5: a posted self- or third-party-funded deposit, on an account
        // that allows money out.
        let route = refund_route(&deposit)?;
        account
            .status
            .check(account_id, AccountUse::MoneyOut)
            .map_err(AppError::PbAccountNotActive)?;

        // Step 6: what is left to refund, summed under the lock. Pending and
        // posted refunds count; a voided one frees its amount.
        let already_refunded = self
            .transaction_repo
            .sum_reversals_of_in_tx(&mut tx, deposit.id)
            .await?;
        let remaining = remaining_after(deposit.id, deposit.amount, already_refunded, amount)?;

        // Step 7: the refund's row and its TigerBeetle transfer, then commit.
        let refund = NewRefund {
            amount,
            timeout: pending.then(|| timeout_seconds.unwrap_or(self.default_timeout_seconds)),
            description,
            gateway_ref,
            idempotency_key,
        };
        let row = self.record(tx, &account, &deposit, route, refund).await?;
        tracing::info!(
            refund_id = %row.id,
            deposit_id = %deposit.id,
            account_id = %account_id,
            amount,
            remaining_refundable = remaining,
            status = row.status.as_str(),
            "Deposit refund recorded"
        );
        Ok(DepositRefundResult::new(&row, &deposit, remaining))
    }

    pub async fn post_refund(
        &self,
        account_id: Uuid,
        refund_id: Uuid,
    ) -> Result<DepositRefundResult, AppError> {
        self.resolve(account_id, refund_id, HoldAction::Post).await
    }

    pub async fn void_refund(
        &self,
        account_id: Uuid,
        refund_id: Uuid,
    ) -> Result<DepositRefundResult, AppError> {
        self.resolve(account_id, refund_id, HoldAction::Void).await
    }

    /// Posts or voids the refund `refund_id` under a lock on its row, and
    /// writes the state TigerBeetle reports. A refund already in the asked
    /// state answers as it is; one in the other final state, or a post of an
    /// expired hold, answers `TransactionNotPending`.
    async fn resolve(
        &self,
        account_id: Uuid,
        refund_id: Uuid,
        action: HoldAction,
    ) -> Result<DepositRefundResult, AppError> {
        // Load the account before taking the lock; it is checked once the
        // refund is known to exist.
        let account = self.account_repo.get_account(account_id).await;
        let mut tx = self.transaction_repo.pool().begin().await?;
        let row = self
            .transaction_repo
            .get_by_id_for_update(&mut tx, refund_id, account_id)
            .await?;
        if !row.is_deposit_refund() {
            return Err(AppError::TransactionNotFound(refund_id.to_string()));
        }
        account?
            .status
            .check(account_id, AccountUse::HoldResolution)
            .map_err(AppError::PbAccountNotActive)?;

        let posted = TransactionType::Deposit.posted_status();
        let status = match check_row(row.status, action, posted) {
            RowCheck::AlreadyDone => row.status,
            RowCheck::Conflict => {
                return Err(AppError::TransactionNotPending(refund_id.to_string()));
            }
            RowCheck::Pending => {
                let resolution = resolve_hold(&self.ledger_repo, row.tb_transfer_id, action).await?;
                let update = plan_hold_update(action, resolution, posted);
                self.transaction_repo
                    .update_status_in_tx(&mut tx, row.id, update.row_status)
                    .await?;
                if update.conflict {
                    tx.commit().await?;
                    return Err(AppError::TransactionNotPending(refund_id.to_string()));
                }
                update.row_status
            }
        };
        tx.commit().await?;
        tracing::info!(
            refund_id = %refund_id,
            account_id = %account_id,
            action = ?action,
            status = status.as_str(),
            "Deposit refund resolved"
        );
        self.result_for(TransactionRecord { status, ..row }).await
    }

    /// Inserts the refund's row and moves the money in TigerBeetle inside
    /// `tx`, then commits. Any error drops `tx`, which rolls the row back.
    async fn record(
        &self,
        mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
        account: &PurposeBoundAccount,
        deposit: &TransactionRecord,
        route: RefundRoute,
        refund: NewRefund<'_>,
    ) -> Result<TransactionRecord, AppError> {
        let refund_id = Uuid::now_v7();
        let status = if refund.timeout.is_some() {
            TransactionStatus::Pending
        } else {
            TransactionStatus::Posted
        };
        let row = self
            .transaction_repo
            .insert_in_tx(
                &mut tx,
                refund_id,
                account.id,
                AccountKind::Pb,
                TransactionType::Deposit,
                status,
                refund.amount,
                Some(route.pool),
                TransactionDirection::Outbound,
                None,
                None,
                refund.gateway_ref,
                refund.timeout,
                None,
                None,
                refund.description,
                deposit.funding_type.as_deref(),
                0,
                refund.idempotency_key,
                Some(refund_id),
                Some(deposit.id),
            )
            .await?;
        let tb_transfer_id = self
            .move_money(route.debit_account(account), route, refund.amount, refund.timeout)
            .await?;
        if let Some(tb_transfer_id) = tb_transfer_id {
            self.transaction_repo
                .update_tb_transfer_id_in_tx(&mut tx, refund_id, tb_transfer_id)
                .await?;
        }
        tx.commit().await?;
        Ok(TransactionRecord {
            tb_transfer_id: tb_transfer_id.unwrap_or(0),
            ..row
        })
    }

    /// Debits `debit` (the deposit's pool) and credits the route's funding
    /// source in TigerBeetle, code 150: a pending transfer, whose id is
    /// returned, when `timeout` is set; a posted one otherwise. A pool that
    /// holds less is `InsufficientFunds` with what it can give now.
    async fn move_money(
        &self,
        debit: u128,
        route: RefundRoute,
        amount: u64,
        timeout: Option<u32>,
    ) -> Result<Option<u128>, AppError> {
        let moved = match timeout {
            Some(timeout) => self
                .ledger_repo
                .create_pending_transfer(debit, route.sentinel, amount, DEPOSIT_REFUND_CODE, timeout)
                .await
                .map(Some),
            None => self
                .ledger_repo
                .create_transfer(debit, route.sentinel, amount, DEPOSIT_REFUND_CODE)
                .await
                .map(|()| None),
        };
        match moved {
            Err(AppError::ExceedsBalance) => {
                let available = self.ledger_repo.get_single_balance(debit).await?.available();
                Err(AppError::InsufficientFunds {
                    requested: amount,
                    available,
                })
            }
            other => other,
        }
    }

    /// Returns the refund an idempotency key already made, if this request
    /// matches it; `IdempotencyKeyConflict` if the key was used for anything
    /// else. A refund's pool comes from its deposit, so the deposit and the
    /// amount are all there is to compare.
    async fn replay(
        &self,
        existing: TransactionRecord,
        account_id: Uuid,
        deposit_id: Uuid,
        amount: u64,
        key: &str,
    ) -> Result<DepositRefundResult, AppError> {
        let stored_deposit = ensure_refund_row(&existing, TransactionType::Deposit, key)?;
        check_replay(
            &ReplayFingerprint::refund(
                TransactionType::Deposit,
                AccountKind::Pb,
                existing.account_id,
                stored_deposit,
                existing.amount,
            ),
            &ReplayFingerprint::refund(
                TransactionType::Deposit,
                AccountKind::Pb,
                account_id,
                deposit_id,
                amount,
            ),
            key,
        )?;
        self.result_for(existing).await
    }

    /// The result for a refund row, with what is left to refund of its
    /// deposit now. Read without the deposit's lock, as payment refund
    /// replays are.
    async fn result_for(&self, refund: TransactionRecord) -> Result<DepositRefundResult, AppError> {
        let deposit_id = refund.reverses_transaction_id.ok_or_else(|| {
            AppError::DatabaseError(format!("deposit refund {} has no deposit", refund.id))
        })?;
        let deposit = self.transaction_repo.get_transaction(deposit_id).await?;
        let refunds = self.transaction_repo.find_reversals_of(deposit.id).await?;
        Ok(DepositRefundResult::new(
            &refund,
            &deposit,
            remaining_reversible(deposit.amount, &refunds),
        ))
    }
}
```

`remaining_reversible` (PR 3) applies the rule the sum under the lock applies, `status <> 'voided'`, to rows read without the lock. Its name says "reversible" because PR 3 wrote it for transfers; the rule is the same for deposits.

- [ ] **Step 6: Format, lint and unit tests**

Run: `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean; all unit tests pass. rustc treats items under `allow(dead_code)` as used, so what the service calls counts as used too. If clippy still reports something the service uses as never used (in `deposit_refund.rs`, the two error variants or `DEPOSIT_REFUND_CODE`), add the same `allow` to that file or item with the same comment, and remove it with the service's in Task 2.

No e2e run: nothing reaches the service yet.

- [ ] **Step 7: Commit**

```bash
git add crates/pba_service/src/service/deposit_refund.rs \
        crates/pba_service/src/service/deposit_refund_service.rs \
        crates/pba_service/src/service.rs \
        crates/pba_service/src/repository/ledger_repo.rs \
        crates/pba_service/src/domain/transaction.rs \
        crates/pba_service/src/error.rs
git commit -m "feat(service): refund a posted deposit"
```

---

### Task 2: Deposit refund endpoints

Three commits: the API (model, DTOs, handlers, routes, README), the regenerated SDK, and the e2e steps and scenarios. The steps call the new SDK operations, so they can't compile before the SDK is regenerated. They are still written before the handlers: regenerate the SDK locally first, watch the scenarios fail against a server with no routes, then add the routes. The commits are then carved from the working tree by staging explicit paths.

**Files:**
- Modify: `crates/pba_service/src/error.rs` (`one_of_each()`, after `AppError::PaymentFullyRefunded("t".into()),`, line 479)
- Modify: `model/deposit.smithy` (append after line 307), `model/main.smithy:18-20`
- Regenerate: `crates/pba_client/`, `crates/pba_service/src/api/openapi.json`
- Modify: `crates/pba_service/src/service/deposit_refund_service.rs` (remove the `allow`)
- Modify: `crates/pba_service/src/main.rs` (imports lines 22-29; `AppState` line 34; services after line 245; `state` after line 287)
- Modify: `crates/pba_service/src/api/dto.rs` (append at the end)
- Modify: `crates/pba_service/src/api/handlers/pb.rs` (imports lines 5-10; handlers after `void_deposit`, line 190)
- Modify: `crates/pba_service/src/api/routes.rs` (after line 48)
- Modify: `README.md` (API table, line 40; status table header, line 55)
- Modify: `crates/pba_service/tests/e2e.rs`, `tests/steps/mod.rs`
- Create: `crates/pba_service/tests/steps/deposit_refund_steps.rs`, `crates/pba_service/tests/features/deposit_refund.feature`

- [ ] **Step 1: Write the failing model test**

In `crates/pba_service/src/error.rs`, `one_of_each()`, after `AppError::PaymentFullyRefunded("t".into()),` add:

```rust
            AppError::DepositNotRefundable("d".into(), "not_posted".into()),
            AppError::DepositFullyRefunded("d".into()),
```

Run: `pbx 'cargo test -p pba-service --bin pba-service error::'`
Expected: `every_error_maps_to_a_model_shape_with_the_same_status` FAILS: `DepositNotRefundable("d", "not_posted") maps to DepositNotRefundableError, which model/*.smithy does not define as an @error with @httpError`.

- [ ] **Step 2: Add the operations and the shapes to the model**

Append to `model/deposit.smithy`:

```smithy

/// Refund a posted deposit to where it came from, in whole or in part.
///
/// Debits the deposit's pool and credits the deposit's funding source: a
/// self-funded deposit goes back to the self funding source, a third-party
/// deposit to the third-party funding source. Records one new outbound
/// deposit row that links to the deposit; the deposit itself is not changed.
///
/// A deposit can be refunded in parts, more than once, until its whole amount
/// is refunded: pending and posted refunds count toward it, a voided one frees
/// its amount. Only posted self- and third-party-funded deposits can be
/// refunded; the PB-side leg of a normal-account transfer (funding type
/// `trust`) is undone with ReverseNormalAccountTransfer. The account must
/// allow money out (active or settling). If the pool holds less than the
/// amount, returns InsufficientFunds with the available amount.
///
/// Set `pending` to place a hold, then post or void it with
/// PostPBAccountDepositRefund or VoidPBAccountDepositRefund. Repeating a
/// request with the same `idempotency_key` returns the first refund.
@http(method: "POST", uri: "/pb-accounts/{account_id}/deposits/{deposit_id}/refund", code: 201)
operation RefundPBAccountDeposit with [MoneyMovementOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        deposit_id: String

        @required
        amount: Money

        pending: Boolean

        timeout_seconds: Integer

        description: String

        gateway_ref: String

        idempotency_key: String
    }
    output := with [DepositRefundResponseMixin] {}
    errors: [
        TransactionNotFoundError
        DepositNotRefundableError
        DepositFullyRefundedError
        RefundAmountInvalidError
        InsufficientFundsError
    ]
}

/// Post a pending deposit refund: the money leaves the pool. Posting a posted
/// refund returns it unchanged; posting a voided or expired one returns
/// TransactionNotPending.
@http(method: "POST", uri: "/pb-accounts/{account_id}/deposit-refunds/{refund_id}/post", code: 200)
operation PostPBAccountDepositRefund with [HoldOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        refund_id: String
    }
    output := with [DepositRefundResponseMixin] {}
}

/// Void a pending deposit refund: the hold is released and its amount can be
/// refunded again. Voiding a voided or expired refund returns it voided;
/// voiding a posted one returns TransactionNotPending.
@http(method: "POST", uri: "/pb-accounts/{account_id}/deposit-refunds/{refund_id}/void", code: 200)
operation VoidPBAccountDepositRefund with [HoldOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        refund_id: String
    }
    output := with [DepositRefundResponseMixin] {}
}

@mixin
structure DepositRefundResponseMixin {
    /// Post or void a pending refund with this id.
    @required
    refund_id: String

    @required
    original_deposit_id: String

    @required
    account_id: String

    /// The pool the refund debits: the deposit's (`self` or `others`).
    @required
    pool: String

    /// The deposit's funding type (`self` or `third_party`): the refund
    /// credits that funding source.
    @required
    funding_type: String

    @required
    amount: Money

    /// The deposit's amount.
    @required
    original_amount: Money

    /// What is left to refund of the deposit after this refund. A replay, a
    /// post or a void reports what is left now.
    @required
    remaining_refundable: Money

    /// `pending`, `posted` or `voided`.
    @required
    status: String

    gateway_ref: String

    @required
    created_at: DateTime
}

/// The deposit can't be refunded. The message names the reason: `not_posted`,
/// `is_itself_a_refund`, `wrong_type`, `use_transfer_reversal` (the PB-side
/// leg of a normal-account transfer: reverse the transfer instead) or
/// `unknown_funding_type`.
@error("client")
@httpError(409)
structure DepositNotRefundableError {
    @required
    error: String
    @required
    message: String
}

/// The whole deposit has been refunded: its pending and posted refunds add up
/// to it. Voiding a pending refund frees its amount.
@error("client")
@httpError(409)
structure DepositFullyRefundedError {
    @required
    error: String
    @required
    message: String
}
```

In `model/main.smithy`, after `VoidPBAccountDeposit` (line 20) add:

```smithy
        RefundPBAccountDeposit
        PostPBAccountDepositRefund
        VoidPBAccountDepositRefund
```

Run (host, repo root): `just smithy-validate`
Expected: no errors.

Run: `pbx 'cargo test -p pba-service --bin pba-service error::'`
Expected: all pass.

- [ ] **Step 3: Regenerate the SDK (not committed yet)**

Run (host): `just smithy-build`, then the orphan check from Commands; delete what it lists.
Run: `git status --short crates/pba_client crates/pba_service/src/api/openapi.json`
Expected: new `refund_pb_account_deposit`, `post_pb_account_deposit_refund` and `void_pb_account_deposit_refund` operation modules, the two error shapes, and `openapi.json` changed.

- [ ] **Step 4: Add the World fields and the steps**

In `crates/pba_service/tests/e2e.rs`, before the field `db: Option<sqlx::PgPool>,` and its doc comment (`/// Connection to the e2e database, opened on first use by steps that`) add:

```rust
    /// Last deposit refund: its id, status and what it left to refund
    last_deposit_refund_id: Option<String>,
    last_deposit_refund_status: Option<String>,
    last_deposit_refund_remaining: Option<i64>,
    /// The deposit refund recorded before the last one, to compare a replay
    previous_deposit_refund_id: Option<String>,
    /// Posted credits of a funding source, noted before a refund
    noted_funding_source_credits: Option<u128>,
```

and in `Default`, before `db: None,`:

```rust
            last_deposit_refund_id: None,
            last_deposit_refund_status: None,
            last_deposit_refund_remaining: None,
            previous_deposit_refund_id: None,
            noted_funding_source_credits: None,
```

In `crates/pba_service/tests/steps/mod.rs`, add `pub mod deposit_refund_steps;` after `pub mod common_steps;`.

Create `crates/pba_service/tests/steps/deposit_refund_steps.rs`:

```rust
//! Deposit refund steps: refunds of the scenario's last deposit, their post
//! and void, and the funding source a refund returns money to.

use cucumber::{then, when};

use super::hold_steps::tigerbeetle;
use crate::PbaWorld;

/// TigerBeetle ids of the funding sources deposits come from
/// (`SELF_FUNDING_SOURCE_TB_ID` and `THIRD_PARTY_FUNDING_SOURCE_TB_ID` in
/// `src/repository/ledger_repo.rs`).
const SELF_FUNDING_SOURCE_TB_ID: u128 = u128::MAX - 10;
const THIRD_PARTY_FUNDING_SOURCE_TB_ID: u128 = u128::MAX - 14;

fn pb_id(world: &PbaWorld) -> String {
    world.account_id.clone().expect("No PB account ID")
}

fn deposit_id(world: &PbaWorld) -> String {
    world.last_deposit_id.clone().expect("No deposit recorded")
}

fn refund_id(world: &PbaWorld) -> String {
    world
        .last_deposit_refund_id
        .clone()
        .expect("No deposit refund recorded")
}

/// Records a deposit refund the service returned.
fn record_refund(world: &mut PbaWorld, id: &str, status: &str, remaining: i64) {
    world.previous_deposit_refund_id = world.last_deposit_refund_id.replace(id.to_string());
    world.last_deposit_refund_status = Some(status.to_string());
    world.last_deposit_refund_remaining = Some(remaining);
    world.last_error = None;
}

/// Asks for a refund of `amount` of the last deposit; records the refund or
/// the error.
async fn refund(
    world: &mut PbaWorld,
    amount: i64,
    pending: bool,
    timeout_seconds: Option<i32>,
    key: Option<String>,
) {
    let result = world
        .client
        .refund_pb_account_deposit()
        .account_id(pb_id(world))
        .deposit_id(deposit_id(world))
        .amount(amount)
        .pending(pending)
        .set_timeout_seconds(timeout_seconds)
        .set_idempotency_key(key)
        .send()
        .await;
    match result {
        Ok(out) => record_refund(
            world,
            out.refund_id(),
            out.status(),
            out.remaining_refundable(),
        ),
        Err(e) => world.last_error = Some(crate::pba_error(&e)),
    }
}

#[when(regex = r"^I (?:attempt to )?refund (\d+) paisa of the last deposit$")]
async fn refund_last_deposit(world: &mut PbaWorld, amount: i64) {
    refund(world, amount, false, None, None).await;
}

#[when(regex = r#"^I refund (\d+) paisa of the last deposit with idempotency key "([^"]*)"$"#)]
async fn refund_last_deposit_with_key(world: &mut PbaWorld, amount: i64, key: String) {
    refund(world, amount, false, None, Some(key)).await;
}

#[when(regex = r"^I place a hold to refund (\d+) paisa of the last deposit$")]
async fn hold_refund_of_last_deposit(world: &mut PbaWorld, amount: i64) {
    refund(world, amount, true, None, None).await;
}

#[when(regex = r"^I place a hold to refund (\d+) paisa of the last deposit with timeout (\d+) seconds?$")]
async fn hold_refund_with_timeout(world: &mut PbaWorld, amount: i64, timeout_seconds: i32) {
    refund(world, amount, true, Some(timeout_seconds), None).await;
}

/// Posts or voids the last deposit refund; records the refund or the error.
async fn resolve(world: &mut PbaWorld, post: bool) {
    let client = world.client.clone();
    let (account, refund) = (pb_id(world), refund_id(world));
    let result = if post {
        client
            .post_pb_account_deposit_refund()
            .account_id(account)
            .refund_id(refund)
            .send()
            .await
            .map(|out| {
                (
                    out.refund_id().to_string(),
                    out.status().to_string(),
                    out.remaining_refundable(),
                )
            })
            .map_err(|e| crate::pba_error(&e))
    } else {
        client
            .void_pb_account_deposit_refund()
            .account_id(account)
            .refund_id(refund)
            .send()
            .await
            .map(|out| {
                (
                    out.refund_id().to_string(),
                    out.status().to_string(),
                    out.remaining_refundable(),
                )
            })
            .map_err(|e| crate::pba_error(&e))
    };
    match result {
        Ok((id, status, remaining)) => record_refund(world, &id, &status, remaining),
        Err(err) => world.last_error = Some(err),
    }
}

#[when(regex = r"^I (?:attempt to )?post the deposit refund$")]
async fn post_deposit_refund(world: &mut PbaWorld) {
    resolve(world, true).await;
}

#[when(regex = r"^I (?:attempt to )?void the deposit refund$")]
async fn void_deposit_refund(world: &mut PbaWorld) {
    resolve(world, false).await;
}

#[when(regex = r"^(\d+) concurrent refunds of (\d+) paisa are attempted on the last deposit$")]
async fn concurrent_refunds(world: &mut PbaWorld, count: usize, amount: i64) {
    let (account, deposit) = (pb_id(world), deposit_id(world));
    let requests = (0..count).map(|_| {
        let client = world.client.clone();
        let (account, deposit) = (account.clone(), deposit.clone());
        async move {
            client
                .refund_pb_account_deposit()
                .account_id(account)
                .deposit_id(deposit)
                .amount(amount)
                .send()
                .await
        }
    });
    let results = futures::future::join_all(requests).await;
    let failures: Vec<String> = results
        .iter()
        .filter_map(|r| r.as_ref().err().map(|e| crate::error_kind(e)))
        .collect();
    world.concurrent_successes = Some(results.len() - failures.len());
    world.concurrent_failures = Some(failures.len());
    world.concurrent_failure_kinds = Some(failures);
}

/// Makes the PB-side leg of the last normal → PB transfer the scenario's last
/// deposit: an inbound deposit row funded by trust.
#[when("the transfer's PB-side leg is the last deposit")]
async fn transfer_leg_is_last_deposit(world: &mut PbaWorld) {
    let correlation_id = world
        .last_transfer_correlation_id
        .clone()
        .expect("No transfer recorded");
    let listed = world
        .client
        .list_pb_account_transactions()
        .account_id(pb_id(world))
        .send()
        .await
        .expect("Failed to list PB account transactions");
    let leg = listed
        .transactions()
        .iter()
        .find(|t| t.correlation_id() == Some(correlation_id.as_str()))
        .map(|t| t.id().to_string())
        .expect("No PB-side leg with the transfer's correlation_id");
    world.last_deposit_id = Some(leg);
}

/// Posted credits of a funding source: what deposit refunds have returned to
/// it. Only deposit refunds credit the funding sources, and scenarios run one
/// at a time, so the change within a scenario is that scenario's refunds.
async fn funding_source_credits(source: &str) -> u128 {
    let id = match source {
        "self" => SELF_FUNDING_SOURCE_TB_ID,
        "third-party" => THIRD_PARTY_FUNDING_SOURCE_TB_ID,
        other => panic!("Unknown funding source {other:?}"),
    };
    let accounts = tigerbeetle()
        .lookup_accounts(vec![id])
        .await
        .unwrap_or_else(|e| panic!("TigerBeetle lookup failed: {e:?}"));
    accounts
        .first()
        .unwrap_or_else(|| panic!("No {source} funding source in TigerBeetle"))
        .credits_posted()
}

#[when(regex = r"^I note the (self|third-party) funding source's refunds$")]
async fn note_funding_source(world: &mut PbaWorld, source: String) {
    world.noted_funding_source_credits = Some(funding_source_credits(&source).await);
}

#[then(regex = r#"^the deposit refund is "([^"]*)"$"#)]
async fn deposit_refund_is(world: &mut PbaWorld, expected: String) {
    assert!(
        world.last_error.is_none(),
        "the deposit refund failed: {:?}",
        world.last_error
    );
    assert_eq!(
        world.last_deposit_refund_status.as_deref(),
        Some(expected.as_str())
    );
}

#[then(regex = r"^the deposit refund leaves (\d+) to refund$")]
async fn deposit_refund_leaves(world: &mut PbaWorld, expected: i64) {
    assert!(
        world.last_error.is_none(),
        "the deposit refund failed: {:?}",
        world.last_error
    );
    assert_eq!(world.last_deposit_refund_remaining, Some(expected));
}

#[then("the replay returned the same deposit refund")]
async fn replay_returned_same_refund(world: &mut PbaWorld) {
    assert!(
        world.last_error.is_none(),
        "the replay failed: {:?}",
        world.last_error
    );
    assert_eq!(
        world.last_deposit_refund_id, world.previous_deposit_refund_id,
        "the replay made a new refund"
    );
}

#[then(regex = r"^(\d+) of the concurrent deposit refunds succeeds?$")]
async fn concurrent_refunds_succeed(world: &mut PbaWorld, expected: usize) {
    assert_eq!(
        world.concurrent_successes,
        Some(expected),
        "failures: {:?}",
        world.concurrent_failure_kinds
    );
}

#[then(regex = r#"^the other concurrent deposit refunds fail with "([^"]*)"$"#)]
async fn other_concurrent_refunds_fail_with(world: &mut PbaWorld, expected: String) {
    let kinds = world
        .concurrent_failure_kinds
        .as_ref()
        .expect("No concurrent refunds recorded");
    assert!(!kinds.is_empty(), "expected some refunds to fail");
    assert!(
        kinds.iter().all(|k| k == &expected),
        "expected every failure to be {expected}, got {kinds:?}"
    );
}

#[then("the account's transactions include the deposit refund")]
async fn transactions_include_refund(world: &mut PbaWorld) {
    let refund = refund_id(world);
    let listed = world
        .client
        .list_pb_account_transactions()
        .account_id(pb_id(world))
        .send()
        .await
        .expect("Failed to list PB account transactions");
    let row = listed
        .transactions()
        .iter()
        .find(|t| t.id() == refund)
        .unwrap_or_else(|| panic!("Deposit refund {refund} is not listed"));
    assert_eq!(row.r#type().as_str(), "deposit");
    assert_eq!(row.direction().as_str(), "outbound");
    assert_eq!(row.status().as_str(), "posted");
    assert_eq!(row.pool().map(|p| p.as_str()), Some("self"));
    assert_eq!(row.correlation_id(), Some(refund.as_str()));
}

#[then(regex = r"^the (self|third-party) funding source got (\d+) paisa back$")]
async fn funding_source_got_back(world: &mut PbaWorld, source: String, expected: u128) {
    let before = world
        .noted_funding_source_credits
        .expect("Note the funding source's refunds first");
    let now = funding_source_credits(&source).await;
    assert_eq!(now - before, expected, "{source} funding source credits");
}
```

These existing steps are reused, unchanged: `the refund fails with "…"`, `the refund fails with "…" reason "…"`, `the refund error remaining field is …` (`payment_steps.rs:533-563`, they read `last_error`); `the error message contains "…"` (`common_steps.rs`); `I wait … seconds for the timeout poller` (`payment_steps.rs:757`); the balance steps of `deposit_steps.rs`; `I withdraw …`; the status steps of `account_status_steps.rs`.

- [ ] **Step 5: Write the failing scenarios**

Create `crates/pba_service/tests/features/deposit_refund.feature`:

```gherkin
Feature: Deposit refunds
  A posted deposit can be refunded to where it came from, in whole or in
  parts, more than once, until its whole amount is refunded. A refund debits
  the deposit's pool and credits its funding source. Pending and posted
  refunds count toward the amount refunded; a voided one frees its amount.

  @api
  Scenario: A full deposit refund returns the money to the self funding source
    Given a "health" account exists for holder "dr-ann-01" with origin IFSC "HDFC0037001" and account number "9037001001"
    When I deposit 5000 from IFSC "HDFC0037001" account "9037001001"
    And I note the self funding source's refunds
    And I refund 5000 paisa of the last deposit
    Then the deposit refund is "posted"
    And the deposit refund leaves 0 to refund
    And the self contribution should be 0
    And the self funding source got 5000 paisa back

  @api
  Scenario: A third-party deposit refund returns the money from the others pool to the third-party funding source
    Given a "health" account exists for holder "dr-ben-01" with origin IFSC "HDFC0037002" and account number "9037002001"
    When I deposit 3000 from IFSC "ICIC0009999" account "9876543210" with funding type "third_party"
    And I note the third-party funding source's refunds
    And I refund 1000 paisa of the last deposit
    Then the deposit refund is "posted"
    And the deposit refund leaves 2000 to refund
    And the others contribution should be 2000
    And the third-party funding source got 1000 paisa back

  @api
  Scenario: Two partial deposit refunds succeed; a third over what is left is refused
    Given a "health" account exists for holder "dr-cat-01" with origin IFSC "HDFC0037003" and account number "9037003001"
    When I deposit 5000 from IFSC "HDFC0037003" account "9037003001"
    And I refund 2000 paisa of the last deposit
    Then the deposit refund leaves 3000 to refund
    When I refund 1000 paisa of the last deposit
    Then the deposit refund leaves 2000 to refund
    When I attempt to refund 2500 paisa of the last deposit
    Then the refund fails with "RefundAmountInvalid"
    And the refund error remaining field is 2000
    And the self contribution should be 2000

  @api
  Scenario: Once a deposit is fully refunded, any further deposit refund is refused
    Given a "health" account exists for holder "dr-dan-01" with origin IFSC "HDFC0037004" and account number "9037004001"
    When I deposit 2000 from IFSC "HDFC0037004" account "9037004001"
    And I refund 2000 paisa of the last deposit
    Then the deposit refund leaves 0 to refund
    When I attempt to refund 1 paisa of the last deposit
    Then the refund fails with "DepositFullyRefunded"
    And the self contribution should be 0

  @api
  Scenario: A zero deposit refund is refused
    Given a "health" account exists for holder "dr-eve-01" with origin IFSC "HDFC0037005" and account number "9037005001"
    When I deposit 2000 from IFSC "HDFC0037005" account "9037005001"
    And I attempt to refund 0 paisa of the last deposit
    Then the refund fails with "RefundAmountInvalid"
    And the self contribution should be 2000

  @api
  Scenario: A deposit refund larger than what the pool holds now is refused with what is available
    Given a "health" account exists for holder "dr-fay-01" with origin IFSC "HDFC0037006" and account number "9037006001"
    When I deposit 5000 from IFSC "HDFC0037006" account "9037006001"
    And I withdraw 4000
    And I attempt to refund 2000 paisa of the last deposit
    Then the refund fails with "InsufficientFunds"
    And the error message contains "available 1000"
    And the self contribution should be 1000

  @api
  Scenario: Concurrent deposit refunds that together exceed the deposit: one is refused
    Given a "health" account exists for holder "dr-gus-01" with origin IFSC "HDFC0037007" and account number "9037007001"
    When I deposit 3000 from IFSC "HDFC0037007" account "9037007001"
    And 2 concurrent refunds of 2000 paisa are attempted on the last deposit
    Then 1 of the concurrent deposit refunds succeeds
    And the other concurrent deposit refunds fail with "RefundAmountInvalid"
    And the self contribution should be 1000

  @api
  Scenario: A pending deposit refund holds the money until it is posted
    Given a "health" account exists for holder "dr-hal-01" with origin IFSC "HDFC0037008" and account number "9037008001"
    When I deposit 5000 from IFSC "HDFC0037008" account "9037008001"
    And I note the self funding source's refunds
    And I place a hold to refund 2000 paisa of the last deposit
    Then the deposit refund is "pending"
    And the deposit refund leaves 3000 to refund
    And the self contribution should be 5000
    And the available self should be 3000
    And the self funding source got 0 paisa back
    When I post the deposit refund
    Then the deposit refund is "posted"
    And the self contribution should be 3000
    And the available self should be 3000
    And the self funding source got 2000 paisa back
    When I post the deposit refund
    Then the deposit refund is "posted"
    When I attempt to void the deposit refund
    Then the refund fails with "TransactionNotPending"

  @api
  Scenario: A voided pending deposit refund frees its amount
    Given a "health" account exists for holder "dr-ivy-01" with origin IFSC "HDFC0037009" and account number "9037009001"
    When I deposit 2000 from IFSC "HDFC0037009" account "9037009001"
    And I place a hold to refund 1500 paisa of the last deposit
    And I attempt to refund 1000 paisa of the last deposit
    Then the refund fails with "RefundAmountInvalid"
    And the refund error remaining field is 500
    When I void the deposit refund
    Then the deposit refund is "voided"
    And the deposit refund leaves 2000 to refund
    And the available self should be 2000
    When I refund 2000 paisa of the last deposit
    Then the deposit refund is "posted"
    And the deposit refund leaves 0 to refund
    And the self contribution should be 0

  @api
  Scenario: A pending deposit refund that times out is voided and frees its amount
    Given a "health" account exists for holder "dr-jay-01" with origin IFSC "HDFC0037010" and account number "9037010001"
    When I deposit 2000 from IFSC "HDFC0037010" account "9037010001"
    And I place a hold to refund 1500 paisa of the last deposit with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And I attempt to post the deposit refund
    Then the refund fails with "TransactionNotPending"
    When I void the deposit refund
    Then the deposit refund is "voided"
    And the deposit refund leaves 2000 to refund
    And the available self should be 2000
    And the self contribution should be 2000

  @api
  Scenario: A deposit refund of the PB-side leg of a transfer is refused: reverse the transfer instead
    Given a normal account exists for holder "dr-kit-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "dr-kit-01" with origin IFSC "HDFC0037011" and account number "9037011001"
    When I transfer 3000 paisa from the normal account to the PB account
    And the transfer's PB-side leg is the last deposit
    And I attempt to refund 1000 paisa of the last deposit
    Then the refund fails with "DepositNotRefundable" reason "use_transfer_reversal"
    And the others contribution should be 3000

  @api
  Scenario: A deposit refund of a pending deposit is refused
    Given a "health" account exists for holder "dr-lou-01" with origin IFSC "HDFC0037012" and account number "9037012001"
    When I create a pending deposit of 5000 from IFSC "HDFC0037012" account "9037012001"
    And I attempt to refund 1000 paisa of the last deposit
    Then the refund fails with "DepositNotRefundable" reason "not_posted"

  @api
  Scenario Outline: A deposit refund when the account is <status>
    Given a "health" account exists for holder "dr-max-01" with origin IFSC "HDFC0037013" and account number "9037013001"
    When I deposit 5000 from IFSC "HDFC0037013" account "9037013001"
    And I set the PB account status to "<status>"
    And I attempt to refund 1000 paisa of the last deposit
    Then the operation is <result>

    Examples:
      | status   | result  |
      | active   | allowed |
      | settling | allowed |
      | frozen   | refused |

  @api
  Scenario: A deposit refund on an account closed before the close rules is refused
    Given a "health" account exists for holder "dr-ned-01" with origin IFSC "HDFC0037014" and account number "9037014001"
    When I deposit 5000 from IFSC "HDFC0037014" account "9037014001"
    And the PB account's status is set to "closed" directly in the database
    And I attempt to refund 1000 paisa of the last deposit
    Then the operation is refused

  @api
  Scenario Outline: Posting a pending deposit refund when the account is <status>
    Given a "health" account exists for holder "dr-oli-01" with origin IFSC "HDFC0037015" and account number "9037015001"
    When I deposit 5000 from IFSC "HDFC0037015" account "9037015001"
    And I place a hold to refund 1000 paisa of the last deposit
    And I set the PB account status to "<status>"
    And I attempt to post the deposit refund
    Then the operation is allowed

    Examples:
      | status   |
      | settling |
      | frozen   |

  @api
  Scenario: Posting a pending deposit refund on an account closed before the close rules is refused
    Given a "health" account exists for holder "dr-pam-01" with origin IFSC "HDFC0037016" and account number "9037016001"
    When I deposit 5000 from IFSC "HDFC0037016" account "9037016001"
    And I place a hold to refund 1000 paisa of the last deposit
    And the PB account's status is set to "closed" directly in the database
    And I attempt to post the deposit refund
    Then the operation is refused

  @api
  Scenario: A replayed deposit refund returns the same refund
    Given a "health" account exists for holder "dr-quy-01" with origin IFSC "HDFC0037017" and account number "9037017001"
    When I deposit 5000 from IFSC "HDFC0037017" account "9037017001"
    And I refund 1000 paisa of the last deposit with idempotency key "dr-key-quy-1"
    And I refund 1000 paisa of the last deposit with idempotency key "dr-key-quy-1"
    Then the replay returned the same deposit refund
    And the deposit refund leaves 4000 to refund
    And the self contribution should be 4000

  @api
  Scenario: A deposit refund with a used idempotency key and a different amount is refused
    Given a "health" account exists for holder "dr-ray-01" with origin IFSC "HDFC0037018" and account number "9037018001"
    When I deposit 5000 from IFSC "HDFC0037018" account "9037018001"
    And I refund 1000 paisa of the last deposit with idempotency key "dr-key-ray-1"
    And I refund 2000 paisa of the last deposit with idempotency key "dr-key-ray-1"
    Then the refund fails with "IdempotencyKeyConflict"
    And the error message contains "amount differs"
    And the self contribution should be 4000

  @api
  Scenario: A deposit refund with an idempotency key a payment used is refused
    Given a "health" account exists for holder "dr-sue-01" with origin IFSC "HDFC0037019" and account number "9037019001"
    When I deposit 5000 from IFSC "HDFC0037019" account "9037019001"
    And I pay 1000 to merchant "HOSP37" with MCC "8062" described as "keyed payment" with idempotency key "dr-key-sue-1"
    And I refund 1000 paisa of the last deposit with idempotency key "dr-key-sue-1"
    Then the refund fails with "IdempotencyKeyConflict"
    And the error message contains "different operation"
    And the self contribution should be 4000

  @api
  Scenario: A deposit refund is listed with the account's transactions
    Given a "health" account exists for holder "dr-tom-01" with origin IFSC "HDFC0037020" and account number "9037020001"
    When I deposit 5000 from IFSC "HDFC0037020" account "9037020001"
    And I refund 1000 paisa of the last deposit
    Then the account's transactions include the deposit refund
```

Run the e2e sequence (see Commands) with `--name "deposit refund"`.
Expected: every scenario FAILS at its first refund assertion. The routes don't exist yet, so each refund gets a 404 with no error type: `the deposit refund failed: Some(PbaError { kind: "unknown", … })`, or a `the refund fails with` mismatch (`unknown`).

- [ ] **Step 6: Add the DTOs, handlers, routes and wiring**

In `crates/pba_service/src/service/deposit_refund_service.rs`, delete the two lines before `use std::sync::Arc;`:

```rust
// Nothing calls this service until the API handlers exist (next commit),
// which removes this attribute.
#![allow(dead_code)]
```

(and any other `allow(dead_code)` Task 1 Step 6 had to add).

Append to `crates/pba_service/src/api/dto.rs`:

```rust

// ── Deposit Refund ──

#[derive(Debug, Deserialize)]
pub struct RefundDepositRequest {
    pub amount: u64,
    #[serde(default)]
    pub pending: bool,
    pub timeout_seconds: Option<u32>,
    pub description: Option<String>,
    pub gateway_ref: Option<String>,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DepositRefundResponse {
    pub refund_id: Uuid,
    pub original_deposit_id: Uuid,
    pub account_id: Uuid,
    pub pool: String,
    pub funding_type: String,
    pub amount: u64,
    pub original_amount: u64,
    pub remaining_refundable: u64,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gateway_ref: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl From<crate::service::deposit_refund_service::DepositRefundResult> for DepositRefundResponse {
    fn from(r: crate::service::deposit_refund_service::DepositRefundResult) -> Self {
        Self {
            refund_id: r.refund_id,
            original_deposit_id: r.original_deposit_id,
            account_id: r.account_id,
            pool: r.pool,
            funding_type: r.funding_type,
            amount: r.amount,
            original_amount: r.original_amount,
            remaining_refundable: r.remaining_refundable,
            status: r.status.as_str().to_string(),
            gateway_ref: r.gateway_ref,
            created_at: r.created_at,
        }
    }
}
```

In `crates/pba_service/src/api/handlers/pb.rs`:

1. Replace the `use crate::api::dto::{ … };` block (lines 5-10) with:

```rust
use crate::api::dto::{
    AccountResponse, BalanceResponse, CreateAccountRequest, DepositRefundResponse,
    DepositRequest, DepositResponse, ListPurposeTypesResponse, ListTransactionsQuery,
    ListTransactionsResponse, PaymentRequest, PaymentResponse, PurposeTypeResponse,
    RefundDepositRequest, RefundPaymentRequest, RefundResponse, UpdateStatusRequest,
    VoidDepositRequest, WithdrawalRequest, WithdrawalResponse,
};
```

2. After `void_deposit` (ends line 190), before `// ── Payment ──`, add:

```rust

// ── Deposit refund ──

pub async fn refund_deposit(
    State(state): State<AppState>,
    Path((account_id, deposit_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<RefundDepositRequest>,
) -> Result<(axum::http::StatusCode, Json<DepositRefundResponse>), AppError> {
    let result = state
        .deposit_refund_service
        .refund_deposit(
            account_id,
            deposit_id,
            req.amount,
            req.pending,
            req.timeout_seconds,
            req.description.as_deref(),
            req.gateway_ref.as_deref(),
            req.idempotency_key.as_deref(),
        )
        .await?;
    Ok((axum::http::StatusCode::CREATED, Json(result.into())))
}

pub async fn post_deposit_refund(
    State(state): State<AppState>,
    Path((account_id, refund_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<DepositRefundResponse>, AppError> {
    let result = state
        .deposit_refund_service
        .post_refund(account_id, refund_id)
        .await?;
    Ok(Json(result.into()))
}

pub async fn void_deposit_refund(
    State(state): State<AppState>,
    Path((account_id, refund_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<DepositRefundResponse>, AppError> {
    let result = state
        .deposit_refund_service
        .void_refund(account_id, refund_id)
        .await?;
    Ok(Json(result.into()))
}
```

In `crates/pba_service/src/api/routes.rs`, after the `/pb-accounts/{account_id}/deposits/{deposit_id}/void` route (lines 45-48) add:

```rust
        .route(
            "/pb-accounts/{account_id}/deposits/{deposit_id}/refund",
            post(handlers::pb::refund_deposit),
        )
        .route(
            "/pb-accounts/{account_id}/deposit-refunds/{refund_id}/post",
            post(handlers::pb::post_deposit_refund),
        )
        .route(
            "/pb-accounts/{account_id}/deposit-refunds/{refund_id}/void",
            post(handlers::pb::void_deposit_refund),
        )
```

The legacy `/accounts/*` routes get none, as for payment refunds (`routes.rs:129-132`).

In `crates/pba_service/src/main.rs`:

1. Before `use service::normal_account_service::NormalAccountService;` (line 22) add `use service::deposit_refund_service::DepositRefundService;`.
2. In `AppState`, after `pub pb_deposit_service: Arc<PbDepositService>,` (line 34) add `pub deposit_refund_service: Arc<DepositRefundService>,`.
3. After the `let pb_deposit_service = Arc::new(PbDepositService::new( … ));` statement (ends line 245) add:

```rust
    let deposit_refund_service = Arc::new(DepositRefundService::new(
        Arc::clone(&pb_account_repo),
        Arc::clone(&ledger_repo),
        Arc::clone(&transaction_repo),
        config.default_pending_timeout_seconds,
    ));
```

4. In `let state = AppState { … }`, after `pb_deposit_service,` (line 287) add `deposit_refund_service,`.

- [ ] **Step 7: Run everything**

Run (stack down): `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean; all pass. The lint passes without the `allow`: the handlers now call every function of the service.

Run the e2e sequence with `--name "deposit refund"`.
Expected: all 23 scenarios pass (18 scenarios, and two outlines that expand to five).

- [ ] **Step 8: Update the README**

In `README.md`, after the row:

```markdown
| `POST` | `/pb-accounts/{id}/payments/{id}/refund` | Refund a settled PB payment in whole or in part; multiple partials allowed (admin) |
```

add:

```markdown
| `POST` | `/pb-accounts/{id}/deposits/{id}/refund` | Refund a posted self- or third-party-funded deposit to its funding source, in whole or in part; multiple partials allowed; `pending` places a hold |
| `POST` | `/pb-accounts/{id}/deposit-refunds/{id}/post` | Post a pending deposit refund |
| `POST` | `/pb-accounts/{id}/deposit-refunds/{id}/void` | Void a pending deposit refund |
```

In the account status table header, replace `Money out (withdrawals, reversals)` with `Money out (withdrawals, reversals, deposit refunds)`.

- [ ] **Step 9: Commit the API**

```bash
git add crates/pba_service/src/error.rs \
        model/deposit.smithy model/main.smithy \
        crates/pba_service/src/service/deposit_refund_service.rs \
        crates/pba_service/src/main.rs \
        crates/pba_service/src/api/dto.rs \
        crates/pba_service/src/api/handlers/pb.rs \
        crates/pba_service/src/api/routes.rs \
        README.md
git commit -m "feat(api): deposit refund endpoints"
```

This commit compiles on its own: the server code doesn't use `pba_client`, and the e2e files that call the new operations aren't staged.

- [ ] **Step 10: Commit the regenerated SDK**

Run: `git status --short crates/pba_client crates/pba_service/src/api/openapi.json`
Expected: only the generated changes from Step 3, no orphan file.

```bash
git add crates/pba_client crates/pba_service/src/api/openapi.json
git commit -m "chore(sdk): regenerate pba_client"
```

- [ ] **Step 11: Commit the steps and scenarios**

```bash
git add crates/pba_service/tests/e2e.rs \
        crates/pba_service/tests/steps/mod.rs \
        crates/pba_service/tests/steps/deposit_refund_steps.rs \
        crates/pba_service/tests/features/deposit_refund.feature
git commit -m "test(e2e): deposit refunds"
```

---

### Task 3: Admin — dispatch Post and Void by row type

The transaction page's Post and Void pick the service by the row's kind. This adds deposit refunds, which Task 4 shows, and repairs normal-account deposits (open decision 1).

**Files:**
- Modify: `crates/pba_service/src/admin/handlers.rs` (imports lines 9-12; `can_post_or_void`, lines 1181-1184; `post_transaction` and `void_transaction`, lines 1385-1427; `mod tests`, from line 1591)
- Modify: `crates/pba_service/tests/ui_steps/transaction_steps.rs` (imports lines 1-5; new steps at the end)
- Modify: `crates/pba_service/tests/ui_steps/normal_account_steps.rs` (new step after `when_submit_normal_deposit`, which ends at line 382)
- Modify: `crates/pba_service/tests/ui_features/admin_ui.feature` (after line 66)

- [ ] **Step 1: Write the UI steps and the failing scenarios**

In `crates/pba_service/tests/ui_steps/transaction_steps.rs`, after `use std::time::Duration;` add `use regex::Regex;`, and append:

```rust

/// Opens the page of the newest transaction in the PB or normal account's
/// history (newest first), which the scenario has just made a deposit, and
/// records it as the last deposit.
#[when(regex = r"^I open the newest deposit of the (PB|normal) account$")]
async fn when_open_newest_deposit(world: &mut UiWorld, kind: String) {
    let history = if kind == "PB" {
        let account_id = world.account_id.clone().expect("No PB account");
        format!("/admin/accounts/{account_id}/transfers")
    } else {
        let account_id = world
            .last_normal_account_id
            .clone()
            .expect("No normal account");
        format!("/admin/normal-accounts/{account_id}/transfers")
    };
    let url = world.url(&history);
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the account's history");
    sleep(Duration::from_millis(400)).await;

    let content = current_page_content(world).await;
    let re = Regex::new(r"/admin/transactions/([0-9a-f-]{36})").unwrap();
    let deposit_id = re
        .captures(&content)
        .map(|c| c[1].to_string())
        .expect("No transaction in the account's history");
    world.last_deposit_id = Some(deposit_id.clone());

    let url = world.url(&format!("/admin/transactions/{deposit_id}"));
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the deposit's page");
    sleep(Duration::from_millis(400)).await;
}

#[when("I click the Void button")]
async fn when_click_void_button(world: &mut UiWorld) {
    let page = world.ensure_page().await;
    let js = r#"
        (() => {
            const form = document.querySelector("form[action$='/void']");
            if (!form) throw new Error('Void form not found on detail page');
            form.submit();
        })();
    "#;
    page.evaluate(js).await.expect("Failed to click Void");
    sleep(Duration::from_millis(800)).await;
}
```

In `crates/pba_service/tests/ui_steps/normal_account_steps.rs`, after `when_submit_normal_deposit` (ends line 382) add:

```rust

/// Ticks "Pending deposit" on the open normal deposit form, then submits it
/// as "I submit a normal deposit of N paisa" does.
#[when(regex = r#"^I submit a pending normal deposit of (\d+) paisa$"#)]
async fn when_submit_pending_normal_deposit(world: &mut UiWorld, amount: u64) {
    let page = world.ensure_page().await;
    page.evaluate(r#"document.querySelector("input[name='pending']").checked = true;"#)
        .await
        .expect("Failed to tick the pending box on the normal deposit form");
    when_submit_normal_deposit(world, amount).await;
}
```

In `crates/pba_service/tests/ui_features/admin_ui.feature`, after the scenario `Posting a pending deposit from the detail page` (ends line 66) add:

```gherkin

  Scenario: Posting a pending normal-account deposit from the detail page
    Given a normal account exists for holder "nd-ui-01"
    When I navigate to the deposit form for the normal account
    And I submit a pending normal deposit of 5000 paisa
    And I open the newest deposit of the normal account
    And I click the Post button
    Then the transaction detail status should be "posted"

  Scenario: Voiding a pending normal-account deposit from the detail page
    Given a normal account exists for holder "nd-ui-02"
    When I navigate to the deposit form for the normal account
    And I submit a pending normal deposit of 3000 paisa
    And I open the newest deposit of the normal account
    And I click the Void button
    Then the transaction detail status should be "voided"
```

Run the e2e sequence with the UI command and `--name "from the detail page|Detail page hides"`.
Expected: the two new scenarios FAIL: the status stays `pending`, because the PB deposit service refuses a normal account (`PbAccountNotFound` in the service log). `Posting a pending deposit from the detail page` and `Detail page hides Post and Void for posted transactions` pass.

- [ ] **Step 2: Write the failing unit tests**

In `crates/pba_service/src/admin/handlers.rs`, `mod tests`, after `use askama::Template;` (line 1593; the first lines of `mod tests`) add:

```rust
    use crate::domain::transaction::{TransactionDirection, TransactionType};

    /// A pending row with the fields `HoldKind::of` looks at.
    fn row(
        account_kind: AccountKind,
        transaction_type: TransactionType,
        direction: TransactionDirection,
        correlation_id: Option<Uuid>,
        reverses: Option<Uuid>,
    ) -> TransactionRecord {
        TransactionRecord {
            id: Uuid::from_u128(1),
            account_id: Uuid::from_u128(2),
            account_kind,
            transaction_type,
            status: TransactionStatus::Pending,
            amount: 100,
            pool: None,
            direction,
            source_ifsc: None,
            source_account: None,
            gateway_ref: None,
            timeout_seconds: None,
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: None,
            tb_transfer_id: 0,
            idempotency_key: None,
            correlation_id,
            reverses_transaction_id: reverses,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn solo_deposits_go_to_their_account_kinds_deposit_service() {
        let pb = row(
            AccountKind::Pb,
            TransactionType::Deposit,
            TransactionDirection::Inbound,
            None,
            None,
        );
        let normal = row(
            AccountKind::Normal,
            TransactionType::Deposit,
            TransactionDirection::Inbound,
            None,
            None,
        );
        assert_eq!(HoldKind::of(&pb), Some(HoldKind::PbDeposit));
        assert_eq!(HoldKind::of(&normal), Some(HoldKind::NormalDeposit));
    }

    #[test]
    fn a_deposit_refund_goes_to_the_deposit_refund_service() {
        let refund = row(
            AccountKind::Pb,
            TransactionType::Deposit,
            TransactionDirection::Outbound,
            Some(Uuid::from_u128(1)),
            Some(Uuid::from_u128(3)),
        );
        assert_eq!(HoldKind::of(&refund), Some(HoldKind::DepositRefund));
    }

    #[test]
    fn transfer_legs_payment_refunds_and_withdrawals_are_not_posted_from_this_page() {
        let correlation = Some(Uuid::from_u128(4));
        let link = Some(Uuid::from_u128(3));
        for r in [
            // the PB-side and the normal-side legs of a transfer
            row(AccountKind::Pb, TransactionType::Deposit, TransactionDirection::Inbound, correlation, None),
            row(AccountKind::Normal, TransactionType::Transfer, TransactionDirection::Outbound, correlation, None),
            // a reversal's normal-side row
            row(AccountKind::Normal, TransactionType::Transfer, TransactionDirection::Inbound, correlation, link),
            // a payment refund leg
            row(AccountKind::Pb, TransactionType::Payment, TransactionDirection::Inbound, correlation, link),
            row(AccountKind::Pb, TransactionType::Withdrawal, TransactionDirection::Outbound, None, None),
        ] {
            assert_eq!(HoldKind::of(&r), None, "{r:?}");
        }
    }
```

Run: `pbx 'cargo test -p pba-service --bin pba-service admin::handlers'`
Expected: compile errors: no `HoldKind`, no `AccountKind` in scope.

- [ ] **Step 3: Dispatch by row kind**

In `crates/pba_service/src/admin/handlers.rs`:

1. Replace the imports `use crate::domain::banking::{AccountNumber, Ifsc};` through `use crate::AppState;` (lines 9-12) with:

```rust
use crate::domain::account_kind::AccountKind;
use crate::domain::banking::{AccountNumber, Ifsc};
use crate::domain::purpose::PurposeType;
use crate::domain::transaction::{TransactionRecord, TransactionStatus};
use crate::error::AppError;
use crate::service::hold::HoldAction;
use crate::AppState;
```

2. In `transaction_detail`, replace (lines 1181-1184):

```rust
    // Post and Void here go through the deposit service, which only accepts
    // solo deposits. Pending transfers are posted and voided from their own
    // page (/admin/transfers/{id}).
    let can_post_or_void = txn.is_deposit() && txn.status == TransactionStatus::Pending;
```

with:

```rust
    // Post and Void here go to the service of the row's kind (`HoldKind`):
    // solo deposits and deposit refunds. Pending transfers and reversals are
    // posted and voided from their own page (/admin/transfers/{id}); payment
    // refunds have their own buttons below.
    let can_post_or_void = HoldKind::of(&txn).is_some() && txn.status == TransactionStatus::Pending;
```

3. Replace `post_transaction` and `void_transaction` (lines 1385-1427 before the edits above, which shift them by a few lines) with:

```rust
/// Which service posts and voids a pending row from its transaction page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoldKind {
    PbDeposit,
    NormalDeposit,
    DepositRefund,
}

impl HoldKind {
    /// `None` for rows this page doesn't post or void: transfer legs and
    /// reversals (the transfer page does), payment refunds (their own
    /// buttons), payments and withdrawals.
    fn of(txn: &TransactionRecord) -> Option<Self> {
        if txn.is_deposit() {
            return Some(match txn.account_kind {
                AccountKind::Pb => Self::PbDeposit,
                AccountKind::Normal => Self::NormalDeposit,
            });
        }
        txn.is_deposit_refund().then_some(Self::DepositRefund)
    }
}

/// Posts or voids `txn` through the service of its kind.
async fn resolve_from_transaction_page(
    state: &AppState,
    kind: HoldKind,
    txn: &TransactionRecord,
    action: HoldAction,
) -> Result<(), AppError> {
    let (account_id, id) = (txn.account_id, txn.id);
    match (kind, action) {
        (HoldKind::PbDeposit, HoldAction::Post) => {
            state.pb_deposit_service.post_deposit(account_id, id).await.map(|_| ())
        }
        (HoldKind::PbDeposit, HoldAction::Void) => {
            state.pb_deposit_service.void_deposit(account_id, id, None).await.map(|_| ())
        }
        (HoldKind::NormalDeposit, HoldAction::Post) => {
            state.normal_deposit_service.post_deposit(account_id, id).await.map(|_| ())
        }
        (HoldKind::NormalDeposit, HoldAction::Void) => {
            state.normal_deposit_service.void_deposit(account_id, id).await.map(|_| ())
        }
        (HoldKind::DepositRefund, HoldAction::Post) => {
            state.deposit_refund_service.post_refund(account_id, id).await.map(|_| ())
        }
        (HoldKind::DepositRefund, HoldAction::Void) => {
            state.deposit_refund_service.void_refund(account_id, id).await.map(|_| ())
        }
    }
}

/// Post and Void on a transaction's page. A failure is logged and the page
/// shown again, as before.
async fn transaction_page_action(state: AppState, transaction_id: Uuid, action: HoldAction) -> Response {
    let txn = match state.transaction_repo.get_transaction(transaction_id).await {
        Ok(t) => t,
        Err(_) => return (StatusCode::NOT_FOUND, "Transaction not found").into_response(),
    };
    match HoldKind::of(&txn) {
        Some(kind) => {
            if let Err(e) = resolve_from_transaction_page(&state, kind, &txn, action).await {
                tracing::warn!(
                    transaction_id = %transaction_id,
                    action = ?action,
                    error = %e,
                    "Post or void from the transaction page failed"
                );
            }
        }
        None => tracing::warn!(
            transaction_id = %transaction_id,
            "This row is not posted or voided from its transaction page"
        ),
    }
    Redirect::to(&prefixed(
        &state,
        &format!("/admin/transactions/{transaction_id}"),
    ))
    .into_response()
}

pub async fn post_transaction(
    State(state): State<AppState>,
    Path(transaction_id): Path<Uuid>,
) -> Response {
    transaction_page_action(state, transaction_id, HoldAction::Post).await
}

pub async fn void_transaction(
    State(state): State<AppState>,
    Path(transaction_id): Path<Uuid>,
) -> Response {
    transaction_page_action(state, transaction_id, HoldAction::Void).await
}
```

- [ ] **Step 4: Run the checks and the scenarios**

Run (stack down): `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean; all pass, the three `HoldKind` tests included.

Run the e2e sequence with the UI command and `--name "from the detail page|Detail page hides"`.
Expected: all four pass.

- [ ] **Step 5: Commit**

```bash
git add crates/pba_service/src/admin/handlers.rs \
        crates/pba_service/tests/ui_steps/transaction_steps.rs \
        crates/pba_service/tests/ui_steps/normal_account_steps.rs \
        crates/pba_service/tests/ui_features/admin_ui.feature
git commit -m "refactor(admin): dispatch post and void by row type" \
           -m "Post and Void of a pending normal-account deposit from its transaction page work again: since the status checks, the PB deposit service refused them."
```

---

### Task 4: Admin — deposit refund form and history

**Files:**
- Modify: `crates/pba_service/src/domain/transaction.rs` (`impl TransactionStatus`, lines 51-70; tests)
- Create: `crates/pba_service/src/admin/deposit_refund_handlers.rs`
- Modify: `crates/pba_service/src/admin.rs` (module list, lines 1-4; route after line 142)
- Modify: `crates/pba_service/src/admin/handlers.rs` (`render`, `prefixed`, imports, `TransactionDetailTemplate`, `transaction_detail`, the three template fixtures, new tests. Line numbers below are at `71ed931`; Task 3 shifted them, so find each place by the text quoted.)
- Create: `crates/pba_service/templates/admin/deposit_refund.html`
- Modify: `crates/pba_service/templates/admin/transaction_detail.html` (page actions after line 25; new block before `{% endblock %}`, line 163)
- Create: `crates/pba_service/tests/ui_steps/deposit_refund_steps.rs`, `crates/pba_service/tests/ui_features/deposit_refund_admin.feature`
- Modify: `crates/pba_service/tests/ui_steps/mod.rs`
- Modify: `WHAT.md` (append)

- [ ] **Step 1: Write the UI steps and the failing scenarios**

In `crates/pba_service/tests/ui_steps/mod.rs`, add `pub mod deposit_refund_steps;` after `pub mod account_steps;`.

Create `crates/pba_service/tests/ui_steps/deposit_refund_steps.rs`:

```rust
//! Admin UI steps for deposit refunds: the Refund deposit button, the refund
//! form, and the refunds listed on a deposit's page. "That deposit" is the
//! scenario's last deposit (`I open the newest deposit of the PB account`).

use cucumber::{then, when};
use regex::Regex;
use std::time::Duration;
use tokio::time::sleep;

use crate::UiWorld;

fn that_deposit(world: &UiWorld) -> String {
    world
        .last_deposit_id
        .clone()
        .expect("No deposit recorded: open the deposit's page first")
}

/// The start of a page, for assertion messages.
fn snippet(content: &str) -> String {
    content.chars().take(2000).collect()
}

/// Opens `path` and returns the page's HTML.
async fn open(world: &mut UiWorld, path: &str) -> String {
    let url = world.url(path);
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .unwrap_or_else(|e| panic!("Failed to open {path}: {e:?}"));
    sleep(Duration::from_millis(400)).await;
    current_page(world).await
}

async fn current_page(world: &mut UiWorld) -> String {
    let page = world.ensure_page().await;
    page.content().await.expect("Failed to read the page")
}

/// The refunds listed on a deposit's page, oldest first.
fn listed_refunds(content: &str) -> Vec<String> {
    let re = Regex::new(r#"data-deposit-refund-id="([0-9a-f-]{36})""#).unwrap();
    re.captures_iter(content).map(|c| c[1].to_string()).collect()
}

/// The text inside the element with `id="remaining-refundable"`.
fn remaining_refundable(content: &str) -> Option<String> {
    let marker = "id=\"remaining-refundable\"";
    let after = &content[content.find(marker)? + marker.len()..];
    let inner = &after[after.find('>')? + 1..];
    Some(inner[..inner.find('<')?].trim().to_string())
}

fn has_refund_button(content: &str) -> bool {
    Regex::new(r"/admin/accounts/[0-9a-f-]{36}/deposits/[0-9a-f-]{36}/refund")
        .unwrap()
        .is_match(content)
}

#[when("I open the refund form for that deposit")]
async fn open_refund_form(world: &mut UiWorld) {
    let account_id = world.account_id.clone().expect("No PB account");
    let path = format!(
        "/admin/accounts/{account_id}/deposits/{}/refund",
        that_deposit(world)
    );
    open(world, &path).await;
}

#[when("I submit the deposit refund form")]
async fn submit_refund_form(world: &mut UiWorld) {
    let page = world.ensure_page().await;
    page.find_element("button[type='submit']")
        .await
        .expect("No submit button on the deposit refund form")
        .click()
        .await
        .expect("Failed to submit the deposit refund form");
    sleep(Duration::from_millis(1000)).await;
}

/// Opens the refund form, enters `amount` past the form's own maximum (so the
/// server's check is the one that refuses an over-amount) and submits it.
#[when(regex = r"^I refund (\d+) paisa of that deposit from the admin$")]
async fn refund_from_admin(world: &mut UiWorld, amount: u64) {
    open_refund_form(world).await;
    let js = format!(
        r#"(() => {{
            const input = document.querySelector("input[name='amount_paisa']");
            if (!input) throw new Error('No amount_paisa input on the deposit refund form');
            input.removeAttribute('max');
            input.value = '{amount}';
        }})()"#
    );
    let page = world.ensure_page().await;
    page.evaluate(js)
        .await
        .expect("Failed to enter the refund amount");
    submit_refund_form(world).await;
}

#[when("I open the newest refund of that deposit")]
async fn open_newest_refund(world: &mut UiWorld) {
    let path = format!("/admin/transactions/{}", that_deposit(world));
    let content = open(world, &path).await;
    let refund = listed_refunds(&content)
        .pop()
        .unwrap_or_else(|| panic!("No refunds listed on the deposit's page: {}", snippet(&content)));
    open(world, &format!("/admin/transactions/{refund}")).await;
}

#[then(regex = r"^the deposit page lists (\d+) refunds?$")]
async fn deposit_page_lists(world: &mut UiWorld, expected: usize) {
    let path = format!("/admin/transactions/{}", that_deposit(world));
    let content = open(world, &path).await;
    assert_eq!(
        listed_refunds(&content).len(),
        expected,
        "Page snippet: {}",
        snippet(&content)
    );
}

/// Reads the page the browser is on: the deposit's page or its refund form.
#[then(regex = r"^the page shows ₹([0-9.]+) left to refund$")]
async fn page_shows_left_to_refund(world: &mut UiWorld, expected: String) {
    let content = current_page(world).await;
    assert_eq!(
        remaining_refundable(&content).as_deref(),
        Some(expected.as_str()),
        "Page snippet: {}",
        snippet(&content)
    );
}

#[then("the page shows a Refund deposit button")]
async fn refund_button_shown(world: &mut UiWorld) {
    let content = current_page(world).await;
    assert!(
        has_refund_button(&content),
        "Expected a Refund deposit button. Page snippet: {}",
        snippet(&content)
    );
}

#[then("the page does not show a Refund deposit button")]
async fn refund_button_hidden(world: &mut UiWorld) {
    let content = current_page(world).await;
    assert!(
        !has_refund_button(&content),
        "Expected no Refund deposit button. Page snippet: {}",
        snippet(&content)
    );
}
```

Create `crates/pba_service/tests/ui_features/deposit_refund_admin.feature`:

```gherkin
Feature: Deposit refunds in the admin UI

  Scenario: A partial deposit refund from the deposit's page shows in its history
    Given a "health" account exists for holder "dr-ui-ann-01" with origin IFSC "HDFC0047001" and account number "9047001001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the newest deposit of the PB account
    Then the page shows a Refund deposit button
    And the page shows ₹50.00 left to refund
    When I refund 2000 paisa of that deposit from the admin
    Then the deposit page lists 1 refund
    And the page shows ₹30.00 left to refund
    And the page shows a Refund deposit button
    And the PB account page shows available self as "30.00"

  Scenario: A pending deposit refund is posted from its page
    Given a "health" account exists for holder "dr-ui-bea-01" with origin IFSC "HDFC0047002" and account number "9047002001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the newest deposit of the PB account
    And I open the refund form for that deposit
    And I select "Hold as pending" mode
    And I enter 2000 as the refund amount paisa
    And I submit the deposit refund form
    And I open the newest refund of that deposit
    Then the transaction detail should show type "Deposit refund"
    And the transaction detail status should be "pending"
    And the page shows "Refund of deposit"
    When I click the Post button
    Then the transaction detail status should be "posted"
    And the PB account page shows available self as "30.00"

  Scenario: A pending deposit refund is voided from its page
    Given a "health" account exists for holder "dr-ui-cid-01" with origin IFSC "HDFC0047003" and account number "9047003001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the newest deposit of the PB account
    And I open the refund form for that deposit
    And I select "Hold as pending" mode
    And I enter 2000 as the refund amount paisa
    And I submit the deposit refund form
    And I open the newest refund of that deposit
    And I click the Void button
    Then the transaction detail status should be "voided"
    And the deposit page lists 1 refund
    And the page shows ₹50.00 left to refund
    And the PB account page shows available self as "50.00"

  Scenario: No deposit refund button on the PB-side leg of a transfer
    Given a normal account exists for holder "dr-ui-dov-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "dr-ui-dov-01" with origin IFSC "HDFC0047004" and account number "9047004001"
    When I transfer 3000 paisa from the normal account to the PB account
    And I open the newest deposit of the PB account
    Then the transaction detail should show type "Deposit"
    And the page does not show a Refund deposit button

  Scenario: A pending deposit gets its deposit refund button once posted
    Given a "health" account exists for holder "dr-ui-eli-01" with origin IFSC "HDFC0047005" and account number "9047005001"
    And the account has a pending deposit of 5000 in the self-pool
    When I view that pending deposit's detail page
    Then the page does not show a Refund deposit button
    When I click the Post button
    Then the transaction detail status should be "posted"
    And the page shows a Refund deposit button

  Scenario: An over-amount deposit refund shows the error; a fully refunded deposit has no deposit refund button
    Given a "health" account exists for holder "dr-ui-fox-01" with origin IFSC "HDFC0047006" and account number "9047006001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the newest deposit of the PB account
    And I refund 6000 paisa of that deposit from the admin
    Then the refund form shows an error containing "Refund amount invalid"
    When I refund 2000 paisa of that deposit from the admin
    And I refund 3000 paisa of that deposit from the admin
    Then the deposit page lists 2 refunds
    And the page shows ₹0.00 left to refund
    And the page does not show a Refund deposit button
```

Reused UI steps: `the account has … in self-pool and … in others-pool` (`ui_steps/deposit_steps.rs:88`), `the account has a pending deposit of … in the self-pool`, `I view that pending deposit's detail page`, `I click the Post button`, `the transaction detail status should be "…"`, `the transaction detail should show type "…"` (`ui_steps/transaction_steps.rs`), `I select "Hold as pending" mode`, `I enter … as the refund amount paisa`, `the page shows "…"`, `the refund form shows an error containing "…"` (`ui_steps/payment_steps.rs`), `the normal account has balance …`, `I transfer … paisa from the normal account to the PB account` (`ui_steps/transfer_steps.rs`), `the PB account page shows available self as "…"` (`ui_steps/status_steps.rs`), and Task 3's `I open the newest deposit of the PB account` and `I click the Void button`.

Run the e2e sequence with the UI command and `--name "deposit refund"`.
Expected: all six FAIL: no Refund deposit button, the refund form route answers 404, and no `remaining-refundable` element.

- [ ] **Step 2: Write the failing unit tests**

In `crates/pba_service/src/domain/transaction.rs`, `mod tests`, append:

```rust

    #[test]
    fn every_status_has_its_admin_css_class() {
        assert_eq!(TransactionStatus::Pending.css_class(), "status-frozen");
        assert_eq!(TransactionStatus::Posted.css_class(), "status-active");
        assert_eq!(TransactionStatus::Settled.css_class(), "status-active");
        assert_eq!(TransactionStatus::Voided.css_class(), "status-closed");
    }
```

In `crates/pba_service/src/admin/handlers.rs`:

1. In each of `deposit_pending_fixture`, `payment_posted_fixture` and `withdrawal_posted_fixture`, after `refund_load_failed: false,` (the only three occurrences of that line) add `deposit_refunds: None,`.
2. In `mod tests`, after the `use crate::domain::transaction::{TransactionDirection, TransactionType};` line from Task 3 add `use crate::admin::deposit_refund_handlers::DepositRefundRow;`, and after `renders_dash_for_absent_gateway_ref_on_withdrawal` add:

```rust

    #[test]
    fn renders_the_refunds_of_a_deposit_with_their_actions() {
        let mut f = deposit_pending_fixture();
        f.status = "posted".to_string();
        f.can_post_or_void = false;
        f.deposit_refunds = Some(DepositRefundPanel {
            refund_of: String::new(),
            refunds: vec![DepositRefundRow {
                id: "55555555-5555-5555-5555-555555555555".to_string(),
                amount: "20.00".to_string(),
                status: "pending".to_string(),
                status_class: "status-frozen",
                created_at: "2026-12-14 10:00:00".to_string(),
                is_pending: true,
            }],
            remaining: "30.00".to_string(),
            can_refund: true,
            load_failed: false,
        });
        let html = f.render().expect("render");
        for needle in [
            "/admin/accounts/22222222-2222-2222-2222-222222222222/deposits/11111111-1111-1111-1111-111111111111/refund",
            "data-deposit-refund-id=\"55555555-5555-5555-5555-555555555555\"",
            "/admin/transactions/55555555-5555-5555-5555-555555555555/post",
            "/admin/transactions/55555555-5555-5555-5555-555555555555/void",
            "id=\"remaining-refundable\">30.00<",
        ] {
            assert!(html.contains(needle), "expected `{needle}` in:\n{html}");
        }
    }

    #[test]
    fn a_deposit_refund_links_to_its_deposit_and_offers_no_refund() {
        let mut f = deposit_pending_fixture();
        f.deposit_refunds = Some(DepositRefundPanel {
            refund_of: "66666666-6666-6666-6666-666666666666".to_string(),
            refunds: vec![],
            remaining: String::new(),
            can_refund: false,
            load_failed: false,
        });
        let html = f.render().expect("render");
        assert!(html.contains("Refund of deposit"), "{html}");
        assert!(
            html.contains("/admin/transactions/66666666-6666-6666-6666-666666666666"),
            "{html}"
        );
        assert!(!html.contains("/deposits/11111111-1111-1111-1111-111111111111/refund"), "{html}");
    }
```

Run: `pbx 'cargo test -p pba-service --bin pba-service css_class'`
Expected: compile errors: no method `css_class` on `TransactionStatus`; no field `deposit_refunds`; no `DepositRefundPanel`, no module `deposit_refund_handlers`.

- [ ] **Step 3: A CSS class per transaction status**

In `crates/pba_service/src/domain/transaction.rs`, in `impl TransactionStatus`, after `from_str` (ends line 69) add:

```rust

    /// The admin pages' CSS class for this status.
    pub fn css_class(&self) -> &'static str {
        match self {
            Self::Pending => "status-frozen",
            Self::Posted | Self::Settled => "status-active",
            Self::Voided => "status-closed",
        }
    }
```

- [ ] **Step 4: The refund form and the panel**

Create `crates/pba_service/src/admin/deposit_refund_handlers.rs`:

```rust
//! Admin pages for deposit refunds: the refund form, and the refunds a
//! deposit's transaction page lists. Post and Void of a pending refund go
//! through the transaction page's buttons (`handlers::post_transaction`,
//! `handlers::void_transaction`).

use askama::Template;
use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use uuid::Uuid;

use super::handlers::{prefixed, render};
use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{TransactionRecord, TransactionStatus};
use crate::error::AppError;
use crate::service::deposit_refund::refund_route;
use crate::service::reversal::remaining_reversible;
use crate::AppState;

fn fmt_paisa(amount: u64) -> String {
    format!("{}.{:02}", amount / 100, amount % 100)
}

/// A solo deposit on a PB account: the rows that can have refunds.
fn is_pb_deposit(txn: &TransactionRecord) -> bool {
    txn.account_kind == AccountKind::Pb && txn.is_deposit()
}

// ---------------------------------------------------------------------------
// The transaction page
// ---------------------------------------------------------------------------

/// One refund of a deposit, as the deposit's page lists it.
pub struct DepositRefundRow {
    pub id: String,
    pub amount: String,
    pub status: String,
    pub status_class: &'static str,
    pub created_at: String,
    pub is_pending: bool,
}

impl DepositRefundRow {
    fn from_record(refund: &TransactionRecord) -> Self {
        Self {
            id: refund.id.to_string(),
            amount: refund.amount_display(),
            status: refund.status.as_str().to_string(),
            status_class: refund.status.css_class(),
            created_at: refund.created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
            is_pending: refund.status == TransactionStatus::Pending,
        }
    }
}

/// The deposit-refund part of a transaction's page.
pub struct DepositRefundPanel {
    /// On a deposit refund: the deposit it refunds. Empty otherwise.
    pub refund_of: String,
    /// On a deposit: its refunds, oldest first.
    pub refunds: Vec<DepositRefundRow>,
    /// What is left to refund of the deposit, for display.
    pub remaining: String,
    /// Show the Refund deposit button: a posted self- or third-party-funded
    /// deposit with some of it left to refund.
    pub can_refund: bool,
    /// The refunds couldn't be read: what is left is unknown, so the button
    /// is hidden.
    pub load_failed: bool,
}

/// The panel for `txn`'s page; `None` unless `txn` is a solo PB deposit or a
/// deposit refund.
pub async fn deposit_refund_panel(
    state: &AppState,
    txn: &TransactionRecord,
) -> Option<DepositRefundPanel> {
    if txn.is_deposit_refund() {
        return Some(DepositRefundPanel {
            refund_of: txn
                .reverses_transaction_id
                .map(|id| id.to_string())
                .unwrap_or_default(),
            refunds: Vec::new(),
            remaining: String::new(),
            can_refund: false,
            load_failed: false,
        });
    }
    if !is_pb_deposit(txn) {
        return None;
    }
    let (refunds, load_failed) = match state.transaction_repo.find_reversals_of(txn.id).await {
        Ok(rows) => (rows, false),
        Err(e) => {
            tracing::warn!(
                transaction_id = %txn.id,
                error = %e,
                "Failed to load the refunds of a deposit"
            );
            (Vec::new(), true)
        }
    };
    let remaining = remaining_reversible(txn.amount, &refunds);
    Some(DepositRefundPanel {
        refund_of: String::new(),
        refunds: refunds.iter().map(DepositRefundRow::from_record).collect(),
        remaining: fmt_paisa(remaining),
        can_refund: !load_failed && remaining > 0 && refund_route(txn).is_ok(),
        load_failed,
    })
}

// ---------------------------------------------------------------------------
// The refund form
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "admin/deposit_refund.html")]
struct DepositRefundTemplate {
    prefix: String,
    account_id: String,
    deposit_id: String,
    deposit_id_short: String,
    pool: String,
    funding_type: String,
    original_amount: String,
    remaining: String,
    remaining_paisa: u64,
    error: Option<String>,
}

#[derive(Deserialize)]
pub struct DepositRefundForm {
    amount_paisa: u64,
    description: Option<String>,
    gateway_ref: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    // A string, so an empty field reads as "not given" instead of failing to
    // parse; parsed in the handler.
    #[serde(default)]
    timeout_seconds: Option<String>,
}

/// A form field the operator filled in, trimmed; `None` when left empty.
fn filled(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

async fn build_form(
    state: &AppState,
    account_id: Uuid,
    deposit_id: Uuid,
    error: Option<String>,
) -> Result<DepositRefundTemplate, Response> {
    let deposit = match state.transaction_repo.get_by_id(deposit_id, account_id).await {
        Ok(row) if is_pb_deposit(&row) => row,
        Ok(_) | Err(AppError::TransactionNotFound(_)) => {
            return Err((StatusCode::NOT_FOUND, "Deposit not found").into_response());
        }
        Err(e) => {
            tracing::error!(deposit_id = %deposit_id, error = %e, "Failed to load a deposit");
            return Err((StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response());
        }
    };
    let refunds = state
        .transaction_repo
        .find_reversals_of(deposit.id)
        .await
        .map_err(|e| {
            tracing::error!(deposit_id = %deposit_id, error = %e, "Failed to load the refunds of a deposit");
            (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response()
        })?;
    let remaining = remaining_reversible(deposit.amount, &refunds);
    let id = deposit.id.to_string();
    Ok(DepositRefundTemplate {
        prefix: state.path_prefix.clone(),
        account_id: account_id.to_string(),
        deposit_id_short: id.chars().take(8).collect(),
        deposit_id: id,
        pool: deposit.pool.unwrap_or_default(),
        funding_type: deposit.funding_type.unwrap_or_default(),
        original_amount: fmt_paisa(deposit.amount),
        remaining: fmt_paisa(remaining),
        remaining_paisa: remaining,
        error,
    })
}

pub async fn deposit_refund_form(
    State(state): State<AppState>,
    Path((account_id, deposit_id)): Path<(Uuid, Uuid)>,
) -> Response {
    match build_form(&state, account_id, deposit_id, None).await {
        Ok(tmpl) => render(tmpl),
        Err(resp) => resp,
    }
}

pub async fn process_deposit_refund(
    State(state): State<AppState>,
    Path((account_id, deposit_id)): Path<(Uuid, Uuid)>,
    Form(form): Form<DepositRefundForm>,
) -> Response {
    let pending = form.mode.as_deref() == Some("pending");
    let timeout_seconds = filled(form.timeout_seconds).and_then(|s| s.parse().ok());
    let description = filled(form.description);
    let gateway_ref = filled(form.gateway_ref);
    let result = state
        .deposit_refund_service
        .refund_deposit(
            account_id,
            deposit_id,
            form.amount_paisa,
            pending,
            timeout_seconds,
            description.as_deref(),
            gateway_ref.as_deref(),
            None,
        )
        .await;
    match result {
        Ok(_) => Redirect::to(&prefixed(
            &state,
            &format!("/admin/transactions/{deposit_id}"),
        ))
        .into_response(),
        Err(e) => {
            tracing::warn!(deposit_id = %deposit_id, error = %e, "Deposit refund refused");
            match build_form(&state, account_id, deposit_id, Some(e.to_string())).await {
                Ok(tmpl) => render(tmpl),
                Err(resp) => resp,
            }
        }
    }
}
```

In `crates/pba_service/src/admin.rs`:

1. Before `mod handlers;` (line 1) add `mod deposit_refund_handlers;`.
2. After the `/admin/accounts/{account_id}/refunds/{refund_id}/void` route (lines 139-142) add:

```rust
        .route(
            "/admin/accounts/{account_id}/deposits/{deposit_id}/refund",
            get(deposit_refund_handlers::deposit_refund_form)
                .post(deposit_refund_handlers::process_deposit_refund),
        )
```

In `crates/pba_service/src/admin/handlers.rs`:

1. Change `fn render<T: Template>(tmpl: T) -> Response {` to `pub(super) fn render<T: Template>(tmpl: T) -> Response {`, and `fn prefixed(state: &AppState, path: &str) -> String {` to `pub(super) fn prefixed(state: &AppState, path: &str) -> String {`, so the new module uses them instead of a fourth copy.
2. After `use crate::AppState;` add `use super::deposit_refund_handlers::{deposit_refund_panel, DepositRefundPanel};`.
3. In `TransactionDetailTemplate`, after `refund_load_failed: bool,` add:

```rust
    /// Deposit refunds: on a solo PB deposit, its refunds and the Refund
    /// deposit button; on a deposit refund, the deposit it refunds. `None`
    /// for other rows.
    deposit_refunds: Option<DepositRefundPanel>,
```

4. In `transaction_detail`, after the `let can_post_or_void = …;` statement (Task 3) add:

```rust
    let deposit_refunds = deposit_refund_panel(&state, &txn).await;
```

5. In the `render(TransactionDetailTemplate { … })` call, after `refund_load_failed,` add `deposit_refunds,`.

- [ ] **Step 5: The templates**

Create `crates/pba_service/templates/admin/deposit_refund.html`:

```html
{% extends "base.html" %}

{% block title %}Refund Deposit {{ deposit_id_short }} — PBA Admin{% endblock %}

{% block content %}
<h1>Refund Deposit</h1>

<p><a href="{{ prefix }}/admin/transactions/{{ deposit_id }}">&larr; Back to deposit</a></p>

{% if let Some(err) = error %}
<p id="form-error" style="color: #c62828;"><strong>Refund failed:</strong> {{ err }}</p>
{% endif %}

<form method="post" action="{{ prefix }}/admin/accounts/{{ account_id }}/deposits/{{ deposit_id }}/refund">
    <article>
        <header><strong>Deposit</strong></header>
        <div class="grid">
            <div>
                <p><strong>Deposit ID:</strong> {{ deposit_id }}</p>
                <p><strong>PB Account:</strong> {{ account_id }}</p>
                <p><strong>Pool:</strong> {{ pool }} · <strong>Funding:</strong> {{ funding_type }}</p>
            </div>
            <div>
                <p><strong>Original amount:</strong> ₹{{ original_amount }}</p>
                <p><strong>Left to refund:</strong> ₹<span id="remaining-refundable">{{ remaining }}</span></p>
            </div>
        </div>
    </article>

    <article>
        <header><strong>Refund</strong></header>
        <label>
            Amount to refund (in paisa)
            <input type="number" name="amount_paisa" min="1" max="{{ remaining_paisa }}" value="{{ remaining_paisa }}" required>
            <small>Up to the amount left to refund. Debited from the {{ pool }} pool and returned to the deposit's funding source. Refused if the pool holds less.</small>
        </label>

        <label>
            Description (optional)
            <input type="text" name="description" maxlength="256">
        </label>

        <label>
            Gateway reference (optional)
            <input type="text" name="gateway_ref" maxlength="128">
        </label>

        <fieldset>
            <legend>Mode</legend>
            <label><input type="radio" name="mode" value="settle" checked> Refund now</label>
            <label><input type="radio" name="mode" value="pending"> Hold as pending</label>
        </fieldset>

        <label>
            Timeout (seconds, optional)
            <input type="number" name="timeout_seconds" min="1" placeholder="default">
        </label>

        <button type="submit" class="outline" style="color: #c62828; border-color: #c62828;">Refund</button>
        <a href="{{ prefix }}/admin/transactions/{{ deposit_id }}" role="button" class="secondary outline">Cancel</a>
    </article>
</form>
{% endblock %}
```

In `crates/pba_service/templates/admin/transaction_detail.html`:

1. After the payment Refund link block (lines 22-25, ending `{% endif %}` before `</div>`) add:

```html
        {% if let Some(panel) = deposit_refunds %}
        {% if panel.can_refund %}
        <a href="{{ prefix }}/admin/accounts/{{ account_id }}/deposits/{{ id }}/refund"
           role="button" class="btn-danger">Refund deposit (₹{{ panel.remaining }} left)</a>
        {% endif %}
        {% endif %}
```

2. Before the last line, `{% endblock %}` (line 163), add:

```html

{% if let Some(panel) = deposit_refunds %}
{% if !panel.refund_of.is_empty() %}
<article>
    <header>Refund of deposit</header>
    <p>This row refunds part of the deposit
        <a href="{{ prefix }}/admin/transactions/{{ panel.refund_of }}" class="mono">{{ panel.refund_of }}</a>.
    </p>
</article>
{% else if panel.load_failed %}
<article style="border-left: 4px solid var(--pico-color-amber-500); padding: 1rem;">
    <strong>Refund data unavailable.</strong>
    The refunds of this deposit could not be read, so the amount left to refund is unknown and the Refund deposit button is hidden. Reload the page to retry.
</article>
{% else if panel.can_refund || !panel.refunds.is_empty() %}
<article>
    <header>Deposit refunds — ₹<span id="remaining-refundable">{{ panel.remaining }}</span> left to refund</header>
    {% if panel.refunds.is_empty() %}
    <p class="muted">No refunds yet.</p>
    {% else %}
    <p class="muted">Oldest first. Pending refunds count toward the amount refunded; a voided one frees its amount.</p>
    <table>
        <thead>
            <tr><th>When</th><th>Amount</th><th>Status</th><th>Refund id</th><th>Actions</th></tr>
        </thead>
        <tbody>
            {% for r in panel.refunds %}
            <tr data-deposit-refund-id="{{ r.id }}">
                <td>{{ r.created_at }}</td>
                <td>{% if r.status == "voided" %}<s>₹{{ r.amount }}</s>{% else %}₹{{ r.amount }}{% endif %}</td>
                <td><span class="{{ r.status_class }}">{{ r.status }}</span></td>
                <td><a href="{{ prefix }}/admin/transactions/{{ r.id }}" class="mono">{{ r.id }}</a></td>
                <td>
                    {% if r.is_pending %}
                    <form method="post" action="{{ prefix }}/admin/transactions/{{ r.id }}/void" class="inline-form" onsubmit="return confirm('Void this pending refund? Its amount can be refunded again.');">
                        <button type="submit" class="btn-sm outline" style="color: var(--danger); border-color: var(--danger);">Void</button>
                    </form>
                    <form method="post" action="{{ prefix }}/admin/transactions/{{ r.id }}/post" class="inline-form" onsubmit="return confirm('Post this pending refund? The money leaves the pool.');">
                        <button type="submit" class="btn-sm" style="background: var(--success);">Post</button>
                    </form>
                    {% endif %}
                </td>
            </tr>
            {% endfor %}
        </tbody>
    </table>
    {% endif %}
</article>
{% endif %}
{% endif %}
```

The panel is hidden on a deposit that can't be refunded and has no refunds, such as a pending deposit. The Post and Void forms go through Task 3's dispatch and land on the refund's own page.

- [ ] **Step 6: Describe the flow in WHAT.md**

Append to `WHAT.md`:

```markdown

## Refunding a deposit

A posted deposit can be refunded to where it came from. The refund debits
the deposit's pool and credits the deposit's funding source: a self-funded
deposit goes back to the self funding source, a third-party deposit to the
third-party funding source. The refund is a new outbound deposit row that
links back to the deposit via `reverses_transaction_id`; the deposit row is
never changed.

- A deposit can be refunded in parts, more than once, until its whole amount
  is refunded. Pending and posted refunds count toward that amount; a voided
  refund frees its share.
- Only posted deposits can be refunded. The PB-side leg of a normal-account
  transfer (funding type trust) is undone by reversing the transfer instead
  (`DepositNotRefundable`, reason `use_transfer_reversal`).
- The PB account must allow money out: active or settling.
- If the pool holds less than the amount, because payments or withdrawals
  spent it, the refund is rejected with `InsufficientFunds` and the amount
  available.
- With `pending`, the refund is a hold: posted or voided later through
  `POST /pb-accounts/{id}/deposit-refunds/{id}/post|void`, or voided by the
  timeout poller.
- Admins refund from the deposit's transaction page, which lists its refunds
  with Post and Void for pending ones.
```

- [ ] **Step 7: Run the checks and the scenarios**

Run (stack down): `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean; all pass, the three new unit tests included.

Run the e2e sequence with the UI command and `--name "[Rr]efund|[Dd]etail page"`.
Expected: the six deposit refund scenarios pass, and so do the payment refund admin scenarios and the detail-page scenarios of `admin_ui.feature`, which render the same template. Scenarios of `tests/features` that this regex matches and that use API-only steps are skipped.

- [ ] **Step 8: Commit**

```bash
git add crates/pba_service/src/domain/transaction.rs \
        crates/pba_service/src/admin/deposit_refund_handlers.rs \
        crates/pba_service/src/admin.rs \
        crates/pba_service/src/admin/handlers.rs \
        crates/pba_service/templates/admin/deposit_refund.html \
        crates/pba_service/templates/admin/transaction_detail.html \
        crates/pba_service/tests/ui_steps/mod.rs \
        crates/pba_service/tests/ui_steps/deposit_refund_steps.rs \
        crates/pba_service/tests/ui_features/deposit_refund_admin.feature \
        WHAT.md
git commit -m "feat(admin): deposit refund form and history"
```

---

### Task 5: Final verification

No commit, unless the wording check finds something to fix.

- [ ] **Step 1: Run everything**

```bash
pbx 'just e2e-stop'
pbx 'just fmt-check'
pbx 'just lint'
pbx 'cargo test -p pba-service --bin pba-service'
pbx 'cargo build -p pba-service --tests'
pbx 'just api-e2e'
pbx 'just ui-e2e'
```

On the host: `just smithy-validate`.
Expected: all clean and green. The full suites matter beyond the new features: Task 3 changed Post and Void for every deposit, and Task 4 changed the transaction page every admin scenario reads.

- [ ] **Step 2: Check the wording of the diff**

Run: `git diff pba-stack/3-partial-reversals -- crates model README.md WHAT.md ':!crates/pba_client' ':!crates/pba_service/src/api/openapi.json'`
Read the added comments, messages, test names, feature text and docs. They describe flows in PBA terms (deposits, payments, transfers, reversals, refunds, pools, holds, funding sources) and name no client or client product. Fix any that don't, in a `docs:` or `test:` commit.

- [ ] **Step 3: Push and open the PR (only when asked)**

Push with `git push -u origin pba-stack/4-deposit-refunds` and open the PR against `pba-stack/3-partial-reversals`. The description covers:
- the table under "What changes for API callers";
- **for the release notes:** deposit refunds appear in transaction lists as `deposit` rows with `direction: outbound`, so clients that treat every `deposit` row as money in must look at `direction`; the new errors `DepositNotRefundable` and `DepositFullyRefunded`;
- the admin fix for pending normal-account deposits (open decision 1);
- the commit list as review order, with the `chore(sdk)` commit marked "generated, skip";
- review focus (stack plan): the sum counts only this deposit's refunds that aren't voided; the funding source comes from the stored `funding_type`, never from the request; the lock is taken before the sum; every query after `BEGIN` runs on the transaction's connection;
- the test plan: `just fmt-check`, `just lint`, unit tests, `just api-e2e`, `just ui-e2e`, `just smithy-validate`.

After the PR merges, tag a `pba_client` release (stack plan §1: all refunds are ready).

---

## Not in this PR

- **Two-phase withdrawals (PR 5) and PB → normal transfers (PR 6).** They add their row kinds to Task 3's `HoldKind`.
- **Refunding the PB-side leg of a normal → PB transfer.** By design it is undone by the transfer reversal (`use_transfer_reversal`).
- **Refunds of normal-account deposits.** The design covers PB deposits only.
- **Dedicated admin routes** `/admin/accounts/{id}/deposit-refunds/{refund_id}/post|void` (open decision 3).
- **Idempotency checks on deposits, payments and normal → PB transfers** (D7).

## Found during research, not fixed here

- **PR 2 broke admin Post and Void of pending normal-account deposits** (`dc536b2`): `PbDepositService::check_hold_resolution` (`pb_deposit_service.rs:246-253`) looks the account up in the PB repo. Task 3 fixes it through the dispatch (open decision 1).
- **TigerBeetle moves the money before the PG commit.** `record` inserts the refund's row, makes the TigerBeetle transfer, then records the transfer's id on the row and commits. If that last write or the commit fails, TigerBeetle keeps the transfer and PG has no row: the money has gone back to the funding source with no record of it, and a retry, with the key or without, refunds again. The service logs the refund id and the TigerBeetle transfer id at `error` when this happens. Deposits, payments, payment refunds, transfer reversals and withdrawals write in the same order and have the same gap. Closing it needs TigerBeetle transfer ids derived from the request, so a retry finds the first transfer, or a reconciliation job; a follow-up for every flow.
- **Payment refunds and transfer reversals don't check `timeout_seconds` or `description` as deposit refunds now do.** They ignore a timeout sent without `pending`, answer 500 for a timeout of 0 or above `i32::MAX` (the column's `CHECK`), and their admin forms take a timeout that isn't a number as the default. Payment refunds take a description of any length; reversals cap it at 256 bytes, not characters.
- **The Smithy `TransactionType` enum lacks `transfer`** (`model/common.smithy:11-17`), though lists return `transfer` rows; the SDK reads them as an unknown value.
- **The admin TigerBeetle explorer labels only codes 100, 101, 200 and 300** (`domain/tb_explorer.rs:17-40`; the hint in `templates/admin/tb/transfers.html:33-34`). 110, 111, 210, 400, 401, 410, 900, and now 150, show as "Unknown".
- **Stale "must be Active" wording** for payment refunds since PR 2: `model/payment.smithy:146` and `WHAT.md:78`.
- **`reverse_transfer` reports `available: 0` when the balance read after an overdraft fails** (`transfer_service.rs:644-648`, `unwrap_or_default`). The deposit refund returns that read's error instead.
- **The status → CSS class match is repeated** (`admin/handlers.rs:877-881, 1168-1172`, `admin/normal_handlers.rs:512-516`, `admin/transfer_handlers.rs:268-272`, and PR 3's `status_css_class`). Task 4 adds `TransactionStatus::css_class()` and uses it in new code only.
- **Files past the size guideline.** `admin/handlers.rs` is 1,906 lines; `tests/ui_steps/payment_steps.rs` 961. This plan puts new code in new files.
- **Admin page-snippet assertions slice HTML by bytes** (`&content[..content.len().min(2000)]` across the UI steps), which panics if byte 2000 falls inside a multi-byte character such as `₹`. The new steps use a `chars()`-based `snippet`.

## Self-review against the stack plan

| Stack plan PR 4 item | Task |
|---|---|
| `DEPOSIT_REFUND_CODE = 150`; the existing `create_transfer` and `create_pending_transfer` | 1 |
| New `service/deposit_refund_service.rs`; `refund_deposit(account_id, deposit_id, amount, pending, timeout_seconds, description, gateway_ref, idempotency_key)` in one PG transaction | 1 |
| 1. Replay through `check_replay` (`reference` = deposit id) | 1 (`replay`, before the lock and under it) |
| 2. Lock the deposit (`get_by_id_for_update`) | 1 |
| 3. `account_kind=pb`, `type=deposit`, `direction=inbound`, `status=posted`, not itself a refund | 1 (`deposit_refund::refund_route`, unit-tested) |
| 4. `self` or `third_party`; `trust` → `use_transfer_reversal`; NULL → `unknown_funding_type` | 1 (`refund_route`) |
| 5. `allows_money_out()` | 1 (`AccountUse::MoneyOut`) |
| 6. `remaining = amount − sum_reversals_of_in_tx`; `0` → `DepositFullyRefunded`; out of range → `RefundAmountInvalid` | 1 (`deposit_refund::remaining_after`, unit-tested) |
| 7. Debit the deposit's pool, credit its funding sentinel, code 150; `ExceedsBalance` → `InsufficientFunds { available }` | 1 (`record`, `move_money`) |
| 8. One row: `type=deposit`, `direction=outbound`, `pool` and `funding_type` copied, `reverses_transaction_id`, `correlation_id` = refund id, the key | 1 |
| `post_deposit_refund` and `void_deposit_refund` through `resolve_hold`, posting to `posted` (D1) | 1 (`post_refund`, `void_refund`) |
| `type_label()` "Deposit refund" for outbound deposit rows | 1 |
| `DepositNotRefundable(id, reason)` and `DepositFullyRefunded(id)` → 409, in `smithy_error_type()` | 1 (Rust), 2 (model shapes) |
| Endpoints and DTOs | 2 |
| Smithy `RefundPBAccountDeposit`, `PostPBAccountDepositRefund`, `VoidPBAccountDepositRefund`, `DepositNotRefundableError`, `DepositFullyRefundedError` | 2 |
| `README.md` endpoint rows | 2 |
| Admin `post_transaction` / `void_transaction` dispatch by row type | 3 |
| `transaction_detail`: refund history, remaining, Refund button hidden for trust, pending or fully refunded deposits | 4 |
| New `templates/admin/deposit_refund.html`: amount, description, gateway reference, "Hold as pending" | 4 |
| Admin routes: GET and POST the refund form | 4; post/void through the dispatch (open decision 3) |
| Unit: funding type → sentinel; row shape and status | 1 |
| `deposit_refund.feature`: full; two partials; over; zero; pool short with `available`; concurrent; pending → post, → void, → expiry; trust → `use_transfer_reversal`; pending deposit → `not_posted`; settling allowed, frozen refused; replay; key conflict; listed | 2 |
| `deposit_refund_admin.feature`: partial refund in the history; pending → Post; pending → Void; no Refund on a trust deposit; Post/Void of a pending deposit still works | 4; 3 (Post/Void of deposits, PB and normal) |
| Review focus: the sum counts only non-voided refunds of this deposit | `sum_reversals_of_in_tx` (PR 3); scenario "A voided pending deposit refund frees its amount" |
| Review focus: the funding sentinel comes from the stored `funding_type` | `refund_route` and its unit tests; the funding-source checks in TigerBeetle (Task 2) |

**The eight money-out rules (§3), for deposit refunds:**

| Rule | Where |
|---|---|
| 1. `pending`: `timeout_seconds` (default `PENDING_TIMEOUT_SECONDS`), `correlation_id`, `tb_transfer_id` on the row, so the poller expires it | Task 1 (`record`); scenario "A pending deposit refund that times out …" |
| 2. Post and void through `resolve_hold` and `plan_hold_update`, row locked first; same action 200, opposite 409 | Task 1 (`resolve`, under `get_by_id_for_update`) |
| 3. Replays through `check_replay` | Task 1 (`replay`) |
| 4. Status: the debited account allows money out | Task 1; the credited side is a sentinel, with no status |
| 5. `InsufficientFunds` with `available` | Task 1 (`move_money`) |
| 6. One TigerBeetle code for pending and posted | 150 |
| 7. Smithy lists every error; `smithy_error_type()` | Tasks 1, 2 |
| 8. Admin in the same PR, last commits (D9) | Tasks 3, 4 |

**Where this plan differs from the stack plan, and why:**
- **Commit 1 carries a temporary `#![allow(dead_code)]`**, removed in commit 2. The service has no caller until the API exists, and `just lint` denies dead code (open decision 2).
- **Commit 2 is three commits**: the API, `chore(sdk)`, and `test(e2e)`. The steps need the regenerated SDK, and every commit must compile. They are written before the handlers, against a locally regenerated SDK, so they fail first.
- **The model's error shapes land in commit 2, not 1.** The test that every error maps to a model shape runs once the operations that return them exist.
- **The rules live in a new `service/deposit_refund.rs`** next to the service, as PR 3 put its rules in `service/reversal.rs`.
- **The replay fingerprint has no `extra = pool`.** A refund's pool comes from its deposit, not from the request, so the deposit id already fixes it.
- **Post and void lock the refund's row**, as rule 2 asks. Deposits' `resolve_single_row_hold` takes no lock; deposit refunds don't use it.
- **The dispatch also routes normal-account deposits** to their own service, which repairs a PR 2 regression (open decision 1).
- **No dedicated admin post/void routes** (open decision 3).
- **The refund history uses a new `DepositRefundRow`**, not `RefundHistoryRow`, whose columns split a payment refund by the pool credited. A deposit refund comes from one pool, and its pending rows need Post and Void.
- **Settling, frozen and closed are tested inside `deposit_refund.feature`** with PR 2's status steps, and post of a pending refund on a frozen or closed account is tested too.
- **"Listed as Deposit refund":** the API list returns `type=deposit, direction=outbound`; the label is the admin's. The API scenario checks the row, the UI scenario the label.
- **Extra tests:** the funding source's credit in TigerBeetle; post twice, then void → 409; the over-amount error on the admin form.
- **New admin code goes in `admin/deposit_refund_handlers.rs`**, since `handlers.rs` is 1,906 lines. `render` and `prefixed` there become `pub(super)` instead of being copied a fourth time.
- **`TransactionStatus::css_class()`** is new, for the refunds list.
- **`WHAT.md` gets a section** for the new flow; the stack plan names only `README.md`.
- **After an overdraft, a failed balance read is returned as an error**, not reported as `available: 0` as `reverse_transfer` does.
