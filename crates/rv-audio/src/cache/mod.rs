//! Cover and playback file caches.
//!
//! [`CoverCache`] keeps extracted cover art: versions are full 64-hex [`cover_hash`] digests
//! (`rv_core::hash`), matching the hash the scanner stores in the library. [`PlaybackCache`] keeps
//! FFmpeg-decoded PCM of CUE slices and transcoded tracks. Neither holds a mutex while doing
//! filesystem, TagLib or FFmpeg work.

use std::fs;
use std::io;
use std::path::Path;

use thiserror::Error;

pub use rv_core::hash::cover_hash;

mod cover;
mod playback;

pub use cover::{
    CachedCoverFile, CachedCoverResult, CoverArtCache, CoverCache, CoverCacheStatus,
    CoverCacheTelemetry, DEFAULT_COVER_CACHE_MAX_BYTES, DEFAULT_COVER_CACHE_MAX_ENTRIES,
    SharedCachedCover, find_disc_folder_artwork,
};
pub(crate) use cover::{
    GLOBAL_COVER_CACHE_DEDUPED, GLOBAL_COVER_CACHE_EVICTIONS, GLOBAL_COVER_CACHE_HITS,
    GLOBAL_COVER_CACHE_MISSES,
};
pub use playback::PlaybackCache;
pub(crate) use playback::{DecodedPcm, PcmCacheFill};

/// Failures while reading, writing, or interpreting cache entries.
#[derive(Debug, Error)]
pub enum AudioCacheError {
    #[error("audio cache i/o: {0}")]
    Io(#[from] io::Error),
    #[error("taglib metadata error: {0}")]
    Metadata(String),
    #[error("invalid cache metadata: {0}")]
    InvalidMetadata(String),
}

fn cache_directory_exists(path: &Path) -> Result<bool, AudioCacheError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Audio cache must be a real directory",
        )
        .into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}
