//! The `mode` field of the admin forms that move money now or behind a hold:
//! a radio button with the values `settle` and `pending`.

use serde::Deserialize;

/// What an admin form asks for: move the money now, or hold it as pending.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Hold the money as pending until it is posted or voided.
    Pending,
    /// Move the money now. A missing field, and any value but `pending`,
    /// means this.
    #[default]
    #[serde(other)]
    Settle,
}

impl Mode {
    /// "Hold as pending" is selected.
    pub fn is_pending(self) -> bool {
        self == Self::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Query;
    use axum::http::Uri;

    #[derive(Deserialize)]
    struct Form {
        #[serde(default)]
        mode: Mode,
    }

    /// The mode a form sent as `query` reads as.
    fn mode_of(query: &str) -> Mode {
        let uri: Uri = format!("/form?{query}").parse().unwrap();
        Query::<Form>::try_from_uri(&uri).unwrap().0.mode
    }

    #[test]
    fn only_the_pending_value_is_a_hold() {
        assert_eq!(mode_of("mode=pending"), Mode::Pending);
        for query in ["", "mode=", "mode=settle", "mode=Pending", "mode=later"] {
            assert_eq!(mode_of(query), Mode::Settle, "{query:?}");
        }
    }
}
