//! Webhook outbox dispatcher.
//!
//! Each round claims up to `batch_size` due rows with
//! `SELECT … FOR UPDATE SKIP LOCKED`, POSTs them (bounded concurrency) and
//! records the outcome in the same DB transaction. Row locks are held for the
//! whole round, so concurrent dispatchers (threads or replicas) never claim the
//! same row; a crash between POST and COMMIT re-delivers, which the server
//! tolerates (idempotent by `id`).

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Result;
use futures::{StreamExt, stream};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use sqlx::PgPool;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::{backoff::Backoff, metrics::Metrics};

pub const SIGNATURE_HEADER: &str = "x-timy-signature";

/// `hex(hmac_sha256(secret, body))`.
pub fn sign(secret: &[u8], body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

/// Constant-time verification (used by tests and the reference sink).
pub fn verify(secret: &[u8], body: &[u8], signature_hex: &str) -> bool {
    let Ok(sig) = hex::decode(signature_hex) else { return false };
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(body);
    mac.verify_slice(&sig).is_ok()
}

#[derive(Debug, Clone)]
pub struct DispatcherConfig {
    pub url: String,
    pub secret: String,
    pub batch_size: i64,
    pub concurrency: usize,
    pub backoff: Backoff,
    pub request_timeout: Duration,
    /// Sleep between rounds when there is nothing due (also woken by notify).
    pub idle_interval: Duration,
}

impl DispatcherConfig {
    pub fn new(url: impl Into<String>, secret: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            secret: secret.into(),
            batch_size: 32,
            concurrency: 8,
            backoff: Backoff::WEBHOOK,
            request_timeout: Duration::from_secs(10),
            idle_interval: Duration::from_secs(1),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DispatchStats {
    pub claimed: usize,
    pub delivered: usize,
    pub failed: usize,
}

#[derive(sqlx::FromRow)]
struct Due {
    id: String,
    body: String,
    attempts: i32,
}

enum Outcome {
    Delivered { status: u16 },
    Failed { status: Option<u16>, error: String },
}

pub struct Dispatcher {
    pool: PgPool,
    http: reqwest::Client,
    cfg: DispatcherConfig,
    metrics: Metrics,
    notify: Arc<Notify>,
}

impl Dispatcher {
    pub fn new(pool: PgPool, cfg: DispatcherConfig, metrics: Metrics, notify: Arc<Notify>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(cfg.request_timeout)
            .user_agent(concat!("timy-indexer/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { pool, http, cfg, metrics, notify })
    }

    /// Claims, delivers and records one batch.
    pub async fn run_once(&self) -> Result<DispatchStats> {
        let mut db = self.pool.begin().await?;
        let due: Vec<Due> = sqlx::query_as(
            "SELECT id, body, attempts FROM outbox
             WHERE delivered_at IS NULL AND cancelled_at IS NULL AND next_attempt_at <= now()
             ORDER BY next_attempt_at, created_at
             LIMIT $1
             FOR UPDATE SKIP LOCKED",
        )
        .bind(self.cfg.batch_size)
        .fetch_all(&mut *db)
        .await?;
        if due.is_empty() {
            db.commit().await?;
            return Ok(DispatchStats::default());
        }

        let results: Vec<(Due, Outcome)> = stream::iter(due)
            .map(|row| async move {
                let outcome = self.deliver(&row.body).await;
                (row, outcome)
            })
            .buffer_unordered(self.cfg.concurrency)
            .collect()
            .await;

        let mut stats = DispatchStats { claimed: results.len(), ..Default::default() };
        for (row, outcome) in results {
            match outcome {
                Outcome::Delivered { status } => {
                    stats.delivered += 1;
                    self.metrics.webhook_attempts.with_label_values(&["delivered"]).inc();
                    sqlx::query(
                        "UPDATE outbox SET delivered_at = now(), attempts = attempts + 1,
                             last_status = $2, last_error = NULL
                         WHERE id = $1",
                    )
                    .bind(&row.id)
                    .bind(status as i32)
                    .execute(&mut *db)
                    .await?;
                    debug!(id = %row.id, status, "webhook delivered");
                }
                Outcome::Failed { status, error } => {
                    stats.failed += 1;
                    self.metrics.webhook_attempts.with_label_values(&["failed"]).inc();
                    let attempt = (row.attempts + 1) as u32;
                    let delay = self.cfg.backoff.delay_with_jitter(attempt);
                    sqlx::query(
                        "UPDATE outbox SET attempts = attempts + 1,
                             next_attempt_at = now() + make_interval(secs => $2),
                             last_status = $3, last_error = $4
                         WHERE id = $1",
                    )
                    .bind(&row.id)
                    .bind(delay.as_secs_f64())
                    .bind(status.map(i32::from))
                    .bind(truncate(&error, 500))
                    .execute(&mut *db)
                    .await?;
                    warn!(id = %row.id, attempt, retry_in_ms = delay.as_millis() as u64, %error, "webhook delivery failed");
                }
            }
        }
        db.commit().await?;
        Ok(stats)
    }

    async fn deliver(&self, body: &str) -> Outcome {
        let signature = sign(self.cfg.secret.as_bytes(), body.as_bytes());
        let started = Instant::now();
        let res = self
            .http
            .post(&self.cfg.url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(SIGNATURE_HEADER, signature)
            .body(body.to_owned())
            .send()
            .await;
        self.metrics.webhook_delivery_seconds.observe(started.elapsed().as_secs_f64());
        match res {
            Ok(r) if r.status().is_success() => Outcome::Delivered { status: r.status().as_u16() },
            Ok(r) => {
                let status = r.status().as_u16();
                let text = r.text().await.unwrap_or_default();
                Outcome::Failed { status: Some(status), error: format!("HTTP {status}: {}", truncate(&text, 200)) }
            }
            Err(e) => Outcome::Failed { status: None, error: e.to_string() },
        }
    }

    async fn refresh_pending_gauge(&self) {
        match sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM outbox WHERE delivered_at IS NULL AND cancelled_at IS NULL",
        )
        .fetch_one(&self.pool)
        .await
        {
            Ok(n) => self.metrics.outbox_pending.set(n),
            Err(e) => warn!(error = %e, "outbox gauge refresh failed"),
        }
    }

    /// Runs until cancelled. A round in progress always completes (its HTTP
    /// calls are bounded by `request_timeout`).
    pub async fn run(self, cancel: CancellationToken) {
        let mut last_gauge = Instant::now() - Duration::from_secs(60);
        loop {
            if cancel.is_cancelled() {
                break;
            }
            let stats = match self.run_once().await {
                Ok(s) => s,
                Err(e) => {
                    warn!(error = %format!("{e:#}"), "dispatcher round failed");
                    DispatchStats::default()
                }
            };
            if last_gauge.elapsed() >= Duration::from_secs(5) || stats.claimed > 0 {
                self.refresh_pending_gauge().await;
                last_gauge = Instant::now();
            }
            if stats.claimed as i64 >= self.cfg.batch_size && stats.failed == 0 {
                continue; // more may be due right now
            }
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = self.notify.notified() => {}
                _ = tokio::time::sleep(self.cfg.idle_interval) => {}
            }
        }
        info!("dispatcher stopped");
    }
}

fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc4231_case_2() {
        // RFC 4231 test case 2: key "Jefe", data "what do ya want for nothing?"
        assert_eq!(
            sign(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn verify_accepts_only_exact_body() {
        let body = br#"{"id":"s:0","kind":"deposit"}"#;
        let sig = sign(b"secret-secret-secret", body);
        assert!(verify(b"secret-secret-secret", body, &sig));
        assert!(!verify(b"secret-secret-secret", br#"{"id":"s:0","kind":"deposit" }"#, &sig));
        assert!(!verify(b"other-secret", body, &sig));
        assert!(!verify(b"secret-secret-secret", body, "zz"));
    }

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("héllo", 2), "h");
        assert_eq!(truncate("abc", 10), "abc");
    }
}
