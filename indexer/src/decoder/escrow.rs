//! `timy_escrow` Anchor events (contract §1 "Events"): 8-byte discriminator
//! `sha256("event:<Name>")[..8]` followed by the borsh-encoded fields.

use std::sync::LazyLock;

use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{events::EventData, pubkey};

pub fn anchor_discriminator(namespace: &str, name: &str) -> [u8; 8] {
    let hash = Sha256::digest(format!("{namespace}:{name}").as_bytes());
    hash[..8].try_into().expect("8 bytes")
}

pub static TICKET_PURCHASED: LazyLock<[u8; 8]> = LazyLock::new(|| anchor_discriminator("event", "TicketPurchased"));
pub static TICKET_DEPOSITED: LazyLock<[u8; 8]> = LazyLock::new(|| anchor_discriminator("event", "TicketDeposited"));
pub static TICKET_WITHDRAWN: LazyLock<[u8; 8]> = LazyLock::new(|| anchor_discriminator("event", "TicketWithdrawn"));

/// Body sizes after the discriminator.
pub const TICKET_PURCHASED_LEN: usize = 32 * 5 + 8 + 32 + 4; // 204
pub const TICKET_MOVED_LEN: usize = 32 + 32 + 4; // 68

#[derive(Debug, Error, PartialEq, Eq)]
pub enum EscrowDecodeError {
    #[error("{event} body is {got} bytes, expected at least {want}")]
    TooShort { event: &'static str, got: usize, want: usize },
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take<const N: usize>(&mut self) -> [u8; N] {
        let (head, tail) = self.0.split_at(N);
        self.0 = tail;
        head.try_into().expect("length checked by caller")
    }
    fn pubkey(&mut self) -> String {
        pubkey::encode(&self.take::<32>())
    }
    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.take())
    }
    fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.take())
    }
}

/// Order ids are server cuids: 1–64 chars of `[A-Za-z0-9_-]`. Used to validate
/// `order_ref` and the `GET /v1/orders/{id}/events` path parameter.
pub fn is_order_id(text: &str) -> bool {
    (1..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `order_ref` is the utf-8 order id zero-padded to 32 bytes. `order_ref` is a
/// raw, buyer-chosen instruction argument, so it is only accepted when it is a
/// well-formed order id ([`is_order_id`]) — anything else
/// (NUL bytes, control characters, …) yields `None` rather than reaching
/// Postgres `TEXT`/`JSONB`, which reject e.g. `\0`.
pub fn order_ref_to_id(order_ref: &[u8; 32]) -> Option<String> {
    let end = order_ref.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    let s = std::str::from_utf8(&order_ref[..end]).ok()?;
    is_order_id(s).then(|| s.to_owned())
}

/// Decodes one `Program data:` payload. `Ok(None)` when the discriminator is
/// not one of ours.
pub fn decode_event(data: &[u8]) -> Result<Option<EventData>, EscrowDecodeError> {
    if data.len() < 8 {
        return Ok(None);
    }
    let (disc, body) = data.split_at(8);
    let need = |event: &'static str, want: usize| {
        if body.len() < want { Err(EscrowDecodeError::TooShort { event, got: body.len(), want }) } else { Ok(()) }
    };
    let mut c = Cursor(body);
    if disc == TICKET_PURCHASED.as_slice() {
        need("TicketPurchased", TICKET_PURCHASED_LEN)?;
        let sale = c.pubkey();
        let event_id = c.take::<32>();
        let asset = c.pubkey();
        let buyer = c.pubkey();
        let payout = c.pubkey();
        let price_lamports = c.u64();
        let order_ref = c.take::<32>();
        let sold = c.u32();
        Ok(Some(EventData::EscrowPurchase {
            order_id: order_ref_to_id(&order_ref),
            sale,
            event_id,
            asset,
            buyer,
            payout,
            price_lamports,
            sold,
        }))
    } else if disc == TICKET_DEPOSITED.as_slice() {
        need("TicketDeposited", TICKET_MOVED_LEN)?;
        Ok(Some(EventData::Deposit { sale: c.pubkey(), asset: c.pubkey(), listed: c.u32() }))
    } else if disc == TICKET_WITHDRAWN.as_slice() {
        need("TicketWithdrawn", TICKET_MOVED_LEN)?;
        Ok(Some(EventData::Withdraw { sale: c.pubkey(), asset: c.pubkey(), withdrawn: c.u32() }))
    } else {
        Ok(None)
    }
}

/// Encoders mirroring the on-chain layout (used by the fake chain and tests).
pub mod encode {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    pub fn ticket_purchased(
        sale: &str,
        event_id: &[u8; 32],
        asset: &str,
        buyer: &str,
        payout: &str,
        price_lamports: u64,
        order_id: &str,
        sold: u32,
    ) -> Vec<u8> {
        let mut v = TICKET_PURCHASED.to_vec();
        v.extend(pubkey::decode(sale).expect("sale"));
        v.extend(event_id);
        v.extend(pubkey::decode(asset).expect("asset"));
        v.extend(pubkey::decode(buyer).expect("buyer"));
        v.extend(pubkey::decode(payout).expect("payout"));
        v.extend(price_lamports.to_le_bytes());
        let mut order_ref = [0u8; 32];
        order_ref[..order_id.len()].copy_from_slice(order_id.as_bytes());
        v.extend(order_ref);
        v.extend(sold.to_le_bytes());
        v
    }

    pub fn ticket_deposited(sale: &str, asset: &str, listed: u32) -> Vec<u8> {
        moved(&TICKET_DEPOSITED, sale, asset, listed)
    }

    pub fn ticket_withdrawn(sale: &str, asset: &str, withdrawn: u32) -> Vec<u8> {
        moved(&TICKET_WITHDRAWN, sale, asset, withdrawn)
    }

    fn moved(disc: &[u8; 8], sale: &str, asset: &str, n: u32) -> Vec<u8> {
        let mut v = disc.to_vec();
        v.extend(pubkey::decode(sale).expect("sale"));
        v.extend(pubkey::decode(asset).expect("asset"));
        v.extend(n.to_le_bytes());
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discriminators_match_anchor_convention() {
        // Independently computed: sha256("event:TicketPurchased")[..8] etc.
        assert_eq!(hex::encode(*TICKET_PURCHASED), "6c3bf65f54910d47");
        assert_eq!(hex::encode(*TICKET_DEPOSITED), "31836316bdf2da6f");
        assert_eq!(hex::encode(*TICKET_WITHDRAWN), "c0a162427ba60c48");
    }

    #[test]
    fn order_id_shape() {
        assert!(is_order_id("cmd3k9x2q0001ab12cdef3456"));
        assert!(is_order_id("order_1-A"));
        assert!(!is_order_id(""));
        assert!(!is_order_id("not an order id"));
        assert!(!is_order_id(&"a".repeat(65)));
        assert!(!is_order_id("ünïcode"));
    }

    #[test]
    fn order_ref_decoding() {
        let mut r = [0u8; 32];
        r[..4].copy_from_slice(b"cmd3");
        assert_eq!(order_ref_to_id(&r).as_deref(), Some("cmd3"));
        assert_eq!(order_ref_to_id(&[0u8; 32]), None);
        let mut bad = [0u8; 32];
        bad[0] = 0xff;
        assert_eq!(order_ref_to_id(&bad), None);
        // Interior NUL: valid utf-8, but poison for Postgres TEXT/JSONB.
        let mut nul = [0u8; 32];
        nul[..3].copy_from_slice(b"a\0b");
        assert_eq!(order_ref_to_id(&nul), None);
        for junk in [&b"a b"[..], b"x\ny", b"\x01", b"ok\x7f", "zé".as_bytes()] {
            let mut r = [0u8; 32];
            r[..junk.len()].copy_from_slice(junk);
            assert_eq!(order_ref_to_id(&r), None, "{junk:?}");
        }
        let mut full = [b'z'; 32];
        full[0] = b'_';
        assert_eq!(order_ref_to_id(&full).as_deref(), Some(std::str::from_utf8(&full).unwrap()));
    }

    #[test]
    fn rejects_short_and_ignores_foreign() {
        let mut d = TICKET_PURCHASED.to_vec();
        d.extend([0u8; 10]);
        assert!(matches!(decode_event(&d), Err(EscrowDecodeError::TooShort { .. })));
        assert_eq!(decode_event(&[1, 2, 3]), Ok(None));
        assert_eq!(decode_event(&[0u8; 80]), Ok(None));
    }

    #[test]
    fn withdraw_roundtrip() {
        let s = "37jaqCEYykqjQ7ByCmsLdEfRJ8FDMFWN4BMrLB7RPTqt";
        let a = "FNiKANejAn3VguZYF6vGtHiWXEYWsoMLEiGh1xr6sB6F";
        assert_eq!(
            decode_event(&encode::ticket_withdrawn(s, a, 3)),
            Ok(Some(EventData::Withdraw { sale: s.into(), asset: a.into(), withdrawn: 3 }))
        );
    }
}
