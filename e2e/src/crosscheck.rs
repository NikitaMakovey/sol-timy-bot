//! Reconciliation of the TypeScript escrow helpers (server + web) against the
//! Rust client — which mirrors the program's `#[derive(Accounts)]` structs and
//! is itself cross-checked against Anchor in escrow/tests/tests/layout.rs.
//!
//! Drives `e2e/ts/cross-check.ts` through the repo's `tsx` and compares
//! PDAs, order_ref, instruction account metas + data byte-for-byte, and (when
//! given real chain data) Sale account / TicketPurchased log decoding.

use std::{path::PathBuf, process::Stdio};

use anyhow::{Context, Result, bail, ensure};
use base64::Engine as _;
use serde_json::{Value, json};
use timy_escrow_client::{self as client, Instruction, Pubkey};
use tokio::io::AsyncWriteExt;

pub fn tsx_bin() -> PathBuf {
    crate::repo_root().join("node_modules/.bin/tsx")
}

/// Same JSON shape the TS side prints for a `TransactionInstruction`.
pub fn ix_json(ix: &Instruction) -> Value {
    json!({
        "programId": ix.program_id.to_string(),
        "keys": ix.accounts.iter().map(|m| json!({
            "pubkey": m.pubkey.to_string(), "isSigner": m.is_signer, "isWritable": m.is_writable,
        })).collect::<Vec<_>>(),
        "data": base64::engine::general_purpose::STANDARD.encode(&ix.data),
    })
}

#[derive(Debug, Clone)]
pub struct CrossInput {
    pub host: Pubkey,
    pub payout: Pubkey,
    pub collection: Pubkey,
    pub asset: Pubkey,
    pub buyer: Pubkey,
    pub server_event_id: String,
    pub order_id: String,
    pub price_lamports: u64,
    pub max_per_wallet: u16,
    pub sale_account: Option<Vec<u8>>,
    pub logs: Option<Vec<String>>,
}

impl CrossInput {
    pub fn random(server_event_id: &str, order_id: &str) -> Self {
        let k = || Pubkey::new_unique();
        Self {
            host: k(),
            payout: k(),
            collection: k(),
            asset: k(),
            buyer: k(),
            server_event_id: server_event_id.to_owned(),
            order_id: order_id.to_owned(),
            price_lamports: 123_456_789,
            max_per_wallet: 3,
            sale_account: None,
            logs: None,
        }
    }
}

/// Runs the TS oracle.
pub async fn run_ts(input: &CrossInput) -> Result<Value> {
    let tsx = tsx_bin();
    ensure!(tsx.is_file(), "{} missing — run `npm install` in the repo root", tsx.display());
    let req = json!({
        "host": input.host.to_string(),
        "payout": input.payout.to_string(),
        "collection": input.collection.to_string(),
        "asset": input.asset.to_string(),
        "buyer": input.buyer.to_string(),
        "serverEventId": input.server_event_id,
        "orderId": input.order_id,
        "priceLamports": input.price_lamports.to_string(),
        "maxPerWallet": input.max_per_wallet,
        "saleAccount": input.sale_account.as_ref().map(|b| base64::engine::general_purpose::STANDARD.encode(b)),
        "logs": input.logs,
    });
    let mut child = tokio::process::Command::new(&tsx)
        .arg("e2e/ts/cross-check.ts")
        .current_dir(crate::repo_root())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("spawn tsx")?;
    child.stdin.take().context("stdin")?.write_all(req.to_string().as_bytes()).await?;
    let out = child.wait_with_output().await?;
    if !out.status.success() {
        bail!("cross-check.ts failed ({}): {}", out.status, String::from_utf8_lossy(&out.stderr));
    }
    serde_json::from_slice(&out.stdout).context("cross-check.ts printed invalid JSON")
}

/// Asserts that server + web agree with the Rust client on everything derivable
/// from `input`. Returns the TS output for further (chain-data) checks.
pub async fn assert_ts_matches_client(input: &CrossInput) -> Result<Value> {
    let ts = run_ts(input).await?;
    let event_id = client::event_id_from_server_id(&input.server_event_id);
    let (sale, _) = client::find_sale_pda(&input.host, &event_id);
    let (receipt, _) = client::find_receipt_pda(&sale, &input.buyer);
    let order_ref = client::order_ref_from_order_id(&input.order_id)?;

    let both = |field: &str, want: Value| -> Result<()> {
        for side in ["server", "web"] {
            ensure!(ts[field][side] == want, "{field}.{side}: TS {} != Rust {want}", ts[field][side]);
        }
        Ok(())
    };
    both("eventIdHex", json!(hex::encode(event_id)))?;
    both("sale", json!(sale.to_string()))?;
    both("receipt", json!(receipt.to_string()))?;
    both("orderRefHex", json!(hex::encode(order_ref)))?;

    let rust = [
        (
            "server_buy",
            client::ix::buy(
                &input.buyer,
                &sale,
                &input.payout,
                &input.collection,
                &input.asset,
                order_ref,
                input.price_lamports,
            ),
        ),
        (
            "web_buy",
            client::ix::buy(
                &input.buyer,
                &sale,
                &input.payout,
                &input.collection,
                &input.asset,
                order_ref,
                input.price_lamports,
            ),
        ),
        (
            "web_create_sale",
            client::ix::create_sale(
                &input.host,
                &input.payout,
                &input.collection,
                event_id,
                input.price_lamports,
                input.max_per_wallet,
            ),
        ),
        ("web_update_sale", client::ix::update_sale(&input.host, &sale, Some(input.price_lamports), None, Some(true))),
        ("web_deposit", client::ix::deposit(&input.host, &sale, &input.collection, &input.asset)),
        ("web_withdraw", client::ix::withdraw(&input.host, &sale, &input.collection, &input.asset)),
    ];
    for (name, ix) in rust {
        let want = ix_json(&ix);
        ensure!(ts["ix"][name] == want, "instruction {name} differs:\n  TS:   {}\n  Rust: {want}", ts["ix"][name]);
    }
    Ok(ts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ix_json_shape() {
        let ix = client::ix::deposit(
            &Pubkey::new_unique(),
            &Pubkey::new_unique(),
            &Pubkey::new_unique(),
            &Pubkey::new_unique(),
        );
        let j = ix_json(&ix);
        assert_eq!(j["keys"].as_array().unwrap().len(), 6);
        assert_eq!(j["keys"][0]["isSigner"], true);
        assert_eq!(j["programId"], client::PROGRAM_ID.to_string());
    }
}
