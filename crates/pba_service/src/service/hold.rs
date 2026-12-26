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
//! both pools) is posted or voided as one linked batch
//! (`LedgerRepo::resolve_holds`), so every leg goes the same way. If a leg
//! can't be posted, every leg still pending is voided.
//!
//! `check_row` trusts a final PG status, so PG and TigerBeetle agree afterwards
//! for every row the helpers send to TigerBeetle. The timeout poller voids
//! timed-out holds through `LedgerRepo::resolve_holds` and writes what
//! TigerBeetle reports, so a hold TigerBeetle posted is recorded in its
//! posted status even when the PG write of the post was lost.

use std::fmt;
use std::future::Future;

use sqlx::PgConnection;

use crate::domain::account::Operation;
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

/// `Post` or `Void`, as the admin pages name the action.
impl fmt::Display for HoldAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Post => "Post",
            Self::Void => "Void",
        })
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
    statuses: impl IntoIterator<Item = TransactionStatus>,
    action: HoldAction,
    posted_status: TransactionStatus,
) -> RowCheck {
    statuses
        .into_iter()
        .map(|status| check_row(status, action, posted_status))
        .fold(RowCheck::AlreadyDone, |all, row| match (all, row) {
            (RowCheck::Conflict, _) | (_, RowCheck::Conflict) => RowCheck::Conflict,
            (RowCheck::Pending, _) | (_, RowCheck::Pending) => RowCheck::Pending,
            (RowCheck::AlreadyDone, RowCheck::AlreadyDone) => RowCheck::AlreadyDone,
        })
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
        (HoldAction::Post, AppError::PendingAlreadyPosted)
        | (HoldAction::Void, AppError::PendingAlreadyVoided) => Ok(HoldResolution::AlreadyApplied),
        (HoldAction::Post, AppError::PendingAlreadyVoided)
        | (HoldAction::Void, AppError::PendingAlreadyPosted) => Ok(HoldResolution::Opposite),
        (_, AppError::PendingExpired) => Ok(HoldResolution::Expired),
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

impl LedgerRepo {
    /// Asks TigerBeetle to post or void the hold `tb_transfer_id`.
    pub async fn resolve_hold(
        &self,
        tb_transfer_id: u128,
        action: HoldAction,
    ) -> Result<HoldResolution, AppError> {
        let result = match action {
            HoldAction::Post => self.post_pending_transfer(tb_transfer_id).await,
            HoldAction::Void => self.void_pending_transfer(tb_transfer_id).await,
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

    /// Asks TigerBeetle to post or void several holds as one unit: one linked
    /// batch, so they all go the requested way or none does. Returns each
    /// hold's resolution, as seen from `action`, in the order of
    /// `tb_transfer_ids`.
    ///
    /// A refused batch names the one leg that failed. The legs without an
    /// answer are sent again, the way `plan_linked_retry` picks. This never
    /// leaves one leg posted by this call and another voided: if any leg
    /// can't be posted, every leg still pending is voided.
    pub async fn resolve_holds(
        &self,
        tb_transfer_ids: &[u128],
        action: HoldAction,
    ) -> Result<Vec<HoldResolution>, AppError> {
        match tb_transfer_ids {
            [] => return Ok(Vec::new()),
            [only] => return Ok(vec![self.resolve_hold(*only, action).await?]),
            _ => {}
        }
        let mut legs: Vec<Leg> = tb_transfer_ids.iter().copied().map(Leg::new).collect();
        let mut sent = action;
        loop {
            let unanswered: Vec<&mut Leg> = legs
                .iter_mut()
                .filter(|leg| leg.resolution.is_none())
                .collect();
            if unanswered.is_empty() {
                break;
            }
            let batch: Vec<u128> = unanswered.iter().map(|leg| leg.tb_transfer_id).collect();
            let answers = self.resolve_linked(&batch, sent).await?;
            let mut answered = false;
            for (leg, answer) in unanswered.into_iter().zip(answers) {
                answered |= leg.take_answer(answer, action, sent)?;
            }
            if !answered {
                return Err(AppError::TigerBeetleError(
                    "linked post/void refused without naming a failed leg".to_string(),
                ));
            }
            sent = plan_linked_retry(action, legs.iter().filter_map(|leg| leg.resolution));
        }
        legs.into_iter()
            .map(|leg| leg.resolution)
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| {
                AppError::TigerBeetleError("a hold leg was left without an answer".into())
            })
    }

    /// Posts or voids `tb_transfer_ids` as one linked chain.
    async fn resolve_linked(
        &self,
        tb_transfer_ids: &[u128],
        action: HoldAction,
    ) -> Result<Vec<LinkedEventOutcome>, AppError> {
        match action {
            HoldAction::Post => self.post_pending_transfers_linked(tb_transfer_ids).await,
            HoldAction::Void => self.void_pending_transfers_linked(tb_transfer_ids).await,
        }
    }
}

/// One TigerBeetle transfer of a hold, and TigerBeetle's answer for it once it
/// has given one.
struct Leg {
    tb_transfer_id: u128,
    resolution: Option<HoldResolution>,
}

impl Leg {
    fn new(tb_transfer_id: u128) -> Self {
        Self {
            tb_transfer_id,
            resolution: None,
        }
    }

    /// Takes TigerBeetle's answer to `sent` for this leg, as seen from
    /// `asked`. Returns `false` when there is none yet: the leg only failed
    /// with the chain.
    fn take_answer(
        &mut self,
        answer: LinkedEventOutcome,
        asked: HoldAction,
        sent: HoldAction,
    ) -> Result<bool, AppError> {
        let resolution = match answer {
            LinkedEventOutcome::Applied => HoldResolution::Applied,
            LinkedEventOutcome::ChainFailed => return Ok(false),
            LinkedEventOutcome::Failed(err) => resolution_from_error(sent, err)?,
        };
        if resolution != HoldResolution::Applied {
            tracing::warn!(
                tb_transfer_id = %self.tb_transfer_id,
                action = ?sent,
                resolution = ?resolution,
                "hold leg was already resolved in TigerBeetle"
            );
        }
        self.resolution = Some(seen_from(asked, sent, resolution));
        Ok(true)
    }
}

/// Pure: the action to send the legs still without an answer with, after
/// TigerBeetle refused a linked post or void. `answers` are the answers so
/// far, as seen from `asked`.
///
/// The legs go the asked way, unless a leg went the other way or expired
/// before a post. Then they are voided, so no leg is ever posted on its own.
pub fn plan_linked_retry(
    asked: HoldAction,
    answers: impl IntoIterator<Item = HoldResolution>,
) -> HoldAction {
    let blocked = answers.into_iter().any(|resolution| match resolution {
        HoldResolution::Opposite => true,
        HoldResolution::Expired => asked == HoldAction::Post,
        HoldResolution::Applied | HoldResolution::AlreadyApplied => false,
    });
    if blocked {
        HoldAction::Void
    } else {
        asked
    }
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
    let resolution = ledger.resolve_hold(row.tb_transfer_id, action).await?;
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
/// refuses. The accounts are read on `conn`: a pool connection, or the
/// connection of a caller that holds the legs' row locks, so that caller
/// takes no second pool connection.
pub async fn legs_allow_hold_resolution(
    conn: &mut PgConnection,
    legs: impl IntoIterator<Item = &TransactionRecord>,
) -> Result<(), AppError> {
    for leg in legs {
        match leg.account_kind {
            AccountKind::Normal => NormalAccountRepo::fetch_account(&mut *conn, leg.account_id)
                .await?
                .check_status_for(Operation::PostOrVoidHold)?,
            AccountKind::Pb => PbAccountRepo::fetch_account(&mut *conn, leg.account_id)
                .await?
                .check_status_for(Operation::PostOrVoidHold)?,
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
            resolution_from_error(HoldAction::Post, AppError::PendingAlreadyPosted).unwrap(),
            HoldResolution::AlreadyApplied
        );
        assert_eq!(
            resolution_from_error(HoldAction::Void, AppError::PendingAlreadyVoided).unwrap(),
            HoldResolution::AlreadyApplied
        );
    }

    #[test]
    fn other_direction_error_is_opposite() {
        assert_eq!(
            resolution_from_error(HoldAction::Post, AppError::PendingAlreadyVoided).unwrap(),
            HoldResolution::Opposite
        );
        assert_eq!(
            resolution_from_error(HoldAction::Void, AppError::PendingAlreadyPosted).unwrap(),
            HoldResolution::Opposite
        );
    }

    #[test]
    fn expired_error_is_expired_for_both_actions() {
        for action in [HoldAction::Post, HoldAction::Void] {
            assert_eq!(
                resolution_from_error(action, AppError::PendingExpired).unwrap(),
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
            check_rows([Settled, Settled], HoldAction::Post, Settled),
            RowCheck::AlreadyDone
        );
    }

    #[test]
    fn a_row_still_pending_asks_tigerbeetle() {
        assert_eq!(
            check_rows([Settled, Pending], HoldAction::Post, Settled),
            RowCheck::Pending
        );
        assert_eq!(
            check_rows([Pending, Pending], HoldAction::Void, Settled),
            RowCheck::Pending
        );
    }

    #[test]
    fn a_row_in_the_other_final_state_conflicts() {
        assert_eq!(
            check_rows([Voided, Pending], HoldAction::Post, Settled),
            RowCheck::Conflict
        );
        assert_eq!(
            check_rows([Settled, Voided], HoldAction::Void, Settled),
            RowCheck::Conflict
        );
    }

    // ── plan_linked_retry ──

    #[test]
    fn with_no_answer_yet_the_asked_action_is_sent() {
        assert_eq!(plan_linked_retry(HoldAction::Post, []), HoldAction::Post);
        assert_eq!(plan_linked_retry(HoldAction::Void, []), HoldAction::Void);
    }

    #[test]
    fn a_leg_already_in_the_requested_state_resends_the_rest_the_same_way() {
        assert_eq!(
            plan_linked_retry(HoldAction::Post, [HoldResolution::AlreadyApplied]),
            HoldAction::Post
        );
    }

    #[test]
    fn a_leg_expired_before_a_post_voids_the_rest() {
        assert_eq!(
            plan_linked_retry(HoldAction::Post, [HoldResolution::Expired]),
            HoldAction::Void
        );
    }

    #[test]
    fn a_leg_voided_before_a_post_voids_the_rest() {
        assert_eq!(
            plan_linked_retry(HoldAction::Post, [HoldResolution::Opposite]),
            HoldAction::Void
        );
    }

    #[test]
    fn a_leg_expired_on_a_void_is_done_and_the_rest_are_voided() {
        assert_eq!(
            plan_linked_retry(HoldAction::Void, [HoldResolution::Expired]),
            HoldAction::Void
        );
    }

    #[test]
    fn a_leg_posted_on_a_void_still_voids_the_rest() {
        assert_eq!(
            plan_linked_retry(HoldAction::Void, [HoldResolution::Opposite]),
            HoldAction::Void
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
