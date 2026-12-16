//! A money form sent twice, as a double click or a browser resubmit does:
//! the same rendered form, with the same values, posted two times. The form
//! carries one idempotency key per rendering, so the second post replays
//! the first.

use cucumber::when;

use crate::UiWorld;

/// Posts the open form matched by `form_selector` twice with `amount_paisa`
/// in its `amount_field`, one request after the other, and waits for both
/// answers.
async fn send_form_twice(
    world: &mut UiWorld,
    form_selector: &str,
    amount_field: &str,
    amount_paisa: u64,
) {
    let js = format!(
        r#"
        (async () => {{
            const selector = "{form_selector}";
            const form = document.querySelector(selector);
            if (!form) {{ throw new Error('Form not found: ' + selector); }}
            form.querySelector("input[name='{amount_field}']").value = '{amount_paisa}';
            const body = new URLSearchParams(new FormData(form)).toString();
            const headers = {{ 'Content-Type': 'application/x-www-form-urlencoded' }};
            const statuses = [];
            for (let i = 0; i < 2; i++) {{
                const response = await fetch(form.action, {{ method: 'POST', headers, body }});
                statuses.push(response.status);
            }}
            return statuses;
        }})()
        "#
    );
    let page = world.ensure_page().await;
    let statuses: Vec<u16> = page
        .evaluate(js)
        .await
        .unwrap_or_else(|e| panic!("Failed to send {form_selector} twice: {e}"))
        .into_value()
        .expect("The form submissions returned no statuses");
    assert_eq!(
        statuses,
        vec![200, 200],
        "Both submissions should answer with a page"
    );
}

#[when(regex = r"^I send the reverse form twice with amount (\d+)$")]
async fn send_reverse_form_twice(world: &mut UiWorld, amount_paisa: u64) {
    send_form_twice(
        world,
        "form[action$='/reverse']",
        "amount_paisa",
        amount_paisa,
    )
    .await;
}

#[when(regex = r"^I send the refund form twice with amount (\d+)$")]
async fn send_refund_form_twice(world: &mut UiWorld, amount_paisa: u64) {
    send_form_twice(
        world,
        "form[action$='/refund']",
        "amount_paisa",
        amount_paisa,
    )
    .await;
}

/// The PB form posts to `…/withdrawal`, the normal-account form to
/// `…/withdrawals`.
#[when(regex = r"^I send the withdrawal form twice with amount (\d+)$")]
async fn send_withdrawal_form_twice(world: &mut UiWorld, amount_paisa: u64) {
    let selector = "form[action$='/withdrawal'], form[action$='/withdrawals']";
    send_form_twice(world, selector, "amount", amount_paisa).await;
}
