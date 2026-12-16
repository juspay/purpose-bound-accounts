//! Admin UI steps for the reversals listed on a transfer's page.

use cucumber::{then, when};
use std::time::Duration;
use tokio::time::sleep;

use crate::UiWorld;

/// The text inside the element with `id="remaining-reversible"`.
fn remaining_reversible(content: &str) -> Option<String> {
    let marker = "id=\"remaining-reversible\"";
    let after = &content[content.find(marker)? + marker.len()..];
    let inner = &after[after.find('>')? + 1..];
    Some(inner[..inner.find('<')?].trim().to_string())
}

#[then(regex = r"^the transfer detail page lists (\d+) reversals?$")]
async fn transfer_page_lists_reversals(world: &mut UiWorld, expected: usize) {
    let transfer_id = world.last_transfer_id.clone().expect("No transfer ID set");
    let url = world.url(&format!("/admin/transfers/{transfer_id}"));
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the transfer page");
    sleep(Duration::from_millis(400)).await;

    let page = world.ensure_page().await;
    let content = page
        .content()
        .await
        .expect("Failed to read the transfer page");
    let listed = content.matches("data-reversal-id=").count();
    assert_eq!(
        listed,
        expected,
        "Page snippet: {}",
        &content[..content.len().min(2000)]
    );
}

/// Reads the page the browser is on: the transfer page or the reverse form.
#[then(regex = r"^the page shows ₹([0-9.]+) left to reverse$")]
async fn page_shows_left_to_reverse(world: &mut UiWorld, expected: String) {
    let page = world.ensure_page().await;
    let content = page.content().await.expect("Failed to read the page");
    assert_eq!(
        remaining_reversible(&content).as_deref(),
        Some(expected.as_str()),
        "Page snippet: {}",
        &content[..content.len().min(2000)]
    );
}

/// `I submit the reverse form` keeps the original transfer's id in
/// `last_reversal_id` and points `last_transfer_id` at the new reversal.
#[when("I post the pending reversal listed on the original transfer")]
async fn post_listed_reversal(world: &mut UiWorld) {
    let original_id = world
        .last_reversal_id
        .clone()
        .expect("No original transfer ID (submit the reverse form first)");
    let url = world.url(&format!("/admin/transfers/{original_id}"));
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the original transfer page");
    sleep(Duration::from_millis(400)).await;

    let js = r#"
        const form = document.querySelector("tr[data-reversal-id] form[action$='/post']");
        if (form) { form.submit(); } else { throw new Error('Post form of the listed reversal not found'); }
    "#;
    let page = world.ensure_page().await;
    page.evaluate(js.to_string())
        .await
        .expect("Failed to post the listed reversal");
    sleep(Duration::from_millis(1200)).await;
}

/// The original transfer's id: `I submit the reverse form` keeps it in
/// `last_reversal_id`.
fn original_transfer_id(world: &UiWorld) -> String {
    world
        .last_reversal_id
        .clone()
        .expect("No original transfer ID (submit the reverse form first)")
}

/// The value of `attribute` on the first element that has it.
fn attribute_value(content: &str, attribute: &str) -> Option<String> {
    let marker = format!("{attribute}=\"");
    let after = &content[content.find(&marker)? + marker.len()..];
    Some(after[..after.find('"')?].to_string())
}

/// Opens the original transfer's page, posts a void of its listed pending
/// reversal from the page's script, as a second tab would, then submits the
/// page's stale Post form for that reversal.
#[when("the listed pending reversal is voided behind the original transfer's page, and I post it from that page")]
async fn void_behind_page_then_post(world: &mut UiWorld) {
    let url = world.url(&format!("/admin/transfers/{}", original_transfer_id(world)));
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the original transfer page");
    sleep(Duration::from_millis(400)).await;

    let js = r#"
        (async () => {
            const row = document.querySelector("tr[data-reversal-id]");
            if (!row) { throw new Error('No reversal listed'); }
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
    let page = world.ensure_page().await;
    page.evaluate(js.to_string())
        .await
        .expect("Failed to void and then post the listed reversal");
    sleep(Duration::from_millis(1200)).await;
}

/// Reads the page the browser is on, without reloading it.
#[then("I am back on the original transfer's page")]
async fn back_on_original_page(world: &mut UiWorld) {
    let original_id = original_transfer_id(world);
    let page = world.ensure_page().await;
    let content = page.content().await.expect("Failed to read the page");
    assert_eq!(
        attribute_value(&content, "data-transfer-id").as_deref(),
        Some(original_id.as_str()),
        "Expected the original transfer's page. Page snippet: {}",
        &content[..content.len().min(2000)]
    );
}

/// Reloads the original transfer's page and reads the status of the
/// reversal it lists.
#[then(regex = r#"^the reversal listed on the original transfer is "([^"]*)"$"#)]
async fn listed_reversal_status(world: &mut UiWorld, expected: String) {
    let url = world.url(&format!("/admin/transfers/{}", original_transfer_id(world)));
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the original transfer page");
    sleep(Duration::from_millis(400)).await;

    let page = world.ensure_page().await;
    let content = page.content().await.expect("Failed to read the page");
    let row = &content[content
        .find("data-reversal-id=")
        .expect("No reversal listed")..];
    assert_eq!(
        attribute_value(row, "data-status").as_deref(),
        Some(expected.as_str()),
        "Listed reversal status. Page snippet: {}",
        &content[..content.len().min(2000)]
    );
}

/// Reads the page the browser is on, without reloading it.
#[then(regex = r#"^the page shows the action error "([^"]*)" with "([^"]*)"$"#)]
async fn action_error_shown(world: &mut UiWorld, label: String, reason: String) {
    let page = world.ensure_page().await;
    let content = page.content().await.expect("Failed to read the page");
    let at = content
        .find("id=\"action-error\"")
        .unwrap_or_else(|| panic!("No action error on the page"));
    let error = &content[at..at + content[at..].find("</div>").unwrap_or(0)];
    assert!(
        error.contains(&label) && error.contains(&reason),
        "Expected an action error with {label:?} and {reason:?}, got: {error}"
    );
}

/// Reads the page the browser is on, without reloading it.
#[then("the reverse page says nothing is left to reverse, in place of the form")]
async fn reverse_page_says_nothing_left(world: &mut UiWorld) {
    let page = world.ensure_page().await;
    let content = page.content().await.expect("Failed to read the page");
    assert!(
        content.contains("id=\"nothing-left\""),
        "Expected the nothing-left notice. Page snippet: {}",
        &content[..content.len().min(2500)]
    );
    assert!(
        !content.contains("name=\"amount_paisa\""),
        "Expected no reverse form. Page snippet: {}",
        &content[..content.len().min(2500)]
    );
}
