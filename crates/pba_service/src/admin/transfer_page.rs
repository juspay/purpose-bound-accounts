//! Where the transfer page (`/admin/transfers/{id}`) stands: which side
//! each account is on, which account it leads back to, and which row opens
//! it from a leg's transaction page.

use uuid::Uuid;

use crate::domain::transaction::{TransactionRecord, TransactionType};
use crate::domain::transfer::TransferKind;
use crate::AppState;

/// Which side each account is on, as (the normal account, the PB account).
/// A normal → PB transfer sends from the normal account; a reversal and a
/// transfer to a normal account send from the PB account.
pub(super) fn roles(kind: Option<TransferKind>) -> (&'static str, &'static str) {
    match kind {
        Some(TransferKind::Reversal | TransferKind::PbToNormal) => ("Destination", "Source"),
        Some(TransferKind::NormalToPb) | None => ("Source", "Destination"),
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

/// Where the transfer page leads back to: the PB account for a transfer
/// to a normal account, which the PB account's page made; the normal
/// account for a normal → PB transfer and a reversal, which the normal
/// account's routes post, void and reverse.
pub(super) fn back_link(
    kind: Option<TransferKind>,
    normal_account_id: Uuid,
    pb_account_id: Uuid,
) -> BackLink {
    match kind {
        Some(TransferKind::PbToNormal) => BackLink {
            list_path: "/admin/accounts",
            list_label: "Accounts",
            account_path: format!("/admin/accounts/{pb_account_id}"),
            account_id: pb_account_id.to_string(),
        },
        Some(TransferKind::NormalToPb | TransferKind::Reversal) | None => BackLink {
            list_path: "/admin/normal-accounts",
            list_label: "Normal Accounts",
            account_path: format!("/admin/normal-accounts/{normal_account_id}"),
            account_id: normal_account_id.to_string(),
        },
    }
}

/// The row that opens, on the transfer page, the transfer `txn` is a leg
/// of: the transfer's id (`TransferKind::id_leg`), which is what the page's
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
        Ok(legs) => TransferKind::id_leg(&legs).map(|leg| leg.id),
        Err(e) => {
            tracing::warn!(transaction_id = %txn.id, error = %e, "Failed to read a transfer's legs");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pb_account_sends_in_reversals_and_transfers_to_a_normal_account() {
        assert_eq!(
            roles(Some(TransferKind::NormalToPb)),
            ("Source", "Destination")
        );
        assert_eq!(
            roles(Some(TransferKind::Reversal)),
            ("Destination", "Source")
        );
        assert_eq!(
            roles(Some(TransferKind::PbToNormal)),
            ("Destination", "Source")
        );
        assert_eq!(roles(None), ("Source", "Destination"));
    }

    #[test]
    fn a_transfer_to_a_normal_account_leads_back_to_its_pb_account() {
        let (normal, pb) = (Uuid::from_u128(1), Uuid::from_u128(2));
        assert_eq!(
            back_link(Some(TransferKind::PbToNormal), normal, pb),
            BackLink {
                list_path: "/admin/accounts",
                list_label: "Accounts",
                account_path: format!("/admin/accounts/{pb}"),
                account_id: pb.to_string(),
            }
        );
    }

    #[test]
    fn the_other_transfers_lead_back_to_their_normal_account() {
        let (normal, pb) = (Uuid::from_u128(1), Uuid::from_u128(2));
        for kind in [
            Some(TransferKind::NormalToPb),
            Some(TransferKind::Reversal),
            None,
        ] {
            assert_eq!(
                back_link(kind, normal, pb),
                BackLink {
                    list_path: "/admin/normal-accounts",
                    list_label: "Normal Accounts",
                    account_path: format!("/admin/normal-accounts/{normal}"),
                    account_id: normal.to_string(),
                },
                "{kind:?}"
            );
        }
    }
}
