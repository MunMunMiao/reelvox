//! The track-bound lyrics viewer and editor tab (`"lyrics.track"`).
//!
//! Permanently bound to a single `track_id: i64`, handling View mode, Tap-to-Sync and Raw LRC
//! Edit mode, atomic save/import/export, `HostEvent::TabStateChanged` mode switches, and
//! asynchronous `host.set_title` backfill when track metadata finishes loading.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, IntoElement, Render,
    SharedString, Subscription, Window,
};
use rv_media::lyrics::{
    LoadedLyrics, LyricsKind, LyricsWritePlan, decode_lyrics_bytes, format_lrc,
    has_valid_timestamps, plan_lyrics_write,
};
use rv_plugin_api::tasks::{spawn_atomic_write, spawn_blocking};
use rv_plugin_api::{HostEvent, PluginHost, TabVisibility};
use rv_ui_kit::components::ToastTone;
use rv_ui_kit::theme::MonoTheme;

use crate::chrome::{
    HeaderProps, LyricsViewerHost, LyricsViewerState, ensure_playhead_timer, is_narrow,
    load_plugin_settings, load_track, render_header, render_root_shell, render_viewer_body,
    sync_playhead,
};
use crate::state::{
    LYRICS_PLUGIN, LyricsConfig, LyricsDraft, LyricsMode, OFFSET_STEP_MS, SyncedEditorSubTab,
    TrackLyricsTabState, clear_tab_dirty, set_tab_dirty,
};

mod render;

const REWIND_STEP_SECS: f64 = 3.0;

/// Track-bound lyrics viewer and editor view.
pub struct TrackLyricsView {
    viewer: LyricsViewerState,
    state: TrackLyricsTabState,
    saving: bool,
    draft: Option<LyricsDraft>,
    synced_subtab: SyncedEditorSubTab,
    textarea: Entity<TextareaState>,
    text_editing_active: bool,
    tap_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

/// Type alias retained for host/playground callers importing `LyricsView`.
pub type LyricsView = TrackLyricsView;

impl std::fmt::Debug for TrackLyricsView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TrackLyricsView")
            .field("tab_id", &self.viewer.tab_id)
            .field("track_id", &self.state.track_id)
            .finish_non_exhaustive()
    }
}

impl TrackLyricsView {
    /// Build the view for `tab_id`, restoring track state and starting the first load.
    pub fn new(
        tab_id: SharedString,
        host: PluginHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = host
            .services()
            .tab(&tab_id, cx)
            .map(|record| TrackLyricsTabState::from_record(&record))
            .unwrap_or_else(|| host.state::<TrackLyricsTabState>(cx).normalized());
        let track_title = (state.track_id > 0)
            .then_some(state.track_id)
            .and_then(|track_id| host.services().cached_track_title(track_id, cx))
            .unwrap_or_default();
        let viewer = LyricsViewerState::new(tab_id, host.clone(), track_title, cx);
        let textarea = cx.new(|cx| TextareaState::new(window, cx));
        let events = host.services().events(cx);
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe(&events, |view: &mut Self, _, event, cx| {
            view.on_host_event(event, cx);
        }));
        subscriptions.push(cx.subscribe(&textarea, |view, input, event, cx| {
            view.on_textarea_event(&input, event, cx);
        }));
        subscriptions.push(cx.on_release(|view: &mut Self, cx| {
            if view.text_editing_active {
                view.viewer.host.services().note_text_editing(false, cx);
            }
        }));
        let mut view = Self {
            viewer,
            state,
            saving: false,
            draft: None,
            synced_subtab: SyncedEditorSubTab::Tap,
            textarea,
            text_editing_active: false,
            tap_focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        load_plugin_settings(&mut view, cx);
        load_track(&mut view, cx);
        if view.state.mode == LyricsMode::Edit && !view.viewer.loading {
            view.begin_edit_session();
        }
        view
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn playhead_for_test(&self) -> (Option<usize>, bool, bool) {
        self.viewer.playhead_for_test()
    }

    fn effective_track_id(&self) -> Option<i64> {
        (self.state.track_id > 0).then_some(self.state.track_id)
    }

    fn loaded(&self) -> Option<&LoadedLyrics> {
        self.viewer.loaded()
    }

    fn write_plan(&self) -> Option<LyricsWritePlan> {
        let draft = self.draft.as_ref()?;
        let snapshot = self.viewer.snapshot.as_ref()?;
        Some(plan_lyrics_write(
            snapshot,
            draft.kind,
            &draft.text,
            self.viewer.plugin_settings().save_target,
        ))
    }

    fn on_textarea_event(
        &mut self,
        input: &Entity<TextareaState>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Focus => {
                if !self.text_editing_active {
                    self.text_editing_active = true;
                    self.viewer.host.services().note_text_editing(true, cx);
                }
            }
            InputEvent::Blur => self.release_text_editing(cx),
            InputEvent::Change => {
                let text = input.read(cx).value().to_string();
                if self.draft.as_ref().is_some_and(|draft| draft.text == text) {
                    return;
                }
                let changed = if let Some(draft) = &mut self.draft {
                    draft.set_raw_text(text);
                    true
                } else {
                    false
                };
                if changed {
                    self.mark_dirty(cx);
                    cx.notify();
                }
            }
            InputEvent::PressEnter { .. } => {}
        }
    }

    fn release_text_editing(&mut self, cx: &mut Context<Self>) {
        if self.text_editing_active {
            self.text_editing_active = false;
            self.viewer.host.services().note_text_editing(false, cx);
        }
    }

    fn on_host_event(&mut self, event: &HostEvent, cx: &mut Context<Self>) {
        match event {
            HostEvent::PlayerChanged(player) => {
                sync_playhead(self, player, cx);
                cx.notify();
            }
            HostEvent::TabVisibilityChanged { tab_id, visibility }
                if tab_id == &self.viewer.tab_id =>
            {
                self.viewer.visible = *visibility == TabVisibility::Visible;
                if self.viewer.visible {
                    self.viewer.active_line = None;
                    ensure_playhead_timer(self, cx);
                    cx.notify();
                } else {
                    self.viewer.playhead_task = None;
                    self.release_text_editing(cx);
                }
            }
            HostEvent::LibraryChanged { .. } => {
                let clean = self.draft.as_ref().is_none_or(|draft| !draft.is_dirty());
                if self.state.mode == LyricsMode::View || clean {
                    load_track(self, cx);
                }
            }
            HostEvent::PluginSettingsChanged { plugin } if *plugin == LYRICS_PLUGIN => {
                load_plugin_settings(self, cx);
            }
            HostEvent::TabStateChanged { tab_id } if tab_id == &self.viewer.tab_id => {
                self.apply_tab_state_change(cx);
            }
            HostEvent::TabClosed { tab_id } if tab_id == &self.viewer.tab_id => {
                self.release_text_editing(cx);
                clear_tab_dirty(&self.viewer.tab_id, cx);
            }
            _ => {}
        }
    }

    fn apply_tab_state_change(&mut self, cx: &mut Context<Self>) {
        let Some(record) = self.viewer.host.services().tab(&self.viewer.tab_id, cx) else {
            return;
        };
        let mut next = TrackLyricsTabState::from_record(&record);
        if next.track_id <= 0 {
            next.track_id = self.state.track_id;
        }
        if next == self.state {
            return;
        }
        let track_changed = next.track_id != self.state.track_id;
        let mode_changed = next.mode != self.state.mode;
        let config_changed = next.config != self.state.config;
        self.state = next;
        if track_changed {
            self.draft = None;
            clear_tab_dirty(&self.viewer.tab_id, cx);
            self.release_text_editing(cx);
            load_track(self, cx);
        }
        if mode_changed {
            match self.state.mode {
                LyricsMode::Edit => {
                    if !self.viewer.loading {
                        self.begin_edit_session();
                    }
                    clear_tab_dirty(&self.viewer.tab_id, cx);
                    ensure_playhead_timer(self, cx);
                }
                LyricsMode::View => {
                    self.release_text_editing(cx);
                    self.draft = None;
                    clear_tab_dirty(&self.viewer.tab_id, cx);
                    self.viewer.host.services().drafts_changed(cx);
                    if !track_changed {
                        load_track(self, cx);
                    }
                }
            }
        } else if config_changed && self.state.mode == LyricsMode::View && !track_changed {
            self.viewer.rebuild_groups(self.state.config.show_bilingual);
        }
        cx.notify();
    }

    fn fresh_draft(&self) -> LyricsDraft {
        LyricsDraft::from_loaded(self.loaded())
    }

    fn begin_edit_session(&mut self) {
        if self.draft.is_some() {
            return;
        }
        let draft = self.fresh_draft();
        self.synced_subtab = if draft.kind == LyricsKind::Synced {
            SyncedEditorSubTab::Tap
        } else {
            SyncedEditorSubTab::Raw
        };
        self.draft = Some(draft);
    }

    fn enter_edit(&mut self, cx: &mut Context<Self>) {
        if self.state.mode == LyricsMode::Edit || self.effective_track_id().is_none() {
            return;
        }
        self.state.mode = LyricsMode::Edit;
        self.begin_edit_session();
        clear_tab_dirty(&self.viewer.tab_id, cx);
        self.persist_state(cx);
        ensure_playhead_timer(self, cx);
        cx.notify();
    }

    fn exit_edit(&mut self, cx: &mut Context<Self>) {
        self.release_text_editing(cx);
        self.draft = None;
        self.state.mode = LyricsMode::View;
        clear_tab_dirty(&self.viewer.tab_id, cx);
        self.viewer.host.services().drafts_changed(cx);
        self.persist_state(cx);
        load_track(self, cx);
        cx.notify();
    }

    fn header_done(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let dirty = self.draft.as_ref().is_some_and(LyricsDraft::is_dirty);
        let plan = self.write_plan();
        let can_save = plan.as_ref().is_some_and(|plan| plan.can_save);
        if dirty && can_save {
            self.save(cx);
        } else if dirty {
            if let Some(reason) = plan.and_then(|plan| plan.block_reason) {
                let message = self
                    .viewer
                    .host
                    .t(crate::editor_raw::block_reason_key(reason), cx);
                self.viewer
                    .host
                    .services()
                    .push_toast(message, ToastTone::Warn, cx);
            }
        } else {
            self.exit_edit(cx);
        }
    }

    fn mark_dirty(&mut self, cx: &mut Context<Self>) {
        let dirty = self.draft.as_ref().is_some_and(LyricsDraft::is_dirty);
        set_tab_dirty(&self.viewer.tab_id, dirty, &self.viewer.host, cx);
    }

    fn persist_state(&mut self, cx: &mut Context<Self>) {
        self.state.config = self.state.config.sanitized();
        self.viewer.host.set_state(&self.state, cx);
    }

    fn seek_secs(&mut self, seconds: f64, cx: &mut Context<Self>) {
        crate::chrome::seek_secs(self, seconds, cx);
    }

    fn seek_line(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.as_ref() else {
            return;
        };
        let Some(time_ms) = draft.doc.lines.get(index).and_then(|line| line.time_ms) else {
            return;
        };
        let offset = self.viewer.doc_offset_ms + i64::from(self.state.config.offset_ms);
        self.seek_secs((time_ms - offset).max(0) as f64 / 1_000.0, cx);
    }

    fn tap_now(&mut self, cx: &mut Context<Self>) {
        let Some(track_id) = self.effective_track_id() else {
            return;
        };
        // Capture the engine position at the tap, between the host's published playhead updates.
        let snapshot = self.viewer.host.services().app(cx).transport().state();
        if snapshot.track_id != Some(track_id) {
            return;
        }
        let time_ms = (snapshot.current_time * 1_000.0).round() as i64;
        let Some(draft) = &mut self.draft else {
            return;
        };
        draft.tap_current_line(time_ms);
        self.mark_dirty(cx);
        cx.notify();
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        let Some(track_id) = self.effective_track_id() else {
            return;
        };
        let services = self.viewer.host.services();
        let player = services.player(cx);
        if matches!(
            player.status,
            rv_audio::PlayerStatus::Idle | rv_audio::PlayerStatus::Error
        ) || player.track_id() != Some(track_id)
        {
            services.seek_or_play_track(track_id, 0.0, cx);
        } else {
            services.app(cx).transport().toggle_play_pause();
        }
    }

    fn rewind(&mut self, cx: &mut Context<Self>) {
        let Some(track_id) = self.effective_track_id() else {
            return;
        };
        let app = self.viewer.host.services().app(cx);
        let transport = app.transport();
        let snapshot = transport.state();
        if snapshot.track_id != Some(track_id) {
            return;
        }
        let generation = transport.playback_generation();
        transport.seek_if_generation(
            (snapshot.current_time - REWIND_STEP_SECS).max(0.0),
            generation,
        );
    }

    fn nudge(&mut self, steps: i64, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.draft else {
            return;
        };
        draft.nudge_selected_ms(steps * i64::from(OFFSET_STEP_MS));
        self.mark_dirty(cx);
        cx.notify();
    }

    fn clear_selected_time(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.draft else {
            return;
        };
        draft.clear_selected_time();
        self.mark_dirty(cx);
        cx.notify();
    }

    fn bake_offset(&mut self, cx: &mut Context<Self>) {
        let preview = self.state.config.offset_ms;
        if let Some(draft) = &mut self.draft {
            draft.bake_offset(i64::from(preview));
        }
        if preview != 0 {
            self.state.config.offset_ms = 0;
            self.persist_state(cx);
        }
        self.mark_dirty(cx);
        cx.notify();
    }

    fn select_line(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.draft else {
            return;
        };
        if index < draft.doc.lines.len() {
            draft.selected_line = index;
            cx.notify();
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.draft else {
            return;
        };
        let count = draft.doc.lines.len();
        if count == 0 {
            return;
        }
        let next = (draft.selected_line as isize + delta).clamp(0, count as isize - 1) as usize;
        draft.selected_line = next;
        cx.notify();
    }

    fn switch_kind(&mut self, kind: LyricsKind, cx: &mut Context<Self>) {
        if let Some(draft) = &mut self.draft {
            draft.switch_kind(kind);
        }
        self.synced_subtab = if kind == LyricsKind::Synced {
            SyncedEditorSubTab::Tap
        } else {
            SyncedEditorSubTab::Raw
        };
        self.mark_dirty(cx);
        cx.notify();
    }

    fn set_subtab(&mut self, subtab: SyncedEditorSubTab, cx: &mut Context<Self>) {
        if subtab == self.synced_subtab {
            return;
        }
        if subtab == SyncedEditorSubTab::Raw
            && let Some(draft) = &mut self.draft
        {
            draft.sync_text_from_doc();
        }
        self.synced_subtab = subtab;
        cx.notify();
    }

    fn sort_lines(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.draft else {
            return;
        };
        draft.sort_by_time();
        self.mark_dirty(cx);
        cx.notify();
    }

    fn clear_all(&mut self, cx: &mut Context<Self>) {
        if let Some(draft) = &mut self.draft {
            draft.set_raw_text(String::new());
        }
        self.mark_dirty(cx);
        cx.notify();
    }

    fn revert(&mut self, cx: &mut Context<Self>) {
        if let Some(draft) = &mut self.draft {
            draft.reset_to_original();
        }
        self.mark_dirty(cx);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let (Some(track_id), Some(draft)) = (self.effective_track_id(), self.draft.as_ref()) else {
            return;
        };
        let Some(plan) = self.write_plan() else {
            return;
        };
        if !plan.can_save || !draft.is_dirty() {
            return;
        }
        let kind = draft.kind;
        let text = draft.text.clone();
        let cleared = text.trim().is_empty();
        let target = self.viewer.plugin_settings().save_target;
        self.saving = true;
        cx.notify();
        let app = self.viewer.host.services().app(cx);
        let view = cx.weak_entity();
        spawn_atomic_write(
            &self.viewer.host,
            self.viewer.tab_id.clone(),
            cx,
            async move { app.save_track_lyrics(track_id, kind, text, target).await },
            move |host, result, tab_alive, cx| {
                let result = result
                    .map_err(|error| error.to_string())
                    .and_then(|result| result.map_err(|error| error.message));
                let services = host.services();
                let saved = match result {
                    Ok(result) => {
                        services.set_last_edit_batch_id(Some(result.edit_batch_id), cx);
                        services.reload_after_write(cx);
                        let message = if cleared {
                            host.t("lyrics.toast.cleared", cx)
                        } else {
                            host.t_args(
                                "lyrics.toast.saved",
                                &[("target", result.target_badge.as_str())],
                                cx,
                            )
                        };
                        services.push_toast(message, ToastTone::Ok, cx);
                        true
                    }
                    Err(reason) => {
                        let message = host.t_args(
                            "lyrics.error.saveFailed",
                            &[("reason", reason.as_str())],
                            cx,
                        );
                        services.push_toast(message, ToastTone::Err, cx);
                        false
                    }
                };
                if tab_alive {
                    let _ = view.update(cx, |view, cx| view.save_finished(saved, cx));
                }
            },
        );
    }

    fn save_finished(&mut self, saved: bool, cx: &mut Context<Self>) {
        self.saving = false;
        if saved {
            self.draft = None;
            self.state.mode = LyricsMode::View;
            self.release_text_editing(cx);
            clear_tab_dirty(&self.viewer.tab_id, cx);
            self.viewer.host.services().drafts_changed(cx);
            self.persist_state(cx);
            load_track(self, cx);
        }
        cx.notify();
    }

    fn import_file(&mut self, cx: &mut Context<Self>) {
        #[cfg(any(test, feature = "test-support"))]
        let seeded: Option<PathBuf> = crate::take_import_file_for_test();
        #[cfg(not(any(test, feature = "test-support")))]
        let seeded: Option<PathBuf> = None;
        let native = self.viewer.host.services().native_dialogs_enabled(cx);
        if seeded.is_none() && !native {
            return;
        }
        spawn_blocking(
            &self.viewer.host,
            cx,
            move || -> Result<Option<String>, String> {
                let path = match seeded {
                    Some(path) => path,
                    None => {
                        let Some(path) = rfd::FileDialog::new()
                            .add_filter("Lyrics", &["lrc", "txt"])
                            .pick_file()
                        else {
                            return Ok(None);
                        };
                        path
                    }
                };
                let bytes = std::fs::read(&path).map_err(|error| error.to_string())?;
                decode_lyrics_bytes(&bytes)
                    .map(Some)
                    .map_err(|error| error.message)
            },
            |view, result, cx| view.import_finished(result, cx),
        );
    }

    fn import_finished(&mut self, result: Result<Option<String>, String>, cx: &mut Context<Self>) {
        match result {
            Ok(Some(text)) => {
                let kind = if has_valid_timestamps(&text) {
                    LyricsKind::Synced
                } else {
                    LyricsKind::Unsynced
                };
                if self.state.mode != LyricsMode::Edit {
                    self.state.mode = LyricsMode::Edit;
                    self.persist_state(cx);
                }
                if self.draft.is_none() {
                    self.draft = Some(self.fresh_draft());
                }
                if let Some(draft) = &mut self.draft {
                    draft.switch_kind(kind);
                    draft.set_raw_text(text);
                }
                self.synced_subtab = if kind == LyricsKind::Synced {
                    SyncedEditorSubTab::Tap
                } else {
                    SyncedEditorSubTab::Raw
                };
                self.mark_dirty(cx);
                ensure_playhead_timer(self, cx);
                cx.notify();
            }
            Ok(None) => {}
            Err(reason) => {
                let message = self.viewer.host.t_args(
                    "lyrics.error.importFailed",
                    &[("reason", reason.as_str())],
                    cx,
                );
                self.viewer
                    .host
                    .services()
                    .push_toast(message, ToastTone::Err, cx);
            }
        }
    }

    fn export_file(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.as_ref() else {
            return;
        };
        if draft.kind != LyricsKind::Synced {
            return;
        }
        let contents = format_lrc(&draft.doc);
        let default_name = format!("{}.lrc", sanitize_filename(&self.viewer.track_title));
        #[cfg(any(test, feature = "test-support"))]
        let seeded: Option<PathBuf> = crate::take_export_path_for_test();
        #[cfg(not(any(test, feature = "test-support")))]
        let seeded: Option<PathBuf> = None;
        let native = self.viewer.host.services().native_dialogs_enabled(cx);
        if seeded.is_none() && !native {
            return;
        }
        spawn_blocking(
            &self.viewer.host,
            cx,
            move || -> Result<bool, String> {
                let path = match seeded {
                    Some(path) => path,
                    None => {
                        let Some(path) = rfd::FileDialog::new()
                            .add_filter("LRC", &["lrc"])
                            .set_file_name(&default_name)
                            .save_file()
                        else {
                            return Ok(false);
                        };
                        path
                    }
                };
                std::fs::write(&path, contents.as_bytes())
                    .map(|()| true)
                    .map_err(|error| error.to_string())
            },
            |view, result, cx| view.export_finished(result, cx),
        );
    }

    fn export_finished(&mut self, result: Result<bool, String>, cx: &mut Context<Self>) {
        match result {
            Ok(true) => {
                let message = self.viewer.host.t("lyrics.toast.exported", cx);
                self.viewer
                    .host
                    .services()
                    .push_toast(message, ToastTone::Ok, cx);
            }
            Ok(false) => {}
            Err(reason) => {
                let message = self.viewer.host.t_args(
                    "lyrics.error.exportFailed",
                    &[("reason", reason.as_str())],
                    cx,
                );
                self.viewer
                    .host
                    .services()
                    .push_toast(message, ToastTone::Err, cx);
            }
        }
    }

    fn sync_textarea(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (text, placeholder) = match &self.draft {
            Some(draft) => (
                draft.text.clone(),
                self.viewer.host.t(
                    if draft.kind == LyricsKind::Synced {
                        "lyrics.editor.rawPlaceholder"
                    } else {
                        "lyrics.editor.plainPlaceholder"
                    },
                    cx,
                ),
            ),
            None => return,
        };
        let textarea = self.textarea.clone();
        textarea.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx);
            if state.value().as_ref() != text.as_str() {
                state.set_value(text, window, cx);
            }
        });
    }

    fn render_view_mode(
        &self,
        narrow: bool,
        theme: &MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity();
        render_viewer_body(
            self,
            narrow,
            action(entity.clone(), |view, cx| view.enter_edit(cx)),
            Some(action(entity, |view, cx| view.import_file(cx))),
            theme,
            cx,
        )
    }
}

impl LyricsViewerHost for TrackLyricsView {
    fn viewer(&self) -> &LyricsViewerState {
        &self.viewer
    }

    fn viewer_mut(&mut self) -> &mut LyricsViewerState {
        &mut self.viewer
    }

    fn viewer_track_id(&self) -> Option<i64> {
        self.effective_track_id()
    }

    fn viewer_config(&self) -> LyricsConfig {
        self.state.config
    }

    fn viewer_config_mut(&mut self) -> &mut LyricsConfig {
        &mut self.state.config
    }

    fn persist_viewer_state(&mut self, cx: &mut Context<Self>) {
        self.persist_state(cx);
    }

    fn is_viewing_mode(&self) -> bool {
        self.state.mode == LyricsMode::View
    }

    fn on_track_loaded(&mut self, track_id: i64, loaded_ok: bool, cx: &mut Context<Self>) {
        if !loaded_ok {
            if self.state.mode == LyricsMode::Edit && self.draft.is_none() {
                self.begin_edit_session();
            }
            return;
        }
        if self.effective_track_id() == Some(track_id)
            && self
                .viewer
                .host
                .services()
                .tab(&self.viewer.tab_id, cx)
                .is_some_and(|tab| tab.title.is_none())
        {
            let host = self.viewer.host.clone();
            let tab_title = self.viewer.track_title.clone();
            cx.defer(move |cx| {
                let needs_title = host
                    .tab_id()
                    .and_then(|id| host.services().tab(id, cx))
                    .is_some_and(|tab| tab.title.is_none());
                if needs_title {
                    host.set_title(Some(tab_title), cx);
                }
            });
        }
        if self.state.mode == LyricsMode::Edit
            && self.draft.as_ref().is_none_or(|draft| !draft.is_dirty())
        {
            self.draft = Some(self.fresh_draft());
        }
    }

    fn on_plugin_settings_reloaded(&mut self, _cx: &mut Context<Self>) {
        if self.state.mode == LyricsMode::Edit
            && self.draft.as_ref().is_none_or(|draft| !draft.is_dirty())
        {
            self.draft = Some(self.fresh_draft());
        }
    }
}

impl Render for TrackLyricsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_textarea(window, cx);
        let theme = self.viewer.host.services().theme(cx);
        let narrow = is_narrow(&self.viewer.host, &self.viewer.tab_id, window, cx);
        let title = if self.viewer.track_title.trim().is_empty() {
            self.viewer.host.t("lyrics.untitledTrack", cx)
        } else {
            self.viewer.track_title.clone()
        };
        let editing = self.state.mode == LyricsMode::Edit;
        let header = render_header(
            self,
            narrow,
            HeaderProps {
                title,
                show_live_icon: false,
                editing,
                edit_disabled: self.effective_track_id().is_none() || (editing && self.saving),
            },
            |view, cx| {
                if view.state.mode == LyricsMode::Edit {
                    view.header_done(cx);
                } else {
                    view.enter_edit(cx);
                }
            },
            &theme,
            cx,
        );
        let body = match self.state.mode {
            LyricsMode::View => self.render_view_mode(narrow, &theme, cx),
            LyricsMode::Edit => self.render_editor_mode(window, &theme, cx),
        };
        render_root_shell(
            &self.viewer.tab_id,
            &self.viewer.focus,
            header,
            body,
            &theme,
        )
    }
}

fn action(
    entity: Entity<TrackLyricsView>,
    run: impl Fn(&mut TrackLyricsView, &mut Context<TrackLyricsView>) + 'static,
) -> Rc<dyn Fn(&mut Window, &mut App)> {
    Rc::new(move |_, cx| {
        entity.update(cx, |view, cx| run(view, cx));
    })
}

fn sanitize_filename(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "lyrics".to_owned()
    } else {
        trimmed.to_owned()
    }
}
