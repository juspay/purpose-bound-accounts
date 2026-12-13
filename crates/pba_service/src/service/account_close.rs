//! Closing an account: only when it is empty, and race-free (D11).
//!
//! 1. Read the account's TigerBeetle accounts. Any posted balance →
//!    `AccountNotEmpty`; any pending credit or debit →
//!    `AccountHasPendingTransactions`.
//! 2. Close them in TigerBeetle with one pending, zero-amount closing transfer
//!    each (`CLOSING_DEBIT`), linked. From here TigerBeetle refuses every new
//!    transfer on them.
//! 3. Read them again. If anything arrived between 1 and 2, void the closing
//!    transfers (which reopens the accounts) and refuse as in 1.
//!
//! The caller then writes `closed` to PG under the account's row lock. If
//! that write fails, it reads the account again under the lock
//! (`settle_failed_write`): `closed` means the write landed, and TigerBeetle
//! stays closed; any other status reopens the accounts. A retry after a lost
//! PG write finds the TigerBeetle accounts closed already and skips step 2.
//!
//! Every failure after step 2 started reopens the accounts, so PG and
//! TigerBeetle agree again: a failed close (even one whose answer from
//! TigerBeetle was lost, since reopening what never closed is a no-op), a
//! failed read in step 3, and a PG write that didn't land. One case is left
//! for a retry: when the read-back after a failed write fails too, nothing
//! is reopened (PG may have `closed`) and the closing transfers are logged
//! at `error`; retrying the close finishes it. The whole status change runs
//! on its own task (`run_to_completion`), so a caller that goes away can't
//! stop it between TigerBeetle and PG.
//!
//! Nothing here waits without bound. Each TigerBeetle call gets
//! `LEDGER_CALL_TIMEOUT`; one that runs out of time is a lost answer and
//! takes the reopen path above. The status change's transaction waits at
//! most `STATUS_CHANGE_LOCK_TIMEOUT` for the account's row lock
//! (`begin_status_change`), so a change stuck on TigerBeetle can't tie up
//! the connection pool with changes queued behind it.

use std::future::Future;
use std::time::Duration;

use sqlx::{PgPool, Postgres, Transaction};

use crate::domain::account::AccountStatus;
use crate::error::AppError;
use crate::repository::ledger_repo::{generate_transfer_id, LedgerAccountState, LedgerRepo};
use crate::repository::lock_timeout::{set_lock_timeout, STATUS_CHANGE_LOCK_TIMEOUT};

/// How long a TigerBeetle call on the close path may take. A call still
/// unanswered after it is a lost answer: TigerBeetle may yet apply it.
pub const LEDGER_CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// The closing transfers a close created; none when TigerBeetle had the
/// accounts closed already.
#[derive(Debug, Default)]
pub struct LedgerClose {
    closing_ids: Vec<u128>,
}

/// Pure: `Ok` when the accounts hold no money and no holds.
pub fn check_empty(states: &[LedgerAccountState]) -> Result<(), AppError> {
    let posted = states
        .iter()
        .fold(0u64, |sum, s| sum.saturating_add(s.posted));
    if posted > 0 {
        return Err(AppError::AccountNotEmpty { posted });
    }
    let pending = states.iter().fold(0u64, |sum, s| {
        sum.saturating_add(s.credits_pending)
            .saturating_add(s.debits_pending)
    });
    if pending > 0 {
        return Err(AppError::AccountHasPendingTransactions { pending });
    }
    Ok(())
}

/// Steps 1–3 for the TigerBeetle accounts `tb_account_ids`.
pub async fn close_in_ledger(
    ledger: &LedgerRepo,
    tb_account_ids: &[u128],
) -> Result<LedgerClose, AppError> {
    let before = read_states(ledger, tb_account_ids).await?;
    if let Err(refusal) = check_empty(&before) {
        if before.iter().any(|s| s.closed) {
            tracing::error!(
                tb_account_ids = ?tb_account_ids,
                "TigerBeetle has accounts closed that PG has open, and they are not empty; \
                 void their closing transfers (code 900) from the admin TigerBeetle explorer to reopen them"
            );
        }
        return Err(refusal);
    }
    let open: Vec<u128> = before.iter().filter(|s| !s.closed).map(|s| s.id).collect();
    if open.is_empty() {
        // An earlier close closed TigerBeetle, and its PG write was lost.
        return Ok(LedgerClose::default());
    }
    let close = LedgerClose {
        closing_ids: open.iter().map(|_| generate_transfer_id()).collect(),
    };
    let closed = within(
        LEDGER_CALL_TIMEOUT,
        "close_accounts",
        ledger.close_accounts(&open, &close.closing_ids),
    )
    .await;
    if let Err(e) = closed {
        // TigerBeetle may have applied the close and only its answer was
        // lost: undo it. Reopening what never closed changes nothing.
        reopen_or_log(ledger, &close).await;
        return Err(e);
    }
    match read_states(ledger, tb_account_ids)
        .await
        .and_then(|after| check_empty(&after))
    {
        Ok(()) => Ok(close),
        Err(e) => {
            reopen_or_log(ledger, &close).await;
            Err(e)
        }
    }
}

/// `account_states`, bounded by `LEDGER_CALL_TIMEOUT`.
async fn read_states(
    ledger: &LedgerRepo,
    tb_account_ids: &[u128],
) -> Result<Vec<LedgerAccountState>, AppError> {
    within(
        LEDGER_CALL_TIMEOUT,
        "account_states",
        ledger.account_states(tb_account_ids),
    )
    .await
}

/// Reopens what `close` closed. If TigerBeetle refuses, logs the closing
/// transfers so an operator can void them from the admin TigerBeetle explorer.
pub async fn reopen_or_log(ledger: &LedgerRepo, close: &LedgerClose) {
    if close.closing_ids.is_empty() {
        return;
    }
    let reopened = within(
        LEDGER_CALL_TIMEOUT,
        "reopen_accounts",
        ledger.reopen_accounts(&close.closing_ids),
    )
    .await;
    if let Err(e) = reopened {
        tracing::error!(
            closing_transfers = ?close.closing_ids,
            error = %e,
            "Failed to reopen accounts in TigerBeetle; void these closing transfers from the admin TigerBeetle explorer"
        );
    }
}

/// Waits for `call` at most `limit`. Running out of time is an error, the
/// same as a lost answer.
async fn within<T>(
    limit: Duration,
    context: &str,
    call: impl Future<Output = Result<T, AppError>>,
) -> Result<T, AppError> {
    tokio::time::timeout(limit, call).await.unwrap_or_else(|_| {
        Err(AppError::TigerBeetleError(format!(
            "{context} got no answer from TigerBeetle within {limit:?}"
        )))
    })
}

/// What a status change does after its PG write failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterFailedWrite {
    /// PG has the new status: the COMMIT landed and only its answer was
    /// lost. TigerBeetle stays as the change left it.
    Landed,
    /// PG doesn't have the new status: reopen what the close closed.
    Reopen,
    /// PG couldn't be read back: leave TigerBeetle alone and log.
    Unknown,
}

/// Pure: the decision after a failed PG write, from the account's status
/// read back under its row lock (`None` when that read failed).
pub fn after_failed_write(read_back: Option<AccountStatus>, to: AccountStatus) -> AfterFailedWrite {
    match read_back {
        Some(status) if status == to => AfterFailedWrite::Landed,
        Some(_) => AfterFailedWrite::Reopen,
        None => AfterFailedWrite::Unknown,
    }
}

/// After a status change's PG write failed with `write_err`: `locked` is
/// the account read again in a new transaction that holds its row lock (or
/// the error that read hit), so no other status change can act on the
/// account while this decides. Returns the account when the write landed.
/// Otherwise reopens what the close closed, then releases the lock; or,
/// when the read failed, leaves TigerBeetle alone, logs the closing
/// transfers and returns `write_err`. TigerBeetle closed while PG is open
/// is repaired by retrying the close.
pub async fn settle_failed_write<A>(
    ledger: &LedgerRepo,
    close: &LedgerClose,
    to: AccountStatus,
    write_err: AppError,
    locked: Result<(Transaction<'static, Postgres>, A), AppError>,
    status_of: fn(&A) -> AccountStatus,
) -> Result<A, AppError> {
    let read_back = locked.as_ref().ok().map(|(_, account)| status_of(account));
    match (after_failed_write(read_back, to), locked) {
        (AfterFailedWrite::Landed, Ok((_lock, account))) => Ok(account),
        (_, Err(read_err)) => {
            tracing::error!(
                closing_transfers = ?close.closing_ids,
                write_error = %write_err,
                read_error = %read_err,
                "A status write failed and the account could not be read back; TigerBeetle is left as is. \
                 If closing transfers are listed, retry the close to finish it, or void them from the \
                 admin TigerBeetle explorer to reopen the accounts"
            );
            Err(write_err)
        }
        // `Reopen`: PG doesn't have the new status. The row lock is held
        // until TigerBeetle has answered.
        (_, Ok((lock, _))) => {
            reopen_or_log(ledger, close).await;
            drop(lock);
            Err(write_err)
        }
    }
}

/// Begins a status change's transaction. Lock waits in it give up after
/// `STATUS_CHANGE_LOCK_TIMEOUT` (`StatusChangeInProgress`), so a change
/// stuck on TigerBeetle can't hold up others, and their connections, for
/// long.
pub async fn begin_status_change(
    pool: &PgPool,
) -> Result<Transaction<'static, Postgres>, AppError> {
    let mut tx = pool.begin().await?;
    set_lock_timeout(&mut tx, STATUS_CHANGE_LOCK_TIMEOUT).await?;
    Ok(tx)
}

/// Runs `work` on its own task and waits for it. Dropping the caller's future
/// (a client that disconnects drops its handler's future) then can't stop a
/// status change between TigerBeetle and PG.
pub async fn run_to_completion<T, F>(work: F) -> Result<T, AppError>
where
    T: Send + 'static,
    F: Future<Output = Result<T, AppError>> + Send + 'static,
{
    match tokio::spawn(work).await {
        Ok(result) => result,
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(e) => Err(AppError::DatabaseError(format!(
            "status change stopped before it finished: {e}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(posted: u64, credits_pending: u64, debits_pending: u64) -> LedgerAccountState {
        LedgerAccountState {
            id: 1,
            posted,
            credits_pending,
            debits_pending,
            closed: false,
        }
    }

    #[test]
    fn empty_accounts_can_close() {
        assert!(check_empty(&[state(0, 0, 0), state(0, 0, 0)]).is_ok());
    }

    #[test]
    fn money_on_either_pool_refuses_with_the_total() {
        assert!(matches!(
            check_empty(&[state(200, 0, 0), state(300, 0, 0)]),
            Err(AppError::AccountNotEmpty { posted: 500 })
        ));
    }

    #[test]
    fn a_pending_credit_or_debit_refuses_with_the_total() {
        assert!(matches!(
            check_empty(&[state(0, 200, 0), state(0, 0, 50)]),
            Err(AppError::AccountHasPendingTransactions { pending: 250 })
        ));
    }

    #[test]
    fn a_write_found_in_pg_landed() {
        use AccountStatus::{Closed, Frozen};
        assert_eq!(
            after_failed_write(Some(Closed), Closed),
            AfterFailedWrite::Landed
        );
        assert_eq!(
            after_failed_write(Some(Frozen), Frozen),
            AfterFailedWrite::Landed
        );
    }

    #[test]
    fn a_write_missing_from_pg_reopens() {
        use AccountStatus::{Active, Closed, Frozen, Settling};
        assert_eq!(
            after_failed_write(Some(Active), Closed),
            AfterFailedWrite::Reopen
        );
        assert_eq!(
            after_failed_write(Some(Settling), Closed),
            AfterFailedWrite::Reopen
        );
        assert_eq!(
            after_failed_write(Some(Active), Frozen),
            AfterFailedWrite::Reopen
        );
    }

    #[test]
    fn a_failed_read_back_leaves_tigerbeetle_alone() {
        assert_eq!(
            after_failed_write(None, AccountStatus::Closed),
            AfterFailedWrite::Unknown
        );
    }

    #[tokio::test]
    async fn a_ledger_call_without_an_answer_in_time_fails() {
        let stuck = std::future::pending::<Result<(), AppError>>();
        match within(Duration::from_millis(5), "close_accounts", stuck).await {
            Err(AppError::TigerBeetleError(msg)) => {
                assert!(msg.contains("close_accounts"), "{msg}");
                assert!(msg.contains("no answer"), "{msg}");
            }
            other => panic!("expected a TigerBeetle error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_ledger_call_answered_in_time_passes_its_answer_through() {
        let answered = async { Err::<(), _>(AppError::AccountNotEmpty { posted: 7 }) };
        assert!(matches!(
            within(Duration::from_secs(1), "account_states", answered).await,
            Err(AppError::AccountNotEmpty { posted: 7 })
        ));
        let ok = async { Ok::<u8, AppError>(3) };
        assert_eq!(within(Duration::from_secs(1), "x", ok).await.unwrap(), 3);
    }

    #[test]
    fn money_is_reported_before_holds() {
        assert!(matches!(
            check_empty(&[state(100, 200, 0)]),
            Err(AppError::AccountNotEmpty { posted: 100 })
        ));
    }
}
