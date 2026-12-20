//! The track-bound lyrics viewer and Write-First + Tap-Sync editor tab (`"lyrics.track"`).
//!
//! Permanently bound to a single `track_id: i64`, handling View mode, seamless switching
//! between **`1 · 写词`** (`EditorStep::Write`) and **`2 · 打轴`** (`EditorStep::Sync`),
//! inline audition transport with `0.75x / 1.0x` tap-speed toggle (always resetting to `1.0`
//! on exit/close/release), and automatic sidecar `.lrc` fallback on read-only virtual
//! `.iso / .dff / .cue` tracks.

use std::rc::Rc;

use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, IntoElement, Render,
    SharedString, Subscription, Window,
};
use rv_components::{InputEvent, InputState, SliderEvent, SliderState, TextareaState, ToastTone};
use rv_core::{LyricsSaveTarget, LyricsSettings};
use rv_media::lyrics::{LoadedLyrics, LyricsWritePlan, plan_lyrics_write_with_settings};
use rv_plugin_api::tasks::spawn_atomic_write;
use rv_plugin_api::{HostEvent, PluginHost, TabVisibility};
use rv_ui_kit::theme::MonoTheme;

use crate::chrome::{
    HeaderProps, LyricsViewerHost, LyricsViewerState, ensure_playhead_timer, is_narrow,
    load_plugin_settings, load_track, render_header, render_root_shell, render_viewer_body,
    sync_playhead,
};
use crate::state::{
    EditorStep, LYRICS_PLUGIN, LyricsConfig, LyricsDraft, LyricsMode, TAP_NUDGE_MS,
    TrackLyricsTabState, clear_tab_dirty, set_tab_dirty,
};

mod file_io;
mod render;

const SEEK_STEP_SECS: f64 = 3.0;
const TAP_SLOW_SPEED: f64 = 0.75;
const NORMAL_PLAYBACK_SPEED: f64 = 1.0;
const PROGRESS_SLIDER_STEP: f32 = 0.002;
const PROGRESS_EPSILON: f32 = 0.001;

/// Track-bound lyrics viewer and Write-First + Tap-Sync editor view.
pub struct TrackLyricsView {
    viewer: LyricsViewerState,
    state: TrackLyricsTabState,
    saving: bool,
    draft: Option<LyricsDraft>,
    editor_step: EditorStep,
    textarea: Entity<TextareaState>,
    inline_line_input: Entity<InputState>,
    editing_line: Option<usize>,
    tap_progress_slider: Entity<SliderState>,
    tap_scrubbing: bool,
    tap_scrub_secs: f64,
    tap_speed_slow: bool,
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
        let inline_line_input = cx.new(|cx| InputState::new(window, cx));
        let tap_progress_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(1.0)
                .step(PROGRESS_SLIDER_STEP)
                .default_value(0.0)
        });
        let events = host.services().events(cx);
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe(&events, |view: &mut Self, _, event, cx| {
            view.on_host_event(event, cx);
        }));
        subscriptions.push(cx.subscribe(&textarea, |view, input, event, cx| {
            view.on_textarea_event(&input, event, cx);
        }));
        subscriptions.push(cx.subscribe_in(
            &inline_line_input,
            window,
            |view, _, event, window, cx| {
                view.on_inline_input_event(event, window, cx);
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &tap_progress_slider,
            window,
            |view, _, event: &SliderEvent, window, cx| {
                view.on_tap_progress_event(event, window, cx);
            },
        ));
        subscriptions.push(cx.on_release(|view: &mut Self, cx| {
            view.reset_tap_speed(cx);
            if view.text_editing_active {
                view.viewer.host.services().note_text_editing(false, cx);
            }
        }));
        let mut view = Self {
            viewer,
            state,
            saving: false,
            draft: None,
            editor_step: EditorStep::Write,
            textarea,
            inline_line_input,
            editing_line: None,
            tap_progress_slider,
            tap_scrubbing: false,
            tap_scrub_secs: 0.0,
            tap_speed_slow: false,
            text_editing_active: false,
            tap_focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        load_plugin_settings(&mut view, cx);
        load_track(&mut view, cx);
        if view.state.mode == LyricsMode::Edit && !view.viewer.loading {
            view.begin_edit_session();
        }
        if let Some(track_id) = view.effective_track_id()
            && crate::take_pending_import(track_id)
        {
            view.import_file(cx);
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

    /// Computes effective settings and optional sidecar override: automatically falls back to
    /// `LyricsSaveTarget::ExternalLrcOnly` on read-only virtual `.iso / .dff / .cue` tracks.
    fn effective_write_settings(&self) -> (LyricsSettings, Option<LyricsSaveTarget>) {
        let mut settings = self.viewer.plugin_settings();
        let read_only_source = self
            .viewer
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.is_cue || snapshot.is_read_only_embedded);
        if read_only_source {
            settings.save_target = LyricsSaveTarget::ExternalLrcOnly;
            (settings, Some(LyricsSaveTarget::ExternalLrcOnly))
        } else {
            (settings, None)
        }
    }

    fn write_plan(&self) -> Option<LyricsWritePlan> {
        let draft = self.draft.as_ref()?;
        let snapshot = self.viewer.snapshot.as_ref()?;
        let (settings, _) = self.effective_write_settings();
        Some(plan_lyrics_write_with_settings(
            snapshot,
            draft.kind,
            &draft.text,
            &settings,
        ))
    }

    fn is_direct_pass_locked(&self, cx: &App) -> bool {
        let snap = self.viewer.host.services().app(cx).transport().state();
        snap.volume_locked
            || snap.signal_path.as_ref().is_some_and(|sp| {
                sp.bit_perfect_integer
                    || sp.dsp_suppressed_by_bit_perfect
                    || sp.bit_perfect_lock_reason.is_some()
            })
    }

    fn reset_tap_speed(&mut self, cx: &mut App) {
        if self.tap_speed_slow {
            self.tap_speed_slow = false;
            self.viewer
                .host
                .services()
                .app(cx)
                .transport()
                .set_playback_speed(NORMAL_PLAYBACK_SPEED);
        }
    }

    fn set_tap_speed_slow(&mut self, slow: bool, cx: &mut Context<Self>) {
        if slow && self.is_direct_pass_locked(cx) {
            self.reset_tap_speed(cx);
            cx.notify();
            return;
        }
        if self.tap_speed_slow == slow {
            return;
        }
        self.tap_speed_slow = slow;
        let speed = if self.tap_speed_slow {
            TAP_SLOW_SPEED
        } else {
            NORMAL_PLAYBACK_SPEED
        };
        self.viewer
            .host
            .services()
            .app(cx)
            .transport()
            .set_playback_speed(speed);
        cx.notify();
    }

    fn set_text_editing(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.text_editing_active != active {
            self.text_editing_active = active;
            self.viewer.host.services().note_text_editing(active, cx);
        }
    }

    fn release_text_editing(&mut self, cx: &mut Context<Self>) {
        self.set_text_editing(false, cx);
    }

    fn on_textarea_event(
        &mut self,
        input: &Entity<TextareaState>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Focus => self.set_text_editing(true, cx),
            InputEvent::Blur => {
                if self.editing_line.is_none() {
                    self.release_text_editing(cx);
                }
            }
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

    fn on_inline_input_event(
        &mut self,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Focus => self.set_text_editing(true, cx),
            InputEvent::Blur => {
                if self.editing_line.is_none() {
                    self.release_text_editing(cx);
                }
            }
            InputEvent::PressEnter { .. } => self.commit_inline_edit(window, cx),
            InputEvent::Change => {}
        }
    }

    fn on_tap_progress_event(
        &mut self,
        event: &SliderEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(track_id) = self.effective_track_id() else {
            return;
        };
        let duration = self.track_duration_secs(cx);
        if duration <= 0.0 {
            return;
        }
        match event {
            SliderEvent::Change(value) => {
                let fraction = f64::from(value.end()).clamp(0.0, 1.0);
                self.tap_scrubbing = true;
                self.tap_scrub_secs = (fraction * duration).clamp(0.0, duration);
                cx.notify();
            }
            SliderEvent::Release(value) => {
                let fraction = f64::from(value.end()).clamp(0.0, 1.0);
                let target_sec = (fraction * duration).clamp(0.0, duration);
                self.tap_scrubbing = false;
                self.tap_scrub_secs = target_sec;
                self.viewer
                    .host
                    .services()
                    .seek_or_play_track(track_id, target_sec, cx);
                ensure_playhead_timer(self, cx);
                cx.notify();
            }
        }
    }

    fn track_duration_secs(&self, cx: &App) -> f64 {
        let player = self.viewer.host.services().player(cx);
        if player.track_id() == self.effective_track_id() && player.duration.is_finite() {
            player.duration.max(0.0)
        } else {
            0.0
        }
    }

    fn displayed_audition_time(&self, cx: &App) -> (f64, f64) {
        let duration = self.track_duration_secs(cx);
        if self.tap_scrubbing {
            return (self.tap_scrub_secs.clamp(0.0, duration), duration);
        }
        let player = self.viewer.host.services().player(cx);
        if player.track_id() == self.effective_track_id() {
            let current = if player.current_time.is_finite() && player.current_time > 0.0 {
                player.current_time
            } else {
                0.0
            };
            (current, duration)
        } else {
            (0.0, 0.0)
        }
    }

    fn sync_tap_progress_slider(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tap_scrubbing {
            return;
        }
        let (current, duration) = self.displayed_audition_time(cx);
        let fraction = if duration > 0.0 {
            (current / duration).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        if (self.tap_progress_slider.read(cx).value().end() - fraction).abs() > PROGRESS_EPSILON {
            self.tap_progress_slider.update(cx, |slider, cx| {
                slider.set_value(fraction, window, cx);
            });
        }
    }

    fn on_host_event(&mut self, event: &HostEvent, cx: &mut Context<Self>) {
        match event {
            HostEvent::PlayerChanged(player) => {
                if self.tap_speed_slow && self.is_direct_pass_locked(cx) {
                    self.reset_tap_speed(cx);
                }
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
                self.reset_tap_speed(cx);
                self.editing_line = None;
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
        let pending_import = crate::take_pending_import(next.track_id);
        if next == self.state && !pending_import {
            return;
        }
        let track_changed = next.track_id != self.state.track_id;
        let mode_changed = next.mode != self.state.mode;
        let config_changed = next.config != self.state.config;
        self.state = next;
        if track_changed {
            self.reset_tap_speed(cx);
            self.editing_line = None;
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
                    self.reset_tap_speed(cx);
                    self.editing_line = None;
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
        if pending_import {
            self.import_file(cx);
        }
        cx.notify();
    }

    fn fresh_draft(&self) -> LyricsDraft {
        LyricsDraft::from_loaded(
            self.loaded(),
            self.viewer.plugin_settings().timestamp_precision,
        )
    }

    fn begin_edit_session(&mut self) {
        if self.draft.is_some() {
            return;
        }
        let draft = self.fresh_draft();
        self.editor_step = draft.default_step();
        self.editing_line = None;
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
        self.reset_tap_speed(cx);
        self.editing_line = None;
        self.release_text_editing(cx);
        self.draft = None;
        self.state.mode = LyricsMode::View;
        clear_tab_dirty(&self.viewer.tab_id, cx);
        self.viewer.host.services().drafts_changed(cx);
        self.persist_state(cx);
        load_track(self, cx);
        cx.notify();
    }

    fn set_editor_step(&mut self, step: EditorStep, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_line.is_some() {
            self.commit_inline_edit(window, cx);
        }
        if step == self.editor_step {
            return;
        }
        if let Some(draft) = &mut self.draft {
            match step {
                EditorStep::Sync => {
                    let current = draft.text.clone();
                    draft.set_raw_text(current);
                }
                EditorStep::Write => {
                    draft.sync_text_from_doc();
                }
            }
        }
        if step == EditorStep::Write {
            self.reset_tap_speed(cx);
        }
        self.editor_step = step;
        if step == EditorStep::Sync {
            self.tap_focus.focus(window, cx);
        }
        cx.notify();
    }

    fn clean_blank_lines(&mut self, cx: &mut Context<Self>) {
        let changed = self
            .draft
            .as_mut()
            .is_some_and(LyricsDraft::clean_blank_lines);
        if changed {
            self.mark_dirty(cx);
            cx.notify();
        }
    }

    fn begin_inline_edit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line_text) = self
            .draft
            .as_ref()
            .and_then(|draft| draft.doc.lines.get(index))
            .map(|line| line.text.clone())
        else {
            return;
        };
        if let Some(draft) = &mut self.draft {
            draft.selected_line = index;
        }
        self.editing_line = Some(index);
        self.inline_line_input.update(cx, |state, cx| {
            state.set_value(line_text, window, cx);
            state.focus(window, cx);
        });
        self.set_text_editing(true, cx);
        cx.notify();
    }

    fn commit_inline_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.editing_line.take() else {
            return;
        };
        let next_text = self.inline_line_input.read(cx).value().to_string();
        let changed = self
            .draft
            .as_mut()
            .is_some_and(|draft| draft.update_line_text(index, next_text));
        self.release_text_editing(cx);
        self.tap_focus.focus(window, cx);
        if changed {
            self.mark_dirty(cx);
        }
        cx.notify();
    }

    fn cancel_inline_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_line.take().is_some() {
            self.release_text_editing(cx);
            self.tap_focus.focus(window, cx);
            cx.notify();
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
        let snapshot = self.viewer.host.services().app(cx).transport().state();
        let time_ms = if snapshot.track_id == Some(track_id) {
            (snapshot.current_time * 1_000.0).round() as i64
        } else {
            let player = self.viewer.host.services().player(cx);
            if player.track_id() == Some(track_id) {
                (player.current_time * 1_000.0).round() as i64
            } else {
                0
            }
        };
        let Some(draft) = &mut self.draft else {
            return;
        };
        if draft.tap_current_line(time_ms) {
            self.mark_dirty(cx);
            cx.notify();
        }
    }

    fn backspace_stamp(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.draft else {
            return;
        };
        if draft.backspace_stamp_and_step_back() {
            self.mark_dirty(cx);
            cx.notify();
        }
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

    fn seek_relative(&mut self, delta_secs: f64, cx: &mut Context<Self>) {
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
        let max_dur = if snapshot.duration.is_finite() && snapshot.duration > 0.0 {
            snapshot.duration
        } else {
            f64::INFINITY
        };
        let next = (snapshot.current_time + delta_secs).clamp(0.0, max_dur);
        transport.seek_if_generation(next, generation);
    }

    fn nudge(&mut self, steps: i64, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.draft else {
            return;
        };
        if draft.nudge_selected_ms(steps * TAP_NUDGE_MS) {
            self.mark_dirty(cx);
            cx.notify();
        }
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
        if self.editing_line.is_some() && self.editing_line != Some(index) {
            self.editing_line = None;
            self.release_text_editing(cx);
        }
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

    fn sort_lines(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.draft else {
            return;
        };
        draft.sort_by_time();
        self.mark_dirty(cx);
        cx.notify();
    }

    fn revert(&mut self, cx: &mut Context<Self>) {
        self.editing_line = None;
        self.release_text_editing(cx);
        if let Some(draft) = &mut self.draft {
            draft.reset_to_original();
            self.editor_step = draft.default_step();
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
        let (_, save_target_override) = self.effective_write_settings();
        self.saving = true;
        cx.notify();
        let app = self.viewer.host.services().app(cx);
        let view = cx.weak_entity();
        spawn_atomic_write(
            &self.viewer.host,
            self.viewer.tab_id.clone(),
            cx,
            async move {
                app.save_track_lyrics(track_id, kind, text, save_target_override)
                    .await
            },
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
            self.reset_tap_speed(cx);
            self.editing_line = None;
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

    fn sync_textarea(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (text, placeholder) = match &self.draft {
            Some(draft) => (
                draft.text.clone(),
                self.viewer.host.t("lyrics.editor.writePlaceholder", cx),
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
            let draft = self.fresh_draft();
            self.editor_step = draft.default_step();
            self.editing_line = None;
            self.draft = Some(draft);
        }
    }

    fn on_plugin_settings_reloaded(&mut self, _cx: &mut Context<Self>) {
        let precision = self.viewer.plugin_settings().timestamp_precision;
        if let Some(draft) = &mut self.draft {
            draft.set_precision(precision);
        }
        if self.state.mode == LyricsMode::Edit
            && self.draft.as_ref().is_none_or(|draft| !draft.is_dirty())
        {
            let draft = self.fresh_draft();
            self.editor_step = draft.default_step();
            self.editing_line = None;
            self.draft = Some(draft);
        }
    }
}

impl Render for TrackLyricsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_textarea(window, cx);
        if self.state.mode == LyricsMode::Edit && self.editor_step == EditorStep::Sync {
            self.sync_tap_progress_slider(window, cx);
        }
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
                show_edit_button: true,
                editing,
                edit_disabled: self.effective_track_id().is_none() || (editing && self.saving),
            },
            |view, cx| {
                if view.state.mode == LyricsMode::Edit {
                    if view.saving {
                        return;
                    }
                    let dirty = view.draft.as_ref().is_some_and(LyricsDraft::is_dirty);
                    let plan = view.write_plan();
                    let can_save = plan.as_ref().is_some_and(|plan| plan.can_save);
                    if dirty && can_save {
                        view.save(cx);
                    } else if dirty {
                        if let Some(reason) = plan.and_then(|plan| plan.block_reason) {
                            let message = view
                                .viewer
                                .host
                                .t(crate::editor_raw::block_reason_key(reason), cx);
                            view.viewer
                                .host
                                .services()
                                .push_toast(message, ToastTone::Warn, cx);
                        }
                    } else {
                        view.exit_edit(cx);
                    }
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

fn window_action(
    entity: Entity<TrackLyricsView>,
    run: impl Fn(&mut TrackLyricsView, &mut Window, &mut Context<TrackLyricsView>) + 'static,
) -> Rc<dyn Fn(&mut Window, &mut App)> {
    Rc::new(move |window, cx| {
        entity.update(cx, |view, cx| run(view, window, cx));
    })
}
