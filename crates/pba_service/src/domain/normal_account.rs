use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use crate::domain::account::{AccountStatus, Operation};
use crate::domain::banking::{AccountNumber, Ifsc};
use crate::error::AppError;
use crate::input::check_idempotency_key;

#[derive(Debug, Clone, Serialize)]
pub struct NormalAccount {
    pub id: Uuid,
    pub holder_id: String,
    pub origin_ifsc: Option<Ifsc>,
    pub origin_account_number: Option<AccountNumber>,
    pub vpa: Option<String>,
    pub virtual_ifsc: Option<Ifsc>,
    pub virtual_account_number: Option<AccountNumber>,
    pub tb_account_id: u128,
    pub kyc_tier: String,
    pub status: AccountStatus,
    /// Free text the caller gave at create; PBA never interprets it.
    pub label: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl NormalAccount {
    /// `Ok` when the account's status allows `operation`; otherwise
    /// `NormalAccountNotActive`, naming the status and what it refuses.
    pub fn check_status_for(&self, operation: Operation) -> Result<(), AppError> {
        self.status
            .check(self.id, operation)
            .map_err(AppError::NormalAccountNotActive)
    }
}

/// Deterministic u128 ID derivation from UUID for the single TigerBeetle
/// account behind a normal account. Same byte layout as `tb_self_id`; collisions
/// across UUIDs are bounded by UUID v4 collision probability (~ 2^-122).
pub fn tb_normal_id(account_id: Uuid) -> u128 {
    u128::from_be_bytes(*account_id.as_bytes())
}

/// The longest label accepted, in characters, as for descriptions.
const MAX_LABEL_CHARS: usize = 256;
/// The longest holder id the `holder_id` column holds, in characters.
const MAX_HOLDER_ID_CHARS: usize = 255;

/// A normal account a caller asks for.
#[derive(Debug, Clone, Default)]
pub struct NewNormalAccount<'a> {
    pub holder_id: &'a str,
    pub origin_ifsc: Option<Ifsc>,
    pub origin_account_number: Option<AccountNumber>,
    /// Free text stored with the account; PBA never interprets it.
    pub label: Option<&'a str>,
    /// Makes the create safe to retry: the same key returns the account it
    /// made.
    pub idempotency_key: Option<&'a str>,
}

impl NewNormalAccount<'_> {
    /// Checks the holder id (1 to 255 characters, not blank) and the
    /// free-text fields; the message names the field at fault.
    pub fn validate(&self) -> Result<(), String> {
        if self.holder_id.trim().is_empty() || self.holder_id.chars().count() > MAX_HOLDER_ID_CHARS
        {
            return Err(format!(
                "holder_id must be 1 to {MAX_HOLDER_ID_CHARS} characters and not blank"
            ));
        }
        if self
            .label
            .is_some_and(|l| l.chars().count() > MAX_LABEL_CHARS)
        {
            return Err(format!(
                "label must be at most {MAX_LABEL_CHARS} characters"
            ));
        }
        check_idempotency_key(self.idempotency_key)
    }

    /// The first field in which `account`, made earlier with the same
    /// idempotency key, differs from this request; `None` when it is the
    /// same request.
    pub fn first_difference(&self, account: &NormalAccount) -> Option<&'static str> {
        if account.holder_id != self.holder_id {
            Some("holder_id")
        } else if account.origin_ifsc != self.origin_ifsc {
            Some("origin_ifsc")
        } else if account.origin_account_number != self.origin_account_number {
            Some("origin_account_number")
        } else if account.label.as_deref() != self.label {
            Some("label")
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> NormalAccount {
        NormalAccount {
            id: Uuid::from_u128(1),
            holder_id: "holder-1".into(),
            origin_ifsc: Some(Ifsc::parse("HDFC0001234").unwrap()),
            origin_account_number: Some(AccountNumber::parse("1234567890").unwrap()),
            vpa: None,
            virtual_ifsc: None,
            virtual_account_number: None,
            tb_account_id: 1,
            kyc_tier: "minimum".into(),
            status: AccountStatus::Active,
            label: Some("savings".into()),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    /// The request that made `account`.
    fn same_request() -> NewNormalAccount<'static> {
        NewNormalAccount {
            holder_id: "holder-1",
            origin_ifsc: Some(Ifsc::parse("HDFC0001234").unwrap()),
            origin_account_number: Some(AccountNumber::parse("1234567890").unwrap()),
            label: Some("savings"),
            idempotency_key: Some("k-1"),
        }
    }

    #[test]
    fn the_same_request_differs_in_nothing() {
        assert_eq!(same_request().first_difference(&account()), None);
    }

    #[test]
    fn a_different_holder_is_named() {
        let request = NewNormalAccount {
            holder_id: "holder-2",
            ..same_request()
        };
        assert_eq!(request.first_difference(&account()), Some("holder_id"));
    }

    #[test]
    fn a_different_origin_is_named() {
        let no_ifsc = NewNormalAccount {
            origin_ifsc: None,
            ..same_request()
        };
        assert_eq!(no_ifsc.first_difference(&account()), Some("origin_ifsc"));
        let other_number = NewNormalAccount {
            origin_account_number: Some(AccountNumber::parse("9999999999").unwrap()),
            ..same_request()
        };
        assert_eq!(
            other_number.first_difference(&account()),
            Some("origin_account_number")
        );
    }

    #[test]
    fn a_different_or_missing_label_is_named() {
        for label in [Some("household"), None] {
            let request = NewNormalAccount {
                label,
                ..same_request()
            };
            assert_eq!(
                request.first_difference(&account()),
                Some("label"),
                "{label:?}"
            );
        }
    }

    #[test]
    fn a_label_is_at_most_256_characters() {
        // Two-byte characters: the limit counts characters, not bytes.
        let longest = "é".repeat(256);
        let too_long = "x".repeat(257);
        let ok = NewNormalAccount {
            label: Some(longest.as_str()),
            ..same_request()
        };
        assert!(ok.validate().is_ok());
        let refused = NewNormalAccount {
            label: Some(too_long.as_str()),
            ..same_request()
        };
        let message = refused.validate().unwrap_err();
        assert!(
            message.contains("label") && message.contains("256"),
            "{message}"
        );
    }

    #[test]
    fn a_holder_id_is_1_to_255_characters() {
        // Two-byte characters: the limit counts characters, not bytes.
        let longest = "é".repeat(255);
        let ok = NewNormalAccount {
            holder_id: &longest,
            ..same_request()
        };
        assert!(ok.validate().is_ok());
        let too_long = "h".repeat(256);
        let refused = NewNormalAccount {
            holder_id: &too_long,
            ..same_request()
        };
        let message = refused.validate().unwrap_err();
        assert!(
            message.contains("holder_id") && message.contains("255"),
            "{message}"
        );
    }

    #[test]
    fn a_blank_holder_id_is_refused() {
        for holder_id in ["", "   "] {
            let request = NewNormalAccount {
                holder_id,
                ..same_request()
            };
            let message = request.validate().unwrap_err();
            assert!(message.contains("holder_id"), "{holder_id:?}: {message}");
        }
    }

    #[test]
    fn an_idempotency_key_is_1_to_255_characters() {
        let longest = "k".repeat(255);
        let too_long = "k".repeat(256);
        for key in ["", too_long.as_str()] {
            let request = NewNormalAccount {
                idempotency_key: Some(key),
                ..same_request()
            };
            let message = request.validate().unwrap_err();
            assert!(message.contains("idempotency_key"), "{message}");
        }
        let ok = NewNormalAccount {
            idempotency_key: Some(longest.as_str()),
            ..same_request()
        };
        assert!(ok.validate().is_ok());
    }

    #[test]
    fn tb_normal_id_is_deterministic() {
        let id = Uuid::now_v7();
        assert_eq!(tb_normal_id(id), tb_normal_id(id));
    }

    #[test]
    fn tb_normal_id_distinguishes_uuids() {
        let a = Uuid::now_v7();
        let b = Uuid::now_v7();
        assert_ne!(tb_normal_id(a), tb_normal_id(b));
    }
}
