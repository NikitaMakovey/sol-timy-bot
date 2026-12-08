//! Base58 public-key helpers. The indexer keeps keys as base58 strings end to
//! end (that is what RPC JSON, Postgres and the webhook use), and only converts
//! to raw bytes at the edges (Core account parsing, event decoding, memcmp).

/// Returns true when `s` is a base58 string decoding to exactly 32 bytes.
pub fn is_valid(s: &str) -> bool {
    !s.is_empty() && s.len() <= 44 && decode(s).is_some()
}

/// Decodes a base58 public key into 32 bytes.
pub fn decode(s: &str) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    match bs58::decode(s).onto(&mut out) {
        Ok(32) => Some(out),
        _ => None,
    }
}

/// Encodes 32 bytes as a base58 public key.
pub fn encode(bytes: &[u8; 32]) -> String {
    bs58::encode(bytes).into_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_validation() {
        let k = "8M89GNxqsGKevFWS1CfwsGgcq3iQnon28yKzajYRz8UV";
        assert!(is_valid(k));
        assert_eq!(encode(&decode(k).unwrap()), k);
        assert!(is_valid("11111111111111111111111111111111"));
        assert!(!is_valid(""));
        assert!(!is_valid("not-base58-0OIl"));
        // 64-byte signature is not a pubkey
        assert!(!is_valid("2ssgiTDpV67qifAqG2LuskEeVFUJdjtrPF3JdMaby6Uz3MPodW8XYEapuzxP1AS7U5oBG6VpRgnZeRT3XY5CmRg4"));
    }
}
