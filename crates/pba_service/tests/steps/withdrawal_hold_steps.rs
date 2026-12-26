//! Steps for the PB and normal-account withdrawal operations
//! (`WithdrawFromPBAccount`, `WithdrawFromNormalAccount`). Each records the
//! withdrawal it got back (`world.last_withdrawal`) or the error.

use cucumber::{then, when};

use super::reversal_steps::single_attempt;
use crate::common::AccountKind;
use crate::PbaWorld;

/// One withdrawal a step asks for.
#[derive(Debug, Clone, Default)]
struct Ask {
    amount: i64,
    idempotency_key: Option<String>,
    ifsc: Option<String>,
    account: Option<String>,
}

impl Ask {
    fn now(amount: i64) -> Self {
        Self {
            amount,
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

pub(super) fn withdrawal_id(world: &PbaWorld) -> String {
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
        .set_idempotency_key(ask.idempotency_key)
        .set_destination_ifsc(ask.ifsc)
        .set_destination_account_masked(ask.account)
        .send()
        .await
        .map(|out| seen!(out))
        .map_err(|e| crate::pba_error(&e));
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
async fn transactions_include_withdrawal(world: &mut PbaWorld, kind: AccountKind, status: String) {
    let id = withdrawal_id(world);
    let listed: Vec<pba_client::types::TransactionSummary> = match kind {
        AccountKind::Pb => world
            .client
            .list_pb_account_transactions()
            .account_id(pb_id(world))
            .send()
            .await
            .expect("Failed to list PB account transactions")
            .transactions()
            .to_vec(),
        AccountKind::Normal => world
            .client
            .list_normal_account_transactions()
            .account_id(normal_id(world))
            .send()
            .await
            .expect("Failed to list normal account transactions")
            .transactions()
            .to_vec(),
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
        .set_idempotency_key(ask.idempotency_key)
        .set_destination_ifsc(ask.ifsc)
        .set_destination_account_masked(ask.account)
        .send()
        .await
        .map(|out| seen!(out))
        .map_err(|e| crate::pba_error(&e));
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

/// Sends one withdrawal of `amount` from the PB or normal account `account`
/// with `key`, once, without the SDK's retries, so a server error is seen as
/// it is. The withdrawal's id, or the error's kind.
async fn withdraw_once(
    client: std::sync::Arc<pba_client::Client>,
    kind: AccountKind,
    account: String,
    amount: i64,
    key: String,
) -> Result<String, String> {
    match kind {
        AccountKind::Pb => client
            .withdraw_from_pb_account()
            .account_id(account)
            .amount(amount)
            .idempotency_key(key)
            .customize()
            .config_override(single_attempt())
            .send()
            .await
            .map(|out| out.withdrawal_id().to_string())
            .map_err(|e| crate::error_kind(&e)),
        AccountKind::Normal => client
            .withdraw_from_normal_account()
            .account_id(account)
            .amount(amount)
            .idempotency_key(key)
            .customize()
            .config_override(single_attempt())
            .send()
            .await
            .map(|out| out.withdrawal_id().to_string())
            .map_err(|e| crate::error_kind(&e)),
    }
}

/// Sends `count` withdrawals of `amount` at once, all with `key`, and records
/// each one's withdrawal id or error kind.
#[when(
    regex = r#"^(\d+) concurrent withdrawals of (\d+) paisa from the (PB|normal) account with idempotency key "([^"]*)" are attempted$"#
)]
async fn concurrent_withdrawals_same_key(
    world: &mut PbaWorld,
    count: usize,
    amount: i64,
    kind: AccountKind,
    key: String,
) {
    let account = match kind {
        AccountKind::Pb => pb_id(world),
        AccountKind::Normal => normal_id(world),
    };
    let requests = (0..count).map(|_| {
        withdraw_once(
            world.client.clone(),
            kind,
            account.clone(),
            amount,
            key.clone(),
        )
    });
    world.concurrent_withdrawals = Some(futures::future::join_all(requests).await);
}

#[then("all concurrent withdrawals return one withdrawal")]
async fn concurrent_withdrawals_return_one(world: &mut PbaWorld) {
    let outcomes = world
        .concurrent_withdrawals
        .as_deref()
        .expect("No concurrent withdrawals recorded");
    let first = outcomes.first().expect("No concurrent withdrawals sent");
    assert!(
        first.is_ok() && outcomes.iter().all(|outcome| outcome == first),
        "expected one withdrawal id, got {outcomes:?}"
    );
}
