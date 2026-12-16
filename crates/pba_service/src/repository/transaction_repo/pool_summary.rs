//! Pool totals summed from the rows, for the admin dashboard.

use super::{PoolSummary, PoolSummaryExtended, TransactionRepo};
use crate::error::AppError;

impl TransactionRepo {
    pub async fn pool_summary(&self) -> Result<PoolSummary, AppError> {
        let rows: Vec<(Option<String>, String, String, i64)> = sqlx::query_as(
            r#"
            SELECT pool, direction, status, COALESCE(SUM(amount), 0)::bigint AS total
            FROM transactions
            WHERE status IN ('posted', 'settled', 'pending')
            GROUP BY pool, direction, status
            "#,
        )
        .fetch_all(&self.pool)
        .await?;

        let mut summary = PoolSummary::default();
        for (pool, direction, status, total) in rows {
            let amt = total as u64;
            let pool_str = pool.as_deref().unwrap_or("");
            match (pool_str, direction.as_str(), status.as_str()) {
                ("self", "inbound", "posted" | "settled") => summary.self_inbound += amt,
                ("self", "outbound", "posted" | "settled") => summary.self_outbound += amt,
                ("others", "inbound", "posted" | "settled") => summary.others_inbound += amt,
                ("others", "outbound", "posted" | "settled") => summary.others_outbound += amt,
                ("self", "inbound", "pending") => summary.pending_self += amt,
                ("others", "inbound", "pending") => summary.pending_others += amt,
                _ => {}
            }
        }
        Ok(summary)
    }

    pub async fn pool_summary_extended(&self) -> Result<PoolSummaryExtended, AppError> {
        let rows: Vec<(Option<String>, String, String, i64)> = sqlx::query_as(
            r#"
            SELECT pool, direction, status, COALESCE(SUM(amount), 0)::bigint AS total
            FROM transactions
            WHERE status IN ('posted', 'settled', 'pending')
            GROUP BY pool, direction, status
            "#,
        )
        .fetch_all(&self.pool)
        .await?;

        let mut summary = PoolSummaryExtended::default();
        for (pool, direction, status, total) in rows {
            let amt = total as u64;
            let pool_str = pool.as_deref().unwrap_or("");
            match (pool_str, direction.as_str(), status.as_str()) {
                ("self", "inbound", "posted" | "settled") => summary.self_inbound += amt,
                ("self", "outbound", "posted" | "settled") => summary.self_outbound += amt,
                ("others", "inbound", "posted" | "settled") => summary.others_inbound += amt,
                ("others", "outbound", "posted" | "settled") => summary.others_outbound += amt,
                ("self", "inbound", "pending") => summary.pending_self_inbound += amt,
                ("self", "outbound", "pending") => summary.pending_self_outbound += amt,
                ("others", "inbound", "pending") => summary.pending_others_inbound += amt,
                ("others", "outbound", "pending") => summary.pending_others_outbound += amt,
                _ => {}
            }
        }
        Ok(summary)
    }
}
