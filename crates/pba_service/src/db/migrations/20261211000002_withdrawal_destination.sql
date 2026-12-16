-- Where a withdrawal pays out: an IFSC with a masked account number, and/or a
-- VPA. Stored for reconciliation and never interpreted; the payout reference
-- stays in gateway_ref. NULL on every other row and on older withdrawals.
--
-- See docs/superpowers/specs/2026-12-10-refunds-payouts-account-status-design.md (C5).

ALTER TABLE transactions
    ADD COLUMN destination_ifsc           TEXT NULL,
    ADD COLUMN destination_account_masked TEXT NULL,
    ADD COLUMN destination_vpa            TEXT NULL;
