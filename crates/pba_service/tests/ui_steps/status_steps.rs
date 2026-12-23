//! Admin UI steps for account status and available balances.

use chromiumoxide::Element;
use cucumber::{then, when};
use std::time::Duration;
use tokio::time::sleep;

use crate::common::AccountKind;
use crate::UiWorld;

impl AccountKind {
    /// Path of the admin page of the scenario's account of this kind.
    fn page(self, world: &UiWorld) -> String {
        match self {
            Self::Pb => format!(
                "/admin/accounts/{}",
                world.account_id.clone().expect("No PB account")
            ),
            Self::Normal => format!(
                "/admin/normal-accounts/{}",
                world
                    .last_normal_account_id
                    .clone()
                    .expect("No normal account")
            ),
        }
    }
}

async fn open_account_page(world: &mut UiWorld, kind: AccountKind) {
    let url = world.url(&kind.page(world));
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the account page");
    sleep(Duration::from_millis(400)).await;
}

/// The element `selector` finds on the page the browser shows now.
async fn element(world: &mut UiWorld, selector: &str) -> Element {
    world
        .ensure_page()
        .await
        .find_element(selector)
        .await
        .unwrap_or_else(|_| panic!("Nothing on the page matches {selector}"))
}

/// The text the element `selector` shows.
async fn element_text(world: &mut UiWorld, selector: &str) -> String {
    element(world, selector)
        .await
        .inner_text()
        .await
        .unwrap_or_else(|e| panic!("Failed to read {selector}: {e}"))
        .unwrap_or_default()
}

/// Clicks a status button on the account page. `window.confirm` is replaced
/// first, so the dialog's message is recorded and answered with `accept`.
async fn click_status_button(world: &mut UiWorld, label: &str, kind: AccountKind, accept: bool) {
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
async fn click_with_confirmation(
    world: &mut UiWorld,
    label: String,
    kind: AccountKind,
    answer: String,
) {
    click_status_button(world, &label, kind, answer == "accept").await;
}

#[when(regex = r#"^I click "([^"]*)" on the (PB|normal) account page$"#)]
async fn click_without_confirmation(world: &mut UiWorld, label: String, kind: AccountKind) {
    click_status_button(world, &label, kind, true).await;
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
    let error = element_text(world, "#status-error").await;
    assert!(
        error.contains(&expected),
        "Expected status error containing {expected:?}, got {error:?}"
    );
}

#[then(regex = r#"^the (PB|normal) account page shows the status "([^"]*)"$"#)]
async fn page_shows_status(world: &mut UiWorld, kind: AccountKind, expected: String) {
    open_account_page(world, kind).await;
    let status = element(world, "[data-status]")
        .await
        .attribute("data-status")
        .await
        .expect("Failed to read the status")
        .unwrap_or_default();
    assert_eq!(status, expected, "{kind} account page status");
}

/// The amount in the element marked `data-available="<which>"`, as shown
/// ("30.00"), without the text before it.
#[then(
    regex = r#"^the (PB|normal) account page shows available (self|others|total|balance) as "([^"]*)"$"#
)]
async fn page_shows_available(
    world: &mut UiWorld,
    kind: AccountKind,
    which: String,
    expected: String,
) {
    open_account_page(world, kind).await;
    let text = element_text(world, &format!("[data-available=\"{which}\"]")).await;
    let amount = text
        .trim_start_matches(|c: char| !c.is_ascii_digit())
        .trim_end();
    assert_eq!(amount, expected, "{kind} account page available {which}");
}

#[then("the withdrawal link should be visible")]
async fn withdrawal_link_visible(world: &mut UiWorld) {
    let page = world.ensure_page().await;
    assert!(
        page.find_element("a[href$='/withdrawal'][role='button']")
            .await
            .is_ok(),
        "Withdrawal link should be visible"
    );
}
