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

/// SQLSTATE `lock_not_available`: a lock wait ran past `lock_timeout`.
const LOCK_NOT_AVAILABLE: &str = "55P03";

/// `SET LOCAL lock_timeout`: every lock wait in `tx` gives up after
/// `timeout` with SQLSTATE 55P03. Ends with the transaction.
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

/// Maps an error from taking an account's row lock for a status change: a
/// wait that ran past `lock_timeout` means another status change holds the
/// account, and is `StatusChangeInProgress`.
pub fn map_status_lock_error(err: sqlx::Error) -> AppError {
    match &err {
        sqlx::Error::Database(db) if db.code().as_deref() == Some(LOCK_NOT_AVAILABLE) => {
            AppError::StatusChangeInProgress
        }
        _ => AppError::DatabaseError(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::error::{DatabaseError, ErrorKind};
    use std::borrow::Cow;
    use std::error::Error as StdError;
    use std::fmt;

    /// A database error with a SQLSTATE code.
    #[derive(Debug)]
    struct Coded(&'static str);

    impl fmt::Display for Coded {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "database error {}", self.0)
        }
    }

    impl StdError for Coded {}

    impl DatabaseError for Coded {
        fn message(&self) -> &str {
            "database error"
        }
        fn code(&self) -> Option<Cow<'_, str>> {
            Some(Cow::Borrowed(self.0))
        }
        fn as_error(&self) -> &(dyn StdError + Send + Sync + 'static) {
            self
        }
        fn as_error_mut(&mut self) -> &mut (dyn StdError + Send + Sync + 'static) {
            self
        }
        fn into_error(self: Box<Self>) -> Box<dyn StdError + Send + Sync + 'static> {
            self
        }
        fn kind(&self) -> ErrorKind {
            ErrorKind::Other
        }
    }

    #[test]
    fn a_lock_wait_that_timed_out_is_a_status_change_in_progress() {
        let err = sqlx::Error::Database(Box::new(Coded(LOCK_NOT_AVAILABLE)));
        assert!(matches!(
            map_status_lock_error(err),
            AppError::StatusChangeInProgress
        ));
    }

    #[test]
    fn any_other_database_error_stays_a_database_error() {
        let err = sqlx::Error::Database(Box::new(Coded("40P01")));
        assert!(matches!(
            map_status_lock_error(err),
            AppError::DatabaseError(_)
        ));
        assert!(matches!(
            map_status_lock_error(sqlx::Error::RowNotFound),
            AppError::DatabaseError(_)
        ));
    }

    #[test]
    fn the_lock_timeout_is_set_in_milliseconds() {
        assert_eq!(
            lock_timeout_sql(Duration::from_secs(15)),
            "SET LOCAL lock_timeout = '15000ms'"
        );
    }
}
