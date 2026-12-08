//! Off-chain client for the `timy_escrow` program — no Anchor dependency.
//!
//! * PDA derivation ([`find_sale_pda`], [`find_receipt_pda`])
//! * instruction builders ([`ix`])
//! * `Sale` / `Receipt` account decoding ([`SaleAccount`], [`ReceiptAccount`])
//! * event decoding from transaction logs ([`parse_events_from_logs`])
//! * id helpers ([`event_id_from_server_id`], [`order_ref_from_order_id`])
//!
//! Every byte layout here mirrors `docs/ARCHITECTURE-rust.md` §1 and is
//! cross-checked against the Anchor program in `escrow/tests`.

use base64::Engine as _;
use sha2::{Digest, Sha256};
pub use solana_instruction::{AccountMeta, Instruction};
pub use solana_pubkey::Pubkey;

/// `timy_escrow` program id.
pub const PROGRAM_ID: Pubkey = Pubkey::from_str_const("8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV");
/// mpl-core program id.
pub const MPL_CORE_ID: Pubkey = Pubkey::from_str_const("CoREENxT6tW1HoK8ypY1SxRMZTcVPm7R94rH4PZNhX7d");
/// System program id.
pub const SYSTEM_PROGRAM_ID: Pubkey = Pubkey::from_str_const("11111111111111111111111111111111");

pub const SALE_SEED: &[u8] = b"sale";
pub const RECEIPT_SEED: &[u8] = b"receipt";

/// Anchor discriminators (`sha256("<namespace>:<Name>")[..8]`).
pub mod discriminator {
    pub const CREATE_SALE: [u8; 8] = [137, 197, 124, 245, 254, 35, 17, 12];
    pub const UPDATE_SALE: [u8; 8] = [151, 247, 21, 75, 228, 124, 195, 19];
    pub const DEPOSIT: [u8; 8] = [242, 35, 198, 137, 82, 225, 242, 182];
    pub const BUY: [u8; 8] = [102, 6, 61, 18, 1, 218, 235, 234];
    pub const WITHDRAW: [u8; 8] = [183, 18, 70, 156, 148, 109, 161, 34];

    pub const TICKET_PURCHASED: [u8; 8] = [108, 59, 246, 95, 84, 145, 13, 71];
    pub const TICKET_DEPOSITED: [u8; 8] = [49, 131, 99, 22, 189, 242, 218, 111];
    pub const TICKET_WITHDRAWN: [u8; 8] = [192, 161, 98, 66, 123, 166, 12, 72];

    pub const SALE_ACCOUNT: [u8; 8] = [202, 64, 232, 171, 178, 172, 34, 183];
    pub const RECEIPT_ACCOUNT: [u8; 8] = [39, 154, 73, 106, 80, 102, 145, 153];

    /// Compute an Anchor discriminator, e.g. `compute("global", "buy")`.
    pub fn compute(namespace: &str, name: &str) -> [u8; 8] {
        use sha2::{Digest, Sha256};
        let h = Sha256::digest(format!("{namespace}:{name}").as_bytes());
        h[..8].try_into().expect("sha256 is 32 bytes")
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ClientError {
    #[error("order id is {0} bytes; order_ref holds at most 32")]
    OrderIdTooLong(usize),
    #[error("account data too short or discriminator mismatch for {0}")]
    BadAccount(&'static str),
    #[error("event payload malformed: {0}")]
    BadEvent(&'static str),
}

// ---------------------------------------------------------------- ids & PDAs

/// `event_id = sha256(utf8(server Event.id))`.
pub fn event_id_from_server_id(event_id: &str) -> [u8; 32] {
    Sha256::digest(event_id.as_bytes()).into()
}

/// `order_ref` = utf8 bytes of the server `Order.id`, zero-padded to 32.
pub fn order_ref_from_order_id(order_id: &str) -> Result<[u8; 32], ClientError> {
    let b = order_id.as_bytes();
    if b.len() > 32 {
        return Err(ClientError::OrderIdTooLong(b.len()));
    }
    let mut out = [0u8; 32];
    out[..b.len()].copy_from_slice(b);
    Ok(out)
}

/// Inverse of [`order_ref_from_order_id`]: strips trailing zero padding.
/// Returns `None` if the bytes are not UTF-8.
pub fn order_id_from_order_ref(order_ref: &[u8; 32]) -> Option<String> {
    let end = order_ref.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    String::from_utf8(order_ref[..end].to_vec()).ok()
}

/// Sale PDA, seeds `[b"sale", host, event_id]`.
pub fn find_sale_pda(host: &Pubkey, event_id: &[u8; 32]) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[SALE_SEED, host.as_ref(), event_id], &PROGRAM_ID)
}

pub fn find_receipt_pda(sale: &Pubkey, buyer: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[RECEIPT_SEED, sale.as_ref(), buyer.as_ref()], &PROGRAM_ID)
}

// -------------------------------------------------------------- instructions

/// Instruction builders. Account order matches the program's `#[derive(Accounts)]`.
pub mod ix {
    use super::*;

    fn data(disc: [u8; 8], args: &[&[u8]]) -> Vec<u8> {
        let mut d = disc.to_vec();
        for a in args {
            d.extend_from_slice(a);
        }
        d
    }

    fn opt<const N: usize>(v: Option<[u8; N]>) -> Vec<u8> {
        match v {
            None => vec![0],
            Some(b) => {
                let mut o = vec![1];
                o.extend_from_slice(&b);
                o
            }
        }
    }

    /// `create_sale(event_id, price_lamports, max_per_wallet)`; the Sale PDA is
    /// derived from `(host, event_id)`.
    pub fn create_sale(
        host: &Pubkey,
        payout: &Pubkey,
        collection: &Pubkey,
        event_id: [u8; 32],
        price_lamports: u64,
        max_per_wallet: u16,
    ) -> Instruction {
        let (sale, _) = find_sale_pda(host, &event_id);
        Instruction {
            program_id: PROGRAM_ID,
            accounts: vec![
                AccountMeta::new(*host, true),
                AccountMeta::new_readonly(*payout, false),
                AccountMeta::new_readonly(*collection, false),
                AccountMeta::new(sale, false),
                AccountMeta::new_readonly(SYSTEM_PROGRAM_ID, false),
            ],
            data: data(
                discriminator::CREATE_SALE,
                &[&event_id, &price_lamports.to_le_bytes(), &max_per_wallet.to_le_bytes()],
            ),
        }
    }

    /// `update_sale(price_lamports?, max_per_wallet?, paused?)`.
    pub fn update_sale(
        host: &Pubkey,
        sale: &Pubkey,
        price_lamports: Option<u64>,
        max_per_wallet: Option<u16>,
        paused: Option<bool>,
    ) -> Instruction {
        Instruction {
            program_id: PROGRAM_ID,
            accounts: vec![
                AccountMeta::new_readonly(*host, true),
                AccountMeta::new(*sale, false),
            ],
            data: data(
                discriminator::UPDATE_SALE,
                &[
                    &opt(price_lamports.map(u64::to_le_bytes)),
                    &opt(max_per_wallet.map(u16::to_le_bytes)),
                    &opt(paused.map(|p| [p as u8])),
                ],
            ),
        }
    }

    /// `deposit`: host → Sale PDA.
    pub fn deposit(host: &Pubkey, sale: &Pubkey, collection: &Pubkey, asset: &Pubkey) -> Instruction {
        Instruction {
            program_id: PROGRAM_ID,
            accounts: vec![
                AccountMeta::new(*host, true),
                AccountMeta::new(*sale, false),
                AccountMeta::new_readonly(*collection, false),
                AccountMeta::new(*asset, false),
                AccountMeta::new_readonly(MPL_CORE_ID, false),
                AccountMeta::new_readonly(SYSTEM_PROGRAM_ID, false),
            ],
            data: discriminator::DEPOSIT.to_vec(),
        }
    }

    /// `buy(order_ref, max_price_lamports)`: pays `sale.price_lamports` to
    /// `payout` and receives `asset`; fails with `PriceChanged` if the sale
    /// price is above `max_price_lamports` (pass the quoted price).
    pub fn buy(
        buyer: &Pubkey,
        sale: &Pubkey,
        payout: &Pubkey,
        collection: &Pubkey,
        asset: &Pubkey,
        order_ref: [u8; 32],
        max_price_lamports: u64,
    ) -> Instruction {
        let (receipt, _) = find_receipt_pda(sale, buyer);
        Instruction {
            program_id: PROGRAM_ID,
            accounts: vec![
                AccountMeta::new(*buyer, true),
                AccountMeta::new(*sale, false),
                AccountMeta::new(*payout, false),
                AccountMeta::new_readonly(*collection, false),
                AccountMeta::new(*asset, false),
                AccountMeta::new(receipt, false),
                AccountMeta::new_readonly(MPL_CORE_ID, false),
                AccountMeta::new_readonly(SYSTEM_PROGRAM_ID, false),
            ],
            data: data(discriminator::BUY, &[&order_ref, &max_price_lamports.to_le_bytes()]),
        }
    }

    /// `withdraw`: Sale PDA → host.
    pub fn withdraw(host: &Pubkey, sale: &Pubkey, collection: &Pubkey, asset: &Pubkey) -> Instruction {
        Instruction {
            program_id: PROGRAM_ID,
            accounts: vec![
                AccountMeta::new(*host, true),
                AccountMeta::new(*sale, false),
                AccountMeta::new_readonly(*collection, false),
                AccountMeta::new(*asset, false),
                AccountMeta::new_readonly(MPL_CORE_ID, false),
                AccountMeta::new_readonly(SYSTEM_PROGRAM_ID, false),
            ],
            data: discriminator::WITHDRAW.to_vec(),
        }
    }
}

// ------------------------------------------------------------------ decoding

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    fn pubkey(&mut self) -> Option<Pubkey> {
        self.take::<32>().map(Pubkey::new_from_array)
    }
    fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }
    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }
    fn u16(&mut self) -> Option<u16> {
        self.take().map(u16::from_le_bytes)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }
    fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

/// Decoded `Sale` account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaleAccount {
    pub host: Pubkey,
    pub payout: Pubkey,
    pub collection: Pubkey,
    pub event_id: [u8; 32],
    pub price_lamports: u64,
    pub max_per_wallet: u16,
    pub listed: u32,
    pub sold: u32,
    pub withdrawn: u32,
    pub paused: bool,
    pub bump: u8,
}

impl SaleAccount {
    /// 8 (disc) + 3*32 + 32 + 8 + 2 + 3*4 + 1 + 1.
    pub const LEN: usize = 8 + 32 * 4 + 8 + 2 + 4 * 3 + 1 + 1;

    pub fn try_from_bytes(data: &[u8]) -> Result<Self, ClientError> {
        const E: ClientError = ClientError::BadAccount("Sale");
        let body = data
            .strip_prefix(&discriminator::SALE_ACCOUNT)
            .ok_or(E)?;
        let mut c = Cursor(body);
        let mut parse = || -> Option<Self> {
            Some(Self {
                host: c.pubkey()?,
                payout: c.pubkey()?,
                collection: c.pubkey()?,
                event_id: c.take()?,
                price_lamports: c.u64()?,
                max_per_wallet: c.u16()?,
                listed: c.u32()?,
                sold: c.u32()?,
                withdrawn: c.u32()?,
                paused: c.bool()?,
                bump: c.u8()?,
            })
        };
        parse().ok_or(E)
    }

    /// Assets currently held by the Sale PDA.
    pub fn available(&self) -> u32 {
        self.listed.saturating_sub(self.sold).saturating_sub(self.withdrawn)
    }
}

/// Decoded `Receipt` account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiptAccount {
    pub sale: Pubkey,
    pub buyer: Pubkey,
    pub count: u16,
    pub bump: u8,
}

impl ReceiptAccount {
    pub const LEN: usize = 8 + 32 + 32 + 2 + 1;

    pub fn try_from_bytes(data: &[u8]) -> Result<Self, ClientError> {
        const E: ClientError = ClientError::BadAccount("Receipt");
        let body = data
            .strip_prefix(&discriminator::RECEIPT_ACCOUNT)
            .ok_or(E)?;
        let mut c = Cursor(body);
        let mut parse = || -> Option<Self> {
            Some(Self {
                sale: c.pubkey()?,
                buyer: c.pubkey()?,
                count: c.u16()?,
                bump: c.u8()?,
            })
        };
        parse().ok_or(E)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TicketPurchased {
    pub sale: Pubkey,
    pub event_id: [u8; 32],
    pub asset: Pubkey,
    pub buyer: Pubkey,
    pub payout: Pubkey,
    pub price_lamports: u64,
    pub order_ref: [u8; 32],
    pub sold: u32,
}

impl TicketPurchased {
    /// The server `Order.id` carried in `order_ref`.
    pub fn order_id(&self) -> Option<String> {
        order_id_from_order_ref(&self.order_ref)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TicketDeposited {
    pub sale: Pubkey,
    pub asset: Pubkey,
    pub listed: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TicketWithdrawn {
    pub sale: Pubkey,
    pub asset: Pubkey,
    pub withdrawn: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EscrowEvent {
    Purchased(TicketPurchased),
    Deposited(TicketDeposited),
    Withdrawn(TicketWithdrawn),
}

/// Decode one event payload (discriminator + borsh body, i.e. the bytes after
/// base64-decoding a `Program data:` line). Unknown discriminators → `Ok(None)`.
/// Trailing bytes are rejected.
pub fn decode_event(bytes: &[u8]) -> Result<Option<EscrowEvent>, ClientError> {
    let Some((disc, body)) = bytes.split_first_chunk::<8>() else {
        return Ok(None);
    };
    let mut c = Cursor(body);
    let ev = match *disc {
        discriminator::TICKET_PURCHASED => (|| {
            Some(EscrowEvent::Purchased(TicketPurchased {
                sale: c.pubkey()?,
                event_id: c.take()?,
                asset: c.pubkey()?,
                buyer: c.pubkey()?,
                payout: c.pubkey()?,
                price_lamports: c.u64()?,
                order_ref: c.take()?,
                sold: c.u32()?,
            }))
        })()
        .ok_or(ClientError::BadEvent("TicketPurchased"))?,
        discriminator::TICKET_DEPOSITED => (|| {
            Some(EscrowEvent::Deposited(TicketDeposited {
                sale: c.pubkey()?,
                asset: c.pubkey()?,
                listed: c.u32()?,
            }))
        })()
        .ok_or(ClientError::BadEvent("TicketDeposited"))?,
        discriminator::TICKET_WITHDRAWN => (|| {
            Some(EscrowEvent::Withdrawn(TicketWithdrawn {
                sale: c.pubkey()?,
                asset: c.pubkey()?,
                withdrawn: c.u32()?,
            }))
        })()
        .ok_or(ClientError::BadEvent("TicketWithdrawn"))?,
        _ => return Ok(None),
    };
    if !c.0.is_empty() {
        return Err(ClientError::BadEvent("trailing bytes"));
    }
    Ok(Some(ev))
}

/// Extract escrow events from a transaction's log messages.
///
/// Tracks the `Program <id> invoke [n]` / `Program <id> success|failed` stack
/// and only decodes `Program data: <base64>` lines emitted while
/// [`PROGRAM_ID`] is the *currently executing* program, so a different program
/// (e.g. one CPI'd into) cannot spoof escrow events. Returns events in log
/// order; malformed payloads from our own program are reported as errors.
pub fn parse_events_from_logs<S: AsRef<str>>(logs: &[S]) -> Result<Vec<EscrowEvent>, ClientError> {
    parse_events_for_program(logs, &PROGRAM_ID)
}

/// Same as [`parse_events_from_logs`] for an arbitrary program id.
pub fn parse_events_for_program<S: AsRef<str>>(
    logs: &[S],
    program_id: &Pubkey,
) -> Result<Vec<EscrowEvent>, ClientError> {
    let ours = program_id.to_string();
    let mut stack: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for line in logs {
        let line = line.as_ref();
        if let Some(rest) = line.strip_prefix("Program data: ") {
            if stack.last().map(String::as_str) == Some(ours.as_str()) {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(rest.trim())
                    .map_err(|_| ClientError::BadEvent("base64"))?;
                if let Some(ev) = decode_event(&bytes)? {
                    out.push(ev);
                }
            }
        } else if let Some(rest) = line.strip_prefix("Program ") {
            let mut parts = rest.split_whitespace();
            let (Some(id), Some(verb)) = (parts.next(), parts.next()) else {
                continue;
            };
            match verb {
                "invoke" => stack.push(id.to_string()),
                "success" | "failed:" | "failed"
                    if stack.last().map(String::as_str) == Some(id) =>
                {
                    stack.pop();
                }
                _ => {}
            }
        }
    }
    Ok(out)
}

/// `timy_escrow` custom error codes (Anchor, 6000 + index).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum EscrowErrorCode {
    Paused = 6000,
    WrongCollection = 6001,
    AssetNotInSale = 6002,
    NotHost = 6003,
    WalletLimitReached = 6004,
    InvalidCollection = 6005,
    InvalidAsset = 6006,
    MathOverflow = 6007,
    PriceChanged = 6008,
    FreeSaleNeedsLimit = 6009,
    ForbiddenPlugin = 6010,
    AssetNotOwnedByHost = 6011,
}

impl EscrowErrorCode {
    pub fn from_code(code: u32) -> Option<Self> {
        use EscrowErrorCode::*;
        Some(match code {
            6000 => Paused,
            6001 => WrongCollection,
            6002 => AssetNotInSale,
            6003 => NotHost,
            6004 => WalletLimitReached,
            6005 => InvalidCollection,
            6006 => InvalidAsset,
            6007 => MathOverflow,
            6008 => PriceChanged,
            6009 => FreeSaleNeedsLimit,
            6010 => ForbiddenPlugin,
            6011 => AssetNotOwnedByHost,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discriminators_match_sha256() {
        use discriminator::*;
        assert_eq!(CREATE_SALE, compute("global", "create_sale"));
        assert_eq!(UPDATE_SALE, compute("global", "update_sale"));
        assert_eq!(DEPOSIT, compute("global", "deposit"));
        assert_eq!(BUY, compute("global", "buy"));
        assert_eq!(WITHDRAW, compute("global", "withdraw"));
        assert_eq!(TICKET_PURCHASED, compute("event", "TicketPurchased"));
        assert_eq!(TICKET_DEPOSITED, compute("event", "TicketDeposited"));
        assert_eq!(TICKET_WITHDRAWN, compute("event", "TicketWithdrawn"));
        assert_eq!(SALE_ACCOUNT, compute("account", "Sale"));
        assert_eq!(RECEIPT_ACCOUNT, compute("account", "Receipt"));
    }

    #[test]
    fn order_ref_roundtrip() {
        let r = order_ref_from_order_id("cm4x9q2ab0000xyz").unwrap();
        assert_eq!(&r[..16], b"cm4x9q2ab0000xyz");
        assert!(r[16..].iter().all(|&b| b == 0));
        assert_eq!(order_id_from_order_ref(&r).unwrap(), "cm4x9q2ab0000xyz");
        assert_eq!(order_id_from_order_ref(&[0; 32]).unwrap(), "");
        let max = "a".repeat(32);
        assert_eq!(order_id_from_order_ref(&order_ref_from_order_id(&max).unwrap()).unwrap(), max);
        assert_eq!(
            order_ref_from_order_id(&"a".repeat(33)),
            Err(ClientError::OrderIdTooLong(33))
        );
    }

    #[test]
    fn event_id_is_sha256_of_server_id() {
        // sha256("evt_1")
        let id = event_id_from_server_id("evt_1");
        assert_eq!(id.to_vec(), Sha256::digest(b"evt_1").to_vec());
        let host = Pubkey::new_from_array([3; 32]);
        let (sale, bump) = find_sale_pda(&host, &id);
        assert_eq!(
            Pubkey::create_program_address(&[SALE_SEED, host.as_ref(), &id, &[bump]], &PROGRAM_ID).unwrap(),
            sale
        );
        // Another host gets another Sale for the same server event id.
        assert_ne!(find_sale_pda(&Pubkey::new_from_array([4; 32]), &id).0, sale);
    }

    #[test]
    fn instruction_data_layouts() {
        let k = |b| Pubkey::new_from_array([b; 32]);
        let ix = ix::create_sale(&k(1), &k(2), &k(3), [9; 32], 1_000, 2);
        assert_eq!(ix.data.len(), 8 + 32 + 8 + 2);
        assert_eq!(&ix.data[40..48], &1_000u64.to_le_bytes());
        assert_eq!(ix.accounts[3].pubkey, find_sale_pda(&k(1), &[9; 32]).0);

        let ix = ix::update_sale(&k(1), &k(2), Some(5), None, Some(true));
        assert_eq!(&ix.data[8..], &[1, 5, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1]);

        let ix = ix::buy(&k(1), &k(2), &k(3), &k(4), &k(5), [7; 32], 1_500);
        assert_eq!(ix.data.len(), 48);
        assert_eq!(&ix.data[8..40], &[7; 32]);
        assert_eq!(&ix.data[40..], &1_500u64.to_le_bytes());
        assert_eq!(ix.accounts[5].pubkey, find_receipt_pda(&k(2), &k(1)).0);
        assert!(ix.accounts[0].is_signer && ix.accounts[0].is_writable);
    }

    fn purchased_bytes() -> Vec<u8> {
        let mut b = discriminator::TICKET_PURCHASED.to_vec();
        for (n, len) in [(1u8, 32), (2, 32), (3, 32), (4, 32), (5, 32)] {
            b.extend(std::iter::repeat_n(n, len));
        }
        b.extend_from_slice(&42u64.to_le_bytes());
        let mut r = [0u8; 32];
        r[..3].copy_from_slice(b"ord");
        b.extend_from_slice(&r);
        b.extend_from_slice(&7u32.to_le_bytes());
        b
    }

    #[test]
    fn decodes_purchase_event_and_rejects_garbage() {
        let EscrowEvent::Purchased(p) = decode_event(&purchased_bytes()).unwrap().unwrap() else {
            panic!("wrong variant")
        };
        assert_eq!(p.price_lamports, 42);
        assert_eq!(p.sold, 7);
        assert_eq!(p.order_id().unwrap(), "ord");
        assert_eq!(p.payout, Pubkey::new_from_array([5; 32]));

        let mut long = purchased_bytes();
        long.push(0);
        assert!(decode_event(&long).is_err());
        let short = &purchased_bytes()[..100];
        assert!(decode_event(short).is_err());
        assert_eq!(decode_event(&[1, 2, 3, 4, 5, 6, 7, 8, 9]).unwrap(), None);
    }

    #[test]
    fn log_parser_only_trusts_our_program_frame() {
        let b64 = base64::engine::general_purpose::STANDARD.encode(purchased_bytes());
        let other = "Other1111111111111111111111111111111111111";
        let logs = vec![
            format!("Program {PROGRAM_ID} invoke [1]"),
            format!("Program {MPL_CORE_ID} invoke [2]"),
            format!("Program data: {b64}"), // emitted by mpl-core frame → ignored
            format!("Program {MPL_CORE_ID} success"),
            format!("Program data: {b64}"), // ours
            format!("Program {PROGRAM_ID} consumed 1234 of 200000 compute units"),
            format!("Program {PROGRAM_ID} success"),
            format!("Program {other} invoke [1]"),
            format!("Program data: {b64}"), // other top-level program → ignored
            format!("Program {other} success"),
        ];
        let evs = parse_events_from_logs(&logs).unwrap();
        assert_eq!(evs.len(), 1);
    }
}
