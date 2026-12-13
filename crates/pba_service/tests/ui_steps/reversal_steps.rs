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
