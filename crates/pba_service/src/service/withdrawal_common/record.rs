//! Recording a withdrawal: the balance check, then its row, its destination
//! and its TigerBeetle transfer, at once or behind a hold, in one PG
//! transaction; or, when a concurrent request with the same key committed
//! first, replaying it.

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use super::{replay, NewWithdrawal, WithdrawalResult};
use crate::domain::account_kind::AccountKind;
use crate::domain::transaction::{
    TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};
use crate::error::AppError;
use crate::repository::ledger_repo::{LedgerRepo, WITHDRAWAL_SETTLEMENT_TB_ID};
use crate::repository::transaction_repo::TransactionRepo;
use crate::service::idempotency::committed_row_or;

/// The account a withdrawal debits.
#[derive(Debug, Clone, Copy)]
pub struct Debit {
    pub account_kind: AccountKind,
    pub account_id: Uuid,
    /// `Some("self")` for a PB account; `None` for a normal account.
    pub pool: Option<&'static str>,
    /// The TigerBeetle account debited: the self pool or the normal account.
    pub tb_account_id: u128,
    /// The TigerBeetle transfer code: 300 (PB) or 310 (normal).
    pub code: u16,
}

/// Refuses a withdrawal larger than what the account can give now: its
/// posted balance minus open holds. TigerBeetle stays the final guard.
async fn check_available(ledger: &LedgerRepo, debit: &Debit, amount: u64) -> Result<(), AppError> {
    let available = ledger
        .get_single_balance(debit.tb_account_id)
        .await?
        .available();
    if available < amount {
        return Err(AppError::InsufficientFunds {
            requested: amount,
            available,
        });
    }
    Ok(())
}

/// Checks the balance and records the withdrawal `request` asks for
/// (`record_withdrawal`), or replays the one a concurrent request with the
/// same key committed first.
///
/// Both requests can find the key unused before either commits. Once the
/// first commits, the later one fails before any money moves: the unique
/// index on the key makes its insert wait and then refuses it, or the
/// balance check sees what the first one took. Its transaction is rolled
/// back by then, so the key is looked up again on the pool, with no
/// connection or lock held (`committed_row_or`), and the row it finds is
/// replayed: the first withdrawal when the requests match,
/// `IdempotencyKeyConflict` when they don't. With no row, the error stands.
pub async fn record_or_replay(
    ledger: &LedgerRepo,
    transactions: &TransactionRepo,
    debit: &Debit,
    request: &NewWithdrawal<'_>,
    timeout: Option<u32>,
) -> Result<WithdrawalResult, AppError> {
    let recorded = match check_available(ledger, debit, request.amount).await {
        Ok(()) => record_withdrawal(ledger, transactions, debit, request, timeout).await,
        Err(error) => Err(error),
    };
    match (recorded, request.idempotency_key) {
        (Ok(row), _) => {
            tracing::info!(
                withdrawal_id = %row.id,
                account_kind = debit.account_kind.as_str(),
                account_id = %debit.account_id,
                amount = row.amount,
                status = row.status.as_str(),
                "Withdrawal recorded"
            );
            Ok(WithdrawalResult::from_row(&row))
        }
        (Err(error), Some(key)) => {
            let existing = committed_row_or(
                transactions,
                debit.account_kind,
                debit.account_id,
                key,
                error,
            )
            .await?;
            replay(
                &existing,
                debit.account_kind,
                debit.account_id,
                debit.pool,
                request,
                key,
            )
        }
        (Err(error), None) => Err(error),
    }
}

/// Records a withdrawal: its row, its destination and its TigerBeetle
/// transfer in one PG transaction, then commits. With `timeout` it is a hold
/// (`pending`, `correlation_id` = its id); otherwise it is made at once
/// (`settled`). Either way the row records its transfer's id. Every query
/// until commit runs on the transaction's connection. A refused insert rolls
/// the transaction back before returning, so a caller that replays the key
/// holds no connection; any other error before TigerBeetle moves the money
/// drops the transaction, which rolls the row back.
async fn record_withdrawal(
    ledger: &LedgerRepo,
    transactions: &TransactionRepo,
    debit: &Debit,
    request: &NewWithdrawal<'_>,
    timeout: Option<u32>,
) -> Result<TransactionRecord, AppError> {
    let mut tx = transactions.pool().begin().await?;
    let row = match insert_row(transactions, &mut tx, debit, request, timeout).await {
        Ok(row) => row,
        Err(e) => return Err(roll_back(tx, e).await),
    };
    let destination = &request.destination;
    if !destination.is_empty() {
        transactions
            .set_destination_in_tx(&mut tx, row.id, destination)
            .await?;
    }
    let tb_transfer_id = move_money(ledger, debit, request.amount, timeout).await?;
    // TigerBeetle has moved the money: a failure from here leaves the
    // transfer with no row.
    if let Err(e) = commit_row(transactions, tx, row.id, tb_transfer_id).await {
        tracing::error!(
            withdrawal_id = %row.id,
            tb_transfer_id = %tb_transfer_id,
            error = %e,
            "Withdrawal moved money in TigerBeetle, but its row was not committed"
        );
        return Err(e);
    }
    Ok(TransactionRecord {
        tb_transfer_id,
        destination_ifsc: destination.ifsc_str().map(str::to_string),
        destination_account_masked: destination.account_masked.clone(),
        destination_vpa: destination.vpa.clone(),
        ..row
    })
}

/// Rolls `tx` back and returns `error`. A failed rollback is logged, and
/// dropping `tx` leaves the rollback to the pool.
async fn roll_back(tx: PgTransaction<'_, Postgres>, error: AppError) -> AppError {
    if let Err(e) = tx.rollback().await {
        tracing::warn!(error = %e, "Failed to roll back a refused withdrawal row");
    }
    error
}

/// The withdrawal's row, in `tx`: `pending` for a hold, with its own id as
/// `correlation_id`, so the timeout poller groups it; `settled` otherwise,
/// with no `correlation_id`, as withdrawals made at once always were.
async fn insert_row(
    transactions: &TransactionRepo,
    tx: &mut PgTransaction<'_, Postgres>,
    debit: &Debit,
    request: &NewWithdrawal<'_>,
    timeout: Option<u32>,
) -> Result<TransactionRecord, AppError> {
    let id = Uuid::now_v7();
    let status = if timeout.is_some() {
        TransactionStatus::Pending
    } else {
        TransactionStatus::Settled
    };
    transactions
        .insert_in_tx(
            tx,
            id,
            debit.account_id,
            debit.account_kind,
            TransactionType::Withdrawal,
            status,
            request.amount,
            debit.pool,
            TransactionDirection::Outbound,
            None,
            None,
            request.gateway_ref,
            timeout,
            None,
            None,
            None,
            None,
            0,
            request.idempotency_key,
            timeout.map(|_| id),
            None,
        )
        .await
}

/// Records the withdrawal's TigerBeetle transfer on its row, in `tx`, and
/// commits.
async fn commit_row(
    transactions: &TransactionRepo,
    mut tx: PgTransaction<'_, Postgres>,
    id: Uuid,
    tb_transfer_id: u128,
) -> Result<(), AppError> {
    transactions
        .update_tb_transfer_id_in_tx(&mut tx, id, tb_transfer_id)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Moves the money in TigerBeetle, from the debited account to the
/// withdrawal settlement account: a pending transfer when `timeout` is set,
/// a posted one otherwise. Returns the transfer's id. An account that holds
/// less is `InsufficientFunds` with what it can give now.
async fn move_money(
    ledger: &LedgerRepo,
    debit: &Debit,
    amount: u64,
    timeout: Option<u32>,
) -> Result<u128, AppError> {
    let moved = match timeout {
        Some(seconds) => {
            ledger
                .create_pending_transfer(
                    debit.tb_account_id,
                    WITHDRAWAL_SETTLEMENT_TB_ID,
                    amount,
                    debit.code,
                    seconds,
                )
                .await
        }
        None => {
            ledger
                .create_posted_transfer(
                    debit.tb_account_id,
                    WITHDRAWAL_SETTLEMENT_TB_ID,
                    amount,
                    debit.code,
                )
                .await
        }
    };
    match moved {
        Err(AppError::ExceedsBalance) => {
            let available = ledger
                .get_single_balance(debit.tb_account_id)
                .await?
                .available();
            Err(AppError::InsufficientFunds {
                requested: amount,
                available,
            })
        }
        Err(e) => {
            tracing::error!(error = %e, "TigerBeetle refused the withdrawal; rolling back its row");
            Err(e)
        }
        moved => moved,
    }
}
