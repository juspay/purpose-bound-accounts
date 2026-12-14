//! Normal-account requests: the create and the list query.

use serde::Deserialize;

use super::filled;
use crate::domain::banking::{AccountNumber, Ifsc};
use crate::domain::normal_account::NewNormalAccount;
use crate::error::AppError;

#[derive(Debug, Deserialize)]
pub struct CreateNormalAccountRequest {
    pub holder_id: String,
    pub origin_ifsc: Option<String>,
    pub origin_account_number: Option<String>,
    pub label: Option<String>,
    pub idempotency_key: Option<String>,
}

impl CreateNormalAccountRequest {
    /// The account this request asks for. A malformed origin is a
    /// `ValidationError`; a blank label counts as not given. The service
    /// checks the label's length and the key's.
    pub fn to_new_account(&self) -> Result<NewNormalAccount<'_>, AppError> {
        let origin_ifsc = self.origin_ifsc.as_deref().map(Ifsc::parse).transpose()?;
        let origin_account_number = self
            .origin_account_number
            .as_deref()
            .map(AccountNumber::parse)
            .transpose()?;
        Ok(NewNormalAccount {
            holder_id: &self.holder_id,
            origin_ifsc,
            origin_account_number,
            label: filled(&self.label),
            idempotency_key: self.idempotency_key.as_deref(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_normal_account_request_without_the_new_fields_has_no_key_and_no_label() {
        let req: CreateNormalAccountRequest =
            serde_json::from_str(r#"{"holder_id": "h-1"}"#).unwrap();
        let account = req.to_new_account().unwrap();
        assert_eq!(
            (account.holder_id, account.label, account.idempotency_key),
            ("h-1", None, None)
        );
        assert_eq!(account.origin_ifsc, None);
    }

    #[test]
    fn a_blank_label_counts_as_not_given() {
        let req: CreateNormalAccountRequest = serde_json::from_str(
            r#"{"holder_id": "h-1", "label": "  ", "idempotency_key": "k-1"}"#,
        )
        .unwrap();
        let account = req.to_new_account().unwrap();
        assert_eq!(
            (account.label, account.idempotency_key),
            (None, Some("k-1"))
        );
    }

    #[test]
    fn a_malformed_origin_ifsc_is_a_validation_error() {
        let req: CreateNormalAccountRequest =
            serde_json::from_str(r#"{"holder_id": "h-1", "origin_ifsc": "HDFC1234"}"#).unwrap();
        assert!(matches!(req.to_new_account(), Err(AppError::Validation(_))));
    }
}
