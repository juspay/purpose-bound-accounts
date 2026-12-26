//! The `transactions` table. The methods are split by concern across `impl
//! TransactionRepo` blocks: `writes` (inserts, status updates and withdrawal
//! destinations), `lookups` (single rows, correlation ids and idempotency
//! keys), `listing` (pages and counts), `holds` (pending rows and their
//! locks), `reversals` (refunds and reversals of a row, and their sums) and
//! `pool_summary` (pool totals).

mod holds;
mod listing;
mod lookups;
mod pool_summary;
mod reversals;
mod writes;

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::banking::Ifsc;
use crate::domain::destination::Destination;
use crate::domain::transaction::{
    TransactionDirection, TransactionRecord, TransactionStatus, TransactionType,
};

#[derive(Debug, Default)]
pub struct PoolSummaryExtended {
    pub self_inbound: u64,
    pub self_outbound: u64,
    pub others_inbound: u64,
    pub others_outbound: u64,
    pub pending_self_inbound: u64,
    pub pending_self_outbound: u64,
    pub pending_others_inbound: u64,
    pub pending_others_outbound: u64,
}

#[derive(Debug, Default)]
pub struct PoolSummary {
    pub self_inbound: u64,
    pub self_outbound: u64,
    pub others_inbound: u64,
    pub others_outbound: u64,
    pub pending_self: u64,
    pub pending_others: u64,
}

impl PoolSummary {
    pub fn self_balance(&self) -> u64 {
        self.self_inbound.saturating_sub(self.self_outbound)
    }

    pub fn others_balance(&self) -> u64 {
        self.others_inbound.saturating_sub(self.others_outbound)
    }

    pub fn total_balance(&self) -> u64 {
        self.self_balance() + self.others_balance()
    }
}

pub struct TransactionRepo {
    pool: PgPool,
}

#[derive(sqlx::FromRow)]
struct TransactionRow {
    id: Uuid,
    account_id: Uuid,
    account_kind: String,
    #[sqlx(rename = "type")]
    transaction_type: String,
    status: String,
    amount: i64,
    pool: Option<String>,
    direction: String,
    source_ifsc: Option<String>,
    source_account: Option<String>,
    gateway_ref: Option<String>,
    timeout_seconds: Option<i32>,
    merchant_id: Option<String>,
    merchant_mcc: Option<String>,
    description: Option<String>,
    funding_type: Option<String>,
    tb_transfer_id: String,
    idempotency_key: Option<String>,
    correlation_id: Option<Uuid>,
    reverses_transaction_id: Option<Uuid>,
    destination_ifsc: Option<Ifsc>,
    destination_account_masked: Option<String>,
    destination_vpa: Option<String>,
    category: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl TransactionRow {
    fn into_domain(self) -> TransactionRecord {
        TransactionRecord {
            id: self.id,
            account_id: self.account_id,
            account_kind: crate::domain::account_kind::AccountKind::from_str(&self.account_kind)
                .unwrap_or(crate::domain::account_kind::AccountKind::Pb),
            transaction_type: TransactionType::from_str(&self.transaction_type)
                .unwrap_or(TransactionType::Deposit),
            status: TransactionStatus::from_str(&self.status).unwrap_or(TransactionStatus::Pending),
            amount: self.amount as u64,
            pool: self.pool,
            direction: TransactionDirection::from_str(&self.direction)
                .unwrap_or(TransactionDirection::Inbound),
            source_ifsc: self.source_ifsc,
            source_account: self.source_account,
            gateway_ref: self.gateway_ref,
            timeout_seconds: self.timeout_seconds.map(|s| s as u32),
            merchant_id: self.merchant_id,
            merchant_mcc: self.merchant_mcc,
            description: self.description,
            funding_type: self.funding_type,
            tb_transfer_id: self.tb_transfer_id.parse().unwrap_or(0),
            idempotency_key: self.idempotency_key,
            correlation_id: self.correlation_id,
            reverses_transaction_id: self.reverses_transaction_id,
            destination: Destination {
                ifsc: self.destination_ifsc,
                account_masked: self.destination_account_masked,
                vpa: self.destination_vpa,
            },
            category: self.category,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

impl TransactionRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}
