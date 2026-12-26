//! The rows that reverse another row (payment refunds and transfer
//! reversals), and the sums of what is already refunded or reversed.

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use super::{TransactionRepo, TransactionRow};
use crate::domain::transaction::TransactionRecord;
use crate::error::AppError;

impl TransactionRepo {
    /// One of the pending or posted reversal rows, if any, whose
    /// `reverses_transaction_id` matches the given original transfer's
    /// source-side row id: the normal-side row of a reversal (the only row in a
    /// reversal pair that carries `reverses_transaction_id`).
    pub async fn find_reversal_of(
        &self,
        original_source_id: Uuid,
    ) -> Result<Option<TransactionRecord>, AppError> {
        let row = sqlx::query_as::<_, TransactionRow>(
            r#"
            SELECT id, account_id, account_kind, type, status, amount, pool, direction,
                   source_ifsc, source_account, gateway_ref, timeout_seconds,
                   merchant_id, merchant_mcc, description, funding_type,
                   tb_transfer_id::text as tb_transfer_id, idempotency_key, correlation_id,
                   reverses_transaction_id, created_at, updated_at
            FROM transactions
            WHERE reverses_transaction_id = $1
              AND status IN ('pending', 'posted')
            "#,
        )
        .bind(original_source_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(|r| r.into_domain()))
    }

    /// Every row that reverses `original_row_id`, oldest first, whatever its
    /// type and status: the legs of a payment refund, the normal-side row of a
    /// transfer reversal.
    pub async fn find_reversals_of(
        &self,
        original_row_id: Uuid,
    ) -> Result<Vec<TransactionRecord>, AppError> {
        let rows = sqlx::query_as::<_, TransactionRow>(
            r#"
            SELECT id, account_id, account_kind, type, status, amount, pool, direction,
                   source_ifsc, source_account, gateway_ref, timeout_seconds,
                   merchant_id, merchant_mcc, description, funding_type,
                   tb_transfer_id::text as tb_transfer_id, idempotency_key, correlation_id,
                   reverses_transaction_id, created_at, updated_at
            FROM transactions
            WHERE reverses_transaction_id = $1
            ORDER BY created_at ASC, id ASC
            "#,
        )
        .bind(original_row_id)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows.into_iter().map(|r| r.into_domain()).collect())
    }

    /// Sum the `amount` of every row whose `reverses_transaction_id` matches.
    /// Type-agnostic. Used by `pb_payment_service::refund_payment` to compute
    /// per-pool remaining-unrefunded. Returns 0 when no rows match.
    pub async fn sum_refunds_of(&self, original_row_id: Uuid) -> Result<u64, AppError> {
        let row: (Option<i64>,) = sqlx::query_as(
            r#"SELECT COALESCE(SUM(amount), 0)::bigint
               FROM transactions
               WHERE reverses_transaction_id = $1
                 AND status IN ('pending', 'settled')"#,
        )
        .bind(original_row_id)
        .fetch_one(&self.pool)
        .await?;

        Ok(row.0.unwrap_or(0) as u64)
    }

    /// Locked variant of `sum_refunds_of` — runs inside the supplied transaction
    /// so reads see the same snapshot as the caller's `FOR UPDATE` lock.
    pub async fn sum_refunds_of_in_tx(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        original_row_id: Uuid,
    ) -> Result<u64, AppError> {
        let row: (Option<i64>,) = sqlx::query_as(
            r#"SELECT COALESCE(SUM(amount), 0)::bigint
               FROM transactions
               WHERE reverses_transaction_id = $1
                 AND status IN ('pending', 'settled')"#,
        )
        .bind(original_row_id)
        .fetch_one(&mut **tx)
        .await?;

        Ok(row.0.unwrap_or(0) as u64)
    }

    /// Sum of the rows that reverse `original_row_id` and are not voided, of
    /// any type: pending and posted reversals count, a voided one frees its
    /// amount. Runs in `tx`, after the caller locked the original, so it sees
    /// every reversal committed before the lock was granted.
    pub async fn sum_reversals_of_in_tx(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        original_row_id: Uuid,
    ) -> Result<u64, AppError> {
        let total: i64 = sqlx::query_scalar(
            r#"SELECT COALESCE(SUM(amount), 0)::bigint
               FROM transactions
               WHERE reverses_transaction_id = $1
                 AND status <> 'voided'"#,
        )
        .bind(original_row_id)
        .fetch_one(tx.as_mut())
        .await?;

        u64::try_from(total).map_err(|_| {
            AppError::DatabaseError(format!(
                "reversals of {original_row_id} sum to a negative amount: {total}"
            ))
        })
    }
}
