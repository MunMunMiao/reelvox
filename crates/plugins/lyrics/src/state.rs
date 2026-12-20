//! Per-tab lyrics state, the write-first + tap-sync editor draft, and the plugin's dirty-tab store.
//!
//! [`LiveLyricsTabState`] and [`TrackLyricsTabState`] travel with their tabs in
//! `TabRecord.state` and hold only the subject (`track_id`, `mode` on track tabs) plus
//! display configuration; switching a font size or an alignment never remounts the view.
//! [`LyricsDraft`] is the runtime editing buffer supporting seamless switching between
//! **`1 · 写词`** (`EditorStep::Write`) and **`2 · 打轴`** (`EditorStep::Sync`). Dirty flags
//! live in a [`TabStore`] so `PluginEntry::has_unsaved_changes` can answer while unmounted.

// The test-support module re-exports the public state vocabulary; state structs and
// `LyricsDraft` stay crate-internal. Outside those builds every `pub` item here is
// unreachable, which is intended.
#![cfg_attr(
    not(any(test, feature = "test-support")),
    expect(
        unreachable_pub,
        reason = "State types are re-exported only by the plugin's test-support module"
    )
)]

use gpui_kit::{App, Rems, SharedString};
use rv_core::{LrcTimestampPrecision, LyricsSettings};
use rv_media::lyrics::{
    LoadedLyrics, LrcDocument, LyricsKind, bake_offset_ms, format_lrc_with_precision,
    format_plain_text, has_valid_timestamps, parse_lyrics, sort_lines_by_time,
};
use rv_plugin_api::PluginHost;
use rv_plugin_api::tab_store::{existing_tab_store, tab_store};
use rv_ui_kit::theme::metrics;
use serde::{Deserialize, Serialize};

/// The plugin id shared by menus, events, and the settings row.
pub const LYRICS_PLUGIN: &str = "lyrics";
/// Lower bound of the per-tab preview offset.
pub(crate) const MIN_OFFSET_MS: i32 = -5000;
/// Upper bound of the per-tab preview offset.
pub(crate) const MAX_OFFSET_MS: i32 = 5000;
/// Step of the tap-sync timestamp nudge (`±0.10s`).
pub(crate) const TAP_NUDGE_MS: i64 = 100;
/// Step of the `•••` overflow menu global timing offset (`±0.5s`).
pub(crate) const OFFSET_MENU_STEP_MS: i32 = 500;

/// Whether the tab reads lyrics or edits one track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LyricsMode {
    #[default]
    View,
    Edit,
}

/// Active step in the continuous Write-First + Tap-Sync editor (`1 · 写词` vs `2 · 打轴`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EditorStep {
    #[default]
    Write,
    Sync,
}

/// Legacy subtab enum retained for `test_support` callers.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncedEditorSubTab {
    #[default]
    Tap,
    Raw,
}

/// Viewer type scale, chosen per tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LyricsFontSize {
    Sm,
    #[default]
    Md,
    Lg,
    Xl,
}

impl LyricsFontSize {
    /// Every choice in display order.
    #[cfg(any(test, feature = "test-support"))]
    pub const ALL: [Self; 4] = [Self::Sm, Self::Md, Self::Lg, Self::Xl];
    /// Three-step choices exposed in the `•••` overflow menu (`小 / 标准 / 大`).
    pub const MENU_CHOICES: [Self; 3] = [Self::Sm, Self::Md, Self::Lg];

    /// Primary lyric line size, as a rem token.
    pub fn primary_px(self) -> Rems {
        match self {
            Self::Sm => metrics::FONT_SIZE_SM,
            Self::Md => metrics::FONT_SIZE_LG,
            Self::Lg => metrics::FONT_SIZE_XL,
            Self::Xl => metrics::FONT_SIZE_2XL,
        }
    }

    /// Translation line size, as a rem token.
    pub fn secondary_px(self) -> Rems {
        match self {
            Self::Sm => metrics::FONT_SIZE_2XS,
            Self::Md => metrics::FONT_SIZE_SM,
            Self::Lg => metrics::FONT_SIZE_MD,
            Self::Xl => metrics::FONT_SIZE_LG,
        }
    }

    /// Catalog key for this step's label.
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Sm => "lyrics.config.fontSm",
            Self::Md => "lyrics.config.fontMd",
            Self::Lg => "lyrics.config.fontLg",
            Self::Xl => "lyrics.config.fontXl",
        }
    }
}

/// Text alignment of the viewer body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LyricsAlign {
    #[default]
    Center,
    Left,
}

/// Per-tab display settings persisted in `TabRecord.state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LyricsConfig {
    pub font_size: LyricsFontSize,
    pub align: LyricsAlign,
    pub show_bilingual: bool,
    pub show_timestamps: bool,
    pub auto_scroll: bool,
    pub offset_ms: i32,
}

impl Default for LyricsConfig {
    fn default() -> Self {
        Self {
            font_size: LyricsFontSize::Md,
            align: LyricsAlign::Center,
            show_bilingual: true,
            show_timestamps: false,
            auto_scroll: true,
            offset_ms: 0,
        }
    }
}

impl LyricsConfig {
    /// Clamps the preview offset to the supported range.
    pub fn sanitized(mut self) -> Self {
        self.offset_ms = self.offset_ms.clamp(MIN_OFFSET_MS, MAX_OFFSET_MS);
        self
    }
}

/// Persisted state of the playback-following live lyrics tab.
#[cfg_attr(
    not(any(test, feature = "test-support")),
    expect(
        unreachable_pub,
        reason = "Re-exported by the plugin's test-support module"
    )
)]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LiveLyricsTabState {
    pub config: LyricsConfig,
}

impl LiveLyricsTabState {
    /// Clamps configuration.
    pub(crate) fn normalized(mut self) -> Self {
        self.config = self.config.sanitized();
        self
    }
}

/// Persisted state of one track-bound lyrics viewer/editor tab.
#[cfg_attr(
    not(any(test, feature = "test-support")),
    expect(
        unreachable_pub,
        reason = "Re-exported by the plugin's test-support module"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrackLyricsTabState {
    pub track_id: i64,
    pub mode: LyricsMode,
    pub config: LyricsConfig,
}

impl Default for TrackLyricsTabState {
    fn default() -> Self {
        Self {
            track_id: 0,
            mode: LyricsMode::View,
            config: LyricsConfig::default(),
        }
    }
}

impl TrackLyricsTabState {
    /// Decodes a tab record, falling back to `run_id` (`"track:<id>"`) when `trackId` is absent.
    pub(crate) fn from_record(record: &rv_core::TabRecord) -> Self {
        let mut state: Self = rv_plugin_api::decode_state(&record.state);
        if state.track_id <= 0
            && let Some(track_id) = parse_track_run_id(&record.run_id)
        {
            state.track_id = track_id;
        }
        state.normalized()
    }

    /// Clamps configuration.
    pub(crate) fn normalized(mut self) -> Self {
        self.config = self.config.sanitized();
        self
    }
}

pub(crate) fn track_run_id(track_id: i64) -> String {
    format!("track:{track_id}")
}

pub(crate) fn parse_track_run_id(run_id: &str) -> Option<i64> {
    run_id
        .strip_prefix("track:")
        .and_then(|rest| rest.parse::<i64>().ok())
        .filter(|&id| id > 0)
}

/// Collapses excessive blank lines while preserving single stanza breaks and LRC prefixes.
pub(crate) fn clean_excess_blank_lines(raw: &str) -> String {
    let mut out_lines: Vec<&str> = Vec::new();
    let mut prev_blank = true;
    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches([' ', '\t', '\r']);
        if line.trim().is_empty() {
            if !prev_blank {
                out_lines.push("");
                prev_blank = true;
            }
        } else {
            out_lines.push(line);
            prev_blank = false;
        }
    }
    while out_lines.last().is_some_and(|last| last.is_empty()) {
        out_lines.pop();
    }
    out_lines.join("\n")
}

/// The editor's single continuous in-memory document shared by `1 · 写词` and `2 · 打轴`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LyricsDraft {
    pub kind: LyricsKind,
    pub original_kind: LyricsKind,
    pub original_text: String,
    pub text: String,
    pub doc: LrcDocument,
    pub selected_line: usize,
    pub precision: LrcTimestampPrecision,
}

impl LyricsDraft {
    /// Starts from the loaded document, or an empty write-first draft when the track has none.
    pub(crate) fn from_loaded(
        loaded: Option<&LoadedLyrics>,
        precision: LrcTimestampPrecision,
    ) -> Self {
        let (kind, text) = loaded.map_or((LyricsKind::Unsynced, String::new()), |lyrics| {
            (lyrics.kind, lyrics.text.clone())
        });
        Self {
            kind,
            original_kind: kind,
            doc: parse_lyrics(&text),
            original_text: text.clone(),
            text,
            selected_line: 0,
            precision,
        }
    }

    /// Initial step when entering edit mode: `2 · 打轴` for existing synced LRC, `1 · 写词` otherwise.
    pub(crate) fn default_step(&self) -> EditorStep {
        if self.kind == LyricsKind::Synced && !self.doc.lines.is_empty() {
            EditorStep::Sync
        } else {
            EditorStep::Write
        }
    }

    /// Updates timestamp formatting precision when `AppSettings.lyrics` reloads.
    pub(crate) fn set_precision(&mut self, precision: LrcTimestampPrecision) {
        self.precision = precision;
    }

    /// Whether any line in the document currently carries a timestamp.
    pub(crate) fn has_any_timestamps(&self) -> bool {
        self.doc.lines.iter().any(|line| line.time_ms.is_some())
    }

    /// Whether the draft differs from what was loaded in either mode or text.
    pub(crate) fn is_dirty(&self) -> bool {
        self.kind != self.original_kind || self.text != self.original_text
    }

    /// Replaces the raw source text (from `1 · 写词`), re-parses the document, and infers kind.
    pub(crate) fn set_raw_text(&mut self, next: String) {
        self.kind = if next.trim().is_empty() {
            self.original_kind
        } else if has_valid_timestamps(&next) {
            LyricsKind::Synced
        } else {
            LyricsKind::Unsynced
        };
        self.text = next;
        self.doc = parse_lyrics(&self.text);
        self.clamp_selected();
    }

    /// Collapses redundant blank lines in `1 · 写词` while preserving existing timestamps.
    pub(crate) fn clean_blank_lines(&mut self) -> bool {
        let cleaned = clean_excess_blank_lines(&self.text);
        if cleaned == self.text {
            return false;
        }
        self.set_raw_text(cleaned);
        true
    }

    /// Rewrites [`Self::text`] from the current document in the active mode and precision.
    pub(crate) fn sync_text_from_doc(&mut self) {
        self.text = match self.kind {
            LyricsKind::Synced => format_lrc_with_precision(&self.doc, self.precision),
            LyricsKind::Unsynced => format_plain_text(&self.doc),
        };
    }

    /// Switches the document kind explicitly, dropping or keeping timestamps as required.
    #[cfg(test)]
    pub(crate) fn switch_kind(&mut self, next: LyricsKind) {
        if self.kind == next {
            return;
        }
        if next == LyricsKind::Unsynced {
            rv_media::lyrics::strip_timestamps(&mut self.doc);
        }
        self.kind = next;
        self.sync_text_from_doc();
        self.clamp_selected();
    }

    /// Stamps the selected line with `time_ms.max(0)`, switches to `Synced`, and advances to next line.
    pub(crate) fn tap_current_line(&mut self, time_ms: i64) -> bool {
        let Some(line) = self.doc.lines.get_mut(self.selected_line) else {
            return false;
        };
        line.time_ms = Some(time_ms.max(0));
        self.kind = LyricsKind::Synced;
        if self.selected_line + 1 < self.doc.lines.len() {
            self.selected_line += 1;
        }
        self.sync_text_from_doc();
        true
    }

    /// `Backspace` in `2 · 打轴`: clears the current stamp and steps back to the previous line
    /// (if the current line is untimed right after a `Space` advance, steps back and clears the
    /// just-stamped previous line).
    pub(crate) fn backspace_stamp_and_step_back(&mut self) -> bool {
        if self.doc.lines.is_empty() {
            return false;
        }
        self.clamp_selected();
        let current_had_time = self.doc.lines[self.selected_line].time_ms.take().is_some();
        let stepped = if current_had_time {
            self.selected_line = self.selected_line.saturating_sub(1);
            true
        } else if self.selected_line > 0 {
            self.selected_line -= 1;
            self.doc.lines[self.selected_line].time_ms = None;
            true
        } else {
            false
        };
        if current_had_time || stepped {
            self.kind = if self.has_any_timestamps() {
                LyricsKind::Synced
            } else {
                LyricsKind::Unsynced
            };
            self.sync_text_from_doc();
            true
        } else {
            false
        }
    }

    /// Updates a single line's lyric text in-place without losing any line's timestamp.
    pub(crate) fn update_line_text(&mut self, index: usize, next_text: String) -> bool {
        let Some(line) = self.doc.lines.get_mut(index) else {
            return false;
        };
        if line.text == next_text {
            return false;
        }
        line.text = next_text;
        self.kind = if self.has_any_timestamps() {
            LyricsKind::Synced
        } else {
            LyricsKind::Unsynced
        };
        self.sync_text_from_doc();
        true
    }

    /// Shifts a timed line by `delta_ms`, clamping the result at zero.
    pub(crate) fn nudge_selected_ms(&mut self, delta_ms: i64) -> bool {
        let Some(line) = self.doc.lines.get_mut(self.selected_line) else {
            return false;
        };
        let Some(time_ms) = line.time_ms else {
            return false;
        };
        line.time_ms = Some(time_ms.saturating_add(delta_ms).max(0));
        self.kind = LyricsKind::Synced;
        self.sync_text_from_doc();
        true
    }

    /// Removes the selected line's timestamp without moving selection.
    #[cfg(test)]
    pub(crate) fn clear_selected_time(&mut self) -> bool {
        let Some(line) = self.doc.lines.get_mut(self.selected_line) else {
            return false;
        };
        let changed = line.time_ms.take().is_some();
        if changed {
            self.kind = if self.has_any_timestamps() {
                LyricsKind::Synced
            } else {
                LyricsKind::Unsynced
            };
            self.sync_text_from_doc();
        }
        changed
    }

    /// Folds the document's `[offset:]` plus the preview offset into every timestamp.
    pub(crate) fn bake_offset(&mut self, preview_offset_ms: i64) -> bool {
        let changed = self.doc.offset_ms != 0 || preview_offset_ms != 0;
        bake_offset_ms(&mut self.doc, preview_offset_ms);
        self.sync_text_from_doc();
        changed
    }

    /// Re-orders timed lines ascending, keeping untimed lines last.
    pub(crate) fn sort_by_time(&mut self) {
        sort_lines_by_time(&mut self.doc);
        self.sync_text_from_doc();
        self.clamp_selected();
    }

    /// Drops every edit and returns to the loaded document.
    pub(crate) fn reset_to_original(&mut self) {
        self.kind = self.original_kind;
        self.text = self.original_text.clone();
        self.doc = parse_lyrics(&self.text);
        self.clamp_selected();
    }

    fn clamp_selected(&mut self) {
        self.selected_line = if self.doc.lines.is_empty() {
            0
        } else {
            self.selected_line.min(self.doc.lines.len() - 1)
        };
    }
}

/// Outcome of completing an in-flight persisted-settings write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SettingsWriteOutcome {
    /// Next queued write to flush immediately, if the user edited again mid-flight.
    pub next_write: Option<(u64, LyricsSettings)>,
    /// Whether this view's effective settings changed (for example due to server normalization).
    pub changed: bool,
    /// Whether `HostEvent::PluginSettingsChanged` should be broadcast to sibling views.
    pub broadcast: bool,
}

/// Outcome of a failed persisted-settings write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SettingsWriteErrorOutcome {
    /// Newer queued write to attempt before surfacing an error or rolling back.
    pub next_write: Option<(u64, LyricsSettings)>,
    /// Whether the failure belonged to the latest requested value and rolled back to `confirmed`.
    pub rolled_back: bool,
    /// Whether rolling back changed the visible `current()` value.
    pub changed: bool,
}

/// Coordinates async SQLite reads and single-flight coalesced writes for [`LyricsSettings`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LyricsSettingsSync {
    current: LyricsSettings,
    confirmed: LyricsSettings,
    generation: u64,
    write_active: bool,
    pending_write: Option<LyricsSettings>,
}

impl LyricsSettingsSync {
    /// The optimistic settings currently displayed and applied by the view.
    pub(crate) const fn current(&self) -> LyricsSettings {
        self.current
    }

    /// Starts an async load unless a local write is already in flight.
    pub(crate) fn begin_read(&mut self) -> Option<u64> {
        if self.write_active {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        Some(self.generation)
    }

    /// Applies an async load result if its generation is still current and no write started.
    /// Returns `true` when `current()` changed.
    pub(crate) fn finish_read(&mut self, generation: u64, loaded: LyricsSettings) -> bool {
        if generation != self.generation || self.write_active {
            return false;
        }
        self.confirmed = loaded;
        let changed = self.current != loaded;
        self.current = loaded;
        changed
    }

    /// Records an optimistic local change and returns `(generation, settings)` if a new write
    /// should be dispatched now, or `None` if coalesced behind an active write (or unchanged).
    pub(crate) fn enqueue_write(&mut self, next: LyricsSettings) -> Option<(u64, LyricsSettings)> {
        if next == self.current {
            return None;
        }
        self.current = next;
        self.generation = self.generation.wrapping_add(1);
        if self.write_active {
            self.pending_write = Some(next);
            None
        } else {
            self.write_active = true;
            Some((self.generation, next))
        }
    }

    /// Completes a successful write and drains any newer coalesced value.
    pub(crate) fn finish_write_ok(
        &mut self,
        generation: u64,
        persisted: LyricsSettings,
    ) -> SettingsWriteOutcome {
        self.confirmed = persisted;
        if let Some(next) = self.pending_write.take()
            && next != persisted
        {
            return SettingsWriteOutcome {
                next_write: Some((self.generation, next)),
                changed: false,
                broadcast: true,
            };
        }
        self.write_active = false;
        let changed = if generation == self.generation {
            let changed = self.current != persisted;
            self.current = persisted;
            changed
        } else {
            false
        };
        SettingsWriteOutcome {
            next_write: None,
            changed,
            broadcast: true,
        }
    }

    /// Completes a failed write: flushes a newer queued write if present, otherwise rolls back
    /// to the last confirmed value.
    pub(crate) fn finish_write_err(&mut self, generation: u64) -> SettingsWriteErrorOutcome {
        if let Some(next) = self.pending_write.take() {
            return SettingsWriteErrorOutcome {
                next_write: Some((self.generation, next)),
                rolled_back: false,
                changed: false,
            };
        }
        self.write_active = false;
        if generation == self.generation {
            let changed = self.current != self.confirmed;
            self.current = self.confirmed;
            SettingsWriteErrorOutcome {
                next_write: None,
                rolled_back: true,
                changed,
            }
        } else {
            SettingsWriteErrorOutcome {
                next_write: None,
                rolled_back: false,
                changed: false,
            }
        }
    }
}

/// Marker so this plugin owns its own `TabStore` global.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct LyricsDirty(bool);

/// Records the tab's unsaved marker and asks the host to re-check the quit guard.
pub(crate) fn set_tab_dirty(tab_id: &SharedString, dirty: bool, host: &PluginHost, cx: &mut App) {
    let store = tab_store::<LyricsDirty>(host, cx);
    let key = tab_id.clone();
    store.update(cx, |store, cx| {
        if dirty {
            store.entries.insert(key, LyricsDirty(true));
        } else {
            store.entries.remove(&key);
        }
        cx.notify();
    });
    host.services().drafts_changed(cx);
}

/// Whether the tab currently holds unsaved lyrics draft data.
pub(crate) fn is_tab_dirty(tab_id: &str, cx: &App) -> bool {
    existing_tab_store::<LyricsDirty>(cx)
        .and_then(|store| store.read(cx).entries.get(tab_id).copied())
        .is_some_and(|dirty| dirty.0)
}

/// Forgets the tab's unsaved marker.
pub(crate) fn clear_tab_dirty(tab_id: &str, cx: &mut App) {
    let Some(store) = existing_tab_store::<LyricsDirty>(cx) else {
        return;
    };
    store.update(cx, |store, cx| {
        if store.entries.remove(tab_id).is_some() {
            cx.notify();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_core::{LrcFileEncoding, LyricsReadSource, LyricsSaveTarget};
    use rv_media::lyrics::LyricsSourceKind;

    fn loaded(kind: LyricsKind, text: &str) -> LoadedLyrics {
        LoadedLyrics {
            source: LyricsSourceKind::Embedded,
            kind,
            tag_label: "SYLT".into(),
            text: text.into(),
        }
    }

    #[test]
    fn config_sanitized_clamps_the_preview_offset() {
        let config = LyricsConfig {
            offset_ms: 99_999,
            ..LyricsConfig::default()
        }
        .sanitized();
        assert_eq!(config.offset_ms, MAX_OFFSET_MS);

        let config = LyricsConfig {
            offset_ms: -99_999,
            ..LyricsConfig::default()
        }
        .sanitized();
        assert_eq!(config.offset_ms, MIN_OFFSET_MS);

        assert_eq!(LyricsConfig::default().offset_ms, 0);
        assert_eq!(LyricsConfig::default().font_size, LyricsFontSize::Md);
        assert_eq!(LyricsConfig::default().align, LyricsAlign::Center);
    }

    #[test]
    fn live_and_track_tab_states_round_trip_camel_case_json_and_recover_track_id() {
        let live = LiveLyricsTabState {
            config: LyricsConfig {
                font_size: LyricsFontSize::Xl,
                offset_ms: 99_999,
                ..LyricsConfig::default()
            },
        };
        let live_json = serde_json::to_string(&live).expect("serialize live state");
        assert!(live_json.contains("\"fontSize\":\"xl\""));
        let parsed_live: LiveLyricsTabState =
            serde_json::from_str(&live_json).expect("deserialize live state");
        assert_eq!(parsed_live, live);
        assert_eq!(parsed_live.normalized().config.offset_ms, MAX_OFFSET_MS);
        assert_eq!(
            serde_json::from_str::<LiveLyricsTabState>("{}").expect("empty live state"),
            LiveLyricsTabState::default()
        );

        let track = TrackLyricsTabState {
            track_id: 42,
            mode: LyricsMode::Edit,
            config: LyricsConfig {
                font_size: LyricsFontSize::Lg,
                align: LyricsAlign::Left,
                show_bilingual: false,
                show_timestamps: true,
                auto_scroll: false,
                offset_ms: -300,
            },
        };
        let json = serde_json::to_string(&track).expect("serialize track state");
        assert!(json.contains("\"trackId\":42"));
        assert!(json.contains("\"mode\":\"edit\""));
        assert!(json.contains("\"fontSize\":\"lg\""));
        assert!(json.contains("\"align\":\"left\""));
        assert!(json.contains("\"offsetMs\":-300"));
        let parsed: TrackLyricsTabState =
            serde_json::from_str(&json).expect("deserialize track state");
        assert_eq!(parsed, track);

        let record = rv_core::TabRecord {
            id: "tab-1".to_owned(),
            plugin: crate::LYRICS_TRACK_ENTRY.to_owned(),
            run_id: track_run_id(7),
            title: None,
            state: serde_json::json!({ "mode": "edit", "config": { "offsetMs": -99_999 } }),
        };
        let decoded = TrackLyricsTabState::from_record(&record);
        assert_eq!(decoded.track_id, 7);
        assert_eq!(decoded.mode, LyricsMode::Edit);
        assert_eq!(decoded.config.offset_ms, MIN_OFFSET_MS);
        assert_eq!(parse_track_run_id("track:0"), None);
        assert_eq!(parse_track_run_id("track:-3"), None);
        assert_eq!(parse_track_run_id("live"), None);
        assert_eq!(parse_track_run_id("track:42"), Some(42));
    }

    #[test]
    fn font_sizes_project_the_type_scale() {
        assert_eq!(LyricsFontSize::Sm.primary_px(), metrics::FONT_SIZE_SM);
        assert_eq!(LyricsFontSize::Md.primary_px(), metrics::FONT_SIZE_LG);
        assert_eq!(LyricsFontSize::Lg.primary_px(), metrics::FONT_SIZE_XL);
        assert_eq!(LyricsFontSize::Xl.primary_px(), metrics::FONT_SIZE_2XL);
        assert_eq!(LyricsFontSize::Sm.secondary_px(), metrics::FONT_SIZE_2XS);
        assert_eq!(LyricsFontSize::Md.secondary_px(), metrics::FONT_SIZE_SM);
        assert_eq!(LyricsFontSize::Lg.secondary_px(), metrics::FONT_SIZE_MD);
        assert_eq!(LyricsFontSize::Xl.secondary_px(), metrics::FONT_SIZE_LG);
        assert_eq!(LyricsFontSize::ALL.len(), 4);
        assert_eq!(LyricsFontSize::MENU_CHOICES.len(), 3);
        assert_eq!(LyricsFontSize::Md.label_key(), "lyrics.config.fontMd");
    }

    #[test]
    fn write_first_draft_supports_scratch_writing_cleaning_tap_backspace_and_inline_edit() {
        let mut draft = LyricsDraft::from_loaded(None, LrcTimestampPrecision::TwoDigits);
        assert_eq!(draft.default_step(), EditorStep::Write);
        assert_eq!(draft.kind, LyricsKind::Unsynced);
        assert!(!draft.is_dirty());

        draft.set_raw_text("\n\nFirst typo  \n\n\n\nSecond line\n\n".into());
        assert_eq!(draft.kind, LyricsKind::Unsynced);
        assert!(draft.is_dirty());
        assert!(draft.clean_blank_lines());
        assert_eq!(draft.text, "First typo\n\nSecond line");

        // Enter tap-sync and stamp line 0: advances to line 1 and switches to Synced.
        assert!(draft.tap_current_line(1_250));
        assert_eq!(draft.kind, LyricsKind::Synced);
        assert_eq!(draft.doc.lines[0].time_ms, Some(1_250));
        assert_eq!(draft.selected_line, 1);

        // Backspace right after Space steps back to line 0 and clears its stamp.
        assert!(draft.backspace_stamp_and_step_back());
        assert_eq!(draft.selected_line, 0);
        assert_eq!(draft.doc.lines[0].time_ms, None);
        assert_eq!(draft.kind, LyricsKind::Unsynced);

        // Stamp lines 0, 1 (blank stanza separator), and 2, then fix line 0 typo inline.
        assert!(draft.tap_current_line(1_500));
        assert!(draft.tap_current_line(2_500));
        assert!(draft.tap_current_line(4_250));
        assert!(draft.update_line_text(0, "First fixed".into()));
        assert_eq!(draft.doc.lines[0].time_ms, Some(1_500));
        assert_eq!(draft.doc.lines[2].time_ms, Some(4_250));
        assert!(draft.text.contains("[00:01.50]First fixed"));
        assert!(draft.text.contains("[00:04.25]Second line"));
    }

    #[test]
    fn switch_kind_and_three_digit_precision_format_lrc() {
        let lyrics = loaded(LyricsKind::Synced, "[00:01.00]A\n[00:02.00]B");
        let mut draft = LyricsDraft::from_loaded(Some(&lyrics), LrcTimestampPrecision::ThreeDigits);
        assert_eq!(draft.default_step(), EditorStep::Sync);
        assert!(draft.nudge_selected_ms(105));
        assert!(draft.text.contains("[00:01.105]A"));

        draft.switch_kind(LyricsKind::Unsynced);
        assert_eq!(draft.kind, LyricsKind::Unsynced);
        assert_eq!(draft.text, "A\nB");
    }

    #[test]
    fn tap_nudge_clear_bake_and_sort_update_the_document() {
        let lyrics = loaded(LyricsKind::Synced, "[00:05.00]B\n[00:01.00]A");
        let mut draft = LyricsDraft::from_loaded(Some(&lyrics), LrcTimestampPrecision::TwoDigits);

        assert!(draft.tap_current_line(1_500));
        assert_eq!(draft.doc.lines[0].time_ms, Some(1_500));
        assert_eq!(draft.selected_line, 1);

        assert!(draft.nudge_selected_ms(-100));
        assert_eq!(draft.doc.lines[1].time_ms, Some(4_900));
        assert!(draft.nudge_selected_ms(-9_000));
        assert_eq!(draft.doc.lines[1].time_ms, Some(0));

        assert!(draft.clear_selected_time());
        assert_eq!(draft.doc.lines[1].time_ms, None);
        assert!(!draft.clear_selected_time());

        draft.reset_to_original();
        assert!(!draft.is_dirty());
        draft.sort_by_time();
        assert_eq!(draft.doc.lines[0].text, "A");

        let offset_lyrics = loaded(LyricsKind::Synced, "[offset:+500]\n[00:01.00]A");
        let mut offset_draft =
            LyricsDraft::from_loaded(Some(&offset_lyrics), LrcTimestampPrecision::TwoDigits);
        assert!(offset_draft.bake_offset(0));
        assert_eq!(offset_draft.doc.offset_ms, 0);
        assert_eq!(offset_draft.doc.lines[0].time_ms, Some(500));
    }

    #[test]
    fn settings_sync_discards_stale_read_and_coalesces_writes() {
        let mut sync = LyricsSettingsSync::default();
        let read_gen = sync.begin_read().expect("initial read starts");

        let a = LyricsSettings {
            read_source: LyricsReadSource::ExternalLrcOnly,
            save_target: LyricsSaveTarget::EmbeddedOnly,
            lrc_encoding: LrcFileEncoding::Utf8WithBom,
            timestamp_precision: LrcTimestampPrecision::ThreeDigits,
        };
        let b = LyricsSettings {
            read_source: LyricsReadSource::LrcFirstThenEmbedded,
            save_target: LyricsSaveTarget::EmbeddedAndLrc,
            lrc_encoding: LrcFileEncoding::Utf8NoBom,
            timestamp_precision: LrcTimestampPrecision::TwoDigits,
        };
        let (gen_a, payload_a) = sync.enqueue_write(a).expect("write dispatches");
        assert_eq!(payload_a, a);
        assert_eq!(sync.begin_read(), None);
        assert!(!sync.finish_read(read_gen, b));
        assert_eq!(sync.current(), a);

        assert_eq!(sync.enqueue_write(b), None, "B queues behind active A");
        let err_a = sync.finish_write_err(gen_a);
        assert!(!err_a.rolled_back);
        let (gen_b, payload_b) = err_a.next_write.expect("B flushes after A fails");
        assert_eq!(payload_b, b);
        let ok_b = sync.finish_write_ok(gen_b, b);
        assert!(ok_b.broadcast);
        assert_eq!(sync.current(), b);

        let (gen_c, _) = sync.enqueue_write(a).expect("C runs");
        let err_c = sync.finish_write_err(gen_c);
        assert!(err_c.rolled_back);
        assert!(err_c.changed);
        assert_eq!(sync.current(), b);
    }
}
