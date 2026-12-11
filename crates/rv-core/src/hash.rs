//! The one definition of the library's content hashes.
//!
//! Track identity (`rv-db`), stored `cover_hash` columns (`rv-media` scans) and cover-cache
//! versions (`rv-audio`) all hash with these functions, so a cover hashed during a scan matches
//! the version the cover cache serves for it. The digest is plain 32-byte BLAKE3 (no key, no
//! derive-key context); [`cover_hash`] is its 64-character lowercase hex form.

/// 32-byte BLAKE3 digest of `input`.
pub fn blake3(input: &[u8]) -> [u8; 32] {
    digest(input)
}

/// BLAKE3 digest of the concatenation of `parts`, without building the concatenation.
pub fn blake3_parts(parts: &[&[u8]]) -> [u8; 32] {
    digest_parts(parts)
}

/// 32-byte BLAKE3 digest of a slice of `i64` values encoded in little-endian order.
pub fn blake3_i64_slice(values: &[i64]) -> [u8; 32] {
    digest_i64_slice(values)
}

/// Lowercase hexadecimal form of `bytes`.
pub fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push(HEX[(byte >> 4) as usize] as char);
        hex.push(HEX[(byte & 0x0f) as usize] as char);
    }
    hex
}

/// 64-character lowercase hex BLAKE3 of a cover image's bytes.
pub fn cover_hash(bytes: &[u8]) -> String {
    to_hex(&blake3(bytes))
}

fn digest(input: &[u8]) -> [u8; 32] {
    *::blake3::hash(input).as_bytes()
}

fn digest_parts(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = ::blake3::Hasher::new();
    for part in parts {
        hasher.update(part);
    }
    *hasher.finalize().as_bytes()
}

fn digest_i64_slice(values: &[i64]) -> [u8; 32] {
    let mut hasher = ::blake3::Hasher::new();
    let mut buf = [0_u8; 4096];
    for chunk in values.chunks(512) {
        let bytes = &mut buf[..chunk.len() * 8];
        for (slot, &val) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(chunk) {
            *slot = val.to_le_bytes();
        }
        hasher.update(bytes);
    }
    *hasher.finalize().as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The vectors the hand-rolled BLAKE3 in `rv-audio` was checked against before this module
    /// replaced it; equal digests keep every stored `cover_hash` and cover-cache version valid.
    #[test]
    fn blake3_matches_known_vectors() {
        let hex = |input: &[u8]| to_hex(&blake3(input));
        assert_eq!(
            hex(b""),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
        assert_eq!(
            hex(b"abc"),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
        assert_eq!(
            hex(&[b'a'; 1024]),
            "5a1c9e5d85d9898297037e8e24f69bb0e604a84c91c3b3ef4784a374812900d9"
        );
        assert_eq!(
            hex(&[b'a'; 1025]),
            "c59d2e12583df14d951e757a42f1734d355c8c5b1db6b6a33ab2bfabeed40c7d"
        );
        let long: Vec<u8> = (0..5).flat_map(|_| 0u8..=255).collect();
        assert_eq!(
            hex(&long),
            "7586fa21246e8e17b384b8fe78948d916880e5ce4a80d030f45504952a69e050"
        );
        let cover = cover_hash(b"abc");
        assert_eq!(cover, hex(b"abc"));
        assert_eq!(cover.len(), 64);
        assert!(
            cover
                .chars()
                .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase())
        );
    }

    #[test]
    fn parts_hash_their_concatenation() {
        let whole = blake3(b"album\0artist");
        assert_eq!(blake3_parts(&[b"album", &[0], b"artist"]), whole);
        assert_eq!(blake3_parts(&[]), blake3(b""));
        assert_eq!(to_hex(&[0x00, 0x0f, 0xa5, 0xff]), "000fa5ff");
    }

    #[test]
    fn blake3_i64_slice_matches_byte_digest_and_preserves_order() {
        let values: Vec<i64> = (-5..600).collect();
        let raw: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(blake3_i64_slice(&values), blake3(&raw));
        assert_eq!(blake3_i64_slice(&[]), blake3(b""));
        assert_ne!(blake3_i64_slice(&[1, 2]), blake3_i64_slice(&[2, 1]));
    }
}
