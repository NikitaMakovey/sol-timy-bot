//! HTTP API (axum): health, metrics, watch registration and read endpoints.

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{Notify, mpsc};
use tracing::{error, info};

use crate::{
    ingest::IngestCommand,
    metrics::Metrics,
    pubkey,
    store::{Store, WatchKind},
    sync_state::SyncState,
};

/// Max addresses + collections per `POST /v1/watch`.
pub const MAX_WATCH_PER_REQUEST: usize = 500;

#[derive(Clone)]
pub struct ApiState {
    pub store: Store,
    pub metrics: Metrics,
    pub sync: Arc<SyncState>,
    pub api_token: Arc<str>,
    pub commands: mpsc::Sender<IngestCommand>,
    pub watch_changed: Arc<Notify>,
}

pub fn router(state: ApiState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/metrics", get(metrics))
        .route("/v1/watch", post(watch))
        .route("/v1/assets/{id}", get(asset))
        .route("/v1/owners/{wallet}/assets", get(owner_assets))
        .route("/v1/collections/{collection}", get(collection_status))
        .route("/v1/collections/{collection}/assets", get(collection_assets))
        .route("/v1/review", get(review))
        .route("/v1/orders/{order_id}/events", get(order_events))
        .with_state(state)
}

pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        error!(error = %format!("{e:#}"), "api error");
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into())
    }
}

fn bad_request(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, msg.into())
}

fn require_pubkey(what: &str, v: &str) -> Result<(), ApiError> {
    if pubkey::is_valid(v) { Ok(()) } else { Err(bad_request(format!("invalid {what}: {v}"))) }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn authorize(headers: &HeaderMap, token: &str) -> Result<(), ApiError> {
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);
    match presented {
        Some(t) if constant_time_eq(t.as_bytes(), token.as_bytes()) => Ok(()),
        _ => Err(ApiError(StatusCode::UNAUTHORIZED, "unauthorized".into())),
    }
}

async fn health(State(s): State<ApiState>) -> Response {
    let ok = s.store.ping().await;
    let body = Json(json!({ "ok": ok, "lastSlot": s.sync.synced_slot(), "lagSlots": s.sync.lag_slots() }));
    let status = if ok { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE };
    (status, body).into_response()
}

async fn metrics(State(s): State<ApiState>) -> Response {
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], s.metrics.render()).into_response()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WatchRequest {
    #[serde(default)]
    pub addresses: Vec<String>,
    #[serde(default)]
    pub collections: Vec<String>,
}

async fn watch(
    State(s): State<ApiState>,
    headers: HeaderMap,
    body: Result<Json<WatchRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authorize(&headers, &s.api_token)?;
    let Json(req) = body.map_err(|e| bad_request(e.body_text()))?;
    if req.addresses.len() + req.collections.len() > MAX_WATCH_PER_REQUEST {
        return Err(bad_request(format!("at most {MAX_WATCH_PER_REQUEST} entries per request")));
    }
    for a in &req.addresses {
        require_pubkey("address", a)?;
    }
    for c in &req.collections {
        require_pubkey("collection", c)?;
    }

    let mut added_addresses = Vec::new();
    let mut added_collections = Vec::new();
    for a in &req.addresses {
        if s.store.watch(a, WatchKind::Address).await? {
            added_addresses.push(a.clone());
        }
    }
    for c in &req.collections {
        if s.store.watch(c, WatchKind::Collection).await? {
            added_collections.push(c.clone());
        }
    }
    // Snapshots are requested for every listed collection (cheap, idempotent,
    // and lets the server force a resync by re-registering).
    for c in &req.collections {
        let _ = s.commands.send(IngestCommand::Snapshot(c.clone())).await;
    }
    for a in &added_addresses {
        let _ = s.commands.send(IngestCommand::Poll(a.clone())).await;
    }
    if !added_addresses.is_empty() || !added_collections.is_empty() {
        s.watch_changed.notify_one();
        info!(addresses = ?added_addresses, collections = ?added_collections, "watch list extended");
    }
    Ok(Json(json!({ "ok": true, "added": { "addresses": added_addresses, "collections": added_collections } })))
}

async fn asset(State(s): State<ApiState>, Path(id): Path<String>) -> Result<Response, ApiError> {
    require_pubkey("asset id", &id)?;
    match s.store.get_asset(&id).await? {
        Some(a) => Ok(Json(a).into_response()),
        None => Err(ApiError(StatusCode::NOT_FOUND, "asset not found".into())),
    }
}

#[derive(Debug, Deserialize)]
pub struct CollectionFilter {
    pub collection: Option<String>,
}

async fn owner_assets(
    State(s): State<ApiState>,
    Path(wallet): Path<String>,
    Query(q): Query<CollectionFilter>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_pubkey("wallet", &wallet)?;
    if let Some(c) = &q.collection {
        require_pubkey("collection", c)?;
    }
    let items = s.store.assets_by_owner(&wallet, q.collection.as_deref()).await?;
    Ok(Json(json!({ "items": items })))
}

#[derive(Debug, Deserialize)]
pub struct OwnerFilter {
    pub owner: Option<String>,
}

async fn collection_assets(
    State(s): State<ApiState>,
    Path(collection): Path<String>,
    Query(q): Query<OwnerFilter>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_pubkey("collection", &collection)?;
    if let Some(o) = &q.owner {
        require_pubkey("owner", o)?;
    }
    let items = s.store.assets_by_collection(&collection, q.owner.as_deref()).await?;
    Ok(Json(json!({ "items": items })))
}

/// `{ collection, watched, snapshotSlot }`: ownership reads for a collection
/// are authoritative only once it is watched *and* snapshotted.
async fn collection_status(
    State(s): State<ApiState>,
    Path(collection): Path<String>,
) -> Result<Json<crate::store::CollectionStatus>, ApiError> {
    require_pubkey("collection", &collection)?;
    Ok(Json(s.store.collection_status(&collection).await?))
}

/// Signatures committed for manual review (bearer-protected: operator data).
async fn review(State(s): State<ApiState>, headers: HeaderMap) -> Result<Json<serde_json::Value>, ApiError> {
    authorize(&headers, &s.api_token)?;
    let items = s.store.needs_review(500).await?;
    Ok(Json(json!({ "items": items })))
}

async fn order_events(
    State(s): State<ApiState>,
    Path(order_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !crate::decoder::payment::is_order_id(&order_id) {
        return Err(bad_request("invalid order id"));
    }
    let items = s.store.events_by_order(&order_id).await?;
    Ok(Json(json!({ "items": items })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_parsing() {
        let mut h = HeaderMap::new();
        assert!(authorize(&h, "tok").is_err());
        h.insert(header::AUTHORIZATION, "Bearer tok".parse().unwrap());
        assert!(authorize(&h, "tok").is_ok());
        assert!(authorize(&h, "tok2").is_err());
        h.insert(header::AUTHORIZATION, "Basic tok".parse().unwrap());
        assert!(authorize(&h, "tok").is_err());
    }
}
