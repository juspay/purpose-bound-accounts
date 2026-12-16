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
//! and a row in the other final state answers 409 (`check_row`). The timeout
//! poller writes what TigerBeetle reports (an expired hold `voided`, a hold
//! TigerBeetle posted `posted`, or `settled` for payment rows and
//! withdrawals), so a row the poller has written and a row still pending
//! give the same answer for the same hold.
//!
//! A hold made of several TigerBeetle transfers (a payment refund split across
//! both pools) is posted or voided as one linked batch (`resolve_holds`), so
//! every leg goes the same way. If a leg can't be posted, every leg still
//! pending is voided.
//!
//! `check_row` trusts a final PG status, so PG and TigerBeetle agree afterwards
//! for every row the helpers send to TigerBeetle. The timeout poller voids
//! timed-out holds through `resolve_holds` and writes what TigerBeetle reports,
//! so a hold TigerBeetle posted is recorded in its posted status even when the
//! PG write of the post was lost.

use std::future::Future;

use sqlx::{Postgres, Transaction as PgTransaction};

use crate::domain::account::AccountUse;
use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{TransactionRecord, TransactionStatus};
use crate::error::AppError;
use crate::repository::ledger_repo::{LedgerRepo, LinkedEventOutcome};
use crate::repository::normal_account_repo::NormalAccountRepo;
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldAction {
    Post,
    Void,
}

impl HoldAction {
    /// The row status this action asks for. `posted_status` is the row
    /// type's (`TransactionType::posted_status`): `Settled` for payment rows
    /// (payment refunds included) and withdrawals, `Posted` for deposit rows
    /// (deposit refunds included) and transfers (reversals included).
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

/// `check_row` for a hold recorded as several rows (a split refund's legs):
/// already done when every row is, a conflict when any row went the other
/// way, else pending.
pub fn check_rows(
    statuses: &[TransactionStatus],
    action: HoldAction,
    posted_status: TransactionStatus,
) -> RowCheck {
    let checks: Vec<RowCheck> = statuses
        .iter()
        .map(|&status| check_row(status, action, posted_status))
        .collect();
    if checks.iter().all(|c| *c == RowCheck::AlreadyDone) {
        RowCheck::AlreadyDone
    } else if checks.contains(&RowCheck::Conflict) {
        RowCheck::Conflict
    } else {
        RowCheck::Pending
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

/// The next linked batch after TigerBeetle refused one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkedRetry {
    /// Every leg has an answer.
    Done,
    /// Send `action` again, as one linked batch, for the legs at these
    /// positions.
    Resend {
        action: HoldAction,
        legs: Vec<usize>,
    },
}

/// Pure: what to send after TigerBeetle refused a linked post or void.
/// `outcomes[i]` is leg i's resolution so far, as seen from `action`, or
/// `None` while TigerBeetle hasn't answered for it.
///
/// The legs without an answer are sent again, the requested way, unless a
/// leg went the other way or expired before a post. Then they are voided,
/// so no leg is ever posted on its own.
pub fn plan_linked_retry(action: HoldAction, outcomes: &[Option<HoldResolution>]) -> LinkedRetry {
    let legs: Vec<usize> = outcomes
        .iter()
        .enumerate()
        .filter(|(_, outcome)| outcome.is_none())
        .map(|(leg, _)| leg)
        .collect();
    if legs.is_empty() {
        return LinkedRetry::Done;
    }
    let blocked = outcomes
        .iter()
        .flatten()
        .any(|resolution| match resolution {
            HoldResolution::Opposite => true,
            HoldResolution::Expired => action == HoldAction::Post,
            HoldResolution::Applied | HoldResolution::AlreadyApplied => false,
        });
    let action = if blocked { HoldAction::Void } else { action };
    LinkedRetry::Resend { action, legs }
}

/// A leg's resolution under the action actually `sent`, as seen from the
/// action the caller `asked` for. Only a post ever falls back to a void.
fn seen_from(asked: HoldAction, sent: HoldAction, resolution: HoldResolution) -> HoldResolution {
    if asked == sent {
        return resolution;
    }
    match resolution {
        // The leg ended voided: the opposite of the asked post.
        HoldResolution::Applied | HoldResolution::AlreadyApplied => HoldResolution::Opposite,
        // The leg was already posted: what was asked.
        HoldResolution::Opposite => HoldResolution::AlreadyApplied,
        HoldResolution::Expired => HoldResolution::Expired,
    }
}

/// Asks TigerBeetle to post or void several holds as one unit: one linked
/// batch, so they all go the requested way or none does. Returns each hold's
/// resolution, as seen from `action`, in the order of `tb_transfer_ids`.
///
/// A refused batch names the one leg that failed; `plan_linked_retry` decides
/// what to send next. This never leaves one leg posted by this call and
/// another voided: if any leg can't be posted, every leg still pending is
/// voided.
pub async fn resolve_holds(
    ledger: &LedgerRepo,
    tb_transfer_ids: &[u128],
    action: HoldAction,
) -> Result<Vec<HoldResolution>, AppError> {
    match tb_transfer_ids {
        [] => return Ok(Vec::new()),
        [only] => return Ok(vec![resolve_hold(ledger, *only, action).await?]),
        _ => {}
    }
    let mut outcomes: Vec<Option<HoldResolution>> = vec![None; tb_transfer_ids.len()];
    let mut next = LinkedRetry::Resend {
        action,
        legs: (0..tb_transfer_ids.len()).collect(),
    };
    while let LinkedRetry::Resend { action: sent, legs } = next {
        let batch: Vec<u128> = legs.iter().map(|&leg| tb_transfer_ids[leg]).collect();
        let answers = send_linked(ledger, &batch, sent).await?;
        let mut answered = false;
        for (&leg, answer) in legs.iter().zip(answers) {
            let resolution = match answer {
                LinkedEventOutcome::Applied => HoldResolution::Applied,
                LinkedEventOutcome::ChainFailed => continue,
                LinkedEventOutcome::Failed(err) => resolution_from_error(sent, err)?,
            };
            if resolution != HoldResolution::Applied {
                tracing::warn!(
                    tb_transfer_id = %tb_transfer_ids[leg],
                    action = ?sent,
                    resolution = ?resolution,
                    "hold leg was already resolved in TigerBeetle"
                );
            }
            outcomes[leg] = Some(seen_from(action, sent, resolution));
            answered = true;
        }
        if !answered {
            return Err(AppError::TigerBeetleError(
                "linked post/void refused without naming a failed leg".to_string(),
            ));
        }
        next = plan_linked_retry(action, &outcomes);
    }
    outcomes
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| AppError::TigerBeetleError("a hold leg was left without an answer".into()))
}

async fn send_linked(
    ledger: &LedgerRepo,
    tb_transfer_ids: &[u128],
    action: HoldAction,
) -> Result<Vec<LinkedEventOutcome>, AppError> {
    match action {
        HoldAction::Post => ledger.post_pending_transfers_linked(tb_transfer_ids).await,
        HoldAction::Void => ledger.void_pending_transfers_linked(tb_transfer_ids).await,
    }
}

/// Posts or voids a hold recorded as a single PG row (deposits).
///
/// The row is checked first: a repeat of what was already applied answers
/// with the row, and a row that went the other way answers 409, whatever the
/// account's status now. Only a row still pending awaits `account_allows`
/// (the account-status check) before TigerBeetle is asked.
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
    account_allows: impl Future<Output = Result<(), AppError>>,
) -> Result<TransactionRecord, AppError> {
    match check_row(row.status, action, posted_status) {
        RowCheck::AlreadyDone => return Ok(row),
        RowCheck::Conflict => return Err(AppError::TransactionNotPending(row.id.to_string())),
        RowCheck::Pending => account_allows.await?,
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

/// Post and void of a hold recorded on two accounts (a transfer's legs)
/// need each leg's account to allow them: a closed account on either side
/// refuses. Reads the accounts on `tx`'s connection, so a caller that holds
/// the legs' row locks takes no second pool connection.
pub async fn legs_allow_hold_resolution(
    tx: &mut PgTransaction<'_, Postgres>,
    pb_accounts: &PbAccountRepo,
    normal_accounts: &NormalAccountRepo,
    legs: &[TransactionRecord],
) -> Result<(), AppError> {
    for leg in legs {
        match leg.account_kind {
            AccountKind::Normal => normal_accounts
                .get_account_in_tx(tx, leg.account_id)
                .await?
                .status
                .check(leg.account_id, AccountUse::HoldResolution)
                .map_err(AppError::NormalAccountNotActive)?,
            AccountKind::Pb => pb_accounts
                .get_account_in_tx(tx, leg.account_id)
                .await?
                .status
                .check(leg.account_id, AccountUse::HoldResolution)
                .map_err(AppError::PbAccountNotActive)?,
        }
    }
    Ok(())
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

    // ── check_rows ──

    #[test]
    fn rows_all_in_the_requested_state_are_already_done() {
        assert_eq!(
            check_rows(&[Settled, Settled], HoldAction::Post, Settled),
            RowCheck::AlreadyDone
        );
    }

    #[test]
    fn a_row_still_pending_asks_tigerbeetle() {
        assert_eq!(
            check_rows(&[Settled, Pending], HoldAction::Post, Settled),
            RowCheck::Pending
        );
        assert_eq!(
            check_rows(&[Pending, Pending], HoldAction::Void, Settled),
            RowCheck::Pending
        );
    }

    #[test]
    fn a_row_in_the_other_final_state_conflicts() {
        assert_eq!(
            check_rows(&[Voided, Pending], HoldAction::Post, Settled),
            RowCheck::Conflict
        );
        assert_eq!(
            check_rows(&[Settled, Voided], HoldAction::Void, Settled),
            RowCheck::Conflict
        );
    }

    // ── plan_linked_retry ──

    #[test]
    fn every_leg_answered_is_done() {
        assert_eq!(
            plan_linked_retry(
                HoldAction::Post,
                &[Some(HoldResolution::Applied), Some(HoldResolution::Applied)]
            ),
            LinkedRetry::Done
        );
    }

    #[test]
    fn a_leg_already_in_the_requested_state_resends_the_rest_the_same_way() {
        assert_eq!(
            plan_linked_retry(
                HoldAction::Post,
                &[Some(HoldResolution::AlreadyApplied), None]
            ),
            LinkedRetry::Resend {
                action: HoldAction::Post,
                legs: vec![1]
            }
        );
    }

    #[test]
    fn a_leg_expired_before_a_post_voids_the_rest() {
        assert_eq!(
            plan_linked_retry(HoldAction::Post, &[Some(HoldResolution::Expired), None]),
            LinkedRetry::Resend {
                action: HoldAction::Void,
                legs: vec![1]
            }
        );
    }

    #[test]
    fn a_leg_voided_before_a_post_voids_the_rest() {
        assert_eq!(
            plan_linked_retry(HoldAction::Post, &[None, Some(HoldResolution::Opposite)]),
            LinkedRetry::Resend {
                action: HoldAction::Void,
                legs: vec![0]
            }
        );
    }

    #[test]
    fn a_leg_expired_on_a_void_is_done_and_the_rest_are_voided() {
        assert_eq!(
            plan_linked_retry(HoldAction::Void, &[Some(HoldResolution::Expired), None]),
            LinkedRetry::Resend {
                action: HoldAction::Void,
                legs: vec![1]
            }
        );
    }

    #[test]
    fn a_leg_posted_on_a_void_still_voids_the_rest() {
        assert_eq!(
            plan_linked_retry(HoldAction::Void, &[Some(HoldResolution::Opposite), None]),
            LinkedRetry::Resend {
                action: HoldAction::Void,
                legs: vec![1]
            }
        );
    }

    // ── seen_from ──

    #[test]
    fn a_leg_answered_for_the_asked_action_is_unchanged() {
        for r in [
            HoldResolution::Applied,
            HoldResolution::AlreadyApplied,
            HoldResolution::Opposite,
            HoldResolution::Expired,
        ] {
            assert_eq!(seen_from(HoldAction::Post, HoldAction::Post, r), r);
            assert_eq!(seen_from(HoldAction::Void, HoldAction::Void, r), r);
        }
    }

    #[test]
    fn a_leg_voided_instead_of_posted_ended_the_opposite_way() {
        for r in [HoldResolution::Applied, HoldResolution::AlreadyApplied] {
            assert_eq!(
                seen_from(HoldAction::Post, HoldAction::Void, r),
                HoldResolution::Opposite
            );
        }
    }

    #[test]
    fn a_leg_found_posted_while_voiding_the_rest_of_a_post_is_already_applied() {
        assert_eq!(
            seen_from(HoldAction::Post, HoldAction::Void, HoldResolution::Opposite),
            HoldResolution::AlreadyApplied
        );
    }

    #[test]
    fn an_expired_leg_is_expired_whatever_was_sent() {
        assert_eq!(
            seen_from(HoldAction::Post, HoldAction::Void, HoldResolution::Expired),
            HoldResolution::Expired
        );
    }
}
