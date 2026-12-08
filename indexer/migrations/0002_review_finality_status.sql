-- 0002: hardening (review / dead-letter state, safe revert decisions,
-- outbox cancellation, collection snapshot status).

-- Blockhash the tx was signed against: a confirmed tx is only declared
-- dropped once this blockhash can no longer be used (`isBlockhashValid`).
ALTER TABLE tx_seen ADD COLUMN recent_blockhash TEXT;

-- Non-NULL = committed (cursor moved past it) but needs a human:
--   'log_truncated'          escrow program ran but its logs were cut off
--   'dead_letter: <error>'   commit failed deterministically (bad data)
--   'relanded_after_revert'  a signature we reverted showed up again
ALTER TABLE tx_seen ADD COLUMN review TEXT;
CREATE INDEX tx_seen_review_idx ON tx_seen (processed_at) WHERE review IS NOT NULL;

-- Failed txs carry no events, so finality of them is irrelevant: keep them
-- out of the finalizer's work queue.
DROP INDEX tx_seen_unfinalized_idx;
CREATE INDEX tx_seen_unfinalized_idx ON tx_seen (slot)
    WHERE commitment = 'confirmed' AND NOT reverted AND NOT failed;

-- An undelivered webhook whose tx was reverted is cancelled instead of being
-- delivered after (or racing with) its `reverted` notice.
ALTER TABLE outbox ADD COLUMN cancelled_at TIMESTAMPTZ;
DROP INDEX outbox_due_idx;
CREATE INDEX outbox_due_idx ON outbox (next_attempt_at, created_at)
    WHERE delivered_at IS NULL AND cancelled_at IS NULL;

-- Slot of the last completed ownership snapshot of a watched collection
-- (NULL = never snapshotted: ownership reads for it are not authoritative).
ALTER TABLE watched_addresses ADD COLUMN snapshot_slot BIGINT;
