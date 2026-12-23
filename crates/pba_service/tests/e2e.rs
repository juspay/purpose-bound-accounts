use std::sync::Arc;

use cucumber::World as _;
use pba_client::error::{ProvideErrorMetadata, SdkError};
use pba_client::Client;

mod common;
mod steps;

#[derive(Debug, cucumber::World)]
pub struct PbaWorld {
    client: Arc<Client>,
    /// Current account ID being operated on
    account_id: Option<String>,
    /// Last deposit result
    last_deposit_pool: Option<String>,
    /// Last deposit ID (for two-phase deposit tracking)
    last_deposit_id: Option<String>,
    /// Last payment result
    last_payment: Option<PaymentResult>,
    last_payment_gateway_ref: Option<String>,
    /// Payment ID stashed for cross-call comparison (e.g. idempotency replay)
    remembered_payment_id: Option<String>,
    /// Per-account transactions listing (separate from the all-transactions view)
    last_account_transactions_correlation_ids: Option<Vec<Option<String>>>,
    last_account_transactions_types: Option<Vec<String>>,
    /// Last error (for negative test cases)
    last_error: Option<PbaError>,
    /// Purpose types from list operation
    purpose_types_count: Option<usize>,
    /// Last purpose type fetched
    last_purpose_code: Option<String>,
    last_purpose_mccs_count: Option<usize>,
    /// Last balance
    last_balance: Option<BalanceResult>,
    /// Last account status
    last_account_status: Option<String>,
    /// Last withdrawal amount
    last_withdrawal_amount: Option<i64>,
    last_withdrawal_gateway_ref: Option<String>,
    /// Results from concurrent payment tests
    concurrent_successes: Option<usize>,
    concurrent_failures: Option<usize>,
    /// All-transactions results
    all_transactions_total: Option<i64>,
    all_transactions_count: Option<usize>,
    all_transactions_types: Option<Vec<String>>,
    all_transactions_account_ids: Option<Vec<String>>,
    /// Last deposit funding type
    last_funding_type: Option<String>,
    /// All-transactions funding types
    all_transactions_funding_types: Option<Vec<Option<String>>>,
    /// Last normal-account ID
    last_normal_account_id: Option<String>,
    /// Last normal-account holder_id
    last_normal_holder_id: Option<String>,
    /// Last normal-account origin_ifsc
    last_normal_origin_ifsc: Option<String>,
    /// Last normal-account deposit ID
    last_normal_deposit_id: Option<String>,
    /// Last normal-account deposit status
    last_normal_deposit_status: Option<String>,
    /// Last normal-account balance
    last_normal_balance: Option<i64>,
    /// Last normal-account deposit ID set (for idempotency comparison)
    last_normal_deposit_ids: Option<Vec<String>>,
    /// Last transfer ID
    last_transfer_id: Option<String>,
    /// Last transfer status
    last_transfer_status: Option<String>,
    /// Last transfer correlation_id
    last_transfer_correlation_id: Option<String>,
    /// Last set of transfer IDs (for idempotency replay)
    last_transfer_ids: Option<Vec<String>>,
    /// Source-side transaction fields (populated by correlation_id assertion step)
    last_source_txn_type: Option<String>,
    last_source_txn_direction: Option<String>,
    /// Destination-side transaction fields (populated by correlation_id assertion step)
    last_dest_txn_type: Option<String>,
    last_dest_txn_pool: Option<String>,
    last_dest_txn_funding_type: Option<String>,
    /// Last reversal ID
    last_reversal_id: Option<String>,
    /// Last reversal status
    last_reversal_status: Option<String>,
    /// Last reversal correlation_id
    last_reversal_correlation_id: Option<String>,
    /// Last reversal's original_amount (echoes the original transfer's amount)
    last_reversal_original_amount: Option<i64>,
    /// Last reversal's remaining_reversible (what is left to reverse)
    last_reversal_remaining: Option<i64>,
    /// Last refund correlation_id
    last_refund_correlation_id: Option<String>,
    /// Last refund's amount_to_self
    last_refund_amount_to_self: Option<i64>,
    /// Last refund's amount_to_others
    last_refund_amount_to_others: Option<i64>,
    /// Last refund's remaining_refundable (after this refund)
    last_refund_remaining: Option<i64>,
    /// Last refund's status string (e.g. "pending", "completed")
    last_refund_status: Option<String>,
    /// A pending normal → PB transfer, kept apart from `last_transfer_id`
    /// (see `steps::account_status_steps`)
    pending_transfer_id: Option<String>,
    /// Previous refund correlation_id (snapshot used by idempotency-replay assertion)
    previous_refund_correlation_id: Option<String>,
    /// Total refunded amount across a concurrent-refund burst
    concurrent_refund_total_amount: Option<i64>,
    /// Correlation ids of the successful refunds in a concurrent burst
    concurrent_refund_correlation_ids: Option<Vec<String>>,
    /// One outcome per request sent at once with the same idempotency key:
    /// `ok <result>` or `error <kind>` (see `steps::concurrent_key_steps`)
    concurrent_outcomes: Option<Vec<String>>,
    /// Each concurrent reversal's reversal id, or its error kind
    concurrent_reversals: Option<Vec<Result<String, String>>>,
    /// Last deposit refund the service returned
    last_deposit_refund: Option<DepositRefundResult>,
    /// The deposit refund recorded before the last one, to compare a replay
    previous_deposit_refund: Option<DepositRefundResult>,
    /// Each concurrent deposit refund's refund id, or its error kind
    concurrent_deposit_refunds: Option<Vec<Result<String, String>>>,
    /// Posted credits of a funding source, noted before a refund
    noted_funding_source_credits: Option<u128>,
    /// Last withdrawal a withdrawal step got back, and the id of the one
    /// before it (to compare a replay)
    last_withdrawal: Option<WithdrawalSeen>,
    previous_withdrawal_id: Option<String>,
    /// Each concurrent withdrawal's withdrawal id, or its error kind
    concurrent_withdrawals: Option<Vec<Result<String, String>>>,
    /// A tag unique to this scenario run. Steps add it to values that are
    /// unique across the whole database, such as normal-account idempotency
    /// keys, so a scenario run again against the same database starts afresh
    run_tag: String,
    /// The normal account a create returned before the last one (to compare
    /// a replay), and the last one a keyed create returned
    previous_normal_account_id: Option<String>,
    last_normal_create: Option<CreatedNormalAccount>,
    /// Each concurrent normal account create's account id, or its error kind
    concurrent_normal_account_creates: Option<Vec<Result<String, String>>>,
    /// Holders of the normal accounts the last list returned, and its total
    listed_normal_account_holders: Option<Vec<String>>,
    listed_normal_accounts_total: Option<i64>,
    /// Last transfer to a normal account a step got back, and the id of the
    /// one before it (to compare a replay)
    last_pb_transfer: Option<PbTransferSeen>,
    previous_pb_transfer_id: Option<String>,
    /// Each concurrent transfer to a normal account's transfer id, or its
    /// error kind
    concurrent_pb_transfers: Option<Vec<Result<String, String>>>,
    /// Connection to the e2e database, opened on first use by steps that
    /// read or rewrite rows directly (see `steps::hold_steps`)
    db: Option<sqlx::PgPool>,
}

#[derive(Debug, Clone)]
pub struct PaymentResult {
    pub payment_id: String,
    pub amount: i64,
    pub from_others: i64,
    pub from_self: i64,
}

/// A deposit refund the service returned: its id, status and what it left
/// to refund.
#[derive(Debug, Clone)]
pub struct DepositRefundResult {
    pub id: String,
    pub status: String,
    pub remaining: i64,
}

#[derive(Debug, Clone)]
pub struct BalanceResult {
    pub self_contribution: i64,
    pub others_contribution: i64,
    pub total: i64,
}

#[derive(Debug, Clone)]
pub struct PbaError {
    pub kind: String,
    pub message: Option<String>,
}

/// A withdrawal as a withdrawal operation returned it (PB or normal account).
#[derive(Debug, Clone)]
pub struct WithdrawalSeen {
    pub id: String,
    pub status: String,
    pub amount: i64,
    pub ifsc: Option<String>,
    pub account: Option<String>,
    pub vpa: Option<String>,
}

/// A normal account as a keyed create returned it.
#[derive(Debug, Clone)]
pub struct CreatedNormalAccount {
    pub id: String,
    pub label: Option<String>,
    pub status: String,
}

/// A transfer to a normal account as a PB transfer operation returned it.
#[derive(Debug, Clone)]
pub struct PbTransferSeen {
    pub id: String,
    pub status: String,
    pub amount: i64,
    pub pool: String,
    pub category: Option<String>,
    pub correlation_id: String,
}

/// The Smithy error shape the server named in `x-amzn-errortype`, without the
/// trailing `Error`: `AccountNotActiveError` → `AccountNotActive`.
/// "unknown" means the response carried no error type (for example, the call
/// failed before the server answered).
///
/// Panics when the server named a shape but the SDK returned it as
/// `Unhandled`: the operation's Smithy model doesn't list that error, so SDK
/// callers can't match on it. `code()` alone would still return the name.
pub fn error_kind<E, R>(err: &SdkError<E, R>) -> String
where
    E: ProvideErrorMetadata + std::error::Error,
{
    let Some(code) = err.code() else {
        return "unknown".to_string();
    };
    if err.as_service_error().is_some_and(is_unhandled) {
        panic!(
            "{code} reached the SDK as Unhandled: add it to this operation's errors in the Smithy model"
        );
    }
    code.strip_suffix("Error").unwrap_or(code).to_string()
}

/// Whether a generated operation error is the `Unhandled` variant rather than
/// a typed one. The generated `Display` writes "unhandled error" for that
/// variant and nothing else; `check_unhandled_detection` fails the run if a
/// regenerated SDK changes this.
fn is_unhandled<E: std::error::Error>(err: &E) -> bool {
    err.to_string().starts_with("unhandled error")
}

/// Fails fast if `is_unhandled` no longer tells the two variants apart, so the
/// check in `error_kind` can't pass silently.
fn check_unhandled_detection() {
    use pba_client::operation::deposit_to_pb_account::DepositToPBAccountError;
    use pba_client::types::error::AccountNotActiveError;

    let unhandled = DepositToPBAccountError::generic(
        pba_client::error::ErrorMetadata::builder()
            .code("AccountNotActiveError")
            .message("account not active")
            .build(),
    );
    let typed = DepositToPBAccountError::AccountNotActiveError(
        AccountNotActiveError::builder()
            .error("AccountNotActiveError")
            .message("account not active")
            .build()
            .expect("error and message are set"),
    );
    assert!(
        is_unhandled(&unhandled),
        "is_unhandled missed an Unhandled SDK error"
    );
    assert!(
        !is_unhandled(&typed),
        "is_unhandled flagged a typed SDK error"
    );
}

/// A recorded SDK error: the shape kind and the server's message. The message
/// falls back to the SDK error's Debug text when the server sent none.
pub fn pba_error<E, R>(err: &SdkError<E, R>) -> PbaError
where
    E: ProvideErrorMetadata + std::error::Error,
    R: std::fmt::Debug,
{
    PbaError {
        kind: error_kind(err),
        message: Some(
            err.message()
                .map(str::to_string)
                .unwrap_or_else(|| format!("{err:?}")),
        ),
    }
}

impl Default for PbaWorld {
    fn default() -> Self {
        let base_url =
            std::env::var("PBA_SERVICE_URL").unwrap_or_else(|_| "http://127.0.0.1:3030".into());

        let config = pba_client::Config::builder()
            .endpoint_url(&base_url)
            .behavior_version_latest()
            .api_key(pba_client::config::Token::new("dGVzdDp0ZXN0", None))
            .build();
        let client = Client::from_conf(config);

        Self {
            client: Arc::new(client),
            account_id: None,
            last_deposit_pool: None,
            last_deposit_id: None,
            last_payment: None,
            last_payment_gateway_ref: None,
            remembered_payment_id: None,
            last_account_transactions_correlation_ids: None,
            last_account_transactions_types: None,
            last_error: None,
            purpose_types_count: None,
            last_purpose_code: None,
            last_purpose_mccs_count: None,
            last_balance: None,
            last_account_status: None,
            last_withdrawal_amount: None,
            last_withdrawal_gateway_ref: None,
            concurrent_successes: None,
            concurrent_failures: None,
            all_transactions_total: None,
            all_transactions_count: None,
            all_transactions_types: None,
            all_transactions_account_ids: None,
            last_funding_type: None,
            all_transactions_funding_types: None,
            last_normal_account_id: None,
            last_normal_holder_id: None,
            last_normal_origin_ifsc: None,
            last_normal_deposit_id: None,
            last_normal_deposit_status: None,
            last_normal_balance: None,
            last_normal_deposit_ids: None,
            last_transfer_id: None,
            last_transfer_status: None,
            last_transfer_correlation_id: None,
            last_transfer_ids: None,
            last_source_txn_type: None,
            last_source_txn_direction: None,
            last_dest_txn_type: None,
            last_dest_txn_pool: None,
            last_dest_txn_funding_type: None,
            last_reversal_id: None,
            last_reversal_status: None,
            last_reversal_correlation_id: None,
            last_reversal_original_amount: None,
            last_reversal_remaining: None,
            last_refund_correlation_id: None,
            last_refund_amount_to_self: None,
            last_refund_amount_to_others: None,
            last_refund_remaining: None,
            last_refund_status: None,
            pending_transfer_id: None,
            previous_refund_correlation_id: None,
            concurrent_refund_total_amount: None,
            concurrent_refund_correlation_ids: None,
            concurrent_outcomes: None,
            concurrent_reversals: None,
            last_deposit_refund: None,
            previous_deposit_refund: None,
            concurrent_deposit_refunds: None,
            noted_funding_source_credits: None,
            last_withdrawal: None,
            previous_withdrawal_id: None,
            concurrent_withdrawals: None,
            run_tag: uuid::Uuid::now_v7().simple().to_string(),
            previous_normal_account_id: None,
            last_normal_create: None,
            concurrent_normal_account_creates: None,
            listed_normal_account_holders: None,
            listed_normal_accounts_total: None,
            last_pb_transfer: None,
            previous_pb_transfer_id: None,
            concurrent_pb_transfers: None,
            db: None,
        }
    }
}

#[tokio::main]
async fn main() {
    use cucumber::StatsWriter as _;

    check_unhandled_detection();

    // Phase 1: Run @empty-db scenarios first (clean DB, nothing else has run)
    let w1 = PbaWorld::cucumber()
        .max_concurrent_scenarios(1)
        .filter_run("tests/features", |_feature, _rule, scenario| {
            scenario.tags.iter().any(|t| t == "empty-db")
        })
        .await;

    // Phase 2: Run everything else
    let w2 = PbaWorld::cucumber()
        .max_concurrent_scenarios(1)
        .filter_run("tests/features", |_feature, _rule, scenario| {
            !scenario.tags.iter().any(|t| t == "empty-db")
        })
        .await;

    if w1.execution_has_failed() || w2.execution_has_failed() {
        std::process::exit(1);
    }
}
