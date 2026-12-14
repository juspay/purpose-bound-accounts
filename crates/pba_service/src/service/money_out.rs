//! What recording money out of an account shares, for withdrawals and
//! transfers to a normal account: what the debited TigerBeetle account can
//! give now, and rolling back the rows of a refused request.

use sqlx::{Postgres, Transaction as PgTransaction};

use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;

/// What the TigerBeetle account `tb_account_id` can give now: its posted
/// balance minus open holds.
pub async fn available(ledger: &LedgerRepo, tb_account_id: u128) -> Result<u64, AppError> {
    Ok(ledger.get_single_balance(tb_account_id).await?.available())
}

/// Refuses to take `amount` from the TigerBeetle account `tb_account_id`
/// when it can give less now (`InsufficientFunds`, with what it can give).
/// TigerBeetle stays the final guard.
pub async fn check_available(
    ledger: &LedgerRepo,
    tb_account_id: u128,
    amount: u64,
) -> Result<(), AppError> {
    refuse_more_than(available(ledger, tb_account_id).await?, amount)
}

/// `InsufficientFunds` when `amount` is more than `available`.
fn refuse_more_than(available: u64, amount: u64) -> Result<(), AppError> {
    if available < amount {
        return Err(AppError::InsufficientFunds {
            requested: amount,
            available,
        });
    }
    Ok(())
}

/// Rolls `tx` back and returns `error`, why its rows were refused. A failed
/// rollback is logged, and dropping `tx` leaves the rollback to the pool.
pub async fn roll_back(tx: PgTransaction<'_, Postgres>, error: AppError) -> AppError {
    if let Err(e) = tx.rollback().await {
        tracing::warn!(error = %e, refused_with = %error, "Failed to roll back refused rows");
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn up_to_what_is_available_is_allowed() {
        assert!(refuse_more_than(500, 499).is_ok());
        assert!(refuse_more_than(500, 500).is_ok());
    }

    #[test]
    fn more_than_what_is_available_is_refused_with_what_is() {
        assert!(matches!(
            refuse_more_than(500, 501),
            Err(AppError::InsufficientFunds {
                requested: 501,
                available: 500
            })
        ));
    }
}
