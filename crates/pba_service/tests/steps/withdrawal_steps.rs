//! Withdrawal steps. The first ones go through the legacy `Withdraw`
//! operation and record the amount; the ones from "Two-phase withdrawals"
//! on go through the PB and normal-account withdrawal operations and record
//! the withdrawal (`world.last_withdrawal`) or the error.

use cucumber::{then, when};

use crate::PbaWorld;

#[when(regex = r"^I withdraw (\d+)$")]
async fn withdraw(world: &mut PbaWorld, amount: i64) {
    let account_id = world.account_id.as_ref().expect("No account ID");
    let result = world
        .client
        .withdraw()
        .account_id(account_id)
        .amount(amount)
        .send()
        .await;
    match result {
        Ok(output) => {
            world.last_withdrawal_amount = Some(output.amount());
            world.last_error = None;
        }
        Err(e) => panic!("Withdrawal failed unexpectedly: {e:?}"),
    }
}

#[when(regex = r"^I attempt to withdraw (\d+)$")]
async fn attempt_withdraw(world: &mut PbaWorld, amount: i64) {
    let account_id = world.account_id.as_ref().expect("No account ID");
    let result = world
        .client
        .withdraw()
        .account_id(account_id)
        .amount(amount)
        .send()
        .await;
    match result {
        Ok(output) => {
            world.last_withdrawal_amount = Some(output.amount());
            world.last_error = None;
        }
        Err(e) => {
            world.last_error = Some(crate::pba_error(&e));
        }
    }
}

#[when(regex = r#"^I withdraw (\d+) with gateway ref "([^"]*)"$"#)]
async fn withdraw_with_gateway_ref(world: &mut PbaWorld, amount: i64, gateway_ref: String) {
    let account_id = world.account_id.as_ref().expect("No account ID");
    let result = world
        .client
        .withdraw()
        .account_id(account_id)
        .amount(amount)
        .gateway_ref(&gateway_ref)
        .send()
        .await;
    match result {
        Ok(output) => {
            world.last_withdrawal_amount = Some(output.amount());
            world.last_withdrawal_gateway_ref = output.gateway_ref().map(|s| s.to_string());
            world.last_error = None;
        }
        Err(e) => panic!("Withdrawal failed unexpectedly: {e:?}"),
    }
}

#[then(regex = r#"^the withdrawal response should echo gateway ref "([^"]*)"$"#)]
async fn withdrawal_echoes_gateway_ref(world: &mut PbaWorld, expected: String) {
    let actual = world
        .last_withdrawal_gateway_ref
        .as_deref()
        .expect("No gateway_ref captured from last withdrawal response");
    assert_eq!(
        actual, expected,
        "Gateway ref mismatch on withdrawal response: got `{}`, expected `{}`",
        actual, expected
    );
}

#[then(regex = r"^the withdrawal should succeed with amount (\d+)$")]
async fn withdrawal_succeed(world: &mut PbaWorld, expected: i64) {
    let amount = world.last_withdrawal_amount.expect("No withdrawal result");
    assert_eq!(amount, expected, "Withdrawal amount mismatch");
}

#[then("the withdrawal should be rejected as insufficient funds")]
async fn withdrawal_rejected(world: &mut PbaWorld) {
    let err = world
        .last_error
        .as_ref()
        .expect("Expected withdrawal to be rejected");
    assert_eq!(err.kind, "InsufficientFunds");
}

#[then("the withdrawal should be rejected as account not active")]
async fn withdrawal_rejected_not_active(world: &mut PbaWorld) {
    let err = world
        .last_error
        .as_ref()
        .expect("Expected withdrawal to be rejected");
    assert_eq!(
        err.kind, "AccountNotActive",
        "Expected AccountNotActive but got: {}",
        err.kind
    );
}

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
    world
        .last_withdrawal
        .as_ref()
        .expect("No withdrawal recorded")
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
async fn withdraw_from_pb_to_bank(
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
        (
            seen.ifsc.as_deref(),
            seen.account.as_deref(),
            seen.vpa.as_deref()
        ),
        (Some(ifsc.as_str()), Some(account.as_str()), None),
        "{seen:?}"
    );
}

#[then(regex = r#"^the withdrawal's destination is VPA "([^"]*)"$"#)]
async fn destination_is_vpa(world: &mut PbaWorld, vpa: String) {
    let seen = last_withdrawal(world);
    assert_eq!(
        (
            seen.ifsc.as_deref(),
            seen.account.as_deref(),
            seen.vpa.as_deref()
        ),
        (None, None, Some(vpa.as_str())),
        "{seen:?}"
    );
}

#[then("the withdrawal has no destination")]
async fn no_destination(world: &mut PbaWorld) {
    let seen = last_withdrawal(world);
    assert_eq!(
        (
            seen.ifsc.as_deref(),
            seen.account.as_deref(),
            seen.vpa.as_deref()
        ),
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

#[when(
    regex = r#"^I withdraw (\d+) paisa from the normal account with idempotency key "([^"]*)"$"#
)]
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
