//! Bounded waits for row locks.
//!
//! A status change holds its account's row lock while it talks to
//! TigerBeetle. Another status change on the same account waits for that
//! lock, holding a pooled connection; `lock_timeout` stops the wait, so a
//! stuck change can't tie up the pool.

use std::time::Duration;

use sqlx::{Postgres, Transaction};

use crate::error::AppError;

/// How long a status change waits for its account's row lock: well past how
/// long a change holds it while TigerBeetle answers promptly. A change stuck
/// on TigerBeetle can hold it longer (each of its calls is bounded by
/// `account_close::LEDGER_CALL_TIMEOUT`); the waiter then gives up first,
/// with a retryable error.
pub const STATUS_CHANGE_LOCK_TIMEOUT: Duration = Duration::from_secs(15);

/// `SET LOCAL lock_timeout`: every lock wait in `tx` gives up after
/// `timeout` with SQLSTATE 55P03, which `AppError::from` makes
/// `StatusChangeInProgress`. Ends with the transaction.
pub async fn set_lock_timeout(
    tx: &mut Transaction<'_, Postgres>,
    timeout: Duration,
) -> Result<(), AppError> {
    sqlx::query(&lock_timeout_sql(timeout))
        .execute(tx.as_mut())
        .await?;
    Ok(())
}

/// The `SET LOCAL lock_timeout` statement for `timeout`.
fn lock_timeout_sql(timeout: Duration) -> String {
    format!("SET LOCAL lock_timeout = '{}ms'", timeout.as_millis())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_timeout_is_set_in_milliseconds() {
        assert_eq!(
            lock_timeout_sql(Duration::from_secs(15)),
            "SET LOCAL lock_timeout = '15000ms'"
        );
    }
}
