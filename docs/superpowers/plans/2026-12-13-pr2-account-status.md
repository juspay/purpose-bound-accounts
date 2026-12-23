# PR 2 — Holds That Match TigerBeetle, Available Balance and Account Status: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make every hold's rows match TigerBeetle (linked post/void of multi-leg holds, a poller that asks TigerBeetle), show what can really be spent, and give accounts a `settling` status, fixed transitions and a race-free close.

**Architecture:**
- **Holds.** `service/hold.rs` gives `LedgerRepo` a `resolve_holds()` method: several TigerBeetle holds go as one linked batch, and a pure `plan_linked_retry()` decides what to resend when TigerBeetle refuses it. Payment refunds and the timeout poller use it. The poller writes what TigerBeetle reports, like the post/void endpoints.
- **Balances.** TigerBeetle's pending debits are read and subtracted: `available = posted − pending debits`. Payment splits, pre-checks and `InsufficientFunds` use it.
- **Status.** `AccountStatus` gains `Settling` and one predicate per kind of use (`AccountUse`). Every call site asks the predicate for its leg. Status changes run under a row lock on the account, follow a transition table, and a close first closes the TigerBeetle accounts with zero-amount pending closing transfers (D11).

**Tech stack:** Rust 1.94, Axum 0.8, SQLx (PostgreSQL), TigerBeetle 0.16.78 (`tigerbeetle-unofficial` 0.14.28), Smithy with the generated `pba_client` SDK (restJson1), Askama admin templates, cucumber-rs 0.22 API and UI end-to-end tests.

**Stack:** PR 2 of 6. See `docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-pr-stack.md` §5 PR 2.
**Branch:** `pba-stack/2-account-status`, from `pba-stack/1-foundations` (PR 1, #50, not merged yet).
**Decisions applied:** D11, D14, D15 (stack doc §4). Design codes C1, C2, K1, K6, K7.

---

## What changes for API callers

| Area | Before | After |
|---|---|---|
| Post or void of a refund split across both pools | One TigerBeetle call per leg. A post that straddles the timeout, or a leg resolved behind PBA's back, can leave one leg `settled` and the other `voided` (409). | Both legs go as one linked TigerBeetle batch: both or neither. If a leg can't be posted, every leg still pending is voided: 409 `TransactionNotPending`, both rows `voided` (**D14**). |
| A timed-out hold that TigerBeetle had posted (the PG write of the post was lost) | The poller marks the rows `voided`; every later post answers 409 though the money moved. | The poller voids through TigerBeetle, hears "already posted", and records the rows `posted` (`settled` for payment, refund and withdrawal rows). Logged at `warn`: the PG write of the post was lost, or a post request is still writing it (deposit and transfer post/void don't lock their rows) (**D15**). |
| A timed-out hold while TigerBeetle can't be reached | Rows marked `voided` anyway. | Rows stay `pending` until TigerBeetle answers (**D15**). |
| `GET /pb-accounts/{id}/balance`, `GET /accounts/{id}/balance` | `self_contribution`, `others_contribution`, `total`, `pending_self`, `pending_others`. | Same fields, plus `pending_debits_self`, `pending_debits_others`, `available_self`, `available_others`, `available_total`. |
| `GET /normal-accounts/{id}/balance` | `balance`, `pending`. | Same fields, plus `pending_debits`, `available`. |
| Payment split | Others pool first, by posted balance. A hold on the others pool made TigerBeetle refuse the split: 422 after three retries. | Others pool first, by available balance; the rest from self. |
| `InsufficientFunds` from payments | `available` is the posted total of both pools. | `available` is the available total: posted minus pending debits, across both pools. |
| `InsufficientFunds` from withdrawals, reversals and normal → PB transfers | `available` is the posted balance; a request refused by TigerBeetle gets a message with no `available`. | `available` is posted minus pending debits. A request over it is refused before TigerBeetle, with that figure. |
| `PATCH .../status` | Accepts `active`, `frozen`, `closed`. | Also accepts `settling`: refunds in, money out and post/void of holds allowed; deposits, transfers in, payments and transfers out refused. |
| Post or void of a hold | Never checks status. | The rows are checked first: a repeat of a post or void already applied answers 200 with the rows (D13), and a hold that went the other way 409 `TransactionNotPending`, whatever the account's status. A hold still pending is refused with 409 `AccountNotActive` when an account it touches is `closed`. Frozen and settling accounts still post and void. |
| `AccountNotActive` message | `PB account not active: {id}`. | Same code and prefix, plus the status and what it refuses: `PB account not active: {id} is settling, which does not allow money in`. |
| Unknown status on the PB status endpoints | 500 `DatabaseError` (K7). | 400 `ValidationError`. |
| Status transitions | Any, including Closed → Active. | Active, Settling and Frozen move freely among themselves; any of them may close; nothing leaves Closed (409 `InvalidStatusTransition`). Setting the current status again returns 200 unchanged. |
| Closing an account | Always allowed, with money or holds. | Only when every TigerBeetle account behind it has no posted balance and no pending credits or debits: else 409 `AccountNotEmpty` or `AccountHasPendingTransactions`. The TigerBeetle accounts close too. |
| A transfer that reaches TigerBeetle after the account closed there | — | 409 `AccountNotActive` (TigerBeetle refuses it), not a 500. |
| A status change while another one on the same account is stuck (for example on TigerBeetle) | — | Waits at most 15 s for the account, then 500 `InternalServerError`: "another status change on this account is in progress; retry". |
| Admin | Balance only; Close and Freeze with no confirmation; a refused change is silently ignored. | Available shown; Settle and Resume buttons; confirmation on Close and Freeze; the refusal reason shown (a server failure shows a generic message and is logged at `error`); normal accounts can be settled and closed. |

---

## Background the engineer needs

- **Holds and their rows** (`transactions`):
  - a deposit is one row;
  - a transfer or a reversal is two rows sharing `correlation_id` **and one TigerBeetle transfer** (`tb_transfer_id` is the same on both). The PB-side leg of a normal → PB transfer is a `deposit`-type row;
  - a payment refund is one or two rows sharing `correlation_id`, **one TigerBeetle transfer per row**. Split refunds are created as one linked pair with one timeout.
- **Posted status by row type.** Payment rows (payments and payment refunds) and withdrawals post to `settled`; deposits and transfers (both legs, and reversals) post to `posted`. Task 2 puts this in `TransactionType::posted_status()`.
- **PR 1 hold helpers** (`src/service/hold.rs`): `check_row` (row state before asking TigerBeetle), `resolve_hold` (one TigerBeetle call → `HoldResolution`), `resolution_from_error`, `plan_hold_update` (resolution → row status and 409). Every write is the state TigerBeetle reported, with no `status = 'pending'` guard.
- **The poller** (`src/service/pending_timeout.rs`) runs every second in the e2e stack (`PENDING_POLLER_INTERVAL_SECONDS=1` in `process-compose.test.yml`).
- **Account status** is stored in `VARCHAR(10)` columns with no check constraint; `settling` fits, no migration. A status PG doesn't know reads as `active` (`pb_account_repo.rs:247`, `normal_account_repo.rs:44`), so `from_str` must learn `settling` before any account is set to it.
- **Crate layout.** `pba-service` is a binary crate; unit tests live in `#[cfg(test)]` modules. Integration tests (`tests/e2e.rs`, `tests/ui_e2e.rs`) can use the crate's dependencies, including `sqlx` and `tigerbeetle_unofficial`.
- **E2E suites.**
  - `tests/e2e.rs` runs `tests/features` through the SDK.
  - `tests/ui_e2e.rs` runs `tests/ui_features` **and** every scenario of `tests/features` not tagged `@api`, through the browser; steps it doesn't define make it skip the scenario. New API-only scenarios in this plan carry `@api`.
  - Postgres is recreated by every `just e2e-start`; the TigerBeetle data in `.tb_data/test` survives.
  - cucumber matches `And` with the keyword before it. New action steps are `#[when]`, setup steps `#[given]`, assertions `#[then]`; scenarios use `When` again after a `Then`.

### TigerBeetle facts this plan relies on

All read in the TigerBeetle 0.16.78 source vendored by the crate (`~/.cargo/registry/src/index.crates.io-*/tigerbeetle-unofficial-sys-0.14.28+0.16.78/tigerbeetle/`: `src/state_machine.zig` and `docs/`). The dev container's server is the same version (`pbx 'tigerbeetle version'` → `0.16.78+c3d9b09`). The first e2e scenario of Tasks 1 and 6 exercises them against the running server.

| Fact | Where confirmed |
|---|---|
| `flags.linked` is allowed on post-pending and void-pending transfers. | `docs/reference/transfer.md` modes table; `post_or_void_pending_transfer` has no check against it. |
| In a refused chain, the first event that fails gets its own error; every other event of the chain gets `linked_event_failed`, and events before it are rolled back. So each refused batch names exactly one failed leg. | `state_machine.zig` create loop (`chain_broken`, results for `chain_start_index..index`); `docs/coding/linked-events.md`. |
| A closing transfer (`closing_debit`) must also be `pending` (`closing_transfer_must_be_pending`). A zero amount is accepted (0.16 retired `amount_must_not_be_zero`). Timeout 0 never expires. | `state_machine.zig` `create_transfer`; `docs/reference/requests/create_transfers.md`; `docs/coding/recipes/close-account.md` (zero-amount pending closing transfer). |
| A closed account refuses new transfers (`debit_account_already_closed` / `credit_account_already_closed`) and refuses posting a pending transfer; **voiding** any pending transfer on it is allowed. | `state_machine.zig`: "The only movement allowed in a closed account is voiding a pending transfer"; `docs/reference/account.md` `flags.closed`. (The close-account recipe says pending transfers "can't be posted or voided"; the reference and the state machine allow the void, and this plan follows them.) |
| Voiding the closing transfer clears `closed`. Pending transfers in a closed account can still expire. | `state_machine.zig` void branch and expiry ("Pending transfers can expire in closed accounts"). |
| A linked `create_accounts` chain fails as a whole when any account in it already `exists`. | `state_machine.zig` loop: `exists` is not `ok`. Task 6 creates its new sentinel in its own call. |
| Rust names: `CreateTransferErrorKind::{LinkedEventFailed, DebitAccountAlreadyClosed, CreditAccountAlreadyClosed}`, `TransferFlags::CLOSING_DEBIT`, `AccountFlags::CLOSED`. `CreateTransferErrorKind` derives `Debug, Clone, Copy` but not `PartialEq`: compare with `matches!`. | `generated.rs` in the container's `target/debug/build/tigerbeetle-unofficial-sys-*/out/`. |

### Commands

`pbx` stands for `/private/tmp/claude-502/s/258118041517/scratchpad/pbx`. It runs `bash -c '<command>'` in `/src` (the repo) inside the Linux dev container `pba-dev`. Cargo, just and the e2e stack run only there; edits on the host are visible at once.

| What | Command |
|---|---|
| Unit tests, filtered | `pbx 'cargo test -p pba-service --bin pba-service <filter>'` |
| All unit tests | `pbx 'cargo test -p pba-service --bin pba-service'` |
| Format, lint, all tests | `pbx 'just fmt'` · `pbx 'just fmt-check'` · `pbx 'just lint'` · `pbx 'just test'` |
| Full API e2e (starts and stops the stack) | `pbx 'just api-e2e'` |
| Full UI e2e | `pbx 'just ui-e2e'` |
| One e2e scenario while the stack is up | `pbx 'just e2e-start'` once, then `pbx 'PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name "<scenario regex>"'`. After changing service code: `pbx 'just e2e-stop && just e2e-start'`. Always `pbx 'just e2e-stop'` at the end. |
| One UI scenario while the stack is up | `pbx 'PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test ui_e2e -- --name "<scenario regex>"'` |
| Smithy (on the host, repo root) | `just smithy-validate` · `just smithy-build` (regenerates `crates/pba_client/` and `crates/pba_service/src/api/openapi.json`). If the build leaves `crates/pba_client/src/protocol_serde/shape_void_normal_account_deposit_input.rs`, delete it: an orphan the generator emits, never committed. |
| Corrupt TigerBeetle test data | `pbx 'rm -rf /src/.tb_data/test'` (a container-only volume) |

**Git.** Each task ends with commit steps. Run them only after the user has reviewed that task's working tree. Stage explicit paths, never `git add -A` or `git add .`; never stage `docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-tasks.md`. Commit messages carry no attribution lines.

---

## File map

| File | Change |
|---|---|
| `crates/pba_service/src/service/hold.rs` | `LedgerRepo::resolve_hold` and `LedgerRepo::resolve_holds` (methods), `Leg`, `plan_linked_retry`, `seen_from`; module doc |
| `crates/pba_service/src/service/transfer_service.rs` | calls `LedgerRepo::resolve_hold` |
| `crates/pba_service/src/repository/ledger_repo.rs` | linked post/void (`LinkedEventOutcome`, `link_chain`, `linked_outcomes`); pending debits in balances; `SingleBalance::available`; account-closing sentinel and code; `LedgerAccountState`, `account_states`, `close_accounts`, `reopen_accounts`; closed-account kinds → `AccountClosed` |
| `crates/pba_service/src/service/pb_payment_service.rs` | refund legs through `resolve_holds`; split and `InsufficientFunds` on available; status predicates; post/void status check |
| `crates/pba_service/src/service/pending_timeout.rs` | rewritten: voids through TigerBeetle, `plan_expiry`, `distinct_holds`, `ExpiryReason` |
| `crates/pba_service/src/main.rs` | the poller gets the `LedgerRepo` |
| `crates/pba_service/src/domain/transaction.rs` | `TransactionType::posted_status()` |
| `crates/pba_service/src/repository/transaction_repo.rs` | `lock_pending_group_in_tx`; `void_if_pending` and `void_pending_by_correlation` removed |
| `crates/pba_service/src/domain/pool.rs` | pending debits, `available_*`, split on available |
| `crates/pba_service/src/domain/account.rs` | `Settling`, `AccountUse`, predicates, `check`, `can_transition_to`, `css_class`; `is_active` removed |
| `crates/pba_service/src/service/{pb,normal}_deposit_service.rs`, `{pb,normal}_withdrawal_service.rs`, `transfer_service.rs` | status predicates; post/void status checks; pre-checks on available |
| `crates/pba_service/src/service/account_close.rs` | **new**: `check_empty`, `close_in_ledger`, `reopen_or_log` |
| `crates/pba_service/src/service/{pb,normal}_account_service.rs` | status change under a row lock, transitions, close |
| `crates/pba_service/src/repository/{pb,normal}_account_repo.rs` | `pool()`, `get_account_for_update_in_tx`, `update_status_in_tx` (replaces `update_status`) |
| `crates/pba_service/src/error.rs` | `InvalidStatusTransition`, `AccountNotEmpty`, `AccountHasPendingTransactions`, `AccountClosed` |
| `crates/pba_service/src/api/dto.rs`, `api/handlers/pb.rs`, `api/handlers/normal.rs` | balance fields; K7 |
| `crates/pba_service/src/admin.rs`, `admin/handlers.rs`, `admin/normal_handlers.rs` | available, status buttons and errors; normal `/status` route |
| `crates/pba_service/templates/admin/account_detail.html`, `normal_account_detail.html`, `dashboard.html`, `templates/base.html` | available, Settle/Resume, confirmations, refusal reason, `status-settling` |
| `model/common.smithy`, `model/account.smithy`, `model/normal_account.smithy` | `SETTLING`; balance fields; new errors; `AccountNotActiveError` on holds |
| `crates/pba_client/`, `crates/pba_service/src/api/openapi.json` | regenerated |
| `crates/pba_service/tests/e2e.rs` | `pending_transfer_id` World field |
| `crates/pba_service/tests/steps/hold_steps.rs` | `tigerbeetle()`, TigerBeetle-voids-a-leg step, rows-back-to-pending step |
| `crates/pba_service/tests/steps/account_status_steps.rs` | **new**: matrix setup and operations, status changes, DB status, TigerBeetle closed check |
| `crates/pba_service/tests/steps/deposit_steps.rs`, `normal_account_steps.rs`, `mod.rs` | balance-field steps; module list |
| `crates/pba_service/tests/features/hold_expiry.feature`, `payments.feature`, `withdrawals.feature`, `accounts.feature`, `normal_account_lifecycle.feature` | new scenarios; two closed-account scenarios lose their balance step |
| `crates/pba_service/tests/features/account_status.feature` | **new** |
| `crates/pba_service/tests/ui_e2e.rs`, `tests/ui_steps/status_steps.rs` (**new**), `tests/ui_steps/mod.rs`, `tests/ui_features/account_status_admin.feature` (**new**) | admin UI tests |
| `README.md` | holds, balance, account status |

---

### Task 0: Docs commit

**Files:** none changed.

- [ ] **Step 1: Check the branch**

Run: `git branch --show-current`
Expected: `pba-stack/2-account-status`.

- [ ] **Step 2: Commit the plans**

The task list (`docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-tasks.md`) stays out of the repo.

```bash
git add docs/superpowers/plans/2026-12-13-pr2-account-status.md \
        docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-pr-stack.md
git commit -m "docs: plan for PR 2"
```

---

### Task 1: Post and void a refund's legs as one linked batch (D14)

**Files:**
- Modify: `crates/pba_service/src/repository/ledger_repo.rs` (after `void_pending_transfer`, lines 318-331; new free functions after `impl TryFrom<CreateTransferErrorKind> for AppError`; new test module at the end)
- Modify: `crates/pba_service/src/service/hold.rs` (imports lines 27-30; new items after `resolve_hold`, line 167; tests)
- Modify: `crates/pba_service/src/service/pb_payment_service.rs` (import line 13; `resolve_refund` doc lines 626-635; `resolve_refund_legs` lines 691-728)
- Modify: `crates/pba_service/tests/steps/hold_steps.rs`, `crates/pba_service/tests/features/hold_expiry.feature`, `README.md`

- [ ] **Step 1: Add a step that resolves one leg in TigerBeetle behind the service's back**

In `crates/pba_service/tests/steps/hold_steps.rs`:

1. Add after `use uuid::Uuid;`:
   ```rust
   use tigerbeetle_unofficial as tb;
   ```
2. Add after `const TIMEOUT_THE_POLLER_IGNORES_SECONDS: i32 = 3600;`:
   ```rust
   /// The TigerBeetle cluster process-compose.test.yml starts for the e2e stack.
   const E2E_TB_CLUSTER_ID: u128 = 0;
   const E2E_TB_ADDRESS: &str = "3001";

   /// A client for the e2e TigerBeetle, for steps that change the ledger behind
   /// the service's back.
   pub(crate) fn tigerbeetle() -> tb::Client {
       tb::Client::new(E2E_TB_CLUSTER_ID, E2E_TB_ADDRESS)
           .unwrap_or_else(|e| panic!("Failed to connect to the e2e TigerBeetle: {e:?}"))
   }
   ```
3. Change `async fn db(` to `pub(crate) async fn db(` (Task 4 reuses it).
4. Append:
   ```rust
   /// TigerBeetle voids one leg of the last refund on its own, as if a void of
   /// that leg reached TigerBeetle and its PG write was lost: the leg's row
   /// stays `pending`.
   #[when(regex = r"^TigerBeetle voids the (self|others) leg of the refund hold on its own$")]
   async fn tigerbeetle_voids_refund_leg(world: &mut PbaWorld, pool: String) {
       let (_, refund_id) = hold_rows_filter(world, "refund");
       let tb_transfer_id: String = sqlx::query_scalar(
           "SELECT tb_transfer_id::text FROM transactions WHERE correlation_id = $1 AND pool = $2",
       )
       .bind(refund_id)
       .bind(&pool)
       .fetch_one(db(world).await)
       .await
       .unwrap_or_else(|e| panic!("No {pool} leg on refund {refund_id}: {e}"));
       let pending_id: u128 = tb_transfer_id
           .parse()
           .unwrap_or_else(|e| panic!("Bad tb_transfer_id {tb_transfer_id:?}: {e}"));
       let void = tb::Transfer::new(Uuid::now_v7().as_u128())
           .with_pending_id(pending_id)
           .with_flags(tb::transfer::Flags::VOID_PENDING_TRANSFER);
       tigerbeetle()
           .create_transfers(vec![void])
           .await
           .unwrap_or_else(|e| panic!("TigerBeetle refused to void the {pool} leg: {e:?}"));
   }
   ```

- [ ] **Step 2: Write the failing scenario**

Append to `crates/pba_service/tests/features/hold_expiry.feature`:

```gherkin

  # A refund split across both pools posts or voids as one linked batch: both
  # legs or neither.

  @api
  Scenario: A split refund with one leg voided in TigerBeetle is voided as a whole on post
    Given a "health" account exists for holder "hx-s12-lea" with origin IFSC "HDFC0093012" and account number "9093012001"
    And the account has 30000 in self-pool and 20000 in others-pool
    When I pay 50000 to merchant "HOSP43" with MCC "8062" described as "half-voided-split-refund"
    And I initiate a pending refund of 40000 paisa from the last payment with timeout 120 seconds
    Then the refund credited 30000 to self and 10000 to others
    When TigerBeetle voids the others leg of the refund hold on its own
    And I post the pending refund
    Then the refund fails with "TransactionNotPending"
    And the refund hold has 2 rows, all "voided"
    And the self contribution should be 0
    And the others contribution should be 0
    And the pending self should be 0
```

- [ ] **Step 3: Run it to verify it fails**

Run: `pbx 'just e2e-start'`, then `pbx 'PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name "one leg voided in TigerBeetle"'`
Expected: FAIL at `the refund hold has 2 rows, all "voided"`: today the self leg posts on its own, so the rows are `settled` and `voided` and the self contribution is 30000.

- [ ] **Step 4: Write the failing ledger tests**

Append to `crates/pba_service/src/repository/ledger_repo.rs`:

```rust
#[cfg(test)]
mod linked_chain_tests {
    use super::*;

    #[test]
    fn the_first_failing_event_has_its_own_error_and_the_rest_failed_with_the_chain() {
        let outcomes = linked_outcomes(
            2,
            &[
                (0, CreateTransferErrorKind::PendingTransferExpired),
                (1, CreateTransferErrorKind::LinkedEventFailed),
            ],
            "test",
        );
        assert!(matches!(
            outcomes[0],
            LinkedEventOutcome::Failed(AppError::PendingExpired)
        ));
        assert!(matches!(outcomes[1], LinkedEventOutcome::ChainFailed));
    }

    #[test]
    fn a_later_event_can_be_the_one_that_failed() {
        let outcomes = linked_outcomes(
            2,
            &[
                (0, CreateTransferErrorKind::LinkedEventFailed),
                (1, CreateTransferErrorKind::PendingTransferAlreadyVoided),
            ],
            "test",
        );
        assert!(matches!(outcomes[0], LinkedEventOutcome::ChainFailed));
        assert!(matches!(
            outcomes[1],
            LinkedEventOutcome::Failed(AppError::PendingAlreadyVoided)
        ));
    }

    #[test]
    fn an_unrelated_error_is_a_ledger_failure() {
        let outcomes = linked_outcomes(
            1,
            &[(0, CreateTransferErrorKind::PendingTransferNotFound)],
            "test",
        );
        assert!(matches!(
            outcomes[0],
            LinkedEventOutcome::Failed(AppError::TigerBeetleError(_))
        ));
    }

    #[test]
    fn an_event_tigerbeetle_does_not_report_counts_as_not_applied() {
        let outcomes = linked_outcomes(
            2,
            &[(1, CreateTransferErrorKind::PendingTransferAlreadyPosted)],
            "test",
        );
        assert!(matches!(outcomes[0], LinkedEventOutcome::ChainFailed));
    }
}
```

Run: `pbx 'cargo test -p pba-service --bin pba-service linked_chain_tests'`
Expected: compile error, `cannot find function linked_outcomes`.

- [ ] **Step 5: Add the linked post and void to the ledger**

In `crates/pba_service/src/repository/ledger_repo.rs`:

0. Add `use std::collections::HashMap;` to the imports.
1. After `pub struct LedgerRepo { … }` (line 48), add:
   ```rust
   /// What TigerBeetle did with one event of a linked chain.
   #[derive(Debug)]
   pub enum LinkedEventOutcome {
       /// The whole chain applied, this event included.
       Applied,
       /// Not applied, because another event in the chain failed.
       ChainFailed,
       /// This event failed on its own: `PendingAlreadyPosted`,
       /// `PendingAlreadyVoided`, `PendingExpired`, or `TigerBeetleError`
       /// for anything else.
       Failed(AppError),
   }
   ```
2. After `void_pending_transfer` (ends line 331), add:
   ```rust
       /// Posts the pending transfers `pending_ids` as one linked chain, so all
       /// are posted or none is. Returns one outcome per id, in order.
       pub async fn post_pending_transfers_linked(
           &self,
           pending_ids: &[u128],
       ) -> Result<Vec<LinkedEventOutcome>, AppError> {
           let transfers = pending_ids
               .iter()
               .map(|&pending_id| {
                   tb::Transfer::new(generate_transfer_id())
                       .with_pending_id(pending_id)
                       .with_amount(u128::MAX)
                       .with_flags(TransferFlags::POST_PENDING_TRANSFER)
               })
               .collect();
           self.send_linked_chain(transfers, pending_ids, "post_pending_transfers_linked")
               .await
       }

       /// Voids the pending transfers `pending_ids` as one linked chain.
       pub async fn void_pending_transfers_linked(
           &self,
           pending_ids: &[u128],
       ) -> Result<Vec<LinkedEventOutcome>, AppError> {
           let transfers = pending_ids
               .iter()
               .map(|&pending_id| {
                   tb::Transfer::new(generate_transfer_id())
                       .with_pending_id(pending_id)
                       .with_flags(TransferFlags::VOID_PENDING_TRANSFER)
               })
               .collect();
           self.send_linked_chain(transfers, pending_ids, "void_pending_transfers_linked")
               .await
       }

       /// Sends `transfers` as one linked chain and reports each event's outcome.
       /// A refused chain is an answer (`Ok`); only a failure to reach
       /// TigerBeetle is an error.
       async fn send_linked_chain(
           &self,
           transfers: Vec<tb::Transfer>,
           pending_ids: &[u128],
           context: &str,
       ) -> Result<Vec<LinkedEventOutcome>, AppError> {
           let len = transfers.len();
           match self.client.create_transfers(link_chain(transfers)).await {
               Ok(()) => {
                   tracing::info!(pending_ids = ?pending_ids, context, "Resolved pending TB transfers as one linked chain");
                   Ok((0..len).map(|_| LinkedEventOutcome::Applied).collect())
               }
               Err(tb::error::CreateTransfersError::Api(api_err)) => {
                   let errors: Vec<(u32, CreateTransferErrorKind)> = api_err
                       .as_slice()
                       .iter()
                       .map(|e| (e.index(), e.kind()))
                       .collect();
                   Ok(linked_outcomes(len, &errors, context))
               }
               Err(e) => Err(AppError::TigerBeetleError(format!(
                   "{context} failed: {e:?}"
               ))),
           }
       }
   ```
3. After `impl TryFrom<CreateTransferErrorKind> for AppError`, add:
   ```rust
   /// Flags every transfer but the last `LINKED`, so the batch is one chain
   /// that applies as a whole or not at all.
   fn link_chain(mut transfers: Vec<tb::Transfer>) -> Vec<tb::Transfer> {
       let last = transfers.pop();
       transfers
           .into_iter()
           .map(|transfer| {
               let flags = transfer.flags() | TransferFlags::LINKED;
               transfer.with_flags(flags)
           })
           .chain(last)
           .collect()
   }

   /// Each event's outcome in a linked chain TigerBeetle refused, from the
   /// per-event errors it returned as `(index, kind)`. TigerBeetle reports every
   /// event of a refused chain: the first event that failed with its own
   /// error, every other event with `LinkedEventFailed`. An event it doesn't
   /// report is treated as not applied; sending it again is safe, because
   /// TigerBeetle then answers "already posted" or "already voided".
   fn linked_outcomes(
       len: usize,
       errors: &[(u32, CreateTransferErrorKind)],
       context: &str,
   ) -> Vec<LinkedEventOutcome> {
       let by_event: HashMap<usize, CreateTransferErrorKind> = errors
           .iter()
           .map(|&(index, kind)| (index as usize, kind))
           .collect();
       (0..len)
           .map(|event| match by_event.get(&event).copied() {
               None | Some(CreateTransferErrorKind::LinkedEventFailed) => {
                   LinkedEventOutcome::ChainFailed
               }
               Some(kind) => {
                   LinkedEventOutcome::Failed(AppError::try_from(kind).unwrap_or_else(|kind| {
                       AppError::TigerBeetleError(format!(
                           "{context} failed at event {event}: {kind:?}"
                       ))
                   }))
               }
           })
           .collect()
   }
   ```

Run: `pbx 'cargo test -p pba-service --bin pba-service linked_chain_tests'`
Expected: 4 passed (with `never used` warnings until Step 8).

- [ ] **Step 6: Write the failing hold tests**

In `crates/pba_service/src/service/hold.rs`:

1. Replace `use crate::repository::ledger_repo::LedgerRepo;` with:
   ```rust
   use crate::repository::ledger_repo::{LedgerRepo, LinkedEventOutcome};
   ```
2. After `resolve_hold` (ends line 167), add the pure functions, with `todo!()` bodies for now:
   ```rust
   /// Pure: the action to send the legs still without an answer with, after
   /// TigerBeetle refused a linked post or void. `answers` are the answers so
   /// far, as seen from `asked`.
   ///
   /// The legs go the asked way, unless a leg went the other way or expired
   /// before a post. Then they are voided, so no leg is ever posted on its own.
   pub fn plan_linked_retry(
       asked: HoldAction,
       answers: impl IntoIterator<Item = HoldResolution>,
   ) -> HoldAction {
       todo!()
   }

   /// A leg's resolution under the action actually `sent`, as seen from the
   /// action the caller `asked` for. Only a post ever falls back to a void.
   fn seen_from(asked: HoldAction, sent: HoldAction, resolution: HoldResolution) -> HoldResolution {
       todo!()
   }
   ```
3. Inside `mod tests`, append:
   ```rust
       // ── plan_linked_retry ──

       #[test]
       fn with_no_answer_yet_the_asked_action_is_sent() {
           assert_eq!(plan_linked_retry(HoldAction::Post, []), HoldAction::Post);
           assert_eq!(plan_linked_retry(HoldAction::Void, []), HoldAction::Void);
       }

       #[test]
       fn a_leg_already_in_the_requested_state_resends_the_rest_the_same_way() {
           assert_eq!(
               plan_linked_retry(HoldAction::Post, [HoldResolution::AlreadyApplied]),
               HoldAction::Post
           );
       }

       #[test]
       fn a_leg_expired_before_a_post_voids_the_rest() {
           assert_eq!(
               plan_linked_retry(HoldAction::Post, [HoldResolution::Expired]),
               HoldAction::Void
           );
       }

       #[test]
       fn a_leg_voided_before_a_post_voids_the_rest() {
           assert_eq!(
               plan_linked_retry(HoldAction::Post, [HoldResolution::Opposite]),
               HoldAction::Void
           );
       }

       #[test]
       fn a_leg_expired_on_a_void_is_done_and_the_rest_are_voided() {
           assert_eq!(
               plan_linked_retry(HoldAction::Void, [HoldResolution::Expired]),
               HoldAction::Void
           );
       }

       #[test]
       fn a_leg_posted_on_a_void_still_voids_the_rest() {
           assert_eq!(
               plan_linked_retry(HoldAction::Void, [HoldResolution::Opposite]),
               HoldAction::Void
           );
       }

       // ── seen_from ──

       #[test]
       fn a_leg_answered_for_the_asked_action_is_unchanged() {
           for r in [
               HoldResolution::Applied,
               HoldResolution::AlreadyApplied,
               HoldResolution::Opposite,
               HoldResolution::Expired,
           ] {
               assert_eq!(seen_from(HoldAction::Post, HoldAction::Post, r), r);
               assert_eq!(seen_from(HoldAction::Void, HoldAction::Void, r), r);
           }
       }

       #[test]
       fn a_leg_voided_instead_of_posted_ended_the_opposite_way() {
           for r in [HoldResolution::Applied, HoldResolution::AlreadyApplied] {
               assert_eq!(
                   seen_from(HoldAction::Post, HoldAction::Void, r),
                   HoldResolution::Opposite
               );
           }
       }

       #[test]
       fn a_leg_found_posted_while_voiding_the_rest_of_a_post_is_already_applied() {
           assert_eq!(
               seen_from(HoldAction::Post, HoldAction::Void, HoldResolution::Opposite),
               HoldResolution::AlreadyApplied
           );
       }

       #[test]
       fn an_expired_leg_is_expired_whatever_was_sent() {
           assert_eq!(
               seen_from(HoldAction::Post, HoldAction::Void, HoldResolution::Expired),
               HoldResolution::Expired
           );
       }
   ```

Run: `pbx 'cargo test -p pba-service --bin pba-service service::hold'`
Expected: the 10 new tests panic with `not yet implemented`; the PR 1 tests pass.

- [ ] **Step 7: Implement the pure functions**

Replace the two `todo!()` bodies:

```rust
pub fn plan_linked_retry(
    asked: HoldAction,
    answers: impl IntoIterator<Item = HoldResolution>,
) -> HoldAction {
    let blocked = answers.into_iter().any(|resolution| match resolution {
        HoldResolution::Opposite => true,
        HoldResolution::Expired => asked == HoldAction::Post,
        HoldResolution::Applied | HoldResolution::AlreadyApplied => false,
    });
    if blocked {
        HoldAction::Void
    } else {
        asked
    }
}
```

```rust
fn seen_from(asked: HoldAction, sent: HoldAction, resolution: HoldResolution) -> HoldResolution {
    if asked == sent {
        return resolution;
    }
    match resolution {
        // The leg ended voided: the opposite of the asked post.
        HoldResolution::Applied | HoldResolution::AlreadyApplied => HoldResolution::Opposite,
        // The leg was already posted: what was asked.
        HoldResolution::Opposite => HoldResolution::AlreadyApplied,
        HoldResolution::Expired => HoldResolution::Expired,
    }
}
```

Run: `pbx 'cargo test -p pba-service --bin pba-service service::hold'`
Expected: all pass.

- [ ] **Step 8: Add `resolve_holds`**

Replace the free function `resolve_hold` with an `impl LedgerRepo` block that holds it, `resolve_holds` and `resolve_linked`, followed by `Leg`. Callers write `ledger.resolve_hold(..)` and `ledger.resolve_holds(..)`; in `resolve_single_row_hold` and in `transfer_service.rs` (drop `resolve_hold` from its `hold` import), `resolve_hold(&self.ledger_repo, id, action)` becomes `self.ledger_repo.resolve_hold(id, action)`. Like `resolve_hold`, these wrap I/O; the e2e scenarios cover them.

```rust
impl LedgerRepo {
    /// Asks TigerBeetle to post or void the hold `tb_transfer_id`.
    pub async fn resolve_hold(
        &self,
        tb_transfer_id: u128,
        action: HoldAction,
    ) -> Result<HoldResolution, AppError> {
        let result = match action {
            HoldAction::Post => self.post_pending_transfer(tb_transfer_id).await,
            HoldAction::Void => self.void_pending_transfer(tb_transfer_id).await,
        };
        match result {
            Ok(()) => Ok(HoldResolution::Applied),
            Err(err) => {
                let resolution = resolution_from_error(action, err)?;
                tracing::warn!(
                    tb_transfer_id = %tb_transfer_id,
                    action = ?action,
                    resolution = ?resolution,
                    "hold was already resolved in TigerBeetle"
                );
                Ok(resolution)
            }
        }
    }

    /// Asks TigerBeetle to post or void several holds as one unit: one linked
    /// batch, so they all go the requested way or none does. Returns each
    /// hold's resolution, as seen from `action`, in the order of
    /// `tb_transfer_ids`.
    ///
    /// A refused batch names the one leg that failed. The legs without an
    /// answer are sent again, the way `plan_linked_retry` picks. This never
    /// leaves one leg posted by this call and another voided: if any leg
    /// can't be posted, every leg still pending is voided.
    pub async fn resolve_holds(
        &self,
        tb_transfer_ids: &[u128],
        action: HoldAction,
    ) -> Result<Vec<HoldResolution>, AppError> {
        match tb_transfer_ids {
            [] => return Ok(Vec::new()),
            [only] => return Ok(vec![self.resolve_hold(*only, action).await?]),
            _ => {}
        }
        let mut legs: Vec<Leg> = tb_transfer_ids.iter().copied().map(Leg::new).collect();
        let mut sent = action;
        loop {
            let unanswered: Vec<&mut Leg> = legs
                .iter_mut()
                .filter(|leg| leg.resolution.is_none())
                .collect();
            if unanswered.is_empty() {
                break;
            }
            let batch: Vec<u128> = unanswered.iter().map(|leg| leg.tb_transfer_id).collect();
            let answers = self.resolve_linked(&batch, sent).await?;
            let mut answered = false;
            for (leg, answer) in unanswered.into_iter().zip(answers) {
                answered |= leg.take_answer(answer, action, sent)?;
            }
            if !answered {
                return Err(AppError::TigerBeetleError(
                    "linked post/void refused without naming a failed leg".to_string(),
                ));
            }
            sent = plan_linked_retry(action, legs.iter().filter_map(|leg| leg.resolution));
        }
        legs.into_iter()
            .map(|leg| leg.resolution)
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| {
                AppError::TigerBeetleError("a hold leg was left without an answer".into())
            })
    }

    /// Posts or voids `tb_transfer_ids` as one linked chain.
    async fn resolve_linked(
        &self,
        tb_transfer_ids: &[u128],
        action: HoldAction,
    ) -> Result<Vec<LinkedEventOutcome>, AppError> {
        match action {
            HoldAction::Post => self.post_pending_transfers_linked(tb_transfer_ids).await,
            HoldAction::Void => self.void_pending_transfers_linked(tb_transfer_ids).await,
        }
    }
}

/// One TigerBeetle transfer of a hold, and TigerBeetle's answer for it once it
/// has given one.
struct Leg {
    tb_transfer_id: u128,
    resolution: Option<HoldResolution>,
}

impl Leg {
    fn new(tb_transfer_id: u128) -> Self {
        Self {
            tb_transfer_id,
            resolution: None,
        }
    }

    /// Takes TigerBeetle's answer to `sent` for this leg, as seen from
    /// `asked`. Returns `false` when there is none yet: the leg only failed
    /// with the chain.
    fn take_answer(
        &mut self,
        answer: LinkedEventOutcome,
        asked: HoldAction,
        sent: HoldAction,
    ) -> Result<bool, AppError> {
        let resolution = match answer {
            LinkedEventOutcome::Applied => HoldResolution::Applied,
            LinkedEventOutcome::ChainFailed => return Ok(false),
            LinkedEventOutcome::Failed(err) => resolution_from_error(sent, err)?,
        };
        if resolution != HoldResolution::Applied {
            tracing::warn!(
                tb_transfer_id = %self.tb_transfer_id,
                action = ?sent,
                resolution = ?resolution,
                "hold leg was already resolved in TigerBeetle"
            );
        }
        self.resolution = Some(seen_from(asked, sent, resolution));
        Ok(true)
    }
}
```

Each refused batch answers at least one leg (TigerBeetle fact 2), so the loop sends at most one batch per leg.

In the module doc of `hold.rs`, after the paragraph that ends "both paths give the same answer for an expired hold." (line 19), add:

```rust
//!
//! A hold made of several TigerBeetle transfers (a payment refund split across
//! both pools) is posted or voided as one linked batch
//! (`LedgerRepo::resolve_holds`), so every leg goes the same way. If a leg
//! can't be posted, every leg still pending is voided.
```

- [ ] **Step 9: Resolve refund legs through `resolve_holds`**

In `crates/pba_service/src/service/pb_payment_service.rs`:

1. Line 13: drop `resolve_hold` from the `hold` import, and add `use std::collections::HashMap;`.
2. In the doc comment of `resolve_refund`, delete the "Known limitation" paragraph (lines 630-635, from `///` after "like the payments they undo." to "a warning is logged when the legs disagree."), and add instead:
   ```rust
       ///
       /// The pending legs go to TigerBeetle as one linked batch, so they end in
       /// the same state. Legs left half resolved before this rule existed can
       /// still disagree; a warning is logged when they do.
   ```
3. Replace `resolve_refund_legs` (lines 691-728) with:
   ```rust
       /// Posts or voids a refund's pending legs as one linked TigerBeetle batch
       /// (`LedgerRepo::resolve_holds`) and writes the state TigerBeetle reports
       /// to each leg's row in `tx`.
       async fn resolve_refund_legs(
           &self,
           tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
           rows: &[TransactionRecord],
           action: HoldAction,
       ) -> Result<RefundLegsOutcome, AppError> {
           // Every pending refund leg is a TigerBeetle hold. A leg without one
           // can't be resolved safely, so refuse before asking TigerBeetle about
           // any leg (the caller's transaction rolls back).
           if let Some(r) = rows
               .iter()
               .find(|r| r.status == TransactionStatus::Pending && r.tb_transfer_id == 0)
           {
               return Err(AppError::DatabaseError(format!(
                   "refund leg {} has no TigerBeetle transfer",
                   r.id
               )));
           }

           let pending: Vec<&TransactionRecord> = rows
               .iter()
               .filter(|r| r.status == TransactionStatus::Pending)
               .collect();
           let tb_ids: Vec<u128> = pending.iter().map(|r| r.tb_transfer_id).collect();
           let resolutions = self.ledger_repo.resolve_holds(&tb_ids, action).await?;

           let mut conflict = false;
           let mut written: HashMap<Uuid, TransactionStatus> = HashMap::with_capacity(pending.len());
           for (row, resolution) in pending.iter().zip(resolutions) {
               let update = plan_hold_update(action, resolution, TransactionStatus::Settled);
               self.transaction_repo
                   .update_status_in_tx(tx, row.id, update.row_status)
                   .await?;
               conflict |= update.conflict;
               written.insert(row.id, update.row_status);
           }
           let statuses = rows
               .iter()
               .map(|r| written.get(&r.id).copied().unwrap_or(r.status))
               .collect();
           Ok(RefundLegsOutcome { statuses, conflict })
       }
   ```

Run: `pbx 'cargo build -p pba-service && just lint'`
Expected: builds; lint clean.

- [ ] **Step 10: Document it in the README**

In `README.md`, in the **Holds** list, after "- An expired hold is voided: posting it returns 409, voiding it returns the voided hold.", add:

```markdown
- A refund split across both pools posts or voids as one: both legs or neither.
```

- [ ] **Step 11: Run the tests**

Run: `pbx 'cargo test -p pba-service --bin pba-service'`
Expected: all pass.

Restart the stack: `pbx 'just e2e-stop && just e2e-start'`.
Run: `pbx 'PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name "[Rr]efund|split"'`
Expected: all pass, including the new scenario, "Posting a split refund TigerBeetle expired before the poller is refused" (both legs expired: the post batch names one leg expired, the other is voided) and `payment_refund_two_phase.feature`.

Run: `pbx 'just e2e-stop'`.

- [ ] **Step 12: Commit**

```bash
git add crates/pba_service/src/repository/ledger_repo.rs \
        crates/pba_service/src/service/hold.rs \
        crates/pba_service/src/service/pb_payment_service.rs \
        crates/pba_service/tests/steps/hold_steps.rs \
        crates/pba_service/tests/features/hold_expiry.feature \
        README.md
git commit -m "fix(service): post and void a refund's legs as one linked batch"
```

---

### Task 2: The timeout poller records what TigerBeetle reports (D15)

**Files:**
- Modify: `crates/pba_service/src/domain/transaction.rs` (`impl TransactionType`, lines 12-31; tests)
- Modify: `crates/pba_service/src/repository/transaction_repo.rs` (delete lines 247-279; add after `find_timed_out_pending`, line 621)
- Rewrite: `crates/pba_service/src/service/pending_timeout.rs`
- Modify: `crates/pba_service/src/main.rs:305-309`
- Modify: `crates/pba_service/src/service/hold.rs` (module doc lines 21-25)
- Modify: `crates/pba_service/tests/steps/hold_steps.rs`, `crates/pba_service/tests/features/hold_expiry.feature`, `README.md`

- [ ] **Step 1: Add a step that loses a post's PG write**

In `crates/pba_service/tests/steps/hold_steps.rs`, replace the body of `poller_has_not_recorded_expiry` and add the new step, so both share one helper:

```rust
/// Puts the hold's rows back to `pending` with `timeout_seconds`, leaving
/// TigerBeetle as it is: 1 lets the poller find them on its next cycle,
/// 3600 keeps them out of its reach.
async fn reset_hold_rows(world: &mut PbaWorld, hold: &str, timeout_seconds: i32) {
    let (column, id) = hold_rows_filter(world, hold);
    let sql = format!(
        "UPDATE transactions SET status = 'pending', timeout_seconds = $2, updated_at = now() \
         WHERE {column} = $1"
    );
    let result = sqlx::query(&sql)
        .bind(id)
        .bind(timeout_seconds)
        .execute(db(world).await)
        .await
        .unwrap_or_else(|e| panic!("Failed to reset the {hold} hold's rows: {e}"));
    assert!(
        result.rows_affected() > 0,
        "No rows found for the {hold} hold {id}"
    );
}

/// Simulates a timeout poller that hasn't recorded an expiry yet: puts the
/// hold's rows back to `pending` and moves their timeout out of the poller's
/// reach. TigerBeetle still has the hold expired, so the next post or void
/// learns of the expiry from TigerBeetle, not from the rows.
#[when(
    regex = r"^the poller has not yet recorded the expiry of the (deposit|transfer|refund) hold$"
)]
async fn poller_has_not_recorded_expiry(world: &mut PbaWorld, hold: String) {
    reset_hold_rows(world, &hold, TIMEOUT_THE_POLLER_IGNORES_SECONDS).await;
}

/// Simulates a post whose PG write was lost: TigerBeetle has the hold posted,
/// but its rows say `pending`.
#[when(
    regex = r"^the (deposit|transfer|refund) hold's rows are put back to pending with timeout (\d+) seconds?$"
)]
async fn hold_rows_back_to_pending(world: &mut PbaWorld, hold: String, timeout_seconds: i32) {
    reset_hold_rows(world, &hold, timeout_seconds).await;
}
```

- [ ] **Step 2: Write the failing scenarios**

Append to `crates/pba_service/tests/features/hold_expiry.feature`:

```gherkin

  # In the scenarios below TigerBeetle posted the hold but the PG write of the
  # post was lost: the rows are back to `pending` with a timeout that has
  # passed, so the poller finds them. It must record what TigerBeetle did.

  @api
  Scenario: The poller records a PB deposit TigerBeetle posted as posted
    Given a "health" account exists for holder "hx-s13-max" with origin IFSC "HDFC0093013" and account number "9093013001"
    When I create a pending deposit of 2000 from IFSC "HDFC0093013" account "9093013001" with timeout 120 seconds
    And I attempt to post the pending deposit
    Then the response is successful
    When the deposit hold's rows are put back to pending with timeout 1 second
    And I wait 3 seconds for the timeout poller
    Then the deposit hold has 1 row, all "posted"
    And the self contribution should be 2000
    And the pending self should be 0

  @api
  Scenario: The poller records a transfer TigerBeetle posted as posted
    Given a normal account exists for holder "hx-s14-ned"
    And the normal account has balance 5000
    And a "health" account exists for holder "hx-s14-ned" with origin IFSC "HDFC0093014" and account number "9093014001"
    When I create a pending transfer of 1500 paisa from the normal account to the PB account with timeout 120
    And I post the pending transfer
    Then the transfer status field is "posted"
    When the transfer hold's rows are put back to pending with timeout 1 second
    And I wait 3 seconds for the timeout poller
    Then the transfer hold has 2 rows, all "posted"
    And the normal account balance is 3500
    And the PB account others-pool balance is 1500

  @api
  Scenario: The poller records a split refund TigerBeetle posted as settled
    Given a "health" account exists for holder "hx-s15-ola" with origin IFSC "HDFC0093015" and account number "9093015001"
    And the account has 30000 in self-pool and 20000 in others-pool
    When I pay 50000 to merchant "HOSP42" with MCC "8062" described as "lost-post-split-refund"
    And I initiate a pending refund of 40000 paisa from the last payment with timeout 120 seconds
    And I post the pending refund
    Then the refund is successful
    When the refund hold's rows are put back to pending with timeout 1 second
    And I wait 3 seconds for the timeout poller
    Then the refund hold has 2 rows, all "settled"
    And the self contribution should be 30000
    And the others contribution should be 10000
```

Run (stack up, `pbx 'just e2e-start'`): `pbx 'PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name "The poller records"'`
Expected: all three FAIL: today's poller writes `voided` from its own clock.

- [ ] **Step 3: Write the failing `posted_status` tests**

Inside `mod tests` of `crates/pba_service/src/domain/transaction.rs`, append:

```rust
    #[test]
    fn payments_and_withdrawals_post_to_settled() {
        assert_eq!(TransactionType::Payment.posted_status(), TransactionStatus::Settled);
        assert_eq!(TransactionType::Withdrawal.posted_status(), TransactionStatus::Settled);
    }

    #[test]
    fn deposits_and_transfers_post_to_posted() {
        assert_eq!(TransactionType::Deposit.posted_status(), TransactionStatus::Posted);
        assert_eq!(TransactionType::Transfer.posted_status(), TransactionStatus::Posted);
    }
```

Run: `pbx 'cargo test -p pba-service --bin pba-service domain::transaction'`
Expected: compile error, `no method named posted_status`.

- [ ] **Step 4: Add `posted_status`**

In `impl TransactionType` (after `from_str`, line 30), add:

```rust
    /// The status a posted hold of this type takes: `settled` for payments
    /// (and payment refunds, which are payment rows) and withdrawals,
    /// `posted` for deposits and transfers (both legs, and reversals).
    pub fn posted_status(self) -> TransactionStatus {
        match self {
            Self::Payment | Self::Withdrawal => TransactionStatus::Settled,
            Self::Deposit | Self::Transfer => TransactionStatus::Posted,
        }
    }
```

Run: `pbx 'cargo test -p pba-service --bin pba-service domain::transaction'`
Expected: all pass.

- [ ] **Step 5: Lock a hold's rows for the poller**

In `crates/pba_service/src/repository/transaction_repo.rs`, after `find_timed_out_pending` (ends line 621), add:

```rust
    /// Locks every row of the hold `id` belongs to: the rows sharing
    /// `correlation_id`, or the row alone when it has none. Rows another
    /// transaction holds are skipped (`SKIP LOCKED`); if any is, returns
    /// `None`, and the caller should leave the hold for now. Only refund
    /// post and void lock their rows, so this sees a refund request in
    /// flight, not a deposit or transfer one. Returns the rows whatever
    /// their status.
    pub async fn lock_pending_group_in_tx(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        id: Uuid,
        correlation_id: Option<Uuid>,
    ) -> Result<Option<Vec<TransactionRecord>>, AppError> {
        let (filter, key) = match correlation_id {
            Some(correlation_id) => ("correlation_id = $1", correlation_id),
            None => ("id = $1", id),
        };
        let total: i64 =
            sqlx::query_scalar(&format!("SELECT COUNT(*) FROM transactions WHERE {filter}"))
                .bind(key)
                .fetch_one(tx.as_mut())
                .await?;
        let rows = sqlx::query_as::<_, TransactionRow>(&format!(
            r#"
            SELECT id, account_id, account_kind, type, status, amount, pool, direction,
                   source_ifsc, source_account, gateway_ref, timeout_seconds,
                   merchant_id, merchant_mcc, description, funding_type,
                   tb_transfer_id::text as tb_transfer_id, idempotency_key, correlation_id,
                   reverses_transaction_id, created_at, updated_at
            FROM transactions
            WHERE {filter}
            ORDER BY created_at ASC, id ASC
            FOR UPDATE SKIP LOCKED
            "#
        ))
        .bind(key)
        .fetch_all(tx.as_mut())
        .await?;
        if rows.len() as i64 != total {
            return Ok(None);
        }
        Ok(Some(rows.into_iter().map(|r| r.into_domain()).collect()))
    }
```

Delete `void_if_pending` and `void_pending_by_correlation` (lines 247-279, with their doc comments): nothing uses them after Step 7.

- [ ] **Step 6: Write the failing poller tests**

Replace the whole of `crates/pba_service/src/service/pending_timeout.rs` with the module below. `distinct_holds` and `plan_expiry` are `todo!()` for now.

```rust
//! The timeout poller: expires holds whose timeout has passed.
//!
//! TigerBeetle times holds out on its own. Each cycle the poller finds the
//! pending rows whose timeout has passed, voids their holds through
//! TigerBeetle (`LedgerRepo::resolve_holds`) and writes what TigerBeetle
//! reports:
//! - expired, voided now or already voided → `voided`;
//! - already posted → the posted status (`posted`, or `settled` for payment,
//!   refund and withdrawal rows). TigerBeetle posted the hold and PG doesn't
//!   say so yet: either the PG write of the post was lost, or a post request
//!   is still writing it. Logged at `warn`; the rows end right either way.
//!
//! Only refund post and void lock their rows, so only a refund request
//! makes the poller leave a hold for the next cycle (`SKIP LOCKED`). Deposit
//! and transfer post and void write their rows without a lock: the poller
//! can void such a hold through TigerBeetle while a request is posting it,
//! hear "already posted", and write what the request is about to write.
//!
//! While TigerBeetle can't be reached the rows stay `pending`, and the next
//! cycle tries again. The poller makes no account-status check: an expiry is
//! TigerBeetle's decision.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use crate::domain::transaction::{TransactionRecord, TransactionStatus};
use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::hold::{plan_hold_update, HoldAction, HoldResolution};

pub async fn run_pending_timeout_poller(
    transaction_repo: Arc<TransactionRepo>,
    ledger_repo: Arc<LedgerRepo>,
    poll_interval_seconds: u64,
) {
    let interval = Duration::from_secs(poll_interval_seconds);
    tracing::info!(
        poll_interval_seconds,
        "Starting pending-transaction timeout poller"
    );
    loop {
        tokio::time::sleep(interval).await;
        if let Err(e) = expire_timed_out_holds(&transaction_repo, &ledger_repo).await {
            tracing::error!(error = %e, "Failed to query timed-out pending transactions");
        }
    }
}

/// One cycle: every timed-out hold once (a hold's rows share a correlation_id).
async fn expire_timed_out_holds(
    transactions: &TransactionRepo,
    ledger: &LedgerRepo,
) -> Result<(), AppError> {
    let timed_out = transactions.find_timed_out_pending().await?;
    let mut seen = HashSet::new();
    for row in timed_out {
        let hold = row.correlation_id.unwrap_or(row.id);
        if !seen.insert(hold) {
            continue;
        }
        if let Err(e) = expire_hold(transactions, ledger, &row).await {
            tracing::error!(
                hold = %hold,
                error = %e,
                "Failed to expire a timed-out hold; its rows stay pending until the next cycle"
            );
        }
    }
    Ok(())
}

/// Expires the hold `row` belongs to: locks its rows, voids its TigerBeetle
/// transfers and writes what TigerBeetle reports, in one PG transaction. Leaves
/// the rows alone when a refund request holds them or nothing is pending any
/// more.
/// When TigerBeetle can't be reached the error is returned and the transaction
/// rolls back, so the rows stay `pending`.
async fn expire_hold(
    transactions: &TransactionRepo,
    ledger: &LedgerRepo,
    row: &TransactionRecord,
) -> Result<(), AppError> {
    let mut tx = transactions.pool().begin().await?;
    let Some(group) = transactions
        .lock_pending_group_in_tx(&mut tx, row.id, row.correlation_id)
        .await?
    else {
        tracing::debug!(transaction_id = %row.id, "Timed-out hold is held by a refund request; next cycle");
        return Ok(());
    };
    let pending: Vec<TransactionRecord> = group
        .into_iter()
        .filter(|r| r.status == TransactionStatus::Pending)
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    let holds = distinct_holds(&pending);
    let resolutions = ledger.resolve_holds(&holds, HoldAction::Void).await?;
    let answers: HashMap<u128, HoldResolution> = holds.into_iter().zip(resolutions).collect();
    record_expiry(transactions, &mut tx, &plan_expiry(&pending, &answers)).await?;
    tx.commit().await?;
    Ok(())
}

/// Writes the planned status to each row of a timed-out hold, in `tx`.
async fn record_expiry(
    transactions: &TransactionRepo,
    tx: &mut PgTransaction<'_, Postgres>,
    writes: &[ExpiryWrite],
) -> Result<(), AppError> {
    for write in writes {
        transactions
            .update_status_in_tx(tx, write.row_id, write.status)
            .await?;
        match write.reason {
            ExpiryReason::NoTigerBeetleTransfer => tracing::warn!(
                transaction_id = %write.row_id,
                "Timed-out pending row has no TigerBeetle transfer; voided"
            ),
            ExpiryReason::TimedOut => tracing::warn!(
                transaction_id = %write.row_id,
                "Pending transaction timed out and voided"
            ),
            ExpiryReason::FoundPosted => tracing::warn!(
                transaction_id = %write.row_id,
                status = write.status.as_str(),
                "TigerBeetle had posted a timed-out hold that PG had as pending; recorded it as posted. \
                 Either the PG write of the post was lost, or a post request was still writing it"
            ),
        }
    }
    Ok(())
}

/// The distinct TigerBeetle transfers behind `rows`, in row order, leaving
/// out rows that have none (id 0). A transfer's two rows share one; a split
/// refund's rows have one each.
fn distinct_holds(rows: &[TransactionRecord]) -> Vec<u128> {
    todo!()
}

/// Why the poller writes a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpiryReason {
    /// The row has no TigerBeetle transfer, so it is voided in PG alone.
    NoTigerBeetleTransfer,
    /// TigerBeetle expired or voided the hold.
    TimedOut,
    /// TigerBeetle had posted the hold: a lost PG write is being repaired,
    /// or a post request in flight is being overtaken.
    FoundPosted,
}

/// What the poller writes to one row of a timed-out hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExpiryWrite {
    row_id: Uuid,
    status: TransactionStatus,
    reason: ExpiryReason,
}

/// Pure: what the poller writes to each pending row of a timed-out hold.
/// `answers` holds TigerBeetle's answer to voiding each of the hold's
/// transfers; each row takes its own transfer's answer, in its own posted
/// status.
///
/// A row with no TigerBeetle transfer is voided in PG alone: it can't be
/// posted through the API, and a transfer made without its id being recorded
/// expires in TigerBeetle on its own.
fn plan_expiry(
    rows: &[TransactionRecord],
    answers: &HashMap<u128, HoldResolution>,
) -> Vec<ExpiryWrite> {
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::account_kind::AccountKind;
    use crate::domain::transaction::TransactionStatus::{Posted, Settled, Voided};
    use crate::domain::transaction::{TransactionDirection, TransactionType};
    use crate::service::hold::HoldResolution::{AlreadyApplied, Applied, Expired, Opposite};

    fn pending(transaction_type: TransactionType, tb_transfer_id: u128) -> TransactionRecord {
        TransactionRecord {
            id: Uuid::now_v7(),
            account_id: Uuid::now_v7(),
            account_kind: AccountKind::Pb,
            transaction_type,
            status: TransactionStatus::Pending,
            amount: 100,
            pool: None,
            direction: TransactionDirection::Inbound,
            source_ifsc: None,
            source_account: None,
            gateway_ref: None,
            timeout_seconds: Some(1),
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: None,
            tb_transfer_id,
            idempotency_key: None,
            correlation_id: None,
            reverses_transaction_id: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    fn statuses(writes: &[ExpiryWrite]) -> Vec<TransactionStatus> {
        writes.iter().map(|w| w.status).collect()
    }

    #[test]
    fn a_transfer_s_two_rows_share_one_hold() {
        let rows = [
            pending(TransactionType::Transfer, 7),
            pending(TransactionType::Deposit, 7),
        ];
        assert_eq!(distinct_holds(&rows), vec![7]);
    }

    #[test]
    fn a_split_refund_has_one_hold_per_row() {
        let rows = [
            pending(TransactionType::Payment, 7),
            pending(TransactionType::Payment, 8),
        ];
        assert_eq!(distinct_holds(&rows), vec![7, 8]);
    }

    #[test]
    fn a_row_without_a_tigerbeetle_transfer_is_not_sent_to_tigerbeetle() {
        let rows = [
            pending(TransactionType::Deposit, 0),
            pending(TransactionType::Payment, 7),
        ];
        assert_eq!(distinct_holds(&rows), vec![7]);
    }

    #[test]
    fn a_row_without_a_tigerbeetle_transfer_is_voided_in_pg_alone() {
        let untracked = pending(TransactionType::Deposit, 0);
        let tracked = pending(TransactionType::Payment, 7);
        let writes = plan_expiry(
            &[untracked.clone(), tracked.clone()],
            &HashMap::from([(7, Expired)]),
        );
        assert_eq!(
            writes,
            vec![
                ExpiryWrite {
                    row_id: untracked.id,
                    status: Voided,
                    reason: ExpiryReason::NoTigerBeetleTransfer,
                },
                ExpiryWrite {
                    row_id: tracked.id,
                    status: Voided,
                    reason: ExpiryReason::TimedOut,
                },
            ]
        );
    }

    #[test]
    fn an_expired_or_voided_hold_writes_voided() {
        let row = pending(TransactionType::Deposit, 7);
        for resolution in [Expired, Applied, AlreadyApplied] {
            let writes = plan_expiry(
                std::slice::from_ref(&row),
                &HashMap::from([(7, resolution)]),
            );
            assert_eq!(
                writes,
                vec![ExpiryWrite {
                    row_id: row.id,
                    status: Voided,
                    reason: ExpiryReason::TimedOut,
                }]
            );
        }
    }

    #[test]
    fn a_hold_tigerbeetle_posted_writes_each_row_s_posted_status() {
        let rows = [
            pending(TransactionType::Transfer, 7),
            pending(TransactionType::Deposit, 7),
            pending(TransactionType::Payment, 8),
        ];
        let writes = plan_expiry(&rows, &HashMap::from([(7, Opposite), (8, Opposite)]));
        assert_eq!(statuses(&writes), vec![Posted, Posted, Settled]);
        assert!(writes.iter().all(|w| w.reason == ExpiryReason::FoundPosted));
    }

    #[test]
    fn each_row_takes_its_own_hold_s_answer() {
        let rows = [
            pending(TransactionType::Payment, 7),
            pending(TransactionType::Payment, 8),
        ];
        let writes = plan_expiry(&rows, &HashMap::from([(7, Opposite), (8, Expired)]));
        assert_eq!(statuses(&writes), vec![Settled, Voided]);
    }
}
```

Run: `pbx 'cargo test -p pba-service --bin pba-service pending_timeout'`
Expected: compile error in `main.rs` (the poller now takes the `LedgerRepo`). Fix it first:

In `crates/pba_service/src/main.rs`, replace lines 305-309:

```rust
    tokio::spawn(service::pending_timeout::run_pending_timeout_poller(
        Arc::clone(&transaction_repo),
        config.pending_poller_interval_seconds,
    ));
```

with:

```rust
    tokio::spawn(service::pending_timeout::run_pending_timeout_poller(
        Arc::clone(&transaction_repo),
        Arc::clone(&state.ledger_repo),
        config.pending_poller_interval_seconds,
    ));
```

Run again: `pbx 'cargo test -p pba-service --bin pba-service pending_timeout'`
Expected: 7 tests panic with `not yet implemented`.

- [ ] **Step 7: Implement the pure functions**

```rust
fn distinct_holds(rows: &[TransactionRecord]) -> Vec<u128> {
    let mut seen = HashSet::new();
    rows.iter()
        .map(|row| row.tb_transfer_id)
        .filter(|&hold| hold != 0 && seen.insert(hold))
        .collect()
}
```

```rust
fn plan_expiry(
    rows: &[TransactionRecord],
    answers: &HashMap<u128, HoldResolution>,
) -> Vec<ExpiryWrite> {
    rows.iter()
        .filter_map(|row| {
            if row.tb_transfer_id == 0 {
                return Some(ExpiryWrite {
                    row_id: row.id,
                    status: TransactionStatus::Voided,
                    reason: ExpiryReason::NoTigerBeetleTransfer,
                });
            }
            let resolution = *answers.get(&row.tb_transfer_id)?;
            let update = plan_hold_update(
                HoldAction::Void,
                resolution,
                row.transaction_type.posted_status(),
            );
            let reason = match resolution {
                HoldResolution::Opposite => ExpiryReason::FoundPosted,
                _ => ExpiryReason::TimedOut,
            };
            Some(ExpiryWrite {
                row_id: row.id,
                status: update.row_status,
                reason,
            })
        })
        .collect()
}
```

Run: `pbx 'cargo test -p pba-service --bin pba-service pending_timeout'`
Expected: 7 passed.

- [ ] **Step 8: Update the hold module doc and the README**

In `crates/pba_service/src/service/hold.rs`, replace the module-doc paragraph at lines 21-25 ("`check_row` trusts a final PG status, … while TigerBeetle has it posted.") with:

```rust
//! `check_row` trusts a final PG status, so PG and TigerBeetle agree afterwards
//! for every row the helpers send to TigerBeetle. The timeout poller voids
//! timed-out holds through `LedgerRepo::resolve_holds` and writes what
//! TigerBeetle reports, so a hold TigerBeetle posted is recorded as posted
//! even when the PG write of the post was lost.
```

In `README.md`, in the **Holds** list, after the line Task 1 added, add:

```markdown
- When a hold times out, the service voids it through TigerBeetle and records what TigerBeetle reports. While TigerBeetle can't be reached the hold stays `pending`.
```

- [ ] **Step 9: Run the tests**

Run: `pbx 'cargo test -p pba-service --bin pba-service && just lint'`
Expected: all pass; lint clean.

Restart: `pbx 'just e2e-stop && just e2e-start'`.
Run: `pbx 'PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name "poller|expired|[Pp]ending|timeout"'`
Expected: all pass: the three new scenarios, every PR 1 expiry scenario (the poller now records `voided` from TigerBeetle's "expired"), and the two-phase refund and reversal timeout scenarios.

Then: `pbx 'just e2e-stop && just api-e2e'`
Expected: the whole suite passes.

- [ ] **Step 10: Commit**

```bash
git add crates/pba_service/src/domain/transaction.rs \
        crates/pba_service/src/repository/transaction_repo.rs \
        crates/pba_service/src/service/pending_timeout.rs \
        crates/pba_service/src/service/hold.rs \
        crates/pba_service/src/main.rs \
        crates/pba_service/tests/steps/hold_steps.rs \
        crates/pba_service/tests/features/hold_expiry.feature \
        README.md
git commit -m "fix(service): the timeout poller records what TigerBeetle reports"
```

---

### Task 3: Available balance (B)

Three commits: the feature (service, model, scenarios that use existing steps), the regenerated SDK, then the steps that read the new balance fields through the SDK. The last ones can't compile before the SDK is regenerated, so they get their own commit.

**Files:**
- Modify: `crates/pba_service/src/domain/pool.rs` (whole file)
- Modify: `crates/pba_service/src/repository/ledger_repo.rs` (`SingleBalance` lines 35-40; `get_balance` lines 166-204; `get_single_balance` lines 537-559; tests)
- Modify: `crates/pba_service/src/service/pb_payment_service.rs:135-142, 249-257`, `pb_withdrawal_service.rs:63-73`, `normal_withdrawal_service.rs:56-65`, `transfer_service.rs:134-143, 611-626`
- Modify: `crates/pba_service/src/api/dto.rs:56-64, 309-314`, `api/handlers/pb.rs:87-105`, `api/handlers/normal.rs:67-81`
- Modify: `model/account.smithy` (`GetPBAccountBalance`, `GetBalance` outputs), `model/normal_account.smithy` (`GetNormalAccountBalance` output)
- Regenerate: `crates/pba_client/`, `crates/pba_service/src/api/openapi.json`
- Modify: `crates/pba_service/tests/features/payments.feature`, `normal_account_lifecycle.feature`, `accounts.feature`; `tests/steps/deposit_steps.rs`, `tests/steps/normal_account_steps.rs`; `README.md`

- [ ] **Step 1: Write the failing scenarios (existing steps only)**

Append to `crates/pba_service/tests/features/payments.feature`:

```gherkin

  @api
  Scenario: A payment larger than the others pool's available amount takes the rest from self
    Given a normal account exists for holder "av-ben-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "av-ben-01" with origin IFSC "HDFC0095002" and account number "9095002001"
    And the account has 4000 in self-pool and 0 in others-pool
    When I transfer 3000 paisa from the normal account to the PB account
    And I initiate a pending reversal of 2000 paisa on the last transfer
    And I pay 2000 to merchant "HOSP50" with MCC "8062" described as "split-around-a-hold"
    Then 1000 should come from others-pool
    And 1000 should come from self-pool
```

Append to `crates/pba_service/tests/features/normal_account_lifecycle.feature`:

```gherkin

  @api
  Scenario: A withdrawal over the available balance is refused with the available amount
    Given a normal account exists for holder "av-dan-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "av-dan-01" with origin IFSC "HDFC0095004" and account number "9095004001"
    When I initiate a pending transfer of 4000 paisa from the normal account to the PB account
    And I withdraw 2000 paisa from the normal account
    Then the withdrawal fails with "InsufficientFunds"
    And the error message contains "available 1000"
    And the normal account balance is 5000
```

Append to `crates/pba_service/tests/features/accounts.feature`:

```gherkin

  @api
  Scenario: A reversal refused for a short others pool reports what is available
    Given a normal account exists for holder "av-eve-01"
    And the normal account has balance 6000
    And a "health" account exists for holder "av-eve-01" with origin IFSC "HDFC0095005" and account number "9095005001"
    When I transfer 2000 paisa from the normal account to the PB account
    And I initiate a pending reversal of 2000 paisa on the last transfer
    And I transfer 2000 paisa from the normal account to the PB account
    And I pay 1500 to merchant "HOSP51" with MCC "8062" described as "short-others-pool"
    And I attempt to reverse 2000 paisa from the transfer
    Then the reversal fails with "InsufficientFunds"
    And the reversal available balance is 500
```

Run (stack up): `pbx 'PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name "available"'`
Expected: all three FAIL:
- the payment panics: the split takes 2000 from the others pool by its posted balance, and TigerBeetle refuses it three times;
- the withdrawal's message is "Transfer exceeds available balance", with no `available 1000`;
- the reversal reports `available 2500` (posted) instead of 500.

- [ ] **Step 2: Write the failing pool tests**

Replace the whole of `crates/pba_service/src/domain/pool.rs` with the new tests and the old structs for now; the tests use fields that don't exist yet:

```rust
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum PoolType {
    SelfContribution,
    OthersContribution,
}

/// Represents the balance of both pools in an account.
#[derive(Debug, Clone, Serialize)]
pub struct PoolBalance {
    pub self_contribution: u64,
    pub others_contribution: u64,
    pub pending_self: u64,
    pub pending_others: u64,
}

impl PoolBalance {
    pub fn total(&self) -> u64 {
        self.self_contribution + self.others_contribution
    }
}

/// Determines the debit split across pools for a payment.
/// Others-contribution is used first, then self-contribution.
#[derive(Debug, Clone)]
pub struct PaymentSplit {
    pub from_others: u64,
    pub from_self: u64,
}

impl PaymentSplit {
    /// Calculate the payment split given pool balances and the requested amount.
    /// Returns `None` if total balance is insufficient.
    pub fn calculate(balance: &PoolBalance, amount: u64) -> Option<Self> {
        if balance.total() < amount {
            return None;
        }

        if balance.others_contribution >= amount {
            Some(Self {
                from_others: amount,
                from_self: 0,
            })
        } else {
            Some(Self {
                from_others: balance.others_contribution,
                from_self: amount - balance.others_contribution,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn posted(self_contribution: u64, others_contribution: u64) -> PoolBalance {
        PoolBalance {
            self_contribution,
            others_contribution,
            ..Default::default()
        }
    }

    #[test]
    fn payment_split_others_sufficient() {
        let split = PaymentSplit::calculate(&posted(1000, 5000), 3000).unwrap();
        assert_eq!(split.from_others, 3000);
        assert_eq!(split.from_self, 0);
    }

    #[test]
    fn payment_split_mixed() {
        let split = PaymentSplit::calculate(&posted(3000, 2000), 4000).unwrap();
        assert_eq!(split.from_others, 2000);
        assert_eq!(split.from_self, 2000);
    }

    #[test]
    fn payment_split_self_only() {
        let split = PaymentSplit::calculate(&posted(5000, 0), 3000).unwrap();
        assert_eq!(split.from_others, 0);
        assert_eq!(split.from_self, 3000);
    }

    #[test]
    fn payment_split_insufficient() {
        assert!(PaymentSplit::calculate(&posted(1000, 1000), 3000).is_none());
    }

    #[test]
    fn available_is_posted_minus_pending_debits() {
        let balance = PoolBalance {
            pending_debits_self: 500,
            pending_debits_others: 1500,
            ..posted(3000, 2000)
        };
        assert_eq!(balance.available_self(), 2500);
        assert_eq!(balance.available_others(), 500);
        assert_eq!(balance.available_total(), 3000);
    }

    #[test]
    fn available_is_never_negative() {
        let balance = PoolBalance {
            pending_debits_others: 1500,
            ..posted(0, 1000)
        };
        assert_eq!(balance.available_others(), 0);
    }

    #[test]
    fn payment_split_takes_from_self_what_a_hold_reserves_on_others() {
        let balance = PoolBalance {
            pending_debits_others: 2000,
            ..posted(4000, 3000)
        };
        let split = PaymentSplit::calculate(&balance, 2000).unwrap();
        assert_eq!(split.from_others, 1000);
        assert_eq!(split.from_self, 1000);
    }

    #[test]
    fn payment_split_counts_holds_when_checking_the_total() {
        let balance = PoolBalance {
            pending_debits_self: 500,
            ..posted(1000, 1000)
        };
        assert!(PaymentSplit::calculate(&balance, 2000).is_none());
    }
}
```

Run: `pbx 'cargo test -p pba-service --bin pba-service domain::pool'`
Expected: compile errors: no `Default` for `PoolBalance`, no field `pending_debits_self`, no method `available_self`.

- [ ] **Step 3: Implement available balance in the domain**

In `pool.rs`, replace `PoolBalance`, its `impl` and `PaymentSplit::calculate` with:

```rust
/// The balances of both pools of an account, from TigerBeetle.
#[derive(Debug, Clone, Default, Serialize)]
pub struct PoolBalance {
    /// Posted credits minus posted debits.
    pub self_contribution: u64,
    pub others_contribution: u64,
    /// Pending credits: holds that will bring money in.
    pub pending_self: u64,
    pub pending_others: u64,
    /// Pending debits: holds that will take money out.
    pub pending_debits_self: u64,
    pub pending_debits_others: u64,
}

impl PoolBalance {
    pub fn total(&self) -> u64 {
        self.self_contribution + self.others_contribution
    }

    /// Self-pool money that can be spent now: posted minus pending debits.
    pub fn available_self(&self) -> u64 {
        self.self_contribution
            .saturating_sub(self.pending_debits_self)
    }

    /// Others-pool money that can be spent now: posted minus pending debits.
    pub fn available_others(&self) -> u64 {
        self.others_contribution
            .saturating_sub(self.pending_debits_others)
    }

    pub fn available_total(&self) -> u64 {
        self.available_self() + self.available_others()
    }
}
```

```rust
impl PaymentSplit {
    /// Splits a payment across the pools by what each can spend now: the
    /// others pool first, the rest from self. `None` if the available total
    /// is short.
    pub fn calculate(balance: &PoolBalance, amount: u64) -> Option<Self> {
        if balance.available_total() < amount {
            return None;
        }
        let others = balance.available_others();
        if others >= amount {
            Some(Self {
                from_others: amount,
                from_self: 0,
            })
        } else {
            Some(Self {
                from_others: others,
                from_self: amount - others,
            })
        }
    }
}
```

Run: `pbx 'cargo test -p pba-service --bin pba-service domain::pool'`
Expected: 8 passed. (`cargo build` fails until Step 4 fills the new fields in `get_balance`.)

- [ ] **Step 4: Read pending debits from TigerBeetle**

In `crates/pba_service/src/repository/ledger_repo.rs`:

1. Replace `SingleBalance` (lines 35-40) with:
   ```rust
   /// One TigerBeetle account's balance.
   #[allow(dead_code)]
   #[derive(Debug, Clone, Copy, Default)]
   pub struct SingleBalance {
       /// Posted credits minus posted debits.
       pub posted: u64,
       /// Pending credits.
       pub pending: u64,
       /// Pending debits: holds that will take money out.
       pub pending_debits: u64,
   }

   impl SingleBalance {
       /// Money that can be spent now: posted minus pending debits.
       pub fn available(&self) -> u64 {
           self.posted.saturating_sub(self.pending_debits)
       }
   }

   /// A TigerBeetle amount as `u64`, saturating.
   fn to_u64(amount: u128) -> u64 {
       u64::try_from(amount).unwrap_or(u64::MAX)
   }
   ```
2. Replace the body of `get_balance` (lines 171-203, from `let accounts = …` to the closing `})`) with:
   ```rust
           let accounts = self
               .client
               .lookup_accounts(vec![self_id, others_id])
               .await
               .map_err(|e| AppError::TigerBeetleError(format!("lookup_accounts failed: {e:?}")))?;

           let mut balance = PoolBalance::default();
           for account in &accounts {
               let posted = to_u64(
                   account
                       .credits_posted()
                       .saturating_sub(account.debits_posted()),
               );
               let pending = to_u64(account.credits_pending());
               let pending_debits = to_u64(account.debits_pending());
               if account.id() == self_id {
                   balance.self_contribution = posted;
                   balance.pending_self = pending;
                   balance.pending_debits_self = pending_debits;
               } else if account.id() == others_id {
                   balance.others_contribution = posted;
                   balance.pending_others = pending;
                   balance.pending_debits_others = pending_debits;
               }
           }
           Ok(balance)
   ```
3. Replace the body of `get_single_balance` (lines 539-558) with:
   ```rust
           let accounts = self
               .client
               .lookup_accounts(vec![tb_account_id])
               .await
               .map_err(|e| AppError::TigerBeetleError(format!("lookup_accounts failed: {e:?}")))?;

           Ok(accounts
               .iter()
               .find(|account| account.id() == tb_account_id)
               .map(|account| SingleBalance {
                   posted: to_u64(
                       account
                           .credits_posted()
                           .saturating_sub(account.debits_posted()),
                   ),
                   pending: to_u64(account.credits_pending()),
                   pending_debits: to_u64(account.debits_pending()),
               })
               .unwrap_or_default())
   ```
4. Append a test module:
   ```rust
   #[cfg(test)]
   mod single_balance_tests {
       use super::*;

       #[test]
       fn available_is_posted_minus_pending_debits_and_never_negative() {
           let balance = SingleBalance { posted: 5000, pending: 700, pending_debits: 4000 };
           assert_eq!(balance.available(), 1000);
           let overdrawn = SingleBalance { posted: 100, pending: 0, pending_debits: 500 };
           assert_eq!(overdrawn.available(), 0);
       }
   }
   ```

In `crates/pba_service/src/service/transfer_service.rs` lines 616-621, replace:

```rust
                    .await
                    .unwrap_or(crate::repository::ledger_repo::SingleBalance {
                        posted: 0,
                        pending: 0,
                    });
```

with:

```rust
                    .await
                    .unwrap_or_default();
```

Run: `pbx 'cargo build -p pba-service && cargo test -p pba-service --bin pba-service'`
Expected: builds; all pass.

- [ ] **Step 5: Use the available balance in the services**

1. `pb_payment_service.rs` lines 138-141 and 254-257: replace `available: balance.total(),` with `available: balance.available_total(),` (both places).
2. `pb_withdrawal_service.rs` lines 68-73, replace:
   ```rust
           if balance.self_contribution < amount {
               return Err(AppError::InsufficientFunds {
                   requested: amount,
                   available: balance.self_contribution,
               });
           }
   ```
   with:
   ```rust
           if balance.available_self() < amount {
               return Err(AppError::InsufficientFunds {
                   requested: amount,
                   available: balance.available_self(),
               });
           }
   ```
3. `normal_withdrawal_service.rs` lines 60-65 and `transfer_service.rs` lines 138-143 (the pre-check in `transfer`), replace:
   ```rust
           if balance.posted < amount {
               return Err(AppError::InsufficientFunds {
                   requested: amount,
                   available: balance.posted,
               });
           }
   ```
   with (indentation as found):
   ```rust
           if balance.available() < amount {
               return Err(AppError::InsufficientFunds {
                   requested: amount,
                   available: balance.available(),
               });
           }
   ```
4. `transfer_service.rs`, the `Err(AppError::ExceedsBalance)` arm of `reverse_transfer` (lines 611-626): replace `available: balance.posted,` with `available: balance.available(),`.

Restart: `pbx 'just e2e-stop && just e2e-start'`.
Run: `pbx 'PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name "available"'`
Expected: the three scenarios from Step 1 pass.

- [ ] **Step 6: Return the new fields**

In `crates/pba_service/src/api/dto.rs`, replace `BalanceResponse` (lines 56-64) with:

```rust
#[derive(Debug, Serialize)]
pub struct BalanceResponse {
    pub account_id: Uuid,
    pub self_contribution: u64,
    pub others_contribution: u64,
    pub total: u64,
    pub pending_self: u64,
    pub pending_others: u64,
    pub pending_debits_self: u64,
    pub pending_debits_others: u64,
    pub available_self: u64,
    pub available_others: u64,
    pub available_total: u64,
}
```

and `NormalAccountBalanceResponse` (lines 309-314) with:

```rust
#[derive(Debug, Serialize)]
pub struct NormalAccountBalanceResponse {
    pub account_id: Uuid,
    pub balance: u64,
    pub pending: u64,
    pub pending_debits: u64,
    pub available: u64,
}
```

In `crates/pba_service/src/api/handlers/pb.rs` `get_balance` (lines 97-104), replace the `BalanceResponse { … }` literal with:

```rust
    Ok(Json(BalanceResponse {
        account_id,
        self_contribution: balance.self_contribution,
        others_contribution: balance.others_contribution,
        total: balance.total(),
        pending_self: balance.pending_self,
        pending_others: balance.pending_others,
        pending_debits_self: balance.pending_debits_self,
        pending_debits_others: balance.pending_debits_others,
        available_self: balance.available_self(),
        available_others: balance.available_others(),
        available_total: balance.available_total(),
    }))
```

In `crates/pba_service/src/api/handlers/normal.rs` `get_normal_account_balance` (lines 76-80):

```rust
    Ok(Json(NormalAccountBalanceResponse {
        account_id: id,
        balance: balance.posted,
        pending: balance.pending,
        pending_debits: balance.pending_debits,
        available: balance.available(),
    }))
```

- [ ] **Step 7: Add the fields to the model**

In `model/account.smithy`, in the `output` of both `GetPBAccountBalance` and `GetBalance`, after `pending_others: Money`, add:

```smithy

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
```

In `model/normal_account.smithy`, `GetNormalAccountBalance` output, after `pending: Money`, add:

```smithy

        /// Pending debits: holds that will take money out.
        @required
        pending_debits: Money

        /// Money that can be spent now: balance minus pending debits.
        @required
        available: Money
```

Run (host, repo root): `just smithy-validate`
Expected: no errors.

Run (host): `just smithy-build`, then delete the orphan file if it appears (see Commands).

Run: `pbx 'cargo build -p pba-service --all-targets'`
Expected: builds.

- [ ] **Step 8: Update the README**

In `README.md`, replace the row:

```markdown
| `GET` | `/accounts/{id}/balance` | Get pool balances |
```

with:

```markdown
| `GET` | `/accounts/{id}/balance` | Get pool balances: posted, pending credits and debits, and available (posted minus pending debits) |
```

- [ ] **Step 9: Run everything and commit the feature and the SDK**

Run: `pbx 'just fmt && just lint && cargo test -p pba-service --bin pba-service'`, then `pbx 'just e2e-stop && just api-e2e'`.
Expected: all green.

```bash
git add crates/pba_service/src/domain/pool.rs \
        crates/pba_service/src/repository/ledger_repo.rs \
        crates/pba_service/src/service/pb_payment_service.rs \
        crates/pba_service/src/service/pb_withdrawal_service.rs \
        crates/pba_service/src/service/normal_withdrawal_service.rs \
        crates/pba_service/src/service/transfer_service.rs \
        crates/pba_service/src/api/dto.rs \
        crates/pba_service/src/api/handlers/pb.rs \
        crates/pba_service/src/api/handlers/normal.rs \
        crates/pba_service/tests/features/payments.feature \
        crates/pba_service/tests/features/normal_account_lifecycle.feature \
        crates/pba_service/tests/features/accounts.feature \
        model/account.smithy model/normal_account.smithy \
        README.md
git commit -m "feat(ledger): available balance"
git add crates/pba_client crates/pba_service/src/api/openapi.json
git commit -m "chore(sdk): regenerate pba_client"
```

- [ ] **Step 10: Add the balance-field steps and scenarios**

In `crates/pba_service/tests/steps/deposit_steps.rs`, after `pending_others_should_be`, add:

```rust
#[then(regex = r"^the pending debits from (self|others) should be (\d+)$")]
async fn pending_debits_should_be(world: &mut PbaWorld, pool: String, expected: i64) {
    let account_id = world.account_id.as_ref().expect("No account ID");
    let balance = world
        .client
        .get_balance()
        .account_id(account_id)
        .send()
        .await
        .expect("Failed to get balance");
    let actual = match pool.as_str() {
        "self" => balance.pending_debits_self(),
        _ => balance.pending_debits_others(),
    };
    assert_eq!(actual, expected, "Pending debits from {pool} mismatch");
}

#[then(regex = r"^the available (self|others|total) should be (\d+)$")]
async fn available_should_be(world: &mut PbaWorld, which: String, expected: i64) {
    let account_id = world.account_id.as_ref().expect("No account ID");
    let balance = world
        .client
        .get_balance()
        .account_id(account_id)
        .send()
        .await
        .expect("Failed to get balance");
    let actual = match which.as_str() {
        "self" => balance.available_self(),
        "others" => balance.available_others(),
        _ => balance.available_total(),
    };
    assert_eq!(actual, expected, "Available {which} mismatch");
}
```

In `crates/pba_service/tests/steps/normal_account_steps.rs`, after `normal_balance_eq`, add:

```rust
#[then(regex = r#"^the normal account pending debits are (\d+)$"#)]
async fn normal_pending_debits_eq(world: &mut PbaWorld, expected: i64) {
    let account_id = world
        .last_normal_account_id
        .as_ref()
        .expect("No normal account ID")
        .clone();
    let output = world
        .client
        .get_normal_account_balance()
        .account_id(&account_id)
        .send()
        .await
        .expect("Failed to get normal account balance");
    assert_eq!(output.pending_debits(), expected, "normal account pending debits mismatch");
}

#[then(regex = r#"^the normal account available balance is (\d+)$"#)]
async fn normal_available_eq(world: &mut PbaWorld, expected: i64) {
    let account_id = world
        .last_normal_account_id
        .as_ref()
        .expect("No normal account ID")
        .clone();
    let output = world
        .client
        .get_normal_account_balance()
        .account_id(&account_id)
        .send()
        .await
        .expect("Failed to get normal account balance");
    assert_eq!(output.available(), expected, "normal account available balance mismatch");
}
```

Append to `crates/pba_service/tests/features/accounts.feature`:

```gherkin

  @api
  Scenario: A pending reversal shows as a pending debit and lowers what is available
    Given a normal account exists for holder "av-ann-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "av-ann-01" with origin IFSC "HDFC0095001" and account number "9095001001"
    When I transfer 3000 paisa from the normal account to the PB account
    And I initiate a pending reversal of 1000 paisa on the last transfer
    Then the others contribution should be 3000
    And the pending debits from others should be 1000
    And the pending debits from self should be 0
    And the available others should be 2000
    And the available total should be 2000
```

Append to `crates/pba_service/tests/features/normal_account_lifecycle.feature`:

```gherkin

  @api
  Scenario: A pending transfer out lowers the normal account's available balance
    Given a normal account exists for holder "av-cat-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "av-cat-01" with origin IFSC "HDFC0095003" and account number "9095003001"
    When I initiate a pending transfer of 2000 paisa from the normal account to the PB account
    Then the normal account balance is 5000
    And the normal account pending debits are 2000
    And the normal account available balance is 3000
```

Run: `pbx 'just api-e2e'`
Expected: all pass.

- [ ] **Step 11: Commit the steps**

```bash
git add crates/pba_service/tests/steps/deposit_steps.rs \
        crates/pba_service/tests/steps/normal_account_steps.rs \
        crates/pba_service/tests/features/accounts.feature \
        crates/pba_service/tests/features/normal_account_lifecycle.feature
git commit -m "test(e2e): pending debits and available in balance responses"
```

---

### Task 4: Settling status and per-operation rules (C)

**Files:**
- Modify: `crates/pba_service/src/domain/account.rs` (lines 7-36; tests)
- Modify: the 10 call sites: `pb_deposit_service.rs:78-82`, `normal_deposit_service.rs:59-62`, `pb_payment_service.rs:105-109, 395-399`, `pb_withdrawal_service.rs:57-61`, `normal_withdrawal_service.rs:51-54`, `transfer_service.rs:115-122, 476-488`
- Modify: post/void in `pb_deposit_service.rs:199-240`, `normal_deposit_service.rs:167-203`, `transfer_service.rs:292-331`, `pb_payment_service.rs:636-650`
- Modify: `crates/pba_service/src/api/handlers/pb.rs:76-77` (K7)
- Modify: `model/common.smithy` (`Status`, `HoldOperation`), `model/account.smithy` (`UpdatePBAccountStatus`, `UpdateAccountStatus`)
- Regenerate: `crates/pba_client/`, `openapi.json`
- Create: `crates/pba_service/tests/steps/account_status_steps.rs`, `crates/pba_service/tests/features/account_status.feature`
- Modify: `crates/pba_service/tests/steps/mod.rs`, `crates/pba_service/tests/e2e.rs`, `README.md`

- [ ] **Step 1: Add the World field**

In `crates/pba_service/tests/e2e.rs`, after `last_refund_status: Option<String>,` add:

```rust
    /// A pending normal → PB transfer, kept apart from `last_transfer_id`
    /// (see `steps::account_status_steps`)
    pending_transfer_id: Option<String>,
```

and in `Default`, after `last_refund_status: None,` add `pending_transfer_id: None,`.

- [ ] **Step 2: Write the status steps**

In `crates/pba_service/tests/steps/mod.rs`, add `pub mod account_status_steps;` as the first line.

Create `crates/pba_service/tests/steps/account_status_steps.rs`:

```rust
//! Steps for account status: what each status allows, status changes and
//! closing.

use cucumber::{given, then, when};
use pba_client::types::Status;
use uuid::Uuid;

use super::hold_steps::db;
use crate::{PaymentResult, PbaError, PbaWorld};

/// Origin bank details of the PB accounts these steps create; a deposit from
/// them goes to the self pool.
const ORIGIN_IFSC: &str = "HDFC0096000";
const ORIGIN_ACCOUNT: &str = "9096000001";
/// A merchant the "health" purpose allows.
const MERCHANT_ID: &str = "STATUS01";
const MERCHANT_MCC: &str = "8062";

fn fresh_holder() -> String {
    format!("status-{}", Uuid::now_v7())
}

fn error_of<T, E>(result: Result<T, E>) -> Option<PbaError>
where
    E: pba_client::error::ProvideErrorMetadata + std::fmt::Debug,
{
    result.err().map(|e| crate::pba_error(&e))
}

fn pb_id(world: &PbaWorld) -> String {
    world.account_id.clone().expect("No PB account")
}

fn normal_id(world: &PbaWorld) -> String {
    world
        .last_normal_account_id
        .clone()
        .expect("No normal account")
}

/// A fresh, empty account of its own holder.
#[given(regex = r"^a new (PB|normal) account$")]
async fn new_account(world: &mut PbaWorld, kind: String) {
    let holder = fresh_holder();
    if kind == "PB" {
        let output = world
            .client
            .create_account()
            .holder_id(&holder)
            .purpose_code("health")
            .origin_ifsc(ORIGIN_IFSC)
            .origin_account_number(ORIGIN_ACCOUNT)
            .send()
            .await
            .unwrap_or_else(|e| panic!("Failed to create a PB account: {e:?}"));
        world.account_id = Some(output.id().to_string());
        world.last_account_status = Some(output.status().to_string());
    } else {
        let output = world
            .client
            .create_normal_account()
            .holder_id(&holder)
            .send()
            .await
            .unwrap_or_else(|e| panic!("Failed to create a normal account: {e:?}"));
        world.last_normal_account_id = Some(output.id().to_string());
        world.last_account_status = Some(output.status().to_string());
    }
    world.last_error = None;
}

/// One holder's PB account and normal account, set up so every operation of
/// the status matrix has something to act on:
/// - normal: 10000 deposited, 3000 sent to the PB account (a transfer to
///   reverse), a pending deposit of 700 and a pending transfer of 400;
/// - PB: 5000 in the self pool, the 3000 transfer in the others pool, a
///   payment of 1000 (to refund), a pending deposit of 500 and a pending
///   refund of 200.
#[given("a PB account and a normal account with money, a payment and pending holds")]
async fn status_matrix_accounts(world: &mut PbaWorld) {
    let client = world.client.clone();
    let holder = fresh_holder();

    let normal = client
        .create_normal_account()
        .holder_id(&holder)
        .send()
        .await
        .expect("Failed to create the normal account")
        .id()
        .to_string();
    client
        .deposit_to_normal_account()
        .account_id(&normal)
        .amount(10_000)
        .send()
        .await
        .expect("Failed to fund the normal account");

    let pb = client
        .create_account()
        .holder_id(&holder)
        .purpose_code("health")
        .origin_ifsc(ORIGIN_IFSC)
        .origin_account_number(ORIGIN_ACCOUNT)
        .send()
        .await
        .expect("Failed to create the PB account")
        .id()
        .to_string();
    client
        .deposit()
        .account_id(&pb)
        .source_ifsc(ORIGIN_IFSC)
        .source_account_number(ORIGIN_ACCOUNT)
        .amount(5_000)
        .send()
        .await
        .expect("Failed to fund the self pool");

    let transfer = client
        .transfer_to_pb_account()
        .account_id(&normal)
        .destination_pb_account_id(&pb)
        .amount(3_000)
        .send()
        .await
        .expect("Failed to transfer to the PB account");
    let payment = client
        .make_payment()
        .account_id(&pb)
        .amount(1_000)
        .merchant_mcc(MERCHANT_MCC)
        .merchant_id(MERCHANT_ID)
        .description("status matrix")
        .send()
        .await
        .expect("Failed to pay");

    let pending_deposit = client
        .deposit()
        .account_id(&pb)
        .source_ifsc(ORIGIN_IFSC)
        .source_account_number(ORIGIN_ACCOUNT)
        .amount(500)
        .pending(true)
        .send()
        .await
        .expect("Failed to place a pending deposit");
    let pending_normal_deposit = client
        .deposit_to_normal_account()
        .account_id(&normal)
        .amount(700)
        .pending(true)
        .send()
        .await
        .expect("Failed to place a pending normal deposit");
    let pending_transfer = client
        .transfer_to_pb_account()
        .account_id(&normal)
        .destination_pb_account_id(&pb)
        .amount(400)
        .pending(true)
        .send()
        .await
        .expect("Failed to place a pending transfer");
    let pending_refund = client
        .refund_pb_account_payment()
        .account_id(&pb)
        .payment_id(payment.payment_id())
        .amount(200)
        .pending(true)
        .send()
        .await
        .expect("Failed to place a pending refund");

    world.account_id = Some(pb);
    world.last_normal_account_id = Some(normal);
    world.last_transfer_id = Some(transfer.transfer_id().to_string());
    world.last_payment = Some(PaymentResult {
        payment_id: payment.payment_id().to_string(),
        amount: payment.amount(),
        from_others: payment.from_others(),
        from_self: payment.from_self(),
    });
    world.last_deposit_id = Some(pending_deposit.deposit_id().to_string());
    world.last_normal_deposit_id = Some(pending_normal_deposit.deposit_id().to_string());
    world.pending_transfer_id = Some(pending_transfer.transfer_id().to_string());
    world.last_refund_correlation_id = Some(pending_refund.correlation_id().to_string());
    world.last_error = None;
}

/// Asks the service to change the account's status; the new status or the error.
async fn change_status(world: &PbaWorld, kind: &str, status: &str) -> Result<String, PbaError> {
    if kind == "PB" {
        world
            .client
            .update_account_status()
            .account_id(pb_id(world))
            .status(Status::from(status.to_ascii_uppercase().as_str()))
            .send()
            .await
            .map(|out| out.status().to_string())
            .map_err(|e| crate::pba_error(&e))
    } else {
        world
            .client
            .update_normal_account_status()
            .account_id(normal_id(world))
            .status(status)
            .send()
            .await
            .map(|out| out.status().to_string())
            .map_err(|e| crate::pba_error(&e))
    }
}

#[when(regex = r#"^I set the (PB|normal) account status to "([^"]*)"$"#)]
async fn set_status(world: &mut PbaWorld, kind: String, status: String) {
    let changed = change_status(world, &kind, &status)
        .await
        .unwrap_or_else(|e| panic!("Failed to set the {kind} account status to {status}: {e:?}"));
    world.last_account_status = Some(changed);
    world.last_error = None;
}

#[when(regex = r#"^I try to set the (PB|normal) account status to "([^"]*)"$"#)]
async fn try_set_status(world: &mut PbaWorld, kind: String, status: String) {
    match change_status(world, &kind, &status).await {
        Ok(changed) => {
            world.last_account_status = Some(changed);
            world.last_error = None;
        }
        Err(e) => world.last_error = Some(e),
    }
}

/// Writes an account's status straight to PG, bypassing the service: an
/// account closed before the close rules existed (it may still hold money
/// and holds), or a close whose PG write was lost (`active` in PG while
/// TigerBeetle has the account closed).
#[when(regex = r#"^the (PB|normal) account's status is set to "([^"]*)" directly in the database$"#)]
async fn status_set_in_database(world: &mut PbaWorld, kind: String, status: String) {
    let (table, id) = if kind == "PB" {
        ("pb_accounts", pb_id(world))
    } else {
        ("normal_accounts", normal_id(world))
    };
    let id = Uuid::parse_str(&id).unwrap_or_else(|e| panic!("Bad account id {id:?}: {e}"));
    let sql = format!("UPDATE {table} SET status = $2, updated_at = now() WHERE id = $1");
    let result = sqlx::query(&sql)
        .bind(id)
        .bind(&status)
        .execute(db(world).await)
        .await
        .unwrap_or_else(|e| panic!("Failed to set the {kind} account status: {e}"));
    assert_eq!(result.rows_affected(), 1, "No {kind} account {id}");
}

#[then(regex = r#"^the (PB|normal) account status is "([^"]*)"$"#)]
async fn account_status_is(world: &mut PbaWorld, kind: String, expected: String) {
    let status = if kind == "PB" {
        world
            .client
            .get_account()
            .account_id(pb_id(world))
            .send()
            .await
            .expect("Failed to get the PB account")
            .status()
            .to_string()
    } else {
        world
            .client
            .get_normal_account()
            .account_id(normal_id(world))
            .send()
            .await
            .expect("Failed to get the normal account")
            .status()
            .to_string()
    };
    assert_eq!(status, expected, "{kind} account status mismatch");
}

/// One operation of the status matrix, on the accounts set up by
/// "a PB account and a normal account with money, a payment and pending holds".
#[when(regex = r#"^I attempt the operation "([^"]*)"$"#)]
async fn attempt_operation(world: &mut PbaWorld, operation: String) {
    let client = world.client.clone();
    let pb = pb_id(world);
    let normal = normal_id(world);
    world.last_error = match operation.as_str() {
        "a deposit" => error_of(
            client
                .deposit()
                .account_id(&pb)
                .source_ifsc(ORIGIN_IFSC)
                .source_account_number(ORIGIN_ACCOUNT)
                .amount(100)
                .send()
                .await,
        ),
        "a normal deposit" => error_of(
            client
                .deposit_to_normal_account()
                .account_id(&normal)
                .amount(100)
                .send()
                .await,
        ),
        "a payment" => error_of(
            client
                .make_payment()
                .account_id(&pb)
                .amount(100)
                .merchant_mcc(MERCHANT_MCC)
                .merchant_id(MERCHANT_ID)
                .description("status matrix")
                .send()
                .await,
        ),
        "a payment refund" => {
            let payment = world.last_payment.as_ref().expect("No payment").payment_id.clone();
            error_of(
                client
                    .refund_pb_account_payment()
                    .account_id(&pb)
                    .payment_id(&payment)
                    .amount(100)
                    .send()
                    .await,
            )
        }
        "a withdrawal" => error_of(client.withdraw().account_id(&pb).amount(100).send().await),
        "a normal withdrawal" => error_of(
            client
                .withdraw_from_normal_account()
                .account_id(&normal)
                .amount(100)
                .send()
                .await,
        ),
        "a transfer to the PB account" => error_of(
            client
                .transfer_to_pb_account()
                .account_id(&normal)
                .destination_pb_account_id(&pb)
                .amount(100)
                .send()
                .await,
        ),
        "a reversal" => {
            let transfer = world.last_transfer_id.clone().expect("No transfer");
            error_of(
                client
                    .reverse_normal_account_transfer()
                    .account_id(&normal)
                    .transfer_id(&transfer)
                    .amount(100)
                    .send()
                    .await,
            )
        }
        "posting the pending deposit" => {
            let deposit = world.last_deposit_id.clone().expect("No pending deposit");
            error_of(client.post_deposit().account_id(&pb).deposit_id(&deposit).send().await)
        }
        "voiding the pending deposit" => {
            let deposit = world.last_deposit_id.clone().expect("No pending deposit");
            error_of(client.void_deposit().account_id(&pb).deposit_id(&deposit).send().await)
        }
        "posting the pending normal deposit" => {
            let deposit = world
                .last_normal_deposit_id
                .clone()
                .expect("No pending normal deposit");
            error_of(
                client
                    .post_normal_account_deposit()
                    .account_id(&normal)
                    .deposit_id(&deposit)
                    .send()
                    .await,
            )
        }
        "posting the pending transfer" => {
            let transfer = world.pending_transfer_id.clone().expect("No pending transfer");
            error_of(
                client
                    .post_normal_account_transfer()
                    .account_id(&normal)
                    .transfer_id(&transfer)
                    .send()
                    .await,
            )
        }
        "posting the pending refund" => {
            let refund = world
                .last_refund_correlation_id
                .clone()
                .expect("No pending refund");
            error_of(
                client
                    .post_pb_account_refund()
                    .account_id(&pb)
                    .refund_id(&refund)
                    .send()
                    .await,
            )
        }
        other => panic!("Unknown operation {other:?}"),
    };
}

#[then(regex = r"^the operation is (allowed|refused)$")]
async fn operation_is(world: &mut PbaWorld, outcome: String) {
    if outcome == "allowed" {
        assert!(
            world.last_error.is_none(),
            "Expected the operation to be allowed, got {:?}",
            world.last_error
        );
    } else {
        let err = world
            .last_error
            .as_ref()
            .expect("Expected the operation to be refused, but it succeeded");
        assert_eq!(err.kind, "AccountNotActive", "Expected AccountNotActive, got {err:?}");
    }
}
```

`Status::from("SETTLING")` sends `SETTLING` whether or not the SDK knows the variant yet, and the server lower-cases status strings.

- [ ] **Step 3: Write the failing scenarios**

Create `crates/pba_service/tests/features/account_status.feature`:

```gherkin
Feature: Account status
  An account is active, settling, frozen or closed. Each leg of an operation
  checks its own account. Active allows everything. Settling allows refunds
  in, money out and post or void of holds, and refuses money in and spending.
  Frozen allows only post or void of holds. Closed allows nothing.

  @api
  Scenario Outline: <operation> when the <account> account is <status>
    Given a PB account and a normal account with money, a payment and pending holds
    When I set the <account> account status to "<status>"
    And I attempt the operation "<operation>"
    Then the operation is <result>

    Examples:
      | account | operation                          | status   | result  |
      | PB      | a deposit                          | active   | allowed |
      | PB      | a deposit                          | settling | refused |
      | PB      | a deposit                          | frozen   | refused |
      | normal  | a normal deposit                   | active   | allowed |
      | normal  | a normal deposit                   | settling | refused |
      | normal  | a normal deposit                   | frozen   | refused |
      | PB      | a payment                          | active   | allowed |
      | PB      | a payment                          | settling | refused |
      | PB      | a payment                          | frozen   | refused |
      | PB      | a payment refund                   | active   | allowed |
      | PB      | a payment refund                   | settling | allowed |
      | PB      | a payment refund                   | frozen   | refused |
      | PB      | a withdrawal                       | active   | allowed |
      | PB      | a withdrawal                       | settling | allowed |
      | PB      | a withdrawal                       | frozen   | refused |
      | normal  | a normal withdrawal                | active   | allowed |
      | normal  | a normal withdrawal                | settling | allowed |
      | normal  | a normal withdrawal                | frozen   | refused |
      | PB      | a transfer to the PB account       | active   | allowed |
      | PB      | a transfer to the PB account       | settling | refused |
      | PB      | a transfer to the PB account       | frozen   | refused |
      | normal  | a transfer to the PB account       | active   | allowed |
      | normal  | a transfer to the PB account       | settling | refused |
      | normal  | a transfer to the PB account       | frozen   | refused |
      | PB      | a reversal                         | active   | allowed |
      | PB      | a reversal                         | settling | allowed |
      | PB      | a reversal                         | frozen   | refused |
      | normal  | a reversal                         | active   | allowed |
      | normal  | a reversal                         | settling | allowed |
      | normal  | a reversal                         | frozen   | refused |
      | PB      | posting the pending deposit        | active   | allowed |
      | PB      | posting the pending deposit        | settling | allowed |
      | PB      | posting the pending deposit        | frozen   | allowed |
      | PB      | voiding the pending deposit        | frozen   | allowed |
      | normal  | posting the pending normal deposit | settling | allowed |
      | normal  | posting the pending normal deposit | frozen   | allowed |
      | PB      | posting the pending transfer       | frozen   | allowed |
      | normal  | posting the pending transfer       | frozen   | allowed |
      | PB      | posting the pending refund         | settling | allowed |
      | PB      | posting the pending refund         | frozen   | allowed |

  # The close rules refuse to close an account that holds money or holds, so
  # these accounts are closed in PG directly, like an account closed before
  # the rules existed.
  @api
  Scenario Outline: <operation> when the <account> account was closed before the close rules
    Given a PB account and a normal account with money, a payment and pending holds
    When the <account> account's status is set to "closed" directly in the database
    And I attempt the operation "<operation>"
    Then the operation is refused

    Examples:
      | account | operation                          |
      | PB      | a deposit                          |
      | normal  | a normal deposit                   |
      | PB      | a payment                          |
      | PB      | a payment refund                   |
      | PB      | a withdrawal                       |
      | normal  | a normal withdrawal                |
      | PB      | a transfer to the PB account       |
      | normal  | a transfer to the PB account       |
      | PB      | a reversal                         |
      | normal  | a reversal                         |
      | PB      | posting the pending deposit        |
      | PB      | voiding the pending deposit        |
      | normal  | posting the pending normal deposit |
      | PB      | posting the pending transfer       |
      | normal  | posting the pending transfer       |
      | PB      | posting the pending refund         |

  @api
  Scenario: An unknown status on a PB account is a validation error
    Given a new PB account
    When I try to set the PB account status to "paused"
    Then the operation fails with "Validation"
    And the PB account status is "active"

  @api
  Scenario: An unknown status on a normal account is a validation error
    Given a new normal account
    When I try to set the normal account status to "paused"
    Then the operation fails with "Validation"
    And the normal account status is "active"
```

Run (stack up): `pbx 'PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name "when the|unknown status"'`
Expected: FAIL:
- every `settling` row: the status can't be set (500 on the PB endpoint, 400 on the normal one);
- the `closed` rows for post and void of holds: today they are allowed;
- "An unknown status on a PB account": `InternalServer` instead of `Validation`.
The `active` and `frozen` rows other than holds pass already.

- [ ] **Step 4: Write the failing domain tests**

Append inside `mod tests` of `crates/pba_service/src/domain/account.rs`, after the existing tests:

```rust
    use crate::domain::account::AccountStatus::{Active, Closed, Frozen, Settling};
    use crate::domain::account::AccountUse::{HoldResolution, MoneyIn, MoneyOut, RefundIn, Spending};

    /// The rule table of design C1, row by row.
    #[test]
    fn each_status_allows_what_the_table_says() {
        let table = [
            (MoneyIn, [true, false, false, false]),
            (Spending, [true, false, false, false]),
            (RefundIn, [true, true, false, false]),
            (MoneyOut, [true, true, false, false]),
            (HoldResolution, [true, true, true, false]),
        ];
        for (account_use, expected) in table {
            for (status, allowed) in [Active, Settling, Frozen, Closed].into_iter().zip(expected) {
                assert_eq!(
                    status.allows(account_use),
                    allowed,
                    "{status:?} × {account_use:?}"
                );
            }
        }
    }

    #[test]
    fn settling_round_trips() {
        assert_eq!(Settling.as_str(), "settling");
        assert_eq!(AccountStatus::from_str("settling"), Some(Settling));
        assert_eq!(AccountStatus::from_str("SETTLING"), Some(Settling));
    }

    #[test]
    fn an_unknown_status_is_none() {
        assert_eq!(AccountStatus::from_str("paused"), None);
    }

    #[test]
    fn a_refusal_names_the_account_the_status_and_the_use() {
        let id = Uuid::nil();
        assert_eq!(
            Settling.check(id, MoneyIn).unwrap_err(),
            format!("{id} is settling, which does not allow money in")
        );
        assert!(Active.check(id, MoneyIn).is_ok());
    }
```

Run: `pbx 'cargo test -p pba-service --bin pba-service domain::account'`
Expected: compile errors: no variant `Settling`, no type `AccountUse`.

- [ ] **Step 5: Implement the status rules**

In `crates/pba_service/src/domain/account.rs`, replace lines 7-36 (`enum AccountStatus` and its `impl`) with:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountStatus {
    Active,
    /// Money is being moved out: no new money in and no spending; refunds,
    /// payouts and post or void of holds still work.
    Settling,
    Frozen,
    Closed,
}

/// What an operation asks of one account. Each leg of an operation checks
/// its own account: the debited one for spending or money out, the credited
/// one for money in or refunds in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountUse {
    /// Deposits; the credit of a transfer into the account.
    MoneyIn,
    /// Payments; the debit of a transfer out of a normal account.
    Spending,
    /// Payment refunds; the credit of a transfer reversal.
    RefundIn,
    /// Withdrawals; the debit of a transfer reversal.
    MoneyOut,
    /// Posting or voiding a hold that already exists.
    HoldResolution,
}

impl AccountUse {
    fn describe(self) -> &'static str {
        match self {
            Self::MoneyIn => "money in",
            Self::Spending => "spending",
            Self::RefundIn => "refunds in",
            Self::MoneyOut => "money out",
            Self::HoldResolution => "posting or voiding holds",
        }
    }
}

impl AccountStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Settling => "settling",
            Self::Frozen => "frozen",
            Self::Closed => "closed",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "active" => Some(Self::Active),
            "settling" => Some(Self::Settling),
            "frozen" => Some(Self::Frozen),
            "closed" => Some(Self::Closed),
            _ => None,
        }
    }

    /// Whether this status allows `account_use`:
    ///
    /// |                  | Active | Settling | Frozen | Closed |
    /// |------------------|--------|----------|--------|--------|
    /// | money in         | yes    | no       | no     | no     |
    /// | spending         | yes    | no       | no     | no     |
    /// | refunds in       | yes    | yes      | no     | no     |
    /// | money out        | yes    | yes      | no     | no     |
    /// | post/void holds  | yes    | yes      | yes    | no     |
    pub fn allows(self, account_use: AccountUse) -> bool {
        match account_use {
            AccountUse::MoneyIn => self.allows_money_in(),
            AccountUse::Spending => self.allows_spending(),
            AccountUse::RefundIn => self.allows_refund_in(),
            AccountUse::MoneyOut => self.allows_money_out(),
            AccountUse::HoldResolution => self.allows_hold_resolution(),
        }
    }

    pub fn allows_money_in(self) -> bool {
        self == Self::Active
    }

    pub fn allows_spending(self) -> bool {
        self == Self::Active
    }

    pub fn allows_refund_in(self) -> bool {
        matches!(self, Self::Active | Self::Settling)
    }

    pub fn allows_money_out(self) -> bool {
        matches!(self, Self::Active | Self::Settling)
    }

    pub fn allows_hold_resolution(self) -> bool {
        self != Self::Closed
    }

    /// `Ok` when this status allows `account_use` on `account_id`; otherwise
    /// the message for `PbAccountNotActive` / `NormalAccountNotActive`, naming
    /// the status and what it refuses.
    pub fn check(self, account_id: Uuid, account_use: AccountUse) -> Result<(), String> {
        if self.allows(account_use) {
            Ok(())
        } else {
            Err(format!(
                "{account_id} is {}, which does not allow {}",
                self.as_str(),
                account_use.describe()
            ))
        }
    }
}
```

`is_active()` is gone; the compiler lists the 10 call sites.

Run: `pbx 'cargo test -p pba-service --bin pba-service domain::account 2>&1 | tail -30'`
Expected: compile errors at the 10 `is_active()` call sites, fixed next.

- [ ] **Step 6: Use the predicate each call site needs**

Every replacement has the shape `account.status.check(id, AccountUse::X).map_err(AppError::YAccountNotActive)?;`. Add `use crate::domain::account::AccountUse;` to each file.

| File and lines | Replace | With |
|---|---|---|
| `pb_deposit_service.rs:80-82` | `if !account.status.is_active() { return Err(AppError::PbAccountNotActive(account_id.to_string())); }` | `account.status.check(account_id, AccountUse::MoneyIn).map_err(AppError::PbAccountNotActive)?;` |
| `normal_deposit_service.rs:60-62` | the same for `NormalAccountNotActive` | `account.status.check(account_id, AccountUse::MoneyIn).map_err(AppError::NormalAccountNotActive)?;` |
| `pb_payment_service.rs:107-109` (payment) | `… PbAccountNotActive(account_id…)` | `account.status.check(account_id, AccountUse::Spending).map_err(AppError::PbAccountNotActive)?;` |
| `pb_payment_service.rs:397-399` (refund, step 8) | `… PbAccountNotActive(pb_account_id…)` | `account.status.check(pb_account_id, AccountUse::RefundIn).map_err(AppError::PbAccountNotActive)?;` |
| `pb_withdrawal_service.rs:59-61` | `… PbAccountNotActive(account_id…)` | `account.status.check(account_id, AccountUse::MoneyOut).map_err(AppError::PbAccountNotActive)?;` |
| `normal_withdrawal_service.rs:52-54` | `… NormalAccountNotActive(account_id…)` | `account.status.check(account_id, AccountUse::MoneyOut).map_err(AppError::NormalAccountNotActive)?;` |
| `transfer_service.rs:115-119` (transfer, normal source) | `if !source.status.is_active() { … }` | `source.status.check(source_normal_id, AccountUse::Spending).map_err(AppError::NormalAccountNotActive)?;` |
| `transfer_service.rs:120-122` (transfer, PB destination) | `if !destination.status.is_active() { … }` | `destination.status.check(destination_pb_id, AccountUse::MoneyIn).map_err(AppError::PbAccountNotActive)?;` |
| `transfer_service.rs:481-485` (reversal, normal account credited) | `if !source.status.is_active() { … }` | `source.status.check(source_normal_id, AccountUse::RefundIn).map_err(AppError::NormalAccountNotActive)?;` |
| `transfer_service.rs:486-488` (reversal, PB account debited) | `if !destination.status.is_active() { … }` | `destination.status.check(destination_pb_id, AccountUse::MoneyOut).map_err(AppError::PbAccountNotActive)?;` |

Rename the step comments that say "active check": `pb_payment_service.rs:395` → `// Step 8: the PB account must allow refunds in (loaded in step 2).`; `transfer_service.rs:476` → `// Step 6: the normal account must allow refunds in, the PB account money out.`

Check that nothing is left: `grep -rn "is_active()" crates/pba_service/src` → no matches.

Run: `pbx 'cargo test -p pba-service --bin pba-service'`
Expected: all pass, including the 4 new domain tests.

- [ ] **Step 7: Check the account on post and void**

The check runs after the hold is found, so an unknown hold still answers 404.

`crates/pba_service/src/service/pb_deposit_service.rs`: in `post_deposit` and `void_deposit`, after `let txn = … .get_deposit(deposit_id, account_id).await?;`, add `self.check_hold_resolution(account_id).await?;`, and add to the `impl`:

```rust
    /// Post and void of a hold need an account that allows them (not closed).
    async fn check_hold_resolution(&self, account_id: Uuid) -> Result<(), AppError> {
        let account = self.account_repo.get_account(account_id).await?;
        account
            .status
            .check(account_id, AccountUse::HoldResolution)
            .map_err(AppError::PbAccountNotActive)
    }
```

`crates/pba_service/src/service/normal_deposit_service.rs`: the same, after `get_deposit` in `post_deposit` and `void_deposit`, with:

```rust
    /// Post and void of a hold need an account that allows them (not closed).
    async fn check_hold_resolution(&self, account_id: Uuid) -> Result<(), AppError> {
        let account = self.normal_account_repo.get_account(account_id).await?;
        account
            .status
            .check(account_id, AccountUse::HoldResolution)
            .map_err(AppError::NormalAccountNotActive)
    }
```

`crates/pba_service/src/service/transfer_service.rs`: in `resolve_transfer`, after the `let correlation_id = …?;` statement (line 307), add:

```rust
        let legs = self
            .transaction_repo
            .find_by_correlation_id(correlation_id)
            .await?;
        self.check_hold_accounts(&legs).await?;
```

and add to the `impl`:

```rust
    /// Post and void of a transfer hold need both its accounts to allow them:
    /// a closed account on either side refuses.
    async fn check_hold_accounts(&self, legs: &[TransactionRecord]) -> Result<(), AppError> {
        for leg in legs {
            match leg.account_kind {
                AccountKind::Normal => {
                    let account = self.normal_account_repo.get_account(leg.account_id).await?;
                    account
                        .status
                        .check(leg.account_id, AccountUse::HoldResolution)
                        .map_err(AppError::NormalAccountNotActive)?;
                }
                AccountKind::Pb => {
                    let account = self.pb_account_repo.get_account(leg.account_id).await?;
                    account
                        .status
                        .check(leg.account_id, AccountUse::HoldResolution)
                        .map_err(AppError::PbAccountNotActive)?;
                }
            }
        }
        Ok(())
    }
```

`crates/pba_service/src/service/pb_payment_service.rs`, `resolve_refund`: load the account before taking the row lock (the same reason as `refund_payment` step 2: no second pool connection while the lock is held), and check it after the rows are validated:

```rust
        // Load the PB account before taking the lock; it is checked once the
        // refund rows are known to exist.
        let account = self.account_repo.get_account(pb_account_id).await;

        // Lock the refund rows so concurrent post/void calls serialise here.
        let mut tx = self.transaction_repo.pool().begin().await?;
        let rows = self
            .transaction_repo
            .find_by_correlation_id_for_update(&mut tx, refund_id)
            .await?;
        if rows.is_empty() || !rows.iter().all(|r| is_refund_leg_of(r, pb_account_id)) {
            return Err(AppError::TransactionNotFound(refund_id.to_string()));
        }
        account?
            .status
            .check(pb_account_id, AccountUse::HoldResolution)
            .map_err(AppError::PbAccountNotActive)?;
```

(This replaces lines 642-650, from `// Lock the refund rows…` through the `TransactionNotFound` check.)

- [ ] **Step 8: Unknown PB status is a validation error (K7)**

In `crates/pba_service/src/api/handlers/pb.rs`, replace lines 76-77:

```rust
    let status = AccountStatus::from_str(&req.status)
        .ok_or_else(|| AppError::DatabaseError(format!("Invalid status: {}", req.status)))?;
```

with:

```rust
    let status = AccountStatus::from_str(&req.status)
        .ok_or_else(|| AppError::Validation(format!("invalid status: {}", req.status)))?;
```

- [ ] **Step 9: Update the model**

In `model/common.smithy`, replace the `Status` enum (lines 50-55) with:

```smithy
/// Account status.
/// - ACTIVE: every operation allowed.
/// - SETTLING: money is being moved out. Refunds in, money out (withdrawals,
///   reversals) and post or void of holds are allowed; deposits, transfers in,
///   payments and transfers out are refused.
/// - FROZEN: only post or void of existing holds.
/// - CLOSED: nothing. Final.
enum Status {
    ACTIVE
    SETTLING
    FROZEN
    CLOSED
}
```

and replace the `HoldOperation` mixin (lines 150-157) with:

```smithy
// Posts or voids a hold (a pending TigerBeetle transfer). Refused on a closed
// account. AccountNotActiveError comes first: OpenAPI keeps the last error
// listed for each status, and TransactionNotPendingError is the 409 most
// callers handle.
@mixin
operation HoldOperation with [AccountOperation] {
    errors: [
        AccountNotActiveError
        TransactionNotFoundError
        TransactionNotPendingError
    ]
}
```

In `model/account.smithy`, add to both `UpdatePBAccountStatus` and `UpdateAccountStatus`, after `output := with [AccountMixin] {}`:

```smithy
    errors: [
        ValidationError
    ]
```

Run (host): `just smithy-validate`, then `just smithy-build` (delete the orphan file if it appears).
Run: `git diff crates/pba_service/src/api/openapi.json`
Expected: the `Status` enum gains `SETTLING`; the status operations gain a 400; the post/void operations' 409 still points at `TransactionNotPendingError`. If a post/void 409 now points at `AccountNotActiveError`, the mixin order is wrong.

Run: `pbx 'cargo build -p pba-service --all-targets'`
Expected: builds.

- [ ] **Step 10: Run the scenarios**

Restart: `pbx 'just e2e-stop && just e2e-start'`.
Run: `pbx 'PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name "when the|unknown status"'`
Expected: all pass.

Then: `pbx 'just e2e-stop && just api-e2e'`
Expected: the whole suite passes. Existing frozen and closed scenarios still get `AccountNotActive`; the features that check `the error message contains "PB account not active"` still match, because the message keeps that prefix.

- [ ] **Step 11: Document the statuses**

In `README.md`, replace the row:

```markdown
| `PATCH` | `/accounts/{id}/status` | Freeze/reactivate an account |
```

with:

```markdown
| `PATCH` | `/accounts/{id}/status` | Change the account's status: active, settling, frozen or closed |
```

and add after the **Idempotency keys** paragraph:

```markdown
**Account status.** An account is `active`, `settling`, `frozen` or `closed`. Each leg of an operation checks its own account:

| Status | Money in (deposits, transfers in) | Spending (payments, transfers out) | Refunds in | Money out (withdrawals, reversals) | Post or void holds |
|---|---|---|---|---|---|
| `active` | yes | yes | yes | yes | yes |
| `settling` | no | no | yes | yes | yes |
| `frozen` | no | no | no | no | yes |
| `closed` | no | no | no | no | no |

A refused operation returns `409 AccountNotActive`, and its message names the status.
```

- [ ] **Step 12: Commit**

Run: `pbx 'just fmt && just lint'`.

```bash
git add crates/pba_service/src/domain/account.rs \
        crates/pba_service/src/service/pb_deposit_service.rs \
        crates/pba_service/src/service/normal_deposit_service.rs \
        crates/pba_service/src/service/pb_payment_service.rs \
        crates/pba_service/src/service/pb_withdrawal_service.rs \
        crates/pba_service/src/service/normal_withdrawal_service.rs \
        crates/pba_service/src/service/transfer_service.rs \
        crates/pba_service/src/api/handlers/pb.rs \
        crates/pba_service/tests/e2e.rs \
        crates/pba_service/tests/steps/mod.rs \
        crates/pba_service/tests/steps/account_status_steps.rs \
        crates/pba_service/tests/features/account_status.feature \
        model/common.smithy model/account.smithy \
        README.md
git commit -m "feat(domain): settling status and per-operation rules"
git add crates/pba_client crates/pba_service/src/api/openapi.json
git commit -m "chore(sdk): regenerate pba_client"
```

---

### Task 5: Status transitions (D, part 1)

**Files:**
- Modify: `crates/pba_service/src/domain/account.rs`
- Modify: `crates/pba_service/src/error.rs`
- Modify: `crates/pba_service/src/repository/pb_account_repo.rs:77-100`, `normal_account_repo.rs:121-143`
- Modify: `crates/pba_service/src/service/pb_account_service.rs:63-71`, `normal_account_service.rs:53-60`
- Modify: `model/account.smithy`, `model/normal_account.smithy`
- Regenerate: `crates/pba_client/`, `openapi.json`
- Modify: `crates/pba_service/tests/features/account_status.feature`, `README.md`

- [ ] **Step 1: Write the failing scenarios**

Append to `crates/pba_service/tests/features/account_status.feature`:

```gherkin

  @api
  Scenario Outline: A PB account can go from <from> to <to>
    Given a new PB account
    When I set the PB account status to "<from>"
    And I try to set the PB account status to "<to>"
    Then the account status should be "<to>"
    And the PB account status is "<to>"

    Examples:
      | from     | to       |
      | active   | settling |
      | settling | active   |
      | settling | frozen   |
      | frozen   | settling |
      | active   | frozen   |
      | frozen   | active   |
      | active   | closed   |
      | settling | closed   |
      | frozen   | closed   |
      | active   | active   |
      | closed   | closed   |

  @api
  Scenario Outline: A closed PB account can't become <to>
    Given a new PB account
    When I set the PB account status to "closed"
    And I try to set the PB account status to "<to>"
    Then the operation fails with "InvalidStatusTransition"
    And the PB account status is "closed"

    Examples:
      | to       |
      | active   |
      | settling |
      | frozen   |

  @api
  Scenario Outline: A normal account can go from <from> to <to>
    Given a new normal account
    When I set the normal account status to "<from>"
    And I try to set the normal account status to "<to>"
    Then the account status should be "<to>"
    And the normal account status is "<to>"

    Examples:
      | from     | to       |
      | active   | settling |
      | settling | frozen   |
      | frozen   | active   |
      | settling | closed   |

  @api
  Scenario: A closed normal account can't become active
    Given a new normal account
    When I set the normal account status to "closed"
    And I try to set the normal account status to "active"
    Then the operation fails with "InvalidStatusTransition"
    And the normal account status is "closed"
```

Run (stack up): `pbx 'PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name "can go from|closed .* can.t become"'`
Expected: the "can go from" rows pass; the four "can't become" scenarios FAIL: every transition is allowed today.

- [ ] **Step 2: Write the failing transition test**

Append inside `mod tests` of `crates/pba_service/src/domain/account.rs`:

```rust
    #[test]
    fn transitions_follow_the_table() {
        let statuses = [Active, Settling, Frozen, Closed];
        for from in statuses {
            for to in statuses {
                let expected = from == to || from != Closed;
                assert_eq!(from.can_transition_to(to), expected, "{from:?} → {to:?}");
            }
        }
        // Spelled out: the moves the design names.
        assert!(Active.can_transition_to(Settling) && Settling.can_transition_to(Active));
        assert!(Settling.can_transition_to(Frozen) && Frozen.can_transition_to(Settling));
        assert!(Active.can_transition_to(Frozen) && Frozen.can_transition_to(Active));
        assert!(!Closed.can_transition_to(Active));
    }
```

Run: `pbx 'cargo test -p pba-service --bin pba-service transitions_follow_the_table'`
Expected: compile error, `no method named can_transition_to`.

- [ ] **Step 3: Add `can_transition_to`**

In `impl AccountStatus`, after `check`, add:

```rust
    /// Whether an account may move from this status to `to`. Active,
    /// Settling and Frozen move freely among themselves, and any of them may
    /// close. Closed is final. Moving to the current status is a no-op and
    /// allowed.
    pub fn can_transition_to(self, to: AccountStatus) -> bool {
        self == to || self != Self::Closed
    }
```

Run: `pbx 'cargo test -p pba-service --bin pba-service transitions_follow_the_table'`
Expected: PASS.

- [ ] **Step 4: Add the error**

In `crates/pba_service/src/error.rs`:

1. Add `use crate::domain::account::AccountStatus;` after the `serde` import.
2. Add the variant after `IdempotencyKeyConflict(String),`:
   ```rust
       /// The account can't move from `from` to `to` (nothing leaves Closed).
       InvalidStatusTransition {
           from: AccountStatus,
           to: AccountStatus,
       },
   ```
3. `Display`: `Self::InvalidStatusTransition { from, to } => write!(f, "Cannot change account status from {} to {}", from.as_str(), to.as_str()),`
4. `smithy_error_type`: `Self::InvalidStatusTransition { .. } => "InvalidStatusTransitionError",`
5. `IntoResponse`: `AppError::InvalidStatusTransition { .. } => (StatusCode::CONFLICT, "InvalidStatusTransition"),`
6. `one_of_each()`: add
   ```rust
               AppError::InvalidStatusTransition {
                   from: AccountStatus::Closed,
                   to: AccountStatus::Active,
               },
   ```

Run: `pbx 'cargo test -p pba-service --bin pba-service every_error_maps_to_a_model_shape'`
Expected: FAIL, `InvalidStatusTransition … maps to InvalidStatusTransitionError, which model/*.smithy does not define`.

Append to `model/account.smithy`:

```smithy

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
```

Add `InvalidStatusTransitionError` to the `errors` of `UpdatePBAccountStatus` and `UpdateAccountStatus` (after `ValidationError`) and of `UpdateNormalAccountStatus` in `model/normal_account.smithy`.

Run: `pbx 'cargo test -p pba-service --bin pba-service every_error_maps_to_a_model_shape'`
Expected: PASS.

- [ ] **Step 5: Lock the account row for status changes**

In `crates/pba_service/src/repository/pb_account_repo.rs`, replace `update_status` (lines 77-100) with:

```rust
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// The account, locked `FOR UPDATE` in `tx`, so status changes on it run
    /// one at a time.
    pub async fn get_account_for_update_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        id: Uuid,
    ) -> Result<PurposeBoundAccount, AppError> {
        let row = sqlx::query_as::<_, AccountRow>(
            r#"
            SELECT id, holder_id, purpose_code, origin_ifsc, origin_account_number,
                   vpa, virtual_ifsc, virtual_account_number,
                   tb_self_account_id::text as tb_self_account_id,
                   tb_others_account_id::text as tb_others_account_id,
                   kyc_tier, status, created_at, updated_at
            FROM pb_accounts WHERE id = $1
            FOR UPDATE
            "#,
        )
        .bind(id)
        .fetch_optional(tx.as_mut())
        .await?
        .ok_or_else(|| AppError::PbAccountNotFound(id.to_string()))?;

        Ok(row.into_domain())
    }

    pub async fn update_status_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        id: Uuid,
        status: AccountStatus,
    ) -> Result<PurposeBoundAccount, AppError> {
        let row = sqlx::query_as::<_, AccountRow>(
            r#"
            UPDATE pb_accounts SET status = $2, updated_at = now()
            WHERE id = $1
            RETURNING id, holder_id, purpose_code, origin_ifsc, origin_account_number,
                      vpa, virtual_ifsc, virtual_account_number,
                      tb_self_account_id::text as tb_self_account_id,
                      tb_others_account_id::text as tb_others_account_id,
                      kyc_tier, status, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(status.as_str())
        .fetch_optional(tx.as_mut())
        .await?
        .ok_or_else(|| AppError::PbAccountNotFound(id.to_string()))?;

        Ok(row.into_domain())
    }
```

In `crates/pba_service/src/repository/normal_account_repo.rs`, replace `update_status` (lines 121-143) with:

```rust
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// The account, locked `FOR UPDATE` in `tx`, so status changes on it run
    /// one at a time.
    pub async fn get_account_for_update_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        id: Uuid,
    ) -> Result<NormalAccount, AppError> {
        let row = sqlx::query_as::<_, NormalAccountRow>(
            r#"
            SELECT id, holder_id, origin_ifsc, origin_account_number,
                   vpa, virtual_ifsc, virtual_account_number,
                   tb_account_id::text as tb_account_id,
                   kyc_tier, status, created_at, updated_at
            FROM normal_accounts WHERE id = $1
            FOR UPDATE
            "#,
        )
        .bind(id)
        .fetch_optional(tx.as_mut())
        .await?
        .ok_or_else(|| AppError::NormalAccountNotFound(id.to_string()))?;

        Ok(row.into_domain())
    }

    pub async fn update_status_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        id: Uuid,
        status: AccountStatus,
    ) -> Result<NormalAccount, AppError> {
        let row = sqlx::query_as::<_, NormalAccountRow>(
            r#"
            UPDATE normal_accounts SET status = $2, updated_at = now()
            WHERE id = $1
            RETURNING id, holder_id, origin_ifsc, origin_account_number,
                      vpa, virtual_ifsc, virtual_account_number,
                      tb_account_id::text as tb_account_id,
                      kyc_tier, status, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(status.as_str())
        .fetch_optional(tx.as_mut())
        .await?
        .ok_or_else(|| AppError::NormalAccountNotFound(id.to_string()))?;

        Ok(row.into_domain())
    }
```

- [ ] **Step 6: Check transitions in the services**

In `crates/pba_service/src/service/pb_account_service.rs`, replace `update_status` (lines 63-71) with:

```rust
    /// Changes the account's status under a row lock, so concurrent changes
    /// run one at a time. Setting the current status again returns the
    /// account unchanged; a move the transition table forbids is refused.
    pub async fn update_status(
        &self,
        id: Uuid,
        to: AccountStatus,
    ) -> Result<PurposeBoundAccount, AppError> {
        let mut tx = self.account_repo.pool().begin().await?;
        let account = self
            .account_repo
            .get_account_for_update_in_tx(&mut tx, id)
            .await?;
        if account.status == to {
            return Ok(account);
        }
        if !account.status.can_transition_to(to) {
            return Err(AppError::InvalidStatusTransition {
                from: account.status,
                to,
            });
        }
        let updated = self
            .account_repo
            .update_status_in_tx(&mut tx, id, to)
            .await?;
        tx.commit().await?;
        Ok(updated)
    }
```

In `crates/pba_service/src/service/normal_account_service.rs`, replace `update_status` (lines 53-60) with:

```rust
    /// Changes the account's status under a row lock, so concurrent changes
    /// run one at a time. Setting the current status again returns the
    /// account unchanged; a move the transition table forbids is refused.
    pub async fn update_status(
        &self,
        id: Uuid,
        to: AccountStatus,
    ) -> Result<NormalAccount, AppError> {
        let mut tx = self.normal_account_repo.pool().begin().await?;
        let account = self
            .normal_account_repo
            .get_account_for_update_in_tx(&mut tx, id)
            .await?;
        if account.status == to {
            return Ok(account);
        }
        if !account.status.can_transition_to(to) {
            return Err(AppError::InvalidStatusTransition {
                from: account.status,
                to,
            });
        }
        let updated = self
            .normal_account_repo
            .update_status_in_tx(&mut tx, id, to)
            .await?;
        tx.commit().await?;
        Ok(updated)
    }
```

Run: `pbx 'cargo build -p pba-service && cargo test -p pba-service --bin pba-service && just lint'`
Expected: builds; all pass; lint clean.

- [ ] **Step 7: Regenerate the SDK and run the scenarios**

Run (host): `just smithy-validate && just smithy-build` (delete the orphan file if it appears).
Restart: `pbx 'just e2e-stop && just e2e-start'`.
Run: `pbx 'PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name "can go from|closed .* can.t become"'`
Expected: all pass.
Then: `pbx 'just e2e-stop && just api-e2e'` → all pass.

- [ ] **Step 8: Document the transitions**

In `README.md`, append to the **Account status** paragraph:

```markdown
Active, settling and frozen accounts move freely among those three statuses, and any of them can close. A closed account stays closed (`409 InvalidStatusTransition`). Setting the current status again returns the account unchanged.
```

- [ ] **Step 9: Commit**

```bash
git add crates/pba_service/src/domain/account.rs \
        crates/pba_service/src/error.rs \
        crates/pba_service/src/repository/pb_account_repo.rs \
        crates/pba_service/src/repository/normal_account_repo.rs \
        crates/pba_service/src/service/pb_account_service.rs \
        crates/pba_service/src/service/normal_account_service.rs \
        crates/pba_service/tests/features/account_status.feature \
        model/account.smithy model/normal_account.smithy \
        README.md
git commit -m "feat(service): status transitions follow a fixed table"
git add crates/pba_client crates/pba_service/src/api/openapi.json
git commit -m "chore(sdk): regenerate pba_client"
```

---

### Task 6: Close an account only when empty, race-free (D, part 2; D11)

**Files:**
- Modify: `crates/pba_service/src/error.rs`
- Modify: `crates/pba_service/src/repository/ledger_repo.rs` (constants after line 33; `init_sentinel_accounts` lines 60-92; new methods; `classify_transfer_error` lines 775-792; tests)
- Create: `crates/pba_service/src/service/account_close.rs`
- Modify: `crates/pba_service/src/service.rs`, `pb_account_service.rs`, `normal_account_service.rs`
- Modify: `model/account.smithy`, `model/normal_account.smithy`
- Regenerate: `crates/pba_client/`, `openapi.json`
- Modify: `crates/pba_service/tests/steps/account_status_steps.rs`, `tests/features/account_status.feature`, `tests/features/payments.feature:56-61`, `tests/features/withdrawals.feature:32-37`, `README.md`

- [ ] **Step 1: Add a step that reads TigerBeetle's closed flag**

Append to `crates/pba_service/tests/steps/account_status_steps.rs` (and change its `use super::hold_steps::db;` to `use super::hold_steps::{db, tigerbeetle};`, and add `use tigerbeetle_unofficial as tb;`):

```rust
/// Checks the `closed` flag of every TigerBeetle account behind the PB
/// account (both pools) or the normal account.
#[then(regex = r"^TigerBeetle has the (PB|normal) account (open|closed)$")]
async fn tigerbeetle_has_account(world: &mut PbaWorld, kind: String, state: String) {
    let ids: Vec<String> = if kind == "PB" {
        let id = Uuid::parse_str(&pb_id(world)).expect("PB account id is a UUID");
        let (self_id, others_id): (String, String) = sqlx::query_as(
            "SELECT tb_self_account_id::text, tb_others_account_id::text FROM pb_accounts WHERE id = $1",
        )
        .bind(id)
        .fetch_one(db(world).await)
        .await
        .unwrap_or_else(|e| panic!("No PB account {id}: {e}"));
        vec![self_id, others_id]
    } else {
        let id = Uuid::parse_str(&normal_id(world)).expect("normal account id is a UUID");
        let tb_id: String =
            sqlx::query_scalar("SELECT tb_account_id::text FROM normal_accounts WHERE id = $1")
                .bind(id)
                .fetch_one(db(world).await)
                .await
                .unwrap_or_else(|e| panic!("No normal account {id}: {e}"));
        vec![tb_id]
    };
    let ids: Vec<u128> = ids
        .iter()
        .map(|id| id.parse().unwrap_or_else(|e| panic!("Bad TigerBeetle id {id:?}: {e}")))
        .collect();
    let accounts = tigerbeetle()
        .lookup_accounts(ids.clone())
        .await
        .unwrap_or_else(|e| panic!("TigerBeetle lookup failed: {e:?}"));
    assert_eq!(accounts.len(), ids.len(), "TigerBeetle accounts missing");
    let want_closed = state == "closed";
    for account in &accounts {
        assert_eq!(
            account.flags().contains(tb::account::Flags::CLOSED),
            want_closed,
            "TigerBeetle account {} should be {state}",
            account.id()
        );
    }
}
```

- [ ] **Step 2: Write the failing scenarios**

Append to `crates/pba_service/tests/features/account_status.feature`:

```gherkin

  # An account closes only when it holds no money and no holds. Its
  # TigerBeetle accounts close with it, so a transfer that races the close is
  # refused by TigerBeetle.

  @api
  Scenario: A PB account that holds money can't be closed
    Given a "health" account exists for holder "close-pb-01" with origin IFSC "HDFC0096201" and account number "9096201001"
    And the account has 3000 in self-pool and 2000 in others-pool
    When I try to set the PB account status to "closed"
    Then the operation fails with "AccountNotEmpty"
    And the PB account status is "active"
    And TigerBeetle has the PB account open

  @api
  Scenario: A PB account with an open hold can't be closed until the hold is voided
    Given a "health" account exists for holder "close-pb-02" with origin IFSC "HDFC0096202" and account number "9096202001"
    When I create a pending deposit of 2000 from IFSC "HDFC0096202" account "9096202001" with timeout 120 seconds
    And I try to set the PB account status to "closed"
    Then the operation fails with "AccountHasPendingTransactions"
    And the PB account status is "active"
    When I attempt to void the pending deposit
    And I try to set the PB account status to "closed"
    Then the account status should be "closed"
    And TigerBeetle has the PB account closed

  @api
  Scenario: A PB account emptied by a payment closes, and stays closed
    Given a "health" account exists for holder "close-pb-03" with origin IFSC "HDFC0096203" and account number "9096203001"
    And the account has 3000 in self-pool and 2000 in others-pool
    When I pay 5000 to merchant "HOSP60" with MCC "8062" described as "empty-before-close"
    And I try to set the PB account status to "closed"
    Then the account status should be "closed"
    And TigerBeetle has the PB account closed
    When I try to set the PB account status to "active"
    Then the operation fails with "InvalidStatusTransition"

  @api
  Scenario: A normal account closes only when empty
    Given a normal account exists for holder "close-na-01"
    And the normal account has balance 4000
    When I try to set the normal account status to "closed"
    Then the operation fails with "AccountNotEmpty"
    When I withdraw 4000 paisa from the normal account
    And I try to set the normal account status to "closed"
    Then the account status should be "closed"
    And TigerBeetle has the normal account closed

  @api
  Scenario: A normal account with an open hold can't be closed
    Given a normal account exists for holder "close-na-02"
    When I create a pending deposit of 3000 paisa to the normal account with timeout 120
    And I try to set the normal account status to "closed"
    Then the operation fails with "AccountHasPendingTransactions"
    And the normal account status is "active"

  @api
  Scenario: Closing again completes a close whose PG write was lost
    Given a new PB account
    When I set the PB account status to "closed"
    And the PB account's status is set to "active" directly in the database
    And I try to set the PB account status to "closed"
    Then the account status should be "closed"
    And TigerBeetle has the PB account closed

  @api
  Scenario: TigerBeetle refuses a deposit that reaches it after the close
    Given a "health" account exists for holder "close-pb-05" with origin IFSC "HDFC0096205" and account number "9096205001"
    When I set the PB account status to "closed"
    And the PB account's status is set to "active" directly in the database
    And I attempt to deposit 1000 from IFSC "HDFC0096205" account "9096205001"
    Then the deposit should be rejected as account not active
    And the self contribution should be 0
```

Run (stack up): `pbx 'PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name "close|[Cc]losing|after the close"'`
Expected: FAIL: today an account with money or holds closes, and TigerBeetle never closes accounts (the "TigerBeetle has … closed" steps fail; the late deposit succeeds).

- [ ] **Step 3: Keep the closed-account scenarios to empty accounts**

Closing now requires an empty account; both suites run these scenarios.

In `crates/pba_service/tests/features/payments.feature`, scenario "Payment on a closed account is rejected", delete the line:

```gherkin
    And the account has 10000 in self-pool and 5000 in others-pool
```

In `crates/pba_service/tests/features/withdrawals.feature`, scenario "Withdrawal on a closed account is rejected", delete the line:

```gherkin
    And the account has 5000 in self-pool and 0 in others-pool
```

The status check comes before any balance check, so both still get `AccountNotActive`.

- [ ] **Step 4: Add the errors**

In `crates/pba_service/src/error.rs`, after `InvalidStatusTransition { … },` add:

```rust
    /// Closing refused: the account still holds `posted` across its
    /// TigerBeetle accounts.
    AccountNotEmpty { posted: u64 },
    /// Closing refused: `pending` is held in open holds (pending credits and
    /// debits) on the account.
    AccountHasPendingTransactions { pending: u64 },
    /// TigerBeetle refused a transfer because an account in it is closed there:
    /// the transfer raced the account's close.
    AccountClosed,
```

| Place | Add |
|---|---|
| `Display` | `Self::AccountNotEmpty { posted } => write!(f, "Account still holds {posted}; move it out before closing"),`<br>`Self::AccountHasPendingTransactions { pending } => write!(f, "Account has {pending} in open holds; post or void them before closing"),`<br>`Self::AccountClosed => write!(f, "Account is closed in the ledger"),` |
| `smithy_error_type` | `Self::AccountNotEmpty { .. } => "AccountNotEmptyError",`<br>`Self::AccountHasPendingTransactions { .. } => "AccountHasPendingTransactionsError",`<br>add `\| Self::AccountClosed` to the `PbAccountNotActive \| NormalAccountNotActive` arm (→ `AccountNotActiveError`) |
| `IntoResponse` | `AppError::AccountNotEmpty { .. } => (StatusCode::CONFLICT, "AccountNotEmpty"),`<br>`AppError::AccountHasPendingTransactions { .. } => (StatusCode::CONFLICT, "AccountHasPendingTransactions"),`<br>`AppError::AccountClosed => (StatusCode::CONFLICT, "AccountNotActive"),` |
| `one_of_each()` | `AppError::AccountNotEmpty { posted: 1 },`<br>`AppError::AccountHasPendingTransactions { pending: 1 },`<br>`AppError::AccountClosed,` |

Append to `model/account.smithy`:

```smithy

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
```

Add `AccountNotEmptyError` and `AccountHasPendingTransactionsError` to the `errors` of `UpdatePBAccountStatus`, `UpdateAccountStatus` and `UpdateNormalAccountStatus`.

Run: `pbx 'cargo test -p pba-service --bin pba-service every_error_maps_to_a_model_shape'`
Expected: PASS.

- [ ] **Step 5: Map TigerBeetle's closed-account errors**

In `crates/pba_service/src/repository/ledger_repo.rs`, replace `classify_transfer_error` (lines 775-792) with:

```rust
/// Classify a TigerBeetle transfer error into an AppError: a closed account
/// (the transfer raced a close) is `AccountClosed`; an overdraft is
/// `ExceedsBalance` (retryable); anything else the generic error.
fn classify_transfer_error(e: tb::error::CreateTransfersError, context: &str) -> AppError {
    if let tb::error::CreateTransfersError::Api(ref api_err) = e {
        let kinds: Vec<CreateTransferErrorKind> =
            api_err.as_slice().iter().map(|i| i.kind()).collect();
        if let Some(mapped) = classify_transfer_kinds(&kinds) {
            return mapped;
        }
    }
    AppError::TigerBeetleError(format!("{context} failed: {e:?}"))
}

/// Pure part of `classify_transfer_error`. A closed account wins over the
/// `LinkedEventFailed` the other events of its chain report.
fn classify_transfer_kinds(kinds: &[CreateTransferErrorKind]) -> Option<AppError> {
    let closed = kinds.iter().any(|kind| {
        matches!(
            kind,
            CreateTransferErrorKind::DebitAccountAlreadyClosed
                | CreateTransferErrorKind::CreditAccountAlreadyClosed
        )
    });
    if closed {
        return Some(AppError::AccountClosed);
    }
    let short = kinds.iter().any(|kind| {
        matches!(
            kind,
            CreateTransferErrorKind::ExceedsCredits
                | CreateTransferErrorKind::ExceedsDebits
                | CreateTransferErrorKind::LinkedEventFailed
        )
    });
    short.then_some(AppError::ExceedsBalance)
}
```

Append the tests:

```rust
#[cfg(test)]
mod transfer_error_tests {
    use super::*;

    #[test]
    fn a_closed_account_is_its_own_error_even_inside_a_chain() {
        let kinds = [
            CreateTransferErrorKind::LinkedEventFailed,
            CreateTransferErrorKind::CreditAccountAlreadyClosed,
        ];
        assert!(matches!(
            classify_transfer_kinds(&kinds),
            Some(AppError::AccountClosed)
        ));
    }

    #[test]
    fn an_overdraft_is_exceeds_balance() {
        assert!(matches!(
            classify_transfer_kinds(&[CreateTransferErrorKind::ExceedsCredits]),
            Some(AppError::ExceedsBalance)
        ));
    }

    #[test]
    fn anything_else_is_left_to_the_generic_error() {
        assert!(classify_transfer_kinds(&[CreateTransferErrorKind::DebitAccountNotFound]).is_none());
    }
}
```

The payment and transfer retry loops retry only `ExceedsBalance`, so a `AccountClosed` returns at once.

- [ ] **Step 6: Close and reopen TigerBeetle accounts**

In `crates/pba_service/src/repository/ledger_repo.rs`:

1. After `pub const PAYMENT_REFUND_CODE: u16 = 210;` (line 33), add:
   ```rust
   /// Counterparty of the zero-amount pending transfers that close accounts.
   pub const ACCOUNT_CLOSING_TB_ID: u128 = u128::MAX - 15;
   /// Transfer code of those closing transfers.
   pub const ACCOUNT_CLOSING_CODE: u16 = 900;

   /// One TigerBeetle account: its balances and whether it is closed.
   #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
   pub struct LedgerAccountState {
       pub id: u128,
       /// Posted credits minus posted debits.
       pub posted: u64,
       pub credits_pending: u64,
       pub debits_pending: u64,
       pub closed: bool,
   }
   ```
2. At the end of `init_sentinel_accounts`, before `Ok(())`, add:
   ```rust
           // Created on its own: the chain above fails as a whole when any of
           // its accounts already exists, so a sentinel added to it would never
           // be created on an existing ledger.
           let closing = tb::Account::new(ACCOUNT_CLOSING_TB_ID, LEDGER_INR_PAISA, CODE_SENTINEL);
           if let Err(e) = self.client.create_accounts(vec![closing]).await {
               tracing::warn!("Account-closing sentinel creation returned: {e:?} (may already exist)");
           }
   ```
3. After `get_single_balance`, add:
   ```rust
       /// Balances and the closed flag of the TigerBeetle accounts `ids`, in order.
       pub async fn account_states(&self, ids: &[u128]) -> Result<Vec<LedgerAccountState>, AppError> {
           let accounts = self
               .client
               .lookup_accounts(ids.to_vec())
               .await
               .map_err(|e| AppError::TigerBeetleError(format!("lookup_accounts failed: {e:?}")))?;
           ids.iter()
               .map(|&id| {
                   accounts
                       .iter()
                       .find(|account| account.id() == id)
                       .map(|account| LedgerAccountState {
                           id,
                           posted: to_u64(
                               account
                                   .credits_posted()
                                   .saturating_sub(account.debits_posted()),
                           ),
                           credits_pending: to_u64(account.credits_pending()),
                           debits_pending: to_u64(account.debits_pending()),
                           closed: account.flags().contains(AccountFlags::CLOSED),
                       })
                       .ok_or_else(|| {
                           AppError::TigerBeetleError(format!("account {id} not found in TigerBeetle"))
                       })
               })
               .collect()
       }

       /// Closes the TigerBeetle accounts `ids`: one pending, zero-amount
       /// transfer each, flagged `CLOSING_DEBIT`, into the account-closing
       /// sentinel, linked so they all close or none does. From then on
       /// TigerBeetle refuses every transfer on them except voids of holds
       /// already pending. Returns the closing transfers' ids; voiding them
       /// (`reopen_accounts`) reopens the accounts.
       pub async fn close_accounts(&self, ids: &[u128]) -> Result<Vec<u128>, AppError> {
           let closing_ids: Vec<u128> = ids.iter().map(|_| generate_transfer_id()).collect();
           let transfers = ids
               .iter()
               .zip(&closing_ids)
               .map(|(&account, &closing)| {
                   tb::Transfer::new(closing)
                       .with_debit_account_id(account)
                       .with_credit_account_id(ACCOUNT_CLOSING_TB_ID)
                       .with_amount(0)
                       .with_ledger(LEDGER_INR_PAISA)
                       .with_code(ACCOUNT_CLOSING_CODE)
                       .with_flags(TransferFlags::PENDING | TransferFlags::CLOSING_DEBIT)
               })
               .collect();
           self.client
               .create_transfers(link_chain(transfers))
               .await
               .map_err(|e| classify_transfer_error(e, "close_accounts"))?;
           tracing::info!(accounts = ?ids, closing_transfers = ?closing_ids, "Closed TB accounts");
           Ok(closing_ids)
       }

       /// Reopens accounts closed by `close_accounts`: voids the closing
       /// transfers, linked.
       pub async fn reopen_accounts(&self, closing_ids: &[u128]) -> Result<(), AppError> {
           let transfers = closing_ids
               .iter()
               .map(|&closing| {
                   tb::Transfer::new(generate_transfer_id())
                       .with_pending_id(closing)
                       .with_flags(TransferFlags::VOID_PENDING_TRANSFER)
               })
               .collect();
           self.client
               .create_transfers(link_chain(transfers))
               .await
               .map_err(|e| AppError::TigerBeetleError(format!("reopen_accounts failed: {e:?}")))?;
           tracing::info!(closing_transfers = ?closing_ids, "Reopened TB accounts");
           Ok(())
       }
   ```

Run: `pbx 'cargo build -p pba-service && cargo test -p pba-service --bin pba-service transfer_error_tests'`
Expected: builds (with `never used` warnings until Step 8); 3 passed.

- [ ] **Step 7: Write the close module with failing tests**

Add `pub mod account_close;` to `crates/pba_service/src/service.rs` as the first line.

Create `crates/pba_service/src/service/account_close.rs`; `check_empty` is `todo!()` for now:

```rust
//! Closing an account: only when it is empty, and race-free (D11).
//!
//! 1. Read the account's TigerBeetle accounts. Any posted balance →
//!    `AccountNotEmpty`; any pending credit or debit →
//!    `AccountHasPendingTransactions`.
//! 2. Close them in TigerBeetle with one pending, zero-amount closing transfer
//!    each (`CLOSING_DEBIT`), linked. From here TigerBeetle refuses every new
//!    transfer on them.
//! 3. Read them again. If anything arrived between 1 and 2, void the closing
//!    transfers (which reopens the accounts) and refuse as in 1.
//!
//! The caller then writes `closed` to PG under the account's row lock, and
//! reopens the accounts if that write fails. A retry after a lost PG write
//! finds the TigerBeetle accounts closed already and skips step 2.

use crate::error::AppError;
use crate::repository::ledger_repo::{LedgerAccountState, LedgerRepo};

/// The closing transfers a close created; none when TigerBeetle had the
/// accounts closed already.
#[derive(Debug, Default)]
pub struct LedgerClose {
    closing_ids: Vec<u128>,
}

/// Pure: `Ok` when the accounts hold no money and no holds.
pub fn check_empty(states: &[LedgerAccountState]) -> Result<(), AppError> {
    todo!()
}

/// Steps 1–3 for the TigerBeetle accounts `tb_account_ids`.
pub async fn close_in_ledger(
    ledger: &LedgerRepo,
    tb_account_ids: &[u128],
) -> Result<LedgerClose, AppError> {
    let before = ledger.account_states(tb_account_ids).await?;
    if let Err(refusal) = check_empty(&before) {
        if before.iter().any(|s| s.closed) {
            tracing::error!(
                tb_account_ids = ?tb_account_ids,
                "TigerBeetle has accounts closed that PG has open, and they are not empty; \
                 void their closing transfers (code 900) from the admin TigerBeetle explorer to reopen them"
            );
        }
        return Err(refusal);
    }
    let open: Vec<u128> = before.iter().filter(|s| !s.closed).map(|s| s.id).collect();
    if open.is_empty() {
        // An earlier close closed TigerBeetle, and its PG write was lost.
        return Ok(LedgerClose::default());
    }
    let closed = LedgerClose {
        closing_ids: ledger.close_accounts(&open).await?,
    };
    match ledger
        .account_states(tb_account_ids)
        .await
        .and_then(|after| check_empty(&after))
    {
        Ok(()) => Ok(closed),
        Err(e) => {
            reopen_or_log(ledger, &closed).await;
            Err(e)
        }
    }
}

/// Reopens what `close` closed. If TigerBeetle refuses, logs the closing
/// transfers so an operator can void them from the admin TigerBeetle explorer.
pub async fn reopen_or_log(ledger: &LedgerRepo, close: &LedgerClose) {
    if close.closing_ids.is_empty() {
        return;
    }
    if let Err(e) = ledger.reopen_accounts(&close.closing_ids).await {
        tracing::error!(
            closing_transfers = ?close.closing_ids,
            error = %e,
            "Failed to reopen accounts in TigerBeetle; void these closing transfers from the admin TigerBeetle explorer"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(posted: u64, credits_pending: u64, debits_pending: u64) -> LedgerAccountState {
        LedgerAccountState {
            id: 1,
            posted,
            credits_pending,
            debits_pending,
            closed: false,
        }
    }

    #[test]
    fn empty_accounts_can_close() {
        assert!(check_empty(&[state(0, 0, 0), state(0, 0, 0)]).is_ok());
    }

    #[test]
    fn money_on_either_pool_refuses_with_the_total() {
        assert!(matches!(
            check_empty(&[state(200, 0, 0), state(300, 0, 0)]),
            Err(AppError::AccountNotEmpty { posted: 500 })
        ));
    }

    #[test]
    fn a_pending_credit_or_debit_refuses_with_the_total() {
        assert!(matches!(
            check_empty(&[state(0, 200, 0), state(0, 0, 50)]),
            Err(AppError::AccountHasPendingTransactions { pending: 250 })
        ));
    }

    #[test]
    fn money_is_reported_before_holds() {
        assert!(matches!(
            check_empty(&[state(100, 200, 0)]),
            Err(AppError::AccountNotEmpty { posted: 100 })
        ));
    }
}
```

Run: `pbx 'cargo test -p pba-service --bin pba-service account_close'`
Expected: 4 tests panic with `not yet implemented`.

- [ ] **Step 8: Implement `check_empty` and use the close in both services**

```rust
pub fn check_empty(states: &[LedgerAccountState]) -> Result<(), AppError> {
    let posted = states.iter().fold(0u64, |sum, s| sum.saturating_add(s.posted));
    if posted > 0 {
        return Err(AppError::AccountNotEmpty { posted });
    }
    let pending = states.iter().fold(0u64, |sum, s| {
        sum.saturating_add(s.credits_pending)
            .saturating_add(s.debits_pending)
    });
    if pending > 0 {
        return Err(AppError::AccountHasPendingTransactions { pending });
    }
    Ok(())
}
```

Run: `pbx 'cargo test -p pba-service --bin pba-service account_close'`
Expected: 4 passed.

In `crates/pba_service/src/service/pb_account_service.rs`, add `use crate::service::account_close::{close_in_ledger, reopen_or_log, LedgerClose};` and replace `update_status` with:

```rust
    /// Changes the account's status under a row lock, so concurrent changes
    /// run one at a time. Setting the current status again returns the
    /// account unchanged; a move the transition table forbids is refused. A
    /// close first closes both pools in TigerBeetle (`close_in_ledger`), and
    /// reopens them if the PG write then fails.
    pub async fn update_status(
        &self,
        id: Uuid,
        to: AccountStatus,
    ) -> Result<PurposeBoundAccount, AppError> {
        let mut tx = self.account_repo.pool().begin().await?;
        let account = self
            .account_repo
            .get_account_for_update_in_tx(&mut tx, id)
            .await?;
        if account.status == to {
            return Ok(account);
        }
        if !account.status.can_transition_to(to) {
            return Err(AppError::InvalidStatusTransition {
                from: account.status,
                to,
            });
        }
        let close = if to == AccountStatus::Closed {
            close_in_ledger(
                &self.ledger_repo,
                &[account.tb_self_account_id, account.tb_others_account_id],
            )
            .await?
        } else {
            LedgerClose::default()
        };
        match self.write_status(tx, id, to).await {
            Ok(updated) => Ok(updated),
            Err(e) => {
                reopen_or_log(&self.ledger_repo, &close).await;
                Err(e)
            }
        }
    }

    async fn write_status(
        &self,
        mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
        id: Uuid,
        to: AccountStatus,
    ) -> Result<PurposeBoundAccount, AppError> {
        let updated = self
            .account_repo
            .update_status_in_tx(&mut tx, id, to)
            .await?;
        tx.commit().await?;
        Ok(updated)
    }
```

In `crates/pba_service/src/service/normal_account_service.rs`, add the same import and replace `update_status` with:

```rust
    /// Changes the account's status under a row lock, so concurrent changes
    /// run one at a time. Setting the current status again returns the
    /// account unchanged; a move the transition table forbids is refused. A
    /// close first closes the account in TigerBeetle (`close_in_ledger`), and
    /// reopens it if the PG write then fails.
    pub async fn update_status(
        &self,
        id: Uuid,
        to: AccountStatus,
    ) -> Result<NormalAccount, AppError> {
        let mut tx = self.normal_account_repo.pool().begin().await?;
        let account = self
            .normal_account_repo
            .get_account_for_update_in_tx(&mut tx, id)
            .await?;
        if account.status == to {
            return Ok(account);
        }
        if !account.status.can_transition_to(to) {
            return Err(AppError::InvalidStatusTransition {
                from: account.status,
                to,
            });
        }
        let close = if to == AccountStatus::Closed {
            close_in_ledger(&self.ledger_repo, &[account.tb_account_id]).await?
        } else {
            LedgerClose::default()
        };
        match self.write_status(tx, id, to).await {
            Ok(updated) => Ok(updated),
            Err(e) => {
                reopen_or_log(&self.ledger_repo, &close).await;
                Err(e)
            }
        }
    }

    async fn write_status(
        &self,
        mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
        id: Uuid,
        to: AccountStatus,
    ) -> Result<NormalAccount, AppError> {
        let updated = self
            .normal_account_repo
            .update_status_in_tx(&mut tx, id, to)
            .await?;
        tx.commit().await?;
        Ok(updated)
    }
```

Run: `pbx 'cargo build -p pba-service && cargo test -p pba-service --bin pba-service && just lint'`
Expected: builds; all pass; lint clean (no `never used` warnings left).

- [ ] **Step 9: Regenerate the SDK and run the scenarios**

Run (host): `just smithy-validate && just smithy-build` (delete the orphan file if it appears).
Restart: `pbx 'just e2e-stop && just e2e-start'`.
Run: `pbx 'PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name "close|[Cc]losing|after the close|closed"'`
Expected: all pass, including the transition outlines (they close empty accounts) and the closed-account scenarios in `deposits.feature`, `payments.feature`, `withdrawals.feature` and `accounts.feature`.

Then: `pbx 'just e2e-stop && just api-e2e'` → all pass.

- [ ] **Step 10: Document the close**

In `README.md`, append to the **Account status** paragraph:

```markdown
An account closes only when it holds no money and no open holds (`409 AccountNotEmpty`, `409 AccountHasPendingTransactions`). Its TigerBeetle accounts close with it, so a transfer that races the close is refused (`409 AccountNotActive`).
```

- [ ] **Step 11: Commit**

Run: `pbx 'just fmt && just lint'`.

```bash
git add crates/pba_service/src/error.rs \
        crates/pba_service/src/repository/ledger_repo.rs \
        crates/pba_service/src/service.rs \
        crates/pba_service/src/service/account_close.rs \
        crates/pba_service/src/service/pb_account_service.rs \
        crates/pba_service/src/service/normal_account_service.rs \
        crates/pba_service/tests/steps/account_status_steps.rs \
        crates/pba_service/tests/features/account_status.feature \
        crates/pba_service/tests/features/payments.feature \
        crates/pba_service/tests/features/withdrawals.feature \
        model/account.smithy model/normal_account.smithy \
        README.md
git commit -m "feat(service): close an account only when empty, race-free"
git add crates/pba_client crates/pba_service/src/api/openapi.json
git commit -m "chore(sdk): regenerate pba_client"
```

---

### Task 7: Admin — available balance, settling controls and close confirmation (E)

**Files:**
- Modify: `crates/pba_service/src/domain/account.rs` (`css_class`)
- Modify: `crates/pba_service/src/admin/handlers.rs` (dashboard lines 55-116; accounts list lines 163-170; `update_account_status` lines 274-299; `AccountDetailTemplate` lines 310-331; `account_detail` lines 332-424)
- Modify: `crates/pba_service/src/admin/normal_handlers.rs` (list lines 70-77; detail lines 182-245; freeze/reactivate lines 249-300)
- Modify: `crates/pba_service/src/admin.rs:84-91`
- Modify: `crates/pba_service/templates/admin/account_detail.html:6-72`, `normal_account_detail.html:6-57`, `dashboard.html`, `templates/base.html:620-622`
- Modify: `crates/pba_service/tests/ui_e2e.rs`, `tests/ui_steps/mod.rs`
- Create: `crates/pba_service/tests/ui_steps/status_steps.rs`, `crates/pba_service/tests/ui_features/account_status_admin.feature`

- [ ] **Step 1: Write the UI steps**

In `crates/pba_service/tests/ui_e2e.rs`, add to `UiWorld` after `last_refund_id`:

```rust
    /// The message of the last `confirm()` dialog a status button asked, if any
    last_confirm_message: Option<String>,
```

and `last_confirm_message: None,` in `Default`.

In `crates/pba_service/tests/ui_steps/mod.rs`, add `pub mod status_steps;` after `pub mod purpose_steps;`.

Create `crates/pba_service/tests/ui_steps/status_steps.rs`:

```rust
//! Admin UI steps for account status and available balances.

use cucumber::{then, when};
use std::time::Duration;
use tokio::time::sleep;

use crate::UiWorld;

/// Path of the admin page of the PB or normal account under test.
fn account_page(world: &UiWorld, kind: &str) -> String {
    if kind == "PB" {
        format!(
            "/admin/accounts/{}",
            world.account_id.clone().expect("No PB account")
        )
    } else {
        format!(
            "/admin/normal-accounts/{}",
            world
                .last_normal_account_id
                .clone()
                .expect("No normal account")
        )
    }
}

async fn open_account_page(world: &mut UiWorld, kind: &str) -> String {
    let url = world.url(&account_page(world, kind));
    let page = world.ensure_page().await;
    page.goto(url).await.expect("Failed to open the account page");
    sleep(Duration::from_millis(400)).await;
    let page = world.ensure_page().await;
    page.content().await.expect("Failed to read the account page")
}

/// The value of the first `data-<attr>="…"` attribute on the page.
fn data_attribute(content: &str, attr: &str) -> Option<String> {
    let marker = format!("data-{attr}=\"");
    let start = content.find(&marker)? + marker.len();
    let end = content[start..].find('"')?;
    Some(content[start..start + end].to_string())
}

/// The amount written in the element marked `data-available="<which>"`,
/// as shown ("30.00"), without the ₹ sign.
fn available_amount(content: &str, which: &str) -> Option<String> {
    let marker = format!("data-available=\"{which}\"");
    let at = content.find(&marker)?;
    let text = &content[at..];
    let text = &text[text.find('>')? + 1..];
    let text = &text[..text.find('<')?];
    let digits = text.find(|c: char| c.is_ascii_digit())?;
    Some(
        text[digits..]
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect(),
    )
}

/// Clicks a status button on the account page. `window.confirm` is replaced
/// first, so the dialog's message is recorded and answered with `accept`.
async fn click_status_button(world: &mut UiWorld, label: &str, kind: &str, accept: bool) {
    open_account_page(world, kind).await;
    let js = format!(
        r#"
        (() => {{
            let asked = null;
            window.confirm = (message) => {{ asked = message; return {accept}; }};
            const button = Array.from(document.querySelectorAll("form.status-form button"))
                .find(b => b.textContent.trim() === {label:?});
            if (!button) throw new Error("No status button labelled " + {label:?});
            button.click();
            return asked;
        }})()
        "#
    );
    let page = world.ensure_page().await;
    let asked: Option<String> = page
        .evaluate(js)
        .await
        .expect("Failed to click the status button")
        .into_value()
        .expect("The click script returns the confirm message or null");
    world.last_confirm_message = asked;
    sleep(Duration::from_millis(1000)).await;
}

#[when(regex = r#"^I click "([^"]*)" on the (PB|normal) account page and (accept|dismiss) the confirmation$"#)]
async fn click_with_confirmation(world: &mut UiWorld, label: String, kind: String, answer: String) {
    click_status_button(world, &label, &kind, answer == "accept").await;
}

#[when(regex = r#"^I click "([^"]*)" on the (PB|normal) account page$"#)]
async fn click_without_confirmation(world: &mut UiWorld, label: String, kind: String) {
    click_status_button(world, &label, &kind, true).await;
}

#[then(regex = r#"^the confirmation asked "([^"]*)"$"#)]
async fn confirmation_asked(world: &mut UiWorld, expected: String) {
    let asked = world
        .last_confirm_message
        .as_deref()
        .expect("No confirmation was asked");
    assert!(asked.contains(&expected), "Confirmation was {asked:?}");
}

#[then("no confirmation was asked")]
async fn no_confirmation_asked(world: &mut UiWorld) {
    assert!(
        world.last_confirm_message.is_none(),
        "Unexpected confirmation {:?}",
        world.last_confirm_message
    );
}

/// Reads the page the last status button landed on, without reloading it.
#[then(regex = r#"^the page shows the status error "([^"]*)"$"#)]
async fn status_error_shown(world: &mut UiWorld, expected: String) {
    let page = world.ensure_page().await;
    let content = page.content().await.expect("Failed to read the page");
    let at = content
        .find("id=\"status-error\"")
        .unwrap_or_else(|| panic!("No status error on the page"));
    assert!(
        content[at..].contains(&expected),
        "Expected status error containing {expected:?}"
    );
}

#[then(regex = r#"^the (PB|normal) account page shows the status "([^"]*)"$"#)]
async fn page_shows_status(world: &mut UiWorld, kind: String, expected: String) {
    let content = open_account_page(world, &kind).await;
    assert_eq!(
        data_attribute(&content, "status").as_deref(),
        Some(expected.as_str()),
        "{kind} account page status"
    );
}

#[then(regex = r#"^the (PB|normal) account page shows available (self|others|total|balance) as "([^"]*)"$"#)]
async fn page_shows_available(world: &mut UiWorld, kind: String, which: String, expected: String) {
    let content = open_account_page(world, &kind).await;
    assert_eq!(
        available_amount(&content, &which).as_deref(),
        Some(expected.as_str()),
        "{kind} account page available {which}"
    );
}

#[then("the withdrawal link should be visible")]
async fn withdrawal_link_visible(world: &mut UiWorld) {
    let page = world.ensure_page().await;
    let content = page.content().await.expect("Failed to read the page");
    assert!(
        content.contains("/withdrawal\" role=\"button\""),
        "Withdrawal link should be visible"
    );
}
```

- [ ] **Step 2: Write the failing UI scenarios**

Create `crates/pba_service/tests/ui_features/account_status_admin.feature`:

```gherkin
Feature: Account status and available balance in the admin UI

  Scenario: The normal account page shows what a pending transfer leaves available
    Given a normal account exists for holder "as-ui-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "as-ui-01" with origin IFSC "HDFC0097001" and account number "9097001001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination, set amount 2000, mark as pending, and submit
    Then the normal account page shows available balance as "30.00"

  Scenario: The PB account page shows what a pending reversal leaves available
    Given a normal account exists for holder "as-ui-02"
    And the normal account has balance 5000
    And a "health" account exists for holder "as-ui-02" with origin IFSC "HDFC0097002" and account number "9097002001"
    When I navigate to the transfer form for the normal account
    And I select the PB account as destination and submit a transfer of 2000 paisa
    Then I land on the transfer detail page
    When I open the reverse form for that transfer
    And I select "Hold as pending" mode
    And I submit the reverse form
    Then the PB account page shows available others as "0.00"
    And the PB account page shows available total as "0.00"

  Scenario: Settle and resume a PB account
    Given a "health" account exists for holder "as-ui-03" with origin IFSC "HDFC0097003" and account number "9097003001"
    When I click "Settle" on the PB account page
    Then no confirmation was asked
    And the PB account page shows the status "settling"
    And the deposit link should not be visible
    And the withdrawal link should be visible
    When I click "Resume" on the PB account page
    Then the PB account page shows the status "active"

  Scenario: Closing a PB account asks for confirmation
    Given a "health" account exists for holder "as-ui-04" with origin IFSC "HDFC0097004" and account number "9097004001"
    When I click "Close" on the PB account page and dismiss the confirmation
    Then the confirmation asked "Close this account?"
    And the PB account page shows the status "active"

  Scenario: Freezing a PB account asks for confirmation
    Given a "health" account exists for holder "as-ui-05" with origin IFSC "HDFC0097005" and account number "9097005001"
    When I click "Freeze" on the PB account page and accept the confirmation
    Then the confirmation asked "Freeze this account?"
    And the PB account page shows the status "frozen"

  Scenario: A refused close shows the reason
    Given a "health" account exists for holder "as-ui-06" with origin IFSC "HDFC0097006" and account number "9097006001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I click "Close" on the PB account page and accept the confirmation
    Then the page shows the status error "still holds"
    And the PB account page shows the status "active"

  Scenario: A normal account with money can't be closed
    Given a normal account exists for holder "as-ui-07"
    And the normal account has balance 5000
    When I click "Close" on the normal account page and accept the confirmation
    Then the confirmation asked "Close this account?"
    And the page shows the status error "still holds"
    And the normal account page shows the status "active"

  Scenario: An empty normal account closes
    Given a normal account exists for holder "as-ui-08"
    When I click "Close" on the normal account page and accept the confirmation
    Then the normal account page shows the status "closed"
```

Run: `pbx 'just e2e-stop; just e2e-start'`, then `pbx 'PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test ui_e2e -- --name "available|[Ss]ettle|confirmation|refused close|closes|be closed"'`
Expected: FAIL: no `data-available`, no `data-status`, no `status-form` buttons, no error box.

- [ ] **Step 3: A CSS class per status**

In `impl AccountStatus` (`crates/pba_service/src/domain/account.rs`), add:

```rust
    /// The admin pages' CSS class for this status.
    pub fn css_class(&self) -> &'static str {
        match self {
            Self::Active => "status-active",
            Self::Settling => "status-settling",
            Self::Frozen => "status-frozen",
            Self::Closed => "status-closed",
        }
    }
```

In `crates/pba_service/templates/base.html`, after `.status-frozen { … }` (line 621), add:

```css
        .status-settling { color: var(--primary); font-weight: 600; }
```

Replace the four `match …status.as_str() { "active" => "status-active", … }.to_string()` blocks with `….status.css_class().to_string()`: `admin/handlers.rs` lines 164-170 (`a.status`) and 358-364 (`account.status`); `admin/normal_handlers.rs` lines 71-77 (`a.status`) and 225-231 (`account.status`).

- [ ] **Step 4: PB account page**

In `crates/pba_service/src/admin/handlers.rs`:

1. In `AccountDetailTemplate` (lines 312-331), after `pending_others: String,` add:
   ```rust
       available_self: String,
       available_others: String,
       available_total: String,
       /// Why the last status change was refused, shown above the cards.
       status_error: Option<String>,
   ```
2. Rename `pub async fn account_detail(State(state): State<AppState>, Path(account_id): Path<Uuid>) -> Response {` to `async fn render_account_detail(state: &AppState, account_id: Uuid, status_error: Option<String>) -> Response {` (its body uses `state.` already; nothing else changes inside but the template literal), and add above it:
   ```rust
   pub async fn account_detail(
       State(state): State<AppState>,
       Path(account_id): Path<Uuid>,
   ) -> Response {
       render_account_detail(&state, account_id, None).await
   }
   ```
3. In the `AccountDetailTemplate { … }` literal, after `pending_others: fmt(balance.pending_others),` add:
   ```rust
           available_self: fmt(balance.available_self()),
           available_others: fmt(balance.available_others()),
           available_total: fmt(balance.available_total()),
           status_error,
   ```
4. In `update_account_status`, replace the `Err(e) => { … }` arm with:
   ```rust
           Err(e) => {
               tracing::warn!(account_id = %account_id, error = %e, "Status change refused");
               render_account_detail(&state, account_id, Some(e.to_string())).await
           }
   ```

In `crates/pba_service/templates/admin/account_detail.html`, replace lines 12-72 (from `<div class="page-actions">` to the `</div>` closing the stat grid) with:

```html
    <div class="page-actions">
        {% if status == "active" %}
        <a href="{{ prefix }}/admin/accounts/{{ id }}/deposit" role="button" class="outline">Deposit</a>
        <a href="{{ prefix }}/admin/accounts/{{ id }}/payment" role="button" class="outline">Pay merchant</a>
        {% endif %}
        {% if status == "active" || status == "settling" %}
        <a href="{{ prefix }}/admin/accounts/{{ id }}/withdrawal" role="button">Withdraw</a>
        {% endif %}
    </div>
</div>

{% if let Some(err) = status_error %}
<div class="error-box" id="status-error"><strong>Status not changed:</strong> {{ err }}</div>
{% endif %}

<div class="grid">
    <article class="stat-card stat-success">
        <p class="stat-label">Self pool</p>
        <p class="stat-value">₹{{ self_balance }}</p>
        {% if pending_self != "0.00" %}
        <p class="stat-hint"><span class="badge pill-pending">+ ₹{{ pending_self }} pending</span></p>
        {% else %}
        <p class="stat-hint">Withdrawable funds</p>
        {% endif %}
        <p class="stat-hint" data-available="self">Available ₹{{ available_self }}</p>
    </article>
    <article class="stat-card stat-primary">
        <p class="stat-label">Others pool</p>
        <p class="stat-value">₹{{ others_balance }}</p>
        {% if pending_others != "0.00" %}
        <p class="stat-hint"><span class="badge pill-pending">+ ₹{{ pending_others }} pending</span></p>
        {% else %}
        <p class="stat-hint">Purpose-restricted funds</p>
        {% endif %}
        <p class="stat-hint" data-available="others">Available ₹{{ available_others }}</p>
    </article>
    <article class="stat-card">
        <p class="stat-label">Total balance</p>
        <p class="stat-value">₹{{ total_balance }}</p>
        <p class="stat-hint">Self + Others posted</p>
        <p class="stat-hint" data-available="total">Available ₹{{ available_total }}</p>
    </article>
    <article class="stat-card">
        <p class="stat-label">Status</p>
        <p class="stat-value {{ status_class }}" data-status="{{ status }}" style="font-size: 1.125rem; padding-top: 0.5rem; text-transform: capitalize;">{{ status }}</p>
        <div class="stat-hint">
            {% if status != "closed" %}
                {% if status != "active" %}
                <form method="post" action="{{ prefix }}/admin/accounts/{{ id }}/status" class="inline-form status-form">
                    <input type="hidden" name="status" value="active">
                    <button type="submit" class="btn btn-xs">{% if status == "settling" %}Resume{% else %}Activate{% endif %}</button>
                </form>
                {% endif %}
                {% if status != "settling" %}
                <form method="post" action="{{ prefix }}/admin/accounts/{{ id }}/status" class="inline-form status-form">
                    <input type="hidden" name="status" value="settling">
                    <button type="submit" class="btn btn-xs secondary">Settle</button>
                </form>
                {% endif %}
                {% if status != "frozen" %}
                <form method="post" action="{{ prefix }}/admin/accounts/{{ id }}/status" class="inline-form status-form" onsubmit="return confirm('Freeze this account? Only posting or voiding existing holds stays allowed until it is reactivated.');">
                    <input type="hidden" name="status" value="frozen">
                    <button type="submit" class="btn btn-xs secondary">Freeze</button>
                </form>
                {% endif %}
                <form method="post" action="{{ prefix }}/admin/accounts/{{ id }}/status" class="inline-form status-form" onsubmit="return confirm('Close this account? A closed account cannot be reopened. It closes only when it holds no money and no pending holds.');">
                    <input type="hidden" name="status" value="closed">
                    <button type="submit" class="btn btn-xs btn-danger">Close</button>
                </form>
            {% endif %}
        </div>
    </article>
</div>
```

The existing UI helper `submit_status_change` finds the hidden `status` inputs and submits their form with `form.submit()`, which skips `onsubmit`, so the existing freeze/close steps keep working.

- [ ] **Step 5: Normal account page**

In `crates/pba_service/src/admin/normal_handlers.rs`:

1. In `NormalAccountDetailTemplate` (lines 184-197), after `pending: String,` add:
   ```rust
       available: String,
       /// Why the last status change was refused.
       status_error: Option<String>,
   ```
2. Rename `pub async fn normal_account_detail(State(state): State<AppState>, Path(account_id): Path<Uuid>) -> Response {` (line 199) to `async fn render_normal_account_detail(state: &AppState, account_id: Uuid, status_error: Option<String>) -> Response {`, keep its body, and add above it:
   ```rust
   pub async fn normal_account_detail(
       State(state): State<AppState>,
       Path(account_id): Path<Uuid>,
   ) -> Response {
       render_normal_account_detail(&state, account_id, None).await
   }
   ```
   In the `NormalAccountDetailTemplate { … }` literal, after `pending: fmt(balance.pending),` add:
   ```rust
           available: fmt(balance.available()),
           status_error,
   ```
3. Replace `freeze_normal_account` and `reactivate_normal_account` (lines 249-300, with their section comment) with:
   ```rust
   // ---------------------------------------------------------------------------
   // Status
   // ---------------------------------------------------------------------------

   #[derive(Deserialize)]
   pub struct UpdateNormalStatusForm {
       status: String,
   }

   pub async fn update_normal_account_status(
       State(state): State<AppState>,
       Path(account_id): Path<Uuid>,
       axum::extract::Form(form): axum::extract::Form<UpdateNormalStatusForm>,
   ) -> Response {
       let Some(status) = AccountStatus::from_str(&form.status) else {
           return (StatusCode::BAD_REQUEST, "Invalid status").into_response();
       };
       match state
           .normal_account_service
           .update_status(account_id, status)
           .await
       {
           Ok(_) => Redirect::to(&prefixed(
               &state,
               &format!("/admin/normal-accounts/{account_id}"),
           ))
           .into_response(),
           Err(e) => {
               tracing::warn!(account_id = %account_id, error = %e, "Normal account status change refused");
               render_normal_account_detail(&state, account_id, Some(e.to_string())).await
           }
       }
   }
   ```

In `crates/pba_service/src/admin.rs`, replace the `/freeze` and `/reactivate` routes (lines 84-91) with:

```rust
        .route(
            "/admin/normal-accounts/{account_id}/status",
            axum::routing::post(normal_handlers::update_normal_account_status),
        )
```

In `crates/pba_service/templates/admin/normal_account_detail.html`:

1. Replace the page actions (lines 12-18) with:
   ```html
       <div class="page-actions">
           {% if status == "active" %}
           <a href="{{ prefix }}/admin/normal-accounts/{{ id }}/deposit" role="button" class="outline">Deposit</a>
           {% endif %}
           {% if status == "active" || status == "settling" %}
           <a href="{{ prefix }}/admin/normal-accounts/{{ id }}/withdrawal" role="button" class="outline">Withdraw</a>
           {% endif %}
           {% if status == "active" %}
           <a href="{{ prefix }}/admin/normal-accounts/{{ id }}/transfer" role="button">Transfer to PB →</a>
           {% endif %}
       </div>
   ```
2. After the closing `</div>` of `page-header`, add:
   ```html

   {% if let Some(err) = status_error %}
   <div class="error-box" id="status-error"><strong>Status not changed:</strong> {{ err }}</div>
   {% endif %}
   ```
3. Status card class (line 22): `{% if status == "active" %}stat-success{% else if status == "settling" %}stat-primary{% else if status == "frozen" %}stat-warn{% else %}stat-danger{% endif %}`.
4. Balance card hint (line 30): keep the pending line, and add after it `<p class="stat-hint">Available ₹{{ available }}</p>`.
5. After the `Balance:` row of the details grid (line 41), add:
   ```html
               <div><strong>Available:</strong></div><div class="mono" data-available="balance">₹{{ available }}</div>
   ```
6. Replace the status cell (lines 43-57, from `<div>` after `Status:` to its closing `</div>`) with:
   ```html
               <div>
                   <span class="{{ status_class }}" data-status="{{ status }}">{{ status }}</span>
                   {% if status != "closed" %}
                   &nbsp;
                   {% if status != "active" %}
                   <form method="post" action="{{ prefix }}/admin/normal-accounts/{{ id }}/status" class="inline-form status-form">
                       <input type="hidden" name="status" value="active">
                       <button type="submit" class="btn-sm outline" style="color: var(--success); border-color: var(--success);">{% if status == "settling" %}Resume{% else %}Reactivate{% endif %}</button>
                   </form>
                   {% endif %}
                   {% if status != "settling" %}
                   <form method="post" action="{{ prefix }}/admin/normal-accounts/{{ id }}/status" class="inline-form status-form">
                       <input type="hidden" name="status" value="settling">
                       <button type="submit" class="btn-sm outline secondary">Settle</button>
                   </form>
                   {% endif %}
                   {% if status != "frozen" %}
                   <form method="post" action="{{ prefix }}/admin/normal-accounts/{{ id }}/status" class="inline-form status-form" onsubmit="return confirm('Freeze this account? Only posting or voiding existing holds stays allowed until it is reactivated.');">
                       <input type="hidden" name="status" value="frozen">
                       <button type="submit" class="btn-sm outline secondary">Freeze</button>
                   </form>
                   {% endif %}
                   <form method="post" action="{{ prefix }}/admin/normal-accounts/{{ id }}/status" class="inline-form status-form" onsubmit="return confirm('Close this account? A closed account cannot be reopened. It closes only when it holds no money and no pending holds.');">
                       <input type="hidden" name="status" value="closed">
                       <button type="submit" class="btn-sm outline" style="color: var(--danger); border-color: var(--danger);">Close</button>
                   </form>
                   {% endif %}
               </div>
   ```

- [ ] **Step 6: Count every status on the dashboard**

In `dashboard` (`crates/pba_service/src/admin/handlers.rs`), replace:

```rust
    let total_pb = pb_active + pb_frozen + pb_closed;
    let total_normal = normal_active + normal_frozen;
```

with:

```rust
    // Totals count every status, settling and closed included.
    let total_pb: i64 = pb_status_counts.iter().map(|(_, count)| count).sum();
    let total_normal: i64 = normal_status_counts.iter().map(|(_, count)| count).sum();
```

In `templates/admin/dashboard.html`, replace `<p class="stat-hint">Active + frozen</p>` with `<p class="stat-hint">All statuses</p>`.

- [ ] **Step 7: Run the UI suite**

Run: `pbx 'cargo build -p pba-service --all-targets && just lint'`
Expected: builds; lint clean.

Run: `pbx 'just e2e-stop; just ui-e2e'`
Expected: all pass: the new feature, `admin_ui.feature` ("Action links hidden on frozen account"), and the `tests/features` scenarios the UI suite runs (freeze, reactivate and close through the status forms).

Run: `pbx 'just api-e2e'`
Expected: all pass (the API suite is unaffected; a sanity check).

- [ ] **Step 8: Commit**

Run: `pbx 'just fmt'`.

```bash
git add crates/pba_service/src/domain/account.rs \
        crates/pba_service/src/admin.rs \
        crates/pba_service/src/admin/handlers.rs \
        crates/pba_service/src/admin/normal_handlers.rs \
        crates/pba_service/templates/base.html \
        crates/pba_service/templates/admin/account_detail.html \
        crates/pba_service/templates/admin/normal_account_detail.html \
        crates/pba_service/templates/admin/dashboard.html \
        crates/pba_service/tests/ui_e2e.rs \
        crates/pba_service/tests/ui_steps/mod.rs \
        crates/pba_service/tests/ui_steps/status_steps.rs \
        crates/pba_service/tests/ui_features/account_status_admin.feature
git commit -m "feat(admin): available balance, settling controls and close confirmation"
```

---

### Task 8: Final verification

No commit, unless the wording check finds something to fix.

- [ ] **Step 1: Run everything**

```bash
pbx 'just fmt-check'
pbx 'just lint'
pbx 'cargo test -p pba-service --bin pba-service'
pbx 'just api-e2e'
pbx 'just ui-e2e'
```

On the host: `just smithy-validate`.
Expected: all clean and green.

- [ ] **Step 2: Check the wording of the diff**

Run: `git diff pba-stack/1-foundations -- crates model README.md ':!crates/pba_client' ':!crates/pba_service/src/api/openapi.json'`
Read the added comments, messages, test names, feature text and docs. They describe flows in PBA terms (deposits, payments, transfers, reversals, refunds, pools, holds) and name no client or client product. Fix any that don't, in a `docs:` or `test:` commit.

- [ ] **Step 3: Push and open the PR (only when asked)**

Push with `git push -u origin pba-stack/2-account-status` and open the PR against `pba-stack/1-foundations`. The description covers:
- the table under "What changes for API callers";
- D11, D14, D15;
- the commit list as review order, with the `chore(sdk)` commits marked "generated, skip";
- the test plan: `just fmt-check`, `just lint`, unit tests, `just api-e2e`, `just ui-e2e`, `just smithy-validate`.

---

## Not in this PR

- **Status checks on the new operations** (deposit refunds, partial reversals, two-phase withdrawals, PB → normal transfers). Each gets them in its own PR, through `AccountStatus::check`.
- **A pending PB withdrawal lowering `available_self`.** PB withdrawals are single-phase until PR 5, so no API creates a pending self-pool debit yet; `available_self()` is unit-tested.
- **Showing the account-closing sentinel** on the admin system-accounts page.
- **Admin TigerBeetle explorer guards.** Its pending page can void a closing transfer (code 900), which reopens a closed account in TigerBeetle while PG keeps it `closed`; PG still refuses every operation on it. That is also how an operator recovers when a reopen fails (the service logs the closing transfer ids).
- **Idempotency checks on deposits, payments and normal → PB transfers** (D7).

## Found during research, not fixed here

- **The five sentinel accounts are created as one linked chain** (`init_sentinel_accounts`). TigerBeetle fails a chain as a whole when any account in it already exists, so a sentinel added to the chain later is never created on a ledger where the others exist. This PR creates the account-closing sentinel in its own call and leaves the chain as is.
- **TigerBeetle client calls outside a status change have no timeout.** While TigerBeetle is unreachable, the poller's cycle waits on its call (rows stay `pending`, as D15 wants), and so do requests. Status changes bound theirs: each TigerBeetle call on the close path waits at most 10 s (`LEDGER_CALL_TIMEOUT`; running out is a lost answer and reopens), and the wait for the account's row lock at most 15 s (`STATUS_CHANGE_LOCK_TIMEOUT`; then 500 `InternalServerError`, "another status change on this account is in progress; retry").
- **`classify_transfer_error` reads `LinkedEventFailed` as an overdraft** for every linked create, whatever made the chain fail. This PR puts closed accounts first; other causes still read as `ExceedsBalance`. The close has its own classifier (`classify_close_error`): every refusal of a close is a 500 `TigerBeetleError` naming the event that failed.
- **The admin transfer form lists every PB account**, settling, frozen and closed ones included; the service refuses the transfer.
- **The TigerBeetle close-account recipe** says pending transfers on a closed account "can't be posted or voided"; the reference and the 0.16.78 state machine allow voiding them. This plan follows the state machine.

## Self-review against the stack plan

| Stack plan PR 2 item | Task |
|---|---|
| A / D14. `resolve_pending_transfers_linked` (linked chain, per-event errors, `LinkedEventFailed`) | 1 (`post_/void_pending_transfers_linked`, `linked_outcomes`) |
| A / D14. `resolve_holds`, `plan_linked_retry` with its five unit cases | 1 |
| A / D14. `resolve_refund_legs` through `resolve_holds`; warning kept; "Known limitation" removed | 1 |
| A / D15. `TransactionType::posted_status()` and its tests | 2 |
| A / D15. Poller: lock with `SKIP LOCKED`, void distinct non-zero ids through `resolve_holds`, write `plan_hold_update(Void, …, posted_status)`, log a hold found posted at `warn`, rows stay pending when TigerBeetle doesn't answer, zero-id rows voided in PG with a warning, no status check | 2 |
| A. `lock_pending_group_in_tx`; `void_if_pending` and `void_pending_by_correlation` removed | 2 |
| A tests: two-leg refund post after timeout still 409 with both legs voided; deposit, transfer and two-leg refund recorded as posted by the poller | 1, 2 (existing scenario kept green; three new ones) |
| B. `PoolBalance` pending debits and `available_*`; `SingleBalance::pending_debits` and `available()`; split on available; `InsufficientFunds` with available; DTOs, handlers, Smithy | 3 |
| B tests: split falls through to self; available never negative; pending reversal in `pending_debits_others`; payment around a hold; pending transfer lowers normal `available` | 3 |
| C. `Settling`; five predicates; the 10 call sites; post/void check; messages keep the codes; K7; Smithy `SETTLING` | 4 |
| C tests: status × operation matrix; unknown status → 400 | 4 |
| D. `can_transition_to` and every pair; `InvalidStatusTransition`; same status → 200 | 5 |
| D / D11. `AccountNotEmpty`, `AccountHasPendingTransactions`; close sequence with pending zero-amount `CLOSING_DEBIT` transfers, linked for PB; re-check and reopen; Smithy | 6 |
| D tests: close refused with a balance, with an open hold; close succeeds when empty; Closed → Active refused; deposit to a closed account fails | 6 (plus the existing closed-account scenarios) |
| E. Available; settling badge; Settle/Resume; confirmation for Close and Freeze; refusal reason; the same on the normal-account page with Close | 7 |
| E tests: available shown; confirmation shown; refusal reason shown | 7 |

**Where this plan differs from the stack plan, and why:**
- **Line numbers follow this branch**, not `main`: PR 1 moved most of them.
- **The ledger exposes `post_pending_transfers_linked` and `void_pending_transfers_linked` returning `LinkedEventOutcome`**, not one function taking the action and returning `Option<CreateTransferErrorKind>`. This keeps TigerBeetle types out of the service layer and the service's `HoldAction` out of the repository.
- **`seen_from` converts a fallback void's answer into the asked action's terms**, so `resolve_holds` returns resolutions relative to `action` as the stack plan specifies, and `plan_hold_update` works unchanged per leg.
- **`lock_pending_group_in_tx` takes the whole group or nothing** (`None` when any row is locked) and returns rows whatever their status; the poller filters `pending`. Taking part of a group could void one refund leg on its own.
- **Task 1's first scenario resolves a leg in TigerBeetle directly** (new step), the only deterministic way to show a half-applied refund before the fix.
- **The normal → PB transfer pre-check also uses `available`.** Design C2 lists it; the stack plan's part B left it out.
- **Commit 4 (B) is three commits**: the feature, `chore(sdk)`, and `test(e2e)` for the steps that read the new balance fields. Those steps need the regenerated SDK, and every commit must compile.
- **Commit 6 (D) is two commits**, transitions and close, each followed by `chore(sdk)`. Closing TigerBeetle accounts is a separate review concern.
- **Status changes run under a `FOR UPDATE` lock on the account row**, so concurrent transitions and closes serialise. The stack plan didn't say how D was made safe against concurrent changes.
- **New `AccountClosed` → 409 `AccountNotActive`.** D11 relies on TigerBeetle refusing a transfer that races the close; without the mapping that refusal is a 500.
- **The close counterparty is a new sentinel, `u128::MAX − 15`, with transfer code 900**, created in its own `create_accounts` call. The stack plan said "a sentinel".
- **A retry after a lost PG write** reads TigerBeetle's `closed` flag and skips the closing transfer, instead of relying on `debit_account_already_closed`.
- **`AccountHasPendingTransactions` carries the pending amount**, like `AccountNotEmpty` carries the posted one.
- **Post/void of a transfer checks both accounts**; a closed account on either side refuses.
- **The `AccountNotActive` message keeps its `PB account not active:` prefix** and appends the status and use, so existing feature assertions on the prefix keep passing.
- **Closed rows of the status matrix are set in PG directly**: an account with money or holds can no longer be closed through the API, and those rows model accounts closed before the rules.
- **Two existing scenarios change**: "Payment on a closed account is rejected" and "Withdrawal on a closed account is rejected" no longer fund the account first, since only empty accounts close.
- **`HoldOperation` gains `AccountNotActiveError`**, listed first so the OpenAPI 409 for post/void stays `TransactionNotPendingError`.
- **The normal-account admin `/freeze` and `/reactivate` routes are replaced by one `/status` route**, like the PB page, so Settle and Close need no extra routes.
- **The dashboard totals count every status**; with `settling`, the old sum of named statuses would drop accounts.
- **A timed-out pending row with `tb_transfer_id = 0` is voided in PG, with a warning**, instead of being logged at `error` and left pending. Nothing can post such a row through the API, and any TigerBeetle transfer made for it expires on its own; leaving it pending would log on every poller cycle forever. Decided 2026-12-13.
