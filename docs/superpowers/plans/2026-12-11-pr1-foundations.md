# PR 1 — Safe Holds, Idempotency Checks and Typed Errors: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make post, void and retry of holds, payment refunds and transfer reversals safe, and give SDK clients a typed error for every error the server returns.

**Architecture:**
- **Typed errors.** Every error response names its Smithy error shape in the `x-amzn-errortype` header, which the generated SDK reads; the JSON body is unchanged. The Smithy model lists every error each operation returns.
- **Holds.** One module (`service/hold.rs`) turns TigerBeetle's answer to a post or void into the status the PG rows take and the response the caller gets. Deposits, transfers and payment refunds all go through it.
- **Idempotency.** One module (`service/idempotency.rs`) checks that a replayed key carries the same request. Payment refunds and transfer reversals use it.

**Tech stack:** Rust, Axum 0.8, SQLx (PostgreSQL), TigerBeetle 0.16 (`tigerbeetle-unofficial` 0.14.28), Smithy with the generated `pba_client` SDK (restJson1), cucumber-rs 0.22 end-to-end tests.

**Stack:** PR 1 of 6. See `docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-pr-stack.md` §5 PR 1.
**Branch:** `pba-stack/1-foundations`, from `main`.
**Decisions applied:** D3, D7, D8 and D13 (stack doc §4).

---

## What changes for API callers

| Area | Before | After |
|---|---|---|
| Error responses | Body `{error, message}` only. SDK clients get every error as "unhandled". | Same body, plus an `x-amzn-errortype` header naming the Smithy shape, for example `AccountNotActiveError`. SDK clients get typed errors. |
| Smithy model | Many operations don't list the errors they return. | Every operation lists every error it returns. Nothing listed today is removed. |
| Post of an expired hold | 500 `TigerBeetleError`, row left `pending` (K4). | 409 `TransactionNotPending`, row `voided`. |
| Void of an expired hold | 500 for deposits and transfers. | 200 with the row `voided` (D3). |
| Post that finds the hold already voided in TigerBeetle while PG still says pending | Payment refunds: rows marked `settled` (K3). Others: 409, row left `pending`. | 409 `TransactionNotPending`, rows `voided`. |
| Repeating a deposit post or void | 409 `TransactionNotPending`. | 200 with the row unchanged (**D13**), like transfers and refunds already do. The opposite action still gets 409. |
| Posting or voiding either leg of a transfer (the normal-account leg or the PB-side leg) through a deposit endpoint | Posts the TigerBeetle transfer and updates only that one row. | 404 `TransactionNotFound`. |
| Posting or voiding a non-transfer row through a transfer endpoint | 409 `TransactionNotPending`. | 404 `TransactionNotFound`. |
| Payment refund or reversal with a reused key and a different request | Returns the earlier row, or 500 if the key belongs to another operation (K2). | 422 `IdempotencyKeyConflict` naming the field that differs. |
| Two concurrent payment refunds with the same key | The second gets 500 (unique index). | Both get the same refund. |
| Requests sent at the same moment with the same key, on deposits, payments, withdrawals, normal → PB transfers and reversals | The second gets 500, with raw Postgres text in the message. | One transaction is made; every request gets the answer a retry sent afterwards would get. |

**D13 (new, follows from D3).** Repeating a deposit post or void returns 200 with the row, the same as transfers and refunds. Without it, a void after expiry would return 200 or 409 depending on whether the timeout poller had already voided the row.

---

## Background the engineer needs

- **Holds.**
  - A hold is a pending TigerBeetle transfer, with one PG row per leg in `transactions`:
    - a deposit has one row;
    - a transfer or reversal has two rows sharing `correlation_id`;
    - a payment refund has one or two rows sharing `correlation_id`, with one TigerBeetle transfer per row.
  - TigerBeetle times holds out on its own.
  - The poller (`src/service/pending_timeout.rs`) marks timed-out PG rows `voided` without calling TigerBeetle. It runs every second in the e2e stack (`process-compose.test.yml`).
- **TigerBeetle is the source of truth.**
  - Once a hold is posted, voided or expired, that state is final.
  - After any post or void, write the state TigerBeetle reports to PG, even if PG already says something else. For example, the poller may have voided the row a few milliseconds before TigerBeetle accepted a post.
- **TigerBeetle error kinds** (`tb::error::CreateTransferErrorKind`): `PendingTransferAlreadyPosted` (code 33), `PendingTransferAlreadyVoided` (34), `PendingTransferExpired` (35).
- **The SDK and error types.**
  - The SDK reads the error type from the `x-amzn-errortype` header (`crates/pba_client/src/json_errors.rs:80-86`).
  - `pba_client::error::ProvideErrorMetadata::code()` returns that value on any `SdkError`, whether or not the operation's model lists the shape.
- **Crate layout.** `pba-service` is a binary crate (`src/main.rs`, no `lib.rs`); unit tests live in `#[cfg(test)]` modules.

### Commands

| What | Command |
|---|---|
| Unit tests, filtered | `cargo test -p pba-service --bin pba-service <filter>` |
| All unit tests | `cargo test -p pba-service --bin pba-service` |
| Format, lint | `just fmt` · `just fmt-check` · `just lint` |
| Full API e2e (starts and stops the stack) | `just api-e2e` |
| One e2e scenario while the stack is up | `just e2e-start` once, then `PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name '<scenario-name regex>'`; `just e2e-stop` at the end |
| UI e2e | `just ui-e2e` |
| Smithy | `just smithy-validate` · `just smithy-build` (regenerates `crates/pba_client/` and `crates/pba_service/src/api/openapi.json`) |

---

## File map

| File | Change |
|---|---|
| `crates/pba_service/src/error.rs` | `smithy_error_type()`; `x-amzn-errortype` header; `TbPendingAlreadyResolved` → `PendingAlreadyPosted` / `PendingAlreadyVoided` / `PendingExpired`; `IdempotencyKeyConflict` |
| `crates/pba_service/src/repository/ledger_repo.rs` | `map_pending_resolution_kind()`; `classify_pending_resolution_error` uses it |
| `crates/pba_service/src/repository/transaction_repo.rs` | `update_status_by_correlation()`, `update_status_in_tx()` |
| `crates/pba_service/src/domain/transaction.rs` | `TransactionRecord::is_deposit()` |
| `crates/pba_service/src/service.rs` | register `hold` and `idempotency` |
| `crates/pba_service/src/service/hold.rs` | **new**: hold resolution |
| `crates/pba_service/src/service/idempotency.rs` | **new**: replay check |
| `crates/pba_service/src/service/pb_deposit_service.rs`, `normal_deposit_service.rs` | post/void through `hold.rs`; only deposits accepted |
| `crates/pba_service/src/service/transfer_service.rs` | post/void through `hold.rs`; reversal replay check |
| `crates/pba_service/src/service/pb_payment_service.rs` | refund post/void through `hold.rs`; refund replay check after the lock |
| `model/common.smithy`, `deposit.smithy`, `transfer.smithy` | new error shapes |
| `model/*.smithy` | complete `errors` lists |
| `crates/pba_client/`, `crates/pba_service/src/api/openapi.json` | regenerated |
| `crates/pba_service/tests/e2e.rs` | `error_kind()`, `pba_error()`, one World field |
| `crates/pba_service/tests/steps/*.rs` | typed error capture; three new step files |
| `crates/pba_service/tests/features/*.feature` | updated assertions; new `hold_expiry.feature` |
| `README.md` | errors and holds note |

---

### Task 0: Branch and docs commit

**Files:** none changed.

- [ ] **Step 1: Create the branch**

```bash
git checkout main
git pull --ff-only
git checkout -b pba-stack/1-foundations
```

- [ ] **Step 2: Commit the design and plans**

The task list (`docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-tasks.md`) stays out of the repo, because it maps the work to a client's use cases.

```bash
git add docs/superpowers/specs/2026-12-10-refunds-payouts-account-status-design.md \
        docs/superpowers/plans/2026-12-10-refunds-payouts-account-status-pr-stack.md \
        docs/superpowers/plans/2026-12-11-pr1-foundations.md
git commit -m "docs: design and PR plan for refunds, payouts and account status"
```

---

### Task 1: Name the Smithy shape in every error response

**Files:**
- Modify: `crates/pba_service/src/error.rs` (new `impl AppError` block after the `Display` impl; `IntoResponse` at lines 127-176; new test module at the end)

- [ ] **Step 1: Write the failing tests**

Append to `crates/pba_service/src/error.rs`:

```rust
#[cfg(test)]
mod smithy_error_type_tests {
    use super::*;
    use axum::response::IntoResponse;
    use http_body_util::BodyExt;

    async fn body_json(resp: axum::response::Response) -> serde_json::Value {
        let (_parts, body) = resp.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn pb_and_normal_not_active_share_one_shape() {
        assert_eq!(
            AppError::PbAccountNotActive("a".into()).smithy_error_type(),
            "AccountNotActiveError"
        );
        assert_eq!(
            AppError::NormalAccountNotActive("a".into()).smithy_error_type(),
            "AccountNotActiveError"
        );
    }

    #[test]
    fn exceeds_balance_is_insufficient_funds() {
        assert_eq!(
            AppError::ExceedsBalance.smithy_error_type(),
            "InsufficientFundsError"
        );
    }

    #[test]
    fn database_and_ledger_failures_are_internal_server_errors() {
        assert_eq!(
            AppError::DatabaseError("x".into()).smithy_error_type(),
            "InternalServerError"
        );
        assert_eq!(
            AppError::TigerBeetleError("x".into()).smithy_error_type(),
            "InternalServerError"
        );
    }

    #[tokio::test]
    async fn response_names_the_shape_in_the_errortype_header() {
        let resp = AppError::PbAccountNotActive("acc-1".into()).into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);
        assert_eq!(
            resp.headers().get("x-amzn-errortype").unwrap(),
            "AccountNotActiveError"
        );
    }

    #[tokio::test]
    async fn json_body_is_unchanged() {
        let resp = AppError::PbAccountNotActive("acc-1".into()).into_response();
        let body = body_json(resp).await;
        assert_eq!(body["error"], "PbAccountNotActive");
        assert_eq!(body["message"], "PB account not active: acc-1");
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p pba-service --bin pba-service smithy_error_type_tests`
Expected: compile error, `no method named smithy_error_type found for enum AppError`.

- [ ] **Step 3: Add `smithy_error_type()`**

In `crates/pba_service/src/error.rs`, after the closing `}` of `impl std::fmt::Display for AppError`, add:

```rust
impl AppError {
    /// Name of the Smithy error shape for this error. It is sent in the
    /// `x-amzn-errortype` header, which generated SDK clients use to return a
    /// typed error. The match has no wildcard: a new variant does not compile
    /// until it is mapped here.
    pub fn smithy_error_type(&self) -> &'static str {
        match self {
            Self::PbAccountNotFound(_) | Self::NormalAccountNotFound(_) => "AccountNotFoundError",
            Self::PbAccountNotActive(_) | Self::NormalAccountNotActive(_) => {
                "AccountNotActiveError"
            }
            Self::PurposeTypeNotFound(_) => "PurposeTypeNotFoundError",
            Self::InsufficientFunds { .. } | Self::ExceedsBalance => "InsufficientFundsError",
            Self::InvalidMcc { .. } => "InvalidMccError",
            Self::TransactionNotFound(_) => "TransactionNotFoundError",
            Self::TransactionNotPending(_) | Self::TbPendingAlreadyResolved => {
                "TransactionNotPendingError"
            }
            Self::FundingTypeRequired => "FundingTypeRequiredError",
            Self::TrustDepositRequiresTransfer => "TrustDepositRequiresTransferError",
            Self::TransferNotReversible(_, _) => "TransferNotReversibleError",
            Self::TransferAlreadyReversed(_) => "TransferAlreadyReversedError",
            Self::ReversalAmountInvalid { .. } => "ReversalAmountInvalidError",
            Self::RefundNotRefundable(_, _) => "RefundNotRefundableError",
            Self::RefundAmountInvalid { .. } => "RefundAmountInvalidError",
            Self::PaymentFullyRefunded(_) => "PaymentFullyRefundedError",
            Self::Validation(_) => "ValidationError",
            Self::Unauthorized(_) => "UnauthorizedError",
            Self::Forbidden(_) => "ForbiddenError",
            Self::TigerBeetleError(_) | Self::DatabaseError(_) => "InternalServerError",
        }
    }
}
```

- [ ] **Step 4: Set the header**

In `impl IntoResponse for AppError`, replace the end of `into_response`:

```rust
        let body = ErrorBody {
            error: error_type.to_string(),
            message: self.to_string(),
        };

        (status, axum::Json(body)).into_response()
```

with:

```rust
        let shape = self.smithy_error_type();
        let body = ErrorBody {
            error: error_type.to_string(),
            message: self.to_string(),
        };

        let mut response = (status, axum::Json(body)).into_response();
        response.headers_mut().insert(
            axum::http::HeaderName::from_static("x-amzn-errortype"),
            axum::http::HeaderValue::from_static(shape),
        );
        response
```

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test -p pba-service --bin pba-service smithy_error_type_tests`
Expected: 5 passed.

- [ ] **Step 6: Commit**

```bash
git add crates/pba_service/src/error.rs
git commit -m "feat(api): name the Smithy error shape in the x-amzn-errortype header"
```

---

### Task 2: Error shapes and complete error lists in the Smithy model

**Files:**
- Modify: `model/common.smithy`, `model/deposit.smithy`, `model/transfer.smithy` (new shapes)
- Modify: every `model/*.smithy` file with operations (`errors` lists)
- Modify: `crates/pba_service/src/error.rs` (test)
- Regenerate: `crates/pba_client/`, `crates/pba_service/src/api/openapi.json`

> **Changed during review: shared error lists use mixins.** `InternalServerError` is declared once, on the service. The common error groups are operation mixins in `model/common.smithy`:
> - `AuthenticatedOperation`
> - `AccountOperation`
> - `MoneyMovementOperation`
> - `HoldOperation`
> - `LegacyDepositErrors`
>
> Each operation lists only its own errors on top of its mixin. The generated OpenAPI is byte-identical to the flat lists, and the SDK only reorders each operation's error variants. Two rules:
> - **Order.** OpenAPI keeps the last error listed for each status, so `LegacyDepositErrors` comes before `HoldOperation`.
> - **Comments.** Mixins carry `//` comments, not `///`, because a doc comment on a mixin is inherited by every operation that has none of its own.

- [ ] **Step 1: Write the failing test**

Add inside `mod smithy_error_type_tests` in `crates/pba_service/src/error.rs`:

```rust
    /// Every Smithy model file, compiled in so the test can check shape names.
    const MODEL_FILES: [&str; 10] = [
        include_str!("../../../model/account.smithy"),
        include_str!("../../../model/common.smithy"),
        include_str!("../../../model/deposit.smithy"),
        include_str!("../../../model/main.smithy"),
        include_str!("../../../model/normal_account.smithy"),
        include_str!("../../../model/payment.smithy"),
        include_str!("../../../model/purpose.smithy"),
        include_str!("../../../model/transaction.smithy"),
        include_str!("../../../model/transfer.smithy"),
        include_str!("../../../model/withdrawal.smithy"),
    ];

    /// One value of every `AppError` variant. Add new variants here too.
    fn one_of_each() -> Vec<AppError> {
        vec![
            AppError::PbAccountNotFound("a".into()),
            AppError::PbAccountNotActive("a".into()),
            AppError::NormalAccountNotFound("a".into()),
            AppError::NormalAccountNotActive("a".into()),
            AppError::PurposeTypeNotFound("p".into()),
            AppError::InsufficientFunds {
                requested: 2,
                available: 1,
            },
            AppError::InvalidMcc {
                mcc: "1".into(),
                purpose_code: "p".into(),
            },
            AppError::TransactionNotFound("t".into()),
            AppError::TransactionNotPending("t".into()),
            AppError::FundingTypeRequired,
            AppError::TrustDepositRequiresTransfer,
            AppError::TransferNotReversible("t".into(), "not_posted".into()),
            AppError::TransferAlreadyReversed("t".into()),
            AppError::ReversalAmountInvalid {
                requested: 2,
                original: 1,
            },
            AppError::RefundNotRefundable("t".into(), "wrong_type".into()),
            AppError::RefundAmountInvalid {
                requested: 2,
                remaining: 1,
            },
            AppError::PaymentFullyRefunded("t".into()),
            AppError::ExceedsBalance,
            AppError::TbPendingAlreadyResolved,
            AppError::TigerBeetleError("x".into()),
            AppError::DatabaseError("x".into()),
            AppError::Unauthorized("x".into()),
            AppError::Forbidden("x".into()),
            AppError::Validation("x".into()),
        ]
    }

    #[test]
    fn every_error_maps_to_a_shape_defined_in_the_model() {
        for err in one_of_each() {
            let shape = err.smithy_error_type();
            let needle = format!("structure {shape} {{");
            let defined = MODEL_FILES.iter().any(|file| file.contains(&needle));
            assert!(
                defined,
                "{err:?} maps to {shape}, which model/*.smithy does not define"
            );
        }
    }
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p pba-service --bin pba-service every_error_maps_to_a_shape`
Expected: FAIL with `FundingTypeRequired maps to FundingTypeRequiredError, which model/*.smithy does not define`.

- [ ] **Step 3: Add the shared error shapes**

Append to `model/common.smithy`:

```smithy
/// The request is malformed or a field is out of range.
@error("client")
@httpError(400)
structure ValidationError {
    @required
    error: String
    @required
    message: String
}

/// Missing or invalid credentials.
@error("client")
@httpError(401)
structure UnauthorizedError {
    @required
    error: String
    @required
    message: String
}

/// The caller is authenticated but may not do this.
@error("client")
@httpError(403)
structure ForbiddenError {
    @required
    error: String
    @required
    message: String
}

/// An unexpected failure in the service, its database or its ledger.
/// Retry with the same idempotency key where the operation takes one.
@error("server")
@httpError(500)
structure InternalServerError {
    @required
    error: String
    @required
    message: String
}
```

Append to `model/deposit.smithy`:

```smithy
/// A deposit without origin bank details must say who funded it (`funding_type`).
@error("client")
@httpError(400)
structure FundingTypeRequiredError {
    @required
    error: String
    @required
    message: String
}

/// Trust-funded money reaches a PB account through a normal-account transfer, not a deposit.
@error("client")
@httpError(400)
structure TrustDepositRequiresTransferError {
    @required
    error: String
    @required
    message: String
}
```

Append to `model/transfer.smithy`:

```smithy
/// The transfer can't be reversed in its current state. The message names the
/// reason: `not_posted`, `is_itself_a_reversal` or `wrong_type`.
@error("client")
@httpError(409)
structure TransferNotReversibleError {
    @required
    error: String
    @required
    message: String
}

/// The transfer has already been reversed.
@error("client")
@httpError(409)
structure TransferAlreadyReversedError {
    @required
    error: String
    @required
    message: String
}

/// The reversal amount is zero or larger than the transfer.
@error("client")
@httpError(400)
structure ReversalAmountInvalidError {
    @required
    error: String
    @required
    message: String
}
```

- [ ] **Step 4: Run the test to verify it passes**

Run: `cargo test -p pba-service --bin pba-service every_error_maps_to_a_shape`
Expected: PASS.

- [ ] **Step 5: Complete every operation's `errors` list**

Set each operation's `errors` to the list below.
- **Add, never remove.** The lists keep every shape listed today, including ones the server never sends (`DepositNotFoundError`, `DepositNotPendingError`, `AccountNotFoundError` on post/void). Removing a shape removes a variant from the generated SDK and breaks client code that matches it.
- **Where the list goes.** For operations with no `errors` line today (`CreateNormalAccount`, `ListNormalAccounts`, `ListAllTransactions`, `ListPurposeTypes`), add the line right after `output`.
- **What's left out.** Variants the API can't trigger are not listed, for example `ExceedsBalance` on deposits and `PbAccountNotFound` on refunds. `ForbiddenError` is defined but not listed, because nothing returns it yet.

Format, using `DepositToPBAccount` as the example:

```smithy
    errors: [
        AccountNotFoundError
        AccountNotActiveError
        FundingTypeRequiredError
        TrustDepositRequiresTransferError
        UnauthorizedError
        InternalServerError
    ]
```

| File | Operation | `errors` |
|---|---|---|
| account.smithy | `CreatePBAccount`, `CreateAccount` | PurposeTypeNotFoundError, ValidationError, UnauthorizedError, InternalServerError |
| account.smithy | `GetPBAccount`, `GetAccount`, `GetPBAccountBalance`, `GetBalance`, `UpdatePBAccountStatus`, `UpdateAccountStatus` | AccountNotFoundError, UnauthorizedError, InternalServerError |
| deposit.smithy | `DepositToPBAccount`, `Deposit` | AccountNotFoundError, AccountNotActiveError, FundingTypeRequiredError, TrustDepositRequiresTransferError, UnauthorizedError, InternalServerError |
| deposit.smithy | `PostPBAccountDeposit`, `PostDeposit`, `VoidPBAccountDeposit`, `VoidDeposit` | AccountNotFoundError, DepositNotFoundError, DepositNotPendingError, TransactionNotFoundError, TransactionNotPendingError, UnauthorizedError, InternalServerError |
| payment.smithy | `MakePBAccountPayment`, `MakePayment` | AccountNotFoundError, AccountNotActiveError, InvalidMccError, InsufficientFundsError, UnauthorizedError, InternalServerError |
| payment.smithy | `RefundPBAccountPayment` | AccountNotFoundError, AccountNotActiveError, TransactionNotFoundError, RefundNotRefundableError, RefundAmountInvalidError, PaymentFullyRefundedError, UnauthorizedError, InternalServerError |
| payment.smithy | `PostPBAccountRefund`, `VoidPBAccountRefund` | AccountNotFoundError, TransactionNotFoundError, TransactionNotPendingError, UnauthorizedError, InternalServerError |
| withdrawal.smithy | `WithdrawFromPBAccount`, `Withdraw` | AccountNotFoundError, AccountNotActiveError, InsufficientFundsError, UnauthorizedError, InternalServerError |
| transaction.smithy | `ListPBAccountTransactions`, `ListTransactions` | AccountNotFoundError, UnauthorizedError, InternalServerError |
| transaction.smithy | `ListAllTransactions` | UnauthorizedError, InternalServerError |
| normal_account.smithy | `CreateNormalAccount` | ValidationError, UnauthorizedError, InternalServerError |
| normal_account.smithy | `GetNormalAccount`, `GetNormalAccountBalance`, `ListNormalAccountTransactions` | AccountNotFoundError, UnauthorizedError, InternalServerError |
| normal_account.smithy | `ListNormalAccounts` | UnauthorizedError, InternalServerError |
| normal_account.smithy | `UpdateNormalAccountStatus` | AccountNotFoundError, ValidationError, UnauthorizedError, InternalServerError |
| normal_account.smithy | `DepositToNormalAccount` | AccountNotFoundError, AccountNotActiveError, ValidationError, UnauthorizedError, InternalServerError |
| normal_account.smithy | `PostNormalAccountDeposit`, `VoidNormalAccountDeposit` | AccountNotFoundError, DepositNotFoundError, DepositNotPendingError, TransactionNotFoundError, TransactionNotPendingError, UnauthorizedError, InternalServerError |
| normal_account.smithy | `WithdrawFromNormalAccount` | AccountNotFoundError, AccountNotActiveError, InsufficientFundsError, ValidationError, UnauthorizedError, InternalServerError |
| transfer.smithy | `TransferToPBAccount` | AccountNotFoundError, AccountNotActiveError, InsufficientFundsError, ValidationError, UnauthorizedError, InternalServerError |
| transfer.smithy | `PostNormalAccountTransfer`, `VoidNormalAccountTransfer` | AccountNotFoundError, TransactionNotFoundError, TransactionNotPendingError, UnauthorizedError, InternalServerError |
| transfer.smithy | `ReverseNormalAccountTransfer` | AccountNotFoundError, AccountNotActiveError, TransactionNotFoundError, TransferNotReversibleError, TransferAlreadyReversedError, ReversalAmountInvalidError, InsufficientFundsError, ValidationError, UnauthorizedError, InternalServerError |
| purpose.smithy | `ListPurposeTypes` | InternalServerError |
| purpose.smithy | `GetPurposeType` | PurposeTypeNotFoundError, InternalServerError |

The purpose-type operations are public (`@auth([])`), so they don't list `UnauthorizedError`.

- [ ] **Step 6: Validate and regenerate**

Run: `just smithy-validate`
Expected: no `ERROR` or `DANGER` lines. A `NOTE` that `ForbiddenError` is unreferenced is fine.

Run: `just smithy-build`
Expected: `SDK generated at crates/pba_client/` and `OpenAPI spec generated at …/openapi.json`.

Run: `grep -c 'InternalServerError' crates/pba_client/src/operation/get_pb_account.rs`
Expected: a number greater than 0.

- [ ] **Step 7: Build everything**

Run: `cargo build --all-targets`
Expected: builds. The e2e steps don't match on generated error variants, so the new variants don't break them.

- [ ] **Step 8: Commit the model, then the generated code**

```bash
git add model/ crates/pba_service/src/error.rs
git commit -m "feat(model): list every error each operation returns"
git add crates/pba_client crates/pba_service/src/api/openapi.json
git commit -m "chore(sdk): regenerate pba_client"
```

---

### Task 3: Assert error types through the SDK in the e2e tests

**Files:**
- Modify: `crates/pba_service/tests/e2e.rs`
- Create: `crates/pba_service/tests/steps/common_steps.rs`
- Modify: `crates/pba_service/tests/steps/mod.rs`, `payment_steps.rs`, `withdrawal_steps.rs`, `transfer_steps.rs`, `normal_account_steps.rs`, `deposit_steps.rs`
- Modify: `crates/pba_service/tests/features/payment_refund.feature`, `internal_transfer.feature`, `transfer_reversal.feature`, `normal_account_lifecycle.feature`

- [ ] **Step 1: Add the helpers**

In `crates/pba_service/tests/e2e.rs`, after `pub struct PbaError { … }`, add:

```rust
/// The Smithy error shape the server named in `x-amzn-errortype`, without the
/// trailing `Error`: `AccountNotActiveError` → `AccountNotActive`.
/// "unknown" when the call failed before the server answered.
pub fn error_kind<E: pba_client::error::ProvideErrorMetadata>(err: &E) -> String {
    match err.code() {
        Some(code) => code.strip_suffix("Error").unwrap_or(code).to_string(),
        None => "unknown".to_string(),
    }
}

/// A recorded SDK error: the shape kind and the server's message.
pub fn pba_error<E>(err: &E) -> PbaError
where
    E: pba_client::error::ProvideErrorMetadata + std::fmt::Debug,
{
    PbaError {
        kind: error_kind(err),
        message: Some(
            err.message()
                .map(str::to_string)
                .unwrap_or_else(|| format!("{err:?}")),
        ),
    }
}
```

- [ ] **Step 2: Add the shared error-message step**

Create `crates/pba_service/tests/steps/common_steps.rs`:

```rust
use cucumber::then;

use crate::PbaWorld;

#[then(regex = r#"^the error message contains "([^"]*)"$"#)]
async fn error_message_contains(world: &mut PbaWorld, expected: String) {
    let err = world
        .last_error
        .as_ref()
        .expect("Expected an error but none was recorded");
    let message = err.message.as_deref().unwrap_or("");
    assert!(
        message.contains(&expected),
        "expected '{expected}' in error message {message:?}"
    );
}
```

In `crates/pba_service/tests/steps/mod.rs`, add `pub mod common_steps;` as the first line.

- [ ] **Step 3: Replace the debug-string matching**

Every replacement has the same result:

```rust
        Err(e) => {
            world.last_error = Some(crate::pba_error(&e));
        }
```

Apply it in these places:

1. **`payment_steps.rs`, payment error.** The block that starts `let err_str = format!("{e:?}");` and contains `err_str.contains("InvalidMcc")`. Then update the three assertions it feeds:
   - in `payment_rejected_insufficient`, `err.kind, "insufficient_funds"` → `err.kind, "InsufficientFunds"`, and the message `"Expected insufficient_funds but got: {}"` → `"Expected InsufficientFunds but got: {}"`;
   - in `payment_rejected_invalid_mcc`, `assert_eq!(err.kind, "invalid_mcc");` → `assert_eq!(err.kind, "InvalidMcc");`;
   - in `payment_rejected_not_active`, `err.kind, "account_not_active"` → `err.kind, "AccountNotActive"`, and the message `"Expected account_not_active but got: {}"` → `"Expected AccountNotActive but got: {}"`.
2. **`payment_steps.rs`, the eight refund blocks.** Each looks like this:
   ```rust
           Err(e) => {
               let s = format!("{e:?}");
               world.last_error = Some(crate::PbaError {
                   kind: classify_refund_error(&s).to_string(),
                   message: Some(s),
               });
           }
   ```
   Then delete `fn classify_refund_error` and the comment line above it.
3. **`withdrawal_steps.rs`, `attempt_withdraw`.** The block with `err_str.contains("AccountNotActive") || err_str.contains("409")`. Then update the two assertions:
   - in `withdrawal_rejected`, `assert_eq!(err.kind, "insufficient_funds");` → `assert_eq!(err.kind, "InsufficientFunds");`;
   - in `withdrawal_rejected_not_active`, `err.kind, "account_not_active"` → `err.kind, "AccountNotActive"`, and the message `"Expected account_not_active but got: {}"` → `"Expected AccountNotActive but got: {}"`.
4. **`transfer_steps.rs`, the eleven blocks** that call `extract_transfer_error_kind(&e)` and `extract_transfer_error_message(&e)`. Then delete both functions.
5. **`normal_account_steps.rs`:**
   - the two blocks with `kind: format!("{e:?}")` (normal-account create steps);
   - the three blocks with `extract_normal_deposit_error_kind(&e)`;
   - the one block with `extract_normal_withdrawal_error_kind(&e)`.

   Then delete both `extract_normal_*` functions.
6. **`deposit_steps.rs`:**
   - in `attempt_post_again` and `attempt_void_again`, replace `Err(_) => { … kind: "deposit_not_pending".into() … }` with the block above;
   - in the step that builds `kind: format!("{e:?}")` (deposit with funding type), replace that block too.

Check that nothing is left:

Run: `grep -rn 'format!("{e:?}")\|classify_refund_error\|extract_transfer_error\|extract_normal_\|err_str' crates/pba_service/tests/steps/`
Expected: only `panic!(… {e:?})` lines, no other matches.

- [ ] **Step 4: Update the feature assertions**

The server now reports one shape for both account kinds, so the features say which account through the message.

`crates/pba_service/tests/features/payment_refund.feature` line 123:

```gherkin
    Then the refund fails with "AccountNotActive"
```

`crates/pba_service/tests/features/internal_transfer.feature`:
- line 47:
  ```gherkin
      Then the transfer fails with "AccountNotActive"
      And the error message contains "Normal account not active"
  ```
- line 55:
  ```gherkin
      Then the transfer fails with "AccountNotActive"
      And the error message contains "PB account not active"
  ```

`crates/pba_service/tests/features/transfer_reversal.feature`:
- line 80:
  ```gherkin
      Then the reversal fails with "AccountNotActive"
      And the error message contains "Normal account not active"
  ```
- line 89:
  ```gherkin
      Then the reversal fails with "AccountNotActive"
      And the error message contains "PB account not active"
  ```

`crates/pba_service/tests/features/normal_account_lifecycle.feature`:
- line 52: `Then the deposit fails with "AccountNotActive"`
- line 59: `Then the withdrawal fails with "AccountNotActive"`

- [ ] **Step 5: Run the e2e suite**

Run: `just api-e2e`
Expected: all scenarios pass.

If a scenario reports kind `unknown`, its error never reached the server. If it reports a shape you didn't expect, compare it with the mapping in `smithy_error_type()`.

- [ ] **Step 6: Commit**

```bash
git add crates/pba_service/tests
git commit -m "test(e2e): assert error types through the SDK"
```

---

### Task 4: Tell posted, voided and expired holds apart

**Files:**
- Modify: `crates/pba_service/src/error.rs`
- Modify: `crates/pba_service/src/repository/ledger_repo.rs:741-761` and a new test module at the end
- Modify: `crates/pba_service/src/service/pb_payment_service.rs:711`

- [ ] **Step 1: Write the failing tests**

Append to `crates/pba_service/src/repository/ledger_repo.rs`:

```rust
#[cfg(test)]
mod pending_resolution_tests {
    use super::*;

    #[test]
    fn already_posted_has_its_own_error() {
        assert!(matches!(
            map_pending_resolution_kind(CreateTransferErrorKind::PendingTransferAlreadyPosted),
            Some(AppError::PendingAlreadyPosted)
        ));
    }

    #[test]
    fn already_voided_has_its_own_error() {
        assert!(matches!(
            map_pending_resolution_kind(CreateTransferErrorKind::PendingTransferAlreadyVoided),
            Some(AppError::PendingAlreadyVoided)
        ));
    }

    #[test]
    fn expired_has_its_own_error() {
        assert!(matches!(
            map_pending_resolution_kind(CreateTransferErrorKind::PendingTransferExpired),
            Some(AppError::PendingExpired)
        ));
    }

    #[test]
    fn other_kinds_are_left_to_the_generic_error() {
        assert!(map_pending_resolution_kind(CreateTransferErrorKind::ExceedsCredits).is_none());
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p pba-service --bin pba-service pending_resolution_tests`
Expected: compile error, `cannot find function map_pending_resolution_kind`.

- [ ] **Step 3: Split the error variant**

In `crates/pba_service/src/error.rs`:

1. Replace the variant and its doc comment:
   ```rust
       /// A pending TB transfer was already posted or voided (e.g. by a concurrent
       /// resolve call or by a LINKED chain auto-resolution). Safe to tolerate in
       /// idempotent post/void flows.
       TbPendingAlreadyResolved,
   ```
   with:
   ```rust
       /// TigerBeetle: the pending transfer was already posted. Internal: the
       /// hold helpers fold it into a resolution; if it escapes it is a 409.
       PendingAlreadyPosted,
       /// TigerBeetle: the pending transfer was already voided. Internal, as above.
       PendingAlreadyVoided,
       /// TigerBeetle: the pending transfer timed out and its funds were released.
       /// Internal, as above.
       PendingExpired,
   ```
2. In `Display`, replace:
   ```rust
               Self::TbPendingAlreadyResolved => {
                   write!(f, "Pending TB transfer already posted or voided")
               }
   ```
   with:
   ```rust
               Self::PendingAlreadyPosted => write!(f, "Pending transfer already posted"),
               Self::PendingAlreadyVoided => write!(f, "Pending transfer already voided"),
               Self::PendingExpired => write!(f, "Pending transfer expired"),
   ```
3. In `IntoResponse`, replace:
   ```rust
               AppError::TbPendingAlreadyResolved => (StatusCode::CONFLICT, "TransactionNotPending"),
   ```
   with:
   ```rust
               AppError::PendingAlreadyPosted
               | AppError::PendingAlreadyVoided
               | AppError::PendingExpired => (StatusCode::CONFLICT, "TransactionNotPending"),
   ```
4. In `smithy_error_type`, replace `Self::TransactionNotPending(_) | Self::TbPendingAlreadyResolved => {` with:
   ```rust
               Self::TransactionNotPending(_)
               | Self::PendingAlreadyPosted
               | Self::PendingAlreadyVoided
               | Self::PendingExpired => {
   ```
5. In `one_of_each()`, replace `AppError::TbPendingAlreadyResolved,` with:
   ```rust
               AppError::PendingAlreadyPosted,
               AppError::PendingAlreadyVoided,
               AppError::PendingExpired,
   ```

- [ ] **Step 4: Map the TigerBeetle kinds**

In `crates/pba_service/src/repository/ledger_repo.rs`, replace `classify_pending_resolution_error` and its doc comment (lines 741-762) with:

```rust
/// Classify a TigerBeetle error from post/void pending into an AppError: the
/// "already posted", "already voided" and "expired" outcomes get their own
/// variants (see `map_pending_resolution_kind`); anything else is the generic
/// `TigerBeetleError`.
fn classify_pending_resolution_error(
    e: tb::error::CreateTransfersError,
    context: &str,
) -> AppError {
    if let tb::error::CreateTransfersError::Api(ref api_err) = e {
        if let Some(mapped) = api_err
            .as_slice()
            .iter()
            .find_map(|individual| map_pending_resolution_kind(individual.kind()))
        {
            return mapped;
        }
    }
    AppError::TigerBeetleError(format!("{context} failed: {e:?}"))
}

/// The AppError for a TigerBeetle post/void outcome that isn't a failure of the
/// ledger: the hold was already resolved, or expired.
fn map_pending_resolution_kind(kind: CreateTransferErrorKind) -> Option<AppError> {
    match kind {
        CreateTransferErrorKind::PendingTransferAlreadyPosted => {
            Some(AppError::PendingAlreadyPosted)
        }
        CreateTransferErrorKind::PendingTransferAlreadyVoided => {
            Some(AppError::PendingAlreadyVoided)
        }
        CreateTransferErrorKind::PendingTransferExpired => Some(AppError::PendingExpired),
        _ => None,
    }
}
```

- [ ] **Step 5: Keep payment refunds compiling until Task 8**

In `crates/pba_service/src/service/pb_payment_service.rs` line 711, replace:

```rust
                    Err(AppError::TbPendingAlreadyResolved) => {} // tolerate; row will be UPDATEd anyway
```

with:

```rust
                    // Replaced by the hold helper in the next commits.
                    Err(AppError::PendingAlreadyPosted | AppError::PendingAlreadyVoided) => {}
```

- [ ] **Step 6: Run the tests to verify they pass**

Run: `cargo test -p pba-service --bin pba-service pending_resolution_tests`
Expected: 4 passed.

Run: `cargo test -p pba-service --bin pba-service`
Expected: all unit tests pass, including `every_error_maps_to_a_shape_defined_in_the_model`.

- [ ] **Step 7: Commit**

```bash
git add crates/pba_service/src
git commit -m "fix(ledger): tell posted, voided and expired holds apart"
```

---

### Task 5: The hold helper

**Files:**
- Create: `crates/pba_service/src/service/hold.rs`
- Modify: `crates/pba_service/src/service.rs`

- [ ] **Step 1: Write the module with its tests, without logic**

Add `pub mod hold;` to `crates/pba_service/src/service.rs`, after `pub mod normal_withdrawal_service;`, keeping the list in alphabetical order.

Create `crates/pba_service/src/service/hold.rs` with the types and the tests. The function bodies are `todo!()` for now:

```rust
//! Posting and voiding holds (pending TigerBeetle transfers).
//!
//! TigerBeetle is the source of truth for a hold. These helpers turn its answer
//! into the status the PG rows must take and the response the caller gets, so
//! every post/void path behaves the same:
//!
//! | Asked | TigerBeetle says         | Rows become           | Response |
//! |-------|--------------------------|-----------------------|----------|
//! | Post  | applied / already posted | posted (or `settled`) | 200      |
//! | Post  | already voided           | voided                | 409      |
//! | Post  | expired                  | voided                | 409      |
//! | Void  | applied / already voided | voided                | 200      |
//! | Void  | already posted           | posted (or `settled`) | 409      |
//! | Void  | expired                  | voided                | 200      |
//!
//! Before asking TigerBeetle, a row already in the requested state answers 200
//! and a row in the other final state answers 409 (`check_row`). Because the
//! timeout poller marks rows `voided` on its own, both paths give the same
//! answer for an expired hold.

use crate::domain::transaction::{TransactionRecord, TransactionStatus};
use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::transaction_repo::TransactionRepo;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldAction {
    Post,
    Void,
}

impl HoldAction {
    /// The row status this action asks for. `posted_status` is `Settled` for
    /// payment refunds and `Posted` for everything else.
    pub fn requested_status(self, posted_status: TransactionStatus) -> TransactionStatus {
        todo!()
    }

    fn opposite_status(self, posted_status: TransactionStatus) -> TransactionStatus {
        todo!()
    }
}

/// Where a row stands before TigerBeetle is asked anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowCheck {
    /// Already in the requested state: answer 200 without calling TigerBeetle.
    AlreadyDone,
    /// Still pending: ask TigerBeetle.
    Pending,
    /// Already in the other final state: answer 409.
    Conflict,
}

pub fn check_row(
    current: TransactionStatus,
    action: HoldAction,
    posted_status: TransactionStatus,
) -> RowCheck {
    todo!()
}

/// TigerBeetle's answer to a post or void.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldResolution {
    /// TigerBeetle did what was asked.
    Applied,
    /// The hold was already in the requested state, e.g. a retry after a crash.
    AlreadyApplied,
    /// The hold had already gone the other way.
    Opposite,
    /// TigerBeetle timed the hold out and released the funds.
    Expired,
}

/// Folds TigerBeetle's "already posted", "already voided" and "expired" errors
/// into a resolution. Any other error is returned unchanged.
pub fn resolution_from_error(
    action: HoldAction,
    err: AppError,
) -> Result<HoldResolution, AppError> {
    todo!()
}

/// What to write to PG and whether to answer 409.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoldUpdate {
    pub row_status: TransactionStatus,
    pub conflict: bool,
}

pub fn plan_hold_update(
    action: HoldAction,
    resolution: HoldResolution,
    posted_status: TransactionStatus,
) -> HoldUpdate {
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::transaction::TransactionStatus::{Pending, Posted, Settled, Voided};

    fn update(row_status: TransactionStatus, conflict: bool) -> HoldUpdate {
        HoldUpdate {
            row_status,
            conflict,
        }
    }

    // ── plan_hold_update: the six rows of the module table ──

    #[test]
    fn post_applied_or_already_posted_writes_posted() {
        for r in [HoldResolution::Applied, HoldResolution::AlreadyApplied] {
            assert_eq!(plan_hold_update(HoldAction::Post, r, Posted), update(Posted, false));
        }
    }

    #[test]
    fn post_of_a_voided_hold_writes_voided_and_conflicts() {
        assert_eq!(
            plan_hold_update(HoldAction::Post, HoldResolution::Opposite, Posted),
            update(Voided, true)
        );
    }

    #[test]
    fn post_of_an_expired_hold_writes_voided_and_conflicts() {
        assert_eq!(
            plan_hold_update(HoldAction::Post, HoldResolution::Expired, Posted),
            update(Voided, true)
        );
    }

    #[test]
    fn void_applied_or_already_voided_writes_voided() {
        for r in [HoldResolution::Applied, HoldResolution::AlreadyApplied] {
            assert_eq!(plan_hold_update(HoldAction::Void, r, Posted), update(Voided, false));
        }
    }

    #[test]
    fn void_of_a_posted_hold_writes_posted_and_conflicts() {
        assert_eq!(
            plan_hold_update(HoldAction::Void, HoldResolution::Opposite, Posted),
            update(Posted, true)
        );
    }

    #[test]
    fn void_of_an_expired_hold_writes_voided_without_conflict() {
        assert_eq!(
            plan_hold_update(HoldAction::Void, HoldResolution::Expired, Posted),
            update(Voided, false)
        );
    }

    #[test]
    fn payment_refunds_post_to_settled() {
        assert_eq!(
            plan_hold_update(HoldAction::Post, HoldResolution::Applied, Settled),
            update(Settled, false)
        );
        assert_eq!(
            plan_hold_update(HoldAction::Void, HoldResolution::Opposite, Settled),
            update(Settled, true)
        );
    }

    // ── resolution_from_error ──

    #[test]
    fn same_direction_error_is_already_applied() {
        assert_eq!(
            resolution_from_error(HoldAction::Post, AppError::PendingAlreadyPosted).unwrap(),
            HoldResolution::AlreadyApplied
        );
        assert_eq!(
            resolution_from_error(HoldAction::Void, AppError::PendingAlreadyVoided).unwrap(),
            HoldResolution::AlreadyApplied
        );
    }

    #[test]
    fn other_direction_error_is_opposite() {
        assert_eq!(
            resolution_from_error(HoldAction::Post, AppError::PendingAlreadyVoided).unwrap(),
            HoldResolution::Opposite
        );
        assert_eq!(
            resolution_from_error(HoldAction::Void, AppError::PendingAlreadyPosted).unwrap(),
            HoldResolution::Opposite
        );
    }

    #[test]
    fn expired_error_is_expired_for_both_actions() {
        for action in [HoldAction::Post, HoldAction::Void] {
            assert_eq!(
                resolution_from_error(action, AppError::PendingExpired).unwrap(),
                HoldResolution::Expired
            );
        }
    }

    #[test]
    fn other_errors_pass_through() {
        let err = resolution_from_error(HoldAction::Post, AppError::TigerBeetleError("down".into()))
            .unwrap_err();
        assert!(matches!(err, AppError::TigerBeetleError(_)));
    }

    // ── check_row ──

    #[test]
    fn row_in_requested_state_is_already_done() {
        assert_eq!(check_row(Posted, HoldAction::Post, Posted), RowCheck::AlreadyDone);
        assert_eq!(check_row(Voided, HoldAction::Void, Posted), RowCheck::AlreadyDone);
        assert_eq!(check_row(Settled, HoldAction::Post, Settled), RowCheck::AlreadyDone);
    }

    #[test]
    fn pending_row_asks_tigerbeetle() {
        assert_eq!(check_row(Pending, HoldAction::Post, Posted), RowCheck::Pending);
        assert_eq!(check_row(Pending, HoldAction::Void, Settled), RowCheck::Pending);
    }

    #[test]
    fn row_in_other_final_state_conflicts() {
        assert_eq!(check_row(Voided, HoldAction::Post, Posted), RowCheck::Conflict);
        assert_eq!(check_row(Posted, HoldAction::Void, Posted), RowCheck::Conflict);
        assert_eq!(check_row(Settled, HoldAction::Void, Settled), RowCheck::Conflict);
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p pba-service --bin pba-service service::hold`
Expected: every test panics with `not yet implemented`.

- [ ] **Step 3: Implement the pure functions**

Replace the `todo!()` bodies:

```rust
    pub fn requested_status(self, posted_status: TransactionStatus) -> TransactionStatus {
        match self {
            Self::Post => posted_status,
            Self::Void => TransactionStatus::Voided,
        }
    }

    fn opposite_status(self, posted_status: TransactionStatus) -> TransactionStatus {
        match self {
            Self::Post => TransactionStatus::Voided,
            Self::Void => posted_status,
        }
    }
```

```rust
pub fn check_row(
    current: TransactionStatus,
    action: HoldAction,
    posted_status: TransactionStatus,
) -> RowCheck {
    if current == action.requested_status(posted_status) {
        RowCheck::AlreadyDone
    } else if current == TransactionStatus::Pending {
        RowCheck::Pending
    } else {
        RowCheck::Conflict
    }
}
```

```rust
pub fn resolution_from_error(
    action: HoldAction,
    err: AppError,
) -> Result<HoldResolution, AppError> {
    match (action, err) {
        (HoldAction::Post, AppError::PendingAlreadyPosted)
        | (HoldAction::Void, AppError::PendingAlreadyVoided) => {
            Ok(HoldResolution::AlreadyApplied)
        }
        (HoldAction::Post, AppError::PendingAlreadyVoided)
        | (HoldAction::Void, AppError::PendingAlreadyPosted) => Ok(HoldResolution::Opposite),
        (_, AppError::PendingExpired) => Ok(HoldResolution::Expired),
        (_, other) => Err(other),
    }
}
```

```rust
pub fn plan_hold_update(
    action: HoldAction,
    resolution: HoldResolution,
    posted_status: TransactionStatus,
) -> HoldUpdate {
    match resolution {
        HoldResolution::Applied | HoldResolution::AlreadyApplied => HoldUpdate {
            row_status: action.requested_status(posted_status),
            conflict: false,
        },
        HoldResolution::Opposite => HoldUpdate {
            row_status: action.opposite_status(posted_status),
            conflict: true,
        },
        HoldResolution::Expired => HoldUpdate {
            row_status: TransactionStatus::Voided,
            conflict: action == HoldAction::Post,
        },
    }
}
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p pba-service --bin pba-service service::hold`
Expected: 14 passed.

- [ ] **Step 5: Add the TigerBeetle call and the single-row helper**

Append to `hold.rs`, above `#[cfg(test)]`. They aren't unit-tested here: they wrap I/O, and the e2e scenarios in Tasks 6–8 cover them.

```rust
/// Asks TigerBeetle to post or void the hold `tb_transfer_id`.
pub async fn resolve_hold(
    ledger: &LedgerRepo,
    tb_transfer_id: u128,
    action: HoldAction,
) -> Result<HoldResolution, AppError> {
    let result = match action {
        HoldAction::Post => ledger.post_pending_transfer(tb_transfer_id).await,
        HoldAction::Void => ledger.void_pending_transfer(tb_transfer_id).await,
    };
    match result {
        Ok(()) => Ok(HoldResolution::Applied),
        Err(err) => resolution_from_error(action, err),
    }
}

/// Posts or voids a hold recorded as a single PG row (deposits).
///
/// Returns the row as TigerBeetle left it. Returns `TransactionNotPending` when
/// the hold had already gone the other way, or expired before a post; even
/// then the row is written with TigerBeetle's state first, so PG and
/// TigerBeetle agree afterwards.
pub async fn resolve_single_row_hold(
    ledger: &LedgerRepo,
    transactions: &TransactionRepo,
    row: TransactionRecord,
    action: HoldAction,
    posted_status: TransactionStatus,
) -> Result<TransactionRecord, AppError> {
    match check_row(row.status, action, posted_status) {
        RowCheck::AlreadyDone => return Ok(row),
        RowCheck::Conflict => return Err(AppError::TransactionNotPending(row.id.to_string())),
        RowCheck::Pending => {}
    }
    let resolution = resolve_hold(ledger, row.tb_transfer_id, action).await?;
    let update = plan_hold_update(action, resolution, posted_status);
    let updated = transactions.update_status(row.id, update.row_status).await?;
    if update.conflict {
        return Err(AppError::TransactionNotPending(row.id.to_string()));
    }
    Ok(updated)
}
```

Run: `cargo build -p pba-service`
Expected: builds. The `resolve_*` functions get a `never used` warning until Task 6.

- [ ] **Step 6: Commit**

```bash
git add crates/pba_service/src/service.rs crates/pba_service/src/service/hold.rs
git commit -m "feat(service): one helper turns TigerBeetle's answer into row status and response"
```

---

### Task 6: Deposits post and void through the hold helper

**Files:**
- Modify: `crates/pba_service/src/domain/transaction.rs` (`impl TransactionRecord`)
- Modify: `crates/pba_service/src/service/pb_deposit_service.rs:198-251`
- Modify: `crates/pba_service/src/service/normal_deposit_service.rs:166-205`
- Create: `crates/pba_service/tests/steps/hold_steps.rs`
- Modify: `crates/pba_service/tests/steps/mod.rs`
- Create: `crates/pba_service/tests/features/hold_expiry.feature`
- Modify: `crates/pba_service/tests/features/deposits.feature:84-98`

- [ ] **Step 1: Write the step definitions**

Create `crates/pba_service/tests/steps/hold_steps.rs`:

```rust
use cucumber::when;

use crate::PbaWorld;

#[when(
    regex = r#"^I create a pending deposit of (\d+) from IFSC "([^"]*)" account "([^"]*)" with timeout (\d+) seconds?$"#
)]
async fn create_pending_deposit_with_timeout(
    world: &mut PbaWorld,
    amount: i64,
    ifsc: String,
    account_number: String,
    timeout_seconds: i32,
) {
    let account_id = world.account_id.clone().expect("No account ID");
    let output = world
        .client
        .deposit()
        .account_id(&account_id)
        .source_ifsc(&ifsc)
        .source_account_number(&account_number)
        .amount(amount)
        .pending(true)
        .timeout_seconds(timeout_seconds)
        .send()
        .await
        .unwrap_or_else(|e| panic!("Pending deposit failed: {e:?}"));
    world.last_deposit_id = Some(output.deposit_id().to_string());
    world.last_error = None;
}

#[when("I attempt to post the pending deposit")]
async fn attempt_post_pending_deposit(world: &mut PbaWorld) {
    let account_id = world.account_id.clone().expect("No account ID");
    let deposit_id = world.last_deposit_id.clone().expect("No deposit ID");
    let result = world
        .client
        .post_deposit()
        .account_id(&account_id)
        .deposit_id(&deposit_id)
        .send()
        .await;
    world.last_error = result.err().map(|e| crate::pba_error(&e));
}

#[when("I attempt to void the pending deposit")]
async fn attempt_void_pending_deposit(world: &mut PbaWorld) {
    let account_id = world.account_id.clone().expect("No account ID");
    let deposit_id = world.last_deposit_id.clone().expect("No deposit ID");
    let result = world
        .client
        .void_deposit()
        .account_id(&account_id)
        .deposit_id(&deposit_id)
        .send()
        .await;
    world.last_error = result.err().map(|e| crate::pba_error(&e));
}

#[when("I attempt to post the normal account deposit")]
async fn attempt_post_normal_deposit(world: &mut PbaWorld) {
    let account_id = world.last_normal_account_id.clone().expect("No normal account ID");
    let deposit_id = world.last_normal_deposit_id.clone().expect("No normal deposit ID");
    let result = world
        .client
        .post_normal_account_deposit()
        .account_id(&account_id)
        .deposit_id(&deposit_id)
        .send()
        .await;
    world.last_error = result.err().map(|e| crate::pba_error(&e));
}

#[when("I attempt to void the normal account deposit")]
async fn attempt_void_normal_deposit(world: &mut PbaWorld) {
    let account_id = world.last_normal_account_id.clone().expect("No normal account ID");
    let deposit_id = world.last_normal_deposit_id.clone().expect("No normal deposit ID");
    let result = world
        .client
        .void_normal_account_deposit()
        .account_id(&account_id)
        .deposit_id(&deposit_id)
        .send()
        .await;
    world.last_error = result.err().map(|e| crate::pba_error(&e));
}

#[when("I attempt to post the transfer through the normal deposit endpoint")]
async fn attempt_post_transfer_as_deposit(world: &mut PbaWorld) {
    let account_id = world.last_normal_account_id.clone().expect("No normal account ID");
    let transfer_id = world.last_transfer_id.clone().expect("No transfer ID");
    let result = world
        .client
        .post_normal_account_deposit()
        .account_id(&account_id)
        .deposit_id(&transfer_id)
        .send()
        .await;
    world.last_error = result.err().map(|e| crate::pba_error(&e));
}
```

In `crates/pba_service/tests/steps/mod.rs`, add `pub mod hold_steps;` in alphabetical order, after `pub mod deposit_steps;`.

- [ ] **Step 2: Write the failing scenarios**

Create `crates/pba_service/tests/features/hold_expiry.feature`:

```gherkin
Feature: Expired holds
  TigerBeetle voids a hold when its timeout passes. Posting it afterwards is
  refused with TransactionNotPending; voiding it returns the voided hold. The
  answer is the same whether the timeout poller or the request records the
  expiry first.

  Scenario: Posting an expired PB deposit is refused and voiding it succeeds
    Given a "health" account exists for holder "hx-s01-ada" with origin IFSC "HDFC0093001" and account number "9093001001"
    When I create a pending deposit of 2000 from IFSC "HDFC0093001" account "9093001001" with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And I attempt to post the pending deposit
    Then the operation fails with "TransactionNotPending"
    And the self contribution should be 0
    And the pending self should be 0
    When I attempt to void the pending deposit
    Then the response is successful
    And the self contribution should be 0

  Scenario: Posting an expired normal-account deposit is refused and voiding it succeeds
    Given a normal account exists for holder "hx-s02-ben"
    When I create a pending deposit of 3000 paisa to the normal account with timeout 1
    And I wait 3 seconds for the timeout poller
    And I attempt to post the normal account deposit
    Then the operation fails with "TransactionNotPending"
    And the normal account balance is 0
    When I attempt to void the normal account deposit
    Then the response is successful
    And the normal account balance is 0

  Scenario: A transfer cannot be posted through the deposit endpoint
    Given a normal account exists for holder "hx-s05-eli"
    And the normal account has balance 5000
    And a "health" account exists for holder "hx-s05-eli" with origin IFSC "HDFC0093005" and account number "9093005001"
    When I create a pending transfer of 1500 paisa from the normal account to the PB account with timeout 120
    And I attempt to post the transfer through the normal deposit endpoint
    Then the operation fails with "TransactionNotFound"
    When I void the pending transfer
    Then the transfer status field is "voided"
    And the normal account balance is 5000
    And the PB account others-pool balance is 0
```

In `crates/pba_service/tests/features/deposits.feature`, replace the two scenarios at lines 84-98 ("Post on already-posted deposit is rejected" and "Void on already-voided deposit is rejected") with:

```gherkin
  @api
  Scenario: Posting a posted deposit again returns it unchanged
    Given a "health" account exists for holder "a7a7a7a7-a7a7-a7a7-a7a7-a7a7a7a7a7a7" with origin IFSC "HDFC0057777" and account number "5777700001"
    When I create a pending deposit of 2000 from IFSC "HDFC0057777" account "5777700001"
    And I post the pending deposit
    And I attempt to post the pending deposit again
    Then the response is successful
    And the self contribution should be 2000

  @api
  Scenario: Voiding a voided deposit again returns it unchanged
    Given a "health" account exists for holder "a8a8a8a8-a8a8-a8a8-a8a8-a8a8a8a8a8a8" with origin IFSC "HDFC0058888" and account number "5888800001"
    When I create a pending deposit of 2000 from IFSC "HDFC0058888" account "5888800001"
    And I void the pending deposit
    And I attempt to void the pending deposit again
    Then the response is successful
    And the self contribution should be 0

  @api
  Scenario: Voiding a posted deposit is refused
    Given a "health" account exists for holder "a9a9a9a9-a9a9-a9a9-a9a9-a9a9a9a9a9a9" with origin IFSC "HDFC0059999" and account number "5999900001"
    When I create a pending deposit of 2000 from IFSC "HDFC0059999" account "5999900001"
    And I post the pending deposit
    And I attempt to void the pending deposit
    Then the operation fails with "TransactionNotPending"
    And the self contribution should be 2000
```

- [ ] **Step 3: Run the scenarios to verify they fail**

Run: `just e2e-start`, then `PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name 'expired|deposit endpoint|again returns|posted deposit is refused'`

Expected:
- **Fail:** "Voiding a voided deposit again returns it unchanged" and "Posting a posted deposit again returns it unchanged" (409 today); the two expired-deposit scenarios, at their void step (409 today); "A transfer cannot be posted through the deposit endpoint" (today it posts).
- **Pass:** "Voiding a posted deposit is refused".

- [ ] **Step 4: Add `is_deposit()`**

In `crates/pba_service/src/domain/transaction.rs`, inside `impl TransactionRecord`, add:

```rust
    /// A deposit: money into the account from outside PBA. Other rows (transfer
    /// legs, payments, refunds) can't be posted or voided as deposits.
    pub fn is_deposit(&self) -> bool {
        self.transaction_type == TransactionType::Deposit
            && self.direction == TransactionDirection::Inbound
    }
```

- [ ] **Step 5: Rewrite PB deposit post and void**

In `crates/pba_service/src/service/pb_deposit_service.rs`:
- add `use crate::service::hold::{resolve_single_row_hold, HoldAction};` after `use crate::repository::transaction_repo::TransactionRepo;`;
- replace `post_deposit` and `void_deposit` (lines 198-251) with:

```rust
    pub async fn post_deposit(
        &self,
        account_id: Uuid,
        deposit_id: Uuid,
    ) -> Result<TransactionRecord, AppError> {
        let txn = self.find_deposit(account_id, deposit_id).await?;
        let updated = resolve_single_row_hold(
            &self.ledger_repo,
            &self.transaction_repo,
            txn,
            HoldAction::Post,
            TransactionStatus::Posted,
        )
        .await?;
        tracing::info!(deposit_id = %deposit_id, account_id = %account_id, amount = updated.amount, "Deposit posted");
        Ok(updated)
    }

    pub async fn void_deposit(
        &self,
        account_id: Uuid,
        deposit_id: Uuid,
        _reason: Option<&str>,
    ) -> Result<TransactionRecord, AppError> {
        let txn = self.find_deposit(account_id, deposit_id).await?;
        let updated = resolve_single_row_hold(
            &self.ledger_repo,
            &self.transaction_repo,
            txn,
            HoldAction::Void,
            TransactionStatus::Posted,
        )
        .await?;
        tracing::info!(deposit_id = %deposit_id, account_id = %account_id, amount = updated.amount, "Deposit voided");
        Ok(updated)
    }

    /// The deposit `deposit_id` on this account. Any other row is reported as
    /// not found, so a transfer leg can't be posted through the deposit route.
    async fn find_deposit(
        &self,
        account_id: Uuid,
        deposit_id: Uuid,
    ) -> Result<TransactionRecord, AppError> {
        let txn = self
            .transaction_repo
            .get_by_id(deposit_id, account_id)
            .await?;
        if !txn.is_deposit() {
            return Err(AppError::TransactionNotFound(deposit_id.to_string()));
        }
        Ok(txn)
    }
```

- [ ] **Step 6: Rewrite normal deposit post and void**

In `crates/pba_service/src/service/normal_deposit_service.rs`:
- add `use crate::service::hold::{resolve_single_row_hold, HoldAction};` after `use crate::repository::transaction_repo::TransactionRepo;`;
- replace `post_deposit` and `void_deposit` (lines 166-205) with:

```rust
    pub async fn post_deposit(
        &self,
        account_id: Uuid,
        deposit_id: Uuid,
    ) -> Result<TransactionRecord, AppError> {
        let txn = self.find_deposit(account_id, deposit_id).await?;
        resolve_single_row_hold(
            &self.ledger_repo,
            &self.transaction_repo,
            txn,
            HoldAction::Post,
            TransactionStatus::Posted,
        )
        .await
    }

    pub async fn void_deposit(
        &self,
        account_id: Uuid,
        deposit_id: Uuid,
    ) -> Result<TransactionRecord, AppError> {
        let txn = self.find_deposit(account_id, deposit_id).await?;
        resolve_single_row_hold(
            &self.ledger_repo,
            &self.transaction_repo,
            txn,
            HoldAction::Void,
            TransactionStatus::Posted,
        )
        .await
    }

    /// The deposit `deposit_id` on this account. Any other row is reported as
    /// not found, so a transfer leg can't be posted through the deposit route.
    async fn find_deposit(
        &self,
        account_id: Uuid,
        deposit_id: Uuid,
    ) -> Result<TransactionRecord, AppError> {
        let txn = self
            .transaction_repo
            .get_by_id(deposit_id, account_id)
            .await?;
        if !txn.is_deposit() {
            return Err(AppError::TransactionNotFound(deposit_id.to_string()));
        }
        Ok(txn)
    }
```

- [ ] **Step 7: Run the scenarios to verify they pass**

Restart the service so it picks up the change: `just e2e-stop && just e2e-start`.

Run: `PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name 'expired|deposit endpoint|again returns|posted deposit is refused'`
Expected: all pass.

Then run: `just e2e-stop && just api-e2e`
Expected: the whole suite passes.

- [ ] **Step 8: Commit**

```bash
git add crates/pba_service/src crates/pba_service/tests
git commit -m "fix(service): deposit post and void follow TigerBeetle and repeat safely"
```

---

### Task 7: Transfers post and void through the hold helper

**Files:**
- Modify: `crates/pba_service/src/repository/transaction_repo.rs` (after `update_status`)
- Modify: `crates/pba_service/src/service/transfer_service.rs:268-399`
- Modify: `crates/pba_service/tests/features/hold_expiry.feature`

- [ ] **Step 1: Write the failing scenario**

Append to `crates/pba_service/tests/features/hold_expiry.feature`:

```gherkin
  Scenario: Posting an expired transfer is refused and voiding it succeeds
    Given a normal account exists for holder "hx-s03-cat"
    And the normal account has balance 5000
    And a "health" account exists for holder "hx-s03-cat" with origin IFSC "HDFC0093003" and account number "9093003001"
    When I create a pending transfer of 1500 paisa from the normal account to the PB account with timeout 1
    And I wait 3 seconds for the timeout poller
    And I post the pending transfer
    Then the operation fails with "TransactionNotPending"
    And the normal account balance is 5000
    And the PB account others-pool balance is 0
    When I void the pending transfer
    Then the transfer status field is "voided"
```

- [ ] **Step 2: Run it**

Run (stack up): `PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name 'expired transfer'`
Expected: PASS already. When the poller records the expiry first, today's code gives the same answer. The scenario guards the contract while the code is replaced. The case where TigerBeetle reports the expiry before the poller is covered by the unit tests in `service::hold`.

- [ ] **Step 3: Add the correlation update**

In `crates/pba_service/src/repository/transaction_repo.rs`, after `update_status`, add:

```rust
    /// Sets the status of every row sharing `correlation_id` (both legs of a
    /// transfer). Callers pass the state TigerBeetle reported, so there is no
    /// status guard: it also corrects a row the poller voided too early.
    pub async fn update_status_by_correlation(
        &self,
        correlation_id: Uuid,
        new_status: TransactionStatus,
    ) -> Result<(), AppError> {
        sqlx::query(
            r#"UPDATE transactions SET status = $2, updated_at = now() WHERE correlation_id = $1"#,
        )
        .bind(correlation_id)
        .bind(new_status.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }
```

- [ ] **Step 4: Rewrite transfer post and void**

In `crates/pba_service/src/service/transfer_service.rs`:
- add `use crate::service::hold::{check_row, plan_hold_update, resolve_hold, HoldAction, RowCheck};` after `use crate::repository::transaction_repo::TransactionRepo;`;
- replace `post_transfer` and `void_transfer` (lines 268-399, from `pub async fn post_transfer(` to the end of `void_transfer`) with:

```rust
    pub async fn post_transfer(
        &self,
        source_normal_id: Uuid,
        transfer_id: Uuid,
    ) -> Result<TransferResult, AppError> {
        self.resolve_transfer(source_normal_id, transfer_id, HoldAction::Post)
            .await
    }

    pub async fn void_transfer(
        &self,
        source_normal_id: Uuid,
        transfer_id: Uuid,
    ) -> Result<TransferResult, AppError> {
        self.resolve_transfer(source_normal_id, transfer_id, HoldAction::Void)
            .await
    }

    /// Posts or voids a pending transfer or reversal. Both legs share one
    /// TigerBeetle transfer, so both rows take the state TigerBeetle reports.
    async fn resolve_transfer(
        &self,
        source_normal_id: Uuid,
        transfer_id: Uuid,
        action: HoldAction,
    ) -> Result<TransferResult, AppError> {
        let source_row = self
            .transaction_repo
            .get_by_id(transfer_id, source_normal_id)
            .await?;
        if source_row.transaction_type != TransactionType::Transfer {
            return Err(AppError::TransactionNotPending(transfer_id.to_string()));
        }
        let correlation_id = source_row.correlation_id.ok_or_else(|| {
            AppError::DatabaseError("transfer source row missing correlation_id".to_string())
        })?;

        match check_row(source_row.status, action, TransactionStatus::Posted) {
            RowCheck::AlreadyDone => {
                return self
                    .transfer_result_for(correlation_id, source_normal_id)
                    .await
            }
            RowCheck::Conflict => {
                return Err(AppError::TransactionNotPending(transfer_id.to_string()))
            }
            RowCheck::Pending => {}
        }

        let resolution = resolve_hold(&self.ledger_repo, source_row.tb_transfer_id, action).await?;
        let update = plan_hold_update(action, resolution, TransactionStatus::Posted);
        self.transaction_repo
            .update_status_by_correlation(correlation_id, update.row_status)
            .await?;
        if update.conflict {
            return Err(AppError::TransactionNotPending(transfer_id.to_string()));
        }
        self.transfer_result_for(correlation_id, source_normal_id)
            .await
    }

    async fn transfer_result_for(
        &self,
        correlation_id: Uuid,
        source_normal_id: Uuid,
    ) -> Result<TransferResult, AppError> {
        let legs = self
            .transaction_repo
            .find_by_correlation_id(correlation_id)
            .await?;
        let dest_id = legs
            .iter()
            .find(|l| l.account_kind == AccountKind::Pb)
            .map(|l| l.account_id)
            .ok_or_else(|| AppError::DatabaseError("transfer missing pb leg".to_string()))?;
        Ok(self.legs_to_result(&legs, source_normal_id, dest_id))
    }
```

- [ ] **Step 5: Run the transfer scenarios**

Restart: `just e2e-stop && just e2e-start`.

Run: `PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name 'expired transfer|second post|second void|[Pp]ending transfer|reversal'`
Expected: all pass, including `transfer_post_void_idempotency.feature` and the two-phase reversal scenarios, which post and void reversals through these functions.

- [ ] **Step 6: Commit**

```bash
git add crates/pba_service/src crates/pba_service/tests
git commit -m "fix(service): transfer post and void follow TigerBeetle"
```

---

### Task 8: Payment refunds post and void through the hold helper

**Files:**
- Modify: `crates/pba_service/src/repository/transaction_repo.rs` (after `update_tb_transfer_id_in_tx`)
- Modify: `crates/pba_service/src/service/pb_payment_service.rs:16-35, 633-747`
- Modify: `crates/pba_service/tests/features/hold_expiry.feature`

- [ ] **Step 1: Write the scenario**

Append to `crates/pba_service/tests/features/hold_expiry.feature`:

```gherkin
  Scenario: Posting an expired refund is refused and voiding it succeeds
    Given a normal account exists for holder "hx-s04-dan"
    And the normal account has balance 30000
    And a "health" account exists for holder "hx-s04-dan" with origin IFSC "HDFC0093004" and account number "9093004001"
    When I transfer 30000 paisa from the normal account to the PB account
    And I pay 30000 to merchant "HOSP40" with MCC "8062" described as "expired-refund"
    And I initiate a pending refund of 10000 paisa from the last payment with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And I post the pending refund
    Then the refund fails with "TransactionNotPending"
    And the refund of the last payment has status "voided"
    When I void the pending refund
    Then the refund is successful
    And the refund status is "voided"
    And the remaining refundable amount is 30000
```

- [ ] **Step 2: Run it**

Run (stack up): `PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name 'expired refund'`
Expected: PASS already, for the reason given in Task 7 Step 2. The bug this task fixes, where a post finds TigerBeetle voided while PG says pending and marks the rows `settled`, is covered by `post_of_a_voided_hold_writes_voided_and_conflicts`.

- [ ] **Step 3: Add the in-transaction row update**

In `crates/pba_service/src/repository/transaction_repo.rs`, after `update_tb_transfer_id_in_tx`, add:

```rust
    /// Sets one row's status inside `tx`. Callers pass the state TigerBeetle
    /// reported, so there is no status guard.
    pub async fn update_status_in_tx(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        id: Uuid,
        new_status: TransactionStatus,
    ) -> Result<(), AppError> {
        sqlx::query(r#"UPDATE transactions SET status = $2, updated_at = now() WHERE id = $1"#)
            .bind(id)
            .bind(new_status.as_str())
            .execute(tx.as_mut())
            .await?;
        Ok(())
    }
```

- [ ] **Step 4: Rewrite refund post and void**

In `crates/pba_service/src/service/pb_payment_service.rs`:

1. Delete `enum RefundResolution` and its `impl` (lines 16-35).
2. Add `use crate::service::hold::{check_row, plan_hold_update, resolve_hold, HoldAction, HoldResolution, RowCheck};` after `use crate::repository::transaction_repo::TransactionRepo;`.
3. In `post_refund` and `void_refund`, replace `RefundResolution::Post` with `HoldAction::Post` and `RefundResolution::Void` with `HoldAction::Void`.
4. Replace `resolve_refund` (from `async fn resolve_refund(` to the closing `}` before `async fn build_refund_result_from_rows`) with:

```rust
    /// Posts or voids a pending refund. Each leg is its own TigerBeetle transfer,
    /// so each row takes the state TigerBeetle reports for its leg. Posted
    /// refunds are `settled`, like the payments they undo.
    async fn resolve_refund(
        &self,
        pb_account_id: Uuid,
        refund_id: Uuid,
        action: HoldAction,
    ) -> Result<RefundResult, AppError> {
        // Lock the refund rows so concurrent post/void calls serialise here.
        let mut tx = self.transaction_repo.pool().begin().await?;
        let rows = self
            .transaction_repo
            .find_by_correlation_id_for_update(&mut tx, refund_id)
            .await?;
        if rows.is_empty() {
            return Err(AppError::TransactionNotFound(refund_id.to_string()));
        }
        for r in &rows {
            if r.account_kind != crate::domain::account_kind::AccountKind::Pb
                || r.account_id != pb_account_id
                || r.transaction_type != TransactionType::Payment
                || r.reverses_transaction_id.is_none()
            {
                return Err(AppError::TransactionNotFound(refund_id.to_string()));
            }
        }

        let checks: Vec<RowCheck> = rows
            .iter()
            .map(|r| check_row(r.status, action, TransactionStatus::Settled))
            .collect();
        if checks.iter().all(|c| *c == RowCheck::AlreadyDone) {
            tx.commit().await?;
            let current = self
                .transaction_repo
                .find_by_correlation_id(refund_id)
                .await?;
            return self
                .build_refund_result_from_rows(pb_account_id, refund_id, &current)
                .await;
        }
        if checks.contains(&RowCheck::Conflict) {
            return Err(AppError::TransactionNotPending(refund_id.to_string()));
        }

        let mut conflict = false;
        for r in rows.iter().filter(|r| r.status == TransactionStatus::Pending) {
            let resolution = if r.tb_transfer_id == 0 {
                HoldResolution::Applied
            } else {
                resolve_hold(&self.ledger_repo, r.tb_transfer_id, action).await?
            };
            let update = plan_hold_update(action, resolution, TransactionStatus::Settled);
            self.transaction_repo
                .update_status_in_tx(&mut tx, r.id, update.row_status)
                .await?;
            conflict |= update.conflict;
        }
        tx.commit().await?;

        if conflict {
            return Err(AppError::TransactionNotPending(refund_id.to_string()));
        }
        let updated = self
            .transaction_repo
            .find_by_correlation_id(refund_id)
            .await?;
        self.build_refund_result_from_rows(pb_account_id, refund_id, &updated)
            .await
    }
```

If a TigerBeetle call fails partway through the loop, the transaction rolls back and the rows stay `pending`. If the caller retries the same action before the hold times out, the retry hears "already posted" (or "already voided") for the legs TigerBeetle already resolved and writes them, so the state converges. If nobody retries in time, the poller voids the still-pending rows from its own clock, and a leg TigerBeetle already posted stays posted in TigerBeetle but `voided` in PG (known gap; see the module doc of `service/hold.rs`).

The two legs of a split refund are posted or voided in separate TigerBeetle calls, so the refund as a whole is not atomic: a post that straddles the timeout can leave one row `settled` and the other `voided` (409). Each row still matches TigerBeetle, and `resolve_refund` logs a warning when the legs disagree.

- [ ] **Step 5: Run the refund scenarios**

Restart: `just e2e-stop && just e2e-start`.

Run: `PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name '[Rr]efund'`
Expected: all pass, including `payment_refund_two_phase.feature`.

Then: `cargo test -p pba-service --bin pba-service` (all pass) and `just lint` (clean: the `never used` warnings from Task 5 are gone).

- [ ] **Step 6: Commit**

```bash
git add crates/pba_service/src crates/pba_service/tests
git commit -m "fix(service): refund post and void follow TigerBeetle per leg"
```

---

### Task 9: The replay check

**Files:**
- Create: `crates/pba_service/src/service/idempotency.rs`
- Modify: `crates/pba_service/src/service.rs`
- Modify: `crates/pba_service/src/error.rs`
- Modify: `model/common.smithy`, `model/payment.smithy` (`RefundPBAccountPayment`), `model/transfer.smithy` (`ReverseNormalAccountTransfer`)
- Regenerate: `crates/pba_client/`, `openapi.json`

- [ ] **Step 1: Add the error**

In `crates/pba_service/src/error.rs`:

1. Add the variant after `PaymentFullyRefunded(String),`:
   ```rust
       /// An idempotency key was reused for a different request. The message
       /// names the key and what differs.
       IdempotencyKeyConflict(String),
   ```
2. In `Display`, add `Self::IdempotencyKeyConflict(msg) => write!(f, "{msg}"),`.
3. In `IntoResponse`, add `AppError::IdempotencyKeyConflict(_) => (StatusCode::CONFLICT, "IdempotencyKeyConflict"),`.
4. In `smithy_error_type`, add `Self::IdempotencyKeyConflict(_) => "IdempotencyKeyConflictError",`.
5. In `one_of_each()`, add `AppError::IdempotencyKeyConflict("k".into()),`.

Run: `cargo test -p pba-service --bin pba-service every_error_maps_to_a_shape`
Expected: FAIL with `IdempotencyKeyConflict("k") maps to IdempotencyKeyConflictError, which model/*.smithy does not define`.

Append to `model/common.smithy`:

```smithy
/// The idempotency key was already used for a different request. The message
/// names what differs. Use a new key for a new request.
@error("client")
@httpError(409)
structure IdempotencyKeyConflictError {
    @required
    error: String
    @required
    message: String
}
```

Add `IdempotencyKeyConflictError` to the `errors` of `RefundPBAccountPayment` (`model/payment.smithy`) and `ReverseNormalAccountTransfer` (`model/transfer.smithy`).

Run: `cargo test -p pba-service --bin pba-service every_error_maps_to_a_shape`
Expected: PASS.

- [ ] **Step 2: Write the module with failing tests**

Add `pub mod idempotency;` to `crates/pba_service/src/service.rs`, after `pub mod hold;`.

Create `crates/pba_service/src/service/idempotency.rs`:

```rust
//! Idempotency-key replays.
//!
//! The same key with the same request returns the first result. The same key
//! with a different request is refused with `IdempotencyKeyConflict`, which
//! names the first field that differs. A key is scoped to one account.

use uuid::Uuid;

use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{TransactionRecord, TransactionType};
use crate::error::AppError;

/// What makes two requests "the same" for an idempotency key. `description`,
/// `gateway_ref`, `pending` and `timeout_seconds` are not part of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayFingerprint {
    pub transaction_type: TransactionType,
    pub account_kind: AccountKind,
    pub account_id: Uuid,
    /// For refunds and reversals: the transaction being undone.
    pub reference: Option<Uuid>,
    /// For multi-leg operations: the sum of the legs.
    pub amount: u64,
    /// Operation-specific fields (pool, destination, category …), in a fixed order.
    pub extra: Vec<(&'static str, String)>,
}

impl ReplayFingerprint {
    /// A refund-style request: undo `amount` of `original` on one account.
    pub fn refund(
        transaction_type: TransactionType,
        account_kind: AccountKind,
        account_id: Uuid,
        original: Uuid,
        amount: u64,
    ) -> Self {
        Self {
            transaction_type,
            account_kind,
            account_id,
            reference: Some(original),
            amount,
            extra: Vec::new(),
        }
    }
}

/// Ok when `requested` matches what the key was first used for.
pub fn check_replay(
    stored: &ReplayFingerprint,
    requested: &ReplayFingerprint,
    key: &str,
) -> Result<(), AppError> {
    todo!()
}

/// A replayed refund or reversal key must belong to a row of `expected_type`
/// that undoes an earlier transaction. Anything else (a deposit, a payment, a
/// normal transfer) means the key was used for a different operation.
pub fn ensure_refund_row(
    existing: &TransactionRecord,
    expected_type: TransactionType,
    key: &str,
) -> Result<(), AppError> {
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::transaction::{TransactionDirection, TransactionStatus};

    fn base() -> ReplayFingerprint {
        ReplayFingerprint::refund(
            TransactionType::Payment,
            AccountKind::Pb,
            Uuid::from_u128(1),
            Uuid::from_u128(2),
            500,
        )
    }

    fn conflict_message(requested: ReplayFingerprint) -> String {
        match check_replay(&base(), &requested, "k-1") {
            Err(AppError::IdempotencyKeyConflict(msg)) => msg,
            other => panic!("expected IdempotencyKeyConflict, got {other:?}"),
        }
    }

    #[test]
    fn same_request_replays() {
        assert!(check_replay(&base(), &base(), "k-1").is_ok());
    }

    #[test]
    fn different_amount_conflicts_and_says_so() {
        let msg = conflict_message(ReplayFingerprint { amount: 600, ..base() });
        assert!(msg.contains("'k-1'"), "{msg}");
        assert!(msg.contains("amount differs"), "{msg}");
    }

    #[test]
    fn different_original_conflicts() {
        let msg = conflict_message(ReplayFingerprint {
            reference: Some(Uuid::from_u128(3)),
            ..base()
        });
        assert!(msg.contains("original transaction differs"), "{msg}");
    }

    #[test]
    fn different_operation_conflicts() {
        let msg = conflict_message(ReplayFingerprint {
            transaction_type: TransactionType::Transfer,
            ..base()
        });
        assert!(msg.contains("operation differs"), "{msg}");
    }

    #[test]
    fn different_account_conflicts() {
        let msg = conflict_message(ReplayFingerprint {
            account_id: Uuid::from_u128(9),
            ..base()
        });
        assert!(msg.contains("account differs"), "{msg}");
    }

    #[test]
    fn different_extra_field_is_named() {
        let stored = ReplayFingerprint {
            extra: vec![("pool", "self".into())],
            ..base()
        };
        let requested = ReplayFingerprint {
            extra: vec![("pool", "others".into())],
            ..base()
        };
        match check_replay(&stored, &requested, "k-1") {
            Err(AppError::IdempotencyKeyConflict(msg)) => assert!(msg.contains("pool differs")),
            other => panic!("expected IdempotencyKeyConflict, got {other:?}"),
        }
    }

    fn row(transaction_type: TransactionType, reverses: Option<Uuid>) -> TransactionRecord {
        TransactionRecord {
            id: Uuid::from_u128(10),
            account_id: Uuid::from_u128(1),
            account_kind: AccountKind::Pb,
            transaction_type,
            status: TransactionStatus::Settled,
            amount: 500,
            pool: Some("others".into()),
            direction: TransactionDirection::Inbound,
            source_ifsc: None,
            source_account: None,
            gateway_ref: None,
            timeout_seconds: None,
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: None,
            tb_transfer_id: 0,
            idempotency_key: Some("k-1".into()),
            correlation_id: Some(Uuid::from_u128(11)),
            reverses_transaction_id: reverses,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn refund_row_of_the_expected_type_is_accepted() {
        let r = row(TransactionType::Payment, Some(Uuid::from_u128(2)));
        assert!(ensure_refund_row(&r, TransactionType::Payment, "k-1").is_ok());
    }

    #[test]
    fn row_that_undoes_nothing_is_another_operation() {
        let r = row(TransactionType::Payment, None);
        assert!(matches!(
            ensure_refund_row(&r, TransactionType::Payment, "k-1"),
            Err(AppError::IdempotencyKeyConflict(msg)) if msg.contains("different operation")
        ));
    }

    #[test]
    fn row_of_another_type_is_another_operation() {
        let r = row(TransactionType::Deposit, Some(Uuid::from_u128(2)));
        assert!(matches!(
            ensure_refund_row(&r, TransactionType::Payment, "k-1"),
            Err(AppError::IdempotencyKeyConflict(_))
        ));
    }
}
```

Run: `cargo test -p pba-service --bin pba-service service::idempotency`
Expected: tests panic with `not yet implemented`.

- [ ] **Step 3: Implement**

Replace the two `todo!()` functions and add the private helper:

```rust
/// Ok when `requested` matches what the key was first used for.
pub fn check_replay(
    stored: &ReplayFingerprint,
    requested: &ReplayFingerprint,
    key: &str,
) -> Result<(), AppError> {
    match first_difference(stored, requested) {
        None => Ok(()),
        Some(field) => Err(AppError::IdempotencyKeyConflict(format!(
            "idempotency key '{key}' was already used for a different request: {field} differs"
        ))),
    }
}

fn first_difference(a: &ReplayFingerprint, b: &ReplayFingerprint) -> Option<&'static str> {
    if a.transaction_type != b.transaction_type {
        return Some("operation");
    }
    if a.account_kind != b.account_kind || a.account_id != b.account_id {
        return Some("account");
    }
    if a.reference != b.reference {
        return Some("original transaction");
    }
    if a.amount != b.amount {
        return Some("amount");
    }
    if let Some((x, _)) = a.extra.iter().zip(&b.extra).find(|(x, y)| x != y) {
        return Some(x.0);
    }
    if a.extra.len() != b.extra.len() {
        return Some("extra fields");
    }
    None
}

/// A replayed refund or reversal key must belong to a row of `expected_type`
/// that undoes an earlier transaction. Anything else (a deposit, a payment, a
/// normal transfer) means the key was used for a different operation.
pub fn ensure_refund_row(
    existing: &TransactionRecord,
    expected_type: TransactionType,
    key: &str,
) -> Result<(), AppError> {
    if existing.transaction_type == expected_type && existing.reverses_transaction_id.is_some() {
        Ok(())
    } else {
        Err(AppError::IdempotencyKeyConflict(format!(
            "idempotency key '{key}' was already used for a different operation"
        )))
    }
}
```

Run: `cargo test -p pba-service --bin pba-service service::idempotency`
Expected: 9 passed.

- [ ] **Step 4: Validate and regenerate the SDK**

Run: `just smithy-validate && just smithy-build && cargo build --all-targets`
Expected: validates; SDK regenerated; builds (with `never used` warnings for the new module until Task 10).

- [ ] **Step 5: Commit, then the generated code**

```bash
git add crates/pba_service/src model/
git commit -m "feat(service): check that a replayed idempotency key carries the same request"
git add crates/pba_client crates/pba_service/src/api/openapi.json
git commit -m "chore(sdk): regenerate pba_client"
```

---

### Task 10: Payment refund replays are checked and race-free

**Files:**
- Modify: `crates/pba_service/src/service/pb_payment_service.rs` (`refund_payment`, Step 1 and Step 2 blocks, about lines 272-351; new method `replay_refund`)
- Modify: `crates/pba_service/tests/e2e.rs` (one World field)
- Create: `crates/pba_service/tests/steps/idempotency_steps.rs`
- Modify: `crates/pba_service/tests/steps/mod.rs`
- Modify: `crates/pba_service/tests/features/payment_refund.feature`

- [ ] **Step 1: Add the World field and steps**

In `crates/pba_service/tests/e2e.rs`:
- add to `PbaWorld`, after `concurrent_refund_total_amount`:
  ```rust
      /// Correlation ids of the successful refunds in a concurrent burst
      concurrent_refund_correlation_ids: Option<Vec<String>>,
  ```
- add `concurrent_refund_correlation_ids: None,` to `Default`.

Create `crates/pba_service/tests/steps/idempotency_steps.rs`:

```rust
use cucumber::{then, when};

use crate::PbaWorld;

#[when(
    regex = r#"^(\d+) concurrent refunds of (\d+) paisa with idempotency key "([^"]*)" are attempted on the last payment$"#
)]
async fn concurrent_refunds_same_key(world: &mut PbaWorld, count: usize, amount: i64, key: String) {
    let account_id = world.account_id.clone().expect("No account ID");
    let payment_id = world
        .last_payment
        .as_ref()
        .expect("No prior payment")
        .payment_id
        .clone();
    let requests = (0..count).map(|_| {
        let client = world.client.clone();
        let account_id = account_id.clone();
        let payment_id = payment_id.clone();
        let key = key.clone();
        async move {
            client
                .refund_pb_account_payment()
                .account_id(&account_id)
                .payment_id(&payment_id)
                .amount(amount)
                .idempotency_key(&key)
                .send()
                .await
        }
    });
    let results = futures::future::join_all(requests).await;
    let ids: Vec<String> = results
        .iter()
        .filter_map(|r| r.as_ref().ok().map(|out| out.correlation_id().to_string()))
        .collect();
    let failures: Vec<String> = results
        .iter()
        .filter_map(|r| r.as_ref().err().map(|e| crate::error_kind(e)))
        .collect();
    world.concurrent_failures = Some(failures.len());
    world.last_error = failures.first().map(|kind| crate::PbaError {
        kind: kind.clone(),
        message: Some(format!("{failures:?}")),
    });
    world.concurrent_refund_correlation_ids = Some(ids);
}

#[then(regex = r#"^all (\d+) concurrent refunds succeed with one correlation_id$"#)]
async fn concurrent_refunds_share_one_id(world: &mut PbaWorld, count: usize) {
    let ids = world
        .concurrent_refund_correlation_ids
        .as_ref()
        .expect("No concurrent refunds recorded");
    assert_eq!(
        ids.len(),
        count,
        "some refunds failed: {:?}",
        world.last_error
    );
    assert!(
        ids.iter().all(|id| id == &ids[0]),
        "expected one correlation_id, got {ids:?}"
    );
}
```

In `crates/pba_service/tests/steps/mod.rs`, add `pub mod idempotency_steps;` in alphabetical order, after `pub mod hold_steps;`.

- [ ] **Step 2: Write the failing scenarios**

Append to `crates/pba_service/tests/features/payment_refund.feature`:

```gherkin
  # ── Idempotency key checks ────────────────────────────────────────────────

  Scenario: Same idempotency key with a different amount is refused
    Given a normal account exists for holder "rf-s20-ivy"
    And the normal account has balance 20000
    And a "health" account exists for holder "rf-s20-ivy" with origin IFSC "HDFC0030020" and account number "9030020001"
    When I transfer 20000 paisa from the normal account to the PB account
    And I pay 20000 to merchant "HOSP20" with MCC "8062" described as "idem amount"
    And I refund 5000 paisa from the last payment with idempotency key "rf-idem-ivy-1"
    Then the refund is successful
    When I refund 6000 paisa from the last payment with idempotency key "rf-idem-ivy-1"
    Then the refund fails with "IdempotencyKeyConflict"
    And the error message contains "amount differs"
    And the PB account others-pool balance is 5000

  Scenario: Same idempotency key on a different payment is refused
    Given a normal account exists for holder "rf-s21-jon"
    And the normal account has balance 20000
    And a "health" account exists for holder "rf-s21-jon" with origin IFSC "HDFC0030021" and account number "9030021001"
    When I transfer 20000 paisa from the normal account to the PB account
    And I pay 10000 to merchant "HOSP21" with MCC "8062" described as "first payment"
    And I refund 2000 paisa from the last payment with idempotency key "rf-idem-jon-1"
    Then the refund is successful
    When I pay 10000 to merchant "HOSP21" with MCC "8062" described as "second payment"
    And I refund 2000 paisa from the last payment with idempotency key "rf-idem-jon-1"
    Then the refund fails with "IdempotencyKeyConflict"
    And the error message contains "original transaction differs"
    And the PB account others-pool balance is 2000

  Scenario: Idempotency key already used by a payment is refused
    Given a normal account exists for holder "rf-s22-kim"
    And the normal account has balance 20000
    And a "health" account exists for holder "rf-s22-kim" with origin IFSC "HDFC0030022" and account number "9030022001"
    When I transfer 20000 paisa from the normal account to the PB account
    And I pay 20000 to merchant "HOSP22" with MCC "8062" described as "keyed payment" with idempotency key "rf-idem-kim-1"
    And I refund 5000 paisa from the last payment with idempotency key "rf-idem-kim-1"
    Then the refund fails with "IdempotencyKeyConflict"
    And the error message contains "different operation"
    And the PB account others-pool balance is 0

  Scenario: Concurrent refunds with the same idempotency key make one refund
    Given a normal account exists for holder "rf-s23-lee"
    And the normal account has balance 20000
    And a "health" account exists for holder "rf-s23-lee" with origin IFSC "HDFC0030023" and account number "9030023001"
    When I transfer 20000 paisa from the normal account to the PB account
    And I pay 20000 to merchant "HOSP23" with MCC "8062" described as "concurrent idem"
    And 5 concurrent refunds of 5000 paisa with idempotency key "rf-idem-lee-1" are attempted on the last payment
    Then all 5 concurrent refunds succeed with one correlation_id
    And the PB account others-pool balance is 5000
```

Run (stack up, restarted on this branch): `PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name 'idempotency key|Concurrent refunds with the same'`
Expected failures:
- "different amount" and "different payment": the replay returns the first refund (200).
- "already used by a payment": 500 `InternalServer`.
- "Concurrent": some requests fail with `InternalServer`. This needs the requests to overlap, which `join_all` with 5 requests does reliably.

- [ ] **Step 3: Move the replay after the lock and check it**

In `crates/pba_service/src/service/pb_payment_service.rs`:

1. Add to the imports: `use crate::domain::account_kind::AccountKind;` and `use crate::service::idempotency::{check_replay, ensure_refund_row, ReplayFingerprint};`.
2. In `refund_payment`, delete the whole `// Step 1: idempotency replay.` block, from `if let Some(key) = idempotency_key {` through its closing `}` (about lines 272-336).
3. Right after the lock is taken:
   ```rust
           let original_rows = self
               .transaction_repo
               .find_by_correlation_id_for_update(&mut tx, original_payment_id)
               .await?;
   ```
   and before `if original_rows.is_empty() {`, insert:
   ```rust
           // Idempotency replay, checked under the lock: a concurrent request with
           // the same key waits above until the first one commits, then replays it.
           if let Some(key) = idempotency_key {
               if let Some(existing) = self
                   .transaction_repo
                   .find_by_idempotency_key(AccountKind::Pb, pb_account_id, key)
                   .await?
               {
                   return self
                       .replay_refund(existing, pb_account_id, original_payment_id, amount, key)
                       .await;
               }
           }
   ```
4. Update the comment above `let mut tx = …` to start `// Step 1: open a PG transaction up front …`.
5. Add this method to `impl PbPaymentService`, before `build_refund_result_from_rows`:

```rust
    /// Returns the refund an idempotency key already made, if this request
    /// matches it. Refuses the key if it was used for anything else.
    async fn replay_refund(
        &self,
        existing: TransactionRecord,
        pb_account_id: Uuid,
        original_payment_id: Uuid,
        amount: u64,
        key: &str,
    ) -> Result<RefundResult, AppError> {
        ensure_refund_row(&existing, TransactionType::Payment, key)?;
        let reverses_id = existing.reverses_transaction_id.ok_or_else(|| {
            AppError::DatabaseError("refund row missing reverses_transaction_id".into())
        })?;
        let refund_id = existing.correlation_id.unwrap_or(existing.id);
        let refund_rows = self
            .transaction_repo
            .find_by_correlation_id(refund_id)
            .await?;
        let original_row = self.transaction_repo.get_transaction(reverses_id).await?;
        let stored_original = original_row.correlation_id.unwrap_or(original_row.id);
        let stored_amount: u64 = refund_rows.iter().map(|r| r.amount).sum();

        check_replay(
            &ReplayFingerprint::refund(
                TransactionType::Payment,
                AccountKind::Pb,
                existing.account_id,
                stored_original,
                stored_amount,
            ),
            &ReplayFingerprint::refund(
                TransactionType::Payment,
                AccountKind::Pb,
                pb_account_id,
                original_payment_id,
                amount,
            ),
            key,
        )?;
        self.build_refund_result_from_rows(pb_account_id, refund_id, &refund_rows)
            .await
    }
```

If the file already uses `crate::domain::account_kind::AccountKind::Pb` by its full path elsewhere, leave those uses as they are.

- [ ] **Step 4: Run the scenarios to verify they pass**

Restart: `just e2e-stop && just e2e-start`.

Run: `PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name '[Rr]efund|idempotency'`
Expected: all pass, including the existing "Idempotency replay returns the same correlation_id".

- [ ] **Step 5: Commit**

```bash
git add crates/pba_service/src crates/pba_service/tests
git commit -m "fix(service): payment refund replays check the request and survive concurrent retries"
```

---

### Task 11: Transfer reversal replays are checked

**Files:**
- Modify: `crates/pba_service/src/service/transfer_service.rs` (`reverse_transfer` Step 1, about lines 443-473; new method `replay_reversal`)
- Modify: `crates/pba_service/tests/features/transfer_reversal.feature`

- [ ] **Step 1: Write the failing scenarios**

Insert after the "Idempotency replay returns the same reversal" scenario in `crates/pba_service/tests/features/transfer_reversal.feature`:

```gherkin
  Scenario: Same idempotency key with a different reversal amount is refused
    Given a normal account exists for holder "rev-ian-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-ian-01" with origin IFSC "HDFC0031010" and account number "9031010001"
    When I transfer 3000 paisa from the normal account to the PB account
    And I reverse 1000 paisa from the transfer with idempotency key "rev-ian-key-1"
    Then the reversal is successful
    When I reverse 2000 paisa from the transfer with idempotency key "rev-ian-key-1"
    Then the reversal fails with "IdempotencyKeyConflict"
    And the error message contains "amount differs"
    And the normal account balance is 3000

  Scenario: Same idempotency key on a different transfer is refused
    Given a normal account exists for holder "rev-jon-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-jon-01" with origin IFSC "HDFC0031011" and account number "9031011001"
    When I transfer 1000 paisa from the normal account to the PB account
    And I reverse 500 paisa from the transfer with idempotency key "rev-jon-key-1"
    Then the reversal is successful
    When I transfer 1000 paisa from the normal account to the PB account
    And I reverse 500 paisa from the transfer with idempotency key "rev-jon-key-1"
    Then the reversal fails with "IdempotencyKeyConflict"
    And the error message contains "original transaction differs"
    And the normal account balance is 3500

  Scenario: Idempotency key already used by a transfer is refused
    Given a normal account exists for holder "rev-kim-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "rev-kim-01" with origin IFSC "HDFC0031012" and account number "9031012001"
    When I transfer 1000 paisa from the normal account to the PB account with idempotency key "rev-kim-key-1"
    And I reverse 500 paisa from the transfer with idempotency key "rev-kim-key-1"
    Then the reversal fails with "IdempotencyKeyConflict"
    And the error message contains "different operation"
    And the normal account balance is 4000
```

Run (stack up): `PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name 'idempotency key'`
Expected: the three new reversal scenarios fail, because today's replay returns the earlier reversal or transfer with 200.

- [ ] **Step 2: Check the replay**

In `crates/pba_service/src/service/transfer_service.rs`:

1. Add `use crate::service::idempotency::{check_replay, ensure_refund_row, ReplayFingerprint};` after the `hold` import.
2. In `reverse_transfer`, replace the body of the `// Step 1: Idempotency replay.` block, from `if let Some(key) = idempotency_key {` through its closing `}`, with:
   ```rust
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
   ```
3. Add this method to `impl TransferService`, before `reversal_legs_to_result`:

```rust
    /// Returns the reversal an idempotency key already made, if this request
    /// matches it. Refuses the key if it was used for anything else. The key is
    /// stored on the normal-side reversal row, which links to the original.
    async fn replay_reversal(
        &self,
        existing: TransactionRecord,
        source_normal_id: Uuid,
        original_transfer_id: Uuid,
        amount: u64,
        key: &str,
    ) -> Result<ReversalResult, AppError> {
        ensure_refund_row(&existing, TransactionType::Transfer, key)?;
        let stored_original = existing.reverses_transaction_id.ok_or_else(|| {
            AppError::DatabaseError("reversal row missing reverses_transaction_id".to_string())
        })?;
        check_replay(
            &ReplayFingerprint::refund(
                TransactionType::Transfer,
                AccountKind::Normal,
                existing.account_id,
                stored_original,
                existing.amount,
            ),
            &ReplayFingerprint::refund(
                TransactionType::Transfer,
                AccountKind::Normal,
                source_normal_id,
                original_transfer_id,
                amount,
            ),
            key,
        )?;

        let correlation_id = existing.correlation_id.ok_or_else(|| {
            AppError::DatabaseError("reversal source row missing correlation_id".to_string())
        })?;
        let legs = self
            .transaction_repo
            .find_by_correlation_id(correlation_id)
            .await?;
        if legs.len() != 2 {
            return Err(AppError::DatabaseError(
                "reversal correlation has != 2 legs".to_string(),
            ));
        }
        let mut result = self.reversal_legs_to_result(&legs, source_normal_id);
        result.original_amount = self
            .transaction_repo
            .get_transaction(original_transfer_id)
            .await?
            .amount;
        Ok(result)
    }
```

- [ ] **Step 3: Run the scenarios to verify they pass**

Restart: `just e2e-stop && just e2e-start`.

Run: `PBA_SERVICE_URL=http://127.0.0.1:3031 cargo test -p pba-service --test e2e -- --name '[Rr]evers|idempotency'`
Expected: all pass, including "Idempotency replay returns the same reversal".

- [ ] **Step 4: Commit**

```bash
git add crates/pba_service/src crates/pba_service/tests
git commit -m "fix(service): transfer reversal replays check the request"
```

---

### Task 12: README and final verification

**Files:**
- Modify: `README.md` (after the API table, before "The API is defined using Smithy …")

- [ ] **Step 1: Document errors, holds and idempotency keys**

Insert after the API table in `README.md`:

```markdown
**Errors.** Every error returns `{"error": "<code>", "message": "<text>"}` and an `x-amzn-errortype` header naming its Smithy error shape (for example `AccountNotActiveError`). The generated SDK uses the header to return typed errors, and the Smithy model lists every error each operation can return.

**Holds.** A pending deposit, transfer, reversal or refund is a hold. Posting or voiding it follows TigerBeetle:
- Repeating the same action returns the hold unchanged.
- The opposite action returns `409 TransactionNotPending`.
- An expired hold is voided: posting it returns 409, voiding it returns the voided hold.

**Idempotency keys.** Repeating a refund or reversal with the same key and the same request returns the first result. The same key with a different request returns `422 IdempotencyKeyConflict`.
```

- [ ] **Step 2: Run everything**

```bash
just fmt
just fmt-check
just lint
cargo test -p pba-service --bin pba-service
just api-e2e
just ui-e2e
```

Expected: all clean and green. `just ui-e2e` matters because the admin pages post and void deposits, transfers and refunds through the same services.

- [ ] **Step 3: Check the wording of the diff**

Run: `git diff main -- crates model README.md`
Read the added comments, messages, test names and docs. They describe flows in PBA terms (deposits, payments, transfers, reversals, refunds, pools, holds) and name no client or client product. Fix any that don't.

- [ ] **Step 4: Commit**

```bash
git add README.md
git commit -m "docs: errors, holds and idempotency keys"
```

- [ ] **Step 5: Push and open the PR (only when asked)**

Push with `git push -u origin pba-stack/1-foundations` and open the PR against `main`. The PR description covers:
- the table under "What changes for API callers";
- D13;
- the commit list as review order, with the `chore(sdk)` commits marked "generated, skip";
- the test plan: `just fmt-check`, `just lint`, unit tests, `just api-e2e`, `just ui-e2e`.

---

## Not in this PR

- **Status checks on post and void.** PR 2.
- **Idempotency checks on deposits, payments, normal → PB transfers and withdrawals (D7).** Payments and transfers keep today's replay. Withdrawals get the check in PR 5.
- **Concurrent reversals of one transfer with different keys.** Both pass the "already reversed" check before either commits; the unique index on `reverses_transaction_id` refuses the second before any money moves, but it gets 500 with the Postgres text. PR 3 adds the row lock on the original transfer.
- **The poller still voids from the clock rather than asking TigerBeetle.** Both of its paths now only touch rows still `pending` (fixed during review), so it never overwrites a posted row.

## Found during research, not fixed here

These came out of checking every operation's errors. They're outside PR 1's scope:
- **`UpdatePBAccountStatus` returns 500 for an unknown status (K7).** Fixed in PR 2.
- **`ListNormalAccounts` returns a bare JSON array**, but the model says `{accounts, total, offset, limit}`. Fixed with the holder filter in PR 6.
- **`ListNormalAccountTransactions` doesn't validate or clamp `offset` and `limit`.** A negative value reaches Postgres and returns 500.
- **Axum extractor rejections return `text/plain`, not the JSON error body:** bad JSON, a bad UUID in the path, a wrong type in a field. Clients see them as unhandled errors with no `x-amzn-errortype`.
- **The PB deposit, payment, withdrawal and refund handlers don't reject `amount = 0` up front**, unlike the normal-account handlers.

## Self-review against the stack plan

| Stack plan PR 1 item | Task |
|---|---|
| A. `smithy_error_type()`, header, body unchanged | 1 |
| A. New shapes, every operation lists its errors, keep `Deposit*` shapes | 2 |
| A. `error_kind()` test helper replaces debug-string matching; feature strings updated | 3 |
| B. `TbPendingAlreadyResolved` split; `map_pending_resolution_kind` with `PendingTransferExpired` | 4 |
| B. `hold.rs`: `HoldAction`, `HoldResolution`, `resolve_hold`, `plan_hold_update` and the six-row table | 5 |
| B. Helper used in deposit post/void (PB and normal) | 6 |
| B. Helper used in transfer post/void | 7 |
| B. Helper used per leg in `resolve_refund` | 8 |
| B. `hold_expiry.feature`: refund, deposit, transfer | 6, 7, 8 |
| C. `IdempotencyKeyConflict`, `ReplayFingerprint`, `check_replay` | 9 |
| C. Refund replay checked; key used by another operation → 409 | 10 |
| C. Reversal replay checked | 11 |

**Where this plan differs from the stack plan, and why:**
- **`HoldResolution::Opposite` carries no status.** `plan_hold_update` derives the row status from the action, so a status inside the variant would be redundant.
- **Row updates write the state TigerBeetle reports, with no `status = 'pending'` guard.** A guard would leave a row `voided` when the poller ran a moment before TigerBeetle accepted a post.
- **D13: repeating a deposit post or void returns 200.** Needed so "void after expiry" gives one answer.
- **Deposit post/void refuse rows that aren't deposits.** Found in research: today they post transfer legs.
- **The refund replay runs under the row lock**, so concurrent retries with one key get one refund instead of a 500.
- **The key-reuse scenarios use a keyed payment and a keyed transfer instead of a keyed deposit.** Steps for both exist today, and they test the same rule.

## Changed after review: one name per error

On `main` each error had two names: the body's `error` code, set by the server (`PbAccountNotActive`, `DatabaseError`), and its Smithy shape in the model (`AccountNotActiveError`, `InternalServerError`). Once the header was added, every response carried both, and two matches over `AppError` had to agree.

- **Now:** one match, `response_parts()`, returns the status and the shape name. The body's `error` and the `x-amzn-errortype` header both carry that name. Code that needs the name reads it from `response_parts()`: there is no separate `smithy_error_type()`.
- **For callers that read the body's `error`:** it is now the shape name for every error. `InvalidMcc` becomes `InvalidMccError`; `PbAccountNotFound` and `NormalAccountNotFound` become `AccountNotFoundError`; a 5xx says `InternalServerError` instead of `DatabaseError` or `TigerBeetleError`. Whether the account is PB or normal is still in the message.
- **Later plans** that say to add a variant to `smithy_error_type()` and to `into_response` mean one arm in `response_parts()`. Code in them that calls `smithy_error_type()` calls `response_parts().1`.

## Changed after review: hold outcomes convert with `TryFrom`

`map_pending_resolution_kind` is now `impl TryFrom<CreateTransferErrorKind> for AppError`, in `ledger_repo.rs`. "Already posted", "already voided" and "expired" convert to `PendingAlreadyPosted`, `PendingAlreadyVoided` and `PendingExpired`; any other kind comes back as the `Err`, for the caller to classify. Code in this plan and later plans that calls `map_pending_resolution_kind(kind)` means `AppError::try_from(kind).ok()`.

## Changed after review: same-key requests sent at once

The review of the raised PR asked that requests sent at the same moment with the same key get the first request's result on every keyed operation, as payment refunds already did.

- **How it works.** Each create checks the key, finds it unused, then runs its own checks and inserts its row inside a Postgres transaction before calling TigerBeetle. Once the first same-key request commits, the others fail: the unique index on the key makes their insert wait and then refuses it, so no money moves, or one of their checks sees the balance or state the first request changed (`InsufficientFunds`, `TransferAlreadyReversed`). Whatever the error, a request with a key then looks the key up again (`committed_row_or_err` in `service/idempotency.rs`, after its transaction is dropped) and replays the row it finds, the same way it replays a retry sent afterwards. With no row, the original error stands.
- **Where.** PB and normal-account deposits, PB and normal-account withdrawals, payments, normal → PB transfers and transfer reversals. Each splits into its replay check and a `record_*` step, and wraps `record_*` with the second lookup.
- **Reversals.** The reversal row holding the key also links to the original transfer, which has its own unique index, so a same-key race can be refused on either index. Both end in the second lookup and replay. PR 3 adds the row lock on the original transfer.
- **Payment refunds are unchanged.** Same-key refunds of one payment already serialise on the payment's row lock and replay under it. Every other same-key race on a refund is a different request, which gets `IdempotencyKeyConflict`.
- **Payment replays now add up both legs.** A payment split across both pools has two rows; the replay used to report only the row holding the key, so `amount`, `from_self` and `from_others` were wrong on a replayed split payment. Both a later retry and a concurrent request use the fixed replay.
- **Tests.** `concurrent_idempotency.feature`: ten identical requests at once for each operation, each expecting one result and one balance change; the payment and reversal scenarios leave too little for a second one, so a request that loses on a check rather than on the key must also replay. A sequential replay of a split payment checks both legs are reported.
- **Found by review of this change.** The first version replayed only when the insert was refused on the key, so a request that lost on a balance or state check still got `InsufficientFunds` or `TransferAlreadyReversed`.

## Changed after review: 422 for a reused key

The review of the split PRs asked for 422 instead of 409 when a key is reused with a different request.

- **Why.** Such a request can't be processed as sent; it doesn't conflict with another request in progress. The IETF Idempotency-Key draft answers 422 for a reused key with a different request, and keeps 409 for a request still in progress. Same-key requests sent at once replay the first result here, so this service has no use for the 409 case.
- **What changes.** `IntoResponse` answers `UNPROCESSABLE_ENTITY`, and `IdempotencyKeyConflictError` is `@httpError(422)`. Task 9's steps above still show 409. The error's name and body are unchanged, so SDK callers that match on it are unaffected.
- **OpenAPI.** The document keeps one error schema per status, and `InsufficientFunds` is also 422, so operations that can return both show only `InsufficientFunds`. The 409 was already hidden the same way behind `AccountNotActive`.

## Changed after review: conversions are `From` impls

- **The used-key check is in `From<sqlx::Error>`.** `impl From<sqlx::Error> for AppError` turns a violation of `uq_transactions_idempotency` into `IdempotencyKeyConflict`, and any other database error into `DatabaseError` as before. The insert in `insert_in_tx` uses `?`, and `repository/insert_error.rs` (`map_insert_error`) is gone; its unit tests are in `error.rs`. The index covers only rows with a key, so the old check for a key was redundant. The message no longer repeats the key: `From` gets only the error. It reaches callers only on payment refunds; every other keyed create replays the committed row instead.
- **`WithdrawalResult::from_row` is `impl From<TransactionRecord> for WithdrawalResult`.**
