//! Admin UI steps for transfers from a PB account to a normal account.

use cucumber::{given, then, when};
use pba_client::types::PoolType;
use std::time::Duration;
use tokio::time::sleep;

use crate::UiWorld;

async fn current_page(world: &mut UiWorld) -> String {
    let page = world.ensure_page().await;
    page.content().await.expect("Failed to read the page")
}

/// The start of a page, for assertion messages.
fn snippet(content: &str) -> String {
    content.chars().take(2000).collect()
}

/// The text inside the element with `id="<id>"`.
fn text_of(content: &str, id: &str) -> Option<String> {
    let marker = format!("id=\"{id}\"");
    let after = &content[content.find(&marker)? + marker.len()..];
    let inner = &after[after.find('>')? + 1..];
    Some(inner[..inner.find('<')?].trim().to_string())
}

/// Runs `js` on the open page.
async fn run(world: &mut UiWorld, js: String, what: &str) {
    let page = world.ensure_page().await;
    page.evaluate(js)
        .await
        .unwrap_or_else(|e| panic!("Failed to {what}: {e:?}"));
}

/// Sets the open form's input `name` to `value`.
async fn fill(world: &mut UiWorld, name: &str, value: &str) {
    let js = format!(
        r#"(() => {{
            const input = document.querySelector("input[name='{name}']");
            if (!input) throw new Error('No {name} input on the form');
            input.value = {value:?};
        }})()"#
    );
    run(world, js, &format!("fill {name}")).await;
}

/// The value of the open form's input `name`.
async fn value_of(world: &mut UiWorld, name: &str) -> String {
    let js = format!(r#"document.querySelector("input[name='{name}']")?.value ?? null"#);
    let page = world.ensure_page().await;
    page.evaluate(js)
        .await
        .unwrap_or_else(|e| panic!("Failed to read {name}: {e:?}"))
        .into_value::<Option<String>>()
        .unwrap_or_else(|e| panic!("{name} is not text: {e:?}"))
        .unwrap_or_else(|| panic!("No {name} input on the form"))
}

/// A client of the service's API, with the key the API end-to-end tests
/// use.
fn api_client(world: &UiWorld) -> pba_client::Client {
    let config = pba_client::Config::builder()
        .endpoint_url(&world.base_url)
        .behavior_version_latest()
        .api_key(pba_client::config::Token::new("dGVzdDp0ZXN0", None))
        .build();
    pba_client::Client::from_conf(config)
}

/// Places a hold to transfer `amount` from the others pool of the PB account
/// to the normal account through the API, not the admin, and keeps the
/// transfer's id (its PB-side row).
#[given(
    regex = r"^a pending transfer of (\d+) paisa from the PB account's others pool to the normal account was made through the API$"
)]
async fn pending_transfer_through_api(world: &mut UiWorld, amount: i64) {
    let pb = world.account_id.clone().expect("No PB account");
    let normal = world
        .last_normal_account_id
        .clone()
        .expect("No normal account");
    let out = api_client(world)
        .transfer_from_pb_account()
        .account_id(pb)
        .destination_normal_account_id(normal)
        .pool(PoolType::OthersPool)
        .amount(amount)
        .pending(true)
        .send()
        .await
        .unwrap_or_else(|e| panic!("Failed to transfer through the API: {e:?}"));
    assert_eq!(out.status(), "pending", "{out:?}");
    world.api_pb_transfer_id = Some(out.transfer_id().to_string());
}

/// Opens the transaction page of the PB-side row of the transfer made
/// through the API, as an operator would from the PB account's history.
#[when("I open the transaction page of that transfer's PB-side row")]
async fn open_pb_side_row(world: &mut UiWorld) {
    let row = world
        .api_pb_transfer_id
        .clone()
        .expect("No transfer made through the API");
    let url = world.url(&format!("/admin/transactions/{row}"));
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the transaction page");
    sleep(Duration::from_millis(400)).await;
}

/// Follows the transaction page's "Open transfer" link. `I land on the
/// transfer detail page` then reads the transfer from the address.
#[when("I follow the Open transfer link")]
async fn follow_open_transfer(world: &mut UiWorld) {
    world.last_transfer_id = None;
    let page = world.ensure_page().await;
    page.find_element("a#open-transfer")
        .await
        .expect("No Open transfer link on the transaction page")
        .click()
        .await
        .expect("Failed to follow the Open transfer link");
    sleep(Duration::from_millis(1000)).await;
}

#[when("I open the transfer to a normal account form for the PB account")]
async fn open_form(world: &mut UiWorld) {
    let account_id = world.account_id.clone().expect("No PB account");
    let url = world.url(&format!("/admin/accounts/{account_id}/transfer"));
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the transfer form");
    sleep(Duration::from_millis(400)).await;
}

#[when(
    regex = r"^I fill the transfer to a normal account form with (\d+) paisa from the (self|others) pool$"
)]
async fn fill_form(world: &mut UiWorld, amount: u64, pool: String) {
    let destination = world
        .last_normal_account_id
        .clone()
        .expect("No normal account");
    fill(world, "destination_normal_account_id", &destination).await;
    fill(world, "amount", &amount.to_string()).await;
    let js = format!(
        r#"(() => {{
            const radio = document.querySelector("input[name='pool'][value='{pool}']");
            if (!radio) throw new Error('No {pool} pool on the form');
            radio.click();
        }})()"#
    );
    run(world, js, "pick the pool").await;
}

#[when(regex = r#"^I fill the transfer category with "([^"]*)"$"#)]
async fn fill_category(world: &mut UiWorld, category: String) {
    fill(world, "category", &category).await;
}

/// Submits the open form. A transfer lands on its page
/// (`I land on the transfer detail page`); a refused one stays on the form
/// with the error.
#[when("I submit the transfer to a normal account form")]
async fn submit_form(world: &mut UiWorld) {
    let page = world.ensure_page().await;
    page.find_element("form[action$='/transfer'] button[type='submit']")
        .await
        .expect("No submit button on the transfer form")
        .click()
        .await
        .expect("Failed to submit the transfer form");
    sleep(Duration::from_millis(1000)).await;
}

#[then(regex = r#"^the transfer to a normal account form shows an error containing "([^"]*)"$"#)]
async fn form_shows_error(world: &mut UiWorld, needle: String) {
    let content = current_page(world).await;
    assert!(
        content.contains("id=\"form-error\"") && content.contains(&needle),
        "Expected a form error containing {needle:?}. Page snippet: {}",
        snippet(&content)
    );
}

/// A refused form keeps what was entered: the amount and the category.
#[then(
    regex = r#"^the transfer to a normal account form still shows (\d+) paisa and category "([^"]*)"$"#
)]
async fn form_keeps_entered(world: &mut UiWorld, amount: u64, category: String) {
    assert_eq!(value_of(world, "amount").await, amount.to_string());
    assert_eq!(value_of(world, "category").await, category);
}

/// The open transfer page's "Back to account" button and its breadcrumb
/// lead to the PB account's page.
#[then("the transfer detail page leads back to the PB account")]
async fn transfer_page_leads_back_to_pb_account(world: &mut UiWorld) {
    let account_id = world.account_id.clone().expect("No PB account");
    let page = world.ensure_page().await;
    let hrefs = page
        .evaluate(
            r#"[document.getElementById('back-to-account')?.getAttribute('href') ?? '',
                document.querySelector('.breadcrumb a.mono')?.getAttribute('href') ?? '']"#,
        )
        .await
        .expect("Failed to read the page's links")
        .into_value::<Vec<String>>()
        .expect("Links are not text");
    let account_page = format!("/admin/accounts/{account_id}");
    for (link, href) in ["Back to account", "The breadcrumb"].iter().zip(&hrefs) {
        assert!(
            href.ends_with(&account_page),
            "{link} leads to {href:?}, not {account_page}"
        );
    }
}

#[then(regex = r#"^the transfer detail page shows category "([^"]*)"$"#)]
async fn transfer_page_shows_category(world: &mut UiWorld, expected: String) {
    let content = current_page(world).await;
    assert_eq!(
        text_of(&content, "transfer-category").as_deref(),
        Some(expected.as_str()),
        "Page snippet: {}",
        snippet(&content)
    );
}
