//! The amount left to reverse of a normal → PB transfer. A transfer can be
//! reversed in parts, more than once, until its whole amount is reversed.
//! Pending and posted reversals count toward the amount reversed; a voided
//! reversal frees its amount.

use uuid::Uuid;

use crate::domain::transaction::{TransactionRecord, TransactionStatus};
use crate::error::AppError;

/// What is left to reverse after reversing `requested` of a transfer of
/// `original_amount`, of which `already_reversed` is reversed (pending and
/// posted reversals). Refuses a transfer with nothing left
/// (`TransferFullyReversed`), whatever the amount, and an amount that is zero
/// or more than what is left (`ReversalAmountInvalid`).
pub fn remaining_after(
    original_id: Uuid,
    original_amount: u64,
    already_reversed: u64,
    requested: u64,
) -> Result<u64, AppError> {
    let remaining = original_amount.saturating_sub(already_reversed);
    if remaining == 0 {
        return Err(AppError::TransferFullyReversed(original_id.to_string()));
    }
    if requested == 0 || requested > remaining {
        return Err(AppError::ReversalAmountInvalid {
            requested,
            remaining,
        });
    }
    Ok(remaining - requested)
}

/// What is left to reverse of a transfer of `original_amount`, given its
/// reversals. The same rule as `TransactionRepo::sum_reversals_of_in_tx`, for
/// rows read without the original's row lock: replays and the admin pages.
pub fn remaining_reversible(original_amount: u64, reversals: &[TransactionRecord]) -> u64 {
    let reversed: u64 = reversals
        .iter()
        .filter(|r| r.status != TransactionStatus::Voided)
        .map(|r| r.amount)
        .sum();
    original_amount.saturating_sub(reversed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::account_kind::AccountKind;
    use crate::domain::transaction::{TransactionDirection, TransactionType};

    const ORIGINAL: Uuid = Uuid::from_u128(1);

    #[test]
    fn a_first_partial_reversal_leaves_the_rest() {
        assert_eq!(remaining_after(ORIGINAL, 5000, 0, 2000).unwrap(), 3000);
    }

    #[test]
    fn reversing_exactly_what_is_left_leaves_nothing() {
        assert_eq!(remaining_after(ORIGINAL, 5000, 3000, 2000).unwrap(), 0);
    }

    #[test]
    fn more_than_what_is_left_is_refused_and_names_what_is_left() {
        match remaining_after(ORIGINAL, 5000, 3000, 2001) {
            Err(AppError::ReversalAmountInvalid {
                requested,
                remaining,
            }) => assert_eq!((requested, remaining), (2001, 2000)),
            other => panic!("expected ReversalAmountInvalid, got {other:?}"),
        }
    }

    #[test]
    fn zero_is_refused() {
        assert!(matches!(
            remaining_after(ORIGINAL, 5000, 0, 0),
            Err(AppError::ReversalAmountInvalid {
                requested: 0,
                remaining: 5000
            })
        ));
    }

    #[test]
    fn a_fully_reversed_transfer_is_refused_whatever_the_amount() {
        for requested in [0, 1, 5000] {
            assert!(matches!(
                remaining_after(ORIGINAL, 5000, 5000, requested),
                Err(AppError::TransferFullyReversed(id)) if id == ORIGINAL.to_string()
            ));
        }
    }

    #[test]
    fn more_reversed_than_the_transfer_counts_as_fully_reversed() {
        assert!(matches!(
            remaining_after(ORIGINAL, 5000, 6000, 1),
            Err(AppError::TransferFullyReversed(_))
        ));
    }

    fn reversal(amount: u64, status: TransactionStatus) -> TransactionRecord {
        TransactionRecord {
            id: Uuid::now_v7(),
            account_id: Uuid::from_u128(2),
            account_kind: AccountKind::Normal,
            transaction_type: TransactionType::Transfer,
            status,
            amount,
            pool: None,
            direction: TransactionDirection::Inbound,
            source_ifsc: None,
            source_account: None,
            gateway_ref: None,
            timeout_seconds: None,
            merchant_id: None,
            merchant_mcc: None,
            description: None,
            funding_type: Some("trust".into()),
            tb_transfer_id: 0,
            idempotency_key: None,
            correlation_id: Some(Uuid::now_v7()),
            reverses_transaction_id: Some(ORIGINAL),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn pending_and_posted_reversals_count_and_voided_ones_do_not() {
        let reversals = [
            reversal(1000, TransactionStatus::Posted),
            reversal(1500, TransactionStatus::Pending),
            reversal(2000, TransactionStatus::Voided),
        ];
        assert_eq!(remaining_reversible(5000, &reversals), 2500);
    }

    #[test]
    fn a_transfer_with_no_reversals_has_its_whole_amount_left() {
        assert_eq!(remaining_reversible(5000, &[]), 5000);
    }
}
