//! Checks of transfers from a PB account's pool to a normal account: what
//! the last transfer step got back, the transfer's rows and transaction
//! lists, and the normal-account transfer routes that must refuse it.

use cucumber::{then, when};
use uuid::Uuid;

use super::hold_steps::db;
use super::pb_transfer_steps::{normal_id, pb_id, recorded};
use crate::{PbTransferSeen, PbaWorld};

/// The last transfer, after checking the last step didn't fail.
fn last_transfer(world: &PbaWorld) -> &PbTransferSeen {
    assert!(
        world.last_error.is_none(),
        "the transfer failed: {:?}",
        world.last_error
    );
    recorded(world)
}

/// The last transfer's correlation id.
fn correlation_id(world: &PbaWorld) -> Uuid {
    let correlation_id = &recorded(world).correlation_id;
    Uuid::parse_str(correlation_id)
        .unwrap_or_else(|e| panic!("Bad correlation id {correlation_id:?}: {e}"))
}

/// The id of the last transfer's row on `kind`'s side, read from the
/// database: the API returns only the PB-side row's id.
async fn leg_id(world: &mut PbaWorld, kind: &str) -> String {
    let correlation_id = correlation_id(world);
    let id: Uuid = sqlx::query_scalar(
        "SELECT id FROM transactions WHERE correlation_id = $1 AND account_kind = $2",
    )
    .bind(correlation_id)
    .bind(kind)
    .fetch_one(db(world).await)
    .await
    .unwrap_or_else(|e| panic!("No {kind}-side row for the transfer: {e}"));
    id.to_string()
}

/// Posts, voids or reverses the last transfer through the normal-account
/// transfer routes, by its normal-side row on the normal account.
#[when(
    regex = r"^I attempt to (post|void|reverse) the transfer to the normal account through the normal-account transfer endpoints$"
)]
async fn through_normal_routes(world: &mut PbaWorld, action: String) {
    let normal_row = leg_id(world, "normal").await;
    let client = world.client.clone();
    let normal = normal_id(world);
    let amount = recorded(world).amount;
    let error = match action.as_str() {
        "post" => client
            .post_normal_account_transfer()
            .account_id(normal)
            .transfer_id(normal_row)
            .send()
            .await
            .err()
            .map(|e| crate::pba_error(&e)),
        "void" => client
            .void_normal_account_transfer()
            .account_id(normal)
            .transfer_id(normal_row)
            .send()
            .await
            .err()
            .map(|e| crate::pba_error(&e)),
        "reverse" => client
            .reverse_normal_account_transfer()
            .account_id(normal)
            .transfer_id(normal_row)
            .amount(amount)
            .send()
            .await
            .err()
            .map(|e| crate::pba_error(&e)),
        other => panic!("Unknown action {other:?}"),
    };
    world.last_error = error;
}

/// Posts the last transfer through the normal-account transfer route by its
/// PB-side row, with the PB account's id in the path.
#[when(
    "I attempt to post the transfer to the normal account through the normal-account transfer endpoint on the PB account"
)]
async fn pb_row_through_normal_route(world: &mut PbaWorld) {
    let pb_row = recorded(world).id.clone();
    let result = world
        .client
        .post_normal_account_transfer()
        .account_id(pb_id(world))
        .transfer_id(pb_row)
        .send()
        .await;
    world.last_error = result.err().map(|e| crate::pba_error(&e));
}

#[then(regex = r#"^the transfer to the normal account is "([^"]*)"$"#)]
async fn transfer_is(world: &mut PbaWorld, expected: String) {
    let seen = last_transfer(world);
    assert!(!seen.id.is_empty(), "the transfer has no id: {seen:?}");
    assert_eq!(seen.status, expected, "{seen:?}");
}

#[then(regex = r"^the transfer to the normal account came from the (self|others) pool$")]
async fn transfer_came_from(world: &mut PbaWorld, pool: String) {
    assert_eq!(last_transfer(world).pool, pool);
}

#[then(regex = r#"^the transfer to the normal account has category "([^"]*)"$"#)]
async fn transfer_has_category(world: &mut PbaWorld, category: String) {
    assert_eq!(
        last_transfer(world).category.as_deref(),
        Some(category.as_str())
    );
}

#[then(regex = r#"^both legs of the transfer to the normal account have category "([^"]*)"$"#)]
async fn both_legs_have_category(world: &mut PbaWorld, category: String) {
    last_transfer(world);
    let correlation_id = correlation_id(world);
    let categories: Vec<Option<String>> =
        sqlx::query_scalar("SELECT category FROM transactions WHERE correlation_id = $1")
            .bind(correlation_id)
            .fetch_all(db(world).await)
            .await
            .unwrap_or_else(|e| panic!("Failed to read the transfer's rows: {e}"));
    assert_eq!(categories.len(), 2, "{categories:?}");
    assert!(
        categories
            .iter()
            .all(|c| c.as_deref() == Some(category.as_str())),
        "{categories:?}"
    );
}

/// Both legs record the TigerBeetle transfer, whether it was made at once
/// or as a hold.
#[then("both legs of the transfer to the normal account record its TigerBeetle transfer")]
async fn both_legs_record_tb_transfer(world: &mut PbaWorld) {
    last_transfer(world);
    let correlation_id = correlation_id(world);
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT tb_transfer_id::text FROM transactions WHERE correlation_id = $1",
    )
    .bind(correlation_id)
    .fetch_all(db(world).await)
    .await
    .unwrap_or_else(|e| panic!("Failed to read the transfer's rows: {e}"));
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert!(ids[0] != "0" && ids[0] == ids[1], "{ids:?}");
}

#[then("the replay returned the same transfer to the normal account")]
async fn replay_returned_same_transfer(world: &mut PbaWorld) {
    let last = last_transfer(world).id.clone();
    assert_eq!(
        world.previous_pb_transfer_id.as_deref(),
        Some(last.as_str()),
        "the replay made a new transfer"
    );
}

#[then(
    regex = r#"^the (PB|normal) account's transactions show the transfer to the normal account as (inbound|outbound) and "([^"]*)"$"#
)]
async fn transactions_show_transfer(
    world: &mut PbaWorld,
    kind: String,
    direction: String,
    status: String,
) {
    let correlation_id = last_transfer(world).correlation_id.clone();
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
        .find(|t| t.correlation_id() == Some(correlation_id.as_str()))
        .unwrap_or_else(|| panic!("The transfer {correlation_id} is not listed"));
    assert_eq!(row.r#type().as_str(), "transfer");
    assert_eq!(row.direction().as_str(), direction);
    assert_eq!(row.status().as_str(), status);
}
