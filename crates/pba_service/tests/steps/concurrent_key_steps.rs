//! Requests sent at once with the same idempotency key. Each step records one
//! outcome per request: `ok <result>` or `error <kind>`.

use std::future::Future;

use cucumber::{then, when};
use futures::future::join_all;

use crate::PbaWorld;

/// Sends `count` requests built by `request` at once and records each outcome.
async fn send_at_once<F, Fut>(world: &mut PbaWorld, count: usize, request: F)
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<String, String>>,
{
    let outcomes = join_all((0..count).map(|_| request()))
        .await
        .into_iter()
        .map(|outcome| match outcome {
            Ok(result) => format!("ok {result}"),
            Err(kind) => format!("error {kind}"),
        })
        .collect();
    world.concurrent_outcomes = Some(outcomes);
}

fn pb_account_id(world: &PbaWorld) -> String {
    world.account_id.clone().expect("No PB account ID")
}

fn normal_account_id(world: &PbaWorld) -> String {
    world
        .last_normal_account_id
        .clone()
        .expect("No normal account ID")
}

#[when(
    regex = r#"^(\d+) concurrent deposits of (\d+) from IFSC "([^"]*)" account "([^"]*)" are sent with idempotency key "([^"]*)"$"#
)]
async fn concurrent_pb_deposits(
    world: &mut PbaWorld,
    count: usize,
    amount: i64,
    ifsc: String,
    account_number: String,
    key: String,
) {
    let client = world.client.clone();
    let account_id = pb_account_id(world);
    send_at_once(world, count, || {
        let client = client.clone();
        let (account_id, ifsc, account_number, key) = (
            account_id.clone(),
            ifsc.clone(),
            account_number.clone(),
            key.clone(),
        );
        async move {
            client
                .deposit_to_pb_account()
                .account_id(&account_id)
                .source_ifsc(&ifsc)
                .source_account_number(&account_number)
                .amount(amount)
                .idempotency_key(&key)
                .send()
                .await
                .map(|out| out.deposit_id().to_string())
                .map_err(|e| crate::error_kind(&e))
        }
    })
    .await;
}

#[when(
    regex = r#"^(\d+) concurrent deposits of (\d+) paisa to the normal account are sent with idempotency key "([^"]*)"$"#
)]
async fn concurrent_normal_deposits(world: &mut PbaWorld, count: usize, amount: i64, key: String) {
    let client = world.client.clone();
    let account_id = normal_account_id(world);
    send_at_once(world, count, || {
        let client = client.clone();
        let (account_id, key) = (account_id.clone(), key.clone());
        async move {
            client
                .deposit_to_normal_account()
                .account_id(&account_id)
                .amount(amount)
                .idempotency_key(&key)
                .send()
                .await
                .map(|out| out.deposit_id().to_string())
                .map_err(|e| crate::error_kind(&e))
        }
    })
    .await;
}

#[when(
    regex = r#"^(\d+) concurrent payments of (\d+) to merchant "([^"]*)" with MCC "([^"]*)" are sent with idempotency key "([^"]*)"$"#
)]
async fn concurrent_payments_same_key(
    world: &mut PbaWorld,
    count: usize,
    amount: i64,
    merchant_id: String,
    mcc: String,
    key: String,
) {
    let client = world.client.clone();
    let account_id = pb_account_id(world);
    send_at_once(world, count, || {
        let client = client.clone();
        let (account_id, merchant_id, mcc, key) = (
            account_id.clone(),
            merchant_id.clone(),
            mcc.clone(),
            key.clone(),
        );
        async move {
            client
                .make_pb_account_payment()
                .account_id(&account_id)
                .amount(amount)
                .merchant_mcc(&mcc)
                .merchant_id(&merchant_id)
                .description("same key at once")
                .idempotency_key(&key)
                .send()
                .await
                .map(|out| {
                    format!(
                        "{} paid {}, {} from others and {} from self",
                        out.payment_id(),
                        out.amount(),
                        out.from_others(),
                        out.from_self()
                    )
                })
                .map_err(|e| crate::error_kind(&e))
        }
    })
    .await;
}

#[when(
    regex = r#"^(\d+) concurrent withdrawals of (\d+) are sent with idempotency key "([^"]*)"$"#
)]
async fn concurrent_pb_withdrawals(world: &mut PbaWorld, count: usize, amount: i64, key: String) {
    let client = world.client.clone();
    let account_id = pb_account_id(world);
    send_at_once(world, count, || {
        let client = client.clone();
        let (account_id, key) = (account_id.clone(), key.clone());
        async move {
            client
                .withdraw_from_pb_account()
                .account_id(&account_id)
                .amount(amount)
                .idempotency_key(&key)
                .send()
                .await
                .map(|out| out.amount().to_string())
                .map_err(|e| crate::error_kind(&e))
        }
    })
    .await;
}

#[when(
    regex = r#"^(\d+) concurrent withdrawals of (\d+) paisa from the normal account are sent with idempotency key "([^"]*)"$"#
)]
async fn concurrent_normal_withdrawals(
    world: &mut PbaWorld,
    count: usize,
    amount: i64,
    key: String,
) {
    let client = world.client.clone();
    let account_id = normal_account_id(world);
    send_at_once(world, count, || {
        let client = client.clone();
        let (account_id, key) = (account_id.clone(), key.clone());
        async move {
            client
                .withdraw_from_normal_account()
                .account_id(&account_id)
                .amount(amount)
                .idempotency_key(&key)
                .send()
                .await
                .map(|out| out.amount().to_string())
                .map_err(|e| crate::error_kind(&e))
        }
    })
    .await;
}

#[when(
    regex = r#"^(\d+) concurrent transfers of (\d+) paisa from the normal account to the PB account are sent with idempotency key "([^"]*)"$"#
)]
async fn concurrent_transfers(world: &mut PbaWorld, count: usize, amount: i64, key: String) {
    let client = world.client.clone();
    let normal_id = normal_account_id(world);
    let pb_id = pb_account_id(world);
    send_at_once(world, count, || {
        let client = client.clone();
        let (normal_id, pb_id, key) = (normal_id.clone(), pb_id.clone(), key.clone());
        async move {
            client
                .transfer_to_pb_account()
                .account_id(&normal_id)
                .destination_pb_account_id(&pb_id)
                .amount(amount)
                .idempotency_key(&key)
                .send()
                .await
                .map(|out| out.transfer_id().to_string())
                .map_err(|e| crate::error_kind(&e))
        }
    })
    .await;
}

#[when(
    regex = r#"^(\d+) concurrent reversals of (\d+) paisa from the transfer are sent with idempotency key "([^"]*)"$"#
)]
async fn concurrent_reversals(world: &mut PbaWorld, count: usize, amount: i64, key: String) {
    let client = world.client.clone();
    let normal_id = normal_account_id(world);
    let transfer_id = world.last_transfer_id.clone().expect("No transfer ID");
    send_at_once(world, count, || {
        let client = client.clone();
        let (normal_id, transfer_id, key) = (normal_id.clone(), transfer_id.clone(), key.clone());
        async move {
            client
                .reverse_normal_account_transfer()
                .account_id(&normal_id)
                .transfer_id(&transfer_id)
                .amount(amount)
                .idempotency_key(&key)
                .send()
                .await
                .map(|out| out.reversal_id().to_string())
                .map_err(|e| crate::error_kind(&e))
        }
    })
    .await;
}

#[then(regex = r"^all (\d+) concurrent requests succeed with the same result$")]
async fn all_succeed_with_same_result(world: &mut PbaWorld, count: usize) {
    let outcomes = world
        .concurrent_outcomes
        .as_ref()
        .expect("No concurrent requests recorded");
    assert_eq!(outcomes.len(), count, "outcomes: {outcomes:?}");
    assert!(
        outcomes.iter().all(|o| o.starts_with("ok ")),
        "expected every request to succeed: {outcomes:?}"
    );
    assert!(
        outcomes.iter().all(|o| o == &outcomes[0]),
        "expected one result: {outcomes:?}"
    );
}

#[then(
    regex = r"^every concurrent payment reports (\d+) paid, (\d+) from others and (\d+) from self$"
)]
async fn every_payment_reports(world: &mut PbaWorld, amount: i64, others: i64, own: i64) {
    let expected = format!("paid {amount}, {others} from others and {own} from self");
    let outcomes = world
        .concurrent_outcomes
        .as_ref()
        .expect("No concurrent requests recorded");
    assert!(
        outcomes.iter().all(|o| o.ends_with(&expected)),
        "expected every payment to report \"{expected}\": {outcomes:?}"
    );
}
