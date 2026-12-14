//! Steps for transfers from a PB account's pool to a normal account
//! (`TransferFromPBAccount`, `PostPBAccountTransfer`, `VoidPBAccountTransfer`).
//! They record the transfer (`world.last_pb_transfer`) or the error. The
//! checks of a transfer's rows and of the routes that must refuse it are in
//! `pb_transfer_check_steps`.

use std::sync::Arc;

use cucumber::{then, when};
use pba_client::types::PoolType;
use pba_client::Client;
use uuid::Uuid;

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

pub(crate) fn pb_id(world: &PbaWorld) -> String {
    world.account_id.clone().expect("No PB account ID")
}

pub(crate) fn normal_id(world: &PbaWorld) -> String {
    world
        .last_normal_account_id
        .clone()
        .expect("No normal account ID")
}

pub(crate) fn recorded(world: &PbaWorld) -> &PbTransferSeen {
    world
        .last_pb_transfer
        .as_ref()
        .expect("No transfer to a normal account recorded")
}

/// Sends one transfer from `pb` to `destination`.
async fn send_ask(
    client: Arc<Client>,
    pb: String,
    destination: String,
    ask: Ask,
) -> Result<PbTransferSeen, crate::PbaError> {
    client
        .transfer_from_pb_account()
        .account_id(pb)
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
        .map_err(|e| crate::pba_error(&e))
}

async fn send(world: &mut PbaWorld, destination: String, ask: Ask) {
    let result = send_ask(world.client.clone(), pb_id(world), destination, ask).await;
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

/// A timeout without `pending`: the service refuses it.
#[when(
    regex = r"^I attempt to transfer (\d+) paisa from the PB account's (self|others) pool to the normal account with timeout (\d+) seconds?$"
)]
async fn transfer_now_with_timeout(world: &mut PbaWorld, amount: i64, pool: String, timeout: i32) {
    let ask = Ask {
        timeout_seconds: Some(timeout),
        ..Ask::now(amount, &pool)
    };
    transfer(world, ask).await;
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
    regex = r"^I (?:attempt to )?place a hold to transfer (\d+) paisa from the PB account's (self|others) pool to the normal account with timeout (\d+) seconds?$"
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

/// Sends `count` transfers of `amount` at once, each with `key` when given,
/// and records the transfer ids returned and the kinds of the errors.
async fn transfer_concurrently(
    world: &mut PbaWorld,
    count: usize,
    ask: Ask,
) -> Vec<Result<String, String>> {
    let (pb, normal) = (pb_id(world), normal_id(world));
    let requests = (0..count).map(|_| {
        send_ask(
            world.client.clone(),
            pb.clone(),
            normal.clone(),
            ask.clone(),
        )
    });
    let results: Vec<Result<String, String>> = futures::future::join_all(requests)
        .await
        .into_iter()
        .map(|r| r.map(|seen| seen.id).map_err(|e| e.kind))
        .collect();
    let failures: Vec<String> = results.iter().filter_map(|r| r.clone().err()).collect();
    world.concurrent_successes = Some(results.len() - failures.len());
    world.concurrent_failures = Some(failures.len());
    world.concurrent_failure_kinds = Some(failures);
    results
}

#[when(
    regex = r"^(\d+) concurrent transfers of (\d+) paisa from the PB account's (self|others) pool to the normal account are attempted$"
)]
async fn concurrent_transfers(world: &mut PbaWorld, count: usize, amount: i64, pool: String) {
    transfer_concurrently(world, count, Ask::now(amount, &pool)).await;
}

#[when(
    regex = r#"^(\d+) concurrent transfers of (\d+) paisa from the PB account's (self|others) pool to the normal account with idempotency key "([^"]*)" are attempted$"#
)]
async fn concurrent_transfers_same_key(
    world: &mut PbaWorld,
    count: usize,
    amount: i64,
    pool: String,
    key: String,
) {
    let ask = Ask {
        idempotency_key: Some(key),
        ..Ask::now(amount, &pool)
    };
    let results = transfer_concurrently(world, count, ask).await;
    world.concurrent_pb_transfer_ids = Some(results.into_iter().filter_map(Result::ok).collect());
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

#[then("all concurrent transfers to the normal account return one transfer")]
async fn concurrent_transfers_return_one(world: &mut PbaWorld) {
    let ids = world
        .concurrent_pb_transfer_ids
        .as_ref()
        .expect("No concurrent transfers recorded");
    assert_eq!(
        world.concurrent_failures,
        Some(0),
        "failures: {:?}",
        world.concurrent_failure_kinds
    );
    assert!(
        ids.iter().all(|id| id == &ids[0]),
        "expected one transfer id, got {ids:?}"
    );
}
