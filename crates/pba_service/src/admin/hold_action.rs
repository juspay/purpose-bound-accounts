//! Post and void of a hold from an admin page (a transfer's or a
//! transaction's): the page the browser goes back to, and what that page
//! shows when the action fails.

use serde::Deserialize;
use uuid::Uuid;

use crate::error::AppError;
use crate::service::hold::HoldAction;

/// The longest `return_to` path accepted.
const MAX_RETURN_PATH: usize = 200;

/// Shown instead of the error's own text when a post or void fails on the
/// server: that text can name internals, and says nothing the operator can
/// act on.
pub const HOLD_ACTION_FAILED: &str =
    "The request failed on the server. Try again; if it keeps failing, see the service log.";

/// The form a Post or Void button sends.
#[derive(Deserialize, Default)]
pub struct HoldActionForm {
    /// The admin page the action was sent from, to go back to: the original
    /// transfer's page when a reversal listed there is posted or voided, the
    /// deposit's page when a refund listed there is.
    #[serde(default)]
    pub return_to: Option<String>,
}

/// `value`, if it is an admin page to send the browser back to: a relative
/// path under `/admin/`, made only of letters, digits, `-`, `_` and single
/// `/` separators. Anything else (another site, a scheme, `..`, a query) is
/// refused, and the caller falls back to its own page.
pub fn return_path(value: Option<&str>) -> Option<&str> {
    let path = value?;
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_');
    let valid = path.starts_with("/admin/")
        && path.len() <= MAX_RETURN_PATH
        && !path.contains("//")
        && path.chars().all(allowed);
    valid.then_some(path)
}

/// The transfer whose page `path` is (`/admin/transfers/{id}`), if it is one.
pub fn transfer_page(path: &str) -> Option<Uuid> {
    Uuid::parse_str(path.strip_prefix("/admin/transfers/")?).ok()
}

/// The transaction whose page `path` is (`/admin/transactions/{id}`), if it
/// is one.
pub fn transaction_page(path: &str) -> Option<Uuid> {
    Uuid::parse_str(path.strip_prefix("/admin/transactions/")?).ok()
}

/// What a transfer or transaction page shows when a post or void fails.
pub struct ActionFailure {
    /// `Post` or `Void`.
    pub action: &'static str,
    pub message: String,
}

/// Logs a failed post or void of the hold `hold_id` (a transfer or a
/// transaction) and returns what the page shows. A server failure (`InternalServerError`) is logged at `error` and
/// shown as `HOLD_ACTION_FAILED`; a refusal is logged at `warn` and shown
/// with its reason.
pub fn action_failure(action: HoldAction, hold_id: Uuid, err: &AppError) -> ActionFailure {
    let label = match action {
        HoldAction::Post => "Post",
        HoldAction::Void => "Void",
    };
    let message = if err.smithy_error_type() == "InternalServerError" {
        tracing::error!(hold_id = %hold_id, action = label, error = %err, "Hold action failed");
        HOLD_ACTION_FAILED.to_string()
    } else {
        tracing::warn!(hold_id = %hold_id, action = label, error = %err, "Hold action refused");
        err.to_string()
    };
    ActionFailure {
        action: label,
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRANSFER: &str = "0190b8a6-2f3c-7d4e-9a1b-2c3d4e5f6a7b";

    #[test]
    fn an_admin_page_is_a_return_path() {
        for path in [
            "/admin/transfers/0190b8a6-2f3c-7d4e-9a1b-2c3d4e5f6a7b",
            "/admin/normal-accounts/0190b8a6-2f3c-7d4e-9a1b-2c3d4e5f6a7b",
            "/admin/tb/pending",
        ] {
            assert_eq!(return_path(Some(path)), Some(path), "{path}");
        }
    }

    #[test]
    fn anything_but_a_plain_admin_path_is_refused() {
        let too_long = format!("/admin/{}", "a".repeat(MAX_RETURN_PATH));
        for path in [
            "",
            "/admin",
            "/health",
            "admin/transfers",
            "https://example.com/admin/transfers",
            "//example.com/admin/",
            "/admin//example.com",
            "/admin/../health",
            "/admin/transfers?x=1",
            "/admin/transfers#top",
            "/admin/trans fers",
            "/admin/transfers\\x",
            "/admin/transférs",
            too_long.as_str(),
        ] {
            assert_eq!(return_path(Some(path)), None, "{path:?}");
        }
        assert_eq!(return_path(None), None);
    }

    #[test]
    fn a_transfer_page_names_its_transfer() {
        let path = format!("/admin/transfers/{TRANSFER}");
        assert_eq!(
            transfer_page(&path),
            Some(Uuid::parse_str(TRANSFER).unwrap())
        );
        assert_eq!(transfer_page(&format!("{path}/reverse")), None);
        assert_eq!(transfer_page("/admin/normal-accounts/x"), None);
    }

    #[test]
    fn a_transaction_page_names_its_transaction() {
        let path = format!("/admin/transactions/{TRANSFER}");
        assert_eq!(
            transaction_page(&path),
            Some(Uuid::parse_str(TRANSFER).unwrap())
        );
        assert_eq!(transaction_page(&format!("{path}/post")), None);
        assert_eq!(
            transaction_page(&format!("/admin/transfers/{TRANSFER}")),
            None
        );
    }

    #[test]
    fn a_refusal_shows_its_reason() {
        let failure = action_failure(
            HoldAction::Post,
            Uuid::nil(),
            &AppError::TransactionNotPending("t-1".into()),
        );
        assert_eq!(failure.action, "Post");
        assert!(
            failure.message.contains("not in pending state"),
            "{}",
            failure.message
        );
    }

    #[test]
    fn a_server_failure_shows_the_generic_message() {
        let failure = action_failure(
            HoldAction::Void,
            Uuid::nil(),
            &AppError::DatabaseError("pool timed out: 10.0.0.7".into()),
        );
        assert_eq!(failure.action, "Void");
        assert_eq!(failure.message, HOLD_ACTION_FAILED);
    }
}
