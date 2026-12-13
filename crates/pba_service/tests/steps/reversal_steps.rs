//! Reversal steps: reversals of one transfer sent concurrently, and the
//! amount a reversal leaves to reverse.

use cucumber::{then, when};
use pba_client::config::retry::RetryConfig;

use crate::PbaWorld;

/// Sends `count` reversals of `amount` of the last transfer at once, each
/// with `key` when given, and records the reversal ids returned and the
/// kinds of the errors. Each request is sent once, without the SDK's
/// retries, so a server error is seen as it is, not retried away.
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
                .config_override(
                    pba_client::config::Builder::default().retry_config(RetryConfig::disabled()),
                )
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
async fn concurrent_reversals_same_key(
    world: &mut PbaWorld,
    count: usize,
    amount: i64,
    key: String,
) {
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
