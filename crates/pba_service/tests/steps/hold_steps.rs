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
    let account_id = world
        .last_normal_account_id
        .clone()
        .expect("No normal account ID");
    let deposit_id = world
        .last_normal_deposit_id
        .clone()
        .expect("No normal deposit ID");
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
    let account_id = world
        .last_normal_account_id
        .clone()
        .expect("No normal account ID");
    let deposit_id = world
        .last_normal_deposit_id
        .clone()
        .expect("No normal deposit ID");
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
    let account_id = world
        .last_normal_account_id
        .clone()
        .expect("No normal account ID");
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

#[when("I attempt to post the transfer's PB-side leg through the PB deposit endpoint")]
async fn attempt_post_transfer_pb_leg_as_deposit(world: &mut PbaWorld) {
    let pb_account_id = world.account_id.clone().expect("No PB account ID");
    let correlation_id = world
        .last_transfer_correlation_id
        .clone()
        .expect("No transfer correlation_id recorded");
    let pb_txns = world
        .client
        .list_pb_account_transactions()
        .account_id(&pb_account_id)
        .send()
        .await
        .expect("Failed to list PB account transactions");
    let pb_leg_id = pb_txns
        .transactions()
        .iter()
        .find(|t| t.correlation_id() == Some(correlation_id.as_str()))
        .map(|t| t.id().to_string())
        .expect("No PB-side leg with the transfer's correlation_id");
    let result = world
        .client
        .post_pb_account_deposit()
        .account_id(&pb_account_id)
        .deposit_id(&pb_leg_id)
        .send()
        .await;
    world.last_error = result.err().map(|e| crate::pba_error(&e));
}

#[when("I attempt to post the normal account deposit through the transfer endpoint")]
async fn attempt_post_deposit_as_transfer(world: &mut PbaWorld) {
    let account_id = world
        .last_normal_account_id
        .clone()
        .expect("No normal account ID");
    let deposit_id = world
        .last_normal_deposit_id
        .clone()
        .expect("No normal deposit ID");
    let result = world
        .client
        .post_normal_account_transfer()
        .account_id(&account_id)
        .transfer_id(&deposit_id)
        .send()
        .await;
    world.last_error = result.err().map(|e| crate::pba_error(&e));
}
