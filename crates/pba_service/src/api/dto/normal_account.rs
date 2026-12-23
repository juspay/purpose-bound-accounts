//! Normal-account requests: the create and the list query.

use serde::{Deserialize, Serialize};

use super::NormalAccountResponse;
use crate::domain::banking::{AccountNumber, Ifsc};
use crate::domain::normal_account::NewNormalAccount;
use crate::error::AppError;
use crate::input::filled;

#[derive(Debug, Deserialize)]
pub struct CreateNormalAccountRequest {
    pub holder_id: String,
    pub origin_ifsc: Option<String>,
    pub origin_account_number: Option<String>,
    pub label: Option<String>,
    pub idempotency_key: Option<String>,
}

/// The account a request asks for. A malformed origin is a
/// `ValidationError`; a blank label counts as not given. The service checks
/// the label's length and the key's.
impl<'a> TryFrom<&'a CreateNormalAccountRequest> for NewNormalAccount<'a> {
    type Error = AppError;

    fn try_from(req: &'a CreateNormalAccountRequest) -> Result<Self, AppError> {
        let origin_ifsc = req.origin_ifsc.as_deref().map(Ifsc::parse).transpose()?;
        let origin_account_number = req
            .origin_account_number
            .as_deref()
            .map(AccountNumber::parse)
            .transpose()?;
        Ok(Self {
            holder_id: &req.holder_id,
            origin_ifsc,
            origin_account_number,
            label: filled(req.label.as_deref()),
            idempotency_key: req.idempotency_key.as_deref(),
        })
    }
}

/// How many normal accounts a list returns when the caller names no limit.
const DEFAULT_NORMAL_ACCOUNTS_LIMIT: i64 = 50;
/// The most normal accounts one page returns, as for the transaction lists.
const MAX_NORMAL_ACCOUNTS_LIMIT: i64 = 100;

/// `GET /normal-accounts` query: an optional holder and a page.
#[derive(Debug, Deserialize)]
pub struct ListNormalAccountsQuery {
    pub holder_id: Option<String>,
    pub offset: Option<i64>,
    pub limit: Option<i64>,
}

impl ListNormalAccountsQuery {
    /// The holder to filter on; a blank one filters nothing.
    pub fn holder(&self) -> Option<&str> {
        self.holder_id.as_deref().filter(|h| !h.is_empty())
    }

    /// The page: offset 0 and limit 50 unless given. The limit is read as 1
    /// to 100, as the transaction lists read theirs: 0 as 1, more than 100
    /// as 100. A negative offset or limit is a `ValidationError`.
    pub fn page(&self) -> Result<(i64, i64), AppError> {
        let offset = self.offset.unwrap_or(0);
        let limit = self.limit.unwrap_or(DEFAULT_NORMAL_ACCOUNTS_LIMIT);
        if offset < 0 || limit < 0 {
            return Err(AppError::Validation(
                "offset and limit must not be negative".to_string(),
            ));
        }
        Ok((offset, limit.clamp(1, MAX_NORMAL_ACCOUNTS_LIMIT)))
    }
}

#[derive(Debug, Serialize)]
pub struct ListNormalAccountsResponse {
    pub accounts: Vec<NormalAccountResponse>,
    pub total: i64,
    pub offset: i64,
    pub limit: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_normal_account_request_without_the_new_fields_has_no_key_and_no_label() {
        let req: CreateNormalAccountRequest =
            serde_json::from_str(r#"{"holder_id": "h-1"}"#).unwrap();
        let account = NewNormalAccount::try_from(&req).unwrap();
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
        let account = NewNormalAccount::try_from(&req).unwrap();
        assert_eq!(
            (account.label, account.idempotency_key),
            (None, Some("k-1"))
        );
    }

    #[test]
    fn a_malformed_origin_ifsc_is_a_validation_error() {
        let req: CreateNormalAccountRequest =
            serde_json::from_str(r#"{"holder_id": "h-1", "origin_ifsc": "HDFC1234"}"#).unwrap();
        assert!(matches!(
            NewNormalAccount::try_from(&req),
            Err(AppError::Validation(_))
        ));
    }

    #[test]
    fn a_normal_account_list_defaults_to_the_first_50_of_every_holder() {
        let q: ListNormalAccountsQuery = serde_json::from_str("{}").unwrap();
        assert_eq!(q.page().unwrap(), (0, 50));
        assert_eq!(q.holder(), None);
    }

    #[test]
    fn a_normal_account_list_returns_1_to_100_accounts_a_page() {
        for (limit, read_as) in [(0, 1), (1, 1), (100, 100), (101, 100), (i64::MAX, 100)] {
            let q = ListNormalAccountsQuery {
                holder_id: None,
                offset: Some(5),
                limit: Some(limit),
            };
            assert_eq!(q.page().unwrap(), (5, read_as), "limit {limit}");
        }
    }

    #[test]
    fn a_blank_holder_filters_nothing() {
        let q: ListNormalAccountsQuery = serde_json::from_str(r#"{"holder_id": ""}"#).unwrap();
        assert_eq!(q.holder(), None);
    }

    #[test]
    fn a_negative_offset_or_limit_is_a_validation_error() {
        for json in [r#"{"offset": -1}"#, r#"{"limit": -1}"#] {
            let q: ListNormalAccountsQuery = serde_json::from_str(json).unwrap();
            assert!(matches!(q.page(), Err(AppError::Validation(_))), "{json}");
        }
    }
}
