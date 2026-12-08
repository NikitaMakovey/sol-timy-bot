//! Offline reconciliation (no validator): the TypeScript escrow helpers in
//! server/ and web/ must produce byte-identical PDAs, order refs and
//! instructions (account order, signer/writable flags, data) to the Rust
//! client. Needs the repo's node_modules (`npm install` in the repo root);
//! fails (never silently passes) when `node_modules/.bin/tsx` is absent.

use anyhow::Result;
use timy_e2e::crosscheck::{CrossInput, assert_ts_matches_client, tsx_bin};

#[tokio::test]
async fn ts_builders_match_rust_client() -> Result<()> {
    anyhow::ensure!(
        tsx_bin().is_file(),
        "{} not installed: run `npm install` in the repo root (this test must not pass without it)",
        tsx_bin().display()
    );
    // cuid-like ids, a max-length (32 byte) order id, and non-ASCII utf-8.
    for (event, order) in [
        ("cm4timyknownvector0000001", "cm4x9q2ab0000xyzorder0001"),
        ("evt_e2e_crosscheck", "abcdefghijklmnopqrstuvwxyz012345"),
        ("событие-1", "ord_ünïcode"),
    ] {
        assert_ts_matches_client(&CrossInput::random(event, order)).await?;
    }
    Ok(())
}
