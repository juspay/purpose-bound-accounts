//! What the transfer page (`/admin/transfers/{id}`) shows of each account,
//! which account it leads back to, and which row opens it from a leg's
//! transaction page.

use uuid::Uuid;

use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{TransactionRecord, TransactionType};
use crate::domain::transfer::LegPair;
use crate::AppState;

/// One account of a transfer, as the transfer page shows it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Party {
    pub(super) account_id: String,
    pub(super) holder_id: String,
    /// "Source" when the money leaves this account, else "Destination".
    pub(super) role: &'static str,
}

impl Party {
    /// The account of `leg`, held by `holder_id`. `sender` is the side the
    /// money leaves (`TransferKind::sender`).
    pub(super) fn new(leg: &TransactionRecord, holder_id: String, sender: AccountKind) -> Self {
        Self {
            account_id: leg.account_id.to_string(),
            holder_id,
            role: if leg.account_kind == sender {
                "Source"
            } else {
                "Destination"
            },
        }
    }
}

/// The account the transfer page leads back to, in its breadcrumb and its
/// "Back to account" button.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct BackLink {
    /// The account list the breadcrumb names, and its name.
    pub(super) list_path: &'static str,
    pub(super) list_label: &'static str,
    /// The account's page, and its id.
    pub(super) account_path: String,
    pub(super) account_id: String,
}

/// The account `leg` is on: the page leads back to the account whose side
/// the transfer goes by (`TransferKind::home`).
impl From<&TransactionRecord> for BackLink {
    fn from(leg: &TransactionRecord) -> Self {
        let account_id = leg.account_id;
        match leg.account_kind {
            AccountKind::Pb => Self {
                list_path: "/admin/accounts",
                list_label: "Accounts",
                account_path: format!("/admin/accounts/{account_id}"),
                account_id: account_id.to_string(),
            },
            AccountKind::Normal => Self {
                list_path: "/admin/normal-accounts",
                list_label: "Normal Accounts",
                account_path: format!("/admin/normal-accounts/{account_id}"),
                account_id: account_id.to_string(),
            },
        }
    }
}

/// The row that opens, on the transfer page, the transfer `txn` is a leg
/// of: the transfer's id (`LegPair::id_leg`), which is what the page's
/// Post, Void and Reverse act by. `None` when `txn` is no leg of a
/// transfer, or its legs can't be read.
pub(super) async fn transfer_page_of(state: &AppState, txn: &TransactionRecord) -> Option<Uuid> {
    // Transfer legs are `transfer` rows, and the PB-side `deposit` of a
    // normal → PB transfer.
    if !matches!(
        txn.transaction_type,
        TransactionType::Transfer | TransactionType::Deposit
    ) {
        return None;
    }
    let correlation_id = txn.correlation_id?;
    match state
        .transaction_repo
        .find_by_correlation_id(correlation_id)
        .await
    {
        Ok(legs) => LegPair::try_from(legs).ok()?.id_leg().map(|leg| leg.id),
        Err(e) => {
            tracing::warn!(transaction_id = %txn.id, error = %e, "Failed to read a transfer's legs");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::destination::Destination;
    use crate::domain::transaction::{TransactionDirection, TransactionStatus};

    fn leg(account_kind: AccountKind, account_id: Uuid) -> TransactionRecord {
        TransactionRecord {
            id: Uuid::now_v7(),
            account_id,
            account_kind,
            transaction_type: TransactionType::Transfer,
            status: TransactionStatus::Posted,
            amount: 1000,
            pool: None,
            direction: TransactionDirection::Outbound,
            source_ifsc: None,
            source_account: None,
            gateway_ref: None,
            timeout_seconds: None,
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: None,
            tb_transfer_id: 7,
            idempotency_key: None,
            correlation_id: Some(Uuid::from_u128(9)),
            reverses_transaction_id: None,
            destination: Destination::default(),
            category: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn the_sending_account_is_the_source() {
        let (normal, pb) = (
            leg(AccountKind::Normal, Uuid::from_u128(1)),
            leg(AccountKind::Pb, Uuid::from_u128(2)),
        );
        for (sender, normal_role, pb_role) in [
            (AccountKind::Normal, "Source", "Destination"),
            (AccountKind::Pb, "Destination", "Source"),
        ] {
            assert_eq!(
                Party::new(&normal, "h-1".into(), sender),
                Party {
                    account_id: normal.account_id.to_string(),
                    holder_id: "h-1".into(),
                    role: normal_role,
                }
            );
            assert_eq!(Party::new(&pb, "h-2".into(), sender).role, pb_role);
        }
    }

    #[test]
    fn a_pb_side_leg_leads_back_to_its_pb_account() {
        let pb = Uuid::from_u128(2);
        assert_eq!(
            BackLink::from(&leg(AccountKind::Pb, pb)),
            BackLink {
                list_path: "/admin/accounts",
                list_label: "Accounts",
                account_path: format!("/admin/accounts/{pb}"),
                account_id: pb.to_string(),
            }
        );
    }

    #[test]
    fn a_normal_side_leg_leads_back_to_its_normal_account() {
        let normal = Uuid::from_u128(1);
        assert_eq!(
            BackLink::from(&leg(AccountKind::Normal, normal)),
            BackLink {
                list_path: "/admin/normal-accounts",
                list_label: "Normal Accounts",
                account_path: format!("/admin/normal-accounts/{normal}"),
                account_id: normal.to_string(),
            }
        );
    }
}
