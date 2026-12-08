use anchor_lang::prelude::*;

/// Custom errors. Codes are 6000 + declaration index and are part of the
/// contract (docs/ARCHITECTURE-rust.md §1) — never reorder, only append.
#[error_code]
pub enum EscrowError {
    /// 6000 — `buy` on a paused sale.
    #[msg("Sale is paused")]
    Paused,
    /// 6001 — collection account is not `sale.collection`, or the asset does
    /// not belong to `sale.collection`.
    #[msg("Asset or collection does not match the sale collection")]
    WrongCollection,
    /// 6002 — asset is not currently owned by the Sale PDA (never deposited,
    /// already sold or withdrawn).
    #[msg("Asset is not held by this sale")]
    AssetNotInSale,
    /// 6003 — signer is not the sale host, or the collection update authority
    /// is not the host on `create_sale`.
    #[msg("Signer is not the sale host")]
    NotHost,
    /// 6004 — buyer already holds `max_per_wallet` receipts for this sale.
    #[msg("Per-wallet purchase limit reached")]
    WalletLimitReached,
    /// 6005 — collection account is not a valid mpl-core CollectionV1.
    #[msg("Invalid mpl-core collection account")]
    InvalidCollection,
    /// 6006 — asset account is not a valid mpl-core AssetV1.
    #[msg("Invalid mpl-core asset account")]
    InvalidAsset,
    /// 6007 — checked arithmetic overflow.
    #[msg("Arithmetic overflow")]
    MathOverflow,
    /// 6008 — `buy`: `sale.price_lamports` exceeds the buyer's
    /// `max_price_lamports` (the host changed the price after the quote).
    #[msg("Sale price is above the buyer's maximum")]
    PriceChanged,
    /// 6009 — `create_sale` / `update_sale`: a free sale (`price_lamports == 0`)
    /// must have `max_per_wallet >= 1`.
    #[msg("A free sale needs a per-wallet limit")]
    FreeSaleNeedsLimit,
    /// 6010 — the collection or asset carries a plugin that would let someone
    /// other than the ticket owner move, burn or freeze tickets after the sale
    /// (Permanent{Transfer,Burn,Freeze}Delegate) or veto transfers
    /// (external plugin adapter with lifecycle checks).
    #[msg("Collection or asset carries a forbidden plugin")]
    ForbiddenPlugin,
    /// 6011 — `deposit`: the asset's mpl-core owner is not the host (delegated
    /// transfers are not accepted).
    #[msg("Asset is not owned by the host")]
    AssetNotOwnedByHost,
}
