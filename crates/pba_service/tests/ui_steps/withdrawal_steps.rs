use cucumber::{then, when};
use std::time::Duration;
use tokio::time::sleep;

use super::html::{input_value, mode_selected};
use crate::common::AccountKind;
use crate::{snippet, UiWorld};

/// How much of a page an assertion message shows.
const SNIPPET_CHARS: usize = 2000;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Navigate to the withdrawal form, fill it, and submit.
/// Returns Ok(amount) if redirected (success), Err(kind) if stayed on form.
async fn do_withdrawal(world: &mut UiWorld, amount: i64) -> Result<i64, String> {
    let account_id = world
        .account_id
        .clone()
        .expect("No account ID for withdrawal");
    let withdrawal_url = world.url(&format!("/admin/accounts/{}/withdrawal", account_id));

    let page = world.ensure_page().await;
    page.goto(withdrawal_url)
        .await
        .expect("Failed to navigate to withdrawal page");
    sleep(Duration::from_millis(400)).await;

    let page = world.ensure_page().await;

    // Fill amount
    let amount_input = page
        .find_element("input[name='amount']")
        .await
        .expect("Could not find amount input");
    amount_input.click().await.expect("Failed to click amount");
    amount_input
        .type_str(&amount.to_string())
        .await
        .expect("Failed to type amount");

    // Submit
    let submit = page
        .find_element("button[type='submit']")
        .await
        .expect("Could not find submit button");
    submit.click().await.expect("Failed to click submit");

    let succeeded = world.wait_for_redirect("/withdrawal").await;

    if succeeded {
        Ok(amount)
    } else {
        // Parse the error message from page content
        let page = world.ensure_page().await;
        let content = page
            .content()
            .await
            .expect("Failed to get page content for error");
        let kind = classify_withdrawal_error(&content);
        Err(kind)
    }
}

fn classify_withdrawal_error(content: &str) -> String {
    // Extract just the error message from the form-error element for precise matching
    if let Some(pos) = content.find(r#"id="form-error""#) {
        let snippet = &content[pos..content.len().min(pos + 500)];
        let lower = snippet.to_lowercase();
        if lower.contains("not active") || lower.contains("accountnotactive") {
            return "account_not_active".to_string();
        }
        if lower.contains("insufficient") || lower.contains("exceeds") {
            return "insufficient_funds".to_string();
        }
    }
    // Fallback
    let lower = content.to_lowercase();
    if lower.contains("not active") {
        "account_not_active".to_string()
    } else {
        "insufficient_funds".to_string()
    }
}

// ---------------------------------------------------------------------------
// When
// ---------------------------------------------------------------------------

#[when(regex = r"^I withdraw (\d+)$")]
async fn when_withdraw(world: &mut UiWorld, amount: i64) {
    match do_withdrawal(world, amount).await {
        Ok(withdrawn) => {
            world.last_withdrawal_amount = Some(withdrawn);
            world.last_error = None;
        }
        Err(e) => panic!("Withdrawal failed unexpectedly: {}", e),
    }
}

#[when(regex = r"^I attempt to withdraw (\d+)$")]
async fn when_attempt_withdraw(world: &mut UiWorld, amount: i64) {
    match do_withdrawal(world, amount).await {
        Ok(withdrawn) => {
            world.last_withdrawal_amount = Some(withdrawn);
            world.last_error = None;
        }
        Err(kind) => {
            world.last_withdrawal_amount = None;
            world.last_error = Some(crate::PbaError { kind });
        }
    }
}

#[when(regex = r#"^I withdraw (\d+) from the admin UI with gateway ref "([^"]*)"$"#)]
async fn when_withdraw_with_gateway_ref(world: &mut UiWorld, amount: i64, gateway_ref: String) {
    let account_id = world
        .account_id
        .clone()
        .expect("No account ID for withdrawal");
    let url = world.url(&format!("/admin/accounts/{}/withdrawal", account_id));

    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to navigate to withdrawal page");
    sleep(Duration::from_millis(400)).await;

    let page = world.ensure_page().await;

    let amount_input = page
        .find_element("input[name='amount']")
        .await
        .expect("Could not find amount input");
    amount_input.click().await.expect("Failed to click amount");
    amount_input
        .type_str(&amount.to_string())
        .await
        .expect("Failed to type amount");

    let gw_input = page
        .find_element("input[name='gateway_ref']")
        .await
        .expect("Could not find gateway_ref input");
    gw_input.click().await.expect("Failed to click gateway_ref");
    gw_input
        .type_str(&gateway_ref)
        .await
        .expect("Failed to type gateway_ref");

    let submit = page
        .find_element("button[type='submit']")
        .await
        .expect("Could not find submit button");
    submit.click().await.expect("Failed to click submit");

    let succeeded = world.wait_for_redirect("/withdrawal").await;
    assert!(
        succeeded,
        "Withdrawal form did not redirect — likely a server error"
    );
    world.last_withdrawal_amount = Some(amount);
    world.last_error = None;
}

// ---------------------------------------------------------------------------
// Then
// ---------------------------------------------------------------------------

#[then(regex = r"^the withdrawal should succeed with amount (\d+)$")]
async fn then_withdrawal_succeed(world: &mut UiWorld, expected: i64) {
    let amount = world
        .last_withdrawal_amount
        .expect("No withdrawal amount recorded");
    assert_eq!(
        amount, expected,
        "Withdrawal amount mismatch: expected {} but got {}",
        expected, amount
    );
}

#[then("the withdrawal should be rejected as insufficient funds")]
async fn then_withdrawal_rejected_insufficient(world: &mut UiWorld) {
    let err = world
        .last_error
        .as_ref()
        .expect("Expected withdrawal to be rejected as insufficient funds, but no error recorded");
    assert_eq!(
        err.kind, "insufficient_funds",
        "Expected insufficient_funds but got: {}",
        err.kind
    );
}

#[then("the withdrawal should be rejected as account not active")]
async fn then_withdrawal_rejected_not_active(world: &mut UiWorld) {
    let err = world
        .last_error
        .as_ref()
        .expect("Expected withdrawal to be rejected as account not active, but no error recorded");
    assert_eq!(
        err.kind, "account_not_active",
        "Expected account_not_active but got: {}",
        err.kind
    );
}

// ---------------------------------------------------------------------------
// Holds and destinations on the withdrawal forms
// ---------------------------------------------------------------------------

async fn current_page(world: &mut UiWorld) -> String {
    let page = world.ensure_page().await;
    page.content().await.expect("Failed to read the page")
}

/// Sets the open form's input `name` to `value`.
async fn fill(world: &mut UiWorld, name: &str, value: &str) {
    let js = format!(
        r#"(() => {{
            const input = document.querySelector("input[name='{name}']");
            if (!input) throw new Error('No {name} input on the withdrawal form');
            input.value = {value};
        }})()"#,
        value = serde_json::to_string(value).expect("a string serialises"),
    );
    let page = world.ensure_page().await;
    page.evaluate(js)
        .await
        .unwrap_or_else(|e| panic!("Failed to fill {name}: {e:?}"));
}

#[when(regex = r"^I open the withdrawal form for the (PB|normal) account$")]
async fn open_withdrawal_form(world: &mut UiWorld, kind: AccountKind) {
    let path = match kind {
        AccountKind::Pb => {
            let account_id = world.account_id.clone().expect("No PB account");
            format!("/admin/accounts/{account_id}/withdrawal")
        }
        AccountKind::Normal => {
            let account_id = world
                .last_normal_account_id
                .clone()
                .expect("No normal account");
            format!("/admin/normal-accounts/{account_id}/withdrawal")
        }
    };
    let url = world.url(&path);
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to open the withdrawal form");
    sleep(Duration::from_millis(400)).await;
}

#[when(regex = r"^I fill the withdrawal form with (\d+) paisa$")]
async fn fill_withdrawal_amount(world: &mut UiWorld, amount: u64) {
    fill(world, "amount", &amount.to_string()).await;
}

#[when(regex = r#"^I fill the withdrawal timeout with "([^"]*)"$"#)]
async fn fill_withdrawal_timeout(world: &mut UiWorld, timeout: String) {
    fill(world, "timeout_seconds", &timeout).await;
}

#[when(regex = r#"^I fill the withdrawal destination with IFSC "([^"]*)" and account "([^"]*)"$"#)]
async fn fill_withdrawal_bank(world: &mut UiWorld, ifsc: String, account: String) {
    fill(world, "destination_ifsc", &ifsc).await;
    fill(world, "destination_account_masked", &account).await;
}

#[when(regex = r#"^I fill the withdrawal destination with VPA "([^"]*)"$"#)]
async fn fill_withdrawal_vpa(world: &mut UiWorld, vpa: String) {
    fill(world, "destination_vpa", &vpa).await;
}

/// Submits the open withdrawal form. A hold lands on its own transaction
/// page, a withdrawal made at once on the account page, and a refused one
/// stays on the form with the error.
#[when("I submit the withdrawal form")]
async fn submit_withdrawal_form(world: &mut UiWorld) {
    let page = world.ensure_page().await;
    page.find_element("button[type='submit']")
        .await
        .expect("No submit button on the withdrawal form")
        .click()
        .await
        .expect("Failed to submit the withdrawal form");
    sleep(Duration::from_millis(1000)).await;
}

#[then(regex = r#"^the withdrawal form shows an error containing "([^"]*)"$"#)]
async fn withdrawal_form_shows_error(world: &mut UiWorld, needle: String) {
    let content = current_page(world).await;
    assert!(
        content.contains("id=\"form-error\"") && content.contains(&needle),
        "Expected a withdrawal form error containing {needle:?}. Page snippet: {}",
        snippet(&content, SNIPPET_CHARS)
    );
}

/// Reads the withdrawal form the browser shows after a refused submit.
#[then(
    regex = r#"^the withdrawal form keeps amount (\d+), timeout "([^"]*)", IFSC "([^"]*)", account "([^"]*)" and "Hold as pending" selected$"#
)]
async fn withdrawal_form_keeps(
    world: &mut UiWorld,
    amount: String,
    timeout: String,
    ifsc: String,
    account: String,
) {
    let content = current_page(world).await;
    let page_snippet = snippet(&content, SNIPPET_CHARS);
    for (name, expected) in [
        ("amount", amount.as_str()),
        ("timeout_seconds", timeout.as_str()),
        ("destination_ifsc", ifsc.as_str()),
        ("destination_account_masked", account.as_str()),
    ] {
        assert_eq!(
            input_value(&content, name).unwrap_or_default(),
            expected,
            "{name}. Page snippet: {page_snippet}"
        );
    }
    assert!(
        mode_selected(&content, "pending") && !mode_selected(&content, "settle"),
        "expected \"Hold as pending\" selected. Page snippet: {page_snippet}"
    );
}

#[then(regex = r#"^the transaction detail should show destination "([^"]*)"$"#)]
async fn detail_shows_destination(world: &mut UiWorld, expected: String) {
    let content = current_page(world).await;
    let marker = "Destination:</strong>";
    let at = content.find(marker).unwrap_or_else(|| {
        panic!(
            "No Destination on the page: {}",
            snippet(&content, SNIPPET_CHARS)
        )
    });
    let after: String = content[at + marker.len()..].chars().take(200).collect();
    assert!(
        after.contains(&expected),
        "expected destination {expected:?}, after the label: {after}"
    );
}
