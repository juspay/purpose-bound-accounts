//! What PB and normal-account withdrawals share: the request, the result,
//! and `Withdrawals`, which makes a withdrawal (at once or behind a hold),
//! replays a key already used, and posts or voids a hold.
//!
//! A withdrawal is one `transactions` row (`type=withdrawal`,
//! `direction=outbound`) and one TigerBeetle transfer from the account to the
//! withdrawal settlement account: code 300 from a PB account's self pool,
//! code 310 from a normal account, for holds and withdrawals made at once
//! alike. The row records the transfer's id. A withdrawal made at once is
//! `settled`. A hold is `pending`, with a `timeout_seconds` and a
//! `correlation_id` (its own id), so the timeout poller expires it like any
//! other hold. Posting it makes it `settled`, voiding it `voided`.
//!
//! This file holds the request, the result, the accounts a withdrawal comes
//! from and `Withdrawals::withdraw`. The other methods of `Withdrawals` are
//! split by concern: `record` records a withdrawal (or replays the one a
//! concurrent request with the same key committed first), `resolve` posts or
//! voids a hold. `replay` checks a request against the withdrawal its key
//! already made.

mod record;
mod replay;
mod resolve;

use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction as PgTransaction};
use uuid::Uuid;

use crate::domain::account::Operation;
use crate::domain::account_kind::AccountKind;
use crate::domain::destination::Destination;
use crate::domain::transaction::{Settlement, TransactionRecord, TransactionStatus};
use crate::error::AppError;
use crate::repository::ledger_repo::LedgerRepo;
use crate::repository::normal_account_repo::NormalAccountRepo;
use crate::repository::pb_account_repo::PbAccountRepo;
use crate::repository::transaction_repo::TransactionRepo;

/// One withdrawal a caller asks for, from a PB account's self pool or a
/// normal account.
#[derive(Debug, Clone)]
pub struct NewWithdrawal<'a> {
    pub amount: u64,
    /// At once, or behind a hold (`Settlement::try_new`).
    pub settlement: Settlement,
    pub destination: Destination,
    /// The caller's payout reference.
    pub gateway_ref: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
}

impl NewWithdrawal<'_> {
    /// Refuses an amount of zero (`Validation`) for a hold, which reserves
    /// nothing, doesn't keep the account from closing and only the timeout
    /// poller clears, and for any normal-account withdrawal. A PB withdrawal
    /// of zero made at once is still accepted, as it always was.
    fn check_amount(&self, account_kind: AccountKind) -> Result<(), AppError> {
        let zero_refused = matches!(self.settlement, Settlement::Pending { .. })
            || account_kind == AccountKind::Normal;
        if self.amount == 0 && zero_refused {
            return Err(AppError::Validation("amount must be positive".into()));
        }
        Ok(())
    }
}

/// A withdrawal as the API and the admin return it.
#[derive(Debug, Clone, PartialEq)]
pub struct WithdrawalResult {
    pub withdrawal_id: Uuid,
    pub account_id: Uuid,
    pub amount: u64,
    /// `pending`, `settled` or `voided`.
    pub status: TransactionStatus,
    pub gateway_ref: Option<String>,
    /// Where the withdrawal pays out; empty when the caller gave none.
    pub destination: Destination,
    pub created_at: DateTime<Utc>,
}

impl From<TransactionRecord> for WithdrawalResult {
    fn from(row: TransactionRecord) -> Self {
        Self {
            withdrawal_id: row.id,
            account_id: row.account_id,
            amount: row.amount,
            status: row.status,
            gateway_ref: row.gateway_ref,
            destination: row.destination,
            created_at: row.created_at,
        }
    }
}

/// The accounts of the kind a withdrawal comes from.
#[derive(Clone, Copy)]
pub enum WithdrawalAccounts<'a> {
    Pb(&'a PbAccountRepo),
    Normal(&'a NormalAccountRepo),
}

/// The account a withdrawal debits, read when it is made.
#[derive(Debug, Clone, Copy)]
struct Debit {
    account_id: Uuid,
    /// The TigerBeetle account debited: the self pool or the normal account.
    tb_account_id: u128,
}

impl WithdrawalAccounts<'_> {
    fn kind(self) -> AccountKind {
        match self {
            Self::Pb(_) => AccountKind::Pb,
            Self::Normal(_) => AccountKind::Normal,
        }
    }

    /// The pool the row names: `self` for a PB account, whose self pool
    /// alone can be withdrawn; none for a normal account.
    fn pool(self) -> Option<&'static str> {
        match self {
            Self::Pb(_) => Some("self"),
            Self::Normal(_) => None,
        }
    }

    /// The TigerBeetle transfer code, for holds and withdrawals made at once
    /// alike.
    fn transfer_code(self) -> u16 {
        match self {
            Self::Pb(_) => 300,
            Self::Normal(_) => 310,
        }
    }

    /// Reads the account `account_id`, checks that it allows money out, and
    /// returns what a withdrawal from it debits.
    async fn debit(self, account_id: Uuid) -> Result<Debit, AppError> {
        let tb_account_id = match self {
            Self::Pb(repo) => {
                let account = repo.get_account(account_id).await?;
                account.check_status_for(Operation::Withdrawal)?;
                account.tb_self_account_id
            }
            Self::Normal(repo) => {
                let account = repo.get_account(account_id).await?;
                account.check_status_for(Operation::Withdrawal)?;
                account.tb_account_id
            }
        };
        Ok(Debit {
            account_id,
            tb_account_id,
        })
    }

    /// Reads the account on `tx`'s connection (no second pool connection
    /// while a row lock is held) and checks that it allows `operation`.
    async fn check_status_for_in_tx(
        self,
        tx: &mut PgTransaction<'_, Postgres>,
        account_id: Uuid,
        operation: Operation,
    ) -> Result<(), AppError> {
        match self {
            Self::Pb(repo) => repo
                .get_account_in_tx(tx, account_id)
                .await?
                .check_status_for(operation),
            Self::Normal(repo) => repo
                .get_account_in_tx(tx, account_id)
                .await?
                .check_status_for(operation),
        }
    }
}

/// Withdrawals from the accounts of one kind: what the PB and the
/// normal-account withdrawal services both do.
pub struct Withdrawals<'a> {
    pub ledger: &'a LedgerRepo,
    pub transactions: &'a TransactionRepo,
    pub accounts: WithdrawalAccounts<'a>,
    /// A hold's timeout when the request names none.
    pub default_timeout_seconds: u32,
}

impl Withdrawals<'_> {
    /// Withdraws `request.amount` from the account `account_id`: at once
    /// (`settled`), or behind a hold (`pending`). An amount of zero the
    /// request may not have is `Validation` (`NewWithdrawal::check_amount`).
    /// A key already used replays, whatever the account's status now, even
    /// one a concurrent request committed first (`record_or_replay`).
    pub async fn withdraw(
        &self,
        account_id: Uuid,
        request: NewWithdrawal<'_>,
    ) -> Result<WithdrawalResult, AppError> {
        let kind = self.accounts.kind();
        request.check_amount(kind)?;
        if let Some(key) = request.idempotency_key {
            if let Some(existing) = self
                .transactions
                .find_by_idempotency_key(kind, account_id, key)
                .await?
            {
                return request.replay(existing, kind, account_id, key);
            }
        }
        let debit = self.accounts.debit(account_id).await?;
        self.record_or_replay(&debit, &request).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::transaction::{TransactionDirection, TransactionType};

    pub(super) const ACCOUNT: Uuid = Uuid::from_u128(1);
    pub(super) const WITHDRAWAL: Uuid = Uuid::from_u128(7);

    /// A settled PB withdrawal of 2000 to a bank account, made with key "k-1".
    pub(super) fn withdrawal_row() -> TransactionRecord {
        TransactionRecord {
            id: WITHDRAWAL,
            account_id: ACCOUNT,
            account_kind: AccountKind::Pb,
            transaction_type: TransactionType::Withdrawal,
            status: TransactionStatus::Settled,
            amount: 2000,
            pool: Some("self".into()),
            direction: TransactionDirection::Outbound,
            source_ifsc: None,
            source_account: None,
            gateway_ref: Some("payout-1".into()),
            timeout_seconds: None,
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: None,
            tb_transfer_id: 0,
            idempotency_key: Some("k-1".into()),
            correlation_id: None,
            reverses_transaction_id: None,
            destination: bank_account(),
            category: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    /// The bank account `withdrawal_row` pays out to.
    pub(super) fn bank_account() -> Destination {
        Destination::parse(Some("HDFC0001234"), Some("XXXXXX1234"), None).unwrap()
    }

    /// The request that made `withdrawal_row`.
    pub(super) fn same_request() -> NewWithdrawal<'static> {
        NewWithdrawal {
            amount: 2000,
            settlement: Settlement::Immediate,
            destination: bank_account(),
            gateway_ref: None,
            idempotency_key: Some("k-1"),
        }
    }

    fn validation<T: std::fmt::Debug>(result: Result<T, AppError>) -> String {
        match result {
            Err(AppError::Validation(message)) => message,
            other => panic!("expected Validation, got {other:?}"),
        }
    }

    #[test]
    fn a_result_shows_the_row() {
        let result = WithdrawalResult::from(withdrawal_row());
        assert_eq!(result.withdrawal_id, WITHDRAWAL);
        assert_eq!(result.account_id, ACCOUNT);
        assert_eq!(result.amount, 2000);
        assert_eq!(result.status, TransactionStatus::Settled);
        assert_eq!(result.gateway_ref.as_deref(), Some("payout-1"));
        assert_eq!(result.destination, bank_account());
    }

    /// A request for `amount`, at once or as a hold.
    fn asking(amount: u64, pending: bool) -> NewWithdrawal<'static> {
        NewWithdrawal {
            amount,
            settlement: Settlement::new(pending, None),
            ..same_request()
        }
    }

    #[test]
    fn a_hold_of_zero_is_refused_for_either_account_kind() {
        for kind in [AccountKind::Pb, AccountKind::Normal] {
            let message = validation(asking(0, true).check_amount(kind));
            assert!(message.contains("amount must be positive"), "{message}");
        }
    }

    #[test]
    fn a_normal_account_withdrawal_of_zero_is_refused() {
        let message = validation(asking(0, false).check_amount(AccountKind::Normal));
        assert!(message.contains("amount must be positive"), "{message}");
    }

    #[test]
    fn a_pb_withdrawal_of_zero_made_at_once_is_still_accepted() {
        assert!(asking(0, false).check_amount(AccountKind::Pb).is_ok());
    }

    #[test]
    fn a_positive_amount_is_accepted_at_once_or_as_a_hold() {
        for kind in [AccountKind::Pb, AccountKind::Normal] {
            for pending in [false, true] {
                assert!(asking(1, pending).check_amount(kind).is_ok());
            }
        }
    }
}
