//! Lyrics engine behind narrow `AppService` methods (decision #30).
//!
//! The plugin never touches `rv-media` handles directly: reads, saves and the `"plugin.lyrics"`
//! settings row all flow through these methods.

use std::future::Future;

use rv_core::{LibraryChangeReason, RpcErrorPayload};
use rv_media::lyrics::{
    LyricsKind, LyricsPluginSettings, LyricsSaveTarget, SaveLyricsResult, TrackLyricsSnapshot,
};

use crate::error::internal_error;
use crate::service::AppService;

pub(crate) const LYRICS_SETTINGS_KEY: &str = "plugin.lyrics";

/// Runs `future` to completion from a blocking caller. A scoped thread avoids "cannot start a
/// runtime from within a runtime" when the caller still has an ambient Tokio context.
fn block_on<F>(future: F) -> F::Output
where
    F: Future + Send,
    F::Output: Send,
{
    let run = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("lyrics blocking runtime")
            .block_on(future)
    };
    match tokio::runtime::Handle::try_current() {
        Ok(_) => {
            std::thread::scope(|scope| scope.spawn(run).join().expect("lyrics blocking thread"))
        }
        Err(_) => run(),
    }
}

impl AppService {
    /// The plugin's global read/save settings; defaults when absent or undecodable.
    pub fn get_lyrics_settings(&self) -> Result<LyricsPluginSettings, RpcErrorPayload> {
        let raw = self
            .repo()
            .get_setting(LYRICS_SETTINGS_KEY)
            .map_err(|error| error.to_rpc_payload())?;
        Ok(raw
            .and_then(|json| serde_json::from_str::<LyricsPluginSettings>(&json).ok())
            .unwrap_or_default())
    }

    /// Persists the plugin's global read/save settings.
    pub fn set_lyrics_settings(
        &self,
        settings: LyricsPluginSettings,
    ) -> Result<LyricsPluginSettings, RpcErrorPayload> {
        let json = serde_json::to_string(&settings).map_err(|error| {
            internal_error(format!("Failed to encode lyrics settings: {error}"))
        })?;
        self.repo()
            .set_setting(LYRICS_SETTINGS_KEY, &json)
            .map_err(|error| error.to_rpc_payload())?;
        Ok(settings)
    }

    /// Reads a track's embedded tags and its sidecar `.lrc`.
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

    /// Plans and applies one track's lyrics write, then tells every subscriber the library
    /// changed — embedded tags, sidecar `.lrc` and CUE tracks alike.
    pub async fn save_track_lyrics(
        &self,
        track_id: i64,
        kind: LyricsKind,
        raw_text: String,
        save_target: LyricsSaveTarget,
    ) -> Result<SaveLyricsResult, RpcErrorPayload> {
        let result = rv_media::lyrics::save_track_lyrics_with_taglib(
            self.db(),
            self.data_dir(),
            track_id,
            kind,
            &raw_text,
            save_target,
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
        save_target: LyricsSaveTarget,
    ) -> Result<SaveLyricsResult, RpcErrorPayload> {
        block_on(self.save_track_lyrics(track_id, kind, raw_text, save_target))
    }
}
