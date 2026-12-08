use anchor_lang::prelude::*;
use anchor_lang::system_program;

use crate::core_asset::{cpi_transfer_v1, load_asset, TransferV1Accounts, MPL_CORE_ID};
use crate::error::EscrowError;
use crate::events::TicketPurchased;
use crate::state::{Receipt, Sale};
use crate::{RECEIPT_SEED, SALE_SEED};

#[derive(Accounts)]
pub struct Buy<'info> {
    #[account(mut)]
    pub buyer: Signer<'info>,

    #[account(
        mut,
        seeds = [SALE_SEED, sale.host.as_ref(), sale.event_id.as_ref()],
        bump = sale.bump,
        has_one = collection @ EscrowError::WrongCollection,
        has_one = payout,
    )]
    pub sale: Box<Account<'info, Sale>>,

    /// CHECK: pinned to `sale.payout` by `has_one`; only credited.
    #[account(mut)]
    pub payout: UncheckedAccount<'info>,

    /// CHECK: pinned to `sale.collection` by `has_one`; mpl-core validates it.
    pub collection: UncheckedAccount<'info>,

    /// CHECK: parsed and validated in the handler (mpl-core owned AssetV1 in
    /// `sale.collection`, owned by the Sale PDA).
    #[account(mut)]
    pub asset: UncheckedAccount<'info>,

    #[account(
        init_if_needed,
        payer = buyer,
        space = 8 + Receipt::INIT_SPACE,
        seeds = [RECEIPT_SEED, sale.key().as_ref(), buyer.key().as_ref()],
        bump,
    )]
    pub receipt: Box<Account<'info, Receipt>>,

    /// CHECK: address-pinned to the mpl-core program.
    #[account(address = MPL_CORE_ID)]
    pub mpl_core_program: UncheckedAccount<'info>,

    pub system_program: Program<'info, System>,
}

pub fn handler(ctx: Context<Buy>, order_ref: [u8; 32], max_price_lamports: u64) -> Result<()> {
    let accts = &ctx.accounts;
    let sale = &accts.sale;
    require!(!sale.paused, EscrowError::Paused);
    // The buyer signs against a quoted price; a host `update_sale` landing
    // first must not be able to charge more than that.
    require!(
        sale.price_lamports <= max_price_lamports,
        EscrowError::PriceChanged
    );

    let asset = load_asset(&accts.asset)?;
    require!(
        asset.collection() == Some(sale.collection),
        EscrowError::WrongCollection
    );
    require_keys_eq!(asset.owner, sale.key(), EscrowError::AssetNotInSale);

    // `init_if_needed` leaves a fresh receipt zeroed; anything else must be ours.
    let receipt = &accts.receipt;
    let fresh = receipt.sale == Pubkey::default();
    if !fresh {
        require_keys_eq!(receipt.sale, sale.key());
        require_keys_eq!(receipt.buyer, accts.buyer.key());
    }
    if sale.max_per_wallet > 0 {
        require!(
            receipt.count < sale.max_per_wallet,
            EscrowError::WalletLimitReached
        );
    }

    // Leg 1: payment. Leg 2: delivery. Both or neither (same instruction).
    let price = sale.price_lamports;
    if price > 0 {
        system_program::transfer(
            CpiContext::new(
                accts.system_program.key(),
                system_program::Transfer {
                    from: accts.buyer.to_account_info(),
                    to: accts.payout.to_account_info(),
                },
            ),
            price,
        )?;
    }

    let bump = [sale.bump];
    let seeds: &[&[u8]] = &[SALE_SEED, sale.host.as_ref(), sale.event_id.as_ref(), &bump];
    cpi_transfer_v1(
        TransferV1Accounts {
            asset: &accts.asset,
            collection: &accts.collection,
            payer: &accts.buyer,
            authority: &sale.to_account_info(),
            new_owner: &accts.buyer,
            system_program: &accts.system_program,
            mpl_core_program: &accts.mpl_core_program,
        },
        &[seeds],
    )?;
    require_keys_eq!(
        load_asset(&accts.asset)?.owner,
        accts.buyer.key(),
        EscrowError::AssetNotInSale
    );

    let sale_key = ctx.accounts.sale.key();
    let buyer_key = ctx.accounts.buyer.key();
    let receipt_bump = ctx.bumps.receipt;
    let receipt = &mut ctx.accounts.receipt;
    if fresh {
        receipt.sale = sale_key;
        receipt.buyer = buyer_key;
        receipt.bump = receipt_bump;
    }
    receipt.count = receipt.count.checked_add(1).ok_or(EscrowError::MathOverflow)?;

    let sale = &mut ctx.accounts.sale;
    sale.sold = sale.sold.checked_add(1).ok_or(EscrowError::MathOverflow)?;
    emit!(TicketPurchased {
        sale: sale_key,
        event_id: sale.event_id,
        asset: ctx.accounts.asset.key(),
        buyer: buyer_key,
        payout: sale.payout,
        price_lamports: price,
        order_ref,
        sold: sale.sold,
    });
    Ok(())
}
