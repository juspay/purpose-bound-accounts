//! Reading TigerBeetle accounts' state, and closing and reopening them.

use tb::account::Flags as AccountFlags;
use tb::error::CreateTransferErrorKind;
use tb::transfer::Flags as TransferFlags;
use tigerbeetle_unofficial as tb;

use super::linked_chains::link_chain;
use super::{
    generate_transfer_id, to_u64, LedgerRepo, ACCOUNT_CLOSING_CODE, ACCOUNT_CLOSING_TB_ID,
    LEDGER_INR_PAISA,
};
use crate::error::AppError;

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

impl LedgerRepo {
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
            let shape = close_refusal(&[kind]).smithy_error_type();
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
