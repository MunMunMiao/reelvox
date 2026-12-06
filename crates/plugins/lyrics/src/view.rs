//! The lyrics tab: follow tracking, async load/save generations, editor modes, and the
//! autonomous `⚙` popover.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FocusHandle, IntoElement, ParentElement, Render,
    ScrollHandle, SharedString, Subscription, Task, WeakEntity, Window, div, px,
};
use rv_audio::PlayerStatus;
use rv_core::RpcErrorPayload;
use rv_media::lyrics::{
    LoadedLyrics, LrcDisplayGroup, LyricsKind, LyricsPluginSettings, LyricsWritePlan,
    SaveLyricsResult, TrackLyricsSnapshot, active_line_index, build_display_groups,
    decode_lyrics_bytes, format_lrc, has_valid_timestamps, parse_lyrics, plan_lyrics_write,
};
use rv_plugin_api::tasks::{spawn_blocking, spawn_task};
use rv_plugin_api::{HostEvent, PluginHost};
use rv_ui_kit::components::ToastTone;
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::state::{
    LYRICS_PLUGIN, LyricsConfig, LyricsDraft, LyricsMode, LyricsSettingsSync, LyricsTabState,
    SyncedEditorSubTab, clear_tab_dirty, set_tab_dirty,
};
use crate::viewer::{ViewerCallbacks, ViewerProps, render_viewer};

mod render;
mod settings;

const PLAYHEAD_TICK: Duration = Duration::from_millis(66);
const MANUAL_SCROLL_HOLD: Duration = Duration::from_secs(5);
const NARROW_PANE_W: gpui_kit::Pixels = px(300.);
const REWIND_STEP_SECS: f64 = 3.0;

/// The plugin's main tab view.
pub struct LyricsView {
    tab_id: SharedString,
    host: PluginHost,
    state: LyricsTabState,
    settings_sync: LyricsSettingsSync,
    active_track_id: Option<i64>,
    editing_track_id: Option<i64>,
    track_title: String,
    snapshot: Option<TrackLyricsSnapshot>,
    groups: Vec<LrcDisplayGroup>,
    doc_offset_ms: i64,
    active_line: Option<usize>,
    loading: bool,
    saving: bool,
    load_error: Option<String>,
    load_generation: u64,
    draft: Option<LyricsDraft>,
    synced_subtab: SyncedEditorSubTab,
    textarea: Entity<TextareaState>,
    text_editing_active: bool,
    config_open: bool,
    scroll_handle: ScrollHandle,
    manual_scroll_until: Option<Instant>,
    playhead_task: Option<Task<()>>,
    tap_focus: FocusHandle,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for LyricsView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LyricsView")
            .field("tab_id", &self.tab_id)
            .finish_non_exhaustive()
    }
}

impl LyricsView {
    /// Build the view for `tab_id`, restoring state and starting the first load.
    pub fn new(
        tab_id: SharedString,
        host: PluginHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = host.state::<LyricsTabState>(cx).normalized();
        let now_playing = host.services().now_playing(cx);
        let active_track_id = now_playing.as_ref().map(|playing| playing.track_id);
        let track_title = if state.follow {
            now_playing
                .as_ref()
                .map(|playing| playing.title.clone())
                .unwrap_or_default()
        } else {
            state
                .track_id
                .and_then(|track_id| host.services().cached_track_title(track_id, cx))
                .unwrap_or_default()
        };
        let textarea = cx.new(|cx| TextareaState::new(window, cx));
        let events = host.services().events(cx);
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe(&events, |view: &mut Self, _, event, cx| {
            view.on_host_event(event, cx);
        }));
        subscriptions.push(cx.subscribe(&textarea, |view, input, event, cx| {
            view.on_textarea_event(&input, event, cx);
        }));
        let mut view = Self {
            tab_id,
            host,
            state,
            settings_sync: LyricsSettingsSync::default(),
            active_track_id,
            editing_track_id: None,
            track_title,
            snapshot: None,
            groups: Vec::new(),
            doc_offset_ms: 0,
            active_line: None,
            loading: false,
            saving: false,
            load_error: None,
            load_generation: 0,
            draft: None,
            synced_subtab: SyncedEditorSubTab::Tap,
            textarea,
            text_editing_active: false,
            config_open: false,
            scroll_handle: ScrollHandle::new(),
            manual_scroll_until: None,
            playhead_task: None,
            tap_focus: cx.focus_handle(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        if view.state.mode == LyricsMode::Edit {
            if view.state.follow {
                view.editing_track_id = view.active_track_id;
            }
            view.begin_edit_session();
        }
        view.load_plugin_settings(cx);
        view.load_track(cx);
        view
    }

    pub(super) const fn plugin_settings(&self) -> LyricsPluginSettings {
        self.settings_sync.current()
    }

    fn effective_track_id(&self) -> Option<i64> {
        match self.state.mode {
            LyricsMode::Edit => self.editing_track_id.or(self.state.track_id),
            LyricsMode::View if self.state.follow => self.active_track_id.or(self.state.track_id),
            LyricsMode::View => self.state.track_id,
        }
    }

    fn loaded(&self) -> Option<&LoadedLyrics> {
        let read_source = self.plugin_settings().read_source;
        self.snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.resolve(read_source))
    }

    fn write_plan(&self) -> Option<LyricsWritePlan> {
        let draft = self.draft.as_ref()?;
        let snapshot = self.snapshot.as_ref()?;
        Some(plan_lyrics_write(
            snapshot,
            draft.kind,
            &draft.text,
            self.plugin_settings().save_target,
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
                    self.host.services().note_text_editing(true, cx);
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
            self.host.services().note_text_editing(false, cx);
        }
    }

    fn on_host_event(&mut self, event: &HostEvent, cx: &mut Context<Self>) {
        match event {
            HostEvent::PlayerChanged { now_playing } => {
                let previous = self.effective_track_id();
                self.active_track_id = now_playing.as_ref().map(|playing| playing.track_id);
                if self.state.follow && self.state.mode == LyricsMode::View {
                    if let Some(playing) = now_playing {
                        self.track_title.clone_from(&playing.title);
                    } else {
                        self.track_title.clear();
                    }
                    if self.effective_track_id() != previous {
                        self.load_track(cx);
                    }
                }
                self.ensure_playhead_timer(cx);
            }
            HostEvent::LibraryChanged { .. } => {
                let clean = self.draft.as_ref().is_none_or(|draft| !draft.is_dirty());
                if self.state.mode == LyricsMode::View || clean {
                    self.load_track(cx);
                }
            }
            HostEvent::PluginSettingsChanged { plugin } if *plugin == LYRICS_PLUGIN => {
                self.load_plugin_settings(cx);
            }
            HostEvent::TabClosed { tab_id } if tab_id == &self.tab_id => {
                self.release_text_editing(cx);
                clear_tab_dirty(&self.tab_id, cx);
            }
            _ => {}
        }
    }

    fn rebuild_groups(&mut self) {
        let show_bilingual = self.state.config.show_bilingual;
        let doc = self.loaded().map(|loaded| parse_lyrics(&loaded.text));
        match doc {
            Some(doc) => {
                self.doc_offset_ms = doc.offset_ms;
                self.groups = build_display_groups(&doc, show_bilingual);
            }
            None => {
                self.groups.clear();
                self.doc_offset_ms = 0;
                self.active_line = None;
            }
        }
    }

    fn fresh_draft(&self) -> LyricsDraft {
        LyricsDraft::from_loaded(self.loaded())
    }

    fn begin_edit_session(&mut self) {
        if self.draft.is_some() {
            return;
        }
        if self.state.follow {
            self.editing_track_id = self.effective_track_id();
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
        if self.state.mode == LyricsMode::Edit {
            return;
        }
        let Some(track_id) = self.effective_track_id() else {
            return;
        };
        if self.state.follow {
            self.editing_track_id = Some(track_id);
        }
        self.state.mode = LyricsMode::Edit;
        self.begin_edit_session();
        clear_tab_dirty(&self.tab_id, cx);
        self.persist_state(cx);
        self.ensure_playhead_timer(cx);
        cx.notify();
    }

    fn exit_edit(&mut self, cx: &mut Context<Self>) {
        self.release_text_editing(cx);
        self.draft = None;
        self.editing_track_id = None;
        self.state.mode = LyricsMode::View;
        clear_tab_dirty(&self.tab_id, cx);
        self.host.services().drafts_changed(cx);
        self.persist_state(cx);
        self.load_track(cx);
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
                let message = self.host.t(crate::editor_raw::block_reason_key(reason), cx);
                self.host
                    .services()
                    .push_toast(message, ToastTone::Warn, cx);
            }
        } else {
            self.exit_edit(cx);
        }
    }

    fn mark_dirty(&mut self, cx: &mut Context<Self>) {
        let dirty = self.draft.as_ref().is_some_and(LyricsDraft::is_dirty);
        set_tab_dirty(&self.tab_id, dirty, &self.host, cx);
    }

    fn persist_state(&mut self, cx: &mut Context<Self>) {
        self.state.config = self.state.config.sanitized();
        self.host.set_state(&self.state, cx);
    }

    fn load_track(&mut self, cx: &mut Context<Self>) {
        self.load_generation = self.load_generation.wrapping_add(1);
        let generation = self.load_generation;
        let Some(track_id) = self.effective_track_id() else {
            self.snapshot = None;
            self.groups.clear();
            self.doc_offset_ms = 0;
            self.active_line = None;
            self.loading = false;
            self.load_error = None;
            self.playhead_task = None;
            cx.notify();
            return;
        };
        self.loading = true;
        self.load_error = None;
        cx.notify();
        let app = self.host.services().app(cx);
        spawn_task(
            &self.host,
            cx,
            async move { app.load_track_lyrics(track_id).await },
            move |view, result, cx| view.load_finished(generation, track_id, result, cx),
        );
    }

    fn load_finished(
        &mut self,
        generation: u64,
        track_id: i64,
        result: Result<TrackLyricsSnapshot, RpcErrorPayload>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.load_generation {
            return;
        }
        self.loading = false;
        match result {
            Ok(snapshot) => {
                self.load_error = None;
                self.track_title = snapshot
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| self.host.t("lyrics.untitledTrack", cx));
                if !self.state.follow
                    && self.effective_track_id() == Some(track_id)
                    && self
                        .host
                        .services()
                        .tab(&self.tab_id, cx)
                        .is_some_and(|tab| tab.title.is_none())
                {
                    let tab_id = self.tab_id.clone();
                    let host = self.host.clone();
                    let tab_title = self.track_title.clone();
                    cx.defer(move |cx| {
                        if host
                            .services()
                            .tab(&tab_id, cx)
                            .is_some_and(|tab| tab.title.is_none())
                        {
                            host.services().set_tab_title(&tab_id, Some(tab_title), cx);
                        }
                    });
                }
                self.snapshot = Some(snapshot);
                self.rebuild_groups();
                if self.state.mode == LyricsMode::Edit
                    && self.draft.as_ref().is_none_or(|draft| !draft.is_dirty())
                {
                    self.draft = Some(self.fresh_draft());
                }
            }
            Err(error) => {
                self.snapshot = None;
                self.groups.clear();
                self.doc_offset_ms = 0;
                self.active_line = None;
                self.load_error = Some(error.message);
            }
        }
        self.ensure_playhead_timer(cx);
        cx.notify();
    }

    fn ensure_playhead_timer(&mut self, cx: &mut Context<Self>) {
        let app = self.host.services().app(cx);
        let snapshot = app.transport().state();
        let active = snapshot.status == PlayerStatus::Playing
            && snapshot.track_id.is_some()
            && snapshot.track_id == self.effective_track_id();
        if !active {
            self.playhead_task = None;
            return;
        }
        if self.playhead_task.is_some() {
            return;
        }
        self.playhead_task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            loop {
                cx.background_executor().timer(PLAYHEAD_TICK).await;
                let snapshot = app.transport().state();
                let keep = this
                    .update(cx, |view, cx| {
                        let active = snapshot.status == PlayerStatus::Playing
                            && snapshot.track_id == view.effective_track_id();
                        if !active {
                            view.playhead_task = None;
                            return false;
                        }
                        let play_ms = (snapshot.current_time * 1_000.0).round() as i64;
                        let offset = view.doc_offset_ms + i64::from(view.state.config.offset_ms);
                        let next = active_line_index(&view.groups, play_ms, offset);
                        if next != view.active_line {
                            view.active_line = next;
                            if view.state.mode == LyricsMode::View
                                && view.state.config.auto_scroll
                                && view
                                    .manual_scroll_until
                                    .is_none_or(|until| Instant::now() >= until)
                                && let Some(index) = next
                            {
                                view.scroll_handle.scroll_to_item(index);
                            }
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    fn seek_secs(&mut self, seconds: f64, cx: &mut Context<Self>) {
        let Some(track_id) = self.effective_track_id() else {
            return;
        };
        self.host
            .services()
            .seek_or_play_track(track_id, seconds.max(0.0), cx);
        self.ensure_playhead_timer(cx);
    }

    fn seek_line(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.as_ref() else {
            return;
        };
        let Some(time_ms) = draft.doc.lines.get(index).and_then(|line| line.time_ms) else {
            return;
        };
        let offset = self.doc_offset_ms + i64::from(self.state.config.offset_ms);
        self.seek_secs((time_ms - offset).max(0) as f64 / 1_000.0, cx);
    }

    fn tap_now(&mut self, cx: &mut Context<Self>) {
        let Some(track_id) = self.effective_track_id() else {
            return;
        };
        let snapshot = self.host.services().app(cx).transport().state();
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
        let app = self.host.services().app(cx);
        app.transport().toggle_play_pause();
        self.ensure_playhead_timer(cx);
    }

    fn rewind(&mut self, cx: &mut Context<Self>) {
        let Some(track_id) = self.effective_track_id() else {
            return;
        };
        let app = self.host.services().app(cx);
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
        draft.nudge_selected_ms(steps * i64::from(crate::state::OFFSET_STEP_MS));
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
        let target = self.plugin_settings().save_target;
        self.saving = true;
        cx.notify();
        let app = self.host.services().app(cx);
        spawn_task(
            &self.host,
            cx,
            async move { app.save_track_lyrics(track_id, kind, text, target).await },
            move |view, result, cx| view.save_finished(cleared, result, cx),
        );
    }

    fn save_finished(
        &mut self,
        cleared: bool,
        result: Result<SaveLyricsResult, RpcErrorPayload>,
        cx: &mut Context<Self>,
    ) {
        self.saving = false;
        match result {
            Ok(result) => {
                self.host
                    .services()
                    .set_last_edit_batch_id(Some(result.edit_batch_id), cx);
                self.host.services().reload_after_write(cx);
                let message = if cleared {
                    self.host.t("lyrics.toast.cleared", cx)
                } else {
                    self.host.t_args(
                        "lyrics.toast.saved",
                        &[("target", result.target_badge.as_str())],
                        cx,
                    )
                };
                self.host.services().push_toast(message, ToastTone::Ok, cx);
                self.draft = None;
                self.editing_track_id = None;
                self.state.mode = LyricsMode::View;
                self.release_text_editing(cx);
                clear_tab_dirty(&self.tab_id, cx);
                self.host.services().drafts_changed(cx);
                self.persist_state(cx);
                self.load_track(cx);
            }
            Err(error) => {
                let message = self.host.t_args(
                    "lyrics.error.saveFailed",
                    &[("reason", error.message.as_str())],
                    cx,
                );
                self.host.services().push_toast(message, ToastTone::Err, cx);
            }
        }
        cx.notify();
    }

    fn import_file(&mut self, cx: &mut Context<Self>) {
        #[cfg(any(test, feature = "test-support"))]
        let seeded: Option<PathBuf> = crate::take_import_file_for_test();
        #[cfg(not(any(test, feature = "test-support")))]
        let seeded: Option<PathBuf> = None;
        let native = self.host.services().native_dialogs_enabled(cx);
        if seeded.is_none() && !native {
            return;
        }
        spawn_blocking(
            &self.host,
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
                    if self.state.follow {
                        self.editing_track_id = self.effective_track_id();
                    }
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
                self.ensure_playhead_timer(cx);
                cx.notify();
            }
            Ok(None) => {}
            Err(reason) => {
                let message = self.host.t_args(
                    "lyrics.error.importFailed",
                    &[("reason", reason.as_str())],
                    cx,
                );
                self.host.services().push_toast(message, ToastTone::Err, cx);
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
        let default_name = format!("{}.lrc", sanitize_filename(&self.track_title));
        #[cfg(any(test, feature = "test-support"))]
        let seeded: Option<PathBuf> = crate::take_export_path_for_test();
        #[cfg(not(any(test, feature = "test-support")))]
        let seeded: Option<PathBuf> = None;
        let native = self.host.services().native_dialogs_enabled(cx);
        if seeded.is_none() && !native {
            return;
        }
        spawn_blocking(
            &self.host,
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
                let message = self.host.t("lyrics.toast.exported", cx);
                self.host.services().push_toast(message, ToastTone::Ok, cx);
            }
            Ok(false) => {}
            Err(reason) => {
                let message = self.host.t_args(
                    "lyrics.error.exportFailed",
                    &[("reason", reason.as_str())],
                    cx,
                );
                self.host.services().push_toast(message, ToastTone::Err, cx);
            }
        }
    }

    fn edit_config(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut LyricsConfig)) {
        edit(&mut self.state.config);
        self.state.config = self.state.config.sanitized();
        self.persist_state(cx);
        if self.state.mode == LyricsMode::View {
            self.rebuild_groups();
        }
        cx.notify();
    }

    fn note_manual_scroll(&mut self, cx: &mut Context<Self>) {
        self.manual_scroll_until = Some(Instant::now() + MANUAL_SCROLL_HOLD);
        cx.notify();
    }

    fn return_active(&mut self, cx: &mut Context<Self>) {
        self.manual_scroll_until = None;
        if let Some(index) = self.active_line {
            self.scroll_handle.scroll_to_item(index);
        }
        cx.notify();
    }

    fn sync_textarea(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (text, placeholder) = match &self.draft {
            Some(draft) => (
                draft.text.clone(),
                self.host.t(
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
        let show_return_pill = self
            .manual_scroll_until
            .is_some_and(|until| Instant::now() < until);
        let props = ViewerProps {
            tab_id: &self.tab_id,
            track_id: self.effective_track_id(),
            loaded: self.loaded(),
            groups: &self.groups,
            active_index: self.active_line,
            config: self.state.config,
            doc_offset_ms: self.doc_offset_ms,
            scroll_handle: &self.scroll_handle,
            show_return_pill,
            narrow,
            load_error: self.load_error.as_deref(),
            loading: self.loading,
        };
        let callbacks = ViewerCallbacks {
            on_seek_secs: Rc::new({
                let entity = entity.clone();
                move |seconds, _, cx| {
                    entity.update(cx, |view, cx| view.seek_secs(seconds, cx));
                }
            }),
            on_return_active: Rc::new({
                let entity = entity.clone();
                move |_, cx| {
                    entity.update(cx, |view, cx| view.return_active(cx));
                }
            }),
            on_manual_scroll: Rc::new({
                let entity = entity.clone();
                move |_, cx| {
                    entity.update(cx, |view, cx| view.note_manual_scroll(cx));
                }
            }),
            on_start_edit: Rc::new({
                let entity = entity.clone();
                move |_, cx| {
                    entity.update(cx, |view, cx| view.enter_edit(cx));
                }
            }),
            on_import_lrc: Rc::new(move |_, cx| {
                entity.update(cx, |view, cx| view.import_file(cx));
            }),
        };
        render_viewer(props, callbacks, &self.host, theme, cx)
    }
}

impl Render for LyricsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_textarea(window, cx);
        let theme = self.host.services().theme(cx);
        let narrow = self
            .host
            .services()
            .pane_size(&self.tab_id, window, cx)
            .width
            < NARROW_PANE_W;
        let header = self.render_header(narrow, &theme, cx);
        let body = match self.state.mode {
            LyricsMode::View => self.render_view_mode(narrow, &theme, cx),
            LyricsMode::Edit => self.render_editor_mode(window, &theme, cx),
        };
        let focus = self.focus.clone();
        div()
            .id(SharedString::from(format!("lyrics-view-{}", self.tab_id)))
            .test_support()
            .track_focus(&focus)
            .size_full()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .bg(theme.bg_panel)
            .text_color(theme.fg)
            .p(metrics::SPACE_10)
            .child(header)
            .child(div().flex_1().min_h(px(0.)).flex().flex_col().child(body))
            .into_any_element()
    }
}

fn action(
    entity: Entity<LyricsView>,
    run: impl Fn(&mut LyricsView, &mut Context<LyricsView>) + 'static,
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
