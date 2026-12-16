# PR 6 — PB → Normal Transfer: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let a PB account move money from either pool to any normal account, at once or behind a hold, and let callers create a normal account safely on retries and find it again by holder, through the API and the admin UI.

**Architecture:**
- **Normal-account create, PG first.** A create carrying an `idempotency_key` inserts the PG row first (the key is unique), then creates the TigerBeetle account (D10). A key already used returns its account when the request matches, after making sure the TigerBeetle account exists (TigerBeetle's `Exists` counts as done); a concurrent create with the same key loses the insert (`ON CONFLICT DO NOTHING`) and replays. `GET /normal-accounts` filters by holder and pages, and returns the object the Smithy model already declares.
- **One transfer, two rows, one TigerBeetle transfer.** A transfer to a normal account is two `transfer` rows sharing a `correlation_id` — the PB side (`outbound`, the pool, the key; its id is the transfer's id) and the normal side (`inbound`, no link) — and one TigerBeetle transfer from the pool to the normal account, code 420 for holds and transfers made at once alike. `category` is on both rows (new column, written by a setter, D5/D12). A hold is posted or voided under a lock on both rows through `resolve_hold` and `plan_hold_update` (`posted`, D1); the timeout poller expires it with no change.
- **Transfer kinds from the legs.** A new `TransferKind` tells normal → PB transfers, reversals and PB → normal transfers apart from their legs. The PB → normal routes accept only their own kind; the normal-account post/void routes refuse it.
- **Admin.** A "Transfer to a normal account" form on the PB account page. The transfer's page shows which way the money went, the pool and the category, never offers Reverse for this kind, and posts or voids it through the service of its kind. Normal-account pages show the label.

**Tech stack:** Rust 1.94, Axum 0.8, SQLx 0.8 (PostgreSQL), TigerBeetle 0.16.78 (`tigerbeetle-unofficial` 0.14.28), Smithy with the generated `pba_client` SDK (restJson1), Askama 0.13 admin templates, cucumber-rs 0.22 API and UI end-to-end tests.

**Stack:** PR 6 of 6. See `docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-pr-stack.md` §5 PR 6.
**Branch:** `pba-stack/6-pb-to-normal`, from the tip of `pba-stack/5-withdrawals` (PR 5, planned in `docs/superpowers/plans/2026-12-14-pr5-withdrawals.md`).
**Decisions applied:** D1, D5, D6, D9, D10, D12, D14 (one TigerBeetle transfer per hold, so `resolve_hold`), D15 (stack doc §4). Design codes C6, C7, K9; open question O1 (no reversal of a PB → normal transfer), O3 (one code), O4 (free text).
**Migrations:** `20261211000003_normal_account_idempotency_label.sql` and `20261211000004_transaction_category.sql` (the stack plan gives PRs 5 and 6 `…02` to `…04`; PR 5 takes `…02`).
**Size:** XL by the stack's measure (about 1,300 hand-written lines of service, API, model and admin code), plus about 1,300 lines of tests and feature files. Review by commit.

---

## What changes for API callers

| Area | Before | After |
|---|---|---|
| `POST /normal-accounts` | No idempotency. The TigerBeetle account is created before the PG row, so a crash in between leaves an orphan (K9). | New optional `idempotency_key` (1–255 characters, unique across normal accounts) and `label` (free text, at most 256 characters; blank counts as not given). The same key with the same holder, origin and label returns the same account (201). The same key with anything else returns 409 `IdempotencyKeyConflict`, naming the field. The PG row comes first: a retry with the same key completes an account whose TigerBeetle account was never made (D10). Without a key, every request makes a new account, as today. `holder_id` must be 1–255 characters and not blank (400 `ValidationError`; a longer one was a 500). |
| Normal-account responses | — | Every normal-account response (create, get, list, status change) carries `label` when set. |
| `GET /normal-accounts` | Returns a bare JSON array of every account. The Smithy model says `{accounts, total, offset, limit}`, so the SDK can't read the answer. | Returns `{accounts, total, offset, limit}`, as the model says. New optional query parameters `holder_id` (exact match), `offset` (default 0) and `limit` (default 50, read as 1 to 100 as the PB transaction lists read theirs); newest first. Callers that read every account at once must page. A negative `offset` or `limit` is 400 `ValidationError`. **Callers that read the raw JSON as an array must read `accounts`.** |
| Transfer from a PB account to a normal account | Not possible. Only a reversal moves money PB → normal, capped at an earlier transfer. | `POST /pb-accounts/{account_id}/transfers` → 201. Body: `destination_normal_account_id`, `pool` (`self` or `others`), `amount`, and optional `category`, `pending`, `timeout_seconds`, `description`, `gateway_ref`, `idempotency_key` (1–255 characters). Without `pending` the transfer is made at once (`posted`); with it, a hold. |
| Post or void of that hold | — | `POST /pb-accounts/{account_id}/transfers/{transfer_id}/post` or `/void` → 200 (`posted` / `voided`). Repeating the same action returns the transfer unchanged; the opposite action, or a post of an expired hold, returns 409 `TransactionNotPending`. Any other row returns 404 `TransactionNotFound`. |
| Response | — | `transfer_id` (the PB-side row), `source_account_id`, `destination_account_id`, `pool`, `amount`, `category`, `status`, `correlation_id`, `created_at`. |
| Errors | — | 400 `ValidationError` (zero amount, unknown pool, `category` or `description` over 256 characters, `timeout_seconds: 0` with `pending`, an `idempotency_key` empty or over 255 characters); 404 `AccountNotFound` (either account); 409 `AccountNotActive` (PB account frozen or closed; normal account settling, frozen or closed); 422 `InsufficientFunds` with `available` when the pool can give less now; 409 `IdempotencyKeyConflict`. |
| Idempotency | — | The same key with the same destination, pool, amount and category returns the first transfer (`pending`, `timeout_seconds`, `description` and `gateway_ref` are not compared). Anything else with that key, including a key another operation used on the PB account, returns 409 `IdempotencyKeyConflict`. |
| Balances | — | A pending transfer is a pending debit on its pool (`pending_debits_self` / `pending_debits_others`, lowering `available_*`) and a pending credit on the normal account (`pending`). |
| Normal-account transfer routes | `/normal-accounts/{id}/transfers/{tid}/post` and `/void` accept any `transfer` row on the path's account, a PB account's rows too when a PB account id is put in the path. | They accept only a normal → PB transfer's normal-side row and a reversal's normal-side row; anything else is 404 `TransactionNotFound`. `/reverse` is unchanged: it already refuses anything but a posted normal → PB transfer (409 `TransferNotReversible`, `wrong_type`). |
| Others pool | "Never withdrawn." | Can move to a normal account and leave PBA from there through a normal-account withdrawal (D6). Payments still spend it first. |
| Rows and ledger | — | `transactions` gains `category` (nullable). `normal_accounts` gains `idempotency_key` and `label` (nullable). TigerBeetle transfer code 420. |
| Admin | — | "Transfer to a normal account" on the PB account page (active or settling). The transfer's page shows the direction, the pool and the category, Post and Void for a pending one, and no Reverse. Normal-account pages show the label; the create form takes one. |

---

## Background the engineer needs

- **Normal-account create today.** `NormalAccountService::create_account` (`service/normal_account_service.rs:28-51`) creates the TigerBeetle account (`ledger_repo.rs:363-377`, `create_normal_account`, which turns every TigerBeetle error into `TigerBeetleError` and still carries a stale `allow(dead_code)`), then inserts the row (`repository/normal_account_repo.rs:57-85`). No key, no label. The TigerBeetle id is derived from the row id (`tb_normal_id`, `domain/normal_account.rs:29-31`), so a retry that reuses the row reuses the TigerBeetle id.
- **TigerBeetle `create_accounts`.** An account that already exists with the same flags, ledger and code answers `Exists` (`CreateAccountErrorKind::Exists`), which TigerBeetle documents as "handle exactly as ok". Flags are compared bit for bit (`state_machine.zig`, `create_account_exists`), and closing an account sets its `CLOSED` flag, so creating a closed account again answers `ExistsWithDifferentFlags`.
- **`GET /normal-accounts`** (`api/handlers/normal.rs:46-51`) returns `Vec<NormalAccountResponse>`, a bare array, while `model/normal_account.smithy:33-50` declares `{accounts, total, offset, limit}`; PR 1's plan noted it and left it for this PR. The admin list (`admin/normal_handlers.rs`, `render_normal_accounts_list`) and the API share `NormalAccountRepo::list_accounts` (`normal_account_repo.rs:105-120`), unfiltered and unpaged.
- **The three kinds of transfer.** Each is two rows sharing a `correlation_id` and one TigerBeetle transfer, whose id is on both rows when it is a hold:

  | Kind | Normal-side row | PB-side row | Code | Posted and voided through |
  |---|---|---|---|---|
  | Normal → PB (`TransferToPBAccount`) | `transfer`, `outbound`, `funding_type=trust`, the key | `deposit`, `inbound`, `pool=others`, `trust` | 400 / 401 | `/normal-accounts/{id}/transfers/{normal row}/post|void` |
  | Reversal | `transfer`, `inbound`, linked (`reverses_transaction_id`), the key | `transfer`, `outbound`, `pool=others`, `trust` | 410 | the same routes, by the normal-side row |
  | **PB → normal (new)** | `transfer`, `inbound`, no link | `transfer`, `outbound`, the pool, the key | 420 | `/pb-accounts/{id}/transfers/{PB row}/post|void` |

  A normal-side row alone tells the kinds apart. A PB-side row doesn't: a PB → normal transfer's PB row looks like a reversal's PB row (an outbound `transfer` with no link). So the new `TransferKind::of(legs)` looks at both legs.
- **The normal-account post/void routes** go to `TransferService::resolve_transfer` (`service/transfer_service.rs:298-343` at PR 3's `5ba02e2`). It reads the row by `(transfer_id, path account)` and checks only that it is a `transfer`, so a PB → normal transfer's normal-side row would pass, and so would a PB-side row if a PB account id is put in the path. `reverse_transfer` already refuses anything but the normal-side outbound row of a posted transfer (`wrong_type`, `transfer_service.rs:494-503` at `5ba02e2`); a PB row isn't on the path's normal account at all.
- **Hold helpers** (`service/hold.rs`): `check_row` (the row's state before TigerBeetle), `resolve_hold` (one TigerBeetle call → `HoldResolution`), `plan_hold_update` (→ `HoldUpdate { row_status, conflict }`). **The row comes first** (PR 2, `8418873`): a repeat of what was applied answers whatever the accounts' status now; the accounts' `HoldResolution` check applies only while the hold is pending. `TransactionType::Transfer.posted_status()` is `Posted` (D1).
- **Row locks and the pool.** The PG pool has 10 connections (`main.rs:133`). A request that holds a row lock and waits for a second connection can wait forever when every connection is held by requests queued on that lock. So post and void read the legs and the accounts **before** taking the lock, and every query after `BEGIN` runs on the transaction's connection. Both legs are locked with `find_by_correlation_id_for_update` (`transaction_repo.rs`), which the timeout poller's `FOR UPDATE SKIP LOCKED` (`lock_pending_group_in_tx`) then skips.
- **The timeout poller** (`service/pending_timeout.rs`) expires every timed-out pending row with a `tb_transfer_id`, grouped by `correlation_id`: it voids through TigerBeetle and writes `plan_hold_update(Void, …, row.transaction_type.posted_status())`. PB → normal holds need no change there.
- **Status rules** (`domain/account.rs`, `AccountStatus::check`): the PB account must allow `MoneyOut` (active or settling); the normal account `MoneyIn` (active only). Post and void need `HoldResolution` on both (anything but closed). Errors stay `PbAccountNotActive` / `NormalAccountNotActive` (Smithy `AccountNotActiveError`).
- **TigerBeetle.** Pools and normal accounts carry `DEBITS_MUST_NOT_EXCEED_CREDITS`; a pending debit reserves funds. A transfer over what the pool holds fails with `ExceedsBalance` (`classify_transfer_error`, `ledger_repo.rs`), which the service turns into `InsufficientFunds { available }`. A transfer racing a close gets `TbAccountClosed` → 409 `AccountNotActive`.
- **Replays** go through `check_replay` (`service/idempotency.rs:50-61`): type, account, reference, amount, then an ordered `extra` list; the message names the first field that differs.
- **`TransactionRecord` literals.** Adding `category` breaks every full struct literal (E0063). After PR 5: `repository/transaction_repo.rs` (`into_domain`), and the test helpers in `domain/transaction.rs` (`make`), `service/idempotency.rs` (`row`), `service/pending_timeout.rs` (`pending`), `service/reversal.rs` (`reversal`, PR 3), `service/deposit_refund.rs` (`deposit`, PR 4), `service/withdrawal_common.rs` (`withdrawal_row`, PR 5) and `admin/handlers.rs` (`row` in `mod tests`, PR 4). Each has a `destination_vpa: …,` line after PR 5.
- **SELECT lists.** After PR 5 every `transactions` query in `transaction_repo.rs` ends its column list with `destination_vpa, created_at, updated_at` (14 at `5ba02e2` before PR 5's rename, plus PR 5's). `TransactionRow` is `sqlx::FromRow`, so a list that misses a column fails at run time with "no column found". The `normal_accounts` queries end with `kyc_tier, status, created_at, updated_at` (5 in `normal_account_repo.rs`; `pb_account_repo.rs` has the same text and is not touched).
- **Admin today.** The transfer page (`admin/transfer_handlers.rs`, `transfer_detail`, and `templates/admin/transfer_detail.html`) takes the normal leg as "Source (Normal)" and the PB leg as "Destination (PB)", and its Post and Void call `TransferService` with the row's account. The history fragments already render each row's own direction (`account_transfers_fragment`, `normal_transfers_fragment`). The transaction page's Post and Void (PR 4's `HoldKind`) don't handle transfer legs.
- **Crate layout.** `pba-service` is a binary crate; unit tests live in `#[cfg(test)]` modules. `just lint` is `cargo clippy -p pba-service -- -D warnings`, so code with no caller and struct fields never read fail the lint. rustc treats an item under `allow(dead_code)` as used, and so everything it calls.
- **E2E suites.**
  - `tests/e2e.rs` runs `tests/features` through the SDK; `tests/ui_e2e.rs` runs `tests/ui_features` **and** every `tests/features` scenario not tagged `@api`. Every new API scenario carries `@api`.
  - Postgres is recreated by every `just e2e-start`, so the new migrations run each time; the TigerBeetle data in `.tb_data/test` survives. Scenarios run one at a time; the poller runs every second.
  - cucumber matches `And` with the keyword before it. Action steps are `#[when]`, assertions `#[then]`. Two step definitions that match one step text make cucumber refuse it as ambiguous; every new step text below was checked against the existing ones.

---

## Code from PRs 2–5 this plan relies on

**PR 2 — committed on `pba-stack/2-account-status` through `a48733e`.** Used as is:
- `AccountStatus::check`, `AccountUse::{MoneyIn, MoneyOut, HoldResolution}` (`domain/account.rs`).
- `SingleBalance::available()`, `PoolBalance::available_self/others()`, `get_single_balance`, `get_balance`, `create_transfer`, `create_pending_transfer` (`repository/ledger_repo.rs`).
- `TransactionType::posted_status()`; `check_row`, `RowCheck`, `resolve_hold`, `plan_hold_update`, `HoldAction`, `HoldUpdate` (`service/hold.rs`); `check_replay`, `ReplayFingerprint` (`service/idempotency.rs`).
- `find_by_correlation_id_for_update`, `insert_in_tx`, `update_tb_transfer_id_in_tx`, `update_status_in_tx`, `find_by_idempotency_key` (`repository/transaction_repo.rs`).
- Smithy mixins `MoneyMovementOperation`, `HoldOperation`, `AuthenticatedOperation`; `IdempotencyKeyConflictError` (`model/common.smithy`).
- API steps: `I set the (PB|normal) account status to "…"`, `the (PB|normal) account's status is set to "…" directly in the database`, `the operation is (allowed|refused)`, `TigerBeetle has the (PB|normal) account (open|closed)` (`tests/steps/account_status_steps.rs`); `the available (self|others|total) should be …`, `the pending debits from (self|others) should be …` (`tests/steps/deposit_steps.rs`); the hold steps and `db()` (`tests/steps/hold_steps.rs`).
- UI steps: `the (PB|normal) account page shows available (self|others|total|balance) as "…"` (`tests/ui_steps/status_steps.rs`).

**PR 3 — implemented on `pba-stack/3-partial-reversals` through `5ba02e2` (all four commits) when this plan was written; not merged.** Recheck in Task 0:

| PR 3 code | Where this plan uses it | What to check |
|---|---|---|
| `reverse_transfer` step 5 refuses anything but a normal-side outbound `transfer` (`wrong_type`) | Task 4 relies on it; Task 5 tests it | the check is unchanged |
| `resolve_transfer`'s `if source_row.transaction_type != TransactionType::Transfer {` and `self.check_hold_accounts(&legs).await?;`; `check_hold_accounts` (`transfer_service.rs:298-369`) | Task 3 moves `check_hold_accounts` to `hold.rs`; Task 4 replaces the type check | text anchors |
| `PbaWorld::concurrent_failure_kinds` (`tests/e2e.rs`) | the concurrent transfer steps (Task 5) | name and type `Option<Vec<String>>` |
| `tests/steps/reversal_steps.rs` (imports `cucumber::{then, when}`, `crate::PbaWorld`) | Task 4 appends a step | the imports |
| `transfer_detail` with `status_css_class`, `is_original`, `reversals`, `reversals_unavailable`, `remaining`; the comment `// Identify source (normal) and destination (pb) legs` and `let (source_leg, dest_leg) = match (source_leg, dest_leg) {`; `post_transfer` / `void_transfer` (`admin/transfer_handlers.rs`, 585 lines) | Task 6 edits by these texts | text anchors |
| `templates/admin/transfer_detail.html`: `Normal → PB transfer`, `Source (Normal)`, `Source Holder`, `Destination (PB)`, `Destination Holder`, the `Description` row | Task 6 edits by these texts | text anchors |
| UI steps `I land on the transfer detail page`, `the transfer detail page shows status "…"`, `I click the post button on the transfer detail page`, `the Reverse button is not visible on the transfer detail page` (`tests/ui_steps/transfer_steps.rs`) | Task 6 reuses them | unchanged |
| `service/reversal.rs` test helper `reversal()` | Task 3 adds `category` | location |

**PR 4 — shipped as #54.** Recheck in Task 0. PR 4's review moved some of this code (recorded 2026-12-14); where the table or a step below says otherwise, use these places:

- `render` and `prefixed` are `pub(super)` in `admin/page.rs`. New admin modules import them from `super::page`, not `super::handlers`.
- `HoldKind`, `HoldKind::of`, the `row(…)` helper and the HoldKind tests are in `admin/hold_kind.rs` `mod tests`, not in `admin/handlers.rs`. The transaction-page dispatch is `resolve()` in `admin/transaction_actions.rs`.
- `HoldActionForm` and `action_failure` are in `admin/hold_action.rs`, and its log field is `hold_id`. Admin forms that move money take a fresh idempotency key with each rendering (`admin/refund_form.rs`) and keep what was entered after an error.
- `hold_timeout(pending, timeout_seconds: Option<i64>, default_seconds) -> Result<Option<u32>, AppError>`, `check_description` and `MAX_DESCRIPTION_CHARS` (256 characters) move to `service/hold_request.rs` in PR 5. A timeout without `pending` is 400 there.
- `TransactionSummary` has an optional `reverses_transaction_id`. `LedgerRepo::create_posted_transfer` returns the TigerBeetle id of a transfer made at once.


| PR 4 code (its plan's task) | Where this plan uses it | What to check |
|---|---|---|
| `pub(super) fn render` and `pub(super) fn prefixed` in `admin/handlers.rs` (Task 4) | the new `admin/pb_transfer_handlers.rs` (Task 6) | both are `pub(super)` |
| `HoldKind` and its test, renamed by PR 5 to `transfer_legs_and_payment_refunds_are_not_posted_from_this_page`, with the `row(…)` helper (a full `TransactionRecord` literal) in `admin/handlers.rs` `mod tests` (Task 3) | Task 3 adds `category` to `row`; Task 6 adds the PB → normal legs to that test | names |
| `service/deposit_refund.rs` test helper `deposit()` (Task 1) | Task 3 adds `category` | location |
| `pub const DEPOSIT_REFUND_CODE: u16 = 150;` after `PAYMENT_REFUND_CODE` in `ledger_repo.rs` (Task 1) | Task 3 adds code 420 after it | text anchor |
| `deposit_refund_service` in `AppState` and `main.rs` (Task 2) | Task 5 adds `pb_transfer_service` the same way | none expected |
| `README.md` row `…/deposit-refunds/{id}/void`; header `Money out (withdrawals, reversals, deposit refunds)` (Task 2) | Tasks 1, 2 and 5 edit after them | text anchors |
| `mod deposit_refund_handlers;` in `admin.rs`; `pub mod deposit_refund_steps;` in both step module lists | Tasks 1, 5 and 6 add modules in alphabetical order | the lists |

**PR 5 — shipped as #55 (2026-12-14).** Its plan's final section, "Departures", lists where it differs from its plan. Recheck in Task 0. Where the table below says otherwise, use these places:

- `hold_timeout(pending, timeout_seconds: Option<i64>, default_seconds)` is in `service/hold_request.rs`, with `check_description` and `MAX_DESCRIPTION_CHARS`. A timeout without `pending` is 400. `NewWithdrawal::hold_timeout(default)` wraps it.
- `withdrawal_common` is three files: `withdrawal_common.rs` (the `withdrawal_row()` test helper is in its `mod tests`), `withdrawal_common/record.rs` and `withdrawal_common/resolve.rs`.
- The transaction repository is `repository/transaction_repo/{holds,listing,lookups,reversals,writes}.rs`. `set_destination_in_tx` is in `writes.rs`, and every SELECT list there gained the destination columns.
- Post and void read the account under the row lock, on the locked transaction's connection (`get_account_in_tx`). PB → normal post and void do the same.
- `api/dto.rs` has no `mod tests`. Tasks that append DTO tests create one at its end, with `use super::*;`.
- After PR 5's review, `withdrawal_common` has a fourth file, `withdrawal_common/replay.rs`, with the replay check. `record_or_replay` in `record.rs` handles same-key requests that race: when the insert fails on the key's unique index, it rolls back, reads the winner's row on the pool and replays it. The PB → normal transfer create has the same race and uses the same approach. Withdrawal replays name each destination part that differs (`destination_ifsc differs`); this plan's own `destination differs` names the destination normal account and stays.
- `NewWithdrawal::check_amount` refuses a hold of 0 in the service.
- Steps: the two-phase withdrawal steps are in `tests/steps/withdrawal_hold_steps.rs`; the PG and TigerBeetle row checks are in `tests/steps/withdrawal_row_steps.rs`; `withdrawal_steps.rs` keeps the legacy steps.
- A withdrawal made at once records its TigerBeetle id through `LedgerRepo::create_posted_transfer`. A PB → normal transfer made at once does the same.
- `smithy-build` leaves three orphans to delete each time: `protocol_serde/shape_void_normal_account_deposit_input.rs`, `protocol_serde/shape_transfer_already_reversed_error.rs` and `types/error/_transfer_already_reversed_error.rs`.

Original table:

| PR 5 code (its plan's task) | Where this plan uses it | What to check |
|---|---|---|
| Migration `20261211000002_withdrawal_destination.sql`; no later one (Task 1) | Tasks 1 and 3 add `…03` and `…04` | the last migration |
| `TransactionRecord`/`TransactionRow` fields `destination_ifsc`, `destination_account_masked`, `destination_vpa`; every SELECT list ending `destination_vpa, created_at, updated_at` (Task 1) | Task 3 adds `category` after `destination_vpa` | the count of that text; the `destination_vpa: ` literal lines |
| `set_destination_in_tx` in `transaction_repo.rs` (Task 1) | Task 3 adds `set_category_in_tx` after it | text anchor |
| `pub fn hold_timeout(pending: bool, requested: Option<u32>, default_seconds: u32) -> Result<Option<u32>, AppError>` in `service/withdrawal_common.rs`; the test helper `withdrawal_row()` (Tasks 1, 2) | the PB transfer service; Task 3 adds `category` to the literal | signature, location |
| `#[cfg(test)] mod tests` at the end of `api/dto.rs` (Task 2) | Tasks 1, 2 and 5 append tests to it | exists, with `use super::*;` |
| The poller and `lock_pending_group_in_tx` comments naming "payment refunds, deposit refunds and withdrawals" (Task 2) | Task 5 adds transfers to normal accounts | the wording |
| `WithdrawalSeen`, `last_withdrawal`, `previous_withdrawal_id` before `db` in `tests/e2e.rs` (Task 2) | Task 5 adds `PbTransferSeen` after `WithdrawalSeen` | text anchors |
| `hold_steps.rs`: the three regexes with `(deposit|transfer|refund|withdrawal)` and the `"withdrawal" =>` arm of `hold_rows_filter` (Task 2) | Task 5 adds a hold kind | text anchors |
| Moves the normal withdraw step out of `tests/steps/normal_account_steps.rs` (Task 3) | none (this plan adds a new step file) | none expected |
| `main.smithy` gains `PostPBAccountWithdrawal`, `VoidPBAccountWithdrawal` (and the normal-account ones); `ListPBAccountTransactions` still follows them (Tasks 2, 3) | Task 5 inserts before `ListPBAccountTransactions` | text anchor |
| `model/normal_account.smithy`: `WithdrawFromNormalAccount` reworked; `CreateNormalAccount`, `ListNormalAccounts` and `NormalAccountMixin` untouched (Task 3) | Tasks 1 and 2 edit those three | text anchors |
| `api/handlers/normal.rs` withdraw handler reworked; `create_normal_account` and `list_normal_accounts` untouched (Task 3) | Tasks 1 and 2 | text anchors |
| `README.md` rows `/pb-accounts/{id}/withdrawals…` and `/normal-accounts/{id}/withdrawals/{id}/void`; `Repeating a refund, reversal or withdrawal with the same key…`; `A withdrawal can be held as pending…` (Tasks 2–4) | Tasks 1, 5 and 6 edit after or in them | text anchors |
| `WHAT.md` section "Withdrawing behind a hold" at the end (Task 3) | Task 5 appends after it | none expected |
| `templates/admin/account_detail.html` Withdraw link unchanged; `ui_steps/payment_steps.rs` `I select "Hold as pending" mode` clicks `input[name='mode'][value='pending']` | Task 6 | text anchors |

Line numbers below are at `a48733e` (PR 2) or `5ba02e2` (PR 3) as stated. PRs 3–5 don't touch `service/normal_account_service.rs`, `repository/normal_account_repo.rs`, `domain/normal_account.rs`, `domain/pool.rs`, `domain/transfer.rs`, `templates/admin/normal_accounts.html`, `templates/admin/normal_account_detail.html`, `tests/features/normal_account_lifecycle.feature` or `tests/steps/transfer_steps.rs`; Task 0 Step 2 confirms it. In every other file, edits are anchored by the text they quote.

### Decisions (taken 2026-12-14)

1. **`GET /normal-accounts` answers with the object the model declares**, `{accounts, total, offset, limit}`, instead of a bare array. The model is the published contract and the SDK can't read the array today; PR 1 left this fix for this PR. The PR description flags it for raw-JSON callers.
2. **The guard on the normal-account post/void routes keeps reversals working.** The stack plan says they "must refuse rows that aren't the normal-side *outbound* leg", but a reversal is posted and voided there by its normal-side **inbound** row. So the routes accept a normal → PB transfer's normal-side row and a reversal's normal-side row, and refuse everything else: a PB → normal transfer's normal-side row, and any PB row reached with a PB account id in the path. `reverse_transfer` needs no change; Task 5 tests that it refuses.
3. **A PB → normal transfer is posted and voided from the transfer page** (`/admin/transfers/{id}`), whose Post and Void now pick the service by `TransferKind`. Not through PR 4's transaction-page dispatch (`HoldKind`): that looks at one row, and the PB-side row of this kind can't be told from a reversal's; transfers and reversals are already posted from the transfer page.
4. **Replays compare destination, pool and category**, as the stack plan's `extra` says, besides type, account and amount.
5. **Free text.** `label` and `category` are free text, never interpreted (O4), at most 256 characters like `description`; blank counts as not given. A normal-account `idempotency_key` is 1–255 characters (the column is `VARCHAR(255)`). Anything else is 400 `ValidationError` naming the field.
6. **`timeout_seconds` follows PRs 4 and 5** (changed 2026-12-14). `timeout_seconds` without `pending` is 400, as it is for normal → PB transfers, deposit refunds and withdrawals, and anything outside 1 to `i32::MAX` is 400. The transfer service uses `hold_timeout` from `service/hold_request.rs`, and `label` and `category` are checked with the same 256-character rule as `check_description`.
7. **Commit 3 carries `#![allow(dead_code)]`** on the two new service modules; commit 5 removes both (as PR 4's decision 2 and PR 5's decision 6). Every other new item has a live caller in its commit.
8. **`category` stays out of the transaction lists** (`TransactionSummary`), as PR 5 kept the destination out. It is in the transfer responses, on both rows, and on the admin transfer page.
9. **The admin normal-account list keeps listing every account.** The paged query is a new `list_accounts_page(holder_id, offset, limit)` with `count_accounts(holder_id)`; the existing `list_accounts()` stays for the admin pages.
10. **A replayed create of a closed account doesn't call TigerBeetle**: TigerBeetle would answer `ExistsWithDifferentFlags` (the `CLOSED` flag), and a closed account exists there by construction.
11. **The admin destination is a text field with the PB holder's normal accounts suggested** (a `datalist`), so an operator can send to any normal account, as the API allows.
12. **Commit 1 (idempotent create) includes its Smithy change**, so it is followed by its own `chore(sdk)` and `test(e2e)` commits; the stack plan lists `chore(sdk)` only after commit 2.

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
| Full API e2e, full UI e2e | `pbx 'just api-e2e'` · `pbx 'just ui-e2e'` (Task 7 only) |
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

**Scenario names.** Every new normal-account scenario name contains `normal account`; every new PB → normal scenario name contains `to a normal account`. So `--name "[Nn]ormal account"` and `--name "to a normal account"` select them, with existing scenarios as regression checks.

**Git.** Each task ends with commit steps. Run them only after the user has reviewed that task's working tree. Stage explicit paths, never `git add -A` or `git add .`; never stage `docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-tasks.md`. Commit messages carry no attribution lines.

---

## File map

| File | Change |
|---|---|
| `crates/pba_service/src/db/migrations/20261211000003_normal_account_idempotency_label.sql` | **new**: `idempotency_key` (unique when set) and `label` on `normal_accounts` |
| `crates/pba_service/src/db/migrations/20261211000004_transaction_category.sql` | **new**: `category` on `transactions` |
| `crates/pba_service/src/domain/normal_account.rs` | `NormalAccount::label`; `NewNormalAccount` with `validate` and `first_difference` (Task 1) |
| `crates/pba_service/src/repository/normal_account_repo.rs` | `label` in every query; `create_account` with key and label (`ON CONFLICT DO NOTHING`); `find_by_idempotency_key` (Task 1); `list_accounts_page`, `count_accounts` (Task 2) |
| `crates/pba_service/src/repository/ledger_repo.rs` | `create_normal_account` treats `Exists` as created (Task 1); `PB_TO_NORMAL_TRANSFER_CODE = 420` (Task 3) |
| `crates/pba_service/src/service/normal_account_service.rs` | `create_account` PG first, replays, concurrent keys (Task 1) |
| `crates/pba_service/src/domain/pool.rs` | `PoolType::as_str`, `PoolType::parse` (Task 3) |
| `crates/pba_service/src/domain/account.rs` | `PurposeBoundAccount::tb_pool_account_id` (Task 3) |
| `crates/pba_service/src/domain/transfer.rs` | `TransferKind` (Task 3); `uses_normal_account_routes` (Task 4); `label` (Task 6) |
| `crates/pba_service/src/domain/transaction.rs` | `TransactionRecord::category` (Task 3) |
| `crates/pba_service/src/repository/transaction_repo.rs` | `category` in the row and every SELECT list; `set_category_in_tx` (Task 3); `lock_pending_group_in_tx` doc (Task 5) |
| `crates/pba_service/src/service/hold.rs` | `legs_allow_hold_resolution`, moved from `TransferService` (Task 3) |
| `crates/pba_service/src/service/pb_transfer.rs` | **new**: `NewPbTransfer`, `PbTransferResult`, `replay` (Task 3) |
| `crates/pba_service/src/service/pb_transfer_service.rs` | **new**: `PbTransferService` (Task 3) |
| `crates/pba_service/src/service.rs` | registers both |
| `crates/pba_service/src/service/transfer_service.rs` | uses `legs_allow_hold_resolution` (Task 3); the route guard (Task 4) |
| `crates/pba_service/src/service/pending_timeout.rs` | comment (Task 5) |
| test literals in `domain/transaction.rs`, `service/idempotency.rs`, `service/pending_timeout.rs`, `service/reversal.rs`, `service/deposit_refund.rs`, `service/withdrawal_common.rs`, `admin/handlers.rs` | `category: None` (Task 3) |
| `crates/pba_service/src/main.rs` | `PbTransferService` in `AppState` (Task 5) |
| `crates/pba_service/src/api/dto.rs` | `filled`; `CreateNormalAccountRequest::to_new_account`, `label` in the response (Task 1); `ListNormalAccountsQuery`, `ListNormalAccountsResponse` (Task 2); `PbTransferRequest`, `PbTransferResponse` (Task 5) |
| `crates/pba_service/src/api/handlers/normal.rs` | create (Task 1) and list (Task 2) handlers |
| `crates/pba_service/src/api/handlers/transfer.rs`, `api/routes.rs` | the PB transfer handlers and routes (Task 5) |
| `model/normal_account.smithy` | `CreateNormalAccount` (Task 1), `ListNormalAccounts` (Task 2), `label` in `NormalAccountMixin` (Task 1) |
| `model/pb_transfer.smithy` | **new**: `TransferFromPBAccount`, `PostPBAccountTransfer`, `VoidPBAccountTransfer`, `PbTransferResponseMixin` (Task 5) |
| `model/main.smithy` | the three operations (Task 5) |
| `crates/pba_client/`, `crates/pba_service/src/api/openapi.json` | regenerated (Tasks 1, 2, 5) |
| `crates/pba_service/src/admin/pb_transfer_handlers.rs` | **new**: the form (Task 6) |
| `crates/pba_service/src/admin.rs` | module and route (Task 6) |
| `crates/pba_service/src/admin/transfer_handlers.rs` | direction, pool and category; Post and Void by kind (Task 6) |
| `crates/pba_service/src/admin/normal_handlers.rs` | create passes a `NewNormalAccount` (Task 1); label in the list, the detail and the form (Task 6) |
| `crates/pba_service/src/admin/handlers.rs` | the `HoldKind` test gains the new legs (Task 6) |
| `crates/pba_service/templates/admin/pb_transfer.html` | **new** (Task 6) |
| `crates/pba_service/templates/admin/account_detail.html`, `transfer_detail.html`, `normal_accounts.html`, `normal_account_detail.html` | link; direction, pool, category; label (Task 6) |
| `crates/pba_service/tests/e2e.rs` | World fields (Tasks 1, 2, 5); `PbTransferSeen` (Task 5) |
| `crates/pba_service/tests/steps/normal_account_create_steps.rs` | **new**: keyed create (Task 1), list by holder (Task 2) |
| `crates/pba_service/tests/steps/pb_transfer_steps.rs` | **new** (Task 5) |
| `crates/pba_service/tests/steps/mod.rs` | registers both |
| `crates/pba_service/tests/steps/reversal_steps.rs` | a reversal's PB row through the normal route (Task 4) |
| `crates/pba_service/tests/steps/hold_steps.rs` | the `transfer to the normal account` hold (Task 5) |
| `crates/pba_service/tests/features/normal_account_lifecycle.feature` | keyed create and list scenarios (Tasks 1, 2) |
| `crates/pba_service/tests/features/transfer_reversal_two_phase.feature` | the guard scenario (Task 4) |
| `crates/pba_service/tests/features/pb_to_normal_transfer.feature` | **new** (Task 5) |
| `crates/pba_service/tests/ui_steps/pb_transfer_steps.rs`, `ui_steps/mod.rs`, `ui_steps/normal_account_steps.rs` | form and label steps (Task 6) |
| `crates/pba_service/tests/ui_features/pb_transfer_admin.feature` | **new** (Task 6) |
| `README.md` | endpoint rows (Tasks 1, 2, 5); idempotency paragraph (Tasks 1, 5); the pools and status table (Task 5, D6); admin sentence (Task 6) |
| `WHAT.md` | item 7 and a "Moving money to a normal account" section (Task 5, D6) |

---

### Task 0: Branch and docs commit

**Files:** none changed.

- [ ] **Step 1: Check that PR 5 is complete**

Run: `git log --oneline -16 pba-stack/5-withdrawals`
Expected: PR 5's commits, through `feat(admin): pending withdrawals and destination`, at or near the tip, on top of PR 4 and PR 3. If they are missing, stop: this plan starts from the finished PR 5.

Run: `git status --short`
Expected: only `?? docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-tasks.md` and this plan.

- [ ] **Step 2: Recheck the dependencies**

```bash
B=pba-stack/5-withdrawals
git ls-tree --name-only $B crates/pba_service/src/db/migrations/ | tail -3
git grep -c 'destination_vpa, created_at, updated_at' $B -- crates/pba_service/src/repository/transaction_repo.rs
git grep -n 'destination_vpa: ' $B -- crates/pba_service/src
git grep -n -e 'pub async fn set_destination_in_tx' -e 'Post and void of$' -e 'payment refunds, deposit refunds and withdrawals' \
    $B -- crates/pba_service/src/repository/transaction_repo.rs crates/pba_service/src/service/pending_timeout.rs
git grep -n -e 'pub fn hold_timeout' -e 'fn withdrawal_row' $B -- crates/pba_service/src/service/withdrawal_common.rs
git grep -n -e 'mod tests' -e 'use super::\*' $B -- crates/pba_service/src/api/dto.rs
git grep -n -e 'pub const PAYMENT_REFUND_CODE' -e 'pub const DEPOSIT_REFUND_CODE' $B -- crates/pba_service/src/repository/ledger_repo.rs
git grep -n -e 'fn check_hold_accounts' -e 'self.check_hold_accounts' \
    -e 'source_row.transaction_type != TransactionType::Transfer' -e '"wrong_type"' \
    $B -- crates/pba_service/src/service/transfer_service.rs
git grep -n -e 'pub(super) fn render' -e 'pub(super) fn prefixed' -e 'enum HoldKind' \
    -e 'are_not_posted_from_this_page' $B -- crates/pba_service/src/admin/handlers.rs
git grep -n -e '// Identify source (normal) and destination (pb) legs' -e 'let (source_leg, dest_leg) = match' \
    -e 'pub async fn post_transfer' -e 'pub async fn void_transfer' -e 'dest_purpose,' \
    $B -- crates/pba_service/src/admin/transfer_handlers.rs
git grep -n -e 'Normal → PB transfer' -e 'Source (Normal)' -e 'Source Holder' -e 'Destination (PB)' \
    -e 'Destination Holder' -e '<div>Description</div>' $B -- crates/pba_service/templates/admin/transfer_detail.html
git grep -n -F -e '(deposit|transfer|refund|withdrawal)' -e '"withdrawal" =>' $B -- crates/pba_service/tests/steps/hold_steps.rs
git grep -n -e 'pub struct WithdrawalSeen' -e 'concurrent_failure_kinds' -e 'previous_withdrawal_id' $B -- crates/pba_service/tests/e2e.rs
git grep -n -F -e 'the operation fails with' -e 'the transfer fails with' -e 'the reversal fails with "([^"]*)" reason' \
    -e 'I set the (PB|normal) account status to' -e 'the operation is (allowed|refused)' \
    -e 'TigerBeetle has the (PB|normal) account (open|closed)' -e 'I switch the current normal account to a fresh holder' \
    -e 'I wait (\d+) seconds? for the timeout poller' -e 'I initiate a pending reversal of (\d+) paisa on the last transfer$' \
    -e 'the last reversal has status' -e 'I create a pending deposit of (\d+) from IFSC' \
    -e 'described as "([^"]*)" with idempotency key' -e 'the payment should be rejected as insufficient funds' \
    $B -- crates/pba_service/tests/steps
git grep -n -F -e 'I select "Hold as pending" mode' -e 'I click the post button on the transfer detail page' \
    -e 'the Reverse button is not visible on the transfer detail page' -e 'I land on the transfer detail page' \
    -e 'the transfer detail page shows status' -e 'shows available (self|others|total|balance) as' \
    -e 'I should see "([^"]*)" on the page' -e 'I navigate to the new normal account form' \
    $B -- crates/pba_service/tests/ui_steps
git grep -n -F -e 'deposit-refunds/{id}/void' -e 'normal-accounts/{id}/withdrawals/{id}/void' \
    -e 'Repeating a refund, reversal or withdrawal' -e 'Money out (' -e 'never withdrawn' \
    -e 'Can be used for payments and withdrawals' -e 'A withdrawal can be held as pending' $B -- README.md
git grep -n -e 'When withdrawals are made' -e '## Withdrawing behind a hold' $B -- WHAT.md
git grep -n -e 'VoidPBAccountWithdrawal' -e 'ListPBAccountTransactions' $B -- model/main.smithy
git grep -n -e 'operation CreateNormalAccount' -e 'operation ListNormalAccounts' -e 'virtual_account_number: String' \
    $B -- model/normal_account.smithy
git show $B:crates/pba_service/src/service.rs
git show $B:crates/pba_service/src/admin.rs | head -10
git show $B:crates/pba_service/tests/steps/mod.rs
git show $B:crates/pba_service/tests/ui_steps/mod.rs
git diff --stat a48733e $B -- \
    crates/pba_service/src/service/normal_account_service.rs \
    crates/pba_service/src/repository/normal_account_repo.rs \
    crates/pba_service/src/domain/normal_account.rs \
    crates/pba_service/src/domain/pool.rs \
    crates/pba_service/src/domain/transfer.rs \
    crates/pba_service/templates/admin/normal_accounts.html \
    crates/pba_service/templates/admin/normal_account_detail.html \
    crates/pba_service/tests/features/normal_account_lifecycle.feature \
    crates/pba_service/tests/steps/transfer_steps.rs
```

Expected:
- the last migration is `20261211000002_withdrawal_destination.sql`;
- the count of `destination_vpa, created_at, updated_at` (PR 3 leaves 14, plus any PR 4 or 5 query); note it, Task 3 checks it;
- the `destination_vpa: ` lines: the struct and row definitions, `into_domain`, `record_withdrawal`'s result, and one per full test literal in `domain/transaction.rs`, `service/idempotency.rs`, `service/pending_timeout.rs`, `service/reversal.rs`, `service/deposit_refund.rs`, `service/withdrawal_common.rs` and `admin/handlers.rs`. A literal in another file gets `category: None` in Task 3 too;
- PR 5's poller and repository comments; if their wording differs, Task 5's edit adds "transfers to normal accounts" to the list as it stands;
- `hold_timeout` with the signature above; `mod tests` with `use super::*;` at the end of `dto.rs`;
- both refund codes; `check_hold_accounts`, its call, the type check and `"wrong_type"` in `transfer_service.rs`;
- PR 4's `pub(super)` helpers, `HoldKind` and its test; PR 3's transfer page anchors;
- every step text listed under "Code from PRs 2–5";
- the README and `WHAT.md` lines Tasks 1, 2, 5 and 6 edit;
- `service.rs` lists `pb_payment_service` (the new modules go after it); `admin.rs` lists `normal_handlers`; both step lists are alphabetical and hold neither `normal_account_create_steps` nor `pb_transfer_steps`;
- the `git diff --stat` prints nothing, so the line numbers cited for those files hold.

If anything differs, note it and adjust the step that uses it before writing code: a renamed function changes only its call sites here; a moved line is found by its text.

- [ ] **Step 3: Create the branch**

```bash
git checkout -b pba-stack/6-pb-to-normal pba-stack/5-withdrawals
```

- [ ] **Step 4: Commit the plan**

```bash
git add docs/superpowers/plans/2026-12-14-pr6-pb-to-normal.md
git commit -m "docs: plan for PR 6"
```

---

### Task 1: Idempotent normal-account create

Three commits: the feature (migration, domain, repository, ledger, service, API and model), the regenerated SDK, and the e2e steps and scenarios. The steps need the regenerated SDK, so they are written first against a locally regenerated SDK and watched fail against a server with no new code.

**Files:**
- Modify: `model/normal_account.smithy` (`CreateNormalAccount`, lines 4-19; `NormalAccountMixin`, after `virtual_account_number: String`)
- Regenerate: `crates/pba_client/`, `crates/pba_service/src/api/openapi.json`
- Modify: `crates/pba_service/tests/e2e.rs` (World fields before `db`)
- Create: `crates/pba_service/tests/steps/normal_account_create_steps.rs`
- Modify: `crates/pba_service/tests/steps/mod.rs`
- Modify: `crates/pba_service/tests/features/normal_account_lifecycle.feature` (append)
- Create: `crates/pba_service/src/db/migrations/20261211000003_normal_account_idempotency_label.sql`
- Modify: `crates/pba_service/src/domain/normal_account.rs` (struct, lines 8-23; tests, lines 33-49)
- Modify: `crates/pba_service/src/repository/normal_account_repo.rs` (imports line 6; `NormalAccountRow` lines 14-28; `into_domain` lines 31-49; `create_account` lines 57-85; after `get_account`, line 103)
- Modify: `crates/pba_service/src/repository/ledger_repo.rs` (imports; `create_normal_account`, lines 363-377; a new test module at the end)
- Modify: `crates/pba_service/src/service/normal_account_service.rs` (imports lines 5-7; `create_account`, lines 28-51)
- Modify: `crates/pba_service/src/api/dto.rs` (top; `CreateNormalAccountRequest`, `NormalAccountResponse`; `mod tests`)
- Modify: `crates/pba_service/src/api/handlers/normal.rs` (imports line 9; `create_normal_account`, lines 13-36)
- Modify: `crates/pba_service/src/admin/normal_handlers.rs` (imports; the `create_account` call in `create_normal_account`)
- Modify: `README.md`

- [ ] **Step 1: Add the fields to the model**

In `model/normal_account.smithy`, replace `CreateNormalAccount` (lines 4-19, its doc comment included) with:

```smithy
/// Create a new normal (non-purpose-bound) account.
///
/// With an `idempotency_key`, repeating the request returns the account the
/// key first made, and completes it if an earlier attempt stopped part way.
/// The same key with a different holder, origin or label returns
/// IdempotencyKeyConflict. Without a key, every request makes a new account.
@http(method: "POST", uri: "/normal-accounts", code: 201)
operation CreateNormalAccount with [AuthenticatedOperation] {
    input := {
        @required
        holder_id: String

        origin_ifsc: String

        origin_account_number: String

        /// Free text stored with the account and returned; PBA never
        /// interprets it. At most 256 characters.
        label: String

        /// 1 to 255 characters, unique across normal accounts.
        idempotency_key: String
    }
    output := with [NormalAccountMixin] {}
    errors: [
        ValidationError
        IdempotencyKeyConflictError
    ]
}
```

In `NormalAccountMixin`, after `virtual_account_number: String` add:

```smithy

    /// Free text given at create; PBA never interprets it.
    label: String
```

Run (host, repo root): `just smithy-validate`
Expected: no errors.

- [ ] **Step 2: Regenerate the SDK (not committed yet)**

Run (host): `just smithy-build`, then the orphan check from Commands; delete what it lists.
Run: `git status --short crates/pba_client crates/pba_service/src/api/openapi.json`
Expected: `create_normal_account` input and output changed (`label`, `idempotency_key`), the normal-account output types gain `label`, `openapi.json` changed.

- [ ] **Step 3: Add the World fields and the steps**

In `crates/pba_service/tests/e2e.rs`, before the field `db: Option<sqlx::PgPool>,` and its doc comment add:

```rust
    /// The normal account a create returned before the last one (to compare
    /// a replay), and the label of the last one a keyed create returned
    previous_normal_account_id: Option<String>,
    last_normal_label: Option<String>,
```

and in `Default`, before `db: None,` add:

```rust
            previous_normal_account_id: None,
            last_normal_label: None,
```

In `crates/pba_service/tests/steps/mod.rs`, after `pub mod idempotency_steps;` add `pub mod normal_account_create_steps;`.

Create `crates/pba_service/tests/steps/normal_account_create_steps.rs`:

```rust
//! Steps for creating normal accounts with an idempotency key and a label.
//! They record the account (`last_normal_account_id`, keeping the one before
//! it in `previous_normal_account_id`) or the error.

use cucumber::{given, then, when};
use uuid::Uuid;

use super::hold_steps::db;
use crate::PbaWorld;

/// Records what a create step got back: the account id and its label, or
/// the error.
fn record(world: &mut PbaWorld, result: Result<(String, Option<String>), crate::PbaError>) {
    match result {
        Ok((id, label)) => {
            world.previous_normal_account_id = world.last_normal_account_id.take();
            world.last_normal_account_id = Some(id);
            world.last_normal_label = label;
            world.last_error = None;
        }
        Err(err) => world.last_error = Some(err),
    }
}

async fn create_keyed(world: &mut PbaWorld, holder: &str, label: Option<String>, key: &str) {
    let result = world
        .client
        .create_normal_account()
        .holder_id(holder)
        .set_label(label)
        .idempotency_key(key)
        .send()
        .await
        .map(|out| (out.id().to_string(), out.label().map(str::to_string)))
        .map_err(|e| crate::pba_error(&e));
    record(world, result);
}

#[when(regex = r#"^I create a normal account for holder "([^"]*)" with idempotency key "([^"]*)"$"#)]
async fn create_with_key(world: &mut PbaWorld, holder: String, key: String) {
    create_keyed(world, &holder, None, &key).await;
}

#[when(
    regex = r#"^I create a normal account for holder "([^"]*)" labelled "([^"]*)" with idempotency key "([^"]*)"$"#
)]
async fn create_labelled_with_key(world: &mut PbaWorld, holder: String, label: String, key: String) {
    create_keyed(world, &holder, Some(label), &key).await;
}

/// A create that wrote its row and stopped before TigerBeetle: the row
/// holds the key, and its TigerBeetle account (derived from the row id, as
/// the service derives it) doesn't exist.
#[given(
    regex = r#"^a normal account row for holder "([^"]*)" with idempotency key "([^"]*)" exists only in the database$"#
)]
async fn row_only_in_database(world: &mut PbaWorld, holder: String, key: String) {
    let id = Uuid::now_v7();
    let tb_account_id = u128::from_be_bytes(*id.as_bytes());
    sqlx::query(
        "INSERT INTO normal_accounts (id, holder_id, tb_account_id, idempotency_key) \
         VALUES ($1, $2, $3::numeric, $4)",
    )
    .bind(id)
    .bind(&holder)
    .bind(tb_account_id.to_string())
    .bind(&key)
    .execute(db(world).await)
    .await
    .unwrap_or_else(|e| panic!("Failed to insert the normal account row: {e}"));
    world.last_normal_account_id = Some(id.to_string());
}

#[then("the normal account create returned the same account")]
async fn same_account(world: &mut PbaWorld) {
    assert!(
        world.last_error.is_none(),
        "the create failed: {:?}",
        world.last_error
    );
    let last = world.last_normal_account_id.as_deref().expect("No account recorded");
    assert_eq!(
        world.previous_normal_account_id.as_deref(),
        Some(last),
        "the replay made a new account"
    );
}

#[then(regex = r#"^the normal account label is "([^"]*)"$"#)]
async fn label_is(world: &mut PbaWorld, expected: String) {
    assert!(
        world.last_error.is_none(),
        "the create failed: {:?}",
        world.last_error
    );
    assert_eq!(world.last_normal_label.as_deref(), Some(expected.as_str()));
}
```

These existing steps are reused, unchanged: `the response is successful` (`normal_account_steps.rs`), `the operation fails with "…"` (`transfer_steps.rs`, reads `last_error.kind`), `the error message contains "…"` (`common_steps.rs`), `TigerBeetle has the normal account open` (`account_status_steps.rs`), `I deposit … paisa to the normal account` and `the normal account balance is …` (`normal_account_steps.rs`).

- [ ] **Step 4: Write the failing scenarios**

Append to `crates/pba_service/tests/features/normal_account_lifecycle.feature`:

```gherkin

  # Idempotent create. A key is unique across normal accounts; the PG row is
  # written before the TigerBeetle account.

  @api
  Scenario: Creating a normal account twice with one idempotency key returns the same account
    When I create a normal account for holder "na-key-ann-01" labelled "savings" with idempotency key "na-key-ann-1"
    And I create a normal account for holder "na-key-ann-01" labelled "savings" with idempotency key "na-key-ann-1"
    Then the normal account create returned the same account
    And the normal account label is "savings"

  @api
  Scenario: A normal account create with a used idempotency key and a different holder is refused
    When I create a normal account for holder "na-key-ben-01" with idempotency key "na-key-ben-1"
    And I create a normal account for holder "na-key-ben-02" with idempotency key "na-key-ben-1"
    Then the operation fails with "IdempotencyKeyConflict"
    And the error message contains "holder_id differs"

  @api
  Scenario: A normal account create with a used idempotency key and a different label is refused
    When I create a normal account for holder "na-key-cat-01" labelled "savings" with idempotency key "na-key-cat-1"
    And I create a normal account for holder "na-key-cat-01" labelled "household" with idempotency key "na-key-cat-1"
    Then the operation fails with "IdempotencyKeyConflict"
    And the error message contains "label differs"

  @api
  Scenario: A normal account whose create stopped before TigerBeetle is completed by a retry with the same key
    Given a normal account row for holder "na-key-dan-01" with idempotency key "na-key-dan-1" exists only in the database
    When I create a normal account for holder "na-key-dan-01" with idempotency key "na-key-dan-1"
    Then the normal account create returned the same account
    And TigerBeetle has the normal account open
    When I deposit 1000 paisa to the normal account
    Then the normal account balance is 1000
```

Creating an account without a key is covered by the existing scenarios at the top of the feature.

Run the e2e sequence with `--name "[Nn]ormal account"`.
Expected: the server has no new code. It ignores the key and the label, so the first scenario makes two accounts and returns no label, and the two conflict scenarios succeed where they should fail. The last fails at its `Given`: the column `idempotency_key` doesn't exist yet. The existing normal-account scenarios pass.

- [ ] **Step 5: Write the failing unit tests**

In `crates/pba_service/src/domain/normal_account.rs`, in `mod tests`, after `use super::*;` add:

```rust

    fn account() -> NormalAccount {
        NormalAccount {
            id: Uuid::from_u128(1),
            holder_id: "holder-1".into(),
            origin_ifsc: Some(Ifsc::parse("HDFC0001234").unwrap()),
            origin_account_number: Some(AccountNumber::parse("1234567890").unwrap()),
            vpa: None,
            virtual_ifsc: None,
            virtual_account_number: None,
            tb_account_id: 1,
            kyc_tier: "minimum".into(),
            status: AccountStatus::Active,
            label: Some("savings".into()),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    /// The request that made `account`.
    fn same_request() -> NewNormalAccount<'static> {
        NewNormalAccount {
            holder_id: "holder-1",
            origin_ifsc: Some(Ifsc::parse("HDFC0001234").unwrap()),
            origin_account_number: Some(AccountNumber::parse("1234567890").unwrap()),
            label: Some("savings"),
            idempotency_key: Some("k-1"),
        }
    }

    #[test]
    fn the_same_request_differs_in_nothing() {
        assert_eq!(same_request().first_difference(&account()), None);
    }

    #[test]
    fn a_different_holder_is_named() {
        let request = NewNormalAccount {
            holder_id: "holder-2",
            ..same_request()
        };
        assert_eq!(request.first_difference(&account()), Some("holder_id"));
    }

    #[test]
    fn a_different_origin_is_named() {
        let no_ifsc = NewNormalAccount {
            origin_ifsc: None,
            ..same_request()
        };
        assert_eq!(no_ifsc.first_difference(&account()), Some("origin_ifsc"));
        let other_number = NewNormalAccount {
            origin_account_number: Some(AccountNumber::parse("9999999999").unwrap()),
            ..same_request()
        };
        assert_eq!(
            other_number.first_difference(&account()),
            Some("origin_account_number")
        );
    }

    #[test]
    fn a_different_or_missing_label_is_named() {
        for label in [Some("household"), None] {
            let request = NewNormalAccount {
                label,
                ..same_request()
            };
            assert_eq!(request.first_difference(&account()), Some("label"), "{label:?}");
        }
    }

    #[test]
    fn a_label_is_at_most_256_characters() {
        let longest = "x".repeat(256);
        let too_long = "x".repeat(257);
        let ok = NewNormalAccount {
            label: Some(longest.as_str()),
            ..same_request()
        };
        assert!(ok.validate().is_ok());
        let refused = NewNormalAccount {
            label: Some(too_long.as_str()),
            ..same_request()
        };
        let message = refused.validate().unwrap_err();
        assert!(message.contains("label") && message.contains("256"), "{message}");
    }

    #[test]
    fn an_idempotency_key_is_1_to_255_characters() {
        let longest = "k".repeat(255);
        let too_long = "k".repeat(256);
        for key in ["", too_long.as_str()] {
            let request = NewNormalAccount {
                idempotency_key: Some(key),
                ..same_request()
            };
            let message = request.validate().unwrap_err();
            assert!(message.contains("idempotency_key"), "{message}");
        }
        let ok = NewNormalAccount {
            idempotency_key: Some(longest.as_str()),
            ..same_request()
        };
        assert!(ok.validate().is_ok());
    }
```

Append to `crates/pba_service/src/repository/ledger_repo.rs`:

```rust

#[cfg(test)]
mod create_account_tests {
    use super::*;

    #[test]
    fn an_account_that_exists_as_asked_counts_as_created() {
        assert!(already_exists(&[CreateAccountErrorKind::Exists]));
    }

    #[test]
    fn an_account_that_exists_differently_is_an_error() {
        assert!(!already_exists(&[CreateAccountErrorKind::ExistsWithDifferentFlags]));
        assert!(!already_exists(&[CreateAccountErrorKind::ExistsWithDifferentCode]));
        assert!(!already_exists(&[CreateAccountErrorKind::ExistsWithDifferentLedger]));
        assert!(!already_exists(&[]));
    }
}
```

In `crates/pba_service/src/api/dto.rs`, at the end of `mod tests` (PR 5), add:

```rust

    #[test]
    fn a_normal_account_request_without_the_new_fields_has_no_key_and_no_label() {
        let req: CreateNormalAccountRequest =
            serde_json::from_str(r#"{"holder_id": "h-1"}"#).unwrap();
        let account = req.to_new_account().unwrap();
        assert_eq!(
            (account.holder_id, account.label, account.idempotency_key),
            ("h-1", None, None)
        );
        assert_eq!(account.origin_ifsc, None);
    }

    #[test]
    fn a_blank_label_counts_as_not_given() {
        let req: CreateNormalAccountRequest = serde_json::from_str(
            r#"{"holder_id": "h-1", "label": "  ", "idempotency_key": "k-1"}"#,
        )
        .unwrap();
        let account = req.to_new_account().unwrap();
        assert_eq!((account.label, account.idempotency_key), (None, Some("k-1")));
    }

    #[test]
    fn a_malformed_origin_ifsc_is_a_validation_error() {
        let req: CreateNormalAccountRequest =
            serde_json::from_str(r#"{"holder_id": "h-1", "origin_ifsc": "HDFC1234"}"#).unwrap();
        assert!(matches!(
            req.to_new_account(),
            Err(crate::error::AppError::Validation(_))
        ));
    }
```

Run: `pbx 'cargo test -p pba-service --bin pba-service -- normal_account create_account_tests'`
Expected: compile errors: no `NewNormalAccount`, no field `label` on `NormalAccount`, no `already_exists`, no `to_new_account`.

- [ ] **Step 6: The migration, the domain and the repository**

Create `crates/pba_service/src/db/migrations/20261211000003_normal_account_idempotency_label.sql` by hand (the stack plan reserves this version):

```sql
-- Idempotent normal-account create and a free-text label.
--
-- idempotency_key: a create carrying a key an account already holds returns
-- that account. The row is written before the TigerBeetle account, so a
-- retry with the same key completes an attempt that stopped between the two
-- writes. Unique across normal accounts; NULL for creates without a key and
-- for older accounts.
--
-- label: stored and returned, never interpreted.
--
-- See docs/superpowers/specs/2026-12-10-refunds-payouts-account-status-design.md (C7, K9).

ALTER TABLE normal_accounts
    ADD COLUMN idempotency_key VARCHAR(255) NULL,
    ADD COLUMN label           TEXT NULL;

CREATE UNIQUE INDEX uq_normal_accounts_idempotency
    ON normal_accounts (idempotency_key) WHERE idempotency_key IS NOT NULL;
```

PR 3's `build.rs` makes cargo embed it on the next build.

In `crates/pba_service/src/domain/normal_account.rs`:

1. In `NormalAccount`, after `pub status: AccountStatus,` add:

```rust
    /// Free text the caller gave at create; PBA never interprets it.
    pub label: Option<String>,
```

2. After `tb_normal_id` (ends line 31), before `#[cfg(test)]`, add:

```rust

/// The longest label accepted, as for descriptions.
const MAX_LABEL_CHARS: usize = 256;
/// The longest idempotency key the column holds.
const MAX_KEY_CHARS: usize = 255;

/// A normal account a caller asks for.
#[derive(Debug, Clone, Default)]
pub struct NewNormalAccount<'a> {
    pub holder_id: &'a str,
    pub origin_ifsc: Option<Ifsc>,
    pub origin_account_number: Option<AccountNumber>,
    /// Free text stored with the account; PBA never interprets it.
    pub label: Option<&'a str>,
    /// Makes the create safe to retry: the same key returns the account it
    /// made.
    pub idempotency_key: Option<&'a str>,
}

impl NewNormalAccount<'_> {
    /// Checks the free-text fields; the message names the field at fault.
    pub fn validate(&self) -> Result<(), String> {
        if self.label.is_some_and(|l| l.chars().count() > MAX_LABEL_CHARS) {
            return Err(format!("label must be at most {MAX_LABEL_CHARS} characters"));
        }
        match self.idempotency_key {
            Some(key) if key.is_empty() || key.chars().count() > MAX_KEY_CHARS => Err(format!(
                "idempotency_key must be 1 to {MAX_KEY_CHARS} characters"
            )),
            _ => Ok(()),
        }
    }

    /// The first field in which `account`, made earlier with the same
    /// idempotency key, differs from this request; `None` when it is the
    /// same request.
    pub fn first_difference(&self, account: &NormalAccount) -> Option<&'static str> {
        if account.holder_id != self.holder_id {
            Some("holder_id")
        } else if account.origin_ifsc != self.origin_ifsc {
            Some("origin_ifsc")
        } else if account.origin_account_number != self.origin_account_number {
            Some("origin_account_number")
        } else if account.label.as_deref() != self.label {
            Some("label")
        } else {
            None
        }
    }
}
```

In `crates/pba_service/src/repository/normal_account_repo.rs`:

1. Replace `use crate::domain::normal_account::NormalAccount;` (line 6) with `use crate::domain::normal_account::{NewNormalAccount, NormalAccount};`.
2. In `NormalAccountRow`, after `status: String,` add `label: Option<String>,`.
3. In `into_domain`, after the `status: …` line add `label: self.label,`.
4. Replace `create_account` (lines 57-85) with:

```rust
    /// Inserts a normal account. When another account already holds the
    /// request's idempotency key, inserts nothing and returns `None`: the
    /// caller reads that account (`find_by_idempotency_key`) and treats the
    /// request as a replay. That covers two creates with one key racing.
    pub async fn create_account(
        &self,
        id: Uuid,
        request: &NewNormalAccount<'_>,
        tb_account_id: u128,
    ) -> Result<Option<NormalAccount>, AppError> {
        let row = sqlx::query_as::<_, NormalAccountRow>(
            r#"
            INSERT INTO normal_accounts (id, holder_id, origin_ifsc, origin_account_number,
                                         tb_account_id, label, idempotency_key)
            VALUES ($1, $2, $3, $4, $5::numeric, $6, $7)
            ON CONFLICT (idempotency_key) WHERE idempotency_key IS NOT NULL DO NOTHING
            RETURNING id, holder_id, origin_ifsc, origin_account_number,
                      vpa, virtual_ifsc, virtual_account_number,
                      tb_account_id::text as tb_account_id,
                      kyc_tier, status, label, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(request.holder_id)
        .bind(request.origin_ifsc.as_ref())
        .bind(request.origin_account_number.as_ref())
        .bind(tb_account_id.to_string())
        .bind(request.label)
        .bind(request.idempotency_key)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(NormalAccountRow::into_domain))
    }
```

5. Replace every remaining `kyc_tier, status, created_at, updated_at` in the file with `kyc_tier, status, label, created_at, updated_at` (in `get_account`, `list_accounts`, `get_account_for_update_in_tx` and `update_status_in_tx`).
6. After `get_account` add:

```rust

    /// The account a create with idempotency key `key` made, if any.
    pub async fn find_by_idempotency_key(
        &self,
        key: &str,
    ) -> Result<Option<NormalAccount>, AppError> {
        let row = sqlx::query_as::<_, NormalAccountRow>(
            r#"
            SELECT id, holder_id, origin_ifsc, origin_account_number,
                   vpa, virtual_ifsc, virtual_account_number,
                   tb_account_id::text as tb_account_id,
                   kyc_tier, status, label, created_at, updated_at
            FROM normal_accounts WHERE idempotency_key = $1
            "#,
        )
        .bind(key)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(NormalAccountRow::into_domain))
    }
```

Check:

```bash
grep -c 'kyc_tier, status, created_at, updated_at' crates/pba_service/src/repository/normal_account_repo.rs
grep -c 'kyc_tier, status, label, created_at, updated_at' crates/pba_service/src/repository/normal_account_repo.rs
```

Expected: `0`, then `6`.

- [ ] **Step 7: The ledger and the service**

In `crates/pba_service/src/repository/ledger_repo.rs`:

1. After `use tb::account::Flags as AccountFlags;` add `use tb::error::CreateAccountErrorKind;`.
2. Replace `create_normal_account` (lines 363-377, with its `#[allow(dead_code)]`) with:

```rust
    /// Creates the TigerBeetle account behind a normal account. One that
    /// already exists exactly as asked (same flags, ledger and code:
    /// TigerBeetle's `Exists`) counts as created, so a retry completes an
    /// earlier attempt.
    pub async fn create_normal_account(&self, tb_account_id: u128) -> Result<(), AppError> {
        let account = tb::Account::new(tb_account_id, LEDGER_INR_PAISA, CODE_NORMAL_POOL)
            .with_flags(AccountFlags::DEBITS_MUST_NOT_EXCEED_CREDITS | AccountFlags::HISTORY);

        match self.client.create_accounts(vec![account]).await {
            Ok(()) => {
                tracing::info!(tb_account_id = %tb_account_id, "Created TB normal account");
                Ok(())
            }
            Err(tb::error::CreateAccountsError::Api(ref api_err))
                if already_exists(
                    &api_err
                        .as_slice()
                        .iter()
                        .map(|e| e.kind())
                        .collect::<Vec<_>>(),
                ) =>
            {
                tracing::info!(tb_account_id = %tb_account_id, "TB normal account already exists");
                Ok(())
            }
            Err(e) => Err(AppError::TigerBeetleError(format!(
                "create_normal_account failed: {e:?}"
            ))),
        }
    }
```

3. Before `fn classify_pending_resolution_error` add:

```rust
/// TigerBeetle's answer for an account that already exists exactly as
/// asked. `ExistsWith…` (different flags, ledger or code) is a real error.
fn already_exists(kinds: &[CreateAccountErrorKind]) -> bool {
    matches!(kinds, [CreateAccountErrorKind::Exists])
}
```

`CODE_NORMAL_POOL` keeps its `#[allow(dead_code)]` (line 34): it is used, and removing the attribute is unrelated.

In `crates/pba_service/src/service/normal_account_service.rs`:

1. Replace the imports `use crate::domain::banking::{AccountNumber, Ifsc};` and `use crate::domain::normal_account::{tb_normal_id, NormalAccount};` (lines 6-7) with `use crate::domain::normal_account::{tb_normal_id, NewNormalAccount, NormalAccount};`.
2. Replace `create_account` (lines 28-51) with:

```rust
    /// Creates a normal account, or returns the one the request's
    /// idempotency key already made. The PG row comes first and holds the
    /// key, then the TigerBeetle account (D10). A retry with the same key
    /// reuses the row and creates the TigerBeetle account if the attempt
    /// that wrote the row stopped before it. Without a key, a failure after
    /// the row leaves the row unused and returns the error.
    pub async fn create_account(
        &self,
        request: &NewNormalAccount<'_>,
    ) -> Result<NormalAccount, AppError> {
        request.validate().map_err(AppError::Validation)?;
        if let Some(key) = request.idempotency_key {
            if let Some(existing) = self.normal_account_repo.find_by_idempotency_key(key).await? {
                return self.replay(existing, request, key).await;
            }
        }
        let account_id = Uuid::now_v7();
        let created = self
            .normal_account_repo
            .create_account(account_id, request, tb_normal_id(account_id))
            .await?;
        let Some(account) = created else {
            // A concurrent create with the same key inserted first.
            return self.replay_winner(request).await;
        };
        self.ledger_repo
            .create_normal_account(account.tb_account_id)
            .await?;
        tracing::info!(account_id = %account.id, holder_id = %account.holder_id, "Normal account created");
        Ok(account)
    }

    /// Replays against the account a concurrent create with the same key
    /// inserted.
    async fn replay_winner(&self, request: &NewNormalAccount<'_>) -> Result<NormalAccount, AppError> {
        let key = request.idempotency_key.ok_or_else(|| {
            AppError::DatabaseError("a normal-account insert without a key conflicted".to_string())
        })?;
        let existing = self
            .normal_account_repo
            .find_by_idempotency_key(key)
            .await?
            .ok_or_else(|| {
                AppError::DatabaseError(format!("no normal account holds idempotency key '{key}'"))
            })?;
        self.replay(existing, request, key).await
    }

    /// Returns the account `key` already made if `request` matches it;
    /// otherwise `IdempotencyKeyConflict`, naming the first field that
    /// differs. Creates the TigerBeetle account in case the attempt that
    /// wrote the row stopped before it. A closed account is returned as it
    /// is: it exists in TigerBeetle, which would report the closed one as
    /// existing with different flags.
    async fn replay(
        &self,
        existing: NormalAccount,
        request: &NewNormalAccount<'_>,
        key: &str,
    ) -> Result<NormalAccount, AppError> {
        if let Some(field) = request.first_difference(&existing) {
            return Err(AppError::IdempotencyKeyConflict(format!(
                "idempotency key '{key}' was already used for a different request: {field} differs"
            )));
        }
        if existing.status != AccountStatus::Closed {
            self.ledger_repo
                .create_normal_account(existing.tb_account_id)
                .await?;
        }
        Ok(existing)
    }
```

- [ ] **Step 8: The API and the admin call**

In `crates/pba_service/src/api/dto.rs`:

1. After `use uuid::Uuid;` (line 2) add:

```rust

/// A free-text field the caller filled in, trimmed; `None` when absent or
/// blank.
fn filled(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}
```

2. Replace `CreateNormalAccountRequest` with:

```rust
#[derive(Debug, Deserialize)]
pub struct CreateNormalAccountRequest {
    pub holder_id: String,
    pub origin_ifsc: Option<String>,
    pub origin_account_number: Option<String>,
    pub label: Option<String>,
    pub idempotency_key: Option<String>,
}

impl CreateNormalAccountRequest {
    /// The account this request asks for. A malformed origin is a
    /// `ValidationError`; a blank label counts as not given.
    pub fn to_new_account(
        &self,
    ) -> Result<crate::domain::normal_account::NewNormalAccount<'_>, crate::error::AppError> {
        let origin_ifsc = self
            .origin_ifsc
            .as_deref()
            .map(crate::domain::banking::Ifsc::parse)
            .transpose()?;
        let origin_account_number = self
            .origin_account_number
            .as_deref()
            .map(crate::domain::banking::AccountNumber::parse)
            .transpose()?;
        Ok(crate::domain::normal_account::NewNormalAccount {
            holder_id: &self.holder_id,
            origin_ifsc,
            origin_account_number,
            label: filled(&self.label),
            idempotency_key: self.idempotency_key.as_deref(),
        })
    }
}
```

(`BankingValidationError` converts to `AppError::Validation`, `error.rs`.)

3. In `NormalAccountResponse`, after `pub status: String,` add:

```rust
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
```

and in its `From<NormalAccount>`, after `status: a.status.as_str().to_string(),` add `label: a.label,`.

In `crates/pba_service/src/api/handlers/normal.rs`:

1. Delete `use crate::domain::banking::{AccountNumber, Ifsc};` (line 9); nothing else in the file uses it.
2. Replace the body of `create_normal_account` (lines 17-35) with:

```rust
    let account = state
        .normal_account_service
        .create_account(&req.to_new_account()?)
        .await?;

    Ok((StatusCode::CREATED, Json(account.into())))
```

In `crates/pba_service/src/admin/normal_handlers.rs`:

1. After `use crate::domain::banking::{AccountNumber, Ifsc};` add `use crate::domain::normal_account::NewNormalAccount;`.
2. In `create_normal_account`, replace:

```rust
        .create_account(
            holder_id,
            origin_ifsc.as_ref(),
            origin_account_number.as_ref(),
        )
```

with:

```rust
        .create_account(&NewNormalAccount {
            holder_id,
            origin_ifsc,
            origin_account_number,
            ..NewNormalAccount::default()
        })
```

(Task 6 adds the label.)

- [ ] **Step 9: Run the checks**

Run (stack down): `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean; all pass, the 6 domain, 2 ledger and 3 DTO tests included.

- [ ] **Step 10: Run the scenarios**

Run the e2e sequence with `--name "[Nn]ormal account"`.
Expected: the four new scenarios pass, and so does every existing normal-account scenario (creates without a key, the admin `a normal account exists` steps in the status features).

- [ ] **Step 11: Update the README**

In `README.md`:

1. After the last row of the endpoint table (PR 4's `| POST | /pb-accounts/{id}/deposit-refunds/{id}/void | … |`) add:

```markdown
| `POST` | `/normal-accounts` | Create a normal account; with `idempotency_key` a retry returns the same account; optional free-text `label` |
```

2. Replace `Repeating a refund, reversal or withdrawal with the same key and the same request returns the first result.` with `Repeating a refund, reversal, withdrawal or normal-account create with the same key and the same request returns the first result.`

- [ ] **Step 12: Commit the feature**

```bash
git add model/normal_account.smithy \
        crates/pba_service/src/db/migrations/20261211000003_normal_account_idempotency_label.sql \
        crates/pba_service/src/domain/normal_account.rs \
        crates/pba_service/src/repository/normal_account_repo.rs \
        crates/pba_service/src/repository/ledger_repo.rs \
        crates/pba_service/src/service/normal_account_service.rs \
        crates/pba_service/src/api/dto.rs \
        crates/pba_service/src/api/handlers/normal.rs \
        crates/pba_service/src/admin/normal_handlers.rs \
        README.md
git commit -m "feat(service): idempotent normal-account create"
```

This commit compiles on its own: the server doesn't use `pba_client`, and the e2e files aren't staged.

- [ ] **Step 13: Commit the regenerated SDK**

Run: `git status --short crates/pba_client crates/pba_service/src/api/openapi.json`
Expected: only the generated changes from Step 2, no orphan file.

```bash
git add crates/pba_client crates/pba_service/src/api/openapi.json
git commit -m "chore(sdk): regenerate pba_client"
```

- [ ] **Step 14: Commit the steps and scenarios**

```bash
git add crates/pba_service/tests/e2e.rs \
        crates/pba_service/tests/steps/mod.rs \
        crates/pba_service/tests/steps/normal_account_create_steps.rs \
        crates/pba_service/tests/features/normal_account_lifecycle.feature
git commit -m "test(e2e): idempotent normal-account create"
```

---

### Task 2: List normal accounts by holder

**Files:**
- Modify: `model/normal_account.smithy` (`ListNormalAccounts`, lines 33-50)
- Regenerate: `crates/pba_client/`, `crates/pba_service/src/api/openapi.json`
- Modify: `crates/pba_service/tests/e2e.rs`, `tests/steps/normal_account_create_steps.rs` (append), `tests/features/normal_account_lifecycle.feature` (append)
- Modify: `crates/pba_service/src/repository/normal_account_repo.rs` (after `list_accounts`)
- Modify: `crates/pba_service/src/api/dto.rs` (after `NormalAccountResponse`'s `From`; `mod tests`)
- Modify: `crates/pba_service/src/api/handlers/normal.rs` (`list_normal_accounts`, lines 46-51)
- Modify: `README.md`

- [ ] **Step 1: Add the query to the model**

In `model/normal_account.smithy`, replace `ListNormalAccounts` (lines 33-50, its doc comment included) with:

```smithy
/// List normal accounts, newest first, a page at a time. With `holder_id`,
/// only that holder's accounts; a holder may have several.
@readonly
@http(method: "GET", uri: "/normal-accounts")
operation ListNormalAccounts with [AuthenticatedOperation] {
    input := {
        /// Only this holder's accounts (exact match).
        @httpQuery("holder_id")
        holder_id: String

        /// Accounts to skip; default 0.
        @httpQuery("offset")
        offset: Long

        /// Accounts to return at most; default 50.
        @httpQuery("limit")
        limit: Long
    }
    output := {
        @required
        accounts: NormalAccountList

        /// All the accounts that match, over every page.
        @required
        total: Long

        @required
        offset: Long

        @required
        limit: Long
    }
    errors: [
        ValidationError
    ]
}
```

Run (host): `just smithy-validate`
Expected: no errors.

- [ ] **Step 2: Regenerate the SDK (not committed yet)**

Run (host): `just smithy-build`, then the orphan check; delete what it lists.
Expected: `list_normal_accounts` gains an input with `holder_id`, `offset` and `limit`.

- [ ] **Step 3: Add the World fields and the steps**

In `crates/pba_service/tests/e2e.rs`, before `db: Option<sqlx::PgPool>,` and its doc comment add:

```rust
    /// Holders of the normal accounts the last list returned, and its total
    listed_normal_account_holders: Option<Vec<String>>,
    listed_normal_accounts_total: Option<i64>,
```

and in `Default`, before `db: None,`:

```rust
            listed_normal_account_holders: None,
            listed_normal_accounts_total: None,
```

Append to `crates/pba_service/tests/steps/normal_account_create_steps.rs`:

```rust

// ── Listing by holder ──

async fn list(world: &mut PbaWorld, holder: &str, offset: Option<i64>, limit: Option<i64>) {
    let result = world
        .client
        .list_normal_accounts()
        .holder_id(holder)
        .set_offset(offset)
        .set_limit(limit)
        .send()
        .await;
    match result {
        Ok(out) => {
            world.listed_normal_account_holders = Some(
                out.accounts()
                    .iter()
                    .map(|a| a.holder_id().to_string())
                    .collect(),
            );
            world.listed_normal_accounts_total = Some(out.total());
            world.last_error = None;
        }
        Err(e) => {
            world.listed_normal_account_holders = None;
            world.listed_normal_accounts_total = None;
            world.last_error = Some(crate::pba_error(&e));
        }
    }
}

#[when(regex = r#"^I list the normal accounts of holder "([^"]*)"$"#)]
async fn list_by_holder(world: &mut PbaWorld, holder: String) {
    list(world, &holder, None, None).await;
}

#[when(regex = r#"^I list the normal accounts of holder "([^"]*)" with offset (\d+) and limit (\d+)$"#)]
async fn list_page_by_holder(world: &mut PbaWorld, holder: String, offset: i64, limit: i64) {
    list(world, &holder, Some(offset), Some(limit)).await;
}

#[then(regex = r"^the list shows (\d+) accounts? of (\d+)$")]
async fn list_shows(world: &mut PbaWorld, shown: usize, total: i64) {
    let holders = world
        .listed_normal_account_holders
        .as_ref()
        .unwrap_or_else(|| panic!("The list failed: {:?}", world.last_error));
    assert_eq!(holders.len(), shown, "{holders:?}");
    assert_eq!(world.listed_normal_accounts_total, Some(total));
}

#[then(regex = r#"^every listed account belongs to holder "([^"]*)"$"#)]
async fn every_listed_account_belongs_to(world: &mut PbaWorld, holder: String) {
    let holders = world
        .listed_normal_account_holders
        .as_ref()
        .expect("No list recorded");
    assert!(holders.iter().all(|h| *h == holder), "{holders:?}");
}
```

Reused: `a normal account exists for holder "…"` (`normal_account_steps.rs`).

- [ ] **Step 4: Write the failing scenarios**

Append to `crates/pba_service/tests/features/normal_account_lifecycle.feature`:

```gherkin

  @api
  Scenario: Listing normal accounts by holder returns only that holder's accounts
    Given a normal account exists for holder "na-list-fay-01"
    And a normal account exists for holder "na-list-fay-01"
    And a normal account exists for holder "na-list-fay-02"
    When I list the normal accounts of holder "na-list-fay-01"
    Then the list shows 2 accounts of 2
    And every listed account belongs to holder "na-list-fay-01"

  @api
  Scenario: Normal accounts of a holder are listed a page at a time
    Given a normal account exists for holder "na-list-gus-01"
    And a normal account exists for holder "na-list-gus-01"
    And a normal account exists for holder "na-list-gus-01"
    When I list the normal accounts of holder "na-list-gus-01" with offset 0 and limit 2
    Then the list shows 2 accounts of 3
    When I list the normal accounts of holder "na-list-gus-01" with offset 2 and limit 2
    Then the list shows 1 account of 3
```

Run the e2e sequence with `--name "[Nn]ormal account"`.
Expected: both new scenarios FAIL at `the list shows`: the server returns a bare array, which the SDK can't read (the step records the error). Everything else passes.

- [ ] **Step 5: Write the failing unit tests**

At the end of `mod tests` in `crates/pba_service/src/api/dto.rs` add:

```rust

    #[test]
    fn a_normal_account_list_defaults_to_the_first_50_of_every_holder() {
        let q: ListNormalAccountsQuery = serde_json::from_str("{}").unwrap();
        assert_eq!(q.page().unwrap(), (0, 50));
        assert_eq!(q.holder(), None);
    }

    #[test]
    fn a_blank_holder_filters_nothing() {
        let q: ListNormalAccountsQuery = serde_json::from_str(r#"{"holder_id": ""}"#).unwrap();
        assert_eq!(q.holder(), None);
    }

    #[test]
    fn a_negative_offset_or_limit_is_a_validation_error() {
        for json in [r#"{"offset": -1}"#, r#"{"limit": -1}"#] {
            let q: ListNormalAccountsQuery = serde_json::from_str(json).unwrap();
            assert!(
                matches!(q.page(), Err(crate::error::AppError::Validation(_))),
                "{json}"
            );
        }
    }
```

Run: `pbx 'cargo test -p pba-service --bin pba-service normal_account_list'`
Expected: compile error: no `ListNormalAccountsQuery`.

- [ ] **Step 6: The repository, the DTOs and the handler**

In `crates/pba_service/src/repository/normal_account_repo.rs`, after `list_accounts` add:

```rust

    /// One page of normal accounts, newest first; only `holder_id`'s when
    /// given.
    pub async fn list_accounts_page(
        &self,
        holder_id: Option<&str>,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<NormalAccount>, AppError> {
        let rows = sqlx::query_as::<_, NormalAccountRow>(
            r#"
            SELECT id, holder_id, origin_ifsc, origin_account_number,
                   vpa, virtual_ifsc, virtual_account_number,
                   tb_account_id::text as tb_account_id,
                   kyc_tier, status, label, created_at, updated_at
            FROM normal_accounts
            WHERE ($1::text IS NULL OR holder_id = $1)
            ORDER BY created_at DESC, id DESC
            LIMIT $2 OFFSET $3
            "#,
        )
        .bind(holder_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows.into_iter().map(NormalAccountRow::into_domain).collect())
    }

    /// How many normal accounts there are; only `holder_id`'s when given.
    pub async fn count_accounts(&self, holder_id: Option<&str>) -> Result<i64, AppError> {
        let row: (i64,) = sqlx::query_as(
            r#"SELECT COUNT(*) FROM normal_accounts WHERE ($1::text IS NULL OR holder_id = $1)"#,
        )
        .bind(holder_id)
        .fetch_one(&self.pool)
        .await?;

        Ok(row.0)
    }
```

`list_accounts` stays as it is for the admin pages (decision 9).

In `crates/pba_service/src/api/dto.rs`, after `impl From<crate::domain::normal_account::NormalAccount> for NormalAccountResponse { … }` add:

```rust

/// How many normal accounts a list returns when the caller names no limit.
const DEFAULT_NORMAL_ACCOUNTS_LIMIT: i64 = 50;

/// `GET /normal-accounts` query: an optional holder and a page.
#[derive(Debug, Deserialize)]
pub struct ListNormalAccountsQuery {
    pub holder_id: Option<String>,
    pub offset: Option<i64>,
    pub limit: Option<i64>,
}

impl ListNormalAccountsQuery {
    /// The holder to filter on; a blank one filters nothing.
    pub fn holder(&self) -> Option<&str> {
        self.holder_id.as_deref().filter(|h| !h.is_empty())
    }

    /// The page: offset 0 and limit 50 unless given. A negative value is a
    /// `ValidationError`.
    pub fn page(&self) -> Result<(i64, i64), crate::error::AppError> {
        let offset = self.offset.unwrap_or(0);
        let limit = self.limit.unwrap_or(DEFAULT_NORMAL_ACCOUNTS_LIMIT);
        if offset < 0 || limit < 0 {
            return Err(crate::error::AppError::Validation(
                "offset and limit must not be negative".to_string(),
            ));
        }
        Ok((offset, limit))
    }
}

#[derive(Debug, Serialize)]
pub struct ListNormalAccountsResponse {
    pub accounts: Vec<NormalAccountResponse>,
    pub total: i64,
    pub offset: i64,
    pub limit: i64,
}
```

In `crates/pba_service/src/api/handlers/normal.rs`, replace `list_normal_accounts` (lines 46-51) with:

```rust
pub async fn list_normal_accounts(
    State(state): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<ListNormalAccountsQuery>,
) -> Result<Json<ListNormalAccountsResponse>, AppError> {
    let (offset, limit) = q.page()?;
    let accounts = state
        .normal_account_repo
        .list_accounts_page(q.holder(), offset, limit)
        .await?;
    let total = state.normal_account_repo.count_accounts(q.holder()).await?;
    Ok(Json(ListNormalAccountsResponse {
        accounts: accounts.into_iter().map(Into::into).collect(),
        total,
        offset,
        limit,
    }))
}
```

- [ ] **Step 7: Run the checks**

Run (stack down): `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean; all pass, the 3 new tests included.

- [ ] **Step 8: Run the scenarios**

Run the e2e sequence with `--name "[Nn]ormal account"`.
Expected: all pass, the two new scenarios included.

- [ ] **Step 9: Update the README**

In `README.md`, after the `| POST | /normal-accounts | … |` row Task 1 added, add:

```markdown
| `GET` | `/normal-accounts` | List normal accounts, newest first: `holder_id` filters by holder; `offset` and `limit` (default 50) page; returns `accounts` and `total` |
```

- [ ] **Step 10: Commit the feature**

```bash
git add model/normal_account.smithy \
        crates/pba_service/src/repository/normal_account_repo.rs \
        crates/pba_service/src/api/dto.rs \
        crates/pba_service/src/api/handlers/normal.rs \
        README.md
git commit -m "feat(api): list normal accounts by holder"
```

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
        crates/pba_service/tests/steps/normal_account_create_steps.rs \
        crates/pba_service/tests/features/normal_account_lifecycle.feature
git commit -m "test(e2e): list normal accounts by holder"
```

---

### Task 3: PB → normal transfer (service)

The column, the code, the transfer kinds, and the service, with unit tests. Nothing calls the service until Task 5, so its two modules carry `#![allow(dead_code)]` (decision 7). The e2e run checks the migration and the SELECT lists.

**Files:**
- Create: `crates/pba_service/src/db/migrations/20261211000004_transaction_category.sql`
- Modify: `crates/pba_service/src/domain/transaction.rs` (`TransactionRecord`; `make` in `mod tests`)
- Modify: `crates/pba_service/src/repository/transaction_repo.rs` (`TransactionRow`; `into_domain`; every SELECT list; after `set_destination_in_tx`)
- Modify (test literals): `service/idempotency.rs` (`row`), `service/pending_timeout.rs` (`pending`), `service/reversal.rs` (`reversal`), `service/deposit_refund.rs` (`deposit`), `service/withdrawal_common.rs` (`withdrawal_row`), `admin/handlers.rs` (`row` in `mod tests`)
- Modify: `crates/pba_service/src/repository/ledger_repo.rs` (after `DEPOSIT_REFUND_CODE`)
- Modify: `crates/pba_service/src/domain/pool.rs` (after `PoolType`, line 9; tests)
- Modify: `crates/pba_service/src/domain/account.rs` (imports; `impl PurposeBoundAccount`; tests)
- Modify: `crates/pba_service/src/domain/transfer.rs`
- Modify: `crates/pba_service/src/service/hold.rs` (imports; after `resolve_single_row_hold`)
- Modify: `crates/pba_service/src/service/transfer_service.rs` (the hold import; `resolve_transfer`; `check_hold_accounts`)
- Create: `crates/pba_service/src/service/pb_transfer.rs`, `crates/pba_service/src/service/pb_transfer_service.rs`
- Modify: `crates/pba_service/src/service.rs`

- [ ] **Step 1: Write the failing unit tests**

In `crates/pba_service/src/domain/pool.rs`, in `mod tests`, after `use super::*;` add:

```rust

    #[test]
    fn pool_names_round_trip() {
        for pool in [PoolType::SelfContribution, PoolType::OthersContribution] {
            assert_eq!(PoolType::parse(pool.as_str()), Some(pool));
        }
        assert_eq!(PoolType::SelfContribution.as_str(), "self");
        assert_eq!(PoolType::OthersContribution.as_str(), "others");
    }

    #[test]
    fn an_unknown_pool_name_is_none() {
        for name in ["both", "Self", ""] {
            assert_eq!(PoolType::parse(name), None, "{name:?}");
        }
    }
```

In `crates/pba_service/src/domain/account.rs`, in `mod tests`, after `use super::*;` add:

```rust

    #[test]
    fn tb_pool_account_id_picks_the_pools_account() {
        let account = PurposeBoundAccount {
            id: Uuid::now_v7(),
            holder_id: "test-holder".to_string(),
            purpose_code: "health".to_string(),
            origin_ifsc: None,
            origin_account_number: None,
            vpa: None,
            virtual_ifsc: None,
            virtual_account_number: None,
            tb_self_account_id: 1,
            tb_others_account_id: 2,
            kyc_tier: "minimum".to_string(),
            status: AccountStatus::Active,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        assert_eq!(account.tb_pool_account_id(PoolType::SelfContribution), 1);
        assert_eq!(account.tb_pool_account_id(PoolType::OthersContribution), 2);
    }
```

In `crates/pba_service/src/domain/transfer.rs`, in `mod tests`, after `use super::*;` add:

```rust
    use crate::domain::account_kind::AccountKind;
    use crate::domain::transaction::{TransactionDirection, TransactionStatus, TransactionType};

    fn leg(
        account_kind: AccountKind,
        transaction_type: TransactionType,
        direction: TransactionDirection,
        reverses: Option<Uuid>,
    ) -> TransactionRecord {
        TransactionRecord {
            id: Uuid::now_v7(),
            account_id: Uuid::now_v7(),
            account_kind,
            transaction_type,
            status: TransactionStatus::Pending,
            amount: 1000,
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
            tb_transfer_id: 7,
            idempotency_key: None,
            correlation_id: Some(Uuid::from_u128(9)),
            reverses_transaction_id: reverses,
            destination_ifsc: None,
            destination_account_masked: None,
            destination_vpa: None,
            category: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    fn normal_to_pb() -> Vec<TransactionRecord> {
        vec![
            leg(AccountKind::Normal, TransactionType::Transfer, TransactionDirection::Outbound, None),
            leg(AccountKind::Pb, TransactionType::Deposit, TransactionDirection::Inbound, None),
        ]
    }

    fn reversal() -> Vec<TransactionRecord> {
        vec![
            leg(AccountKind::Pb, TransactionType::Transfer, TransactionDirection::Outbound, None),
            leg(
                AccountKind::Normal,
                TransactionType::Transfer,
                TransactionDirection::Inbound,
                Some(Uuid::from_u128(3)),
            ),
        ]
    }

    fn pb_to_normal() -> Vec<TransactionRecord> {
        vec![
            leg(AccountKind::Pb, TransactionType::Transfer, TransactionDirection::Outbound, None),
            leg(AccountKind::Normal, TransactionType::Transfer, TransactionDirection::Inbound, None),
        ]
    }

    #[test]
    fn each_kind_is_told_from_its_legs_in_any_order() {
        for (mut legs, kind) in [
            (normal_to_pb(), TransferKind::NormalToPb),
            (reversal(), TransferKind::Reversal),
            (pb_to_normal(), TransferKind::PbToNormal),
        ] {
            assert_eq!(TransferKind::of(&legs), Some(kind));
            legs.reverse();
            assert_eq!(TransferKind::of(&legs), Some(kind));
        }
    }

    #[test]
    fn a_normal_side_row_alone_tells_the_kind() {
        assert_eq!(TransferKind::of_normal_leg(&normal_to_pb()[0]), Some(TransferKind::NormalToPb));
        assert_eq!(TransferKind::of_normal_leg(&reversal()[1]), Some(TransferKind::Reversal));
        assert_eq!(TransferKind::of_normal_leg(&pb_to_normal()[1]), Some(TransferKind::PbToNormal));
    }

    #[test]
    fn pb_rows_and_other_rows_are_no_normal_side_leg() {
        assert_eq!(TransferKind::of_normal_leg(&pb_to_normal()[0]), None);
        let deposit = leg(AccountKind::Normal, TransactionType::Deposit, TransactionDirection::Inbound, None);
        assert_eq!(TransferKind::of_normal_leg(&deposit), None);
    }

    #[test]
    fn anything_but_one_leg_on_each_side_is_no_transfer() {
        assert_eq!(TransferKind::of(&pb_to_normal()[..1]), None);
        let mut three = pb_to_normal();
        three.push(three[0].clone());
        assert_eq!(TransferKind::of(&three), None);
        let mut pb_side_deposit = pb_to_normal();
        pb_side_deposit[0].transaction_type = TransactionType::Deposit;
        assert_eq!(TransferKind::of(&pb_side_deposit), None);
    }
```

Create `crates/pba_service/src/service/pb_transfer.rs` with the module doc and the tests only:

```rust
//! What a transfer from a PB account to a normal account is: the request,
//! the result and the replay check. The flow is in
//! `service::pb_transfer_service`.
//!
//! A transfer debits one pool of the PB account, the caller's choice, and
//! credits a normal account: TigerBeetle code 420, for holds and transfers
//! made at once alike. It is two `transfer` rows sharing a `correlation_id`:
//! the PB-side row (`outbound`, the pool, the idempotency key; its id is the
//! transfer's id) and the normal-side row (`inbound`, linked to nothing).
//! `category` is on both; `funding_type` on neither.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::transaction::TransactionDirection;

    const PB: Uuid = Uuid::from_u128(1);
    const NORMAL: Uuid = Uuid::from_u128(2);
    const TRANSFER: Uuid = Uuid::from_u128(7);
    const CORRELATION: Uuid = Uuid::from_u128(9);

    fn leg(account_kind: AccountKind, account_id: Uuid, direction: TransactionDirection) -> TransactionRecord {
        TransactionRecord {
            id: Uuid::now_v7(),
            account_id,
            account_kind,
            transaction_type: TransactionType::Transfer,
            status: TransactionStatus::Posted,
            amount: 2000,
            pool: None,
            direction,
            source_ifsc: None,
            source_account: None,
            gateway_ref: Some("ref-1".into()),
            timeout_seconds: None,
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: None,
            tb_transfer_id: 0,
            idempotency_key: None,
            correlation_id: Some(CORRELATION),
            reverses_transaction_id: None,
            destination_ifsc: None,
            destination_account_masked: None,
            destination_vpa: None,
            category: Some("reimbursement".into()),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    /// A posted transfer of 2000 from the others pool, made with key "k-1".
    fn legs() -> Vec<TransactionRecord> {
        vec![
            TransactionRecord {
                id: TRANSFER,
                pool: Some("others".into()),
                idempotency_key: Some("k-1".into()),
                ..leg(AccountKind::Pb, PB, TransactionDirection::Outbound)
            },
            leg(AccountKind::Normal, NORMAL, TransactionDirection::Inbound),
        ]
    }

    /// The request that made `legs`.
    fn same_request() -> NewPbTransfer<'static> {
        NewPbTransfer {
            destination_normal_account_id: NORMAL,
            pool: PoolType::OthersContribution,
            amount: 2000,
            category: Some("reimbursement"),
            pending: false,
            timeout_seconds: None,
            description: None,
            gateway_ref: Some("ref-1"),
            idempotency_key: Some("k-1"),
        }
    }

    fn replay_of(request: &NewPbTransfer<'_>) -> Result<PbTransferResult, AppError> {
        let legs = legs();
        replay(&legs[0], &legs, PB, request, "k-1")
    }

    fn conflict(result: Result<PbTransferResult, AppError>) -> String {
        match result {
            Err(AppError::IdempotencyKeyConflict(message)) => message,
            other => panic!("expected IdempotencyKeyConflict, got {other:?}"),
        }
    }

    #[test]
    fn a_zero_amount_is_refused() {
        let request = NewPbTransfer {
            amount: 0,
            ..same_request()
        };
        assert!(matches!(
            request.validate(),
            Err(AppError::Validation(message)) if message.contains("amount")
        ));
    }

    #[test]
    fn a_category_or_description_over_256_characters_is_refused() {
        let longest = "x".repeat(256);
        let too_long = "x".repeat(257);
        assert!(NewPbTransfer {
            category: Some(longest.as_str()),
            description: Some(longest.as_str()),
            ..same_request()
        }
        .validate()
        .is_ok());
        for (request, field) in [
            (
                NewPbTransfer {
                    category: Some(too_long.as_str()),
                    ..same_request()
                },
                "category",
            ),
            (
                NewPbTransfer {
                    description: Some(too_long.as_str()),
                    ..same_request()
                },
                "description",
            ),
        ] {
            assert!(
                matches!(request.validate(), Err(AppError::Validation(ref m)) if m.contains(field)),
                "{field}"
            );
        }
    }

    #[test]
    fn a_transfer_shows_its_pb_side_row() {
        let result = PbTransferResult::from_legs(&legs()).unwrap();
        assert_eq!(result.transfer_id, TRANSFER);
        assert_eq!(result.source_account_id, PB);
        assert_eq!(result.destination_account_id, NORMAL);
        assert_eq!(result.pool, PoolType::OthersContribution);
        assert_eq!(result.amount, 2000);
        assert_eq!(result.category.as_deref(), Some("reimbursement"));
        assert_eq!(result.status, TransactionStatus::Posted);
        assert_eq!(result.correlation_id, CORRELATION);
    }

    #[test]
    fn the_legs_of_a_reversal_are_not_a_transfer_to_a_normal_account() {
        let mut reversal = legs();
        reversal[1].reverses_transaction_id = Some(Uuid::from_u128(3));
        assert!(matches!(
            PbTransferResult::from_legs(&reversal),
            Err(AppError::DatabaseError(_))
        ));
    }

    #[test]
    fn the_same_request_replays_the_first_transfer() {
        assert_eq!(replay_of(&same_request()).unwrap().transfer_id, TRANSFER);
    }

    #[test]
    fn pending_the_timeout_the_description_and_the_reference_are_not_compared() {
        let request = NewPbTransfer {
            pending: true,
            timeout_seconds: Some(60),
            description: Some("another"),
            gateway_ref: Some("ref-2"),
            ..same_request()
        };
        assert!(replay_of(&request).is_ok());
    }

    #[test]
    fn a_different_amount_destination_pool_or_category_conflicts() {
        let cases = [
            (
                NewPbTransfer {
                    amount: 2500,
                    ..same_request()
                },
                "amount differs",
            ),
            (
                NewPbTransfer {
                    destination_normal_account_id: Uuid::from_u128(5),
                    ..same_request()
                },
                "destination differs",
            ),
            (
                NewPbTransfer {
                    pool: PoolType::SelfContribution,
                    ..same_request()
                },
                "pool differs",
            ),
            (
                NewPbTransfer {
                    category: None,
                    ..same_request()
                },
                "category differs",
            ),
        ];
        for (request, expected) in cases {
            let message = conflict(replay_of(&request));
            assert!(message.contains(expected), "{message}");
        }
    }

    #[test]
    fn a_key_a_withdrawal_used_conflicts() {
        let withdrawal = TransactionRecord {
            transaction_type: TransactionType::Withdrawal,
            pool: Some("self".into()),
            correlation_id: None,
            category: None,
            ..legs()[0].clone()
        };
        let legs = vec![withdrawal.clone()];
        let message = conflict(replay(&withdrawal, &legs, PB, &same_request(), "k-1"));
        assert!(message.contains("operation differs"), "{message}");
    }
}
```

In `crates/pba_service/src/service.rs`, after `pub mod pb_payment_service;` add `pub mod pb_transfer;`.

Run: `pbx 'cargo test -p pba-service --bin pba-service -- pool account::tests transfer pb_transfer'`
Expected: compile errors: no `PoolType::as_str`/`parse`, no `tb_pool_account_id`, no `TransferKind`, no field `category` on `TransactionRecord`, no `NewPbTransfer`, `PbTransferResult`, `replay` in `pb_transfer`.

- [ ] **Step 2: The column**

Create `crates/pba_service/src/db/migrations/20261211000004_transaction_category.sql`:

```sql
-- Free-text category of a transfer from a PB account to a normal account,
-- on both legs. Stored for reporting and never interpreted. NULL on every
-- other row.
--
-- See docs/superpowers/specs/2026-12-10-refunds-payouts-account-status-design.md (C6).

ALTER TABLE transactions ADD COLUMN category TEXT NULL;
```

In `crates/pba_service/src/domain/transaction.rs`, in `TransactionRecord`, after `pub destination_vpa: Option<String>,` (PR 5) add:

```rust
    /// Free text a transfer to a normal account carries on both legs;
    /// `None` on every other row. Never interpreted.
    pub category: Option<String>,
```

In `crates/pba_service/src/repository/transaction_repo.rs`:

1. In `TransactionRow`, after `destination_vpa: Option<String>,` add `category: Option<String>,`.
2. In `into_domain`, after `destination_vpa: self.destination_vpa,` add `category: self.category,`.
3. Replace every `destination_vpa, created_at, updated_at` in the file with `destination_vpa, category, created_at, updated_at` (an editor's replace-all: every SELECT and RETURNING list, `FIND_BY_IDEMPOTENCY_KEY_SQL` and the `format!` in `lock_pending_group_in_tx`). Check:

```bash
grep -c 'destination_vpa, created_at, updated_at' crates/pba_service/src/repository/transaction_repo.rs
grep -c 'destination_vpa, category, created_at, updated_at' crates/pba_service/src/repository/transaction_repo.rs
```

Expected: `0`, then the count Task 0 Step 2 noted. The INSERT's own column list doesn't change: the setter writes the category (D12).

4. After `set_destination_in_tx` (PR 5) add:

```rust

    /// Records the free-text `category` of the transfer leg `id`, inside
    /// `tx`, right after its insert. Stored for reporting; no rule reads it.
    pub async fn set_category_in_tx(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        id: Uuid,
        category: &str,
    ) -> Result<(), AppError> {
        sqlx::query(r#"UPDATE transactions SET category = $2, updated_at = now() WHERE id = $1"#)
            .bind(id)
            .bind(category)
            .execute(tx.as_mut())
            .await?;
        Ok(())
    }
```

Every other full `TransactionRecord { … }` literal gets, after its `destination_vpa: …,` line:

```rust
            category: None,
```

They are (Task 0 Step 2 listed them): `domain/transaction.rs` (`make`), `service/idempotency.rs` (`row`), `service/pending_timeout.rs` (`pending`), `service/reversal.rs` (`reversal`), `service/deposit_refund.rs` (`deposit`), `service/withdrawal_common.rs` (`withdrawal_row`) and `admin/handlers.rs` (`row` in `mod tests`). Literals that end with `..other` need nothing.

- [ ] **Step 3: The code, the pool and the kinds**

In `crates/pba_service/src/repository/ledger_repo.rs`, after `pub const DEPOSIT_REFUND_CODE: u16 = 150;` (PR 4) add:

```rust
/// Transfers from a PB account's pool to a normal account, pending and
/// posted alike.
pub const PB_TO_NORMAL_TRANSFER_CODE: u16 = 420;
```

In `crates/pba_service/src/domain/pool.rs`, after the `PoolType` enum (ends line 9) add:

```rust

impl PoolType {
    /// The pool's name in requests and rows: `self` or `others`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SelfContribution => "self",
            Self::OthersContribution => "others",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "self" => Some(Self::SelfContribution),
            "others" => Some(Self::OthersContribution),
            _ => None,
        }
    }
}
```

The enum keeps its `#[allow(dead_code)]` until Task 5.

In `crates/pba_service/src/domain/account.rs`:

1. After `use crate::domain::banking::{AccountNumber, Ifsc};` add `use crate::domain::pool::PoolType;`.
2. In `impl PurposeBoundAccount`, after `is_origin_source` add:

```rust

    /// The TigerBeetle account behind `pool`.
    pub fn tb_pool_account_id(&self, pool: PoolType) -> u128 {
        match pool {
            PoolType::SelfContribution => self.tb_self_account_id,
            PoolType::OthersContribution => self.tb_others_account_id,
        }
    }
```

In `crates/pba_service/src/domain/transfer.rs`, replace `use uuid::Uuid;` with:

```rust
use uuid::Uuid;

use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{TransactionDirection, TransactionRecord, TransactionType};
```

and before `#[cfg(test)]` add:

```rust

/// What a transfer records, told from its legs: the rows sharing its
/// `correlation_id`, one on a normal account and one on a PB account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferKind {
    /// Normal account → PB others pool: the normal-side row is an outbound
    /// `transfer`, the PB-side row an inbound `deposit`.
    NormalToPb,
    /// PB others pool → normal account, undoing part of a normal → PB
    /// transfer: the normal-side row is an inbound `transfer` linked to it.
    Reversal,
    /// A PB account's pool → normal account: the normal-side row is an
    /// inbound `transfer` linked to nothing.
    PbToNormal,
}

impl TransferKind {
    /// The kind of transfer a normal-account `transfer` row is a leg of,
    /// from the row alone; `None` for any other row. A PB-side row can't
    /// say: a reversal's and a transfer to a normal account's look alike.
    pub fn of_normal_leg(row: &TransactionRecord) -> Option<Self> {
        if row.account_kind != AccountKind::Normal
            || row.transaction_type != TransactionType::Transfer
        {
            return None;
        }
        Some(match (row.direction, row.reverses_transaction_id) {
            (TransactionDirection::Outbound, _) => Self::NormalToPb,
            (TransactionDirection::Inbound, Some(_)) => Self::Reversal,
            (TransactionDirection::Inbound, None) => Self::PbToNormal,
        })
    }

    /// The kind of transfer `legs` record, in any order; `None` unless
    /// they are one normal-side and one PB-side row that fit together.
    pub fn of(legs: &[TransactionRecord]) -> Option<Self> {
        let [a, b] = legs else { return None };
        let (normal, pb) = match (a.account_kind, b.account_kind) {
            (AccountKind::Normal, AccountKind::Pb) => (a, b),
            (AccountKind::Pb, AccountKind::Normal) => (b, a),
            _ => return None,
        };
        let kind = Self::of_normal_leg(normal)?;
        let pb_side = match kind {
            Self::NormalToPb => (TransactionType::Deposit, TransactionDirection::Inbound),
            Self::Reversal | Self::PbToNormal => {
                (TransactionType::Transfer, TransactionDirection::Outbound)
            }
        };
        ((pb.transaction_type, pb.direction) == pb_side).then_some(kind)
    }
}
```

- [ ] **Step 4: Share the accounts check of a hold**

In `crates/pba_service/src/service/hold.rs`:

1. After `use std::future::Future;` add:

```rust

use crate::domain::account::AccountUse;
use crate::domain::account_kind::AccountKind;
```

and after `use crate::repository::ledger_repo::{LedgerRepo, LinkedEventOutcome};` add:

```rust
use crate::repository::normal_account_repo::NormalAccountRepo;
use crate::repository::pb_account_repo::PbAccountRepo;
```

2. After `resolve_single_row_hold`, before `#[cfg(test)]`, add:

```rust

/// Post and void of a hold recorded on two accounts (a transfer's legs)
/// need each leg's account to allow them: a closed account on either side
/// refuses.
pub async fn legs_allow_hold_resolution(
    pb_accounts: &PbAccountRepo,
    normal_accounts: &NormalAccountRepo,
    legs: &[TransactionRecord],
) -> Result<(), AppError> {
    for leg in legs {
        match leg.account_kind {
            AccountKind::Normal => normal_accounts
                .get_account(leg.account_id)
                .await?
                .status
                .check(leg.account_id, AccountUse::HoldResolution)
                .map_err(AppError::NormalAccountNotActive)?,
            AccountKind::Pb => pb_accounts
                .get_account(leg.account_id)
                .await?
                .status
                .check(leg.account_id, AccountUse::HoldResolution)
                .map_err(AppError::PbAccountNotActive)?,
        }
    }
    Ok(())
}
```

In `crates/pba_service/src/service/transfer_service.rs`:

1. Replace `use crate::service::hold::{check_row, plan_hold_update, resolve_hold, HoldAction, RowCheck};` with:

```rust
use crate::service::hold::{
    check_row, legs_allow_hold_resolution, plan_hold_update, resolve_hold, HoldAction, RowCheck,
};
```

2. In `resolve_transfer`, replace `self.check_hold_accounts(&legs).await?;` with:

```rust
        legs_allow_hold_resolution(&self.pb_account_repo, &self.normal_account_repo, &legs).await?;
```

3. Delete `check_hold_accounts` with its doc comment (`/// Post and void of a pending transfer hold need both its accounts to` through the method's closing brace). The file shrinks by about 20 lines; it was 795.

- [ ] **Step 5: The transfer and its replay**

In `crates/pba_service/src/service/pb_transfer.rs`, between the module doc and `#[cfg(test)]`, add:

```rust

// Called from the API in a later commit, which removes this attribute.
#![allow(dead_code)]

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::domain::account_kind::AccountKind;
use crate::domain::pool::PoolType;
use crate::domain::transaction::{TransactionRecord, TransactionStatus, TransactionType};
use crate::domain::transfer::TransferKind;
use crate::error::AppError;
use crate::service::idempotency::{check_replay, ReplayFingerprint};

/// The longest `category` and `description` accepted, as for descriptions
/// of transfers into PB accounts.
const MAX_TEXT_CHARS: usize = 256;

/// A transfer to a normal account a caller asks for.
#[derive(Debug, Clone)]
pub struct NewPbTransfer<'a> {
    pub destination_normal_account_id: Uuid,
    pub pool: PoolType,
    pub amount: u64,
    /// Free text stored on both rows; PBA never interprets it.
    pub category: Option<&'a str>,
    /// Place a hold instead of transferring at once.
    pub pending: bool,
    /// The hold's timeout in seconds; the service's default when `None`.
    /// Ignored unless `pending`.
    pub timeout_seconds: Option<u32>,
    pub description: Option<&'a str>,
    pub gateway_ref: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
}

impl NewPbTransfer<'_> {
    /// Refuses a zero amount and free text over 256 characters, naming the
    /// field.
    pub fn validate(&self) -> Result<(), AppError> {
        if self.amount == 0 {
            return Err(AppError::Validation("amount must be positive".to_string()));
        }
        for (field, value) in [("category", self.category), ("description", self.description)] {
            if value.is_some_and(|v| v.chars().count() > MAX_TEXT_CHARS) {
                return Err(AppError::Validation(format!(
                    "{field} must be at most {MAX_TEXT_CHARS} characters"
                )));
            }
        }
        Ok(())
    }
}

/// A transfer to a normal account as the API and the admin return it.
#[derive(Debug, Clone, PartialEq)]
pub struct PbTransferResult {
    /// The PB-side row's id: post or void the transfer with it.
    pub transfer_id: Uuid,
    pub source_account_id: Uuid,
    pub destination_account_id: Uuid,
    pub pool: PoolType,
    pub amount: u64,
    pub category: Option<String>,
    /// `pending`, `posted` or `voided`.
    pub status: TransactionStatus,
    pub correlation_id: Uuid,
    pub created_at: DateTime<Utc>,
}

impl PbTransferResult {
    /// The transfer `legs` record. Anything but the two legs of a transfer
    /// to a normal account is a `DatabaseError`: callers pass only rows
    /// they found to be one.
    pub fn from_legs(legs: &[TransactionRecord]) -> Result<Self, AppError> {
        let not_one =
            || AppError::DatabaseError("rows are not a transfer to a normal account".to_string());
        if TransferKind::of(legs) != Some(TransferKind::PbToNormal) {
            return Err(not_one());
        }
        let pb = legs
            .iter()
            .find(|l| l.account_kind == AccountKind::Pb)
            .ok_or_else(not_one)?;
        let normal = legs
            .iter()
            .find(|l| l.account_kind == AccountKind::Normal)
            .ok_or_else(not_one)?;
        Ok(Self {
            transfer_id: pb.id,
            source_account_id: pb.account_id,
            destination_account_id: normal.account_id,
            pool: pb.pool.as_deref().and_then(PoolType::parse).ok_or_else(not_one)?,
            amount: pb.amount,
            category: pb.category.clone(),
            status: pb.status,
            correlation_id: pb.correlation_id.ok_or_else(not_one)?,
            created_at: pb.created_at,
        })
    }
}

/// Returns the transfer an idempotency key already made on `pb_account_id`
/// if `request` matches it: the same destination, pool, amount and
/// category. `pending`, the timeout, `description` and `gateway_ref` are
/// not compared. A key another operation used differs by its type.
/// Anything else is `IdempotencyKeyConflict`, naming the field. `existing`
/// is the row holding the key; `legs` the rows sharing its correlation_id
/// (`existing` alone when it has none).
pub fn replay(
    existing: &TransactionRecord,
    legs: &[TransactionRecord],
    pb_account_id: Uuid,
    request: &NewPbTransfer<'_>,
    key: &str,
) -> Result<PbTransferResult, AppError> {
    check_replay(
        &stored_fingerprint(existing, legs),
        &requested_fingerprint(pb_account_id, request),
        key,
    )?;
    PbTransferResult::from_legs(legs)
}

/// What the row holding the key was, for the replay check.
fn stored_fingerprint(row: &TransactionRecord, legs: &[TransactionRecord]) -> ReplayFingerprint {
    let destination = legs
        .iter()
        .find(|l| l.account_kind == AccountKind::Normal)
        .map(|l| l.account_id.to_string())
        .unwrap_or_default();
    ReplayFingerprint {
        transaction_type: row.transaction_type,
        account_kind: row.account_kind,
        account_id: row.account_id,
        reference: row.reverses_transaction_id,
        amount: row.amount,
        extra: vec![
            ("destination", destination),
            ("pool", row.pool.clone().unwrap_or_default()),
            ("category", row.category.clone().unwrap_or_default()),
        ],
    }
}

/// What a transfer request is, for the replay check.
fn requested_fingerprint(pb_account_id: Uuid, request: &NewPbTransfer<'_>) -> ReplayFingerprint {
    ReplayFingerprint {
        transaction_type: TransactionType::Transfer,
        account_kind: AccountKind::Pb,
        account_id: pb_account_id,
        reference: None,
        amount: request.amount,
        extra: vec![
            ("destination", request.destination_normal_account_id.to_string()),
            ("pool", request.pool.as_str().to_string()),
            ("category", request.category.unwrap_or_default().to_string()),
        ],
    }
}
```

- [ ] **Step 6: The service**

Create `crates/pba_service/src/service/pb_transfer_service.rs`:

```rust
//! Transfers from a PB account's pool to a normal account: made at once or
//! behind a hold, and post or void of the hold. What a transfer is, and the
//! replay check, are in `service::pb_transfer`.

// Called from the API in a later commit, which removes this attribute.
#![allow(dead_code)]

use std::sync::Arc;

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use crate::domain::account::AccountUse;
use crate::domain::account_kind::AccountKind;
use crate::domain::pool::PoolType;
use crate::domain::transaction::{
    TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};
use crate::domain::transfer::{TransferKind, TransferLegs};
use crate::error::AppError;
use crate::repository::ledger_repo::{LedgerRepo, PB_TO_NORMAL_TRANSFER_CODE};
use crate::repository::normal_account_repo::NormalAccountRepo;
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::hold::{
    check_row, legs_allow_hold_resolution, plan_hold_update, resolve_hold, HoldAction,
    HoldUpdate, RowCheck,
};
use crate::service::pb_transfer::{replay, NewPbTransfer, PbTransferResult};
use crate::service::withdrawal_common::hold_timeout;

/// The accounts a transfer moves money between, checked.
#[derive(Debug, Clone, Copy)]
struct Route {
    pb_account_id: Uuid,
    normal_account_id: Uuid,
    pool: PoolType,
    /// The pool's TigerBeetle account.
    debit_tb_id: u128,
    /// The normal account's TigerBeetle account.
    credit_tb_id: u128,
}

/// What both legs of a new transfer share.
struct NewLegs<'a> {
    ids: TransferLegs,
    route: Route,
    request: &'a NewPbTransfer<'a>,
    status: TransactionStatus,
    timeout: Option<u32>,
}

pub struct PbTransferService {
    pub pb_account_repo: Arc<PbAccountRepo>,
    pub normal_account_repo: Arc<NormalAccountRepo>,
    pub ledger_repo: Arc<LedgerRepo>,
    pub transaction_repo: Arc<TransactionRepo>,
    pub default_timeout_seconds: u32,
}

impl PbTransferService {
    pub fn new(
        pb_account_repo: Arc<PbAccountRepo>,
        normal_account_repo: Arc<NormalAccountRepo>,
        ledger_repo: Arc<LedgerRepo>,
        transaction_repo: Arc<TransactionRepo>,
        default_timeout_seconds: u32,
    ) -> Self {
        Self {
            pb_account_repo,
            normal_account_repo,
            ledger_repo,
            transaction_repo,
            default_timeout_seconds,
        }
    }

    /// Transfers `request.amount` from a pool of `pb_account_id` to a normal
    /// account: at once (`posted`), or behind a hold (`pending`) when
    /// `request.pending`.
    pub async fn transfer_to_normal(
        &self,
        pb_account_id: Uuid,
        request: NewPbTransfer<'_>,
    ) -> Result<PbTransferResult, AppError> {
        request.validate()?;
        let timeout = hold_timeout(
            request.pending,
            request.timeout_seconds,
            self.default_timeout_seconds,
        )?;
        // A key already used replays, whatever the accounts' status now.
        if let Some(key) = request.idempotency_key {
            if let Some(existing) = self
                .transaction_repo
                .find_by_idempotency_key(AccountKind::Pb, pb_account_id, key)
                .await?
            {
                let legs = self.legs_of(&existing).await?;
                return replay(&existing, &legs, pb_account_id, &request, key);
            }
        }
        let route = self.route(pb_account_id, &request).await?;
        self.check_available(&route, request.amount).await?;
        let legs = self.record(route, &request, timeout).await?;
        let result = PbTransferResult::from_legs(&legs)?;
        tracing::info!(
            transfer_id = %result.transfer_id,
            pb_account_id = %pb_account_id,
            normal_account_id = %route.normal_account_id,
            pool = route.pool.as_str(),
            amount = result.amount,
            status = result.status.as_str(),
            "Transfer to a normal account recorded"
        );
        Ok(result)
    }

    pub async fn post_transfer(
        &self,
        pb_account_id: Uuid,
        transfer_id: Uuid,
    ) -> Result<PbTransferResult, AppError> {
        self.resolve(pb_account_id, transfer_id, HoldAction::Post)
            .await
    }

    pub async fn void_transfer(
        &self,
        pb_account_id: Uuid,
        transfer_id: Uuid,
    ) -> Result<PbTransferResult, AppError> {
        self.resolve(pb_account_id, transfer_id, HoldAction::Void)
            .await
    }

    /// The two accounts, checked: the PB account must allow money out, the
    /// normal account money in. A missing one is `…AccountNotFound`.
    async fn route(
        &self,
        pb_account_id: Uuid,
        request: &NewPbTransfer<'_>,
    ) -> Result<Route, AppError> {
        let source = self.pb_account_repo.get_account(pb_account_id).await?;
        source
            .status
            .check(pb_account_id, AccountUse::MoneyOut)
            .map_err(AppError::PbAccountNotActive)?;
        let normal_account_id = request.destination_normal_account_id;
        let destination = self
            .normal_account_repo
            .get_account(normal_account_id)
            .await?;
        destination
            .status
            .check(normal_account_id, AccountUse::MoneyIn)
            .map_err(AppError::NormalAccountNotActive)?;
        Ok(Route {
            pb_account_id,
            normal_account_id,
            pool: request.pool,
            debit_tb_id: source.tb_pool_account_id(request.pool),
            credit_tb_id: destination.tb_account_id,
        })
    }

    /// Refuses a transfer larger than what the pool can give now: its
    /// posted balance minus open holds. TigerBeetle stays the final guard.
    async fn check_available(&self, route: &Route, amount: u64) -> Result<(), AppError> {
        let available = self
            .ledger_repo
            .get_single_balance(route.debit_tb_id)
            .await?
            .available();
        if available < amount {
            return Err(AppError::InsufficientFunds {
                requested: amount,
                available,
            });
        }
        Ok(())
    }

    /// Records the transfer: both legs, the category and the TigerBeetle
    /// transfer, in one PG transaction, then commits. With `timeout` it is a
    /// hold (both rows `pending`, with the timeout and the pending transfer's
    /// id); otherwise it is made at once (`posted`). Any error drops the
    /// transaction, which rolls the rows back. Returns the legs, PB side
    /// first.
    async fn record(
        &self,
        route: Route,
        request: &NewPbTransfer<'_>,
        timeout: Option<u32>,
    ) -> Result<Vec<TransactionRecord>, AppError> {
        let status = if timeout.is_some() {
            TransactionStatus::Pending
        } else {
            TransactionStatus::Posted
        };
        let legs = NewLegs {
            ids: TransferLegs::new(),
            route,
            request,
            status,
            timeout,
        };
        let mut tx = self.transaction_repo.pool().begin().await?;
        let rows = vec![
            self.insert_leg(&mut tx, &legs, AccountKind::Pb).await?,
            self.insert_leg(&mut tx, &legs, AccountKind::Normal).await?,
        ];
        if let Some(category) = request.category {
            for row in &rows {
                self.transaction_repo
                    .set_category_in_tx(&mut tx, row.id, category)
                    .await?;
            }
        }
        let tb_transfer_id = self.move_money(&route, request.amount, timeout).await?;
        if let Some(tb_transfer_id) = tb_transfer_id {
            for row in &rows {
                self.transaction_repo
                    .update_tb_transfer_id_in_tx(&mut tx, row.id, tb_transfer_id)
                    .await?;
            }
        }
        tx.commit().await?;
        Ok(rows
            .into_iter()
            .map(|row| TransactionRecord {
                category: request.category.map(str::to_string),
                tb_transfer_id: tb_transfer_id.unwrap_or(0),
                ..row
            })
            .collect())
    }

    /// Inserts one leg in `tx`: the PB side (`outbound`, the pool and the
    /// idempotency key; its id is the transfer's id) or the normal side
    /// (`inbound`).
    async fn insert_leg(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        legs: &NewLegs<'_>,
        side: AccountKind,
    ) -> Result<TransactionRecord, AppError> {
        let (id, account_id, pool, direction, key) = match side {
            AccountKind::Pb => (
                legs.ids.source_txn_id,
                legs.route.pb_account_id,
                Some(legs.route.pool.as_str()),
                TransactionDirection::Outbound,
                legs.request.idempotency_key,
            ),
            AccountKind::Normal => (
                legs.ids.destination_txn_id,
                legs.route.normal_account_id,
                None,
                TransactionDirection::Inbound,
                None,
            ),
        };
        self.transaction_repo
            .insert_in_tx(
                tx,
                id,
                account_id,
                side,
                TransactionType::Transfer,
                legs.status,
                legs.request.amount,
                pool,
                direction,
                None,
                None,
                legs.request.gateway_ref,
                legs.timeout,
                None,
                None,
                legs.request.description,
                None,
                0,
                key,
                Some(legs.ids.correlation_id),
                None,
            )
            .await
    }

    /// Moves the money in TigerBeetle, from the pool to the normal account,
    /// code 420: a pending transfer, whose id is returned, when `timeout` is
    /// set; a posted one otherwise. A pool that holds less is
    /// `InsufficientFunds` with what it can give now.
    async fn move_money(
        &self,
        route: &Route,
        amount: u64,
        timeout: Option<u32>,
    ) -> Result<Option<u128>, AppError> {
        let moved = match timeout {
            Some(seconds) => self
                .ledger_repo
                .create_pending_transfer(
                    route.debit_tb_id,
                    route.credit_tb_id,
                    amount,
                    PB_TO_NORMAL_TRANSFER_CODE,
                    seconds,
                )
                .await
                .map(Some),
            None => self
                .ledger_repo
                .create_transfer(
                    route.debit_tb_id,
                    route.credit_tb_id,
                    amount,
                    PB_TO_NORMAL_TRANSFER_CODE,
                )
                .await
                .map(|()| None),
        };
        match moved {
            Err(AppError::ExceedsBalance) => {
                let available = self
                    .ledger_repo
                    .get_single_balance(route.debit_tb_id)
                    .await?
                    .available();
                Err(AppError::InsufficientFunds {
                    requested: amount,
                    available,
                })
            }
            Err(e) => {
                tracing::error!(error = %e, "TigerBeetle refused the transfer to a normal account; rolling back its rows");
                Err(e)
            }
            moved => moved,
        }
    }

    /// Posts or voids the transfer `transfer_id` of `pb_account_id` under a
    /// lock on both legs, and writes the state TigerBeetle reports to both.
    /// Any row that isn't the PB side of a transfer to a normal account is
    /// `TransactionNotFound`.
    async fn resolve(
        &self,
        pb_account_id: Uuid,
        transfer_id: Uuid,
        action: HoldAction,
    ) -> Result<PbTransferResult, AppError> {
        // Read before the lock, so no query needs a second pool connection
        // while it is held: the legs (only their status changes once
        // written) and the accounts' status, which counts only while the
        // hold is still pending.
        let row = self
            .transaction_repo
            .get_by_id(transfer_id, pb_account_id)
            .await?;
        let Some(correlation_id) = row.correlation_id else {
            return Err(AppError::TransactionNotFound(transfer_id.to_string()));
        };
        let legs = self
            .transaction_repo
            .find_by_correlation_id(correlation_id)
            .await?;
        if TransferKind::of(&legs) != Some(TransferKind::PbToNormal) {
            return Err(AppError::TransactionNotFound(transfer_id.to_string()));
        }
        let accounts_allow =
            legs_allow_hold_resolution(&self.pb_account_repo, &self.normal_account_repo, &legs)
                .await;
        let mut tx = self.transaction_repo.pool().begin().await?;
        let locked = self
            .transaction_repo
            .find_by_correlation_id_for_update(&mut tx, correlation_id)
            .await?;
        let update = self
            .resolve_locked(&mut tx, &locked, transfer_id, action, accounts_allow)
            .await?;
        tx.commit().await?;
        tracing::info!(
            transfer_id = %transfer_id,
            pb_account_id = %pb_account_id,
            action = ?action,
            status = update.row_status.as_str(),
            "Transfer to a normal account resolved"
        );
        if update.conflict {
            return Err(AppError::TransactionNotPending(transfer_id.to_string()));
        }
        let resolved: Vec<TransactionRecord> = locked
            .into_iter()
            .map(|leg| TransactionRecord {
                status: update.row_status,
                ..leg
            })
            .collect();
        PbTransferResult::from_legs(&resolved)
    }

    /// Under the lock. The row comes first: a hold already in the asked
    /// state answers as it is, one in the other final state with a
    /// conflict, whatever the accounts' status now. A hold still pending
    /// needs `accounts_allow`, then TigerBeetle is asked and both legs take
    /// what it reports, in `tx`.
    async fn resolve_locked(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        legs: &[TransactionRecord],
        transfer_id: Uuid,
        action: HoldAction,
        accounts_allow: Result<(), AppError>,
    ) -> Result<HoldUpdate, AppError> {
        let pb_leg = legs
            .iter()
            .find(|leg| leg.id == transfer_id)
            .ok_or_else(|| AppError::TransactionNotFound(transfer_id.to_string()))?;
        let posted = TransactionType::Transfer.posted_status();
        match check_row(pb_leg.status, action, posted) {
            RowCheck::AlreadyDone => {
                return Ok(HoldUpdate {
                    row_status: pb_leg.status,
                    conflict: false,
                })
            }
            RowCheck::Conflict => {
                return Ok(HoldUpdate {
                    row_status: pb_leg.status,
                    conflict: true,
                })
            }
            RowCheck::Pending => accounts_allow?,
        }
        if pb_leg.tb_transfer_id == 0 {
            return Err(AppError::DatabaseError(format!(
                "transfer {transfer_id} has no TigerBeetle transfer"
            )));
        }
        let resolution = resolve_hold(&self.ledger_repo, pb_leg.tb_transfer_id, action).await?;
        let update = plan_hold_update(action, resolution, posted);
        for leg in legs {
            self.transaction_repo
                .update_status_in_tx(tx, leg.id, update.row_status)
                .await?;
        }
        Ok(update)
    }

    /// The rows sharing `row`'s correlation_id, or `row` alone when it has
    /// none.
    async fn legs_of(&self, row: &TransactionRecord) -> Result<Vec<TransactionRecord>, AppError> {
        match row.correlation_id {
            Some(correlation_id) => {
                self.transaction_repo
                    .find_by_correlation_id(correlation_id)
                    .await
            }
            None => Ok(vec![row.clone()]),
        }
    }
}
```

In `crates/pba_service/src/service.rs`, after `pub mod pb_transfer;` add `pub mod pb_transfer_service;`.

- [ ] **Step 7: Run the checks**

Run (stack down): `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean; all pass: 2 pool, 1 account, 4 `TransferKind` and 8 `pb_transfer` tests included. If clippy reports another new item as never used, add `#[allow(dead_code)]` to it with the comment `// Called from the API in a later commit, which removes this attribute.`, and remove it in Task 5.

- [ ] **Step 8: Check the migration and the SELECT lists against the stack**

Run the e2e sequence with `--name "[Tt]ransfer|[Rr]evers|[Ww]ithdraw"`.
Expected: all pass. They insert and read transfer, reversal and withdrawal rows (every `RETURNING` and SELECT list): a list missing `category` fails with "no column found", a migration that didn't run with "column … does not exist". Post and void of transfers and reversals now check the accounts through `legs_allow_hold_resolution`, with the same answers.

- [ ] **Step 9: Commit**

```bash
git add crates/pba_service/src/db/migrations/20261211000004_transaction_category.sql \
        crates/pba_service/src/domain/transaction.rs \
        crates/pba_service/src/domain/pool.rs \
        crates/pba_service/src/domain/account.rs \
        crates/pba_service/src/domain/transfer.rs \
        crates/pba_service/src/repository/transaction_repo.rs \
        crates/pba_service/src/repository/ledger_repo.rs \
        crates/pba_service/src/service/hold.rs \
        crates/pba_service/src/service/transfer_service.rs \
        crates/pba_service/src/service/pb_transfer.rs \
        crates/pba_service/src/service/pb_transfer_service.rs \
        crates/pba_service/src/service.rs \
        crates/pba_service/src/service/idempotency.rs \
        crates/pba_service/src/service/pending_timeout.rs \
        crates/pba_service/src/service/reversal.rs \
        crates/pba_service/src/service/deposit_refund.rs \
        crates/pba_service/src/service/withdrawal_common.rs \
        crates/pba_service/src/admin/handlers.rs
git commit -m "feat(service): PB to normal transfer"
```

---

### Task 4: The normal-account transfer routes refuse PB → normal legs

The routes `/normal-accounts/{id}/transfers/{tid}/post|void` accept only the normal account's own legs: a normal → PB transfer's source row and a reversal's normal-side row (decision 2). Before this task, a reversal's PB-side row can be posted through them by putting the PB account's id in the path; the e2e scenario shows it. The PB → normal half is tested in Task 5, once such transfers can be made.

**Files:**
- Modify: `crates/pba_service/src/domain/transfer.rs` (`impl TransferKind`; tests)
- Modify: `crates/pba_service/src/service/transfer_service.rs` (the `domain::transfer` import; `resolve_transfer`)
- Modify: `crates/pba_service/tests/steps/reversal_steps.rs` (imports; append)
- Modify: `crates/pba_service/tests/features/transfer_reversal_two_phase.feature` (append)

- [ ] **Step 1: Write the failing scenario**

In `crates/pba_service/tests/steps/reversal_steps.rs`, replace `use crate::PbaWorld;` with:

```rust
use uuid::Uuid;

use super::hold_steps::db;
use crate::PbaWorld;
```

and append:

```rust

/// Posts the last reversal through the normal-account transfer route by its
/// PB-side row, with the PB account's id in the path.
#[when("I attempt to post the reversal's PB-side row through the normal-account transfer endpoint")]
async fn post_reversal_pb_row_through_normal_route(world: &mut PbaWorld) {
    let correlation_id = world
        .last_reversal_correlation_id
        .clone()
        .expect("No reversal recorded");
    let correlation_id = Uuid::parse_str(&correlation_id)
        .unwrap_or_else(|e| panic!("Bad correlation id {correlation_id:?}: {e}"));
    let pb_row: Uuid = sqlx::query_scalar(
        "SELECT id FROM transactions WHERE correlation_id = $1 AND account_kind = 'pb'",
    )
    .bind(correlation_id)
    .fetch_one(db(world).await)
    .await
    .unwrap_or_else(|e| panic!("No PB-side row for the reversal: {e}"));
    let pb_account_id = world.account_id.clone().expect("No PB account ID");
    let result = world
        .client
        .post_normal_account_transfer()
        .account_id(&pb_account_id)
        .transfer_id(pb_row.to_string())
        .send()
        .await;
    world.last_error = result.err().map(|e| crate::pba_error(&e));
}
```

Append to `crates/pba_service/tests/features/transfer_reversal_two_phase.feature`:

```gherkin

  @api
  Scenario: A reversal's PB-side row can't be posted through the normal-account transfer endpoint
    Given a normal account exists for holder "tr2p-guard-01"
    And the normal account has balance 20000
    And a "health" account exists for holder "tr2p-guard-01" with origin IFSC "HDFC0081090" and account number "9081090001"
    When I transfer 20000 paisa from the normal account to the PB account
    And I initiate a pending reversal of 5000 paisa on the last transfer
    And I attempt to post the reversal's PB-side row through the normal-account transfer endpoint
    Then the transfer fails with "TransactionNotFound"
    And the last reversal has status "pending"
```

Run the e2e sequence with `--name "PB-side row"`.
Expected: FAIL at `the transfer fails with`: the route posts the reversal (both rows `posted`) and answers 200.

- [ ] **Step 2: Write the failing unit test**

In `crates/pba_service/src/domain/transfer.rs`, `mod tests`, append:

```rust

    #[test]
    fn only_normal_to_pb_transfers_and_reversals_use_the_normal_account_routes() {
        let (normal_to_pb, reversal, pb_to_normal) = (normal_to_pb(), reversal(), pb_to_normal());
        assert!(TransferKind::uses_normal_account_routes(&normal_to_pb[0]));
        assert!(TransferKind::uses_normal_account_routes(&reversal[1]));
        // The normal side of a transfer to a normal account, and every PB-side row.
        for row in [&pb_to_normal[1], &pb_to_normal[0], &reversal[0], &normal_to_pb[1]] {
            assert!(!TransferKind::uses_normal_account_routes(row), "{row:?}");
        }
    }
```

Run: `pbx 'cargo test -p pba-service --bin pba-service transfer'`
Expected: compile error: no `uses_normal_account_routes`.

- [ ] **Step 3: The guard**

In `crates/pba_service/src/domain/transfer.rs`, in `impl TransferKind`, after `of` add:

```rust

    /// Whether `/normal-accounts/{id}/transfers/{row}/post|void` handles
    /// `row`: a normal → PB transfer's normal-side row or a reversal's.
    /// A transfer to a normal account has its own routes on the PB account,
    /// and no PB-side row goes through these.
    pub fn uses_normal_account_routes(row: &TransactionRecord) -> bool {
        matches!(
            Self::of_normal_leg(row),
            Some(Self::NormalToPb | Self::Reversal)
        )
    }
```

In `crates/pba_service/src/service/transfer_service.rs`:

1. Replace `use crate::domain::transfer::TransferLegs;` with `use crate::domain::transfer::{TransferKind, TransferLegs};`.
2. In the doc of `resolve_transfer`, replace `/// A row on this account that isn't a transfer is reported as not found,` / `/// the same rule the deposit routes apply to rows that aren't deposits.` with:

```rust
    /// Only the normal account's own legs go through these routes: a normal
    /// → PB transfer's source row and a reversal's normal-side row. Any
    /// other row, a transfer to a normal account's included, is reported as
    /// not found, the rule the deposit routes apply to rows that aren't
    /// deposits.
```

3. In `resolve_transfer`, replace:

```rust
        if source_row.transaction_type != TransactionType::Transfer {
            return Err(AppError::TransactionNotFound(transfer_id.to_string()));
        }
```

with:

```rust
        if !TransferKind::uses_normal_account_routes(&source_row) {
            return Err(AppError::TransactionNotFound(transfer_id.to_string()));
        }
```

`reverse_transfer` needs no change: its step 5 already refuses anything but the normal-side outbound row of a transfer (`wrong_type`), and a PB-side row isn't on the path's normal account.

The admin transfer page posts and voids normal → PB transfers and reversals by their normal-side row, so it keeps working; Task 6 sends PB → normal transfers to their own service.

- [ ] **Step 4: Run the checks**

Run (stack down): `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean; all pass.

Run the e2e sequence with `--name "[Rr]evers|[Tt]ransfer"`.
Expected: all pass, the new scenario included. Normal → PB transfers and reversals still post and void through the normal-account routes; the deposit-route guards (`hold_expiry.feature`) answer as before.

- [ ] **Step 5: Commit**

```bash
git add crates/pba_service/src/domain/transfer.rs \
        crates/pba_service/src/service/transfer_service.rs \
        crates/pba_service/tests/steps/reversal_steps.rs \
        crates/pba_service/tests/features/transfer_reversal_two_phase.feature
git commit -m "fix(service): normal-account transfer endpoints refuse PB to normal legs"
```

---

### Task 5: PB → normal transfer endpoints

Three commits: the model, API, wiring and docs; the regenerated SDK; the e2e steps and scenarios.

**Files:**
- Create: `model/pb_transfer.smithy`
- Modify: `model/main.smithy` (before `ListPBAccountTransactions`)
- Regenerate: `crates/pba_client/`, `crates/pba_service/src/api/openapi.json`
- Modify: `crates/pba_service/tests/e2e.rs` (after `WithdrawalSeen`; World fields before `db`)
- Create: `crates/pba_service/tests/steps/pb_transfer_steps.rs`
- Modify: `crates/pba_service/tests/steps/mod.rs`, `tests/steps/hold_steps.rs`
- Create: `crates/pba_service/tests/features/pb_to_normal_transfer.feature`
- Modify: `crates/pba_service/src/api/dto.rs` (after `TransferResponse`'s `From`; `mod tests`)
- Modify: `crates/pba_service/src/api/handlers/transfer.rs`, `api/routes.rs`
- Modify: `crates/pba_service/src/main.rs`
- Modify: `crates/pba_service/src/service/pb_transfer.rs`, `service/pb_transfer_service.rs`, `domain/pool.rs` (remove the allows)
- Modify: `crates/pba_service/src/service/pending_timeout.rs`, `repository/transaction_repo.rs` (comments)
- Modify: `README.md`, `WHAT.md`

- [ ] **Step 1: Add the operations to the model**

Create `model/pb_transfer.smithy`:

```smithy
$version: "2"
namespace com.ppi.pba

/// Transfer money from one pool of a PB account to a normal account.
///
/// The caller picks the pool (`self` or `others`) and the amount; PBA
/// doesn't know why the money moves and checks no link between the
/// holders. Debits the pool and credits the normal account. Others-pool
/// money can leave PBA this way: moved to a normal account, then withdrawn
/// from it.
///
/// The PB account must allow money out (active or settling); the normal
/// account must allow money in (active). If the pool can give less than the
/// amount now (its balance minus open holds), returns InsufficientFunds with
/// the available amount.
///
/// Without `pending`, the transfer is made at once and is `posted`. With
/// `pending`, it is a hold that reserves the money in the pool: post it with
/// PostPBAccountTransfer, void it with VoidPBAccountTransfer. A hold neither
/// posted nor voided within `timeout_seconds` (default: the service's
/// pending timeout) expires and is voided. A transfer to a normal account is
/// never reversed.
///
/// `category` is free text stored with the transfer; PBA never interprets
/// it. Repeating a request with the same `idempotency_key` returns the first
/// transfer; the same key with a different destination, pool, amount or
/// category returns IdempotencyKeyConflict.
@http(method: "POST", uri: "/pb-accounts/{account_id}/transfers", code: 201)
operation TransferFromPBAccount with [MoneyMovementOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        destination_normal_account_id: String

        @required
        pool: PoolType

        @required
        amount: Money

        /// Free text, at most 256 characters.
        category: String

        /// Place a hold instead of transferring at once.
        pending: Boolean

        /// Seconds before a hold expires; at least 1. Only with `pending`.
        timeout_seconds: Integer

        /// At most 256 characters.
        description: String

        gateway_ref: String

        idempotency_key: String
    }
    output := with [PbTransferResponseMixin] {}
    errors: [
        InsufficientFundsError
        ValidationError
    ]
}

/// Post a pending transfer to a normal account: the money leaves the pool
/// and reaches the normal account. Posting a posted transfer returns it
/// unchanged; posting a voided or expired one returns TransactionNotPending.
@http(method: "POST", uri: "/pb-accounts/{account_id}/transfers/{transfer_id}/post", code: 200)
operation PostPBAccountTransfer with [HoldOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        transfer_id: String
    }
    output := with [PbTransferResponseMixin] {}
}

/// Void a pending transfer to a normal account: the hold is released and
/// the money stays in the pool. Voiding a voided or expired transfer returns
/// it voided; voiding a posted one returns TransactionNotPending.
@http(method: "POST", uri: "/pb-accounts/{account_id}/transfers/{transfer_id}/void", code: 200)
operation VoidPBAccountTransfer with [HoldOperation] {
    input := {
        @required
        @httpLabel
        account_id: String

        @required
        @httpLabel
        transfer_id: String
    }
    output := with [PbTransferResponseMixin] {}
}

/// A transfer from a PB account's pool to a normal account.
@mixin
structure PbTransferResponseMixin {
    /// The PB-side row: post or void the transfer with this id.
    @required
    transfer_id: String

    /// The PB account.
    @required
    source_account_id: String

    /// The normal account.
    @required
    destination_account_id: String

    @required
    pool: PoolType

    @required
    amount: Money

    category: String

    /// `pending`, `posted` or `voided`.
    @required
    status: String

    @required
    correlation_id: String

    @required
    created_at: DateTime
}
```

In `model/main.smithy`, before the line `        ListPBAccountTransactions` add:

```smithy
        TransferFromPBAccount
        PostPBAccountTransfer
        VoidPBAccountTransfer
```

Run (host): `just smithy-validate`
Expected: no errors.

- [ ] **Step 2: Regenerate the SDK (not committed yet)**

Run (host): `just smithy-build`, then the orphan check; delete what it lists.
Run: `git status --short crates/pba_client crates/pba_service/src/api/openapi.json`
Expected: new `transfer_from_pb_account`, `post_pb_account_transfer` and `void_pb_account_transfer` operation modules, and `openapi.json` changed.

- [ ] **Step 3: Add the World fields and the steps**

In `crates/pba_service/tests/e2e.rs`:

1. After `pub struct WithdrawalSeen { … }` (PR 5) add:

```rust

/// A transfer to a normal account as a PB transfer operation returned it.
#[derive(Debug, Clone)]
pub struct PbTransferSeen {
    pub id: String,
    pub status: String,
    pub amount: i64,
    pub pool: String,
    pub category: Option<String>,
    pub correlation_id: String,
}
```

2. Before `db: Option<sqlx::PgPool>,` and its doc comment add:

```rust
    /// Last transfer to a normal account a step got back, and the id of the
    /// one before it (to compare a replay)
    last_pb_transfer: Option<PbTransferSeen>,
    previous_pb_transfer_id: Option<String>,
```

3. In `Default`, before `db: None,` add:

```rust
            last_pb_transfer: None,
            previous_pb_transfer_id: None,
```

In `crates/pba_service/tests/steps/mod.rs`, after `pub mod payment_steps;` add `pub mod pb_transfer_steps;`.

Create `crates/pba_service/tests/steps/pb_transfer_steps.rs`:

```rust
//! Steps for transfers from a PB account's pool to a normal account
//! (`TransferFromPBAccount`, `PostPBAccountTransfer`, `VoidPBAccountTransfer`).
//! They record the transfer (`world.last_pb_transfer`) or the error.

use cucumber::{then, when};
use pba_client::types::PoolType;
use uuid::Uuid;

use super::hold_steps::db;
use crate::{PbTransferSeen, PbaWorld};

/// One transfer a step asks for.
#[derive(Debug, Clone, Default)]
struct Ask {
    amount: i64,
    pool: String,
    pending: bool,
    timeout_seconds: Option<i32>,
    category: Option<String>,
    idempotency_key: Option<String>,
}

impl Ask {
    fn now(amount: i64, pool: &str) -> Self {
        Self {
            amount,
            pool: pool.to_string(),
            ..Self::default()
        }
    }

    fn hold(amount: i64, pool: &str) -> Self {
        Self {
            pending: true,
            ..Self::now(amount, pool)
        }
    }
}

/// A transfer as any PB transfer operation's output shows it.
macro_rules! seen {
    ($out:expr) => {
        crate::PbTransferSeen {
            id: $out.transfer_id().to_string(),
            status: $out.status().to_string(),
            amount: $out.amount(),
            pool: $out.pool().as_str().to_string(),
            category: $out.category().map(str::to_string),
            correlation_id: $out.correlation_id().to_string(),
        }
    };
}

/// Records what a step got back: the transfer, or the error.
fn record(world: &mut PbaWorld, result: Result<PbTransferSeen, crate::PbaError>) {
    match result {
        Ok(seen) => {
            world.previous_pb_transfer_id = world.last_pb_transfer.as_ref().map(|t| t.id.clone());
            world.last_pb_transfer = Some(seen);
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

fn recorded(world: &PbaWorld) -> &PbTransferSeen {
    world
        .last_pb_transfer
        .as_ref()
        .expect("No transfer to a normal account recorded")
}

/// The last transfer, after checking the last step didn't fail.
fn last_transfer(world: &PbaWorld) -> &PbTransferSeen {
    assert!(
        world.last_error.is_none(),
        "the transfer failed: {:?}",
        world.last_error
    );
    recorded(world)
}

async fn send(world: &mut PbaWorld, destination: String, ask: Ask) {
    let result = world
        .client
        .transfer_from_pb_account()
        .account_id(pb_id(world))
        .destination_normal_account_id(destination)
        .pool(PoolType::from(ask.pool.as_str()))
        .amount(ask.amount)
        .pending(ask.pending)
        .set_timeout_seconds(ask.timeout_seconds)
        .set_category(ask.category)
        .set_idempotency_key(ask.idempotency_key)
        .send()
        .await
        .map(|out| seen!(out))
        .map_err(|e| crate::pba_error(&e));
    record(world, result);
}

async fn transfer(world: &mut PbaWorld, ask: Ask) {
    let destination = normal_id(world);
    send(world, destination, ask).await;
}

/// Posts or voids `transfer_id` through the PB transfer routes.
async fn resolve(world: &mut PbaWorld, action: &str, transfer_id: String) {
    let client = world.client.clone();
    let account = pb_id(world);
    let result = if action == "post" {
        client
            .post_pb_account_transfer()
            .account_id(account)
            .transfer_id(transfer_id)
            .send()
            .await
            .map(|out| seen!(out))
            .map_err(|e| crate::pba_error(&e))
    } else {
        client
            .void_pb_account_transfer()
            .account_id(account)
            .transfer_id(transfer_id)
            .send()
            .await
            .map(|out| seen!(out))
            .map_err(|e| crate::pba_error(&e))
    };
    record(world, result);
}

/// The id of the last transfer's row on `kind`'s side, read from the
/// database: the API returns only the PB-side row's id.
async fn leg_id(world: &mut PbaWorld, kind: &str) -> String {
    let correlation_id = recorded(world).correlation_id.clone();
    let correlation_id = Uuid::parse_str(&correlation_id)
        .unwrap_or_else(|e| panic!("Bad correlation id {correlation_id:?}: {e}"));
    let id: Uuid = sqlx::query_scalar(
        "SELECT id FROM transactions WHERE correlation_id = $1 AND account_kind = $2",
    )
    .bind(correlation_id)
    .bind(kind)
    .fetch_one(db(world).await)
    .await
    .unwrap_or_else(|e| panic!("No {kind}-side row for the transfer: {e}"));
    id.to_string()
}

#[when(
    regex = r"^I (?:attempt to )?transfer (\d+) paisa from the PB account's (self|others) pool to the normal account$"
)]
async fn transfer_now(world: &mut PbaWorld, amount: i64, pool: String) {
    transfer(world, Ask::now(amount, &pool)).await;
}

#[when(
    regex = r#"^I transfer (\d+) paisa from the PB account's (self|others) pool to the normal account with idempotency key "([^"]*)"$"#
)]
async fn transfer_with_key(world: &mut PbaWorld, amount: i64, pool: String, key: String) {
    let ask = Ask {
        idempotency_key: Some(key),
        ..Ask::now(amount, &pool)
    };
    transfer(world, ask).await;
}

#[when(
    regex = r#"^I transfer (\d+) paisa from the PB account's (self|others) pool to the normal account with category "([^"]*)"$"#
)]
async fn transfer_with_category(world: &mut PbaWorld, amount: i64, pool: String, category: String) {
    let ask = Ask {
        category: Some(category),
        ..Ask::now(amount, &pool)
    };
    transfer(world, ask).await;
}

#[when(
    regex = r#"^I attempt to transfer (\d+) paisa from the PB account's "([^"]*)" pool to the normal account$"#
)]
async fn transfer_from_named_pool(world: &mut PbaWorld, amount: i64, pool: String) {
    transfer(world, Ask::now(amount, &pool)).await;
}

#[when(
    regex = r"^I attempt to transfer (\d+) paisa from the PB account's (self|others) pool to a normal account that doesn't exist$"
)]
async fn transfer_to_missing_account(world: &mut PbaWorld, amount: i64, pool: String) {
    send(world, Uuid::now_v7().to_string(), Ask::now(amount, &pool)).await;
}

#[when(
    regex = r"^I (?:attempt to )?place a hold to transfer (\d+) paisa from the PB account's (self|others) pool to the normal account$"
)]
async fn hold(world: &mut PbaWorld, amount: i64, pool: String) {
    transfer(world, Ask::hold(amount, &pool)).await;
}

#[when(
    regex = r"^I place a hold to transfer (\d+) paisa from the PB account's (self|others) pool to the normal account with timeout (\d+) seconds?$"
)]
async fn hold_with_timeout(world: &mut PbaWorld, amount: i64, pool: String, timeout_seconds: i32) {
    let ask = Ask {
        timeout_seconds: Some(timeout_seconds),
        ..Ask::hold(amount, &pool)
    };
    transfer(world, ask).await;
}

#[when(regex = r"^I (?:attempt to )?(post|void) the transfer to the normal account$")]
async fn resolve_transfer(world: &mut PbaWorld, action: String) {
    let id = recorded(world).id.clone();
    resolve(world, &action, id).await;
}

#[when("I attempt to post the last deposit as a transfer to the normal account")]
async fn post_deposit_as_transfer(world: &mut PbaWorld) {
    let deposit = world.last_deposit_id.clone().expect("No deposit recorded");
    resolve(world, "post", deposit).await;
}

#[when(
    regex = r"^(\d+) concurrent transfers of (\d+) paisa from the PB account's (self|others) pool to the normal account are attempted$"
)]
async fn concurrent_transfers(world: &mut PbaWorld, count: usize, amount: i64, pool: String) {
    let (pb, normal) = (pb_id(world), normal_id(world));
    let requests = (0..count).map(|_| {
        let client = world.client.clone();
        let (pb, normal, pool) = (pb.clone(), normal.clone(), pool.clone());
        async move {
            client
                .transfer_from_pb_account()
                .account_id(pb)
                .destination_normal_account_id(normal)
                .pool(PoolType::from(pool.as_str()))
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

#[when(
    regex = r"^I attempt to (post|void|reverse) the transfer to the normal account through the normal-account transfer endpoints$"
)]
async fn through_normal_routes(world: &mut PbaWorld, action: String) {
    let normal_row = leg_id(world, "normal").await;
    let client = world.client.clone();
    let normal = normal_id(world);
    let amount = recorded(world).amount;
    let error = match action.as_str() {
        "post" => client
            .post_normal_account_transfer()
            .account_id(normal)
            .transfer_id(normal_row)
            .send()
            .await
            .err()
            .map(|e| crate::pba_error(&e)),
        "void" => client
            .void_normal_account_transfer()
            .account_id(normal)
            .transfer_id(normal_row)
            .send()
            .await
            .err()
            .map(|e| crate::pba_error(&e)),
        _ => client
            .reverse_normal_account_transfer()
            .account_id(normal)
            .transfer_id(normal_row)
            .amount(amount)
            .send()
            .await
            .err()
            .map(|e| crate::pba_error(&e)),
    };
    world.last_error = error;
}

#[when(
    "I attempt to post the transfer to the normal account through the normal-account transfer endpoint on the PB account"
)]
async fn pb_row_through_normal_route(world: &mut PbaWorld) {
    let pb_row = recorded(world).id.clone();
    let result = world
        .client
        .post_normal_account_transfer()
        .account_id(pb_id(world))
        .transfer_id(pb_row)
        .send()
        .await;
    world.last_error = result.err().map(|e| crate::pba_error(&e));
}

#[then(regex = r#"^the transfer to the normal account is "([^"]*)"$"#)]
async fn transfer_is(world: &mut PbaWorld, expected: String) {
    let seen = last_transfer(world);
    assert!(!seen.id.is_empty(), "the transfer has no id: {seen:?}");
    assert_eq!(seen.status, expected, "{seen:?}");
}

#[then(regex = r"^the transfer to the normal account came from the (self|others) pool$")]
async fn transfer_came_from(world: &mut PbaWorld, pool: String) {
    assert_eq!(last_transfer(world).pool, pool);
}

#[then(regex = r#"^the transfer to the normal account has category "([^"]*)"$"#)]
async fn transfer_has_category(world: &mut PbaWorld, category: String) {
    assert_eq!(last_transfer(world).category.as_deref(), Some(category.as_str()));
}

#[then(regex = r#"^both legs of the transfer to the normal account have category "([^"]*)"$"#)]
async fn both_legs_have_category(world: &mut PbaWorld, category: String) {
    let correlation_id = Uuid::parse_str(&last_transfer(world).correlation_id)
        .expect("correlation id is a UUID");
    let categories: Vec<Option<String>> =
        sqlx::query_scalar("SELECT category FROM transactions WHERE correlation_id = $1")
            .bind(correlation_id)
            .fetch_all(db(world).await)
            .await
            .unwrap_or_else(|e| panic!("Failed to read the transfer's rows: {e}"));
    assert_eq!(categories.len(), 2, "{categories:?}");
    assert!(
        categories.iter().all(|c| c.as_deref() == Some(category.as_str())),
        "{categories:?}"
    );
}

#[then("the replay returned the same transfer to the normal account")]
async fn replay_returned_same_transfer(world: &mut PbaWorld) {
    let last = last_transfer(world).id.clone();
    assert_eq!(
        world.previous_pb_transfer_id.as_deref(),
        Some(last.as_str()),
        "the replay made a new transfer"
    );
}

#[then(regex = r"^(\d+) of the concurrent transfers to the normal account succeeds?$")]
async fn concurrent_transfers_succeed(world: &mut PbaWorld, expected: usize) {
    assert_eq!(
        world.concurrent_successes,
        Some(expected),
        "failures: {:?}",
        world.concurrent_failure_kinds
    );
}

#[then(regex = r#"^the other concurrent transfers to the normal account fail with "([^"]*)"$"#)]
async fn other_concurrent_transfers_fail_with(world: &mut PbaWorld, expected: String) {
    let kinds = world
        .concurrent_failure_kinds
        .as_ref()
        .expect("No concurrent transfers recorded");
    assert!(!kinds.is_empty(), "expected some transfers to fail");
    assert!(kinds.iter().all(|k| *k == expected), "{kinds:?}");
}

#[then(
    regex = r#"^the (PB|normal) account's transactions show the transfer to the normal account as (inbound|outbound) and "([^"]*)"$"#
)]
async fn transactions_show_transfer(world: &mut PbaWorld, kind: String, direction: String, status: String) {
    let correlation_id = last_transfer(world).correlation_id.clone();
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
        .find(|t| t.correlation_id() == Some(correlation_id.as_str()))
        .unwrap_or_else(|| panic!("The transfer {correlation_id} is not listed"));
    assert_eq!(row.r#type().as_str(), "transfer");
    assert_eq!(row.direction().as_str(), direction);
    assert_eq!(row.status().as_str(), status);
}
```

In `crates/pba_service/tests/steps/hold_steps.rs`:

1. In `hold_rows_filter`, after the `"withdrawal" => ( … ),` arm (PR 5) add:

```rust
        "transfer to the normal account" => (
            "correlation_id",
            world
                .last_pb_transfer
                .as_ref()
                .map(|t| t.correlation_id.as_str()),
        ),
```

2. In the regexes of `poller_has_not_recorded_expiry`, `hold_rows_back_to_pending` and `hold_rows_all_have_status`, replace `(deposit|transfer|refund|withdrawal)` with `(deposit|transfer|refund|withdrawal|transfer to the normal account)`. "transfer" alone can't match these step texts (the next word after it would be "hold"), so no step text matches two alternatives.

These existing steps are reused: `the transfer fails with "…"`, `the reversal fails with "…" reason "…"`, `I switch the current normal account to a fresh holder "…"`, `the normal account balance is …` (`transfer_steps.rs`, `normal_account_steps.rs`); `the error message contains "…"`; `I wait … seconds for the timeout poller`, `I pay … with idempotency key "…"`, `I attempt to pay …`, `the payment should be rejected as insufficient funds` (`payment_steps.rs`); `the account has … in self-pool and … in others-pool`, `the self contribution should be …`, `the others contribution should be …`, `the available (self|others) should be …`, `the pending debits from (self|others) should be …`, `I create a pending deposit of … from IFSC "…" account "…"` (`deposit_steps.rs`); the status steps of `account_status_steps.rs`.

- [ ] **Step 4: Write the failing scenarios**

Create `crates/pba_service/tests/features/pb_to_normal_transfer.feature`:

```gherkin
Feature: Transfers from a PB account to a normal account
  A PB account sends money from the pool the caller picks to any normal
  account, at once or behind a hold that is posted or voided later.

  @api
  Scenario: A transfer from the self pool reaches the normal account at once
    Given a normal account exists for holder "pbt-ann-01"
    And a "health" account exists for holder "pbt-ann-01" with origin IFSC "HDFC0081001" and account number "9081001001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I transfer 2000 paisa from the PB account's self pool to the normal account
    Then the transfer to the normal account is "posted"
    And the transfer to the normal account came from the self pool
    And the self contribution should be 3000
    And the normal account balance is 2000
    And the PB account's transactions show the transfer to the normal account as outbound and "posted"
    And the normal account's transactions show the transfer to the normal account as inbound and "posted"

  @api
  Scenario: Repeated partial transfers from the others pool to a normal account, with a category on both legs
    Given a normal account exists for holder "pbt-ben-01"
    And a "health" account exists for holder "pbt-ben-01" with origin IFSC "HDFC0081002" and account number "9081002001"
    And the account has 1000 in self-pool and 5000 in others-pool
    When I transfer 1500 paisa from the PB account's others pool to the normal account with category "reimbursement"
    Then the transfer to the normal account has category "reimbursement"
    And both legs of the transfer to the normal account have category "reimbursement"
    When I transfer 2500 paisa from the PB account's others pool to the normal account
    Then the transfer to the normal account is "posted"
    And the transfer to the normal account came from the others pool
    And the others contribution should be 1000
    And the self contribution should be 1000
    And the normal account balance is 4000

  @api
  Scenario: A pending transfer to a normal account holds the money until it is posted
    Given a normal account exists for holder "pbt-cat-01"
    And a "health" account exists for holder "pbt-cat-01" with origin IFSC "HDFC0081003" and account number "9081003001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 2000 paisa from the PB account's others pool to the normal account
    Then the transfer to the normal account is "pending"
    And the others contribution should be 5000
    And the pending debits from others should be 2000
    And the available others should be 3000
    And the normal account balance is 0
    When I post the transfer to the normal account
    Then the transfer to the normal account is "posted"
    And the others contribution should be 3000
    And the available others should be 3000
    And the normal account balance is 2000
    When I post the transfer to the normal account
    Then the transfer to the normal account is "posted"
    When I attempt to void the transfer to the normal account
    Then the transfer fails with "TransactionNotPending"

  @api
  Scenario: A voided pending transfer to a normal account gives the money back
    Given a normal account exists for holder "pbt-dan-01"
    And a "health" account exists for holder "pbt-dan-01" with origin IFSC "HDFC0081004" and account number "9081004001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 2000 paisa from the PB account's others pool to the normal account
    And I void the transfer to the normal account
    Then the transfer to the normal account is "voided"
    And the available others should be 5000
    And the normal account balance is 0
    When I void the transfer to the normal account
    Then the transfer to the normal account is "voided"
    When I attempt to post the transfer to the normal account
    Then the transfer fails with "TransactionNotPending"

  @api
  Scenario: A pending transfer to a normal account that times out is voided
    Given a normal account exists for holder "pbt-eve-01"
    And a "health" account exists for holder "pbt-eve-01" with origin IFSC "HDFC0081005" and account number "9081005001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 2000 paisa from the PB account's others pool to the normal account with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And I attempt to post the transfer to the normal account
    Then the transfer fails with "TransactionNotPending"
    When I void the transfer to the normal account
    Then the transfer to the normal account is "voided"
    And the available others should be 5000
    And the normal account balance is 0

  @api
  Scenario: The timeout poller records a transfer to a normal account TigerBeetle posted as posted
    Given a normal account exists for holder "pbt-fay-01"
    And a "health" account exists for holder "pbt-fay-01" with origin IFSC "HDFC0081006" and account number "9081006001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 2000 paisa from the PB account's others pool to the normal account
    And I post the transfer to the normal account
    And the transfer to the normal account hold's rows are put back to pending with timeout 1 second
    And I wait 3 seconds for the timeout poller
    Then the transfer to the normal account hold has 2 rows, all "posted"
    And the normal account balance is 2000

  @api
  Scenario: A transfer to a normal account larger than what the pool can give now is refused with what is available
    Given a normal account exists for holder "pbt-gus-01"
    And a "health" account exists for holder "pbt-gus-01" with origin IFSC "HDFC0081007" and account number "9081007001"
    And the account has 5000 in self-pool and 1500 in others-pool
    When I place a hold to transfer 1000 paisa from the PB account's others pool to the normal account
    And I attempt to transfer 1000 paisa from the PB account's others pool to the normal account
    Then the transfer fails with "InsufficientFunds"
    And the error message contains "available 500"
    And the self contribution should be 5000
    And the normal account balance is 0

  @api
  Scenario: A pending transfer to a normal account can't be spent by a payment
    Given a normal account exists for holder "pbt-hal-01"
    And a "health" account exists for holder "pbt-hal-01" with origin IFSC "HDFC0081008" and account number "9081008001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 4000 paisa from the PB account's others pool to the normal account
    And I attempt to pay 2000 to merchant "HOSP61" with MCC "8062" described as "after a transfer hold"
    Then the payment should be rejected as insufficient funds
    And the available others should be 1000

  @api
  Scenario: Concurrent transfers to a normal account that together exceed the pool: the ones that don't fit are refused
    Given a normal account exists for holder "pbt-ivy-01"
    And a "health" account exists for holder "pbt-ivy-01" with origin IFSC "HDFC0081009" and account number "9081009001"
    And the account has 0 in self-pool and 5000 in others-pool
    When 3 concurrent transfers of 2000 paisa from the PB account's others pool to the normal account are attempted
    Then 2 of the concurrent transfers to the normal account succeed
    And the other concurrent transfers to the normal account fail with "InsufficientFunds"
    And the others contribution should be 1000
    And the normal account balance is 4000

  @api
  Scenario: A replayed transfer to a normal account returns the same transfer
    Given a normal account exists for holder "pbt-jay-01"
    And a "health" account exists for holder "pbt-jay-01" with origin IFSC "HDFC0081010" and account number "9081010001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I transfer 1000 paisa from the PB account's others pool to the normal account with idempotency key "pbt-key-jay-1"
    And I transfer 1000 paisa from the PB account's others pool to the normal account with idempotency key "pbt-key-jay-1"
    Then the replay returned the same transfer to the normal account
    And the others contribution should be 4000
    And the normal account balance is 1000

  @api
  Scenario Outline: A transfer to a normal account with a used idempotency key and a different <field> is refused
    Given a normal account exists for holder "pbt-kit-01"
    And a "health" account exists for holder "pbt-kit-01" with origin IFSC "HDFC0081011" and account number "9081011001"
    And the account has 5000 in self-pool and 5000 in others-pool
    When I transfer 1000 paisa from the PB account's others pool to the normal account with idempotency key "<key>"
    And <second request>
    Then the transfer fails with "IdempotencyKeyConflict"
    And the error message contains "<field> differs"
    And the others contribution should be 4000

    Examples:
      | field       | key           | second request                                                                                           |
      | amount      | pbt-key-kit-1 | I transfer 2000 paisa from the PB account's others pool to the normal account with idempotency key "pbt-key-kit-1" |
      | pool        | pbt-key-kit-2 | I transfer 1000 paisa from the PB account's self pool to the normal account with idempotency key "pbt-key-kit-2"   |

  @api
  Scenario: A transfer to a normal account with a used idempotency key and a different destination is refused
    Given a normal account exists for holder "pbt-lou-01"
    And a "health" account exists for holder "pbt-lou-01" with origin IFSC "HDFC0081012" and account number "9081012001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I transfer 1000 paisa from the PB account's others pool to the normal account with idempotency key "pbt-key-lou-1"
    And I switch the current normal account to a fresh holder "pbt-lou-02"
    And I transfer 1000 paisa from the PB account's others pool to the normal account with idempotency key "pbt-key-lou-1"
    Then the transfer fails with "IdempotencyKeyConflict"
    And the error message contains "destination differs"

  @api
  Scenario: A transfer to a normal account with an idempotency key a payment used is refused
    Given a normal account exists for holder "pbt-max-01"
    And a "health" account exists for holder "pbt-max-01" with origin IFSC "HDFC0081013" and account number "9081013001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I pay 1000 to merchant "HOSP61" with MCC "8062" described as "keyed payment" with idempotency key "pbt-key-max-1"
    And I transfer 1000 paisa from the PB account's self pool to the normal account with idempotency key "pbt-key-max-1"
    Then the transfer fails with "IdempotencyKeyConflict"
    And the error message contains "operation differs"
    And the normal account balance is 0

  @api
  Scenario Outline: A transfer to a normal account when the <side> account is <status>
    Given a normal account exists for holder "pbt-ned-01"
    And a "health" account exists for holder "pbt-ned-01" with origin IFSC "HDFC0081014" and account number "9081014001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I set the <side> account status to "<status>"
    And I attempt to transfer 1000 paisa from the PB account's others pool to the normal account
    Then the operation is <result>

    Examples:
      | side   | status   | result  |
      | PB     | settling | allowed |
      | PB     | frozen   | refused |
      | normal | settling | refused |
      | normal | frozen   | refused |

  @api
  Scenario Outline: Posting a pending transfer to a normal account when the <side> account is frozen
    Given a normal account exists for holder "pbt-oli-01"
    And a "health" account exists for holder "pbt-oli-01" with origin IFSC "HDFC0081015" and account number "9081015001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 1000 paisa from the PB account's others pool to the normal account
    And I set the <side> account status to "frozen"
    And I attempt to post the transfer to the normal account
    Then the operation is allowed

    Examples:
      | side   |
      | PB     |
      | normal |

  @api
  Scenario: Posting a pending transfer to a normal account closed before the close rules is refused
    Given a normal account exists for holder "pbt-pam-01"
    And a "health" account exists for holder "pbt-pam-01" with origin IFSC "HDFC0081016" and account number "9081016001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 1000 paisa from the PB account's others pool to the normal account
    And the normal account's status is set to "closed" directly in the database
    And I attempt to post the transfer to the normal account
    Then the operation is refused

  @api
  Scenario: A transfer to a normal account with a zero amount, an unknown pool or a missing account is refused
    Given a normal account exists for holder "pbt-quy-01"
    And a "health" account exists for holder "pbt-quy-01" with origin IFSC "HDFC0081017" and account number "9081017001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I attempt to transfer 0 paisa from the PB account's self pool to the normal account
    Then the transfer fails with "Validation"
    And the error message contains "amount"
    When I attempt to transfer 1000 paisa from the PB account's "both" pool to the normal account
    Then the transfer fails with "Validation"
    And the error message contains "pool"
    When I attempt to transfer 1000 paisa from the PB account's self pool to a normal account that doesn't exist
    Then the transfer fails with "AccountNotFound"
    And the self contribution should be 5000

  @api
  Scenario: The normal-account transfer endpoints refuse a pending transfer to a normal account
    Given a normal account exists for holder "pbt-ray-01"
    And a "health" account exists for holder "pbt-ray-01" with origin IFSC "HDFC0081018" and account number "9081018001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I place a hold to transfer 2000 paisa from the PB account's others pool to the normal account
    And I attempt to post the transfer to the normal account through the normal-account transfer endpoints
    Then the transfer fails with "TransactionNotFound"
    When I attempt to void the transfer to the normal account through the normal-account transfer endpoints
    Then the transfer fails with "TransactionNotFound"
    When I attempt to post the transfer to the normal account through the normal-account transfer endpoint on the PB account
    Then the transfer fails with "TransactionNotFound"
    And the transfer to the normal account hold has 2 rows, all "pending"

  @api
  Scenario: A transfer to a normal account can't be reversed
    Given a normal account exists for holder "pbt-sue-01"
    And a "health" account exists for holder "pbt-sue-01" with origin IFSC "HDFC0081019" and account number "9081019001"
    And the account has 0 in self-pool and 5000 in others-pool
    When I transfer 2000 paisa from the PB account's others pool to the normal account
    And I attempt to reverse the transfer to the normal account through the normal-account transfer endpoints
    Then the reversal fails with "TransferNotReversible" reason "wrong_type"
    And the normal account balance is 2000
    And the others contribution should be 3000

  @api
  Scenario: A deposit can't be posted as a transfer to a normal account
    Given a normal account exists for holder "pbt-tom-01"
    And a "health" account exists for holder "pbt-tom-01" with origin IFSC "HDFC0081020" and account number "9081020001"
    When I create a pending deposit of 5000 from IFSC "HDFC0081020" account "9081020001"
    And I attempt to post the last deposit as a transfer to the normal account
    Then the transfer fails with "TransactionNotFound"
```

The table cells of the key-conflict outline are long; keep each example on one line.

Run the e2e sequence with `--name "to a normal account"`.
Expected: the server has no new code: `POST /pb-accounts/{id}/transfers` and its post and void routes don't exist (the error kind is `unknown`). Every new scenario FAILS: either at its first transfer step's assertion, or at `the operation is refused` / `the transfer fails with …`, which get `unknown`, or at a step that needs a recorded transfer ("No transfer to a normal account recorded").

- [ ] **Step 5: Write the failing unit tests**

At the end of `mod tests` in `crates/pba_service/src/api/dto.rs` add:

```rust

    #[test]
    fn a_transfer_request_names_its_pool_and_drops_blank_text() {
        let req: PbTransferRequest = serde_json::from_str(
            r#"{"destination_normal_account_id": "00000000-0000-0000-0000-000000000005",
                "pool": "others", "amount": 100, "category": " "}"#,
        )
        .unwrap();
        let t = req.to_new_transfer().unwrap();
        assert_eq!(t.pool, crate::domain::pool::PoolType::OthersContribution);
        assert_eq!(
            (t.amount, t.pending, t.category, t.idempotency_key),
            (100, false, None, None)
        );
    }

    #[test]
    fn a_transfer_from_an_unknown_pool_is_a_validation_error() {
        let req: PbTransferRequest = serde_json::from_str(
            r#"{"destination_normal_account_id": "00000000-0000-0000-0000-000000000005",
                "pool": "both", "amount": 100}"#,
        )
        .unwrap();
        assert!(matches!(
            req.to_new_transfer(),
            Err(crate::error::AppError::Validation(message)) if message.contains("pool")
        ));
    }
```

Run: `pbx 'cargo test -p pba-service --bin pba-service transfer'`
Expected: compile error: no `PbTransferRequest`.

- [ ] **Step 6: The API and the wiring**

Remove the allows of Task 3: in `crates/pba_service/src/service/pb_transfer.rs` and `service/pb_transfer_service.rs`, the lines `// Called from the API in a later commit, which removes this attribute.` and `#![allow(dead_code)]`; any other allow Task 3 Step 7 had to add; and in `crates/pba_service/src/domain/pool.rs`, the `#[allow(dead_code)]` above `pub enum PoolType` (the API uses it now).

In `crates/pba_service/src/api/dto.rs`, after `impl From<crate::service::transfer_service::TransferResult> for TransferResponse { … }` add:

```rust

// ── Transfer from a PB account to a normal account ──

#[derive(Debug, Deserialize)]
pub struct PbTransferRequest {
    pub destination_normal_account_id: Uuid,
    pub pool: String,
    pub amount: u64,
    pub category: Option<String>,
    #[serde(default)]
    pub pending: bool,
    pub timeout_seconds: Option<u32>,
    pub description: Option<String>,
    pub gateway_ref: Option<String>,
    pub idempotency_key: Option<String>,
}

impl PbTransferRequest {
    /// The transfer this request asks for. An unknown pool is a
    /// `ValidationError`; blank free text counts as not given. The service
    /// checks the rest.
    pub fn to_new_transfer(
        &self,
    ) -> Result<crate::service::pb_transfer::NewPbTransfer<'_>, crate::error::AppError> {
        let pool = crate::domain::pool::PoolType::parse(&self.pool).ok_or_else(|| {
            crate::error::AppError::Validation(format!(
                "pool must be \"self\" or \"others\", got {:?}",
                self.pool
            ))
        })?;
        Ok(crate::service::pb_transfer::NewPbTransfer {
            destination_normal_account_id: self.destination_normal_account_id,
            pool,
            amount: self.amount,
            category: filled(&self.category),
            pending: self.pending,
            timeout_seconds: self.timeout_seconds,
            description: filled(&self.description),
            gateway_ref: filled(&self.gateway_ref),
            idempotency_key: self.idempotency_key.as_deref(),
        })
    }
}

#[derive(Debug, Serialize)]
pub struct PbTransferResponse {
    pub transfer_id: Uuid,
    pub source_account_id: Uuid,
    pub destination_account_id: Uuid,
    pub pool: String,
    pub amount: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub status: String,
    pub correlation_id: Uuid,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl From<crate::service::pb_transfer::PbTransferResult> for PbTransferResponse {
    fn from(r: crate::service::pb_transfer::PbTransferResult) -> Self {
        Self {
            transfer_id: r.transfer_id,
            source_account_id: r.source_account_id,
            destination_account_id: r.destination_account_id,
            pool: r.pool.as_str().to_string(),
            amount: r.amount,
            category: r.category,
            status: r.status.as_str().to_string(),
            correlation_id: r.correlation_id,
            created_at: r.created_at,
        }
    }
}
```

In `crates/pba_service/src/api/handlers/transfer.rs`:

1. Replace `use crate::api::dto::{TransferResponse, TransferToPBAccountRequest};` with:

```rust
use crate::api::dto::{
    PbTransferRequest, PbTransferResponse, TransferResponse, TransferToPBAccountRequest,
};
```

2. Append:

```rust

// ── Transfer from a PB account to a normal account ──

pub async fn transfer_to_normal(
    State(state): State<AppState>,
    Path(pb_account_id): Path<Uuid>,
    Json(req): Json<PbTransferRequest>,
) -> Result<(StatusCode, Json<PbTransferResponse>), AppError> {
    let result = state
        .pb_transfer_service
        .transfer_to_normal(pb_account_id, req.to_new_transfer()?)
        .await?;
    Ok((StatusCode::CREATED, Json(result.into())))
}

pub async fn post_pb_transfer(
    State(state): State<AppState>,
    Path((pb_account_id, transfer_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<PbTransferResponse>, AppError> {
    let result = state
        .pb_transfer_service
        .post_transfer(pb_account_id, transfer_id)
        .await?;
    Ok(Json(result.into()))
}

pub async fn void_pb_transfer(
    State(state): State<AppState>,
    Path((pb_account_id, transfer_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<PbTransferResponse>, AppError> {
    let result = state
        .pb_transfer_service
        .void_transfer(pb_account_id, transfer_id)
        .await?;
    Ok(Json(result.into()))
}
```

In `crates/pba_service/src/api/routes.rs`, before the `/pb-accounts/{account_id}/transactions` route add:

```rust
        .route(
            "/pb-accounts/{account_id}/transfers",
            post(handlers::transfer::transfer_to_normal),
        )
        .route(
            "/pb-accounts/{account_id}/transfers/{transfer_id}/post",
            post(handlers::transfer::post_pb_transfer),
        )
        .route(
            "/pb-accounts/{account_id}/transfers/{transfer_id}/void",
            post(handlers::transfer::void_pb_transfer),
        )
```

The legacy `/accounts/*` surface gets none of them (`routes.rs:129-132`).

In `crates/pba_service/src/main.rs`:

1. After `use service::pb_payment_service::PbPaymentService;` add `use service::pb_transfer_service::PbTransferService;`.
2. In `AppState`, after `pub transfer_service: Arc<TransferService>,` add `pub pb_transfer_service: Arc<PbTransferService>,`.
3. After the statement `let transfer_service = Arc::new(TransferService::new( … ));` add:

```rust
    let pb_transfer_service = Arc::new(PbTransferService::new(
        Arc::clone(&pb_account_repo),
        Arc::clone(&normal_account_repo),
        Arc::clone(&ledger_repo),
        Arc::clone(&transaction_repo),
        config.default_pending_timeout_seconds,
    ));
```

4. In the `AppState { … }` literal, after `transfer_service,` add `pb_transfer_service,`.

Transfers to normal accounts now lock their rows while they are posted or voided. In `crates/pba_service/src/service/pending_timeout.rs`, replace PR 5's module-doc paragraph that starts `//! Post and void of payment refunds, deposit refunds and withdrawals lock` (through `//! write what the request is about to write.`) with:

```rust
//! Post and void of payment refunds, deposit refunds, withdrawals and
//! transfers to normal accounts lock their rows, so such a request makes
//! the poller leave the hold for the next cycle (`SKIP LOCKED`). Post and
//! void of deposits, of transfers into PB accounts and of reversals write
//! their rows without a lock: the poller can void such a hold through
//! TigerBeetle while a request is posting it, hear "already posted", and
//! write what the request is about to write.
```

In `crates/pba_service/src/repository/transaction_repo.rs`, in the doc of `lock_pending_group_in_tx`, replace PR 5's lines from `/// `None`, and the caller should leave the hold for now. Post and void of` through `/// Returns the rows whatever their status.` with:

```rust
    /// `None`, and the caller should leave the hold for now. Post and void of
    /// payment refunds, deposit refunds, withdrawals and transfers to normal
    /// accounts lock their rows, so this sees such a request in flight, not a
    /// deposit, a transfer into a PB account or a reversal one. Returns the
    /// rows whatever their status.
```

If PR 5 worded them otherwise (Task 0 Step 2), add "transfers to normal accounts" to its list as it stands.

- [ ] **Step 7: Run the checks**

Run (stack down): `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean; all pass, the 2 new tests included. The lint passes without the allows: the API calls every item of both modules and reads every field of `PbTransferResult`.

- [ ] **Step 8: Run the scenarios**

Run the e2e sequence with `--name "to a normal account|[Rr]evers"`.
Expected: every new scenario passes (17 scenarios, and three outlines that expand to 8 examples), and so does every reversal scenario.

- [ ] **Step 9: Update the README and WHAT.md (D6)**

In `README.md`:

1. Replace `- **Self-contribution** — funds deposited from the account holder's own bank account. Can be used for payments and withdrawals.` with:

```markdown
- **Self-contribution** — funds deposited from the account holder's own bank account. Can be used for payments, withdrawals and transfers to normal accounts.
```

2. Replace `- **Others-contribution** — funds deposited from third parties (employer, family, etc.). Can only be used for purpose-restricted payments, never withdrawn.` with:

```markdown
- **Others-contribution** — funds deposited from third parties (employer, family, etc.). Used first for purpose-restricted payments. It is never withdrawn from the PB account directly, but it can be transferred to a normal account and withdrawn from there.
```

3. After the row `| POST | /normal-accounts/{id}/withdrawals/{id}/void | Void a pending normal-account withdrawal (the payout failed) |` (PR 5) add:

```markdown
| `POST` | `/pb-accounts/{id}/transfers` | Transfer from the self or others pool to any normal account, at once or with `pending` behind a hold; optional free-text `category` |
| `POST` | `/pb-accounts/{id}/transfers/{id}/post` | Post a pending transfer to a normal account |
| `POST` | `/pb-accounts/{id}/transfers/{id}/void` | Void a pending transfer to a normal account |
```

4. Replace `Repeating a refund, reversal, withdrawal or normal-account create with the same key` (Task 1) with `Repeating a refund, reversal, withdrawal, transfer to a normal account or normal-account create with the same key`.
5. In the account status table header, replace `Money out (withdrawals, reversals, deposit refunds)` (PR 4) with `Money out (withdrawals, reversals, deposit refunds, transfers to normal accounts)`.

In `WHAT.md`:

1. Replace `7.  When withdrawals are made - only the funds in the self-contribution pool are utilized` with:

```markdown
7.  When withdrawals are made - only the funds in the self-contribution pool are utilized. Funds of either pool can move to a normal account and be withdrawn from there (see "Moving money to a normal account")
```

2. Append:

```markdown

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
  caller posts or voids it, and the timeout poller voids it if neither
  happens in time.
- The PB account must allow money out (active or settling); the normal
  account must allow money in (active). A hold can still be posted or
  voided while either account is frozen, not once one is closed.
- A transfer larger than what the pool can give now (its balance minus
  open holds) is refused with `InsufficientFunds` and the available amount.
- A transfer to a normal account is never reversed; a pending one can be
  voided.
- Others-pool money can leave PBA this way: moved to a normal account, then
  withdrawn from it. Payments still spend the others pool first.
- The same idempotency key with the same destination, pool, amount and
  category returns the first transfer; anything else with that key is
  refused.
```

- [ ] **Step 10: Commit the feature**

```bash
git add model/pb_transfer.smithy model/main.smithy \
        crates/pba_service/src/api/dto.rs \
        crates/pba_service/src/api/handlers/transfer.rs \
        crates/pba_service/src/api/routes.rs \
        crates/pba_service/src/main.rs \
        crates/pba_service/src/service/pb_transfer.rs \
        crates/pba_service/src/service/pb_transfer_service.rs \
        crates/pba_service/src/domain/pool.rs \
        crates/pba_service/src/service/pending_timeout.rs \
        crates/pba_service/src/repository/transaction_repo.rs \
        README.md WHAT.md
git commit -m "feat(api): PB to normal transfer endpoints"
```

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
        crates/pba_service/tests/steps/mod.rs \
        crates/pba_service/tests/steps/pb_transfer_steps.rs \
        crates/pba_service/tests/steps/hold_steps.rs \
        crates/pba_service/tests/features/pb_to_normal_transfer.feature
git commit -m "test(e2e): transfers from a PB account to a normal account"
```

---

### Task 6: Admin — transfer to a normal account

A form on the PB account page; the transfer page shows the direction, the pool and the category, and posts or voids through the service of the transfer's kind; normal-account pages show the label.

**Files:**
- Create: `crates/pba_service/src/admin/pb_transfer_handlers.rs`
- Create: `crates/pba_service/templates/admin/pb_transfer.html`
- Modify: `crates/pba_service/src/admin.rs` (module list; after the `/admin/accounts/{account_id}/withdrawal` route)
- Modify: `crates/pba_service/templates/admin/account_detail.html` (page actions, after the Withdraw link, line 18)
- Modify: `crates/pba_service/src/domain/transfer.rs` (`TransferKind::label`; test)
- Modify: `crates/pba_service/src/admin/transfer_handlers.rs` (imports; `TransferDetailTemplate`; `transfer_detail`; `post_transfer`, `void_transfer`; a new `mod tests`)
- Modify: `crates/pba_service/templates/admin/transfer_detail.html`
- Modify: `crates/pba_service/src/admin/normal_handlers.rs` (`NormalAccountRow`, the list, `CreateNormalAccountForm`, `create_normal_account`, `NormalAccountDetailTemplate`, `render_normal_account_detail`)
- Modify: `crates/pba_service/templates/admin/normal_accounts.html` (form, lines 32-41; table, lines 53-72), `normal_account_detail.html` (after the Holder ID row, line 48)
- Modify: `crates/pba_service/src/admin/handlers.rs` (`mod tests`: PR 4's `HoldKind` test)
- Create: `crates/pba_service/tests/ui_steps/pb_transfer_steps.rs`
- Modify: `crates/pba_service/tests/ui_steps/mod.rs`, `tests/ui_steps/normal_account_steps.rs` (append)
- Create: `crates/pba_service/tests/ui_features/pb_transfer_admin.feature`
- Modify: `README.md`

- [ ] **Step 1: Write the UI steps and the failing scenarios**

In `crates/pba_service/tests/ui_steps/mod.rs`, after `pub mod payment_steps;` add `pub mod pb_transfer_steps;`.

Create `crates/pba_service/tests/ui_steps/pb_transfer_steps.rs`:

```rust
//! Admin UI steps for transfers from a PB account to a normal account.

use cucumber::{then, when};
use std::time::Duration;
use tokio::time::sleep;

use crate::UiWorld;

async fn current_page(world: &mut UiWorld) -> String {
    let page = world.ensure_page().await;
    page.content().await.expect("Failed to read the page")
}

/// The start of a page, for assertion messages.
fn snippet(content: &str) -> String {
    content.chars().take(2000).collect()
}

/// The text inside the element with `id="<id>"`.
fn text_of(content: &str, id: &str) -> Option<String> {
    let marker = format!("id=\"{id}\"");
    let after = &content[content.find(&marker)? + marker.len()..];
    let inner = &after[after.find('>')? + 1..];
    Some(inner[..inner.find('<')?].trim().to_string())
}

/// Runs `js` on the open page.
async fn run(world: &mut UiWorld, js: String, what: &str) {
    let page = world.ensure_page().await;
    page.evaluate(js)
        .await
        .unwrap_or_else(|e| panic!("Failed to {what}: {e:?}"));
}

/// Sets the open form's input `name` to `value`.
async fn fill(world: &mut UiWorld, name: &str, value: &str) {
    let js = format!(
        r#"(() => {{
            const input = document.querySelector("input[name='{name}']");
            if (!input) throw new Error('No {name} input on the form');
            input.value = {value:?};
        }})()"#
    );
    run(world, js, &format!("fill {name}")).await;
}

#[when("I open the transfer to a normal account form for the PB account")]
async fn open_form(world: &mut UiWorld) {
    let account_id = world.account_id.clone().expect("No PB account");
    let url = world.url(&format!("/admin/accounts/{account_id}/transfer"));
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the transfer form");
    sleep(Duration::from_millis(400)).await;
}

#[when(regex = r"^I fill the transfer to a normal account form with (\d+) paisa from the (self|others) pool$")]
async fn fill_form(world: &mut UiWorld, amount: u64, pool: String) {
    let destination = world
        .last_normal_account_id
        .clone()
        .expect("No normal account");
    fill(world, "destination_normal_account_id", &destination).await;
    fill(world, "amount", &amount.to_string()).await;
    let js = format!(
        r#"(() => {{
            const radio = document.querySelector("input[name='pool'][value='{pool}']");
            if (!radio) throw new Error('No {pool} pool on the form');
            radio.click();
        }})()"#
    );
    run(world, js, "pick the pool").await;
}

#[when(regex = r#"^I fill the transfer category with "([^"]*)"$"#)]
async fn fill_category(world: &mut UiWorld, category: String) {
    fill(world, "category", &category).await;
}

/// Submits the open form. A transfer lands on its page
/// (`I land on the transfer detail page`); a refused one stays on the form
/// with the error.
#[when("I submit the transfer to a normal account form")]
async fn submit_form(world: &mut UiWorld) {
    let page = world.ensure_page().await;
    page.find_element("button[type='submit']")
        .await
        .expect("No submit button on the transfer form")
        .click()
        .await
        .expect("Failed to submit the transfer form");
    sleep(Duration::from_millis(1000)).await;
}

#[then(regex = r#"^the transfer to a normal account form shows an error containing "([^"]*)"$"#)]
async fn form_shows_error(world: &mut UiWorld, needle: String) {
    let content = current_page(world).await;
    assert!(
        content.contains("id=\"form-error\"") && content.contains(&needle),
        "Expected a form error containing {needle:?}. Page snippet: {}",
        snippet(&content)
    );
}

#[then(regex = r#"^the transfer detail page shows category "([^"]*)"$"#)]
async fn transfer_page_shows_category(world: &mut UiWorld, expected: String) {
    let content = current_page(world).await;
    assert_eq!(
        text_of(&content, "transfer-category").as_deref(),
        Some(expected.as_str()),
        "Page snippet: {}",
        snippet(&content)
    );
}
```

Append to `crates/pba_service/tests/ui_steps/normal_account_steps.rs`:

```rust

// ---------------------------------------------------------------------------
// Label
// ---------------------------------------------------------------------------

/// Fills the create form on the normal accounts page with a holder and a
/// label, submits it, and records the new account.
#[when(regex = r#"^I submit the normal account form with holder "([^"]*)" and label "([^"]*)"$"#)]
async fn when_submit_normal_account_form_with_label(world: &mut UiWorld, holder_id: String, label: String) {
    let js = format!(
        r#"(() => {{
            document.getElementById('new-account-panel').open = true;
            document.querySelector("input[name='holder_id']").value = {holder_id:?};
            document.querySelector("input[name='label']").value = {label:?};
            document.querySelector("#new-account-panel button[type='submit']").click();
        }})()"#
    );
    let page = world.ensure_page().await;
    page.evaluate(js)
        .await
        .expect("Failed to submit the normal account form");
    for _ in 0..10 {
        sleep(Duration::from_millis(500)).await;
        let page = world.ensure_page().await;
        let current_url = page.url().await.expect("Failed to get URL").unwrap_or_default();
        if let Some(id) = extract_normal_account_id_from_url(&current_url) {
            world.account_id = Some(id.clone());
            world.last_normal_account_id = Some(id);
            return;
        }
    }
    panic!("Normal account creation did not redirect to its page");
}

#[then(regex = r#"^the normal account page shows label "([^"]*)"$"#)]
async fn then_normal_account_page_shows_label(world: &mut UiWorld, expected: String) {
    let page = world.ensure_page().await;
    let content = page.content().await.expect("Failed to read the page");
    let marker = "id=\"normal-account-label\"";
    let at = content
        .find(marker)
        .unwrap_or_else(|| panic!("No label on the page: {}", &content[..content.len().min(2000)]));
    let after: String = content[at + marker.len()..].chars().take(200).collect();
    assert!(after.contains(&expected), "expected label {expected:?}, after the marker: {after}");
}
```

(`extract_normal_account_id_from_url`, `sleep` and `Duration` are already in that file.)

Create `crates/pba_service/tests/ui_features/pb_transfer_admin.feature`:

```gherkin
Feature: Transfers to a normal account in the admin UI
  A PB account's page sends money from either pool to a normal account. The
  transfer's page shows which way the money went, posts or voids a pending
  one, and never offers Reverse.

  Scenario: A pending transfer from the others pool to a normal account is posted from its page
    Given a normal account exists for holder "pbt-ui-ann-01"
    And a "health" account exists for holder "pbt-ui-ann-01" with origin IFSC "HDFC0082001" and account number "9082001001"
    And the account has 1000 in self-pool and 5000 in others-pool
    When I open the transfer to a normal account form for the PB account
    And I fill the transfer to a normal account form with 2000 paisa from the others pool
    And I fill the transfer category with "reimbursement"
    And I select "Hold as pending" mode
    And I submit the transfer to a normal account form
    Then I land on the transfer detail page
    And the transfer detail page shows status "pending"
    And I should see "PB → normal transfer" on the page
    And the transfer detail page shows category "reimbursement"
    And the Reverse button is not visible on the transfer detail page
    When I click the post button on the transfer detail page
    Then the transfer detail page shows status "posted"
    And the PB account page shows available others as "30.00"
    And the normal account page shows available balance as "20.00"

  Scenario: A transfer to a normal account larger than the pool shows the error on the form
    Given a normal account exists for holder "pbt-ui-ben-01"
    And a "health" account exists for holder "pbt-ui-ben-01" with origin IFSC "HDFC0082002" and account number "9082002001"
    And the account has 1000 in self-pool and 0 in others-pool
    When I open the transfer to a normal account form for the PB account
    And I fill the transfer to a normal account form with 2000 paisa from the self pool
    And I submit the transfer to a normal account form
    Then the transfer to a normal account form shows an error containing "Insufficient funds"
    And the PB account page shows available self as "10.00"

  Scenario: A normal account created with a label shows it on its page and in the list
    When I navigate to the new normal account form
    And I submit the normal account form with holder "pbt-ui-cal-01" and label "household"
    Then the normal account page shows label "household"
    When I navigate to the new normal account form
    Then I should see "household" on the page
```

Reused UI steps: `a normal account exists for holder "…"`, `I navigate to the new normal account form` (`ui_steps/normal_account_steps.rs`); `a "…" account exists for holder "…" with origin IFSC "…" and account number "…"`, `I should see "…" on the page` (`ui_steps/account_steps.rs`); `the account has … in self-pool and … in others-pool` (`ui_steps/deposit_steps.rs`); `I select "Hold as pending" mode` (`ui_steps/payment_steps.rs`); `I land on the transfer detail page`, `the transfer detail page shows status "…"`, `the Reverse button is not visible on the transfer detail page`, `I click the post button on the transfer detail page` (`ui_steps/transfer_steps.rs`); `the (PB|normal) account page shows available … as "…"` (`ui_steps/status_steps.rs`).

Run the e2e sequence with the UI command and `--name "to a normal account|label"`.
Expected: all three FAIL: the PB account has no transfer form (the page is a 404, so `No destination_normal_account_id input on the form`), and the create form has no `label` input.

- [ ] **Step 2: Write the failing unit tests**

In `crates/pba_service/src/domain/transfer.rs`, `mod tests`, append:

```rust

    #[test]
    fn each_kind_names_the_way_the_money_went() {
        assert_eq!(TransferKind::NormalToPb.label(), "Normal → PB transfer");
        assert_eq!(TransferKind::Reversal.label(), "Reversal: PB → normal");
        assert_eq!(TransferKind::PbToNormal.label(), "PB → normal transfer");
    }
```

At the end of `crates/pba_service/src/admin/transfer_handlers.rs` add:

```rust

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pb_account_sends_in_reversals_and_transfers_to_a_normal_account() {
        assert_eq!(roles(Some(TransferKind::NormalToPb)), ("Source", "Destination"));
        assert_eq!(roles(Some(TransferKind::Reversal)), ("Destination", "Source"));
        assert_eq!(roles(Some(TransferKind::PbToNormal)), ("Destination", "Source"));
        assert_eq!(roles(None), ("Source", "Destination"));
    }
}
```

Create `crates/pba_service/src/admin/pb_transfer_handlers.rs` with the module doc and the tests only:

```rust
//! The admin form that transfers money from a PB account's pool to a
//! normal account. The transfer's own page (`/admin/transfers/{id}`) posts
//! and voids it.

#[cfg(test)]
mod tests {
    use super::*;

    /// The form as the browser sends it with the required fields filled.
    fn form() -> PbTransferForm {
        PbTransferForm {
            destination_normal_account_id: " 00000000-0000-0000-0000-000000000005 ".into(),
            pool: "self".into(),
            amount: 2500,
            category: Some(String::new()),
            mode: Some("settle".into()),
            timeout_seconds: Some(String::new()),
            gateway_ref: Some(String::new()),
            description: Some(String::new()),
        }
    }

    #[test]
    fn a_form_with_the_required_fields_transfers_at_once() {
        let f = form();
        let t = f.to_new_transfer().unwrap();
        assert_eq!(t.destination_normal_account_id, Uuid::from_u128(5));
        assert_eq!(t.pool, PoolType::SelfContribution);
        assert_eq!((t.amount, t.pending, t.timeout_seconds), (2500, false, None));
        assert_eq!((t.category, t.description, t.gateway_ref), (None, None, None));
        assert_eq!(t.idempotency_key, None);
    }

    #[test]
    fn hold_as_pending_with_a_timeout_and_a_category() {
        let f = PbTransferForm {
            pool: "others".into(),
            mode: Some("pending".into()),
            timeout_seconds: Some(" 120 ".into()),
            category: Some("reimbursement".into()),
            ..form()
        };
        let t = f.to_new_transfer().unwrap();
        assert_eq!(t.pool, PoolType::OthersContribution);
        assert!(t.pending);
        assert_eq!(t.timeout_seconds, Some(120));
        assert_eq!(t.category, Some("reimbursement"));
    }

    #[test]
    fn a_destination_that_is_not_an_id_is_refused_and_named() {
        let f = PbTransferForm {
            destination_normal_account_id: "holder-1".into(),
            ..form()
        };
        assert!(matches!(
            f.to_new_transfer(),
            Err(AppError::Validation(message)) if message.contains("destination_normal_account_id")
        ));
    }

    #[test]
    fn an_unknown_pool_or_a_timeout_that_is_not_a_number_is_refused() {
        let pool = PbTransferForm {
            pool: "both".into(),
            ..form()
        };
        assert!(matches!(
            pool.to_new_transfer(),
            Err(AppError::Validation(message)) if message.contains("pool")
        ));
        let timeout = PbTransferForm {
            mode: Some("pending".into()),
            timeout_seconds: Some("soon".into()),
            ..form()
        };
        assert!(matches!(
            timeout.to_new_transfer(),
            Err(AppError::Validation(message)) if message.contains("timeout_seconds")
        ));
    }
}
```

In `crates/pba_service/src/admin.rs`, after `mod normal_handlers;` add `mod pb_transfer_handlers;`.

In `crates/pba_service/src/admin/handlers.rs`, `mod tests`, in PR 4's test `transfer_legs_and_payment_refunds_are_not_posted_from_this_page` (named so by PR 5), add to its list of rows, after the reversal's normal-side row:

```rust
            // the PB-side and the normal-side legs of a transfer to a normal account
            row(AccountKind::Pb, TransactionType::Transfer, TransactionDirection::Outbound, correlation, None),
            row(AccountKind::Normal, TransactionType::Transfer, TransactionDirection::Inbound, correlation, None),
```

This test passes already: `HoldKind::of` gives `None` for them. It keeps the transaction page from offering Post and Void for these rows later.

Run: `pbx 'cargo test -p pba-service --bin pba-service transfer'`
Expected: compile errors: no `TransferKind::label`, no `roles`, no `PbTransferForm`, `PoolType`, `Uuid`, `AppError` in `pb_transfer_handlers`.

- [ ] **Step 3: The form**

In `crates/pba_service/src/admin/pb_transfer_handlers.rs`, between the module doc and `#[cfg(test)]`, add:

```rust

use askama::Template;
use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use uuid::Uuid;

use super::handlers::{prefixed, render};
use crate::domain::pool::PoolType;
use crate::error::AppError;
use crate::service::pb_transfer::NewPbTransfer;
use crate::AppState;

/// How many of the PB account holder's normal accounts the form suggests.
const SUGGESTED_ACCOUNTS: i64 = 50;

/// A normal account the form suggests as the destination.
struct NormalAccountOption {
    id: String,
    label: String,
}

#[derive(Template)]
#[template(path = "admin/pb_transfer.html")]
struct PbTransferTemplate {
    prefix: String,
    account_id: String,
    holder_id: String,
    available_self: String,
    available_others: String,
    suggestions: Vec<NormalAccountOption>,
    error: Option<String>,
}

/// The fields the form posts.
#[derive(Debug, Deserialize)]
pub struct PbTransferForm {
    destination_normal_account_id: String,
    pool: String,
    amount: u64,
    // Strings, so an empty field reads as "not given" instead of failing to
    // parse; parsed in `to_new_transfer`.
    #[serde(default)]
    category: Option<String>,
    /// `pending` places a hold; anything else transfers at once.
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    timeout_seconds: Option<String>,
    #[serde(default)]
    gateway_ref: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

impl PbTransferForm {
    /// The transfer the form asks for. A bad destination id, pool or timeout
    /// is a `ValidationError` naming the field, shown on the form; the
    /// service checks the rest.
    fn to_new_transfer(&self) -> Result<NewPbTransfer<'_>, AppError> {
        let destination_normal_account_id = self
            .destination_normal_account_id
            .trim()
            .parse::<Uuid>()
            .map_err(|_| {
                AppError::Validation(
                    "destination_normal_account_id must be a normal account id".to_string(),
                )
            })?;
        let pool = PoolType::parse(&self.pool)
            .ok_or_else(|| AppError::Validation("pool must be self or others".to_string()))?;
        let timeout_seconds = filled(&self.timeout_seconds)
            .map(|seconds| {
                seconds.parse::<u32>().map_err(|_| {
                    AppError::Validation(format!(
                        "timeout_seconds must be a whole number of seconds, got {seconds:?}"
                    ))
                })
            })
            .transpose()?;
        Ok(NewPbTransfer {
            destination_normal_account_id,
            pool,
            amount: self.amount,
            category: filled(&self.category),
            pending: self.mode.as_deref() == Some("pending"),
            timeout_seconds,
            description: filled(&self.description),
            gateway_ref: filled(&self.gateway_ref),
            idempotency_key: None,
        })
    }
}

/// A form field the operator filled in, trimmed; `None` when left empty.
fn filled(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

async fn build_form(
    state: &AppState,
    account_id: Uuid,
    error: Option<String>,
) -> Result<PbTransferTemplate, Response> {
    let account = state
        .pb_account_repo
        .get_account(account_id)
        .await
        .map_err(|_| (StatusCode::NOT_FOUND, "Account not found").into_response())?;
    let balance = state
        .ledger_repo
        .get_balance(account.tb_self_account_id, account.tb_others_account_id)
        .await
        .map_err(|e| {
            tracing::error!(account_id = %account_id, error = %e, "Failed to read the pools for the transfer form");
            (StatusCode::INTERNAL_SERVER_ERROR, "Ledger error").into_response()
        })?;
    let suggestions = match state
        .normal_account_repo
        .list_accounts_page(Some(&account.holder_id), 0, SUGGESTED_ACCOUNTS)
        .await
    {
        Ok(accounts) => accounts
            .into_iter()
            .map(|a| NormalAccountOption {
                id: a.id.to_string(),
                label: a.label.unwrap_or_default(),
            })
            .collect(),
        Err(e) => {
            tracing::warn!(account_id = %account_id, error = %e, "Failed to list the holder's normal accounts");
            Vec::new()
        }
    };
    let fmt = |amount: u64| format!("{}.{:02}", amount / 100, amount % 100);
    Ok(PbTransferTemplate {
        prefix: state.path_prefix.clone(),
        account_id: account_id.to_string(),
        holder_id: account.holder_id,
        available_self: fmt(balance.available_self()),
        available_others: fmt(balance.available_others()),
        suggestions,
        error,
    })
}

pub async fn pb_transfer_form(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
) -> Response {
    match build_form(&state, account_id, None).await {
        Ok(tmpl) => render(tmpl),
        Err(resp) => resp,
    }
}

/// Makes the transfer and opens its page, where a hold is posted or
/// voided; a refused one shows the form again with the reason.
pub async fn process_pb_transfer(
    State(state): State<AppState>,
    Path(account_id): Path<Uuid>,
    Form(form): Form<PbTransferForm>,
) -> Response {
    let result = match form.to_new_transfer() {
        Ok(request) => {
            state
                .pb_transfer_service
                .transfer_to_normal(account_id, request)
                .await
        }
        Err(e) => Err(e),
    };
    match result {
        Ok(transfer) => Redirect::to(&prefixed(
            &state,
            &format!("/admin/transfers/{}", transfer.transfer_id),
        ))
        .into_response(),
        Err(e) => {
            tracing::warn!(account_id = %account_id, error = %e, "Transfer to a normal account refused");
            match build_form(&state, account_id, Some(e.to_string())).await {
                Ok(tmpl) => render(tmpl),
                Err(resp) => resp,
            }
        }
    }
}
```

Create `crates/pba_service/templates/admin/pb_transfer.html`:

```html
{% extends "base.html" %}

{% block title %}Transfer to a normal account — PBA Admin{% endblock %}
{% block breadcrumb %}<a href="{{ prefix }}/admin">PBA Admin</a> <span class="sep">/</span> <a href="{{ prefix }}/admin/accounts">Accounts</a> <span class="sep">/</span> <a href="{{ prefix }}/admin/accounts/{{ account_id }}" class="mono">{{ account_id|truncate(12) }}</a> <span class="sep">/</span> <span class="current">Transfer to a normal account</span>{% endblock %}

{% block content %}
<div class="page-header">
    <div>
        <h1 class="page-title">Transfer to a normal account</h1>
        <p class="page-subtitle">Move money from one pool of account <span class="mono">{{ account_id|truncate(12) }}…</span> (holder <strong>{{ holder_id }}</strong>) to any normal account.</p>
    </div>
    <div class="page-actions">
        <a href="{{ prefix }}/admin/accounts/{{ account_id }}" role="button" class="outline">← Back to account</a>
    </div>
</div>

{% if let Some(err) = error %}
<div class="error-box" id="form-error"><strong>Error:</strong> {{ err }}</div>
{% endif %}

<article>
    <header>Transfer details</header>
    <form method="post" action="{{ prefix }}/admin/accounts/{{ account_id }}/transfer">
        <label>Destination normal account
            <input type="text" name="destination_normal_account_id" list="holder-normal-accounts" required placeholder="Normal account id">
            <datalist id="holder-normal-accounts">
                {% for a in &suggestions %}
                <option value="{{ a.id }}">{{ a.label }}</option>
                {% endfor %}
            </datalist>
            <small>Suggested: this holder's normal accounts. Any normal account can receive.</small>
        </label>
        <fieldset>
            <legend>Pool</legend>
            <label><input type="radio" name="pool" value="self" checked> Self pool (₹{{ available_self }} available)</label>
            <label><input type="radio" name="pool" value="others"> Others pool (₹{{ available_others }} available)</label>
        </fieldset>
        <label>Amount (paisa)
            <input type="number" name="amount" min="1" required placeholder="e.g. 2500 = ₹25.00">
        </label>
        <label>Category (optional, stored for reporting)
            <input type="text" name="category" maxlength="256" placeholder="free text">
        </label>
        <fieldset>
            <legend>Mode</legend>
            <label><input type="radio" name="mode" value="settle" checked> Transfer now</label>
            <label><input type="radio" name="mode" value="pending"> Hold as pending: post or void it from its page</label>
        </fieldset>
        <label>Timeout (seconds, optional, for a hold)
            <input type="number" name="timeout_seconds" min="1" placeholder="default">
        </label>
        <label>Gateway Reference (optional)
            <input type="text" name="gateway_ref" placeholder="e.g. gw-tr-12345">
        </label>
        <label>Description (optional)
            <textarea name="description" maxlength="256"></textarea>
        </label>
        <div class="flex-gap">
            <button type="submit">Transfer</button>
            <a href="{{ prefix }}/admin/accounts/{{ account_id }}" class="btn outline">Cancel</a>
        </div>
    </form>
</article>
{% endblock %}
```

In `crates/pba_service/src/admin.rs`, after the `/admin/accounts/{account_id}/withdrawal` route add:

```rust
        .route(
            "/admin/accounts/{account_id}/transfer",
            get(pb_transfer_handlers::pb_transfer_form)
                .post(pb_transfer_handlers::process_pb_transfer),
        )
```

In `crates/pba_service/templates/admin/account_detail.html`, after the Withdraw link (inside `{% if status == "active" || status == "settling" %}`) add:

```html
        <a href="{{ prefix }}/admin/accounts/{{ id }}/transfer" role="button" class="outline">Transfer to a normal account</a>
```

- [ ] **Step 4: The transfer page**

In `crates/pba_service/src/domain/transfer.rs`, in `impl TransferKind`, after `uses_normal_account_routes` add:

```rust

    /// How the admin pages name the way the money went.
    pub fn label(self) -> &'static str {
        match self {
            Self::NormalToPb => "Normal → PB transfer",
            Self::Reversal => "Reversal: PB → normal",
            Self::PbToNormal => "PB → normal transfer",
        }
    }
```

In `crates/pba_service/src/admin/transfer_handlers.rs`:

1. Replace `use crate::domain::transaction::{TransactionDirection, TransactionStatus};` with:

```rust
use crate::domain::transaction::{TransactionDirection, TransactionRecord, TransactionStatus};
use crate::domain::transfer::TransferKind;
use crate::error::AppError;
use crate::service::hold::HoldAction;
```

2. After `fn status_css_class(…) { … }` add:

```rust

/// Which side each account is on, as (the normal account, the PB account).
/// A normal → PB transfer sends from the normal account; a reversal and a
/// transfer to a normal account send from the PB account.
fn roles(kind: Option<TransferKind>) -> (&'static str, &'static str) {
    match kind {
        Some(TransferKind::Reversal | TransferKind::PbToNormal) => ("Destination", "Source"),
        Some(TransferKind::NormalToPb) | None => ("Source", "Destination"),
    }
}
```

3. In `TransferDetailTemplate`, after `dest_purpose: String,` add:

```rust
    /// Which way the money went (`TransferKind::label`).
    direction_label: String,
    /// "Source" or "Destination", for the normal and the PB account.
    normal_role: String,
    pb_role: String,
    /// The PB leg's pool, and the transfer's category ("—" when none).
    pool: String,
    category: String,
```

4. In `transfer_detail`, replace the comment `// Identify source (normal) and destination (pb) legs` with:

```rust
    // The normal-side leg (source_leg) and the PB-side leg (dest_leg). Which
    // one sends depends on the transfer's kind (`roles`).
```

   and after the statement that starts `let (source_leg, dest_leg) = match (source_leg, dest_leg) {` add:

```rust

    let kind = TransferKind::of(&legs);
    let (normal_role, pb_role) = roles(kind);
    let direction_label = kind.map_or("Transfer", TransferKind::label).to_string();
    let pool = dest_leg.pool.clone().unwrap_or_else(|| "—".to_string());
    let category = dest_leg.category.clone().unwrap_or_else(|| "—".to_string());
```

5. In the `render(TransferDetailTemplate { … })` call, after `dest_purpose,` add:

```rust
        direction_label,
        normal_role: normal_role.to_string(),
        pb_role: pb_role.to_string(),
        pool,
        category,
```

`is_original` is false for a transfer to a normal account (its normal-side row is inbound), so the page loads no reversals and offers no Reverse (O1), with no change.

6. Replace `post_transfer` and `void_transfer` (with the `// Post transfer` and `// Void transfer` banner comments between them) with:

```rust
// ---------------------------------------------------------------------------
// Post and void
// ---------------------------------------------------------------------------

/// Posts or voids the transfer whose row is `row` through the service of
/// its kind: a transfer to a normal account through the PB transfer
/// service, by its PB-side row; a normal → PB transfer or a reversal
/// through the transfer service, by the row on the page, as before.
async fn resolve_from_transfer_page(
    state: &AppState,
    row: &TransactionRecord,
    action: HoldAction,
) -> Result<(), AppError> {
    let legs = match row.correlation_id {
        Some(correlation_id) => {
            state
                .transaction_repo
                .find_by_correlation_id(correlation_id)
                .await?
        }
        None => vec![row.clone()],
    };
    if TransferKind::of(&legs) == Some(TransferKind::PbToNormal) {
        let pb_leg = legs
            .iter()
            .find(|leg| leg.account_kind == AccountKind::Pb)
            .ok_or_else(|| AppError::TransactionNotFound(row.id.to_string()))?;
        let service = &state.pb_transfer_service;
        return match action {
            HoldAction::Post => service.post_transfer(pb_leg.account_id, pb_leg.id).await.map(|_| ()),
            HoldAction::Void => service.void_transfer(pb_leg.account_id, pb_leg.id).await.map(|_| ()),
        };
    }
    let service = &state.transfer_service;
    match action {
        HoldAction::Post => service.post_transfer(row.account_id, row.id).await.map(|_| ()),
        HoldAction::Void => service.void_transfer(row.account_id, row.id).await.map(|_| ()),
    }
}

/// Post and Void on a transfer's page. A failure is logged and the page
/// shown again, as before.
async fn transfer_page_action(state: AppState, transfer_id: Uuid, action: HoldAction) -> Response {
    let row = match state.transaction_repo.get_transaction(transfer_id).await {
        Ok(row) => row,
        Err(e) => {
            tracing::error!("Transfer row not found for {action:?}: {e}");
            return (StatusCode::NOT_FOUND, "Transfer not found").into_response();
        }
    };
    if let Err(e) = resolve_from_transfer_page(&state, &row, action).await {
        tracing::error!(
            transfer_id = %transfer_id,
            action = ?action,
            error = %e,
            "Post or void from the transfer page failed"
        );
    }
    Redirect::to(&prefixed(&state, &format!("/admin/transfers/{transfer_id}"))).into_response()
}

pub async fn post_transfer(
    State(state): State<AppState>,
    Path(transfer_id): Path<Uuid>,
) -> Response {
    transfer_page_action(state, transfer_id, HoldAction::Post).await
}

pub async fn void_transfer(
    State(state): State<AppState>,
    Path(transfer_id): Path<Uuid>,
) -> Response {
    transfer_page_action(state, transfer_id, HoldAction::Void).await
}
```

PR 3's reversal list posts and voids reversals through these same routes by their normal-side row, so it keeps working.

In `crates/pba_service/templates/admin/transfer_detail.html`:

1. Replace `<p class="stat-hint">Normal → PB transfer</p>` with `<p class="stat-hint" id="transfer-direction">{{ direction_label }}</p>`.
2. Replace `<div>Source (Normal)</div>` with `<div>{{ normal_role }} (Normal)</div>`, and `<div>Source Holder</div>` with `<div>{{ normal_role }} Holder</div>`.
3. Replace `<div>Destination (PB)</div>` with `<div>{{ pb_role }} (PB)</div>`, and `<div>Destination Holder</div>` with `<div>{{ pb_role }} Holder</div>`.
4. In the "Transfer details" article, after the `Description` row (`<div>{% if description.is_empty() %}…{% endif %}</div>`) add:

```html
            <div>Pool</div><div style="text-transform: capitalize;">{{ pool }}</div>
            <div>Category</div><div id="transfer-category">{{ category }}</div>
```

- [ ] **Step 5: The label on normal-account pages**

In `crates/pba_service/src/admin/normal_handlers.rs`:

1. In `struct NormalAccountRow`, after `holder_id: String,` add `label: String,`; in `render_normal_accounts_list`, after `holder_id: a.holder_id,` add `label: a.label.unwrap_or_else(|| "—".to_string()),`.
2. In `CreateNormalAccountForm`, after `origin_account_number: Option<String>,` add:

```rust
    #[serde(default)]
    label: Option<String>,
```

3. In `create_normal_account`, replace the `NewNormalAccount { … }` Task 1 wrote with:

```rust
        .create_account(&NewNormalAccount {
            holder_id,
            origin_ifsc,
            origin_account_number,
            label: form.label.as_deref().map(str::trim).filter(|l| !l.is_empty()),
            idempotency_key: None,
        })
```

4. In `NormalAccountDetailTemplate`, after `holder_id: String,` add `label: Option<String>,`; in `render_normal_account_detail`, after `holder_id: account.holder_id,` add `label: account.label,`.

In `crates/pba_service/templates/admin/normal_accounts.html`:

1. After the `</div>` that closes the grid of the two origin inputs (line 41) add:

```html
            <label>
                Label <span class="muted text-small">(optional, free text)</span>
                <input type="text" name="label" maxlength="256" placeholder="e.g. household">
            </label>
```

2. In the table head, after `<th>Holder</th>` add `<th>Label</th>`; in the row, after `<td>{{ account.holder_id }}</td>` add `<td>{{ account.label }}</td>`.

In `crates/pba_service/templates/admin/normal_account_detail.html`, after `<div><strong>Holder ID:</strong></div><div class="mono">{{ holder_id }}</div>` add:

```html
            <div><strong>Label:</strong></div><div id="normal-account-label">{% if let Some(l) = label %}{{ l }}{% else %}<span class="muted">—</span>{% endif %}</div>
```

- [ ] **Step 6: Run the checks**

Run (stack down): `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`
Expected: clean; all pass, the 6 new tests included, and PR 4's `HoldKind` test with its two new rows.

- [ ] **Step 7: Run the scenarios**

Run the e2e sequence with the UI command and `--name "to a normal account|label|[Tt]ransfer|[Rr]evers|[Nn]ormal account"`.
Expected: the three new scenarios pass, and so do the existing transfer, reversal and normal-account UI scenarios: normal → PB transfers and reversals still post and void from their page, the normal-account create form still works with only a holder. Scenarios of `tests/features` this regex matches that use API-only steps are skipped.

- [ ] **Step 8: Update the README**

In `README.md`, replace `A withdrawal can be held as pending, with where the money goes; its transaction page then has Post and Void.` (PR 5) with:

```markdown
A withdrawal can be held as pending, with where the money goes; its transaction page then has Post and Void. A PB account's page also transfers money from either pool to a normal account; a pending transfer is posted or voided from the transfer's page.
```

- [ ] **Step 9: Commit**

```bash
git add crates/pba_service/src/admin/pb_transfer_handlers.rs \
        crates/pba_service/src/admin.rs \
        crates/pba_service/src/admin/transfer_handlers.rs \
        crates/pba_service/src/admin/normal_handlers.rs \
        crates/pba_service/src/admin/handlers.rs \
        crates/pba_service/src/domain/transfer.rs \
        crates/pba_service/templates/admin/pb_transfer.html \
        crates/pba_service/templates/admin/account_detail.html \
        crates/pba_service/templates/admin/transfer_detail.html \
        crates/pba_service/templates/admin/normal_accounts.html \
        crates/pba_service/templates/admin/normal_account_detail.html \
        crates/pba_service/tests/ui_steps/mod.rs \
        crates/pba_service/tests/ui_steps/pb_transfer_steps.rs \
        crates/pba_service/tests/ui_steps/normal_account_steps.rs \
        crates/pba_service/tests/ui_features/pb_transfer_admin.feature \
        README.md
git commit -m "feat(admin): transfer to a normal account"
```

---

### Task 7: Final verification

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
Expected: all clean and green. The full suites matter beyond the new features: Task 3 changed every `transactions` SELECT list and the accounts check of every transfer post and void, Task 4 the normal-account transfer routes, and Task 6 the transfer page every transfer and reversal UI scenario reads.

- [ ] **Step 2: Check the wording of the diff**

Run: `git diff pba-stack/5-withdrawals -- crates model README.md WHAT.md ':!crates/pba_client' ':!crates/pba_service/src/api/openapi.json'`
Read the added comments, messages, test names, feature text and docs. They describe flows in PBA terms (transfers, pools, holds, normal accounts, labels, categories) and name no client or client product. Fix any that don't, in a `docs:` or `test:` commit.

- [ ] **Step 3: Push and open the PR (only when asked)**

Push with `git push -u origin pba-stack/6-pb-to-normal` and open the PR against `pba-stack/5-withdrawals`. The description covers:
- the table under "What changes for API callers";
- **for the release notes:** `GET /normal-accounts` now answers `{accounts, total, offset, limit}` instead of a bare array; normal-account create takes `idempotency_key` and `label`; the new transfer endpoints and code 420; the normal-account transfer post/void routes refuse rows that aren't the normal account's own transfer legs; others-pool money can now leave PBA through a normal account (D6); three nullable columns in two migrations; tag a `pba_client` release (stack plan §1: after PR 6, all payouts ready);
- the decisions above;
- the commit list as review order, with the three `chore(sdk)` commits marked "generated, skip";
- review focus (stack plan): a PG row whose TigerBeetle account was never made is completed by a retry with the same key; without a key the client gets the error and the row is left unused; no PB → normal leg can be posted, voided or reversed through the normal-account routes; post and void lock both legs, check the row before the accounts, and write what TigerBeetle reports;
- the test plan: `just fmt-check`, `just lint`, unit tests, `just api-e2e`, `just ui-e2e`, `just smithy-validate`.

---

## Not in this PR

- **Making `holder_id` unique** (stack plan): a holder may own several normal accounts; the list by holder returns them all.
- **Reversing a PB → normal transfer** (spec O1). A pending one can be voided; a posted one stays.
- **`category` in the transaction lists** (decision 8), and a filter by category.
- **Checks between the PB holder and the normal account's holder.** PBA moves the money the caller asks for (design principle 1).
- **Idempotency keys on the admin forms.** The admin create and transfer forms send none, as the other admin forms.
- **Paging the admin normal-account list** (decision 9).
- **Idempotency checks on deposits, payments and normal → PB transfers** (D7).
- **Partial post or partial void** of a hold (design non-goal).

## Found during research, not fixed here

- **`POST /normal-accounts` doesn't check the length of `holder_id`** (`VARCHAR(255)`, migration `20260508000002`): a longer one is a 500 `DatabaseError`. The admin form checks it (`admin/normal_handlers.rs`).
- **A create without a key whose TigerBeetle call fails leaves a PG row with no TigerBeetle account** (accepted by the stack plan's review focus). The account shows in lists; a deposit to it fails in TigerBeetle with a 500.
- **The Smithy `TransactionType` enum has no `transfer`** (`model/common.smithy:12-17`), though the lists return transfer rows; the SDK reads them as an unknown variant whose `as_str()` is `"transfer"`.
- **The transfer page's breadcrumb and "Back to account" always lead to the normal account** (`templates/admin/transfer_detail.html`), even when the money left a PB account.
- **The admin TigerBeetle explorer labels only codes 100, 101, 200 and 300** (`domain/tb_explorer.rs`), as PRs 4 and 5 noted; 420 shows as "Unknown".
- **Post and void of normal → PB transfers and reversals take no row lock** (`resolve_transfer`), as PR 3 noted. Transfers to normal accounts lock both legs.
- **The admin transfer page's Post and Void hide failures** (they log and show the page again), as PR 3 noted; this PR keeps that.
- **`ledger_repo::create_normal_account` carried a stale `allow(dead_code)`**; Task 1 drops it with the rewrite. `CODE_NORMAL_POOL` keeps one though it is used.

## Self-review against the stack plan

| Stack plan PR 6 item | Task |
|---|---|
| Migration `…03`: `idempotency_key VARCHAR(255)`, `label TEXT`, unique partial index | 1 |
| `find_by_idempotency_key` | 1 |
| `list_accounts(holder_id, offset, limit)`, `count_accounts(holder_id)` | 2 (`list_accounts_page`, decision 9) |
| `create_account(holder_id, origin…, label, idempotency_key)`: key found → compare holder, origin and label; equal → TigerBeetle account made sure, row returned; different → `IdempotencyKeyConflict` | 1 (`NewNormalAccount::first_difference`, `replay`) |
| New account: PG row first, then TigerBeetle (D10) | 1 |
| Concurrent create with one key: the unique violation → re-read, replay | 1 (`ON CONFLICT DO NOTHING` → `replay_winner`) |
| `create_normal_account` treats `Exists` as success | 1 (`already_exists`; a closed account skipped, decision 10) |
| API and Smithy: create input `idempotency_key`, `label`; output `label`; list input `holder_id`, `offset`, `limit`; output `total` | 1, 2 (the server's answer now matches the model's object, decision 1) |
| Migration `…04`: `category TEXT NULL`; record, row and selects; `set_category_in_tx` (D12) | 3 |
| `PB_TO_NORMAL_TRANSFER_CODE = 420` | 3 |
| New `service/pb_transfer_service.rs`: replay (`extra` = destination, pool, category); PB `allows_money_out`; destination exists and `allows_money_in`; pool `self`/`others`; `amount > 0`; pre-check the pool's available; TigerBeetle debit pool, credit normal, 420; rows as specified, shared `correlation_id`, `category` on both, `funding_type` NULL | 3 (with `service/pb_transfer.rs` for the pure parts); pool and amount also checked in the API (Task 5) |
| `post_pb_transfer`, `void_pb_transfer` through `resolve_hold`, `posted_status = Posted` | 3 (`post_transfer`, `void_transfer`, under a lock on both legs) |
| Guard: `post_transfer`, `void_transfer`, `reverse_transfer` refuse PB → normal legs | 4 (post, void; decision 2), 5 (reverse tested) |
| Lists: render direction from the legs (`legs_to_result`) | 6 (the transfer page); the history fragments already render each row's direction, and `legs_to_result` never sees a PB → normal leg after Task 4 |
| API: `POST /pb-accounts/{account_id}/transfers` → 201; post/void → 200; the request and response DTOs | 5 |
| Smithy: `TransferFromPBAccount`, `PostPBAccountTransfer`, `VoidPBAccountTransfer` | 5 (new `model/pb_transfer.smithy`) |
| Docs: README rows; README and `WHAT.md` on others-pool money (D6) | 1, 2, 5 |
| Admin: "Transfer to normal account" form (`pb_transfer.html`): destination, pool, amount, category, "Hold as pending" | 6 |
| Transfer page: direction from the legs; no Reverse on PB → normal (O1); Post/Void for pending ones | 6 (by `TransferKind` on the transfer page, decision 3) |
| Normal-account pages show `label` | 6 (and the create form takes one) |
| `normal_account_lifecycle.feature`: same key twice → same account; same key, different holder → 409; without a key still works; list by holder; pagination | 1, 2 (without a key: the existing scenarios) |
| `pb_to_normal_transfer.feature`: self; others; partial; repeated; pool short with `available`; concurrent, one refused; pending → post, void, expiry; settling source allowed; settling or frozen destination refused; replay; key conflict; the normal-account endpoints refuse its ids | 5 |
| `pb_transfer_admin.feature`: others pool → Post; no Reverse | 6 |
| Review focus: a PG row whose TigerBeetle account failed is completed by a retry with the key | 1 (scenario "… stopped before TigerBeetle …") |
| Review focus: no PB → normal leg posted, voided or reversed through the normal-account routes | 4, 5 |

**The eight money-out rules (§3), for PB → normal transfers:**

| Rule | Where |
|---|---|
| 1. `pending`: `timeout_seconds` (default `PENDING_TIMEOUT_SECONDS`), `correlation_id`, `tb_transfer_id` on the rows, so the poller expires it | Task 3 (`record`); scenarios "… times out is voided" and "The timeout poller records …" |
| 2. Post and void through `resolve_hold` and `plan_hold_update`, rows locked first; same action 200, opposite 409 | Task 3 (`resolve`, `resolve_locked`, under `find_by_correlation_id_for_update`) |
| 3. Replays through `check_replay` | Task 3 (`pb_transfer::replay`) |
| 4. Status: debited account money out, credited account money in | Task 3 (`route`); scenario outline over both sides |
| 5. `InsufficientFunds` with `available` | Task 3 (`check_available`, and `move_money` for a TigerBeetle refusal) |
| 6. One TigerBeetle code for pending and posted | 420 |
| 7. Smithy lists every error; `smithy_error_type()` | Task 5 (`InsufficientFundsError`, `ValidationError` plus the mixins' `AccountNotFoundError`, `AccountNotActiveError`, `IdempotencyKeyConflictError`, and the hold errors); Task 1 adds `IdempotencyKeyConflictError` to `CreateNormalAccount`, Task 2 `ValidationError` to `ListNormalAccounts`. No new `AppError` variant |
| 8. Admin in the same PR, last commit (D9) | Task 6 |

**Where this plan differs from the stack plan, and why:**
- **The post/void guard keeps reversals working** (decision 2): the stack plan's "refuse rows that aren't the normal-side outbound leg" would refuse every reversal post and void. `reverse_transfer` needs no change.
- **PB → normal transfers are posted and voided from the transfer page**, dispatched by `TransferKind`, not through PR 4's transaction-page dispatch (decision 3).
- **A `TransferKind` in `domain/transfer.rs`** tells the three kinds of transfer from their legs; the service, the guard and the admin page share it.
- **The accounts check of a transfer hold moves to `hold.rs`** (`legs_allow_hold_resolution`), shared by both transfer services; `transfer_service.rs` shrinks instead of passing 800 lines.
- **The pure parts of the new flow are in a second new module**, `service/pb_transfer.rs` (request, result, replay), as PR 4 split `deposit_refund.rs` from its service. They are unit-tested without a database.
- **Commit 1 is three commits** (feature, `chore(sdk)`, `test(e2e)`), and so are commits 2 and 5 (decision 12): every commit compiles, and the steps need the regenerated SDK. The stack plan lists `chore(sdk)` only after commits 2 and 5.
- **The paged repository query keeps the admin's unpaged one** (decision 9); its name is `list_accounts_page`.
- **`GET /normal-accounts` changes shape** to the model's object (decision 1); the stack plan said only "the output gains `total`", which the model already had.
- **A replayed create of a closed account skips TigerBeetle** (decision 10).
- **Free text rules**: `label` and `category` at most 256 characters, blank as not given; normal-account keys 1–255 characters (decision 5).
- **`label` is settable from the admin create form**, besides being shown.
- **Extra tests:** the poller records a posted transfer as `posted` (D15); a pending transfer can't be spent by a payment; zero amount, unknown pool and missing account refused; post on frozen accounts allowed, on a closed one refused; a deposit can't be posted as a transfer; a reversal's PB-side row can't be posted through the normal-account route (Task 4); a create that stopped before TigerBeetle is completed (review focus); the admin form's error.
- **`WHAT.md` gets a section** for the flow, besides the D6 wording.

### Departures (implementation, 2026-12-14)

Where the code as it stood after PRs 4 and 5 differed from a step above, the step was adapted to it and kept its intent. The notes under "PR 4 — shipped as #54" and "PR 5 — shipped as #55" applied throughout.

- **Task 0 commits the stack plan's edit too.** `docs: plan for PR 6` carries this plan and the four new compatibility bullets in §2 of the stack plan.
- **New modules keep files small.** `LedgerRepo::create_normal_account`, `already_exists` and its tests are in a new `repository/ledger_repo/normal_accounts.rs`, which keeps `ledger_repo.rs` under 800 lines. The new DTOs are in `api/dto/normal_account.rs` (`CreateNormalAccountRequest`, moved there, `ListNormalAccountsQuery`, `ListNormalAccountsResponse`) and `api/dto/pb_transfer.rs` (`PbTransferRequest`, `PbTransferResponse`). `dto.rs` re-exports them, so the handlers import as planned. `filled` is in `dto.rs`, shared by both. Their tests are in those modules; `dto.rs` has no `mod tests`.
- **`timeout_seconds`, the description and the category follow PRs 4 and 5 (decision 6).** `NewPbTransfer::timeout_seconds` is `Option<i64>`, and `NewPbTransfer::hold_timeout(default)` calls `service::hold_request::hold_timeout`. `validate` uses `check_description` and `MAX_DESCRIPTION_CHARS` for the description and the same limit for the category; no `MAX_TEXT_CHARS`. A zero amount is refused at once and as a hold. `PbTransferRequest::timeout_seconds` is `Option<i64>`, so an out-of-range value reaches the range check (a DTO test covers it). The 256-character tests use two-byte characters, so they count characters, not bytes. `domain/normal_account.rs` keeps its own `MAX_LABEL_CHARS` (256): the domain doesn't depend on the service layer.
- **The transfer create replays a same-key race (PR 5's `record_or_replay`).** When the PB row's insert fails on the key's unique index, the service rolls back, reads the winner's row on the pool and replays it. The plan's version answered 409. After PR 1's same-key change, `record_or_replay` also runs the balance check and looks the key up again after any error (`committed_row_or`), so a same-key request that sees the balance after the first transfer landed replays too instead of getting `InsufficientFunds`. A transfer made at once is recorded through `LedgerRepo::create_posted_transfer`, so both rows record its TigerBeetle id. The plan's version left `tb_transfer_id = 0`. A commit that fails after TigerBeetle moved the money is logged at `error`.
- **Post and void lock first.** `resolve` reads the PB row on the pool only for its correlation id. It then locks both legs (`find_by_correlation_id_for_update`), checks the row (`check_row`), and only for a hold still pending reads both accounts on the transaction's connection, before TigerBeetle. The plan's version read the legs and the accounts before the lock. So `legs_allow_hold_resolution` (in `service/hold.rs`) takes the transaction and uses `get_account_in_tx`. `transfer_service.rs` holds no row lock, so it keeps its pool-based `check_hold_accounts`, and Task 3 doesn't touch it. `pb_leg_of`, which tells the PB-side row of a transfer to a normal account from any other row, is pure and lives in `service/pb_transfer.rs` with a test.
- **`pb_transfer_service` is three files**, to stay under ~400 lines each: `pb_transfer_service.rs` (the flow and the checks before any row is written), `pb_transfer_service/record.rs` (recording and the same-key replay) and `pb_transfer_service/resolve.rs` (post and void), as PR 5 split `withdrawal_common`.
- **`TransactionRecord` literals** were in `service/reversal/rules.rs` and `admin/hold_kind.rs` (not `service/reversal.rs` and `admin/handlers.rs`). The `HoldKind` test that gains the PB → normal legs is in `admin/hold_kind.rs`.
- **E2E values that are unique across the database are scoped to the scenario run.** `--name` replaces `tests/e2e.rs`'s phase filters, so every match runs twice against one database. Normal-account idempotency keys are unique across all normal accounts, and a list by holder sees every account the holder has, so the second pass would fail. The new normal-account steps add a per-scenario `run_tag` (a World field) to the keys and to the holders they list by. The list scenarios create their accounts with a new step, `N normal accounts exist for holder "…"`, instead of `a normal account exists for holder "…"`. PB transfer keys are per PB account and need no tag.
- **Extra scenarios**, per the stack's patterns:
  - 20 concurrent same-key normal-account creates, and 20 concurrent same-key transfers to a normal account (more requests than database connections), each making one.
  - `timeout_seconds: 0` with `pending`, and a timeout without `pending`, refused.
  - A hold of 0 refused.
  - Both legs record the TigerBeetle transfer, at once and as a hold.
- **A scenario renamed.** "A transfer from the self pool reaches the normal account at once" became "…to a normal account is made at once", so `--name "to a normal account"` selects every new scenario (27 with the outline examples).
- **The PB transfer steps are two files**: `pb_transfer_steps.rs` (the requests) and `pb_transfer_check_steps.rs` (what came back, the rows, the lists, and the normal-account routes that must refuse). `reversal_steps.rs` already imported `Uuid` and `db`.
- **The admin transfer form follows PR 4's form patterns.** It carries a fresh idempotency key with each rendering (`form_key`), so a double submit replays the first transfer; the plan sent none. A refused form comes back with what was entered (`PbTransferFormValues`, `PbTransferForm::values`), including the pool. Extra tests: template tests for a new and a refused form. The UI scenario for a refused transfer also checks the kept amount and category. `render` and `prefixed` come from `admin/page.rs`. The UI submit step clicks the button of the form whose action ends in `/transfer`. "Idempotency keys on the admin forms" under "Not in this PR" now covers only the normal-account create form.
- **The transfer page keeps PR 3–5's Post and Void.** `resolve_from_page` already goes back to `return_to` and shows a failure on the page. Only the service is now picked by `TransferKind` (`resolve_by_kind`): a transfer to a normal account goes through `PbTransferService` by its PB-side row. Step 4.6's replacement, which logged failures and hid them, is not applied, so "The admin transfer page's Post and Void hide failures" under "Found during research" no longer holds.
- **README.** The others-contribution bullet list (PR 4) gains the transfer to a normal account as a way out. The admin sentence also names the label. `WHAT.md`'s new section also states the request rules and that the normal-account routes don't post, void or reverse these transfers.
- **Review fixes (2026-12-14)**, one commit per finding, after review:
  - **The transfer is unchanged:** one TigerBeetle transfer (code 420) recorded on two `transfer` rows that share a `correlation_id`, never linked transfers; post and void resolve that one transfer with `resolve_hold`.
  - **Tests.** The UI check that a transfer to a normal account offers no Reverse runs once it is posted (Reverse needs `posted`). Two `@api` scenarios cover a hold TigerBeetle expired while both rows still say pending: a post is 409 `TransactionNotPending` with both rows committed `voided`, a void is 200 `voided`. A scenario replays the create of a closed normal account (decision 10): the same account, `closed`.
  - **Admin.** A transfer leg's transaction page shows "Open transfer", for every kind of transfer, so a hold made through the API is posted or voided from the admin (UI scenario). The transfer page takes a row id, not a correlation id, so the link opens it by the row the transfer goes by (`TransferKind::id_leg`): the PB-side row of a transfer to a normal account, the normal-side row of the other kinds. The transfer page's breadcrumb and "Back to account" lead to the PB account for a transfer to a normal account (`back_link`), which fixes that item under "Found during research". Its legs are named `normal_leg` and `pb_leg`. The PB → normal parts stay in `transfer_handlers.rs`: a few lines of the shared page, and `pb_transfer_handlers.rs` is already about 400 lines. `roles`, `back_link` and `transfer_page_of` are in a new `admin/transfer_page.rs`, which keeps `transfer_handlers.rs` well under 800 lines.
  - **API.** `POST /normal-accounts` refuses a blank `holder_id` or one over 255 characters, which fixes that item under "Found during research"; the list compares `holder_id` as text and needs no change. `GET /normal-accounts` reads `limit` as 1 to 100; §2 of the stack plan says callers must page, and that the normal-account transfer post/void routes refuse PB-account rows and PB → normal legs with 404. `POST /pb-accounts/{id}/transfers` takes an `idempotency_key` of 1 to 255 characters, the normal-account create's rule (`input::check_idempotency_key`). The Smithy docs say so; the SETTLING docs, README's status table and `AccountUse::MoneyOut` count the transfer to a normal account as money out.
  - **Code.** `filled` is in a new `input.rs`. `check_available`, `available` and `roll_back` are shared by withdrawals and transfers to a normal account in a new `service::money_out`; `legs_allow_hold_resolution` and `check_hold_accounts` stay apart, as above. TigerBeetle refusals already classified to a 4xx are logged at `warn` (`AppError::is_server_error`). Both legs are locked in `(created_at, id)` order. The stale `allow(dead_code)` in `domain/transfer.rs` and `domain/normal_account.rs` are gone; nothing they hid was dead.
