use cucumber::then;

use crate::PbaWorld;

#[then(regex = r#"^the error message contains "([^"]*)"$"#)]
async fn error_message_contains(world: &mut PbaWorld, expected: String) {
    let err = world
        .last_error
        .as_ref()
        .expect("Expected an error but none was recorded");
    let message = err.message.as_deref().unwrap_or("");
    assert!(
        message.contains(&expected),
        "expected '{expected}' in error message {message:?}"
    );
}
