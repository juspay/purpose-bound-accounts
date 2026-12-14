//! Checks on the fields of a request that may place a hold: its timeout and
//! its description. Deposit refunds and withdrawals use them.

use crate::error::AppError;

/// The longest description a request takes, in characters, as for transfer
/// reversals.
pub const MAX_DESCRIPTION_CHARS: usize = 256;

/// The longest hold timeout, in seconds: the most the row's
/// `timeout_seconds` column (a Postgres `integer`) holds.
const MAX_TIMEOUT_SECONDS: i64 = i32::MAX as i64;

/// The timeout of the hold a request asks for: `None` when the money moves at
/// once, the request's `timeout_seconds` or `default_seconds` for a hold. A
/// timeout without `pending`, or outside 1 to `i32::MAX` seconds, is
/// `Validation`.
pub fn hold_timeout(
    pending: bool,
    timeout_seconds: Option<i64>,
    default_seconds: u32,
) -> Result<Option<u32>, AppError> {
    match (pending, timeout_seconds) {
        (false, None) => Ok(None),
        (false, Some(_)) => Err(AppError::Validation(
            "timeout_seconds is only valid when pending=true".into(),
        )),
        (true, None) => Ok(Some(default_seconds)),
        (true, Some(seconds)) => (1..=MAX_TIMEOUT_SECONDS)
            .contains(&seconds)
            .then_some(Some(seconds as u32))
            .ok_or_else(|| {
                AppError::Validation(format!(
                    "timeout_seconds must be between 1 and {MAX_TIMEOUT_SECONDS}"
                ))
            }),
    }
}

/// Refuses a description longer than `MAX_DESCRIPTION_CHARS` characters
/// (`Validation`).
pub fn check_description(description: Option<&str>) -> Result<(), AppError> {
    match description {
        Some(text) if text.chars().count() > MAX_DESCRIPTION_CHARS => Err(AppError::Validation(
            format!("description must be \u{2264} {MAX_DESCRIPTION_CHARS} chars"),
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The message of a `Validation` error, or a panic.
    fn validation_message<T: std::fmt::Debug>(result: Result<T, AppError>) -> String {
        match result {
            Err(AppError::Validation(message)) => message,
            other => panic!("expected Validation, got {other:?}"),
        }
    }

    #[test]
    fn a_hold_takes_the_timeout_it_names_or_the_default() {
        assert_eq!(hold_timeout(true, Some(30), 600).unwrap(), Some(30));
        assert_eq!(hold_timeout(true, Some(1), 600).unwrap(), Some(1));
        assert_eq!(
            hold_timeout(true, Some(i64::from(i32::MAX)), 600).unwrap(),
            Some(i32::MAX as u32)
        );
        assert_eq!(hold_timeout(true, None, 600).unwrap(), Some(600));
    }

    #[test]
    fn money_moved_at_once_has_no_timeout() {
        assert_eq!(hold_timeout(false, None, 600).unwrap(), None);
    }

    #[test]
    fn a_timeout_without_a_hold_is_refused() {
        let message = validation_message(hold_timeout(false, Some(60), 600));
        assert!(
            message.contains("only valid when pending=true"),
            "{message}"
        );
    }

    #[test]
    fn a_timeout_out_of_range_is_refused() {
        for timeout in [
            0,
            -1,
            i64::from(i32::MAX) + 1,
            i64::from(u32::MAX),
            i64::from(u32::MAX) + 1,
        ] {
            let message = validation_message(hold_timeout(true, Some(timeout), 600));
            assert!(
                message.contains("timeout_seconds must be between 1 and 2147483647"),
                "{timeout}: {message}"
            );
        }
    }

    #[test]
    fn a_description_of_up_to_256_characters_is_taken() {
        assert!(check_description(None).is_ok());
        assert!(check_description(Some("")).is_ok());
        // 256 characters of two bytes each: the limit counts characters.
        assert!(check_description(Some(&"é".repeat(256))).is_ok());
    }

    #[test]
    fn a_longer_description_is_refused() {
        let message = validation_message(check_description(Some(&"x".repeat(257))));
        assert!(message.contains("256"), "{message}");
    }
}
