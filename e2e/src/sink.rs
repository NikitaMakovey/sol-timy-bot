//! In-process webhook receiver standing in for the server's
//! `POST /internal/chain-events`. Verifies `x-timy-signature` against the raw
//! body and records every delivery with its arrival [`Instant`].

use std::{
    collections::{BTreeMap, HashMap},
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Result, bail};
use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;
use tokio::task::JoinHandle;

pub const PATH: &str = "/internal/chain-events";
pub const SIGNATURE_HEADER: &str = "x-timy-signature";

#[derive(Debug, Clone)]
pub struct Delivery {
    pub at: Instant,
    pub wall: SystemTime,
    pub body: String,
    /// `None` when the body is not JSON.
    pub json: Option<Value>,
    pub signature_ok: bool,
    /// Status the sink answered with.
    pub status: u16,
}

impl Delivery {
    pub fn id(&self) -> &str {
        self.json.as_ref().and_then(|j| j["id"].as_str()).unwrap_or("")
    }
    pub fn kind(&self) -> &str {
        self.json.as_ref().and_then(|j| j["kind"].as_str()).unwrap_or("")
    }
    pub fn signature(&self) -> &str {
        self.json.as_ref().and_then(|j| j["signature"].as_str()).unwrap_or("")
    }
    pub fn data(&self) -> &Value {
        static NULL: Value = Value::Null;
        self.json.as_ref().map_or(&NULL, |j| &j["data"])
    }
    /// Accepted by the sink (2xx) — i.e. counts as delivered from the indexer's view.
    pub fn accepted(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

struct SinkState {
    secret: Vec<u8>,
    deliveries: Mutex<Vec<Delivery>>,
    /// Answer the next N valid deliveries with 503 (exercise indexer retry).
    fail_next: AtomicU32,
    /// Requests to accept but never answer (simulates a POST in flight).
    hold_next: AtomicU32,
}

/// `Delivery::status` of a request the sink is holding open (never answered).
pub const HELD: u16 = 0;

pub struct Sink {
    pub url: String,
    pub addr: SocketAddr,
    state: Arc<SinkState>,
    task: JoinHandle<()>,
}

pub fn sign(secret: &[u8], body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("hmac accepts any key length");
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

fn verify(secret: &[u8], body: &[u8], header: Option<&str>) -> bool {
    let Some(sig) = header.and_then(|h| hex::decode(h.trim()).ok()) else {
        return false;
    };
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("hmac accepts any key length");
    mac.update(body);
    mac.verify_slice(&sig).is_ok() // constant time
}

async fn receive(State(s): State<Arc<SinkState>>, headers: HeaderMap, body: Bytes) -> StatusCode {
    let at = Instant::now();
    let sig = headers.get(SIGNATURE_HEADER).and_then(|v| v.to_str().ok());
    let signature_ok = verify(&s.secret, &body, sig);
    if signature_ok && s.hold_next.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
        let body_str = String::from_utf8_lossy(&body).into_owned();
        s.deliveries.lock().unwrap_or_else(|e| e.into_inner()).push(Delivery {
            at,
            wall: SystemTime::now(),
            json: serde_json::from_str(&body_str).ok(),
            body: body_str,
            signature_ok,
            status: HELD,
        });
        // Never answer: the sender sees a POST that is still in flight.
        std::future::pending::<()>().await;
    }
    let status = if !signature_ok {
        StatusCode::UNAUTHORIZED
    } else if s.fail_next.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    let body_str = String::from_utf8_lossy(&body).into_owned();
    s.deliveries.lock().unwrap_or_else(|e| e.into_inner()).push(Delivery {
        at,
        wall: SystemTime::now(),
        json: serde_json::from_str(&body_str).ok(),
        body: body_str,
        signature_ok,
        status: status.as_u16(),
    });
    status
}

impl Sink {
    pub async fn start(secret: &str) -> Result<Self> {
        let state = Arc::new(SinkState {
            secret: secret.as_bytes().to_vec(),
            deliveries: Mutex::new(Vec::new()),
            fail_next: AtomicU32::new(0),
            hold_next: AtomicU32::new(0),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let app = Router::new().route(PATH, post(receive)).with_state(state.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { url: format!("http://{addr}{PATH}"), addr, state, task })
    }

    pub fn fail_next(&self, n: u32) {
        self.state.fail_next.store(n, Ordering::SeqCst);
    }

    /// The next `n` validly signed requests are recorded with status [`HELD`]
    /// and never answered.
    pub fn hold_next(&self, n: u32) {
        self.state.hold_next.store(n, Ordering::SeqCst);
    }

    /// Snapshot of every request received so far (including rejected ones).
    pub fn deliveries(&self) -> Vec<Delivery> {
        self.state.deliveries.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Accepted deliveries grouped by webhook `id` (in arrival order).
    pub fn accepted_by_id(&self) -> BTreeMap<String, Vec<Delivery>> {
        let mut m: BTreeMap<String, Vec<Delivery>> = BTreeMap::new();
        for d in self.deliveries().into_iter().filter(Delivery::accepted) {
            m.entry(d.id().to_owned()).or_default().push(d);
        }
        m
    }

    /// First accepted delivery per id, filtered by kind.
    pub fn first_of_kind(&self, kind: &str) -> HashMap<String, Delivery> {
        self.accepted_by_id()
            .into_iter()
            .filter_map(|(id, mut v)| (v[0].kind() == kind).then(|| (id, v.swap_remove(0))))
            .collect()
    }

    /// Polls until `pred(deliveries)` holds; returns the snapshot that satisfied it.
    pub async fn wait_until(
        &self,
        what: &str,
        timeout: Duration,
        pred: impl Fn(&[Delivery]) -> bool,
    ) -> Result<Vec<Delivery>> {
        let deadline = Instant::now() + timeout;
        loop {
            let ds = self.deliveries();
            if pred(&ds) {
                return Ok(ds);
            }
            if Instant::now() > deadline {
                let summary: Vec<String> = ds.iter().map(|d| format!("{} {} {}", d.status, d.kind(), d.id())).collect();
                bail!("timed out after {timeout:?} waiting for {what}; deliveries so far: {summary:#?}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_rfc4231_case_2() {
        assert_eq!(
            sign(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert!(verify(
            b"Jefe",
            b"what do ya want for nothing?",
            Some(&sign(b"Jefe", b"what do ya want for nothing?"))
        ));
        assert!(!verify(
            b"Jefe",
            b"what do ya want for nothing!",
            Some(&sign(b"Jefe", b"what do ya want for nothing?"))
        ));
        assert!(!verify(b"Jefe", b"x", Some("zz")));
        assert!(!verify(b"Jefe", b"x", None));
    }

    #[tokio::test]
    async fn records_and_rejects_bad_signatures() {
        let sink = Sink::start("0123456789abcdef").await.unwrap();
        let http = reqwest::Client::new();
        let body = r#"{"id":"s:0","kind":"deposit","data":{}}"#;
        let ok = http
            .post(&sink.url)
            .header(SIGNATURE_HEADER, sign(b"0123456789abcdef", body.as_bytes()))
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), 200);
        let bad = http.post(&sink.url).header(SIGNATURE_HEADER, "00").body(body).send().await.unwrap();
        assert_eq!(bad.status(), 401);
        sink.fail_next(1);
        let unavailable = http
            .post(&sink.url)
            .header(SIGNATURE_HEADER, sign(b"0123456789abcdef", body.as_bytes()))
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(unavailable.status(), 503);
        let ds = sink.deliveries();
        assert_eq!(ds.len(), 3);
        assert!(ds[0].signature_ok && ds[0].accepted() && ds[0].kind() == "deposit");
        assert!(!ds[1].signature_ok && !ds[1].accepted());
        assert!(ds[2].signature_ok && !ds[2].accepted());
        assert_eq!(sink.accepted_by_id()["s:0"].len(), 1);

        sink.hold_next(1);
        let held = http
            .post(&sink.url)
            .header(SIGNATURE_HEADER, sign(b"0123456789abcdef", body.as_bytes()))
            .body(body)
            .timeout(std::time::Duration::from_millis(300))
            .send()
            .await;
        assert!(held.is_err_and(|e| e.is_timeout()), "held request is never answered");
        let ds = sink.deliveries();
        assert_eq!(ds.last().unwrap().status, HELD);
        assert!(!ds.last().unwrap().accepted());
    }
}
