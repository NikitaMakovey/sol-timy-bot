-- 0003: escrow is the only sale path; memo `payment` events are no longer
-- decoded or delivered (the server's webhook rejects that kind).

-- Undelivered `payment` webhooks — and `reverted` notices for payment events —
-- would be POSTed to a server that no longer understands them: drop them
-- together with the payment history. `tx_seen`/`address_txs` rows stay: they
-- only record that the signature was processed.
DELETE FROM outbox
WHERE kind = 'payment'
   OR event_id IN (SELECT id FROM chain_events WHERE kind = 'payment');
DELETE FROM chain_events WHERE kind = 'payment';

ALTER TABLE chain_events DROP CONSTRAINT chain_events_kind_check;
ALTER TABLE chain_events ADD CONSTRAINT chain_events_kind_check
    CHECK (kind IN ('escrow_purchase', 'deposit', 'withdraw'));
