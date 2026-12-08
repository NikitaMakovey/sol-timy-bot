//! Metaplex Core account parsing (borsh, no Anchor discriminator).
//!
//! Layouts verified against `mpl-core` 0.12.1 (`BaseAssetV1`,
//! `BaseCollectionV1`, `Key`, `UpdateAuthority`):
//!
//! ```text
//! AssetV1:      key u8 (=1) | owner [32] | update_authority: u8 tag (0 None, 1 Address, 2 Collection)
//!               + [32] (absent for None) | name String | uri String | seq Option<u64> | plugins…
//! CollectionV1: key u8 (=5) | update_authority [32] | name String | uri String
//!               | num_minted u32 | current_size u32 | plugins…
//! ```

use thiserror::Error;

use crate::pubkey;

pub const KEY_ASSET_V1: u8 = 1;
pub const KEY_COLLECTION_V1: u8 = 5;

/// Byte offset of the `update_authority` tag inside an `AssetV1` account.
pub const ASSET_UPDATE_AUTHORITY_OFFSET: usize = 33;
pub const UA_TAG_NONE: u8 = 0;
pub const UA_TAG_ADDRESS: u8 = 1;
pub const UA_TAG_COLLECTION: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateAuthority {
    None,
    Address(String),
    Collection(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreAsset {
    pub owner: String,
    pub update_authority: UpdateAuthority,
    pub name: String,
    pub uri: String,
    pub seq: Option<u64>,
}

impl CoreAsset {
    pub fn collection(&self) -> Option<&str> {
        match &self.update_authority {
            UpdateAuthority::Collection(c) => Some(c),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreCollection {
    pub update_authority: String,
    pub name: String,
    pub uri: String,
    pub num_minted: u32,
    pub current_size: u32,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CoreParseError {
    #[error("unexpected account key {found} (expected {expected})")]
    WrongKey { expected: u8, found: u8 },
    #[error("account data truncated at offset {0}")]
    Truncated(usize),
    #[error("invalid update authority tag {0}")]
    BadUpdateAuthority(u8),
    #[error("invalid option tag {0}")]
    BadOption(u8),
    #[error("string at offset {0} is not valid utf-8")]
    BadUtf8(usize),
    #[error("empty account data")]
    Empty,
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], CoreParseError> {
        let end = self.pos.checked_add(n).filter(|e| *e <= self.buf.len());
        let end = end.ok_or(CoreParseError::Truncated(self.pos))?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, CoreParseError> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, CoreParseError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }
    fn u64(&mut self) -> Result<u64, CoreParseError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("8 bytes")))
    }
    fn pubkey(&mut self) -> Result<String, CoreParseError> {
        Ok(pubkey::encode(self.take(32)?.try_into().expect("32 bytes")))
    }
    fn string(&mut self) -> Result<String, CoreParseError> {
        let len = self.u32()? as usize;
        let at = self.pos;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| CoreParseError::BadUtf8(at))
    }
}

/// Returns the account's `Key` byte, if any.
pub fn account_key(data: &[u8]) -> Option<u8> {
    data.first().copied()
}

pub fn parse_asset(data: &[u8]) -> Result<CoreAsset, CoreParseError> {
    let mut r = Reader { buf: data, pos: 0 };
    let key = r.u8().map_err(|_| CoreParseError::Empty)?;
    if key != KEY_ASSET_V1 {
        return Err(CoreParseError::WrongKey { expected: KEY_ASSET_V1, found: key });
    }
    let owner = r.pubkey()?;
    let update_authority = match r.u8()? {
        UA_TAG_NONE => UpdateAuthority::None,
        UA_TAG_ADDRESS => UpdateAuthority::Address(r.pubkey()?),
        UA_TAG_COLLECTION => UpdateAuthority::Collection(r.pubkey()?),
        t => return Err(CoreParseError::BadUpdateAuthority(t)),
    };
    let name = r.string()?;
    let uri = r.string()?;
    let seq = match r.u8()? {
        0 => None,
        1 => Some(r.u64()?),
        t => return Err(CoreParseError::BadOption(t)),
    };
    Ok(CoreAsset { owner, update_authority, name, uri, seq })
}

pub fn parse_collection(data: &[u8]) -> Result<CoreCollection, CoreParseError> {
    let mut r = Reader { buf: data, pos: 0 };
    let key = r.u8().map_err(|_| CoreParseError::Empty)?;
    if key != KEY_COLLECTION_V1 {
        return Err(CoreParseError::WrongKey { expected: KEY_COLLECTION_V1, found: key });
    }
    Ok(CoreCollection {
        update_authority: r.pubkey()?,
        name: r.string()?,
        uri: r.string()?,
        num_minted: r.u32()?,
        current_size: r.u32()?,
    })
}

/// `memcmp` filter bytes selecting `AssetV1` accounts whose update authority is
/// `Collection(collection)`: `[2] ++ collection` at offset 33.
pub fn collection_memcmp_bytes(collection: &[u8; 32]) -> Vec<u8> {
    let mut v = Vec::with_capacity(33);
    v.push(UA_TAG_COLLECTION);
    v.extend_from_slice(collection);
    v
}

/// Borsh-encodes an `AssetV1` header (no plugins). Used by tests and the fake
/// chain; mirrors mpl-core's on-chain layout exactly.
pub fn encode_asset(owner: &[u8; 32], ua: &UpdateAuthority, name: &str, uri: &str, seq: Option<u64>) -> Vec<u8> {
    let mut v = vec![KEY_ASSET_V1];
    v.extend_from_slice(owner);
    match ua {
        UpdateAuthority::None => v.push(UA_TAG_NONE),
        UpdateAuthority::Address(a) => {
            v.push(UA_TAG_ADDRESS);
            v.extend_from_slice(&pubkey::decode(a).expect("valid pubkey"));
        }
        UpdateAuthority::Collection(c) => {
            v.push(UA_TAG_COLLECTION);
            v.extend_from_slice(&pubkey::decode(c).expect("valid pubkey"));
        }
    }
    for s in [name, uri] {
        v.extend_from_slice(&(s.len() as u32).to_le_bytes());
        v.extend_from_slice(s.as_bytes());
    }
    match seq {
        None => v.push(0),
        Some(n) => {
            v.push(1);
            v.extend_from_slice(&n.to_le_bytes());
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "EHmXTmLntjssHLpMRN8n3aRbUkKArHLM3Sqp78ehHUAQ";
    const COLL: &str = "Hrg38XcS7wGNGKmCwuGfUXdf7RaxJHFPFsZ2ALfgTgMV";

    /// Hand-assembled AssetV1 bytes, independent of `encode_asset`, followed by
    /// a PluginHeaderV1 (key 3, registry offset) as real assets with plugins have.
    fn handmade_asset() -> Vec<u8> {
        let mut v = vec![1u8];
        v.extend(pubkey::decode(OWNER).unwrap());
        v.push(2);
        v.extend(pubkey::decode(COLL).unwrap());
        v.extend([9, 0, 0, 0]);
        v.extend(b"Ticket #7");
        v.extend([29, 0, 0, 0]);
        v.extend(b"https://example.com/7.json  x");
        v.push(0); // seq None
        v.push(3); // PluginHeaderV1 key
        v.extend(200u64.to_le_bytes());
        v
    }

    #[test]
    fn parses_asset_with_collection_and_trailing_plugins() {
        let a = parse_asset(&handmade_asset()).unwrap();
        assert_eq!(a.owner, OWNER);
        assert_eq!(a.update_authority, UpdateAuthority::Collection(COLL.into()));
        assert_eq!(a.collection(), Some(COLL));
        assert_eq!(a.name, "Ticket #7");
        assert_eq!(a.uri, "https://example.com/7.json  x");
        assert_eq!(a.seq, None);
        // the memcmp filter matches the bytes at offset 33
        let data = handmade_asset();
        let filter = collection_memcmp_bytes(&pubkey::decode(COLL).unwrap());
        assert_eq!(&data[ASSET_UPDATE_AUTHORITY_OFFSET..ASSET_UPDATE_AUTHORITY_OFFSET + 33], &filter[..]);
    }

    #[test]
    fn parses_update_authority_variants_and_seq() {
        let owner = pubkey::decode(OWNER).unwrap();
        let none = encode_asset(&owner, &UpdateAuthority::None, "a", "b", Some(42));
        let a = parse_asset(&none).unwrap();
        assert_eq!(a.update_authority, UpdateAuthority::None);
        assert_eq!(a.seq, Some(42));
        assert_eq!(none.len(), 1 + 32 + 1 + 5 + 5 + 9, "None has no pubkey payload");
        let addr = encode_asset(&owner, &UpdateAuthority::Address(COLL.into()), "", "", None);
        assert_eq!(parse_asset(&addr).unwrap().update_authority, UpdateAuthority::Address(COLL.into()));
        assert_eq!(parse_asset(&addr).unwrap().collection(), None);
    }

    #[test]
    fn rejects_malformed() {
        assert_eq!(parse_asset(&[]), Err(CoreParseError::Empty));
        // burned asset: 1-byte account with Key::Uninitialized
        assert_eq!(parse_asset(&[0]), Err(CoreParseError::WrongKey { expected: 1, found: 0 }));
        let mut d = handmade_asset();
        d[33] = 7;
        assert_eq!(parse_asset(&d), Err(CoreParseError::BadUpdateAuthority(7)));
        let d = handmade_asset();
        assert!(matches!(parse_asset(&d[..50]), Err(CoreParseError::Truncated(_))));
        let mut d = handmade_asset();
        d[71] = 0xff; // inside the name
        assert!(matches!(parse_asset(&d), Err(CoreParseError::BadUtf8(_))));
        // huge string length must not panic / allocate
        let mut d = handmade_asset();
        d[66..70].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(parse_asset(&d), Err(CoreParseError::Truncated(_))));
    }

    #[test]
    fn parses_collection() {
        let mut v = vec![5u8];
        v.extend(pubkey::decode(OWNER).unwrap());
        v.extend([3, 0, 0, 0]);
        v.extend(b"WCP");
        v.extend([2, 0, 0, 0]);
        v.extend(b"u/");
        v.extend(10u32.to_le_bytes());
        v.extend(9u32.to_le_bytes());
        let c = parse_collection(&v).unwrap();
        assert_eq!(c.update_authority, OWNER);
        assert_eq!((c.name.as_str(), c.uri.as_str(), c.num_minted, c.current_size), ("WCP", "u/", 10, 9));
        assert!(matches!(parse_collection(&handmade_asset()), Err(CoreParseError::WrongKey { .. })));
    }
}
