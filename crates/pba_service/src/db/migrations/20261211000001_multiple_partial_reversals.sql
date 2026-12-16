-- A transfer can be reversed in parts, more than once. The service locks the
-- original transfer's row and checks the amount left to reverse under the
-- lock, so the at-most-one index goes. The plain index
-- idx_transactions_reverses_transaction_id stays for lookups by original.
--
-- See docs/superpowers/specs/2026-12-10-refunds-payouts-account-status-design.md (C4).

DROP INDEX uq_transactions_reverses_transfer;
