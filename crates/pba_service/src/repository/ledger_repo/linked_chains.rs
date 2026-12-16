//! Posting or voiding several holds as one linked TigerBeetle chain.

use tb::error::CreateTransferErrorKind;
use tb::transfer::Flags as TransferFlags;
use tigerbeetle_unofficial as tb;

use super::{generate_transfer_id, map_pending_resolution_kind, LedgerRepo};
use crate::error::AppError;

/// What TigerBeetle did with one event of a linked chain.
#[derive(Debug)]
pub enum LinkedEventOutcome {
    /// The whole chain applied, this event included.
    Applied,
    /// Not applied, because another event in the chain failed.
    ChainFailed,
    /// This event failed on its own: `TbPendingAlreadyPosted`,
    /// `TbPendingAlreadyVoided`, `TbPendingExpired`, or `TigerBeetleError`
    /// for anything else.
    Failed(AppError),
}

impl LedgerRepo {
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
}

/// Flags every transfer but the last `LINKED`, so the batch is one chain
/// that applies as a whole or not at all.
pub(super) fn link_chain(transfers: Vec<tb::Transfer>) -> Vec<tb::Transfer> {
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
                Some(kind) => LinkedEventOutcome::Failed(
                    map_pending_resolution_kind(kind).unwrap_or_else(|| {
                        AppError::TigerBeetleError(format!(
                            "{context} failed at event {event}: {kind:?}"
                        ))
                    }),
                ),
            }
        })
        .collect()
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
            LinkedEventOutcome::Failed(AppError::TbPendingExpired)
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
            LinkedEventOutcome::Failed(AppError::TbPendingAlreadyVoided)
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
