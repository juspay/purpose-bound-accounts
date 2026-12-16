use cucumber::{then, when};
use sqlx::postgres::{PgPool, PgPoolOptions};
use tigerbeetle_unofficial as tb;
use uuid::Uuid;

use crate::PbaWorld;

/// The database process-compose.test.yml runs the service against.
const E2E_DB_NAME: &str = "pba_service_test";

/// A hold timeout far enough out that the timeout poller ignores the row for
/// the rest of the scenario.
const TIMEOUT_THE_POLLER_IGNORES_SECONDS: i32 = 3600;

/// The TigerBeetle cluster process-compose.test.yml starts for the e2e stack.
const E2E_TB_CLUSTER_ID: u128 = 0;
const E2E_TB_ADDRESS: &str = "3001";

/// A client for the e2e TigerBeetle, for steps that change the ledger behind
/// the service's back.
pub(crate) fn tigerbeetle() -> tb::Client {
    tb::Client::new(E2E_TB_CLUSTER_ID, E2E_TB_ADDRESS)
        .unwrap_or_else(|e| panic!("Failed to connect to the e2e TigerBeetle: {e:?}"))
}

/// The e2e database URL, built from the same `DB_HOST`, `DB_PORT`, `DB_USER`
/// and `DB_PASSWORD` variables, with the same defaults, as
/// `AppConfig::from_env`. A `DB_HOST` starting with `/` is a Unix socket
/// directory and falls back to the OS user. `DB_PASSWORD` is used as is: the
/// e2e stack never encrypts it.
fn e2e_database_url() -> String {
    let host = std::env::var("DB_HOST").unwrap_or_else(|_| "localhost".to_string());
    let port = std::env::var("DB_PORT").unwrap_or_else(|_| "5432".to_string());
    let user = std::env::var("DB_USER").ok();
    let password = std::env::var("DB_PASSWORD").unwrap_or_default();
    if host.starts_with('/') {
        let user = user
            .or_else(|| std::env::var("USER").ok())
            .expect("DB_USER or USER must be set");
        format!("postgres://{user}:{password}@localhost:{port}/{E2E_DB_NAME}?host={host}")
    } else {
        let user = user.expect("DB_USER must be set for TCP connections");
        format!("postgres://{user}:{password}@{host}:{port}/{E2E_DB_NAME}")
    }
}

/// The e2e database, connected on first use so scenarios that never touch
/// Postgres need no database settings.
pub(crate) async fn db(world: &mut PbaWorld) -> &PgPool {
    if world.db.is_none() {
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect(&e2e_database_url())
            .await
            .unwrap_or_else(|e| panic!("Failed to connect to the e2e database: {e}"));
        world.db = Some(pool);
    }
    world.db.as_ref().expect("e2e database pool was just set")
}

/// The `transactions` rows of the scenario's last hold, as a `WHERE` column
/// and value: a deposit or a withdrawal is one row, found by id; the legs of
/// a transfer (into a PB account or to a normal account) or a refund share a
/// correlation_id.
fn hold_rows_filter(world: &PbaWorld, hold: &str) -> (&'static str, Uuid) {
    let (column, id) = match hold {
        "deposit" => ("id", world.last_deposit_id.as_deref()),
        "transfer" => (
            "correlation_id",
            world.last_transfer_correlation_id.as_deref(),
        ),
        "refund" => (
            "correlation_id",
            world.last_refund_correlation_id.as_deref(),
        ),
        "withdrawal" => ("id", world.last_withdrawal.as_ref().map(|w| w.id.as_str())),
        "transfer to the normal account" => (
            "correlation_id",
            world
                .last_pb_transfer
                .as_ref()
                .map(|t| t.correlation_id.as_str()),
        ),
        other => panic!("Unknown hold kind {other:?}"),
    };
    let id = id.unwrap_or_else(|| panic!("No {hold} recorded"));
    let id = Uuid::parse_str(id).unwrap_or_else(|e| panic!("Bad {hold} id {id:?}: {e}"));
    (column, id)
}

/// Puts the hold's rows back to `pending` with `timeout_seconds`, leaving
/// TigerBeetle as it is: 1 lets the poller find them on its next cycle,
/// 3600 keeps them out of its reach.
async fn reset_hold_rows(world: &mut PbaWorld, hold: &str, timeout_seconds: i32) {
    let (column, id) = hold_rows_filter(world, hold);
    let sql = format!(
        "UPDATE transactions SET status = 'pending', timeout_seconds = $2, updated_at = now() \
         WHERE {column} = $1"
    );
    let result = sqlx::query(&sql)
        .bind(id)
        .bind(timeout_seconds)
        .execute(db(world).await)
        .await
        .unwrap_or_else(|e| panic!("Failed to reset the {hold} hold's rows: {e}"));
    assert!(
        result.rows_affected() > 0,
        "No rows found for the {hold} hold {id}"
    );
}

/// Simulates a timeout poller that hasn't recorded an expiry yet: puts the
/// hold's rows back to `pending` and moves their timeout out of the poller's
/// reach. TigerBeetle still has the hold expired, so the next post or void
/// learns of the expiry from TigerBeetle, not from the rows.
#[when(
    regex = r"^the poller has not yet recorded the expiry of the (deposit|transfer|refund|withdrawal|transfer to the normal account) hold$"
)]
async fn poller_has_not_recorded_expiry(world: &mut PbaWorld, hold: String) {
    reset_hold_rows(world, &hold, TIMEOUT_THE_POLLER_IGNORES_SECONDS).await;
}

/// Simulates a post whose PG write was lost: TigerBeetle has the hold posted,
/// but its rows say `pending`.
#[when(
    regex = r"^the (deposit|transfer|refund|withdrawal|transfer to the normal account) hold's rows are put back to pending with timeout (\d+) seconds?$"
)]
async fn hold_rows_back_to_pending(world: &mut PbaWorld, hold: String, timeout_seconds: i32) {
    reset_hold_rows(world, &hold, timeout_seconds).await;
}

#[then(
    regex = r#"^the (deposit|transfer|refund|withdrawal|transfer to the normal account) hold has (\d+) rows?, all "([^"]*)"$"#
)]
async fn hold_rows_all_have_status(
    world: &mut PbaWorld,
    hold: String,
    expected_rows: usize,
    expected_status: String,
) {
    let (column, id) = hold_rows_filter(world, &hold);
    let sql = format!("SELECT status FROM transactions WHERE {column} = $1");
    let statuses: Vec<String> = sqlx::query_scalar(&sql)
        .bind(id)
        .fetch_all(db(world).await)
        .await
        .unwrap_or_else(|e| panic!("Failed to read the {hold} hold's rows: {e}"));
    assert_eq!(
        statuses.len(),
        expected_rows,
        "Row count mismatch for the {hold} hold {id}: {statuses:?}"
    );
    assert!(
        statuses.iter().all(|s| *s == expected_status),
        "Expected every row of the {hold} hold to be {expected_status:?}, got {statuses:?}"
    );
}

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

/// TigerBeetle voids one leg of the last refund on its own, as if a void of
/// that leg reached TigerBeetle and its PG write was lost: the leg's row
/// stays `pending`.
#[when(regex = r"^TigerBeetle voids the (self|others) leg of the refund hold on its own$")]
async fn tigerbeetle_voids_refund_leg(world: &mut PbaWorld, pool: String) {
    let (_, refund_id) = hold_rows_filter(world, "refund");
    let tb_transfer_id: String = sqlx::query_scalar(
        "SELECT tb_transfer_id::text FROM transactions WHERE correlation_id = $1 AND pool = $2",
    )
    .bind(refund_id)
    .bind(&pool)
    .fetch_one(db(world).await)
    .await
    .unwrap_or_else(|e| panic!("No {pool} leg on refund {refund_id}: {e}"));
    let pending_id: u128 = tb_transfer_id
        .parse()
        .unwrap_or_else(|e| panic!("Bad tb_transfer_id {tb_transfer_id:?}: {e}"));
    let void = tb::Transfer::new(u128::from_be_bytes(*Uuid::now_v7().as_bytes()))
        .with_pending_id(pending_id)
        .with_flags(tb::transfer::Flags::VOID_PENDING_TRANSFER);
    tigerbeetle()
        .create_transfers(vec![void])
        .await
        .unwrap_or_else(|e| panic!("TigerBeetle refused to void the {pool} leg: {e:?}"));
}
