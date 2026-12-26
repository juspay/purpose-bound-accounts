//! Reversal steps: reversals of one transfer sent concurrently, a reversal
//! queued behind the transfer's row lock, and the amount a reversal leaves
//! to reverse.

use std::time::Duration;

use cucumber::{then, when};
use pba_client::config::retry::RetryConfig;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::account_status_steps::change_status;
use super::hold_steps::db;
use crate::common::AccountKind;
use crate::PbaWorld;

/// How long a step waits for a request to queue behind a lock it holds.
const QUEUE_WAIT: Duration = Duration::from_secs(10);

/// One attempt, without the SDK's retries.
pub(crate) fn single_attempt() -> pba_client::config::Builder {
    pba_client::config::Builder::default().retry_config(RetryConfig::disabled())
}

/// Sends `count` reversals of `amount` of the last transfer at once, each
/// with `key` when given, and records each one's reversal id or error kind.
/// Each request is sent once, without the SDK's retries, so a server error
/// is seen as it is, not retried away.
async fn reverse_concurrently(
    world: &mut PbaWorld,
    count: usize,
    amount: i64,
    key: Option<String>,
) {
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
                .customize()
                .config_override(single_attempt())
                .send()
                .await
        }
    });
    let outcomes = futures::future::join_all(requests).await;
    world.concurrent_reversals = Some(
        outcomes
            .iter()
            .map(|outcome| {
                outcome
                    .as_ref()
                    .map(|out| out.reversal_id().to_string())
                    .map_err(|e| crate::error_kind(e))
            })
            .collect(),
    );
}

/// What the concurrent reversals of the scenario returned.
fn reversal_outcomes(world: &PbaWorld) -> &[Result<String, String>] {
    world
        .concurrent_reversals
        .as_deref()
        .expect("No concurrent reversals recorded")
}

#[when(regex = r"^(\d+) concurrent reversals of (\d+) paisa are attempted on the last transfer$")]
async fn concurrent_reversals(world: &mut PbaWorld, count: usize, amount: i64) {
    reverse_concurrently(world, count, amount, None).await;
}

#[when(
    regex = r#"^(\d+) concurrent reversals of (\d+) paisa with idempotency key "([^"]*)" are attempted on the last transfer$"#
)]
async fn concurrent_reversals_same_key(
    world: &mut PbaWorld,
    count: usize,
    amount: i64,
    key: String,
) {
    reverse_concurrently(world, count, amount, Some(key)).await;
}

/// Holds the last transfer's row lock in a transaction of the step's own,
/// sends a reversal, which queues behind the lock, freezes an account while
/// it waits, then lets it go and records its answer.
#[when(
    regex = r"^a reversal of (\d+) paisa waits for the transfer's row lock while the (PB|normal) account is frozen$"
)]
async fn reversal_waits_while_account_frozen(world: &mut PbaWorld, amount: i64, kind: AccountKind) {
    let normal_id = world
        .last_normal_account_id
        .clone()
        .expect("No normal account ID");
    let transfer_id = world.last_transfer_id.clone().expect("No transfer ID");
    let transfer_row = Uuid::parse_str(&transfer_id).expect("transfer id is a UUID");

    let pool = db(world).await.clone();
    let mut holder = pool
        .begin()
        .await
        .unwrap_or_else(|e| panic!("Failed to begin the lock holder's transaction: {e}"));
    sqlx::query("SELECT id FROM transactions WHERE id = $1 FOR UPDATE")
        .bind(transfer_row)
        .execute(&mut *holder)
        .await
        .unwrap_or_else(|e| panic!("Failed to lock the transfer's row: {e}"));

    let client = world.client.clone();
    let reversal = tokio::spawn(async move {
        client
            .reverse_normal_account_transfer()
            .account_id(normal_id)
            .transfer_id(transfer_id)
            .amount(amount)
            .customize()
            .config_override(single_attempt())
            .send()
            .await
    });
    wait_until_queued_behind(&mut holder).await;

    let frozen = change_status(world, kind, "frozen").await;
    holder
        .rollback()
        .await
        .unwrap_or_else(|e| panic!("Failed to release the transfer's row: {e}"));
    frozen.unwrap_or_else(|e| panic!("Failed to freeze the {kind} account: {e:?}"));

    match reversal.await.expect("The reversal task panicked") {
        Ok(output) => {
            world.last_reversal_id = Some(output.reversal_id().to_string());
            world.last_error = None;
        }
        Err(e) => world.last_error = Some(crate::pba_error(&e)),
    }
}

/// Waits until another session waits for a lock `holder` holds.
async fn wait_until_queued_behind(holder: &mut Transaction<'_, Postgres>) {
    let deadline = tokio::time::Instant::now() + QUEUE_WAIT;
    while tokio::time::Instant::now() < deadline {
        let queued: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_locks \
             WHERE NOT granted AND pg_backend_pid() = ANY(pg_blocking_pids(pid))",
        )
        .fetch_one(&mut **holder)
        .await
        .unwrap_or_else(|e| panic!("Failed to read pg_locks: {e}"));
        if queued > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("No request queued behind the held lock within {QUEUE_WAIT:?}");
}

#[then(regex = r"^(\d+) of the concurrent reversals succeeds?$")]
async fn concurrent_reversals_succeed(world: &mut PbaWorld, expected: usize) {
    let outcomes = reversal_outcomes(world);
    assert_eq!(
        outcomes.iter().filter(|outcome| outcome.is_ok()).count(),
        expected,
        "outcomes: {outcomes:?}"
    );
}

#[then(regex = r#"^the other concurrent reversals fail with "([^"]*)"$"#)]
async fn other_concurrent_reversals_fail_with(world: &mut PbaWorld, expected: String) {
    let kinds: Vec<&String> = reversal_outcomes(world)
        .iter()
        .filter_map(|outcome| outcome.as_ref().err())
        .collect();
    assert!(!kinds.is_empty(), "expected some reversals to fail");
    assert!(
        kinds.iter().all(|kind| **kind == expected),
        "expected every failure to be {expected}, got {kinds:?}"
    );
}

#[then("all concurrent reversals return one reversal")]
async fn concurrent_reversals_return_one(world: &mut PbaWorld) {
    let outcomes = reversal_outcomes(world);
    let first = outcomes.first().expect("No concurrent reversals sent");
    assert!(
        first.is_ok() && outcomes.iter().all(|outcome| outcome == first),
        "expected one reversal id, got {outcomes:?}"
    );
}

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
