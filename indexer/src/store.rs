//! Postgres persistence. Every processed signature is committed in exactly one
//! database transaction (`tx_seen` + events + outbox + ownership + cursor), so
//! a crash at any point either loses nothing or re-runs the whole signature,
//! and re-running is a no-op thanks to the `tx_seen` primary key.

use std::{collections::HashMap, time::Duration};

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool, postgres::PgPoolOptions};

use crate::{
    config::Commitment,
    events::{self, DecodedEvent, EventKind},
};

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Upper bound on list endpoints.
pub const MAX_LIST_ITEMS: i64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchKind {
    Program,
    Address,
    Collection,
}

impl WatchKind {
    pub fn as_str(self) -> &'static str {
        match self {
            WatchKind::Program => "program",
            WatchKind::Address => "address",
            WatchKind::Collection => "collection",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "program" => WatchKind::Program,
            "collection" => WatchKind::Collection,
            _ => WatchKind::Address,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watched {
    pub address: String,
    pub kind: WatchKind,
    pub cursor_signature: Option<String>,
    pub cursor_slot: Option<u64>,
}

/// Core asset state read at `slot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetRow {
    pub id: String,
    pub collection: Option<String>,
    pub owner: String,
    pub name: String,
    pub uri: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssetBatch {
    pub slot: u64,
    pub upserts: Vec<AssetRow>,
    /// Known assets whose account no longer holds an `AssetV1`.
    pub burned: Vec<String>,
}

impl AssetBatch {
    pub fn is_empty(&self) -> bool {
        self.upserts.is_empty() && self.burned.is_empty()
    }
}

/// Everything derived from one signature, written atomically.
#[derive(Debug, Clone)]
pub struct ProcessedTx {
    pub signature: String,
    pub slot: u64,
    pub block_time: Option<i64>,
    pub err: Option<Value>,
    pub commitment: Commitment,
    /// `message.recentBlockhash` (unknown for failed txs, which are never fetched).
    pub recent_blockhash: Option<String>,
    /// `tx_seen.review` reason, when the tx needs a human (see migration 0002).
    pub review: Option<String>,
    pub events: Vec<DecodedEvent>,
    pub assets: AssetBatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitOutcome {
    Inserted { events: usize },
    AlreadySeen,
    /// The signature was reverted earlier (declared dropped) and has now been
    /// seen on chain again. Flagged `relanded_after_revert` for review.
    RelandedAfterRevert,
}

/// `tx_seen.review` reason for a signature that re-appeared after a revert.
pub const REVIEW_RELANDED: &str = "relanded_after_revert";
/// `tx_seen.review` prefix for signatures whose commit failed deterministically.
pub const REVIEW_DEAD_LETTER: &str = "dead_letter";

/// A confirmed signature awaiting finalization.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Unfinalized {
    pub signature: String,
    pub slot: i64,
    pub recent_blockhash: Option<String>,
}

/// Keyset position in the finalizer queue (`ORDER BY slot, signature`).
pub type QueueKey = (i64, String);

/// `GET /v1/collections/:c` — is the indexer's ownership data for a
/// collection authoritative?
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionStatus {
    pub collection: String,
    pub watched: bool,
    /// Slot of the last completed ownership snapshot (`null` = none yet).
    pub snapshot_slot: Option<i64>,
}

/// A committed signature that needs manual review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ReviewItem {
    pub signature: String,
    pub slot: i64,
    pub review: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct AssetDto {
    pub id: String,
    pub name: String,
    pub image: Option<String>,
    pub owner: String,
    pub collection: Option<String>,
    pub standard: String,
    pub compressed: bool,
    pub programmable: bool,
    pub slot: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChainEventDto {
    pub id: String,
    pub kind: String,
    pub slot: i64,
    pub signature: String,
    pub commitment: String,
    pub block_time: Option<i64>,
    pub data: Value,
    pub reverted: bool,
}

#[derive(FromRow)]
struct ChainEventRow {
    id: String,
    kind: String,
    slot: i64,
    signature: String,
    commitment: String,
    block_time: Option<i64>,
    data: Value,
    reverted: bool,
}

/// A reverted chain event (returned so callers can re-sync ownership).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevertedEvent {
    pub id: String,
    pub asset: Option<String>,
    /// What happened to the event's webhook.
    pub webhook: RevertedWebhook,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevertedWebhook {
    /// The original was already delivered: a `reverted` notice was enqueued.
    NoticeEnqueued,
    /// The original was not delivered yet: it was cancelled, and the server
    /// never hears about the event at all.
    OriginalCancelled,
    /// No webhook existed or it was already cancelled.
    None,
}

#[derive(Clone)]
pub struct Store {
    pool: PgPool,
}

/// `SELECT <AssetDto columns> FROM assets <tail>` as a string literal.
macro_rules! select_assets {
    ($tail:literal) => {
        concat!(
            "SELECT id, name, NULL::text AS image, owner, collection, 'core'::text AS standard, ",
            "false AS compressed, false AS programmable, slot FROM assets ",
            $tail
        )
    };
}

impl Store {
    pub async fn connect(url: &str) -> Result<Self> {
        let pool = PgPoolOptions::new()
            .max_connections(16)
            .acquire_timeout(Duration::from_secs(10))
            .connect(url)
            .await
            .context("connect to Postgres")?;
        Ok(Self { pool })
    }

    pub fn from_pool(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub async fn migrate(&self) -> Result<()> {
        MIGRATOR.run(&self.pool).await.context("run migrations")
    }

    pub async fn ping(&self) -> bool {
        sqlx::query("SELECT 1").execute(&self.pool).await.is_ok()
    }

    // ---- watch list -------------------------------------------------------

    /// Registers an address; returns true when it was not watched before.
    pub async fn watch(&self, address: &str, kind: WatchKind) -> Result<bool> {
        let r = sqlx::query("INSERT INTO watched_addresses (address, kind) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(address)
            .bind(kind.as_str())
            .execute(&self.pool)
            .await?;
        Ok(r.rows_affected() == 1)
    }

    pub async fn watched(&self) -> Result<Vec<Watched>> {
        let rows: Vec<(String, String, Option<String>, Option<i64>)> = sqlx::query_as(
            "SELECT address, kind, cursor_signature, cursor_slot FROM watched_addresses ORDER BY created_at, address",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(watched_from_row).collect())
    }

    pub async fn watched_one(&self, address: &str) -> Result<Option<Watched>> {
        let row: Option<(String, String, Option<String>, Option<i64>)> = sqlx::query_as(
            "SELECT address, kind, cursor_signature, cursor_slot FROM watched_addresses WHERE address = $1",
        )
        .bind(address)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(watched_from_row))
    }

    // ---- ingestion --------------------------------------------------------

    pub async fn is_seen(&self, signature: &str) -> Result<bool> {
        let r: Option<i32> = sqlx::query_scalar("SELECT 1 FROM tx_seen WHERE signature = $1")
            .bind(signature)
            .fetch_optional(&self.pool)
            .await?;
        Ok(r.is_some())
    }

    /// Commits one signature seen through `address`: tx_seen, chain events,
    /// outbox rows, ownership upserts and the cursor advance — atomically.
    /// When the signature was already processed (by this or another replica,
    /// or via another watched address) only the cursor moves.
    pub async fn commit_signature(&self, address: &str, tx: &ProcessedTx) -> Result<CommitOutcome> {
        let mut db = self.pool.begin().await?;
        let slot = to_i64(tx.slot);
        let inserted = insert_tx_seen(&mut db, tx, tx.review.as_deref()).await?;

        let outcome = if inserted {
            for ev in &tx.events {
                insert_event(&mut db, tx, ev).await?;
            }
            upsert_assets(&mut db, &tx.assets).await?;
            CommitOutcome::Inserted { events: tx.events.len() }
        } else {
            // Re-landing after a revert cannot be undone silently (the server
            // may already have acted on the `reverted` notice): flag it.
            let relanded: Option<String> = sqlx::query_scalar(
                "UPDATE tx_seen SET review = $2
                 WHERE signature = $1 AND reverted AND review IS DISTINCT FROM $2
                 RETURNING signature",
            )
            .bind(&tx.signature)
            .bind(REVIEW_RELANDED)
            .fetch_optional(&mut *db)
            .await?;
            if relanded.is_some() { CommitOutcome::RelandedAfterRevert } else { CommitOutcome::AlreadySeen }
        };

        record_and_advance_cursor(&mut db, address, &tx.signature, slot).await?;
        db.commit().await?;
        Ok(outcome)
    }

    /// Dead-letter path: commits `tx` as seen *without* its events or
    /// ownership effects, with `review = 'dead_letter: <error>'`, and advances
    /// the cursor — so one malformed transaction cannot stall an address.
    pub async fn commit_dead_letter(&self, address: &str, tx: &ProcessedTx, error: &str) -> Result<CommitOutcome> {
        let mut db = self.pool.begin().await?;
        let reason = format!("{REVIEW_DEAD_LETTER}: {}", sanitize_text(error).chars().take(500).collect::<String>());
        let inserted = insert_tx_seen(&mut db, tx, Some(&reason)).await?;
        record_and_advance_cursor(&mut db, address, &tx.signature, to_i64(tx.slot)).await?;
        db.commit().await?;
        Ok(if inserted { CommitOutcome::Inserted { events: 0 } } else { CommitOutcome::AlreadySeen })
    }

    /// Ownership snapshot / refresh outside a signature transaction.
    pub async fn upsert_assets(&self, batch: &AssetBatch) -> Result<()> {
        let mut db = self.pool.begin().await?;
        upsert_assets(&mut db, batch).await?;
        db.commit().await?;
        Ok(())
    }

    // ---- finality ---------------------------------------------------------

    /// Confirmed, non-reverted, successful signatures awaiting finalization,
    /// oldest first, strictly after `after` (keyset pagination). Failed txs
    /// are excluded: they carry no events, so their finality is irrelevant.
    pub async fn unfinalized(&self, after: Option<&QueueKey>, limit: i64) -> Result<Vec<Unfinalized>> {
        let (slot, sig) = after.map_or((-1, String::new()), |(s, g)| (*s, g.clone()));
        Ok(sqlx::query_as(
            "SELECT signature, slot, recent_blockhash FROM tx_seen
             WHERE commitment = 'confirmed' AND NOT reverted AND NOT failed AND (slot, signature) > ($1, $2)
             ORDER BY slot, signature LIMIT $3",
        )
        .bind(slot)
        .bind(sig)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn mark_finalized(&self, signatures: &[String]) -> Result<u64> {
        if signatures.is_empty() {
            return Ok(0);
        }
        let mut db = self.pool.begin().await?;
        let n = sqlx::query(
            "UPDATE tx_seen SET commitment = 'finalized', finalized_at = now()
             WHERE signature = ANY($1) AND commitment = 'confirmed' AND NOT reverted",
        )
        .bind(signatures)
        .execute(&mut *db)
        .await?
        .rows_affected();
        sqlx::query("UPDATE chain_events SET commitment = 'finalized' WHERE signature = ANY($1) AND NOT reverted")
            .bind(signatures)
            .execute(&mut *db)
            .await?;
        db.commit().await?;
        Ok(n)
    }

    /// Marks a confirmed signature as dropped from the chain: flags its
    /// events and rewinds any cursor that pointed at it. Per event, the
    /// webhook is resolved under the original outbox row's lock (waiting for
    /// an in-flight delivery to finish):
    /// * already delivered → enqueue a `reverted` notice;
    /// * not delivered yet → cancel the original (the server never sees it),
    ///   so a `reverted` can never overtake or race its original.
    ///
    /// Idempotent; returns the reverted events.
    pub async fn revert_signature(&self, signature: &str) -> Result<Vec<RevertedEvent>> {
        let mut db = self.pool.begin().await?;
        let hit: Option<(i64, Option<i64>)> = sqlx::query_as(
            "UPDATE tx_seen SET reverted = true, reverted_at = now()
             WHERE signature = $1 AND commitment = 'confirmed' AND NOT reverted
             RETURNING slot, block_time",
        )
        .bind(signature)
        .fetch_optional(&mut *db)
        .await?;
        let Some((slot, block_time)) = hit else {
            return Ok(Vec::new());
        };
        let rows: Vec<(String, Option<String>)> =
            sqlx::query_as("UPDATE chain_events SET reverted = true WHERE signature = $1 RETURNING id, asset")
                .bind(signature)
                .fetch_all(&mut *db)
                .await?;
        let mut reverted = Vec::with_capacity(rows.len());
        for (original_id, asset) in rows {
            let original: Option<(bool, bool)> = sqlx::query_as(
                "SELECT delivered_at IS NOT NULL, cancelled_at IS NOT NULL FROM outbox WHERE id = $1 FOR UPDATE",
            )
            .bind(&original_id)
            .fetch_optional(&mut *db)
            .await?;
            let webhook = match original {
                Some((true, _)) => {
                    let id = events::reverted_event_id(&original_id);
                    let body = events::envelope_body(
                        &id,
                        EventKind::Reverted,
                        slot as u64,
                        signature,
                        Commitment::Finalized,
                        block_time,
                        &json!({ "originalId": original_id }),
                    );
                    sqlx::query(
                        "INSERT INTO outbox (id, event_id, kind, body) VALUES ($1, $2, 'reverted', $3)
                         ON CONFLICT DO NOTHING",
                    )
                    .bind(&id)
                    .bind(&original_id)
                    .bind(&body)
                    .execute(&mut *db)
                    .await?;
                    RevertedWebhook::NoticeEnqueued
                }
                Some((false, false)) => {
                    sqlx::query(
                        "UPDATE outbox SET cancelled_at = now(), last_error = 'cancelled: tx reverted before delivery'
                         WHERE id = $1",
                    )
                    .bind(&original_id)
                    .execute(&mut *db)
                    .await?;
                    RevertedWebhook::OriginalCancelled
                }
                Some((false, true)) | None => RevertedWebhook::None,
            };
            reverted.push(RevertedEvent { id: original_id, asset, webhook });
        }
        // Rewind cursors that point at the dropped signature to the newest
        // surviving signature of that address (NULL => full re-scan, which is
        // safe because processing is idempotent).
        sqlx::query(
            "UPDATE watched_addresses w SET
                 (cursor_signature, cursor_slot) = (
                     SELECT a.signature, a.slot FROM address_txs a JOIN tx_seen t USING (signature)
                     WHERE a.address = w.address AND NOT t.reverted
                     ORDER BY a.slot DESC LIMIT 1),
                 updated_at = now()
             WHERE w.cursor_signature = $1",
        )
        .bind(signature)
        .execute(&mut *db)
        .await?;
        db.commit().await?;
        Ok(reverted)
    }

    // ---- collection status / review ---------------------------------------

    /// Records a completed ownership snapshot of a watched collection.
    pub async fn mark_snapshot(&self, collection: &str, slot: u64) -> Result<()> {
        sqlx::query(
            "UPDATE watched_addresses SET snapshot_slot = GREATEST(COALESCE(snapshot_slot, 0), $2), updated_at = now()
             WHERE address = $1 AND kind = 'collection'",
        )
        .bind(collection)
        .bind(to_i64(slot))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn collection_status(&self, collection: &str) -> Result<CollectionStatus> {
        let row: Option<Option<i64>> = sqlx::query_scalar(
            "SELECT snapshot_slot FROM watched_addresses WHERE address = $1 AND kind = 'collection'",
        )
        .bind(collection)
        .fetch_optional(&self.pool)
        .await?;
        Ok(CollectionStatus {
            collection: collection.to_owned(),
            watched: row.is_some(),
            snapshot_slot: row.flatten(),
        })
    }

    /// Committed signatures flagged for manual review, newest first.
    pub async fn needs_review(&self, limit: i64) -> Result<Vec<ReviewItem>> {
        Ok(sqlx::query_as(
            "SELECT signature, slot, review FROM tx_seen WHERE review IS NOT NULL ORDER BY processed_at DESC LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await?)
    }

    // ---- reads ------------------------------------------------------------

    pub async fn get_asset(&self, id: &str) -> Result<Option<AssetDto>> {
        Ok(sqlx::query_as(select_assets!("WHERE id = $1 AND NOT burned")).bind(id).fetch_optional(&self.pool).await?)
    }

    pub async fn assets_by_owner(&self, owner: &str, collection: Option<&str>) -> Result<Vec<AssetDto>> {
        Ok(sqlx::query_as(select_assets!(
            "WHERE owner = $1 AND ($2::text IS NULL OR collection = $2) AND NOT burned ORDER BY id LIMIT $3"
        ))
        .bind(owner)
        .bind(collection)
        .bind(MAX_LIST_ITEMS)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn assets_by_collection(&self, collection: &str, owner: Option<&str>) -> Result<Vec<AssetDto>> {
        Ok(sqlx::query_as(select_assets!(
            "WHERE collection = $1 AND ($2::text IS NULL OR owner = $2) AND NOT burned ORDER BY id LIMIT $3"
        ))
        .bind(collection)
        .bind(owner)
        .bind(MAX_LIST_ITEMS)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn events_by_order(&self, order_id: &str) -> Result<Vec<ChainEventDto>> {
        let rows: Vec<ChainEventRow> = sqlx::query_as(
            "SELECT id, kind, slot, signature, commitment, block_time, data, reverted
             FROM chain_events WHERE order_id = $1 ORDER BY slot, ix_index",
        )
        .bind(order_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| ChainEventDto {
                id: r.id,
                kind: r.kind,
                slot: r.slot,
                signature: r.signature,
                commitment: r.commitment,
                block_time: r.block_time,
                data: r.data,
                reverted: r.reverted,
            })
            .collect())
    }
}

fn watched_from_row(
    (address, kind, cursor_signature, cursor_slot): (String, String, Option<String>, Option<i64>),
) -> Watched {
    Watched { address, kind: WatchKind::parse(&kind), cursor_signature, cursor_slot: cursor_slot.map(|s| s as u64) }
}

fn to_i64(v: u64) -> i64 {
    i64::try_from(v).expect("slot fits in i64")
}

/// Postgres `TEXT` cannot hold NUL; on-chain strings (asset names/uris) are
/// arbitrary bytes, so strip it rather than failing the whole commit.
pub fn sanitize_text(s: &str) -> std::borrow::Cow<'_, str> {
    if s.contains('\0') { std::borrow::Cow::Owned(s.replace('\0', "")) } else { std::borrow::Cow::Borrowed(s) }
}

/// Inserts the `tx_seen` row; false when the signature was already recorded.
async fn insert_tx_seen(db: &mut PgConnection, tx: &ProcessedTx, review: Option<&str>) -> Result<bool> {
    let inserted: Option<String> = sqlx::query_scalar(
        "INSERT INTO tx_seen (signature, slot, block_time, failed, err, commitment, finalized_at, recent_blockhash, review)
         VALUES ($1, $2, $3, $4, $5, $6, CASE WHEN $6 = 'finalized' THEN now() END, $7, $8)
         ON CONFLICT (signature) DO NOTHING
         RETURNING signature",
    )
    .bind(&tx.signature)
    .bind(to_i64(tx.slot))
    .bind(tx.block_time)
    .bind(tx.err.is_some())
    .bind(&tx.err)
    .bind(tx.commitment.as_str())
    .bind(&tx.recent_blockhash)
    .bind(review)
    .fetch_optional(&mut *db)
    .await?;
    Ok(inserted.is_some())
}

async fn insert_event(db: &mut PgConnection, tx: &ProcessedTx, ev: &DecodedEvent) -> Result<()> {
    let id = events::event_id(&tx.signature, ev.ix_index);
    let kind = ev.data.kind();
    let data = ev.data.to_json();
    sqlx::query(
        "INSERT INTO chain_events (id, signature, ix_index, kind, slot, block_time, order_id, asset, data, commitment)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(&id)
    .bind(&tx.signature)
    .bind(ev.ix_index as i32)
    .bind(kind.as_str())
    .bind(to_i64(tx.slot))
    .bind(tx.block_time)
    .bind(ev.data.order_id())
    .bind(ev.data.asset())
    .bind(&data)
    .bind(tx.commitment.as_str())
    .execute(&mut *db)
    .await?;
    let body = events::envelope_body(&id, kind, tx.slot, &tx.signature, tx.commitment, tx.block_time, &data);
    sqlx::query("INSERT INTO outbox (id, event_id, kind, body) VALUES ($1, $1, $2, $3)")
        .bind(&id)
        .bind(kind.as_str())
        .bind(&body)
        .execute(&mut *db)
        .await?;
    Ok(())
}

/// Records that `address` saw `signature` and advances its cursor — one
/// statement (one round-trip) because it runs once per signature per watched
/// address, which dominates ingest cost under load.
async fn record_and_advance_cursor(db: &mut PgConnection, address: &str, signature: &str, slot: i64) -> Result<()> {
    sqlx::query(
        "WITH seen AS (
             INSERT INTO address_txs (address, signature, slot) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING
         )
         UPDATE watched_addresses SET cursor_signature = $2, cursor_slot = $3, updated_at = now()
         WHERE address = $1 AND (cursor_slot IS NULL OR cursor_slot <= $3)",
    )
    .bind(address)
    .bind(signature)
    .bind(slot)
    .execute(&mut *db)
    .await?;
    Ok(())
}

/// Slot-monotonic ownership upsert: rows only change when the incoming slot is
/// >= the stored one, so late or replayed reads never roll ownership back.
async fn upsert_assets(db: &mut PgConnection, batch: &AssetBatch) -> Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    let slot = to_i64(batch.slot);
    // ON CONFLICT cannot touch the same row twice in one statement: dedupe.
    let mut by_id: HashMap<&str, &AssetRow> = HashMap::new();
    for a in &batch.upserts {
        by_id.insert(&a.id, a);
    }
    if !by_id.is_empty() {
        let (mut ids, mut colls, mut owners, mut names, mut uris) = (vec![], vec![], vec![], vec![], vec![]);
        for a in by_id.values() {
            ids.push(a.id.clone());
            colls.push(a.collection.clone());
            owners.push(a.owner.clone());
            names.push(sanitize_text(&a.name).into_owned());
            uris.push(sanitize_text(&a.uri).into_owned());
        }
        sqlx::query(
            "INSERT INTO assets (id, collection, owner, name, uri, burned, slot, updated_at)
             SELECT u.id, u.collection, u.owner, u.name, u.uri, false, $6, now()
             FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[], $5::text[])
                  AS u(id, collection, owner, name, uri)
             ON CONFLICT (id) DO UPDATE SET
                 collection = excluded.collection, owner = excluded.owner, name = excluded.name,
                 uri = excluded.uri, burned = false, slot = excluded.slot, updated_at = now()
             WHERE excluded.slot >= assets.slot",
        )
        .bind(&ids)
        .bind(&colls)
        .bind(&owners)
        .bind(&names)
        .bind(&uris)
        .bind(slot)
        .execute(&mut *db)
        .await?;
    }
    if !batch.burned.is_empty() {
        sqlx::query("UPDATE assets SET burned = true, slot = $2, updated_at = now() WHERE id = ANY($1) AND slot <= $2")
            .bind(&batch.burned)
            .bind(slot)
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}
