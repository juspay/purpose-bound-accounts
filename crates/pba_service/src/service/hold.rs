//! Posting and voiding holds (pending TigerBeetle transfers).
//!
//! TigerBeetle is the source of truth for a hold. These helpers turn its answer
//! into the status the PG rows must take and the response the caller gets, so
//! every post/void path behaves the same:
//!
//! | Asked | TigerBeetle says         | Rows become           | Response |
//! |-------|--------------------------|-----------------------|----------|
//! | Post  | applied / already posted | posted (or `settled`) | 200      |
//! | Post  | already voided           | voided                | 409      |
//! | Post  | expired                  | voided                | 409      |
//! | Void  | applied / already voided | voided                | 200      |
//! | Void  | already posted           | posted (or `settled`) | 409      |
//! | Void  | expired                  | voided                | 200      |
//!
//! Before asking TigerBeetle, a row already in the requested state answers 200
//! and a row in the other final state answers 409 (`check_row`). Because the
//! timeout poller marks rows `voided` on its own, both paths give the same
//! answer for an expired hold.
//!
//! `check_row` trusts a final PG status, so PG and TigerBeetle agree afterwards
//! for every row the helpers send to TigerBeetle. The poller only voids rows
//! that are still pending, so it can't overwrite a resolved one. Known gap: if
//! TigerBeetle accepts a post and the PG write fails, and nobody retries before
//! the timeout, the poller marks the row voided while TigerBeetle has it posted.

use crate::domain::transaction::{TransactionRecord, TransactionStatus};
use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::transaction_repo::TransactionRepo;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldAction {
    Post,
    Void,
}

impl HoldAction {
    /// The row status this action asks for. `posted_status` is `Settled` for
    /// payment refunds and `Posted` for everything else.
    pub fn requested_status(self, posted_status: TransactionStatus) -> TransactionStatus {
        match self {
            Self::Post => posted_status,
            Self::Void => TransactionStatus::Voided,
        }
    }

    fn opposite_status(self, posted_status: TransactionStatus) -> TransactionStatus {
        match self {
            Self::Post => TransactionStatus::Voided,
            Self::Void => posted_status,
        }
    }
}

/// Where a row stands before TigerBeetle is asked anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowCheck {
    /// Already in the requested state: answer 200 without calling TigerBeetle.
    AlreadyDone,
    /// Still pending: ask TigerBeetle.
    Pending,
    /// Already in the other final state: answer 409.
    Conflict,
}

/// Compares a row's current status with the requested action, before
/// TigerBeetle is asked. A final status is trusted as is.
pub fn check_row(
    current: TransactionStatus,
    action: HoldAction,
    posted_status: TransactionStatus,
) -> RowCheck {
    if current == action.requested_status(posted_status) {
        RowCheck::AlreadyDone
    } else if current == TransactionStatus::Pending {
        RowCheck::Pending
    } else {
        RowCheck::Conflict
    }
}

/// TigerBeetle's answer to a post or void.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldResolution {
    /// TigerBeetle did what was asked.
    Applied,
    /// The hold was already in the requested state, e.g. a retry after a crash.
    AlreadyApplied,
    /// The hold had already gone the other way.
    Opposite,
    /// TigerBeetle timed the hold out and released the funds.
    Expired,
}

/// Folds TigerBeetle's "already posted", "already voided" and "expired" errors
/// into a resolution. Any other error is returned unchanged.
pub fn resolution_from_error(
    action: HoldAction,
    err: AppError,
) -> Result<HoldResolution, AppError> {
    match (action, err) {
        (HoldAction::Post, AppError::TbPendingAlreadyPosted)
        | (HoldAction::Void, AppError::TbPendingAlreadyVoided) => {
            Ok(HoldResolution::AlreadyApplied)
        }
        (HoldAction::Post, AppError::TbPendingAlreadyVoided)
        | (HoldAction::Void, AppError::TbPendingAlreadyPosted) => Ok(HoldResolution::Opposite),
        (_, AppError::TbPendingExpired) => Ok(HoldResolution::Expired),
        (_, other) => Err(other),
    }
}

/// What to write to PG and whether to answer 409.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoldUpdate {
    pub row_status: TransactionStatus,
    pub conflict: bool,
}

/// Maps TigerBeetle's answer to the row status to write and whether the caller
/// gets a 409.
pub fn plan_hold_update(
    action: HoldAction,
    resolution: HoldResolution,
    posted_status: TransactionStatus,
) -> HoldUpdate {
    match resolution {
        HoldResolution::Applied | HoldResolution::AlreadyApplied => HoldUpdate {
            row_status: action.requested_status(posted_status),
            conflict: false,
        },
        HoldResolution::Opposite => HoldUpdate {
            row_status: action.opposite_status(posted_status),
            conflict: true,
        },
        HoldResolution::Expired => HoldUpdate {
            row_status: TransactionStatus::Voided,
            conflict: action == HoldAction::Post,
        },
    }
}

/// Asks TigerBeetle to post or void the hold `tb_transfer_id`.
pub async fn resolve_hold(
    ledger: &LedgerRepo,
    tb_transfer_id: u128,
    action: HoldAction,
) -> Result<HoldResolution, AppError> {
    let result = match action {
        HoldAction::Post => ledger.post_pending_transfer(tb_transfer_id).await,
        HoldAction::Void => ledger.void_pending_transfer(tb_transfer_id).await,
    };
    match result {
        Ok(()) => Ok(HoldResolution::Applied),
        Err(err) => {
            let resolution = resolution_from_error(action, err)?;
            tracing::warn!(
                tb_transfer_id = %tb_transfer_id,
                action = ?action,
                resolution = ?resolution,
                "hold was already resolved in TigerBeetle"
            );
            Ok(resolution)
        }
    }
}

/// Posts or voids a hold recorded as a single PG row (deposits).
///
/// Returns the row as TigerBeetle left it. Returns `TransactionNotPending` when
/// the hold had already gone the other way, or expired before a post; even
/// then the row is written with TigerBeetle's state first, so PG and
/// TigerBeetle agree afterwards.
pub async fn resolve_single_row_hold(
    ledger: &LedgerRepo,
    transactions: &TransactionRepo,
    row: TransactionRecord,
    action: HoldAction,
    posted_status: TransactionStatus,
) -> Result<TransactionRecord, AppError> {
    match check_row(row.status, action, posted_status) {
        RowCheck::AlreadyDone => return Ok(row),
        RowCheck::Conflict => return Err(AppError::TransactionNotPending(row.id.to_string())),
        RowCheck::Pending => {}
    }
    let resolution = resolve_hold(ledger, row.tb_transfer_id, action).await?;
    let update = plan_hold_update(action, resolution, posted_status);
    let updated = transactions
        .update_status(row.id, update.row_status)
        .await?;
    if update.conflict {
        return Err(AppError::TransactionNotPending(row.id.to_string()));
    }
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::transaction::TransactionStatus::{Pending, Posted, Settled, Voided};

    fn update(row_status: TransactionStatus, conflict: bool) -> HoldUpdate {
        HoldUpdate {
            row_status,
            conflict,
        }
    }

    // ── plan_hold_update: the six rows of the module table ──

    #[test]
    fn post_applied_or_already_posted_writes_posted() {
        for r in [HoldResolution::Applied, HoldResolution::AlreadyApplied] {
            assert_eq!(
                plan_hold_update(HoldAction::Post, r, Posted),
                update(Posted, false)
            );
        }
    }

    #[test]
    fn post_of_a_voided_hold_writes_voided_and_conflicts() {
        assert_eq!(
            plan_hold_update(HoldAction::Post, HoldResolution::Opposite, Posted),
            update(Voided, true)
        );
    }

    #[test]
    fn post_of_an_expired_hold_writes_voided_and_conflicts() {
        assert_eq!(
            plan_hold_update(HoldAction::Post, HoldResolution::Expired, Posted),
            update(Voided, true)
        );
    }

    #[test]
    fn void_applied_or_already_voided_writes_voided() {
        for r in [HoldResolution::Applied, HoldResolution::AlreadyApplied] {
            assert_eq!(
                plan_hold_update(HoldAction::Void, r, Posted),
                update(Voided, false)
            );
        }
    }

    #[test]
    fn void_of_a_posted_hold_writes_posted_and_conflicts() {
        assert_eq!(
            plan_hold_update(HoldAction::Void, HoldResolution::Opposite, Posted),
            update(Posted, true)
        );
    }

    #[test]
    fn void_of_an_expired_hold_writes_voided_without_conflict() {
        assert_eq!(
            plan_hold_update(HoldAction::Void, HoldResolution::Expired, Posted),
            update(Voided, false)
        );
    }

    #[test]
    fn payment_refunds_post_to_settled() {
        assert_eq!(
            plan_hold_update(HoldAction::Post, HoldResolution::Applied, Settled),
            update(Settled, false)
        );
        assert_eq!(
            plan_hold_update(HoldAction::Void, HoldResolution::Opposite, Settled),
            update(Settled, true)
        );
    }

    // ── resolution_from_error ──

    #[test]
    fn same_direction_error_is_already_applied() {
        assert_eq!(
            resolution_from_error(HoldAction::Post, AppError::TbPendingAlreadyPosted).unwrap(),
            HoldResolution::AlreadyApplied
        );
        assert_eq!(
            resolution_from_error(HoldAction::Void, AppError::TbPendingAlreadyVoided).unwrap(),
            HoldResolution::AlreadyApplied
        );
    }

    #[test]
    fn other_direction_error_is_opposite() {
        assert_eq!(
            resolution_from_error(HoldAction::Post, AppError::TbPendingAlreadyVoided).unwrap(),
            HoldResolution::Opposite
        );
        assert_eq!(
            resolution_from_error(HoldAction::Void, AppError::TbPendingAlreadyPosted).unwrap(),
            HoldResolution::Opposite
        );
    }

    #[test]
    fn expired_error_is_expired_for_both_actions() {
        for action in [HoldAction::Post, HoldAction::Void] {
            assert_eq!(
                resolution_from_error(action, AppError::TbPendingExpired).unwrap(),
                HoldResolution::Expired
            );
        }
    }

    #[test]
    fn other_errors_pass_through() {
        let err =
            resolution_from_error(HoldAction::Post, AppError::TigerBeetleError("down".into()))
                .unwrap_err();
        assert!(matches!(err, AppError::TigerBeetleError(_)));
        let err =
            resolution_from_error(HoldAction::Void, AppError::TigerBeetleError("down".into()))
                .unwrap_err();
        assert!(matches!(err, AppError::TigerBeetleError(_)));
    }

    // ── check_row ──

    #[test]
    fn row_in_requested_state_is_already_done() {
        assert_eq!(
            check_row(Posted, HoldAction::Post, Posted),
            RowCheck::AlreadyDone
        );
        assert_eq!(
            check_row(Voided, HoldAction::Void, Posted),
            RowCheck::AlreadyDone
        );
        assert_eq!(
            check_row(Settled, HoldAction::Post, Settled),
            RowCheck::AlreadyDone
        );
    }

    #[test]
    fn pending_row_asks_tigerbeetle() {
        assert_eq!(
            check_row(Pending, HoldAction::Post, Posted),
            RowCheck::Pending
        );
        assert_eq!(
            check_row(Pending, HoldAction::Void, Settled),
            RowCheck::Pending
        );
    }

    #[test]
    fn row_in_other_final_state_conflicts() {
        assert_eq!(
            check_row(Voided, HoldAction::Post, Posted),
            RowCheck::Conflict
        );
        assert_eq!(
            check_row(Posted, HoldAction::Void, Posted),
            RowCheck::Conflict
        );
        assert_eq!(
            check_row(Settled, HoldAction::Void, Settled),
            RowCheck::Conflict
        );
        // A refund row recorded as `posted` is not the requested `settled`.
        assert_eq!(
            check_row(Posted, HoldAction::Post, Settled),
            RowCheck::Conflict
        );
    }
}
