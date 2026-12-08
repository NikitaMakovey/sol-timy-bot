use anchor_lang::prelude::*;

use crate::error::EscrowError;
use crate::state::Sale;
use crate::SALE_SEED;

#[derive(Accounts)]
pub struct UpdateSale<'info> {
    pub host: Signer<'info>,

    #[account(
        mut,
        seeds = [SALE_SEED, sale.host.as_ref(), sale.event_id.as_ref()],
        bump = sale.bump,
        has_one = host @ EscrowError::NotHost,
    )]
    pub sale: Account<'info, Sale>,
}

pub fn handler(
    ctx: Context<UpdateSale>,
    price_lamports: Option<u64>,
    max_per_wallet: Option<u16>,
    paused: Option<bool>,
) -> Result<()> {
    let sale = &mut ctx.accounts.sale;
    if let Some(price) = price_lamports {
        sale.price_lamports = price;
    }
    if let Some(max) = max_per_wallet {
        sale.max_per_wallet = max;
    }
    if let Some(p) = paused {
        sale.paused = p;
    }
    check_free_sale_limit(sale.price_lamports, sale.max_per_wallet)
}

/// A free sale must cap tickets per wallet, otherwise one wallet can drain the
/// whole inventory by calling the program directly.
pub fn check_free_sale_limit(price_lamports: u64, max_per_wallet: u16) -> Result<()> {
    require!(
        price_lamports > 0 || max_per_wallet >= 1,
        EscrowError::FreeSaleNeedsLimit
    );
    Ok(())
}
