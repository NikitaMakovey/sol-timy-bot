//! WebSocket hints: `logsSubscribe { mentions: [addr] }` per watched address.
//! A notification only triggers an immediate poll of that address — the poll
//! (getSignaturesForAddress) stays the source of truth, so missed or duplicate
//! notifications are harmless. Disconnects reconnect with jittered
//! exponential backoff; on every (re)subscribe a full poll covers the gap.

use std::{sync::Arc, time::Duration};

use anyhow::Result;
use futures::{StreamExt, stream::select_all};
use solana_client::{
    nonblocking::pubsub_client::PubsubClient,
    rpc_config::{RpcTransactionLogsConfig, RpcTransactionLogsFilter},
};
use solana_commitment_config::CommitmentConfig;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::{backoff::Backoff, config::Commitment, ingest::IngestCommand, store::Store};

enum SessionEnd {
    Cancelled,
    /// Watch list changed: resubscribe right away.
    Resubscribe,
    /// Server closed the stream(s) / connection dropped.
    Disconnected,
}

pub struct HintSource {
    pub ws_url: String,
    pub commitment: Commitment,
    pub store: Store,
    pub commands: mpsc::Sender<IngestCommand>,
    /// Notified when the watch list changes.
    pub watch_changed: Arc<Notify>,
}

impl HintSource {
    pub async fn run(self, cancel: CancellationToken) {
        let mut failures: u32 = 0;
        loop {
            if cancel.is_cancelled() {
                break;
            }
            let end = self.session(&cancel, &mut failures).await;
            let delay = match end {
                Ok(SessionEnd::Cancelled) => break,
                Ok(SessionEnd::Resubscribe) => continue,
                Ok(SessionEnd::Disconnected) => {
                    failures += 1;
                    let d = Backoff::RECONNECT.delay_with_jitter(failures);
                    warn!(retry_in_ms = d.as_millis() as u64, "websocket disconnected");
                    d
                }
                Err(e) => {
                    failures += 1;
                    let d = Backoff::RECONNECT.delay_with_jitter(failures);
                    warn!(error = %format!("{e:#}"), retry_in_ms = d.as_millis() as u64, "websocket session failed");
                    d
                }
            };
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(delay) => {}
            }
        }
        info!("hint source stopped");
    }

    async fn session(&self, cancel: &CancellationToken, failures: &mut u32) -> Result<SessionEnd> {
        let addresses: Vec<String> = self.store.watched().await?.into_iter().map(|w| w.address).collect();
        if addresses.is_empty() {
            return Ok(tokio::select! {
                _ = cancel.cancelled() => SessionEnd::Cancelled,
                _ = self.watch_changed.notified() => SessionEnd::Resubscribe,
            });
        }
        let client = PubsubClient::new(self.ws_url.as_str()).await?;
        let commitment = match self.commitment {
            Commitment::Confirmed => CommitmentConfig::confirmed(),
            Commitment::Finalized => CommitmentConfig::finalized(),
        };
        let mut streams = Vec::with_capacity(addresses.len());
        let mut unsubscribers = Vec::with_capacity(addresses.len());
        for address in &addresses {
            let (stream, unsubscribe) = client
                .logs_subscribe(
                    RpcTransactionLogsFilter::Mentions(vec![address.clone()]),
                    RpcTransactionLogsConfig { commitment: Some(commitment) },
                )
                .await?;
            let address = address.clone();
            streams.push(stream.map(move |resp| (address.clone(), resp.value.signature)).boxed());
            unsubscribers.push(unsubscribe);
        }
        *failures = 0;
        info!(subscriptions = addresses.len(), "websocket hints subscribed");
        // Anything that happened while we were not subscribed is picked up now.
        let _ = self.commands.try_send(IngestCommand::PollAll);

        let mut merged = select_all(streams);
        let end = loop {
            tokio::select! {
                _ = cancel.cancelled() => break SessionEnd::Cancelled,
                _ = self.watch_changed.notified() => break SessionEnd::Resubscribe,
                item = merged.next() => match item {
                    Some((address, signature)) => {
                        debug!(%address, %signature, "log hint");
                        // Full queue = a poll is already pending; dropping is fine.
                        let _ = self.commands.try_send(IngestCommand::Poll(address));
                    }
                    None => break SessionEnd::Disconnected,
                },
            }
        };
        drop(merged);
        for unsubscribe in unsubscribers {
            let _ = tokio::time::timeout(Duration::from_secs(2), unsubscribe()).await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), client.shutdown()).await;
        Ok(end)
    }
}
