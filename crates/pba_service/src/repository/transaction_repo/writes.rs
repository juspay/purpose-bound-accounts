//! Writes: new rows, and changes to a row's status, TigerBeetle id,
//! withdrawal destination or transfer category.

use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use super::{TransactionRepo, TransactionRow};
use crate::domain::destination::Destination;
use crate::domain::transaction::{
    TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};
use crate::error::AppError;

/// The advisory lock on one account's idempotency key, held until the
/// transaction ends. `$1` is the key's text, scoped like the unique index on
/// the key: account kind, account id, key. Two keys whose texts hash alike
/// only take turns.
const LOCK_IDEMPOTENCY_KEY_SQL: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))";

impl TransactionRepo {
    /// Inserts one row in `tx`. A row with an idempotency key first takes the
    /// key's lock, held until `tx` ends, so a request that failed meanwhile
    /// waits for this one before it looks the key up again
    /// (`wait_for_idempotency_key`).
    #[allow(clippy::too_many_arguments)]
    pub async fn insert_in_tx(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        id: Uuid,
        account_id: Uuid,
        account_kind: crate::domain::account_kind::AccountKind,
        transaction_type: TransactionType,
        status: TransactionStatus,
        amount: u64,
        pool: Option<&str>,
        direction: TransactionDirection,
        source_ifsc: Option<&str>,
        source_account: Option<&str>,
        gateway_ref: Option<&str>,
        timeout_seconds: Option<u32>,
        merchant_id: Option<&str>,
        merchant_mcc: Option<&str>,
        description: Option<&str>,
        funding_type: Option<&str>,
        tb_transfer_id: u128,
        idempotency_key: Option<&str>,
        correlation_id: Option<Uuid>,
        reverses_transaction_id: Option<Uuid>,
    ) -> Result<TransactionRecord, AppError> {
        if let Some(key) = idempotency_key {
            Self::lock_idempotency_key(tx, account_kind, account_id, key).await?;
        }
        let tb_id_str = tb_transfer_id.to_string();
        let row = sqlx::query_as::<_, TransactionRow>(
            r#"
            INSERT INTO transactions (id, account_id, account_kind, type, status, amount, pool, direction,
                                      source_ifsc, source_account, gateway_ref, timeout_seconds,
                                      merchant_id, merchant_mcc, description, funding_type,
                                      tb_transfer_id, idempotency_key, correlation_id, reverses_transaction_id)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17::numeric, $18, $19, $20)
            RETURNING id, account_id, account_kind, type, status, amount, pool, direction,
                      source_ifsc, source_account, gateway_ref, timeout_seconds,
                      merchant_id, merchant_mcc, description, funding_type,
                      tb_transfer_id::text as tb_transfer_id, idempotency_key, correlation_id,
                      reverses_transaction_id, destination_ifsc, destination_account_masked, destination_vpa,
                      category, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(account_id)
        .bind(account_kind.as_str())
        .bind(transaction_type.as_str())
        .bind(status.as_str())
        .bind(amount as i64)
        .bind(pool)
        .bind(direction.as_str())
        .bind(source_ifsc)
        .bind(source_account)
        .bind(gateway_ref)
        .bind(timeout_seconds.map(|s| s as i32))
        .bind(merchant_id)
        .bind(merchant_mcc)
        .bind(description)
        .bind(funding_type)
        .bind(&tb_id_str)
        .bind(idempotency_key)
        .bind(correlation_id)
        .bind(reverses_transaction_id)
        .fetch_one(tx.as_mut())
        .await?;

        Ok(row.into_domain())
    }

    /// Takes the lock on one account's idempotency key, held until `tx` ends.
    pub(super) async fn lock_idempotency_key(
        tx: &mut PgTransaction<'_, Postgres>,
        account_kind: crate::domain::account_kind::AccountKind,
        account_id: Uuid,
        key: &str,
    ) -> Result<(), AppError> {
        sqlx::query(LOCK_IDEMPOTENCY_KEY_SQL)
            .bind(format!("{}:{account_id}:{key}", account_kind.as_str()))
            .execute(tx.as_mut())
            .await?;
        Ok(())
    }

    pub async fn update_tb_transfer_id_in_tx(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        id: Uuid,
        tb_transfer_id: u128,
    ) -> Result<(), AppError> {
        let tb_id_str = tb_transfer_id.to_string();
        sqlx::query(
            r#"UPDATE transactions SET tb_transfer_id = $2::numeric, updated_at = now() WHERE id = $1"#,
        )
        .bind(id)
        .bind(&tb_id_str)
        .execute(tx.as_mut())
        .await?;
        Ok(())
    }

    /// Records the TigerBeetle transfer id on every row sharing
    /// `correlation_id`, inside `tx`: both legs of a pending transfer or
    /// reversal share one TigerBeetle transfer.
    pub async fn update_tb_transfer_id_by_correlation_in_tx(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        correlation_id: Uuid,
        tb_transfer_id: u128,
    ) -> Result<(), AppError> {
        sqlx::query(
            r#"UPDATE transactions
               SET tb_transfer_id = $1::numeric, updated_at = now()
               WHERE correlation_id = $2"#,
        )
        .bind(tb_transfer_id.to_string())
        .bind(correlation_id)
        .execute(tx.as_mut())
        .await?;
        Ok(())
    }

    /// Records where the withdrawal `id` pays out, inside `tx`, right after
    /// its insert. Stored for reconciliation; no rule reads it back.
    pub async fn set_destination_in_tx(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        id: Uuid,
        destination: &Destination,
    ) -> Result<(), AppError> {
        sqlx::query(
            r#"UPDATE transactions
               SET destination_ifsc = $2, destination_account_masked = $3,
                   destination_vpa = $4, updated_at = now()
               WHERE id = $1"#,
        )
        .bind(id)
        .bind(destination.ifsc_str())
        .bind(destination.account_masked.as_deref())
        .bind(destination.vpa.as_deref())
        .execute(tx.as_mut())
        .await?;
        Ok(())
    }

    /// Records the free-text `category` of the transfer leg `id`, inside
    /// `tx`, right after its insert. Stored for reporting; no rule reads it.
    pub async fn set_category_in_tx(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        id: Uuid,
        category: &str,
    ) -> Result<(), AppError> {
        sqlx::query(r#"UPDATE transactions SET category = $2, updated_at = now() WHERE id = $1"#)
            .bind(id)
            .bind(category)
            .execute(tx.as_mut())
            .await?;
        Ok(())
    }

    /// Sets one row's status inside `tx`. Callers pass the state TigerBeetle
    /// reported, so there is no status guard.
    pub async fn update_status_in_tx(
        &self,
        tx: &mut PgTransaction<'_, Postgres>,
        id: Uuid,
        new_status: TransactionStatus,
    ) -> Result<(), AppError> {
        sqlx::query(r#"UPDATE transactions SET status = $2, updated_at = now() WHERE id = $1"#)
            .bind(id)
            .bind(new_status.as_str())
            .execute(tx.as_mut())
            .await?;
        Ok(())
    }

    /// Sets the status of every row sharing `correlation_id` (both legs of a
    /// transfer). Callers pass the state TigerBeetle reported, so there is no
    /// status guard: it also corrects a row the poller voided too early.
    pub async fn update_status_by_correlation(
        &self,
        correlation_id: Uuid,
        new_status: TransactionStatus,
    ) -> Result<(), AppError> {
        sqlx::query(
            r#"UPDATE transactions SET status = $2, updated_at = now() WHERE correlation_id = $1"#,
        )
        .bind(correlation_id)
        .bind(new_status.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn update_status(
        &self,
        id: Uuid,
        new_status: TransactionStatus,
    ) -> Result<TransactionRecord, AppError> {
        let row = sqlx::query_as::<_, TransactionRow>(
            r#"
            UPDATE transactions SET status = $2, updated_at = now()
            WHERE id = $1
            RETURNING id, account_id, account_kind, type, status, amount, pool, direction,
                      source_ifsc, source_account, gateway_ref, timeout_seconds,
                      merchant_id, merchant_mcc, description, funding_type,
                      tb_transfer_id::text as tb_transfer_id, idempotency_key, correlation_id,
                      reverses_transaction_id, destination_ifsc, destination_account_masked, destination_vpa,
                      category, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(new_status.as_str())
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| AppError::TransactionNotFound(id.to_string()))?;

        Ok(row.into_domain())
    }
}
