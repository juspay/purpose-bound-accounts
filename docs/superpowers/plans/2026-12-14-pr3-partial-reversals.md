# PR 3 — Partial Transfer Reversals: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let a posted normal → PB transfer be reversed in parts, more than once, up to its amount, with no race between concurrent reversals, and show every reversal in the admin.

**Architecture:**
- **Lock, then sum.** `reverse_transfer` opens its PG transaction first and locks the original transfer's normal-side row (`SELECT … FOR UPDATE`). Under the lock it re-checks the idempotency key, sums the original's pending and posted reversals, and refuses what doesn't fit. The unique index that allowed one reversal goes. This is the pattern `refund_payment` already uses.
- **Pure rules.** A new `service/reversal.rs` holds the amount rules (`remaining_after`, `remaining_reversible`), unit-tested without a database.
- **Admin.** The transfer page lists every reversal with its status and Post/Void, and shows Reverse while any amount is left.

**Tech stack:** Rust 1.94, Axum 0.8, SQLx 0.8 (PostgreSQL), TigerBeetle 0.16.78 (`tigerbeetle-unofficial` 0.14.28), Smithy with the generated `pba_client` SDK (restJson1), Askama admin templates, cucumber-rs 0.22 API and UI end-to-end tests.

**Stack:** PR 3 of 6. See `docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-pr-stack.md` §5 PR 3.
**Branch:** `pba-stack/3-partial-reversals`, from the tip of `pba-stack/2-account-status` (PR 2, not merged yet).
**Decisions applied:** D2 (stack doc §4). Design codes C4, K8.
**Size:** M (about 650 hand-written lines, half of them tests).

---

## What changes for API callers

| Area | Before | After |
|---|---|---|
| Reversing a transfer that already has a pending or posted reversal | 409 `TransferAlreadyReversed`. | Allowed while any amount is left. Pending and posted reversals count toward the amount reversed; a voided one frees its amount. |
| Reversing a transfer whose whole amount is reversed | 409 `TransferAlreadyReversed`. | 409 `TransferFullyReversed`, Smithy shape `TransferFullyReversedError` (**D2**). SDK clients that match the old name must switch. |
| Reversal amount over the limit | 400 `ReversalAmountInvalid`; the message names the original amount. | 400 `ReversalAmountInvalid`; the message names what is left: `Reversal amount 2500 is invalid: 2000 is left to reverse`. |
| `POST /normal-accounts/{id}/transfers/{tid}/reverse` response | `reversal_id`, `original_transfer_id`, `source_account_id`, `destination_account_id`, `amount`, `original_amount`, `status`, `correlation_id`, `created_at`. | Same fields, plus `remaining_reversible`: what is left to reverse after this reversal. A replay with the same key reports what is left now. |
| Concurrent reversals of one transfer | A loser can get 500: the unique index refuses its insert. | They queue on a row lock on the original. Each is checked against what is left; a refused one gets 400 or 409, never 500 (**K8**). |
| Concurrent reversals with the same idempotency key | All get the same reversal: since PR 1, a request that fails after another committed its key replays that row. | All get the same reversal; the later ones wait on the row lock and replay under it. |
| A retried reversal without `idempotency_key` | The retry got 409 `TransferAlreadyReversed`, so a retry could never reverse twice. | The retry makes a second partial reversal while any amount is left. Callers that retry must send an `idempotency_key`; a retry with the same key replays the first reversal. The admin reverse and refund forms send a fresh key with every rendering, so a double click or a resubmit replays. |
| Admin transfer page | Shows one reversal; Reverse hidden once any reversal exists. | Lists every reversal with amount, status and Post/Void for pending ones; Reverse shown while any amount is left; the reverse form shows what is left. |

**D2 (approved 2026-12-11).** `TransferAlreadyReversed` becomes `TransferFullyReversed`: the JSON `error` code, the `x-amzn-errortype` header and the SDK error type all change. The PR description says so, for the release notes.

---

## Background the engineer needs

- **A reversal's rows** (`transactions`). Two rows share a new `correlation_id` and one TigerBeetle transfer (code 410, pending or posted):
  - the PB-side row: `type=transfer`, `direction=outbound`, `pool=others`, no key, no link;
  - the normal-side row: `type=transfer`, `direction=inbound`, the idempotency key, and `reverses_transaction_id` = the original's normal-side row id. Its id is the `reversal_id` the API returns.
  - Only the normal-side row links to the original, so summing rows with `reverses_transaction_id = <original>` counts each reversal once.
- **Post and void of a reversal** go through the transfer endpoints (`TransferService::resolve_transfer`, `transfer_service.rs:293-337`). This PR doesn't change them.
- **Today's at-most-one guard** is `find_reversal_of` (`transaction_repo.rs:655-680`) plus the partial unique index `uq_transactions_reverses_transfer` (`migrations/20260622000001_two_phase_reversal_uniqueness.sql`: `type = 'transfer' AND status <> 'voided'`). There is no lock (K8).
- **The model to copy is `refund_payment`** (`pb_payment_service.rs:263-609`), which already does partial refunds safely:
  1. a key that is already committed replays before any lock;
  2. everything that needs another pool connection is loaded before the lock;
  3. `BEGIN`, lock the original rows `FOR UPDATE`;
  4. re-check the key under the lock (rollback, then replay);
  5. sum what is already refunded inside the transaction;
  6. insert rows and call TigerBeetle in the same transaction, then commit.
- **Why load before the lock.** The pool has 10 connections (`main.rs:133-136`). A request that holds the lock and waits for a second connection can wait forever when every connection is held by requests queued on that lock. `payment_refund.feature:229-237` tests this for refunds. So after `BEGIN`, every query in `reverse_transfer` runs on the transaction's connection.
- **Why the sum sees concurrent reversals.** Postgres runs at READ COMMITTED. `FOR UPDATE` waits for the holder to commit; the next statement (the sum) sees every row committed before it starts.
- **`sqlx::migrate!` embeds migrations at compile time** (`main.rs:140`) and doesn't notice a new file on its own: there is no `build.rs` yet. Task 1 adds one that tells cargo to watch the migrations directory. Never edit an applied migration: sqlx checks their checksums.
- **E2E suites.**
  - `tests/e2e.rs` runs `tests/features` through the SDK.
  - `tests/ui_e2e.rs` runs `tests/ui_features` **and** every scenario of `tests/features` not tagged `@api`, through the browser; steps it doesn't define make it skip the scenario. New API-only scenarios in this plan carry `@api`.
  - Postgres is recreated by every `just e2e-start`, so the new migration runs each time; the TigerBeetle data in `.tb_data/test` survives.
  - cucumber matches `And` with the keyword before it. New action steps are `#[when]`, assertions `#[then]`; scenarios use `When` again after a `Then`.
  - `tests/steps/transfer_steps.rs` is 1,051 lines and `tests/ui_steps/transfer_steps.rs` 780: new steps go into new `reversal_steps.rs` files.

---

## PR 2 code this plan relies on

**Committed on `pba-stack/2-account-status` (parts A–D, up to 590c0e1), used as is:**
- `AccountStatus::check` and `AccountUse::{RefundIn, MoneyOut}` in `reverse_transfer`; `SingleBalance::available()` in its `InsufficientFunds`; the Smithy mixins `MoneyMovementOperation` and `HoldOperation`.
- `TbAccountClosed` → 409 `AccountNotActive` in `classify_transfer_error`. A reversal that races an account close gets it; `reverse_transfer` passes TigerBeetle errors through, and the operation already lists `AccountNotActiveError` through `MoneyMovementOperation`.
- The new `AppError` variants (`InvalidStatusTransition`, `AccountNotEmpty`, `AccountHasPendingTransactions`, `TbAccountClosed`). Task 2 edits only the reversal lines of `error.rs`, named by their text.
- `pub mod account_close;` in `service.rs`. Task 2 adds `pub mod reversal;` in alphabetical order.

**Not committed yet (PR 2 part E, its plan's Task 7). Recheck in Task 0 before starting:**

| PR 2 part E change | Where it meets this plan | What to check |
|---|---|---|
| `admin/handlers.rs`: dashboard, accounts list, `update_account_status`, `account_detail` | Task 1 renames one call in `transaction_detail` (line 1252 at 590c0e1) | Find it with `grep -n find_refunds_of`. |
| `pub mod status_steps;` in `tests/ui_steps/mod.rs`; `last_confirm_message` in `UiWorld` (`tests/ui_e2e.rs`) | Task 3 adds `pub mod reversal_steps;`; no `UiWorld` field | Keep the module list alphabetical. |
| `templates/base.html` (`status-settling`), `account_detail.html`, `normal_account_detail.html`, `dashboard.html` | Task 3 uses the existing `status-frozen`, `status-active` and `status-closed` classes | None expected. |
| `README.md`, if part E edits it | Task 2 changes the reverse row of the API table | The row is found by its text. |

### Decisions taken before implementation (2026-12-14)

- **The row lock and the replay check under it go in commit 1**, as Task 1 plans. The rename of `find_refunds_of` to `find_reversals_of`, which touches the payment-refund admin code, is fine.
- **Transfer and reversal post/void (`resolve_transfer`) stay without a row lock in this PR.** Every write records the state TigerBeetle reports, so concurrent calls end with the same rows. The PR description lists it as a known gap against stack-plan rule 2.
- **A `build.rs` watches the migrations directory** (Task 1), instead of touching `main.rs`.
- **The stack plan is not edited for these.** The departures are recorded in this plan and the PR description.

PR 2 doesn't touch `transfer_service.rs`, `transaction_repo.rs`, `admin/transfer_handlers.rs`, the transfer templates, `api/dto.rs`, `model/transfer.smithy`, `tests/e2e.rs` or the reversal features and steps (checked against 590c0e1), so the line numbers this plan cites there hold. Task 0 Step 2 confirms it for the final PR 2.

---

### Commands

`pbx` stands for `/private/tmp/claude-502/s/258118041517/scratchpad/pbx`. It runs `bash -c '<command>'` in `/src` (the repo) inside the Linux dev container `pba-dev`. Cargo, just and the e2e stack run only there; edits on the host are visible at once. Smithy runs on the host.

| What | Command |
|---|---|
| Unit tests, filtered | `pbx 'cargo test -p pba-service --bin pba-service <filter>'` |
| All unit tests | `pbx 'cargo test -p pba-service --bin pba-service'` |
| Format, lint | `pbx 'just fmt'` · `pbx 'just fmt-check'` · `pbx 'just lint'` |
| Build everything the stack and the e2e tests run | `pbx 'cargo build -p pba-service --tests'` |
| Start, stop the stack | `pbx 'just e2e-start'` · `pbx 'just e2e-stop'` |
| One API scenario (stack up) | `pbx 'set -a; . ./.env; set +a; PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name "<regex>"'` |
| One UI scenario (stack up) | the same with `--test ui_e2e` |
| Full API e2e, full UI e2e | `pbx 'just api-e2e'` · `pbx 'just ui-e2e'` (Task 4 only) |
| New migration | `pbx 'just migrate-new <name>'` |
| Smithy (host, repo root) | `just smithy-validate` · `just smithy-build` (regenerates `crates/pba_client/` and `crates/pba_service/src/api/openapi.json`). Then delete orphan generated files such as `crates/pba_client/src/protocol_serde/shape_void_normal_account_deposit_input.rs`: the generator emits them, they are never committed. |

**Never compile while the stack is up.** The container runs out of memory and TigerBeetle dies. Every e2e run in this plan is the same sequence:
1. `pbx 'just e2e-stop'` if the stack is up;
2. `pbx 'cargo build -p pba-service --tests'` (builds the service binary and the test binaries);
3. `pbx 'just e2e-start'`;
4. the scenario command(s);
5. `pbx 'just e2e-stop'`.

Unit tests, `just lint` and `just fmt` compile too: run them only while the stack is down.

**Reversal scenarios regex**, used below as `<reversal regex>`: `[Rr]evers|[Ii]dempotency key|Wrong source account|Mixed-direction`. It matches every scenario of `transfer_reversal.feature` and `transfer_reversal_two_phase.feature`, the reversal rows of the status matrix, and a few payment refund scenarios.

**Git.** Each task ends with commit steps. Run them only after the user has reviewed that task's working tree. Stage explicit paths, never `git add -A` or `git add .`; never stage `docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-tasks.md`. Commit messages carry no attribution lines.

---

## File map

| File | Change |
|---|---|
| `crates/pba_service/src/db/migrations/20261211000001_multiple_partial_reversals.sql` | **new**: drops `uq_transactions_reverses_transfer` |
| `crates/pba_service/src/repository/transaction_repo.rs` | `get_by_id_for_update`, `sum_reversals_of_in_tx`; `find_refunds_of` renamed `find_reversals_of`; `find_reversal_of` removed (Task 3) |
| `crates/pba_service/src/service/transfer_service.rs` | `reverse_transfer` under a row lock with the replay re-checked under it; `reversal_destination`; the amount left; `ReversalResult::remaining_reversible` |
| `crates/pba_service/src/service/reversal.rs` | **new**: `remaining_after`, `remaining_reversible` |
| `crates/pba_service/src/service.rs` | registers `reversal` |
| `crates/pba_service/src/error.rs` | `TransferAlreadyReversed` → `TransferFullyReversed`; `ReversalAmountInvalid { requested, remaining }` |
| `crates/pba_service/src/api/dto.rs` | `ReversalResponse::remaining_reversible` |
| `crates/pba_service/src/admin/handlers.rs` | calls `find_reversals_of` (rename only) |
| `crates/pba_service/src/admin/transfer_handlers.rs` | reversal list, amount left, Reverse while some is left; the reverse form's amount left |
| `crates/pba_service/templates/admin/transfer_detail.html`, `transfer_reverse.html` | reversal table with Post/Void; amount left |
| `model/transfer.smithy` | `remaining_reversible`; `TransferFullyReversedError`; operation and error docs |
| `crates/pba_client/`, `crates/pba_service/src/api/openapi.json` | regenerated |
| `crates/pba_service/tests/e2e.rs` | three `PbaWorld` fields |
| `crates/pba_service/tests/steps/reversal_steps.rs` | **new**: concurrent reversals; amount left |
| `crates/pba_service/tests/steps/mod.rs`, `tests/steps/transfer_steps.rs` | module list; record `remaining_reversible` |
| `crates/pba_service/tests/features/transfer_reversal.feature`, `transfer_reversal_two_phase.feature` | concurrent, partial, fully reversed, voided and replay scenarios |
| `crates/pba_service/tests/ui_steps/reversal_steps.rs` | **new**: listed reversals, amount left, Post from the list |
| `crates/pba_service/tests/ui_steps/mod.rs`, `tests/ui_steps/transfer_steps.rs` | module list; `I submit the reverse form` takes the newest reversal |
| `crates/pba_service/tests/ui_features/transfer_reversal_admin.feature` | two scenarios |
| `README.md`, `WHAT.md` | reverse row; reversal constraints |

---

### Task 0: Branch and docs commit

**Files:** none changed.

- [ ] **Step 1: Check that PR 2 is complete**

Run: `git log --oneline -12 pba-stack/2-account-status`
Expected: the PR 2 commits through `feat(admin): available balance, settling controls and close confirmation`, which is at or near the tip. If parts D or E are still missing, stop: this plan starts from the finished PR 2.

Run: `git status --short`
Expected: only `?? docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-tasks.md` and this plan.

- [ ] **Step 2: Recheck the PR 2 dependencies**

```bash
git diff --stat 590c0e1 pba-stack/2-account-status -- \
    crates/pba_service/src/service/transfer_service.rs \
    crates/pba_service/src/repository/transaction_repo.rs \
    crates/pba_service/src/admin/transfer_handlers.rs \
    crates/pba_service/templates/admin/transfer_detail.html \
    crates/pba_service/templates/admin/transfer_reverse.html \
    crates/pba_service/src/api/dto.rs \
    model/transfer.smithy \
    crates/pba_service/tests/e2e.rs \
    crates/pba_service/tests/steps/transfer_steps.rs \
    crates/pba_service/tests/ui_steps/transfer_steps.rs \
    crates/pba_service/tests/features/transfer_reversal.feature \
    crates/pba_service/tests/features/transfer_reversal_two_phase.feature \
    crates/pba_service/tests/ui_features/transfer_reversal_admin.feature
grep -n 'TransferAlreadyReversed\|ReversalAmountInvalid' crates/pba_service/src/error.rs
grep -n 'find_refunds_of' crates/pba_service/src/admin/handlers.rs
cat crates/pba_service/src/service.rs crates/pba_service/tests/ui_steps/mod.rs
```

Expected: the `git diff --stat` prints nothing, so the line numbers cited for those files hold. If it prints a file, locate the cited lines in it by their text. The greps show where the reversal errors and the one `find_refunds_of` call are now. Walk the table under "PR 2 code this plan relies on" and note anything that differs.

- [ ] **Step 3: Create the branch**

```bash
git checkout -b pba-stack/3-partial-reversals pba-stack/2-account-status
```

- [ ] **Step 4: Commit the plan**

```bash
git add docs/superpowers/plans/2026-12-14-pr3-partial-reversals.md
git commit -m "docs: plan for PR 3"
```

---

### Task 1: Several reversals per transfer in the database, guarded by a row lock

Drops the unique index and puts a row lock on the original in its place. The service still allows one pending or posted reversal per transfer; Task 2 relaxes that to partial amounts. The lock lands here, not in Task 2, so that no commit leaves reversals unguarded and the new repository functions have a caller (`just lint` denies dead code).

**Files:**
- Create: `crates/pba_service/src/db/migrations/20261211000001_multiple_partial_reversals.sql`
- Modify: `crates/pba_service/src/repository/transaction_repo.rs` (after `get_by_id`, lines 272-295; `find_refunds_of`, lines 682-707; end of the `impl`, after line 772)
- Modify: `crates/pba_service/src/admin/handlers.rs` (the `find_refunds_of` call in `transaction_detail`, line 1252)
- Modify: `crates/pba_service/src/service/transfer_service.rs` (import, line 6; `reverse_transfer`, lines 422-537 and 593; new `reversal_destination` before `reversal_legs_to_result`, line 709)
- Modify: `crates/pba_service/tests/e2e.rs`, `tests/steps/mod.rs`
- Create: `crates/pba_service/tests/steps/reversal_steps.rs`
- Modify: `crates/pba_service/tests/features/transfer_reversal.feature`

- [ ] **Step 1: Add the World fields and the concurrency steps**

In `crates/pba_service/tests/e2e.rs`, after the field `concurrent_refund_correlation_ids: Option<Vec<String>>,` (line 106) add:

```rust
    /// Reversal ids returned by reversals sent concurrently
    concurrent_reversal_ids: Option<Vec<String>>,
    /// Error kinds of the concurrent reversals that failed
    concurrent_failure_kinds: Option<Vec<String>>,
```

and in `Default`, after `concurrent_refund_correlation_ids: None,` (line 226):

```rust
            concurrent_reversal_ids: None,
            concurrent_failure_kinds: None,
```

In `crates/pba_service/tests/steps/mod.rs`, add `pub mod reversal_steps;` after `pub mod purpose_steps;`.

Create `crates/pba_service/tests/steps/reversal_steps.rs`:

```rust
//! Reversal steps: reversals of one transfer sent concurrently, and the
//! amount a reversal leaves to reverse.

use cucumber::{then, when};

use crate::PbaWorld;

/// Sends `count` reversals of `amount` of the last transfer at once, each
/// with `key` when given, and records the reversal ids returned and the
/// kinds of the errors.
async fn reverse_concurrently(world: &mut PbaWorld, count: usize, amount: i64, key: Option<String>) {
    let normal_id = world
        .last_normal_account_id
        .clone()
        .expect("No normal account ID");
    let transfer_id = world.last_transfer_id.clone().expect("No transfer ID");
    let requests = (0..count).map(|_| {
        let client = world.client.clone();
        let normal_id = normal_id.clone();
        let transfer_id = transfer_id.clone();
        let key = key.clone();
        async move {
            client
                .reverse_normal_account_transfer()
                .account_id(&normal_id)
                .transfer_id(&transfer_id)
                .amount(amount)
                .set_idempotency_key(key)
                .send()
                .await
        }
    });
    let results = futures::future::join_all(requests).await;
    let ids: Vec<String> = results
        .iter()
        .filter_map(|r| r.as_ref().ok().map(|out| out.reversal_id().to_string()))
        .collect();
    let failures: Vec<String> = results
        .iter()
        .filter_map(|r| r.as_ref().err().map(|e| crate::error_kind(e)))
        .collect();
    world.concurrent_successes = Some(ids.len());
    world.concurrent_failures = Some(failures.len());
    world.concurrent_reversal_ids = Some(ids);
    world.concurrent_failure_kinds = Some(failures);
}

#[when(regex = r"^(\d+) concurrent reversals of (\d+) paisa are attempted on the last transfer$")]
async fn concurrent_reversals(world: &mut PbaWorld, count: usize, amount: i64) {
    reverse_concurrently(world, count, amount, None).await;
}

#[when(
    regex = r#"^(\d+) concurrent reversals of (\d+) paisa with idempotency key "([^"]*)" are attempted on the last transfer$"#
)]
async fn concurrent_reversals_same_key(world: &mut PbaWorld, count: usize, amount: i64, key: String) {
    reverse_concurrently(world, count, amount, Some(key)).await;
}

#[then(regex = r"^(\d+) of the concurrent reversals succeeds?$")]
async fn concurrent_reversals_succeed(world: &mut PbaWorld, expected: usize) {
    assert_eq!(
        world.concurrent_successes,
        Some(expected),
        "failures: {:?}",
        world.concurrent_failure_kinds
    );
}

#[then(regex = r#"^the other concurrent reversals fail with "([^"]*)"$"#)]
async fn other_concurrent_reversals_fail_with(world: &mut PbaWorld, expected: String) {
    let kinds = world
        .concurrent_failure_kinds
        .as_ref()
        .expect("No concurrent reversals recorded");
    assert!(!kinds.is_empty(), "expected some reversals to fail");
    assert!(
        kinds.iter().all(|k| k == &expected),
        "expected every failure to be {expected}, got {kinds:?}"
    );
}

#[then("all concurrent reversals return one reversal")]
async fn concurrent_reversals_return_one(world: &mut PbaWorld) {
    let ids = world
        .concurrent_reversal_ids
        .as_ref()
        .expect("No concurrent reversals recorded");
    assert_eq!(
        world.concurrent_failures,
        Some(0),
        "failures: {:?}",
        world.concurrent_failure_kinds
    );
    assert!(
        ids.iter().all(|id| id == &ids[0]),
        "expected one reversal id, got {ids:?}"
    );
}
```

- [ ] **Step 2: Write the failing scenarios**

Append to `crates/pba_service/tests/features/transfer_reversal.feature`:

```gherkin

  @api
  Scenario: Concurrent reversals of a transfer reverse it once
    Given a normal account exists for holder "rev-nia-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-nia-01" with origin IFSC "HDFC0036001" and account number "9036001001"
    When I transfer 2000 paisa from the normal account to the PB account
    And 5 concurrent reversals of 2000 paisa are attempted on the last transfer
    Then 1 of the concurrent reversals succeeds
    And the other concurrent reversals fail with "TransferAlreadyReversed"
    And the normal account balance is 5000
    And the PB account others-pool balance is 0

  @api
  Scenario: Concurrent reversals with the same idempotency key make one reversal
    Given a normal account exists for holder "rev-oto-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-oto-01" with origin IFSC "HDFC0036002" and account number "9036002001"
    When I transfer 3000 paisa from the normal account to the PB account
    And 5 concurrent reversals of 1000 paisa with idempotency key "rev-oto-key-1" are attempted on the last transfer
    Then all concurrent reversals return one reversal
    And the normal account balance is 3000
    And the PB account others-pool balance is 2000
```

- [ ] **Step 3: Run them to see them fail**

Run the e2e sequence (see Commands) with `--name "Concurrent reversals"`.
Expected: both FAIL.
- The first: some of the four losers get `InternalServer` instead of `TransferAlreadyReversed`. They passed `find_reversal_of` before the winner committed, and the unique index refused their insert with a 500.
- The second: the losers get `IdempotencyKeyConflict`. The unique index on the key refuses their insert, since the key is checked only before any lock. (PR 1 later made such a request look its key up again and replay, so this one now passes before the change.)

The first depends on timing: a loser that starts after the winner commits gets `TransferAlreadyReversed` today too. If it passes, run it again; it fails on most runs.

- [ ] **Step 4: Add the migration**

Run: `pbx 'just migrate-new multiple_partial_reversals'`
It creates `crates/pba_service/src/db/migrations/<timestamp>_multiple_partial_reversals.sql`. Rename it to `20261211000001_multiple_partial_reversals.sql`. The repo numbers migrations by date plus a six-digit sequence, and the stack plan reserves `20261211000001` for this one (PRs 5 and 6 take `…02` to `…04`). If `sqlx` isn't installed in the container, create the file by hand under that name.

Its content:

```sql
-- A transfer can be reversed in parts, more than once. The service locks the
-- original transfer's row and checks the amount left to reverse under the
-- lock, so the at-most-one index goes. The plain index
-- idx_transactions_reverses_transaction_id stays for lookups by original.
--
-- See docs/superpowers/specs/2026-12-10-refunds-payouts-account-status-design.md (C4).

DROP INDEX uq_transactions_reverses_transfer;
```

Add `crates/pba_service/build.rs`, so cargo rebuilds the binary whenever a migration is added or changed (the build script `sqlx migrate build-script` generates):

```rust
// Embed new migrations: `sqlx::migrate!` in main.rs reads the directory at
// compile time, and cargo doesn't watch it without this.
fn main() {
    println!("cargo:rerun-if-changed=src/db/migrations");
}
```

Stage it with the migration in this task's commit.

- [ ] **Step 5: Add the repository functions**

In `crates/pba_service/src/repository/transaction_repo.rs`, after `get_by_id` (ends line 295), add:

```rust
    /// `get_by_id` under `SELECT … FOR UPDATE` in `tx`: other transactions
    /// that lock the same row wait until `tx` ends. A reversal locks the
    /// original transfer's row this way, so what is left to reverse is checked
    /// by one request at a time.
    pub async fn get_by_id_for_update(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        id: Uuid,
        account_id: Uuid,
    ) -> Result<TransactionRecord, AppError> {
        let row = sqlx::query_as::<_, TransactionRow>(
            r#"
            SELECT id, account_id, account_kind, type, status, amount, pool, direction,
                   source_ifsc, source_account, gateway_ref, timeout_seconds,
                   merchant_id, merchant_mcc, description, funding_type,
                   tb_transfer_id::text as tb_transfer_id, idempotency_key, correlation_id,
                   reverses_transaction_id, created_at, updated_at
            FROM transactions
            WHERE id = $1 AND account_id = $2
            FOR UPDATE
            "#,
        )
        .bind(id)
        .bind(account_id)
        .fetch_optional(tx.as_mut())
        .await?
        .ok_or_else(|| AppError::TransactionNotFound(id.to_string()))?;

        Ok(row.into_domain())
    }
```

Replace `find_refunds_of` (lines 682-707, its doc comment included) with the same function under a new name and doc. It was already type-agnostic; the name now says so:

```rust
    /// Every row that reverses `original_row_id`, oldest first, whatever its
    /// type and status: the legs of a payment refund, the normal-side row of a
    /// transfer reversal.
    pub async fn find_reversals_of(
        &self,
        original_row_id: Uuid,
    ) -> Result<Vec<TransactionRecord>, AppError> {
        let rows = sqlx::query_as::<_, TransactionRow>(
            r#"
            SELECT id, account_id, account_kind, type, status, amount, pool, direction,
                   source_ifsc, source_account, gateway_ref, timeout_seconds,
                   merchant_id, merchant_mcc, description, funding_type,
                   tb_transfer_id::text as tb_transfer_id, idempotency_key, correlation_id,
                   reverses_transaction_id, created_at, updated_at
            FROM transactions
            WHERE reverses_transaction_id = $1
            ORDER BY created_at ASC, id ASC
            "#,
        )
        .bind(original_row_id)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows.into_iter().map(|r| r.into_domain()).collect())
    }
```

At the end of the `impl TransactionRepo` block, after `sum_refunds_of_in_tx` (ends line 772), add:

```rust
    /// Sum of the rows that reverse `original_row_id` and are not voided, of
    /// any type: pending and posted reversals count, a voided one frees its
    /// amount. Runs in `tx`, after the caller locked the original, so it sees
    /// every reversal committed before the lock was granted.
    pub async fn sum_reversals_of_in_tx(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        original_row_id: Uuid,
    ) -> Result<u64, AppError> {
        let total: i64 = sqlx::query_scalar(
            r#"SELECT COALESCE(SUM(amount), 0)::bigint
               FROM transactions
               WHERE reverses_transaction_id = $1
                 AND status <> 'voided'"#,
        )
        .bind(original_row_id)
        .fetch_one(tx.as_mut())
        .await?;

        Ok(total as u64)
    }
```

In `crates/pba_service/src/admin/handlers.rs`, `transaction_detail`, replace `state.transaction_repo.find_refunds_of(o.id)` with `state.transaction_repo.find_reversals_of(o.id)` (line 1252; `grep -n find_refunds_of` finds it).

- [ ] **Step 6: Reverse under the lock**

In `crates/pba_service/src/service/transfer_service.rs`:

1. Replace `use crate::domain::account::AccountUse;` (line 6) with `use crate::domain::account::{AccountUse, PurposeBoundAccount};`.
2. In `reverse_transfer`, replace everything from the line `// Step 1: Idempotency replay.` (line 422) through `let mut tx = self.transaction_repo.pool().begin().await?;` (line 537) with:

```rust
        // Step 1: a key that is already committed replays without taking the
        // original's row lock.
        if let Some(key) = idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key(AccountKind::Normal, source_normal_id, key)
                .await?
            {
                return self
                    .replay_reversal(existing, source_normal_id, original_transfer_id, amount, key)
                    .await;
            }
        }

        // Step 2: load both accounts before taking the lock, so no query needs
        // a second pool connection while the lock is held. A transfer's legs
        // never change once written. Errors wait for step 7, so the checks on
        // the original still come first.
        let source = self.normal_account_repo.get_account(source_normal_id).await;
        let destination = self
            .reversal_destination(original_transfer_id, source_normal_id)
            .await;

        // Step 3: open a PG transaction and lock the original's normal-side
        // row. The lock is held until commit (after the TB transfer below), so
        // a concurrent reversal of the same transfer waits here instead of
        // racing the check on what is already reversed. Every query below runs
        // on this transaction's connection.
        let mut tx = self.transaction_repo.pool().begin().await?;
        let original = self
            .transaction_repo
            .get_by_id_for_update(&mut tx, original_transfer_id, source_normal_id)
            .await?;

        // Step 4: check the key again under the lock. A concurrent request with
        // the same key waits on the lock above until the first one commits,
        // then finds its key here. Roll back first, so the replay's reads don't
        // run while this connection holds the lock. A same-key request for a
        // different transfer locks another row; if it races this one, the
        // unique index on the key turns the later insert into
        // `IdempotencyKeyConflict`.
        if let Some(key) = idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key_in_tx(&mut tx, AccountKind::Normal, source_normal_id, key)
                .await?
            {
                tx.rollback().await?;
                return self
                    .replay_reversal(existing, source_normal_id, original_transfer_id, amount, key)
                    .await;
            }
        }

        // Step 5: the original must be the normal-side leg of a posted transfer.
        if original.account_kind != AccountKind::Normal
            || original.transaction_type != TransactionType::Transfer
            || original.direction != TransactionDirection::Outbound
        {
            return Err(AppError::TransferNotReversible(
                original_transfer_id.to_string(),
                "wrong_type".to_string(),
            ));
        }
        if original.status != TransactionStatus::Posted {
            return Err(AppError::TransferNotReversible(
                original_transfer_id.to_string(),
                "not_posted".to_string(),
            ));
        }
        if original.reverses_transaction_id.is_some() {
            return Err(AppError::TransferNotReversible(
                original_transfer_id.to_string(),
                "is_itself_a_reversal".to_string(),
            ));
        }

        // Step 6: at most one pending or posted reversal, counted under the lock.
        let already_reversed = self
            .transaction_repo
            .sum_reversals_of_in_tx(&mut tx, original.id)
            .await?;
        if already_reversed > 0 {
            return Err(AppError::TransferAlreadyReversed(
                original_transfer_id.to_string(),
            ));
        }
        if amount == 0 || amount > original.amount {
            return Err(AppError::ReversalAmountInvalid {
                requested: amount,
                original: original.amount,
            });
        }

        // Step 7: the normal account must allow refunds in, the PB account
        // money out (both loaded in step 2).
        let source = source?;
        let destination = destination?;
        let destination_pb_id = destination.id;
        source
            .status
            .check(source_normal_id, AccountUse::RefundIn)
            .map_err(AppError::NormalAccountNotActive)?;
        destination
            .status
            .check(destination_pb_id, AccountUse::MoneyOut)
            .map_err(AppError::PbAccountNotActive)?;

        // Step 8: insert the two reversal rows under a fresh correlation_id, in
        // the locked transaction.
        let legs = TransferLegs::new();
        let pb_side_id = legs.source_txn_id;
        let normal_side_id = legs.destination_txn_id;
        let correlation_id = legs.correlation_id;

        let row_status = if pending {
            TransactionStatus::Pending
        } else {
            TransactionStatus::Posted
        };
        let timeout = if pending {
            Some(timeout_seconds.unwrap_or(self.default_timeout_seconds))
        } else {
            None
        };
```

   The code after it (`// PB-side debit row.`, the inserts, the TigerBeetle call, commit, `ExceedsBalance`) stays as it is. It already runs inside `tx` and uses `destination_pb_id`, `destination.tb_others_account_id` and `source.tb_account_id`.
3. Rename the comment `// Step 8: Execute the TB transfer (code 410).` (line 593) to `// Step 9: Execute the TB transfer (code 410).`
4. Add this method to `impl TransferService`, before `reversal_legs_to_result`:

```rust
    /// The PB account a reversal of `original_transfer_id` debits: the account
    /// the transfer credited. Read without a lock: a transfer's legs never
    /// change once written.
    async fn reversal_destination(
        &self,
        original_transfer_id: Uuid,
        source_normal_id: Uuid,
    ) -> Result<PurposeBoundAccount, AppError> {
        let original = self
            .transaction_repo
            .get_by_id(original_transfer_id, source_normal_id)
            .await?;
        let correlation_id = original.correlation_id.ok_or_else(|| {
            AppError::DatabaseError("original transfer row missing correlation_id".to_string())
        })?;
        let legs = self
            .transaction_repo
            .find_by_correlation_id(correlation_id)
            .await?;
        let pb_leg = legs
            .iter()
            .find(|l| l.account_kind == AccountKind::Pb)
            .ok_or_else(|| {
                AppError::DatabaseError("original transfer missing pb leg".to_string())
            })?;
        self.pb_account_repo.get_account(pb_leg.account_id).await
    }
```

- [ ] **Step 7: Format, lint and unit tests (stack down)**

Run: `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean; all unit tests pass. `find_reversal_of` is still used by the admin transfer page, so it isn't dead code yet.

- [ ] **Step 8: Run the reversal scenarios**

Run the e2e sequence with `--name "<reversal regex>"`.
Expected: all pass, the two new scenarios included. The existing ones still pass:
- "Already-reversed transfer cannot be reversed again" and "Pending reversal blocks a second reversal attempt": the sum under the lock refuses them, as the index did;
- the idempotency scenarios: the replay before the lock is unchanged;
- "Wrong source account in URL returns not-found": the lock finds no row on that account.

- [ ] **Step 9: Commit**

```bash
git add crates/pba_service/src/db/migrations/20261211000001_multiple_partial_reversals.sql \
        crates/pba_service/src/repository/transaction_repo.rs \
        crates/pba_service/src/admin/handlers.rs \
        crates/pba_service/src/service/transfer_service.rs \
        crates/pba_service/tests/e2e.rs \
        crates/pba_service/tests/steps/mod.rs \
        crates/pba_service/tests/steps/reversal_steps.rs \
        crates/pba_service/tests/features/transfer_reversal.feature
git commit -m "feat(db): allow several reversals of one transfer"
```

---

### Task 2: Partial reversals and the amount left (D2)

Three commits: the feature (rules, service, errors, model, scenarios that use existing steps); the regenerated SDK; then the steps that read `remaining_reversible` through the SDK. Those steps can't compile before the SDK is regenerated, so they get their own commit.

**Files:**
- Create: `crates/pba_service/src/service/reversal.rs`
- Modify: `crates/pba_service/src/service.rs`
- Modify: `crates/pba_service/src/error.rs` (the `TransferAlreadyReversed` and `ReversalAmountInvalid` lines in the enum, `Display`, `smithy_error_type()`, `IntoResponse`, `reversal_error_tests` and `one_of_each()`)
- Modify: `crates/pba_service/src/service/transfer_service.rs` (`ReversalResult`, lines 42-54; Step 6 and the success path of `reverse_transfer`; `replay_reversal`, lines 700-706; `reversal_legs_to_result`, lines 709-737)
- Modify: `crates/pba_service/src/api/dto.rs:416-443`
- Modify: `model/transfer.smithy:69-148, 185-203`
- Regenerate: `crates/pba_client/`, `crates/pba_service/src/api/openapi.json`
- Modify: `README.md:39`, `WHAT.md:52-59`
- Modify: `crates/pba_service/tests/features/transfer_reversal.feature`, `transfer_reversal_two_phase.feature`; `tests/e2e.rs`; `tests/steps/transfer_steps.rs`; `tests/steps/reversal_steps.rs`

- [ ] **Step 1: Write the failing scenarios**

In `crates/pba_service/tests/features/transfer_reversal.feature`:

1. Delete the scenario `Already-reversed transfer cannot be reversed again` (lines 34-42) and the blank line after it.
2. In `Concurrent reversals of a transfer reverse it once` (Task 1), change `And the other concurrent reversals fail with "TransferAlreadyReversed"` to `And the other concurrent reversals fail with "TransferFullyReversed"`.
3. Append:

```gherkin

  @api
  Scenario: Two partial reversals succeed; a third over what is left is refused
    Given a normal account exists for holder "rev-pia-01"
    And the normal account has balance 10000
    And a "health" account exists for holder "rev-pia-01" with origin IFSC "HDFC0036003" and account number "9036003001"
    When I transfer 5000 paisa from the normal account to the PB account
    And I reverse 2000 paisa from the transfer
    Then the reversal is successful
    When I reverse 1000 paisa from the transfer
    Then the reversal is successful
    When I attempt to reverse 2500 paisa from the transfer
    Then the reversal fails with "ReversalAmountInvalid"
    And the error message contains "2000 is left to reverse"
    And the normal account balance is 8000
    And the PB account others-pool balance is 2000

  @api
  Scenario: Once the whole amount is reversed, any further reversal is refused
    Given a normal account exists for holder "rev-quin-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-quin-01" with origin IFSC "HDFC0036004" and account number "9036004001"
    When I transfer 2000 paisa from the normal account to the PB account
    And I reverse 500 paisa from the transfer
    Then the reversal is successful
    When I reverse 1500 paisa from the transfer
    Then the reversal is successful
    When I attempt to reverse 1 paisa from the transfer
    Then the reversal fails with "TransferFullyReversed"
    And the normal account balance is 5000
    And the PB account others-pool balance is 0

  @api
  Scenario: A voided reversal frees its amount
    Given a normal account exists for holder "rev-ray-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ray-01" with origin IFSC "HDFC0036005" and account number "9036005001"
    When I transfer 2000 paisa from the normal account to the PB account
    And I initiate a pending reversal of 1500 paisa on the last transfer
    And I attempt to reverse 1000 paisa from the transfer
    Then the reversal fails with "ReversalAmountInvalid"
    And the error message contains "500 is left to reverse"
    When I void the pending reversal
    And I reverse 2000 paisa from the transfer
    Then the reversal is successful
    And the normal account balance is 5000
    And the PB account others-pool balance is 0

  @api
  Scenario: Concurrent partial reversals that together exceed the transfer: one is refused
    Given a normal account exists for holder "rev-sam-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-sam-01" with origin IFSC "HDFC0036006" and account number "9036006001"
    When I transfer 3000 paisa from the normal account to the PB account
    And 2 concurrent reversals of 2000 paisa are attempted on the last transfer
    Then 1 of the concurrent reversals succeeds
    And the other concurrent reversals fail with "ReversalAmountInvalid"
    And the normal account balance is 4000
    And the PB account others-pool balance is 1000
```

In `crates/pba_service/tests/features/transfer_reversal_two_phase.feature`, replace the scenario `Pending reversal blocks a second reversal attempt on the same transfer` (lines 33-41) with:

```gherkin
  @api
  Scenario: Pending reversals count toward what is reversed
    Given a normal account exists for holder "tr2p-s03-carol"
    And the normal account has balance 50000
    And a "health" account exists for holder "tr2p-s03-carol" with origin IFSC "HDFC0091003" and account number "9091003001"
    When I transfer 50000 paisa from the normal account to the PB account
    And I initiate a pending reversal of 30000 paisa on the last transfer
    And I attempt a reversal of 25000 paisa on the last transfer
    Then the reversal fails with "ReversalAmountInvalid"
    And the error message contains "20000 is left to reverse"
    When I initiate a reversal of 20000 paisa on the last transfer
    Then the reversal is successful
    When I attempt a reversal of 1 paisa on the last transfer
    Then the reversal fails with "TransferFullyReversed"
```

Run the e2e sequence with `--name "<reversal regex>"`.
Expected: the six new or changed scenarios FAIL. The second reversal of each transfer gets `TransferAlreadyReversed`, and the concurrent losers get `TransferAlreadyReversed` instead of `TransferFullyReversed` or `ReversalAmountInvalid`. The rest pass.

- [ ] **Step 2: Write the failing unit tests**

Create `crates/pba_service/src/service/reversal.rs` with the tests only:

```rust
//! The amount left to reverse of a normal → PB transfer. A transfer can be
//! reversed in parts, more than once, until its whole amount is reversed.
//! Pending and posted reversals count toward the amount reversed; a voided
//! reversal frees its amount.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::account_kind::AccountKind;
    use crate::domain::transaction::{TransactionDirection, TransactionType};

    const ORIGINAL: Uuid = Uuid::from_u128(1);

    #[test]
    fn a_first_partial_reversal_leaves_the_rest() {
        assert_eq!(remaining_after(ORIGINAL, 5000, 0, 2000).unwrap(), 3000);
    }

    #[test]
    fn reversing_exactly_what_is_left_leaves_nothing() {
        assert_eq!(remaining_after(ORIGINAL, 5000, 3000, 2000).unwrap(), 0);
    }

    #[test]
    fn more_than_what_is_left_is_refused_and_names_what_is_left() {
        match remaining_after(ORIGINAL, 5000, 3000, 2001) {
            Err(AppError::ReversalAmountInvalid {
                requested,
                remaining,
            }) => assert_eq!((requested, remaining), (2001, 2000)),
            other => panic!("expected ReversalAmountInvalid, got {other:?}"),
        }
    }

    #[test]
    fn zero_is_refused() {
        assert!(matches!(
            remaining_after(ORIGINAL, 5000, 0, 0),
            Err(AppError::ReversalAmountInvalid {
                requested: 0,
                remaining: 5000
            })
        ));
    }

    #[test]
    fn a_fully_reversed_transfer_is_refused_whatever_the_amount() {
        for requested in [0, 1, 5000] {
            assert!(matches!(
                remaining_after(ORIGINAL, 5000, 5000, requested),
                Err(AppError::TransferFullyReversed(id)) if id == ORIGINAL.to_string()
            ));
        }
    }

    #[test]
    fn more_reversed_than_the_transfer_counts_as_fully_reversed() {
        assert!(matches!(
            remaining_after(ORIGINAL, 5000, 6000, 1),
            Err(AppError::TransferFullyReversed(_))
        ));
    }

    fn reversal(amount: u64, status: TransactionStatus) -> TransactionRecord {
        TransactionRecord {
            id: Uuid::now_v7(),
            account_id: Uuid::from_u128(2),
            account_kind: AccountKind::Normal,
            transaction_type: TransactionType::Transfer,
            status,
            amount,
            pool: None,
            direction: TransactionDirection::Inbound,
            source_ifsc: None,
            source_account: None,
            gateway_ref: None,
            timeout_seconds: None,
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: Some("trust".into()),
            tb_transfer_id: 0,
            idempotency_key: None,
            correlation_id: Some(Uuid::now_v7()),
            reverses_transaction_id: Some(ORIGINAL),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn pending_and_posted_reversals_count_and_voided_ones_do_not() {
        let reversals = [
            reversal(1000, TransactionStatus::Posted),
            reversal(1500, TransactionStatus::Pending),
            reversal(2000, TransactionStatus::Voided),
        ];
        assert_eq!(remaining_reversible(5000, &reversals), 2500);
    }

    #[test]
    fn a_transfer_with_no_reversals_has_its_whole_amount_left() {
        assert_eq!(remaining_reversible(5000, &[]), 5000);
    }
}
```

In `crates/pba_service/src/service.rs`, add `pub mod reversal;` after `pub mod pending_timeout;`.

In `crates/pba_service/src/error.rs`, change the tests to the new names:
1. In `reversal_error_tests`, replace the test `transfer_already_reversed_returns_409` with:

```rust
    #[tokio::test]
    async fn transfer_fully_reversed_returns_409() {
        let err = AppError::TransferFullyReversed("xyz".into());
        let resp = err.into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);
        assert_eq!(
            resp.headers().get("x-amzn-errortype").unwrap(),
            "TransferFullyReversedError"
        );
        let body = body_json(resp).await;
        assert_eq!(body["error"], "TransferFullyReversed");
        assert!(body["message"].as_str().unwrap().contains("fully reversed"));
    }
```

2. In `reversal_amount_invalid_returns_400_with_amounts_in_message`, replace `original: 1000,` with `remaining: 1000,`, and after `assert!(msg.contains("1000"));` add `assert!(msg.contains("1000 is left to reverse"));`.
3. In `one_of_each()`, replace `AppError::TransferAlreadyReversed("t".into()),` with `AppError::TransferFullyReversed("t".into()),`, and in `AppError::ReversalAmountInvalid { requested: 2, original: 1 }` replace `original: 1` with `remaining: 1`.

Run: `pbx 'cargo test -p pba-service --bin pba-service reversal'`
Expected: compile errors: no `remaining_after`, `remaining_reversible` or `Uuid` in `service::reversal`; no variant `AppError::TransferFullyReversed`; no field `remaining` on `ReversalAmountInvalid`.

- [ ] **Step 3: Write the rules and rename the error**

In `crates/pba_service/src/service/reversal.rs`, between the module doc and `#[cfg(test)]`, add:

```rust
use uuid::Uuid;

use crate::domain::transaction::{TransactionRecord, TransactionStatus};
use crate::error::AppError;

/// What is left to reverse after reversing `requested` of a transfer of
/// `original_amount`, of which `already_reversed` is reversed (pending and
/// posted reversals). Refuses a transfer with nothing left
/// (`TransferFullyReversed`), whatever the amount, and an amount that is zero
/// or more than what is left (`ReversalAmountInvalid`).
pub fn remaining_after(
    original_id: Uuid,
    original_amount: u64,
    already_reversed: u64,
    requested: u64,
) -> Result<u64, AppError> {
    let remaining = original_amount.saturating_sub(already_reversed);
    if remaining == 0 {
        return Err(AppError::TransferFullyReversed(original_id.to_string()));
    }
    if requested == 0 || requested > remaining {
        return Err(AppError::ReversalAmountInvalid {
            requested,
            remaining,
        });
    }
    Ok(remaining - requested)
}

/// What is left to reverse of a transfer of `original_amount`, given its
/// reversals. The same rule as `TransactionRepo::sum_reversals_of_in_tx`, for
/// rows read without the original's row lock: replays and the admin pages.
pub fn remaining_reversible(original_amount: u64, reversals: &[TransactionRecord]) -> u64 {
    let reversed: u64 = reversals
        .iter()
        .filter(|r| r.status != TransactionStatus::Voided)
        .map(|r| r.amount)
        .sum();
    original_amount.saturating_sub(reversed)
}
```

In `crates/pba_service/src/error.rs`:

1. In `enum AppError`, replace:

```rust
    /// A reversal already exists for this original transfer.
    TransferAlreadyReversed(String),
    /// Requested reversal amount is zero or exceeds the original transfer amount.
    ReversalAmountInvalid {
        requested: u64,
        original: u64,
    },
```

with:

```rust
    /// The whole amount of the transfer is reversed: its pending and posted
    /// reversals add up to it.
    TransferFullyReversed(String),
    /// Requested reversal amount is zero or more than what is left to reverse.
    ReversalAmountInvalid {
        requested: u64,
        remaining: u64,
    },
```

2. In `Display`, replace the `Self::TransferAlreadyReversed(id) => { … }` arm and the `Self::ReversalAmountInvalid { requested, original } => write!(…)` arm with:

```rust
            Self::TransferFullyReversed(id) => {
                write!(f, "Transfer {id} has been fully reversed")
            }
            Self::ReversalAmountInvalid {
                requested,
                remaining,
            } => write!(
                f,
                "Reversal amount {requested} is invalid: {remaining} is left to reverse"
            ),
```

3. In `smithy_error_type()`, replace `Self::TransferAlreadyReversed(_) => "TransferAlreadyReversedError",` with `Self::TransferFullyReversed(_) => "TransferFullyReversedError",`.
4. In `IntoResponse`, replace the arm `AppError::TransferAlreadyReversed(_) => { (StatusCode::CONFLICT, "TransferAlreadyReversed") }` with:

```rust
            AppError::TransferFullyReversed(_) => (StatusCode::CONFLICT, "TransferFullyReversed"),
```

- [ ] **Step 4: Use the rules in the service and the response**

In `crates/pba_service/src/service/transfer_service.rs`:

1. After `use crate::service::idempotency::{…};` add `use crate::service::reversal;`.
2. In `ReversalResult`, after `pub original_amount: u64,` add:

```rust
    /// What is left to reverse after this reversal; for a replay, what is
    /// left now.
    pub remaining_reversible: u64,
```

3. In `reverse_transfer`, replace Step 6 (from `// Step 6: at most one pending or posted reversal, counted under the lock.` through the closing `}` of the `if amount == 0 || amount > original.amount` block) with:

```rust
        // Step 6: what is left to reverse, summed under the lock. Pending and
        // posted reversals count; a voided one frees its amount.
        let already_reversed = self
            .transaction_repo
            .sum_reversals_of_in_tx(&mut tx, original.id)
            .await?;
        let remaining =
            reversal::remaining_after(original.id, original.amount, already_reversed, amount)?;
```

4. In the success arm of the TigerBeetle match, replace:

```rust
                let mut result = self.reversal_legs_to_result(&updated_legs, source_normal_id);
                result.original_amount = original.amount;
                Ok(result)
```

with:

```rust
                Ok(self.reversal_legs_to_result(
                    &updated_legs,
                    source_normal_id,
                    original.amount,
                    remaining,
                ))
```

5. In `replay_reversal`, replace its last lines (from `let mut result = self.reversal_legs_to_result(&legs, source_normal_id);` through `Ok(result)`) with:

```rust
        let original = self
            .transaction_repo
            .get_transaction(original_transfer_id)
            .await?;
        let reversals = self.transaction_repo.find_reversals_of(original.id).await?;
        Ok(self.reversal_legs_to_result(
            &legs,
            source_normal_id,
            original.amount,
            reversal::remaining_reversible(original.amount, &reversals),
        ))
```

6. Replace `reversal_legs_to_result` (lines 709-737) with:

```rust
    fn reversal_legs_to_result(
        &self,
        legs: &[TransactionRecord],
        source_normal_id: Uuid,
        original_amount: u64,
        remaining_reversible: u64,
    ) -> ReversalResult {
        let normal_leg = legs
            .iter()
            .find(|l| l.account_kind == AccountKind::Normal)
            .expect("reversal correlation has a normal leg");
        let pb_leg = legs
            .iter()
            .find(|l| l.account_kind == AccountKind::Pb)
            .expect("reversal correlation has a pb leg");
        ReversalResult {
            reversal_id: normal_leg.id,
            original_transfer_id: normal_leg
                .reverses_transaction_id
                .expect("normal-side reversal row carries reverses_transaction_id"),
            source_account_id: source_normal_id,
            destination_account_id: pb_leg.account_id,
            amount: normal_leg.amount,
            original_amount,
            remaining_reversible,
            status: normal_leg.status,
            correlation_id: normal_leg
                .correlation_id
                .expect("reversal leg has correlation_id"),
            created_at: normal_leg.created_at,
        }
    }
```

In `crates/pba_service/src/api/dto.rs`, in `ReversalResponse` add `pub remaining_reversible: u64,` after `pub original_amount: u64,`, and in its `From` impl add `remaining_reversible: r.remaining_reversible,` after `original_amount: r.original_amount,`.

Run: `pbx 'cargo test -p pba-service --bin pba-service'`
Expected: everything passes except `every_error_maps_to_a_model_shape_with_the_same_status`: `TransferFullyReversed("t") maps to TransferFullyReversedError, which model/*.smithy does not define …`.

- [ ] **Step 5: Update the model**

In `model/transfer.smithy`:

1. Replace the doc comment of `ReverseNormalAccountTransfer` (lines 69-80) with:

```smithy
/// Reverse a posted normal→PB transfer, in whole or in part.
///
/// Records a new compensating transaction pair (PB others-pool debit + normal
/// account credit) plus a new TB transfer in the opposite direction. The
/// original transfer rows are not mutated; the reversal links back via
/// `reverses_transaction_id` on the normal-side reversal row.
///
/// Only `posted` transfers can be reversed. Pending transfers should be
/// cancelled via VoidNormalAccountTransfer. A transfer can be reversed in
/// parts, more than once, until its whole amount is reversed: pending and
/// posted reversals count toward it, a voided one frees its amount. The
/// normal account must allow refunds in and the PB account money out (active
/// or settling). The PB others-pool must have sufficient balance; if not,
/// returns InsufficientFunds with the available amount.
```

2. In its `errors` list, replace `TransferAlreadyReversedError` with `TransferFullyReversedError`.
3. In `ReversalResponseMixin`, after `original_amount: Money`, add:

```smithy

    /// What is left to reverse of the original transfer after this reversal.
    /// A replay with the same idempotency key reports what is left now.
    @required
    remaining_reversible: Money
```

4. Replace the `TransferAlreadyReversedError` shape and the doc comment of `ReversalAmountInvalidError` (lines 185-195) with:

```smithy
/// The whole amount of the transfer has been reversed: its pending and posted
/// reversals add up to it. Voiding a pending reversal frees its amount.
@error("client")
@httpError(409)
structure TransferFullyReversedError {
    @required
    error: String
    @required
    message: String
}

/// The reversal amount is zero or more than what is left to reverse. The
/// message names what is left.
```

   The `@error("client")`, `@httpError(400)` and `structure ReversalAmountInvalidError { … }` lines below it stay.

Run (host, repo root): `just smithy-validate`
Expected: no errors.

Run: `pbx 'cargo test -p pba-service --bin pba-service error::'`
Expected: all pass.

- [ ] **Step 6: Update the README and WHAT.md**

In `README.md`, replace the row:

```markdown
| `POST` | `/normal-accounts/{id}/transfers/{id}/reverse` | Reverse a posted transfer (admin) |
```

with:

```markdown
| `POST` | `/normal-accounts/{id}/transfers/{id}/reverse` | Reverse a posted transfer in whole or in part; multiple partials allowed (admin) |
```

In `WHAT.md`, in the reversal "Constraints:" list (lines 52-59), replace the three bullets that start `At most one reversal per original transfer.`, `Both the source normal account and destination PB account must be Active.` and `The reversal amount must be greater than zero and at most the original` with:

```markdown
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
```

- [ ] **Step 7: Run everything and commit the feature**

Run (stack down): `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean, all pass.

Run the e2e sequence with `--name "<reversal regex>"`.
Expected: all pass, the six scenarios from Step 1 included.

```bash
git add crates/pba_service/src/service/reversal.rs \
        crates/pba_service/src/service.rs \
        crates/pba_service/src/error.rs \
        crates/pba_service/src/service/transfer_service.rs \
        crates/pba_service/src/api/dto.rs \
        crates/pba_service/tests/features/transfer_reversal.feature \
        crates/pba_service/tests/features/transfer_reversal_two_phase.feature \
        model/transfer.smithy \
        README.md WHAT.md
git commit -m "feat(service): partial reversals with lock and remaining amount"
```

- [ ] **Step 8: Regenerate the SDK and commit it**

Run (host): `just smithy-build`, then delete the orphan file if it appears (see Commands).
Run: `git status --short crates/pba_client crates/pba_service/src/api/openapi.json`
Expected: the reverse operation's output gains `remaining_reversible`; `TransferAlreadyReversedError` is gone and `TransferFullyReversedError` is new; `openapi.json` changes to match.

Run: `pbx 'cargo build -p pba-service --all-targets'`
Expected: builds. No test refers to the old SDK error type.

```bash
git add crates/pba_client crates/pba_service/src/api/openapi.json
git commit -m "chore(sdk): regenerate pba_client"
```

- [ ] **Step 9: Record and assert the amount left**

In `crates/pba_service/tests/e2e.rs`, after the field `last_reversal_original_amount: Option<i64>,` (line 87) add:

```rust
    /// Last reversal's remaining_reversible (what is left to reverse)
    last_reversal_remaining: Option<i64>,
```

and in `Default`, after `last_reversal_original_amount: None,`, add `last_reversal_remaining: None,`.

In `crates/pba_service/tests/steps/transfer_steps.rs`, record the field in the four steps that start a reversal:
- in `reverse_transfer` and `reverse_transfer_with_idempotency`, after `world.last_reversal_original_amount = Some(output.original_amount());` (lines 666 and 710), add `world.last_reversal_remaining = Some(output.remaining_reversible());`;
- in `initiate_pending_reversal` and `initiate_pending_reversal_with_timeout`, after `world.last_reversal_status = Some(out.status().to_string());` (lines 873 and 1010), add `world.last_reversal_remaining = Some(out.remaining_reversible());`.

Append to `crates/pba_service/tests/steps/reversal_steps.rs`:

```rust
#[then(regex = r"^the reversal leaves (\d+) to reverse$")]
async fn reversal_leaves(world: &mut PbaWorld, expected: i64) {
    assert!(
        world.last_error.is_none(),
        "the reversal failed: {:?}",
        world.last_error
    );
    assert_eq!(
        world.last_reversal_remaining,
        Some(expected),
        "remaining_reversible mismatch"
    );
}
```

In `crates/pba_service/tests/features/transfer_reversal.feature`:

1. In `Two partial reversals succeed; a third over what is left is refused`, add `And the reversal leaves 3000 to reverse` after the first `Then the reversal is successful`, and `And the reversal leaves 2000 to reverse` after the second.
2. In `Once the whole amount is reversed, any further reversal is refused`, add `And the reversal leaves 0 to reverse` after the second `Then the reversal is successful`.
3. Append:

```gherkin

  @api
  Scenario: A replayed reversal reports what is left to reverse now
    Given a normal account exists for holder "rev-tia-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-tia-01" with origin IFSC "HDFC0036007" and account number "9036007001"
    When I transfer 3000 paisa from the normal account to the PB account
    And I reverse 1000 paisa from the transfer with idempotency key "rev-tia-key-1"
    Then the reversal leaves 2000 to reverse
    When I reverse 500 paisa from the transfer
    Then the reversal leaves 1500 to reverse
    When I reverse 1000 paisa from the transfer with idempotency key "rev-tia-key-1"
    Then the reversal is successful
    And the reversal leaves 1500 to reverse
    And the normal account balance is 3500
```

In `crates/pba_service/tests/features/transfer_reversal_two_phase.feature`, in `Pending reversals count toward what is reversed`:
- after `And I initiate a pending reversal of 30000 paisa on the last transfer`, insert `Then the reversal leaves 20000 to reverse`, and change the next line from `And I attempt a reversal of 25000 paisa on the last transfer` to `When I attempt a reversal of 25000 paisa on the last transfer`;
- after the `Then the reversal is successful` that follows the reversal of 20000, add `And the reversal leaves 0 to reverse`.

Run the e2e sequence with `--name "<reversal regex>"`.
Expected: all pass.

- [ ] **Step 10: Commit the steps**

```bash
git add crates/pba_service/tests/e2e.rs \
        crates/pba_service/tests/steps/transfer_steps.rs \
        crates/pba_service/tests/steps/reversal_steps.rs \
        crates/pba_service/tests/features/transfer_reversal.feature \
        crates/pba_service/tests/features/transfer_reversal_two_phase.feature
git commit -m "test(e2e): remaining reversible in reversal responses"
```

---

### Task 3: Admin — list every reversal of a transfer

**Files:**
- Modify: `crates/pba_service/src/admin/transfer_handlers.rs` (imports, lines 8-10; `TransferDetailTemplate`, lines 174-195; `transfer_detail`, lines 266-330; `TransferReverseTemplate`, lines 412-422; `build_reverse_template`, lines 437-480)
- Modify: `crates/pba_service/templates/admin/transfer_detail.html:21-23, 77-84`, `transfer_reverse.html:22-35`
- Modify: `crates/pba_service/src/repository/transaction_repo.rs` (remove `find_reversal_of`, lines 655-680)
- Create: `crates/pba_service/tests/ui_steps/reversal_steps.rs`
- Modify: `crates/pba_service/tests/ui_steps/mod.rs`, `tests/ui_steps/transfer_steps.rs:697-701`
- Modify: `crates/pba_service/tests/ui_features/transfer_reversal_admin.feature`

- [ ] **Step 1: Write the UI steps**

In `crates/pba_service/tests/ui_steps/mod.rs`, add `pub mod reversal_steps;` after `pub mod purpose_steps;`.

Create `crates/pba_service/tests/ui_steps/reversal_steps.rs`:

```rust
//! Admin UI steps for the reversals listed on a transfer's page.

use cucumber::{then, when};
use std::time::Duration;
use tokio::time::sleep;

use crate::UiWorld;

/// The text inside the element with `id="remaining-reversible"`.
fn remaining_reversible(content: &str) -> Option<String> {
    let marker = "id=\"remaining-reversible\"";
    let after = &content[content.find(marker)? + marker.len()..];
    let inner = &after[after.find('>')? + 1..];
    Some(inner[..inner.find('<')?].trim().to_string())
}

#[then(regex = r"^the transfer detail page lists (\d+) reversals?$")]
async fn transfer_page_lists_reversals(world: &mut UiWorld, expected: usize) {
    let transfer_id = world.last_transfer_id.clone().expect("No transfer ID set");
    let url = world.url(&format!("/admin/transfers/{transfer_id}"));
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the transfer page");
    sleep(Duration::from_millis(400)).await;

    let page = world.ensure_page().await;
    let content = page.content().await.expect("Failed to read the transfer page");
    let listed = content.matches("data-reversal-id=").count();
    assert_eq!(
        listed,
        expected,
        "Page snippet: {}",
        &content[..content.len().min(2000)]
    );
}

/// Reads the page the browser is on: the transfer page or the reverse form.
#[then(regex = r"^the page shows ₹([0-9.]+) left to reverse$")]
async fn page_shows_left_to_reverse(world: &mut UiWorld, expected: String) {
    let page = world.ensure_page().await;
    let content = page.content().await.expect("Failed to read the page");
    assert_eq!(
        remaining_reversible(&content).as_deref(),
        Some(expected.as_str()),
        "Page snippet: {}",
        &content[..content.len().min(2000)]
    );
}

/// `I submit the reverse form` keeps the original transfer's id in
/// `last_reversal_id` and points `last_transfer_id` at the new reversal.
#[when("I post the pending reversal listed on the original transfer")]
async fn post_listed_reversal(world: &mut UiWorld) {
    let original_id = world
        .last_reversal_id
        .clone()
        .expect("No original transfer ID (submit the reverse form first)");
    let url = world.url(&format!("/admin/transfers/{original_id}"));
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the original transfer page");
    sleep(Duration::from_millis(400)).await;

    let js = r#"
        const form = document.querySelector("tr[data-reversal-id] form[action$='/post']");
        if (form) { form.submit(); } else { throw new Error('Post form of the listed reversal not found'); }
    "#;
    let page = world.ensure_page().await;
    page.evaluate(js.to_string())
        .await
        .expect("Failed to post the listed reversal");
    sleep(Duration::from_millis(1200)).await;
}
```

In `crates/pba_service/tests/ui_steps/transfer_steps.rs`, `when_submit_reverse_form` (lines 697-701), replace:

```rust
    let re_txn = Regex::new(r"/admin/transactions/([0-9a-f-]{36})").unwrap();
    let reversal_id = re_txn
        .captures_iter(&content)
        .map(|c| c[1].to_string())
        .find(|id| id != &original_id);
```

with:

```rust
    // The page lists reversals oldest first, so the newest is the last link.
    let re_txn = Regex::new(r"/admin/transactions/([0-9a-f-]{36})").unwrap();
    let reversal_id = re_txn
        .captures_iter(&content)
        .map(|c| c[1].to_string())
        .filter(|id| id != &original_id)
        .last();
```

- [ ] **Step 2: Write the failing UI scenarios**

Append to `crates/pba_service/tests/ui_features/transfer_reversal_admin.feature`:

```gherkin

  Scenario: Two partial reversals are listed and Reverse hides once the transfer is fully reversed
    Given a normal account exists for holder "rev-ui-fay-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ui-fay-01" with origin IFSC "HDFC0046001" and account number "9046001001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination and submit a transfer of 3000 paisa
    Then I land on the transfer detail page
    When I click the Reverse button and submit the reverse form with amount 1000
    Then the transfer detail page lists 1 reversal
    And the page shows ₹20.00 left to reverse
    And the Reverse button is visible on the transfer detail page
    When I open the reverse form for that transfer
    Then the page shows ₹20.00 left to reverse
    When I click the Reverse button and submit the reverse form with amount 2000
    Then the transfer detail page lists 2 reversals
    And the page shows ₹0.00 left to reverse
    And the Reverse button is not visible on the transfer detail page

  Scenario: A pending partial reversal is listed on the transfer and can be posted from there
    Given a normal account exists for holder "rev-ui-gus-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ui-gus-01" with origin IFSC "HDFC0046002" and account number "9046002001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination and submit a transfer of 3000 paisa
    Then I land on the transfer detail page
    When I open the reverse form for that transfer
    And I select "Hold as pending" mode
    And I enter 1000 as the refund amount paisa
    And I submit the reverse form
    Then the transfer detail page shows status "pending"
    When I post the pending reversal listed on the original transfer
    Then the transfer detail page shows status "posted"
```

`I enter 1000 as the refund amount paisa` (`ui_steps/payment_steps.rs`) fills the `amount_paisa` input, which the reverse form shares with the refund form.

Run the e2e sequence with the UI command and `--name "partial reversal"`.
Expected: both FAIL. The first at `lists 1 reversal` (0 found). The second at `I post the pending reversal listed on the original transfer` (no listed Post form).

- [ ] **Step 3: List the reversals in the handlers**

In `crates/pba_service/src/admin/transfer_handlers.rs`:

1. After `use crate::domain::transaction::{TransactionDirection, TransactionStatus};` add `use crate::service::reversal::remaining_reversible;`.
2. After `fn prefixed(…)`, add:

```rust
/// The CSS class the admin pages give a transaction status.
fn status_css_class(status: TransactionStatus) -> &'static str {
    match status {
        TransactionStatus::Pending => "status-frozen",
        TransactionStatus::Posted | TransactionStatus::Settled => "status-active",
        TransactionStatus::Voided => "status-closed",
    }
}
```

3. Before `#[derive(Template)] #[template(path = "admin/transfer_detail.html")]`, add:

```rust
/// One reversal of a transfer, as the transfer's page lists it.
struct ReversalRow {
    id: String,
    amount: String,
    status: String,
    status_class: String,
    created_at: String,
    is_pending: bool,
}
```

4. In `TransferDetailTemplate`, replace `reversed_by_id: Option<String>,` with:

```rust
    reversals: Vec<ReversalRow>,
    reversals_unavailable: bool,
    remaining: String,
```

5. In `transfer_detail`, replace everything from `let fmt_amount = |amt: u64| …` (line 266) through `let reversed_by_id = existing_reversal.map(|r| r.id.to_string());` (line 300) with:

```rust
    let fmt_amount = |amt: u64| format!("{}.{:02}", amt / 100, amt % 100);
    let status_str = source_leg.status.as_str().to_string();
    let status_class = status_css_class(source_leg.status).to_string();

    let can_post_or_void = source_leg.status == TransactionStatus::Pending;

    let is_reversal = source_leg.reverses_transaction_id.is_some();
    // The normal-side leg of an original transfer, not of a reversal.
    let is_original = source_leg.direction == TransactionDirection::Outbound && !is_reversal;

    // Every reversal of an original transfer, oldest first. If they can't be
    // read, what is left to reverse is unknown, so Reverse is hidden.
    let (reversal_rows, reversals_unavailable) = if is_original {
        match state.transaction_repo.find_reversals_of(source_leg.id).await {
            Ok(rows) => (rows, false),
            Err(e) => {
                tracing::warn!(
                    transfer_id = %transfer_id,
                    error = %e,
                    "Failed to load the reversals of a transfer"
                );
                (Vec::new(), true)
            }
        }
    } else {
        (Vec::new(), false)
    };
    let remaining = remaining_reversible(source_leg.amount, &reversal_rows);

    // Reversible while the transfer is posted and some of it is left.
    let can_reverse = source_leg.status == TransactionStatus::Posted
        && is_original
        && !reversals_unavailable
        && remaining > 0;

    let reversals: Vec<ReversalRow> = reversal_rows
        .iter()
        .map(|r| ReversalRow {
            id: r.id.to_string(),
            amount: r.amount_display(),
            status: r.status.as_str().to_string(),
            status_class: status_css_class(r.status).to_string(),
            created_at: r.created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
            is_pending: r.status == TransactionStatus::Pending,
        })
        .collect();
```

6. In the `render(TransferDetailTemplate { … })` call, replace `reversed_by_id,` with:

```rust
        reversals,
        reversals_unavailable,
        remaining: fmt_amount(remaining),
```

7. In `TransferReverseTemplate`, replace `original_amount_paisa: u64,` with:

```rust
    remaining: String,
    remaining_paisa: u64,
```

8. In `build_reverse_template`, after the `let dest_leg = …?;` statement, add:

```rust
    let reversals = state
        .transaction_repo
        .find_reversals_of(source_row.id)
        .await
        .map_err(|e| {
            tracing::error!("Failed to load the reversals of transfer {transfer_id}: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "Database error").into_response()
        })?;
    let remaining = remaining_reversible(source_row.amount, &reversals);
```

   and in the `Ok(TransferReverseTemplate { … })`, replace `original_amount_paisa: source_row.amount,` with:

```rust
        remaining: fmt_amount(remaining),
        remaining_paisa: remaining,
```

- [ ] **Step 4: Update the templates**

In `crates/pba_service/templates/admin/transfer_detail.html`, replace the Reverse link (line 22) with:

```html
        <a href="{{ prefix }}/admin/transfers/{{ transfer_id }}/reverse" role="button" class="btn-sm outline" style="color: var(--danger); border-color: var(--danger);">Reverse (₹{{ remaining }} left)</a>
```

and replace the `{% if let Some(rid) = reversed_by_id %} … {% endif %}` block (lines 77-84) with:

```html
{% if reversals_unavailable %}
<article style="border-left: 4px solid var(--pico-color-amber-500); padding: 1rem;">
    <strong>Reversal data unavailable.</strong>
    The reversals of this transfer could not be read, so the amount left to reverse is unknown and the Reverse button is hidden. Reload the page to retry.
</article>
{% endif %}

{% if !reversals.is_empty() %}
<article>
    <header>Reversals — ₹<span id="remaining-reversible">{{ remaining }}</span> left to reverse</header>
    <p class="muted">Reversed by the transactions below, oldest first. Pending reversals count toward the amount reversed; a voided one frees its amount.</p>
    <table>
        <thead>
            <tr><th>When</th><th>Amount</th><th>Status</th><th>Reversal id</th><th>Actions</th></tr>
        </thead>
        <tbody>
            {% for r in reversals %}
            <tr data-reversal-id="{{ r.id }}">
                <td>{{ r.created_at }}</td>
                <td>{% if r.status == "voided" %}<s>₹{{ r.amount }}</s>{% else %}₹{{ r.amount }}{% endif %}</td>
                <td><span class="{{ r.status_class }}">{{ r.status }}</span></td>
                <td><a href="{{ prefix }}/admin/transactions/{{ r.id }}" class="mono">{{ r.id }}</a></td>
                <td>
                    {% if r.is_pending %}
                    <form method="post" action="{{ prefix }}/admin/transfers/{{ r.id }}/void" class="inline-form">
                        <button type="submit" class="btn-sm outline" style="color: var(--danger); border-color: var(--danger);">Void</button>
                    </form>
                    <form method="post" action="{{ prefix }}/admin/transfers/{{ r.id }}/post" class="inline-form">
                        <button type="submit" class="btn-sm" style="background: var(--success);">Post</button>
                    </form>
                    {% endif %}
                </td>
            </tr>
            {% endfor %}
        </tbody>
    </table>
</article>
{% endif %}
```

The Post and Void forms use the existing `/admin/transfers/{id}/post|void` routes, which post or void a reversal by its normal-side row id. They redirect to the reversal's own page. The text "Reversed by" and the `/admin/transactions/{id}` links keep the existing UI steps (`the transfer detail page shows a "Reversed by" link`, `I submit the reverse form`) working.

In `crates/pba_service/templates/admin/transfer_reverse.html`, replace lines 22-35 (from the `<div>` holding `Destination (PB)` through the closing `</label>` of the amount input) with:

```html
            <div>
                <p><strong>Destination (PB):</strong> {{ destination_account_id }}</p>
                <p><strong>Original amount:</strong> ₹{{ original_amount }}</p>
                <p><strong>Left to reverse:</strong> ₹<span id="remaining-reversible">{{ remaining }}</span></p>
            </div>
        </div>
    </article>

    <article>
        <header><strong>Reversal</strong></header>
        <label>
            Amount to reverse (in paisa)
            <input type="number" name="amount_paisa" min="1" max="{{ remaining_paisa }}" value="{{ remaining_paisa }}" required>
            <small>Up to the amount left to reverse, in paisa. Pending reversals count toward the amount reversed. Reversal is rejected if the PB others-pool has less.</small>
        </label>
```

- [ ] **Step 5: Remove `find_reversal_of`**

In `crates/pba_service/src/repository/transaction_repo.rs`, delete `find_reversal_of` with its doc comment (lines 655-680). Nothing calls it now. Leave the comments that name it in the old migration files: applied migrations are never edited.

- [ ] **Step 6: Run the checks and the reversal UI scenarios**

Run (stack down): `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean, all pass.

Run the e2e sequence with the UI command and `--name "[Rr]evers"`.
Expected: every scenario of `transfer_reversal_admin.feature` and `transfer_reversal_two_phase_admin.feature` passes, the two new ones included. Scenarios of `tests/features` without `@api` that this regex matches are skipped (their API steps aren't UI steps).

- [ ] **Step 7: Commit**

```bash
git add crates/pba_service/src/admin/transfer_handlers.rs \
        crates/pba_service/templates/admin/transfer_detail.html \
        crates/pba_service/templates/admin/transfer_reverse.html \
        crates/pba_service/src/repository/transaction_repo.rs \
        crates/pba_service/tests/ui_steps/mod.rs \
        crates/pba_service/tests/ui_steps/reversal_steps.rs \
        crates/pba_service/tests/ui_steps/transfer_steps.rs \
        crates/pba_service/tests/ui_features/transfer_reversal_admin.feature
git commit -m "feat(admin): list every reversal of a transfer"
```

---

### Task 4: Final verification

No commit, unless the wording check finds something to fix.

- [ ] **Step 1: Run everything**

```bash
pbx 'just fmt-check'
pbx 'just lint'
pbx 'cargo test -p pba-service --bin pba-service'
pbx 'cargo build -p pba-service --tests'
pbx 'just api-e2e'
pbx 'just ui-e2e'
```

On the host: `just smithy-validate`.
Expected: all clean and green. `just ui-e2e` matters beyond the transfer pages because Task 1 renamed the call behind the payment refund history.

- [ ] **Step 2: Check the wording of the diff**

Run: `git diff pba-stack/2-account-status -- crates model README.md WHAT.md ':!crates/pba_client' ':!crates/pba_service/src/api/openapi.json'`
Read the added comments, messages, test names, feature text and docs. They describe flows in PBA terms (deposits, payments, transfers, reversals, refunds, pools, holds) and name no client or client product. Fix any that don't, in a `docs:` or `test:` commit.

- [ ] **Step 3: Push and open the PR (only when asked)**

Push with `git push -u origin pba-stack/3-partial-reversals` and open the PR against `pba-stack/2-account-status`. The description covers:
- the table under "What changes for API callers";
- **D2, for the release notes:** `TransferAlreadyReversed` is now `TransferFullyReversed` (JSON code, `x-amzn-errortype` header, SDK error type); clients that match the old name must switch;
- the commit list as review order, with the `chore(sdk)` commit marked "generated, skip";
- review focus: the lock is taken before the sum; every query after `BEGIN` runs on the transaction's connection; the TigerBeetle call runs inside the PG transaction, as for payment refunds;
- the test plan: `just fmt-check`, `just lint`, unit tests, `just api-e2e`, `just ui-e2e`, `just smithy-validate`.

---

## Not in this PR

- **Deposit refunds (PR 4).** They reuse `get_by_id_for_update`, `sum_reversals_of_in_tx` and `find_reversals_of`.
- **A row lock in post and void of transfers and reversals** (`resolve_transfer`). See "Found during research".
- **One sum for payment refunds and reversals.** Payment refunds keep `sum_refunds_of*`.
- **PB → normal transfers**, and the guard that keeps their legs away from the normal-account transfer endpoints, `reverse_transfer` included (PR 6).
- **Admin Post/Void dispatch by row type** (PR 4). The reversal list uses the transfer routes, which already handle reversals.

## Found during research, not fixed here

- **`resolve_transfer` takes no row lock** (`transfer_service.rs:293-337`). Rule 2 of the stack plan (§3) says post and void lock the rows first, as `resolve_refund` does. Without the lock, a concurrent post and void (or the poller) both ask TigerBeetle and both write the state it reports, so the rows still converge; the lock would only serialise them. Adding it touches every normal → PB transfer as well as reversals.
- **The admin transfer Post and Void handlers hid failures**: they logged the error and redirected as if it worked. Fixed in this PR after review: the page shows the refusal (a server failure as a generic message), and Post or Void from the reversal list returns to the original transfer's page.
- **Two spellings of one rule.** Payment refunds count `status IN ('pending', 'settled')` (`sum_refunds_of*`); reversals count `status <> 'voided'`. For payment refund rows the two agree.
- **The transfer page labels the normal leg "Source"** even on a reversal's own page, where money moves PB → normal. PR 6 renders the direction from the legs.
- **Step files past the size guideline.** `tests/steps/transfer_steps.rs` is 1,051 lines; `tests/ui_steps/transfer_steps.rs` 780. This plan puts new steps in new files and leaves those as they are.

## Self-review against the stack plan

| Stack plan PR 3 item | Task |
|---|---|
| Migration `20261211000001_multiple_partial_reversals.sql` drops `uq_transactions_reverses_transfer`; the plain index stays | 1 |
| `get_by_id_for_update(tx, id, account_id)` | 1 |
| `sum_reversals_of_in_tx(tx, original_id)`: `status <> 'voided'`, any type | 1 |
| `find_reversals_of(original_id)` replaces `find_reversal_of` | 1 (rename of `find_refunds_of`), 3 (`find_reversal_of` removed) |
| `reverse_transfer`: open the PG transaction first and lock the original | 1 |
| Validate type, status and link as today | 1 (same checks, on the locked row) |
| `remaining = original − sum`; `0` → `TransferFullyReversed`; `0` or over → `ReversalAmountInvalid { requested, remaining }` | 2 (`reversal::remaining_after`, unit-tested) |
| Insert the legs and call TigerBeetle in the same PG transaction | 1 (unchanged) |
| D2 rename; `ReversalAmountInvalid` reports `remaining` | 2 |
| `ReversalResult` and the response gain `remaining_reversible`; Smithy output field, renamed shape, error list | 2 |
| Admin: every reversal listed with amount, status, Post/Void; Reverse while remaining > 0; the form shows what is left | 3 |
| `transfer_reversal.feature`: two partials; a third over → 400; the remainder, then any → `TransferFullyReversed`; a voided reversal frees its amount; concurrent partials, one refused | 2 (concurrent full and same-key reversals in 1) |
| `transfer_reversal_two_phase.feature`: pending reversals count | 2 |
| `transfer_reversal_admin.feature`: two reversals listed; Reverse hidden once fully reversed | 3 |
| Review focus: the lock before the sum; TigerBeetle inside the PG transaction | 1 |
| §2: README endpoint row | 2 |
| PR 1 "Not in this PR": concurrent reversals with one key, under the new row lock | 1 |

**The eight money-out rules (§3), for reversals:**

| Rule | Where |
|---|---|
| 1. `pending`: `timeout_seconds`, `correlation_id`, `tb_transfer_id` on the rows | unchanged; the poller expires reversals as before |
| 2. Post and void through `resolve_hold` and `plan_hold_update`, rows locked first | through `resolve_transfer` (PR 1); no row lock (see "Found during research") |
| 3. Replays through `check_replay` | `replay_reversal` (PR 1), now also under the lock (Task 1) |
| 4. Status: debited account money out, credited account refunds in | PR 2 (`AccountUse::MoneyOut`, `AccountUse::RefundIn`) |
| 5. `InsufficientFunds` with `available` | PR 2 |
| 6. One TigerBeetle code for pending and posted | 410, unchanged |
| 7. Smithy lists every error | Task 2 |
| 8. Admin in the same PR, last commit | Task 3 |

**Where this plan differs from the stack plan, and why:**
- **The row lock and the replay under it land in commit 1**, with the migration, not in commit 2. Without them, dropping the index would leave reversals unguarded between commits, and the new repository functions would have no caller (`just lint` denies dead code). Commit 1 keeps "at most one reversal", now enforced under the lock; commit 2 relaxes it to partial amounts. Both commit messages stay as the stack plan lists them.
- **`find_reversals_of` is the existing `find_refunds_of`, renamed.** It already returned every row reversing an original, of any type. Its payment refund caller (`admin/handlers.rs`) takes the new name. `find_reversal_of` goes in commit 3, when the admin stops using it.
- **Commit 2 is three commits**: the feature, `chore(sdk)`, and `test(e2e)` for the steps that read `remaining_reversible`. Those steps need the regenerated SDK, and every commit must compile.
- **The amount rules live in a new `service/reversal.rs`.** `transfer_service.rs` is 738 lines; the rules and their tests would take it past 800.
- **Both accounts are loaded before the lock** (`reversal_destination` reads the original's PB leg unlocked), so no query needs a second pool connection while the lock is held. The stack plan didn't say where they load.
- **A replay reports `remaining_reversible` as of now**, as payment refund replays report `remaining_refundable`.
- **`ReverseNormalAccountTransfer`'s doc and `WHAT.md` also lose "both accounts must be Active"**, which PR 2 made stale.
- **The admin hides Reverse and shows a notice when the reversals can't be read**, as the payment page does for refunds. Today the page silently shows none.
- **Two extra tests:** concurrent reversals with the same key (Task 1), and a pending reversal posted from the list (Task 3). `I submit the reverse form` now takes the newest reversal on the page, since the page lists several.
- **New steps go in new `reversal_steps.rs` files**, API and UI, since both `transfer_steps.rs` files are at or past the size guideline.
- **The migration is created with `just migrate-new`, then renamed** to the version the stack plan reserves, `20261211000001`.
