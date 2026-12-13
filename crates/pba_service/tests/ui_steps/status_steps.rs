//! Admin UI steps for account status and available balances.

use cucumber::{then, when};
use std::time::Duration;
use tokio::time::sleep;

use crate::UiWorld;

/// Path of the admin page of the PB or normal account under test.
fn account_page(world: &UiWorld, kind: &str) -> String {
    if kind == "PB" {
        format!(
            "/admin/accounts/{}",
            world.account_id.clone().expect("No PB account")
        )
    } else {
        format!(
            "/admin/normal-accounts/{}",
            world
                .last_normal_account_id
                .clone()
                .expect("No normal account")
        )
    }
}

async fn open_account_page(world: &mut UiWorld, kind: &str) -> String {
    let url = world.url(&account_page(world, kind));
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the account page");
    sleep(Duration::from_millis(400)).await;
    let page = world.ensure_page().await;
    page.content()
        .await
        .expect("Failed to read the account page")
}

/// The value of the first `data-<attr>="…"` attribute on the page.
fn data_attribute(content: &str, attr: &str) -> Option<String> {
    let marker = format!("data-{attr}=\"");
    let start = content.find(&marker)? + marker.len();
    let end = content[start..].find('"')?;
    Some(content[start..start + end].to_string())
}

/// The amount written in the element marked `data-available="<which>"`,
/// as shown ("30.00"), without the ₹ sign.
fn available_amount(content: &str, which: &str) -> Option<String> {
    let marker = format!("data-available=\"{which}\"");
    let at = content.find(&marker)?;
    let text = &content[at..];
    let text = &text[text.find('>')? + 1..];
    let text = &text[..text.find('<')?];
    let digits = text.find(|c: char| c.is_ascii_digit())?;
    Some(
        text[digits..]
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect(),
    )
}

/// Clicks a status button on the account page. `window.confirm` is replaced
/// first, so the dialog's message is recorded and answered with `accept`.
async fn click_status_button(world: &mut UiWorld, label: &str, kind: &str, accept: bool) {
    open_account_page(world, kind).await;
    // The script returns an object: a bare `null` comes back from the
    // browser as no value at all.
    let js = format!(
        r#"
        (() => {{
            let asked = null;
            window.confirm = (message) => {{ asked = message; return {accept}; }};
            const button = Array.from(document.querySelectorAll("form.status-form button"))
                .find(b => b.textContent.trim() === {label:?});
            if (!button) throw new Error("No status button labelled " + {label:?});
            button.click();
            return {{ asked }};
        }})()
        "#
    );
    let page = world.ensure_page().await;
    let result: serde_json::Value = page
        .evaluate(js)
        .await
        .expect("Failed to click the status button")
        .into_value()
        .expect("The click script returns the confirm message or null");
    world.last_confirm_message = result["asked"].as_str().map(str::to_string);
    sleep(Duration::from_millis(1000)).await;
}

#[when(
    regex = r#"^I click "([^"]*)" on the (PB|normal) account page and (accept|dismiss) the confirmation$"#
)]
async fn click_with_confirmation(world: &mut UiWorld, label: String, kind: String, answer: String) {
    click_status_button(world, &label, &kind, answer == "accept").await;
}

#[when(regex = r#"^I click "([^"]*)" on the (PB|normal) account page$"#)]
async fn click_without_confirmation(world: &mut UiWorld, label: String, kind: String) {
    click_status_button(world, &label, &kind, true).await;
}

#[then(regex = r#"^the confirmation asked "([^"]*)"$"#)]
async fn confirmation_asked(world: &mut UiWorld, expected: String) {
    let asked = world
        .last_confirm_message
        .as_deref()
        .expect("No confirmation was asked");
    assert!(asked.contains(&expected), "Confirmation was {asked:?}");
}

#[then("no confirmation was asked")]
async fn no_confirmation_asked(world: &mut UiWorld) {
    assert!(
        world.last_confirm_message.is_none(),
        "Unexpected confirmation {:?}",
        world.last_confirm_message
    );
}

/// Reads the page the last status button landed on, without reloading it.
#[then(regex = r#"^the page shows the status error "([^"]*)"$"#)]
async fn status_error_shown(world: &mut UiWorld, expected: String) {
    let page = world.ensure_page().await;
    let content = page.content().await.expect("Failed to read the page");
    let at = content
        .find("id=\"status-error\"")
        .unwrap_or_else(|| panic!("No status error on the page"));
    assert!(
        content[at..].contains(&expected),
        "Expected status error containing {expected:?}"
    );
}

#[then(regex = r#"^the (PB|normal) account page shows the status "([^"]*)"$"#)]
async fn page_shows_status(world: &mut UiWorld, kind: String, expected: String) {
    let content = open_account_page(world, &kind).await;
    assert_eq!(
        data_attribute(&content, "status").as_deref(),
        Some(expected.as_str()),
        "{kind} account page status"
    );
}

#[then(
    regex = r#"^the (PB|normal) account page shows available (self|others|total|balance) as "([^"]*)"$"#
)]
async fn page_shows_available(world: &mut UiWorld, kind: String, which: String, expected: String) {
    let content = open_account_page(world, &kind).await;
    assert_eq!(
        available_amount(&content, &which).as_deref(),
        Some(expected.as_str()),
        "{kind} account page available {which}"
    );
}

#[then("the withdrawal link should be visible")]
async fn withdrawal_link_visible(world: &mut UiWorld) {
    let page = world.ensure_page().await;
    let content = page.content().await.expect("Failed to read the page");
    assert!(
        content.contains("/withdrawal\" role=\"button\""),
        "Withdrawal link should be visible"
    );
}
