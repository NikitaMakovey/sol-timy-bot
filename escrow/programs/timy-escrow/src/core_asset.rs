//! Minimal, dependency-free mpl-core integration.
//!
//! * Strict parsers for the base sections of `AssetV1` / `CollectionV1`
//!   (borsh, no discriminator prefix) and a scanner for the plugin registry that
//!   follows the base (`PluginHeaderV1` → `PluginRegistryV1`), used to refuse
//!   collections/assets whose tickets could be clawed back or frozen by a third
//!   party after the sale ([`PluginRisk`]).
//! * A hand-encoded `TransferV1` CPI (discriminator 14, `compression_proof: None`).
//!
//! Layouts verified against mpl-core 0.12.1 (`generated/accounts/base_asset_v1.rs`,
//! `base_collection_v1.rs`, `plugin_header_v1.rs`, `plugin_registry_v1.rs`,
//! `generated/types/{registry_record,external_registry_record,plugin_type,
//! plugin_authority,external_plugin_adapter_type}.rs`,
//! `generated/instructions/transfer_v1.rs`) and exercised against the mainnet
//! `mpl_core.so` fixture in `escrow/tests`.

use anchor_lang::prelude::*;
use anchor_lang::solana_program::{instruction::Instruction, program::invoke_signed};

use crate::error::EscrowError;

/// mpl-core program id.
pub const MPL_CORE_ID: Pubkey = pubkey!("CoREENxT6tW1HoK8ypY1SxRMZTcVPm7R94rH4PZNhX7d");

/// mpl-core `Key` enum values used here.
pub const KEY_ASSET_V1: u8 = 1;
pub const KEY_PLUGIN_HEADER_V1: u8 = 3;
pub const KEY_PLUGIN_REGISTRY_V1: u8 = 4;
pub const KEY_COLLECTION_V1: u8 = 5;

/// mpl-core `PluginType` values that give a non-owner permanent, unrevocable
/// power over every ticket (they can only be attached at creation).
pub const PLUGIN_PERMANENT_FREEZE_DELEGATE: u8 = 5;
pub const PLUGIN_PERMANENT_TRANSFER_DELEGATE: u8 = 7;
pub const PLUGIN_PERMANENT_BURN_DELEGATE: u8 = 8;

/// mpl-core `ExternalPluginAdapterType` values that can veto lifecycle events.
pub const EXTERNAL_LIFECYCLE_HOOK: u8 = 0;
pub const EXTERNAL_ORACLE: u8 = 1;
pub const EXTERNAL_LINKED_LIFECYCLE_HOOK: u8 = 3;

/// mpl-core `TransferV1` instruction discriminator.
pub const TRANSFER_V1_DISCRIMINATOR: u8 = 14;

/// `UpdateAuthority` as stored in an `AssetV1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateAuthority {
    None,
    Address(Pubkey),
    Collection(Pubkey),
}

/// Plugins found in an account's registry that matter to the escrow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PluginRisk {
    pub permanent_transfer_delegate: bool,
    pub permanent_burn_delegate: bool,
    pub permanent_freeze_delegate: bool,
    /// An external plugin adapter (LifecycleHook, Oracle, LinkedLifecycleHook,
    /// or any adapter with lifecycle checks) that can reject transfers.
    pub lifecycle_adapter: bool,
}

impl PluginRisk {
    /// True when a third party could move, burn or freeze tickets after they
    /// were sold, or veto their transfer.
    pub fn is_forbidden(&self) -> bool {
        self.permanent_transfer_delegate
            || self.permanent_burn_delegate
            || self.permanent_freeze_delegate
            || self.lifecycle_adapter
    }
}

/// The fields of `AssetV1` the escrow relies on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoreAsset {
    pub owner: Pubkey,
    pub update_authority: UpdateAuthority,
    /// Asset-level plugins (collection-level ones live on the collection).
    pub plugins: PluginRisk,
}

impl CoreAsset {
    /// The collection this asset belongs to, if any.
    pub fn collection(&self) -> Option<Pubkey> {
        match self.update_authority {
            UpdateAuthority::Collection(c) => Some(c),
            _ => None,
        }
    }
}

/// The fields of `CollectionV1` the escrow relies on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoreCollection {
    pub update_authority: Pubkey,
    pub num_minted: u32,
    pub current_size: u32,
    /// Collection-level plugins (they apply to every asset of the collection).
    pub plugins: PluginRisk,
}

/// Bounds-checked little-endian borsh reader.
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let out = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(out)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    }

    fn u64(&mut self) -> Option<u64> {
        self.take(8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
    }

    fn pubkey(&mut self) -> Option<Pubkey> {
        self.take(32)
            .map(|b| Pubkey::new_from_array(b.try_into().unwrap()))
    }

    /// borsh `String`: u32 length + UTF-8 bytes.
    fn string(&mut self) -> Option<&'a str> {
        let len = self.u32()? as usize;
        core::str::from_utf8(self.take(len)?).ok()
    }

    /// borsh `Option<u64>`.
    fn option_u64(&mut self) -> Option<Option<u64>> {
        match self.u8()? {
            0 => Some(None),
            1 => Some(Some(self.u64()?)),
            _ => None,
        }
    }

    /// mpl-core `PluginAuthority`: `None | Owner | UpdateAuthority | Address(Pubkey)`.
    fn skip_plugin_authority(&mut self) -> Option<()> {
        match self.u8()? {
            0..=2 => Some(()),
            3 => self.pubkey().map(|_| ()),
            _ => None,
        }
    }
}

/// Scan the plugin section that starts at `base_len` (right after the base
/// `AssetV1` / `CollectionV1`). An account without plugins ends exactly at
/// `base_len`. Returns `None` on any structural violation.
///
/// ```text
/// PluginHeaderV1   { key: u8 = 3, plugin_registry_offset: u64 }
/// PluginRegistryV1 { key: u8 = 4, registry: Vec<RegistryRecord>,
///                    external_registry: Vec<ExternalRegistryRecord> }
/// RegistryRecord         { plugin_type: u8, authority: PluginAuthority, offset: u64 }
/// ExternalRegistryRecord { plugin_type: u8, authority: PluginAuthority,
///                          lifecycle_checks: Option<Vec<(u8, u32)>>, offset: u64,
///                          data_offset: Option<u64>, data_len: Option<u64> }
/// ```
pub fn scan_plugins(data: &[u8], base_len: usize) -> Option<PluginRisk> {
    let mut risk = PluginRisk::default();
    if data.len() == base_len {
        return Some(risk);
    }
    let mut h = Reader::new(data);
    h.pos = base_len;
    if h.u8()? != KEY_PLUGIN_HEADER_V1 {
        return None;
    }
    let registry_offset = usize::try_from(h.u64()?).ok()?;
    if registry_offset < h.pos {
        return None;
    }
    let mut r = Reader::new(data);
    r.pos = registry_offset;
    if r.u8()? != KEY_PLUGIN_REGISTRY_V1 {
        return None;
    }
    for _ in 0..r.u32()? {
        match r.u8()? {
            PLUGIN_PERMANENT_TRANSFER_DELEGATE => risk.permanent_transfer_delegate = true,
            PLUGIN_PERMANENT_BURN_DELEGATE => risk.permanent_burn_delegate = true,
            PLUGIN_PERMANENT_FREEZE_DELEGATE => risk.permanent_freeze_delegate = true,
            _ => {}
        }
        r.skip_plugin_authority()?;
        r.u64()?;
    }
    for _ in 0..r.u32()? {
        let adapter_type = r.u8()?;
        r.skip_plugin_authority()?;
        let checks = match r.u8()? {
            0 => 0,
            1 => {
                let n = r.u32()?;
                // (HookableLifecycleEvent u8, ExternalCheckResult { flags: u32 })
                r.take(usize::try_from(n).ok()?.checked_mul(5)?)?;
                n
            }
            _ => return None,
        };
        r.u64()?;
        r.option_u64()?;
        r.option_u64()?;
        if checks > 0
            || matches!(
                adapter_type,
                EXTERNAL_LIFECYCLE_HOOK | EXTERNAL_ORACLE | EXTERNAL_LINKED_LIFECYCLE_HOOK
            )
        {
            risk.lifecycle_adapter = true;
        }
    }
    Some(risk)
}

/// Parse an `AssetV1` account (base section + plugin registry). Returns `None`
/// on any structural violation (wrong key byte, unknown enum tag, truncated
/// data, invalid UTF-8, malformed plugin header/registry).
pub fn parse_asset(data: &[u8]) -> Option<CoreAsset> {
    let mut r = Reader::new(data);
    if r.u8()? != KEY_ASSET_V1 {
        return None;
    }
    let owner = r.pubkey()?;
    let update_authority = match r.u8()? {
        0 => UpdateAuthority::None,
        1 => UpdateAuthority::Address(r.pubkey()?),
        2 => UpdateAuthority::Collection(r.pubkey()?),
        _ => return None,
    };
    let _name = r.string()?;
    let _uri = r.string()?;
    let _seq = r.option_u64()?;
    let plugins = scan_plugins(data, r.pos)?;
    Some(CoreAsset {
        owner,
        update_authority,
        plugins,
    })
}

/// Parse a `CollectionV1` account (base section + plugin registry).
pub fn parse_collection(data: &[u8]) -> Option<CoreCollection> {
    let mut r = Reader::new(data);
    if r.u8()? != KEY_COLLECTION_V1 {
        return None;
    }
    let update_authority = r.pubkey()?;
    let _name = r.string()?;
    let _uri = r.string()?;
    let num_minted = r.u32()?;
    let current_size = r.u32()?;
    let plugins = scan_plugins(data, r.pos)?;
    Some(CoreCollection {
        update_authority,
        num_minted,
        current_size,
        plugins,
    })
}

/// Load and validate an mpl-core asset account (owner program + layout).
pub fn load_asset(info: &AccountInfo) -> Result<CoreAsset> {
    require_keys_eq!(*info.owner, MPL_CORE_ID, EscrowError::InvalidAsset);
    let data = info.try_borrow_data()?;
    parse_asset(&data).ok_or_else(|| error!(EscrowError::InvalidAsset))
}

/// Load and validate an mpl-core collection account (owner program + layout).
pub fn load_collection(info: &AccountInfo) -> Result<CoreCollection> {
    require_keys_eq!(*info.owner, MPL_CORE_ID, EscrowError::InvalidCollection);
    let data = info.try_borrow_data()?;
    parse_collection(&data).ok_or_else(|| error!(EscrowError::InvalidCollection))
}

/// Accounts of an mpl-core `TransferV1` CPI.
pub struct TransferV1Accounts<'a, 'info> {
    pub asset: &'a AccountInfo<'info>,
    pub collection: &'a AccountInfo<'info>,
    pub payer: &'a AccountInfo<'info>,
    pub authority: &'a AccountInfo<'info>,
    pub new_owner: &'a AccountInfo<'info>,
    pub system_program: &'a AccountInfo<'info>,
    pub mpl_core_program: &'a AccountInfo<'info>,
}

/// Build the raw `TransferV1` instruction.
///
/// Account order (mpl-core): asset (w), collection (r), payer (w,s),
/// authority (s), new_owner (r), system_program (r), log_wrapper (r, absent →
/// mpl-core program id). Data: `[14, 0]` (discriminator, `compression_proof: None`).
pub fn transfer_v1_ix(
    asset: Pubkey,
    collection: Pubkey,
    payer: Pubkey,
    authority: Pubkey,
    new_owner: Pubkey,
    system_program: Pubkey,
) -> Instruction {
    Instruction {
        program_id: MPL_CORE_ID,
        accounts: vec![
            AccountMeta::new(asset, false),
            AccountMeta::new_readonly(collection, false),
            AccountMeta::new(payer, true),
            AccountMeta::new_readonly(authority, true),
            AccountMeta::new_readonly(new_owner, false),
            AccountMeta::new_readonly(system_program, false),
            AccountMeta::new_readonly(MPL_CORE_ID, false),
        ],
        data: vec![TRANSFER_V1_DISCRIMINATOR, 0],
    }
}

/// Invoke mpl-core `TransferV1`. `signer_seeds` is empty when `authority` is a
/// transaction signer, or the Sale PDA seeds when the PDA is the authority.
pub fn cpi_transfer_v1(accts: TransferV1Accounts<'_, '_>, signer_seeds: &[&[&[u8]]]) -> Result<()> {
    require_keys_eq!(*accts.mpl_core_program.key, MPL_CORE_ID);
    let ix = transfer_v1_ix(
        accts.asset.key(),
        accts.collection.key(),
        accts.payer.key(),
        accts.authority.key(),
        accts.new_owner.key(),
        accts.system_program.key(),
    );
    invoke_signed(
        &ix,
        &[
            accts.asset.clone(),
            accts.collection.clone(),
            accts.payer.clone(),
            accts.authority.clone(),
            accts.new_owner.clone(),
            accts.system_program.clone(),
            accts.mpl_core_program.clone(),
        ],
        signer_seeds,
    )
    .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn borsh_str(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&(s.len() as u32).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }

    fn asset_bytes(owner: Pubkey, ua_tag: u8, ua: Option<Pubkey>, seq: Option<u64>) -> Vec<u8> {
        let mut d = vec![KEY_ASSET_V1];
        d.extend_from_slice(owner.as_ref());
        d.push(ua_tag);
        if let Some(ua) = ua {
            d.extend_from_slice(ua.as_ref());
        }
        borsh_str(&mut d, "Ticket #1");
        borsh_str(&mut d, "https://example.com/1.json");
        match seq {
            None => d.push(0),
            Some(s) => {
                d.push(1);
                d.extend_from_slice(&s.to_le_bytes());
            }
        }
        d
    }

    /// Append a plugin section: header, opaque plugin data, registry with
    /// `records` = (plugin_type, authority_tag) and `external` =
    /// (adapter_type, lifecycle check count).
    fn with_plugins(mut d: Vec<u8>, records: &[(u8, u8)], external: &[(u8, u32)]) -> Vec<u8> {
        let header_at = d.len();
        d.push(KEY_PLUGIN_HEADER_V1);
        d.extend_from_slice(&0u64.to_le_bytes()); // patched below
        d.extend_from_slice(&[0xAA; 13]); // plugin payloads (opaque here)
        let registry_at = d.len() as u64;
        d[header_at + 1..header_at + 9].copy_from_slice(&registry_at.to_le_bytes());
        d.push(KEY_PLUGIN_REGISTRY_V1);
        d.extend_from_slice(&(records.len() as u32).to_le_bytes());
        for &(ty, auth) in records {
            d.push(ty);
            d.push(auth);
            if auth == 3 {
                d.extend_from_slice(&[1; 32]);
            }
            d.extend_from_slice(&(header_at as u64 + 9).to_le_bytes());
        }
        d.extend_from_slice(&(external.len() as u32).to_le_bytes());
        for &(ty, checks) in external {
            d.push(ty);
            d.push(2); // UpdateAuthority
            if checks == 0 {
                d.push(0);
            } else {
                d.push(1);
                d.extend_from_slice(&checks.to_le_bytes());
                for i in 0..checks {
                    d.push(i as u8);
                    d.extend_from_slice(&1u32.to_le_bytes());
                }
            }
            d.extend_from_slice(&7u64.to_le_bytes());
            d.extend_from_slice(&[1, 9, 0, 0, 0, 0, 0, 0, 0, 0]); // data_offset: Some(9), data_len: None
        }
        d
    }

    #[test]
    fn parses_asset_in_collection() {
        let owner = Pubkey::new_from_array([7; 32]);
        let coll = Pubkey::new_from_array([9; 32]);
        let d = asset_bytes(owner, 2, Some(coll), Some(3));
        let a = parse_asset(&d).unwrap();
        assert_eq!(a.owner, owner);
        assert_eq!(a.collection(), Some(coll));
        assert_eq!(a.plugins, PluginRisk::default());
    }

    #[test]
    fn harmless_plugins_are_accepted() {
        let owner = Pubkey::new_from_array([7; 32]);
        let coll = Pubkey::new_from_array([9; 32]);
        // Royalties, FreezeDelegate (owner-managed), Attributes, Address authority,
        // AppData external adapter without lifecycle checks.
        let d = with_plugins(asset_bytes(owner, 2, Some(coll), None), &[(0, 2), (1, 1), (6, 3)], &[(2, 0)]);
        let a = parse_asset(&d).unwrap();
        assert!(!a.plugins.is_forbidden(), "{:?}", a.plugins);
    }

    #[test]
    fn detects_every_forbidden_plugin() {
        let owner = Pubkey::new_from_array([7; 32]);
        let base = || asset_bytes(owner, 0, None, None);
        let risk = |records: &[(u8, u8)], ext: &[(u8, u32)]| parse_asset(&with_plugins(base(), records, ext)).unwrap().plugins;
        assert!(risk(&[(PLUGIN_PERMANENT_TRANSFER_DELEGATE, 2)], &[]).permanent_transfer_delegate);
        assert!(risk(&[(0, 2), (PLUGIN_PERMANENT_BURN_DELEGATE, 3)], &[]).permanent_burn_delegate);
        assert!(risk(&[(PLUGIN_PERMANENT_FREEZE_DELEGATE, 2)], &[]).permanent_freeze_delegate);
        assert!(risk(&[], &[(EXTERNAL_ORACLE, 1)]).lifecycle_adapter);
        assert!(risk(&[], &[(EXTERNAL_LIFECYCLE_HOOK, 0)]).lifecycle_adapter);
        assert!(risk(&[], &[(EXTERNAL_LINKED_LIFECYCLE_HOOK, 2)]).lifecycle_adapter);
        // Unknown adapter type, but it registers lifecycle checks.
        assert!(risk(&[], &[(42, 1)]).lifecycle_adapter);
        for r in [
            risk(&[(PLUGIN_PERMANENT_TRANSFER_DELEGATE, 2)], &[]),
            risk(&[], &[(EXTERNAL_ORACLE, 1)]),
        ] {
            assert!(r.is_forbidden());
        }

        // Same for collections.
        let ua = Pubkey::new_from_array([5; 32]);
        let mut c = vec![KEY_COLLECTION_V1];
        c.extend_from_slice(ua.as_ref());
        borsh_str(&mut c, "c");
        borsh_str(&mut c, "u");
        c.extend_from_slice(&[0; 8]);
        assert!(!parse_collection(&c).unwrap().plugins.is_forbidden());
        let c = with_plugins(c, &[(PLUGIN_PERMANENT_BURN_DELEGATE, 2)], &[]);
        assert!(parse_collection(&c).unwrap().plugins.permanent_burn_delegate);
    }

    #[test]
    fn rejects_malformed_plugin_sections() {
        let owner = Pubkey::new_from_array([7; 32]);
        let base = asset_bytes(owner, 0, None, None);
        let good = with_plugins(base.clone(), &[(0, 3)], &[(EXTERNAL_ORACLE, 2)]);
        assert!(parse_asset(&good).is_some());
        // Every truncation of the plugin section is rejected (the base alone is fine).
        for n in base.len() + 1..good.len() {
            assert!(parse_asset(&good[..n]).is_none(), "prefix {n}");
        }
        // Garbage after the base is not a plugin header.
        let mut junk = base.clone();
        junk.extend_from_slice(&[0xAA; 40]);
        assert!(parse_asset(&junk).is_none());
        // Registry offset pointing back into the base / out of bounds.
        let mut back = good.clone();
        back[base.len() + 1..base.len() + 9].copy_from_slice(&1u64.to_le_bytes());
        assert!(parse_asset(&back).is_none());
        let mut oob = good.clone();
        oob[base.len() + 1..base.len() + 9].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(parse_asset(&oob).is_none());
        // Unknown authority tag.
        let mut bad_auth = with_plugins(base.clone(), &[(0, 2)], &[]);
        let at = bad_auth.len() - 4 /* ext len */ - 8 /* offset */ - 1;
        bad_auth[at] = 9;
        assert!(parse_asset(&bad_auth).is_none());
        // Huge lifecycle-check count must not overflow / panic.
        let mut huge = with_plugins(base, &[], &[(EXTERNAL_ORACLE, 1)]);
        let n = huge.len();
        let at = n - 10 - 8 - 5 - 4;
        huge[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_asset(&huge).is_none());
    }

    #[test]
    fn parses_asset_without_update_authority() {
        let owner = Pubkey::new_from_array([7; 32]);
        let a = parse_asset(&asset_bytes(owner, 0, None, None)).unwrap();
        assert_eq!(a.update_authority, UpdateAuthority::None);
        assert_eq!(a.collection(), None);
    }

    #[test]
    fn rejects_malformed_assets() {
        let owner = Pubkey::new_from_array([7; 32]);
        let good = asset_bytes(owner, 1, Some(owner), None);
        assert!(parse_asset(&good).is_some());
        // every strict prefix is truncated
        for n in 0..good.len() {
            assert!(parse_asset(&good[..n]).is_none(), "prefix {n}");
        }
        let mut wrong_key = good.clone();
        wrong_key[0] = KEY_COLLECTION_V1;
        assert!(parse_asset(&wrong_key).is_none());
        let mut bad_tag = good.clone();
        bad_tag[33] = 3;
        assert!(parse_asset(&bad_tag).is_none());
        // huge string length must not panic / overflow
        let mut huge = good[..66].to_vec();
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_asset(&huge).is_none());
    }

    #[test]
    fn parses_and_rejects_collections() {
        let ua = Pubkey::new_from_array([5; 32]);
        let mut d = vec![KEY_COLLECTION_V1];
        d.extend_from_slice(ua.as_ref());
        borsh_str(&mut d, "World Cup");
        borsh_str(&mut d, "https://example.com/c.json");
        d.extend_from_slice(&10u32.to_le_bytes());
        d.extend_from_slice(&4u32.to_le_bytes());
        let c = parse_collection(&d).unwrap();
        assert_eq!(c.update_authority, ua);
        assert_eq!((c.num_minted, c.current_size), (10, 4));
        assert!(parse_collection(&d[..d.len() - 1]).is_none());
        let mut wrong_key = d.clone();
        wrong_key[0] = KEY_ASSET_V1;
        assert!(parse_collection(&wrong_key).is_none());
    }

    #[test]
    fn transfer_ix_encoding() {
        let k = |b| Pubkey::new_from_array([b; 32]);
        let ix = transfer_v1_ix(k(1), k(2), k(3), k(4), k(5), k(6));
        assert_eq!(ix.program_id, MPL_CORE_ID);
        assert_eq!(ix.data, vec![14, 0]);
        let flags: Vec<_> = ix
            .accounts
            .iter()
            .map(|m| (m.pubkey, m.is_writable, m.is_signer))
            .collect();
        assert_eq!(
            flags,
            vec![
                (k(1), true, false),
                (k(2), false, false),
                (k(3), true, true),
                (k(4), false, true),
                (k(5), false, false),
                (k(6), false, false),
                (MPL_CORE_ID, false, false),
            ]
        );
    }
}
