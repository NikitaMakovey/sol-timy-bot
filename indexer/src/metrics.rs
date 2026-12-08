//! Prometheus metrics (contract §2 "HTTP API").

use prometheus::{Encoder, Histogram, HistogramOpts, IntCounter, IntCounterVec, IntGauge, Opts, Registry, TextEncoder};

use crate::events::EventKind;

#[derive(Clone)]
pub struct Metrics {
    registry: Registry,
    pub tx_processed: IntCounter,
    pub events_emitted: IntCounterVec,
    pub webhook_delivery_seconds: Histogram,
    pub detect_latency_seconds: Histogram,
    pub outbox_pending: IntGauge,
    pub webhook_attempts: IntCounterVec,
    pub rpc_errors: IntCounterVec,
    /// Signatures committed with `tx_seen.review` set, by reason
    /// (`log_truncated`, `dead_letter`, `relanded_after_revert`). Alert on > 0.
    pub tx_review: IntCounterVec,
}

impl Metrics {
    pub fn new() -> Self {
        let registry = Registry::new();
        let tx_processed =
            IntCounter::new("indexer_tx_processed_total", "Signatures committed to the database (incl. failed txs)")
                .expect("metric");
        let events_emitted = IntCounterVec::new(
            Opts::new("indexer_events_emitted_total", "Chain events written to the outbox"),
            &["kind"],
        )
        .expect("metric");
        let webhook_delivery_seconds = Histogram::with_opts(
            HistogramOpts::new("indexer_webhook_delivery_seconds", "Webhook POST round-trip time")
                .buckets(vec![0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0]),
        )
        .expect("metric");
        let detect_latency_seconds = Histogram::with_opts(
            HistogramOpts::new("indexer_detect_latency_seconds", "block_time -> committed to DB")
                .buckets(vec![0.25, 0.5, 1.0, 2.0, 3.0, 5.0, 8.0, 13.0, 21.0, 34.0, 60.0, 120.0, 300.0]),
        )
        .expect("metric");
        let outbox_pending = IntGauge::new("indexer_outbox_pending", "Undelivered webhook rows").expect("metric");
        let webhook_attempts = IntCounterVec::new(
            Opts::new("indexer_webhook_attempts_total", "Webhook delivery attempts by result"),
            &["result"],
        )
        .expect("metric");
        let rpc_errors =
            IntCounterVec::new(Opts::new("indexer_rpc_errors_total", "Failed chain reads by operation"), &["op"])
                .expect("metric");

        let tx_review = IntCounterVec::new(
            Opts::new("indexer_tx_review_total", "Signatures flagged for manual review, by reason"),
            &["reason"],
        )
        .expect("metric");
        for reason in ["log_truncated", "dead_letter", "relanded_after_revert"] {
            tx_review.with_label_values(&[reason]);
        }

        for c in [
            Box::new(tx_processed.clone()) as Box<dyn prometheus::core::Collector>,
            Box::new(events_emitted.clone()),
            Box::new(webhook_delivery_seconds.clone()),
            Box::new(detect_latency_seconds.clone()),
            Box::new(outbox_pending.clone()),
            Box::new(webhook_attempts.clone()),
            Box::new(rpc_errors.clone()),
            Box::new(tx_review.clone()),
        ] {
            registry.register(c).expect("unique metric");
        }
        // Make every kind visible at 0 from the start.
        for k in EventKind::ALL {
            events_emitted.with_label_values(&[k.as_str()]);
        }
        Self {
            registry,
            tx_processed,
            events_emitted,
            webhook_delivery_seconds,
            detect_latency_seconds,
            outbox_pending,
            webhook_attempts,
            rpc_errors,
            tx_review,
        }
    }

    pub fn render(&self) -> String {
        let mut buf = Vec::new();
        TextEncoder::new().encode(&self.registry.gather(), &mut buf).expect("encode metrics");
        String::from_utf8(buf).expect("utf-8 metrics")
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_contract_metric_names() {
        let m = Metrics::new();
        m.tx_processed.inc();
        m.webhook_delivery_seconds.observe(0.02);
        let text = m.render();
        for name in [
            "indexer_tx_processed_total 1",
            "indexer_events_emitted_total{kind=\"escrow_purchase\"} 0",
            "indexer_webhook_delivery_seconds_bucket",
            "indexer_detect_latency_seconds_count 0",
            "indexer_outbox_pending 0",
        ] {
            assert!(text.contains(name), "missing {name} in\n{text}");
        }
    }
}
