//! Pages and counts of rows, per account or across the ledger, for the API
//! and the admin pages.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{TransactionRepo, TransactionRow};
use crate::domain::transaction::TransactionRecord;
use crate::error::AppError;

impl TransactionRepo {
    pub async fn list_by_account(
        &self,
        account_kind: crate::domain::account_kind::AccountKind,
        account_id: Uuid,
        offset: i64,
        limit: i64,
        from_date: Option<DateTime<Utc>>,
        to_date: Option<DateTime<Utc>>,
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
            WHERE account_kind = $1 AND account_id = $2
              AND ($5::timestamptz IS NULL OR created_at >= $5)
              AND ($6::timestamptz IS NULL OR created_at <= $6)
            ORDER BY created_at DESC, id DESC
            LIMIT $3 OFFSET $4
            "#,
        )
        .bind(account_kind.as_str())
        .bind(account_id)
        .bind(limit)
        .bind(offset)
        .bind(from_date)
        .bind(to_date)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows.into_iter().map(|r| r.into_domain()).collect())
    }

    pub async fn count_by_account(
        &self,
        account_id: Uuid,
        from_date: Option<DateTime<Utc>>,
        to_date: Option<DateTime<Utc>>,
    ) -> Result<i64, AppError> {
        let row: (i64,) = sqlx::query_as(
            r#"
            SELECT COUNT(*) FROM transactions
            WHERE account_id = $1
              AND ($2::timestamptz IS NULL OR created_at >= $2)
              AND ($3::timestamptz IS NULL OR created_at <= $3)
            "#,
        )
        .bind(account_id)
        .bind(from_date)
        .bind(to_date)
        .fetch_one(&self.pool)
        .await?;

        Ok(row.0)
    }

    pub async fn list_all(
        &self,
        offset: i64,
        limit: i64,
        from_date: Option<DateTime<Utc>>,
        to_date: Option<DateTime<Utc>>,
        kind: Option<crate::domain::account_kind::AccountKind>,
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
            WHERE ($3::timestamptz IS NULL OR created_at >= $3)
              AND ($4::timestamptz IS NULL OR created_at <= $4)
              AND ($5::text IS NULL OR account_kind = $5)
            ORDER BY created_at DESC, id DESC
            LIMIT $1 OFFSET $2
            "#,
        )
        .bind(limit)
        .bind(offset)
        .bind(from_date)
        .bind(to_date)
        .bind(kind.as_ref().map(|k| k.as_str()))
        .fetch_all(&self.pool)
        .await?;

        Ok(rows.into_iter().map(|r| r.into_domain()).collect())
    }

    pub async fn count_all(
        &self,
        from_date: Option<DateTime<Utc>>,
        to_date: Option<DateTime<Utc>>,
        kind: Option<crate::domain::account_kind::AccountKind>,
    ) -> Result<i64, AppError> {
        let row: (i64,) = sqlx::query_as(
            r#"
            SELECT COUNT(*) FROM transactions
            WHERE ($1::timestamptz IS NULL OR created_at >= $1)
              AND ($2::timestamptz IS NULL OR created_at <= $2)
              AND ($3::text IS NULL OR account_kind = $3)
            "#,
        )
        .bind(from_date)
        .bind(to_date)
        .bind(kind.as_ref().map(|k| k.as_str()))
        .fetch_one(&self.pool)
        .await?;

        Ok(row.0)
    }
}
