use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};

use crate::domain::pool::PoolBalance;
use crate::domain::tb_explorer::{TbAccountView, TbBalanceView, TbTransferView};
use crate::error::AppError;
use tb::account::Flags as AccountFlags;
use tb::error::CreateTransferErrorKind;
use tb::transfer::Flags as TransferFlags;
use tigerbeetle_unofficial as tb;
use uuid::Uuid;

/// Sentinel account IDs used as counterparties for deposits, payments, and withdrawals.
/// TigerBeetle disallows 0 and u128::MAX, so we use a fixed range that won't collide with UUID-derived IDs.
pub const SELF_FUNDING_SOURCE_TB_ID: u128 = u128::MAX - 10;
pub const MERCHANT_SETTLEMENT_TB_ID: u128 = u128::MAX - 11;
pub const WITHDRAWAL_SETTLEMENT_TB_ID: u128 = u128::MAX - 12;
pub const TRUST_FUNDING_SOURCE_TB_ID: u128 = u128::MAX - 13;
pub const THIRD_PARTY_FUNDING_SOURCE_TB_ID: u128 = u128::MAX - 14;

/// Ledger ID for Indian Rupee. All amounts are in paisa (1 INR = 100 paisa).
pub const LEDGER_INR_PAISA: u32 = 1;
const CODE_SELF_POOL: u16 = 1;
const CODE_OTHERS_POOL: u16 = 2;
#[allow(dead_code)]
const CODE_NORMAL_POOL: u16 = 3;
const CODE_SENTINEL: u16 = 99;

const INTERNAL_TRANSFER_CODE: u16 = 400;
const PENDING_INTERNAL_TRANSFER_CODE: u16 = 401;
pub const INTERNAL_TRANSFER_REVERSAL_CODE: u16 = 410;
pub const PAYMENT_REFUND_CODE: u16 = 210;
/// Counterparty of the zero-amount pending transfers that close accounts.
pub const ACCOUNT_CLOSING_TB_ID: u128 = u128::MAX - 15;
/// Transfer code of those closing transfers.
pub const ACCOUNT_CLOSING_CODE: u16 = 900;

/// One TigerBeetle account: its balances and whether it is closed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LedgerAccountState {
    pub id: u128,
    /// Posted credits minus posted debits.
    pub posted: u64,
    pub credits_pending: u64,
    pub debits_pending: u64,
    pub closed: bool,
}

/// One TigerBeetle account's balance.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, Default)]
pub struct SingleBalance {
    /// Posted credits minus posted debits.
    pub posted: u64,
    /// Pending credits.
    pub pending: u64,
    /// Pending debits: holds that will take money out.
    pub pending_debits: u64,
}

impl SingleBalance {
    /// Money that can be spent now: posted minus pending debits.
    pub fn available(&self) -> u64 {
        self.posted.saturating_sub(self.pending_debits)
    }
}

/// A TigerBeetle amount as `u64`, saturating.
fn to_u64(amount: u128) -> u64 {
    u64::try_from(amount).unwrap_or(u64::MAX)
}

pub(crate) fn generate_transfer_id() -> u128 {
    u128::from_be_bytes(*Uuid::now_v7().as_bytes())
}

pub struct LedgerRepo {
    client: tb::Client,
}

/// What TigerBeetle did with one event of a linked chain.
#[derive(Debug)]
pub enum LinkedEventOutcome {
    /// The whole chain applied, this event included.
    Applied,
    /// Not applied, because another event in the chain failed.
    ChainFailed,
    /// This event failed on its own: `PendingAlreadyPosted`,
    /// `PendingAlreadyVoided`, `PendingExpired`, or `TigerBeetleError`
    /// for anything else.
    Failed(AppError),
}

impl LedgerRepo {
    pub fn new(cluster_id: u128, addresses: Vec<String>) -> Self {
        let address = addresses.join(",");
        let client =
            tb::Client::new(cluster_id, &address).expect("Failed to connect to TigerBeetle");
        Self { client }
    }

    /// Create sentinel accounts that serve as counterparties for deposits, payments, and withdrawals.
    /// These are idempotent — TigerBeetle returns `Exists` for already-created accounts which we ignore.
    pub async fn init_sentinel_accounts(&self) -> Result<(), AppError> {
        let self_funding =
            tb::Account::new(SELF_FUNDING_SOURCE_TB_ID, LEDGER_INR_PAISA, CODE_SENTINEL)
                .with_flags(AccountFlags::LINKED);
        let merchant = tb::Account::new(MERCHANT_SETTLEMENT_TB_ID, LEDGER_INR_PAISA, CODE_SENTINEL)
            .with_flags(AccountFlags::LINKED);
        let withdrawal =
            tb::Account::new(WITHDRAWAL_SETTLEMENT_TB_ID, LEDGER_INR_PAISA, CODE_SENTINEL)
                .with_flags(AccountFlags::LINKED);
        let trust = tb::Account::new(TRUST_FUNDING_SOURCE_TB_ID, LEDGER_INR_PAISA, CODE_SENTINEL)
            .with_flags(AccountFlags::LINKED);
        let third_party = tb::Account::new(
            THIRD_PARTY_FUNDING_SOURCE_TB_ID,
            LEDGER_INR_PAISA,
            CODE_SENTINEL,
        );

        match self
            .client
            .create_accounts(vec![self_funding, merchant, withdrawal, trust, third_party])
            .await
        {
            Ok(_) => {
                tracing::info!(
                    "Created sentinel TB accounts (self_funding, merchant, withdrawal, trust, third_party)"
                );
            }
            Err(e) => {
                tracing::warn!("Sentinel account creation returned: {e:?} (may already exist)");
            }
        }
        // Created on its own: the chain above fails as a whole when any of
        // its accounts already exists, so a sentinel added to it would never
        // be created on an existing ledger.
        let closing = tb::Account::new(ACCOUNT_CLOSING_TB_ID, LEDGER_INR_PAISA, CODE_SENTINEL);
        if let Err(e) = self.client.create_accounts(vec![closing]).await {
            tracing::warn!("Account-closing sentinel creation returned: {e:?} (may already exist)");
        }
        Ok(())
    }

    /// Look up all sentinel accounts and return their balances.
    /// Returns a Vec of (name, credits_posted, debits_posted, credits_pending, debits_pending).
    pub async fn lookup_sentinel_accounts(
        &self,
    ) -> Result<Vec<(String, u64, u64, u64, u64)>, AppError> {
        let ids = vec![
            SELF_FUNDING_SOURCE_TB_ID,
            TRUST_FUNDING_SOURCE_TB_ID,
            THIRD_PARTY_FUNDING_SOURCE_TB_ID,
            MERCHANT_SETTLEMENT_TB_ID,
            WITHDRAWAL_SETTLEMENT_TB_ID,
        ];
        let names = [
            "Self Funding Source",
            "Trust Funding Source",
            "Third Party Funding Source",
            "Merchant Settlement",
            "Withdrawal Settlement",
        ];

        let accounts =
            self.client.lookup_accounts(ids).await.map_err(|e| {
                AppError::TigerBeetleError(format!("lookup_accounts failed: {e:?}"))
            })?;

        let mut results: Vec<(String, u64, u64, u64, u64)> =
            names.iter().map(|n| (n.to_string(), 0, 0, 0, 0)).collect();

        for account in &accounts {
            let idx = match account.id() {
                id if id == SELF_FUNDING_SOURCE_TB_ID => 0,
                id if id == TRUST_FUNDING_SOURCE_TB_ID => 1,
                id if id == THIRD_PARTY_FUNDING_SOURCE_TB_ID => 2,
                id if id == MERCHANT_SETTLEMENT_TB_ID => 3,
                id if id == WITHDRAWAL_SETTLEMENT_TB_ID => 4,
                _ => continue,
            };
            results[idx] = (
                results[idx].0.clone(),
                u64::try_from(account.credits_posted()).unwrap_or(u64::MAX),
                u64::try_from(account.debits_posted()).unwrap_or(u64::MAX),
                u64::try_from(account.credits_pending()).unwrap_or(u64::MAX),
                u64::try_from(account.debits_pending()).unwrap_or(u64::MAX),
            );
        }

        Ok(results)
    }

    pub async fn create_account_pair(
        &self,
        self_id: u128,
        others_id: u128,
    ) -> Result<(), AppError> {
        let self_account = tb::Account::new(self_id, LEDGER_INR_PAISA, CODE_SELF_POOL).with_flags(
            AccountFlags::DEBITS_MUST_NOT_EXCEED_CREDITS
                | AccountFlags::HISTORY
                | AccountFlags::LINKED,
        );

        let others_account = tb::Account::new(others_id, LEDGER_INR_PAISA, CODE_OTHERS_POOL)
            .with_flags(AccountFlags::DEBITS_MUST_NOT_EXCEED_CREDITS | AccountFlags::HISTORY);

        self.client
            .create_accounts(vec![self_account, others_account])
            .await
            .map_err(|e| AppError::TigerBeetleError(format!("create_accounts failed: {e:?}")))?;

        tracing::info!(self_id = %self_id, others_id = %others_id, "Created linked TB account pair");
        Ok(())
    }

    pub async fn get_balance(
        &self,
        self_id: u128,
        others_id: u128,
    ) -> Result<PoolBalance, AppError> {
        let accounts = self
            .client
            .lookup_accounts(vec![self_id, others_id])
            .await
            .map_err(|e| AppError::TigerBeetleError(format!("lookup_accounts failed: {e:?}")))?;

        let mut balance = PoolBalance::default();
        for account in &accounts {
            let posted = to_u64(
                account
                    .credits_posted()
                    .saturating_sub(account.debits_posted()),
            );
            let pending = to_u64(account.credits_pending());
            let pending_debits = to_u64(account.debits_pending());
            if account.id() == self_id {
                balance.self_contribution = posted;
                balance.pending_self = pending;
                balance.pending_debits_self = pending_debits;
            } else if account.id() == others_id {
                balance.others_contribution = posted;
                balance.pending_others = pending;
                balance.pending_debits_others = pending_debits;
            }
        }
        Ok(balance)
    }

    pub async fn create_transfer(
        &self,
        debit_account_id: u128,
        credit_account_id: u128,
        amount: u64,
        transfer_code: u16,
    ) -> Result<(), AppError> {
        let transfer = tb::Transfer::new(generate_transfer_id())
            .with_debit_account_id(debit_account_id)
            .with_credit_account_id(credit_account_id)
            .with_amount(amount as u128)
            .with_ledger(LEDGER_INR_PAISA)
            .with_code(transfer_code);

        self.client
            .create_transfers(vec![transfer])
            .await
            .map_err(|e| classify_transfer_error(e, "create_transfer"))?;

        tracing::info!(debit = %debit_account_id, credit = %credit_account_id, amount, code = transfer_code, "Created TB transfer");
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_linked_transfers(
        &self,
        others_debit_account_id: u128,
        self_debit_account_id: u128,
        credit_account_id: u128,
        others_amount: u64,
        self_amount: u64,
        transfer_code: u16,
    ) -> Result<(), AppError> {
        let transfer1 = tb::Transfer::new(generate_transfer_id())
            .with_debit_account_id(others_debit_account_id)
            .with_credit_account_id(credit_account_id)
            .with_amount(others_amount as u128)
            .with_ledger(LEDGER_INR_PAISA)
            .with_code(transfer_code)
            .with_flags(TransferFlags::LINKED);

        let transfer2 = tb::Transfer::new(generate_transfer_id())
            .with_debit_account_id(self_debit_account_id)
            .with_credit_account_id(credit_account_id)
            .with_amount(self_amount as u128)
            .with_ledger(LEDGER_INR_PAISA)
            .with_code(transfer_code);

        self.client
            .create_transfers(vec![transfer1, transfer2])
            .await
            .map_err(|e| classify_transfer_error(e, "create_linked_transfers"))?;

        tracing::info!(
            others_debit = %others_debit_account_id,
            self_debit = %self_debit_account_id,
            credit = %credit_account_id,
            others_amount, self_amount, code = transfer_code,
            "Created linked TB transfer chain"
        );
        Ok(())
    }

    /// Create a pending transfer. Returns the TB transfer ID (needed for post/void).
    pub async fn create_pending_transfer(
        &self,
        debit_account_id: u128,
        credit_account_id: u128,
        amount: u64,
        transfer_code: u16,
        timeout_seconds: u32,
    ) -> Result<u128, AppError> {
        let transfer_id = generate_transfer_id();
        let transfer = tb::Transfer::new(transfer_id)
            .with_debit_account_id(debit_account_id)
            .with_credit_account_id(credit_account_id)
            .with_amount(amount as u128)
            .with_ledger(LEDGER_INR_PAISA)
            .with_code(transfer_code)
            .with_flags(TransferFlags::PENDING)
            .with_timeout(timeout_seconds);

        self.client
            .create_transfers(vec![transfer])
            .await
            .map_err(|e| classify_transfer_error(e, "create_pending_transfer"))?;

        tracing::info!(
            debit = %debit_account_id, credit = %credit_account_id,
            amount, code = transfer_code, timeout = timeout_seconds,
            transfer_id = %transfer_id,
            "Created pending TB transfer"
        );
        Ok(transfer_id)
    }

    /// Post (confirm) a pending transfer.
    pub async fn post_pending_transfer(&self, pending_id: u128) -> Result<(), AppError> {
        let transfer = tb::Transfer::new(generate_transfer_id())
            .with_pending_id(pending_id)
            .with_amount(u128::MAX)
            .with_flags(TransferFlags::POST_PENDING_TRANSFER);

        self.client
            .create_transfers(vec![transfer])
            .await
            .map_err(|e| classify_pending_resolution_error(e, "post_pending_transfer"))?;

        tracing::info!(pending_id = %pending_id, "Posted pending TB transfer");
        Ok(())
    }

    /// Void (cancel) a pending transfer.
    pub async fn void_pending_transfer(&self, pending_id: u128) -> Result<(), AppError> {
        let transfer = tb::Transfer::new(generate_transfer_id())
            .with_pending_id(pending_id)
            .with_flags(TransferFlags::VOID_PENDING_TRANSFER);

        self.client
            .create_transfers(vec![transfer])
            .await
            .map_err(|e| classify_pending_resolution_error(e, "void_pending_transfer"))?;

        tracing::info!(pending_id = %pending_id, "Voided pending TB transfer");
        Ok(())
    }

    /// Posts the pending transfers `pending_ids` as one linked chain, so all
    /// are posted or none is. Returns one outcome per id, in order.
    pub async fn post_pending_transfers_linked(
        &self,
        pending_ids: &[u128],
    ) -> Result<Vec<LinkedEventOutcome>, AppError> {
        let transfers = pending_ids
            .iter()
            .map(|&pending_id| {
                tb::Transfer::new(generate_transfer_id())
                    .with_pending_id(pending_id)
                    .with_amount(u128::MAX)
                    .with_flags(TransferFlags::POST_PENDING_TRANSFER)
            })
            .collect();
        self.send_linked_chain(transfers, pending_ids, "post_pending_transfers_linked")
            .await
    }

    /// Voids the pending transfers `pending_ids` as one linked chain.
    pub async fn void_pending_transfers_linked(
        &self,
        pending_ids: &[u128],
    ) -> Result<Vec<LinkedEventOutcome>, AppError> {
        let transfers = pending_ids
            .iter()
            .map(|&pending_id| {
                tb::Transfer::new(generate_transfer_id())
                    .with_pending_id(pending_id)
                    .with_flags(TransferFlags::VOID_PENDING_TRANSFER)
            })
            .collect();
        self.send_linked_chain(transfers, pending_ids, "void_pending_transfers_linked")
            .await
    }

    /// Sends `transfers` as one linked chain and reports each event's outcome.
    /// A refused chain is an answer (`Ok`); only a failure to reach
    /// TigerBeetle is an error.
    async fn send_linked_chain(
        &self,
        transfers: Vec<tb::Transfer>,
        pending_ids: &[u128],
        context: &str,
    ) -> Result<Vec<LinkedEventOutcome>, AppError> {
        let len = transfers.len();
        match self.client.create_transfers(link_chain(transfers)).await {
            Ok(()) => {
                tracing::info!(pending_ids = ?pending_ids, context, "Resolved pending TB transfers as one linked chain");
                Ok((0..len).map(|_| LinkedEventOutcome::Applied).collect())
            }
            Err(tb::error::CreateTransfersError::Api(api_err)) => {
                let errors: Vec<(u32, CreateTransferErrorKind)> = api_err
                    .as_slice()
                    .iter()
                    .map(|e| (e.index(), e.kind()))
                    .collect();
                Ok(linked_outcomes(len, &errors, context))
            }
            Err(e) => Err(AppError::TigerBeetleError(format!(
                "{context} failed: {e:?}"
            ))),
        }
    }

    // ----- Normal account methods -----

    #[allow(dead_code)]
    pub async fn create_normal_account(&self, tb_account_id: u128) -> Result<(), AppError> {
        let account = tb::Account::new(tb_account_id, LEDGER_INR_PAISA, CODE_NORMAL_POOL)
            .with_flags(AccountFlags::DEBITS_MUST_NOT_EXCEED_CREDITS | AccountFlags::HISTORY);

        self.client
            .create_accounts(vec![account])
            .await
            .map_err(|e| {
                AppError::TigerBeetleError(format!("create_normal_account failed: {e:?}"))
            })?;

        tracing::info!(tb_account_id = %tb_account_id, "Created TB normal account");
        Ok(())
    }

    #[allow(dead_code)]
    pub async fn create_internal_transfer(
        &self,
        debit_account_id: u128,
        credit_account_id: u128,
        amount: u64,
    ) -> Result<(), AppError> {
        self.create_transfer(
            debit_account_id,
            credit_account_id,
            amount,
            INTERNAL_TRANSFER_CODE,
        )
        .await
    }

    #[allow(dead_code)]
    pub async fn create_pending_internal_transfer(
        &self,
        debit_account_id: u128,
        credit_account_id: u128,
        amount: u64,
        timeout_seconds: u32,
    ) -> Result<u128, AppError> {
        self.create_pending_transfer(
            debit_account_id,
            credit_account_id,
            amount,
            PENDING_INTERNAL_TRANSFER_CODE,
            timeout_seconds,
        )
        .await
    }

    /// Immediate reversal of an internal transfer.
    ///
    /// Debits the PB others-pool, credits the source normal account. TigerBeetle's
    /// `DEBITS_MUST_NOT_EXCEED_CREDITS` flag on the others-pool enforces that the
    /// reversal cannot debit below zero; the caller maps `AppError::ExceedsBalance`
    /// to `AppError::InsufficientFunds` with the observed balance.
    #[allow(dead_code)]
    pub async fn create_internal_transfer_reversal(
        &self,
        debit_pb_others_tb_id: u128,
        credit_normal_tb_id: u128,
        amount: u64,
    ) -> Result<(), AppError> {
        self.create_transfer(
            debit_pb_others_tb_id,
            credit_normal_tb_id,
            amount,
            INTERNAL_TRANSFER_REVERSAL_CODE,
        )
        .await
    }

    /// Single-leg payment refund — debit MERCHANT_SETTLEMENT_TB_ID, credit one
    /// pool of the PB account. Used when only one of `take_self` / `take_others`
    /// is non-zero.
    ///
    /// The merchant sentinel has no balance constraint (only `LINKED` flag), so
    /// debiting it is unconstrained — over-amount cases are caught upstream in
    /// `pb_payment_service::refund_payment` step 4 as `RefundAmountInvalid`.
    pub async fn create_payment_refund(
        &self,
        credit_pb_pool_tb_id: u128,
        amount: u64,
    ) -> Result<(), AppError> {
        self.create_transfer(
            MERCHANT_SETTLEMENT_TB_ID,
            credit_pb_pool_tb_id,
            amount,
            PAYMENT_REFUND_CODE,
        )
        .await
    }

    /// Linked two-leg payment refund — debit MERCHANT_SETTLEMENT_TB_ID twice,
    /// credit the self-pool and the others-pool. Both transfers land atomically
    /// via TB's LINKED flag. Used when both `take_self` and `take_others` are
    /// non-zero.
    pub async fn create_payment_refund_split(
        &self,
        credit_pb_self_tb_id: u128,
        credit_pb_others_tb_id: u128,
        amount_self: u64,
        amount_others: u64,
    ) -> Result<(), AppError> {
        let transfer1 = tb::Transfer::new(generate_transfer_id())
            .with_debit_account_id(MERCHANT_SETTLEMENT_TB_ID)
            .with_credit_account_id(credit_pb_self_tb_id)
            .with_amount(amount_self as u128)
            .with_ledger(LEDGER_INR_PAISA)
            .with_code(PAYMENT_REFUND_CODE)
            .with_flags(TransferFlags::LINKED);

        let transfer2 = tb::Transfer::new(generate_transfer_id())
            .with_debit_account_id(MERCHANT_SETTLEMENT_TB_ID)
            .with_credit_account_id(credit_pb_others_tb_id)
            .with_amount(amount_others as u128)
            .with_ledger(LEDGER_INR_PAISA)
            .with_code(PAYMENT_REFUND_CODE);

        self.client
            .create_transfers(vec![transfer1, transfer2])
            .await
            .map_err(|e| classify_transfer_error(e, "create_payment_refund_split"))?;

        tracing::info!(
            credit_self = %credit_pb_self_tb_id,
            credit_others = %credit_pb_others_tb_id,
            amount_self, amount_others, code = PAYMENT_REFUND_CODE,
            "Created linked payment-refund TB transfers"
        );
        Ok(())
    }

    /// Pending single-leg payment refund — pending TB transfer debiting the
    /// merchant sentinel, crediting one PB pool. Returns the TB transfer ID for
    /// later post/void.
    pub async fn create_pending_payment_refund(
        &self,
        credit_pb_pool_tb_id: u128,
        amount: u64,
        timeout_seconds: u32,
    ) -> Result<u128, AppError> {
        self.create_pending_transfer(
            MERCHANT_SETTLEMENT_TB_ID,
            credit_pb_pool_tb_id,
            amount,
            PAYMENT_REFUND_CODE,
            timeout_seconds,
        )
        .await
    }

    /// Pending two-leg payment refund — two LINKED pending TB transfers debiting
    /// the merchant sentinel, crediting self-pool and others-pool. Returns
    /// (tb_transfer_id_self, tb_transfer_id_others) so the service can persist
    /// both ids on their corresponding rows.
    pub async fn create_pending_payment_refund_split(
        &self,
        credit_pb_self_tb_id: u128,
        credit_pb_others_tb_id: u128,
        amount_self: u64,
        amount_others: u64,
        timeout_seconds: u32,
    ) -> Result<(u128, u128), AppError> {
        let id_self = generate_transfer_id();
        let id_others = generate_transfer_id();

        let transfer1 = tb::Transfer::new(id_self)
            .with_debit_account_id(MERCHANT_SETTLEMENT_TB_ID)
            .with_credit_account_id(credit_pb_self_tb_id)
            .with_amount(amount_self as u128)
            .with_ledger(LEDGER_INR_PAISA)
            .with_code(PAYMENT_REFUND_CODE)
            .with_flags(TransferFlags::PENDING | TransferFlags::LINKED)
            .with_timeout(timeout_seconds);

        let transfer2 = tb::Transfer::new(id_others)
            .with_debit_account_id(MERCHANT_SETTLEMENT_TB_ID)
            .with_credit_account_id(credit_pb_others_tb_id)
            .with_amount(amount_others as u128)
            .with_ledger(LEDGER_INR_PAISA)
            .with_code(PAYMENT_REFUND_CODE)
            .with_flags(TransferFlags::PENDING)
            .with_timeout(timeout_seconds);

        self.client
            .create_transfers(vec![transfer1, transfer2])
            .await
            .map_err(|e| classify_transfer_error(e, "create_pending_payment_refund_split"))?;

        tracing::info!(
            credit_self = %credit_pb_self_tb_id,
            credit_others = %credit_pb_others_tb_id,
            amount_self, amount_others, code = PAYMENT_REFUND_CODE,
            timeout = timeout_seconds,
            id_self = %id_self,
            id_others = %id_others,
            "Created pending LINKED payment-refund TB transfers"
        );
        Ok((id_self, id_others))
    }

    #[allow(dead_code)]
    pub async fn get_single_balance(&self, tb_account_id: u128) -> Result<SingleBalance, AppError> {
        let accounts = self
            .client
            .lookup_accounts(vec![tb_account_id])
            .await
            .map_err(|e| AppError::TigerBeetleError(format!("lookup_accounts failed: {e:?}")))?;

        Ok(accounts
            .iter()
            .find(|account| account.id() == tb_account_id)
            .map(|account| SingleBalance {
                posted: to_u64(
                    account
                        .credits_posted()
                        .saturating_sub(account.debits_posted()),
                ),
                pending: to_u64(account.credits_pending()),
                pending_debits: to_u64(account.debits_pending()),
            })
            .unwrap_or_default())
    }

    /// Balances and the closed flag of the TigerBeetle accounts `ids`, in order.
    pub async fn account_states(&self, ids: &[u128]) -> Result<Vec<LedgerAccountState>, AppError> {
        let accounts = self
            .client
            .lookup_accounts(ids.to_vec())
            .await
            .map_err(|e| AppError::TigerBeetleError(format!("lookup_accounts failed: {e:?}")))?;
        ids.iter()
            .map(|&id| {
                accounts
                    .iter()
                    .find(|account| account.id() == id)
                    .map(|account| LedgerAccountState {
                        id,
                        posted: to_u64(
                            account
                                .credits_posted()
                                .saturating_sub(account.debits_posted()),
                        ),
                        credits_pending: to_u64(account.credits_pending()),
                        debits_pending: to_u64(account.debits_pending()),
                        closed: account.flags().contains(AccountFlags::CLOSED),
                    })
                    .ok_or_else(|| {
                        AppError::TigerBeetleError(format!("account {id} not found in TigerBeetle"))
                    })
            })
            .collect()
    }

    /// Closes the TigerBeetle accounts `ids`: one pending, zero-amount
    /// transfer each (`closing_ids`, in the same order), flagged
    /// `CLOSING_DEBIT`, into the account-closing sentinel, linked so they all
    /// close or none does. From then on TigerBeetle refuses every transfer on
    /// them except voids of holds already pending. Voiding the closing
    /// transfers (`reopen_accounts`) reopens the accounts. The caller picks
    /// the ids, so it can reopen even when the answer to this call is lost.
    pub async fn close_accounts(&self, ids: &[u128], closing_ids: &[u128]) -> Result<(), AppError> {
        assert_eq!(
            ids.len(),
            closing_ids.len(),
            "one closing transfer per account"
        );
        let transfers = ids
            .iter()
            .zip(closing_ids)
            .map(|(&account, &closing)| {
                tb::Transfer::new(closing)
                    .with_debit_account_id(account)
                    .with_credit_account_id(ACCOUNT_CLOSING_TB_ID)
                    .with_amount(0)
                    .with_ledger(LEDGER_INR_PAISA)
                    .with_code(ACCOUNT_CLOSING_CODE)
                    .with_flags(TransferFlags::PENDING | TransferFlags::CLOSING_DEBIT)
            })
            .collect();
        self.client
            .create_transfers(link_chain(transfers))
            .await
            .map_err(classify_close_error)?;
        tracing::info!(accounts = ?ids, closing_transfers = ?closing_ids, "Closed TB accounts");
        Ok(())
    }

    /// Reopens accounts closed by `close_accounts`: voids the closing
    /// transfers, linked. Closing transfers TigerBeetle never applied, or
    /// voided already, leave nothing to reopen: that is `Ok` too.
    pub async fn reopen_accounts(&self, closing_ids: &[u128]) -> Result<(), AppError> {
        let transfers = closing_ids
            .iter()
            .map(|&closing| {
                tb::Transfer::new(generate_transfer_id())
                    .with_pending_id(closing)
                    .with_flags(TransferFlags::VOID_PENDING_TRANSFER)
            })
            .collect();
        match self.client.create_transfers(link_chain(transfers)).await {
            Ok(()) => {
                tracing::info!(closing_transfers = ?closing_ids, "Reopened TB accounts");
                Ok(())
            }
            Err(tb::error::CreateTransfersError::Api(ref api_err))
                if nothing_left_to_reopen(
                    &api_err
                        .as_slice()
                        .iter()
                        .map(|i| i.kind())
                        .collect::<Vec<_>>(),
                ) =>
            {
                tracing::info!(closing_transfers = ?closing_ids, "No TB accounts to reopen");
                Ok(())
            }
            Err(e) => Err(AppError::TigerBeetleError(format!(
                "reopen_accounts failed: {e:?}"
            ))),
        }
    }

    // ----- Explorer methods (read-only queries for /admin/tb) -----

    pub async fn explorer_lookup_accounts(
        &self,
        ids: Vec<u128>,
    ) -> Result<Vec<TbAccountView>, AppError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let accounts =
            self.client.lookup_accounts(ids).await.map_err(|e| {
                AppError::TigerBeetleError(format!("lookup_accounts failed: {e:?}"))
            })?;
        Ok(accounts.iter().map(TbAccountView::from_account).collect())
    }

    pub async fn explorer_lookup_transfers(
        &self,
        ids: Vec<u128>,
    ) -> Result<Vec<TbTransferView>, AppError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let transfers =
            self.client.lookup_transfers(ids).await.map_err(|e| {
                AppError::TigerBeetleError(format!("lookup_transfers failed: {e:?}"))
            })?;
        Ok(transfers
            .iter()
            .map(TbTransferView::from_transfer)
            .collect())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn explorer_query_accounts(
        &self,
        ledger: u32,
        code: u16,
        timestamp_min: Option<DateTime<Utc>>,
        timestamp_max: Option<DateTime<Utc>>,
        limit: u32,
        reversed: bool,
    ) -> Result<Vec<TbAccountView>, AppError> {
        let limit = limit.clamp(1, 8190);
        let mut filter = tb::core::query_filter::QueryFilter::new(limit)
            .with_ledger(ledger)
            .with_code(code);
        if let Some(ts) = timestamp_min.and_then(datetime_to_system_time) {
            filter = filter.with_timestamp_min(ts);
        }
        if let Some(ts) = timestamp_max.and_then(datetime_to_system_time) {
            filter = filter.with_timestamp_max(ts);
        }
        if reversed {
            filter = filter.with_flags(tb::core::query_filter::Flags::REVERSED);
        }
        let accounts = self
            .client
            .query_accounts(Box::new(filter))
            .await
            .map_err(|e| AppError::TigerBeetleError(format!("query_accounts failed: {e:?}")))?;
        Ok(accounts.iter().map(TbAccountView::from_account).collect())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn explorer_query_transfers(
        &self,
        ledger: u32,
        code: u16,
        timestamp_min: Option<DateTime<Utc>>,
        timestamp_max: Option<DateTime<Utc>>,
        limit: u32,
        reversed: bool,
    ) -> Result<Vec<TbTransferView>, AppError> {
        let limit = limit.clamp(1, 8190);
        let mut filter = tb::core::query_filter::QueryFilter::new(limit)
            .with_ledger(ledger)
            .with_code(code);
        if let Some(ts) = timestamp_min.and_then(datetime_to_system_time) {
            filter = filter.with_timestamp_min(ts);
        }
        if let Some(ts) = timestamp_max.and_then(datetime_to_system_time) {
            filter = filter.with_timestamp_max(ts);
        }
        if reversed {
            filter = filter.with_flags(tb::core::query_filter::Flags::REVERSED);
        }
        let transfers = self
            .client
            .query_transfers(Box::new(filter))
            .await
            .map_err(|e| AppError::TigerBeetleError(format!("query_transfers failed: {e:?}")))?;
        Ok(transfers
            .iter()
            .map(TbTransferView::from_transfer)
            .collect())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn explorer_account_transfers(
        &self,
        account_id: u128,
        include_debits: bool,
        include_credits: bool,
        reversed: bool,
        timestamp_min: Option<DateTime<Utc>>,
        timestamp_max: Option<DateTime<Utc>>,
        limit: u32,
    ) -> Result<Vec<TbTransferView>, AppError> {
        let limit = limit.clamp(1, 8190);
        let mut flags = tb::account::FilterFlags::empty();
        if include_debits {
            flags |= tb::account::FilterFlags::DEBITS;
        }
        if include_credits {
            flags |= tb::account::FilterFlags::CREDITS;
        }
        if reversed {
            flags |= tb::account::FilterFlags::REVERSED;
        }
        let mut filter = tb::account::Filter::new(account_id, limit).with_flags(flags);
        if let Some(ts) = timestamp_min.and_then(datetime_to_system_time) {
            filter = filter.with_timestamp_min(ts);
        }
        if let Some(ts) = timestamp_max.and_then(datetime_to_system_time) {
            filter = filter.with_timestamp_max(ts);
        }
        let transfers = self
            .client
            .get_account_transfers(Box::new(filter))
            .await
            .map_err(|e| {
                AppError::TigerBeetleError(format!("get_account_transfers failed: {e:?}"))
            })?;
        Ok(transfers
            .iter()
            .map(TbTransferView::from_transfer)
            .collect())
    }

    pub async fn explorer_account_balances(
        &self,
        account_id: u128,
        reversed: bool,
        timestamp_min: Option<DateTime<Utc>>,
        timestamp_max: Option<DateTime<Utc>>,
        limit: u32,
    ) -> Result<Vec<TbBalanceView>, AppError> {
        let limit = limit.clamp(1, 8190);
        let mut flags = tb::account::FilterFlags::DEBITS | tb::account::FilterFlags::CREDITS;
        if reversed {
            flags |= tb::account::FilterFlags::REVERSED;
        }
        let mut filter = tb::account::Filter::new(account_id, limit).with_flags(flags);
        if let Some(ts) = timestamp_min.and_then(datetime_to_system_time) {
            filter = filter.with_timestamp_min(ts);
        }
        if let Some(ts) = timestamp_max.and_then(datetime_to_system_time) {
            filter = filter.with_timestamp_max(ts);
        }
        let balances = self
            .client
            .get_account_balances(Box::new(filter))
            .await
            .map_err(|e| {
                AppError::TigerBeetleError(format!("get_account_balances failed: {e:?}"))
            })?;
        Ok(balances.iter().map(TbBalanceView::from_balance).collect())
    }
}

fn datetime_to_system_time(dt: DateTime<Utc>) -> Option<SystemTime> {
    let nanos: u128 = (dt.timestamp() as i128 * 1_000_000_000
        + dt.timestamp_subsec_nanos() as i128)
        .try_into()
        .ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_nanos(nanos.try_into().ok()?))
}

/// Classify a TigerBeetle error from post/void pending into an AppError: the
/// "already posted", "already voided" and "expired" outcomes get their own
/// variants (see `TryFrom<CreateTransferErrorKind> for AppError`); anything
/// else is the generic `TigerBeetleError`.
fn classify_pending_resolution_error(
    e: tb::error::CreateTransfersError,
    context: &str,
) -> AppError {
    if let tb::error::CreateTransfersError::Api(ref api_err) = e {
        if let Some(mapped) = api_err
            .as_slice()
            .iter()
            .find_map(|individual| AppError::try_from(individual.kind()).ok())
        {
            return mapped;
        }
    }
    AppError::TigerBeetleError(format!("{context} failed: {e:?}"))
}

/// A TigerBeetle post/void outcome that isn't a failure of the ledger: the
/// hold was already resolved, or expired. Any other kind is handed back as the
/// error, for the caller to classify.
impl TryFrom<CreateTransferErrorKind> for AppError {
    type Error = CreateTransferErrorKind;

    fn try_from(kind: CreateTransferErrorKind) -> Result<Self, Self::Error> {
        match kind {
            CreateTransferErrorKind::PendingTransferAlreadyPosted => Ok(Self::PendingAlreadyPosted),
            CreateTransferErrorKind::PendingTransferAlreadyVoided => Ok(Self::PendingAlreadyVoided),
            CreateTransferErrorKind::PendingTransferExpired => Ok(Self::PendingExpired),
            other => Err(other),
        }
    }
}

/// Classify TigerBeetle's answer to a close (`close_accounts`) into an
/// error the status operations list. Not `classify_transfer_error`: that
/// reads any failed chain as an overdraft (422 `InsufficientFunds`) and a
/// closed account as 409 `AccountNotActive`, neither of which a status
/// change returns.
fn classify_close_error(e: tb::error::CreateTransfersError) -> AppError {
    match e {
        tb::error::CreateTransfersError::Api(ref api_err) => {
            let kinds: Vec<CreateTransferErrorKind> =
                api_err.as_slice().iter().map(|i| i.kind()).collect();
            close_refusal(&kinds)
        }
        other => AppError::TigerBeetleError(format!("close_accounts failed: {other:?}")),
    }
}

/// Pure part of `classify_close_error`. A zero-amount closing transfer
/// can't overdraw, so every refusal is a ledger failure (500): a missing
/// account or sentinel, or an account TigerBeetle closed meanwhile, which a
/// retry finds closed and finishes. The message names the event that
/// failed, not the `LinkedEventFailed` of the rest of its chain.
fn close_refusal(kinds: &[CreateTransferErrorKind]) -> AppError {
    let cause = kinds
        .iter()
        .find(|kind| !matches!(kind, CreateTransferErrorKind::LinkedEventFailed))
        .or(kinds.first())
        .map_or_else(|| "no reason given".to_string(), |kind| format!("{kind:?}"));
    AppError::TigerBeetleError(format!("close_accounts refused: {cause}"))
}

/// Whether TigerBeetle's refusal of a linked void of closing transfers means
/// there was nothing to reopen: the closing transfers don't exist (the close
/// never applied) or are voided already. The close was one linked chain, so
/// all of its transfers are in the same state.
fn nothing_left_to_reopen(kinds: &[CreateTransferErrorKind]) -> bool {
    let nothing_to_void = |kind: &CreateTransferErrorKind| {
        matches!(
            kind,
            CreateTransferErrorKind::PendingTransferNotFound
                | CreateTransferErrorKind::PendingTransferAlreadyVoided
        )
    };
    kinds.iter().any(nothing_to_void)
        && kinds.iter().all(|kind| {
            nothing_to_void(kind) || matches!(kind, CreateTransferErrorKind::LinkedEventFailed)
        })
}

/// Flags every transfer but the last `LINKED`, so the batch is one chain
/// that applies as a whole or not at all.
fn link_chain(transfers: Vec<tb::Transfer>) -> Vec<tb::Transfer> {
    let last = transfers.len().saturating_sub(1);
    transfers
        .into_iter()
        .enumerate()
        .map(|(i, transfer)| {
            if i < last {
                let flags = transfer.flags() | TransferFlags::LINKED;
                transfer.with_flags(flags)
            } else {
                transfer
            }
        })
        .collect()
}

/// Each event's outcome in a linked chain TigerBeetle refused, from the
/// per-event errors it returned as `(index, kind)`. TigerBeetle reports every
/// event of a refused chain: the first event that failed with its own
/// error, every other event with `LinkedEventFailed`. An event it doesn't
/// report is treated as not applied; sending it again is safe, because
/// TigerBeetle then answers "already posted" or "already voided".
fn linked_outcomes(
    len: usize,
    errors: &[(u32, CreateTransferErrorKind)],
    context: &str,
) -> Vec<LinkedEventOutcome> {
    (0..len)
        .map(|event| {
            let kind = errors
                .iter()
                .find(|(index, _)| *index as usize == event)
                .map(|(_, kind)| *kind);
            match kind {
                None | Some(CreateTransferErrorKind::LinkedEventFailed) => {
                    LinkedEventOutcome::ChainFailed
                }
                Some(kind) => {
                    LinkedEventOutcome::Failed(AppError::try_from(kind).unwrap_or_else(|kind| {
                        AppError::TigerBeetleError(format!(
                            "{context} failed at event {event}: {kind:?}"
                        ))
                    }))
                }
            }
        })
        .collect()
}

/// Classify a TigerBeetle transfer error into an AppError: a closed account
/// (the transfer raced a close) is `AccountClosed`; an overdraft is
/// `ExceedsBalance` (retryable); anything else the generic error.
fn classify_transfer_error(e: tb::error::CreateTransfersError, context: &str) -> AppError {
    if let tb::error::CreateTransfersError::Api(ref api_err) = e {
        let kinds: Vec<CreateTransferErrorKind> =
            api_err.as_slice().iter().map(|i| i.kind()).collect();
        if let Some(mapped) = classify_transfer_kinds(&kinds) {
            return mapped;
        }
    }
    AppError::TigerBeetleError(format!("{context} failed: {e:?}"))
}

/// Pure part of `classify_transfer_error`. A closed account wins over the
/// `LinkedEventFailed` the other events of its chain report.
fn classify_transfer_kinds(kinds: &[CreateTransferErrorKind]) -> Option<AppError> {
    let closed = kinds.iter().any(|kind| {
        matches!(
            kind,
            CreateTransferErrorKind::DebitAccountAlreadyClosed
                | CreateTransferErrorKind::CreditAccountAlreadyClosed
        )
    });
    if closed {
        return Some(AppError::AccountClosed);
    }
    let short = kinds.iter().any(|kind| {
        matches!(
            kind,
            CreateTransferErrorKind::ExceedsCredits
                | CreateTransferErrorKind::ExceedsDebits
                | CreateTransferErrorKind::LinkedEventFailed
        )
    });
    short.then_some(AppError::ExceedsBalance)
}

#[cfg(test)]
mod pending_resolution_tests {
    use super::*;

    #[test]
    fn already_posted_has_its_own_error() {
        assert!(matches!(
            AppError::try_from(CreateTransferErrorKind::PendingTransferAlreadyPosted),
            Ok(AppError::PendingAlreadyPosted)
        ));
    }

    #[test]
    fn already_voided_has_its_own_error() {
        assert!(matches!(
            AppError::try_from(CreateTransferErrorKind::PendingTransferAlreadyVoided),
            Ok(AppError::PendingAlreadyVoided)
        ));
    }

    #[test]
    fn expired_has_its_own_error() {
        assert!(matches!(
            AppError::try_from(CreateTransferErrorKind::PendingTransferExpired),
            Ok(AppError::PendingExpired)
        ));
    }

    #[test]
    fn other_kinds_are_handed_back() {
        assert!(matches!(
            AppError::try_from(CreateTransferErrorKind::ExceedsCredits),
            Err(CreateTransferErrorKind::ExceedsCredits)
        ));
    }
}

#[cfg(test)]
mod linked_chain_tests {
    use super::*;

    #[test]
    fn the_first_failing_event_has_its_own_error_and_the_rest_failed_with_the_chain() {
        let outcomes = linked_outcomes(
            2,
            &[
                (0, CreateTransferErrorKind::PendingTransferExpired),
                (1, CreateTransferErrorKind::LinkedEventFailed),
            ],
            "test",
        );
        assert!(matches!(
            outcomes[0],
            LinkedEventOutcome::Failed(AppError::PendingExpired)
        ));
        assert!(matches!(outcomes[1], LinkedEventOutcome::ChainFailed));
    }

    #[test]
    fn a_later_event_can_be_the_one_that_failed() {
        let outcomes = linked_outcomes(
            2,
            &[
                (0, CreateTransferErrorKind::LinkedEventFailed),
                (1, CreateTransferErrorKind::PendingTransferAlreadyVoided),
            ],
            "test",
        );
        assert!(matches!(outcomes[0], LinkedEventOutcome::ChainFailed));
        assert!(matches!(
            outcomes[1],
            LinkedEventOutcome::Failed(AppError::PendingAlreadyVoided)
        ));
    }

    #[test]
    fn an_unrelated_error_is_a_ledger_failure() {
        let outcomes = linked_outcomes(
            1,
            &[(0, CreateTransferErrorKind::PendingTransferNotFound)],
            "test",
        );
        assert!(matches!(
            outcomes[0],
            LinkedEventOutcome::Failed(AppError::TigerBeetleError(_))
        ));
    }

    #[test]
    fn an_event_tigerbeetle_does_not_report_counts_as_not_applied() {
        let outcomes = linked_outcomes(
            2,
            &[(1, CreateTransferErrorKind::PendingTransferAlreadyPosted)],
            "test",
        );
        assert!(matches!(outcomes[0], LinkedEventOutcome::ChainFailed));
    }
}

#[cfg(test)]
mod single_balance_tests {
    use super::*;

    #[test]
    fn available_is_posted_minus_pending_debits_and_never_negative() {
        let balance = SingleBalance {
            posted: 5000,
            pending: 700,
            pending_debits: 4000,
        };
        assert_eq!(balance.available(), 1000);
        let overdrawn = SingleBalance {
            posted: 100,
            pending: 0,
            pending_debits: 500,
        };
        assert_eq!(overdrawn.available(), 0);
    }
}

#[cfg(test)]
mod transfer_error_tests {
    use super::*;

    #[test]
    fn a_closed_account_is_its_own_error_even_inside_a_chain() {
        let kinds = [
            CreateTransferErrorKind::LinkedEventFailed,
            CreateTransferErrorKind::CreditAccountAlreadyClosed,
        ];
        assert!(matches!(
            classify_transfer_kinds(&kinds),
            Some(AppError::AccountClosed)
        ));
    }

    #[test]
    fn an_overdraft_is_exceeds_balance() {
        assert!(matches!(
            classify_transfer_kinds(&[CreateTransferErrorKind::ExceedsCredits]),
            Some(AppError::ExceedsBalance)
        ));
    }

    #[test]
    fn anything_else_is_left_to_the_generic_error() {
        assert!(
            classify_transfer_kinds(&[CreateTransferErrorKind::DebitAccountNotFound]).is_none()
        );
    }
}

#[cfg(test)]
mod close_error_tests {
    use super::*;

    /// The shapes `UpdatePBAccountStatus` and `UpdateNormalAccountStatus`
    /// can return, the service-wide `InternalServerError` included.
    const STATUS_OPERATION_SHAPES: [&str; 7] = [
        "ValidationError",
        "InvalidStatusTransitionError",
        "AccountNotEmptyError",
        "AccountHasPendingTransactionsError",
        "AccountNotFoundError",
        "UnauthorizedError",
        "InternalServerError",
    ];

    #[test]
    fn a_chain_failed_by_a_missing_sentinel_is_a_ledger_error_not_an_overdraft() {
        let err = close_refusal(&[
            CreateTransferErrorKind::LinkedEventFailed,
            CreateTransferErrorKind::CreditAccountNotFound,
        ]);
        match err {
            AppError::TigerBeetleError(msg) => {
                assert!(msg.contains("CreditAccountNotFound"), "{msg}")
            }
            other => panic!("expected a TigerBeetle error, got {other:?}"),
        }
    }

    #[test]
    fn an_account_closed_meanwhile_is_a_ledger_error_the_retry_finishes() {
        assert!(matches!(
            close_refusal(&[
                CreateTransferErrorKind::DebitAccountAlreadyClosed,
                CreateTransferErrorKind::LinkedEventFailed,
            ]),
            AppError::TigerBeetleError(_)
        ));
    }

    #[test]
    fn every_close_refusal_is_an_error_the_status_operations_list() {
        for kind in [
            CreateTransferErrorKind::LinkedEventFailed,
            CreateTransferErrorKind::ExceedsCredits,
            CreateTransferErrorKind::ExceedsDebits,
            CreateTransferErrorKind::DebitAccountNotFound,
            CreateTransferErrorKind::CreditAccountNotFound,
            CreateTransferErrorKind::DebitAccountAlreadyClosed,
            CreateTransferErrorKind::CreditAccountAlreadyClosed,
            CreateTransferErrorKind::Exists,
        ] {
            let shape = close_refusal(&[kind]).response_parts().1;
            assert!(
                STATUS_OPERATION_SHAPES.contains(&shape),
                "{kind:?} maps to {shape}"
            );
        }
    }
}

#[cfg(test)]
mod reopen_tests {
    use super::*;

    #[test]
    fn closing_transfers_tigerbeetle_never_applied_leave_nothing_to_reopen() {
        assert!(nothing_left_to_reopen(&[
            CreateTransferErrorKind::PendingTransferNotFound,
            CreateTransferErrorKind::LinkedEventFailed,
        ]));
    }

    #[test]
    fn closing_transfers_voided_already_leave_nothing_to_reopen() {
        assert!(nothing_left_to_reopen(&[
            CreateTransferErrorKind::PendingTransferAlreadyVoided,
            CreateTransferErrorKind::LinkedEventFailed,
        ]));
    }

    #[test]
    fn any_other_refusal_is_a_failed_reopen() {
        assert!(!nothing_left_to_reopen(&[
            CreateTransferErrorKind::DebitAccountNotFound,
            CreateTransferErrorKind::LinkedEventFailed,
        ]));
        assert!(!nothing_left_to_reopen(&[
            CreateTransferErrorKind::LinkedEventFailed
        ]));
        assert!(!nothing_left_to_reopen(&[]));
    }
}
