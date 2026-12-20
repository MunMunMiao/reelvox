//! The settings writer: one FIFO of writes, run off the GPUI thread, reconciled by revision.
//!
//! Every settings write (theme, locale, columns, playback, reset, and the debounced workspace
//! persist) is queued here and runs one at a time, in order, on the background executor; a write
//! that carries playback settings or resets them runs on the player queue instead, so the live
//! gain stays ordered with player commands. A patch is shown locally before it is written: the
//! displayed settings are the newest backend snapshot with every outstanding patch laid over
//! it, so a failed write rolls back by dropping its patch.
//!
//! `AppService` returns each write's settings with the settings revision it committed. The state
//! applies a snapshot only when its revision is newer than the newest one applied, so a read
//! that finishes after a newer write cannot regress it, and ignores a `SettingsChanged` at or
//! below that revision: the write's own echo. A newer one comes from another writer; it is
//! re-read once no own write is outstanding (an own write's snapshot already includes it).
//!
//! The workspace has one writer too. Dock, tab, popout and window-geometry changes update the
//! local workspace (and its UI sidecars) and are persisted together once changes pause for
//! [`WORKSPACE_PERSIST_DEBOUNCE`]; while a persist is pending the local workspace wins over a
//! stored one.

use super::*;
use std::collections::VecDeque;
use std::path::PathBuf;

/// Quiet period before the workspace/layout is persisted.
pub(crate) const WORKSPACE_PERSIST_DEBOUNCE: Duration = Duration::from_millis(250);

type SettingsCompletion =
    Box<dyn FnOnce(Result<(), rv_core::RpcErrorPayload>, &mut Context<WorkbenchState>)>;
type SettingsResult = Result<Option<rv_core::SettingsSnapshot>, rv_core::RpcErrorPayload>;
type SettingsRunner = Box<dyn FnOnce(&AppService) -> SettingsResult + Send>;

pub(super) enum SettingsOp {
    /// Shown locally at once; `preserve_live_gain` keeps the player's live volume and mute.
    Patch {
        patch: Box<SettingsPatch>,
        preserve_live_gain: bool,
    },
    /// Shown when the service returns; replaces the local workspace.
    Reset(Vec<rv_core::SettingsKey>),
    /// The local workspace and dirty sidecars, captured when the write starts.
    Workspace,
}

impl SettingsOp {
    fn patch(&self) -> Option<&SettingsPatch> {
        match self {
            Self::Patch { patch, .. } => Some(patch.as_ref()),
            _ => None,
        }
    }

    fn touches_playback(&self) -> bool {
        match self {
            Self::Patch { patch, .. } => patch.playback.is_some(),
            Self::Reset(keys) => keys.contains(&rv_core::SettingsKey::Playback),
            Self::Workspace => false,
        }
    }
}

struct SettingsWrite {
    op: SettingsOp,
    complete: Option<SettingsCompletion>,
}

struct ActiveWrite {
    id: u64,
    write: SettingsWrite,
    /// Raised by a quit flush that writes this op itself; checked under the lock before the
    /// background run writes, so the older write can never land after the flush.
    superseded: Arc<Mutex<bool>>,
}

/// One workspace persist: the patch and the sidecar files to replace.
struct WorkspacePersist {
    patch: Option<SettingsPatch>,
    sidecars: Vec<(PathBuf, Vec<u8>)>,
}

/// Settings writer and reconciliation state of a [`WorkbenchState`].
pub(super) struct SettingsSync {
    /// The newest backend snapshot applied, and its revision.
    confirmed: AppSettings,
    revision: u64,
    queue: VecDeque<SettingsWrite>,
    active: Option<ActiveWrite>,
    next_id: u64,
    /// Newest change by another writer not yet covered by an applied snapshot.
    remote: Option<(u64, Vec<rv_core::SettingsKey>)>,
    refresh: Option<Task<()>>,
    /// The newest remote revision a re-read was started for. A read always sees at least the
    /// revision of an event already received, so it is never repeated for the same one.
    refreshed_for: u64,
    workspace_timer: Option<Task<()>>,
    /// The local workspace changed since the last persist captured it.
    pub(super) workspace_dirty: bool,
    pub(super) window_displays_dirty: bool,
    /// A quit flush is writing on the calling thread; nothing starts in the background.
    flushing: bool,
    /// What the last workspace persist captured: (workspace, displays).
    last_capture: (bool, bool),
    /// Run (deferred) once no settings write is queued or running.
    idle_waiters: Vec<Box<dyn FnOnce(&mut gpui_kit::App)>>,
    /// Fixtures that restart the workbench read the stored workspace right after a change;
    /// tests opt in to the debounce explicitly.
    #[cfg(test)]
    debounced_workspace: bool,
    #[cfg(test)]
    refreshes_started: usize,
    #[cfg(test)]
    refresh_gate: Option<futures::channel::oneshot::Receiver<()>>,
}

impl SettingsSync {
    pub(super) fn new(snapshot: &rv_core::SettingsSnapshot) -> Self {
        Self {
            confirmed: snapshot.settings.clone(),
            revision: snapshot.revision,
            queue: VecDeque::new(),
            active: None,
            next_id: 0,
            remote: None,
            refresh: None,
            refreshed_for: 0,
            workspace_timer: None,
            workspace_dirty: false,
            window_displays_dirty: false,
            flushing: false,
            last_capture: (false, false),
            idle_waiters: Vec::new(),
            #[cfg(test)]
            debounced_workspace: false,
            #[cfg(test)]
            refreshes_started: 0,
            #[cfg(test)]
            refresh_gate: None,
        }
    }

    fn outstanding(&self) -> impl Iterator<Item = &SettingsOp> {
        self.active
            .iter()
            .map(|active| &active.write.op)
            .chain(self.queue.iter().map(|write| &write.op))
    }

    fn writing(&self) -> bool {
        self.active.is_some() || !self.queue.is_empty()
    }
}

/// Lays the keys `patch` sets over `settings`; `Some(None)` (JSON null) leaves a key as is,
/// as the service does.
fn overlay(settings: &mut AppSettings, patch: &SettingsPatch) {
    if let Some(Some(locale)) = patch.locale {
        settings.locale = locale;
    }
    if let Some(Some(theme)) = patch.theme {
        settings.theme = theme;
    }
    if let Some(Some(color_theme)) = patch.color_theme {
        settings.color_theme = color_theme;
    }
    if let Some(Some(ui_font_size)) = patch.ui_font_size {
        settings.ui_font_size = ui_font_size;
    }
    if let Some(Some(library)) = &patch.library {
        settings.library = library.clone();
    }
    if let Some(Some(playback)) = &patch.playback {
        settings.playback = playback.clone();
    }
    if let Some(Some(proxy)) = &patch.proxy {
        settings.proxy = proxy.clone();
    }
    if let Some(Some(lyrics)) = patch.lyrics {
        settings.lyrics = lyrics;
    }
    if let Some(Some(transcode_presets)) = &patch.transcode_presets {
        settings.transcode_presets = transcode_presets.clone();
    }
    if let Some(Some(diagnostics)) = patch.diagnostics {
        settings.diagnostics = diagnostics;
    }
}

fn is_workspace_key(key: &rv_core::SettingsKey) -> bool {
    *key == rv_core::SettingsKey::Workspace
}

fn write_sidecar(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    let result = std::fs::write(&temporary, bytes).and_then(|()| std::fs::rename(&temporary, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

impl WorkbenchState {
    /// Queues a settings write; a patch is shown at once and rolled back if the write fails.
    pub(super) fn enqueue_settings_write(
        &mut self,
        op: SettingsOp,
        complete: Option<SettingsCompletion>,
        cx: &mut Context<Self>,
    ) {
        let shown = op.patch().is_some();
        self.settings_sync
            .queue
            .push_back(SettingsWrite { op, complete });
        if shown {
            self.rederive_settings();
            self.reapply_appearance(cx);
        }
        self.pump_settings_writes(cx);
    }

    fn pump_settings_writes(&mut self, cx: &mut Context<Self>) {
        if self.settings_sync.active.is_some() || self.settings_sync.flushing {
            return;
        }
        let Some(write) = self.settings_sync.queue.pop_front() else {
            return;
        };
        let id = self.settings_sync.next_id;
        self.settings_sync.next_id += 1;
        let on_player_queue = write.op.touches_playback();
        let runner = self.settings_runner(&write.op);
        let superseded = Arc::new(Mutex::new(false));
        let gate = Arc::clone(&superseded);
        let run = move |app: &AppService| {
            let superseded = gate.lock().unwrap_or_else(|poison| poison.into_inner());
            (!*superseded).then(|| runner(app))
        };
        self.settings_sync.active = Some(ActiveWrite {
            id,
            write,
            superseded,
        });
        if on_player_queue {
            let rx = self.app.playback().run_serialized(run);
            cx.spawn(async move |this: WeakEntity<Self>, cx| {
                let result = rx.await.ok().flatten();
                let _ = this.update(cx, |state, cx| state.finish_settings_write(id, result, cx));
            })
            .detach();
        } else {
            let app = Arc::clone(&self.app);
            let task = cx.background_spawn(async move { run(&app) });
            cx.spawn(async move |this: WeakEntity<Self>, cx| {
                let result = task.await;
                let _ = this.update(cx, |state, cx| state.finish_settings_write(id, result, cx));
            })
            .detach();
        }
    }

    /// The service call for `op`. A workspace persist captures the local workspace now.
    fn settings_runner(&mut self, op: &SettingsOp) -> SettingsRunner {
        match op {
            SettingsOp::Patch {
                patch,
                preserve_live_gain,
            } => {
                let patch = SettingsPatch::clone(patch);
                let preserve_gain = *preserve_live_gain
                    && patch
                        .playback
                        .as_ref()
                        .and_then(|p| p.as_ref())
                        .is_some_and(|playback| {
                            self.settings_sync.confirmed.playback.volume == playback.volume
                        });
                Box::new(move |app| {
                    let player = app.transport();
                    let live = preserve_gain.then(|| player.state());
                    let result = app.set_settings(patch);
                    if let Some(live) = live {
                        if live.volume != player.state().volume {
                            player.set_volume(live.volume);
                        }
                        if live.muted != player.state().muted {
                            player.set_muted(live.muted);
                        }
                    }
                    result.map(Some)
                })
            }
            SettingsOp::Reset(keys) => {
                let params = SettingsResetParams { keys: keys.clone() };
                Box::new(move |app| app.reset_settings(&params).map(Some))
            }
            SettingsOp::Workspace => {
                let persist = self.capture_workspace_persist();
                Box::new(move |app| {
                    for (path, bytes) in &persist.sidecars {
                        if let Err(error) = write_sidecar(path, bytes) {
                            tracing::warn!(%error, path = %path.display(), "could not persist window sidecar");
                        }
                    }
                    persist
                        .patch
                        .map(|patch| app.set_settings(patch))
                        .transpose()
                })
            }
        }
    }

    fn capture_workspace_persist(&mut self) -> WorkspacePersist {
        let sync = &mut self.settings_sync;
        let captured = (
            std::mem::take(&mut sync.workspace_dirty),
            std::mem::take(&mut sync.window_displays_dirty),
        );
        sync.last_capture = captured;
        let patch = (captured.0 && self.has_persisted_workspace).then(|| self.workspace_patch());
        let mut sidecars = Vec::new();
        let data_dir = self.app.data_dir();
        if captured.1
            && let Ok(bytes) = serde_json::to_vec(&self.window_displays)
        {
            sidecars.push((data_dir.join("window-displays.json"), bytes));
        }
        WorkspacePersist { patch, sidecars }
    }

    fn finish_settings_write(
        &mut self,
        id: u64,
        result: Option<SettingsResult>,
        cx: &mut Context<Self>,
    ) {
        if self
            .settings_sync
            .active
            .as_ref()
            .is_none_or(|active| active.id != id)
        {
            // A quit flush already wrote (and completed) this write.
            return;
        }
        let active = self.settings_sync.active.take().expect("active write");
        self.complete_settings_write(active.write, result.unwrap_or(Ok(None)), cx);
        self.pump_settings_writes(cx);
        self.refresh_settings_if_remote_changed(cx);
        self.wake_settings_idle_waiters(cx);
    }

    /// Includes a scheduled workspace persist so recovery cannot read an older tab list.
    pub(crate) fn settings_writes_idle(&self) -> bool {
        !self.settings_sync.writing() && self.settings_sync.workspace_timer.is_none()
    }

    /// Runs `waiter` (deferred) once every settings write has landed.
    pub(crate) fn when_settings_writes_idle(
        &mut self,
        waiter: impl FnOnce(&mut gpui_kit::App) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.settings_sync.idle_waiters.push(Box::new(waiter));
        self.wake_settings_idle_waiters(cx);
    }

    fn wake_settings_idle_waiters(&mut self, cx: &mut Context<Self>) {
        if !self.settings_writes_idle() {
            return;
        }
        for waiter in std::mem::take(&mut self.settings_sync.idle_waiters) {
            cx.defer(waiter);
        }
    }

    fn complete_settings_write(
        &mut self,
        write: SettingsWrite,
        result: SettingsResult,
        cx: &mut Context<Self>,
    ) {
        let outcome = result.as_ref().map(|_| ()).map_err(Clone::clone);
        let replace_workspace = matches!(write.op, SettingsOp::Reset(_));
        match result {
            Ok(Some(snapshot)) => {
                self.adopt_settings_snapshot(snapshot, replace_workspace, cx);
            }
            Ok(None) => self.rederive_settings(),
            Err(error) => {
                if matches!(write.op, SettingsOp::Workspace) {
                    // The local workspace stays the source of truth; the next persist retries.
                    self.settings_sync.workspace_dirty = true;
                }
                // The failed patch is no longer outstanding: rederiving rolls it back.
                self.rederive_settings();
                self.push_toast(error.to_string(), ToastTone::Err, cx);
            }
        }
        self.reapply_appearance(cx);
        if let Some(complete) = write.complete {
            complete(outcome, cx);
        }
    }

    /// Applies a backend snapshot if it is newer than the newest one applied. Returns whether
    /// it was. `replace_workspace` adopts the stored workspace even when the snapshot is stale
    /// (the newer confirmed one is used then).
    fn adopt_settings_snapshot(
        &mut self,
        snapshot: rv_core::SettingsSnapshot,
        replace_workspace: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let sync = &mut self.settings_sync;
        let fresh = snapshot.revision > sync.revision;
        if fresh {
            sync.revision = snapshot.revision;
            sync.confirmed = snapshot.settings;
        }
        let mut adopt_workspace = replace_workspace;
        // The snapshot covers the other writer's change: adopt its workspace unless a local
        // one is waiting to be persisted.
        let revision = sync.revision;
        if let Some((_, keys)) = sync.remote.take_if(|(remote, _)| *remote <= revision) {
            adopt_workspace |= keys.iter().any(is_workspace_key) && !self.local_workspace_pending();
        }
        self.rederive_settings();
        // A stored workspace equal to the workspace of record is this window's own persist,
        // echoed before its completion; only a reset or a different one replaces the local
        // workspace (which, without workspace restore, differs from the record on purpose).
        let confirmed = &self.settings_sync.confirmed;
        if adopt_workspace && (replace_workspace || confirmed.workspace != self.settings.workspace)
        {
            if replace_workspace {
                self.cancel_workspace_persist();
            }
            let confirmed = &self.settings_sync.confirmed;
            if confirmed.workspace != self.workspace {
                self.adopt_workspace(confirmed.workspace.clone(), cx);
            }
        }
        fresh
    }

    /// Displayed settings: the confirmed snapshot with every outstanding patch over it. The
    /// workspace stays local and changes only by adopting a stored workspace.
    fn rederive_settings(&mut self) {
        let mut settings = self.settings_sync.confirmed.clone();
        for patch in self
            .settings_sync
            .outstanding()
            .filter_map(SettingsOp::patch)
        {
            overlay(&mut settings, patch);
        }
        settings.workspace = std::mem::take(&mut self.settings.workspace);
        self.settings = settings;
    }

    /// A `SettingsChanged`: ignored at or below the newest applied revision (an own write's
    /// echo); otherwise another writer's change, re-read once no own write is outstanding.
    pub(super) fn on_settings_changed(
        &mut self,
        payload: &rv_core::SettingsChangedPayload,
        cx: &mut Context<Self>,
    ) {
        if payload.revision <= self.settings_sync.revision {
            return;
        }
        let remote = self
            .settings_sync
            .remote
            .get_or_insert_with(|| (payload.revision, Vec::new()));
        remote.0 = remote.0.max(payload.revision);
        for key in &payload.keys {
            if !remote.1.contains(key) {
                remote.1.push(*key);
            }
        }
        self.refresh_settings_if_remote_changed(cx);
    }

    fn refresh_settings_if_remote_changed(&mut self, cx: &mut Context<Self>) {
        let sync = &self.settings_sync;
        let Some(&(remote, _)) = sync.remote.as_ref() else {
            return;
        };
        if sync.writing()
            || sync.refresh.is_some()
            || remote <= sync.revision
            || remote <= sync.refreshed_for
        {
            return;
        }
        self.settings_sync.refreshed_for = remote;
        #[cfg(test)]
        {
            self.settings_sync.refreshes_started += 1;
        }
        #[cfg(test)]
        let gate = self.settings_sync.refresh_gate.take();
        let app = Arc::clone(&self.app);
        let read = cx.background_spawn(async move { app.settings_snapshot() });
        self.settings_sync.refresh = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let result = read.await;
            #[cfg(test)]
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            let _ = this.update(cx, |state, cx| {
                state.settings_sync.refresh = None;
                if let Ok(snapshot) = result
                    && state.adopt_settings_snapshot(snapshot, false, cx)
                {
                    state.reapply_appearance(cx);
                }
                // A newer change that arrived during the read is read again.
                state.refresh_settings_if_remote_changed(cx);
            });
        }));
    }

    /// Whether the local workspace has changes the store does not have yet.
    pub(super) fn local_workspace_pending(&self) -> bool {
        let sync = &self.settings_sync;
        sync.workspace_dirty
            || sync.workspace_timer.is_some()
            || sync
                .outstanding()
                .any(|op| matches!(op, SettingsOp::Workspace))
    }

    /// Whether a workspace or window-sidecar change is waiting to be persisted.
    pub fn workspace_persist_pending(&self) -> bool {
        (self.has_persisted_workspace && self.local_workspace_pending())
            || self.settings_sync.window_displays_dirty
    }

    /// Whether a queued or running write carries playback settings.
    pub(crate) fn has_pending_playback_settings(&self) -> bool {
        self.settings_sync
            .outstanding()
            .any(SettingsOp::touches_playback)
    }

    /// Marks the local workspace changed and persists it once changes pause.
    pub(super) fn schedule_workspace_persist(&mut self, cx: &mut Context<Self>) {
        if !self.has_persisted_workspace {
            return;
        }
        self.settings_sync.workspace_dirty = true;
        self.schedule_sidecar_persist(cx);
    }

    /// Persists dirty window sidecars (with the workspace, if dirty) once changes pause.
    pub(super) fn schedule_sidecar_persist(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        if !self.settings_sync.debounced_workspace {
            self.flush_pending_settings_writes(cx);
            return;
        }
        self.settings_sync.workspace_timer =
            Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
                cx.background_executor()
                    .timer(WORKSPACE_PERSIST_DEBOUNCE)
                    .await;
                let _ = this.update(cx, |state, cx| {
                    state.settings_sync.workspace_timer = None;
                    let queued = state
                        .settings_sync
                        .queue
                        .iter()
                        .any(|write| matches!(write.op, SettingsOp::Workspace));
                    if !queued {
                        state.enqueue_settings_write(SettingsOp::Workspace, None, cx);
                    }
                });
            }));
    }

    pub(super) fn cancel_workspace_persist(&mut self) {
        let sync = &mut self.settings_sync;
        sync.workspace_timer = None;
        sync.workspace_dirty = false;
        sync.queue
            .retain(|write| !matches!(write.op, SettingsOp::Workspace));
    }

    /// Writes every pending settings write now, in order, on the calling thread: the quit
    /// path, where nothing may be left behind (and tests asserting a stored value).
    pub fn flush_pending_settings_writes(&mut self, cx: &mut Context<Self>) {
        if self.settings_sync.flushing {
            return;
        }
        let mut writes = Vec::new();
        if let Some(active) = self.settings_sync.active.take() {
            // Waits for a run already writing; one not yet started now skips its write.
            *active
                .superseded
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = true;
            if matches!(active.write.op, SettingsOp::Workspace) {
                // Whether or not that run wrote what it captured, write the current state.
                let sync = &mut self.settings_sync;
                let (workspace, displays) = sync.last_capture;
                sync.workspace_dirty |= workspace;
                sync.window_displays_dirty |= displays;
            }
            writes.push(active.write);
        }
        writes.extend(self.settings_sync.queue.drain(..));
        let workspace_queued = writes
            .iter()
            .any(|write| matches!(write.op, SettingsOp::Workspace));
        self.settings_sync.workspace_timer = None;
        if !workspace_queued && self.workspace_persist_pending() {
            writes.push(SettingsWrite {
                op: SettingsOp::Workspace,
                complete: None,
            });
        }
        // Outstanding patches stay shown until their own write completes.
        self.settings_sync.queue.extend(writes);
        self.settings_sync.flushing = true;
        while let Some(write) = self.settings_sync.queue.pop_front() {
            let runner = self.settings_runner(&write.op);
            let result = runner(&self.app);
            self.complete_settings_write(write, result, cx);
        }
        self.settings_sync.flushing = false;
        self.drain_events(cx);
        self.wake_settings_idle_waiters(cx);
    }

    #[cfg(test)]
    pub(crate) fn enable_debounced_workspace_persist_for_test(&mut self) {
        self.settings_sync.debounced_workspace = true;
    }

    /// Settings re-reads started because another writer changed settings.
    #[cfg(test)]
    pub(crate) fn settings_refreshes_started_for_test(&self) -> usize {
        self.settings_sync.refreshes_started
    }

    /// Holds the next settings re-read after it read, until `gate` resolves.
    #[cfg(test)]
    pub(crate) fn gate_settings_refresh_for_test(
        &mut self,
        gate: futures::channel::oneshot::Receiver<()>,
    ) {
        self.settings_sync.refresh_gate = Some(gate);
    }

    /// The newest settings revision this state applied.
    #[cfg(test)]
    pub(crate) fn settings_revision_for_test(&self) -> u64 {
        self.settings_sync.revision
    }
}
