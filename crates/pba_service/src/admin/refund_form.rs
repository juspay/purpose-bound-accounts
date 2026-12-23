//! What an operator entered in a refund or reversal form (deposit refund,
//! payment refund, transfer reversal). A form the service refuses comes back
//! with these values, so a second submit doesn't fall back to the whole
//! amount, refunded at once. Each form turns into these values with `From`,
//! next to the form's own type.

use super::form_mode::Mode;

/// The values a refund or reversal form shows in its fields.
pub struct FormValues {
    /// The amount field, in paisa.
    pub amount_paisa: u64,
    pub description: String,
    /// Only the deposit refund form has this field.
    pub gateway_ref: String,
    pub mode: Mode,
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
            mode: Mode::Settle,
            timeout_seconds: String::new(),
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
        assert_eq!(values.mode, Mode::Settle);
        assert_eq!(values.description, "");
        assert_eq!(values.gateway_ref, "");
        assert_eq!(values.timeout_seconds, "");
    }
}
