//! End-to-end + load test harness for SolTimy (contract: `docs/ARCHITECTURE-rust.md` §4).
//!
//! Everything runs for real, nothing is mocked:
//!
//! ```text
//! solana-test-validator (timy_escrow.so + mpl_core.so)  ◀── chain:: (tx builders, mpl-core encoders)
//!          │ RPC + WS
//!          ▼
//! timy-indexer binary (subprocess) ── Postgres (fresh DB per run, docker `timy-pg-test`)
//!          │ POST webhook (HMAC)
//!          ▼
//! sink:: in-process axum server recording every delivery with its arrival `Instant`
//! ```
//!
//! The indexer runs as a *subprocess* (not linked as a library) on purpose:
//! crash recovery has to be tested with a real `SIGKILL`.

pub mod chain;
pub mod crosscheck;
pub mod harness;
pub mod indexer;
pub mod postgres;
pub mod sink;
pub mod stats;
pub mod validator;

use std::path::PathBuf;

/// Repository root (`e2e/..`).
pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().expect("e2e has a parent dir").to_path_buf()
}

/// Scratch directory for ledgers and logs: `$E2E_WORK_DIR`, else `e2e/target/e2e-work`.
pub fn work_dir() -> PathBuf {
    std::env::var_os("E2E_WORK_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("e2e-work"))
}

/// Read an env var or fall back to a default.
pub fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| default.to_owned())
}
