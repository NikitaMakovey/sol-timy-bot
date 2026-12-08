use anchor_lang::prelude::*;

/// One escrowed sale per server event. PDA seeds `[b"sale", host, event_id]`.
///
/// The Sale PDA is the mpl-core owner of every deposited, unsold asset.
/// Field order is part of the contract (borsh, after the 8-byte discriminator).
#[account]
#[derive(InitSpace, Debug)]
pub struct Sale {
    pub host: Pubkey,
    pub payout: Pubkey,
    pub collection: Pubkey,
    pub event_id: [u8; 32],
    pub price_lamports: u64,
    /// 0 = unlimited.
    pub max_per_wallet: u16,
    /// Total assets ever deposited.
    pub listed: u32,
    pub sold: u32,
    pub withdrawn: u32,
    pub paused: bool,
    pub bump: u8,
}

/// Per-(sale, buyer) purchase counter used for `max_per_wallet`.
/// PDA seeds `[b"receipt", sale, buyer]`.
#[account]
#[derive(InitSpace, Debug)]
pub struct Receipt {
    pub sale: Pubkey,
    pub buyer: Pubkey,
    pub count: u16,
    pub bump: u8,
}
