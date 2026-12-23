//! The timeout poller: expires holds whose timeout has passed.
//!
//! TigerBeetle times holds out on its own. Each cycle the poller finds the
//! pending rows whose timeout has passed, voids their holds through
//! TigerBeetle (`LedgerRepo::resolve_holds`) and writes what TigerBeetle
//! reports:
//! - expired, voided now or already voided → `voided`;
//! - already posted → the row type's posted status: `settled` for payment
//!   rows (payment refunds included) and withdrawals, `posted` for deposit
//!   rows (deposit refunds included) and transfers (reversals included).
//!   TigerBeetle posted the hold and PG doesn't say so yet: either the PG
//!   write of the post was lost, or a post request is still writing it.
//!   Logged at `warn`; the rows end right either way.
//!
//! Post and void of payment refunds, deposit refunds, withdrawals and
//! transfers to normal accounts lock their rows, so such a request makes
//! the poller leave the hold for the next cycle (`SKIP LOCKED`). Post and
//! void of deposits, of transfers into PB accounts and of reversals write
//! their rows without a lock: the poller can void such a hold through
//! TigerBeetle while a request is posting it, hear "already posted", and
//! write what the request is about to write.
//!
//! While TigerBeetle can't be reached the rows stay `pending`, and the next
//! cycle tries again. The poller makes no account-status check: an expiry is
//! TigerBeetle's decision.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use crate::domain::transaction::{TransactionRecord, TransactionStatus};
use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::hold::{plan_hold_update, HoldAction, HoldResolution};

pub async fn run_pending_timeout_poller(
    transaction_repo: Arc<TransactionRepo>,
    ledger_repo: Arc<LedgerRepo>,
    poll_interval_seconds: u64,
) {
    let interval = Duration::from_secs(poll_interval_seconds);
    tracing::info!(
        poll_interval_seconds,
        "Starting pending-transaction timeout poller"
    );
    loop {
        tokio::time::sleep(interval).await;
        if let Err(e) = expire_timed_out_holds(&transaction_repo, &ledger_repo).await {
            tracing::error!(error = %e, "Failed to query timed-out pending transactions");
        }
    }
}

/// One cycle: every timed-out hold once (a hold's rows share a correlation_id).
async fn expire_timed_out_holds(
    transactions: &TransactionRepo,
    ledger: &LedgerRepo,
) -> Result<(), AppError> {
    let timed_out = transactions.find_timed_out_pending().await?;
    let mut seen = HashSet::new();
    for row in timed_out {
        let hold = row.correlation_id.unwrap_or(row.id);
        if !seen.insert(hold) {
            continue;
        }
        if let Err(e) = expire_hold(transactions, ledger, &row).await {
            tracing::error!(
                hold = %hold,
                error = %e,
                "Failed to expire a timed-out hold; its rows stay pending until the next cycle"
            );
        }
    }
    Ok(())
}

/// Expires the hold `row` belongs to: locks its rows, voids its TigerBeetle
/// transfers and writes what TigerBeetle reports, in one PG transaction. Leaves
/// the rows alone when a post or void request holds them or nothing is
/// pending any more.
/// When TigerBeetle can't be reached the error is returned and the transaction
/// rolls back, so the rows stay `pending`.
async fn expire_hold(
    transactions: &TransactionRepo,
    ledger: &LedgerRepo,
    row: &TransactionRecord,
) -> Result<(), AppError> {
    let mut tx = transactions.pool().begin().await?;
    let Some(group) = transactions
        .lock_pending_group_in_tx(&mut tx, row.id, row.correlation_id)
        .await?
    else {
        tracing::debug!(transaction_id = %row.id, "Timed-out hold is held by a post or void request; next cycle");
        return Ok(());
    };
    let pending: Vec<TransactionRecord> = group
        .into_iter()
        .filter(|r| r.status == TransactionStatus::Pending)
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    let holds = distinct_holds(&pending);
    let resolutions = ledger.resolve_holds(&holds, HoldAction::Void).await?;
    let answers: HashMap<u128, HoldResolution> = holds.into_iter().zip(resolutions).collect();
    record_expiry(transactions, &mut tx, &plan_expiry(&pending, &answers)).await?;
    tx.commit().await?;
    Ok(())
}

/// Writes the planned status to each row of a timed-out hold, in `tx`.
async fn record_expiry(
    transactions: &TransactionRepo,
    tx: &mut PgTransaction<'_, Postgres>,
    writes: &[ExpiryWrite],
) -> Result<(), AppError> {
    for write in writes {
        transactions
            .update_status_in_tx(tx, write.row_id, write.status)
            .await?;
        match write.reason {
            ExpiryReason::NoTigerBeetleTransfer => tracing::warn!(
                transaction_id = %write.row_id,
                "Timed-out pending row has no TigerBeetle transfer; voided"
            ),
            ExpiryReason::TimedOut => tracing::warn!(
                transaction_id = %write.row_id,
                "Pending transaction timed out and voided"
            ),
            ExpiryReason::FoundPosted => tracing::warn!(
                transaction_id = %write.row_id,
                status = write.status.as_str(),
                "TigerBeetle had posted a timed-out hold that PG had as pending; recorded it as posted. \
                 Either the PG write of the post was lost, or a post request was still writing it"
            ),
        }
    }
    Ok(())
}

/// The distinct TigerBeetle transfers behind `rows`, in row order, leaving
/// out rows that have none (id 0). A transfer's two rows share one; a split
/// refund's rows have one each.
fn distinct_holds(rows: &[TransactionRecord]) -> Vec<u128> {
    let mut seen = HashSet::new();
    rows.iter()
        .map(|row| row.tb_transfer_id)
        .filter(|&hold| hold != 0 && seen.insert(hold))
        .collect()
}

/// Why the poller writes a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpiryReason {
    /// The row has no TigerBeetle transfer, so it is voided in PG alone.
    NoTigerBeetleTransfer,
    /// TigerBeetle expired or voided the hold.
    TimedOut,
    /// TigerBeetle had posted the hold: a lost PG write is being repaired,
    /// or a post request in flight is being overtaken.
    FoundPosted,
}

/// What the poller writes to one row of a timed-out hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExpiryWrite {
    row_id: Uuid,
    status: TransactionStatus,
    reason: ExpiryReason,
}

/// Pure: what the poller writes to each pending row of a timed-out hold.
/// `answers` holds TigerBeetle's answer to voiding each of the hold's
/// transfers; each row takes its own transfer's answer, in its own posted
/// status.
///
/// A row with no TigerBeetle transfer is voided in PG alone: it can't be
/// posted through the API, and a transfer made without its id being recorded
/// expires in TigerBeetle on its own.
fn plan_expiry(
    rows: &[TransactionRecord],
    answers: &HashMap<u128, HoldResolution>,
) -> Vec<ExpiryWrite> {
    rows.iter()
        .filter_map(|row| {
            if row.tb_transfer_id == 0 {
                return Some(ExpiryWrite {
                    row_id: row.id,
                    status: TransactionStatus::Voided,
                    reason: ExpiryReason::NoTigerBeetleTransfer,
                });
            }
            let resolution = *answers.get(&row.tb_transfer_id)?;
            let update = plan_hold_update(
                HoldAction::Void,
                resolution,
                row.transaction_type.posted_status(),
            );
            let reason = match resolution {
                HoldResolution::Opposite => ExpiryReason::FoundPosted,
                _ => ExpiryReason::TimedOut,
            };
            Some(ExpiryWrite {
                row_id: row.id,
                status: update.row_status,
                reason,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::account_kind::AccountKind;
    use crate::domain::destination::Destination;
    use crate::domain::transaction::TransactionStatus::{Posted, Settled, Voided};
    use crate::domain::transaction::{TransactionDirection, TransactionType};
    use crate::service::hold::HoldResolution::{AlreadyApplied, Applied, Expired, Opposite};

    fn pending(transaction_type: TransactionType, tb_transfer_id: u128) -> TransactionRecord {
        TransactionRecord {
            id: Uuid::now_v7(),
            account_id: Uuid::now_v7(),
            account_kind: AccountKind::Pb,
            transaction_type,
            status: TransactionStatus::Pending,
            amount: 100,
            pool: None,
            direction: TransactionDirection::Inbound,
            source_ifsc: None,
            source_account: None,
            gateway_ref: None,
            timeout_seconds: Some(1),
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: None,
            tb_transfer_id,
            idempotency_key: None,
            correlation_id: None,
            reverses_transaction_id: None,
            destination: Destination::default(),
            category: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    fn statuses(writes: &[ExpiryWrite]) -> Vec<TransactionStatus> {
        writes.iter().map(|w| w.status).collect()
    }

    #[test]
    fn a_transfer_s_two_rows_share_one_hold() {
        let rows = [
            pending(TransactionType::Transfer, 7),
            pending(TransactionType::Deposit, 7),
        ];
        assert_eq!(distinct_holds(&rows), vec![7]);
    }

    #[test]
    fn a_split_refund_has_one_hold_per_row() {
        let rows = [
            pending(TransactionType::Payment, 7),
            pending(TransactionType::Payment, 8),
        ];
        assert_eq!(distinct_holds(&rows), vec![7, 8]);
    }

    #[test]
    fn a_row_without_a_tigerbeetle_transfer_is_not_sent_to_tigerbeetle() {
        let rows = [
            pending(TransactionType::Deposit, 0),
            pending(TransactionType::Payment, 7),
        ];
        assert_eq!(distinct_holds(&rows), vec![7]);
    }

    #[test]
    fn a_row_without_a_tigerbeetle_transfer_is_voided_in_pg_alone() {
        let untracked = pending(TransactionType::Deposit, 0);
        let tracked = pending(TransactionType::Payment, 7);
        let writes = plan_expiry(
            &[untracked.clone(), tracked.clone()],
            &HashMap::from([(7, Expired)]),
        );
        assert_eq!(
            writes,
            vec![
                ExpiryWrite {
                    row_id: untracked.id,
                    status: Voided,
                    reason: ExpiryReason::NoTigerBeetleTransfer,
                },
                ExpiryWrite {
                    row_id: tracked.id,
                    status: Voided,
                    reason: ExpiryReason::TimedOut,
                },
            ]
        );
    }

    #[test]
    fn an_expired_or_voided_hold_writes_voided() {
        let row = pending(TransactionType::Deposit, 7);
        for resolution in [Expired, Applied, AlreadyApplied] {
            let writes = plan_expiry(
                std::slice::from_ref(&row),
                &HashMap::from([(7, resolution)]),
            );
            assert_eq!(
                writes,
                vec![ExpiryWrite {
                    row_id: row.id,
                    status: Voided,
                    reason: ExpiryReason::TimedOut,
                }]
            );
        }
    }

    #[test]
    fn a_hold_tigerbeetle_posted_writes_each_row_s_posted_status() {
        let rows = [
            pending(TransactionType::Transfer, 7),
            pending(TransactionType::Deposit, 7),
            pending(TransactionType::Payment, 8),
        ];
        let writes = plan_expiry(&rows, &HashMap::from([(7, Opposite), (8, Opposite)]));
        assert_eq!(statuses(&writes), vec![Posted, Posted, Settled]);
        assert!(writes.iter().all(|w| w.reason == ExpiryReason::FoundPosted));
    }

    #[test]
    fn each_row_takes_its_own_hold_s_answer() {
        let rows = [
            pending(TransactionType::Payment, 7),
            pending(TransactionType::Payment, 8),
        ];
        let writes = plan_expiry(&rows, &HashMap::from([(7, Opposite), (8, Expired)]));
        assert_eq!(statuses(&writes), vec![Settled, Voided]);
    }
}
