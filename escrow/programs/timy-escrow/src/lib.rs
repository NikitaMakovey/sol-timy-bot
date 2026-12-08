//! `timy_escrow` — escrowed ticket sales for SolTimy.
//!
//! A host deposits mpl-core assets of one collection into a `Sale` PDA. A buyer
//! calls `buy`, which in ONE instruction moves `price_lamports` from the buyer to
//! the payout wallet and transfers the asset from the Sale PDA to the buyer. If
//! either leg fails the whole transaction fails, so "paid but not delivered"
//! cannot happen.
//!
//! Binding contract: `docs/ARCHITECTURE-rust.md`, section 1.

use anchor_lang::prelude::*;

pub mod core_asset;
pub mod error;
pub mod events;
pub mod instructions;
pub mod state;

use instructions::*;

declare_id!("8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV");

/// Seed prefix of the `Sale` PDA: `[SALE_SEED, host, event_id]`. Binding the
/// host into the seeds means nobody else can pre-create (squat) the Sale of a
/// host's event.
pub const SALE_SEED: &[u8] = b"sale";
/// Seed prefix of the `Receipt` PDA: `[RECEIPT_SEED, sale, buyer]`.
pub const RECEIPT_SEED: &[u8] = b"receipt";

#[program]
pub mod timy_escrow {
    use super::*;

    pub fn create_sale(
        ctx: Context<CreateSale>,
        event_id: [u8; 32],
        price_lamports: u64,
        max_per_wallet: u16,
    ) -> Result<()> {
        instructions::create_sale::handler(ctx, event_id, price_lamports, max_per_wallet)
    }

    pub fn update_sale(
        ctx: Context<UpdateSale>,
        price_lamports: Option<u64>,
        max_per_wallet: Option<u16>,
        paused: Option<bool>,
    ) -> Result<()> {
        instructions::update_sale::handler(ctx, price_lamports, max_per_wallet, paused)
    }

    pub fn deposit(ctx: Context<Deposit>) -> Result<()> {
        instructions::deposit::handler(ctx)
    }

    pub fn buy(ctx: Context<Buy>, order_ref: [u8; 32], max_price_lamports: u64) -> Result<()> {
        instructions::buy::handler(ctx, order_ref, max_price_lamports)
    }

    pub fn withdraw(ctx: Context<Withdraw>) -> Result<()> {
        instructions::withdraw::handler(ctx)
    }
}
