use anchor_lang::prelude::*;

use crate::core_asset::load_collection;
use crate::instructions::update_sale::check_free_sale_limit;
use crate::error::EscrowError;
use crate::state::Sale;
use crate::SALE_SEED;

#[derive(Accounts)]
#[instruction(event_id: [u8; 32])]
pub struct CreateSale<'info> {
    #[account(mut)]
    pub host: Signer<'info>,

    /// CHECK: wallet that receives sale proceeds. Only its address is stored;
    /// `buy` pins it via `address = sale.payout`. The default pubkey (the
    /// system program) is rejected because it can never be credited.
    #[account(constraint = payout.key() != Pubkey::default())]
    pub payout: UncheckedAccount<'info>,

    /// CHECK: validated in the handler — owned by mpl-core, `CollectionV1`
    /// layout, `update_authority == host`, no forbidden plugins.
    pub collection: UncheckedAccount<'info>,

    #[account(
        init,
        payer = host,
        space = 8 + Sale::INIT_SPACE,
        seeds = [SALE_SEED, host.key().as_ref(), event_id.as_ref()],
        bump,
    )]
    pub sale: Account<'info, Sale>,

    pub system_program: Program<'info, System>,
}

pub fn handler(
    ctx: Context<CreateSale>,
    event_id: [u8; 32],
    price_lamports: u64,
    max_per_wallet: u16,
) -> Result<()> {
    let collection = load_collection(&ctx.accounts.collection)?;
    require_keys_eq!(
        collection.update_authority,
        ctx.accounts.host.key(),
        EscrowError::NotHost
    );
    require!(!collection.plugins.is_forbidden(), EscrowError::ForbiddenPlugin);
    check_free_sale_limit(price_lamports, max_per_wallet)?;

    ctx.accounts.sale.set_inner(Sale {
        host: ctx.accounts.host.key(),
        payout: ctx.accounts.payout.key(),
        collection: ctx.accounts.collection.key(),
        event_id,
        price_lamports,
        max_per_wallet,
        listed: 0,
        sold: 0,
        withdrawn: 0,
        paused: false,
        bump: ctx.bumps.sale,
    });
    Ok(())
}
