# Plugin Tab Lifecycle, Audio-Stream Driven Analyzers, and Playback Sync Redesign

- **Date:** 2026-12-07
- **Status:** Ready for Approval
- **Scope:** Project 1 of 2 (Project 2: Multi-Process Worker Isolation for `rv-taglib` & Offline `spectrogram` follows immediately after Project 1 lands)

---

## 1. Intent & Why

Two tightly coupled problems surfaced in daily use of `reelvox`'s built-in dock plugins:

1. **Broken playback transitions across real-time analyzers and playback-aware plugins**:
   - Clicking **Stop** leaves the oscilloscope and spectrum analyzer frozen on the last ~341 ms of audio, prevents the peak meter from entering Idle, and locks all three into an infinite 60 FPS repaint loop.
   - The root cause is architectural:
     - `rv-audio`'s `OutputEngine::stop_output()` retires the voice and immediately suspends the hardware/headless stream before the RT callback can run again, leaving `AudioTapHub.signal_active == true` and `TapHistory` full of stale samples. The same bug hits playback errors (`fail()`), CUE-end seeks, and 0 ms pause grace.
     - `OscilloscopeAnalyzer::update` never clears its trail buffer or correlation when inactive; `SpectrumAnalyzer::is_settled` and `PeakMeterEngine::is_settled` never settle under `Infinite` peak hold modes.
     - `WorkbenchState` emits `HostEvent::PlayerChanged` on optimistic UI updates before the background player command runs on the audio thread, and suppresses the post-commit emission because `(track_id, status)` matches the optimistic snapshot. Plugins (`lyrics`, `spectrogram`) that query `app.transport().state()` on `PlayerChanged` read stale pre-command state, causing lyrics scrolling and spectrogram playheads to freeze on Resume, track switch, pinned-tab play, and paused-state Stop/Seek.
   - Real-time audio instruments (`oscilloscope`, `spectrum`, `peak-meter`) should be driven **purely by the physical audio stream** (`AudioTap`), not by branching on playback UI state (`PlayerStatus`).

2. **Destructive tab remounting & missing browser-like tab lifecycle**:
   - Today `DockTabBody` stores only a single `mounted: Option<(String, MountedView)>`, and `DockZoneView` runs `self.groups.clear()` when a dock zone collapses. Switching between tabs in a group (e.g. Lyrics ↔ Peak Meter), dragging a tab between groups, or collapsing a dock destroys and recreates the plugin view from scratch every time.
   - Plugins have no way to know whether they are currently visible or hidden, so live views cannot hibernate (release `AudioTapLease`, pause playhead timers) when hidden while letting background-work plugins (`transcode`, `chat`) keep running.
   - The current `begin_long_task` / `end_long_task` pair is a static refcount with no liveness check: if a background task hangs or forgets to end, the quit guard stays wedged forever and the host cannot detect or abort stalled tab work.

---

## 2. Goals, Non-Goals, and Anti-Goals

### Goals
- **Destructive, clean-break rewrite**: Replace broken APIs (`signal_active: bool`, `begin_long_task`/`end_long_task`, `NowPlaying`-only `PlayerChanged`, single-slot `DockTabBody`, and `transcode`'s detached `ACTIVE_JOB = ""` workaround) outright with **zero legacy compatibility shims**.
- **Strict Browser-Like Tab Lifecycle**:
  - Lazy creation on first activation; keep-alive across tab switches, same-window group moves/splits, and dock collapse/expand.
  - Explicit `Visible` / `Hidden` lifecycle events so plugins choose whether to hibernate when hidden or keep working.
  - Heartbeat-based **Keep-Alive leases** (`KeepAliveKind::{BackgroundWork, CriticalJob, AtomicWrite}` with TTL): active background tasks renew their lease on real progress/heartbeats; completion releases immediately; stalled/hung tasks expire automatically so the host detects stalls, clears the quit guard, and aborts cancellable registered tasks.
  - **Host-owned Per-Tab Task Registry & Close Semantics**:
    - Host tracks cancellable per-tab Tokio `AbortHandle`s and cooperative cancel callbacks so closing or auto-discarding a tab cleanly terminates its background tasks.
    - Explicit tab close (`×` / `⌘W`) follows strict browser-tab semantics:
      - Tabs with unsaved edits and/or an active `CriticalJob` (e.g. `transcode`) prompt for confirmation before closing; confirming cancels the job and closes the tab.
      - Tabs with `BackgroundWork` (e.g. `spectrogram` decode, `chat` stream) cancel their work immediately on close without blocking.
      - In-flight `AtomicWrite` disk commits (`properties` tag/cover/batch write & undo, `lyrics` save) are never aborted mid-loop — they finish committing atomically to disk, SQLite, and the undo journal even if the tab is closed, keeping their quit guard active until commit finishes.
    - No user-facing "Reload Tab" menu item is added to the tab context menu.
  - **Background Auto-Discard**: Automatically discard inactive hidden tabs after idle timeout (default **5 minutes**) or above the hidden live-tab LRU cap (default **8**), while strictly exempting visible tabs, tabs with unexpired Keep-Alive leases, and tabs with unsaved user drafts (`has_unsaved_changes == true`).
- **Pure Audio-Stream Driven Analyzers**:
  - Replace `AudioTapSnapshot.signal_active` with a 3-state physical stream model (`Closed` / `Silent` / `Active`) plus distinct `voice_id` (new track/voice, preserved across ALL seeks including FFmpeg-fallback and CUE!) and `generation` (any timeline discontinuity including seek) counters and `seq` sample deduplication.
  - Real-time analyzer plugins depend exclusively on `AudioTapSnapshot` for clearing, decay, peak/clip reset, and settling — zero `PlayerStatus` branching.
- **Race-Free Playback Sync for All Playback-Aware Plugins**:
  - Emit authoritative `PlayerSnapshot` (including `status`, `track`, `current_time`, `duration`, `committed`) on both optimistic changes and backend commit, plus on position jumps (`seek`, `play_previous > 3s`, `RepeatOne` wrap).
  - Fix every verified playback-state defect in `lyrics`, `spectrogram`, and `cover-viewer`.
- **Regression-Proof Tests**:
  - Add automated tests exercising real `AudioPlayer` transitions (`stop_playback`, `toggle_play_pause`, `play_next`, `play_previous`, `seek` while playing & paused across both native and FFmpeg/CUE paths, playback error, RepeatOne) and deterministic `TabRuntime` lifecycle tests (keep-alive, visibility hibernation, heartbeat renewal & stall expiry, idle timeout & LRU eviction, draft/lease exemptions, close-confirm for `CriticalJob`, atomic write commit-through).

### Non-Goals
- **Multi-process Worker isolation** (e.g. `--worker` subprocesses for `rv-taglib` scan/write and offline `spectrogram` decode/FFT) is explicitly **Project 2**, to be designed and executed immediately after Project 1 lands.
- **OS-level killing of a synchronous infinite loop on the GPUI main UI thread**: Because GPUI views live in-process on one UI thread (decision #33), host termination applies to view disposal, `AudioTapLease`/subscription drop, cooperative cancellation, and Tokio task `AbortHandle::abort()`.
- **External / third-party plugin loading** (rejected in decision #33).

### Anti-Goals
- Keeping deprecated aliases or dual code paths for `signal_active`, `begin_long_task`, `end_long_task`, `HostEvent::PlayerChanged { now_playing }`, or `transcode`'s `ACTIVE_JOB = ""` detached job slot.
- Aborting an in-flight tag/cover/lyrics disk mutation mid-loop (would corrupt disk vs SQLite and break undo history).
- Re-introducing wall-clock `std::thread::sleep` in unit/UI tests for 5-minute discard timeouts or 30-second heartbeat TTLs (all runtime sweeps must be driven deterministically via an injectable `now: Instant` sweep hook).
- Violating workspace crate layering (`xtask/src/rules/dag.rs`), `#![forbid(unsafe_code)]`, engine-handle isolation (decision #30), 10-locale i18n parity, or the 1200-line UI module cap.

---

## 3. Architectural Constraints

- **Crate dependency DAG** (`xtask/src/rules/dag.rs`):
  - `rv-media` (Tier 2) adds optional per-item progress callbacks on `apply_track_edits` / `undo_edit_batch` (no new dependencies).
  - `rv-audio` (Tier 2) defines `TapStreamState`, `AudioTapSnapshot`, `PlayerStatus`.
  - `rv-app` (Tier 3) re-exports `PlayerStatus` (alongside `PlayerTransport`) so `rv-plugin-api` needs no new crate dependency edge, and forwards `rv-media`'s per-item edit/undo progress into `MediaProgress` (`MediaPhase::Processing`).
  - `rv-plugin-api` (Tier 5) defines `TabVisibility`, `KeepAliveId`, `KeepAliveKind`, `PlayerSnapshot`, `HostEvent`, `HostServices`, and task registration helpers.
  - `rv-plugin-*` (Tier 6) may never depend on `rv-ui` or one another; production UI code never calls `AppService` engine handles (decision #30) or `std::process::Command::new`.
- **GPUI Window Affinity**: `InputState`, `TextareaState`, and `FocusHandle` are bound to the `Window` they were created in. Therefore a live `AnyView` is scoped to a single `WindowId` and stays alive across all dock moves/splits/tab switches/collapses within that window; moving a tab across OS windows (popout / dock-back) drops the old window's view and creates a fresh view in the target window.
- **Lints & i18n**: All public types implement `Debug` (`missing_debug_implementations`); no `unwrap`/`panic` in production code; new close-confirmation dialog copy added to all 10 locales in `messages/parts/shell.*.json`.

---

## 4. Approaches Considered

### Approach A (Selected): Window-Scoped Central `TabRuntime` + Breaking Lifecycle & Audio-Stream Redesign
- Replace `DockTabBody`'s single `mounted: Option<(String, MountedView)>` with a host-owned `TabRuntime` mapping `(WindowId, TabId) -> LiveTabView` plus per-`TabId` visibility, keep-alive leases, and registered task abort handles.
- Replace `begin_long_task`/`end_long_task` with TTL heartbeat `KeepAlive` leases (`BackgroundWork` / `CriticalJob` / `AtomicWrite`) and host sweep/eviction.
- Replace `AudioTapSnapshot.signal_active` with `TapStreamState` (`Closed` / `Silent` / `Active`) + `voice_id` + `generation` + `seq`, and replace `HostEvent::PlayerChanged` with authoritative `PlayerSnapshot` emitted on both optimistic change and backend commit.
- **Why selected**: Unifies tab retention across tab switches, group drags, splits, and dock collapse; centralizes global hidden-tab LRU cap, heartbeat expiry, and task cancellation in one host subsystem; delivers the clean destructive refactor requested.

### Approach B (Rejected): Local `HashMap` inside `DockTabBody` + Retaining `begin_long_task` & `TabStore`
- Keep views cached locally per `DockTabBody`, keep `DockZoneView` hidden instead of clearing groups, and patch `signal_active` / `PlayerChanged` minimally.
- **Why rejected**: Dragging or splitting a tab into another group still destroys and recreates the view; no global host view pool exists to enforce a cross-group hidden-tab LRU limit or central per-tab task abortion; leaves legacy `begin_long_task` shims behind.

---

## 5. Detailed Design

### Part 1: Tab Lifecycle, Visibility, Keep-Alive Heartbeats & Background Auto-Discard

#### 5.1 Core Types (`crates/rv-plugin-api/src/host.rs`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabVisibility {
    Visible,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeepAliveId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepAliveKind {
    /// Protects a hidden tab from background auto-discard while active (e.g. spectrogram decode,
    /// active chat streaming). Cancelled immediately when the tab is closed; does not block app quit.
    BackgroundWork,
    /// Cancellable long-running job owned by the tab (e.g. batch transcode). Protects from
    /// auto-discard, activates the app quit guard & running-job counter, and triggers a close
    /// confirmation dialog on explicit tab close; confirming aborts the job and closes the tab.
    CriticalJob,
    /// Non-cancellable atomic commit-through disk write (e.g. TagLib tag/cover/batch write,
    /// lyrics save). Protects from auto-discard and activates the app quit guard until the disk
    /// + SQLite + undo journal commit completes. Never aborted on tab close (survives detached
    /// until commit finishes or TTL expires).
    AtomicWrite,
}

/// Default heartbeat TTL when a plugin acquires or renews a keep-alive lease.
pub const DEFAULT_KEEP_ALIVE_TTL: Duration = Duration::from_secs(30);
/// Recommended heartbeat renewal interval (1/3 of default TTL).
pub const DEFAULT_KEEP_ALIVE_HEARTBEAT: Duration = Duration::from_secs(10);
```

#### 5.2 Breaking `HostServices` & `HostEvent` Changes (`crates/rv-plugin-api/src/host.rs`)

**Removed from `HostServices`**:
- `begin_long_task(&self, tab_id: &str, cx: &mut App)`
- `end_long_task(&self, tab_id: &str, cx: &mut App)`
- `now_playing(&self, cx: &App) -> Option<NowPlaying>`

**Added to `HostServices`**:
- `fn player(&self, cx: &App) -> PlayerSnapshot;` (authoritative player snapshot; see Part 3)
- `fn tab_visibility(&self, tab_id: &str, cx: &App) -> TabVisibility;`
- `fn acquire_keep_alive(&self, tab_id: &str, kind: KeepAliveKind, ttl: Duration, cx: &mut App) -> KeepAliveId;`
- `fn renew_keep_alive(&self, id: KeepAliveId, ttl: Duration, cx: &mut App) -> bool;` (returns `false` if already released/expired/killed)
- `fn release_keep_alive(&self, id: KeepAliveId, cx: &mut App);`
- `fn register_tab_task(&self, tab_id: &str, abort: tokio::task::AbortHandle, cancel: Option<Box<dyn FnOnce() + Send>>, keep_alive: Option<KeepAliveId>, cx: &mut App) -> u64;`
- `fn unregister_tab_task(&self, task_id: u64, cx: &mut App);`

**Updated `HostEvent` variants**:
- Replace `PlayerChanged { now_playing: Option<NowPlaying> }` with `PlayerChanged(PlayerSnapshot)`.
- Add:
  - `TabVisibilityChanged { tab_id: SharedString, visibility: TabVisibility }`
  - `TabKeepAliveExpired { tab_id: SharedString, id: KeepAliveId }`
  - `TabDiscarded { tab_id: SharedString }` (emitted when background auto-discard unloads a hidden view while keeping its `TabRecord`)

#### 5.3 Per-Tab Task Registration (`crates/rv-plugin-api/src/tasks.rs`)
- **Cancellable UI/background tasks** (`spawn_task`, `spawn_blocking`, `spawn_task_with_app`, `spawn_blocking_with_app`):
  - Automatically inspect `host.tab_id()`. When `Some(tab_id)` is present:
    - Immediately after spawning on `host.services().tokio(cx)`, call `register_tab_task(tab_id, task.abort_handle(), None, None, cx)` and hold the returned `task_id`.
    - When `task.await` finishes (whether `Ok`, `Err(Cancelled)`, or `Err(Panic)`), call `unregister_tab_task(task_id, cx)`.
  - Used for read-only loads, queries, previews, and cancellable jobs that are safe to abort when a tab closes or is auto-discarded.
- **Tracked cooperative tasks** (`spawn_tracked_task` / `spawn_tracked_blocking`):
  - Accept an explicit cooperative cancel closure (e.g. `move || cancel_flag.store(true, Ordering::Relaxed)` or `move || app.cancel_agent_stream(&id)`) and `Option<KeepAliveId>`, used by `transcode`, `spectrogram`, and `chat`.
  - For `spawn_blocking`, Tokio's `AbortHandle::abort()` cancels only if the blocking job hasn't started yet; attaching the cooperative cancel callback ensures already-running FFmpeg / FFT loops exit promptly when the host closes a tab or expires a stalled lease.
- **Atomic commit-through disk writes** (`properties::shared::spawn_write`, `lyrics::save`):
  - Do **NOT** register an `AbortHandle` with `TabRuntime` (never aborted mid-loop on `TabClosed`).
  - Acquire a `KeepAliveKind::AtomicWrite` lease before spawning on `services.tokio(cx)`, renew on real per-item progress (for multi-track writes), and release on completion (updating UI/draft state only if the tab was not retired).

#### 5.4 Host `TabRuntime` (`crates/rv-ui/src/dock/tab_runtime.rs` & `WorkbenchState`)

`TabRuntime` is owned by `WorkbenchState` (replacing `active_long_tasks` and `mounted_dock_views`).

**State maintained by `TabRuntime`**:
- `views: HashMap<(WindowId, String), LiveTabView>` where `LiveTabView` holds:
  - `view: AnyView`
  - `visibility: TabVisibility`
  - `hidden_since: Option<Instant>`
  - `last_active_seq: u64` (monotonic tie-breaker for LRU ordering)
- `visibility_by_tab: HashMap<String, TabVisibility>` (authoritative logical visibility of every tab in `workspace.tabs`)
- `keep_alives: HashMap<KeepAliveId, KeepAliveLease>`:
  - `tab_id: String`, `kind: KeepAliveKind`, `expires_at: Instant`
- `tasks: HashMap<u64, RegisteredTask>`:
  - `tab_id: String`, `keep_alive: Option<KeepAliveId>`, `abort: AbortHandle`, `cancel: Option<Box<dyn FnOnce() + Send>>`
- `policy: TabDiscardPolicy`:
  - `idle_timeout: Duration` — default **300 s (5 minutes)**
  - `max_hidden_live_tabs: usize` — default **8**
  - `sweep_interval: Duration` — default **5 s**

**Core Runtime Operations**:

1. **Lazy Mount & Reuse (`ensure_tab_view(window_id, tab, window, cx) -> Option<AnyView>`)**:
   - Look up `(window_id, tab.id)`. If present, return `view.clone()` (zero recreation!).
   - If another window `other_window != window_id` holds `(other_window, tab.id)` (popout or dock-back migration), drop that old window's view first so a tab never has two live views simultaneously.
   - Otherwise call `plugin.create_view(tab.id, host, window, cx)`, store under `(window_id, tab.id)` with `visibility = current logical visibility`, and return `view`.
   - `DockTabBody` becomes a thin renderer: look up `current_tab(cx)` → call `ensure_tab_view` → render `AnyView::cached(...)`. It no longer stores `mounted` or drops views when `current_tab` switches!
   - `DockZoneView` collapsing (`!layout.dock_open(zone)`) still drops its lightweight layout wrappers, **never** touching `TabRuntime.views` (which remain alive until discarded or closed).

2. **Deterministic Visibility Reconciliation (`reconcile_tab_visibility(now, cx)`)**:
   - Recompute the visible set from `workspace`:
     - Every `active_tab_id` in every `DockNode::Group` of every open zone (plus `Bottom` when popped out into `bottom_dock_popped_out_window_id`).
     - Every `tab_id` pinned in an open single-tab popout in `workspace.popouts`.
   - Diff against `visibility_by_tab`:
     - `Visible -> Hidden`: set `hidden_since = Some(now)` on live view(s), emit `HostEvent::TabVisibilityChanged { tab_id, visibility: Hidden }`.
     - `Hidden -> Visible`: clear `hidden_since = None`, bump `last_active_seq`, emit `HostEvent::TabVisibilityChanged { tab_id, visibility: Visible }`.
   - Called on every workspace publish/replace, dock open/close, tab activate/move/split/close, and popout open/dock-back.

3. **Keep-Alive Heartbeat Lifecycle**:
   - `acquire_keep_alive(tab_id, kind, ttl, now, cx) -> KeepAliveId`: inserts lease with `expires_at = now + ttl`; if `matches!(kind, KeepAliveKind::CriticalJob | KeepAliveKind::AtomicWrite)`, updates `sync_quit_guard(cx)` and `cx.notify()`.
   - `renew_keep_alive(id, ttl, now)`: if lease exists, updates `expires_at = now + ttl` and returns `true`; else `false`.
   - `release_keep_alive(id, cx)`: removes lease; if `CriticalJob | AtomicWrite`, updates `sync_quit_guard(cx)` and `cx.notify()`.
   - `QuitGuardUi.active_long_tasks` and `UnifiedFooter::running_jobs()` count unexpired `KeepAliveKind::CriticalJob` + `KeepAliveKind::AtomicWrite` leases (replacing the old `active_long_tasks` HashMap).

4. **Periodic Maintenance Sweep (`sweep_tab_runtime(now, cx)`)**:
   - Driven by a single lightweight GPUI timer every `5 s` while the workbench is alive (and callable directly with an explicit `now: Instant` in tests for zero-sleep deterministic verification!).
   - **Step 1 — Expire stalled Keep-Alive leases**:
     - Find all leases with `now >= lease.expires_at`.
     - Remove each expired lease; for `BackgroundWork` and `CriticalJob`, abort + cooperatively cancel all `tasks` bound to that `KeepAliveId` (for `AtomicWrite`, no task handle is bound so the disk/DB commit is never torn mid-write; Project 2's `--worker` subprocess provides hard-kill for hung C++ calls). Log `tracing::warn!`, emit `HostEvent::TabKeepAliveExpired { tab_id, id }`, and call `sync_quit_guard(cx)` + `cx.notify()`.
   - **Step 2 — Auto-discard eligible hidden tabs**:
     - A live view `(window_id, tab_id)` is **eligible for discard** iff ALL of:
       1. Its visibility is `TabVisibility::Hidden`;
       2. `tab_id` has **zero** unexpired `KeepAlive` leases (of any `KeepAliveKind`);
       3. `PluginRegistry::has_unsaved_changes(tab_record, cx)` is `false`.
     - Discard all eligible views whose `now.saturating_duration_since(hidden_since) >= policy.idle_timeout`.
     - Count remaining eligible hidden views. While `count > policy.max_hidden_live_tabs`, discard the one with the smallest `(hidden_since, last_active_seq)` (oldest hidden = LRU).
     - For each discarded view: abort + cancel all remaining tasks registered to `tab_id`, remove `(window_id, tab_id)` from `views`, and emit `HostEvent::TabDiscarded { tab_id }`. Its `TabRecord` stays in `workspace.tabs` so clicking the tab chip later seamlessly remounts it from persisted `TabRecord.state`.

5. **Tab Close Confirmation, Retirement, and Window Close**:
   - **Close Confirmation (`crates/rv-ui/src/state/close_confirm.rs`)**:
     - `request_close_tabs(targets, cx)` inspects each target tab for `has_dirty = tab_dirty(id, cx)` and `has_critical_job = tab_runtime.has_critical_job(id)`.
     - If neither is true → close immediately.
     - If either is true → store `PendingTabClose { targets, has_dirty, has_critical_job }` and open `ConfirmDialog` with tailored copy across all 10 locales:
       - Dirty only: existing `shell.dock.discardTitle` / `discardBody` / `discardConfirm`.
       - Critical job only: `shell.dock.cancelJobTitle` / `cancelJobBody` / `cancelJobConfirm` (e.g. "Cancel running task and close?").
       - Both dirty & critical job: `shell.dock.discardAndCancelJobTitle` / `discardAndCancelJobBody` / `discardAndCancelJobConfirm`.
   - **Tab Closed / Subject Replaced** (`close_dock_tab`, `set_workspace` retirement):
     - Abort + cooperatively cancel all registered tasks for `tab_id`.
     - Release all `BackgroundWork` and `CriticalJob` leases for `tab_id`. (Any in-flight `AtomicWrite` lease stays alive detached until its disk + SQLite + undo journal commit finishes, keeping the quit guard accurate!)
     - Drop live views for `tab_id` across all windows, remove `visibility_by_tab[tab_id]`, emit `HostEvent::TabClosed { tab_id }`, and call `sync_quit_guard(cx)`.
   - **Window Closed** (`AppRootView` / `PopoutWindowView` teardown): `purge_window_views(window_id)` drops all `(window_id, *)` entries so no `AnyView` outlives its `Window`.

#### 5.5 Note on `TabStore`
- `TabStore` stays ONLY for genuinely out-of-view state that must outlive window moves (popout/dock-back) or unmounted quit-guard/dirty inspection (`properties::BatchHistory`, `transcode::Job` keyed by `tab_id`, `lyrics::LyricsDirty`).
- `transcode` retires `const ACTIVE_JOB: &str = ""` and stores `Job` directly under `tab_id` so `TabStore`'s `HostEvent::TabClosed` listener cleans it up automatically when the tab closes.

---

### Part 2: Pure Audio-Stream Driven Real-Time Analyzers

#### 5.6 `AudioTap` Stream Model (`crates/rv-audio/src/tap.rs`)

Replace `signal_active: bool` with a 3-state physical stream model:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TapStreamState {
    /// No active stream (initial, stopped, or failed). Sample history and format are cleared.
    #[default]
    Closed,
    /// A stream/voice exists, but no samples are currently flowing (paused, natural end, or buffering).
    Silent,
    /// The audio callback is actively pushing live samples.
    Active,
}

#[derive(Debug, Clone, Default)]
pub struct AudioTapSnapshot {
    pub samples: Vec<f32>,
    pub channels: usize,
    pub sample_rate: u32,
    /// Bumps when a new voice/track starts or stream is closed/reopened.
    /// Preserved across ALL in-place seeks (both native rodio and FFmpeg-fallback / CUE).
    pub voice_id: u64,
    /// Bumps on any timeline discontinuity: new voice, stream reopen, close, OR any seek.
    pub generation: u64,
    pub stream_state: TapStreamState,
    /// Bumps whenever new samples enter the history OR when the stream is cleared/closed.
    pub seq: u64,
}
```

- `AudioTapHub` stores `stream_state: Arc<AtomicU8>` (`0 = Closed`, `1 = Silent`, `2 = Active`) and `voice_id` inside `TapBlock` / `TapHistory`.
- New engine-side methods on `AudioTapHub`:
  - `set_stream_silent(&self)`: stores `Silent`.
  - `clear_history_silent(&self)`: sets `Silent`, drains unread ring blocks, clears `history.pre` & `history.post` (keeps `channels`/`sample_rate`), bumps `history.generation` & `history.seq`. Used on CUE-end pause, seeks that recreate the voice, and when `enqueue_block` retires an old voice before a new track starts (prevents old track's audio leaking during FFmpeg startup).
  - `close_stream(&self)`: sets `Closed`, drains unread ring blocks, clears `history.pre` & `history.post`, resets `history.channels = 0` & `history.sample_rate = 0`, bumps `history.voice_id`, `history.generation`, and `history.seq`.
- **Race-free ordering & uniform `voice_id` in `OutputEngine` (`crates/rv-audio/src/player/engine.rs`)**:
  - `OutputEngine` holds `current_voice_id: u64`:
    - `PlaybackStart::Fresh`: allocates a fresh `voice_id = next_tap_generation()` and stores it in `self.current_voice_id`.
    - `PlaybackStart::SeekTo(_)` (used for FFmpeg-fallback formats like AAC/ALAC/Opus/WMA/APE, all CUE tracks, and post-EOF native seeks): **reuses `self.current_voice_id`** (allocating only if `0`), while still allocating a fresh `tap_generation = next_tap_generation()` and calling `clear_history_silent()`.
    - Native in-place `feeder.swap_in()` seek: keeps the existing `Voice.voice_id`, bumps `Voice.tap_generation` in `adopt_swaps()`.
    - Result: Seeking preserves `Infinite` peak caps / peak hold / `CLIP` lamp identically across **every** audio format and CUE sheet!
  - `stop_output()`:
    1. `backend.retire_source()` (sets `source.end()`, so any in-flight callback outputs silence and sets `Silent`, never `Active`).
    2. `self.suspend_stream_now()` (pauses cpal stream / closes headless gate; no further callbacks run).
    3. Notice `stop_output()` is called by `stop()`, `fail()`, and CUE-end seek:
       - `stop()` and `fail()` call `self.shared.tap_hub.close_stream()` and reset `self.current_voice_id = 0` **after** `stop_output()`.
       - CUE-end seek (which transitions to `Paused` at end of track) calls `self.shared.tap_hub.clear_history_silent()` **after** `stop_output()` (preserving `current_voice_id`).
  - `pause()`: after marking `source.paused = true` and before/alongside `schedule_pause_suspend()`, calls `self.shared.tap_hub.set_stream_silent()` immediately (eliminates the `pause_grace == 0` race!).
  - `on_natural_end()`: calls `self.shared.tap_hub.set_stream_silent()`.
  - `enqueue_block()`: right after `backend.retire_source()`, calls `self.shared.tap_hub.clear_history_silent()`.
  - Test helper `AudioTap::inject_test_samples(...)` is updated destructively to take `(samples, channels, sample_rate, gain, voice_id, generation, stream_state: TapStreamState)` plus a `close_stream_for_test()` helper if needed.

#### 5.7 Analyzer Engine Fixes (`crates/rv-audio/src/analysis.rs`)

1. **`OscilloscopeAnalyzer`**:
   - On `stream_state != Active` (i.e. `Closed` or `Silent`): `update()` calls `self.clear()` (clears `trails` and resets `correlation = 0.0`) so stale waveforms and correlation values **never** remain painted under the Idle overlay.
   - `is_settled(active)` remains `!active && self.trails.is_empty()`.
2. **`SpectrumAnalyzer`**:
   - Add `pub fn clear(&mut self)` (zeros all `levels` and `caps` across all series) and `pub fn clear_peaks(&mut self)` (zeros `caps` to `0.0`, distinct from `reset_peaks` which snaps `caps` to current `levels`).
   - Fix `is_settled(&self, active: bool, peak_mode: SpectrumPeakMode) -> bool`:
     - When `peak_mode == SpectrumPeakMode::Infinite`: only require `!active` and every `level <= 0.002` (do **NOT** require `caps <= 0.002`, because `Infinite` caps intentionally stay latched during `Silent`/Pause without spinning at 60 FPS!).
     - When `peak_mode != SpectrumPeakMode::Infinite`: require `!active` and both `levels` and `caps` `<= 0.002`.
3. **`PeakMeterEngine`**:
   - Add `pub fn clear(&mut self)` (resets all channels to `silent_channel()`, clears `hold_timers` and `clipped`).
   - Fix `is_settled(&self, active: bool, floor_db: f32, hold: PeakHoldMode) -> bool`:
     - When `hold == PeakHoldMode::Infinite`: require `!active`, `peak_db <= floor_db + 0.05`, and `rms_db <= floor_db + 0.05` (do **NOT** require `hold_db <= floor_db + 0.05` — fixes the infinite 60 FPS spin!).
     - Otherwise: require `peak_db`, `rms_db`, and `hold_db` all `<= floor_db + 0.05`.

#### 5.8 Pure Stream-Driven Plugin Behavior (`oscilloscope`, `spectrum`, `peak-meter`)

All three plugins share identical stream-and-visibility rules and **never branch on `PlayerStatus`**:

| Trigger (Purely from `AudioTapSnapshot` or Visibility) | Oscilloscope | Spectrum Analyzer | Peak Meter |
| :--- | :--- | :--- | :--- |
| **`TabVisibility::Hidden`** | Drop `lease`, stop animating | Drop `lease`, stop animating | Drop `lease`, stop animating |
| **`TabVisibility::Visible`** | Re-acquire `lease`, arm `StartupPump`, `cx.notify()` | Re-acquire `lease`, arm `StartupPump`, `cx.notify()` | Re-acquire `lease`, arm `StartupPump`, `cx.notify()` |
| **`HostEvent::PlayerChanged` (when `Visible`)** | Wake nudge (`cx.notify()`; arm `StartupPump` only while a stream may be opening) | Same wake nudge | Same wake nudge |
| **`stream_state == Closed`** | `analyzer.clear()`, `last_voice_id = 0`, settle immediately → clean Idle canvas & reset channel readout | `analyzer.clear()`, `last_voice_id = 0`, settle immediately → clean Idle canvas | `engine.clear()`, reset lane count to default 2ch, settle immediately → Idle readout & hint |
| **`stream_state == Silent`** | `analyzer.clear()`, settle immediately → clean Idle canvas (no waveform behind text!) | Decay live `levels` (and `Decay` caps) smoothly to 0, then settle; `Infinite` caps stay visible without 60 FPS spin | Decay `peak_db`/`rms_db` (and timed holds) smoothly to floor, then settle; `Infinite` hold & `CLIP` lamp stay visible for inspection without 60 FPS spin |
| **`voice_id` changed (new track/voice)** | `analyzer.clear()` | `analyzer.clear_peaks()` | `engine.reset_hold_and_clip()` |
| **`generation` changed (any seek)** | `analyzer.clear()` (no phase-splice trail ghosting) | Keep `Infinite` caps; flush stale frames via `TapHistory` | Keep `Infinite` hold & `CLIP` lamp; flush stale frames via `TapHistory` |
| **`stream_state == Active` & `seq == last_seen_seq`** | Do not push duplicate trail frame; stay armed while `Active` | Do not re-run FFT on stale buffer (keep current levels until next block or `Silent`) | Already passes `&[]` on stale `seq` (keep `fresh_samples` guard) |

*Additional UI detail for Spectrum*: `render::is_idle(data)` shows the idle hint when `!data.active && levels_all_silent` and (`peak_mode != Infinite || caps_all_silent`), so held `Infinite` peak caps during Pause aren't obscured by the idle hint, while Stop (`Closed`) clears `caps` and cleanly displays the idle hint.

---

### Part 3: Authoritative `PlayerSnapshot` Event Bridge & Playback-Aware Plugins

#### 5.9 Authoritative `PlayerSnapshot` (`crates/rv-plugin-api/src/host.rs` & `crates/rv-ui/src/state/player.rs`)

```rust
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerSnapshot {
    pub status: rv_app::PlayerStatus,
    pub track: Option<NowPlaying>,
    pub current_time: f64,
    pub duration: f64,
    /// `false` while an optimistic UI transport command is still pending on the audio thread;
    /// `true` once the audio engine has committed and published this state.
    pub committed: bool,
}
```

- `HostServices::player(&self, cx: &App) -> PlayerSnapshot` constructs this directly from `WorkbenchState::player_snapshot()` and `pending_player_commands == 0`.
- `WorkbenchState` tracks `last_player_event: (Option<i64>, PlayerStatus, bool /* committed */, u64 /* position_seq */)`:
  - `position_seq` increments on every manual `seek` / `seek_and_play`, `play_previous` > 3s restart-in-place, and `RepeatOne` loop restart (`restarted == true`).
  - Whenever `(track_id, status, pending_player_commands == 0, position_seq)` changes — including when `pending_player_commands` drains to `0` after `stop_playback`, `toggle_play_pause`, `play_track`, `play_next`, `play_previous`, or `seek` — emit `HostEvent::PlayerChanged(snapshot)`!
  - **Result**:
    1. UI plugins get instant 0 ms updates on optimistic track changes;
    2. Once the audio thread finishes executing the command (and `AudioTap` has updated!), a `committed: true` `PlayerChanged` is **guaranteed** to fire — permanently eliminating the race where plugins read pre-command `app.transport().state()` and never heard back;
    3. Paused-state `seek`, `play_previous > 3s`, and `RepeatOne` always notify plugins with the new `current_time`.

#### 5.10 Fixes in Remaining Plugins

1. **Lyrics (`crates/plugins/lyrics/`)**:
   - **Visibility hibernation**: Track `visible: bool` from `host.services().tab_visibility(&tab_id, cx)` and `HostEvent::TabVisibilityChanged`. When `Hidden`, stop `playhead_task`; when `Visible`, re-sync `active_line` and call `ensure_playhead_timer(cx)`.
   - **Race-free playhead & status**:
     - Use `host.services().player(cx)` (or the `PlayerSnapshot` from `HostEvent::PlayerChanged`) to determine whether the effective track is `Playing`, `Paused`, `Idle`, or `Error`.
     - On `HostEvent::PlayerChanged(player)`:
       - In View mode (both `follow == true` and pinned `follow == false`):
         - If `player.status` is `Idle` or `Error`, or `player.track_id != effective_track_id()` → stop `playhead_task`, set `self.active_line = None` (clears stale highlight on pinned tab when stopped or another track plays!).
         - If `player.status == Paused` and `player.track_id == effective_track_id()` → stop `playhead_task` AND immediately recompute `self.active_line` from `player.current_time` (fixes paused-state Seek!).
         - If `player.status == Playing` and `player.track_id == effective_track_id()` → update `self.active_line` and ensure `playhead_task` is running (only if `visible`).
       - In Edit mode: always call `cx.notify()` on `PlayerChanged` so the Tap-to-sync editor's Play/Pause button immediately reflects `player.status == Playing`.
     - In Tap editor `toggle_play`: if `player.status == Idle` or `player.track_id != effective_track_id()`, call `host.services().seek_or_play_track(track_id, 0.0, cx)` instead of a dead `app.transport().toggle_play_pause()`.
   - **Clean track switch**: In `load_track` (whenever loading a different track ID than currently loaded): reset `self.active_line = None`, `self.manual_scroll_until = None`, and reset scroll offset to top (`scroll_handle.set_offset(point(px(0.), px(0.)))`).
   - **Atomic save**: `LyricsView::save` runs under a `KeepAliveKind::AtomicWrite` lease (not registered as tab-abortable), commits receipts (`set_last_edit_batch_id`, `reload_after_write`, toast) even if the tab closes mid-save, and releases the lease on finish.

2. **Offline Spectrogram (`crates/plugins/spectrogram/`)**:
   - **Visibility hibernation**: When `Hidden`, cancel `playhead_task` and `progress_task` (UI repaint timers), while letting active decode futures keep running under `KeepAliveKind::BackgroundWork` (renewed by progress updates and cancelled cooperatively via `cancel.store(true)` if the tab is closed or lease expires). When `Visible`, re-sync `playing_time`, restart `playhead_task` if playing, and restart `progress_task` if still loading.
   - **Race-free playhead & paused Seek / Error / Stop**:
     - Drive `ensure_playhead` from `host.services().player(cx)`:
       - `Playing` on a visible slot → update `playing_time = Some((id, current_time))`, run `playhead_task` while `visible`.
       - `Paused` on a visible slot → stop `playhead_task`, **update `playing_time = Some((id, current_time))`** (fixes paused-state Seek!).
       - `Idle`, `Error`, or `track_id` not in `self.slots` → stop `playhead_task` AND **clear `playing_time = None`** (fixes pinned-tab Stop after Pause and Error leaving ghost playhead!).
   - **Clean follow-mode transitions**: In `replace_slots`, reset `self.viewport.reset()`, `self.hover = None`, and `self.playing_time = None`.
   - **Keep-Alive**: Acquire `KeepAliveKind::BackgroundWork` when `restart_analysis` spawns decode tasks, renew on progress ticks, release when all slots finish or `cancel_all` runs.

3. **Cover Viewer (`crates/plugins/cover-viewer/`)**:
   - Update to `HostEvent::PlayerChanged(player)` / `host.services().player(cx)`.
   - When `follow == true` and `player.status == PlayerStatus::Loading` with `title.is_empty() && !has_cover` (optimistic uncached row), keep `self.tracks = None` while `load_tracks` queries SQLite so the UI shows `coverViewer.loading` instead of briefly flashing `coverViewer.empty`.

4. **Transcode (`crates/plugins/transcode/`), Properties (`crates/plugins/properties/`), Chat (`crates/plugins/chat/`)**:
   - **`transcode`**:
     - Replace `begin_long_task`/`end_long_task` with `acquire_keep_alive(tab_id, KeepAliveKind::CriticalJob, DEFAULT_KEEP_ALIVE_TTL, cx)`.
     - Renew lease on every progress callback AND on a 10 s heartbeat while the active FFmpeg future is making progress; release on completion/cancel/error.
     - Register the worker's `AbortHandle` + `cancel.store(true, Ordering::Relaxed)` callback with `register_tab_task(..., Some(keep_alive_id))`.
     - Retire `const ACTIVE_JOB: &str = ""` — store running `Job` in `TabStore<Job>` keyed by `tab_id`! Switching tabs or collapsing the dock keeps the tab and job alive; explicitly closing the tab triggers the close-confirmation dialog, and confirming cancels FFmpeg and cleans up `TabStore` via `TabClosed`.
   - **`properties` (+ `rv-media` / `rv-app` progress)**:
     - Add an optional per-item progress callback to `rv-media::apply_track_edits` and `undo_edit_batch`, wired in `rv-app::MediaOperations` to emit `MediaPhase::Processing` events on each completed track.
     - In `shared::spawn_write`, replace `begin_long_task`/`end_long_task` with `KeepAliveKind::AtomicWrite`, renewed whenever `app.subscribe_media_progress()` emits `Processing` for `Edit`/`Cover`/`BatchEdit`/`Undo`, and released on completion. Never registered as tab-abortable so in-flight writes always finish committing to disk, SQLite, and undo journal cleanly.
   - **`chat`**:
     - While a chat tab has an active streaming run, acquire `KeepAliveKind::BackgroundWork` (TTL **60 s** to accommodate reasoning-model thinking pauses), renew on every received `AgentStreamWireEvent`, release on `End` / cancel.
     - Register cancellation (`move || app.cancel_agent_stream(&stream_id)`) with `register_tab_task(..., Some(keep_alive_id))` so closing a streaming chat tab or TTL expiry immediately cancels its stream (dropping `active_ai_runs` cleanly).

---

## 6. Verification & Regression Test Plan

All tests must pass with zero wall-clock sleeps (using virtual clock / explicit sweep helpers / real headless `AudioPlayer`):

1. **`rv-audio` unit tests**:
   - `stop()` after active audio immediately sets `TapStreamState::Closed`, clears `samples`/`channels`/`sample_rate`, and bumps `voice_id`/`generation`/`seq`.
   - `fail()` (missing/corrupt file) immediately sets `TapStreamState::Closed` and clears history.
   - `pause()` (including with `pause_grace == Duration::ZERO`!) immediately sets `TapStreamState::Silent`.
   - Seeking bumps `generation` while keeping `voice_id` unchanged on **both** native rodio AND FFmpeg-fallback/CUE paths; loading a new track bumps both `voice_id` and `generation` and clears old track history before the new voice renders.
   - `OscilloscopeAnalyzer::update(..., active=false)` clears `trails` and `correlation`.
   - `SpectrumAnalyzer::is_settled(false, SpectrumPeakMode::Infinite)` returns `true` once `levels` decay to 0 even when `caps` remain non-zero.
   - `PeakMeterEngine::is_settled(false, floor_db, PeakHoldMode::Infinite)` returns `true` once `peak_db`/`rms_db` decay to floor even when `hold_db` remains latched.

2. **`rv-media` / `rv-app` progress tests**:
   - Multi-track `apply_track_edits` and `undo_edit_batch` emit per-track `MediaPhase::Processing` events with increasing `processed`.

3. **`rv-ui` Tab Lifecycle & `TabRuntime` tests**:
   - **Keep-alive on tab switch**: Opening Lyrics + Peak Meter in one group and switching back and forth preserves exact `AnyView` identity (no second `create_view`), preserves unsaved Lyrics draft across switch, and fires `TabVisibilityChanged(Hidden / Visible)`.
   - **Keep-alive across group move/split & dock collapse/reopen**: Moving a tab to another group or collapsing and reopening a dock zone preserves the live view instance.
   - **Visibility hibernation**: Switching away from Peak Meter / Spectrum / Oscilloscope drops its `AudioTapLease` (`active_consumers` drops to 0) and stops animation frames; switching back re-subscribes and resumes.
   - **Heartbeat Keep-Alive & Stall Expiry**: Acquiring a `CriticalJob` lease activates quit guard & protects a hidden tab from auto-discard; renewing extends expiry; stopping renewal past TTL expires the lease, aborts registered tasks, clears quit guard, emits `TabKeepAliveExpired`, and makes the tab eligible for discard.
   - **Strict Browser-Tab Close Semantics**:
     - Closing a running `transcode` tab opens the close-confirmation dialog; cancelling keeps the tab & job running; confirming aborts FFmpeg, clears `TabStore`, clears the quit guard, and closes the tab.
     - Switching away from a running `transcode` tab or collapsing its dock keeps the live view & running job alive and keeps guarding quit.
     - Closing a streaming `chat` tab or decoding `spectrogram` tab cancels its background task immediately without confirmation.
     - Closing a `properties` or `lyrics` tab mid-`AtomicWrite` allows the disk/SQLite/undo commit to finish and keeps guarding quit until completion.
   - **Background Auto-Discard (Idle Timeout + LRU Cap + Exemptions)**:
     - Hidden tab without leases/drafts is discarded when `sweep_tab_runtime(t + 5 min)` runs; clicking it later remounts cleanly from `TabRecord.state`.
     - Mounting 10 hidden clean tabs and sweeping discards the 2 oldest (LRU), keeping 8.
     - Hidden tab with `has_unsaved_changes == true` or any active `KeepAlive` is NEVER discarded by timeout or LRU cap.

4. **End-to-End Real-Playback Plugin Integration Tests (`crates/rv-ui/tests/plugins/`)**:
   - Drive real `WorkbenchState::play_track` → `stop_playback` / `toggle_play_pause` (pause → resume) / `play_next` / `play_previous` / `seek` (while playing AND while paused) / playback error against live headless `AudioPlayer` (not just `inject_test_samples`!):
     - **Oscilloscope**: Playing → Stop clears waveform/trails/correlation and settles; Playing → Pause clears waveform and settles; Playing → Next clears old trails.
     - **Spectrum**: Playing → Stop clears bars & `Infinite` caps and settles (stops requesting frames); Playing → Pause under `Infinite` decays bars and settles while keeping caps; Playing → Next clears `Infinite` caps.
     - **Peak Meter**: Playing → Stop clears bars, clip lamp, `Infinite` hold, and enters Idle readout; Playing → Pause under `Infinite` settles without 60 FPS spin.
     - **Lyrics**: Playing → Pause → Resume restarts playhead scrolling reliably (verifying the optimistic race is gone!); Paused → Seek updates active line immediately; Playing → Next resets `active_line` and `manual_scroll_until`; Pinned tab Stop clears `active_line`; Edit mode Tap play button updates on host Pause/Resume/Stop.
     - **Spectrogram**: Playing → Pause → Resume restarts playhead; Paused → Stop clears playhead on pinned tab; Paused → Seek moves playhead to new time; Follow mode Next resets zoom/pan viewport; Error clears playhead.

5. **Workspace Gates**:
   - `scripts/guardrails.sh` (all 9 rules, rustfmt, i18n 10-locale parity)
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo nextest run --workspace --profile ci -E 'not binary(=rendering)'`
   - `cargo nextest run -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'`

---

## 7. What's Left to the Builder

- Exact internal module decomposition of `crates/rv-ui/src/dock/tab_runtime.rs` (keeping every UI module `<= 1200` non-test lines).
- Exact i18n copy phrasing across all 10 locales for the new close-confirmation keys (`shell.dock.cancelJob*`, `shell.dock.discardAndCancelJob*`), matching existing `shell.dock.discard*` tone and register.
- Helper ergonomics in `rv_plugin_api::tasks` (e.g. small options struct vs positional args so Clippy stays clean without `too_many_arguments`).

---

## 8. Sequenced Next Project (Project 2 Preview)

Once Project 1 is merged and verified, **Project 2: Multi-Process Worker Isolation** will be designed separately to move crash-prone / memory-heavy non-UI engines out of the main GPUI process (starting with `rv-taglib` scanning/tag-writing and offline `spectrogram` decode/FFT via self-spawned `--worker` child processes).
