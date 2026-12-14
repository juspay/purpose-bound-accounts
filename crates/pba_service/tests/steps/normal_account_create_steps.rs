//! Steps for creating normal accounts with an idempotency key and a label.
//! They record the account (`last_normal_account_id`, keeping the one before
//! it in `previous_normal_account_id`) or the error.
//!
//! A normal-account idempotency key is unique across every normal account,
//! and a list by holder sees every account the holder has. So these steps
//! add the scenario run's tag to each key, and to each holder they list by,
//! that they are given (`scoped`): the same value within a scenario is the
//! same value, and a scenario run again against the same database starts
//! afresh.

use cucumber::{given, then, when};
use uuid::Uuid;

use super::hold_steps::db;
use crate::PbaWorld;

/// `value` made unique to this scenario run.
fn scoped(world: &PbaWorld, value: &str) -> String {
    format!("{value}-{}", world.run_tag)
}

/// A normal account as a create returned it: its id, label and status.
type Created = (String, Option<String>, String);

/// Records what a create step got back: the account id, its label and its
/// status, or the error.
fn record(world: &mut PbaWorld, result: Result<Created, crate::PbaError>) {
    match result {
        Ok((id, label, status)) => {
            world.previous_normal_account_id = world.last_normal_account_id.take();
            world.last_normal_account_id = Some(id);
            world.last_normal_label = label;
            world.last_normal_create_status = Some(status);
            world.last_error = None;
        }
        Err(err) => world.last_error = Some(err),
    }
}

async fn create_keyed(world: &mut PbaWorld, holder: &str, label: Option<String>, key: &str) {
    let key = scoped(world, key);
    let result = world
        .client
        .create_normal_account()
        .holder_id(holder)
        .set_label(label)
        .idempotency_key(key)
        .send()
        .await
        .map(|out| {
            (
                out.id().to_string(),
                out.label().map(str::to_string),
                out.status().to_string(),
            )
        })
        .map_err(|e| crate::pba_error(&e));
    record(world, result);
}

#[when(
    regex = r#"^I create a normal account for holder "([^"]*)" with idempotency key "([^"]*)"$"#
)]
async fn create_with_key(world: &mut PbaWorld, holder: String, key: String) {
    create_keyed(world, &holder, None, &key).await;
}

#[when(
    regex = r#"^I create a normal account for holder "([^"]*)" labelled "([^"]*)" with idempotency key "([^"]*)"$"#
)]
async fn create_labelled_with_key(
    world: &mut PbaWorld,
    holder: String,
    label: String,
    key: String,
) {
    create_keyed(world, &holder, Some(label), &key).await;
}

/// A create that wrote its row and stopped before TigerBeetle: the row
/// holds the key, and its TigerBeetle account (derived from the row id, as
/// the service derives it) doesn't exist.
#[given(
    regex = r#"^a normal account row for holder "([^"]*)" with idempotency key "([^"]*)" exists only in the database$"#
)]
async fn row_only_in_database(world: &mut PbaWorld, holder: String, key: String) {
    let id = Uuid::now_v7();
    let tb_account_id = u128::from_be_bytes(*id.as_bytes());
    sqlx::query(
        "INSERT INTO normal_accounts (id, holder_id, tb_account_id, idempotency_key) \
         VALUES ($1, $2, $3::numeric, $4)",
    )
    .bind(id)
    .bind(&holder)
    .bind(tb_account_id.to_string())
    .bind(scoped(world, &key))
    .execute(db(world).await)
    .await
    .unwrap_or_else(|e| panic!("Failed to insert the normal account row: {e}"));
    world.last_normal_account_id = Some(id.to_string());
}

/// Sends `count` creates for `holder` at once, all with `key`, and records
/// the account ids returned and the kinds of the errors. The last normal
/// account becomes the first one returned.
#[when(
    regex = r#"^(\d+) concurrent normal account creates for holder "([^"]*)" with idempotency key "([^"]*)" are attempted$"#
)]
async fn concurrent_creates_same_key(
    world: &mut PbaWorld,
    count: usize,
    holder: String,
    key: String,
) {
    let key = scoped(world, &key);
    let requests = (0..count).map(|_| {
        let client = world.client.clone();
        let (holder, key) = (holder.clone(), key.clone());
        async move {
            client
                .create_normal_account()
                .holder_id(holder)
                .idempotency_key(key)
                .send()
                .await
                .map(|out| out.id().to_string())
                .map_err(|e| crate::error_kind(&e))
        }
    });
    let results = futures::future::join_all(requests).await;
    let ids: Vec<String> = results.iter().filter_map(|r| r.clone().ok()).collect();
    let failures: Vec<String> = results.iter().filter_map(|r| r.clone().err()).collect();
    world.last_normal_account_id = ids.first().cloned();
    world.concurrent_successes = Some(ids.len());
    world.concurrent_failures = Some(failures.len());
    world.concurrent_normal_account_ids = Some(ids);
    world.concurrent_failure_kinds = Some(failures);
}

#[then("all concurrent normal account creates return one account")]
async fn concurrent_creates_return_one(world: &mut PbaWorld) {
    let ids = world
        .concurrent_normal_account_ids
        .as_ref()
        .expect("No concurrent normal account creates recorded");
    assert_eq!(
        world.concurrent_failures,
        Some(0),
        "failures: {:?}",
        world.concurrent_failure_kinds
    );
    assert!(
        ids.iter().all(|id| id == &ids[0]),
        "expected one normal account id, got {ids:?}"
    );
}

#[then("the normal account create returned the same account")]
async fn same_account(world: &mut PbaWorld) {
    assert!(
        world.last_error.is_none(),
        "the create failed: {:?}",
        world.last_error
    );
    let last = world
        .last_normal_account_id
        .as_deref()
        .expect("No account recorded");
    assert_eq!(
        world.previous_normal_account_id.as_deref(),
        Some(last),
        "the replay made a new account"
    );
}

#[then(regex = r#"^the normal account create returned status "([^"]*)"$"#)]
async fn create_returned_status(world: &mut PbaWorld, expected: String) {
    assert!(
        world.last_error.is_none(),
        "the create failed: {:?}",
        world.last_error
    );
    assert_eq!(
        world.last_normal_create_status.as_deref(),
        Some(expected.as_str())
    );
}

#[then(regex = r#"^the normal account label is "([^"]*)"$"#)]
async fn label_is(world: &mut PbaWorld, expected: String) {
    assert!(
        world.last_error.is_none(),
        "the create failed: {:?}",
        world.last_error
    );
    assert_eq!(world.last_normal_label.as_deref(), Some(expected.as_str()));
}

// ── Listing by holder ──

/// Creates `count` normal accounts for the holder `holder`, scoped to this
/// scenario run, so a list by that holder sees only them.
#[given(regex = r#"^(\d+) normal accounts? exists? for holder "([^"]*)"$"#)]
async fn accounts_exist_for_holder(world: &mut PbaWorld, count: usize, holder: String) {
    let holder = scoped(world, &holder);
    for _ in 0..count {
        world
            .client
            .create_normal_account()
            .holder_id(&holder)
            .send()
            .await
            .unwrap_or_else(|e| panic!("Failed to create a normal account for {holder}: {e:?}"));
    }
}

async fn list(world: &mut PbaWorld, holder: &str, offset: Option<i64>, limit: Option<i64>) {
    let result = world
        .client
        .list_normal_accounts()
        .holder_id(scoped(world, holder))
        .set_offset(offset)
        .set_limit(limit)
        .send()
        .await;
    match result {
        Ok(out) => {
            world.listed_normal_account_holders = Some(
                out.accounts()
                    .iter()
                    .map(|a| a.holder_id().to_string())
                    .collect(),
            );
            world.listed_normal_accounts_total = Some(out.total());
            world.last_error = None;
        }
        Err(e) => {
            world.listed_normal_account_holders = None;
            world.listed_normal_accounts_total = None;
            world.last_error = Some(crate::pba_error(&e));
        }
    }
}

#[when(regex = r#"^I list the normal accounts of holder "([^"]*)"$"#)]
async fn list_by_holder(world: &mut PbaWorld, holder: String) {
    list(world, &holder, None, None).await;
}

#[when(
    regex = r#"^I list the normal accounts of holder "([^"]*)" with offset (\d+) and limit (\d+)$"#
)]
async fn list_page_by_holder(world: &mut PbaWorld, holder: String, offset: i64, limit: i64) {
    list(world, &holder, Some(offset), Some(limit)).await;
}

#[then(regex = r"^the list shows (\d+) accounts? of (\d+)$")]
async fn list_shows(world: &mut PbaWorld, shown: usize, total: i64) {
    let holders = world
        .listed_normal_account_holders
        .as_ref()
        .unwrap_or_else(|| panic!("The list failed: {:?}", world.last_error));
    assert_eq!(holders.len(), shown, "{holders:?}");
    assert_eq!(world.listed_normal_accounts_total, Some(total));
}

#[then(regex = r#"^every listed account belongs to holder "([^"]*)"$"#)]
async fn every_listed_account_belongs_to(world: &mut PbaWorld, holder: String) {
    let holder = scoped(world, &holder);
    let holders = world
        .listed_normal_account_holders
        .as_ref()
        .expect("No list recorded");
    assert!(holders.iter().all(|h| *h == holder), "{holders:?}");
}
