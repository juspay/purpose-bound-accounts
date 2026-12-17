//! Turns a failed `INSERT INTO transactions` into an `AppError`.

use crate::error::AppError;

/// The unique index that allows one idempotency key per account.
const IDEMPOTENCY_KEY_INDEX: &str = "uq_transactions_idempotency";

/// Maps an insert error. Requests that don't serialise on a row lock check
/// the key, find nothing, and insert; if two carry the same key, the unique
/// index rejects the one that commits second. That is a conflict for the
/// caller, not a server error.
pub fn map_insert_error(err: sqlx::Error, idempotency_key: Option<&str>) -> AppError {
    if let (sqlx::Error::Database(db), Some(key)) = (&err, idempotency_key) {
        if db.constraint() == Some(IDEMPOTENCY_KEY_INDEX) {
            return AppError::IdempotencyKeyConflict(format!(
                "idempotency key '{key}' was already used by another request"
            ));
        }
    }
    AppError::DatabaseError(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::error::{DatabaseError, ErrorKind};
    use std::error::Error as StdError;
    use std::fmt;

    /// A database error that names the constraint it violated.
    #[derive(Debug)]
    struct ConstraintViolation(&'static str);

    impl fmt::Display for ConstraintViolation {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "duplicate key value violates \"{}\"", self.0)
        }
    }

    impl StdError for ConstraintViolation {}

    impl DatabaseError for ConstraintViolation {
        fn message(&self) -> &str {
            "duplicate key value"
        }
        fn constraint(&self) -> Option<&str> {
            Some(self.0)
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
            ErrorKind::UniqueViolation
        }
    }

    fn violation(constraint: &'static str) -> sqlx::Error {
        sqlx::Error::Database(Box::new(ConstraintViolation(constraint)))
    }

    #[test]
    fn used_idempotency_key_is_a_conflict() {
        match map_insert_error(violation(IDEMPOTENCY_KEY_INDEX), Some("k-1")) {
            AppError::IdempotencyKeyConflict(msg) => assert!(msg.contains("'k-1'"), "{msg}"),
            other => panic!("expected IdempotencyKeyConflict, got {other:?}"),
        }
    }

    #[test]
    fn other_constraint_is_a_database_error() {
        assert!(matches!(
            map_insert_error(violation("transactions_pkey"), Some("k-1")),
            AppError::DatabaseError(_)
        ));
    }

    #[test]
    fn insert_without_a_key_is_a_database_error() {
        assert!(matches!(
            map_insert_error(violation(IDEMPOTENCY_KEY_INDEX), None),
            AppError::DatabaseError(_)
        ));
    }

    #[test]
    fn non_database_error_is_a_database_error() {
        assert!(matches!(
            map_insert_error(sqlx::Error::RowNotFound, Some("k-1")),
            AppError::DatabaseError(_)
        ));
    }
}
