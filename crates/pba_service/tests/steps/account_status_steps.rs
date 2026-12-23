//! Steps for account status: what each status allows, status changes and
//! closing.

use std::time::Duration;

use cucumber::{given, then, when};
use pba_client::config::retry::RetryConfig;
use pba_client::error::{ProvideErrorMetadata, SdkError};
use pba_client::types::Status;
use tigerbeetle_unofficial as tb;
use uuid::Uuid;

use super::hold_steps::{db, tigerbeetle};
use crate::common::AccountKind;
use crate::{PaymentResult, PbaError, PbaWorld};

/// Origin bank details of the PB accounts these steps create; a deposit from
/// them goes to the self pool.
const ORIGIN_IFSC: &str = "HDFC0096000";
const ORIGIN_ACCOUNT: &str = "9096000001";
/// A merchant the "health" purpose allows.
const MERCHANT_ID: &str = "STATUS01";
const MERCHANT_MCC: &str = "8062";

fn fresh_holder() -> String {
    format!("status-{}", Uuid::now_v7())
}

fn error_of<T, E, R>(result: Result<T, SdkError<E, R>>) -> Option<PbaError>
where
    E: ProvideErrorMetadata + std::error::Error,
    R: std::fmt::Debug,
{
    result.err().map(|e| crate::pba_error(&e))
}

fn pb_id(world: &PbaWorld) -> String {
    world.account_id.clone().expect("No PB account")
}

fn normal_id(world: &PbaWorld) -> String {
    world
        .last_normal_account_id
        .clone()
        .expect("No normal account")
}

impl AccountKind {
    /// The PG table of accounts of this kind.
    fn table(self) -> &'static str {
        match self {
            Self::Pb => "pb_accounts",
            Self::Normal => "normal_accounts",
        }
    }

    /// The id of the scenario's account of this kind.
    fn account_id(self, world: &PbaWorld) -> Uuid {
        let id = match self {
            Self::Pb => pb_id(world),
            Self::Normal => normal_id(world),
        };
        Uuid::parse_str(&id).unwrap_or_else(|e| panic!("Bad account id {id:?}: {e}"))
    }
}

impl PbaWorld {
    /// Records the answer to a status change: the new status, or the error.
    fn record_status_change(&mut self, result: Result<String, PbaError>) {
        match result {
            Ok(changed) => {
                self.last_account_status = Some(changed);
                self.last_error = None;
            }
            Err(e) => self.last_error = Some(e),
        }
    }
}

/// A fresh, empty account of its own holder.
#[given(regex = r"^a new (PB|normal) account$")]
async fn new_account(world: &mut PbaWorld, kind: AccountKind) {
    let holder = fresh_holder();
    match kind {
        AccountKind::Pb => {
            let output = world
                .client
                .create_account()
                .holder_id(&holder)
                .purpose_code("health")
                .origin_ifsc(ORIGIN_IFSC)
                .origin_account_number(ORIGIN_ACCOUNT)
                .send()
                .await
                .unwrap_or_else(|e| panic!("Failed to create a PB account: {e:?}"));
            world.account_id = Some(output.id().to_string());
            world.last_account_status = Some(output.status().to_string());
        }
        AccountKind::Normal => {
            let output = world
                .client
                .create_normal_account()
                .holder_id(&holder)
                .send()
                .await
                .unwrap_or_else(|e| panic!("Failed to create a normal account: {e:?}"));
            world.last_normal_account_id = Some(output.id().to_string());
            world.last_account_status = Some(output.status().to_string());
        }
    }
    world.last_error = None;
}

/// One holder's PB account and normal account, set up so every operation of
/// the status matrix has something to act on:
/// - normal: 10000 deposited, 3000 sent to the PB account (a transfer to
///   reverse), a pending deposit of 700 and a pending transfer of 400;
/// - PB: 5000 in the self pool, the 3000 transfer in the others pool, a
///   payment of 1000 (to refund), a pending deposit of 500 and a pending
///   refund of 200.
#[given("a PB account and a normal account with money, a payment and pending holds")]
async fn status_matrix_accounts(world: &mut PbaWorld) {
    let client = world.client.clone();
    let holder = fresh_holder();

    let normal = client
        .create_normal_account()
        .holder_id(&holder)
        .send()
        .await
        .expect("Failed to create the normal account")
        .id()
        .to_string();
    client
        .deposit_to_normal_account()
        .account_id(&normal)
        .amount(10_000)
        .send()
        .await
        .expect("Failed to fund the normal account");

    let pb = client
        .create_account()
        .holder_id(&holder)
        .purpose_code("health")
        .origin_ifsc(ORIGIN_IFSC)
        .origin_account_number(ORIGIN_ACCOUNT)
        .send()
        .await
        .expect("Failed to create the PB account")
        .id()
        .to_string();
    client
        .deposit()
        .account_id(&pb)
        .source_ifsc(ORIGIN_IFSC)
        .source_account_number(ORIGIN_ACCOUNT)
        .amount(5_000)
        .send()
        .await
        .expect("Failed to fund the self pool");

    let transfer = client
        .transfer_to_pb_account()
        .account_id(&normal)
        .destination_pb_account_id(&pb)
        .amount(3_000)
        .send()
        .await
        .expect("Failed to transfer to the PB account");
    let payment = client
        .make_payment()
        .account_id(&pb)
        .amount(1_000)
        .merchant_mcc(MERCHANT_MCC)
        .merchant_id(MERCHANT_ID)
        .description("status matrix")
        .send()
        .await
        .expect("Failed to pay");

    let pending_deposit = client
        .deposit()
        .account_id(&pb)
        .source_ifsc(ORIGIN_IFSC)
        .source_account_number(ORIGIN_ACCOUNT)
        .amount(500)
        .pending(true)
        .send()
        .await
        .expect("Failed to place a pending deposit");
    let pending_normal_deposit = client
        .deposit_to_normal_account()
        .account_id(&normal)
        .amount(700)
        .pending(true)
        .send()
        .await
        .expect("Failed to place a pending normal deposit");
    let pending_transfer = client
        .transfer_to_pb_account()
        .account_id(&normal)
        .destination_pb_account_id(&pb)
        .amount(400)
        .pending(true)
        .send()
        .await
        .expect("Failed to place a pending transfer");
    let pending_refund = client
        .refund_pb_account_payment()
        .account_id(&pb)
        .payment_id(payment.payment_id())
        .amount(200)
        .pending(true)
        .send()
        .await
        .expect("Failed to place a pending refund");

    world.account_id = Some(pb);
    world.last_normal_account_id = Some(normal);
    world.last_transfer_id = Some(transfer.transfer_id().to_string());
    world.last_payment = Some(PaymentResult {
        payment_id: payment.payment_id().to_string(),
        amount: payment.amount(),
        from_others: payment.from_others(),
        from_self: payment.from_self(),
    });
    world.last_deposit_id = Some(pending_deposit.deposit_id().to_string());
    world.last_normal_deposit_id = Some(pending_normal_deposit.deposit_id().to_string());
    world.pending_transfer_id = Some(pending_transfer.transfer_id().to_string());
    world.last_refund_correlation_id = Some(pending_refund.correlation_id().to_string());
    world.last_error = None;
}

/// One attempt, without the SDK's retries, so a step sees the server's own
/// answer to a status change, server errors included.
fn single_attempt() -> pba_client::config::Builder {
    pba_client::config::Builder::default().retry_config(RetryConfig::disabled())
}

/// Asks the service to change the account's status; the new status or the error.
pub(crate) async fn change_status(
    world: &PbaWorld,
    kind: AccountKind,
    status: &str,
) -> Result<String, PbaError> {
    match kind {
        AccountKind::Pb => world
            .client
            .update_account_status()
            .account_id(pb_id(world))
            .status(Status::from(status.to_ascii_uppercase().as_str()))
            .customize()
            .config_override(single_attempt())
            .send()
            .await
            .map(|out| out.status().to_string())
            .map_err(|e| crate::pba_error(&e)),
        AccountKind::Normal => world
            .client
            .update_normal_account_status()
            .account_id(normal_id(world))
            .status(status)
            .customize()
            .config_override(single_attempt())
            .send()
            .await
            .map(|out| out.status().to_string())
            .map_err(|e| crate::pba_error(&e)),
    }
}

#[when(regex = r#"^I set the (PB|normal) account status to "([^"]*)"$"#)]
async fn set_status(world: &mut PbaWorld, kind: AccountKind, status: String) {
    let changed = change_status(world, kind, &status)
        .await
        .unwrap_or_else(|e| panic!("Failed to set the {kind} account status to {status}: {e:?}"));
    world.record_status_change(Ok(changed));
}

#[when(regex = r#"^I try to set the (PB|normal) account status to "([^"]*)"$"#)]
async fn try_set_status(world: &mut PbaWorld, kind: AccountKind, status: String) {
    let result = change_status(world, kind, &status).await;
    world.record_status_change(result);
}

/// How long a status change may wait for an account row someone else holds
/// before the step calls it stuck: well past the service's lock timeout.
const STUCK_STATUS_CHANGE: Duration = Duration::from_secs(45);

/// Tries a status change while a transaction of the step's own holds the
/// account's row lock, as a status change stuck on TigerBeetle would.
#[when(
    regex = r#"^I try to set the (PB|normal) account status to "([^"]*)" while another transaction holds the account$"#
)]
async fn try_set_status_while_locked(world: &mut PbaWorld, kind: AccountKind, status: String) {
    let (table, id) = (kind.table(), kind.account_id(world));
    let pool = db(world).await.clone();
    let mut holder = pool
        .begin()
        .await
        .unwrap_or_else(|e| panic!("Failed to begin the lock holder's transaction: {e}"));
    sqlx::query(&format!("SELECT id FROM {table} WHERE id = $1 FOR UPDATE"))
        .bind(id)
        .execute(&mut *holder)
        .await
        .unwrap_or_else(|e| panic!("Failed to lock the {kind} account row: {e}"));
    let result = tokio::time::timeout(STUCK_STATUS_CHANGE, change_status(world, kind, &status))
        .await
        .unwrap_or_else(|_| {
            panic!("The status change still waited for the account after {STUCK_STATUS_CHANGE:?}")
        });
    holder
        .rollback()
        .await
        .unwrap_or_else(|e| panic!("Failed to release the {kind} account row: {e}"));
    world.record_status_change(result);
}

/// Writes an account's status straight to PG, bypassing the service: an
/// account closed before the close rules existed (it may still hold money
/// and holds), or a close whose PG write was lost (`active` in PG while
/// TigerBeetle has the account closed).
#[when(
    regex = r#"^the (PB|normal) account's status is set to "([^"]*)" directly in the database$"#
)]
async fn status_set_in_database(world: &mut PbaWorld, kind: AccountKind, status: String) {
    let (table, id) = (kind.table(), kind.account_id(world));
    let sql = format!("UPDATE {table} SET status = $2, updated_at = now() WHERE id = $1");
    let result = sqlx::query(&sql)
        .bind(id)
        .bind(&status)
        .execute(db(world).await)
        .await
        .unwrap_or_else(|e| panic!("Failed to set the {kind} account status: {e}"));
    assert_eq!(result.rows_affected(), 1, "No {kind} account {id}");
}

#[then(regex = r#"^the (PB|normal) account status is "([^"]*)"$"#)]
async fn account_status_is(world: &mut PbaWorld, kind: AccountKind, expected: String) {
    let status = match kind {
        AccountKind::Pb => world
            .client
            .get_account()
            .account_id(pb_id(world))
            .send()
            .await
            .expect("Failed to get the PB account")
            .status()
            .to_string(),
        AccountKind::Normal => world
            .client
            .get_normal_account()
            .account_id(normal_id(world))
            .send()
            .await
            .expect("Failed to get the normal account")
            .status()
            .to_string(),
    };
    assert_eq!(status, expected, "{kind} account status mismatch");
}

/// One operation of the status matrix, on the accounts set up by
/// "a PB account and a normal account with money, a payment and pending holds".
#[when(regex = r#"^I attempt the operation "([^"]*)"$"#)]
async fn attempt_operation(world: &mut PbaWorld, operation: String) {
    let client = world.client.clone();
    let pb = pb_id(world);
    let normal = normal_id(world);
    world.last_error = match operation.as_str() {
        "a deposit" => error_of(
            client
                .deposit()
                .account_id(&pb)
                .source_ifsc(ORIGIN_IFSC)
                .source_account_number(ORIGIN_ACCOUNT)
                .amount(100)
                .send()
                .await,
        ),
        "a normal deposit" => error_of(
            client
                .deposit_to_normal_account()
                .account_id(&normal)
                .amount(100)
                .send()
                .await,
        ),
        "a payment" => error_of(
            client
                .make_payment()
                .account_id(&pb)
                .amount(100)
                .merchant_mcc(MERCHANT_MCC)
                .merchant_id(MERCHANT_ID)
                .description("status matrix")
                .send()
                .await,
        ),
        "a payment refund" => {
            let payment = world
                .last_payment
                .as_ref()
                .expect("No payment")
                .payment_id
                .clone();
            error_of(
                client
                    .refund_pb_account_payment()
                    .account_id(&pb)
                    .payment_id(&payment)
                    .amount(100)
                    .send()
                    .await,
            )
        }
        "a withdrawal" => error_of(client.withdraw().account_id(&pb).amount(100).send().await),
        "a normal withdrawal" => error_of(
            client
                .withdraw_from_normal_account()
                .account_id(&normal)
                .amount(100)
                .send()
                .await,
        ),
        "a transfer to the PB account" => error_of(
            client
                .transfer_to_pb_account()
                .account_id(&normal)
                .destination_pb_account_id(&pb)
                .amount(100)
                .send()
                .await,
        ),
        "a reversal" => {
            let transfer = world.last_transfer_id.clone().expect("No transfer");
            error_of(
                client
                    .reverse_normal_account_transfer()
                    .account_id(&normal)
                    .transfer_id(&transfer)
                    .amount(100)
                    .send()
                    .await,
            )
        }
        "posting the pending deposit" => {
            let deposit = world.last_deposit_id.clone().expect("No pending deposit");
            error_of(
                client
                    .post_deposit()
                    .account_id(&pb)
                    .deposit_id(&deposit)
                    .send()
                    .await,
            )
        }
        "voiding the pending deposit" => {
            let deposit = world.last_deposit_id.clone().expect("No pending deposit");
            error_of(
                client
                    .void_deposit()
                    .account_id(&pb)
                    .deposit_id(&deposit)
                    .send()
                    .await,
            )
        }
        "posting the pending normal deposit" => {
            let deposit = world
                .last_normal_deposit_id
                .clone()
                .expect("No pending normal deposit");
            error_of(
                client
                    .post_normal_account_deposit()
                    .account_id(&normal)
                    .deposit_id(&deposit)
                    .send()
                    .await,
            )
        }
        "posting the pending transfer" => {
            let transfer = world
                .pending_transfer_id
                .clone()
                .expect("No pending transfer");
            error_of(
                client
                    .post_normal_account_transfer()
                    .account_id(&normal)
                    .transfer_id(&transfer)
                    .send()
                    .await,
            )
        }
        "posting the pending refund" => {
            let refund = world
                .last_refund_correlation_id
                .clone()
                .expect("No pending refund");
            error_of(
                client
                    .post_pb_account_refund()
                    .account_id(&pb)
                    .refund_id(&refund)
                    .send()
                    .await,
            )
        }
        other => panic!("Unknown operation {other:?}"),
    };
}

#[then(regex = r"^the operation is (allowed|refused)$")]
async fn operation_is(world: &mut PbaWorld, outcome: String) {
    if outcome == "allowed" {
        assert!(
            world.last_error.is_none(),
            "Expected the operation to be allowed, got {:?}",
            world.last_error
        );
    } else {
        let err = world
            .last_error
            .as_ref()
            .expect("Expected the operation to be refused, but it succeeded");
        assert_eq!(
            err.kind, "AccountNotActive",
            "Expected AccountNotActive, got {err:?}"
        );
    }
}

/// Checks the `closed` flag of every TigerBeetle account behind the PB
/// account (both pools) or the normal account.
#[then(regex = r"^TigerBeetle has the (PB|normal) account (open|closed)$")]
async fn tigerbeetle_has_account(world: &mut PbaWorld, kind: AccountKind, state: String) {
    let id = kind.account_id(world);
    let ids: Vec<String> = match kind {
        AccountKind::Pb => {
            let (self_id, others_id): (String, String) = sqlx::query_as(
                "SELECT tb_self_account_id::text, tb_others_account_id::text FROM pb_accounts WHERE id = $1",
            )
            .bind(id)
            .fetch_one(db(world).await)
            .await
            .unwrap_or_else(|e| panic!("No PB account {id}: {e}"));
            vec![self_id, others_id]
        }
        AccountKind::Normal => {
            let tb_id: String =
                sqlx::query_scalar("SELECT tb_account_id::text FROM normal_accounts WHERE id = $1")
                    .bind(id)
                    .fetch_one(db(world).await)
                    .await
                    .unwrap_or_else(|e| panic!("No normal account {id}: {e}"));
            vec![tb_id]
        }
    };
    let ids: Vec<u128> = ids
        .iter()
        .map(|id| {
            id.parse()
                .unwrap_or_else(|e| panic!("Bad TigerBeetle id {id:?}: {e}"))
        })
        .collect();
    let accounts = tigerbeetle()
        .lookup_accounts(ids.clone())
        .await
        .unwrap_or_else(|e| panic!("TigerBeetle lookup failed: {e:?}"));
    assert_eq!(accounts.len(), ids.len(), "TigerBeetle accounts missing");
    let want_closed = state == "closed";
    for account in &accounts {
        assert_eq!(
            account.flags().contains(tb::account::Flags::CLOSED),
            want_closed,
            "TigerBeetle account {} should be {state}",
            account.id()
        );
    }
}
