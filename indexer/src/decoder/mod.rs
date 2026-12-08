//! Transaction decoder: turns one `getTransaction` result into chain events.
//!
//! * `payment` — top-level SPL Memo carrying an order id + top-level System
//!   transfers to a watched payout wallet ([`payment`]).
//! * `escrow_purchase` / `deposit` / `withdraw` — Anchor `Program data:` log
//!   lines emitted while the escrow program is the executing program
//!   ([`logs`], [`escrow`]).
//! * Failed transactions (`meta.err != null`) decode to no events.

pub mod escrow;
pub mod logs;
pub mod payment;

use std::collections::{HashMap, HashSet};

use crate::{events::DecodedEvent, tx::RpcTransaction};

/// Inputs the decoder needs besides the transaction itself.
#[derive(Debug, Clone, Copy)]
pub struct DecodeContext<'a> {
    pub escrow_program_id: &'a str,
    pub payout_wallets: &'a HashSet<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DecodedTx {
    pub failed: bool,
    pub events: Vec<DecodedEvent>,
    /// Non-fatal anomalies worth logging (ambiguous memos, truncated logs, …).
    pub warnings: Vec<String>,
    /// Set when the decoded events may be incomplete in a way that matters
    /// (e.g. escrow logs cut off by the runtime's log limit): the tx is
    /// committed with this reason in `tx_seen.review` and alerted on, instead
    /// of being silently treated as "no escrow events".
    pub review: Option<String>,
}

/// `tx_seen.review` reason for escrow transactions whose logs were truncated.
pub const REVIEW_LOG_TRUNCATED: &str = "log_truncated";

/// `ix_index` of the k-th (k ≥ 1) extra event emitted inside the same
/// top-level instruction: `top_index + k * EXTRA_EVENT_STRIDE`. Keeps
/// `(signature, ix_index)` unique even if one instruction emits several events
/// (e.g. a wrapper program CPI-ing into the escrow twice).
pub const EXTRA_EVENT_STRIDE: u32 = 1024;

pub fn decode_transaction(tx: &RpcTransaction, ctx: DecodeContext<'_>) -> DecodedTx {
    if tx.is_failed() {
        return DecodedTx { failed: true, ..Default::default() };
    }
    let mut out = DecodedTx::default();
    let keys = tx.account_keys();

    match payment::decode_payments(tx, &keys, ctx.payout_wallets) {
        Ok(events) => out.events.extend(events),
        Err(w) => out.warnings.push(w),
    }

    let top_level_programs: Vec<&str> = tx
        .transaction
        .message
        .instructions
        .iter()
        .map(|ix| keys.get(ix.program_id_index as usize).unwrap_or_default())
        .collect();
    let program_data = logs::program_data(tx.logs(), ctx.escrow_program_id, &top_level_programs);
    if program_data.truncated {
        out.warnings.push("log messages truncated; escrow events may be incomplete".into());
        // Payments are decoded from instructions and are unaffected; escrow
        // events only exist in logs, so a truncated escrow tx needs a human.
        if keys.contains(ctx.escrow_program_id) {
            out.review = Some(REVIEW_LOG_TRUNCATED.into());
        }
    }
    if program_data.frame_mismatch {
        out.warnings.push("log invoke frames do not match the message's instructions".into());
    }
    let mut per_ix: HashMap<u32, u32> = HashMap::new();
    for entry in program_data.entries {
        match escrow::decode_event(&entry.data) {
            Ok(Some(data)) => {
                let k = per_ix.entry(entry.top_level_index).or_insert(0);
                let ix_index = entry.top_level_index + *k * EXTRA_EVENT_STRIDE;
                *k += 1;
                out.events.push(DecodedEvent { ix_index, data });
            }
            Ok(None) => {} // some other Anchor event / foreign data: ignore
            Err(e) => out.warnings.push(format!("escrow event in ix {}: {e}", entry.top_level_index)),
        }
    }
    make_ix_indexes_unique(&mut out.events);
    out
}

/// `(signature, ix_index)` is the event's primary key downstream, so it must
/// be unique across *all* event kinds of a tx, whatever the decoders produced:
/// a collision is moved up by [`EXTRA_EVENT_STRIDE`] until free (first
/// occurrence in decode order keeps its index). Sorts by `ix_index`.
fn make_ix_indexes_unique(events: &mut [DecodedEvent]) {
    let mut used: HashSet<u32> = HashSet::with_capacity(events.len());
    for ev in events.iter_mut() {
        while !used.insert(ev.ix_index) {
            ev.ix_index = ev.ix_index.saturating_add(EXTRA_EVENT_STRIDE);
        }
    }
    events.sort_by_key(|e| e.ix_index);
}
