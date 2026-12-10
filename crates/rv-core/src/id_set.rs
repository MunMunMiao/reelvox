//! Hashing and de-duplication for `i64` track and worklist ids.
//!
//! Ids are already unique integers, so a SplitMix finalizer spreads them well enough and
//! avoids SipHash on every row-index, selection and membership probe.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

/// SplitMix64 finalizer for `i64` keys. Other byte input falls back to a multiplicative mix.
#[derive(Debug, Default, Clone, Copy)]
pub struct FastI64Hasher(u64);

impl Hasher for FastI64Hasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut hash = self.0;
        for &byte in bytes {
            hash = hash.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ u64::from(byte);
        }
        self.0 = hash;
    }

    #[inline]
    fn write_i64(&mut self, value: i64) {
        let mut x = (value as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        x ^= x >> 30;
        x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x ^= x >> 27;
        self.0 = x;
    }

    #[inline]
    fn write_u64(&mut self, value: u64) {
        self.write_i64(value as i64);
    }
}

/// [`FastI64Hasher`] as a `BuildHasher`.
pub type FastI64BuildHasher = BuildHasherDefault<FastI64Hasher>;
/// Set of track (or worklist) ids.
pub type I64Set = HashSet<i64, FastI64BuildHasher>;
/// Map keyed by track (or worklist) id.
pub type I64Map<V> = HashMap<i64, V, FastI64BuildHasher>;

pub fn i64_set_with_capacity(capacity: usize) -> I64Set {
    HashSet::with_capacity_and_hasher(capacity, FastI64BuildHasher::default())
}

pub fn i64_map_with_capacity<V>(capacity: usize) -> I64Map<V> {
    HashMap::with_capacity_and_hasher(capacity, FastI64BuildHasher::default())
}

/// `ids` without repeats, first occurrence first. O(n).
pub fn dedup_ids(ids: &[i64]) -> Vec<i64> {
    let mut seen = i64_set_with_capacity(ids.len());
    ids.iter().copied().filter(|id| seen.insert(*id)).collect()
}

/// Canonical `"tracks:<sorted,deduped-csv>"` runtime ID for positive track IDs, or `None` when empty.
pub fn canonical_tracks_run_id(ids: &[i64]) -> Option<String> {
    use std::fmt::Write as _;

    let mut normalized: Vec<i64> = ids.iter().copied().filter(|&id| id > 0).collect();
    if normalized.is_empty() {
        return None;
    }
    normalized.sort_unstable();
    normalized.dedup();
    let mut out = String::from("tracks:");
    for (index, id) in normalized.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        let _ = write!(out, "{id}");
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_ids_spread_and_sets_behave_like_std() {
        let mut set = i64_set_with_capacity(4);
        for id in [-3_i64, 0, 1, 65_536, i64::MAX] {
            assert!(set.insert(id));
        }
        assert!(!set.insert(1));
        assert!(set.contains(&65_536));
        let hash = |value: i64| {
            let mut hasher = FastI64Hasher::default();
            hasher.write_i64(value);
            hasher.finish()
        };
        assert_ne!(hash(1), hash(2));
        assert_ne!(hash(0), hash(1 << 32));
    }

    #[test]
    fn dedup_ids_keeps_first_occurrences_in_order() {
        assert_eq!(dedup_ids(&[]), Vec::<i64>::new());
        assert_eq!(dedup_ids(&[3, 1, 3, 2, 1, -4, 2]), [3, 1, 2, -4]);
        let long: Vec<i64> = (0..200).chain((0..200).rev()).collect();
        assert_eq!(dedup_ids(&long), (0..200).collect::<Vec<_>>());
    }

    #[test]
    fn canonical_tracks_run_id_filters_sorts_and_dedups() {
        assert_eq!(canonical_tracks_run_id(&[]), None);
        assert_eq!(canonical_tracks_run_id(&[0, -5]), None);
        assert_eq!(canonical_tracks_run_id(&[42]), Some("tracks:42".to_owned()));
        assert_eq!(
            canonical_tracks_run_id(&[9, 0, 3, 9, -2, 7]),
            Some("tracks:3,7,9".to_owned())
        );
    }
}
