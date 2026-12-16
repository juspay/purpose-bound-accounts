//! The refund and reversal forms (deposit refund, payment refund, transfer
//! reversal): filled in past the browser's own checks, so the server's
//! checks answer, and what such a form shows again when it is refused.

use std::time::Duration;

use cucumber::{then, when};
use tokio::time::sleep;

use crate::UiWorld;

/// The start of a page, for assertion messages. Cut by characters, so a
/// multi-byte character such as `₹` is never split.
fn snippet(content: &str) -> String {
    content.chars().take(3000).collect()
}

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
        snippet(&content)
    );
}

/// The `<input …>` tags of `content` named `name`, as the server rendered
/// them.
pub(super) fn input_tags<'a>(content: &'a str, name: &str) -> Vec<&'a str> {
    let marker = format!("name=\"{name}\"");
    content
        .match_indices("<input")
        .filter_map(|(start, _)| {
            let end = start + content[start..].find('>')? + 1;
            let tag = &content[start..end];
            tag.contains(&marker).then_some(tag)
        })
        .collect()
}

/// The value of `attribute` in the tag `tag`.
pub(super) fn attribute<'a>(tag: &'a str, attribute: &str) -> Option<&'a str> {
    let marker = format!(" {attribute}=\"");
    let after = &tag[tag.find(&marker)? + marker.len()..];
    Some(&after[..after.find('"')?])
}

/// The `value` of the only input named `name`.
pub(super) fn input_value<'a>(content: &'a str, name: &str) -> Option<&'a str> {
    match input_tags(content, name).as_slice() {
        [tag] => attribute(tag, "value"),
        _ => None,
    }
}

/// Whether the `mode` radio button with `value` is selected.
pub(super) fn mode_selected(content: &str, value: &str) -> bool {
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
    let page_snippet = snippet(&content);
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
