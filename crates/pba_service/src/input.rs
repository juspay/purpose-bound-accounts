//! What the API and the admin forms share when they read the fields a
//! request carries.

/// A free-text field that was filled in, trimmed; `None` when absent or
/// blank.
pub fn filled(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filled_field_is_trimmed() {
        assert_eq!(filled(&Some("  savings ".into())), Some("savings"));
    }

    #[test]
    fn a_missing_empty_or_blank_field_is_none() {
        for value in [None, Some(String::new()), Some("   ".into())] {
            assert_eq!(filled(&value), None, "{value:?}");
        }
    }
}
