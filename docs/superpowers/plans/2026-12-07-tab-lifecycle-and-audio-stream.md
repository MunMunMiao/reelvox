# Plugin Tab Lifecycle, Audio-Stream Driven Analyzers, and Playback Sync Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver Project 1 as a clean-break destructive refactor: pure audio-stream-driven real-time analyzers (`TapStreamState` + `voice_id` + `generation` + `seq`), authoritative race-free `PlayerSnapshot` sync across all playback-aware plugins, and a browser-like host `TabRuntime` with lazy mounting, keep-alive across tab switches/drags/dock collapses, `Visible`/`Hidden` hibernation, 3-kind TTL heartbeat Keep-Alive leases (`BackgroundWork`, `CriticalJob`, `AtomicWrite`), strict close-confirmation for `CriticalJob` tabs, and background auto-discard (5 min idle / 8 hidden live LRU cap).

**Architecture:** The change proceeds strictly bottom-up along `reelvox`'s acyclic Cargo DAG (`rv-audio` → `rv-media` / `rv-app` → `rv-plugin-api` → `rv-plugin-*` → `rv-ui`) so every task compiles and passes its own crate tests independently. Real-time analyzers read only `AudioTapSnapshot` and drop `AudioTapLease` when `TabVisibility::Hidden`; playback-aware plugins follow authoritative `PlayerSnapshot` (emitted on both optimistic updates and post-commit audio completion + position jumps); `WorkbenchState` owns `TabRuntime` keyed by `(WindowId, TabId)` with an injectable-clock sweep for deterministic tests.

**Tech Stack:** Rust edition 2024 (`resolver = "3"`), `gpui-kit` `0.11.0`, `rtrb`, `tokio`, `rodio` / `cpal`, `cargo-nextest`, `xtask` guardrails.

**Spec:** `docs/superpowers/specs/2026-12-07-tab-lifecycle-and-audio-stream-design.md`

## Global Constraints

- Destructive clean-break only: zero legacy aliases or compatibility shims for `signal_active`, `begin_long_task`, `end_long_task`, `HostEvent::PlayerChanged { now_playing }`, `HostServices::now_playing`, or `transcode`'s `ACTIVE_JOB = ""`.
- No user-facing "Reload Tab" context menu item, command, or `HostEvent::TabReloaded`.
- Strict crate DAG (`xtask/src/rules/dag.rs`): `rv-plugin-api` gets `PlayerStatus` via `rv_app::PlayerStatus` (no new Cargo dep); plugins never depend on `rv-ui` or one another; UI never calls `AppService` engine handles (decision #30) or `std::process::Command::new`.
- `#![forbid(unsafe_code)]` outside `crates/rv-taglib`; every public type implements `Debug`; no `unwrap()`/`panic!()` in production code; every UI production module `<= 1200` non-test lines; `.test_support()` before `.track_focus(&handle)`.
- Real-time audio callback (`crates/rv-audio/src/player/render.rs`, `tap.rs` `TapWriter`) must remain 100% allocation-free and lock-free (`assert_no_alloc`).
- All new UI copy (`shell.dock.cancelJob*`, `shell.dock.discardAndCancelJob*`) must exist in all 10 locales (`en-US`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`, `ja`, `ko`, `ar`, `es`, `fr`, `ru`) in `messages/parts/shell.*.json` with identical `{placeholder}` tokens.
- Zero wall-clock `std::thread::sleep` in tests for 5-minute discard timeouts or 30-second TTLs; drive `TabRuntime` sweeps deterministically via explicit `now: Instant`.
- Prefix all non-interactive Cargo commands with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`.
- **Git hygiene:** The working tree may contain pre-existing uncommitted files outside this feature; stage ONLY the exact files modified by each task (never `git add -A` or `git add .`).

## Review Focus

1. **In-flight tap ring blocks racing with `close_stream()` / `clear_history_silent()`:** If the RT callback pushed `TapBlock`s into `rtrb` immediately before `stop()` or `fail()`, `close_stream()` must drain every unread ring block AND clear `history.pre`/`post`, `channels`, and `sample_rate`, so a subsequent `read_snapshot()` never resurrects pre-stop audio. *(Pinned in Task 1)*
2. **Window popout / dock-back migration with live views:** Moving a live tab from the main window to a `PopoutWindowView` (or docking it back) must drop the old `(old_window_id, tab_id)` entry before mounting in the target window so a tab never holds two live views simultaneously, and closing a window must purge every `(window_id, *)` entry. *(Pinned in Task 8 & Task 9)*
3. **Overlapping optimistic transport commands (`play_track` → `stop_playback` or `pause` → `resume`):** When `pending_player_commands > 1`, intermediate audio-thread completions must NOT emit `committed: true` or overwrite the newer optimistic snapshot; `committed: true` fires only when `pending_player_commands` drains to `0`. *(Pinned in Task 8 & Task 9)*
4. **Close-Other / multi-tab close mixing a dirty editor tab AND a running `CriticalJob` transcode tab:** `request_close_tabs` must detect both flags together, display the combined `shell.dock.discardAndCancelJob*` confirmation copy, leave all tabs and jobs untouched on Cancel, and close all targets while aborting the `CriticalJob` on Confirm. *(Pinned in Task 8 & Task 9)*
5. **Hidden tab transitioning from exempt (`has_unsaved_changes == true` or active `KeepAlive`) to clean while still hidden:** Once saved or lease-released/expired, the next `sweep_tab_runtime(now)` past idle timeout or LRU cap must cleanly discard the hidden view without panicking or losing its `TabRecord`. *(Pinned in Task 8 & Task 9)*

---

## File Structure Map

- **Audio engine (`crates/rv-audio/src/`):**
  - `tap.rs`: `TapStreamState`, `AudioTapSnapshot` (`voice_id`, `generation`, `stream_state`, `seq`), `AudioTapHub::{set_stream_silent, clear_history_silent, close_stream}`, `TapWriter::{set_stream_state, push_samples(..., voice_id, voice_generation)}`, updated `inject_test_samples` + `close_stream_for_test`.
  - `player/render.rs`: `Voice` stores `voice_id` + `tap_generation`, passes both to `TapWriter::push_samples` and sets `TapStreamState::{Active, Silent}` lock-free.
  - `player/engine.rs`: `OutputEngine::current_voice_id`, uniform `voice_id` preservation on `PlaybackStart::SeekTo(_)` & mid-track `RestartAt(pos > 0.0)`, race-free `close_stream()` / `clear_history_silent()` / `set_stream_silent()` ordering across `stop`, `fail`, `pause`, `on_natural_end`, `enqueue_block`, and CUE-end seek.
  - `analysis.rs`: `OscilloscopeAnalyzer::update` clears on `!active`; `SpectrumAnalyzer::{clear, clear_peaks, is_settled(active, peak_mode)}`; `PeakMeterEngine::{clear, is_settled(active, floor_db, hold)}`.
- **Media & App (`crates/rv-media/src/`, `crates/rv-app/src/`):**
  - `crates/rv-media/src/metadata_edit.rs`: `apply_track_edits_with_progress` & `undo_edit_batch_with_progress` (keeping thin wrappers `apply_track_edits` / `undo_edit_batch` if called internally, or direct optional callback parameter).
  - `crates/rv-app/src/lib.rs`: `pub use rv_audio::PlayerStatus;`.
  - `crates/rv-app/src/media_ops.rs`: forward per-track edit/undo progress into `MediaProgress` (`MediaPhase::Processing`).
- **Plugin API (`crates/rv-plugin-api/src/`):**
  - `host.rs`: `TabVisibility`, `KeepAliveId`, `KeepAliveKind`, `DEFAULT_KEEP_ALIVE_TTL`, `DEFAULT_KEEP_ALIVE_HEARTBEAT`, `PlayerSnapshot`, updated `HostEvent`, updated `HostServices`.
  - `tasks.rs`: auto-register `AbortHandle` in `spawn_task`/`spawn_blocking`/`*_with_app`; add `TrackedTaskOptions`, `spawn_tracked_task`, `spawn_tracked_blocking`, and `spawn_atomic_write`.
  - `lib.rs`: re-export new public types & constants.
- **Built-in Plugins (`crates/plugins/*/src/`):**
  - `oscilloscope/src/{view,render}.rs`, `spectrum/src/{view,render}.rs`, `peak-meter/src/{view,render}.rs`: pure `AudioTapSnapshot`-driven state machines + `TabVisibility` hibernation.
  - `lyrics/src/{view,view/render,editor_tap}.rs`: `PlayerSnapshot` sync, visibility hibernation, clean track switch, `AtomicWrite` save, Tap editor fixes.
  - `spectrogram/src/{view,view/render_view}.rs`: `PlayerSnapshot` sync, paused seek/stop/error fixes, visibility hibernation, `BackgroundWork` keep-alive + cooperative cancel.
  - `cover-viewer/src/view.rs`: `PlayerSnapshot` migration + uncached `Loading` flash fix.
  - `transcode/src/{lib,view,runner}.rs`: `CriticalJob` keep-alive + 10 s heartbeat + `tab_id`-keyed `TabStore<Job>` (retiring `ACTIVE_JOB = ""`).
  - `properties/src/shared.rs`: `AtomicWrite` keep-alive renewed by `MediaPhase::Processing` events, detached from tab-close abortion.
  - `chat/src/{runs,stream_events,view}.rs`: 60 s `BackgroundWork` keep-alive renewed on stream events + cooperative cancel registration.
- **Host UI (`crates/rv-ui/src/`, `messages/parts/`):**
  - Create `crates/rv-ui/src/dock/tab_runtime.rs`: `TabRuntime`, `LiveTabView`, `KeepAliveLease`, `RegisteredTask`, `TabDiscardPolicy` (300 s idle, 8 hidden LRU, 5 s sweep).
  - Modify `crates/rv-ui/src/dock/{mod,dock_tab_body,zone_view,popout_window_view}.rs`, `crates/rv-ui/src/app.rs`: delegate view ownership to `TabRuntime`, purge window views on teardown, preserve `mounted_view_for_test`.
  - Modify `crates/rv-ui/src/plugins/host.rs`: implement new `HostServices` methods (`player`, `tab_visibility`, keep-alive, task registration).
  - Modify `crates/rv-ui/src/state.rs`, `state/{player,playback_queue,docks,modal_stack,close_confirm,events}.rs`: integrate `TabRuntime`, 5 s maintenance timer, visibility reconciliation, authoritative `PlayerSnapshot` emission with `committed` + `player_position_seq`, `CriticalJob` close-confirmation dialog.
  - Modify `messages/parts/shell.*.json` (all 10 locales): add `shell.dock.cancelJob*` and `shell.dock.discardAndCancelJob*`.
- **Tests (`crates/rv-audio`, `crates/rv-media`, `crates/rv-app`, `crates/rv-ui/src/tests.rs`, `crates/rv-ui/tests/plugins/*.rs`):**
  - Unit, lifecycle, and real-playback integration regression tests covering every requirement and Review Focus item.

---

### Task 1: `rv-audio` 3-State Physical Stream Tap (`TapStreamState`, `voice_id`, `generation`) & Race-Free `OutputEngine`

**Files:**
- Modify: `crates/rv-audio/src/tap.rs`
- Modify: `crates/rv-audio/src/lib.rs`
- Modify: `crates/rv-audio/src/player/render.rs`
- Modify: `crates/rv-audio/src/player/engine.rs`
- Modify: `crates/rv-audio/src/player/tests/realtime.rs`
- Test: `crates/rv-audio/src/tap.rs` (unit tests) & `crates/rv-audio/src/player/tests/seek.rs`

**Interfaces:**
- Consumes: existing `AudioTapHub`, `TapWriter`, `Voice`, `OutputEngine`, `PlaybackStart`.
- Produces (exported from `rv_audio`):
  - `pub enum TapStreamState { Closed, Silent, Active }` (with `Default` = `Closed`, `Copy`, `Eq`)
  - `AudioTapSnapshot { samples: Vec<f32>, channels: usize, sample_rate: u32, voice_id: u64, generation: u64, stream_state: TapStreamState, seq: u64 }` (replaces `signal_active: bool`)
  - `AudioTap::stream_state(&self) -> TapStreamState` (replaces `is_signal_active`)
  - `#[cfg(any(test, feature = "test-support"))] AudioTap::inject_test_samples(&self, samples: &[f32], channels: usize, sample_rate: u32, gain: f32, voice_id: u64, generation: u64, stream_state: TapStreamState)`
  - `#[cfg(any(test, feature = "test-support"))] AudioTap::close_stream_for_test(&self)`
  - `#[cfg(any(test, feature = "test-support"))] AudioTap::active_consumer_count_for_test(&self) -> usize`

- [ ] **Step 1: Write failing unit & player tests for `TapStreamState`, ring-drain on `close_stream`, pause-with-zero-grace, fail, and uniform seek `voice_id`**

Add unit tests in `crates/rv-audio/src/tap.rs` (`mod tests`) and headless player tests in `crates/rv-audio/src/player/tests/seek.rs`:
```rust
// In crates/rv-audio/src/tap.rs (mod tests):
#[test]
fn close_stream_drains_unread_ring_blocks_and_resets_format() {
    let hub = Arc::new(AudioTapHub::new());
    let tap = AudioTap::new(Arc::clone(&hub));
    let _lease = tap.subscribe();
    let mut writer = hub.install_stream();
    writer.set_stream_state(TapStreamState::Active);
    writer.push_samples(&[0.5, -0.5, 0.25, -0.25], 2, 48_000, 1.0, 10, 10);
    // Unread block is sitting in the rtrb ring right before close_stream().
    hub.close_stream();
    let mut snap = AudioTapSnapshot::default();
    tap.read_snapshot(TapPoint::PreFader, 64, &mut snap);
    assert_eq!(snap.stream_state, TapStreamState::Closed);
    assert!(snap.samples.is_empty());
    assert_eq!(snap.channels, 0);
    assert_eq!(snap.sample_rate, 0);
    assert!(snap.seq > 0);
}

// In crates/rv-audio/src/player/tests/seek.rs:
// 1. stop_and_fail_close_tap_stream_and_clear_history:
//    Play headless WAV -> render blocks -> assert Active & non-empty samples -> engine.stop() ->
//    assert Closed, empty samples, channels == 0, sample_rate == 0, voice_id/generation/seq bumped.
//    Then load missing file -> fail() -> assert Closed & empty samples.
// 2. pause_with_zero_grace_immediately_sets_tap_silent:
//    Configure pause_grace = Duration::ZERO, play -> render blocks -> assert Active ->
//    engine.pause() -> assert snap.stream_state == TapStreamState::Silent immediately without extra render.
// 3. seek_preserves_voice_id_on_native_and_reopen_paths_while_new_track_bumps_voice_id:
//    Play track A -> render -> record (v1, g1) -> native in-place seek -> render ->
//    assert voice_id == v1 && generation != g1.
//    Force non-in-place reopen seek (`PlaybackStart::SeekTo`) -> render ->
//    assert voice_id == v1 && generation != g2.
//    Load track B (`PlaybackStart::LoadAt(0.0)`) -> render ->
//    assert voice_id != v1 && generation != g3.
```

- [ ] **Step 2: Run `rv-audio` tests to verify they fail**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-audio tap::tests::close_stream_drains_unread_ring_blocks_and_resets_format
```
Expected: FAIL (compile error: `TapStreamState` / `close_stream` not defined).

- [ ] **Step 3: Implement `TapStreamState`, `voice_id`, `AudioTapHub` transitions, `Voice` fields, and `OutputEngine` ordering**

1. In `crates/rv-audio/src/tap.rs` (and re-export `TapStreamState` in `crates/rv-audio/src/lib.rs`):
   - Define `TapStreamState::{Closed = 0, Silent = 1, Active = 2}` with `from_u8` / `as_u8` helpers; store `stream_state: Arc<AtomicU8>` on `AudioTapHub` and `TapWriter` (replacing `signal_active: Arc<AtomicBool>`).
   - Add `voice_id: u64` to `TapBlock`, `TapHistory`, and `AudioTapSnapshot`; replace `AudioTapSnapshot.signal_active` with `stream_state: TapStreamState`.
   - Implement `AudioTapHub::set_stream_silent(&self)`, `AudioTapHub::clear_history_silent(&self)` (stores `Silent`, drains `consumer`, clears `pre`/`post`, bumps `generation` & `seq`), and `AudioTapHub::close_stream(&self)` (stores `Closed`, drains `consumer`, clears `pre`/`post`, zeroes `channels`/`sample_rate`, bumps `voice_id`, `generation`, `seq`).
   - Update `TapWriter::set_stream_state(&self, state: TapStreamState)` and `TapWriter::push_samples(..., voice_id: u64, voice_generation: u64)` (still strictly lock-free & allocation-free; `generation = (self.stream_seq << 32) ^ voice_generation`).
   - Replace `AudioTap::is_signal_active` with `AudioTap::stream_state(&self) -> TapStreamState`; destructively update `inject_test_samples` and add `close_stream_for_test` and `active_consumer_count_for_test` behind `#[cfg(any(test, feature = "test-support"))]`.
2. In `crates/rv-audio/src/player/render.rs`:
   - Pass `voice_id: u64` into `Voice::new(...)`; initialize `tap_generation = next_tap_generation()`.
   - In `Voice::adopt_swaps`, bump `self.tap_generation = next_tap_generation()` WITHOUT changing `self.voice_id`.
   - Update `RtOutput::render` / `Voice::render` calls from `tap.set_signal_active(true/false)` to `tap.set_stream_state(TapStreamState::Active / Silent)` and pass `self.voice_id, self.tap_generation` to `tap.push_samples(...)`.
3. In `crates/rv-audio/src/player/engine.rs`:
   - Add `current_voice_id: u64` to `OutputEngine`.
   - In `try_start_playback` / `enqueue_block`: preserve `self.current_voice_id` (allocating only if `0`) when `matches!(start, PlaybackStart::SeekTo(_))` or `matches!(start, PlaybackStart::RestartAt(pos) if pos > 0.0)`; otherwise allocate a fresh `voice_id = next_tap_generation()` and assign `self.current_voice_id = voice_id`. Right after `backend.retire_source()` in `enqueue_block`, call `self.shared.tap_hub.clear_history_silent()`.
   - In `stop()` and `fail()`: after `self.stop_output()`, call `self.shared.tap_hub.close_stream()` and set `self.current_voice_id = 0`.
   - In `seek_inner()` CUE-end branch (line 1051): after `self.stop_output()`, call `self.shared.tap_hub.clear_history_silent()`.
   - In `pause()`: after `source.paused.store(true, Ordering::Release)`, call `self.shared.tap_hub.set_stream_silent()`.
   - In `on_natural_end()`: call `self.shared.tap_hub.set_stream_silent()`.
4. Update existing `rv-audio` internal tests (`tap.rs`, `player/tests/realtime.rs`, etc.) to use `TapStreamState` and verify `assert_no_alloc` still passes.

- [ ] **Step 4: Run all `rv-audio` tests (including `realtime` allocation-free tests)**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-audio
```
Expected: ALL tests in `rv-audio` PASS (including `assert_no_alloc`).

- [ ] **Step 5: Commit Task 1**

```bash
git add crates/rv-audio/src/tap.rs crates/rv-audio/src/lib.rs crates/rv-audio/src/player/render.rs crates/rv-audio/src/player/engine.rs crates/rv-audio/src/player/tests/
git commit -m "feat(rv-audio): replace signal_active with 3-state TapStreamState and voice_id"
```

---

### Task 2: `rv-audio` Analyzer Engines (`OscilloscopeAnalyzer`, `SpectrumAnalyzer`, `PeakMeterEngine`)

**Files:**
- Modify: `crates/rv-audio/src/analysis.rs`
- Test: `crates/rv-audio/src/analysis.rs` (unit tests)

**Interfaces:**
- Consumes: `PeakHoldMode`, `SpectrumPeakMode` in `crates/rv-audio/src/analysis.rs`.
- Produces (exported from `rv_audio`):
  - `OscilloscopeAnalyzer::update(...)` clears `trails` and `correlation = 0.0` immediately when `!active`.
  - `SpectrumAnalyzer::clear(&mut self)` (zeros `levels` and `caps`)
  - `SpectrumAnalyzer::clear_peaks(&mut self)` (zeros `caps` only)
  - `SpectrumAnalyzer::is_settled(&self, active: bool, peak_mode: SpectrumPeakMode) -> bool`
  - `PeakMeterEngine::clear(&mut self)` (resets channels to silent, clears hold timers & clipped)
  - `PeakMeterEngine::is_settled(&self, active: bool, floor_db: f32, hold: PeakHoldMode) -> bool`

- [ ] **Step 1: Write failing unit tests in `crates/rv-audio/src/analysis.rs`**

```rust
#[test]
fn oscilloscope_clears_trails_and_correlation_when_inactive() {
    let mut analyzer = OscilloscopeAnalyzer::new();
    let stereo: Vec<f32> = (0..1024).flat_map(|i| {
        let s = (i as f32 * 0.1).sin() * 0.8;
        [s, s]
    }).collect();
    analyzer.update(&stereo, 2, 48_000, &OscilloscopeConfig::default(), true);
    assert!(!analyzer.trails().is_empty());
    assert!(analyzer.latest_correlation() > 0.5);
    analyzer.update(&[], 2, 48_000, &OscilloscopeConfig::default(), false);
    assert!(analyzer.trails().is_empty());
    assert_eq!(analyzer.latest_correlation(), 0.0);
    assert!(analyzer.is_settled(false));
}

#[test]
fn spectrum_infinite_caps_settle_once_levels_decay_and_clear_resets_caps() {
    let mut analyzer = SpectrumAnalyzer::new(1024);
    let mut cfg = SpectrumConfig::default();
    cfg.peak_mode = SpectrumPeakMode::Infinite;
    let tone: Vec<f32> = (0..2048).flat_map(|i| {
        let s = (i as f32 * 0.25).sin() * 0.9;
        [s, s]
    }).collect();
    analyzer.update(&tone, 2, 48_000, 0.016, &cfg, true);
    assert!(analyzer.series()[0].caps.iter().any(|&c| c > 0.1));
    for _ in 0..200 {
        analyzer.update(&[], 2, 48_000, 0.05, &cfg, false);
    }
    assert!(analyzer.series()[0].caps.iter().any(|&c| c > 0.1), "infinite caps stay latched");
    assert!(analyzer.is_settled(false, SpectrumPeakMode::Infinite));
    assert!(!analyzer.is_settled(false, SpectrumPeakMode::Decay));
    analyzer.clear_peaks();
    assert!(analyzer.series()[0].caps.iter().all(|&c| c == 0.0));
    analyzer.clear();
    assert!(analyzer.series()[0].levels.iter().all(|&l| l == 0.0));
}

#[test]
fn peak_meter_infinite_hold_settles_once_bars_decay_and_clear_resets_all() {
    let mut engine = PeakMeterEngine::new(2);
    let tone = vec![0.95_f32; 512];
    engine.update(&tone, 2, 48_000, 0.016, -60.0, PeakHoldMode::Infinite, true);
    assert!(engine.channels()[0].hold_db > -5.0);
    for _ in 0..200 {
        engine.update(&[], 2, 48_000, 0.05, -60.0, PeakHoldMode::Infinite, false);
    }
    assert!(engine.channels()[0].hold_db > -5.0, "infinite hold stays latched");
    assert!(engine.is_settled(false, -60.0, PeakHoldMode::Infinite));
    assert!(!engine.is_settled(false, -60.0, PeakHoldMode::Hold2s));
    engine.clear();
    assert!(engine.channels().iter().all(|ch| ch.peak_db <= -119.0 && ch.hold_db <= -119.0 && !ch.clipped));
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-audio analysis::tests::
```
Expected: FAIL (compile error: `clear_peaks`, `clear`, and new `is_settled` arity not defined).

- [ ] **Step 3: Implement analyzer fixes in `crates/rv-audio/src/analysis.rs`**

- `OscilloscopeAnalyzer::update`: when `!active`, call `self.clear()` and return.
- `SpectrumAnalyzer`: add `pub fn clear(&mut self)` and `pub fn clear_peaks(&mut self)`; change `is_settled(&self, active: bool, peak_mode: SpectrumPeakMode) -> bool` so `SpectrumPeakMode::Infinite` checks only `levels <= 0.002` while non-infinite modes check both `levels` and `caps`.
- `PeakMeterEngine`: add `pub fn clear(&mut self)`; change `is_settled(&self, active: bool, floor_db: f32, hold: PeakHoldMode) -> bool` so `PeakHoldMode::Infinite` checks `peak_db <= floor_db + 0.05 && rms_db <= floor_db + 0.05` while timed/off modes also check `hold_db <= floor_db + 0.05`.

- [ ] **Step 4: Run `rv-audio` tests and clippy**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-audio && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-audio --all-targets -- -D warnings
```
Expected: ALL tests PASS and clippy exits 0.

- [ ] **Step 5: Commit Task 2**

```bash
git add crates/rv-audio/src/analysis.rs
git commit -m "fix(rv-audio): clear oscilloscope on inactive and settle infinite peak hold analyzers"
```

---

### Task 3: `rv-media` & `rv-app` Per-Track Edit/Undo Progress + `PlayerStatus` Re-Export

**Files:**
- Modify: `crates/rv-media/src/metadata_edit.rs`
- Modify: `crates/rv-media/src/lib.rs`
- Modify: `crates/rv-app/src/lib.rs`
- Modify: `crates/rv-app/src/media_ops.rs`
- Test: `crates/rv-app/src/tests.rs` (or `crates/rv-app/tests/` where media ops are tested)

**Interfaces:**
- Consumes: `MediaOperations::observe_mutation`, `MediaProgress`, `MediaPhase::Processing`.
- Produces:
  - `rv_media::apply_track_edits_with_progress(handle: &LibraryDatabase, request: &ApplyEditsRequest, on_progress: Option<Arc<dyn Fn(usize, usize) + Send + Sync>>) -> Result<ApplyEditsResult, EditError>`
  - `rv_media::undo_edit_batch_with_progress(handle: &LibraryDatabase, batch_id: i64, data_dir: &Path, on_progress: Option<Arc<dyn Fn(usize, usize) + Send + Sync>>) -> Result<UndoBatchResult, EditError>`
  - `rv_app::PlayerStatus` (`pub use rv_audio::PlayerStatus;` in `crates/rv-app/src/lib.rs`)
  - `AppService` `update_tags` / `set_cover` / `batch_apply` / `undo_batch` emit `MediaProgress { phase: MediaPhase::Processing, processed, total, .. }` after each track write/restore.

- [ ] **Step 1: Write failing test verifying multi-track `batch_apply` and `undo_batch` emit `MediaPhase::Processing` events**

Add an async test in `crates/rv-app` subscribing to `app.subscribe_media_progress()` before running a 2-track tag edit and then `undo_batch`, asserting at least two `MediaPhase::Processing` events with strictly increasing `processed` (`1`, `2`) and `total == 2` for both `BatchEdit` and `Undo`.

- [ ] **Step 2: Run the test to verify it fails**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-app media_edit_and_undo_emit_processing_progress
```
Expected: FAIL (`Processing` events count is `0`).

- [ ] **Step 3: Implement progress callbacks in `rv-media`, wire into `rv-app::MediaOperations`, and re-export `PlayerStatus`**

1. In `crates/rv-media/src/metadata_edit.rs` and `crates/rv-media/src/lib.rs`:
   - Add `apply_track_edits_with_progress` and `undo_edit_batch_with_progress` invoking `on_progress(processed, total)` after each track file/CUE write completes inside the loop. Keep `apply_track_edits` and `undo_edit_batch` delegating with `None`.
2. In `crates/rv-app/src/media_ops.rs`:
   - Add `observe_mutation_with_progress` (or pass a progress reporter into `observe_mutation`) that sends `MediaProgress { phase: MediaPhase::Processing, processed: processed as i64, total: total as i64, .. }` on `self.events`.
   - Wire `edit`, `set_cover`, `batch_apply`, and `undo_batch` to call `apply_track_edits_with_progress` / `undo_edit_batch_with_progress`.
3. In `crates/rv-app/src/lib.rs`:
   - Add `pub use rv_audio::PlayerStatus;`.

- [ ] **Step 4: Run `rv-media` and `rv-app` tests + clippy**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-app media_edit_and_undo_emit_processing_progress && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-media -p rv-app --all-targets -- -D warnings
```
Expected: PASS and clippy exits 0.

- [ ] **Step 5: Commit Task 3**

```bash
git add crates/rv-media/src/metadata_edit.rs crates/rv-media/src/lib.rs crates/rv-app/src/lib.rs crates/rv-app/src/media_ops.rs crates/rv-app/src/tests.rs
git commit -m "feat(rv-media,rv-app): emit per-track edit/undo progress and re-export PlayerStatus"
```

---

### Task 4: `rv-plugin-api` Breaking Lifecycle, Keep-Alive, `PlayerSnapshot`, and Task Registration Contract

**Files:**
- Modify: `crates/rv-plugin-api/src/host.rs`
- Modify: `crates/rv-plugin-api/src/tasks.rs`
- Modify: `crates/rv-plugin-api/src/lib.rs`
- Test: `crates/rv-plugin-api/src/lib.rs` (unit tests for `TrackedTaskOptions`, `KeepAliveKind`, `PlayerSnapshot`, and task auto-registration with a minimal test stub `HostServices`)

**Interfaces:**
- Consumes: `rv_app::PlayerStatus` (Task 3).
- Produces (exported from `rv_plugin_api`):
  - `pub enum TabVisibility { Visible, Hidden }`
  - `pub struct KeepAliveId(pub u64);`
  - `pub enum KeepAliveKind { BackgroundWork, CriticalJob, AtomicWrite }`
  - `pub const DEFAULT_KEEP_ALIVE_TTL: Duration = Duration::from_secs(30);`
  - `pub const DEFAULT_KEEP_ALIVE_HEARTBEAT: Duration = Duration::from_secs(10);`
  - `pub struct PlayerSnapshot { pub status: rv_app::PlayerStatus, pub track: Option<NowPlaying>, pub current_time: f64, pub duration: f64, pub committed: bool }` (plus `impl PlayerSnapshot { pub fn track_id(&self) -> Option<i64> }` and `Default` with `status: PlayerStatus::Idle, committed: true`; derive `PartialEq` on `NowPlaying` as well!)
  - `HostEvent`:
    - Replace `PlayerChanged { now_playing: Option<NowPlaying> }` with `PlayerChanged(PlayerSnapshot)`
    - Add `TabVisibilityChanged { tab_id: SharedString, visibility: TabVisibility }`
    - Add `TabKeepAliveExpired { tab_id: SharedString, id: KeepAliveId }`
    - Add `TabDiscarded { tab_id: SharedString }`
  - `HostServices`:
    - Remove `begin_long_task`, `end_long_task`, `now_playing`
    - Add:
      - `fn player(&self, cx: &App) -> PlayerSnapshot;`
      - `fn tab_visibility(&self, tab_id: &str, cx: &App) -> TabVisibility;`
      - `fn acquire_keep_alive(&self, tab_id: &str, kind: KeepAliveKind, ttl: Duration, cx: &mut App) -> KeepAliveId;`
      - `fn renew_keep_alive(&self, id: KeepAliveId, ttl: Duration, cx: &mut App) -> bool;`
      - `fn release_keep_alive(&self, id: KeepAliveId, cx: &mut App);`
      - `fn register_tab_task(&self, tab_id: &str, abort: tokio::task::AbortHandle, cancel: Option<Box<dyn FnOnce() + Send>>, keep_alive: Option<KeepAliveId>, cx: &mut App) -> u64;`
      - `fn unregister_tab_task(&self, task_id: u64, cx: &mut App);`
  - `rv_plugin_api::tasks`:
    - `spawn_task`, `spawn_blocking`, `spawn_task_with_app`, `spawn_blocking_with_app` auto-register/unregister with `register_tab_task` / `unregister_tab_task` whenever `host.tab_id()` is `Some(_)`, and silence `tracing::warn!` on `JoinError::is_cancelled()`.
    - `pub struct TrackedTaskOptions { pub cancel: Option<Box<dyn FnOnce() + Send>>, pub keep_alive: Option<KeepAliveId> }` (manual `Debug` impl with `finish_non_exhaustive`)
    - `spawn_tracked_task`, `spawn_tracked_blocking` (delivering `(WeakEntity<V>, Result<T, JoinError>, &mut App)` or `&mut V` as appropriate; use `with_app` variant so views can release leases cleanly even if view dropped).
    - `spawn_atomic_write` helper (acquires `KeepAliveKind::AtomicWrite`, never registers abort handle with `TabRuntime`, tracks `HostEvent::TabClosed` retirement flag, releases lease on completion after calling `complete(&PluginHost, T, bool /* tab_alive */, &mut App)`).

- [ ] **Step 1: Write unit tests in `crates/rv-plugin-api/src/tasks.rs` (`#[cfg(test)]`) asserting task auto-registration/unregistration and cancellation silencing**

Test using a minimal mock `HostServices` inside `rv-plugin-api`:
- Calling `spawn_task` with `tab_id = Some("tab-1")` calls `register_tab_task("tab-1", ...)` immediately and `unregister_tab_task(id)` when the future completes.
- Calling `spawn_atomic_write` acquires `KeepAliveKind::AtomicWrite`, does NOT call `register_tab_task`, and releases the `KeepAliveId` after `complete` runs.

- [ ] **Step 2: Run `rv-plugin-api` tests to verify failure**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-api
```
Expected: FAIL (compile error: new types & helpers not defined yet).

- [ ] **Step 3: Implement `host.rs`, `tasks.rs`, and `lib.rs` exports**

Implement the exact types, trait methods, and helpers listed in **Interfaces** above. Ensure `#[derive(Debug)]` (or manual `Debug` with `finish_non_exhaustive()` for `TrackedTaskOptions`) on every public type.

- [ ] **Step 4: Run `rv-plugin-api` tests and clippy**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-api && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-plugin-api --all-targets -- -D warnings
```
Expected: PASS and clippy exits 0.

- [ ] **Step 5: Commit Task 4**

```bash
git add crates/rv-plugin-api/src/host.rs crates/rv-plugin-api/src/tasks.rs crates/rv-plugin-api/src/lib.rs
git commit -m "feat(rv-plugin-api): replace long-task/now_playing with TabVisibility, KeepAlive, and PlayerSnapshot"
```

---

### Task 5: Pure Audio-Stream Driven Real-Time Analyzer Plugins (`oscilloscope`, `spectrum`, `peak-meter`)

**Files:**
- Modify: `crates/plugins/oscilloscope/src/view.rs`
- Modify: `crates/plugins/oscilloscope/src/render.rs`
- Modify: `crates/plugins/spectrum/src/view.rs`
- Modify: `crates/plugins/spectrum/src/render.rs`
- Modify: `crates/plugins/peak-meter/src/view.rs`
- Modify: `crates/plugins/peak-meter/src/render.rs`

**Interfaces:**
- Consumes: `TapStreamState`, `AudioTapSnapshot::{voice_id, generation, stream_state, seq}`, `OscilloscopeAnalyzer`, `SpectrumAnalyzer::{clear, clear_peaks, is_settled}`, `PeakMeterEngine::{clear, is_settled}` (Tasks 1–2); `TabVisibility`, `HostEvent::{TabVisibilityChanged, PlayerChanged}`, `HostServices::tab_visibility` (Task 4).
- Produces: Zero `PlayerStatus` branching for rendering/clearing/settling inside any analyzer; deterministic visibility hibernation (dropping `AudioTapLease` when `Hidden` and re-acquiring on `Visible`).

- [ ] **Step 1: Inspect and update `crates/plugins/oscilloscope/src/{view,render}.rs`**

Implement the exact stream-and-visibility contract from Spec §5.8:
- Hold `visible: bool` initialized from `host.services().tab_visibility(&tab_id, cx) == TabVisibility::Visible` and `lease: Option<AudioTapLease>` (acquired ONLY while `visible`).
- Hold `last_voice_id: u64`, `last_generation: u64`, `last_seq: u64`.
- On `HostEvent::TabVisibilityChanged { tab_id, visibility }` matching `self.tab_id`:
  - `Hidden` → `self.visible = false; self.lease = None; self.pump_frames_remaining = 0;` (stop requesting animation frames).
  - `Visible` → `self.visible = true; self.lease = Some(self.tap.subscribe()); self.arm_startup_pump(); cx.notify();`.
- On `HostEvent::PlayerChanged(player)` when `self.visible`: wake nudge (`cx.notify()`, and arm `StartupPump` only while stream may be opening, i.e. `matches!(player.status, PlayerStatus::Playing | PlayerStatus::Loading)`).
- In `step()` (never called when `!self.visible`):
  - `TapStreamState::Closed` → `self.analyzer.clear(); self.last_voice_id = 0; self.last_generation = 0; self.last_seq = snap.seq; self.last_channels = 0; self.last_sample_rate = 0;` → settled immediately!
  - `TapStreamState::Silent` → `self.analyzer.clear(); self.last_seq = snap.seq;` → settled immediately (clean Idle canvas, zero waveform behind Idle text!).
  - `TapStreamState::Active`:
    - If `snap.voice_id != self.last_voice_id || snap.generation != self.last_generation` → `self.analyzer.clear(); self.last_voice_id = snap.voice_id; self.last_generation = snap.generation;`
    - Only feed `self.analyzer.update(...)` when `snap.seq != self.last_seq` (no duplicate trail frame on stale `seq`), updating `self.last_seq = snap.seq`.
    - Stay armed (`!settled`) while `Active`.

- [ ] **Step 2: Update `crates/plugins/spectrum/src/{view,render}.rs`**

Implement Spec §5.8:
- Same `visible: bool` + `lease: Option<AudioTapLease>` hibernation & `HostEvent::TabVisibilityChanged` / wake-nudge handling.
- In `step()`:
  - `TapStreamState::Closed` → `self.analyzer.clear(); self.last_voice_id = 0; self.last_generation = 0; self.last_seq = snap.seq; self.last_sample_rate = 0;` → settled immediately.
  - `TapStreamState::Silent` → decay with `active = false` (`&[]`); settle via `self.analyzer.is_settled(false, config.peak_mode)` (so `Infinite` caps remain visible with zero 60 FPS spin!).
  - `TapStreamState::Active`:
    - If `snap.voice_id != self.last_voice_id` → `self.analyzer.clear_peaks(); self.last_voice_id = snap.voice_id;`
    - If `snap.generation != self.last_generation` → `self.last_generation = snap.generation;` (preserve `Infinite` caps on seek!).
    - Only run FFT `analyzer.update(&snap.samples, ..., true)` when `snap.seq != self.last_seq`; when `snap.seq == self.last_seq`, skip redundant FFT while remaining armed.
- In `spectrum/src/render.rs`: update `is_idle(data)` so it returns `true` when `!data.active && levels_all_silent && (data.peak_mode != SpectrumPeakMode::Infinite || caps_all_silent)` (Pause with `Infinite` caps shows held caps cleanly without idle text overlap; Stop/`Closed` clears caps and shows Idle cleanly).

- [ ] **Step 3: Update `crates/plugins/peak-meter/src/{view,render}.rs`**

Implement Spec §5.8:
- Same `visible: bool` + `lease: Option<AudioTapLease>` hibernation & `HostEvent::TabVisibilityChanged` / wake-nudge handling.
- In `step()`:
  - `TapStreamState::Closed` → `self.engine.clear(); self.engine = PeakMeterEngine::new(2); self.last_voice_id = 0; self.last_generation = 0; self.last_seq = snap.seq; self.last_sample_rate = 0;` → settled immediately, clean 2ch Idle readout & hint.
  - `TapStreamState::Silent` → decay with `active = false` (`&[]`); settle via `self.engine.is_settled(false, floor_db, hold_mode)` (so `Infinite` hold & `CLIP` lamp stay visible with zero 60 FPS spin!).
  - `TapStreamState::Active`:
    - If `snap.voice_id != self.last_voice_id` → `self.engine.reset_hold_and_clip(); self.last_voice_id = snap.voice_id;`
    - If `snap.generation != self.last_generation` → `self.last_generation = snap.generation;` (preserve `Infinite` hold & `CLIP` on seek!).
    - Pass `fresh_samples` only when `snap.seq != self.last_seq`, updating `self.last_seq = snap.seq`.

- [ ] **Step 4: Compile and run unit tests & clippy on all three analyzer plugin crates**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-oscilloscope -p rv-plugin-spectrum -p rv-plugin-peak-meter && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-plugin-oscilloscope -p rv-plugin-spectrum -p rv-plugin-peak-meter --all-targets --features test-support -- -D warnings
```
Expected: ALL compile, tests PASS, clippy exits 0.

- [ ] **Step 5: Commit Task 5**

```bash
git add crates/plugins/oscilloscope/src/ crates/plugins/spectrum/src/ crates/plugins/peak-meter/src/
git commit -m "feat(analyzers): drive oscilloscope, spectrum, and peak-meter purely from TapStreamState and TabVisibility"
```

---

### Task 6: Playback-Aware Plugins (`lyrics`, `spectrogram`, `cover-viewer`)

**Files:**
- Modify: `crates/plugins/lyrics/src/view.rs`
- Modify: `crates/plugins/lyrics/src/view/render.rs`
- Modify: `crates/plugins/lyrics/src/editor_tap.rs`
- Modify: `crates/plugins/spectrogram/src/view.rs`
- Modify: `crates/plugins/spectrogram/src/view/render_view.rs`
- Modify: `crates/plugins/cover-viewer/src/view.rs`

**Interfaces:**
- Consumes: `PlayerSnapshot`, `HostEvent::{PlayerChanged, TabVisibilityChanged}`, `HostServices::{player, tab_visibility, acquire_keep_alive, renew_keep_alive, release_keep_alive}`, `tasks::{spawn_tracked_blocking, spawn_atomic_write}` (Task 4).
- Produces: Race-free playhead sync on Play/Pause/Resume/Stop/Seek/Next/Previous/Error/RepeatOne, visibility hibernation, `AtomicWrite` lyrics save, and `BackgroundWork` spectrogram decode keep-alive.

- [ ] **Step 1: Update `crates/plugins/lyrics/src/{view,view/render,editor_tap}.rs`**

Implement Spec §5.10(1):
- Track `visible: bool` from `host.services().tab_visibility(&tab_id, cx)` and `HostEvent::TabVisibilityChanged`:
  - `Hidden` → drop `self.playhead_task = None`.
  - `Visible` → re-sync `active_line` from `host.services().player(cx)` and call `ensure_playhead_timer(cx)`.
- Replace `now_playing` reads with `host.services().player(cx)` and `HostEvent::PlayerChanged(player)`:
  - View mode (`follow == true` or pinned `follow == false`):
    - If `matches!(player.status, PlayerStatus::Idle | PlayerStatus::Error)` or `player.track_id() != self.effective_track_id()` → `self.playhead_task = None; self.active_line = None;`.
    - If `player.status == PlayerStatus::Paused` and `player.track_id() == self.effective_track_id()` → `self.playhead_task = None;` AND recompute `self.active_line` from `player.current_time`.
    - If `player.status == PlayerStatus::Playing` and `player.track_id() == self.effective_track_id()` → update `self.active_line` from `player.current_time` and run `playhead_task` iff `self.visible`.
  - Edit mode: always call `cx.notify()` on `PlayerChanged`.
  - In `editor_tap.rs` / `toggle_play`: if `player.status == PlayerStatus::Idle` or `player.track_id() != self.effective_track_id()`, call `host.services().seek_or_play_track(track_id, 0.0, cx)` instead of `toggle_play_pause()`.
- In `load_track`: when switching to a different `track_id` than currently loaded, reset `self.active_line = None`, `self.manual_scroll_until = None`, and `self.scroll_handle.set_offset(point(px(0.), px(0.)))`.
- In `LyricsView::save`: use `spawn_atomic_write` (`KeepAliveKind::AtomicWrite`) so saving commits receipts (`set_last_edit_batch_id`, `reload_after_write`, toast) even if the tab closes mid-save, and updates view fields only if the view is still alive.

- [ ] **Step 2: Update `crates/plugins/spectrogram/src/{view,view/render_view}.rs`**

Implement Spec §5.10(2):
- Track `visible: bool` from `tab_visibility` & `HostEvent::TabVisibilityChanged`:
  - `Hidden` → cancel `playhead_task` and `progress_task` (UI repaint timers); active decode tasks continue running under `KeepAliveKind::BackgroundWork`.
  - `Visible` → re-sync `playing_time`, restart `playhead_task` if playing, restart `progress_task` if any slot is still loading.
- Drive `ensure_playhead` from `host.services().player(cx)` (never stale `app.transport().state()`):
  - `Playing` on a slot in `self.slots` → set `playing_time = Some((id, player.current_time))`, spawn `playhead_task` iff `self.visible`.
  - `Paused` on a slot in `self.slots` → stop `playhead_task`, **update `playing_time = Some((id, player.current_time))`**.
  - `Idle`, `Error`, or `track_id` not in `self.slots` → stop `playhead_task` AND clear `playing_time = None`.
- In `replace_slots`: reset `self.viewport.reset()`, `self.hover = None`, and `self.playing_time = None`.
- In `restart_analysis` / `cancel_all`: acquire `KeepAliveKind::BackgroundWork` (`DEFAULT_KEEP_ALIVE_TTL`) while decode tasks are active; register each decode task with `spawn_tracked_blocking` (passing cooperative `cancel.store(true, Ordering::Relaxed)` + `Some(keep_alive_id)`); renew lease on decode progress updates; release lease when all slots finish or `cancel_all` runs.

- [ ] **Step 3: Update `crates/plugins/cover-viewer/src/view.rs`**

Implement Spec §5.10(3):
- Migrate `host.services().now_playing(cx)` and `HostEvent::PlayerChanged { now_playing }` to `host.services().player(cx)` and `HostEvent::PlayerChanged(player)`.
- When `self.state.follow` and `player.status == PlayerStatus::Loading` with `track.title.is_empty() && !track.has_cover`, leave `self.tracks = None` while `load_tracks` loads from SQLite so the UI shows `coverViewer.loading` rather than flashing `coverViewer.empty`.

- [ ] **Step 4: Compile, test, and clippy `lyrics`, `spectrogram`, `cover-viewer`**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-lyrics -p rv-plugin-spectrogram -p rv-plugin-cover-viewer && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-plugin-lyrics -p rv-plugin-spectrogram -p rv-plugin-cover-viewer --all-targets --features test-support -- -D warnings
```
Expected: ALL compile, tests PASS, clippy exits 0.

- [ ] **Step 5: Commit Task 6**

```bash
git add crates/plugins/lyrics/src/ crates/plugins/spectrogram/src/ crates/plugins/cover-viewer/src/
git commit -m "fix(plugins): sync lyrics, spectrogram, and cover-viewer with PlayerSnapshot and TabVisibility"
```

---

### Task 7: Job-Bearing Plugins (`transcode`, `properties`, `chat`)

**Files:**
- Modify: `crates/plugins/transcode/src/lib.rs`
- Modify: `crates/plugins/transcode/src/view.rs`
- Modify: `crates/plugins/transcode/src/runner.rs`
- Modify: `crates/plugins/properties/src/shared.rs`
- Modify: `crates/plugins/chat/src/runs.rs`
- Modify: `crates/plugins/chat/src/stream_events.rs`
- Modify: `crates/plugins/chat/src/view.rs`

**Interfaces:**
- Consumes: `KeepAliveKind::{BackgroundWork, CriticalJob, AtomicWrite}`, `DEFAULT_KEEP_ALIVE_TTL`, `DEFAULT_KEEP_ALIVE_HEARTBEAT`, `HostServices::{acquire_keep_alive, renew_keep_alive, release_keep_alive, register_tab_task, unregister_tab_task}`, `tasks::spawn_atomic_write` (Task 4); `MediaPhase::Processing` for edit/undo (Task 3).
- Produces: Heartbeat-renewed keep-alive leases across all 3 job-bearing plugins, cooperative task cancellation on tab close / TTL expiry for `transcode` & `chat`, `tab_id`-keyed `TabStore<Job>` in `transcode`, and atomic commit-through writes in `properties`.

- [ ] **Step 1: Migrate `crates/plugins/transcode/src/{lib,view,runner}.rs`**

Implement Spec §5.10(4):
- Remove `const ACTIVE_JOB: &str = "";`. Store `Job::Running` and `Job::Finished` in `TabStore<Job>` keyed directly by `self.tab_id`!
- Update `running_queue(host, cx)` to check `store.entries.values()` for any `Job::Running(progress)` (and `TranscodeView::running`/`job` to inspect `store.entries.get(&self.tab_id)`).
- In `runner.rs::start`:
  - Call `let keep_alive = services.acquire_keep_alive(&tab, KeepAliveKind::CriticalJob, DEFAULT_KEEP_ALIVE_TTL, cx);`.
  - Spawn the worker on `services.tokio(cx)` and register `(abort_handle, Some(Box::new(move || cancel_for_host.store(true, Ordering::Relaxed))), Some(keep_alive))` via `services.register_tab_task(...)`.
  - Renew `keep_alive` on every progress callback AND on a `DEFAULT_KEEP_ALIVE_HEARTBEAT` (10 s) liveness timer while the worker future is still actively running (cancelled as soon as the worker finishes or cancels).
  - On completion/cancel/error: call `services.unregister_tab_task(task_id, cx)` and `services.release_keep_alive(keep_alive, cx)`.

- [ ] **Step 2: Migrate `crates/plugins/properties/src/shared.rs`**

Implement Spec §5.10(4):
- Replace `begin_long_task` / `end_long_task` in `spawn_write` with `KeepAliveKind::AtomicWrite` (`DEFAULT_KEEP_ALIVE_TTL`).
- Never register an `AbortHandle` with `TabRuntime` so disk + SQLite + undo commits finish atomically even if the tab is closed mid-write (keep the existing `HostEvent::TabClosed` `retired` flag to skip writing back into a closed tab's draft).
- While the write future is in flight, subscribe to `services.app(cx).subscribe_media_progress()` in a lightweight GPUI watcher task that renews `keep_alive` whenever `MediaProgress { phase: MediaPhase::Processing, operation: MediaOperation::Edit | Cover | BatchEdit | Undo, .. }` arrives; drop the watcher and release `keep_alive` on completion.

- [ ] **Step 3: Migrate `crates/plugins/chat/src/{runs,stream_events,view}.rs`**

Implement Spec §5.10(4):
- Add `CHAT_STREAM_KEEP_ALIVE_TTL: Duration = Duration::from_secs(60);`.
- In `LocalRun`: store `keep_alive: Option<KeepAliveId>` and `task_id: Option<u64>`.
- In `runs.rs::start_run`:
  - Acquire `KeepAliveKind::BackgroundWork` with 60 s TTL (if `host.tab_id()` is `Some(tab_id)`).
  - Share `stream_id_slot: Arc<Mutex<Option<String>>>` alongside `stop_requested: Arc<AtomicBool>`. Populate `stream_id_slot` as soon as `start_agent_stream_with_channel` returns `Ok((id, events))`.
  - Register `worker.abort_handle()` + cooperative cancel closure (`stop_requested.store(true, Ordering::Relaxed); if let Some(id) = ... { app.cancel_agent_stream(&id); }`) + `Some(keep_alive)` via `register_tab_task`.
- In `on_stream_note`: on every `StreamNote::Started` / `StreamNote::Event`, renew `keep_alive` (`60 s`).
- In `finish_stream` / `StreamNote::Failed` / `Drop` cleanup: call `unregister_tab_task` and `release_keep_alive`.

- [ ] **Step 4: Compile, test, and clippy `transcode`, `properties`, `chat`**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-transcode -p rv-plugin-properties -p rv-plugin-chat && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-plugin-transcode -p rv-plugin-properties -p rv-plugin-chat --all-targets --features test-support -- -D warnings
```
Expected: ALL compile, tests PASS, clippy exits 0.

- [ ] **Step 5: Commit Task 7**

```bash
git add crates/plugins/transcode/src/ crates/plugins/properties/src/shared.rs crates/plugins/chat/src/
git commit -m "feat(plugins): migrate transcode, properties, and chat to heartbeat KeepAlive and task registration"
```

---

### Task 8: Host `TabRuntime`, Authoritative `PlayerSnapshot`, Strict Close Confirmation & 10-Locale Copy (`rv-ui`)

**Files:**
- Create: `crates/rv-ui/src/dock/tab_runtime.rs`
- Modify: `crates/rv-ui/src/dock/mod.rs`
- Modify: `crates/rv-ui/src/dock/dock_tab_body.rs`
- Modify: `crates/rv-ui/src/dock/zone_view.rs`
- Modify: `crates/rv-ui/src/dock/popout_window_view.rs`
- Modify: `crates/rv-ui/src/app.rs`
- Modify: `crates/rv-ui/src/plugins/host.rs`
- Modify: `crates/rv-ui/src/plugins/tests.rs`
- Modify: `crates/rv-ui/src/state.rs`
- Modify: `crates/rv-ui/src/state/player.rs`
- Modify: `crates/rv-ui/src/state/playback_queue.rs`
- Modify: `crates/rv-ui/src/state/docks.rs`
- Modify: `crates/rv-ui/src/state/modal_stack.rs`
- Modify: `crates/rv-ui/src/state/close_confirm.rs`
- Modify: `crates/rv-ui/src/state/events.rs`
- Modify: `messages/parts/shell.*.json` (all 10 locales)

**Interfaces:**
- Consumes: `rv-plugin-api` (Task 4), all 9 plugins (Tasks 5–7).
- Produces:
  - `TabRuntime` (`crates/rv-ui/src/dock/tab_runtime.rs`) with `ensure_tab_view`, `reconcile_visibility`, `acquire_keep_alive`, `renew_keep_alive`, `release_keep_alive`, `register_task`, `unregister_task`, `has_critical_job`, `quit_guard_job_count`, `sweep(now, is_dirty, ...)`, `retire_tab`, `purge_window_views`, plus `#[cfg(any(test, feature = "test-support"))]` inspection/sweep hooks (`sweep_tab_runtime_for_test(now, cx)`, `tab_visibility_for_test(tab_id)`, `set_tab_discard_policy_for_test(policy)`).
  - `WorkbenchState::plugin_player_snapshot(&self) -> PlayerSnapshot` and guaranteed `committed: false` → `committed: true` + `player_position_seq` `HostEvent::PlayerChanged(PlayerSnapshot)` delivery.
  - `close_confirm.rs` handling dirty tabs, `CriticalJob` tabs, and mixed multi-tab close requests across all 10 locales (`shell.dock.cancelJobTitle`, `shell.dock.cancelJobBody`, `shell.dock.cancelJobConfirm`, `shell.dock.discardAndCancelJobTitle`, `shell.dock.discardAndCancelJobBody`, `shell.dock.discardAndCancelJobConfirm`).

- [ ] **Step 1: Create `crates/rv-ui/src/dock/tab_runtime.rs` with unit tests for pure runtime policy (keep-alive TTL, idle timeout, 8-tab LRU, exemptions, window migration)**

Implement `TabRuntime`, `TabDiscardPolicy` (`idle_timeout = 300s`, `max_hidden_live_tabs = 8`, `sweep_interval = 5s`), `LiveTabView`, `KeepAliveLease`, `RegisteredTask`, and `SweepOutcome` (returning expired leases, discarded tab IDs, and tasks to abort/cancel so pure logic is unit-testable without a GPUI window, and `WorkbenchState` executes side effects cleanly!).
Include `#[cfg(any(test, feature = "test-support"))] live_views_for_test: Rc<RefCell<HashMap<(WindowId, String), AnyWeakView>>>` updated automatically on every insert/remove/purge so `AppRootView::mounted_view_for_test(&self, tab_id: &str)` keeps working cleanly.

- [ ] **Step 2: Wire `TabRuntime` into `WorkbenchState`, `DockTabBody`, `DockZoneView`, `AppRootView`, `PopoutWindowView`, and `WorkbenchHost`**

1. **`crates/rv-ui/src/state.rs` & `state/modal_stack.rs`**:
   - Replace `active_long_tasks: HashMap<String, usize>` and `mounted_dock_views` with `tab_runtime: TabRuntime`.
   - Start one lightweight GPUI background maintenance timer (`5 s`) in `WorkbenchState` (calling `sweep_tab_runtime(Instant::now(), cx)`) whenever the workbench is booted (guarded so tests with `BootOptions::NO_BRIDGES` don't spin unexpected timers, while tests can always call `sweep_tab_runtime_for_test(now, cx)` directly!).
   - `running_jobs()` and `quit_guard_state(cx)` count `self.tab_runtime.quit_guard_job_count()` (`CriticalJob` + `AtomicWrite`).
   - Remove `begin_long_task` / `end_long_task` from `WorkbenchState`.
2. **`crates/rv-ui/src/state/docks.rs`**:
   - Call `self.reconcile_tab_visibility(Instant::now(), cx)` on every `publish_workspace`, `apply_synced_workspace`, dock open/close, tab activate/move/split/close, and popout open/dock-back.
   - In `close_dock_tab` and workspace tab-retirement paths: call `tab_runtime.retire_tab(tab_id)` (cancels + aborts registered tasks, drops `BackgroundWork` & `CriticalJob` leases while preserving `AtomicWrite` leases detached until commit finishes, drops live views across all windows, removes `visibility_by_tab[tab_id]`), emit `HostEvent::TabClosed`, and call `sync_quit_guard(cx)`.
3. **`crates/rv-ui/src/dock/dock_tab_body.rs`**:
   - Remove `mounted: Option<(String, MountedView)>` and `MountedDockViews`.
   - In `render`: look up `current_tab(cx)` → call `state.update(cx, |state, cx| state.ensure_tab_view(window.window_handle().window_id(), &active, window, cx))` → render `AnyView::cached(StyleRefinement::default().size_full())`.
   - Subscribe only to `TabClosed` / `TabDiscarded` to trigger `cx.notify()`.
4. **`crates/rv-ui/src/dock/zone_view.rs`**:
   - Collapsing a dock zone drops only `self.groups` / `self.empty` layout wrappers — `TabRuntime` keeps the live plugin views intact.
5. **`crates/rv-ui/src/app.rs` & `crates/rv-ui/src/dock/popout_window_view.rs`**:
   - Call `state.update(cx, |s, _| s.purge_window_views(window_id))` when a main/popout window closes (`on_window_should_close` / window teardown).
   - Keep `AppRootView::mounted_view_for_test(&self, tab_id: &str) -> Option<AnyView>` backed by `TabRuntime`'s test mirror.
6. **`crates/rv-ui/src/plugins/host.rs`**:
   - Implement `player`, `tab_visibility`, `acquire_keep_alive`, `renew_keep_alive`, `release_keep_alive`, `register_tab_task`, `unregister_tab_task`; remove `begin_long_task`, `end_long_task`, `now_playing`.

- [ ] **Step 3: Implement authoritative `PlayerSnapshot` & `committed` / `player_position_seq` in `crates/rv-ui/src/state/{player,playback_queue}.rs`**

- Add `player_snapshot_committed: bool` (init `true`), `player_position_seq: u64` (init `0`), and `last_player_event: (Option<i64>, PlayerStatus, bool, u64)` to `WorkbenchState`.
- Update `update_player_snapshot(&mut self, committed: bool, update: impl FnOnce(&mut PlayerStateSnapshot), cx: &mut Context<Self>)`:
  - Sets `self.player_snapshot_committed = committed`.
  - Computes `key = (snapshot.track_id, snapshot.status, committed, self.player_position_seq)`.
  - If `self.last_player_event != key`: updates `last_player_event = key` and emits `HostEvent::PlayerChanged(self.plugin_player_snapshot())`.
- Optimistic callers (`toggle_play_pause`, `stop_playback`, `project_track`, `project_queue_navigation`, `seek_with_resume`) pass `committed = false`.
- `seek_with_resume` and `project_queue_navigation` (previous > 3 s restart-in-place) bump `self.player_position_seq = self.player_position_seq.wrapping_add(1)` and call `update_player_snapshot(false, ..., cx)`.
- `refresh_player` (ONLY when `self.pending_player_commands == 0`!) bumps `player_position_seq` if `restarted` (`RepeatOne`), then calls `update_player_snapshot(true, |player| *player = snapshot, cx)`.
- `set_playback_preview` passes `committed = true`.

- [ ] **Step 4: Implement `CriticalJob` Close Confirmation in `crates/rv-ui/src/state/close_confirm.rs` and add 10-locale strings in `messages/parts/shell.*.json`**

- Update `PendingTabClose { targets: Vec<String>, has_dirty: bool, has_critical_job: bool }`.
- In `request_close_tabs`: check `has_dirty = targets.iter().any(|id| self.tab_dirty(id, cx))` and `has_critical_job = targets.iter().any(|id| self.tab_has_critical_job(id))`. Open `ConfirmDialog` if `has_dirty || has_critical_job`, choosing between `shell.dock.discard*`, `shell.dock.cancelJob*`, and `shell.dock.discardAndCancelJob*`.
- Add the 6 new keys (`shell.dock.cancelJobTitle`, `shell.dock.cancelJobBody`, `shell.dock.cancelJobConfirm`, `shell.dock.discardAndCancelJobTitle`, `shell.dock.discardAndCancelJobBody`, `shell.dock.discardAndCancelJobConfirm`) to all 10 `messages/parts/shell.*.json` files (`en-US`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`, `ja`, `ko`, `ar`, `es`, `fr`, `ru`).

- [ ] **Step 5: Migrate `crates/rv-ui/src/plugins/tests.rs` and `crates/rv-ui/src/tests.rs` `begin_long_task`/`now_playing` call sites so `rv-ui --lib` compiles cleanly, then verify `tab_runtime` unit tests & i18n guardrails**

Update `crates/rv-ui/src/plugins/tests.rs` (`now_playing` → `player(cx).track`, `HostEvent::PlayerChanged { now_playing }` → `HostEvent::PlayerChanged(player)`) and replace the 4 `begin_long_task`/`end_long_task` call sites in `crates/rv-ui/src/tests.rs` with `acquire_keep_alive`/`release_keep_alive` so `--lib` test targets compile cleanly at the end of Task 8.

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --lib tab_runtime && bash scripts/guardrails.sh
```
Expected: `tab_runtime` unit tests PASS and `scripts/guardrails.sh` (Rules 1–9 including i18n 10-locale parity & 1200-line module cap) PASS.

- [ ] **Step 6: Commit Task 8**

```bash
git add crates/rv-ui/src/ messages/parts/shell.*.json
git commit -m "feat(rv-ui): add central TabRuntime, authoritative PlayerSnapshot, and CriticalJob close confirmation"
```

---

### Task 9: Update Superseded Tests & Add Comprehensive Lifecycle + Real-Playback Regression Suite

**Files:**
- Modify: `crates/rv-ui/src/tests.rs`
- Modify: `crates/rv-ui/examples/playground.rs`
- Modify: `crates/rv-ui/tests/rendering.rs`
- Modify: `crates/rv-ui/tests/plugins/oscilloscope.rs`
- Modify: `crates/rv-ui/tests/plugins/spectrum.rs`
- Modify: `crates/rv-ui/tests/plugins/peak_meter.rs`
- Modify: `crates/rv-ui/tests/plugins/lyrics.rs`
- Modify: `crates/rv-ui/tests/plugins/spectrogram.rs`
- Modify: `crates/rv-ui/tests/plugins/cover_viewer.rs`
- Modify: `crates/rv-ui/tests/plugins/transcode.rs`
- Modify: `crates/rv-ui/tests/plugins/properties.rs`

**Interfaces:**
- Consumes: Task 1–8 public & `test-support` APIs (`sweep_tab_runtime_for_test`, `tab_visibility_for_test`, `set_tab_discard_policy_for_test`, `active_consumer_count_for_test`, `inject_test_samples`, `close_stream_for_test`, `WorkbenchState` transport methods).
- Produces: Zero regressions in existing test suite + full automated coverage of Spec §6 and Review Focus items 2–5.

- [ ] **Step 1: Update superseded assertions in `crates/rv-ui/src/tests.rs`, `tests/plugins/properties.rs`, `tests/plugins/transcode.rs`, and `inject_test_samples` callers in analyzer plugin tests**

- `crates/rv-ui/src/tests.rs`:
  - Replace `begin_long_task` / `end_long_task` test calls (lines ~2483, 7049, 8046, 9274) with `acquire_keep_alive` / `release_keep_alive`.
  - Update line ~12973 (right drawer close) to assert view stays alive (`mounted_view_for_test(&first_tab).is_some()`) with `TabVisibility::Hidden`, and is discarded after `sweep_tab_runtime_for_test(now + 301s)`.
- `crates/rv-ui/tests/plugins/properties.rs` (lines ~4949, 4985):
  - Update assertions from "unmounted on tab switch" to "hidden & alive on tab switch" (and explicitly test unmounted/discarded behavior via `sweep_tab_runtime_for_test` after clearing dirty edits).
- `crates/rv-ui/tests/plugins/transcode.rs`:
  - Update `running_job_survives_tab_remount_and_guards_quit` → verify switching tabs or collapsing dock keeps the live `TranscodeView` & running job alive and guarding quit; clicking close (`request_close_dock_tab`) opens the close-confirmation dialog (`dirty-tab-close-dialog`); cancelling keeps the tab & job running; confirming aborts FFmpeg, clears `TabStore`, clears the quit guard, and closes the tab!
- Update existing `inject_test_samples` calls in `oscilloscope.rs`, `spectrum.rs`, `peak_meter.rs`, `crates/rv-ui/examples/playground.rs:1113`, and `crates/rv-ui/tests/rendering.rs:2418` to the new `(samples, ch, sr, gain, voice_id, generation, stream_state)` signature.

- [ ] **Step 2: Add `TabRuntime` lifecycle & Review Focus tests in `crates/rv-ui/src/tests.rs`**

Add deterministic zero-sleep tests covering:
1. `tab_switch_preserves_view_identity_and_emits_visibility_changes` (Lyrics + Peak Meter in one group: switching back and forth preserves exact `AnyView` identity, preserves unsaved Lyrics draft, emits `TabVisibilityChanged(Hidden / Visible)`, and drops/re-acquires `AudioTapLease` verified via `active_consumer_count_for_test()`).
2. `group_move_split_and_dock_collapse_preserve_live_views` (moving a tab across groups and collapsing/expanding dock preserves view identity; popping out to another window drops old window view and closing window purges window views — Review Focus #2).
3. `keep_alive_heartbeat_renewal_and_stall_expiry` (`CriticalJob` guards quit & prevents auto-discard; renewing extends deadline; stopping renewal past TTL expires lease, aborts registered task, runs cooperative cancel, clears quit guard, emits `TabKeepAliveExpired`).
4. `background_auto_discard_idle_timeout_lru_and_exemptions`:
   - Clean hidden tab discarded at `t + 300s`, seamlessly remounts on re-click.
   - 10 clean hidden tabs → sweep discards 2 oldest (LRU), keeping 8.
   - Hidden tab with `has_unsaved_changes == true` or unexpired `KeepAlive` is NEVER discarded; once saved / released while still hidden, next sweep discards it (Review Focus #5).
5. `mixed_dirty_and_critical_job_close_confirmation` (`request_close_tabs` across a dirty editor + a `CriticalJob` tab displays combined copy, Cancel keeps both untouched, Confirm closes both & aborts job — Review Focus #4).
6. `overlapping_optimistic_transport_commands_emit_committed_only_when_drained` (queueing two overlapping commands emits `committed: true` only once `pending_player_commands == 0` — Review Focus #3).

- [ ] **Step 3: Add real headless `AudioPlayer` end-to-end plugin regression tests in `crates/rv-ui/tests/plugins/`**

Using temporary WAV fixtures (like `transcode.rs::write_wav`) driven through real `WorkbenchState::play_track`, `stop_playback`, `toggle_play_pause`, `play_next`, `play_previous`, `seek`, and missing-file playback error:
- **`oscilloscope.rs`**: Playing → Stop clears trails & correlation and settles to Idle; Playing → Pause clears trails and settles; Playing → Next clears old trails.
- **`spectrum.rs`**: Playing → Stop clears bars & `Infinite` caps and settles; Playing → Pause under `Infinite` decays bars and settles while keeping caps visible (and idle hint does not obscure caps); Playing → Next clears `Infinite` caps; Playing → Seek preserves `Infinite` caps.
- **`peak_meter.rs`**: Playing → Stop clears bars, clip lamp, `Infinite` hold, and enters Idle readout; Playing → Pause under `Infinite` settles without 60 FPS spin; Playing → Next resets `Infinite` hold & clip; Playing → Seek preserves `Infinite` hold & clip.
- **`lyrics.rs`**: Playing → Pause → Resume restarts playhead scrolling reliably; Paused → Seek updates active line immediately; Playing → Next resets `active_line` and `manual_scroll_until`; Pinned tab Stop clears `active_line`; Edit mode Tap play button updates on host Pause/Resume/Stop; closing Lyrics tab mid-save still finishes `AtomicWrite` commit & clears quit guard.
- **`spectrogram.rs`**: Playing → Pause → Resume restarts playhead; Paused → Stop clears playhead on pinned tab; Paused → Seek moves playhead to new time; Follow mode Next resets viewport zoom/pan; Error clears playhead; closing tab during decode cancels background decode immediately.
- **`cover_viewer.rs`**: Follow mode optimistic uncached `PlayerStatus::Loading` shows `coverViewer.loading` rather than flashing `coverViewer.empty`.
- **`properties.rs`**: Closing tab mid-`AtomicWrite` keeps quit guard active until disk + SQLite + undo commit finishes.

- [ ] **Step 4: Run all `rv-ui` unit tests and all plugin integration tests**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run -p rv-ui --lib && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'
```
Expected: ALL `rv-ui` unit tests and ALL plugin integration tests PASS.

- [ ] **Step 5: Commit Task 9**

```bash
git add crates/rv-ui/src/tests.rs crates/rv-ui/examples/playground.rs crates/rv-ui/tests/rendering.rs crates/rv-ui/tests/plugins/
git commit -m "test(rv-ui): add TabRuntime lifecycle and real-playback plugin regression suites"
```

---

### Task 10: Full Workspace Quality Gates & Final Verification

**Files:**
- Verify only (fix any formatting, lint, unused dep, or test failure uncovered by the gates).

**Interfaces:**
- Consumes: Tasks 1–9.
- Produces: Clean workspace passing all structural guardrails, Clippy `-D warnings`, and full nextest suites.

- [ ] **Step 1: Run formatting check and structural guardrails**

Run:
```bash
bash scripts/guardrails.sh
```
Expected: Exit 0 (all 9 rules, `cargo fmt --check`, `actionlint` pass).

- [ ] **Step 2: Run strict workspace Clippy across all targets**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy --workspace --all-targets -- -D warnings && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-ui --all-targets --features test-support -- -D warnings
```
Expected: Zero warnings, exit 0.

- [ ] **Step 3: Run full workspace nextest + plugin integration nextest + rendering check**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run --workspace --profile ci -E 'not binary(=rendering)' && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'
```
Expected: 100% PASS with zero skipped regressions.

- [ ] **Step 4: Verify no stray files or unintended modifications in `git status` and commit any final formatting/lint fixups**

Run:
```bash
git status -s
```
Expected: Only intended Project 1 commits (plus any pre-existing unrelated user changes untouched).
