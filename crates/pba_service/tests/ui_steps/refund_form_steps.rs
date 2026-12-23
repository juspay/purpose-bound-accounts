//! The refund and reversal forms (deposit refund, payment refund, transfer
//! reversal): filled in past the browser's own checks, so the server's
//! checks answer, and what such a form shows again when it is refused.

use std::time::Duration;

use cucumber::{then, when};
use tokio::time::sleep;

use super::html::{attribute, input_tags, input_value};
use crate::{snippet, UiWorld};

/// How much of a page an assertion message shows.
const SNIPPET_CHARS: usize = 3000;

/// `value` as a JavaScript string literal.
fn js_string(value: &str) -> String {
    serde_json::to_string(value).expect("a string serialises")
}

/// Fills the open refund or reversal form: `amount` in paisa, past the
/// form's maximum; `description`; and `timeout` as typed, even when it isn't
/// a number (its field is made a text field first).
#[when(
    regex = r#"^I fill the refund form with amount (\d+), description "([^"]*)" and timeout "([^"]*)"$"#
)]
async fn fill_refund_form(world: &mut UiWorld, amount: u64, description: String, timeout: String) {
    let js = format!(
        r#"(() => {{
            const field = (name) => {{
                const input = document.querySelector("input[name='" + name + "']");
                if (!input) {{ throw new Error('No ' + name + ' field on the form'); }}
                return input;
            }};
            const amount = field('amount_paisa');
            amount.removeAttribute('max');
            amount.value = '{amount}';
            field('description').value = {description};
            const timeout = field('timeout_seconds');
            timeout.type = 'text';
            timeout.value = {timeout};
        }})()"#,
        description = js_string(&description),
        timeout = js_string(&timeout),
    );
    let page = world.ensure_page().await;
    page.evaluate(js)
        .await
        .expect("Failed to fill the refund form");
}

/// Submits the open refund or reversal form and waits for the page the
/// server answers with: the form again, with the error.
#[when("I submit the form, expecting a refusal")]
async fn submit_expecting_refusal(world: &mut UiWorld) {
    let page = world.ensure_page().await;
    page.find_element("button[type='submit']")
        .await
        .expect("No submit button on the form")
        .click()
        .await
        .expect("Failed to submit the form");
    sleep(Duration::from_millis(1000)).await;
}

#[then(regex = r#"^the reverse form shows an error containing "([^"]*)"$"#)]
async fn reverse_form_shows_error(world: &mut UiWorld, needle: String) {
    let page = world.ensure_page().await;
    let content = page.content().await.expect("Failed to read the page");
    assert!(
        content.contains("Reversal failed") && content.contains(&needle),
        "Expected a reverse form error containing {needle:?}. Page snippet: {}",
        snippet(&content, SNIPPET_CHARS)
    );
}

/// Whether the `mode` radio button with `value` is selected.
fn mode_selected(content: &str, value: &str) -> bool {
    input_tags(content, "mode")
        .iter()
        .find(|tag| attribute(tag, "value") == Some(value))
        .is_some_and(|tag| tag.contains(" checked"))
}

/// Reads the form the browser shows after a refused submit.
#[then(
    regex = r#"^the refund form keeps amount (\d+), description "([^"]*)", timeout "([^"]*)" and "Hold as pending" selected$"#
)]
async fn refund_form_keeps(
    world: &mut UiWorld,
    amount: String,
    description: String,
    timeout: String,
) {
    let page = world.ensure_page().await;
    let content = page.content().await.expect("Failed to read the page");
    let page_snippet = snippet(&content, SNIPPET_CHARS);
    assert_eq!(
        input_value(&content, "amount_paisa"),
        Some(amount.as_str()),
        "amount. Page snippet: {page_snippet}"
    );
    assert_eq!(
        input_value(&content, "description").unwrap_or_default(),
        description,
        "description. Page snippet: {page_snippet}"
    );
    assert_eq!(
        input_value(&content, "timeout_seconds").unwrap_or_default(),
        timeout,
        "timeout. Page snippet: {page_snippet}"
    );
    assert!(
        mode_selected(&content, "pending") && !mode_selected(&content, "settle"),
        "expected \"Hold as pending\" selected. Page snippet: {page_snippet}"
    );
}
