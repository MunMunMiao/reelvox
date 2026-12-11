//! BLAKE3 identity helpers and catalog-key normalization.

use unicode_normalization::UnicodeNormalization;

pub const ALBUM_KEY_ESCAPE: char = '\u{001e}';
pub const ALBUM_KEY_DELIMITER: char = '\u{001f}';

pub use rv_core::hash::{blake3, cover_hash, to_hex};

pub fn group_id(domain: &str, source: &str) -> String {
    let digest = rv_core::hash::blake3_parts(&[domain.as_bytes(), &[0], source.as_bytes()]);
    to_hex(&digest[..16])
}

fn push_escaped_album_part(out: &mut String, text: &str) {
    if !text.contains([ALBUM_KEY_ESCAPE, ALBUM_KEY_DELIMITER]) {
        out.push_str(text);
        return;
    }
    for ch in text.chars() {
        if ch == ALBUM_KEY_ESCAPE || ch == ALBUM_KEY_DELIMITER {
            out.push(ALBUM_KEY_ESCAPE);
        }
        out.push(ch);
    }
}

pub fn album_key(artist: &str, album: &str) -> String {
    let mut out = String::with_capacity(artist.len() + 1 + album.len());
    push_escaped_album_part(&mut out, artist);
    out.push(ALBUM_KEY_DELIMITER);
    push_escaped_album_part(&mut out, album);
    out
}

pub fn split_album_key(key: &str) -> Option<(String, String)> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for ch in key.chars() {
        if escaped {
            if ch == ALBUM_KEY_ESCAPE || ch == ALBUM_KEY_DELIMITER {
                current.push(ch);
                escaped = false;
            } else {
                return None;
            }
            continue;
        }
        if ch == ALBUM_KEY_ESCAPE {
            escaped = true;
        } else if ch == ALBUM_KEY_DELIMITER {
            parts.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
    }
    if escaped || parts.len() != 1 {
        return None;
    }
    Some((parts.remove(0), current))
}

#[inline]
fn is_ascii_ecmascript_ws(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ')
}

fn fast_lowercase(text: &str) -> String {
    if text.is_ascii() {
        text.to_ascii_lowercase()
    } else {
        text.to_lowercase()
    }
}

pub fn artist_key(raw: &str) -> String {
    if raw.is_ascii() {
        let mut out = String::with_capacity(raw.len());
        let mut pending_space = false;
        for &byte in raw.as_bytes() {
            if is_ascii_ecmascript_ws(byte) {
                if !out.is_empty() {
                    pending_space = true;
                }
            } else {
                if pending_space {
                    out.push(' ');
                    pending_space = false;
                }
                out.push(byte.to_ascii_lowercase() as char);
            }
        }
        return out;
    }
    let nfkc: String = raw.nfkc().collect();
    let folded = nfkc.replace(['\u{00df}', '\u{1e9e}'], "ss").to_lowercase();
    let refolded: String = folded.nfkc().collect();
    let mut out = String::with_capacity(refolded.len());
    for part in refolded
        .split(rv_core::is_ecmascript_whitespace)
        .filter(|part| !part.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogFields {
    pub artist_key: String,
    pub artist_spelling: String,
    pub artist_spelling_fold: String,
    pub album_fold: String,
    pub group_artist_fold: String,
    pub album_key: String,
    pub album_id: String,
    pub artist_id: String,
}

pub fn compute_catalog_fields(
    artist: Option<&str>,
    album: Option<&str>,
    album_artist: Option<&str>,
) -> CatalogFields {
    let raw_artist = artist.unwrap_or("");
    let spelling = raw_artist.trim_matches(rv_core::is_ecmascript_whitespace);
    let (artist_key, artist_spelling_fold, artist_id) = if spelling.is_empty() {
        (String::new(), String::new(), String::new())
    } else {
        let key = artist_key(spelling);
        let id = group_id("artist:v1", &key);
        (key, fast_lowercase(spelling), id)
    };

    let group_artist = album_artist.unwrap_or(raw_artist);
    let album_text = album.unwrap_or("");
    let (album_key, album_fold, album_id) = if album_text.is_empty() {
        (String::new(), String::new(), String::new())
    } else {
        let key = album_key(group_artist, album_text);
        let id = group_id("album:v1", &key);
        (key, fast_lowercase(album_text), id)
    };

    CatalogFields {
        artist_key,
        artist_spelling: spelling.to_owned(),
        artist_spelling_fold,
        album_fold,
        group_artist_fold: fast_lowercase(group_artist),
        album_key,
        album_id,
        artist_id,
    }
}

pub fn trim_separators(root: &str, windows: bool) -> &str {
    let mut end = root.len();
    while end > 0 {
        let ch = root[..end].chars().next_back();
        match ch {
            Some('/') => end -= '/'.len_utf8(),
            Some('\\') if windows => end -= '\\'.len_utf8(),
            _ => break,
        }
    }
    &root[..end]
}

pub fn escape_like(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

pub fn is_below(candidate_path: &str, directory: &str, windows: bool) -> bool {
    let base = trim_separators(directory, windows);
    if candidate_path.len() <= base.len() || !candidate_path.starts_with(base) {
        return false;
    }
    match candidate_path[base.len()..].chars().next() {
        Some('/') => true,
        Some('\\') => windows,
        _ => false,
    }
}

pub fn below_root_patterns(root: &str, windows: bool) -> Vec<String> {
    let base = escape_like(trim_separators(root, windows));
    if windows {
        vec![format!("{base}/%"), format!("{base}\\\\%")]
    } else {
        vec![format!("{base}/%")]
    }
}
