//! Deposit refund steps: refunds of the scenario's last deposit, their post
//! and void, and the funding source a refund returns money to.

use cucumber::{then, when};
use pba_client::error::{ProvideErrorMetadata, SdkError};
use pba_client::operation::post_pb_account_deposit_refund::PostPbAccountDepositRefundOutput;
use pba_client::operation::refund_pb_account_deposit::RefundPbAccountDepositOutput;
use pba_client::operation::void_pb_account_deposit_refund::VoidPbAccountDepositRefundOutput;
use pba_client::types::TransactionSummary;
use uuid::Uuid;

use super::hold_steps::{db, tigerbeetle};
use super::reversal_steps::single_attempt;
use crate::{DepositRefundResult, PbaWorld};

/// TigerBeetle ids of the funding sources deposits come from
/// (`SELF_FUNDING_SOURCE_TB_ID`, `TRUST_FUNDING_SOURCE_TB_ID` and
/// `THIRD_PARTY_FUNDING_SOURCE_TB_ID` in `src/repository/ledger_repo.rs`).
const SELF_FUNDING_SOURCE_TB_ID: u128 = u128::MAX - 10;
const TRUST_FUNDING_SOURCE_TB_ID: u128 = u128::MAX - 13;
const THIRD_PARTY_FUNDING_SOURCE_TB_ID: u128 = u128::MAX - 14;

/// The TigerBeetle transfer code of deposit refunds (`DEPOSIT_REFUND_CODE`).
const DEPOSIT_REFUND_CODE: u16 = 150;

/// The TigerBeetle id of the funding source a step names.
fn funding_source_tb_id(source: &str) -> u128 {
    match source {
        "self" => SELF_FUNDING_SOURCE_TB_ID,
        "third-party" => THIRD_PARTY_FUNDING_SOURCE_TB_ID,
        "trust" => TRUST_FUNDING_SOURCE_TB_ID,
        other => panic!("Unknown funding source {other:?}"),
    }
}

fn pb_id(world: &PbaWorld) -> String {
    world.account_id.clone().expect("No PB account ID")
}

fn deposit_id(world: &PbaWorld) -> String {
    world.last_deposit_id.clone().expect("No deposit recorded")
}

/// The last deposit refund the service returned.
fn last_refund(world: &PbaWorld) -> &DepositRefundResult {
    world
        .last_deposit_refund
        .as_ref()
        .expect("No deposit refund recorded")
}

fn refund_id(world: &PbaWorld) -> String {
    last_refund(world).id.clone()
}

/// The refund each deposit refund operation answers with, as a scenario
/// records it.
macro_rules! deposit_refund_result_from {
    ($($output:ty),+) => {$(
        impl From<$output> for DepositRefundResult {
            fn from(out: $output) -> Self {
                Self {
                    id: out.refund_id().to_string(),
                    status: out.status().to_string(),
                    remaining: out.remaining_refundable(),
                }
            }
        }
    )+};
}

deposit_refund_result_from!(
    RefundPbAccountDepositOutput,
    PostPbAccountDepositRefundOutput,
    VoidPbAccountDepositRefundOutput
);

/// Records what a deposit refund request answered: the refund, or the error.
fn record<O, E, R>(world: &mut PbaWorld, answer: Result<O, SdkError<E, R>>)
where
    DepositRefundResult: From<O>,
    E: ProvideErrorMetadata + std::error::Error,
    R: std::fmt::Debug,
{
    match answer {
        Ok(out) => {
            world.previous_deposit_refund = world
                .last_deposit_refund
                .replace(DepositRefundResult::from(out));
            world.last_error = None;
        }
        Err(e) => world.last_error = Some(crate::pba_error(&e)),
    }
}

/// What a refund request carries besides its amount.
#[derive(Default)]
struct RefundOptions {
    pending: bool,
    timeout_seconds: Option<i32>,
    description: Option<String>,
    key: Option<String>,
}

/// Asks for a refund of `amount` of the last deposit; records the refund or
/// the error.
async fn refund(world: &mut PbaWorld, amount: i64, options: RefundOptions) {
    let result = world
        .client
        .refund_pb_account_deposit()
        .account_id(pb_id(world))
        .deposit_id(deposit_id(world))
        .amount(amount)
        .pending(options.pending)
        .set_timeout_seconds(options.timeout_seconds)
        .set_description(options.description)
        .set_idempotency_key(options.key)
        .send()
        .await;
    record(world, result);
}

#[when(regex = r"^I (?:attempt to )?refund (\d+) paisa of the last deposit$")]
async fn refund_last_deposit(world: &mut PbaWorld, amount: i64) {
    refund(world, amount, RefundOptions::default()).await;
}

#[when(regex = r#"^I refund (\d+) paisa of the last deposit with idempotency key "([^"]*)"$"#)]
async fn refund_last_deposit_with_key(world: &mut PbaWorld, amount: i64, key: String) {
    let options = RefundOptions {
        key: Some(key),
        ..RefundOptions::default()
    };
    refund(world, amount, options).await;
}

#[when(regex = r"^I place a hold to refund (\d+) paisa of the last deposit$")]
async fn hold_refund_of_last_deposit(world: &mut PbaWorld, amount: i64) {
    let options = RefundOptions {
        pending: true,
        ..RefundOptions::default()
    };
    refund(world, amount, options).await;
}

#[when(
    regex = r"^I (?:attempt to )?place a hold to refund (\d+) paisa of the last deposit with timeout (\d+) seconds?$"
)]
async fn hold_refund_with_timeout(world: &mut PbaWorld, amount: i64, timeout_seconds: i32) {
    let options = RefundOptions {
        pending: true,
        timeout_seconds: Some(timeout_seconds),
        ..RefundOptions::default()
    };
    refund(world, amount, options).await;
}

/// A refund that is not a hold but names a hold timeout.
#[when(
    regex = r"^I attempt to refund (\d+) paisa of the last deposit at once with timeout (\d+) seconds?$"
)]
async fn refund_at_once_with_timeout(world: &mut PbaWorld, amount: i64, timeout_seconds: i32) {
    let options = RefundOptions {
        timeout_seconds: Some(timeout_seconds),
        ..RefundOptions::default()
    };
    refund(world, amount, options).await;
}

/// A description of `length` characters, each two bytes long in UTF-8, so
/// the limit is seen to count characters.
#[when(
    regex = r"^I (?:attempt to )?refund (\d+) paisa of the last deposit with a (\d+)-character description$"
)]
async fn refund_with_description_of(world: &mut PbaWorld, amount: i64, length: usize) {
    let options = RefundOptions {
        description: Some("é".repeat(length)),
        ..RefundOptions::default()
    };
    refund(world, amount, options).await;
}

/// What a step asks of the last deposit refund.
#[derive(Debug, Clone, Copy)]
enum Resolution {
    Post,
    Void,
}

/// Posts or voids the last deposit refund; records the refund or the error.
async fn resolve(world: &mut PbaWorld, resolution: Resolution) {
    let client = world.client.clone();
    let (account, refund) = (pb_id(world), refund_id(world));
    match resolution {
        Resolution::Post => {
            let answer = client
                .post_pb_account_deposit_refund()
                .account_id(account)
                .refund_id(refund)
                .send()
                .await;
            record(world, answer);
        }
        Resolution::Void => {
            let answer = client
                .void_pb_account_deposit_refund()
                .account_id(account)
                .refund_id(refund)
                .send()
                .await;
            record(world, answer);
        }
    }
}

#[when(regex = r"^I (?:attempt to )?post the deposit refund$")]
async fn post_deposit_refund(world: &mut PbaWorld) {
    resolve(world, Resolution::Post).await;
}

#[when(regex = r"^I (?:attempt to )?void the deposit refund$")]
async fn void_deposit_refund(world: &mut PbaWorld) {
    resolve(world, Resolution::Void).await;
}

/// Sends `count` refunds of `amount` of the last deposit at once, each with
/// `key` when given, and records each one's refund id or error kind. Each
/// request is sent once, without the SDK's retries, so a server error is
/// seen as it is, not retried away.
async fn refund_concurrently(world: &mut PbaWorld, count: usize, amount: i64, key: Option<String>) {
    let (account, deposit) = (pb_id(world), deposit_id(world));
    let requests = (0..count).map(|_| {
        let client = world.client.clone();
        let (account, deposit, key) = (account.clone(), deposit.clone(), key.clone());
        async move {
            client
                .refund_pb_account_deposit()
                .account_id(account)
                .deposit_id(deposit)
                .amount(amount)
                .set_idempotency_key(key)
                .customize()
                .config_override(single_attempt())
                .send()
                .await
        }
    });
    let outcomes = futures::future::join_all(requests).await;
    world.concurrent_deposit_refunds = Some(
        outcomes
            .iter()
            .map(|outcome| {
                outcome
                    .as_ref()
                    .map(|out| out.refund_id().to_string())
                    .map_err(crate::error_kind)
            })
            .collect(),
    );
}

/// What the concurrent deposit refunds of the scenario returned.
fn refund_outcomes(world: &PbaWorld) -> &[Result<String, String>] {
    world
        .concurrent_deposit_refunds
        .as_deref()
        .expect("No concurrent deposit refunds recorded")
}

#[when(regex = r"^(\d+) concurrent refunds of (\d+) paisa are attempted on the last deposit$")]
async fn concurrent_refunds(world: &mut PbaWorld, count: usize, amount: i64) {
    refund_concurrently(world, count, amount, None).await;
}

#[when(
    regex = r#"^(\d+) concurrent refunds of (\d+) paisa with idempotency key "([^"]*)" are attempted on the last deposit$"#
)]
async fn concurrent_refunds_same_key(world: &mut PbaWorld, count: usize, amount: i64, key: String) {
    refund_concurrently(world, count, amount, Some(key)).await;
}

/// Makes the PB-side leg of the last normal → PB transfer the scenario's last
/// deposit: an inbound deposit row funded by trust.
#[when("the transfer's PB-side leg is the last deposit")]
async fn transfer_leg_is_last_deposit(world: &mut PbaWorld) {
    let correlation_id = world
        .last_transfer_correlation_id
        .clone()
        .expect("No transfer recorded");
    let leg = listed_transaction(world, |t| {
        t.correlation_id() == Some(correlation_id.as_str())
    })
    .await
    .expect("No PB-side leg with the transfer's correlation_id");
    world.last_deposit_id = Some(leg.id().to_string());
}

/// Deposits made before trust money had to come through a normal-account
/// transfer were stored as trust-funded, in the others pool, with no
/// `correlation_id`. The API no longer makes them, so this rewrites the last
/// deposit's row (a third-party one) into one.
#[when("the last deposit is stored as a trust-funded deposit made directly")]
async fn last_deposit_is_direct_trust_deposit(world: &mut PbaWorld) {
    let id = Uuid::parse_str(&deposit_id(world)).expect("deposit id is a UUID");
    let result = sqlx::query(
        "UPDATE transactions SET funding_type = 'trust' \
         WHERE id = $1 AND pool = 'others' AND correlation_id IS NULL",
    )
    .bind(id)
    .execute(db(world).await)
    .await
    .unwrap_or_else(|e| panic!("Failed to rewrite the deposit's funding type: {e}"));
    assert_eq!(
        result.rows_affected(),
        1,
        "the last deposit is not a solo others-pool deposit"
    );
}

/// Posted credits of a funding source: what deposit refunds have returned to
/// it. Only deposit refunds credit the funding sources, and scenarios run one
/// at a time, so the change within a scenario is that scenario's refunds.
async fn funding_source_credits(source: &str) -> u128 {
    let id = funding_source_tb_id(source);
    let accounts = tigerbeetle()
        .lookup_accounts(vec![id])
        .await
        .unwrap_or_else(|e| panic!("TigerBeetle lookup failed: {e:?}"));
    accounts
        .first()
        .unwrap_or_else(|| panic!("No {source} funding source in TigerBeetle"))
        .credits_posted()
}

#[when(regex = r"^I note the (self|third-party|trust) funding source's refunds$")]
async fn note_funding_source(world: &mut PbaWorld, source: String) {
    world.noted_funding_source_credits = Some(funding_source_credits(&source).await);
}

/// The last deposit refund, which the step expects to have succeeded.
fn succeeded_refund(world: &PbaWorld) -> &DepositRefundResult {
    assert!(
        world.last_error.is_none(),
        "the deposit refund failed: {:?}",
        world.last_error
    );
    last_refund(world)
}

#[then(regex = r#"^the deposit refund is "([^"]*)"$"#)]
async fn deposit_refund_is(world: &mut PbaWorld, expected: String) {
    assert_eq!(succeeded_refund(world).status, expected);
}

#[then(regex = r"^the deposit refund leaves (\d+) to refund$")]
async fn deposit_refund_leaves(world: &mut PbaWorld, expected: i64) {
    assert_eq!(succeeded_refund(world).remaining, expected);
}

#[then("the replay returned the same deposit refund")]
async fn replay_returned_same_refund(world: &mut PbaWorld) {
    let replayed = &succeeded_refund(world).id;
    let first = world
        .previous_deposit_refund
        .as_ref()
        .map(|refund| &refund.id);
    assert_eq!(Some(replayed), first, "the replay made a new refund");
}

#[then(regex = r"^(\d+) of the concurrent deposit refunds succeeds?$")]
async fn concurrent_refunds_succeed(world: &mut PbaWorld, expected: usize) {
    let outcomes = refund_outcomes(world);
    assert_eq!(
        outcomes.iter().filter(|outcome| outcome.is_ok()).count(),
        expected,
        "outcomes: {outcomes:?}"
    );
}

#[then(regex = r#"^the other concurrent deposit refunds fail with "([^"]*)"$"#)]
async fn other_concurrent_refunds_fail_with(world: &mut PbaWorld, expected: String) {
    let kinds: Vec<&String> = refund_outcomes(world)
        .iter()
        .filter_map(|outcome| outcome.as_ref().err())
        .collect();
    assert!(!kinds.is_empty(), "expected some refunds to fail");
    assert!(
        kinds.iter().all(|kind| **kind == expected),
        "expected every failure to be {expected}, got {kinds:?}"
    );
}

/// The first of the PB account's transactions, as the API lists them, that
/// `matches`.
async fn listed_transaction(
    world: &PbaWorld,
    matches: impl Fn(&TransactionSummary) -> bool,
) -> Option<TransactionSummary> {
    world
        .client
        .list_pb_account_transactions()
        .account_id(pb_id(world))
        .send()
        .await
        .expect("Failed to list PB account transactions")
        .transactions
        .into_iter()
        .find(matches)
}

/// The last deposit refund, as the account's transactions list it.
async fn listed_refund(world: &PbaWorld) -> TransactionSummary {
    let refund = refund_id(world);
    listed_transaction(world, |t| t.id() == refund)
        .await
        .unwrap_or_else(|| panic!("Deposit refund {refund} is not listed"))
}

#[then("the account's transactions include the deposit refund")]
async fn transactions_include_refund(world: &mut PbaWorld) {
    let refund = refund_id(world);
    let row = listed_refund(world).await;
    assert_eq!(row.r#type().as_str(), "deposit");
    assert_eq!(row.direction().as_str(), "outbound");
    assert_eq!(row.status().as_str(), "posted");
    assert_eq!(row.pool().map(|p| p.as_str()), Some("self"));
    assert_eq!(row.correlation_id(), Some(refund.as_str()));
    assert_eq!(
        row.reverses_transaction_id(),
        Some(deposit_id(world).as_str()),
        "the listed refund names its deposit"
    );
}

/// Reads the refund's status from the account's transaction list, so no post
/// or void request is made.
#[then(regex = r#"^the deposit refund is listed as "([^"]*)"$"#)]
async fn deposit_refund_listed_as(world: &mut PbaWorld, expected: String) {
    let row = listed_refund(world).await;
    assert_eq!(row.status().as_str(), expected, "listed status");
}

#[then("all concurrent deposit refunds return one deposit refund")]
async fn concurrent_refunds_return_one(world: &mut PbaWorld) {
    let outcomes = refund_outcomes(world);
    let first = outcomes
        .first()
        .expect("No concurrent deposit refunds sent");
    assert!(
        first.is_ok() && outcomes.iter().all(|outcome| outcome == first),
        "expected one deposit refund id, got {outcomes:?}"
    );
}

/// The refund's row names the TigerBeetle transfer that moved its money: a
/// deposit refund transfer of `amount` from the deposit's pool to the
/// funding source.
#[then(
    regex = r"^the deposit refund's row names its TigerBeetle transfer of (\d+) paisa to the (self|third-party|trust) funding source$"
)]
async fn refund_row_names_its_transfer(world: &mut PbaWorld, amount: u128, source: String) {
    let refund = Uuid::parse_str(&refund_id(world)).expect("refund id is a UUID");
    let tb_transfer_id: String =
        sqlx::query_scalar("SELECT tb_transfer_id::text FROM transactions WHERE id = $1")
            .bind(refund)
            .fetch_one(db(world).await)
            .await
            .unwrap_or_else(|e| panic!("Failed to read the deposit refund's row: {e}"));
    let tb_transfer_id: u128 = tb_transfer_id
        .parse()
        .unwrap_or_else(|e| panic!("Bad tb_transfer_id {tb_transfer_id:?}: {e}"));
    assert_ne!(
        tb_transfer_id, 0,
        "the deposit refund's row names no transfer"
    );
    let transfers = tigerbeetle()
        .lookup_transfers(vec![tb_transfer_id])
        .await
        .unwrap_or_else(|e| panic!("TigerBeetle lookup failed: {e:?}"));
    let transfer = transfers
        .first()
        .unwrap_or_else(|| panic!("No TigerBeetle transfer {tb_transfer_id}"));
    assert_eq!(transfer.code(), DEPOSIT_REFUND_CODE, "transfer code");
    assert_eq!(transfer.amount(), amount, "transfer amount");
    assert_eq!(
        transfer.credit_account_id(),
        funding_source_tb_id(&source),
        "credited funding source"
    );
}

#[then(regex = r"^the (self|third-party|trust) funding source got (\d+) paisa back$")]
async fn funding_source_got_back(world: &mut PbaWorld, source: String, expected: u128) {
    let before = world
        .noted_funding_source_credits
        .expect("Note the funding source's refunds first");
    let now = funding_source_credits(&source).await;
    assert_eq!(now - before, expected, "{source} funding source credits");
}
