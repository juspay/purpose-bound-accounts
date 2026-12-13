//! What an admin account page shows when a status change fails.

use uuid::Uuid;

use crate::error::AppError;

/// Shown instead of the error's own text when a status change fails on the
/// server: that text can name internals, and says nothing the operator can
/// act on.
pub const STATUS_CHANGE_FAILED: &str =
    "The status change failed on the server. Try again; if it keeps failing, see the service log.";

/// Logs a failed status change and returns the message for the account
/// page. A server failure (`InternalServerError`) is logged at `error` and
/// shown as `STATUS_CHANGE_FAILED`; a refusal is logged at `warn` and shown
/// with its reason.
pub fn status_change_message(account_id: Uuid, err: &AppError) -> String {
    if err.smithy_error_type() == "InternalServerError" {
        tracing::error!(account_id = %account_id, error = %err, "Status change failed");
        STATUS_CHANGE_FAILED.to_string()
    } else {
        tracing::warn!(account_id = %account_id, error = %err, "Status change refused");
        err.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_failure_shows_the_generic_message() {
        for err in [
            AppError::DatabaseError("pool timed out: 10.0.0.7".into()),
            AppError::TigerBeetleError("close_accounts got no answer".into()),
            AppError::StatusChangeInProgress,
        ] {
            assert_eq!(
                status_change_message(Uuid::nil(), &err),
                STATUS_CHANGE_FAILED,
                "{err:?}"
            );
        }
    }

    #[test]
    fn a_refusal_shows_its_reason() {
        let message =
            status_change_message(Uuid::nil(), &AppError::AccountNotEmpty { posted: 500 });
        assert!(message.contains("still holds 500"), "{message}");
    }
}
