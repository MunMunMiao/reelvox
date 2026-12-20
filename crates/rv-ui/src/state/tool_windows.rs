//! Standalone `ToolWindow` OS lifecycle, plugin host creation, tab dirty/close dispatch,
//! playback bridge, transcode summaries, and track search/locate coordination.

use std::time::Instant;

use gpui_kit::{App, Context, Entity, Pixels, SharedString, Size, Window, px, size};
use rv_app::{PlaybackUiSnapshot, TranscodeJobPhase, TranscodeJobRecord};
use rv_components::ToastTone;
use rv_core::{
    OpenToolWindowInput, PlaybackMode, TabRecord, WindowBounds as StoredBounds, WindowIdParams,
    WorkspaceState,
};
use rv_plugin_api::{
    HostEvent, Invocation, LaunchPlan, NowPlaying, PlayerSnapshot, PluginHost, ReopenAction,
    SurfaceKind,
};

use super::{CoverTick, ToolWindowRecord, WorkbenchState};
use crate::app::SavedDisplay;
use crate::plugins::PluginRegistry;

const MAIN_DISPLAY_KEY: &str = "main";
const DEFAULT_TOOL_WINDOW_SIZE: Size<Pixels> = size(px(640.), px(520.));
const DSP_TOOL_WINDOW_DEFAULT_SIZE: Size<Pixels> = size(px(640.), px(460.));
const COMPACT_TOOL_BAR_HEIGHT: i32 = 28;

pub(crate) fn player_snapshot_from_ui(snap: &PlaybackUiSnapshot) -> PlayerSnapshot {
    PlayerSnapshot {
        status: snap.player_state.status,
        track: snap
            .playing_track
            .as_ref()
            .map(|row| NowPlaying {
                track_id: row.id,
                title: row.title.clone().unwrap_or_default(),
                artist: row.artist.clone(),
                has_cover: row.has_cover,
                cover_hash: row.cover_hash.clone(),
            })
            .or_else(|| {
                snap.player_state.track_id.map(|track_id| NowPlaying {
                    track_id,
                    title: snap.player_state.title.clone(),
                    artist: snap.player_state.artist.clone(),
                    has_cover: snap.player_state.has_cover,
                    cover_hash: snap.player_state.cover_hash.clone(),
                })
            }),
        current_time: snap.position_sec,
        duration: snap.player_state.duration,
        committed: snap.committed,
    }
}

/// Returns `true` when fields observed by shell/workbench views changed, ignoring pure playhead
/// ticks (`position_sec` / `current_time`) that only `PlaybackProgressView` and `PlayerChanged`
/// subscribers care about.
fn playback_snapshot_changed_for_workbench(
    prev: &PlaybackUiSnapshot,
    next: &PlaybackUiSnapshot,
) -> bool {
    if prev.committed != next.committed || prev.playing_track != next.playing_track {
        return true;
    }
    let a = &prev.player_state;
    let b = &next.player_state;
    a.status != b.status
        || a.track_id != b.track_id
        || a.title != b.title
        || a.artist != b.artist
        || a.album != b.album
        || a.has_cover != b.has_cover
        || a.cover_hash != b.cover_hash
        || a.container != b.container
        || a.codec != b.codec
        || a.bit_depth != b.bit_depth
        || a.sample_rate != b.sample_rate
        || a.bitrate != b.bitrate
        || a.duration.to_bits() != b.duration.to_bits()
        || a.volume.to_bits() != b.volume.to_bits()
        || a.muted != b.muted
        || a.mode != b.mode
        || a.queue != b.queue
        || a.error_message != b.error_message
        || a.signal_path != b.signal_path
        || a.volume_locked != b.volume_locked
        || a.volume_lock_reason != b.volume_lock_reason
}

pub(super) fn tool_display_key(entry_id: &str) -> String {
    format!("tool:{entry_id}")
}

fn sanitize_id_part(raw: &str) -> String {
    raw.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect()
}

impl WorkbenchState {
    pub(crate) fn sync_host_tabs(&self, cx: &mut Context<Self>) {
        let mut tabs = self.workspace.tabs.clone();
        let mut running_tabs: std::collections::HashSet<(String, String)> = self
            .workspace
            .tabs
            .values()
            .map(|tab| (tab.plugin.clone(), tab.run_id.clone()))
            .collect();
        for rec in self.tool_windows.values() {
            tabs.insert(rec.tab.id.clone(), rec.tab.clone());
            running_tabs.insert((rec.entry_id.clone(), rec.tab.run_id.clone()));
        }
        self.plugin_services.snapshot.update(cx, |snapshot, _| {
            snapshot.tabs = tabs;
            snapshot.running_tabs = running_tabs;
        });
    }

    pub(crate) fn cover_tick(&self) -> &Entity<CoverTick> {
        &self.cover_tick
    }

    pub(crate) fn viewer_transform_tick(&self) -> &Entity<u64> {
        &self.viewer_transform_tick
    }

    pub(crate) fn plugin_host(&self, tab_id: Option<SharedString>) -> PluginHost {
        let services: std::rc::Rc<crate::plugins::WorkbenchHost> =
            std::rc::Rc::clone(&self.plugin_services);
        PluginHost::new(services, tab_id)
    }

    pub(super) fn with_host_write_queue<R>(
        &mut self,
        tab_id: Option<SharedString>,
        cx: &mut Context<Self>,
        run: impl FnOnce(&PluginHost, &mut Context<Self>) -> R,
    ) -> R {
        struct ScopeExit {
            queue: crate::plugins::HostStateQueue,
            entered: bool,
        }
        impl Drop for ScopeExit {
            fn drop(&mut self) {
                if self.entered {
                    self.queue.exit();
                }
            }
        }
        let host = self.plugin_host(tab_id);
        let queue = self.plugin_services.pending_ops.clone();
        let entered = queue.enter();
        let guard = ScopeExit {
            queue: queue.clone(),
            entered,
        };
        let result = run(&host, cx);
        if guard.entered {
            loop {
                let ops = guard.queue.take_ops();
                if ops.is_empty() {
                    break;
                }
                for op in ops {
                    op(self, cx);
                }
            }
        }
        drop(guard);
        result
    }

    pub(crate) fn selection_invocation(&self) -> Invocation {
        Invocation {
            track_ids: self.selected_track_ids.to_vec(),
            worklist_id: self.active_worklist_id(),
            arg: None,
        }
    }

    fn launch_planned_entry(
        &mut self,
        entry_id: &str,
        command_id: Option<&str>,
        invocation: Option<&Invocation>,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if self.is_welcome_active() {
            return None;
        }
        let entry = PluginRegistry::global(cx).entry(entry_id)?.clone();
        let canonical_id = entry.manifest().id;
        let plan =
            self.with_host_write_queue(None, cx, |host, cx| match (command_id, invocation) {
                (Some(cmd), Some(inv)) => entry.plan_command(cmd, inv.clone(), host, cx),
                _ => entry.plan_default(host, cx),
            })?;
        let default_size = match entry.manifest().surface {
            SurfaceKind::ToolWindow { default_size } => default_size,
            SurfaceKind::CanvasBlock { .. } => DEFAULT_TOOL_WINDOW_SIZE,
        };
        if command_id.is_none() {
            return Some(self.open_tool_window_for_tab(
                canonical_id,
                plan,
                None,
                None,
                default_size,
                cx,
            ));
        }
        match entry.manifest().surface {
            SurfaceKind::CanvasBlock { .. } => {
                if let Some(existing) = self
                    .workspace
                    .find_tab_by_run_id(canonical_id, &plan.run_id)
                    .cloned()
                {
                    Some(self.reopen_canvas_tab(existing, plan, command_id, invocation, cx))
                } else {
                    Some(self.open_tool_window_for_tab(
                        canonical_id,
                        plan,
                        command_id,
                        invocation,
                        default_size,
                        cx,
                    ))
                }
            }
            SurfaceKind::ToolWindow { default_size } => Some(self.open_tool_window_for_tab(
                canonical_id,
                plan,
                command_id,
                invocation,
                default_size,
                cx,
            )),
        }
    }

    pub fn launch_default_entry(
        &mut self,
        entry_id: &str,
        _ignored: Option<()>,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        self.launch_planned_entry(entry_id, None, None, cx)
    }

    pub fn open_entry_in_tool_window(
        &mut self,
        entry_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if self.is_welcome_active() {
            return None;
        }
        let entry = PluginRegistry::global(cx).entry(entry_id)?.clone();
        let canonical_id = entry.manifest().id;
        let default_size = match entry.manifest().surface {
            SurfaceKind::ToolWindow { default_size } => default_size,
            SurfaceKind::CanvasBlock { .. } => DEFAULT_TOOL_WINDOW_SIZE,
        };
        let plan = self.with_host_write_queue(None, cx, |host, cx| entry.plan_default(host, cx))?;
        Some(self.open_tool_window_for_tab(canonical_id, plan, None, None, default_size, cx))
    }

    pub fn run_plugin_command(
        &mut self,
        entry_id: &str,
        command_id: &str,
        invocation: Invocation,
        _ignored: Option<()>,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        self.launch_planned_entry(entry_id, Some(command_id), Some(&invocation), cx)
    }

    pub fn open_tool_window_for_tab(
        &mut self,
        entry_id: &'static str,
        plan: LaunchPlan,
        command_id: Option<&str>,
        invocation: Option<&Invocation>,
        _default_size: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> String {
        if let Some((window_id, existing)) = self
            .tool_windows
            .iter()
            .find(|(_, rec)| rec.entry_id == entry_id && rec.tab.run_id == plan.run_id)
            .map(|(wid, rec)| (wid.clone(), rec.clone()))
        {
            if let Some(entry) = PluginRegistry::global(cx).entry(entry_id).cloned() {
                let tab_id: SharedString = existing.tab.id.clone().into();
                let action = self.with_host_write_queue(Some(tab_id), cx, |host, cx| {
                    entry.on_reopen(&existing.tab, command_id, invocation, &plan, host, cx)
                });
                match action {
                    ReopenAction::Focus | ReopenAction::Stay => {}
                }
            }
            let title = self
                .tool_windows
                .get(&window_id)
                .map(|r| self.tab_title(&r.tab, cx))
                .unwrap_or_else(|| entry_id.to_owned());
            let bounds = self
                .tool_windows
                .get(&window_id)
                .and_then(|r| r.bounds.clone());
            let _ = self.app.open_tool_window(&OpenToolWindowInput {
                window_id,
                tab_id: existing.tab.id.clone(),
                title,
                bounds,
            });
            self.schedule_window_reconcile(cx);
            return existing.tab.id;
        }

        let tab_id = self.allocate_tab_id(entry_id);
        let window_id = format!(
            "tool-{}-{}",
            sanitize_id_part(entry_id),
            sanitize_id_part(&plan.run_id)
        );
        let record = TabRecord {
            id: tab_id.clone(),
            plugin: entry_id.to_owned(),
            run_id: plan.run_id,
            title: plan.title,
            state: plan.state,
        };
        let saved_bounds = self
            .window_displays
            .get(&tool_display_key(entry_id))
            .map(|rec| rec.bounds.clone());
        let title = self.tab_title(&record, cx);
        self.tool_windows.insert(
            window_id.clone(),
            ToolWindowRecord {
                window_id: window_id.clone(),
                entry_id: entry_id.to_owned(),
                tab: record,
                bounds: saved_bounds.clone(),
            },
        );
        let _ = self.app.open_tool_window(&OpenToolWindowInput {
            window_id,
            tab_id: tab_id.clone(),
            title,
            bounds: saved_bounds,
        });
        self.sync_host_tabs(cx);
        self.reconcile_tab_visibility(Instant::now(), cx);
        self.schedule_window_reconcile(cx);
        cx.notify();
        tab_id
    }

    pub fn tool_windows(&self) -> &std::collections::BTreeMap<String, ToolWindowRecord> {
        &self.tool_windows
    }

    pub fn tool_window(&self, window_id: &str) -> Option<&ToolWindowRecord> {
        self.tool_windows.get(window_id)
    }

    pub fn tool_window_tab(&self, window_id: &str) -> Option<&TabRecord> {
        self.tool_windows.get(window_id).map(|rec| &rec.tab)
    }

    pub fn tool_window_id_for_tab(&self, tab_id: &str) -> Option<String> {
        self.tool_windows
            .values()
            .find(|rec| rec.tab.id == tab_id)
            .map(|rec| rec.window_id.clone())
    }

    pub fn tool_window_pane_size(
        &self,
        tab_id: &str,
        window: &Window,
        cx: &App,
    ) -> Option<Size<Pixels>> {
        let rec = self
            .tool_windows
            .values()
            .find(|rec| rec.tab.id == tab_id)?;
        let bar_h = if rec.entry_id == rv_plugin_dsp::WINDOW_ID {
            COMPACT_TOOL_BAR_HEIGHT
        } else {
            rv_core::TOP_BAR_HEIGHT
        };
        if crate::app::is_tool_window_handle(&rec.window_id, window.window_handle(), cx) {
            let vp = window.viewport_size();
            return Some(size(
                px(f32::from(vp.width).max(1.0)),
                px((f32::from(vp.height) - bar_h as f32).max(1.0)),
            ));
        }
        rec.bounds.as_ref().map(|b| {
            size(
                px(b.width.max(1) as f32),
                px((b.height - i64::from(bar_h)).max(1) as f32),
            )
        })
    }

    pub fn tool_window_requires_confirm(&self, window_id: &str, cx: &App) -> bool {
        let Some(record) = self.tool_windows.get(window_id) else {
            return false;
        };
        self.tab_dirty(&record.tab.id, cx) || self.tab_has_critical_job(&record.tab.id)
    }

    pub fn request_close_tool_window(
        &mut self,
        window_id: &str,
        force: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !force && self.tool_window_requires_confirm(window_id, cx) {
            return false;
        }
        self.finish_close_tool_window(window_id, cx);
        true
    }

    pub fn finish_close_tool_window(&mut self, window_id: &str, cx: &mut Context<Self>) {
        if let Some(removed) = self.tool_windows.remove(window_id) {
            let tab_id = removed.tab.id.clone();
            self.sync_host_tabs(cx);
            self.retire_tab_runtime(&tab_id, cx);
            let _ = self.app.close_tool_window(&WindowIdParams {
                window_id: window_id.to_owned(),
            });
            self.plugin_services.emit(
                HostEvent::TabClosed {
                    tab_id: tab_id.into(),
                },
                cx,
            );
            self.schedule_window_reconcile(cx);
            cx.notify();
        }
    }

    pub(crate) fn note_tool_window_bounds(
        &mut self,
        entry_id: &str,
        bounds: StoredBounds,
        display: Option<SavedDisplay>,
        cx: &mut Context<Self>,
    ) {
        for rec in self.tool_windows.values_mut() {
            if rec.entry_id == entry_id {
                rec.bounds = Some(bounds.clone());
            }
        }
        if let Some(display) = display {
            self.window_displays.insert(
                tool_display_key(entry_id),
                crate::app::WindowDisplayRecord { bounds, display },
            );
            self.settings_sync.window_displays_dirty = true;
            self.schedule_sidecar_persist(cx);
        }
    }

    pub(crate) fn tool_window_default_or_saved_bounds(
        &self,
        window_id: &str,
        cx: &App,
    ) -> (Option<StoredBounds>, Option<SavedDisplay>, Size<Pixels>) {
        let Some(rec) = self.tool_windows.get(window_id) else {
            return (None, None, DEFAULT_TOOL_WINDOW_SIZE);
        };
        let fallback_size = if rec.entry_id == rv_plugin_dsp::WINDOW_ID {
            DSP_TOOL_WINDOW_DEFAULT_SIZE
        } else {
            DEFAULT_TOOL_WINDOW_SIZE
        };
        let default_size = PluginRegistry::global(cx)
            .entry(&rec.entry_id)
            .and_then(|entry| match entry.manifest().surface {
                SurfaceKind::ToolWindow { default_size } => Some(default_size),
                SurfaceKind::CanvasBlock { .. } => None,
            })
            .unwrap_or(fallback_size);
        let saved = self.window_displays.get(&tool_display_key(&rec.entry_id));
        let bounds = saved
            .map(|s| s.bounds.clone())
            .or_else(|| rec.bounds.clone());
        let display = saved.map(|s| s.display.clone());
        (bounds, display, default_size)
    }

    pub(crate) fn save_window_geometry(
        &mut self,
        key: Option<&str>,
        bounds: StoredBounds,
        display: Option<SavedDisplay>,
        cx: &mut Context<Self>,
    ) {
        match key {
            Some(entry_id) => {
                self.note_tool_window_bounds(entry_id, bounds, display, cx);
            }
            None => {
                if !self.has_persisted_workspace {
                    self.workspace.main_window_bounds = Some(bounds);
                    return;
                }
                self.workspace.main_window_bounds = Some(bounds.clone());
                self.settings.workspace.main_window_bounds = Some(bounds.clone());
                if let Some(display) = display {
                    self.window_displays.insert(
                        MAIN_DISPLAY_KEY.to_owned(),
                        crate::app::WindowDisplayRecord { bounds, display },
                    );
                    self.settings_sync.window_displays_dirty = true;
                }
                self.schedule_workspace_persist(cx);
            }
        }
    }

    pub fn set_main_window_bounds(&mut self, bounds: StoredBounds, cx: &mut Context<Self>) {
        self.save_window_geometry(None, bounds, None, cx);
    }

    pub(crate) fn saved_display(
        &self,
        key: Option<&str>,
        bounds: &StoredBounds,
    ) -> Option<SavedDisplay> {
        let lookup = match key {
            Some(id) => tool_display_key(id),
            None => MAIN_DISPLAY_KEY.to_owned(),
        };
        let record = self
            .window_displays
            .get(&lookup)
            .or_else(|| key.and_then(|raw| self.window_displays.get(raw)))?;
        (&record.bounds == bounds).then(|| record.display.clone())
    }

    fn tab_record_mut(&mut self, tab_id: &str) -> Option<(&mut TabRecord, bool)> {
        if let Some(tab) = self.workspace.tabs.get_mut(tab_id) {
            return Some((tab, true));
        }
        self.tool_windows
            .values_mut()
            .find(|rec| rec.tab.id == tab_id)
            .map(|rec| (&mut rec.tab, false))
    }

    pub(crate) fn update_tab_state(
        &mut self,
        tab_id: &str,
        value: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let Some((tab, is_workspace)) = self.tab_record_mut(tab_id) else {
            return;
        };
        if tab.state == value {
            return;
        }
        tab.state = value;
        self.sync_host_tabs(cx);
        if is_workspace && self.workspace_published {
            self.settings.workspace = self.workspace.clone();
            self.schedule_workspace_persist(cx);
        }
        self.sync_quit_guard(cx);
        self.plugin_services.emit(
            HostEvent::TabStateChanged {
                tab_id: tab_id.to_owned().into(),
            },
            cx,
        );
        cx.notify();
    }

    pub(crate) fn update_tab_state_quiet(&mut self, tab_id: &str, value: serde_json::Value) {
        if let Some((tab, _)) = self.tab_record_mut(tab_id) {
            tab.state = value;
        }
    }

    pub(crate) fn set_tab_title(&mut self, tab_id: &str, title: Option<String>) {
        if let Some((tab, _)) = self.tab_record_mut(tab_id) {
            tab.title = title;
        }
    }

    pub(crate) fn tab_dirty(&self, tab_id: &str, cx: &App) -> bool {
        let registry = PluginRegistry::global(cx);
        self.find_tab_record(tab_id)
            .is_some_and(|tab| registry.has_unsaved_changes(&tab, cx))
    }

    pub(crate) fn has_dirty_tabs(&self, cx: &App) -> bool {
        let registry = PluginRegistry::global(cx);
        self.workspace
            .tabs
            .values()
            .any(|tab| registry.has_unsaved_changes(tab, cx))
            || self
                .tool_windows
                .values()
                .any(|rec| registry.has_unsaved_changes(&rec.tab, cx))
    }

    pub(crate) fn keep_local_drafts(
        &self,
        mut next: WorkspaceState,
        cx: &mut App,
    ) -> (WorkspaceState, bool) {
        let mut kept = false;
        let entries = PluginRegistry::global(cx).entry_map();
        for (tab_id, target_tab) in &mut next.tabs {
            if let Some(entry) = entries.get(target_tab.plugin.as_str()) {
                let previous = self.workspace.tabs.get(tab_id);
                if entry.reconcile_replaced_tab(previous, target_tab, cx) {
                    kept = true;
                }
            }
        }
        (next, kept)
    }

    pub fn rebind_tab_run_id(
        &mut self,
        tab_id: &str,
        new_run_id: String,
        cx: &mut Context<Self>,
    ) -> bool {
        self.rebind_tab_run_id_anywhere(tab_id, new_run_id, cx)
    }

    pub(crate) fn tab_title(&self, tab: &TabRecord, cx: &App) -> String {
        if let Some(title) = &tab.title {
            return title.clone();
        }
        PluginRegistry::global(cx).entry(&tab.plugin).map_or_else(
            || tab.plugin.clone(),
            |entry| self.t(entry.manifest().name_key),
        )
    }

    pub(crate) fn sync_canvas_layout_slice(&mut self, cx: &mut Context<Self>) {
        let rtl = self.is_rtl();
        let menu_h = self.in_window_menu_height();
        let workspace = self.workspace.clone();
        let entries = PluginRegistry::global(cx).entry_map();
        self.canvas_layout.update(cx, |slice, cx| {
            slice.sync(rtl, menu_h, &workspace, Some(&entries), cx);
        });
    }

    pub(crate) fn find_tab_record(&self, tab_id: &str) -> Option<TabRecord> {
        self.workspace
            .tabs
            .get(tab_id)
            .cloned()
            .or_else(|| self.tool_window_tab_by_id(tab_id).cloned())
    }

    fn tool_window_tab_by_id(&self, tab_id: &str) -> Option<&TabRecord> {
        self.tool_windows
            .values()
            .find(|rec| rec.tab.id == tab_id)
            .map(|rec| &rec.tab)
    }

    pub(crate) fn rebind_tab_run_id_anywhere(
        &mut self,
        tab_id: &str,
        new_run_id: String,
        cx: &mut Context<Self>,
    ) -> bool {
        if new_run_id.trim().is_empty() {
            return false;
        }
        let Some(plugin) = self
            .workspace
            .tabs
            .get(tab_id)
            .map(|t| t.plugin.clone())
            .or_else(|| self.tool_window_tab_by_id(tab_id).map(|t| t.plugin.clone()))
        else {
            return false;
        };
        let collides = self
            .workspace
            .tabs
            .values()
            .any(|t| t.id != tab_id && t.plugin == plugin && t.run_id == new_run_id)
            || self.tool_windows.values().any(|rec| {
                rec.tab.id != tab_id && rec.tab.plugin == plugin && rec.tab.run_id == new_run_id
            });
        if collides {
            return false;
        }
        let Some((tab, is_workspace)) = self.tab_record_mut(tab_id) else {
            return false;
        };
        if tab.run_id == new_run_id {
            return true;
        }
        tab.run_id = new_run_id;
        if is_workspace {
            self.publish_workspace(cx);
        } else {
            self.sync_host_tabs(cx);
        }
        self.plugin_services.emit(
            HostEvent::TabStateChanged {
                tab_id: tab_id.to_owned().into(),
            },
            cx,
        );
        if !is_workspace {
            cx.notify();
        }
        true
    }

    pub fn request_remove_canvas_tab(&mut self, tab_id: String, cx: &mut Context<Self>) {
        self.request_close_tab_anywhere(tab_id, cx);
    }

    pub fn transcode_jobs(&self) -> &[TranscodeJobRecord] {
        &self.transcode_jobs
    }

    #[cfg(test)]
    pub(crate) fn set_transcode_jobs_for_test(
        &mut self,
        jobs: Vec<TranscodeJobRecord>,
        cx: &mut Context<Self>,
    ) {
        self.transcode_jobs = jobs;
        self.sync_quit_guard(cx);
        cx.notify();
    }

    pub fn active_transcode_summary(&self) -> Option<(usize, usize)> {
        let mut active = false;
        let mut processed = 0usize;
        let mut total = 0usize;
        for job in &self.transcode_jobs {
            match &job.phase {
                TranscodeJobPhase::Queued => {
                    active = true;
                    total = total.saturating_add(job.track_ids.len().max(1));
                }
                TranscodeJobPhase::Running {
                    processed: done,
                    total: count,
                    ..
                } => {
                    active = true;
                    processed = processed.saturating_add(*done);
                    total = total.saturating_add((*count).max(1));
                }
                TranscodeJobPhase::Completed(_)
                | TranscodeJobPhase::Cancelled
                | TranscodeJobPhase::Failed(_) => {}
            }
        }
        active.then_some((processed.min(total), total.max(1)))
    }

    pub fn playback_snapshot(&self) -> &PlaybackUiSnapshot {
        &self.playback_snapshot
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_playback_preview(
        &mut self,
        player_state: rv_audio::PlayerStateSnapshot,
        playing_track: Option<rv_core::TrackRow>,
        cx: &mut Context<Self>,
    ) {
        self.app
            .playback()
            .set_preview_for_test(player_state, playing_track);
        self.refresh_playback_snapshot(cx);
    }

    #[cfg(test)]
    pub(crate) fn plugin_player_snapshot(&self) -> PlayerSnapshot {
        player_snapshot_from_ui(&self.playback_snapshot)
    }

    pub(crate) fn refresh_playback_snapshot(&mut self, cx: &mut Context<Self>) {
        let prev_mode = self.playback_snapshot.player_state.mode;
        let next = self.app.playback().snapshot();
        let workbench_changed =
            playback_snapshot_changed_for_workbench(&self.playback_snapshot, &next);
        let plugin_snap = player_snapshot_from_ui(&next);
        self.playback_snapshot = next;
        let player_slice_changed = self.plugin_services.snapshot.read(cx).player != plugin_snap;
        if player_slice_changed {
            self.plugin_services.snapshot.update(cx, |snapshot, _| {
                snapshot.player = plugin_snap.clone();
            });
        }
        let emit_player = match self.last_emitted_player.as_ref() {
            None => true,
            Some(prev) => {
                prev.status != plugin_snap.status
                    || prev.track != plugin_snap.track
                    || prev.duration != plugin_snap.duration
                    || prev.committed != plugin_snap.committed
                    || (prev.current_time - plugin_snap.current_time).abs() > 0.25
            }
        };
        if emit_player {
            self.last_emitted_player = Some(plugin_snap.clone());
            self.plugin_services
                .emit(HostEvent::PlayerChanged(plugin_snap), cx);
        }
        if self.playback_snapshot.player_state.mode != prev_mode {
            self.reapply_appearance(cx);
        } else if workbench_changed {
            cx.notify();
        }
    }

    pub fn toggle_play_pause(&mut self, cx: &mut Context<Self>) {
        if self.playback_snapshot.player_state.status == rv_audio::PlayerStatus::Idle
            && self.playback_snapshot.player_state.track_id.is_none()
            && let Some(target) = self
                .active_track_id
                .or_else(|| self.selected_track_ids.first().copied())
                .or_else(|| self.track_row_ids.first().copied())
        {
            self.play_or_toggle_track(target, Some(self.query.clone()), cx);
            return;
        }
        self.app.playback().toggle_play_pause();
        self.refresh_playback_snapshot(cx);
    }

    pub fn stop_playback(&mut self, cx: &mut Context<Self>) {
        self.app.playback().stop();
        self.refresh_playback_snapshot(cx);
    }

    pub fn toggle_spacebar_playback(&mut self, cx: &mut Context<Self>) {
        if self.is_welcome_active() || self.modal_open() || self.text_editing() {
            return;
        }
        self.toggle_play_pause(cx);
    }

    pub fn play_next(&mut self, cx: &mut Context<Self>) {
        self.app.playback().play_next();
        self.refresh_playback_snapshot(cx);
    }

    pub fn play_previous(&mut self, cx: &mut Context<Self>) {
        self.app.playback().play_previous();
        self.refresh_playback_snapshot(cx);
    }

    pub fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.app.playback().toggle_mute();
        self.refresh_playback_snapshot(cx);
    }

    pub fn preview_volume(&mut self, gain: f64, cx: &mut Context<Self>) {
        self.app.playback().preview_volume(gain);
        self.refresh_playback_snapshot(cx);
    }

    pub fn set_volume(&mut self, gain: f64, cx: &mut Context<Self>) {
        self.settings.playback.volume = gain.clamp(0.0, 1.0);
        self.app.playback().commit_volume(gain);
        self.refresh_playback_snapshot(cx);
    }

    pub fn play_or_toggle_track(
        &mut self,
        track_id: i64,
        queue_query: Option<rv_core::LibraryQuery>,
        cx: &mut Context<Self>,
    ) {
        self.active_track_id = Some(track_id);
        self.app
            .playback()
            .play_or_toggle_track(track_id, queue_query);
        self.refresh_playback_snapshot(cx);
    }

    pub fn play_track_at(&mut self, track_id: i64, seconds: f64, cx: &mut Context<Self>) {
        self.app.playback().seek_or_play_track(track_id, seconds);
        self.refresh_playback_snapshot(cx);
    }

    pub fn set_playback_mode(&mut self, mode: PlaybackMode, cx: &mut Context<Self>) {
        let mut playback = self.settings.playback.clone();
        if playback.mode == mode && self.playback_snapshot.player_state.mode == mode {
            return;
        }
        playback.mode = mode;
        self.write_patch(
            rv_core::SettingsPatch {
                playback: Some(Some(playback)),
                ..Default::default()
            },
            cx,
        );
    }

    pub fn search_query(&self) -> Option<&SharedString> {
        self.search_query.as_ref()
    }

    pub fn set_search_query(&mut self, query: Option<SharedString>, cx: &mut Context<Self>) {
        let normalized = query.filter(|q| !q.trim().is_empty());
        if self.search_query == normalized {
            return;
        }
        self.search_query = normalized.clone();
        self.plugin_services.search_query.update(cx, |slot, _| {
            *slot = normalized;
        });
        self.plugin_services.emit(HostEvent::SearchQueryChanged, cx);
        cx.notify();
    }

    pub fn report_locate_result(&mut self, track_id: i64, found: bool, cx: &mut Context<Self>) {
        if found {
            if self.pending_locate_track_id == Some(track_id) {
                self.pending_locate_track_id = None;
            }
            self.plugin_services
                .emit(HostEvent::LocateFinished { track_id }, cx);
        } else {
            self.push_toast(self.t("library.locate.missing"), ToastTone::Warn, cx);
            self.plugin_services
                .emit(HostEvent::LocateFailed { track_id }, cx);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn player_worker_idle_for_test(&self) -> bool {
        self.app.playback().snapshot().committed
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn tab_dirty_for_test(&self, tab_id: &str, cx: &App) -> bool {
        self.tab_dirty(tab_id, cx)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn find_tab_record_for_test(&self, tab_id: &str) -> Option<TabRecord> {
        self.find_tab_record(tab_id)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn audio_tap_for_test(&self) -> rv_audio::AudioTap {
        self.app.transport().audio_tap()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn seek_for_test(&mut self, seconds: f64, cx: &mut Context<Self>) {
        self.app.playback().seek(seconds);
        self.refresh_playback_snapshot(cx);
    }
}
