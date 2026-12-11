use std::sync::Arc;
use std::time::Duration;

use crate::repository::transaction_repo::TransactionRepo;

pub async fn run_pending_timeout_poller(
    transaction_repo: Arc<TransactionRepo>,
    poll_interval_seconds: u64,
) {
    let interval = Duration::from_secs(poll_interval_seconds);
    tracing::info!(
        poll_interval_seconds,
        "Starting pending-transaction timeout poller"
    );

    loop {
        tokio::time::sleep(interval).await;

        match transaction_repo.find_timed_out_pending().await {
            Ok(timed_out) => {
                // Track which correlation_ids we've already handled this cycle
                // so we don't update the same pair twice (both legs will be
                // returned by find_timed_out_pending).
                let mut handled_correlations = std::collections::HashSet::new();

                for txn in timed_out {
                    // For transfer pairs, void both legs atomically by correlation_id.
                    // For solo deposits (correlation_id IS NULL), use the per-row update.
                    if let Some(correlation_id) = txn.correlation_id {
                        if !handled_correlations.insert(correlation_id) {
                            // Already handled this pair via the other leg in this cycle.
                            continue;
                        }
                        match sqlx::query(
                            r#"UPDATE transactions
                               SET status = 'voided', updated_at = now()
                               WHERE correlation_id = $1 AND status = 'pending'"#,
                        )
                        .bind(correlation_id)
                        .execute(transaction_repo.pool())
                        .await
                        {
                            Ok(result) => {
                                tracing::warn!(
                                    correlation_id = %correlation_id,
                                    rows_voided = result.rows_affected(),
                                    "Pending transaction timed out and voided (all legs)"
                                );
                            }
                            Err(e) => {
                                tracing::error!(
                                    correlation_id = %correlation_id,
                                    error = %e,
                                    "Failed to void timed-out transfer legs"
                                );
                            }
                        }
                    } else {
                        // Solo deposit: void only if the row is still pending.
                        match transaction_repo.void_if_pending(txn.id).await {
                            Ok(true) => {
                                tracing::warn!(
                                    transaction_id = %txn.id,
                                    account_id = %txn.account_id,
                                    gateway_ref = txn.gateway_ref.as_deref().unwrap_or("none"),
                                    amount = txn.amount,
                                    "Pending solo transaction timed out and voided"
                                );
                            }
                            Ok(false) => {
                                tracing::debug!(
                                    transaction_id = %txn.id,
                                    "Timed-out transaction was resolved before the poller reached it"
                                );
                            }
                            Err(e) => {
                                tracing::error!(
                                    transaction_id = %txn.id,
                                    error = %e,
                                    "Failed to update timed-out transaction status"
                                );
                            }
                        }
                    }
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "Failed to query timed-out pending transactions");
            }
        }
    }
}
