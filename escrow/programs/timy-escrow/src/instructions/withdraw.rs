use anchor_lang::prelude::*;

use crate::core_asset::{cpi_transfer_v1, load_asset, TransferV1Accounts, MPL_CORE_ID};
use crate::error::EscrowError;
use crate::events::TicketWithdrawn;
use crate::state::Sale;
use crate::SALE_SEED;

#[derive(Accounts)]
pub struct Withdraw<'info> {
    #[account(mut)]
    pub host: Signer<'info>,

    #[account(
        mut,
        seeds = [SALE_SEED, sale.host.as_ref(), sale.event_id.as_ref()],
        bump = sale.bump,
        has_one = host @ EscrowError::NotHost,
        has_one = collection @ EscrowError::WrongCollection,
    )]
    pub sale: Account<'info, Sale>,

    /// CHECK: pinned to `sale.collection` by `has_one`; mpl-core validates it.
    pub collection: UncheckedAccount<'info>,

    /// CHECK: parsed and validated in the handler (mpl-core owned AssetV1 in
    /// `sale.collection`, owned by the Sale PDA).
    #[account(mut)]
    pub asset: UncheckedAccount<'info>,

    /// CHECK: address-pinned to the mpl-core program.
    #[account(address = MPL_CORE_ID)]
    pub mpl_core_program: UncheckedAccount<'info>,

    pub system_program: Program<'info, System>,
}

pub fn handler(ctx: Context<Withdraw>) -> Result<()> {
    let accts = &ctx.accounts;
    let sale = &accts.sale;
    let asset = load_asset(&accts.asset)?;
    require!(
        asset.collection() == Some(sale.collection),
        EscrowError::WrongCollection
    );
    require_keys_eq!(asset.owner, sale.key(), EscrowError::AssetNotInSale);

    let bump = [sale.bump];
    let seeds: &[&[u8]] = &[SALE_SEED, sale.host.as_ref(), sale.event_id.as_ref(), &bump];
    cpi_transfer_v1(
        TransferV1Accounts {
            asset: &accts.asset,
            collection: &accts.collection,
            payer: &accts.host,
            authority: &sale.to_account_info(),
            new_owner: &accts.host,
            system_program: &accts.system_program,
            mpl_core_program: &accts.mpl_core_program,
        },
        &[seeds],
    )?;
    require_keys_eq!(
        load_asset(&accts.asset)?.owner,
        accts.host.key(),
        EscrowError::AssetNotInSale
    );

    let sale = &mut ctx.accounts.sale;
    sale.withdrawn = sale
        .withdrawn
        .checked_add(1)
        .ok_or(EscrowError::MathOverflow)?;
    emit!(TicketWithdrawn {
        sale: sale.key(),
        asset: ctx.accounts.asset.key(),
        withdrawn: sale.withdrawn,
    });
    Ok(())
}
