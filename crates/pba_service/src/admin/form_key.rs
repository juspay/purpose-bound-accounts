//! The idempotency key an admin money form carries. Each rendering of the
//! form gets a fresh key in a hidden field, so a double click or a browser
//! resubmit sends the same key again and replays the first request instead
//! of moving the money twice.

use uuid::Uuid;

/// A fresh key for one rendering of a form.
pub fn fresh() -> String {
    Uuid::new_v4().to_string()
}

/// The key a submitted form carries; a missing or blank field is none.
pub fn submitted(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|key| !key.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_rendering_gets_its_own_key() {
        assert_ne!(fresh(), fresh());
    }

    #[test]
    fn a_submitted_key_is_used_as_sent() {
        let key = fresh();
        assert_eq!(submitted(Some(&key)), Some(key.as_str()));
    }

    #[test]
    fn a_missing_or_blank_key_is_none() {
        assert_eq!(submitted(None), None);
        assert_eq!(submitted(Some("")), None);
        assert_eq!(submitted(Some("   ")), None);
    }
}
