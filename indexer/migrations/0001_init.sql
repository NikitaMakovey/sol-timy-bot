-- timy-indexer schema (docs/ARCHITECTURE-rust.md §2).

-- Addresses whose history is ingested. `cursor_*` = newest signature fully
-- processed for that address (getSignaturesForAddress `until`).
CREATE TABLE watched_addresses (
    address           TEXT PRIMARY KEY,
    kind              TEXT NOT NULL CHECK (kind IN ('program', 'address', 'collection')),
    cursor_signature  TEXT,
    cursor_slot       BIGINT,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- One row per processed signature: the exactly-once guard.
CREATE TABLE tx_seen (
    signature     TEXT PRIMARY KEY,
    slot          BIGINT NOT NULL,
    block_time    BIGINT,
    failed        BOOLEAN NOT NULL,
    err           JSONB,
    commitment    TEXT NOT NULL CHECK (commitment IN ('confirmed', 'finalized')),
    reverted      BOOLEAN NOT NULL DEFAULT false,
    processed_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    finalized_at  TIMESTAMPTZ,
    reverted_at   TIMESTAMPTZ
);
CREATE INDEX tx_seen_unfinalized_idx ON tx_seen (slot) WHERE commitment = 'confirmed' AND NOT reverted;

-- Which watched address saw which signature (cursor repair after reverts).
CREATE TABLE address_txs (
    address    TEXT NOT NULL,
    signature  TEXT NOT NULL REFERENCES tx_seen (signature),
    slot       BIGINT NOT NULL,
    PRIMARY KEY (address, signature)
);
CREATE INDEX address_txs_address_slot_idx ON address_txs (address, slot DESC);

CREATE TABLE chain_events (
    id          TEXT PRIMARY KEY,                 -- "<signature>:<ixIndex>"
    signature   TEXT NOT NULL REFERENCES tx_seen (signature),
    ix_index    INTEGER NOT NULL,
    kind        TEXT NOT NULL CHECK (kind IN ('payment', 'escrow_purchase', 'deposit', 'withdraw')),
    slot        BIGINT NOT NULL,
    block_time  BIGINT,
    order_id    TEXT,
    asset       TEXT,
    data        JSONB NOT NULL,
    commitment  TEXT NOT NULL CHECK (commitment IN ('confirmed', 'finalized')),
    reverted    BOOLEAN NOT NULL DEFAULT false,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (signature, ix_index)
);
CREATE INDEX chain_events_order_idx ON chain_events (order_id) WHERE order_id IS NOT NULL;

-- Transactional outbox for the server webhook. `body` is the exact bytes that
-- are POSTed and HMAC-signed (stable across retries).
CREATE TABLE outbox (
    id               TEXT PRIMARY KEY,            -- webhook `id`
    event_id         TEXT NOT NULL,               -- chain_events.id (original event for `reverted`)
    kind             TEXT NOT NULL,
    body             TEXT NOT NULL,
    attempts         INTEGER NOT NULL DEFAULT 0,
    next_attempt_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_status      INTEGER,
    last_error       TEXT,
    delivered_at     TIMESTAMPTZ,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX outbox_due_idx ON outbox (next_attempt_at, created_at) WHERE delivered_at IS NULL;

-- Core asset ownership, slot-versioned: an update only applies when its slot
-- is >= the stored one.
CREATE TABLE assets (
    id          TEXT PRIMARY KEY,
    collection  TEXT,
    owner       TEXT NOT NULL,
    name        TEXT NOT NULL,
    uri         TEXT NOT NULL,
    burned      BOOLEAN NOT NULL DEFAULT false,
    slot        BIGINT NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX assets_owner_idx ON assets (owner, collection) WHERE NOT burned;
CREATE INDEX assets_collection_idx ON assets (collection, owner) WHERE NOT burned;
