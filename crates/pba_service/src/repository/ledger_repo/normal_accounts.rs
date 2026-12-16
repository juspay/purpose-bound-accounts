//! Creating the TigerBeetle account behind a normal account.

use tb::account::Flags as AccountFlags;
use tb::error::{CreateAccountErrorKind, CreateAccountsError};
use tigerbeetle_unofficial as tb;

use super::{LedgerRepo, CODE_NORMAL_POOL, LEDGER_INR_PAISA};
use crate::error::AppError;

impl LedgerRepo {
    /// Creates the TigerBeetle account behind a normal account. One that
    /// already exists exactly as asked (same flags, ledger and code:
    /// TigerBeetle's `Exists`) counts as created, so a retry completes an
    /// earlier attempt.
    pub async fn create_normal_account(&self, tb_account_id: u128) -> Result<(), AppError> {
        let account = tb::Account::new(tb_account_id, LEDGER_INR_PAISA, CODE_NORMAL_POOL)
            .with_flags(AccountFlags::DEBITS_MUST_NOT_EXCEED_CREDITS | AccountFlags::HISTORY);

        match self.client.create_accounts(vec![account]).await {
            Ok(()) => {
                tracing::info!(tb_account_id = %tb_account_id, "Created TB normal account");
                Ok(())
            }
            Err(CreateAccountsError::Api(ref api_err))
                if already_exists(
                    &api_err
                        .as_slice()
                        .iter()
                        .map(|e| e.kind())
                        .collect::<Vec<_>>(),
                ) =>
            {
                tracing::info!(tb_account_id = %tb_account_id, "TB normal account already exists");
                Ok(())
            }
            Err(e) => Err(AppError::TigerBeetleError(format!(
                "create_normal_account failed: {e:?}"
            ))),
        }
    }
}

/// TigerBeetle's answer for an account that already exists exactly as
/// asked. `ExistsWith…` (different flags, ledger or code) is a real error.
fn already_exists(kinds: &[CreateAccountErrorKind]) -> bool {
    matches!(kinds, [CreateAccountErrorKind::Exists])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_that_exists_as_asked_counts_as_created() {
        assert!(already_exists(&[CreateAccountErrorKind::Exists]));
    }

    #[test]
    fn an_account_that_exists_differently_is_an_error() {
        assert!(!already_exists(&[
            CreateAccountErrorKind::ExistsWithDifferentFlags
        ]));
        assert!(!already_exists(&[
            CreateAccountErrorKind::ExistsWithDifferentCode
        ]));
        assert!(!already_exists(&[
            CreateAccountErrorKind::ExistsWithDifferentLedger
        ]));
        assert!(!already_exists(&[]));
    }
}
