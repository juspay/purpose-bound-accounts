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

#[when(
    regex = r#"^refunds of (\d+) paisa from the remembered and the last payment are sent at once with idempotency key "([^"]*)"$"#
)]
async fn concurrent_refunds_two_payments_same_key(world: &mut PbaWorld, amount: i64, key: String) {
    let account_id = world.account_id.clone().expect("No account ID");
    let first = world
        .remembered_payment_id
        .clone()
        .expect("No remembered payment_id");
    let second = world
        .last_payment
        .as_ref()
        .expect("No prior payment")
        .payment_id
        .clone();
    let requests = [first, second].map(|payment_id| {
        let client = world.client.clone();
        let account_id = account_id.clone();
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
    world.concurrent_successes = Some(results.iter().filter(|r| r.is_ok()).count());
    let errors: Vec<crate::PbaError> = results
        .iter()
        .filter_map(|r| r.as_ref().err().map(|e| crate::pba_error(e)))
        .collect();
    world.concurrent_failures = Some(errors.len());
    world.last_error = errors.into_iter().next();
}

#[then(regex = r#"^one of them succeeds and the other fails with "([^"]*)"$"#)]
async fn one_succeeds_other_fails(world: &mut PbaWorld, expected_kind: String) {
    assert_eq!(
        world.concurrent_successes,
        Some(1),
        "expected one success; error: {:?}",
        world.last_error
    );
    assert_eq!(world.concurrent_failures, Some(1));
    let err = world.last_error.as_ref().expect("expected an error");
    assert_eq!(err.kind, expected_kind, "message: {:?}", err.message);
}
