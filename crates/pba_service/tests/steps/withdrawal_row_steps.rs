//! Steps that look behind the withdrawal operations' answers: the last
//! withdrawal's row in PG and its transfer in TigerBeetle.

use cucumber::then;
use tigerbeetle_unofficial as tb;
use uuid::Uuid;

use super::hold_steps::{db, tigerbeetle};
use super::withdrawal_hold_steps::withdrawal_id;
use crate::common::AccountKind;
use crate::PbaWorld;

/// The TigerBeetle transfer codes of PB and normal-account withdrawals.
const PB_WITHDRAWAL_CODE: u16 = 300;
const NORMAL_WITHDRAWAL_CODE: u16 = 310;
/// `WITHDRAWAL_SETTLEMENT_TB_ID` in `src/repository/ledger_repo.rs`.
const WITHDRAWAL_SETTLEMENT_TB_ID: u128 = u128::MAX - 12;

/// The id of the scenario's last withdrawal, as its row's key.
fn withdrawal_uuid(world: &PbaWorld) -> Uuid {
    let id = withdrawal_id(world);
    Uuid::parse_str(&id).unwrap_or_else(|e| panic!("Bad withdrawal id {id:?}: {e}"))
}

/// The row names the TigerBeetle transfer that moved the money: a posted
/// transfer of `amount`, with the account kind's withdrawal code, to the
/// withdrawal settlement account.
#[then(
    regex = r"^the withdrawal's row names its posted TigerBeetle transfer of (\d+) paisa from the (PB|normal) account$"
)]
async fn row_names_posted_transfer(world: &mut PbaWorld, amount: u128, kind: AccountKind) {
    let id = withdrawal_uuid(world);
    let tb_transfer_id: String =
        sqlx::query_scalar("SELECT tb_transfer_id::text FROM transactions WHERE id = $1")
            .bind(id)
            .fetch_one(db(world).await)
            .await
            .unwrap_or_else(|e| panic!("Failed to read the withdrawal's row: {e}"));
    let tb_transfer_id: u128 = tb_transfer_id
        .parse()
        .unwrap_or_else(|e| panic!("Bad tb_transfer_id {tb_transfer_id:?}: {e}"));
    assert_ne!(tb_transfer_id, 0, "the withdrawal's row names no transfer");
    let transfers = tigerbeetle()
        .lookup_transfers(vec![tb_transfer_id])
        .await
        .unwrap_or_else(|e| panic!("TigerBeetle lookup failed: {e:?}"));
    let transfer = transfers
        .first()
        .unwrap_or_else(|| panic!("No TigerBeetle transfer {tb_transfer_id}"));
    let code = match kind {
        AccountKind::Pb => PB_WITHDRAWAL_CODE,
        AccountKind::Normal => NORMAL_WITHDRAWAL_CODE,
    };
    assert_eq!(transfer.code(), code, "transfer code");
    assert_eq!(transfer.amount(), amount, "transfer amount");
    assert_eq!(
        transfer.credit_account_id(),
        WITHDRAWAL_SETTLEMENT_TB_ID,
        "credited account"
    );
    assert!(
        !transfer.flags().contains(tb::transfer::Flags::PENDING),
        "a withdrawal made at once is a posted transfer"
    );
}

/// A withdrawal made at once is no hold: its row has no correlation_id for
/// the timeout poller to group, and no timeout.
#[then("the withdrawal's row has no correlation_id and no timeout")]
async fn row_has_no_correlation_or_timeout(world: &mut PbaWorld) {
    let id = withdrawal_uuid(world);
    let (correlation_id, timeout_seconds): (Option<Uuid>, Option<i32>) =
        sqlx::query_as("SELECT correlation_id, timeout_seconds FROM transactions WHERE id = $1")
            .bind(id)
            .fetch_one(db(world).await)
            .await
            .unwrap_or_else(|e| panic!("Failed to read the withdrawal's row: {e}"));
    assert_eq!(
        (correlation_id, timeout_seconds),
        (None, None),
        "correlation_id and timeout_seconds of withdrawal {id}"
    );
}
