//! Lyrics engine behind narrow `AppService` methods (decision #30).
//!
//! Global lyrics preferences live in [`rv_core::AppSettings::lyrics`] (`SettingsKey::Lyrics`),
//! and track lyrics reads/writes honor those preferences (`read_source`, `save_target`,
//! `lrc_encoding`, and `timestamp_precision`) without exposing `rv-media` handles.

use std::future::Future;

use rv_core::{
    LibraryChangeReason, LyricsReadSource, LyricsSaveTarget, LyricsSettings, RpcErrorPayload,
    SettingsPatch,
};
use rv_media::lyrics::{
    LoadedLyrics, LyricsKind, LyricsWritePlan, SaveLyricsResult, TrackLyricsSnapshot,
};

use crate::error::internal_error;
use crate::service::AppService;

/// Resolved active lyrics for a track selected according to [`LyricsSettings::read_source`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTrackLyrics {
    pub snapshot: TrackLyricsSnapshot,
    pub active: Option<LoadedLyrics>,
    pub selected_from_sidecar: bool,
    pub active_synced_lrc: Option<String>,
    pub active_plain_text: Option<String>,
}

/// Runs `future` to completion from a blocking caller. A scoped thread avoids "cannot start a
/// runtime from within a runtime" when the caller still has an ambient Tokio context.
pub(crate) fn block_on<F, T>(future: F) -> Result<T, RpcErrorPayload>
where
    F: Future<Output = Result<T, RpcErrorPayload>> + Send,
    T: Send,
{
    let run = || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| {
                internal_error(format!("Failed to build blocking runtime: {error}"))
            })?;
        runtime.block_on(future)
    };
    match tokio::runtime::Handle::try_current() {
        Ok(_) => std::thread::scope(|scope| {
            scope
                .spawn(run)
                .join()
                .map_err(|_| internal_error("Blocking worker thread panicked"))?
        }),
        Err(_) => run(),
    }
}

fn non_empty_loaded(entry: Option<&LoadedLyrics>) -> Option<LoadedLyrics> {
    entry
        .filter(|loaded| !loaded.text.trim().is_empty())
        .cloned()
}

fn resolve_from_snapshot(
    snapshot: TrackLyricsSnapshot,
    settings: &LyricsSettings,
) -> ResolvedTrackLyrics {
    let embedded = non_empty_loaded(snapshot.embedded.as_ref());
    let sidecar = non_empty_loaded(snapshot.sidecar.as_ref());
    let (active, selected_from_sidecar) = match settings.read_source {
        LyricsReadSource::EmbeddedFirstThenLrc => match embedded {
            Some(emb) => (Some(emb), false),
            None => {
                let from_sidecar = sidecar.is_some();
                (sidecar, from_sidecar)
            }
        },
        LyricsReadSource::LrcFirstThenEmbedded => match sidecar {
            Some(side) => (Some(side), true),
            None => (embedded, false),
        },
        LyricsReadSource::EmbeddedOnly => (embedded, false),
        LyricsReadSource::ExternalLrcOnly => {
            let from_sidecar = sidecar.is_some();
            (sidecar, from_sidecar)
        }
    };
    let active_synced_lrc = active
        .as_ref()
        .filter(|loaded| loaded.kind == LyricsKind::Synced)
        .map(|loaded| loaded.text.clone());
    let active_plain_text = active
        .as_ref()
        .filter(|loaded| loaded.kind != LyricsKind::Synced)
        .map(|loaded| loaded.text.clone());

    ResolvedTrackLyrics {
        snapshot,
        active,
        selected_from_sidecar,
        active_synced_lrc,
        active_plain_text,
    }
}

impl AppService {
    /// Returns the persisted global [`LyricsSettings`] from `AppSettings.lyrics`.
    pub fn get_lyrics_settings(&self) -> Result<LyricsSettings, RpcErrorPayload> {
        Ok(self.get_settings()?.lyrics)
    }

    /// Persists global [`LyricsSettings`] into `AppSettings.lyrics` and emits `SettingsChanged`.
    pub fn set_lyrics_settings(
        &self,
        settings: LyricsSettings,
    ) -> Result<LyricsSettings, RpcErrorPayload> {
        let snapshot = self.set_settings(SettingsPatch {
            lyrics: Some(Some(settings)),
            ..SettingsPatch::default()
        })?;
        Ok(snapshot.settings.lyrics)
    }

    /// Reads a track's raw embedded tags and sidecar `.lrc` snapshot.
    pub async fn load_track_lyrics(
        &self,
        track_id: i64,
    ) -> Result<TrackLyricsSnapshot, RpcErrorPayload> {
        rv_media::lyrics::load_track_lyrics_with_taglib(self.db(), track_id, self.taglib_executor())
            .await
            .map_err(|error| error.to_rpc_payload())
    }

    /// Blocking form of [`Self::load_track_lyrics`].
    pub fn load_track_lyrics_blocking(
        &self,
        track_id: i64,
    ) -> Result<TrackLyricsSnapshot, RpcErrorPayload> {
        block_on(self.load_track_lyrics(track_id))
    }

    /// Reads and resolves a track's active lyrics according to `AppSettings.lyrics`
    /// (`read_priority` across embedded synced/unsynced tags and sidecar `.lrc`).
    pub async fn read_track_lyrics(
        &self,
        track_id: i64,
    ) -> Result<ResolvedTrackLyrics, RpcErrorPayload> {
        let settings = self.get_lyrics_settings()?;
        let snapshot = self.load_track_lyrics(track_id).await?;
        Ok(resolve_from_snapshot(snapshot, &settings))
    }

    /// Blocking form of [`Self::read_track_lyrics`].
    pub fn read_track_lyrics_blocking(
        &self,
        track_id: i64,
    ) -> Result<ResolvedTrackLyrics, RpcErrorPayload> {
        block_on(self.read_track_lyrics(track_id))
    }

    /// Plans a track's lyrics write using `AppSettings.lyrics` (with optional `save_target` override)
    /// without mutating disk or database state.
    pub async fn plan_track_lyrics_write(
        &self,
        track_id: i64,
        kind: LyricsKind,
        raw_text: String,
        save_target_override: Option<LyricsSaveTarget>,
    ) -> Result<LyricsWritePlan, RpcErrorPayload> {
        let mut settings = self.get_lyrics_settings()?;
        if let Some(target) = save_target_override {
            settings.save_target = target;
        }
        let snapshot = self.load_track_lyrics(track_id).await?;
        Ok(rv_media::lyrics::plan_lyrics_write_with_settings(
            &snapshot, kind, &raw_text, &settings,
        ))
    }

    /// Applies one track's lyrics write honoring `AppSettings.lyrics` (`save_target` unless
    /// overridden, `lrc_encoding`, and `timestamp_precision`), then emits `LibraryChanged(Edit)`.
    pub async fn save_track_lyrics(
        &self,
        track_id: i64,
        kind: LyricsKind,
        raw_text: String,
        save_target_override: Option<LyricsSaveTarget>,
    ) -> Result<SaveLyricsResult, RpcErrorPayload> {
        let mut settings = self.get_lyrics_settings()?;
        if let Some(target) = save_target_override {
            settings.save_target = target;
        }
        let result = rv_media::lyrics::save_track_lyrics_with_settings_and_taglib(
            self.db(),
            self.data_dir(),
            track_id,
            kind,
            &raw_text,
            &settings,
            self.taglib_executor(),
        )
        .await
        .map_err(|error| error.to_rpc_payload())?;
        self.library_changed(LibraryChangeReason::Edit, vec![track_id]);
        Ok(result)
    }

    /// Blocking form of [`Self::save_track_lyrics`].
    pub fn save_track_lyrics_blocking(
        &self,
        track_id: i64,
        kind: LyricsKind,
        raw_text: String,
        save_target_override: Option<LyricsSaveTarget>,
    ) -> Result<SaveLyricsResult, RpcErrorPayload> {
        block_on(self.save_track_lyrics(track_id, kind, raw_text, save_target_override))
    }
}
