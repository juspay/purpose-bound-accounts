//! What an operator entered in a refund or reversal form (deposit refund,
//! payment refund, transfer reversal). A form the service refuses comes back
//! with these values, so a second submit doesn't fall back to the whole
//! amount, refunded at once.

/// The values a refund or reversal form shows in its fields.
pub struct FormValues {
    /// The amount field, in paisa.
    pub amount_paisa: u64,
    pub description: String,
    /// Only the deposit refund form has this field.
    pub gateway_ref: String,
    /// "Hold as pending" is selected, not the mode that moves the money now.
    pub pending: bool,
    /// As typed: a refused form shows a timeout that isn't a number too.
    pub timeout_seconds: String,
}

impl FormValues {
    /// A new form: everything left, moved at once.
    pub fn new_form(remaining_paisa: u64) -> Self {
        Self {
            amount_paisa: remaining_paisa,
            description: String::new(),
            gateway_ref: String::new(),
            pending: false,
            timeout_seconds: String::new(),
        }
    }

    /// What the operator sent: the form's fields as they came.
    pub fn entered(
        amount_paisa: u64,
        description: Option<&str>,
        gateway_ref: Option<&str>,
        mode: Option<&str>,
        timeout_seconds: Option<&str>,
    ) -> Self {
        Self {
            amount_paisa,
            description: description.unwrap_or_default().to_string(),
            gateway_ref: gateway_ref.unwrap_or_default().to_string(),
            pending: mode == Some("pending"),
            timeout_seconds: timeout_seconds.unwrap_or_default().to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_form_offers_everything_left_refunded_at_once() {
        let values = FormValues::new_form(5000);
        assert_eq!(values.amount_paisa, 5000);
        assert!(!values.pending);
        assert_eq!(values.description, "");
        assert_eq!(values.gateway_ref, "");
        assert_eq!(values.timeout_seconds, "");
    }

    #[test]
    fn a_refused_form_keeps_what_was_entered() {
        let values = FormValues::entered(
            2000,
            Some("partial"),
            Some("gw-1"),
            Some("pending"),
            Some("90"),
        );
        assert_eq!(values.amount_paisa, 2000);
        assert!(values.pending);
        assert_eq!(values.description, "partial");
        assert_eq!(values.gateway_ref, "gw-1");
        assert_eq!(values.timeout_seconds, "90");
    }

    #[test]
    fn only_the_pending_mode_is_a_hold() {
        for mode in [None, Some("settle"), Some("")] {
            assert!(
                !FormValues::entered(1, None, None, mode, None).pending,
                "{mode:?}"
            );
        }
    }
}
