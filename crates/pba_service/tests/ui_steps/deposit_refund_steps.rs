//! Admin UI steps for deposit refunds: the Refund deposit button, the refund
//! form, and the refunds listed on a deposit's page. "That deposit" is the
//! scenario's last deposit (`I open the newest deposit of the PB account`).

use cucumber::{then, when};
use regex::Regex;
use std::time::Duration;
use tokio::time::sleep;

use crate::UiWorld;

fn that_deposit(world: &UiWorld) -> String {
    world
        .last_deposit_id
        .clone()
        .expect("No deposit recorded: open the deposit's page first")
}

/// The start of a page, for assertion messages. Cut by characters, so a
/// multi-byte character such as `₹` is never split.
fn snippet(content: &str) -> String {
    content.chars().take(2000).collect()
}

/// Opens `path` and returns the page's HTML.
async fn open(world: &mut UiWorld, path: &str) -> String {
    let url = world.url(path);
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .unwrap_or_else(|e| panic!("Failed to open {path}: {e:?}"));
    sleep(Duration::from_millis(400)).await;
    current_page(world).await
}

async fn current_page(world: &mut UiWorld) -> String {
    let page = world.ensure_page().await;
    page.content().await.expect("Failed to read the page")
}

/// The refunds listed on a deposit's page, oldest first.
fn listed_refunds(content: &str) -> Vec<String> {
    let re = Regex::new(r#"data-deposit-refund-id="([0-9a-f-]{36})""#).unwrap();
    re.captures_iter(content)
        .map(|c| c[1].to_string())
        .collect()
}

/// The text inside the element with `id="remaining-refundable"`.
fn remaining_refundable(content: &str) -> Option<String> {
    let marker = "id=\"remaining-refundable\"";
    let after = &content[content.find(marker)? + marker.len()..];
    let inner = &after[after.find('>')? + 1..];
    Some(inner[..inner.find('<')?].trim().to_string())
}

fn has_refund_button(content: &str) -> bool {
    Regex::new(r"/admin/accounts/[0-9a-f-]{36}/deposits/[0-9a-f-]{36}/refund")
        .unwrap()
        .is_match(content)
}

/// Opens the page of the newest row in the PB account's history (newest
/// first), which the scenario has just made, and records it as the last
/// deposit.
#[when("I open the newest deposit of the PB account")]
async fn open_newest_deposit(world: &mut UiWorld) {
    let account_id = world.account_id.clone().expect("No PB account");
    let history = open(world, &format!("/admin/accounts/{account_id}/transfers")).await;
    let re = Regex::new(r"/admin/transactions/([0-9a-f-]{36})").unwrap();
    let deposit_id = re
        .captures(&history)
        .map(|c| c[1].to_string())
        .unwrap_or_else(|| panic!("No row in the account's history: {}", snippet(&history)));
    world.last_deposit_id = Some(deposit_id.clone());
    open(world, &format!("/admin/transactions/{deposit_id}")).await;
}

#[when("I open the refund form for that deposit")]
async fn open_refund_form(world: &mut UiWorld) {
    let account_id = world.account_id.clone().expect("No PB account");
    let path = format!(
        "/admin/accounts/{account_id}/deposits/{}/refund",
        that_deposit(world)
    );
    open(world, &path).await;
}

#[when("I submit the deposit refund form")]
async fn submit_refund_form(world: &mut UiWorld) {
    let page = world.ensure_page().await;
    page.find_element("button[type='submit']")
        .await
        .expect("No submit button on the deposit refund form")
        .click()
        .await
        .expect("Failed to submit the deposit refund form");
    sleep(Duration::from_millis(1000)).await;
}

/// Opens the refund form, enters `amount` past the form's own maximum (so the
/// server's check is the one that refuses an over-amount) and submits it.
#[when(regex = r"^I refund (\d+) paisa of that deposit from the admin$")]
async fn refund_from_admin(world: &mut UiWorld, amount: u64) {
    open_refund_form(world).await;
    let js = format!(
        r#"(() => {{
            const input = document.querySelector("input[name='amount_paisa']");
            if (!input) throw new Error('No amount_paisa input on the deposit refund form');
            input.removeAttribute('max');
            input.value = '{amount}';
        }})()"#
    );
    let page = world.ensure_page().await;
    page.evaluate(js)
        .await
        .expect("Failed to enter the refund amount");
    submit_refund_form(world).await;
}

#[when("I open the newest refund of that deposit")]
async fn open_newest_refund(world: &mut UiWorld) {
    let path = format!("/admin/transactions/{}", that_deposit(world));
    let content = open(world, &path).await;
    let refund = listed_refunds(&content).pop().unwrap_or_else(|| {
        panic!(
            "No refunds listed on the deposit's page: {}",
            snippet(&content)
        )
    });
    open(world, &format!("/admin/transactions/{refund}")).await;
}

#[then(regex = r"^the deposit page lists (\d+) refunds?$")]
async fn deposit_page_lists(world: &mut UiWorld, expected: usize) {
    let path = format!("/admin/transactions/{}", that_deposit(world));
    let content = open(world, &path).await;
    assert_eq!(
        listed_refunds(&content).len(),
        expected,
        "Page snippet: {}",
        snippet(&content)
    );
}

/// Reads the page the browser is on: the deposit's page or its refund form.
#[then(regex = r"^the page shows ₹([0-9.]+) left to refund$")]
async fn page_shows_left_to_refund(world: &mut UiWorld, expected: String) {
    let content = current_page(world).await;
    assert_eq!(
        remaining_refundable(&content).as_deref(),
        Some(expected.as_str()),
        "Page snippet: {}",
        snippet(&content)
    );
}

#[then("the page shows a Refund deposit button")]
async fn refund_button_shown(world: &mut UiWorld) {
    let content = current_page(world).await;
    assert!(
        has_refund_button(&content),
        "Expected a Refund deposit button. Page snippet: {}",
        snippet(&content)
    );
}

#[then("the page does not show a Refund deposit button")]
async fn refund_button_hidden(world: &mut UiWorld) {
    let content = current_page(world).await;
    assert!(
        !has_refund_button(&content),
        "Expected no Refund deposit button. Page snippet: {}",
        snippet(&content)
    );
}

#[then("the deposit refund page says nothing is left to refund, in place of the form")]
async fn refund_page_says_nothing_left(world: &mut UiWorld) {
    let content = current_page(world).await;
    assert!(
        content.contains("id=\"nothing-left\""),
        "Expected the nothing-left notice. Page snippet: {}",
        snippet(&content)
    );
    assert!(
        !content.contains("name=\"amount_paisa\""),
        "Expected no refund form. Page snippet: {}",
        snippet(&content)
    );
}

/// The value of `attribute` on the first element that has it.
fn attribute_value(content: &str, attribute: &str) -> Option<String> {
    let marker = format!("{attribute}=\"");
    let after = &content[content.find(&marker)? + marker.len()..];
    Some(after[..after.find('"')?].to_string())
}

/// Runs `script` on the deposit's page, which the browser has open, and
/// waits for the page it leads to.
async fn act_on_listed_refund(world: &mut UiWorld, script: &str) {
    let page = world.ensure_page().await;
    page.evaluate(script.to_string())
        .await
        .expect("Failed to act on the listed deposit refund");
    sleep(Duration::from_millis(1200)).await;
}

/// Submits the Post form of the first pending refund listed on the deposit's
/// page, which the browser has open.
#[when("I post the pending refund listed on the deposit")]
async fn post_listed_refund(world: &mut UiWorld) {
    let script = r#"
        (() => {
            const row = document.querySelector("tr[data-deposit-refund-id][data-status='pending']");
            if (!row) { throw new Error('No pending deposit refund listed'); }
            const form = row.querySelector("form[action$='/post']");
            if (!form) { throw new Error('Post form missing'); }
            form.submit();
        })()
    "#;
    act_on_listed_refund(world, script).await;
}

/// Voids the first refund listed on the deposit's page from the page's
/// script, as a second tab would, then submits the page's stale Post form
/// for that refund.
#[when(
    "the listed pending deposit refund is voided behind the deposit's page, and I post it from that page"
)]
async fn void_behind_page_then_post(world: &mut UiWorld) {
    let script = r#"
        (async () => {
            const row = document.querySelector("tr[data-deposit-refund-id]");
            if (!row) { throw new Error('No deposit refund listed'); }
            const voidForm = row.querySelector("form[action$='/void']");
            const postForm = row.querySelector("form[action$='/post']");
            if (!voidForm || !postForm) { throw new Error('Post or Void form missing'); }
            const body = new URLSearchParams(new FormData(voidForm)).toString();
            const headers = { 'Content-Type': 'application/x-www-form-urlencoded' };
            const voided = await fetch(voidForm.action, { method: 'POST', headers, body });
            if (!voided.ok) { throw new Error('Void answered ' + voided.status); }
            postForm.submit();
        })()
    "#;
    act_on_listed_refund(world, script).await;
}

/// Reads the page the browser is on, without reloading it.
#[then("I am back on the deposit's page")]
async fn back_on_deposit_page(world: &mut UiWorld) {
    let deposit = that_deposit(world);
    let content = current_page(world).await;
    assert_eq!(
        attribute_value(&content, "data-transaction-id").as_deref(),
        Some(deposit.as_str()),
        "Expected the deposit's page. Page snippet: {}",
        snippet(&content)
    );
}

/// Reloads the deposit's page and reads the status of the first refund it
/// lists.
#[then(regex = r#"^the refund listed on the deposit is "([^"]*)"$"#)]
async fn listed_refund_status(world: &mut UiWorld, expected: String) {
    let path = format!("/admin/transactions/{}", that_deposit(world));
    let content = open(world, &path).await;
    let row = &content[content
        .find("data-deposit-refund-id=")
        .unwrap_or_else(|| panic!("No refund listed: {}", snippet(&content)))..];
    assert_eq!(
        attribute_value(row, "data-status").as_deref(),
        Some(expected.as_str()),
        "Listed refund status. Page snippet: {}",
        snippet(&content)
    );
}
