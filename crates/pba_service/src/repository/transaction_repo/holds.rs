//! Pending rows: the holds of an account, the holds past their timeout, and
//! the lock the poller takes on a hold's rows, which refund, withdrawal and
//! transfer-to-a-normal-account post or void hold too.

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use super::{TransactionRepo, TransactionRow};
use crate::domain::transaction::TransactionRecord;
use crate::error::AppError;

impl TransactionRepo {
    pub async fn list_pending_by_account(
        &self,
        account_id: Uuid,
    ) -> Result<Vec<TransactionRecord>, AppError> {
        let rows = sqlx::query_as::<_, TransactionRow>(
            r#"
            SELECT id, account_id, account_kind, type, status, amount, pool, direction,
                   source_ifsc, source_account, gateway_ref, timeout_seconds,
                   merchant_id, merchant_mcc, description, funding_type,
                   tb_transfer_id::text as tb_transfer_id, idempotency_key, correlation_id,
                   reverses_transaction_id, destination_ifsc, destination_account_masked, destination_vpa,
                   category, created_at, updated_at
            FROM transactions
            WHERE account_id = $1 AND status = 'pending'
            ORDER BY created_at DESC
            "#,
        )
        .bind(account_id)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows.into_iter().map(|r| r.into_domain()).collect())
    }

    pub async fn find_timed_out_pending(&self) -> Result<Vec<TransactionRecord>, AppError> {
        let rows = sqlx::query_as::<_, TransactionRow>(
            r#"
            SELECT id, account_id, account_kind, type, status, amount, pool, direction,
                   source_ifsc, source_account, gateway_ref, timeout_seconds,
                   merchant_id, merchant_mcc, description, funding_type,
                   tb_transfer_id::text as tb_transfer_id, idempotency_key, correlation_id,
                   reverses_transaction_id, destination_ifsc, destination_account_masked, destination_vpa,
                   category, created_at, updated_at
            FROM transactions
            WHERE status = 'pending'
              AND timeout_seconds IS NOT NULL
              AND created_at + timeout_seconds * interval '1 second' < now()
            "#,
        )
        .fetch_all(&self.pool)
        .await?;

        Ok(rows.into_iter().map(|r| r.into_domain()).collect())
    }

    /// Locks every row of the hold `id` belongs to: the rows sharing
    /// `correlation_id`, or the row alone when it has none. Rows another
    /// transaction holds are skipped (`SKIP LOCKED`); if any is, returns
    /// `None`, and the caller should leave the hold for now. Post and void of
    /// payment refunds, deposit refunds, withdrawals and transfers to normal
    /// accounts lock their rows, so this sees such a request in flight, not a
    /// deposit, a transfer into a PB account or a reversal one. Returns the
    /// rows whatever their status.
    pub async fn lock_pending_group_in_tx(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        id: Uuid,
        correlation_id: Option<Uuid>,
    ) -> Result<Option<Vec<TransactionRecord>>, AppError> {
        let (filter, key) = match correlation_id {
            Some(correlation_id) => ("correlation_id = $1", correlation_id),
            None => ("id = $1", id),
        };
        let total: i64 =
            sqlx::query_scalar(&format!("SELECT COUNT(*) FROM transactions WHERE {filter}"))
                .bind(key)
                .fetch_one(tx.as_mut())
                .await?;
        let rows = sqlx::query_as::<_, TransactionRow>(&format!(
            r#"
            SELECT id, account_id, account_kind, type, status, amount, pool, direction,
                   source_ifsc, source_account, gateway_ref, timeout_seconds,
                   merchant_id, merchant_mcc, description, funding_type,
                   tb_transfer_id::text as tb_transfer_id, idempotency_key, correlation_id,
                   reverses_transaction_id, destination_ifsc, destination_account_masked, destination_vpa,
                   category, created_at, updated_at
            FROM transactions
            WHERE {filter}
            ORDER BY created_at ASC, id ASC
            FOR UPDATE SKIP LOCKED
            "#
        ))
        .bind(key)
        .fetch_all(tx.as_mut())
        .await?;
        if rows.len() as i64 != total {
            return Ok(None);
        }
        Ok(Some(rows.into_iter().map(|r| r.into_domain()).collect()))
    }
}
