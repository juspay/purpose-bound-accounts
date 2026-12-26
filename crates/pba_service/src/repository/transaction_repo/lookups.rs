//! Lookups of single rows and of the rows that share a correlation id or an
//! idempotency key, with the locked and in-transaction variants.

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use super::{TransactionRepo, TransactionRow};
use crate::domain::transaction::TransactionRecord;
use crate::error::AppError;

const FIND_BY_IDEMPOTENCY_KEY_SQL: &str = r#"
    SELECT id, account_id, account_kind, type, status, amount, pool, direction,
           source_ifsc, source_account, gateway_ref, timeout_seconds,
           merchant_id, merchant_mcc, description, funding_type,
           tb_transfer_id::text as tb_transfer_id, idempotency_key, correlation_id,
           reverses_transaction_id, destination_ifsc, destination_account_masked, destination_vpa,
           category, created_at, updated_at
    FROM transactions
    WHERE account_kind = $1 AND account_id = $2 AND idempotency_key = $3
"#;

impl TransactionRepo {
    pub async fn get_by_id(
        &self,
        id: Uuid,
        account_id: Uuid,
    ) -> Result<TransactionRecord, AppError> {
        let row = sqlx::query_as::<_, TransactionRow>(
            r#"
            SELECT id, account_id, account_kind, type, status, amount, pool, direction,
                   source_ifsc, source_account, gateway_ref, timeout_seconds,
                   merchant_id, merchant_mcc, description, funding_type,
                   tb_transfer_id::text as tb_transfer_id, idempotency_key, correlation_id,
                   reverses_transaction_id, destination_ifsc, destination_account_masked, destination_vpa,
                   category, created_at, updated_at
            FROM transactions
            WHERE id = $1 AND account_id = $2
            "#,
        )
        .bind(id)
        .bind(account_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| AppError::TransactionNotFound(id.to_string()))?;

        Ok(row.into_domain())
    }

    /// `get_by_id` under `SELECT … FOR UPDATE` in `tx`: other transactions
    /// that lock the same row wait until `tx` ends. A reversal locks the
    /// original transfer's row this way, so what is left to reverse is checked
    /// by one request at a time.
    pub async fn get_by_id_for_update(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        id: Uuid,
        account_id: Uuid,
    ) -> Result<TransactionRecord, AppError> {
        let row = sqlx::query_as::<_, TransactionRow>(
            r#"
            SELECT id, account_id, account_kind, type, status, amount, pool, direction,
                   source_ifsc, source_account, gateway_ref, timeout_seconds,
                   merchant_id, merchant_mcc, description, funding_type,
                   tb_transfer_id::text as tb_transfer_id, idempotency_key, correlation_id,
                   reverses_transaction_id, destination_ifsc, destination_account_masked, destination_vpa,
                   category, created_at, updated_at
            FROM transactions
            WHERE id = $1 AND account_id = $2
            FOR UPDATE
            "#,
        )
        .bind(id)
        .bind(account_id)
        .fetch_optional(tx.as_mut())
        .await?
        .ok_or_else(|| AppError::TransactionNotFound(id.to_string()))?;

        Ok(row.into_domain())
    }

    /// The solo deposit `deposit_id` on `account_id`. Any other row, including
    /// the PB-side leg of a transfer, is reported as `TransactionNotFound`: a
    /// transfer leg shares its TigerBeetle transfer with the other leg, so
    /// posting or voiding it through a deposit route would move the money and
    /// update only one of the two rows.
    pub async fn get_deposit(
        &self,
        deposit_id: Uuid,
        account_id: Uuid,
    ) -> Result<TransactionRecord, AppError> {
        let txn = self.get_by_id(deposit_id, account_id).await?;
        if !txn.is_deposit() {
            return Err(AppError::TransactionNotFound(deposit_id.to_string()));
        }
        Ok(txn)
    }

    pub async fn get_transaction(&self, id: Uuid) -> Result<TransactionRecord, AppError> {
        let row = sqlx::query_as::<_, TransactionRow>(
            r#"
            SELECT id, account_id, account_kind, type, status, amount, pool, direction,
                   source_ifsc, source_account, gateway_ref, timeout_seconds,
                   merchant_id, merchant_mcc, description, funding_type,
                   tb_transfer_id::text as tb_transfer_id, idempotency_key, correlation_id,
                   reverses_transaction_id, destination_ifsc, destination_account_masked, destination_vpa,
                   category, created_at, updated_at
            FROM transactions
            WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| AppError::TransactionNotFound(id.to_string()))?;

        Ok(row.into_domain())
    }

    pub async fn find_by_idempotency_key(
        &self,
        account_kind: crate::domain::account_kind::AccountKind,
        account_id: Uuid,
        key: &str,
    ) -> Result<Option<TransactionRecord>, AppError> {
        let row = sqlx::query_as::<_, TransactionRow>(FIND_BY_IDEMPOTENCY_KEY_SQL)
            .bind(account_kind.as_str())
            .bind(account_id)
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;

        Ok(row.map(|r| r.into_domain()))
    }

    /// `find_by_idempotency_key` inside `tx`, so a caller holding a row lock
    /// doesn't need a second pool connection, and sees every row committed
    /// before its lock was granted.
    pub async fn find_by_idempotency_key_in_tx(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        account_kind: crate::domain::account_kind::AccountKind,
        account_id: Uuid,
        key: &str,
    ) -> Result<Option<TransactionRecord>, AppError> {
        let row = sqlx::query_as::<_, TransactionRow>(FIND_BY_IDEMPOTENCY_KEY_SQL)
            .bind(account_kind.as_str())
            .bind(account_id)
            .bind(key)
            .fetch_optional(tx.as_mut())
            .await?;

        Ok(row.map(|r| r.into_domain()))
    }

    /// The row committed with `key`, if any, once no transaction holds the
    /// key: a request still writing a row with it commits or rolls back
    /// first. A request can see the money another same-key request moved
    /// before that request commits; waiting here, it finds that request's row.
    pub async fn wait_for_idempotency_key(
        &self,
        account_kind: crate::domain::account_kind::AccountKind,
        account_id: Uuid,
        key: &str,
    ) -> Result<Option<TransactionRecord>, AppError> {
        let mut tx = self.pool.begin().await?;
        Self::lock_idempotency_key(&mut tx, account_kind, account_id, key).await?;
        let row = self
            .find_by_idempotency_key_in_tx(&mut tx, account_kind, account_id, key)
            .await?;
        tx.commit().await?;
        Ok(row)
    }

    pub async fn find_by_correlation_id(
        &self,
        correlation_id: Uuid,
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
            WHERE correlation_id = $1
            ORDER BY created_at ASC
            "#,
        )
        .bind(correlation_id)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows.into_iter().map(|r| r.into_domain()).collect())
    }

    /// Locked variant of `find_by_correlation_id` — issues `SELECT … FOR UPDATE`
    /// inside the supplied transaction. Concurrent callers block until this
    /// transaction commits or rolls back, serialising refund/reversal flows.
    /// Rows are locked in `(created_at, id)` order, as the timeout poller
    /// locks a group (`lock_pending_group_in_tx`): the legs of a transfer
    /// share their `created_at`, so the id keeps the order the same for
    /// every caller.
    pub async fn find_by_correlation_id_for_update(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        correlation_id: Uuid,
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
            WHERE correlation_id = $1
            ORDER BY created_at ASC, id ASC
            FOR UPDATE
            "#,
        )
        .bind(correlation_id)
        .fetch_all(&mut **tx)
        .await?;

        Ok(rows.into_iter().map(|r| r.into_domain()).collect())
    }
}
