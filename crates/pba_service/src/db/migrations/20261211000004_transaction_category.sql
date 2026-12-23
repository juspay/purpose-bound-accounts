-- Free-text category of a transfer from a PB account to a normal account,
-- on both legs. Stored for reporting and never interpreted. NULL on every
-- other row.
--
-- See docs/superpowers/specs/2026-12-10-refunds-payouts-account-status-design.md (C6).

ALTER TABLE transactions ADD COLUMN category TEXT NULL;
