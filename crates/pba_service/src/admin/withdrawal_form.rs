//! What the PB and normal-account withdrawal forms share: their fields (the
//! amount, a gateway reference, "Hold as pending" with an optional timeout,
//! where the money goes, and the form's idempotency key), the values they
//! show, where the operator goes next, and the destination line of a
//! withdrawal's page.

use serde::Deserialize;

use super::form_key;
use crate::domain::destination::Destination;
use crate::domain::transaction::TransactionStatus;
use crate::error::AppError;
use crate::service::withdrawal_common::{NewWithdrawal, WithdrawalResult};

/// The fields both withdrawal forms post.
#[derive(Debug, Deserialize)]
pub struct WithdrawalForm {
    amount: u64,
    #[serde(default)]
    gateway_ref: Option<String>,
    /// `pending` places a hold; anything else withdraws at once.
    #[serde(default)]
    mode: Option<String>,
    // Strings, so an empty field reads as "not given" instead of failing to
    // parse; parsed in `to_new_withdrawal`.
    #[serde(default)]
    timeout_seconds: Option<String>,
    #[serde(default)]
    destination_ifsc: Option<String>,
    #[serde(default)]
    destination_account_masked: Option<String>,
    #[serde(default)]
    destination_vpa: Option<String>,
    /// The key of the form's rendering, so a resubmit replays the first
    /// withdrawal (`form_key`).
    #[serde(default)]
    idempotency_key: Option<String>,
}

impl WithdrawalForm {
    /// The withdrawal the form asks for. A timeout that isn't a whole number,
    /// or a bad destination, is a `ValidationError` naming the field, shown
    /// on the form; the service checks the timeout's range.
    pub fn to_new_withdrawal(&self) -> Result<NewWithdrawal<'_>, AppError> {
        let timeout_seconds = filled(&self.timeout_seconds)
            .map(|seconds| {
                seconds.parse::<i64>().map_err(|_| {
                    AppError::Validation(format!(
                        "timeout_seconds must be a whole number of seconds, got {seconds:?}"
                    ))
                })
            })
            .transpose()?;
        let destination = Destination::parse(
            self.destination_ifsc.as_deref(),
            self.destination_account_masked.as_deref(),
            self.destination_vpa.as_deref(),
        )
        .map_err(AppError::Validation)?;
        Ok(NewWithdrawal {
            amount: self.amount,
            pending: self.mode.as_deref() == Some("pending"),
            timeout_seconds,
            destination,
            gateway_ref: filled(&self.gateway_ref),
            idempotency_key: form_key::submitted(self.idempotency_key.as_deref()),
        })
    }

    /// What the operator entered, as the fields show it again on a refused
    /// form.
    pub fn values(&self) -> WithdrawalFormValues {
        let text = |value: &Option<String>| value.clone().unwrap_or_default();
        WithdrawalFormValues {
            amount: self.amount.to_string(),
            gateway_ref: text(&self.gateway_ref),
            pending: self.mode.as_deref() == Some("pending"),
            timeout_seconds: text(&self.timeout_seconds),
            destination_ifsc: text(&self.destination_ifsc),
            destination_account_masked: text(&self.destination_account_masked),
            destination_vpa: text(&self.destination_vpa),
        }
    }
}

/// What a withdrawal form's fields show: empty on a new form, which
/// withdraws at once; what was entered on a refused one, so a second submit
/// doesn't lose the hold, its timeout or the destination.
#[derive(Debug, Default)]
pub struct WithdrawalFormValues {
    pub amount: String,
    pub gateway_ref: String,
    /// "Hold as pending" is selected, not "Withdraw now".
    pub pending: bool,
    /// As typed: a refused form shows a timeout that isn't a number too.
    pub timeout_seconds: String,
    pub destination_ifsc: String,
    pub destination_account_masked: String,
    pub destination_vpa: String,
}

/// A form field the operator filled in, trimmed; `None` when left empty.
fn filled(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

/// Where the form sends the operator after a withdrawal (before the path
/// prefix): a hold opens its own page, where Post and Void are; a
/// withdrawal made at once returns to `account_page`.
pub fn next_page(result: &WithdrawalResult, account_page: &str) -> String {
    if result.status == TransactionStatus::Pending {
        format!("/admin/transactions/{}", result.withdrawal_id)
    } else {
        account_page.to_string()
    }
}

/// A withdrawal's destination on its transaction page: the parts it has,
/// joined, or "—".
pub fn destination_label(
    ifsc: Option<&str>,
    account_masked: Option<&str>,
    vpa: Option<&str>,
) -> String {
    let parts: Vec<&str> = [ifsc, account_masked, vpa].into_iter().flatten().collect();
    if parts.is_empty() {
        "—".to_string()
    } else {
        parts.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The form as the browser sends it with nothing but the amount filled.
    fn form() -> WithdrawalForm {
        WithdrawalForm {
            amount: 2500,
            gateway_ref: Some(String::new()),
            mode: Some("settle".into()),
            timeout_seconds: Some(String::new()),
            destination_ifsc: Some(String::new()),
            destination_account_masked: Some(String::new()),
            destination_vpa: Some(String::new()),
            idempotency_key: Some(String::new()),
        }
    }

    #[test]
    fn a_form_with_only_the_amount_withdraws_at_once() {
        let f = form();
        let w = f.to_new_withdrawal().unwrap();
        assert_eq!(
            (w.amount, w.pending, w.timeout_seconds),
            (2500, false, None)
        );
        assert!(w.destination.is_empty());
        assert_eq!((w.gateway_ref, w.idempotency_key), (None, None));
    }

    #[test]
    fn hold_as_pending_with_a_timeout_a_reference_a_destination_and_a_key() {
        let f = WithdrawalForm {
            mode: Some("pending".into()),
            timeout_seconds: Some(" 120 ".into()),
            gateway_ref: Some("payout-9".into()),
            destination_ifsc: Some("HDFC0001234".into()),
            destination_account_masked: Some("XXXXXX1234".into()),
            idempotency_key: Some("form-key-1".into()),
            ..form()
        };
        let w = f.to_new_withdrawal().unwrap();
        assert!(w.pending);
        assert_eq!(w.timeout_seconds, Some(120));
        assert_eq!(w.gateway_ref, Some("payout-9"));
        assert_eq!(w.destination.ifsc_str(), Some("HDFC0001234"));
        assert_eq!(w.idempotency_key, Some("form-key-1"));
    }

    #[test]
    fn a_timeout_that_is_not_a_number_is_refused() {
        let f = WithdrawalForm {
            mode: Some("pending".into()),
            timeout_seconds: Some("soon".into()),
            ..form()
        };
        assert!(matches!(
            f.to_new_withdrawal(),
            Err(AppError::Validation(message)) if message.contains("timeout_seconds")
        ));
    }

    #[test]
    fn a_malformed_destination_is_refused_and_named() {
        let f = WithdrawalForm {
            destination_vpa: Some("holder".into()),
            ..form()
        };
        assert!(matches!(
            f.to_new_withdrawal(),
            Err(AppError::Validation(message)) if message.contains("destination_vpa")
        ));
    }

    #[test]
    fn a_new_form_shows_empty_fields_and_withdraws_at_once() {
        let values = WithdrawalFormValues::default();
        assert_eq!(values.amount, "");
        assert!(!values.pending);
        assert_eq!(values.destination_vpa, "");
    }

    #[test]
    fn a_refused_form_keeps_what_was_entered() {
        let f = WithdrawalForm {
            mode: Some("pending".into()),
            timeout_seconds: Some("soon".into()),
            gateway_ref: Some("payout-9".into()),
            destination_ifsc: Some("HDFC1234".into()),
            destination_account_masked: Some("XXXXXX1234".into()),
            destination_vpa: Some("holder@okbank".into()),
            ..form()
        };
        let values = f.values();
        assert_eq!(values.amount, "2500");
        assert!(values.pending);
        assert_eq!(values.timeout_seconds, "soon");
        assert_eq!(values.gateway_ref, "payout-9");
        assert_eq!(values.destination_ifsc, "HDFC1234");
        assert_eq!(values.destination_account_masked, "XXXXXX1234");
        assert_eq!(values.destination_vpa, "holder@okbank");
    }

    fn result(status: TransactionStatus) -> WithdrawalResult {
        WithdrawalResult {
            withdrawal_id: uuid::Uuid::from_u128(7),
            account_id: uuid::Uuid::from_u128(1),
            amount: 2500,
            status,
            gateway_ref: None,
            destination_ifsc: None,
            destination_account_masked: None,
            destination_vpa: None,
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn a_hold_opens_its_own_page_and_a_withdrawal_made_at_once_returns_to_the_account() {
        assert_eq!(
            next_page(&result(TransactionStatus::Pending), "/admin/accounts/a"),
            "/admin/transactions/00000000-0000-0000-0000-000000000007"
        );
        assert_eq!(
            next_page(&result(TransactionStatus::Settled), "/admin/accounts/a"),
            "/admin/accounts/a"
        );
    }

    #[test]
    fn the_destination_line_joins_what_is_known() {
        assert_eq!(
            destination_label(Some("HDFC0001234"), Some("XXXXXX1234"), None),
            "HDFC0001234 · XXXXXX1234"
        );
        assert_eq!(
            destination_label(None, None, Some("holder@okbank")),
            "holder@okbank"
        );
        assert_eq!(destination_label(None, None, None), "—");
    }
}
