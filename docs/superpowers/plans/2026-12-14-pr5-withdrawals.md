# PR 5 — Two-Phase Withdrawals: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let a PB account's self pool and a normal account pay money out to a bank behind a hold that is posted when the payout succeeds and voided when it fails, return the withdrawal's id and status, and store where the money goes, through the API and the admin UI.

**Architecture:**
- **One row, one TigerBeetle transfer.** A withdrawal stays one `withdrawal` row and one transfer to the withdrawal settlement account (code 300 for PB, 310 for normal, pending and posted alike). With `pending` the transfer is a pending one and the row is `pending` with its timeout, `correlation_id` and `tb_transfer_id`, so the timeout poller expires it with no change. Posting makes it `settled` (D1).
- **Shared flow.** A new `service/withdrawal_common.rs` holds what both services do: the replay check, recording a withdrawal (row, destination, TigerBeetle, commit) and post/void under a row lock through `resolve_hold` and `plan_hold_update`. The two services keep only what differs: the account repo, the TigerBeetle account, the code and the error variant.
- **Destination.** Three nullable columns (D4), written by a small setter after the insert (D12). A validated `Destination` value type lives in `domain/destination.rs`.
- **Admin.** Both withdrawal forms gain "Hold as pending", a timeout and the destination. A pending withdrawal opens its own page, whose Post and Void go through PR 4's dispatch by row type.

**Tech stack:** Rust 1.94, Axum 0.8, SQLx 0.8 (PostgreSQL), TigerBeetle 0.16.78 (`tigerbeetle-unofficial` 0.14.28), Smithy with the generated `pba_client` SDK (restJson1), Askama 0.13 admin templates, cucumber-rs 0.22 API and UI end-to-end tests.

**Stack:** PR 5 of 6. See `docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-pr-stack.md` §5 PR 5.
**Branch:** `pba-stack/5-withdrawals`, from the tip of `pba-stack/4-deposit-refunds` (PR 4, #54, planned in `docs/superpowers/plans/2026-12-14-pr4-deposit-refunds.md`).
**Decisions applied:** D1, D4, D9, D12, D14 (one TigerBeetle transfer per withdrawal, so `resolve_hold`), D15 (stack doc §4). Design codes C5, K5, K6, K11.
**Migration:** `20261211000002_withdrawal_destination.sql` (the stack plan reserves `…02` for PR 5; PR 6 takes `…03` and `…04`).
**Size:** L by the stack's measure for code (about 850 hand-written lines of service, API, model and admin code), plus about 1,000 lines of tests and feature files.

---

## What changes for API callers

| Area | Before | After |
|---|---|---|
| `POST /pb-accounts/{id}/withdrawals` (and the legacy `/accounts/{id}/withdrawals`) | Single-phase and final. Response `account_id`, `amount`, `gateway_ref`; no id (K11). | Same by default: a request without the new fields withdraws at once and the row is `settled`. New optional fields: `pending`, `timeout_seconds`, `destination_ifsc`, `destination_account_masked`, `destination_vpa`. `pending: true` places a hold. The response adds `withdrawal_id`, `status`, the destination fields and `created_at`. The legacy route takes the same fields; its Smithy operation is unchanged. |
| `POST /normal-accounts/{id}/withdrawals` | Same as PB. | Same as PB. |
| Post or void a withdrawal hold | — | `POST /pb-accounts/{account_id}/withdrawals/{withdrawal_id}/post` or `/void`, and `POST /normal-accounts/{account_id}/withdrawals/{withdrawal_id}/post` or `/void` → 200. Post when the payout succeeds (`settled`), void when it fails (`voided`). Repeating the same action returns the withdrawal unchanged; the opposite action, or a post of an expired hold, returns 409 `TransactionNotPending`. A row that isn't a withdrawal of that account kind returns 404 `TransactionNotFound`. |
| Idempotency key replay | Any row with the key is returned, even a deposit's, whatever the amount (K5). | The same key with the same account, amount and destination returns the first withdrawal (`pending`, `timeout_seconds` and `gateway_ref` are not compared). Anything else with that key, including a key another operation used, returns 422 `IdempotencyKeyConflict`, naming what differs. |
| `InsufficientFunds` | The pre-check reports `available`; a withdrawal TigerBeetle refuses (a race) gets a message with no `available`. | Both report `available`: the self pool's (PB) or the account's balance minus open holds (K6). |
| Destination | Not recorded. | Stored and returned. An IFSC goes with a masked account number (at most 20 characters); a VPA is `name@handle`. A malformed destination returns 400 `ValidationError`. PBA never interprets it; the payout reference stays in `gateway_ref`. |
| `timeout_seconds` | — | Only used with `pending`; the default is the service's `PENDING_TIMEOUT_SECONDS`. `0` returns 400 `ValidationError`. |
| Balances | — | A pending withdrawal is a pending debit: it shows in `pending_debits_self` (PB) or `pending_debits` (normal) and lowers `available`, so payments and transfers can't spend it. The posted balance moves on post. |
| Timeout poller | — | Expires withdrawal holds like any other (`voided`). A hold TigerBeetle posted is recorded `settled` (D15). |
| Account status | Withdrawals need money out (active or settling). | Unchanged for new withdrawals. Post and void of a withdrawal hold work on active, settling and frozen accounts, not on closed ones (409 `AccountNotActive`). |
| Transaction rows | — | `transactions` gains `destination_ifsc`, `destination_account_masked`, `destination_vpa` (nullable). A pending withdrawal row carries `correlation_id` = its own id; a withdrawal made at once has none, as today. |
| Smithy | `WithdrawFromPBAccount` lists `InsufficientFundsError`. | Lists `ValidationError` too. Its output, and those of the four new post/void operations and of `WithdrawFromNormalAccount`, share `WithdrawalResponseMixin`. |
| Admin | Withdrawal forms take an amount and a gateway reference. | Both forms gain "Hold as pending", a timeout and the destination. A pending withdrawal opens its own page with Post and Void. A withdrawal's page shows its destination; pending and voided withdrawals are labelled "Withdrawal (Pending)" and "Withdrawal (Voided)". |

---

## Background the engineer needs

- **A withdrawal today** is one `transactions` row: `type=withdrawal`, `direction=outbound`, `status=settled`, `pool=self` (PB) or NULL (normal), the caller's `gateway_ref` and `idempotency_key`, and `tb_transfer_id = 0` (`create_transfer` returns no id). Its TigerBeetle transfer (code 300 for PB, 310 for normal) debits the self pool or the normal account and credits `WITHDRAWAL_SETTLEMENT_TB_ID` (`repository/ledger_repo.rs`). Code: `service/pb_withdrawal_service.rs:32-125`, `service/normal_withdrawal_service.rs:35-114`. The row is inserted inside a PG transaction, TigerBeetle is called, then the transaction commits; a TigerBeetle refusal drops the transaction, which rolls the row back.
- **After this PR**, a withdrawal hold is the same row with `status=pending`, `timeout_seconds`, `correlation_id` = its own id, and the TigerBeetle pending transfer's id in `tb_transfer_id`. All of it is written before the commit, so the poller never sees a half-written hold.
- **Posted status.** `TransactionType::Withdrawal.posted_status()` is `Settled` (`domain/transaction.rs:35-40`): a posted withdrawal hold is `settled`, like every withdrawal before it (D1).
- **The timeout poller** (`service/pending_timeout.rs`) expires every timed-out pending row that has a `tb_transfer_id`, grouped by `correlation_id` (or its own id), whatever its type: it voids through TigerBeetle and writes `plan_hold_update(Void, …, row.transaction_type.posted_status())`. It skips rows a request holds (`FOR UPDATE SKIP LOCKED`, `lock_pending_group_in_tx`). Withdrawal post and void lock their row, so after this PR the poller leaves a withdrawal alone while a post or void is in flight; Task 2 updates the comments that say only refunds lock.
- **TigerBeetle.** The self pool and normal accounts carry `DEBITS_MUST_NOT_EXCEED_CREDITS`; a pending debit reserves funds. A withdrawal over what is left fails with `ExceedsBalance`, which the new code turns into `InsufficientFunds { available }`. A transfer that races an account close gets `AccountClosed` → 409 `AccountNotActive` (PR 2).
- **Hold helpers** (`service/hold.rs`): `check_row` (the row's state before TigerBeetle), `resolve_hold` (one TigerBeetle call → `HoldResolution`), `plan_hold_update` (resolution → row status and 409). **The row comes first** (PR 2, `8418873`): a repeat of what was already applied answers whatever the account's status now; the account's `HoldResolution` check applies only while the hold is still pending (`resolve_single_row_hold`, `hold.rs`). Withdrawals follow the same order.
- **Replays** go through `check_replay` (`service/idempotency.rs:50-61`), which compares type, account, reference, amount and an `extra` list, and names the first field that differs.
- **Row locks and the pool.** The pool has 10 connections (`main.rs`). A request that holds a row lock and waits for a second connection can wait forever when every connection is held by requests queued on that lock. So post and void read the account **before** taking the lock, and every query after `BEGIN` runs on the transaction's connection. The lock is PR 3's `get_by_id_for_update`.
- **`TransactionRecord` literals.** Adding fields to `TransactionRecord` (`domain/transaction.rs:109-133`) breaks every full struct literal. At `a48733e`: `repository/transaction_repo.rs` (`into_domain`), and the test helpers in `domain/transaction.rs` (`make`), `service/idempotency.rs` (`row`) and `service/pending_timeout.rs` (`pending`). PR 3 adds `service/reversal.rs` (`reversal`), PR 4 adds `service/deposit_refund.rs` (`deposit`) and `admin/handlers.rs` (`row` in `mod tests`). Task 0 lists them; the compiler names any missed one (E0063).
- **SELECT lists.** Every `transactions` query in `repository/transaction_repo.rs` spells its columns out and ends them with the same text, `reverses_transaction_id, created_at, updated_at` (14 times at `a48733e`, and in PR 3's `get_by_id_for_update`). `TransactionRow` is `sqlx::FromRow`, so a query that misses a new column fails at run time with "no column found". Task 1 replaces that text everywhere.
- **Existing withdrawal steps use the legacy operation.** `tests/steps/withdrawal_steps.rs:5-64` and the status matrix (`tests/steps/account_status_steps.rs`, "a withdrawal") call `withdraw()`, the deprecated `Withdraw` operation on `/accounts/{id}/withdrawals`. The new steps call `WithdrawFromPBAccount` and the new post/void operations.
- **Admin.** The PB withdrawal form is `templates/admin/withdrawal.html` with `withdrawal_form` / `process_withdrawal` (`admin/handlers.rs:718-777`); the normal one is `templates/admin/normal_withdrawal.html` with `normal_withdrawal_form` / `process_normal_withdrawal` (`admin/normal_handlers.rs:372-436`). PR 4 makes the transaction page's Post and Void dispatch by row kind (`HoldKind` in `admin/handlers.rs`); this PR adds withdrawals to it. `admin/handlers.rs` is about 2,000 lines after PR 4, so the shared form code goes into a new `admin/withdrawal_form.rs`.
- **Crate layout.** `pba-service` is a binary crate; unit tests live in `#[cfg(test)]` modules. `just lint` is `cargo clippy -p pba-service -- -D warnings` on the binary, so code with no caller fails the lint. rustc treats an item under `allow(dead_code)` as used, and so everything it calls.
- **E2E suites.**
  - `tests/e2e.rs` runs `tests/features` through the SDK.
  - `tests/ui_e2e.rs` runs `tests/ui_features` **and** every scenario of `tests/features` not tagged `@api`, through the browser; steps it doesn't define make it skip the scenario. Every new API scenario in this plan carries `@api`.
  - Postgres is recreated by every `just e2e-start`, so the new migration runs each time; the TigerBeetle data in `.tb_data/test` survives. Scenarios run one at a time. The poller runs every second (`PENDING_POLLER_INTERVAL_SECONDS=1` in `process-compose.test.yml`).
  - cucumber matches `And` with the keyword before it. New action steps are `#[when]`, assertions `#[then]`; scenarios use `When` again after a `Then`.
  - The SDK fills a missing required output member with its default (`crates/pba_client/src/serde_util.rs`, `*_correct_errors`), so against an old server a new `status` reads as `""`.

---

## Code from PRs 2–4 this plan relies on

**PR 2 — committed on `pba-stack/2-account-status` through `a48733e` when this plan was written; review fixes were still landing.** Used as is, rechecked in Task 0:
- `AccountStatus::check` with `AccountUse::MoneyOut` and `AccountUse::HoldResolution` (`domain/account.rs`).
- `SingleBalance::available()`, `LedgerRepo::get_single_balance`, `create_transfer`, `create_pending_transfer`, `WITHDRAWAL_SETTLEMENT_TB_ID` (`repository/ledger_repo.rs`; `39d7470` moved other parts into `ledger_repo/`, these stayed).
- `TransactionType::posted_status()` (`domain/transaction.rs:35-40`).
- `check_row`, `RowCheck`, `resolve_hold`, `plan_hold_update`, `HoldAction` (`service/hold.rs`), and the rule from `8418873`: the row is checked before the account.
- `check_replay`, `ReplayFingerprint` (`service/idempotency.rs`).
- `TransactionRepo::insert_in_tx`, `update_tb_transfer_id_in_tx`, `update_status_in_tx`, `find_by_idempotency_key` (`repository/transaction_repo.rs`).
- The Smithy mixins `MoneyMovementOperation` and `HoldOperation` (`model/common.smithy:148-168`).
- The poller's comments "Only refund post and void lock their rows" (`service/pending_timeout.rs:12-16`, `:77-79`, the `debug!` at `:92`) and the doc of `lock_pending_group_in_tx` (`repository/transaction_repo.rs`, from `755fc1f`). Task 2 rewrites them.
- API steps: `I set the (PB|normal) account status to "…"`, `the (PB|normal) account's status is set to "…" directly in the database`, `the operation is (allowed|refused)` (`tests/steps/account_status_steps.rs`); `the available (self|others|total) should be …`, `the pending debits from (self|others) should be …` (`tests/steps/deposit_steps.rs`); `the normal account (pending debits are|available balance is) …` (`tests/steps/normal_account_steps.rs`).
- UI steps: `I click the (Post|Void) button` (`tests/ui_steps/transaction_steps.rs:141`, from `0f6da7c`), `the (PB|normal) account page shows available (self|others|total|balance) as "…"` (`tests/ui_steps/status_steps.rs`).

**PR 3 — planned only.** Recheck in Task 0:

| PR 3 code (its plan's task) | Where this plan uses it | What to check |
|---|---|---|
| `TransactionRepo::get_by_id_for_update(tx, id, account_id) -> Result<TransactionRecord, AppError>`, `TransactionNotFound` when the row isn't on that account (Task 1) | `resolve_withdrawal` locks the withdrawal's row (Task 2) | name, arguments, error; its SELECT list ends with the same `reverses_transaction_id, created_at, updated_at` text, so Task 1's replace reaches it |
| `find_reversals_of` (renamed from `find_refunds_of`), `find_reversal_of` removed (Tasks 1, 3) | Task 1's column replace | the count of the column-list text |
| `crates/pba_service/build.rs` and migration `20261211000001_multiple_partial_reversals.sql` (Task 1) | cargo rebuilds when Task 1 adds `…02` | both exist |
| `service/reversal.rs` test helper `reversal()`, a full `TransactionRecord` literal (Task 2) | Task 1 adds the three new fields | location |
| `pub mod reversal;` in `service.rs` | Task 1 adds `pub mod withdrawal_common;` | the module list |

**PR 4 — planned only.** Recheck in Task 0:

| PR 4 code (its plan's task) | Where this plan uses it | What to check |
|---|---|---|
| `enum HoldKind { PbDeposit, NormalDeposit, DepositRefund }`, `HoldKind::of`, `resolve_from_transaction_page`, `transaction_page_action`, and `let can_post_or_void = HoldKind::of(&txn).is_some() && …` in `admin/handlers.rs` (Task 3) | Task 4 adds `PbWithdrawal` and `NormalWithdrawal` | names, arms, the doc of `of` |
| `mod tests` in `admin/handlers.rs`: the `row(account_kind, transaction_type, direction, correlation_id, reverses)` helper (a full `TransactionRecord` literal) and `transfer_legs_payment_refunds_and_withdrawals_are_not_posted_from_this_page`, which expects `None` for a withdrawal (Task 3) | Task 1 adds the new fields to `row`; Task 4 takes the withdrawal out of that test | both exist |
| `service/deposit_refund.rs` test helper `deposit()`, a full `TransactionRecord` literal (Task 1) | Task 1 adds the new fields | location |
| `TransactionDetailTemplate::deposit_refunds` and `deposit_refunds: None` in the three fixtures (Task 4) | Task 4 adds `destination` next to `gateway_ref` | none expected |
| `TransactionRecord::is_deposit_refund()` after `is_deposit()`; its first `type_label` arm (Task 1) | Task 2 adds `is_withdrawal()` after it; Task 4 edits the `Withdrawal` arm | text anchors |
| `deposit_refund_service` in `AppState` and its construction in `main.rs` (Task 2) | Tasks 2 and 3 edit the withdrawal service statements, found by their text | none expected |
| World fields before `db` in `tests/e2e.rs` (Task 2) | Task 2 adds its fields before `db` too | none expected |
| `README.md` rows after the payment refund row, ending with `deposit-refunds/{id}/void` (Task 2) | Tasks 2 and 3 add rows after the legacy withdrawal row | none expected |
| `mod deposit_refund_handlers;` in `admin.rs` (Task 4) | Task 4 adds `mod withdrawal_form;` | the module list |
| Its plan's Task 3 adds `#[when("I click the Void button")]`, which the existing `I click the (Post|Void) button` already matches (cucumber then reports the step ambiguous) | this plan uses the regex step | PR 4 dropped its copy; if both exist, drop PR 4's |
| Whether PR 4 updated the poller and `lock_pending_group_in_tx` comments for deposit refunds, which lock their row too | Task 2 rewrites the same comments | the current wording |

**Where PR 4 put things (it shipped as #54; recorded 2026-12-14).** PR 4's review moved some of the code this plan names. Where a step below says otherwise, use these places:

- `enum HoldKind` and `HoldKind::of` are in `admin/hold_kind.rs`, with its own `mod tests`. That module holds the `row(…)` helper and the test `transfer_legs_payment_refunds_and_withdrawals_are_not_posted_from_this_page`. `admin/handlers.rs` keeps only `let can_post_or_void = HoldKind::of(&txn).is_some() && …`.
- The dispatch is `resolve(state, kind, txn, action)` in `admin/transaction_actions.rs`, not `resolve_from_transaction_page`. Add the withdrawal arms there.
- `render` and `prefixed` are `pub(super)` in `admin/page.rs`. New admin modules import them from `super::page`, not `super::handlers`.
- `HoldActionForm` and `action_failure` are in `admin/hold_action.rs`, and its log field is `hold_id`. Admin forms that move money take a fresh idempotency key with each rendering (`admin/refund_form.rs`) and keep what was entered after an error.
- `hold_timeout(pending, timeout_seconds: Option<i64>, default_seconds) -> Result<Option<u32>, AppError>`, `check_description` and `MAX_DESCRIPTION_CHARS` (256 characters) are in `service/deposit_refund.rs`. This PR moves them to a new `service/hold_request.rs` and uses them for withdrawals instead of writing its own `hold_timeout` in `withdrawal_common.rs` (decision 4).
- `TransactionSummary` has an optional `reverses_transaction_id`. `LedgerRepo::create_posted_transfer` returns the TigerBeetle id of a transfer made at once, so a posted row can record it.

Line numbers below are at `a48733e` unless stated. PRs 3 and 4 don't touch `service/pb_withdrawal_service.rs`, `service/normal_withdrawal_service.rs`, `api/handlers/normal.rs`, `api/dto.rs` lines 131-146 and 345-358, `admin/normal_handlers.rs`, `templates/admin/withdrawal.html`, `templates/admin/normal_withdrawal.html`, `model/withdrawal.smithy`, `model/normal_account.smithy`, `tests/steps/withdrawal_steps.rs`, `tests/steps/normal_account_steps.rs`, `tests/steps/hold_steps.rs`, `tests/ui_steps/withdrawal_steps.rs` or `tests/features/withdrawals.feature`; Task 0 Step 2 confirms it. In files PRs 3 and 4 change, edits are anchored by their text.

### Decisions (taken 2026-12-14)

1. **The idempotency check compares the destination.** The stack plan's fingerprint has `extra` = pool only. The same key with the same amount but a different payee is a different request: replaying the first one would hide a caller's bug that sends money to the wrong place. `extra` = pool (`self`, or empty for a normal account) and the destination.
2. **Destination rules.** A blank field counts as not given. The IFSC must be well formed (`domain/banking.rs`). An IFSC and a masked account number go together: both or neither. The masked account number is at most 20 characters; PBA doesn't check that it is masked. A VPA is a name and a handle joined by one `@`, at most 255 characters, and may come with a bank account. Anything else is 400 `ValidationError` naming the field.
3. **`correlation_id` only on holds.** A pending withdrawal carries `correlation_id` = its own id, as rule 1 asks. A withdrawal made at once carries none, so existing callers' rows stay exactly as today.
4. **`timeout_seconds`** follows PR 4's deposit refunds (changed 2026-12-14, after PR 4's review). `timeout_seconds` without `pending` is 400 `ValidationError`, as it is for normal → PB transfers and deposit refunds. With `pending`, anything outside 1 to `i32::MAX` is 400 `ValidationError` instead of reaching the DB check (`timeout_seconds > 0`) as a 500. Withdrawals use PR 4's `hold_timeout`, moved to `service/hold_request.rs`. The `pending` and `timeout_seconds` fields are new on withdrawals, so no caller relies on a timeout being ignored.
5. **After a pending withdrawal, the admin form opens the withdrawal's own page**, where Post and Void are. A withdrawal made at once returns to the account page, as today.
6. **Commit 1 keeps the stack plan's split.** It carries `allow(dead_code)` on the new destination type, the shared module and the setter; commit 2 removes all three (as PR 4's decision 2).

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

**Scenario names.** Every new API and UI scenario name contains `withdrawal`, so `--name "[Ww]ithdraw"` runs them all, with the existing withdrawal scenarios as a regression check.

**Git.** Each task ends with commit steps. Run them only after the user has reviewed that task's working tree. Stage explicit paths, never `git add -A` or `git add .`; never stage `docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-tasks.md`. Commit messages carry no attribution lines.

---

## File map

| File | Change |
|---|---|
| `crates/pba_service/src/db/migrations/20261211000002_withdrawal_destination.sql` | **new**: three nullable destination columns |
| `crates/pba_service/src/domain/destination.rs` | **new**: `Destination` and its validation |
| `crates/pba_service/src/domain.rs` | registers `destination` |
| `crates/pba_service/src/domain/transaction.rs` | the three fields on `TransactionRecord` (Task 1); `is_withdrawal()` (Task 2); "Withdrawal (Pending)" and "(Voided)" labels (Task 4) |
| `crates/pba_service/src/repository/transaction_repo.rs` | `TransactionRow` fields, every SELECT list, `set_destination_in_tx` (Task 1); `lock_pending_group_in_tx` doc (Task 2) |
| `crates/pba_service/src/service/withdrawal_common.rs` | **new**: `NewWithdrawal`, `WithdrawalResult`, `hold_timeout`, `replay` (Task 1); `Debit`, `check_available`, `record_withdrawal`, `resolve_withdrawal` (Task 2) |
| `crates/pba_service/src/service.rs` | registers `withdrawal_common` |
| `crates/pba_service/src/service/pb_withdrawal_service.rs` | rewritten on the shared flow; `post_withdrawal`, `void_withdrawal` |
| `crates/pba_service/src/service/normal_withdrawal_service.rs` | the same for normal accounts |
| `crates/pba_service/src/service/pending_timeout.rs` | comments: withdrawals lock their row (Task 2) |
| `crates/pba_service/src/service/idempotency.rs`, `pending_timeout.rs`, `reversal.rs`, `deposit_refund.rs` | test literals gain the three fields (Task 1) |
| `crates/pba_service/src/main.rs` | both withdrawal services get the default timeout |
| `crates/pba_service/src/api/dto.rs` | `WithdrawalRequest` (new fields, `to_new_withdrawal`), `WithdrawalResponse` (new fields, `From<WithdrawalResult>`); the normal-only DTOs go |
| `crates/pba_service/src/api/handlers/pb.rs`, `api/handlers/normal.rs`, `api/routes.rs` | withdraw on the new request; post and void handlers and routes |
| `model/withdrawal.smithy`, `model/normal_account.smithy`, `model/main.smithy` | inputs, `WithdrawalResponseMixin`, four post/void operations |
| `crates/pba_client/`, `crates/pba_service/src/api/openapi.json` | regenerated |
| `crates/pba_service/src/admin/withdrawal_form.rs` | **new**: `WithdrawalForm`, `next_page`, `destination_label` |
| `crates/pba_service/src/admin.rs` | registers `withdrawal_form` |
| `crates/pba_service/src/admin/handlers.rs` | `process_withdrawal` (Tasks 2, 4); `HoldKind` withdrawal kinds; `destination` on the transaction page; tests (Task 4) |
| `crates/pba_service/src/admin/normal_handlers.rs` | `process_normal_withdrawal` (Tasks 3, 4) |
| `crates/pba_service/templates/admin/withdrawal.html`, `normal_withdrawal.html`, `transaction_detail.html` | mode, timeout, destination; destination on the page |
| `crates/pba_service/tests/e2e.rs` | `WithdrawalSeen`; World fields |
| `crates/pba_service/tests/steps/withdrawal_steps.rs` | PB (Task 2) and normal (Task 3) withdrawal steps |
| `crates/pba_service/tests/steps/normal_account_steps.rs` | its normal withdraw step moves to `withdrawal_steps.rs` (Task 3) |
| `crates/pba_service/tests/steps/hold_steps.rs` | the `withdrawal` hold |
| `crates/pba_service/tests/features/withdrawals.feature` | PB scenarios |
| `crates/pba_service/tests/features/normal_withdrawals.feature` | **new** |
| `crates/pba_service/tests/ui_steps/withdrawal_steps.rs` | form and destination steps |
| `crates/pba_service/tests/ui_features/withdrawals_admin.feature` | **new** |
| `README.md` | endpoint rows; holds and idempotency paragraphs; admin sentence |
| `WHAT.md` | a "Withdrawing behind a hold" section |

---

### Task 0: Branch and docs commit

**Files:** none changed.

- [ ] **Step 1: Check that PR 4 is complete**

Run: `git log --oneline -12 pba-stack/4-deposit-refunds`
Expected: PR 4's commits, through `feat(admin): deposit refund form and history`, at or near the tip. If they are missing, stop: this plan starts from the finished PR 4.

Run: `git status --short`
Expected: only `?? docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-tasks.md` and this plan.

- [ ] **Step 2: Recheck the dependencies**

```bash
B=pba-stack/4-deposit-refunds
git grep -n -A6 'pub async fn get_by_id_for_update' $B -- crates/pba_service/src/repository/transaction_repo.rs
git grep -c 'reverses_transaction_id, created_at, updated_at' $B -- crates/pba_service/src/repository/transaction_repo.rs
git grep -n 'reverses_transaction_id: ' $B -- crates/pba_service/src
git grep -n -e 'enum HoldKind' -e 'fn of(txn' -e 'fn resolve_from_transaction_page' -e 'fn transaction_page_action' \
    -e 'let can_post_or_void' -e 'withdrawals_are_not_posted_from_this_page' -e 'deposit_refunds: None' \
    $B -- crates/pba_service/src/admin/handlers.rs
git grep -n -e 'pub fn is_deposit_refund' -e '=> "Withdrawal"' $B -- crates/pba_service/src/domain/transaction.rs
git grep -n -e 'Only refund post and void' -e 'refund request' $B -- crates/pba_service/src
git grep -n -e 'pub fn check_row' -e 'account_allows' $B -- crates/pba_service/src/service/hold.rs
git grep -n 'I click the' $B -- crates/pba_service/tests/ui_steps
git grep -n -F -e 'I set the (PB|normal) account status to' -e 'directly in the database' \
    -e 'the operation is (allowed|refused)' -e 'for the timeout poller' -e 'the withdrawal fails with' \
    -e 'the transfer fails with' -e 'I attempt to pay' -e 'the available (self|others|total) should be' \
    $B -- crates/pba_service/tests/steps
git grep -n -F -e 'shows available (self|others|total|balance) as' -e 'I select "Hold as pending" mode' \
    $B -- crates/pba_service/tests/ui_steps
git grep -n -e 'deposit-refunds/{id}/void' -e '/accounts/{id}/withdrawals' -e 'A pending deposit, transfer' \
    -e 'Repeating a refund' -e 'make deposits/payments/withdrawals' $B -- README.md
git show $B:crates/pba_service/src/service.rs
git show $B:crates/pba_service/src/domain.rs
git show $B:crates/pba_service/src/admin.rs | head -8
git ls-tree --name-only $B crates/pba_service/build.rs crates/pba_service/src/db/migrations/ | tail -3
git diff --stat a48733e $B -- \
    crates/pba_service/src/service/pb_withdrawal_service.rs \
    crates/pba_service/src/service/normal_withdrawal_service.rs \
    crates/pba_service/src/api/handlers/normal.rs \
    crates/pba_service/src/admin/normal_handlers.rs \
    crates/pba_service/templates/admin/withdrawal.html \
    crates/pba_service/templates/admin/normal_withdrawal.html \
    model/withdrawal.smithy model/normal_account.smithy \
    crates/pba_service/tests/steps/withdrawal_steps.rs \
    crates/pba_service/tests/steps/normal_account_steps.rs \
    crates/pba_service/tests/steps/hold_steps.rs \
    crates/pba_service/tests/ui_steps/withdrawal_steps.rs \
    crates/pba_service/tests/features/withdrawals.feature
```

Expected:
- `get_by_id_for_update` with the signature in the PR 3 table; its SELECT list is spelled like the others;
- the count of `reverses_transaction_id, created_at, updated_at` (14 at `a48733e`, plus PR 3's new query, minus PR 3's removed `find_reversal_of`); note it, Task 1 checks it;
- the `reverses_transaction_id: ` lines: the struct and row definitions plus one per full literal in `transaction_repo.rs`, `domain/transaction.rs`, `service/idempotency.rs`, `service/pending_timeout.rs`, `service/reversal.rs`, `service/deposit_refund.rs` and `admin/handlers.rs` (`mod tests`), and none elsewhere. A literal in another file gets the same three fields in Task 1;
- PR 4's `HoldKind` items and its test, as in the PR 4 table; the `Withdrawal` arm of `type_label`;
- the poller and repository comments; if PR 4 reworded them for deposit refunds, Task 2's edit replaces PR 4's wording instead;
- `check_row` and `account_allows` in `hold.rs`;
- one `I click the (Post|Void) button` step and no plain `I click the Void button` beside it;
- every step text listed under "Code from PRs 2–4";
- the README lines Tasks 2–4 edit;
- `service.rs` lists `reversal`, `deposit_refund` and `deposit_refund_service`; `domain.rs` lists `banking`; `admin.rs` lists `deposit_refund_handlers`;
- `build.rs` and `20261211000001_multiple_partial_reversals.sql` exist, and no migration later than `20261211000001`;
- the `git diff --stat` prints nothing, so the line numbers cited for those files hold.

If anything differs, note it and adjust the step that uses it before writing code: a renamed function changes only its call sites here; a moved line is found by its text.

- [ ] **Step 3: Create the branch**

```bash
git checkout -b pba-stack/5-withdrawals pba-stack/4-deposit-refunds
```

- [ ] **Step 4: Commit the plan**

```bash
git add docs/superpowers/plans/2026-12-14-pr5-withdrawals.md
git commit -m "docs: plan for PR 5"
```

---

### Task 1: Store withdrawal destinations

The migration, the record and row fields, every SELECT list, the setter, the `Destination` type and the pure part of the shared withdrawal module, with unit tests. Nothing uses the setter, the parser or the shared module until Task 2, so they carry `allow(dead_code)` (decision 6), which Task 2 removes.

**Files:**
- Create: `crates/pba_service/src/db/migrations/20261211000002_withdrawal_destination.sql`
- Create: `crates/pba_service/src/domain/destination.rs`
- Modify: `crates/pba_service/src/domain.rs`
- Modify: `crates/pba_service/src/domain/transaction.rs` (`TransactionRecord`, lines 109-133; `make` in `mod tests`, lines 176-201)
- Modify: `crates/pba_service/src/repository/transaction_repo.rs` (imports, lines 5-9; `TransactionRow`, from line 62; `into_domain`, from line 89; every SELECT list; after `update_tb_transfer_id_in_tx`, lines 196-211)
- Create: `crates/pba_service/src/service/withdrawal_common.rs`
- Modify: `crates/pba_service/src/service.rs`
- Modify (test literals): `crates/pba_service/src/service/idempotency.rs` (`row`, lines 210-235), `service/pending_timeout.rs` (`pending`, from line 233), `service/reversal.rs` (PR 3), `service/deposit_refund.rs` (PR 4), `admin/handlers.rs` (`row` in `mod tests`, PR 4)

- [ ] **Step 1: Write the failing unit tests**

Create `crates/pba_service/src/domain/destination.rs` with the module doc and the tests only:

```rust
//! Where a withdrawal pays out, as its caller describes it: a bank account
//! (an IFSC and a masked account number) and/or a VPA. PBA stores it for
//! reconciliation and never interprets it; the caller moves the real money.

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(result: Result<Destination, String>) -> String {
        match result {
            Err(message) => message,
            Ok(d) => panic!("expected the destination to be refused, got {d:?}"),
        }
    }

    #[test]
    fn no_destination_is_empty() {
        let d = Destination::parse(None, None, None).unwrap();
        assert!(d.is_empty());
        assert_eq!(d, Destination::default());
    }

    #[test]
    fn blank_fields_count_as_not_given() {
        assert!(Destination::parse(Some(" "), Some(""), Some("  "))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_bank_account_is_an_ifsc_and_a_masked_account_number() {
        let d = Destination::parse(Some(" HDFC0001234 "), Some(" XXXXXX1234 "), None).unwrap();
        assert_eq!(d.ifsc_str(), Some("HDFC0001234"));
        assert_eq!(d.account_masked.as_deref(), Some("XXXXXX1234"));
        assert_eq!(d.vpa, None);
        assert!(!d.is_empty());
    }

    #[test]
    fn a_malformed_ifsc_is_refused_and_named() {
        let message = refused(Destination::parse(Some("HDFC1234"), Some("XXXXXX1234"), None));
        assert!(message.contains("destination_ifsc"), "{message}");
    }

    #[test]
    fn an_ifsc_and_a_masked_account_number_go_together() {
        for (ifsc, account) in [(Some("HDFC0001234"), None), (None, Some("XXXXXX1234"))] {
            let message = refused(Destination::parse(ifsc, account, None));
            assert!(
                message.contains("destination_ifsc") && message.contains("destination_account_masked"),
                "{message}"
            );
        }
    }

    #[test]
    fn a_masked_account_number_is_at_most_20_characters() {
        let twenty = "X".repeat(20);
        let twenty_one = "X".repeat(21);
        assert!(Destination::parse(Some("HDFC0001234"), Some(twenty.as_str()), None).is_ok());
        let message = refused(Destination::parse(
            Some("HDFC0001234"),
            Some(twenty_one.as_str()),
            None,
        ));
        assert!(
            message.contains("destination_account_masked") && message.contains("20"),
            "{message}"
        );
    }

    #[test]
    fn a_vpa_is_a_name_and_a_handle() {
        let d = Destination::parse(None, None, Some("holder@okbank")).unwrap();
        assert_eq!(d.vpa.as_deref(), Some("holder@okbank"));
        for bad in ["holder", "@okbank", "holder@", "a@b@c"] {
            let message = refused(Destination::parse(None, None, Some(bad)));
            assert!(message.contains("destination_vpa"), "{bad}: {message}");
        }
    }

    #[test]
    fn a_vpa_is_at_most_255_characters() {
        // "@okbank" is 7 characters.
        let long = format!("{}@okbank", "a".repeat(248));
        let too_long = format!("{}@okbank", "a".repeat(249));
        assert!(Destination::parse(None, None, Some(long.as_str())).is_ok());
        let message = refused(Destination::parse(None, None, Some(too_long.as_str())));
        assert!(message.contains("255"), "{message}");
    }

    #[test]
    fn a_vpa_may_come_with_a_bank_account() {
        let d = Destination::parse(Some("HDFC0001234"), Some("XXXXXX1234"), Some("holder@okbank"))
            .unwrap();
        assert!(d.ifsc.is_some() && d.vpa.is_some());
    }
}
```

In `crates/pba_service/src/domain.rs`, after `pub mod banking;` add `pub mod destination;`.

Create `crates/pba_service/src/service/withdrawal_common.rs` with the module doc and the tests only:

```rust
//! What PB and normal-account withdrawals share: the request, the result,
//! the replay check, recording a withdrawal (at once or behind a hold), and
//! posting or voiding a hold.
//!
//! A withdrawal is one `transactions` row (`type=withdrawal`,
//! `direction=outbound`) and one TigerBeetle transfer from the account to the
//! withdrawal settlement account: code 300 from a PB account's self pool,
//! code 310 from a normal account, for holds and withdrawals made at once
//! alike. A withdrawal made at once is `settled`. A hold is `pending`, with a
//! `timeout_seconds`, a `correlation_id` (its own id) and its TigerBeetle
//! transfer id, so the timeout poller expires it like any other hold.
//! Posting it makes it `settled`, voiding it `voided`.

#[cfg(test)]
mod tests {
    use super::*;

    const ACCOUNT: Uuid = Uuid::from_u128(1);
    const WITHDRAWAL: Uuid = Uuid::from_u128(7);

    /// A settled PB withdrawal of 2000 to a bank account, made with key "k-1".
    fn withdrawal_row() -> TransactionRecord {
        TransactionRecord {
            id: WITHDRAWAL,
            account_id: ACCOUNT,
            account_kind: AccountKind::Pb,
            transaction_type: TransactionType::Withdrawal,
            status: TransactionStatus::Settled,
            amount: 2000,
            pool: Some("self".into()),
            direction: crate::domain::transaction::TransactionDirection::Outbound,
            source_ifsc: None,
            source_account: None,
            gateway_ref: Some("payout-1".into()),
            timeout_seconds: None,
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: None,
            tb_transfer_id: 0,
            idempotency_key: Some("k-1".into()),
            correlation_id: None,
            reverses_transaction_id: None,
            destination_ifsc: Some("HDFC0001234".into()),
            destination_account_masked: Some("XXXXXX1234".into()),
            destination_vpa: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    /// The request that made `withdrawal_row`.
    fn same_request() -> NewWithdrawal<'static> {
        NewWithdrawal {
            amount: 2000,
            destination: Destination::parse(Some("HDFC0001234"), Some("XXXXXX1234"), None).unwrap(),
            idempotency_key: Some("k-1"),
            ..NewWithdrawal::default()
        }
    }

    fn replay_pb(
        existing: &TransactionRecord,
        request: &NewWithdrawal<'_>,
    ) -> Result<WithdrawalResult, AppError> {
        replay(existing, AccountKind::Pb, ACCOUNT, Some("self"), request, "k-1")
    }

    fn conflict(result: Result<WithdrawalResult, AppError>) -> String {
        match result {
            Err(AppError::IdempotencyKeyConflict(message)) => message,
            other => panic!("expected IdempotencyKeyConflict, got {other:?}"),
        }
    }

    #[test]
    fn the_same_request_replays_the_first_withdrawal() {
        let replayed = replay_pb(&withdrawal_row(), &same_request()).unwrap();
        assert_eq!(replayed.withdrawal_id, WITHDRAWAL);
        assert_eq!(replayed.status, TransactionStatus::Settled);
    }

    #[test]
    fn pending_the_timeout_and_the_payout_reference_are_not_compared() {
        let request = NewWithdrawal {
            pending: true,
            timeout_seconds: Some(60),
            gateway_ref: Some("payout-2"),
            ..same_request()
        };
        assert!(replay_pb(&withdrawal_row(), &request).is_ok());
    }

    #[test]
    fn a_different_amount_conflicts() {
        let request = NewWithdrawal {
            amount: 2500,
            ..same_request()
        };
        let message = conflict(replay_pb(&withdrawal_row(), &request));
        assert!(message.contains("amount differs"), "{message}");
    }

    #[test]
    fn a_different_destination_conflicts() {
        let request = NewWithdrawal {
            destination: Destination::parse(None, None, Some("holder@okbank")).unwrap(),
            ..same_request()
        };
        let message = conflict(replay_pb(&withdrawal_row(), &request));
        assert!(message.contains("destination differs"), "{message}");
    }

    #[test]
    fn a_key_another_operation_used_conflicts() {
        let deposit = TransactionRecord {
            transaction_type: TransactionType::Deposit,
            direction: crate::domain::transaction::TransactionDirection::Inbound,
            destination_ifsc: None,
            destination_account_masked: None,
            ..withdrawal_row()
        };
        let request = NewWithdrawal {
            destination: Destination::default(),
            ..same_request()
        };
        let message = conflict(replay_pb(&deposit, &request));
        assert!(message.contains("operation differs"), "{message}");
    }

    #[test]
    fn a_withdrawal_made_before_destinations_replays_a_request_without_one() {
        let older = TransactionRecord {
            destination_ifsc: None,
            destination_account_masked: None,
            ..withdrawal_row()
        };
        let request = NewWithdrawal {
            destination: Destination::default(),
            ..same_request()
        };
        assert!(replay_pb(&older, &request).is_ok());
    }

    #[test]
    fn a_normal_account_withdrawal_has_no_pool() {
        let row = TransactionRecord {
            account_kind: AccountKind::Normal,
            pool: None,
            ..withdrawal_row()
        };
        assert!(replay(&row, AccountKind::Normal, ACCOUNT, None, &same_request(), "k-1").is_ok());
    }

    #[test]
    fn a_result_shows_the_row() {
        let result = WithdrawalResult::from(&withdrawal_row());
        assert_eq!(result.withdrawal_id, WITHDRAWAL);
        assert_eq!(result.account_id, ACCOUNT);
        assert_eq!(result.amount, 2000);
        assert_eq!(result.status, TransactionStatus::Settled);
        assert_eq!(result.gateway_ref.as_deref(), Some("payout-1"));
        assert_eq!(result.destination_ifsc.as_deref(), Some("HDFC0001234"));
        assert_eq!(result.destination_account_masked.as_deref(), Some("XXXXXX1234"));
        assert_eq!(result.destination_vpa, None);
    }

    #[test]
    fn withdrawing_at_once_has_no_timeout_whatever_was_sent() {
        assert_eq!(hold_timeout(false, Some(60), 1800).unwrap(), None);
    }

    #[test]
    fn a_hold_takes_the_requested_timeout_or_the_default() {
        assert_eq!(hold_timeout(true, Some(60), 1800).unwrap(), Some(60));
        assert_eq!(hold_timeout(true, None, 1800).unwrap(), Some(1800));
    }

    #[test]
    fn a_hold_with_a_zero_timeout_is_refused() {
        assert!(matches!(
            hold_timeout(true, Some(0), 1800),
            Err(AppError::Validation(message)) if message.contains("timeout_seconds")
        ));
    }
}
```

In `crates/pba_service/src/service.rs`, after `pub mod transfer_service;` (the last line) add `pub mod withdrawal_common;`.

- [ ] **Step 2: Run them to see them fail**

Run: `pbx 'cargo test -p pba-service --bin pba-service destination withdrawal_common'`
Expected: compile errors: no `Destination` in `domain::destination`; no `NewWithdrawal`, `WithdrawalResult`, `replay`, `hold_timeout`, `Uuid`, `TransactionRecord` … in `service::withdrawal_common`; no fields `destination_ifsc`, `destination_account_masked`, `destination_vpa` on `TransactionRecord`.

- [ ] **Step 3: The migration, the record and the repository**

Create `crates/pba_service/src/db/migrations/20261211000002_withdrawal_destination.sql` by hand (the repo numbers migrations by date and a six-digit sequence; the stack plan reserves this version):

```sql
-- Where a withdrawal pays out: an IFSC with a masked account number, and/or a
-- VPA. Stored for reconciliation and never interpreted; the payout reference
-- stays in gateway_ref. NULL on every other row and on older withdrawals.
--
-- See docs/superpowers/specs/2026-12-10-refunds-payouts-account-status-design.md (C5).

ALTER TABLE transactions
    ADD COLUMN destination_ifsc           TEXT NULL,
    ADD COLUMN destination_account_masked TEXT NULL,
    ADD COLUMN destination_vpa            TEXT NULL;
```

PR 3's `build.rs` makes cargo embed it on the next build.

In `crates/pba_service/src/domain/transaction.rs`:

1. In `TransactionRecord`, after `pub reverses_transaction_id: Option<Uuid>,` (line 130) add:

```rust
    /// Where a withdrawal pays out, as its caller gave it: an IFSC with a
    /// masked account number, and/or a VPA. `None` on every other row.
    pub destination_ifsc: Option<String>,
    pub destination_account_masked: Option<String>,
    pub destination_vpa: Option<String>,
```

2. In `mod tests`, `make`, after `reverses_transaction_id: reverses,` (line 197) add:

```rust
            destination_ifsc: None,
            destination_account_masked: None,
            destination_vpa: None,
```

In `crates/pba_service/src/repository/transaction_repo.rs`:

1. After `use crate::error::AppError;` (line 8) add `use crate::domain::destination::Destination;` (then let `just fmt` order the imports).
2. In `struct TransactionRow`, after `reverses_transaction_id: Option<Uuid>,` (line 83) add:

```rust
    destination_ifsc: Option<String>,
    destination_account_masked: Option<String>,
    destination_vpa: Option<String>,
```

3. In `into_domain`, after `reverses_transaction_id: self.reverses_transaction_id,` (line 113) add:

```rust
            destination_ifsc: self.destination_ifsc,
            destination_account_masked: self.destination_account_masked,
            destination_vpa: self.destination_vpa,
```

4. Replace every occurrence of `reverses_transaction_id, created_at, updated_at` in the file with `reverses_transaction_id, destination_ifsc, destination_account_masked, destination_vpa, created_at, updated_at` (an editor's replace-all; the text is the end of every SELECT and RETURNING list, the constant `FIND_BY_IDEMPOTENCY_KEY_SQL` and the `format!` in `lock_pending_group_in_tx` included). Check:

```bash
grep -c 'reverses_transaction_id, created_at, updated_at' crates/pba_service/src/repository/transaction_repo.rs
grep -c 'reverses_transaction_id, destination_ifsc, destination_account_masked, destination_vpa, created_at, updated_at' crates/pba_service/src/repository/transaction_repo.rs
```

Expected: `0`, then the count Task 0 Step 2 noted. The INSERT's own column list doesn't change: the setter below writes the destination (D12).

5. After `update_tb_transfer_id_in_tx` (ends line 211) add:

```rust

    /// Records where the withdrawal `id` pays out, inside `tx`, right after
    /// its insert. Stored for reconciliation; no rule reads it back.
    // Called from the next commit, which removes this attribute.
    #[allow(dead_code)]
    pub async fn set_destination_in_tx(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        id: Uuid,
        destination: &Destination,
    ) -> Result<(), AppError> {
        sqlx::query(
            r#"UPDATE transactions
               SET destination_ifsc = $2, destination_account_masked = $3,
                   destination_vpa = $4, updated_at = now()
               WHERE id = $1"#,
        )
        .bind(id)
        .bind(destination.ifsc_str())
        .bind(destination.account_masked.as_deref())
        .bind(destination.vpa.as_deref())
        .execute(tx.as_mut())
        .await?;
        Ok(())
    }
```

- [ ] **Step 4: The destination type and the shared module**

In `crates/pba_service/src/domain/destination.rs`, between the module doc and `#[cfg(test)]`, add:

```rust

// Parsed from the next commit, which removes this attribute.
#![allow(dead_code)]

use crate::domain::banking::Ifsc;

/// The longest masked account number accepted.
const MAX_ACCOUNT_MASKED_CHARS: usize = 20;
/// The longest VPA accepted.
const MAX_VPA_CHARS: usize = 255;

/// Where a withdrawal pays out. Every part is optional; an empty destination
/// records nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Destination {
    pub ifsc: Option<Ifsc>,
    /// The bank account number, masked by the caller.
    pub account_masked: Option<String>,
    pub vpa: Option<String>,
}

impl Destination {
    /// Validates the three optional request fields; the error names the field
    /// at fault. A blank field counts as not given. The IFSC must be well
    /// formed, and it goes with a masked account number: both or neither. The
    /// masked account number is at most 20 characters. A VPA is a name and a
    /// handle joined by one `@`, at most 255 characters, and may come with a
    /// bank account.
    pub fn parse(
        ifsc: Option<&str>,
        account_masked: Option<&str>,
        vpa: Option<&str>,
    ) -> Result<Self, String> {
        let ifsc = given(ifsc)
            .map(|ifsc| Ifsc::parse(ifsc).map_err(|e| format!("destination_ifsc: {e}")))
            .transpose()?;
        let account_masked = given(account_masked).map(account_masked_of).transpose()?;
        if ifsc.is_some() != account_masked.is_some() {
            return Err("destination_ifsc and destination_account_masked go together: \
                        give both or neither"
                .to_string());
        }
        let vpa = given(vpa).map(vpa_of).transpose()?;
        Ok(Self {
            ifsc,
            account_masked,
            vpa,
        })
    }

    /// No destination was given.
    pub fn is_empty(&self) -> bool {
        self.ifsc.is_none() && self.account_masked.is_none() && self.vpa.is_none()
    }

    pub fn ifsc_str(&self) -> Option<&str> {
        self.ifsc.as_ref().map(Ifsc::as_str)
    }
}

/// A field the caller filled in, trimmed; `None` when absent or blank.
fn given(field: Option<&str>) -> Option<&str> {
    field.map(str::trim).filter(|f| !f.is_empty())
}

fn account_masked_of(account: &str) -> Result<String, String> {
    if account.chars().count() > MAX_ACCOUNT_MASKED_CHARS {
        return Err(format!(
            "destination_account_masked must be at most {MAX_ACCOUNT_MASKED_CHARS} characters"
        ));
    }
    Ok(account.to_string())
}

fn vpa_of(vpa: &str) -> Result<String, String> {
    let well_formed = matches!(
        vpa.split_once('@'),
        Some((name, handle)) if !name.is_empty() && !handle.is_empty() && !handle.contains('@')
    );
    if !well_formed || vpa.chars().count() > MAX_VPA_CHARS {
        return Err(format!(
            "destination_vpa must be a name and a handle joined by one @, \
             at most {MAX_VPA_CHARS} characters"
        ));
    }
    Ok(vpa.to_string())
}
```

The inner attribute must come before any item, right after the module doc. If rustfmt or the compiler complains about its place, put it on the first line after the `//!` block, as written.

In `crates/pba_service/src/service/withdrawal_common.rs`, between the module doc and `#[cfg(test)]`, add:

```rust

// Called from the next commit, which removes this attribute.
#![allow(dead_code)]

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::domain::account_kind::AccountKind;
use crate::domain::destination::Destination;
use crate::domain::transaction::{TransactionRecord, TransactionStatus, TransactionType};
use crate::error::AppError;
use crate::service::idempotency::{check_replay, ReplayFingerprint};

/// One withdrawal a caller asks for, from a PB account's self pool or a
/// normal account.
#[derive(Debug, Clone, Default)]
pub struct NewWithdrawal<'a> {
    pub amount: u64,
    /// Place a hold instead of withdrawing at once.
    pub pending: bool,
    /// The hold's timeout in seconds; the service's default when `None`.
    /// Ignored unless `pending`.
    pub timeout_seconds: Option<u32>,
    pub destination: Destination,
    /// The caller's payout reference.
    pub gateway_ref: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
}

/// A withdrawal as the API and the admin return it.
#[derive(Debug, Clone, PartialEq)]
pub struct WithdrawalResult {
    pub withdrawal_id: Uuid,
    pub account_id: Uuid,
    pub amount: u64,
    /// `pending`, `settled` or `voided`.
    pub status: TransactionStatus,
    pub gateway_ref: Option<String>,
    pub destination_ifsc: Option<String>,
    pub destination_account_masked: Option<String>,
    pub destination_vpa: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl From<&TransactionRecord> for WithdrawalResult {
    fn from(row: &TransactionRecord) -> Self {
        Self {
            withdrawal_id: row.id,
            account_id: row.account_id,
            amount: row.amount,
            status: row.status,
            gateway_ref: row.gateway_ref.clone(),
            destination_ifsc: row.destination_ifsc.clone(),
            destination_account_masked: row.destination_account_masked.clone(),
            destination_vpa: row.destination_vpa.clone(),
            created_at: row.created_at,
        }
    }
}

/// The timeout a withdrawal's hold gets: `None` when withdrawing at once,
/// whatever was sent; for a hold, the requested one or `default_seconds`.
/// Zero is refused: TigerBeetle would keep the hold forever, and the row's
/// check constraint refuses it.
pub fn hold_timeout(
    pending: bool,
    requested: Option<u32>,
    default_seconds: u32,
) -> Result<Option<u32>, AppError> {
    if !pending {
        return Ok(None);
    }
    match requested.unwrap_or(default_seconds) {
        0 => Err(AppError::Validation(
            "timeout_seconds must be at least 1".to_string(),
        )),
        seconds => Ok(Some(seconds)),
    }
}

/// Returns the withdrawal an idempotency key already made, if `request`
/// matches it: the same account, amount and destination (and pool, `self`
/// for a PB account). `pending`, the timeout and `gateway_ref` are not
/// compared. A key another operation used (a deposit, a payment …) differs
/// by its type. Anything else is `IdempotencyKeyConflict`, naming the field.
pub fn replay(
    existing: &TransactionRecord,
    account_kind: AccountKind,
    account_id: Uuid,
    pool: Option<&str>,
    request: &NewWithdrawal<'_>,
    key: &str,
) -> Result<WithdrawalResult, AppError> {
    check_replay(
        &stored_fingerprint(existing),
        &requested_fingerprint(account_kind, account_id, pool, request),
        key,
    )?;
    Ok(WithdrawalResult::from(existing))
}

/// What the row an idempotency key already made was, for the replay check.
fn stored_fingerprint(row: &TransactionRecord) -> ReplayFingerprint {
    ReplayFingerprint {
        transaction_type: row.transaction_type,
        account_kind: row.account_kind,
        account_id: row.account_id,
        reference: row.reverses_transaction_id,
        amount: row.amount,
        extra: vec![
            ("pool", row.pool.clone().unwrap_or_default()),
            (
                "destination",
                destination_key(
                    row.destination_ifsc.as_deref(),
                    row.destination_account_masked.as_deref(),
                    row.destination_vpa.as_deref(),
                ),
            ),
        ],
    }
}

/// What a withdrawal request is, for the replay check.
fn requested_fingerprint(
    account_kind: AccountKind,
    account_id: Uuid,
    pool: Option<&str>,
    request: &NewWithdrawal<'_>,
) -> ReplayFingerprint {
    let destination = &request.destination;
    ReplayFingerprint {
        transaction_type: TransactionType::Withdrawal,
        account_kind,
        account_id,
        reference: None,
        amount: request.amount,
        extra: vec![
            ("pool", pool.unwrap_or_default().to_string()),
            (
                "destination",
                destination_key(
                    destination.ifsc_str(),
                    destination.account_masked.as_deref(),
                    destination.vpa.as_deref(),
                ),
            ),
        ],
    }
}

/// One string for a destination, so the replay check compares it as a whole.
fn destination_key(ifsc: Option<&str>, account_masked: Option<&str>, vpa: Option<&str>) -> String {
    format!(
        "{}|{}|{}",
        ifsc.unwrap_or_default(),
        account_masked.unwrap_or_default(),
        vpa.unwrap_or_default()
    )
}
```

- [ ] **Step 5: The other `TransactionRecord` literals**

Each full `TransactionRecord { … }` literal gets the three fields after its `reverses_transaction_id: …,` line:

```rust
            destination_ifsc: None,
            destination_account_masked: None,
            destination_vpa: None,
```

The literals (Task 0 Step 2 listed them): `service/idempotency.rs` (`row`, after `reverses_transaction_id: reverses,`, line 231), `service/pending_timeout.rs` (`pending`, after `reverses_transaction_id: None,`, line 254), `service/reversal.rs` (`reversal`, PR 3), `service/deposit_refund.rs` (`deposit`, PR 4) and `admin/handlers.rs` (`row` in `mod tests`, PR 4). Literals that end with `..other` need nothing.

- [ ] **Step 6: Run the unit tests**

Run: `pbx 'cargo test -p pba-service --bin pba-service'`
Expected: all pass, the 9 destination and 11 shared-module tests included. A missed literal is a compile error E0063 naming the file: add the three fields there.

- [ ] **Step 7: Format and lint**

Run: `pbx 'just fmt && just lint'`
Expected: clean. If clippy reports an item of `destination.rs`, `withdrawal_common.rs` or the new `TransactionRecord` fields as never used, add `#[allow(dead_code)]` to it with the same comment, and remove it with the others in Task 2.

- [ ] **Step 8: Check the migration and the SELECT lists against the stack**

Run the e2e sequence (see Commands) with `--name "[Ww]ithdraw"`.
Expected: all existing withdrawal scenarios pass. They insert rows (the `RETURNING` list) and read them back; a list missing a new column fails with "no column found", and a migration that didn't run with "column … does not exist".

- [ ] **Step 9: Commit**

```bash
git add crates/pba_service/src/db/migrations/20261211000002_withdrawal_destination.sql \
        crates/pba_service/src/domain/destination.rs \
        crates/pba_service/src/domain.rs \
        crates/pba_service/src/domain/transaction.rs \
        crates/pba_service/src/repository/transaction_repo.rs \
        crates/pba_service/src/service/withdrawal_common.rs \
        crates/pba_service/src/service.rs \
        crates/pba_service/src/service/idempotency.rs \
        crates/pba_service/src/service/pending_timeout.rs \
        crates/pba_service/src/service/reversal.rs \
        crates/pba_service/src/service/deposit_refund.rs \
        crates/pba_service/src/admin/handlers.rs
git commit -m "feat(db): store withdrawal destination"
```

---

### Task 2: Two-phase PB withdrawal

Three commits: the service, model, API and README; the regenerated SDK; the e2e steps and scenarios. The steps call the new SDK operations, so they can't compile before the SDK is regenerated. They are still written first: regenerate the SDK locally, watch the scenarios fail against a server with no new code, then write the service. The commits are carved from the working tree by staging explicit paths.

**Files:**
- Modify: `model/withdrawal.smithy` (`WithdrawFromPBAccount`, lines 4-32; append), `model/main.smithy:25`
- Regenerate: `crates/pba_client/`, `crates/pba_service/src/api/openapi.json`
- Modify: `crates/pba_service/tests/e2e.rs` (after `PbaError`, line 131; World fields before `db`, line 107; `Default` before `db: None`)
- Modify: `crates/pba_service/tests/steps/withdrawal_steps.rs` (imports, line 1; append)
- Modify: `crates/pba_service/tests/steps/hold_steps.rs` (`hold_rows_filter`, lines 61-80; the three regexes at lines 108, 117, 123)
- Modify: `crates/pba_service/tests/features/withdrawals.feature` (append)
- Modify: `crates/pba_service/src/domain/transaction.rs` (after `is_deposit_refund`, PR 4; tests)
- Modify: `crates/pba_service/src/domain/destination.rs`, `src/service/withdrawal_common.rs`, `src/repository/transaction_repo.rs` (remove the allows)
- Modify: `crates/pba_service/src/service/withdrawal_common.rs` (imports; async flow)
- Modify: `crates/pba_service/src/service/pb_withdrawal_service.rs` (rewrite)
- Modify: `crates/pba_service/src/service/pending_timeout.rs:12-16, 77-79, 92`, `src/repository/transaction_repo.rs` (`lock_pending_group_in_tx` doc)
- Modify: `crates/pba_service/src/main.rs` (`PbWithdrawalService::new(…)`)
- Modify: `crates/pba_service/src/api/dto.rs:131-146` (and a new `mod tests` at the end)
- Modify: `crates/pba_service/src/api/handlers/pb.rs` (`withdraw`, lines 273-296)
- Modify: `crates/pba_service/src/api/routes.rs` (after lines 65-68)
- Modify: `crates/pba_service/src/admin/handlers.rs` (`process_withdrawal`)
- Modify: `README.md`

- [ ] **Step 1: Add the operations and the response mixin to the model**

In `model/withdrawal.smithy`, replace the operation `WithdrawFromPBAccount` (lines 4-32, its doc comment included) with:

```smithy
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
/// within `timeout_seconds` (default: the service's pending timeout) expires
/// and is voided.
///
/// The destination fields record where the money goes; PBA stores and
/// returns them and moves no real money. Put the payout reference in
/// `gateway_ref`. Repeating a request with the same `idempotency_key`
/// returns the first withdrawal; the same key with a different amount or
/// destination returns IdempotencyKeyConflict.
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

        /// Place a hold instead of withdrawing at once.
        pending: Boolean

        /// Seconds before a hold expires; at least 1. Only with `pending`.
        timeout_seconds: Integer

        /// IFSC of the bank account the money goes to. Give it with
        /// `destination_account_masked`.
        destination_ifsc: String

        /// That bank account's number, masked (at most 20 characters).
        destination_account_masked: String

        /// The VPA the money goes to (`name@handle`).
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
```

The deprecated `Withdraw` operation below it stays as it is. Append to the file:

```smithy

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
```

In `model/main.smithy`, after `WithdrawFromPBAccount` (line 25) add:

```smithy
        PostPBAccountWithdrawal
        VoidPBAccountWithdrawal
```

Run (host, repo root): `just smithy-validate`
Expected: no errors.

- [ ] **Step 2: Regenerate the SDK (not committed yet)**

Run (host): `just smithy-build`, then the orphan check from Commands; delete what it lists.
Run: `git status --short crates/pba_client crates/pba_service/src/api/openapi.json`
Expected: new `post_pb_account_withdrawal` and `void_pb_account_withdrawal` operation modules, a changed `withdraw_from_pb_account` output, and `openapi.json` changed.

- [ ] **Step 3: Add the World fields and the steps**

In `crates/pba_service/tests/e2e.rs`:

1. After `pub struct PbaError { … }` (ends line 131) add:

```rust

/// A withdrawal as a withdrawal operation returned it (PB or normal account).
#[derive(Debug, Clone)]
pub struct WithdrawalSeen {
    pub id: String,
    pub status: String,
    pub amount: i64,
    pub ifsc: Option<String>,
    pub account: Option<String>,
    pub vpa: Option<String>,
}
```

2. Before the field `db: Option<sqlx::PgPool>,` and its doc comment (`/// Connection to the e2e database, opened on first use by steps that`) add:

```rust
    /// Last withdrawal a withdrawal step got back, and the id of the one
    /// before it (to compare a replay)
    last_withdrawal: Option<WithdrawalSeen>,
    previous_withdrawal_id: Option<String>,
```

3. In `Default`, before `db: None,` add:

```rust
            last_withdrawal: None,
            previous_withdrawal_id: None,
```

In `crates/pba_service/tests/steps/withdrawal_steps.rs`, replace the first line `use cucumber::{then, when};` with:

```rust
//! Withdrawal steps. The first ones go through the legacy `Withdraw`
//! operation and record the amount; the ones from "Two-phase withdrawals"
//! on go through the PB and normal-account withdrawal operations and record
//! the withdrawal (`world.last_withdrawal`) or the error.

use cucumber::{then, when};
```

and append:

```rust

// ── Two-phase withdrawals ──

/// One withdrawal a step asks for.
#[derive(Debug, Clone, Default)]
struct Ask {
    amount: i64,
    pending: bool,
    timeout_seconds: Option<i32>,
    idempotency_key: Option<String>,
    ifsc: Option<String>,
    account: Option<String>,
    vpa: Option<String>,
}

impl Ask {
    fn now(amount: i64) -> Self {
        Self {
            amount,
            ..Self::default()
        }
    }

    fn hold(amount: i64) -> Self {
        Self {
            amount,
            pending: true,
            ..Self::default()
        }
    }
}

/// A withdrawal as any withdrawal operation's output shows it.
macro_rules! seen {
    ($out:expr) => {
        crate::WithdrawalSeen {
            id: $out.withdrawal_id().to_string(),
            status: $out.status().to_string(),
            amount: $out.amount(),
            ifsc: $out.destination_ifsc().map(str::to_string),
            account: $out.destination_account_masked().map(str::to_string),
            vpa: $out.destination_vpa().map(str::to_string),
        }
    };
}

/// Records what a withdrawal step got back: the withdrawal, or the error.
fn record(world: &mut PbaWorld, result: Result<crate::WithdrawalSeen, crate::PbaError>) {
    match result {
        Ok(seen) => {
            world.previous_withdrawal_id = world.last_withdrawal.as_ref().map(|w| w.id.clone());
            world.last_withdrawal = Some(seen);
            world.last_error = None;
        }
        Err(err) => world.last_error = Some(err),
    }
}

fn pb_id(world: &PbaWorld) -> String {
    world.account_id.clone().expect("No PB account ID")
}

fn normal_id(world: &PbaWorld) -> String {
    world
        .last_normal_account_id
        .clone()
        .expect("No normal account ID")
}

fn withdrawal_id(world: &PbaWorld) -> String {
    world
        .last_withdrawal
        .as_ref()
        .map(|w| w.id.clone())
        .expect("No withdrawal recorded")
}

fn last_withdrawal(world: &PbaWorld) -> &crate::WithdrawalSeen {
    assert!(
        world.last_error.is_none(),
        "the withdrawal failed: {:?}",
        world.last_error
    );
    world.last_withdrawal.as_ref().expect("No withdrawal recorded")
}

async fn withdraw_pb(world: &mut PbaWorld, ask: Ask) {
    let result = world
        .client
        .withdraw_from_pb_account()
        .account_id(pb_id(world))
        .amount(ask.amount)
        .pending(ask.pending)
        .set_timeout_seconds(ask.timeout_seconds)
        .set_idempotency_key(ask.idempotency_key)
        .set_destination_ifsc(ask.ifsc)
        .set_destination_account_masked(ask.account)
        .set_destination_vpa(ask.vpa)
        .send()
        .await
        .map(|out| seen!(out))
        .map_err(|e| crate::pba_error(&e));
    record(world, result);
}

/// Posts or voids the last withdrawal through the PB routes, on the PB
/// account `account`.
async fn resolve_pb(world: &mut PbaWorld, action: &str, account: String) {
    let client = world.client.clone();
    let withdrawal = withdrawal_id(world);
    let result = if action == "post" {
        client
            .post_pb_account_withdrawal()
            .account_id(account)
            .withdrawal_id(withdrawal)
            .send()
            .await
            .map(|out| seen!(out))
            .map_err(|e| crate::pba_error(&e))
    } else {
        client
            .void_pb_account_withdrawal()
            .account_id(account)
            .withdrawal_id(withdrawal)
            .send()
            .await
            .map(|out| seen!(out))
            .map_err(|e| crate::pba_error(&e))
    };
    record(world, result);
}

#[when(regex = r"^I (?:attempt to )?withdraw (\d+) paisa from the PB account$")]
async fn withdraw_from_pb(world: &mut PbaWorld, amount: i64) {
    withdraw_pb(world, Ask::now(amount)).await;
}

#[when(regex = r#"^I withdraw (\d+) paisa from the PB account with idempotency key "([^"]*)"$"#)]
async fn withdraw_from_pb_with_key(world: &mut PbaWorld, amount: i64, key: String) {
    let ask = Ask {
        idempotency_key: Some(key),
        ..Ask::now(amount)
    };
    withdraw_pb(world, ask).await;
}

#[when(
    regex = r#"^I (?:attempt to )?withdraw (\d+) paisa from the PB account to IFSC "([^"]*)" account "([^"]*)"$"#
)]
async fn withdraw_from_pb_to_bank(world: &mut PbaWorld, amount: i64, ifsc: String, account: String) {
    let ask = Ask {
        ifsc: Some(ifsc),
        account: Some(account),
        ..Ask::now(amount)
    };
    withdraw_pb(world, ask).await;
}

#[when(
    regex = r#"^I withdraw (\d+) paisa from the PB account to IFSC "([^"]*)" account "([^"]*)" with idempotency key "([^"]*)"$"#
)]
async fn withdraw_from_pb_to_bank_with_key(
    world: &mut PbaWorld,
    amount: i64,
    ifsc: String,
    account: String,
    key: String,
) {
    let ask = Ask {
        ifsc: Some(ifsc),
        account: Some(account),
        idempotency_key: Some(key),
        ..Ask::now(amount)
    };
    withdraw_pb(world, ask).await;
}

#[when(regex = r"^I (?:attempt to )?place a hold to withdraw (\d+) paisa from the PB account$")]
async fn hold_from_pb(world: &mut PbaWorld, amount: i64) {
    withdraw_pb(world, Ask::hold(amount)).await;
}

#[when(
    regex = r"^I place a hold to withdraw (\d+) paisa from the PB account with timeout (\d+) seconds?$"
)]
async fn hold_from_pb_with_timeout(world: &mut PbaWorld, amount: i64, timeout_seconds: i32) {
    let ask = Ask {
        timeout_seconds: Some(timeout_seconds),
        ..Ask::hold(amount)
    };
    withdraw_pb(world, ask).await;
}

#[when(
    regex = r#"^I (?:attempt to )?place a hold to withdraw (\d+) paisa from the PB account to VPA "([^"]*)"$"#
)]
async fn hold_from_pb_to_vpa(world: &mut PbaWorld, amount: i64, vpa: String) {
    let ask = Ask {
        vpa: Some(vpa),
        ..Ask::hold(amount)
    };
    withdraw_pb(world, ask).await;
}

#[when(regex = r"^I (?:attempt to )?(post|void) the PB withdrawal$")]
async fn resolve_pb_withdrawal(world: &mut PbaWorld, action: String) {
    let account = pb_id(world);
    resolve_pb(world, &action, account).await;
}

#[when("I attempt to post the last deposit as a PB withdrawal")]
async fn post_deposit_as_pb_withdrawal(world: &mut PbaWorld) {
    let deposit = world.last_deposit_id.clone().expect("No deposit recorded");
    let result = world
        .client
        .post_pb_account_withdrawal()
        .account_id(pb_id(world))
        .withdrawal_id(deposit)
        .send()
        .await
        .map(|out| seen!(out))
        .map_err(|e| crate::pba_error(&e));
    record(world, result);
}

#[then(regex = r#"^the withdrawal is "([^"]*)"$"#)]
async fn withdrawal_is(world: &mut PbaWorld, expected: String) {
    let seen = last_withdrawal(world);
    assert!(!seen.id.is_empty(), "the withdrawal has no id: {seen:?}");
    assert_eq!(seen.status, expected, "{seen:?}");
}

#[then(regex = r#"^the withdrawal's destination is IFSC "([^"]*)" account "([^"]*)"$"#)]
async fn destination_is_bank(world: &mut PbaWorld, ifsc: String, account: String) {
    let seen = last_withdrawal(world);
    assert_eq!(
        (seen.ifsc.as_deref(), seen.account.as_deref(), seen.vpa.as_deref()),
        (Some(ifsc.as_str()), Some(account.as_str()), None),
        "{seen:?}"
    );
}

#[then(regex = r#"^the withdrawal's destination is VPA "([^"]*)"$"#)]
async fn destination_is_vpa(world: &mut PbaWorld, vpa: String) {
    let seen = last_withdrawal(world);
    assert_eq!(
        (seen.ifsc.as_deref(), seen.account.as_deref(), seen.vpa.as_deref()),
        (None, None, Some(vpa.as_str())),
        "{seen:?}"
    );
}

#[then("the withdrawal has no destination")]
async fn no_destination(world: &mut PbaWorld) {
    let seen = last_withdrawal(world);
    assert_eq!(
        (seen.ifsc.as_deref(), seen.account.as_deref(), seen.vpa.as_deref()),
        (None, None, None),
        "{seen:?}"
    );
}

#[then("the replay returned the same withdrawal")]
async fn replay_returned_same_withdrawal(world: &mut PbaWorld) {
    let last = last_withdrawal(world).id.clone();
    assert!(!last.is_empty(), "the withdrawal has no id");
    assert_eq!(
        world.previous_withdrawal_id.as_deref(),
        Some(last.as_str()),
        "the replay made a new withdrawal"
    );
}

#[then(regex = r#"^the (PB|normal) account's transactions include the withdrawal as "([^"]*)"$"#)]
async fn transactions_include_withdrawal(world: &mut PbaWorld, kind: String, status: String) {
    let id = withdrawal_id(world);
    let listed: Vec<pba_client::types::TransactionSummary> = if kind == "PB" {
        world
            .client
            .list_pb_account_transactions()
            .account_id(pb_id(world))
            .send()
            .await
            .expect("Failed to list PB account transactions")
            .transactions()
            .to_vec()
    } else {
        world
            .client
            .list_normal_account_transactions()
            .account_id(normal_id(world))
            .send()
            .await
            .expect("Failed to list normal account transactions")
            .transactions()
            .to_vec()
    };
    let row = listed
        .iter()
        .find(|t| t.id() == id)
        .unwrap_or_else(|| panic!("Withdrawal {id} is not listed"));
    assert_eq!(row.r#type().as_str(), "withdrawal");
    assert_eq!(row.direction().as_str(), "outbound");
    assert_eq!(row.status().as_str(), status);
}
```

`normal_id` and the `normal` branch of the last step serve the normal-account scenarios of Task 3; the list operations already exist, so they compile now.

In `crates/pba_service/tests/steps/hold_steps.rs`:

1. In `hold_rows_filter`, replace the doc comment's middle lines (`/// and value: a deposit is one row, found by id; the legs of a transfer or a` / `/// refund share a correlation_id.`) with:

```rust
/// and value: a deposit or a withdrawal is one row, found by id; the legs of
/// a transfer or a refund share a correlation_id.
```

and after the `"refund" => ( … ),` arm add:

```rust
        "withdrawal" => (
            "id",
            world.last_withdrawal.as_ref().map(|w| w.id.as_str()),
        ),
```

2. In the three regexes of `poller_has_not_recorded_expiry`, `hold_rows_back_to_pending` and `hold_rows_all_have_status`, replace `(deposit|transfer|refund)` with `(deposit|transfer|refund|withdrawal)`.

These existing steps are reused, unchanged: `the withdrawal fails with "…"` and `the withdrawal is successful` (`tests/steps/normal_account_steps.rs`, they read `last_error`); `the error message contains "…"` (`common_steps.rs`); `I wait … seconds for the timeout poller` (`payment_steps.rs`); `the account has … in self-pool and … in others-pool`, `the self contribution should be …`, `the available self should be …`, `the pending debits from self should be …`, `I create a pending deposit of … from IFSC "…" account "…"` (`deposit_steps.rs`); `I pay … with idempotency key "…"`, `I attempt to pay …`, `the payment should be rejected as insufficient funds` (`payment_steps.rs`); the status steps of `account_status_steps.rs`.

- [ ] **Step 4: Write the failing scenarios**

Append to `crates/pba_service/tests/features/withdrawals.feature`:

```gherkin

  # Two-phase withdrawals through WithdrawFromPBAccount. A hold reserves the
  # money until it is posted (the payout succeeded) or voided (it failed).

  @api
  Scenario: A withdrawal returns its id and status, and is listed with the account's transactions
    Given a "health" account exists for holder "wd-ada-01" with origin IFSC "HDFC0051001" and account number "9051001001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 2000 paisa from the PB account
    Then the withdrawal is "settled"
    And the withdrawal has no destination
    And the PB account's transactions include the withdrawal as "settled"
    And the self contribution should be 3000

  @api
  Scenario: A pending withdrawal holds the money until it is posted
    Given a "health" account exists for holder "wd-ben-01" with origin IFSC "HDFC0051002" and account number "9051002001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 2000 paisa from the PB account
    Then the withdrawal is "pending"
    And the self contribution should be 5000
    And the pending debits from self should be 2000
    And the available self should be 3000
    When I post the PB withdrawal
    Then the withdrawal is "settled"
    And the self contribution should be 3000
    And the pending debits from self should be 0
    And the available self should be 3000
    When I post the PB withdrawal
    Then the withdrawal is "settled"
    When I attempt to void the PB withdrawal
    Then the withdrawal fails with "TransactionNotPending"

  @api
  Scenario: A voided pending withdrawal gives the money back
    Given a "health" account exists for holder "wd-cat-01" with origin IFSC "HDFC0051003" and account number "9051003001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 2000 paisa from the PB account
    And I void the PB withdrawal
    Then the withdrawal is "voided"
    And the self contribution should be 5000
    And the available self should be 5000
    When I void the PB withdrawal
    Then the withdrawal is "voided"
    When I attempt to post the PB withdrawal
    Then the withdrawal fails with "TransactionNotPending"

  @api
  Scenario: A pending withdrawal that times out is voided
    Given a "health" account exists for holder "wd-dan-01" with origin IFSC "HDFC0051004" and account number "9051004001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 2000 paisa from the PB account with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And I attempt to post the PB withdrawal
    Then the withdrawal fails with "TransactionNotPending"
    When I void the PB withdrawal
    Then the withdrawal is "voided"
    And the self contribution should be 5000
    And the available self should be 5000

  @api
  Scenario: The timeout poller records a withdrawal TigerBeetle posted as settled
    Given a "health" account exists for holder "wd-eve-01" with origin IFSC "HDFC0051005" and account number "9051005001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 2000 paisa from the PB account
    And I post the PB withdrawal
    And the withdrawal hold's rows are put back to pending with timeout 1 second
    And I wait 3 seconds for the timeout poller
    Then the withdrawal hold has 1 row, all "settled"
    And the self contribution should be 3000

  @api
  Scenario: A withdrawal stores and returns a bank account destination
    Given a "health" account exists for holder "wd-fay-01" with origin IFSC "HDFC0051006" and account number "9051006001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 paisa from the PB account to IFSC "HDFC0009999" account "XXXXXX1234"
    Then the withdrawal is "settled"
    And the withdrawal's destination is IFSC "HDFC0009999" account "XXXXXX1234"

  @api
  Scenario: A pending withdrawal keeps its VPA destination when posted
    Given a "health" account exists for holder "wd-gus-01" with origin IFSC "HDFC0051007" and account number "9051007001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 1000 paisa from the PB account to VPA "holder@okbank"
    Then the withdrawal's destination is VPA "holder@okbank"
    When I post the PB withdrawal
    Then the withdrawal is "settled"
    And the withdrawal's destination is VPA "holder@okbank"

  @api
  Scenario Outline: A withdrawal with a bad bank account destination is refused: <case>
    Given a "health" account exists for holder "wd-hal-01" with origin IFSC "HDFC0051008" and account number "9051008001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I attempt to withdraw 1000 paisa from the PB account to IFSC "<ifsc>" account "<account>"
    Then the withdrawal fails with "Validation"
    And the error message contains "<field>"
    And the self contribution should be 5000

    Examples:
      | case                         | ifsc        | account                | field                      |
      | a malformed IFSC             | HDFC1234    | XXXXXX1234             | destination_ifsc           |
      | an IFSC with no account      | HDFC0009999 |                        | destination_account_masked |
      | an account number too long   | HDFC0009999 | XXXXXXXXXXXXXXXXX12345 | destination_account_masked |

  @api
  Scenario: A withdrawal with a VPA that has no handle is refused
    Given a "health" account exists for holder "wd-ivy-01" with origin IFSC "HDFC0051009" and account number "9051009001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I attempt to place a hold to withdraw 1000 paisa from the PB account to VPA "holder"
    Then the withdrawal fails with "Validation"
    And the error message contains "destination_vpa"
    And the available self should be 5000

  @api
  Scenario: A withdrawal larger than what the self pool can give now is refused with what is available
    Given a "health" account exists for holder "wd-jay-01" with origin IFSC "HDFC0051010" and account number "9051010001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 4000 paisa from the PB account
    And I attempt to withdraw 2000 paisa from the PB account
    Then the withdrawal fails with "InsufficientFunds"
    And the error message contains "available 1000"
    And the self contribution should be 5000

  @api
  Scenario: A pending withdrawal can't be spent by a payment
    Given a "health" account exists for holder "wd-kit-01" with origin IFSC "HDFC0051011" and account number "9051011001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 4000 paisa from the PB account
    And I attempt to pay 2000 to merchant "HOSP51" with MCC "8062" described as "after a withdrawal hold"
    Then the payment should be rejected as insufficient funds
    And the available self should be 1000

  @api
  Scenario: A replayed withdrawal returns the same withdrawal
    Given a "health" account exists for holder "wd-lou-01" with origin IFSC "HDFC0051012" and account number "9051012001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 paisa from the PB account with idempotency key "wd-key-lou-1"
    And I withdraw 1000 paisa from the PB account with idempotency key "wd-key-lou-1"
    Then the replay returned the same withdrawal
    And the self contribution should be 4000

  @api
  Scenario: A withdrawal with a used idempotency key and a different amount is refused
    Given a "health" account exists for holder "wd-max-01" with origin IFSC "HDFC0051013" and account number "9051013001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 paisa from the PB account with idempotency key "wd-key-max-1"
    And I withdraw 2000 paisa from the PB account with idempotency key "wd-key-max-1"
    Then the withdrawal fails with "IdempotencyKeyConflict"
    And the error message contains "amount differs"
    And the self contribution should be 4000

  @api
  Scenario: A withdrawal with a used idempotency key and a different destination is refused
    Given a "health" account exists for holder "wd-ned-01" with origin IFSC "HDFC0051014" and account number "9051014001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 paisa from the PB account to IFSC "HDFC0009999" account "XXXXXX1234" with idempotency key "wd-key-ned-1"
    And I withdraw 1000 paisa from the PB account to IFSC "ICIC0009999" account "XXXXXX9876" with idempotency key "wd-key-ned-1"
    Then the withdrawal fails with "IdempotencyKeyConflict"
    And the error message contains "destination differs"
    And the self contribution should be 4000

  @api
  Scenario: A withdrawal with an idempotency key a payment used is refused
    Given a "health" account exists for holder "wd-oli-01" with origin IFSC "HDFC0051015" and account number "9051015001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I pay 1000 to merchant "HOSP51" with MCC "8062" described as "keyed payment" with idempotency key "wd-key-oli-1"
    And I withdraw 1000 paisa from the PB account with idempotency key "wd-key-oli-1"
    Then the withdrawal fails with "IdempotencyKeyConflict"
    And the error message contains "operation differs"
    And the self contribution should be 4000

  @api
  Scenario Outline: A withdrawal hold when the PB account is <status>
    Given a "health" account exists for holder "wd-pam-01" with origin IFSC "HDFC0051016" and account number "9051016001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I set the PB account status to "<status>"
    And I attempt to place a hold to withdraw 1000 paisa from the PB account
    Then the operation is <result>

    Examples:
      | status   | result  |
      | active   | allowed |
      | settling | allowed |
      | frozen   | refused |

  @api
  Scenario Outline: Posting a pending withdrawal when the PB account is <status>
    Given a "health" account exists for holder "wd-quy-01" with origin IFSC "HDFC0051017" and account number "9051017001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 1000 paisa from the PB account
    And I set the PB account status to "<status>"
    And I attempt to post the PB withdrawal
    Then the operation is allowed

    Examples:
      | status   |
      | settling |
      | frozen   |

  @api
  Scenario: Posting a pending withdrawal on an account closed before the close rules is refused
    Given a "health" account exists for holder "wd-ray-01" with origin IFSC "HDFC0051018" and account number "9051018001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 1000 paisa from the PB account
    And the PB account's status is set to "closed" directly in the database
    And I attempt to post the PB withdrawal
    Then the operation is refused

  @api
  Scenario: A deposit can't be posted as a withdrawal
    Given a "health" account exists for holder "wd-sue-01" with origin IFSC "HDFC0051019" and account number "9051019001"
    When I create a pending deposit of 5000 from IFSC "HDFC0051019" account "9051019001"
    And I attempt to post the last deposit as a PB withdrawal
    Then the withdrawal fails with "TransactionNotFound"
```

Run the e2e sequence with `--name "[Ww]ithdraw"`.
Expected: the server has no new code. It ignores `pending` and the destination, withdraws at once, returns no `withdrawal_id` or `status` (the SDK reads them as `""`), and has no post or void route (the error kind is `unknown`). So every new scenario that looks at the id, the status, a hold, the destination, post or void, or a key conflict FAILS. The three examples of `A withdrawal hold when the PB account is <status>` and `A pending withdrawal can't be spent by a payment` already pass: a withdrawal made at once gives the same answers there. The existing withdrawal scenarios pass.

- [ ] **Step 5: Write the failing unit tests**

In `crates/pba_service/src/domain/transaction.rs`, `mod tests`, append:

```rust

    #[test]
    fn a_withdrawal_row_is_a_withdrawal_and_nothing_else_is() {
        assert!(make(TransactionType::Withdrawal, None).is_withdrawal());
        for transaction_type in [
            TransactionType::Deposit,
            TransactionType::Payment,
            TransactionType::Transfer,
        ] {
            assert!(
                !make(transaction_type, None).is_withdrawal(),
                "{transaction_type:?}"
            );
        }
    }
```

Append to `crates/pba_service/src/api/dto.rs`:

```rust

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_withdrawal_request_without_the_new_fields_withdraws_at_once() {
        let req: WithdrawalRequest =
            serde_json::from_str(r#"{"amount": 100, "gateway_ref": "payout-1"}"#).unwrap();
        let w = req.to_new_withdrawal().unwrap();
        assert_eq!((w.amount, w.pending, w.timeout_seconds), (100, false, None));
        assert!(w.destination.is_empty());
        assert_eq!(w.gateway_ref, Some("payout-1"));
        assert_eq!(w.idempotency_key, None);
    }

    #[test]
    fn a_withdrawal_request_with_a_bad_destination_is_a_validation_error() {
        let req: WithdrawalRequest =
            serde_json::from_str(r#"{"amount": 100, "destination_vpa": "holder"}"#).unwrap();
        assert!(matches!(
            req.to_new_withdrawal(),
            Err(crate::error::AppError::Validation(message)) if message.contains("destination_vpa")
        ));
    }
}
```

Run: `pbx 'cargo test -p pba-service --bin pba-service withdraw'`
Expected: compile errors: no method `is_withdrawal`; no method `to_new_withdrawal`.

- [ ] **Step 6: Write the service, the API and the wiring**

Remove the three `allow`s Task 1 added:
- `crates/pba_service/src/domain/destination.rs`: the lines `// Parsed from the next commit, which removes this attribute.` and `#![allow(dead_code)]`;
- `crates/pba_service/src/service/withdrawal_common.rs`: the lines `// Called from the next commit, which removes this attribute.` and `#![allow(dead_code)]`;
- `crates/pba_service/src/repository/transaction_repo.rs`, above `set_destination_in_tx`: the lines `// Called from the next commit, which removes this attribute.` and `#[allow(dead_code)]`;

and any other `allow(dead_code)` Task 1 Step 7 had to add.

In `crates/pba_service/src/domain/transaction.rs`, after `is_deposit_refund` (PR 4; it follows `is_deposit`) add:

```rust

    /// A withdrawal: money out of the account to outside PBA, one row with
    /// one TigerBeetle transfer. Posted and voided only through the
    /// withdrawal routes of its account kind.
    pub fn is_withdrawal(&self) -> bool {
        self.transaction_type == TransactionType::Withdrawal
            && self.direction == TransactionDirection::Outbound
    }
```

In `crates/pba_service/src/service/withdrawal_common.rs`:

1. Replace the `use` lines with:

```rust
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::domain::account_kind::AccountKind;
use crate::domain::destination::Destination;
use crate::domain::transaction::{
    TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};
use crate::error::AppError;
use crate::repository::ledger_repo::{LedgerRepo, WITHDRAWAL_SETTLEMENT_TB_ID};
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::hold::{check_row, plan_hold_update, HoldAction, RowCheck};
use crate::service::idempotency::{check_replay, ReplayFingerprint};
```

2. Before `#[cfg(test)]` add:

```rust

/// The account a withdrawal debits.
#[derive(Debug, Clone, Copy)]
pub struct Debit {
    pub account_kind: AccountKind,
    pub account_id: Uuid,
    /// `Some("self")` for a PB account; `None` for a normal account.
    pub pool: Option<&'static str>,
    /// The TigerBeetle account debited: the self pool or the normal account.
    pub tb_account_id: u128,
    /// The TigerBeetle transfer code: 300 (PB) or 310 (normal).
    pub code: u16,
}

/// Refuses a withdrawal larger than what the account can give now: its
/// posted balance minus open holds. TigerBeetle stays the final guard.
pub async fn check_available(ledger: &LedgerRepo, debit: &Debit, amount: u64) -> Result<(), AppError> {
    let available = ledger.get_single_balance(debit.tb_account_id).await?.available();
    if available < amount {
        return Err(AppError::InsufficientFunds {
            requested: amount,
            available,
        });
    }
    Ok(())
}

/// Records a withdrawal: its row, its destination and its TigerBeetle
/// transfer in one PG transaction, then commits. With `timeout` it is a hold
/// (`pending`, `correlation_id` = its id, the pending transfer's id);
/// otherwise it is made at once (`settled`). Any error drops the
/// transaction, which rolls the row back.
pub async fn record_withdrawal(
    ledger: &LedgerRepo,
    transactions: &TransactionRepo,
    debit: &Debit,
    request: &NewWithdrawal<'_>,
    timeout: Option<u32>,
) -> Result<TransactionRecord, AppError> {
    let id = Uuid::now_v7();
    let status = if timeout.is_some() {
        TransactionStatus::Pending
    } else {
        TransactionStatus::Settled
    };
    let mut tx = transactions.pool().begin().await?;
    let row = transactions
        .insert_in_tx(
            &mut tx,
            id,
            debit.account_id,
            debit.account_kind,
            TransactionType::Withdrawal,
            status,
            request.amount,
            debit.pool,
            TransactionDirection::Outbound,
            None,
            None,
            request.gateway_ref,
            timeout,
            None,
            None,
            None,
            None,
            0,
            request.idempotency_key,
            timeout.map(|_| id),
            None,
        )
        .await?;
    let destination = &request.destination;
    if !destination.is_empty() {
        transactions
            .set_destination_in_tx(&mut tx, id, destination)
            .await?;
    }
    let tb_transfer_id = move_money(ledger, debit, request.amount, timeout).await?;
    if let Some(tb_transfer_id) = tb_transfer_id {
        transactions
            .update_tb_transfer_id_in_tx(&mut tx, id, tb_transfer_id)
            .await?;
    }
    tx.commit().await?;
    Ok(TransactionRecord {
        tb_transfer_id: tb_transfer_id.unwrap_or(0),
        destination_ifsc: destination.ifsc_str().map(str::to_string),
        destination_account_masked: destination.account_masked.clone(),
        destination_vpa: destination.vpa.clone(),
        ..row
    })
}

/// Moves the money in TigerBeetle, from the debited account to the
/// withdrawal settlement account: a pending transfer, whose id is returned,
/// when `timeout` is set; a posted one otherwise. An account that holds less
/// is `InsufficientFunds` with what it can give now.
async fn move_money(
    ledger: &LedgerRepo,
    debit: &Debit,
    amount: u64,
    timeout: Option<u32>,
) -> Result<Option<u128>, AppError> {
    let moved = match timeout {
        Some(seconds) => ledger
            .create_pending_transfer(
                debit.tb_account_id,
                WITHDRAWAL_SETTLEMENT_TB_ID,
                amount,
                debit.code,
                seconds,
            )
            .await
            .map(Some),
        None => ledger
            .create_transfer(
                debit.tb_account_id,
                WITHDRAWAL_SETTLEMENT_TB_ID,
                amount,
                debit.code,
            )
            .await
            .map(|()| None),
    };
    match moved {
        Err(AppError::ExceedsBalance) => {
            let available = ledger
                .get_single_balance(debit.tb_account_id)
                .await?
                .available();
            Err(AppError::InsufficientFunds {
                requested: amount,
                available,
            })
        }
        Err(e) => {
            tracing::error!(error = %e, "TigerBeetle refused the withdrawal; rolling back its row");
            Err(e)
        }
        moved => moved,
    }
}

/// Posts or voids the withdrawal `withdrawal_id` of the `account_kind`
/// account `account_id` under a lock on its row, and writes the state
/// TigerBeetle reports.
///
/// The row comes first: a withdrawal already in the asked state answers as
/// it is, and one in the other final state answers `TransactionNotPending`,
/// whatever the account's status now. Only a hold still pending needs
/// `account_allows` (the account's status check, made by the caller before
/// the lock) before TigerBeetle is asked. A row that isn't a withdrawal of
/// this account kind is `TransactionNotFound`.
pub async fn resolve_withdrawal(
    ledger: &LedgerRepo,
    transactions: &TransactionRepo,
    account_kind: AccountKind,
    account_id: Uuid,
    withdrawal_id: Uuid,
    action: HoldAction,
    account_allows: Result<(), AppError>,
) -> Result<WithdrawalResult, AppError> {
    let mut tx = transactions.pool().begin().await?;
    let row = transactions
        .get_by_id_for_update(&mut tx, withdrawal_id, account_id)
        .await?;
    if !row.is_withdrawal() || row.account_kind != account_kind {
        return Err(AppError::TransactionNotFound(withdrawal_id.to_string()));
    }
    let posted = TransactionType::Withdrawal.posted_status();
    let status = match check_row(row.status, action, posted) {
        RowCheck::AlreadyDone => row.status,
        RowCheck::Conflict => {
            return Err(AppError::TransactionNotPending(withdrawal_id.to_string()));
        }
        RowCheck::Pending => {
            account_allows?;
            let resolution = ledger.resolve_hold(row.tb_transfer_id, action).await?;
            let update = plan_hold_update(action, resolution, posted);
            transactions
                .update_status_in_tx(&mut tx, row.id, update.row_status)
                .await?;
            if update.conflict {
                tx.commit().await?;
                return Err(AppError::TransactionNotPending(withdrawal_id.to_string()));
            }
            update.row_status
        }
    };
    tx.commit().await?;
    tracing::info!(
        withdrawal_id = %withdrawal_id,
        account_id = %account_id,
        action = ?action,
        status = status.as_str(),
        "Withdrawal resolved"
    );
    Ok(WithdrawalResult::from(&TransactionRecord { status, ..row }))
}
```

Replace the whole of `crates/pba_service/src/service/pb_withdrawal_service.rs` with:

```rust
//! PB withdrawals: money leaves a PB account's self pool for a bank account
//! outside PBA, at once or behind a hold. Only the self pool can be
//! withdrawn. What PB and normal-account withdrawals share is in
//! `service::withdrawal_common`.

use std::sync::Arc;

use uuid::Uuid;

use crate::domain::account::AccountUse;
use crate::domain::account_kind::AccountKind;
use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::hold::HoldAction;
use crate::service::withdrawal_common::{
    check_available, hold_timeout, record_withdrawal, replay, resolve_withdrawal, Debit,
    NewWithdrawal, WithdrawalResult,
};

/// TigerBeetle transfer code of PB withdrawals, holds and withdrawals made
/// at once alike.
const WITHDRAWAL_TRANSFER_CODE: u16 = 300;
/// PB withdrawals come from the self pool only.
const POOL: &str = "self";

pub struct PbWithdrawalService {
    pub account_repo: Arc<PbAccountRepo>,
    pub ledger_repo: Arc<LedgerRepo>,
    pub transaction_repo: Arc<TransactionRepo>,
    pub default_timeout_seconds: u32,
}

impl PbWithdrawalService {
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

    /// Withdraws `request.amount` from the self pool of `account_id`: at once
    /// (`settled`), or behind a hold (`pending`) when `request.pending`.
    pub async fn withdraw(
        &self,
        account_id: Uuid,
        request: NewWithdrawal<'_>,
    ) -> Result<WithdrawalResult, AppError> {
        let timeout = hold_timeout(
            request.pending,
            request.timeout_seconds,
            self.default_timeout_seconds,
        )?;

        // A key already used replays, whatever the account's status now.
        if let Some(key) = request.idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key(AccountKind::Pb, account_id, key)
                .await?
            {
                return replay(&existing, AccountKind::Pb, account_id, Some(POOL), &request, key);
            }
        }

        let account = self.account_repo.get_account(account_id).await?;
        account
            .status
            .check(account_id, AccountUse::MoneyOut)
            .map_err(AppError::PbAccountNotActive)?;
        let debit = Debit {
            account_kind: AccountKind::Pb,
            account_id,
            pool: Some(POOL),
            tb_account_id: account.tb_self_account_id,
            code: WITHDRAWAL_TRANSFER_CODE,
        };
        check_available(&self.ledger_repo, &debit, request.amount).await?;
        let row = record_withdrawal(
            &self.ledger_repo,
            &self.transaction_repo,
            &debit,
            &request,
            timeout,
        )
        .await?;
        tracing::info!(
            withdrawal_id = %row.id,
            account_id = %account_id,
            amount = row.amount,
            status = row.status.as_str(),
            "PB withdrawal recorded"
        );
        Ok(WithdrawalResult::from(&row))
    }

    pub async fn post_withdrawal(
        &self,
        account_id: Uuid,
        withdrawal_id: Uuid,
    ) -> Result<WithdrawalResult, AppError> {
        self.resolve(account_id, withdrawal_id, HoldAction::Post)
            .await
    }

    pub async fn void_withdrawal(
        &self,
        account_id: Uuid,
        withdrawal_id: Uuid,
    ) -> Result<WithdrawalResult, AppError> {
        self.resolve(account_id, withdrawal_id, HoldAction::Void)
            .await
    }

    /// Posts or voids a PB withdrawal hold. The account is read before the
    /// row lock, so no query needs a second pool connection while the lock
    /// is held; its status counts only while the hold is still pending.
    async fn resolve(
        &self,
        account_id: Uuid,
        withdrawal_id: Uuid,
        action: HoldAction,
    ) -> Result<WithdrawalResult, AppError> {
        let account_allows = self
            .account_repo
            .get_account(account_id)
            .await
            .and_then(|account| {
                account
                    .status
                    .check(account_id, AccountUse::HoldResolution)
                    .map_err(AppError::PbAccountNotActive)
            });
        resolve_withdrawal(
            &self.ledger_repo,
            &self.transaction_repo,
            AccountKind::Pb,
            account_id,
            withdrawal_id,
            action,
            account_allows,
        )
        .await
    }
}
```

In `crates/pba_service/src/main.rs`, in the statement `let pb_withdrawal_service = Arc::new(PbWithdrawalService::new( … ));`, after `Arc::clone(&transaction_repo),` add `config.default_pending_timeout_seconds,`.

In `crates/pba_service/src/api/dto.rs`, replace the `// ── Withdrawal ──` section (lines 131-146: `WithdrawalRequest` and `WithdrawalResponse`) with:

```rust
// ── Withdrawal ──

/// A withdrawal request: PB account (and the legacy `/accounts/{id}/withdrawals`)
/// or normal account. Every field but `amount` is optional, so a request
/// without the new fields withdraws at once, as before.
#[derive(Debug, Deserialize)]
pub struct WithdrawalRequest {
    pub amount: u64,
    pub idempotency_key: Option<String>,
    pub gateway_ref: Option<String>,
    #[serde(default)]
    pub pending: bool,
    pub timeout_seconds: Option<u32>,
    pub destination_ifsc: Option<String>,
    pub destination_account_masked: Option<String>,
    pub destination_vpa: Option<String>,
}

impl WithdrawalRequest {
    /// The withdrawal this request asks for. A malformed destination is a
    /// `ValidationError` naming the field.
    pub fn to_new_withdrawal(
        &self,
    ) -> Result<crate::service::withdrawal_common::NewWithdrawal<'_>, crate::error::AppError> {
        let destination = crate::domain::destination::Destination::parse(
            self.destination_ifsc.as_deref(),
            self.destination_account_masked.as_deref(),
            self.destination_vpa.as_deref(),
        )
        .map_err(crate::error::AppError::Validation)?;
        Ok(crate::service::withdrawal_common::NewWithdrawal {
            amount: self.amount,
            pending: self.pending,
            timeout_seconds: self.timeout_seconds,
            destination,
            gateway_ref: self.gateway_ref.as_deref(),
            idempotency_key: self.idempotency_key.as_deref(),
        })
    }
}

#[derive(Debug, Serialize)]
pub struct WithdrawalResponse {
    pub withdrawal_id: Uuid,
    pub account_id: Uuid,
    pub amount: u64,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gateway_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination_ifsc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination_account_masked: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination_vpa: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl From<crate::service::withdrawal_common::WithdrawalResult> for WithdrawalResponse {
    fn from(r: crate::service::withdrawal_common::WithdrawalResult) -> Self {
        Self {
            withdrawal_id: r.withdrawal_id,
            account_id: r.account_id,
            amount: r.amount,
            status: r.status.as_str().to_string(),
            gateway_ref: r.gateway_ref,
            destination_ifsc: r.destination_ifsc,
            destination_account_masked: r.destination_account_masked,
            destination_vpa: r.destination_vpa,
            created_at: r.created_at,
        }
    }
}
```

(The file names other modules by full path, as its other `From` impls do.)

In `crates/pba_service/src/api/handlers/pb.rs`, replace `withdraw` (lines 273-296) with:

```rust
pub async fn withdraw(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
    Json(req): Json<WithdrawalRequest>,
) -> Result<(axum::http::StatusCode, Json<WithdrawalResponse>), AppError> {
    let result = state
        .pb_withdrawal_service
        .withdraw(account_id, req.to_new_withdrawal()?)
        .await?;
    Ok((axum::http::StatusCode::CREATED, Json(result.into())))
}

pub async fn post_withdrawal(
    State(state): State<AppState>,
    Path((account_id, withdrawal_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<WithdrawalResponse>, AppError> {
    let result = state
        .pb_withdrawal_service
        .post_withdrawal(account_id, withdrawal_id)
        .await?;
    Ok(Json(result.into()))
}

pub async fn void_withdrawal(
    State(state): State<AppState>,
    Path((account_id, withdrawal_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<WithdrawalResponse>, AppError> {
    let result = state
        .pb_withdrawal_service
        .void_withdrawal(account_id, withdrawal_id)
        .await?;
    Ok(Json(result.into()))
}
```

In `crates/pba_service/src/api/routes.rs`, after the `/pb-accounts/{account_id}/withdrawals` route (lines 65-68) add:

```rust
        .route(
            "/pb-accounts/{account_id}/withdrawals/{withdrawal_id}/post",
            post(handlers::pb::post_withdrawal),
        )
        .route(
            "/pb-accounts/{account_id}/withdrawals/{withdrawal_id}/void",
            post(handlers::pb::void_withdrawal),
        )
```

The legacy `/accounts/{account_id}/withdrawals` route keeps `handlers::pb::withdraw`, so it takes the new fields too; it gets no post or void route, like every newer endpoint (`routes.rs:129-132`).

In `crates/pba_service/src/admin/handlers.rs`:

1. After `use crate::AppState;` add `use crate::service::withdrawal_common::NewWithdrawal;`.
2. In `process_withdrawal`, replace

```rust
    match state
        .pb_withdrawal_service
        .withdraw(account_id, form.amount, None, gateway_ref)
        .await
    {
```

with

```rust
    let request = NewWithdrawal {
        amount: form.amount,
        gateway_ref,
        ..NewWithdrawal::default()
    };
    match state
        .pb_withdrawal_service
        .withdraw(account_id, request)
        .await
    {
```

(Task 4 replaces the form.)

Withdrawals now lock their row while they are posted or voided. In `crates/pba_service/src/service/pending_timeout.rs`:

1. Replace the module-doc paragraph (lines 12-16) that starts `//! Only refund post and void lock their rows` with:

```rust
//! Post and void of payment refunds, deposit refunds and withdrawals lock
//! their rows, so such a request makes the poller leave the hold for the
//! next cycle (`SKIP LOCKED`). Deposit and transfer post and void write
//! their rows without a lock: the poller can void such a hold through
//! TigerBeetle while a request is posting it, hear "already posted", and
//! write what the request is about to write.
```

2. In the doc of `expire_hold`, replace `/// the rows alone when a refund request holds them or nothing is pending any` / `/// more.` with `/// the rows alone when a post or void request holds them or nothing is` / `/// pending any more.`
3. In the `tracing::debug!` of `expire_hold`, replace `"Timed-out hold is held by a refund request; next cycle"` with `"Timed-out hold is held by a post or void request; next cycle"`.

In `crates/pba_service/src/repository/transaction_repo.rs`, in the doc of `lock_pending_group_in_tx`, replace `` /// `None`, and the caller should leave the hold for now. Only refund `` through `/// their status.` with:

```rust
    /// `None`, and the caller should leave the hold for now. Post and void of
    /// payment refunds, deposit refunds and withdrawals lock their rows, so
    /// this sees such a request in flight, not a deposit or transfer one.
    /// Returns the rows whatever their status.
```

If PR 4 already reworded these comments (Task 0 Step 2), keep its wording and add "withdrawals" to its list.

- [ ] **Step 7: Run the checks**

Run (stack down): `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean; all pass, the three new unit tests included. The lint passes without the allows: the PB service and the DTO call every item of the shared module and the destination type.

- [ ] **Step 8: Run the scenarios**

Run the e2e sequence with `--name "[Ww]ithdraw"`.
Expected: all 24 new scenarios pass (16 scenarios, and three outlines that expand to eight), and every existing withdrawal scenario still passes: the legacy `Withdraw` operation goes through the same handler and still withdraws at once.

- [ ] **Step 9: Update the README**

In `README.md`, after the row:

```markdown
| `POST` | `/accounts/{id}/withdrawals` | Withdraw from self-pool only |
```

add:

```markdown
| `POST` | `/pb-accounts/{id}/withdrawals` | Withdraw from the self pool, at once or with `pending` behind a hold; stores the destination (IFSC and masked account number, or VPA) |
| `POST` | `/pb-accounts/{id}/withdrawals/{id}/post` | Post a pending PB withdrawal (the payout succeeded) |
| `POST` | `/pb-accounts/{id}/withdrawals/{id}/void` | Void a pending PB withdrawal (the payout failed) |
```

- [ ] **Step 10: Commit the feature**

```bash
git add model/withdrawal.smithy model/main.smithy \
        crates/pba_service/src/domain/destination.rs \
        crates/pba_service/src/domain/transaction.rs \
        crates/pba_service/src/service/withdrawal_common.rs \
        crates/pba_service/src/service/pb_withdrawal_service.rs \
        crates/pba_service/src/service/pending_timeout.rs \
        crates/pba_service/src/repository/transaction_repo.rs \
        crates/pba_service/src/main.rs \
        crates/pba_service/src/api/dto.rs \
        crates/pba_service/src/api/handlers/pb.rs \
        crates/pba_service/src/api/routes.rs \
        crates/pba_service/src/admin/handlers.rs \
        README.md
git commit -m "feat(service): two-phase PB withdrawal"
```

This commit compiles on its own: the server code doesn't use `pba_client`, and the e2e files that call the new operations aren't staged.

- [ ] **Step 11: Commit the regenerated SDK**

Run: `git status --short crates/pba_client crates/pba_service/src/api/openapi.json`
Expected: only the generated changes from Step 2, no orphan file.

```bash
git add crates/pba_client crates/pba_service/src/api/openapi.json
git commit -m "chore(sdk): regenerate pba_client"
```

- [ ] **Step 12: Commit the steps and scenarios**

```bash
git add crates/pba_service/tests/e2e.rs \
        crates/pba_service/tests/steps/withdrawal_steps.rs \
        crates/pba_service/tests/steps/hold_steps.rs \
        crates/pba_service/tests/features/withdrawals.feature
git commit -m "test(e2e): two-phase PB withdrawals"
```

---

### Task 3: Two-phase normal-account withdrawal

The same three commits for normal accounts. The shared module from Task 2 does the work; this task wires the normal service, the API and the model to it.

**Files:**
- Modify: `model/normal_account.smithy:204-232`, `model/main.smithy:49`
- Regenerate: `crates/pba_client/`, `crates/pba_service/src/api/openapi.json`
- Modify: `crates/pba_service/tests/steps/withdrawal_steps.rs` (append), `tests/steps/normal_account_steps.rs` (remove lines 324-346)
- Create: `crates/pba_service/tests/features/normal_withdrawals.feature`
- Modify: `crates/pba_service/src/service/normal_withdrawal_service.rs` (rewrite)
- Modify: `crates/pba_service/src/main.rs` (`NormalWithdrawalService::new(…)`)
- Modify: `crates/pba_service/src/api/dto.rs` (remove `WithdrawFromNormalAccountRequest` and `NormalWithdrawalResponse`, lines 345-358)
- Modify: `crates/pba_service/src/api/handlers/normal.rs` (`withdraw_from_normal_account`, lines 159-185)
- Modify: `crates/pba_service/src/api/routes.rs` (after lines 120-123)
- Modify: `crates/pba_service/src/admin/normal_handlers.rs` (imports; `process_normal_withdrawal`, lines 406-436)
- Modify: `README.md`, `WHAT.md`

- [ ] **Step 1: Add the operations to the model**

In `model/normal_account.smithy`, replace `WithdrawFromNormalAccount` (lines 204-232, its doc comment included) with:

```smithy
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
/// voided within `timeout_seconds` (default: the service's pending timeout)
/// expires and is voided.
///
/// The destination fields record where the money goes; PBA stores and
/// returns them and moves no real money. Put the payout reference in
/// `gateway_ref`. Repeating a request with the same `idempotency_key`
/// returns the first withdrawal; the same key with a different amount or
/// destination returns IdempotencyKeyConflict.
@http(method: "POST", uri: "/normal-accounts/{account_id}/withdrawals", code: 201)
operation WithdrawFromNormalAccount with [MoneyMovementOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        amount: Money

        gateway_ref: String

        idempotency_key: String

        /// Place a hold instead of withdrawing at once.
        pending: Boolean

        /// Seconds before a hold expires; at least 1. Only with `pending`.
        timeout_seconds: Integer

        /// IFSC of the bank account the money goes to. Give it with
        /// `destination_account_masked`.
        destination_ifsc: String

        /// That bank account's number, masked (at most 20 characters).
        destination_account_masked: String

        /// The VPA the money goes to (`name@handle`).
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
```

`WithdrawalResponseMixin` is in `model/withdrawal.smithy`; both files are in the same namespace.

In `model/main.smithy`, after `WithdrawFromNormalAccount` (line 49) add:

```smithy
        PostNormalAccountWithdrawal
        VoidNormalAccountWithdrawal
```

Run (host, repo root): `just smithy-validate`
Expected: no errors.

- [ ] **Step 2: Regenerate the SDK (not committed yet)**

Run (host): `just smithy-build`, then the orphan check from Commands; delete what it lists.
Run: `git status --short crates/pba_client crates/pba_service/src/api/openapi.json`
Expected: new `post_normal_account_withdrawal` and `void_normal_account_withdrawal` operation modules, a changed `withdraw_from_normal_account` input and output, and `openapi.json` changed.

- [ ] **Step 3: Add the steps**

In `crates/pba_service/tests/steps/normal_account_steps.rs`, delete the step `withdraw_from_normal` (lines 324-346: `#[when(regex = r#"^I withdraw (\d+) paisa from the normal account$"#)]` and its function). The step below takes over its text and records the withdrawal as well as the error. `the withdrawal is successful` and `the withdrawal fails with` stay where they are.

Append to `crates/pba_service/tests/steps/withdrawal_steps.rs`:

```rust

async fn withdraw_normal(world: &mut PbaWorld, ask: Ask) {
    let result = world
        .client
        .withdraw_from_normal_account()
        .account_id(normal_id(world))
        .amount(ask.amount)
        .pending(ask.pending)
        .set_timeout_seconds(ask.timeout_seconds)
        .set_idempotency_key(ask.idempotency_key)
        .set_destination_ifsc(ask.ifsc)
        .set_destination_account_masked(ask.account)
        .set_destination_vpa(ask.vpa)
        .send()
        .await
        .map(|out| seen!(out))
        .map_err(|e| crate::pba_error(&e));
    record(world, result);
}

/// Posts or voids the last withdrawal through the normal-account routes.
async fn resolve_normal(world: &mut PbaWorld, action: &str) {
    let client = world.client.clone();
    let (account, withdrawal) = (normal_id(world), withdrawal_id(world));
    let result = if action == "post" {
        client
            .post_normal_account_withdrawal()
            .account_id(account)
            .withdrawal_id(withdrawal)
            .send()
            .await
            .map(|out| seen!(out))
            .map_err(|e| crate::pba_error(&e))
    } else {
        client
            .void_normal_account_withdrawal()
            .account_id(account)
            .withdrawal_id(withdrawal)
            .send()
            .await
            .map(|out| seen!(out))
            .map_err(|e| crate::pba_error(&e))
    };
    record(world, result);
}

#[when(regex = r"^I (?:attempt to )?withdraw (\d+) paisa from the normal account$")]
async fn withdraw_from_normal(world: &mut PbaWorld, amount: i64) {
    withdraw_normal(world, Ask::now(amount)).await;
}

#[when(regex = r#"^I withdraw (\d+) paisa from the normal account with idempotency key "([^"]*)"$"#)]
async fn withdraw_from_normal_with_key(world: &mut PbaWorld, amount: i64, key: String) {
    let ask = Ask {
        idempotency_key: Some(key),
        ..Ask::now(amount)
    };
    withdraw_normal(world, ask).await;
}

#[when(
    regex = r#"^I (?:attempt to )?withdraw (\d+) paisa from the normal account to IFSC "([^"]*)" account "([^"]*)"$"#
)]
async fn withdraw_from_normal_to_bank(
    world: &mut PbaWorld,
    amount: i64,
    ifsc: String,
    account: String,
) {
    let ask = Ask {
        ifsc: Some(ifsc),
        account: Some(account),
        ..Ask::now(amount)
    };
    withdraw_normal(world, ask).await;
}

#[when(regex = r"^I (?:attempt to )?place a hold to withdraw (\d+) paisa from the normal account$")]
async fn hold_from_normal(world: &mut PbaWorld, amount: i64) {
    withdraw_normal(world, Ask::hold(amount)).await;
}

#[when(
    regex = r"^I place a hold to withdraw (\d+) paisa from the normal account with timeout (\d+) seconds?$"
)]
async fn hold_from_normal_with_timeout(world: &mut PbaWorld, amount: i64, timeout_seconds: i32) {
    let ask = Ask {
        timeout_seconds: Some(timeout_seconds),
        ..Ask::hold(amount)
    };
    withdraw_normal(world, ask).await;
}

#[when(
    regex = r#"^I (?:attempt to )?place a hold to withdraw (\d+) paisa from the normal account to VPA "([^"]*)"$"#
)]
async fn hold_from_normal_to_vpa(world: &mut PbaWorld, amount: i64, vpa: String) {
    let ask = Ask {
        vpa: Some(vpa),
        ..Ask::hold(amount)
    };
    withdraw_normal(world, ask).await;
}

#[when(regex = r"^I (?:attempt to )?(post|void) the normal withdrawal$")]
async fn resolve_normal_withdrawal(world: &mut PbaWorld, action: String) {
    resolve_normal(world, &action).await;
}

/// The PB route with the normal account's id: the row is found on that
/// account, but it isn't a PB withdrawal.
#[when("I attempt to post the normal withdrawal through the PB withdrawal endpoint")]
async fn post_normal_withdrawal_through_pb_route(world: &mut PbaWorld) {
    let account = normal_id(world);
    resolve_pb(world, "post", account).await;
}
```

The existing scenarios that say `I withdraw … paisa from the normal account` (`normal_account_lifecycle.feature`, `account_status.feature`) now use this step; it sets or clears `last_error` as the old one did.

- [ ] **Step 4: Write the failing scenarios**

Create `crates/pba_service/tests/features/normal_withdrawals.feature`:

```gherkin
Feature: Normal-account withdrawals
  A normal account can withdraw at once or behind a hold. A hold reserves the
  money until it is posted (the payout succeeded) or voided (it failed); a
  hold that is neither expires and is voided. Where the money goes is stored
  with the withdrawal.

  @api
  Scenario: A normal-account withdrawal returns its id and status, and is listed with the account's transactions
    Given a normal account exists for holder "nwd-ada-01"
    And the normal account has balance 5000
    When I withdraw 2000 paisa from the normal account
    Then the withdrawal is "settled"
    And the withdrawal has no destination
    And the normal account's transactions include the withdrawal as "settled"
    And the normal account balance is 3000

  @api
  Scenario: A pending normal-account withdrawal holds the money until it is posted
    Given a normal account exists for holder "nwd-ben-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 2000 paisa from the normal account
    Then the withdrawal is "pending"
    And the normal account balance is 5000
    And the normal account pending debits are 2000
    And the normal account available balance is 3000
    When I post the normal withdrawal
    Then the withdrawal is "settled"
    And the normal account balance is 3000
    And the normal account pending debits are 0
    And the normal account available balance is 3000
    When I post the normal withdrawal
    Then the withdrawal is "settled"
    When I attempt to void the normal withdrawal
    Then the withdrawal fails with "TransactionNotPending"

  @api
  Scenario: A voided pending normal-account withdrawal gives the money back
    Given a normal account exists for holder "nwd-cat-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 2000 paisa from the normal account
    And I void the normal withdrawal
    Then the withdrawal is "voided"
    And the normal account balance is 5000
    And the normal account available balance is 5000
    When I void the normal withdrawal
    Then the withdrawal is "voided"
    When I attempt to post the normal withdrawal
    Then the withdrawal fails with "TransactionNotPending"

  @api
  Scenario: A pending normal-account withdrawal that times out is voided
    Given a normal account exists for holder "nwd-dan-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 2000 paisa from the normal account with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And I attempt to post the normal withdrawal
    Then the withdrawal fails with "TransactionNotPending"
    When I void the normal withdrawal
    Then the withdrawal is "voided"
    And the normal account available balance is 5000

  @api
  Scenario: The timeout poller records a normal-account withdrawal TigerBeetle posted as settled
    Given a normal account exists for holder "nwd-eve-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 2000 paisa from the normal account
    And I post the normal withdrawal
    And the withdrawal hold's rows are put back to pending with timeout 1 second
    And I wait 3 seconds for the timeout poller
    Then the withdrawal hold has 1 row, all "settled"
    And the normal account balance is 3000

  @api
  Scenario: A normal-account withdrawal stores and returns a bank account destination
    Given a normal account exists for holder "nwd-fay-01"
    And the normal account has balance 5000
    When I withdraw 1000 paisa from the normal account to IFSC "HDFC0009999" account "XXXXXX1234"
    Then the withdrawal is "settled"
    And the withdrawal's destination is IFSC "HDFC0009999" account "XXXXXX1234"

  @api
  Scenario: A pending normal-account withdrawal keeps its VPA destination when posted
    Given a normal account exists for holder "nwd-gus-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 1000 paisa from the normal account to VPA "holder@okbank"
    Then the withdrawal's destination is VPA "holder@okbank"
    When I post the normal withdrawal
    Then the withdrawal is "settled"
    And the withdrawal's destination is VPA "holder@okbank"

  @api
  Scenario: A normal-account withdrawal with an IFSC and no account number is refused
    Given a normal account exists for holder "nwd-hal-01"
    And the normal account has balance 5000
    When I attempt to withdraw 1000 paisa from the normal account to IFSC "HDFC0009999" account ""
    Then the withdrawal fails with "Validation"
    And the error message contains "destination_account_masked"
    And the normal account balance is 5000

  @api
  Scenario: A normal-account withdrawal larger than what the account can give now is refused with what is available
    Given a normal account exists for holder "nwd-ivy-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 4000 paisa from the normal account
    And I attempt to withdraw 2000 paisa from the normal account
    Then the withdrawal fails with "InsufficientFunds"
    And the error message contains "available 1000"
    And the normal account balance is 5000

  @api
  Scenario: A pending normal-account withdrawal can't be spent by a transfer
    Given a normal account exists for holder "nwd-jay-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "nwd-jay-01" with origin IFSC "HDFC0053010" and account number "9053010001"
    When I place a hold to withdraw 4000 paisa from the normal account
    And I attempt to transfer 2000 paisa from the normal account to the PB account
    Then the transfer fails with "InsufficientFunds"
    And the normal account available balance is 1000

  @api
  Scenario: A replayed normal-account withdrawal returns the same withdrawal
    Given a normal account exists for holder "nwd-kit-01"
    And the normal account has balance 5000
    When I withdraw 1000 paisa from the normal account with idempotency key "nwd-key-kit-1"
    And I withdraw 1000 paisa from the normal account with idempotency key "nwd-key-kit-1"
    Then the replay returned the same withdrawal
    And the normal account balance is 4000

  @api
  Scenario: A normal-account withdrawal with a used idempotency key and a different amount is refused
    Given a normal account exists for holder "nwd-lou-01"
    And the normal account has balance 5000
    When I withdraw 1000 paisa from the normal account with idempotency key "nwd-key-lou-1"
    And I withdraw 2000 paisa from the normal account with idempotency key "nwd-key-lou-1"
    Then the withdrawal fails with "IdempotencyKeyConflict"
    And the error message contains "amount differs"
    And the normal account balance is 4000

  @api
  Scenario: A normal-account withdrawal with an idempotency key a deposit used is refused
    Given a normal account exists for holder "nwd-max-01"
    And the normal account has balance 5000
    When I deposit 1000 paisa to the normal account with idempotency key "nwd-key-max-1"
    And I withdraw 1000 paisa from the normal account with idempotency key "nwd-key-max-1"
    Then the withdrawal fails with "IdempotencyKeyConflict"
    And the error message contains "operation differs"
    And the normal account balance is 6000

  @api
  Scenario Outline: A normal-account withdrawal hold when the account is <status>
    Given a normal account exists for holder "nwd-ned-01"
    And the normal account has balance 5000
    When I set the normal account status to "<status>"
    And I attempt to place a hold to withdraw 1000 paisa from the normal account
    Then the operation is <result>

    Examples:
      | status   | result  |
      | active   | allowed |
      | settling | allowed |
      | frozen   | refused |

  @api
  Scenario Outline: Posting a pending normal-account withdrawal when the account is <status>
    Given a normal account exists for holder "nwd-oli-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 1000 paisa from the normal account
    And I set the normal account status to "<status>"
    And I attempt to post the normal withdrawal
    Then the operation is allowed

    Examples:
      | status   |
      | settling |
      | frozen   |

  @api
  Scenario: Posting a pending normal-account withdrawal on an account closed before the close rules is refused
    Given a normal account exists for holder "nwd-pam-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 1000 paisa from the normal account
    And the normal account's status is set to "closed" directly in the database
    And I attempt to post the normal withdrawal
    Then the operation is refused

  @api
  Scenario: A normal-account withdrawal can't be posted through the PB withdrawal endpoint
    Given a normal account exists for holder "nwd-quy-01"
    And the normal account has balance 5000
    When I place a hold to withdraw 1000 paisa from the normal account
    And I attempt to post the normal withdrawal through the PB withdrawal endpoint
    Then the withdrawal fails with "TransactionNotFound"
    And the normal account pending debits are 1000
```

Run the e2e sequence with `--name "[Ww]ithdraw"`.
Expected: as in Task 2, the server withdraws at once, returns no `withdrawal_id` or `status`, and has no post or void route, so the new scenarios FAIL, except the three examples of `A normal-account withdrawal hold when the account is <status>` and `A pending normal-account withdrawal can't be spent by a transfer`, which a withdrawal made at once already passes. The PB scenarios of Task 2 and the existing withdrawal scenarios pass.

- [ ] **Step 5: Write the service, the API and the wiring**

Replace the whole of `crates/pba_service/src/service/normal_withdrawal_service.rs` with:

```rust
//! Normal-account withdrawals: money leaves a normal account for a bank
//! account outside PBA, at once or behind a hold. What PB and normal-account
//! withdrawals share is in `service::withdrawal_common`.

use std::sync::Arc;

use uuid::Uuid;

use crate::domain::account::AccountUse;
use crate::domain::account_kind::AccountKind;
use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::normal_account_repo::NormalAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::hold::HoldAction;
use crate::service::withdrawal_common::{
    check_available, hold_timeout, record_withdrawal, replay, resolve_withdrawal, Debit,
    NewWithdrawal, WithdrawalResult,
};

/// TigerBeetle transfer code of normal-account withdrawals, holds and
/// withdrawals made at once alike.
const NORMAL_WITHDRAWAL_TRANSFER_CODE: u16 = 310;

pub struct NormalWithdrawalService {
    pub normal_account_repo: Arc<NormalAccountRepo>,
    pub ledger_repo: Arc<LedgerRepo>,
    pub transaction_repo: Arc<TransactionRepo>,
    pub default_timeout_seconds: u32,
}

impl NormalWithdrawalService {
    pub fn new(
        normal_account_repo: Arc<NormalAccountRepo>,
        ledger_repo: Arc<LedgerRepo>,
        transaction_repo: Arc<TransactionRepo>,
        default_timeout_seconds: u32,
    ) -> Self {
        Self {
            normal_account_repo,
            ledger_repo,
            transaction_repo,
            default_timeout_seconds,
        }
    }

    /// Withdraws `request.amount` from the normal account `account_id`: at
    /// once (`settled`), or behind a hold (`pending`) when `request.pending`.
    pub async fn withdraw(
        &self,
        account_id: Uuid,
        request: NewWithdrawal<'_>,
    ) -> Result<WithdrawalResult, AppError> {
        let timeout = hold_timeout(
            request.pending,
            request.timeout_seconds,
            self.default_timeout_seconds,
        )?;

        // A key already used replays, whatever the account's status now.
        if let Some(key) = request.idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key(AccountKind::Normal, account_id, key)
                .await?
            {
                return replay(&existing, AccountKind::Normal, account_id, None, &request, key);
            }
        }

        let account = self.normal_account_repo.get_account(account_id).await?;
        account
            .status
            .check(account_id, AccountUse::MoneyOut)
            .map_err(AppError::NormalAccountNotActive)?;
        let debit = Debit {
            account_kind: AccountKind::Normal,
            account_id,
            pool: None,
            tb_account_id: account.tb_account_id,
            code: NORMAL_WITHDRAWAL_TRANSFER_CODE,
        };
        check_available(&self.ledger_repo, &debit, request.amount).await?;
        let row = record_withdrawal(
            &self.ledger_repo,
            &self.transaction_repo,
            &debit,
            &request,
            timeout,
        )
        .await?;
        tracing::info!(
            withdrawal_id = %row.id,
            account_id = %account_id,
            amount = row.amount,
            status = row.status.as_str(),
            "Normal-account withdrawal recorded"
        );
        Ok(WithdrawalResult::from(&row))
    }

    pub async fn post_withdrawal(
        &self,
        account_id: Uuid,
        withdrawal_id: Uuid,
    ) -> Result<WithdrawalResult, AppError> {
        self.resolve(account_id, withdrawal_id, HoldAction::Post)
            .await
    }

    pub async fn void_withdrawal(
        &self,
        account_id: Uuid,
        withdrawal_id: Uuid,
    ) -> Result<WithdrawalResult, AppError> {
        self.resolve(account_id, withdrawal_id, HoldAction::Void)
            .await
    }

    /// Posts or voids a normal-account withdrawal hold. The account is read
    /// before the row lock; its status counts only while the hold is still
    /// pending.
    async fn resolve(
        &self,
        account_id: Uuid,
        withdrawal_id: Uuid,
        action: HoldAction,
    ) -> Result<WithdrawalResult, AppError> {
        let account_allows = self
            .normal_account_repo
            .get_account(account_id)
            .await
            .and_then(|account| {
                account
                    .status
                    .check(account_id, AccountUse::HoldResolution)
                    .map_err(AppError::NormalAccountNotActive)
            });
        resolve_withdrawal(
            &self.ledger_repo,
            &self.transaction_repo,
            AccountKind::Normal,
            account_id,
            withdrawal_id,
            action,
            account_allows,
        )
        .await
    }
}
```

In `crates/pba_service/src/main.rs`, in the statement `let normal_withdrawal_service = Arc::new(NormalWithdrawalService::new( … ));`, after `Arc::clone(&transaction_repo),` add `config.default_pending_timeout_seconds,`.

In `crates/pba_service/src/api/dto.rs`, delete `WithdrawFromNormalAccountRequest` and `NormalWithdrawalResponse` (lines 345-358): normal-account withdrawals use `WithdrawalRequest` and `WithdrawalResponse`.

In `crates/pba_service/src/api/handlers/normal.rs`, replace `withdraw_from_normal_account` (lines 159-185) with:

```rust
pub async fn withdraw_from_normal_account(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(req): Json<WithdrawalRequest>,
) -> Result<(StatusCode, Json<WithdrawalResponse>), AppError> {
    if req.amount == 0 {
        return Err(AppError::Validation("amount must be positive".into()));
    }
    let result = state
        .normal_withdrawal_service
        .withdraw(id, req.to_new_withdrawal()?)
        .await?;
    Ok((StatusCode::CREATED, Json(result.into())))
}

pub async fn post_normal_account_withdrawal(
    State(state): State<AppState>,
    Path((id, withdrawal_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<WithdrawalResponse>, AppError> {
    let result = state
        .normal_withdrawal_service
        .post_withdrawal(id, withdrawal_id)
        .await?;
    Ok(Json(result.into()))
}

pub async fn void_normal_account_withdrawal(
    State(state): State<AppState>,
    Path((id, withdrawal_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<WithdrawalResponse>, AppError> {
    let result = state
        .normal_withdrawal_service
        .void_withdrawal(id, withdrawal_id)
        .await?;
    Ok(Json(result.into()))
}
```

(The file imports `crate::api::dto::*`.)

In `crates/pba_service/src/api/routes.rs`, after the `/normal-accounts/{account_id}/withdrawals` route (lines 120-123) add:

```rust
        .route(
            "/normal-accounts/{account_id}/withdrawals/{withdrawal_id}/post",
            post(handlers::normal::post_normal_account_withdrawal),
        )
        .route(
            "/normal-accounts/{account_id}/withdrawals/{withdrawal_id}/void",
            post(handlers::normal::void_normal_account_withdrawal),
        )
```

In `crates/pba_service/src/admin/normal_handlers.rs`:

1. After `use crate::AppState;` add `use crate::service::withdrawal_common::NewWithdrawal;`.
2. In `process_normal_withdrawal`, replace

```rust
    match state
        .normal_withdrawal_service
        .withdraw(account_id, form.amount, None, gateway_ref)
        .await
    {
```

with

```rust
    let request = NewWithdrawal {
        amount: form.amount,
        gateway_ref,
        ..NewWithdrawal::default()
    };
    match state
        .normal_withdrawal_service
        .withdraw(account_id, request)
        .await
    {
```

(Task 4 replaces the form.)

- [ ] **Step 6: Run the checks**

Run (stack down): `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean; all unit tests pass.

- [ ] **Step 7: Run the scenarios**

Run the e2e sequence with `--name "[Ww]ithdraw"`.
Expected: all 20 new normal-account scenarios pass (15 scenarios, and two outlines that expand to five), and so do Task 2's PB scenarios and every existing withdrawal scenario, the normal-account ones now through the moved step.

- [ ] **Step 8: Update the README and WHAT.md**

In `README.md`:

1. After the row Task 2 added:

```markdown
| `POST` | `/pb-accounts/{id}/withdrawals/{id}/void` | Void a pending PB withdrawal (the payout failed) |
```

add:

```markdown
| `POST` | `/normal-accounts/{id}/withdrawals` | Withdraw from a normal account, at once or with `pending` behind a hold; stores the destination |
| `POST` | `/normal-accounts/{id}/withdrawals/{id}/post` | Post a pending normal-account withdrawal (the payout succeeded) |
| `POST` | `/normal-accounts/{id}/withdrawals/{id}/void` | Void a pending normal-account withdrawal (the payout failed) |
```

2. Replace `A pending deposit, transfer, reversal or refund is a hold.` with `A pending deposit, transfer, reversal, refund or withdrawal is a hold.`
3. Replace `Repeating a refund or reversal with the same key and the same request returns the first result.` with `Repeating a refund, reversal or withdrawal with the same key and the same request returns the first result.`

Append to `WHAT.md`:

```markdown

## Withdrawing behind a hold

A withdrawal moves money out of PBA: from a PB account's self pool, or from
a normal account, to the withdrawal settlement account. PBA records it; the
caller moves the real money.

- Without `pending`, the withdrawal is made at once and recorded `settled`.
- With `pending`, it is a hold: the money is reserved, so payments and
  transfers can't spend it. The caller posts it when the bank payout
  succeeds (`settled`) and voids it when the payout fails (`voided`). A hold
  neither posted nor voided in time expires and is voided by the timeout
  poller.
- The account must allow money out: active or settling. A hold can still be
  posted or voided on a frozen account, not on a closed one.
- Where the money goes (an IFSC with a masked account number, and/or a VPA)
  is stored with the withdrawal for reconciliation and never interpreted.
  The payout reference goes in `gateway_ref`.
- The same idempotency key with the same account, amount and destination
  returns the first withdrawal; anything else with that key is refused.
```

- [ ] **Step 9: Commit the feature**

```bash
git add model/normal_account.smithy model/main.smithy \
        crates/pba_service/src/service/normal_withdrawal_service.rs \
        crates/pba_service/src/main.rs \
        crates/pba_service/src/api/dto.rs \
        crates/pba_service/src/api/handlers/normal.rs \
        crates/pba_service/src/api/routes.rs \
        crates/pba_service/src/admin/normal_handlers.rs \
        README.md WHAT.md
git commit -m "feat(service): two-phase normal withdrawal"
```

- [ ] **Step 10: Commit the regenerated SDK**

Run: `git status --short crates/pba_client crates/pba_service/src/api/openapi.json`
Expected: only the generated changes from Step 2, no orphan file.

```bash
git add crates/pba_client crates/pba_service/src/api/openapi.json
git commit -m "chore(sdk): regenerate pba_client"
```

The old normal withdraw step still compiles against this SDK (it ignores the output), so this commit builds before the next one moves it.

- [ ] **Step 11: Commit the steps and scenarios**

```bash
git add crates/pba_service/tests/steps/withdrawal_steps.rs \
        crates/pba_service/tests/steps/normal_account_steps.rs \
        crates/pba_service/tests/features/normal_withdrawals.feature
git commit -m "test(e2e): two-phase normal-account withdrawals"
```

---

### Task 4: Admin — pending withdrawals and destination

Both withdrawal forms gain "Hold as pending", a timeout and the destination; a pending withdrawal opens its own page, whose Post and Void go through PR 4's dispatch; the page shows the destination.

**Files:**
- Create: `crates/pba_service/src/admin/withdrawal_form.rs`
- Modify: `crates/pba_service/src/admin.rs` (module list)
- Modify: `crates/pba_service/src/admin/handlers.rs` (imports; `WithdrawalForm` and `process_withdrawal`; `TransactionDetailTemplate`; `transaction_detail`; `HoldKind` and `resolve_from_transaction_page` (PR 4); `mod tests`. Line numbers below are at `a48733e`; PR 4 shifted them, so find each place by the text quoted.)
- Modify: `crates/pba_service/src/admin/normal_handlers.rs` (imports; `NormalWithdrawalForm` and `process_normal_withdrawal`, lines 400-436)
- Modify: `crates/pba_service/src/domain/transaction.rs` (`type_label`, the `Withdrawal` arm, line 159; tests)
- Modify: `crates/pba_service/templates/admin/withdrawal.html`, `normal_withdrawal.html`, `transaction_detail.html` (the withdrawal block, lines 107-114)
- Modify: `crates/pba_service/tests/ui_steps/withdrawal_steps.rs` (append)
- Create: `crates/pba_service/tests/ui_features/withdrawals_admin.feature`
- Modify: `README.md`

- [ ] **Step 1: Write the UI steps and the failing scenarios**

Append to `crates/pba_service/tests/ui_steps/withdrawal_steps.rs`:

```rust

// ---------------------------------------------------------------------------
// Holds and destinations on the withdrawal forms
// ---------------------------------------------------------------------------

async fn current_page(world: &mut UiWorld) -> String {
    let page = world.ensure_page().await;
    page.content().await.expect("Failed to read the page")
}

/// The start of a page, for assertion messages.
fn snippet(content: &str) -> String {
    content.chars().take(2000).collect()
}

/// Sets the open form's input `name` to `value`.
async fn fill(world: &mut UiWorld, name: &str, value: &str) {
    let js = format!(
        r#"(() => {{
            const input = document.querySelector("input[name='{name}']");
            if (!input) throw new Error('No {name} input on the withdrawal form');
            input.value = {value:?};
        }})()"#
    );
    let page = world.ensure_page().await;
    page.evaluate(js)
        .await
        .unwrap_or_else(|e| panic!("Failed to fill {name}: {e:?}"));
}

#[when(regex = r"^I open the withdrawal form for the (PB|normal) account$")]
async fn open_withdrawal_form(world: &mut UiWorld, kind: String) {
    let path = if kind == "PB" {
        let account_id = world.account_id.clone().expect("No PB account");
        format!("/admin/accounts/{account_id}/withdrawal")
    } else {
        let account_id = world
            .last_normal_account_id
            .clone()
            .or_else(|| world.account_id.clone())
            .expect("No normal account");
        format!("/admin/normal-accounts/{account_id}/withdrawal")
    };
    let url = world.url(&path);
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the withdrawal form");
    sleep(Duration::from_millis(400)).await;
}

#[when(regex = r"^I fill the withdrawal form with (\d+) paisa$")]
async fn fill_withdrawal_amount(world: &mut UiWorld, amount: u64) {
    fill(world, "amount", &amount.to_string()).await;
}

#[when(regex = r#"^I fill the withdrawal destination with IFSC "([^"]*)" and account "([^"]*)"$"#)]
async fn fill_withdrawal_bank(world: &mut UiWorld, ifsc: String, account: String) {
    fill(world, "destination_ifsc", &ifsc).await;
    fill(world, "destination_account_masked", &account).await;
}

#[when(regex = r#"^I fill the withdrawal destination with VPA "([^"]*)"$"#)]
async fn fill_withdrawal_vpa(world: &mut UiWorld, vpa: String) {
    fill(world, "destination_vpa", &vpa).await;
}

/// Submits the open withdrawal form. A hold lands on its own transaction
/// page, a withdrawal made at once on the account page, and a refused one
/// stays on the form with the error.
#[when("I submit the withdrawal form")]
async fn submit_withdrawal_form(world: &mut UiWorld) {
    let page = world.ensure_page().await;
    page.find_element("button[type='submit']")
        .await
        .expect("No submit button on the withdrawal form")
        .click()
        .await
        .expect("Failed to submit the withdrawal form");
    sleep(Duration::from_millis(1000)).await;
}

#[then(regex = r#"^the withdrawal form shows an error containing "([^"]*)"$"#)]
async fn withdrawal_form_shows_error(world: &mut UiWorld, needle: String) {
    let content = current_page(world).await;
    assert!(
        content.contains("id=\"form-error\"") && content.contains(&needle),
        "Expected a withdrawal form error containing {needle:?}. Page snippet: {}",
        snippet(&content)
    );
}

#[then(regex = r#"^the transaction detail should show destination "([^"]*)"$"#)]
async fn detail_shows_destination(world: &mut UiWorld, expected: String) {
    let content = current_page(world).await;
    let marker = "Destination:</strong>";
    let at = content
        .find(marker)
        .unwrap_or_else(|| panic!("No Destination on the page: {}", snippet(&content)));
    let after: String = content[at + marker.len()..].chars().take(200).collect();
    assert!(
        after.contains(&expected),
        "expected destination {expected:?}, after the label: {after}"
    );
}
```

Create `crates/pba_service/tests/ui_features/withdrawals_admin.feature`:

```gherkin
Feature: Withdrawals in the admin UI
  A withdrawal can be held as pending from the admin forms. Its transaction
  page then has Post and Void, and shows where the money goes.

  Scenario: A pending PB withdrawal is posted from its page
    Given a "health" account exists for holder "wd-ui-ann-01" with origin IFSC "HDFC0052001" and account number "9052001001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the withdrawal form for the PB account
    And I fill the withdrawal form with 2000 paisa
    And I select "Hold as pending" mode
    And I fill the withdrawal destination with IFSC "HDFC0009999" and account "XXXXXX1234"
    And I submit the withdrawal form
    Then the transaction detail should show type "Withdrawal (Pending)"
    And the transaction detail status should be "pending"
    And the transaction detail should show destination "HDFC0009999 · XXXXXX1234"
    When I click the Post button
    Then the transaction detail status should be "settled"
    And the PB account page shows available self as "30.00"

  Scenario: A pending normal-account withdrawal is voided from its page
    Given a normal account exists for holder "wd-ui-bea-01"
    And the normal account has balance 5000
    When I open the withdrawal form for the normal account
    And I fill the withdrawal form with 2000 paisa
    And I select "Hold as pending" mode
    And I fill the withdrawal destination with VPA "holder@okbank"
    And I submit the withdrawal form
    Then the transaction detail status should be "pending"
    And the transaction detail should show destination "holder@okbank"
    When I click the Void button
    Then the transaction detail status should be "voided"
    And the normal account page shows available balance as "50.00"

  Scenario: A withdrawal with a malformed destination IFSC shows the error
    Given a "health" account exists for holder "wd-ui-cid-01" with origin IFSC "HDFC0052003" and account number "9052003001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the withdrawal form for the PB account
    And I fill the withdrawal form with 1000 paisa
    And I fill the withdrawal destination with IFSC "HDFC1234" and account "XXXXXX1234"
    And I submit the withdrawal form
    Then the withdrawal form shows an error containing "destination_ifsc"
    And the PB account page shows available self as "50.00"
```

Reused UI steps: `a "…" account exists for holder "…" with origin IFSC "…" and account number "…"` (`ui_steps/account_steps.rs`), `the account has … in self-pool and … in others-pool` (`ui_steps/deposit_steps.rs`), `a normal account exists for holder "…"` (`ui_steps/normal_account_steps.rs`), `the normal account has balance …` (`ui_steps/transfer_steps.rs`), `I select "Hold as pending" mode` (`ui_steps/payment_steps.rs`, clicks `input[name='mode'][value='pending']`), `the transaction detail should show type "…"`, `the transaction detail status should be "…"`, `I click the (Post|Void) button` (`ui_steps/transaction_steps.rs`), `the (PB|normal) account page shows available … as "…"` (`ui_steps/status_steps.rs`).

Run the e2e sequence with the UI command and `--name "[Ww]ithdraw"`.
Expected: the three new scenarios FAIL: the forms have no `mode` or destination inputs (`No destination_ifsc input on the withdrawal form`, or `I select "Hold as pending" mode` finds no radio). The existing withdrawal UI scenarios pass.

- [ ] **Step 2: Write the failing unit tests**

In `crates/pba_service/src/domain/transaction.rs`, `mod tests`, append:

```rust

    #[test]
    fn a_withdrawal_label_names_a_hold_and_a_voided_one() {
        for (status, label) in [
            (TransactionStatus::Pending, "Withdrawal (Pending)"),
            (TransactionStatus::Settled, "Withdrawal"),
            (TransactionStatus::Voided, "Withdrawal (Voided)"),
        ] {
            let row = TransactionRecord {
                status,
                ..make(TransactionType::Withdrawal, None)
            };
            assert_eq!(row.type_label(), label, "{status:?}");
        }
    }
```

Create `crates/pba_service/src/admin/withdrawal_form.rs` with the module doc and the tests only:

```rust
//! What the PB and normal-account withdrawal forms share: their fields (the
//! amount, a gateway reference, "Hold as pending" with an optional timeout,
//! and where the money goes), where the operator goes next, and the
//! destination line of a withdrawal's page.

#[cfg(test)]
mod tests {
    use super::*;

    /// The form as the browser sends it with nothing but the amount filled.
    fn form() -> WithdrawalForm {
        WithdrawalForm {
            amount: 2500,
            gateway_ref: Some(String::new()),
            mode: Some("settle".into()),
            timeout_seconds: Some(String::new()),
            destination_ifsc: Some(String::new()),
            destination_account_masked: Some(String::new()),
            destination_vpa: Some(String::new()),
        }
    }

    #[test]
    fn a_form_with_only_the_amount_withdraws_at_once() {
        let f = form();
        let w = f.to_new_withdrawal().unwrap();
        assert_eq!((w.amount, w.pending, w.timeout_seconds), (2500, false, None));
        assert!(w.destination.is_empty());
        assert_eq!((w.gateway_ref, w.idempotency_key), (None, None));
    }

    #[test]
    fn hold_as_pending_with_a_timeout_a_reference_and_a_destination() {
        let f = WithdrawalForm {
            mode: Some("pending".into()),
            timeout_seconds: Some(" 120 ".into()),
            gateway_ref: Some("payout-9".into()),
            destination_ifsc: Some("HDFC0001234".into()),
            destination_account_masked: Some("XXXXXX1234".into()),
            ..form()
        };
        let w = f.to_new_withdrawal().unwrap();
        assert!(w.pending);
        assert_eq!(w.timeout_seconds, Some(120));
        assert_eq!(w.gateway_ref, Some("payout-9"));
        assert_eq!(w.destination.ifsc_str(), Some("HDFC0001234"));
    }

    #[test]
    fn a_timeout_that_is_not_a_number_is_refused() {
        let f = WithdrawalForm {
            mode: Some("pending".into()),
            timeout_seconds: Some("soon".into()),
            ..form()
        };
        assert!(matches!(
            f.to_new_withdrawal(),
            Err(AppError::Validation(message)) if message.contains("timeout_seconds")
        ));
    }

    #[test]
    fn a_malformed_destination_is_refused_and_named() {
        let f = WithdrawalForm {
            destination_vpa: Some("holder".into()),
            ..form()
        };
        assert!(matches!(
            f.to_new_withdrawal(),
            Err(AppError::Validation(message)) if message.contains("destination_vpa")
        ));
    }

    fn result(status: TransactionStatus) -> WithdrawalResult {
        WithdrawalResult {
            withdrawal_id: uuid::Uuid::from_u128(7),
            account_id: uuid::Uuid::from_u128(1),
            amount: 2500,
            status,
            gateway_ref: None,
            destination_ifsc: None,
            destination_account_masked: None,
            destination_vpa: None,
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn a_hold_opens_its_own_page_and_a_withdrawal_made_at_once_returns_to_the_account() {
        assert_eq!(
            next_page(&result(TransactionStatus::Pending), "/admin/accounts/a"),
            "/admin/transactions/00000000-0000-0000-0000-000000000007"
        );
        assert_eq!(
            next_page(&result(TransactionStatus::Settled), "/admin/accounts/a"),
            "/admin/accounts/a"
        );
    }

    #[test]
    fn the_destination_line_joins_what_is_known() {
        assert_eq!(
            destination_label(Some("HDFC0001234"), Some("XXXXXX1234"), None),
            "HDFC0001234 · XXXXXX1234"
        );
        assert_eq!(destination_label(None, None, Some("holder@okbank")), "holder@okbank");
        assert_eq!(destination_label(None, None, None), "—");
    }
}
```

In `crates/pba_service/src/admin.rs`, after `mod transfer_handlers;` add `mod withdrawal_form;`.

In `crates/pba_service/src/admin/handlers.rs`, `mod tests`:

1. In each of `deposit_pending_fixture` and `payment_posted_fixture`, after the `gateway_ref: …,` line add `destination: "—".to_string(),`; in `withdrawal_posted_fixture`, after `gateway_ref: "gw-wd-456".to_string(),` add `destination: "HDFC0009999 · XXXXXX1234".to_string(),`.
2. In PR 4's test `transfer_legs_payment_refunds_and_withdrawals_are_not_posted_from_this_page`, delete the `row(…)` entry whose type is `TransactionType::Withdrawal` (the last one in its list), and rename the test `transfer_legs_and_payment_refunds_are_not_posted_from_this_page`.
3. After `renders_dash_for_absent_gateway_ref_on_withdrawal` add:

```rust

    #[test]
    fn renders_the_destination_of_a_withdrawal() {
        let html = withdrawal_posted_fixture().render().expect("render");
        let marker = "Destination:</strong>";
        let at = html
            .find(marker)
            .expect("Destination label not found on withdrawal detail");
        let after: String = html[at + marker.len()..].chars().take(80).collect();
        assert!(after.contains("HDFC0009999 · XXXXXX1234"), "{after}");
    }

    #[test]
    fn a_pending_withdrawal_shows_post_and_void() {
        let mut f = withdrawal_posted_fixture();
        f.status = "pending".to_string();
        f.can_post_or_void = true;
        let html = f.render().expect("render");
        for action in ["post", "void"] {
            let needle = format!("/admin/transactions/44444444-4444-4444-4444-444444444444/{action}");
            assert!(html.contains(&needle), "expected `{needle}` in:\n{html}");
        }
    }

    #[test]
    fn withdrawals_go_to_their_account_kinds_withdrawal_service() {
        let pb = row(
            AccountKind::Pb,
            TransactionType::Withdrawal,
            TransactionDirection::Outbound,
            None,
            None,
        );
        let normal = row(
            AccountKind::Normal,
            TransactionType::Withdrawal,
            TransactionDirection::Outbound,
            Some(Uuid::from_u128(5)),
            None,
        );
        assert_eq!(HoldKind::of(&pb), Some(HoldKind::PbWithdrawal));
        assert_eq!(HoldKind::of(&normal), Some(HoldKind::NormalWithdrawal));
    }
```

Run: `pbx 'cargo test -p pba-service --bin pba-service withdrawal'`
Expected: compile errors: no `WithdrawalForm`, `next_page`, `destination_label` in `admin::withdrawal_form`; no field `destination` on `TransactionDetailTemplate`; no variants `HoldKind::PbWithdrawal` and `HoldKind::NormalWithdrawal`.

- [ ] **Step 3: The shared form code**

In `crates/pba_service/src/admin/withdrawal_form.rs`, between the module doc and `#[cfg(test)]`, add:

```rust

use serde::Deserialize;

use crate::domain::destination::Destination;
use crate::domain::transaction::TransactionStatus;
use crate::error::AppError;
use crate::service::withdrawal_common::{NewWithdrawal, WithdrawalResult};

/// The fields both withdrawal forms post.
#[derive(Debug, Deserialize)]
pub struct WithdrawalForm {
    amount: u64,
    gateway_ref: Option<String>,
    /// `pending` places a hold; anything else withdraws at once.
    #[serde(default)]
    mode: Option<String>,
    // Strings, so an empty field reads as "not given" instead of failing to
    // parse; parsed in `to_new_withdrawal`.
    #[serde(default)]
    timeout_seconds: Option<String>,
    #[serde(default)]
    destination_ifsc: Option<String>,
    #[serde(default)]
    destination_account_masked: Option<String>,
    #[serde(default)]
    destination_vpa: Option<String>,
}

impl WithdrawalForm {
    /// The withdrawal the form asks for. A bad timeout or destination is a
    /// `ValidationError` naming the field, shown on the form.
    pub fn to_new_withdrawal(&self) -> Result<NewWithdrawal<'_>, AppError> {
        let timeout_seconds = filled(&self.timeout_seconds)
            .map(|seconds| {
                seconds.parse::<u32>().map_err(|_| {
                    AppError::Validation(format!(
                        "timeout_seconds must be a whole number of seconds, got {seconds:?}"
                    ))
                })
            })
            .transpose()?;
        let destination = Destination::parse(
            self.destination_ifsc.as_deref(),
            self.destination_account_masked.as_deref(),
            self.destination_vpa.as_deref(),
        )
        .map_err(AppError::Validation)?;
        Ok(NewWithdrawal {
            amount: self.amount,
            pending: self.mode.as_deref() == Some("pending"),
            timeout_seconds,
            destination,
            gateway_ref: filled(&self.gateway_ref),
            idempotency_key: None,
        })
    }
}

/// A form field the operator filled in, trimmed; `None` when left empty.
fn filled(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

/// Where the form sends the operator after a withdrawal (before the path
/// prefix): a hold opens its own page, where Post and Void are; a
/// withdrawal made at once returns to `account_page`.
pub fn next_page(result: &WithdrawalResult, account_page: &str) -> String {
    if result.status == TransactionStatus::Pending {
        format!("/admin/transactions/{}", result.withdrawal_id)
    } else {
        account_page.to_string()
    }
}

/// A withdrawal's destination on its transaction page: the parts it has,
/// joined, or "—".
pub fn destination_label(ifsc: Option<&str>, account_masked: Option<&str>, vpa: Option<&str>) -> String {
    let parts: Vec<&str> = [ifsc, account_masked, vpa].into_iter().flatten().collect();
    if parts.is_empty() {
        "—".to_string()
    } else {
        parts.join(" · ")
    }
}
```

In `crates/pba_service/src/domain/transaction.rs`, in `type_label`, replace `(TransactionType::Withdrawal, _) => "Withdrawal",` (line 159) with:

```rust
            (TransactionType::Withdrawal, TransactionStatus::Pending) => "Withdrawal (Pending)",
            (TransactionType::Withdrawal, TransactionStatus::Voided) => "Withdrawal (Voided)",
            (TransactionType::Withdrawal, _) => "Withdrawal",
```

- [ ] **Step 4: The handlers and the dispatch**

In `crates/pba_service/src/admin/handlers.rs`:

1. Replace the import Task 2 added, `use crate::service::withdrawal_common::NewWithdrawal;`, with `use super::withdrawal_form::{destination_label, next_page, WithdrawalForm};`.
2. Delete the local form struct (lines 743-747 at `a48733e`):

```rust
#[derive(Deserialize)]
pub struct WithdrawalForm {
    amount: u64,
    gateway_ref: Option<String>,
}
```

3. In `process_withdrawal`, replace everything from `let gateway_ref = form.gateway_ref.as_deref().filter(|s| !s.is_empty());` through the `Ok(_) => Redirect::to(&prefixed(&state, &format!("/admin/accounts/{account_id}")))` / `.into_response(),` arm with:

```rust
    let result = match form.to_new_withdrawal() {
        Ok(request) => {
            state
                .pb_withdrawal_service
                .withdraw(account_id, request)
                .await
        }
        Err(e) => Err(e),
    };
    match result {
        Ok(withdrawal) => {
            let account_page = format!("/admin/accounts/{account_id}");
            Redirect::to(&prefixed(&state, &next_page(&withdrawal, &account_page)))
                .into_response()
        }
```

The `Err(e) => { … }` arm that re-renders the form with the error stays as it is.

4. In `TransactionDetailTemplate`, after `gateway_ref: String,` add:

```rust
    /// Where a withdrawal pays out (`destination_label`); "—" when unknown.
    destination: String,
```

5. In `transaction_detail`, after `let transaction_type_label = txn.type_label().to_string();` add:

```rust
    let destination = destination_label(
        txn.destination_ifsc.as_deref(),
        txn.destination_account_masked.as_deref(),
        txn.destination_vpa.as_deref(),
    );
```

and in the `render(TransactionDetailTemplate { … })` call, after `gateway_ref,` add `destination,`.

6. Replace the comment above `let can_post_or_void = HoldKind::of(&txn).is_some() && …;` (PR 4) with:

```rust
    // Post and Void here go to the service of the row's kind (`HoldKind`):
    // solo deposits, deposit refunds and withdrawals. Pending transfers and
    // reversals are posted and voided from their own page
    // (/admin/transfers/{id}); payment refunds have their own buttons below.
```

7. In PR 4's `enum HoldKind`, after `DepositRefund,` add:

```rust
    PbWithdrawal,
    NormalWithdrawal,
```

8. Replace PR 4's `HoldKind::of` (its doc comment included) with:

```rust
    /// `None` for rows this page doesn't post or void: transfer legs and
    /// reversals (the transfer page does), payment refunds (their own
    /// buttons) and payments.
    fn of(txn: &TransactionRecord) -> Option<Self> {
        if txn.is_deposit() {
            return Some(match txn.account_kind {
                AccountKind::Pb => Self::PbDeposit,
                AccountKind::Normal => Self::NormalDeposit,
            });
        }
        if txn.is_withdrawal() {
            return Some(match txn.account_kind {
                AccountKind::Pb => Self::PbWithdrawal,
                AccountKind::Normal => Self::NormalWithdrawal,
            });
        }
        txn.is_deposit_refund().then_some(Self::DepositRefund)
    }
```

9. In PR 4's `resolve_from_transaction_page`, after the `(HoldKind::DepositRefund, HoldAction::Void) => { … }` arm add:

```rust
        (HoldKind::PbWithdrawal, HoldAction::Post) => {
            state.pb_withdrawal_service.post_withdrawal(account_id, id).await.map(|_| ())
        }
        (HoldKind::PbWithdrawal, HoldAction::Void) => {
            state.pb_withdrawal_service.void_withdrawal(account_id, id).await.map(|_| ())
        }
        (HoldKind::NormalWithdrawal, HoldAction::Post) => {
            state.normal_withdrawal_service.post_withdrawal(account_id, id).await.map(|_| ())
        }
        (HoldKind::NormalWithdrawal, HoldAction::Void) => {
            state.normal_withdrawal_service.void_withdrawal(account_id, id).await.map(|_| ())
        }
```

If `Deserialize` is no longer used in `handlers.rs` after step 2, `just lint` reports the unused import; the file's other forms still use it at `a48733e`, so none is expected.

In `crates/pba_service/src/admin/normal_handlers.rs`:

1. Replace the import Task 3 added, `use crate::service::withdrawal_common::NewWithdrawal;`, with `use super::withdrawal_form::{next_page, WithdrawalForm};`.
2. Delete `NormalWithdrawalForm` (lines 400-404 at `a48733e`):

```rust
#[derive(Deserialize)]
pub struct NormalWithdrawalForm {
    amount: u64,
    gateway_ref: Option<String>,
}
```

3. In `process_normal_withdrawal`, replace `axum::extract::Form(form): axum::extract::Form<NormalWithdrawalForm>,` with `axum::extract::Form(form): axum::extract::Form<WithdrawalForm>,`, and replace everything from `let gateway_ref = form.gateway_ref.as_deref().filter(|s| !s.is_empty());` through the `Ok(_) => Redirect::to(&prefixed(` … `.into_response(),` arm with:

```rust
    let result = match form.to_new_withdrawal() {
        Ok(request) => {
            state
                .normal_withdrawal_service
                .withdraw(account_id, request)
                .await
        }
        Err(e) => Err(e),
    };
    match result {
        Ok(withdrawal) => {
            let account_page = format!("/admin/normal-accounts/{account_id}");
            Redirect::to(&prefixed(&state, &next_page(&withdrawal, &account_page)))
                .into_response()
        }
```

The `Err(e) => { … }` arm stays.

- [ ] **Step 5: The templates**

In `crates/pba_service/templates/admin/withdrawal.html`, replace the form (from `<form method="post" action="{{ prefix }}/admin/accounts/{{ account_id }}/withdrawal">` through `</form>`) with:

```html
    <form method="post" action="{{ prefix }}/admin/accounts/{{ account_id }}/withdrawal">
        <label>Amount (paisa)
            <input type="number" name="amount" min="1" required placeholder="e.g. 2500 = ₹25.00">
        </label>
        <label>Gateway Reference (optional)
            <input type="text" name="gateway_ref" placeholder="e.g. gw-wd-12345">
        </label>
        <fieldset>
            <legend>Mode</legend>
            <label><input type="radio" name="mode" value="settle" checked> Withdraw now</label>
            <label><input type="radio" name="mode" value="pending"> Hold as pending: post or void it from its page once the payout succeeds or fails</label>
        </fieldset>
        <label>Timeout (seconds, optional, for a hold)
            <input type="number" name="timeout_seconds" min="1" placeholder="default">
        </label>
        <fieldset>
            <legend>Destination (optional, stored for reconciliation)</legend>
            <label>IFSC
                <input type="text" name="destination_ifsc" maxlength="11" placeholder="e.g. HDFC0001234">
            </label>
            <label>Account number, masked
                <input type="text" name="destination_account_masked" maxlength="20" placeholder="e.g. XXXXXX1234">
            </label>
            <label>VPA
                <input type="text" name="destination_vpa" maxlength="255" placeholder="e.g. name@bank">
            </label>
        </fieldset>
        <div class="flex-gap">
            <button type="submit">Submit withdrawal</button>
            <a href="{{ prefix }}/admin/accounts/{{ account_id }}" class="btn outline">Cancel</a>
        </div>
    </form>
```

In `crates/pba_service/templates/admin/normal_withdrawal.html`:

1. Replace `<div class="error-box"><strong>Error:</strong> {{ err }}</div>` with `<div class="error-box" id="form-error"><strong>Error:</strong> {{ err }}</div>`.
2. Replace the form (from `<form method="post" action="{{ prefix }}/admin/normal-accounts/{{ account_id }}/withdrawals">` through `</form>`) with:

```html
    <form method="post" action="{{ prefix }}/admin/normal-accounts/{{ account_id }}/withdrawals">
        <label>
            Amount (paisa)
            <span class="info-icon" data-info="Enter the amount in paisa (smallest currency unit). 100 paisa = ₹1.00">i</span>
            <input type="number" name="amount" min="1" required placeholder="e.g. 10000 for ₹100.00">
        </label>
        <label>
            Gateway reference <span class="muted text-small">(optional)</span>
            <input type="text" name="gateway_ref" placeholder="e.g. gw-txn-12345">
        </label>
        <fieldset>
            <legend>Mode</legend>
            <label><input type="radio" name="mode" value="settle" checked> Withdraw now</label>
            <label><input type="radio" name="mode" value="pending"> Hold as pending: post or void it from its page once the payout succeeds or fails</label>
        </fieldset>
        <label>
            Timeout <span class="muted text-small">(seconds, optional, for a hold)</span>
            <input type="number" name="timeout_seconds" min="1" placeholder="default">
        </label>
        <fieldset>
            <legend>Destination <span class="muted text-small">(optional, stored for reconciliation)</span></legend>
            <label>IFSC
                <input type="text" name="destination_ifsc" maxlength="11" placeholder="e.g. HDFC0001234">
            </label>
            <label>Account number, masked
                <input type="text" name="destination_account_masked" maxlength="20" placeholder="e.g. XXXXXX1234">
            </label>
            <label>VPA
                <input type="text" name="destination_vpa" maxlength="255" placeholder="e.g. name@bank">
            </label>
        </fieldset>
        <button type="submit">Withdraw</button>
    </form>
```

In `crates/pba_service/templates/admin/transaction_detail.html`, in the `{% else if is_withdrawal %}` block (lines 107-114), after `<div><strong>Gateway Ref:</strong></div><div class="mono">{{ gateway_ref }}</div>` add:

```html
        <div><strong>Destination:</strong></div><div class="mono">{{ destination }}</div>
```

- [ ] **Step 6: Run the checks**

Run (stack down): `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean; all pass, the 10 new unit tests included.

- [ ] **Step 7: Run the scenarios**

Run the e2e sequence with the UI command and `--name "[Ww]ithdraw|[Dd]etail page|transaction page|deposit refund"`.
Expected: the three new scenarios pass, and so do the existing withdrawal UI scenarios (the forms still default to "Withdraw now" and redirect to the account), the detail-page scenarios of `admin_ui.feature`, the transaction-page Post/Void scenarios of `normal_account_admin.feature`, and PR 4's deposit refund scenarios, which use the same dispatch. Scenarios of `tests/features` this regex matches that use API-only steps are skipped.

- [ ] **Step 8: Update the README**

In `README.md`, replace:

```markdown
From there you can browse accounts, create new ones, make deposits/payments/withdrawals, and view purpose types with their allowed MCCs.
```

with:

```markdown
From there you can browse accounts, create new ones, make deposits/payments/withdrawals, and view purpose types with their allowed MCCs. A withdrawal can be held as pending, with where the money goes; its transaction page then has Post and Void.
```

- [ ] **Step 9: Commit**

```bash
git add crates/pba_service/src/admin/withdrawal_form.rs \
        crates/pba_service/src/admin.rs \
        crates/pba_service/src/admin/handlers.rs \
        crates/pba_service/src/admin/normal_handlers.rs \
        crates/pba_service/src/domain/transaction.rs \
        crates/pba_service/templates/admin/withdrawal.html \
        crates/pba_service/templates/admin/normal_withdrawal.html \
        crates/pba_service/templates/admin/transaction_detail.html \
        crates/pba_service/tests/ui_steps/withdrawal_steps.rs \
        crates/pba_service/tests/ui_features/withdrawals_admin.feature \
        README.md
git commit -m "feat(admin): pending withdrawals and destination"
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
Expected: all clean and green. The full suites matter beyond the new features: Task 1 changed every SELECT list, Task 3 moved a step that other features use, and Task 4 changed the transaction page every admin scenario reads.

- [ ] **Step 2: Check the wording of the diff**

Run: `git diff pba-stack/4-deposit-refunds -- crates model README.md WHAT.md ':!crates/pba_client' ':!crates/pba_service/src/api/openapi.json'`
Read the added comments, messages, test names, feature text and docs. They describe flows in PBA terms (withdrawals, holds, pools, payouts, destinations) and name no client or client product. Fix any that don't, in a `docs:` or `test:` commit.

- [ ] **Step 3: Push and open the PR (only when asked)**

Push with `git push -u origin pba-stack/5-withdrawals` and open the PR against `pba-stack/4-deposit-refunds`. The description covers:
- the table under "What changes for API callers";
- **for the release notes:** withdrawals return `withdrawal_id` and `status`; a reused idempotency key that doesn't match now returns 422 instead of the old row (K5); `WithdrawFromPBAccount` lists `ValidationError`; the migration adds three nullable columns;
- the decisions above;
- the commit list as review order, with the two `chore(sdk)` commits marked "generated, skip";
- review focus (stack plan): existing callers that send no new fields get exactly today's behaviour (single-phase, row `settled`, no `correlation_id`); the legacy endpoint keeps its Smithy contract; post and void lock the row, check the row before the account, and write what TigerBeetle reports;
- the test plan: `just fmt-check`, `just lint`, unit tests, `just api-e2e`, `just ui-e2e`, `just smithy-validate`.

---

## Not in this PR

- **PB → normal transfers (PR 6).** It adds its row kinds to `HoldKind` and its `category` column the way Task 1 adds the destination.
- **Withdrawing from the others pool.** PB withdrawals stay self-pool only (C5); others-pool money leaves through a reversal, or through PR 6.
- **Destination in transaction lists.** `TransactionSummaryDto` and the Smithy `TransactionSummary` don't gain the destination fields; the withdrawal responses and the admin page show them.
- **Dedicated admin routes for withdrawal post/void.** `POST /admin/transactions/{id}/post|void` dispatches them (PR 4's decision 3).
- **Showing the reason when an admin Post or Void fails.** The dispatch logs it and shows the page again, as before.
- **Rejecting a zero-amount PB withdrawal.** See "Found during research".
- **Re-debiting after an expired hold.** The caller's job (design §3, step 4).
- **Partial post or partial void** of a hold (design non-goal).
- **Idempotency checks on deposits, payments and normal → PB transfers** (D7).

## Found during research, not fixed here

- **PR 4's plan adds a duplicate UI step.** Its Task 3 Step 1 adds `#[when("I click the Void button")]`, but `0f6da7c` (PR 2) made the existing step `I click the (Post|Void) button` (`tests/ui_steps/transaction_steps.rs:141`), which matches the same text; cucumber reports the step ambiguous. Its normal-account deposit Post/Void scenarios also exist already (`tests/ui_features/normal_account_admin.feature`, from `0f6da7c`).
- **PB withdrawals accept a zero amount.** `api/handlers/pb.rs:273-296` has no check and TigerBeetle 0.16 accepts zero-amount transfers, so `amount: 0` records a `settled` zero row; normal-account withdrawals refuse it (`api/handlers/normal.rs:164-166`). Kept, so existing PB callers see no change.
- **A zero `timeout_seconds` is a 500 elsewhere.** Deposits, payment refunds, reversals and transfers pass `timeout_seconds: 0` to the insert, which the check `timeout_seconds > 0` (`migrations/20260420000001_transactions_table.sql`) refuses as a `DatabaseError`. Withdrawals refuse it with 400 in this PR (decision 4).
- **The PB account history has no status column** (`account_transfers_fragment`, `admin/handlers.rs:462-534`; `templates/admin/transfers_fragment.html`), so a pending or voided row shows only through its label. Task 4 adds "Withdrawal (Pending)" and "Withdrawal (Voided)", as deposits and transfers have.
- **TigerBeetle before the PG commit.** Every money flow inserts its row, calls TigerBeetle, then commits. A commit that fails after TigerBeetle accepted leaves money moved with no row. A hold expires on its own; a withdrawal made at once doesn't. Pre-existing, unchanged here.
- **The existing API withdrawal steps and the status matrix use the deprecated `Withdraw` operation** (`tests/steps/withdrawal_steps.rs:5-64`, `tests/steps/account_status_steps.rs`, "a withdrawal"), so `WithdrawFromPBAccount` had no API test before this PR.
- **`normal_withdrawal.html` had no `id="form-error"`** on its error box, unlike the PB form. Task 4 adds it.
- **The admin TigerBeetle explorer labels only codes 100, 101, 200 and 300** (already noted by PR 4); 310 shows as "Unknown".

## Self-review against the stack plan

| Stack plan PR 5 item | Task |
|---|---|
| Migration `20261211000002_withdrawal_destination.sql`: three nullable `TEXT` columns | 1 |
| `TransactionRecord`, `TransactionRow` and every SELECT list gain them | 1 (replace-all, checked by count) |
| Setter `set_destination_in_tx(tx, id, &Destination)` (D12) | 1 |
| New `service/withdrawal_common.rs`: `Destination` validated with `domain/banking.rs`; masked account ≤ 20 characters; VPA contains `@` | 1 (`Destination` in `domain/destination.rs`, see departures) |
| `WithdrawalResult` builder | 1 (`From<&TransactionRecord> for WithdrawalResult`) |
| PB `withdraw()`: replay through `check_replay` (`extra` = pool `self`) | 1 (`replay`), 2; destination added (decision 1) |
| `allows_money_out()` | 2 (`AccountUse::MoneyOut`) |
| Pre-check `available_self()` | 2 (`check_available` on the self pool's TigerBeetle account: the same figure) |
| `pending` → `create_pending_transfer(code 300)`, row `pending` with `timeout_seconds`, `correlation_id`, `tb_transfer_id` | 2 (`record_withdrawal`) |
| Otherwise `create_transfer`, row `settled` (D1) | 2 |
| `post_withdrawal` / `void_withdrawal` through `resolve_hold`, `posted_status = Settled` | 2 (`resolve_withdrawal`, `TransactionType::Withdrawal.posted_status()`) |
| Normal withdrawal: the same flow, code 310, `SingleBalance::available()` | 3 |
| API: request adds `pending`, `timeout_seconds`, three destination fields; response adds `withdrawal_id`, `status`, destination, `created_at` | 2 (PB), 3 (normal) |
| Routes `POST /pb-accounts/{account_id}/withdrawals/{withdrawal_id}/post|void` and the normal-account ones | 2, 3 |
| Legacy `/accounts/{id}/withdrawals` shares the PB handler and accepts the same fields; its Smithy operation unchanged | 2 |
| Smithy: `WithdrawFromPBAccount` and `WithdrawFromNormalAccount` inputs and outputs; `PostPBAccountWithdrawal`, `VoidPBAccountWithdrawal`, `PostNormalAccountWithdrawal`, `VoidNormalAccountWithdrawal` | 2, 3 |
| Admin forms gain "Hold as pending" and the destination fields | 4 |
| Transaction page shows the destination, and Post/Void for pending withdrawals through PR 4's dispatch | 4 |
| `README.md`: endpoint rows; the admin section mentions pending withdrawals | 2, 3, 4 |
| Unit: `Destination` validation | 1 |
| `withdrawals.feature`: pending → post (balance moves on post, row `settled`); pending → void; pending → expiry; id and status; destination stored and returned; replay; key with a different amount → 409; a key another operation used → 409; settling allowed, frozen refused; a pending withdrawal lowers `available_self` so a payment can't spend it | 2 |
| `normal_withdrawals.feature`: the same list for a normal account | 3 |
| `withdrawals_admin.feature`: pending PB → Post; pending normal → Void; the destination on the detail page | 4 |
| Review focus: existing callers that send no new fields get exactly today's behaviour | the existing withdrawal scenarios, run in Tasks 1–4; decision 3 |
| Review focus: the legacy endpoint keeps its Smithy contract | 2 (`Withdraw` untouched; the existing scenarios use it) |

**The eight money-out rules (§3), for withdrawals:**

| Rule | Where |
|---|---|
| 1. `pending`: `timeout_seconds` (default `PENDING_TIMEOUT_SECONDS`), `correlation_id`, `tb_transfer_id` on the row, so the poller expires it | Task 2 (`record_withdrawal`); scenarios "… times out is voided" and "The timeout poller records … as settled" |
| 2. Post and void through `resolve_hold` and `plan_hold_update`, row locked first; same action 200, opposite 409 | Task 2 (`resolve_withdrawal`, under `get_by_id_for_update`) |
| 3. Replays through `check_replay` | Task 1 (`replay`), used by both services |
| 4. Status: the debited account allows money out | Tasks 2, 3; the credited side is a sentinel, with no status |
| 5. `InsufficientFunds` with `available` | Tasks 2, 3 (`check_available`, and `move_money` for a TigerBeetle refusal) |
| 6. One TigerBeetle code for pending and posted | 300 and 310 |
| 7. Smithy lists every error; `smithy_error_type()` | Tasks 2, 3 (`ValidationError` added; no new `AppError` variant) |
| 8. Admin in the same PR, last commit (D9) | Task 4 |

**Where this plan differs from the stack plan, and why:**
- **`Destination` lives in `domain/destination.rs`, not `service/withdrawal_common.rs`.** The repository setter takes it, and repositories never import services. Its `parse` returns the message as a `String`, like `AccountStatus::check`, so the domain stays free of `AppError`.
- **The shared module also holds the flow** (`replay`, `check_available`, `record_withdrawal`, `resolve_withdrawal`), not just `Destination` and `WithdrawalResult`, so the two services keep only what differs.
- **Commit 1 carries temporary `allow(dead_code)`** on the destination module, the shared module and the setter, removed in commit 2 (decision 6). `just lint` denies dead code.
- **Commits 2 and 3 are three commits each**: the feature, `chore(sdk)`, and `test(e2e)`. The steps need the regenerated SDK, and every commit must compile. They are written before the service, against a locally regenerated SDK, so they fail first.
- **The replay compares the destination** (decision 1).
- **Destination rules beyond the stack plan's**: blank means absent, an IFSC goes with a masked account number, a VPA is `name@handle` up to 255 characters (decision 2).
- **`correlation_id` only on holds** (decision 3); `timeout_seconds: 0` refused (decision 4).
- **Post and void check the row before the account**, following PR 2's `8418873`, which landed after the stack plan.
- **Normal-account withdrawals share the PB DTOs** (`WithdrawalRequest`, `WithdrawalResponse`) and the Smithy `WithdrawalResponseMixin`; `WithdrawFromNormalAccountRequest` and `NormalWithdrawalResponse` go.
- **The poller and `lock_pending_group_in_tx` comments** now list withdrawals among the post/void requests that lock their row.
- **Admin:** a pending withdrawal opens its own page (decision 5); "Withdrawal (Pending)" and "(Voided)" labels; the form code shared by both forms goes in a new `admin/withdrawal_form.rs`.
- **The PB "key another operation used" scenario uses a payment**: there is no PB deposit step with an idempotency key. The normal-account one uses a deposit, as the stack plan says.
- **The normal-account withdraw step moves** from `normal_account_steps.rs` to `withdrawal_steps.rs` and records the withdrawal; its text is unchanged.
- **Extra tests:** the poller records a withdrawal TigerBeetle posted as `settled` (D15); bad destinations; a replay with a different destination; a deposit can't be posted as a withdrawal; a normal-account withdrawal can't be posted through the PB route; post on settling and frozen accounts, refused on a closed one; the admin form's validation error.
- **`WHAT.md` gets a section** for the flow; the stack plan names only `README.md`.

### Departures (implementation, 2026-12-14)

Where the code as it stood after PR 4 differed from a step above, the step was adapted to it and kept its intent:

- **`hold_timeout` moved, not rewritten (decision 4).** An extra first commit, `refactor(service): move the hold request checks to service/hold_request.rs`, moves `hold_timeout`, `check_description` and `MAX_DESCRIPTION_CHARS` with their tests out of `service/deposit_refund.rs`. `withdrawal_common` has no `hold_timeout` of its own: `NewWithdrawal::timeout_seconds` is `Option<i64>`, and `NewWithdrawal::hold_timeout(default)` calls the moved function. The plan's three `hold_timeout` tests became `NewWithdrawal::hold_timeout` tests; "withdrawing at once has no timeout whatever was sent" became "a timeout without a hold is refused" (400) and "withdrawing at once has no timeout". `WithdrawalRequest.timeout_seconds` is `Option<i64>`, as `RefundDepositRequest`'s, so an out-of-range value reaches the range check (a DTO test covers it).
- **The transaction repository is split into submodules.** The SELECT-list replace covers `repository/transaction_repo/{holds,listing,lookups,reversals,writes}.rs` (14 occurrences, as at `a48733e`); each list now wraps before `created_at, updated_at`. `set_destination_in_tx` is in `transaction_repo/writes.rs`; the `lock_pending_group_in_tx` doc and the module doc are in `transaction_repo/holds.rs`.
- **`TransactionRecord` literals** were in `admin/hold_kind.rs` (not `admin/handlers.rs`) and `service/reversal/rules.rs` (not `service/reversal.rs`).
- **Post and void read the account under the row lock**, on the locked transaction's connection (`get_account_in_tx`), as PR 3's `63c05a6` and PR 4's deposit refunds do, instead of before the lock as an `account_allows` result. `resolve_withdrawal` takes `WithdrawalAccounts::{Pb, Normal}` (the repository of the account's kind) in place of `account_kind` and `account_allows`; Task 2 adds `Pb`, Task 3 `Normal`. The row is still checked before the account. A pending row with no TigerBeetle transfer is a `DatabaseError`, as for deposit refunds.
- **`withdrawal_common` is three files**, to stay under ~400 lines each: `withdrawal_common.rs` (request, result, replay, and the unit tests), `withdrawal_common/record.rs` (`Debit`, `check_available`, `record_withdrawal`) and `withdrawal_common/resolve.rs` (`WithdrawalAccounts`, `resolve_withdrawal`). They are re-exported, so the services import from `withdrawal_common` as planned. `record_withdrawal` logs at `error` when TigerBeetle moved the money but the row's commit failed, as PR 4's deposit refunds do.
- **Admin forms follow PR 4's form patterns.** Both withdrawal forms carry a fresh idempotency key per rendering (hidden `idempotency_key`, `form_key`), so a double submit replays the first withdrawal; the plan had `idempotency_key: None`. A refused form comes back with what was entered (`WithdrawalFormValues`, `WithdrawalForm::values`). Extra tests: template tests for new and refused PB and normal forms, the form's values, and two UI checks: the malformed-IFSC scenario also checks the kept values, and "A withdrawal form sent twice withdraws once" is new. `resubmit_steps::send_form_twice` takes the amount field's name; `refund_form_steps`'s input readers are `pub(super)` for reuse.
- **`HoldKind` and the dispatch** are in `admin/hold_kind.rs` (its tests there) and `resolve()` in `admin/transaction_actions.rs`. PR 4's dispatch already shows a failed Post or Void on the page, so "Showing the reason when an admin Post or Void fails" under "Not in this PR" no longer applies.
- **More orphan SDK files.** Besides `shape_void_normal_account_deposit_input.rs`, every `just smithy-build` also leaves `protocol_serde/shape_transfer_already_reversed_error.rs` and `types/error/_transfer_already_reversed_error.rs`, which no `mod` declares. All three are deleted after each build and never committed.
- **Smithy wording.** `timeout_seconds` is documented as PR 4 documents it ("from 1 to 2147483647; only with `pending: true`"); the VPA field names its 255-character limit.
- **UI runs by name.** `--name` makes cucumber ignore `ui_e2e.rs`'s `@api` filter (and it can't be combined with `--tags`), so Task 4's UI runs use a regex that selects the UI-runnable withdrawal scenarios rather than `[Ww]ithdraw`.

After review (2026-12-14):

- **Concurrent same-key requests replay.** Two requests could both find a key unused; the unique index then refused the second one's row with 409. `record_or_replay` (`withdrawal_common/record.rs`, used by both services) rolls the refused request back, reads the key's row on the pool and replays it. API e2e: 20 concurrent same-key withdrawals per account kind. A same-key request that checks what is available after the first one's transfer landed used to get `InsufficientFunds` if the account held less than two amounts. After PR 1's same-key change, `record_or_replay` runs the balance check itself and looks the key up again after any error (`committed_row_or_err`), so that request replays too; PR 1's `concurrent_idempotency.feature` withdraws more than half the balance.
- **A withdrawal made at once records its TigerBeetle id** (`create_posted_transfer`), as deposit refunds made at once do. Only pending rows are checked for a missing id.
- **A hold of zero is refused** (400) for both account kinds. A PB withdrawal of zero made at once is still accepted (see "Found during research"). The normal-account zero check moved from `api/handlers/normal.rs` into the service (`NewWithdrawal::check_amount`), so the admin form gets it too.
- **The replay compares each part of the destination** as its own fingerprint field; the joined `"{ifsc}|{account}|{vpa}"` could collide. The conflict message names the part: `destination_ifsc differs` where it said `destination differs`.
- **A replay returns the first withdrawal as it is now**, whatever `pending` says, as for deposit refunds: the Smithy docs of both withdraw operations and `WHAT.md` say so.
- **`withdrawal_common` is four files**: the replay check moved to `withdrawal_common/replay.rs`, to keep each file under 400 lines.
- **Steps**: the two-phase steps moved to `tests/steps/withdrawal_hold_steps.rs`; row and TigerBeetle checks are in `tests/steps/withdrawal_row_steps.rs`. Extra scenarios: holds TigerBeetle expired before the poller; post and void on settling, frozen and closed accounts; closing refused while a hold is pending (`AccountNotEmpty`, since the held money is still posted); no `correlation_id` or timeout on a withdrawal made at once; a timeout without `pending`; replays after a post and after a freeze.
- **Docs**: `hold.rs` and the README's holds section name withdrawals among the holds that post to `settled`.
