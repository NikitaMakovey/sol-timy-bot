use anchor_lang::prelude::*;

/// Emitted by `buy`. Decoded by the indexer from `Program data:` log lines.
#[event]
#[derive(Debug)]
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

/// Emitted by `deposit`.
#[event]
#[derive(Debug)]
pub struct TicketDeposited {
    pub sale: Pubkey,
    pub asset: Pubkey,
    pub listed: u32,
}

/// Emitted by `withdraw`.
#[event]
#[derive(Debug)]
pub struct TicketWithdrawn {
    pub sale: Pubkey,
    pub asset: Pubkey,
    pub withdrawn: u32,
}
