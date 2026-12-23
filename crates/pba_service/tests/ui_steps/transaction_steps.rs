use cucumber::{then, when};
use std::time::Duration;
use tokio::time::sleep;

use crate::UiWorld;

async fn current_page_content(world: &mut UiWorld) -> String {
    let page = world.ensure_page().await;
    page.content().await.expect("Failed to read page content")
}

/// Navigate to the all-transactions list and click the timestamp link of the
/// first row, which leads to /admin/transactions/{id}.
async fn open_first_transaction_detail(world: &mut UiWorld) {
    let url = world.url("/admin/transactions");
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to navigate to transactions list");
    sleep(Duration::from_millis(400)).await;

    let page = world.ensure_page().await;
    let js = r#"
        (() => {
            const links = Array.from(document.querySelectorAll("a[href*='/admin/transactions/']"));
            const detail = links.find(a => /\/admin\/transactions\/[0-9a-f-]{36}$/.test(a.getAttribute('href')));
            if (!detail) throw new Error('no detail link found on transactions list');
            detail.click();
        })();
    "#;
    page.evaluate(js)
        .await
        .expect("Failed to click first transaction detail link");
    sleep(Duration::from_millis(600)).await;
}

#[when("I view the most recent transaction's detail page")]
async fn when_view_most_recent_detail(world: &mut UiWorld) {
    open_first_transaction_detail(world).await;
}

#[then("the transaction detail should show the transaction ID")]
async fn then_show_transaction_id(world: &mut UiWorld) {
    let content = current_page_content(world).await;
    assert!(
        content.contains("Transaction ID:"),
        "expected `Transaction ID:` label on detail page, got snippet: {}",
        &content[..content.len().min(500)]
    );
}

#[then("the transaction detail should show the account ID")]
async fn then_show_account_id(world: &mut UiWorld) {
    let account_id = world
        .account_id
        .clone()
        .expect("No account ID on world for assertion");
    let content = current_page_content(world).await;
    assert!(
        content.contains(&account_id),
        "expected account ID `{}` on detail page",
        account_id
    );
}

#[then(regex = r#"^the transaction detail should show amount "([^"]*)"$"#)]
async fn then_show_amount(world: &mut UiWorld, expected: String) {
    let content = current_page_content(world).await;
    let needle = format!("₹{}", expected);
    assert!(
        content.contains(&needle),
        "expected amount `{}` on detail page",
        needle
    );
}

#[then(regex = r#"^the transaction detail should show type "([^"]*)"$"#)]
async fn then_show_type(world: &mut UiWorld, expected: String) {
    let content = current_page_content(world).await;
    let marker = "Type:</strong>";
    let idx = content
        .find(marker)
        .unwrap_or_else(|| panic!("`Type:` label not found on detail page"));
    let after = &content[idx + marker.len()..];
    let snippet = &after[..after.len().min(200)];
    assert!(
        snippet.contains(&expected),
        "expected type `{}` on detail page, after-Type snippet: {}",
        expected,
        snippet
    );
}

#[then(regex = r#"^the transaction detail should show gateway ref "([^"]*)"$"#)]
async fn then_show_gateway_ref(world: &mut UiWorld, expected: String) {
    let content = current_page_content(world).await;
    let marker = "Gateway Ref:</strong>";
    let idx = content
        .find(marker)
        .unwrap_or_else(|| panic!("`Gateway Ref:` label not found on detail page"));
    let after = &content[idx + marker.len()..];
    let snippet = &after[..after.len().min(200)];
    assert!(
        snippet.contains(&expected),
        "expected gateway ref `{}` after Gateway Ref label, got snippet: {}",
        expected,
        snippet
    );
}

#[cucumber::given(regex = r"^the account has a pending deposit of (\d+) in the self-pool$")]
async fn given_pending_self_deposit(world: &mut UiWorld, amount: i64) {
    let origin_ifsc = world.origin_ifsc.clone().expect("origin IFSC missing");
    let origin_acct = world
        .origin_account_number
        .clone()
        .expect("origin account number missing");
    crate::ui_steps::deposit_steps::create_pending_deposit_for_test(
        world,
        amount,
        &origin_ifsc,
        &origin_acct,
    )
    .await;
}

#[when("I view that pending deposit's detail page")]
async fn when_view_pending_deposit_detail(world: &mut UiWorld) {
    let deposit_id = world
        .last_deposit_id
        .clone()
        .expect("no pending deposit id on world");
    let url = world.url(&format!("/admin/transactions/{}", deposit_id));
    let page = world.ensure_page().await;
    page.goto(url)
        .await
        .expect("Failed to navigate to transaction detail");
    sleep(Duration::from_millis(500)).await;
}

#[when(regex = r"^I click the (Post|Void) button$")]
async fn when_click_post_or_void_button(world: &mut UiWorld, button: String) {
    let page = world.ensure_page().await;
    let js = format!(
        r#"
        (() => {{
            const form = document.querySelector("form[action$='/{action}']");
            if (!form) throw new Error('{button} form not found on detail page');
            form.submit();
        }})();
    "#,
        action = button.to_ascii_lowercase()
    );
    page.evaluate(js.as_str())
        .await
        .unwrap_or_else(|e| panic!("Failed to click {button}: {e:?}"));
    sleep(Duration::from_millis(800)).await;
}

#[then(regex = r#"^the transaction detail status should be "([^"]*)"$"#)]
async fn then_detail_status(world: &mut UiWorld, expected: String) {
    let content = current_page_content(world).await;
    let marker = "Status:</strong>";
    let idx = content
        .find(marker)
        .unwrap_or_else(|| panic!("`Status:` label not found on detail page"));
    let after = &content[idx + marker.len()..];
    if let Some(span_start) = after.find("<span") {
        let span = &after[span_start..];
        if let Some(gt) = span.find('>') {
            let inner = &span[gt + 1..];
            if let Some(end) = inner.find("</span>") {
                let actual = inner[..end].trim();
                assert_eq!(
                    actual, expected,
                    "transaction status mismatch on detail page"
                );
                return;
            }
        }
    }
    panic!("could not parse status from detail page snippet");
}

#[then("the Post button should not be visible")]
async fn then_post_not_visible(world: &mut UiWorld) {
    let content = current_page_content(world).await;
    assert!(
        !content.contains("/post\""),
        "did not expect Post form on this detail page; snippet: {}",
        &content[..content.len().min(400)]
    );
}

#[then("the Void button should not be visible")]
async fn then_void_not_visible(world: &mut UiWorld) {
    let content = current_page_content(world).await;
    assert!(
        !content.contains("/void\""),
        "did not expect Void form on this detail page; snippet: {}",
        &content[..content.len().min(400)]
    );
}
