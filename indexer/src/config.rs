//! Runtime configuration, read from the environment (optionally seeded from a
//! `.env` file; see `indexer/.env.example`).

use std::{net::SocketAddr, str::FromStr, time::Duration};

use anyhow::{Context, Result, bail};

use crate::pubkey;

/// Commitment level used for ingestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Commitment {
    Confirmed,
    Finalized,
}

impl Commitment {
    pub fn as_str(self) -> &'static str {
        match self {
            Commitment::Confirmed => "confirmed",
            Commitment::Finalized => "finalized",
        }
    }

    /// Maps an RPC `confirmationStatus` (`processed|confirmed|finalized`) to the
    /// commitment an ingested event is labelled with. Anything below
    /// `finalized` is treated as `confirmed` because we only ever ask the RPC
    /// for data at `confirmed` or stronger.
    pub fn from_confirmation_status(status: Option<&str>) -> Self {
        match status {
            Some("finalized") => Commitment::Finalized,
            _ => Commitment::Confirmed,
        }
    }
}

impl FromStr for Commitment {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "confirmed" => Ok(Commitment::Confirmed),
            "finalized" => Ok(Commitment::Finalized),
            other => bail!("unsupported COMMITMENT {other:?} (expected confirmed|finalized)"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub rpc_url: String,
    /// `None` disables WS hints (periodic polling still runs).
    pub ws_url: Option<String>,
    pub database_url: String,
    pub escrow_program_id: String,
    /// Full URL of the server endpoint, e.g. `http://localhost:8787/internal/chain-events`.
    pub server_webhook_url: String,
    pub webhook_secret: String,
    pub api_token: String,
    pub listen_addr: SocketAddr,
    pub poll_interval: Duration,
    pub commitment: Commitment,
    /// `json` (default) or `pretty`.
    pub log_format: LogFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Json,
    Pretty,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Builds the config from an arbitrary key lookup (tests use a map).
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let get = |k: &str| get(k).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
        let required = |k: &str| get(k).with_context(|| format!("missing required env {k}"));

        let escrow_program_id = get("ESCROW_PROGRAM_ID").unwrap_or_else(|| crate::DEFAULT_ESCROW_PROGRAM_ID.to_owned());
        if !pubkey::is_valid(&escrow_program_id) {
            bail!("ESCROW_PROGRAM_ID is not a valid base58 public key");
        }

        let webhook_secret = required("INDEXER_WEBHOOK_SECRET")?;
        let api_token = required("INDEXER_API_TOKEN")?;
        if webhook_secret.len() < 16 || api_token.len() < 16 {
            bail!("INDEXER_WEBHOOK_SECRET and INDEXER_API_TOKEN must be at least 16 characters");
        }

        let server_webhook_url = required("SERVER_WEBHOOK_URL")?;
        reqwest::Url::parse(&server_webhook_url).context("SERVER_WEBHOOK_URL is not a valid URL")?;

        let poll_ms: u64 = match get("POLL_INTERVAL_MS") {
            Some(v) => v.parse().context("POLL_INTERVAL_MS must be an integer")?,
            None => 5_000,
        };
        if poll_ms < 100 {
            bail!("POLL_INTERVAL_MS must be >= 100");
        }

        let log_format = match get("LOG_FORMAT").as_deref() {
            None | Some("json") => LogFormat::Json,
            Some("pretty") => LogFormat::Pretty,
            Some(other) => bail!("unsupported LOG_FORMAT {other:?} (expected json|pretty)"),
        };

        Ok(Self {
            rpc_url: get("RPC_URL").unwrap_or_else(|| "http://127.0.0.1:8899".to_owned()),
            ws_url: get("WS_URL"),
            database_url: required("DATABASE_URL")?,
            escrow_program_id,
            server_webhook_url,
            webhook_secret,
            api_token,
            listen_addr: get("LISTEN_ADDR")
                .unwrap_or_else(|| "0.0.0.0:8790".to_owned())
                .parse()
                .context("LISTEN_ADDR must be host:port")?,
            poll_interval: Duration::from_millis(poll_ms),
            commitment: get("COMMITMENT").as_deref().unwrap_or("confirmed").parse()?,
            log_format,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn base() -> HashMap<&'static str, &'static str> {
        HashMap::from([
            ("DATABASE_URL", "postgres://localhost/x"),
            ("SERVER_WEBHOOK_URL", "http://localhost:8787/internal/chain-events"),
            ("INDEXER_WEBHOOK_SECRET", "0123456789abcdef0123"),
            ("INDEXER_API_TOKEN", "fedcba9876543210fedc"),
        ])
    }

    #[test]
    fn defaults_apply() {
        let env = base();
        let cfg = Config::from_lookup(|k| env.get(k).map(|v| v.to_string())).unwrap();
        assert_eq!(cfg.escrow_program_id, crate::DEFAULT_ESCROW_PROGRAM_ID);
        assert_eq!(cfg.listen_addr.port(), 8790);
        assert_eq!(cfg.commitment, Commitment::Confirmed);
        assert_eq!(cfg.poll_interval, Duration::from_secs(5));
        assert!(cfg.ws_url.is_none());
    }

    #[test]
    fn rejects_bad_values() {
        for (k, v) in [
            ("COMMITMENT", "processed"),
            ("ESCROW_PROGRAM_ID", "nope"),
            ("INDEXER_API_TOKEN", "short"),
            ("POLL_INTERVAL_MS", "10"),
            ("SERVER_WEBHOOK_URL", "not a url"),
        ] {
            let mut env = base();
            env.insert(k, v);
            assert!(Config::from_lookup(|x| env.get(x).map(|v| v.to_string())).is_err(), "{k}={v}");
        }
        let mut env = base();
        env.remove("DATABASE_URL");
        assert!(Config::from_lookup(|x| env.get(x).map(|v| v.to_string())).is_err());
    }
}
