-- Idempotent normal-account create and a free-text label.
--
-- idempotency_key: a create carrying a key an account already holds returns
-- that account. The row is written before the TigerBeetle account, so a
-- retry with the same key completes an attempt that stopped between the two
-- writes. Unique across normal accounts; NULL for creates without a key and
-- for older accounts.
--
-- label: stored and returned, never interpreted.
--
-- See docs/superpowers/specs/2026-12-10-refunds-payouts-account-status-design.md (C7, K9).

ALTER TABLE normal_accounts
    ADD COLUMN idempotency_key VARCHAR(255) NULL,
    ADD COLUMN label           TEXT NULL;

CREATE UNIQUE INDEX uq_normal_accounts_idempotency
    ON normal_accounts (idempotency_key) WHERE idempotency_key IS NOT NULL;
