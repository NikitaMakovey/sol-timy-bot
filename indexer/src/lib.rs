//! `timy-indexer`: chain indexer for SolTimy.
//!
//! Pipeline (see `docs/ARCHITECTURE-rust.md` §2):
//!
//! ```text
//! ChainSource (RPC / fake) ──▶ ingest::Indexer ──▶ decoder ──▶ store (one PG tx per signature)
//!        ▲                          │                                   │
//!   hints (WS logsSubscribe)        └── ownership (Core accounts)       ├──▶ outbox ──▶ webhook dispatcher
//!                                                                      └──▶ axum API / metrics
//! ```

pub mod api;
pub mod app;
pub mod backoff;
pub mod chain;
pub mod config;
pub mod core_asset;
pub mod decoder;
pub mod events;
pub mod fake;
pub mod finalizer;
pub mod hints;
pub mod ingest;
pub mod metrics;
pub mod outbox;
pub mod pubkey;
pub mod rpc;
pub mod store;
pub mod sync_state;
pub mod tx;

/// SPL Memo v3 (current) program id.
pub const MEMO_PROGRAM_ID: &str = "MemoSq4gqABAXKb96qnH8TysNcWxMyWCqXgDLGmfcHr";
/// SPL Memo v1 (legacy) program id.
pub const MEMO_V1_PROGRAM_ID: &str = "Memo1UhkJRfHyvLMcVucJwxXeuD728EqVDDwQDxFMNo";
/// System program id.
pub const SYSTEM_PROGRAM_ID: &str = "11111111111111111111111111111111";
/// Metaplex Core program id.
pub const MPL_CORE_PROGRAM_ID: &str = "CoREENxT6tW1HoK8ypY1SxRMZTcVPm7R94rH4PZNhX7d";
/// Native precompiles. The runtime executes them without logging
/// `Program <id> invoke [1]`, so they must be skipped when mapping log frames
/// to top-level instruction indexes.
pub const PRECOMPILE_PROGRAM_IDS: [&str; 3] = [
    "Ed25519SigVerify111111111111111111111111111",
    "KeccakSecp256k11111111111111111111111111111",
    "Secp256r1SigVerify1111111111111111111111111",
];
/// Default `timy_escrow` program id.
pub const DEFAULT_ESCROW_PROGRAM_ID: &str = "8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV";
