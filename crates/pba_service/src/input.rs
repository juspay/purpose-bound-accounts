//! What the API and the admin forms share when they read the fields a
//! request carries.

use crate::error::AppError;

/// The longest idempotency key a request takes, in characters: as long as
/// the `normal_accounts.idempotency_key` column holds.
pub const MAX_IDEMPOTENCY_KEY_CHARS: usize = 255;

/// Refuses an idempotency key that is empty or longer than
/// `MAX_IDEMPOTENCY_KEY_CHARS` characters; the message names the field. A
/// request without a key passes.
pub fn check_idempotency_key(key: Option<&str>) -> Result<(), String> {
    match key {
        Some(key) if key.is_empty() || key.chars().count() > MAX_IDEMPOTENCY_KEY_CHARS => Err(
            format!("idempotency_key must be 1 to {MAX_IDEMPOTENCY_KEY_CHARS} characters"),
        ),
        _ => Ok(()),
    }
}

/// A free-text field that was filled in, trimmed; `None` when absent or
/// blank.
pub fn filled(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

/// A hold timeout typed in a form field, in seconds: `None` when left
/// blank; a `ValidationError` naming the field when it isn't a whole number.
/// `Settlement::try_new` checks the range.
pub fn typed_timeout_seconds(value: Option<&str>) -> Result<Option<i64>, AppError> {
    filled(value)
        .map(|seconds| {
            seconds.parse::<i64>().map_err(|_| {
                AppError::Validation(format!(
                    "timeout_seconds must be a whole number of seconds, got {seconds:?}"
                ))
            })
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_idempotency_key_is_1_to_255_characters() {
        // Two-byte characters: the limit counts characters, not bytes.
        let longest = "é".repeat(255);
        assert_eq!(check_idempotency_key(Some(&longest)), Ok(()));
        assert_eq!(check_idempotency_key(Some("k")), Ok(()));
        let too_long = "k".repeat(256);
        for key in ["", too_long.as_str()] {
            let message = check_idempotency_key(Some(key)).unwrap_err();
            assert!(
                message.contains("idempotency_key") && message.contains("255"),
                "{message}"
            );
        }
    }

    #[test]
    fn no_idempotency_key_passes() {
        assert_eq!(check_idempotency_key(None), Ok(()));
    }

    #[test]
    fn a_filled_field_is_trimmed() {
        assert_eq!(filled(Some("  savings ")), Some("savings"));
    }

    #[test]
    fn a_typed_timeout_is_a_whole_number_or_blank() {
        assert_eq!(typed_timeout_seconds(Some(" 120 ")).unwrap(), Some(120));
        assert_eq!(typed_timeout_seconds(Some(" ")).unwrap(), None);
        assert!(matches!(
            typed_timeout_seconds(Some("soon")),
            Err(AppError::Validation(message)) if message.contains("timeout_seconds")
        ));
    }

    #[test]
    fn a_missing_empty_or_blank_field_is_none() {
        for value in [None, Some(""), Some("   ")] {
            assert_eq!(filled(value), None, "{value:?}");
        }
    }
}
