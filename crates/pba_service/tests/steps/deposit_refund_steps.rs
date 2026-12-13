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

#[when(
    regex = r"^I place a hold to refund (\d+) paisa of the last deposit with timeout (\d+) seconds?$"
)]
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
