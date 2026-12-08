use anchor_lang::prelude::*;

use crate::core_asset::{
    cpi_transfer_v1, load_asset, load_collection, TransferV1Accounts, MPL_CORE_ID,
};
use crate::error::EscrowError;
use crate::events::TicketDeposited;
use crate::state::Sale;
use crate::SALE_SEED;

#[derive(Accounts)]
pub struct Deposit<'info> {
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

    /// CHECK: pinned to `sale.collection` by `has_one`; re-checked for
    /// forbidden plugins (external adapters can be added after `create_sale`).
    pub collection: UncheckedAccount<'info>,

    /// CHECK: parsed and validated in the handler (mpl-core owned AssetV1 in
    /// `sale.collection`, owned by `host`, no forbidden asset-level plugins).
    #[account(mut)]
    pub asset: UncheckedAccount<'info>,

    /// CHECK: address-pinned to the mpl-core program.
    #[account(address = MPL_CORE_ID)]
    pub mpl_core_program: UncheckedAccount<'info>,

    pub system_program: Program<'info, System>,
}

pub fn handler(ctx: Context<Deposit>) -> Result<()> {
    let accts = &ctx.accounts;
    let asset = load_asset(&accts.asset)?;
    require!(
        asset.collection() == Some(accts.sale.collection),
        EscrowError::WrongCollection
    );
    // mpl-core's TransferV1 also accepts a (Permanent)TransferDelegate as
    // authority; only the host's own tickets may be deposited.
    require_keys_eq!(asset.owner, accts.host.key(), EscrowError::AssetNotOwnedByHost);
    require!(!asset.plugins.is_forbidden(), EscrowError::ForbiddenPlugin);
    let collection = load_collection(&accts.collection)?;
    require!(!collection.plugins.is_forbidden(), EscrowError::ForbiddenPlugin);

    cpi_transfer_v1(
        TransferV1Accounts {
            asset: &accts.asset,
            collection: &accts.collection,
            payer: &accts.host,
            authority: &accts.host,
            new_owner: &accts.sale.to_account_info(),
            system_program: &accts.system_program,
            mpl_core_program: &accts.mpl_core_program,
        },
        &[],
    )?;
    // Defence in depth: the CPI must have handed custody to the Sale PDA.
    require_keys_eq!(
        load_asset(&accts.asset)?.owner,
        accts.sale.key(),
        EscrowError::AssetNotInSale
    );

    let sale = &mut ctx.accounts.sale;
    sale.listed = sale.listed.checked_add(1).ok_or(EscrowError::MathOverflow)?;
    emit!(TicketDeposited {
        sale: sale.key(),
        asset: ctx.accounts.asset.key(),
        listed: sale.listed,
    });
    Ok(())
}
