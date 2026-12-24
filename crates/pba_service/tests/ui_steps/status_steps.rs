//! Admin UI steps for available balances.

use cucumber::then;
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

/// The amount in the element marked `data-available="<which>"` on the
/// account's page, as shown ("30.00"), without the text before it.
async fn available_amount(world: &mut UiWorld, kind: &str, which: &str) -> String {
    let url = world.url(&account_page(world, kind));
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the account page");
    sleep(Duration::from_millis(400)).await;
    let page = world.ensure_page().await;
    let text = page
        .find_element(format!("[data-available=\"{which}\"]"))
        .await
        .unwrap_or_else(|_| panic!("No available {which} on the {kind} account page"))
        .inner_text()
        .await
        .expect("Failed to read the available amount")
        .unwrap_or_default();
    text.trim_start_matches(|c: char| !c.is_ascii_digit())
        .trim_end()
        .to_string()
}

#[then(
    regex = r#"^the (PB|normal) account page shows available (self|others|total|balance) as "([^"]*)"$"#
)]
async fn page_shows_available(world: &mut UiWorld, kind: String, which: String, expected: String) {
    assert_eq!(
        available_amount(world, &kind, &which).await,
        expected,
        "{kind} account page available {which}"
    );
}
