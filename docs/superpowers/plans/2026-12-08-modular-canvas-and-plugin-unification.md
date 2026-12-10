# Modular Fine-Grid Canvas, First-Run Walkthrough & Full 11-Plugin Unification Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the fixed five-slot dock/footer shell with a `24 × 16` fine-grid modular canvas (zero-overlap auto-dodge, iOS-style center merge into `Group`s, `FollowNoOverflow` dynamic min-window clamp vs `FixedScroll` modes), a full-stage VS Code-style first-run Welcome Walkthrough, session-ephemeral standalone OS `ToolWindow`s for all file-targeted right-click operations, a split `transcode.queue` / `transcode.dispatch` workflow, and full 11-plugin unification (`rv-plugin-library` and `rv-plugin-player` backed by headless `rv-core` / `rv-app` services).

**Architecture:** Implementation proceeds strictly bottom-up along the workspace Cargo tier DAG (`rv-core` → `rv-i18n` / `xtask` → `rv-media` / `rv-app` → `rv-plugin-api` → `crates/plugins/*` → `rv-ui`) so Tasks 1–8 each compile and pass `cargo test -p <crate>` in isolation before Tier-7 shell integration in Tasks 9–10. Pure layout/selection/table/clock math lives in `rv-core`; headless playback, library query/write coordination, and the global transcode queue live in `rv-app`; every visual block on the canvas and every right-click inspector/editor window is a uniform `PluginEntry` partitioned by `SurfaceKind::{CanvasBlock, ToolWindow}`.

**Tech Stack:** Rust edition 2024 (`resolver = "3"`), `gpui-kit` `0.11.0` (`gpui-fast` `0.1.19` default + `gpui-pre` compatibility), `rusqlite` `0.43.0`, `tokio`, `serde` / `serde_json`, `cargo-nextest`, `xtask` guardrails.

**Spec:** `docs/superpowers/specs/2026-12-08-modular-canvas-and-plugin-unification-design.md`

## Global Constraints

- **Destructive clean-break only:** Delete `DockZoneId`, `DockZone`, `DockZones`, `DockNode`, `Placement`, `DropEdge`, `PopoutWindowKind`, `PopoutWindowState`, `windows.{openPopout, dockBack, closePopout}`, `MenuAction::ViewToggle{Left,Right,Bottom}Dock`, and `dock_back_popout` outright with zero legacy compatibility shims.
- **Strict crate DAG (`xtask/src/rules/dag.rs`, Rule 1):** `rv-core` (Tier 0) has zero internal deps and exposes no foreign types outside `serde`, `serde_json`, `thiserror` (Rule 8); `rv-app` (Tier 3) has zero GPUI deps and issues no SQL directly (Decision #28); `rv-plugin-*` (Tier 6) never depend on `rv-ui` or on one another; production UI never calls `AppService` engine handles (`.db()`, `.repo()`, `.audio_player()`, etc. — Rule 7, Decision #30).
- **Safety, lints & UI module discipline (Rules 2, 3, 5, 9):** `#![forbid(unsafe_code)]` at crate root of every crate outside `crates/rv-taglib`; `[lints] workspace = true` in every manifest; `Debug` on all public types; zero `unwrap()` / `panic!()` in production code; `<= 1200` non-test lines per UI `.rs` file; `.test_support()` before `.track_focus(&handle)` on every identified interactive element; zero raw color constructors outside `crates/rv-ui-kit/src/theme.rs`; zero increase in `CANVAS_EXCEPTION_CAPS` (total stays `2`).
- **10-locale i18n parity (`xtask/src/rules/i18n.rs`, Rule 4):** Every new, moved, or modified message key must exist across all 10 locales (`en-US`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`, `ja`, `ko`, `ar`, `es`, `fr`, `ru`) with identical `{placeholder}` tokens. Never commit merged `messages/<locale>.json` files.
- **Zero-root-render drag contract (extending Decision #5):** Live pointer drag, 8-way resize, auto-dodge, and center-merge preview updates mutate only `Entity<CanvasLayoutSlice>` and must record `0` `AppRootView` renders and `0` `TopTitlebar` renders across 60 pointer-move steps.
- **Disk & Git hygiene:** Prefix every non-interactive Cargo command with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`. Because the working tree contains pre-existing dirty/untracked files, stage ONLY the exact files created/modified/deleted by each task (never run `git add .` or `git add -A`).

## Review Focus

1. **Premature `settings.workspace` write while on First-Run Welcome Walkthrough:** `AppRootView`'s window-bounds/display observer fires shortly after startup; while `ShellRoute::Welcome` is active (`has_persisted_workspace == false`), bounds updates must stay in memory and never write `"workspace"` to SQLite so quitting before completing onboarding re-opens `WelcomeWalkthroughView` on the next launch. *(Pinned in Task 4 & Task 9)*
2. **`Group` merge expanding past neighbor / `min_size` ceiling & 1-member auto-unwrap:** Merging a larger-minimum block (`chat`, `220×220`) onto a small block (`peak-meter`, `120×96`, `6×4` cells) raises the target's required height to `220 + 34 = 254px`; `merge_into_item` must expand the target's span and dodge neighbors (or return `None` without corrupting state if `compute_min_stage_pixels` would exceed `live_stage_px`), and extracting one tab from a 2-tab `Group` must unwrap the survivor back into a headerless `CanvasItem::Block`. *(Pinned in Task 2 & Task 9)*
3. **`FixedScroll` → `FollowNoOverflow` compaction of off-screen blocks & small-display resize-clamp loop prevention:** Items placed beyond `(24, 16)` in `FixedScroll` mode must compact and dodge cleanly back into `0..24 × 0..16` with zero overlap on switching to `FollowNoOverflow`; `AppRootView`'s `FollowNoOverflow` `window.resize` clamp must cap at `display_work_area` and track resize generation so displays smaller than `min_window_size` never infinite-loop. *(Pinned in Task 2 & Task 9)*
4. **Tab-independent transcode execution & open dirty `ToolWindow` preservation across preset resets:** Submitting a job in `transcode.dispatch` closes the dispatch `ToolWindow` while `TranscodeQueueService` runs the job to completion (holding `QuitGuard`) with zero `transcode.queue` block mounted; switching main-canvas presets or running `View → Reset Layout` must preserve open `properties` / `lyrics.track` `ToolWindow`s and their unsaved drafts. *(Pinned in Task 4, Task 6, Task 9 & Task 10)*
5. **Headless playback, OS menus & `⌘K` search-and-play without `library` or `player` mounted:** On **Pure Listening** or **Blank Layout**, `Space`, `MenuAction::PlaybackToggle` / `PlaybackNext`, and `⌘K` track search + `Enter` must load and play tracks via `AppService::playback()`, while `locate_track` emits `HostEvent::LocateFailed` without mutating the canvas. *(Pinned in Task 4, Task 9 & Task 10)*

---

## File Structure Map

- **Tier 0 (`crates/rv-core/`):**
  - Create `src/selection.rs`: `TrackSelectMode`, `SelectionState`, `apply_track_selection`, `move_selection_cursor`, `insertion_reorder`, `TrackClipboardMode`, `TrackClipboard`.
  - Create `src/table_math.rs`: `plain_sort_replacing_secondary`, `shift_secondary_sort`, `clamp_column_width`, `resolve_auto_column_widths`, `format_tracks_tsv`.
  - Create `src/playback_clock.rs`: `PlaybackClock` lock-free position interpolation.
  - Create `src/canvas.rs` (+ `src/canvas/presets.rs`, `src/canvas/solver.rs`, `src/canvas/tests.rs`) & delete `src/dock_tree.rs` (+ `src/dock_tree/`): `GRID_COLS (24)`, `GRID_ROWS (16)`, `CanvasResizeMode`, `CanvasSizePx`, `GridRect`, `CanvasItem::{Block, Group}`, `ResizeDir`, `LayoutPresetId`, `compute_min_stage_pixels`, `solve_grid_dodge`, `solve_grid_resize`, `hit_test_merge_target`, `merge_into_item`, `extract_from_group`, `compact_to_follow_grid`, `auto_place_block`, and preset constructors.
  - Modify `src/{workspace.rs, ids.rs, layout.rs, rpc.rs, events.rs, menu_action.rs, lib.rs}`: new `WorkspaceState` schema & validator, `OpenToolWindowInput`, `BackendEvent::TranscodeQueueChanged`, `MenuAction::{ViewToggleEditLayout, HelpWelcomeWalkthrough}`, retire dock/popout types.
- **Tier 1 (`crates/rv-i18n/`, `xtask/`, `messages/`):**
  - Move `messages/parts/library.<locale>.json` → `crates/plugins/library/messages/library.<locale>.json` and `messages/parts/player.<locale>.json` → `crates/plugins/player/messages/player.<locale>.json`.
  - Modify `crates/rv-i18n/{build.rs, src/menu_copy.rs, src/menu_template.rs}` & `xtask/src/rules/i18n.rs`: narrow host `AREAS` to `&["shell", "settings"]`, add macOS/Win/Linux `Help → Welcome Walkthrough` & `View → Edit Layout` (`⌘⇧L`), add 10-locale `shell.welcome.*` and `shell.layout.*` keys.
- **Tier 2 & Tier 3 (`crates/rv-media/`, `crates/rv-app/`):**
  - Modify `crates/rv-media/src/scope.rs`: add `load_tracks_by_ids(&LibraryDatabase, &[i64])` so `TranscodeQueueService` supports `worklist_id: Option<i64>`.
  - Create `crates/rv-app/src/{playback_controller.rs, library_session.rs, transcode_queue.rs}`: headless playback/queue state, revision-ordered library queries & atomic paste/reorder helpers, and global `TranscodeQueueService` (`QuitGuard`-integrated).
  - Modify `crates/rv-app/src/{service.rs, dispatch.rs, shell.rs, validate.rs, lib.rs}`: `initial_settings() -> Result<(SettingsSnapshot, bool), RpcErrorPayload>`, `ToolWindowManager`, `windows.{openToolWindow, closeToolWindow}`, and narrow `AppService` getters.
- **Tier 5 (`crates/rv-plugin-api/`):**
  - Modify `src/{manifest.rs, host.rs, lib.rs, tests.rs}`: `SurfaceKind::{CanvasBlock, ToolWindow}`, `PluginEntry::min_size_for_span`, `ResolvedTrackMenuItem`, `HostServices::{track_menu_items, set_selection, search_query}`, remove `DockZoneId` and `tab_is_popped_out`.
- **Tier 6 (`crates/plugins/*` — 11 plugins):**
  - Modify `peak-meter`, `spectrum`, `oscilloscope`, `chat`, `properties`, `cover-viewer`, `spectrogram`, `lyrics`: adopt `SurfaceKind` and calibrated `min_size`.
  - Refactor `crates/plugins/transcode/`: split into `transcode.queue` (`CanvasBlock` pure monitor in `src/queue_view.rs`) and `transcode.dispatch` (`ToolWindow` task launcher in `src/dispatch_view.rs`), updating 10-locale `transcode.<locale>.json`.
  - Create `crates/plugins/player/` (`rv-plugin-player`): `player` (`CanvasBlock`, `run_id = "live"`), `PlaybackProgressView`, horizontal-bar (`src/bar.rs`) and vertical-card (`src/card.rs`) views, `min_size_for_span`.
  - Create `crates/plugins/library/` (`rv-plugin-library`) & update `xtask/src/rules/component.rs`: `library` (`CanvasBlock`, `run_id = "main"`), `ProjectTabsBar` (`src/worklist_tabs.rs`) + virtualized `TrackTableView` (`src/table/`), context menu consuming `HostServices::track_menu_items`.
- **Tier 7 (`crates/rv-ui/`):**
  - Delete obsolete `src/library/`, `src/dock/{zone_view.rs, group_view.rs, group_view/, split_handle.rs, drop_zone.rs, popout_window_view.rs}`, `src/layout/{unified_footer.rs, playback_progress.rs, project_tabs_bar.rs, panel_resize_handle.rs}`, and migrated `src/state/{dock_layout.rs, docks.rs, popouts.rs, player.rs, playback_queue.rs, clipboard.rs}`. Keep `src/dock/tab_runtime.rs` (moved to `src/canvas/tab_runtime.rs`).
  - Create `src/welcome/{mod.rs, presets.rs}` (`WelcomeWalkthroughView`), `src/canvas/{mod.rs, layout_slice.rs, stage_view.rs, item_view.rs, palette_popover.rs, tab_runtime.rs}`, and `src/tool_window.rs` (`ToolWindowView`).
  - Modify `src/{app.rs, app/windows.rs, layout/top_titlebar.rs, layout/command_center.rs, plugins/mod.rs, plugins/host.rs, state.rs, state/*, menu.rs, actions.rs}`, `examples/playground.rs`, `tests/plugins.rs`, `tests/plugins/*.rs`, and `tests/rendering.rs`.

---

### Task 1: `rv-core` — Pure Selection, Table Math, Clipboard & Playback Clock Models

**Files:**
- Create: `crates/rv-core/src/selection.rs`
- Create: `crates/rv-core/src/table_math.rs`
- Create: `crates/rv-core/src/playback_clock.rs`
- Modify: `crates/rv-core/src/lib.rs`

**Interfaces:**
- Produces (re-exported from `rv_core`):
  - `TrackSelectMode::{Single, Toggle, Range}`
  - `TrackClipboardMode::{Copy, Cut}` & `TrackClipboard { pub mode: TrackClipboardMode, pub from_worklist_id: i64, pub track_ids: Vec<i64> }`
  - `SelectionOutput { pub selected_ids: Vec<i64>, pub active_id: Option<i64>, pub anchor_id: Option<i64> }`
  - `pub fn apply_track_selection(ordered_row_ids: &[i64], current_selected: &[i64], anchor_id: Option<i64>, target_id: i64, mode: TrackSelectMode) -> SelectionOutput`
  - `pub fn move_selection_cursor(ordered_row_ids: &[i64], current_selected: &[i64], active_id: Option<i64>, anchor_id: Option<i64>, delta: isize, extend: bool) -> SelectionOutput`
  - `pub fn insertion_reorder(ordered_row_ids: &[i64], moving_ids: &[i64], drop_slot: usize) -> Option<Vec<i64>>`
  - `pub fn plain_sort_replacing_secondary(current: Option<SortSpec>, field: SortField) -> Option<SortSpec>`
  - `pub fn shift_secondary_sort(primary: Option<SortSpec>, secondary: &[SortSpec], field: SortField) -> (Option<SortSpec>, Vec<SortSpec>)`
  - `pub fn clamp_column_width(column: ColumnId, width: i64) -> i64`
  - `pub fn format_tracks_tsv(rows: &[TrackRow], columns: &[ColumnId], locale: Locale) -> String`
  - `PlaybackClock { ... }` with `new()`, `sync(track_id: Option<i64>, position_sec: f64, duration_sec: f64, playing: bool, now_ms: u64)`, `position_at(&self, now_ms: u64) -> (Option<i64>, f64)`

- [ ] **Step 1: Write failing unit tests in `selection.rs`, `table_math.rs`, and `playback_clock.rs`**

```rust
#[test]
fn selection_toggle_range_and_insertion_reorder_preserve_row_order() {
    let rows = [10, 20, 30, 40, 50];
    let s1 = apply_track_selection(&rows, &[], None, 20, TrackSelectMode::Single);
    assert_eq!((s1.selected_ids.as_slice(), s1.active_id, s1.anchor_id), (&[20][..], Some(20), Some(20)));
    let s2 = apply_track_selection(&rows, &s1.selected_ids, s1.anchor_id, 40, TrackSelectMode::Range);
    assert_eq!(s2.selected_ids, vec![20, 30, 40]);
    let s3 = apply_track_selection(&rows, &s2.selected_ids, s2.anchor_id, 30, TrackSelectMode::Toggle);
    assert_eq!(s3.selected_ids, vec![20, 40]);
    assert_eq!(insertion_reorder(&rows, &[20, 40], 5), Some(vec![10, 30, 50, 20, 40]));
    assert_eq!(insertion_reorder(&rows, &[20, 30], 2), None); // no-op drop returns None
}

#[test]
fn playback_clock_interpolates_only_while_playing_and_clamps_to_duration() {
    let mut clock = PlaybackClock::new();
    clock.sync(Some(7), 12.0, 15.0, true, 1_000);
    assert_eq!(clock.position_at(2_500), (Some(7), 13.5));
    assert_eq!(clock.position_at(9_000), (Some(7), 15.0));
    clock.sync(Some(7), 13.5, 15.0, false, 2_500);
    assert_eq!(clock.position_at(5_000), (Some(7), 13.5));
}
```

- [ ] **Step 2: Run `rv-core` tests to confirm failure**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core`
Expected: FAIL (missing modules / functions).

- [ ] **Step 3: Implement `selection.rs`, `table_math.rs`, and `playback_clock.rs` in `crates/rv-core/src/`**

Extract the pure selection, sort-cycling, column-width clamping, TSV formatting, and monotonic `u64` millisecond `PlaybackClock` logic with zero foreign dependencies (Rule 8). Re-export all items from `crates/rv-core/src/lib.rs`.

- [ ] **Step 4: Run `rv-core` tests and `xtask` contract check**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core`
Expected: PASS.

- [ ] **Step 5: Commit Task 1**

```bash
git add crates/rv-core/src/selection.rs crates/rv-core/src/table_math.rs crates/rv-core/src/playback_clock.rs crates/rv-core/src/lib.rs
git commit -m "feat(rv-core): extract pure selection, table math, clipboard, and playback clock models"
```

---

### Task 2: `rv-core` — `24 × 16` Fine-Grid Canvas Schema, Solvers, Built-In Presets & `WorkspaceState` Replacement

**Files:**
- Create: `crates/rv-core/src/canvas.rs`
- Create: `crates/rv-core/src/canvas/solver.rs`
- Create: `crates/rv-core/src/canvas/presets.rs`
- Create: `crates/rv-core/src/canvas/tests.rs`
- Delete: `crates/rv-core/src/dock_tree.rs` and `crates/rv-core/src/dock_tree/tests.rs`
- Modify: `crates/rv-core/src/{workspace.rs, ids.rs, layout.rs, rpc.rs, events.rs, menu_action.rs, lib.rs}`

**Interfaces:**
- Produces (exported from `rv_core`):
  - `GRID_COLS: u16 = 24`, `GRID_ROWS: u16 = 16`, `MAX_SCROLL_GRID_COLS: u16 = 96`, `MAX_SCROLL_GRID_ROWS: u16 = 64`, `GRID_GAP_PX: i32 = 6`, `STAGE_PADDING_PX: i32 = 6`, `GROUP_HEADER_HEIGHT_PX: i32 = 34`
  - `CanvasResizeMode::{FollowNoOverflow, FixedScroll}`, `CanvasSizePx { width: i32, height: i32 }`, `GridRect { col: u16, row: u16, col_span: u16, row_span: u16 }`, `ResizeDir::{N, S, E, W, Nw, Ne, Sw, Se}`
  - `CanvasItem::{Block { id: String, tab_id: String, rect: GridRect }, Group { id: String, tab_ids: Vec<String>, active_tab_id: String, rect: GridRect }}`
  - `LayoutPresetId::{ClassicWorkbench, PureListening, AcousticMastering, Blank}` with `WorkspaceState::from_preset(preset: LayoutPresetId) -> WorkspaceState` (deterministic UUID/slug IDs or fresh UUIDs via caller seed; `WorkspaceState::default()` delegates to `ClassicWorkbench`)
  - `pub fn compute_min_stage_pixels<F>(items: &[CanvasItem], tabs: &BTreeMap<String, TabRecord>, resize_mode: CanvasResizeMode, min_size_fn: F) -> CanvasSizePx where F: Fn(&str, (u16, u16)) -> (i32, i32)`
  - `pub fn solve_grid_dodge<F>(rest_items: &[CanvasItem], tabs: &BTreeMap<String, TabRecord>, active_id: &str, candidate_rect: GridRect, resize_mode: CanvasResizeMode, live_stage_px: CanvasSizePx, min_size_fn: F) -> Option<Vec<CanvasItem>>`
  - `pub fn solve_grid_resize<F>(rest_items: &[CanvasItem], tabs: &BTreeMap<String, TabRecord>, active_id: &str, dir: ResizeDir, delta_cells: (i32, i32), resize_mode: CanvasResizeMode, live_stage_px: CanvasSizePx, min_size_fn: F) -> Option<Vec<CanvasItem>>`
  - `pub fn hit_test_merge_target(items: &[CanvasItem], active_id: &str, pointer_px: (f32, f32), stage_px: CanvasSizePx) -> Option<String>` (inner 50% core box: 25% inset on each edge)
  - `pub fn merge_into_item<F>(rest_items: &[CanvasItem], tabs: &BTreeMap<String, TabRecord>, source_tab_ids: &[String], target_item_id: &str, resize_mode: CanvasResizeMode, live_stage_px: CanvasSizePx, min_size_fn: F) -> Option<Vec<CanvasItem>>`
  - `pub fn extract_from_group<F>(items: &[CanvasItem], tabs: &BTreeMap<String, TabRecord>, group_id: &str, tab_id: &str, new_item_id: String, default_span: (u16, u16), resize_mode: CanvasResizeMode, live_stage_px: CanvasSizePx, min_size_fn: F) -> Option<Vec<CanvasItem>>`
  - `pub fn compact_to_follow_grid<F>(items: &[CanvasItem], tabs: &BTreeMap<String, TabRecord>, live_stage_px: CanvasSizePx, min_size_fn: F) -> Option<Vec<CanvasItem>>`
  - `pub fn auto_place_block<F>(items: &[CanvasItem], tabs: &BTreeMap<String, TabRecord>, new_item_id: String, tab_id: String, preferred_span: (u16, u16), resize_mode: CanvasResizeMode, live_stage_px: CanvasSizePx, min_size_fn: F) -> Option<Vec<CanvasItem>>`
  - `OpenToolWindowInput { pub window_id: String, pub tab_id: String, pub title: String, pub bounds: Option<WindowBounds> }`
  - `BackendEvent::TranscodeQueueChanged` (`topic = "transcode:queueChanged"`)
  - `MenuAction::{ViewToggleEditLayout ("view:toggleEditLayout"), HelpWelcomeWalkthrough ("help:welcomeWalkthrough")}`

- [ ] **Step 1: Write failing unit tests in `crates/rv-core/src/canvas/tests.rs` and `workspace.rs` covering all presets, min-window math, `rest_rect` dodge, wall-swap, merge expansion + 1-tab unwrap (Review Focus #2), and `FixedScroll` → `FollowNoOverflow` compaction (Review Focus #3)**

```rust
#[test]
fn all_three_builtin_presets_validate_and_fit_within_684x570_window() {
    for preset in [
        LayoutPresetId::ClassicWorkbench,
        LayoutPresetId::PureListening,
        LayoutPresetId::AcousticMastering,
        LayoutPresetId::Blank,
    ] {
        let ws = WorkspaceState::from_preset(preset);
        assert!(ws.validate().is_ok(), "{preset:?} failed validate");
        let min_stage = compute_min_stage_pixels(
            &ws.items,
            &ws.tabs,
            CanvasResizeMode::FollowNoOverflow,
            spec_min_size,
        );
        assert!(min_stage.width <= 684, "{preset:?} min_stage.width = {}", min_stage.width);
        assert!(min_stage.height <= 502, "{preset:?} min_stage.height = {}", min_stage.height);
    }
}

#[test]
fn group_merge_expands_span_for_group_header_and_single_survivor_unwraps_to_block() {
    // Review Focus #2: merging 220x220 `chat` onto 6x4 `peak-meter` expands height for 254px Group min_h,
    // and extracting `chat` unwraps the remaining 1-tab Group back into `CanvasItem::Block`.
    // Also assert merging returns `None` when live_stage_px is smaller than resulting min_stage_pixels.
}

#[test]
fn compact_to_follow_grid_pulls_offscreen_scroll_blocks_into_24x16_without_overlap() {
    // Review Focus #3: block at col=30..40, row=18..24 in FixedScroll compacts inside 0..24 x 0..16.
}
```

- [ ] **Step 2: Run `rv-core` tests to confirm failure**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core`
Expected: FAIL.

- [ ] **Step 3: Implement `canvas.rs`, `canvas/solver.rs`, `canvas/presets.rs`, and update `workspace.rs`, `ids.rs`, `layout.rs`, `rpc.rs`, `events.rs`, `menu_action.rs`, and `lib.rs`**

Follow Spec §5.1 and §5.5.2 exact coordinates and formulas:
- Replace `windows.{openPopout, dockBack, closePopout}` in `RPC_METHODS` with `"windows.openToolWindow"` and `"windows.closeToolWindow"`.
- Remove `DockZoneId`, `PopoutWindowKind`, and `MenuAction::ViewToggle{Left,Right,Bottom}Dock`; add `ViewToggleEditLayout` and `HelpWelcomeWalkthrough`.
- Enforce `WorkspaceState::validate()` bijection between `items` and `tabs`, zero grid overlap, `Group` `tab_ids.len() >= 2`, and unique `(plugin, run_id)`.

- [ ] **Step 4: Run `rv-core` tests to verify everything passes**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core`
Expected: PASS.

- [ ] **Step 5: Commit Task 2**

```bash
git add crates/rv-core/
git commit -m "feat(rv-core): replace dock tree with 24x16 fine-grid canvas solvers and presets"
```

---

### Task 3: `rv-i18n`, `xtask` & Message Catalogs — Plugin Catalog Migration, Native `Help` Menu & 10-Locale Keys

**Files:**
- Move: `messages/parts/library.<locale>.json` → `crates/plugins/library/messages/library.<locale>.json` (all 10 locales)
- Move: `messages/parts/player.<locale>.json` → `crates/plugins/player/messages/player.<locale>.json` (all 10 locales)
- Modify: `messages/parts/shell.<locale>.json` (all 10 locales: add `shell.welcome.*`, `shell.layout.*`, remove retired `shell.titlebar.toggle*Dock` if unused)
- Modify: `crates/plugins/transcode/messages/transcode.<locale>.json` (all 10 locales: add `transcode.queue.*` and `transcode.dispatch.*` copy)
- Modify: `crates/rv-i18n/build.rs`
- Modify: `crates/rv-i18n/src/{menu_copy.rs, menu_template.rs}`
- Modify: `xtask/src/rules/i18n.rs`

**Interfaces:**
- Produces:
  - Host `AREAS` narrowed to `&["shell", "settings"]` in both `crates/rv-i18n/build.rs` and `xtask/src/rules/i18n.rs`; `library` and `player` merged automatically via `crates/plugins/{library,player}/messages/`.
  - `ApplicationMenuState`: replaces `left_dock_open` / `right_dock_open` / `bottom_dock_open` booleans with `pub editing_layout: bool`, `pub library_mounted: bool`, `pub welcome_active: bool`.
  - Native `View` menu exposes `MenuAction::ViewToggleEditLayout` (`⌘⇧L` / `Ctrl+Shift+L`, checked when `editing_layout == true`, disabled when `welcome_active == true`) and `MenuAction::ViewResetLayout`; native `Help` menu appears on **all** platforms (including macOS) exposing `MenuAction::HelpWelcomeWalkthrough`.

- [ ] **Step 1: Write failing tests in `crates/rv-i18n` and `xtask/src/rules/i18n.rs`**

Assert that `build_application_menu_template` emits `ViewToggleEditLayout` (`cmd-shift-l` / `ctrl-shift-l`) and top-level `Help` with `HelpWelcomeWalkthrough` on macOS, Windows, and Linux, disables `WorklistRename` when `library_mounted == false`, and `lookup_raw(locale, key)` resolves every new `shell.welcome.*`, `shell.layout.*`, and `transcode.{queue,dispatch}.*` key across all 10 locales.

- [ ] **Step 2: Run `rv-i18n` and `xtask` tests to confirm failure**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-i18n -p xtask`
Expected: FAIL.

- [ ] **Step 3: Move `library` & `player` catalogs, update `AREAS`, update `xtask` i18n self-test `Fixture`, update `menu_copy.rs` & `menu_template.rs`, and add 10-locale keys**

Keep placeholder tokens identical across all 10 locales (`en-US`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`, `ja`, `ko`, `ar`, `es`, `fr`, `ru`). Update `Fixture` in `xtask/src/rules/i18n.rs` unit tests (`malformed_json_and_duplicate_key`, `missing_catalogs_and_extra_keys`, and duplicate-area checks) to reflect host `AREAS = &["shell", "settings"]` and plugin-owned `library` / `player` catalogs.

- [ ] **Step 4: Run `rv-i18n` and `xtask` tests**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-i18n -p xtask`
Expected: PASS.

- [ ] **Step 5: Commit Task 3**

```bash
git add messages/parts/ crates/plugins/library/messages/ crates/plugins/player/messages/ crates/plugins/transcode/messages/ crates/rv-i18n/ xtask/src/rules/i18n.rs
git commit -m "feat(rv-i18n): migrate library/player catalogs to plugins and add welcome/layout/transcode i18n"
```

---

### Task 4: `rv-media` & `rv-app` — First-Run Detection, `ToolWindowManager`, `PlaybackController`, `LibrarySession` & `TranscodeQueueService`

**Files:**
- Modify: `crates/rv-media/src/scope.rs`
- Create: `crates/rv-app/src/playback_controller.rs`
- Create: `crates/rv-app/src/library_session.rs`
- Create: `crates/rv-app/src/transcode_queue.rs`
- Modify: `crates/rv-app/src/{service.rs, dispatch.rs, shell.rs, validate.rs, lib.rs}`
- Modify: `crates/rv-app/src/tests/{shell.rs, settings.rs, mod.rs}`

**Interfaces:**
- Produces (exported from `rv_app`):
  - `AppService::initial_settings(&self) -> Result<(SettingsSnapshot, bool), RpcErrorPayload>`: `bool` is `true` iff SQLite `"settings"` holds a `"workspace"` row that parses and passes `WorkspaceState::validate()`.
  - `PlaybackController` (`AppService::playback(&self) -> &PlaybackController`):
    - `snapshot(&self) -> PlaybackUiSnapshot` (`player_state: PlayerStateSnapshot`, `playing_track: Option<TrackRow>`, `position_sec: f64`, `committed: bool`)
    - `subscribe(&self) -> tokio::sync::watch::Receiver<PlaybackUiSnapshot>`
    - `play_or_toggle_track(&self, track_id: i64, queue_query: Option<LibraryQuery>)`
    - `seek_or_play_track(&self, track_id: i64, seconds: f64)`
    - `toggle_play_pause(&self)`, `stop(&self)`, `play_next(&self)`, `play_previous(&self)`, `seek(&self, seconds: f64)`, `preview_volume(&self, gain: f64)`, `commit_volume(&self, gain: f64)`, `toggle_mute(&self)`, `cycle_mode(&self)`
  - `LibrarySession` (`AppService::library_session(&self) -> &LibrarySession`):
    - Revision-ordered `load_page(&self, query: LibraryQuery, fetch_counts: bool) -> Result<LibraryReloadBundle, RpcErrorPayload>`
    - Atomic `paste_tracks(...)` and `reorder_tracks_checked(...)` returning committed revision for single-reload echo drain (Decision #21).
  - `TranscodeQueueService`:
    - `EnqueueTranscodeInput { pub preset_id: TranscodePresetId, pub dest_dir: Option<PathBuf>, pub worklist_id: Option<i64>, pub track_ids: Vec<i64> }`
    - `TranscodeJobPhase::{Queued, Running { processed: usize, total: usize, current_path: Option<String> }, Completed(Arc<TranscodeTracksResult>), Cancelled, Failed(String)}`
    - `TranscodeJobRecord { pub job_id: u64, pub preset_id: TranscodePresetId, pub dest_dir: Option<PathBuf>, pub worklist_id: Option<i64>, pub track_ids: Vec<i64>, pub phase: TranscodeJobPhase }`
    - `AppService::transcode_enqueue(&self, input: EnqueueTranscodeInput) -> Result<u64, RpcErrorPayload>`
    - `AppService::transcode_jobs_snapshot(&self) -> Vec<TranscodeJobRecord>`
    - `AppService::transcode_cancel(&self, job_id: u64) -> bool`
    - `AppService::transcode_clear_finished(&self)`
  - `DesktopShellHooks`: replaces `open_popout` / `dock_back` / `close_popout` with `open_tool_window(&self, params: &OpenToolWindowInput) -> Result<(), RpcErrorPayload>` and `close_tool_window(&self, window_id: &str) -> Result<(), RpcErrorPayload>`.

- [ ] **Step 1: Write failing tests in `crates/rv-app/src/tests/` covering `initial_settings` (`None` vs legacy dock JSON vs valid grid JSON — Review Focus #1), headless `PlaybackController` queue & transport (Review Focus #5), and `TranscodeQueueService` (`worklist_id: None`, sequential execution, `QuitGuard` active lock — Review Focus #4)**

```rust
#[test]
fn initial_settings_reports_uninitialized_when_workspace_missing_or_legacy_dock_json() {
    let app = test_app();
    let (_, has_ws) = app.initial_settings().unwrap();
    assert!(!has_ws);
    // Writing valid grid workspace flips `has_ws` to true; `reset_settings([Workspace])` flips back to false.
}

#[tokio::test]
async fn transcode_queue_runs_headlessly_with_optional_worklist_and_guards_quit() {
    // Enqueue 2 tracks with `worklist_id: None`, assert QuitGuard reports active media job while Running,
    // assert BackendEvent::TranscodeQueueChanged fires and Completed result is retained until transcode_clear_finished().
}
```

- [ ] **Step 2: Run `rv-media` and `rv-app` tests to confirm failure**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-media -p rv-app`
Expected: FAIL.

- [ ] **Step 3: Implement `load_tracks_by_ids` in `rv-media`, and `playback_controller.rs`, `library_session.rs`, `transcode_queue.rs`, `ToolWindowManager`, and RPC validation updates in `rv-app`**

Keep `transcode.start` RPC and AI `transcode_tracks` direct execution untouched. Ensure zero SQL in `rv-app` (all DB reads go through `rv-db` repository methods, Decision #28) and zero new public engine handles (Decision #30).

- [ ] **Step 4: Run `rv-media` and `rv-app` test suites (including `complexity`)**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-media -p rv-app`
Expected: PASS.

- [ ] **Step 5: Commit Task 4**

```bash
git add crates/rv-media/src/scope.rs crates/rv-app/
git commit -m "feat(rv-app): add first-run detection, headless PlaybackController, LibrarySession, and TranscodeQueueService"
```

---

### Task 5: `rv-plugin-api` — `SurfaceKind::{CanvasBlock, ToolWindow}`, Span-Aware `min_size_for_span` & `HostServices` Menu Aggregation

**Files:**
- Modify: `crates/rv-plugin-api/src/manifest.rs`
- Modify: `crates/rv-plugin-api/src/host.rs`
- Modify: `crates/rv-plugin-api/src/lib.rs`
- Modify: `crates/rv-plugin-api/src/tests.rs`

**Interfaces:**
- Produces (exported from `rv_plugin_api`):
  - `SurfaceKind::{CanvasBlock { default_span: (u16, u16) }, ToolWindow { default_size: Size<Pixels> }}`
  - `EntryManifest.surface: SurfaceKind` (replaces `default_zone: DockZoneId`)
  - `LaunchPlan { pub run_id: String, pub state: Value, pub title: Option<String> }` (removes `zone`)
  - `PluginEntry::min_size_for_span(&self, _span: (u16, u16)) -> Size<Pixels> { self.manifest().min_size }`
  - `ResolvedTrackMenuAction::{Command(&'static str), Submenu(Vec<SubmenuItem>)}`
  - `ResolvedTrackMenuItem { pub plugin_id: &'static str, pub item_id: &'static str, pub group: MenuGroup, pub icon: IconName, pub label: SharedString, pub enabled: bool, pub action: ResolvedTrackMenuAction }`
  - `HostServices`:
    - `fn track_menu_items(&self, ctx: &MenuContext, cx: &App) -> Vec<ResolvedTrackMenuItem>`
    - `fn set_selection(&self, worklist_id: Option<i64>, selected_ids: Arc<[i64]>, active_id: Option<i64>, cx: &mut App)`
    - `fn search_query(&self, cx: &App) -> Option<SharedString>`
    - Removes `tab_is_popped_out`

- [ ] **Step 1: Write failing contract unit tests in `crates/rv-plugin-api/src/tests.rs`**

Test `SurfaceKind` matching, default `min_size_for_span` delegation vs custom span-dependent override, and `LaunchPlan` construction without `DockZoneId`.

- [ ] **Step 2: Run `rv-plugin-api` tests to confirm failure**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-api`
Expected: FAIL.

- [ ] **Step 3: Update `manifest.rs`, `host.rs`, and `lib.rs` in `crates/rv-plugin-api/src/`**

Remove all `DockZoneId` imports and `tab_is_popped_out` references.

- [ ] **Step 4: Run `rv-plugin-api` tests**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-api`
Expected: PASS.

- [ ] **Step 5: Commit Task 5**

```bash
git add crates/rv-plugin-api/
git commit -m "feat(rv-plugin-api): introduce SurfaceKind, min_size_for_span, and track menu aggregation"
```

---

### Task 6: Existing 9 Plugins — `SurfaceKind` Migration & `rv-plugin-transcode` Queue / Dispatch Split

**Files:**
- Modify: `crates/plugins/peak-meter/src/lib.rs`
- Modify: `crates/plugins/spectrum/src/lib.rs`
- Modify: `crates/plugins/oscilloscope/src/lib.rs`
- Modify: `crates/plugins/chat/src/{lib.rs, tests.rs}`
- Modify: `crates/plugins/properties/src/{lib.rs, tests.rs}`
- Modify: `crates/plugins/cover-viewer/src/{lib.rs, view.rs}`
- Modify: `crates/plugins/spectrogram/src/lib.rs`
- Modify: `crates/plugins/lyrics/src/lib.rs`
- Modify: `crates/plugins/transcode/src/{lib.rs, results.rs}`
- Create: `crates/plugins/transcode/src/{queue_view.rs, dispatch_view.rs}`
- Delete: `crates/plugins/transcode/src/{view.rs, runner.rs}` (runner logic moved to `rv-app::transcode_queue` in Task 4)

**Interfaces:**
- Produces:
  - All 8 non-transcode plugins updated to Spec §5.4 `SurfaceKind` and calibrated `min_size` values (`peak-meter`: `CanvasBlock (6,4)` `120×96`; `spectrum`: `CanvasBlock (10,4)` `180×96`; `oscilloscope`: `CanvasBlock (8,4)` `160×96`; `chat`: `CanvasBlock (8,14)` `220×220`; `lyrics.live`: `CanvasBlock (8,10)` `200×160`; `lyrics.track`: `ToolWindow (560×620)` `360×360`; `cover-viewer.live`: `CanvasBlock (7,8)` `160×160`; `cover-viewer.track`: `ToolWindow (540×560)` `320×320`; `spectrogram.live`: `CanvasBlock (10,8)` `220×140`; `spectrogram.track`: `ToolWindow (780×520)` `460×340`; `properties`: `ToolWindow (680×560)` `440×380`).
  - `rv_plugin_transcode::module()` exports **2** entries:
    1. `"transcode.queue"` (`SurfaceKind::CanvasBlock { default_span: (8, 6) }`, `min_size: 220×140`, `SelectionScope::Any`, `LauncherContribution { run_id: "queue", ... }`, `menu_items: vec![]`, `commands: vec![]`): `TranscodeQueueView` renders `EmptyState` when `app.transcode_jobs_snapshot()` is empty, or job cards with progress, per-job cancel, `Clear Completed`, and per-output `Reveal` / `Import to Worklist`. **Zero** preset `RadioGroup`, **zero** folder `InputState`, **zero** `Add Selected` / `Start` form controls.
    2. `"transcode.dispatch"` (`SurfaceKind::ToolWindow { default_size: size(px(520.), px(440.)) }`, `min_size: 420×360`, `SelectionScope::SingleOrMulti`, `launcher: None`, `menu_items: [Transcode…, Transcode As ▸]`, `commands: [add (⌘T, SelectionScope::SingleOrMulti)]`): `TranscodeDispatchView` configures preset & output folder for the invoked tracks; clicking **Start** calls `app.transcode_enqueue(...)` and `host.services().close_tab(&self.tab_id, cx)` (Review Focus #4); `on_reopen` replaces target tracks & preset in place.

- [ ] **Step 1: Write failing unit tests in `crates/plugins/transcode/src/lib.rs` and update manifest tests across the other 8 plugins**

Assert `"transcode"` module registers `["transcode.queue", "transcode.dispatch"]`, `"transcode.queue"` has `menu_items.is_empty()` and renders zero preset radios or destination inputs, `"transcode.dispatch"` rejects empty track selections (`plan_command` returns `None` for `track_ids: []`) and replaces target tracks on `on_reopen`, and clicking Start enqueues into `AppService` and calls `close_tab`.

- [ ] **Step 2: Run all 9 plugin crate test suites to confirm failure**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-peak-meter -p rv-plugin-spectrum -p rv-plugin-oscilloscope -p rv-plugin-properties -p rv-plugin-cover-viewer -p rv-plugin-spectrogram -p rv-plugin-lyrics -p rv-plugin-chat -p rv-plugin-transcode`
Expected: FAIL.

- [ ] **Step 3: Migrate the 8 plugins to `SurfaceKind` and split `rv-plugin-transcode` into `queue_view.rs` + `dispatch_view.rs`**

Subscribe `TranscodeQueueView` to `BackendEvent::TranscodeQueueChanged` (or `HostEvent` forwarding it). Ensure every `.rs` file stays `<= 1200` non-test lines and `.test_support()` precedes `.track_focus(...)`.

- [ ] **Step 4: Run all 9 plugin crate test suites**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-peak-meter -p rv-plugin-spectrum -p rv-plugin-oscilloscope -p rv-plugin-properties -p rv-plugin-cover-viewer -p rv-plugin-spectrogram -p rv-plugin-lyrics -p rv-plugin-chat -p rv-plugin-transcode`
Expected: PASS.

- [ ] **Step 5: Commit Task 6**

```bash
git add crates/plugins/peak-meter/ crates/plugins/spectrum/ crates/plugins/oscilloscope/ crates/plugins/chat/ crates/plugins/properties/ crates/plugins/cover-viewer/ crates/plugins/spectrogram/ crates/plugins/lyrics/ crates/plugins/transcode/
git commit -m "feat(plugins): migrate 9 plugins to SurfaceKind and split transcode into queue block and dispatch window"
```

---

### Task 7: `crates/plugins/player` — New `rv-plugin-player` Aspect-Adaptive Horizontal Bar / Vertical Vinyl Deck Plugin

**Files:**
- Create: `crates/plugins/player/Cargo.toml`
- Create: `crates/plugins/player/src/lib.rs`
- Create: `crates/plugins/player/src/progress.rs` (migrated & decoupled from `crates/rv-ui/src/layout/playback_progress.rs`)
- Create: `crates/plugins/player/src/bar.rs` (horizontal bar layout from `unified_footer.rs`)
- Create: `crates/plugins/player/src/card.rs` (vertical vinyl deck card layout)
- Modify: `Cargo.toml` (register `crates/plugins/player` member and `rv-plugin-player` workspace dependency)

**Interfaces:**
- Consumes: `AppService::playback()` (`PlaybackController`), `HostServices::{pane_size, cover_thumbnail, cover_full, open_cover_lightbox, locate_track}`, `rv_ui_kit::components::{CoverArt, MonoButton, TrackSlider, StatusBadge}`.
- Produces:
  - `rv_plugin_player::module() -> Rc<dyn PluginModule>` registering `"player"`:
    - `SurfaceKind::CanvasBlock { default_span: (24, 2) }`
    - `LauncherContribution { run_id: "live", command_label_key: "player.open", keywords: &["player", "transport", "now playing"] }`
    - `min_size_for_span((col_span, row_span))`: returns `size(px(320.), px(56.))` when `row_span <= 3 || col_span >= row_span * 2`, else `size(px(200.), px(240.))`.
    - `PlayerView` switches cleanly in `render` using `pane_size`: **Horizontal Bar** (`size.height < px(120.) || size.width >= size.height * 1.8`) vs **Vertical Vinyl Deck Card** (centered square `CoverArt`, track title/artist, scrubbable `PlaybackProgressView`, transport buttons, mode & volume slider).

- [ ] **Step 1: Write failing unit & GPUI component tests in `crates/plugins/player/src/lib.rs`**

Test `min_size_for_span` for `(24, 2)` vs `(9, 12)`, Horizontal Bar rendering at `960 × 72 px` (`"player-bar-layout"`), Vertical Card rendering at `320 × 420 px` (`"player-card-layout"`), play/pause button forwarding to `AppService::playback().toggle_play_pause()`, and volume slider commit.

- [ ] **Step 2: Run `rv-plugin-player` tests to confirm failure**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-player`
Expected: FAIL.

- [ ] **Step 3: Implement `crates/plugins/player` (`lib.rs`, `progress.rs`, `bar.rs`, `card.rs`)**

Use only `rv_ui_kit::theme::metrics::*` and `MonoTheme` tokens (Rule 9), `.test_support()` before `.track_focus(...)` (Rule 3), and direction-aware `flex_row_dir(cx)` for RTL (`ar`).

- [ ] **Step 4: Run `rv-plugin-player` tests**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-player`
Expected: PASS.

- [ ] **Step 5: Commit Task 7**

```bash
git add Cargo.toml Cargo.lock crates/plugins/player/
git commit -m "feat(rv-plugin-player): extract aspect-adaptive horizontal bar and vertical vinyl deck player plugin"
```

---

### Task 8: `crates/plugins/library` — New `rv-plugin-library` Unified Worklist-Tabs + Virtualized Track Table Plugin

**Files:**
- Create: `crates/plugins/library/Cargo.toml`
- Create: `crates/plugins/library/src/lib.rs`
- Create: `crates/plugins/library/src/worklist_tabs.rs` (migrated from `crates/rv-ui/src/layout/project_tabs_bar.rs`)
- Create: `crates/plugins/library/src/table/` (migrated from `crates/rv-ui/src/library/*.rs`, wired to `PluginHost`, `rv_core::{selection, table_math}`, `AppService::library_session()`, `AppService::playback()`, and `HostServices::track_menu_items`)
- Modify: `Cargo.toml` (register `crates/plugins/library` member and `rv-plugin-library` workspace dependency)

**Interfaces:**
- Consumes: `rv_core::{selection, table_math}`, `AppService::{library_session, playback}`, `HostServices::{track_menu_items, set_selection, search_query, run_plugin_command, import_paths_to_worklist}`.
- Produces:
  - `rv_plugin_library::module() -> Rc<dyn PluginModule>` registering `"library"`:
    - `SurfaceKind::CanvasBlock { default_span: (16, 14) }`, `min_size: size(px(360.), px(220.))`, `SelectionScope::Any`
    - `LauncherContribution { run_id: "main", command_label_key: "library.open", keywords: &["library", "worklists", "tracks", "playlist"] }`
    - Unified view (`LibraryPluginView`) stacking `WorklistTabsBar` (`34px`) directly above `#library-scope` (`TrackTableView`), preserving 0 parent renders across 60 column-resize drag steps (Decision #6), inline cell tag editing (Decision #22), spaced worklist reorders (Decision #19), and `HostEvent::LocateFinished` / `LocateFailed` handling.

- [ ] **Step 1: Write failing tests in `crates/plugins/library/src/`**

Test singleton manifest (`id == "library"`, `run_id == "main"`), worklist tab switching, track selection synchronization via `HostServices::set_selection`, column resize zero-parent-render invariant, and right-click context menu rendering `ResolvedTrackMenuItem`s supplied by `HostServices::track_menu_items`.

- [ ] **Step 2: Run `rv-plugin-library` tests to confirm failure**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-library`
Expected: FAIL.

- [ ] **Step 3: Implement `crates/plugins/library`**

Ensure every file in `crates/plugins/library/src/` stays `<= 1200` non-test lines and zero cross-plugin dependencies exist in `Cargo.toml` (Rule 1). (`xtask/src/rules/component.rs` `CANVAS_EXCEPTION_CAPS` is updated atomically in Task 9 when `crates/rv-ui/src/library/mod.rs` is deleted so workspace `canvas(` sites never exceed 2 during `xtask` runs.)

- [ ] **Step 4: Run `rv-plugin-library` tests**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-library`
Expected: PASS.

- [ ] **Step 5: Commit Task 8**

```bash
git add Cargo.toml Cargo.lock crates/plugins/library/
git commit -m "feat(rv-plugin-library): extract unified worklist-tabs and virtualized track-table plugin"
```

---

### Task 9: `rv-ui` Shell — `WelcomeWalkthroughView`, `TopTitlebar`, `CanvasStageView`, `ToolWindowView` & Legacy Dock Removal

**Files:**
- Create: `crates/rv-ui/src/welcome/mod.rs`
- Create: `crates/rv-ui/src/welcome/presets.rs`
- Create: `crates/rv-ui/src/canvas/mod.rs`
- Create: `crates/rv-ui/src/canvas/layout_slice.rs`
- Create: `crates/rv-ui/src/canvas/stage_view.rs`
- Create: `crates/rv-ui/src/canvas/item_view.rs`
- Create: `crates/rv-ui/src/canvas/palette_popover.rs`
- Move: `crates/rv-ui/src/dock/tab_runtime.rs` → `crates/rv-ui/src/canvas/tab_runtime.rs`
- Create: `crates/rv-ui/src/tool_window.rs`
- Delete: `crates/rv-ui/src/library/`, `crates/rv-ui/src/dock/`, `crates/rv-ui/src/layout/{unified_footer.rs, playback_progress.rs, project_tabs_bar.rs, panel_resize_handle.rs}`, `crates/rv-ui/src/state/{dock_layout.rs, docks.rs, popouts.rs, player.rs, playback_queue.rs, clipboard.rs}`
- Modify: `crates/rv-ui/Cargo.toml`, `crates/rv-ui/src/{app.rs, app/windows.rs, main.rs, menu.rs, actions.rs, shell_bridge.rs, state.rs, state/*}`, `crates/rv-ui/src/layout/{mod.rs, top_titlebar.rs, command_center.rs}`, `crates/rv-ui/src/plugins/{mod.rs, host.rs}`, `xtask/src/rules/component.rs`

**Interfaces:**
- Consumes: Tasks 1–8 (`rv_core::canvas`, `AppService::{initial_settings, playback, library_session, transcode_jobs_snapshot}`, `SurfaceKind`, all 11 `rv_plugin_*::module()` crates).
- Produces:
  - `builtin_modules()` in `crates/rv-ui/src/plugins/mod.rs` registering all **11** plugins (`library`, `player`, `chat`, `transcode`, `properties`, `cover-viewer`, `peak-meter`, `spectrum`, `oscilloscope`, `spectrogram`, `lyrics`).
  - `ShellRoute::{Welcome, Workbench { editing_layout: bool }}` in `WorkbenchState`:
    - Suppresses all `settings.workspace` persistence while `has_persisted_workspace == false` (Review Focus #1).
    - Respects `settings.startup.restore_workspace == false` when `has_persisted_workspace == true` by loading `WorkspaceState::default()` in memory without overwriting SQLite.
  - `WelcomeWalkthroughView`: Step 1 (Light/Dark/System + 10 `ColorThemeId` cards + `Locale` picker) + Step 2 (Classic List Workbench, Pure Listening, Acoustic Mastering, Blank Layout — Blank Layout commits `items: []` and enters `Workbench { editing_layout: true }`).
  - `TopTitlebar`: centered `⌘K` `CommandCenter` (headless search + Enter-to-play via `AppService::playback()`, Review Focus #5); Normal Mode active-transcode progress pill + `✎ Edit Layout` (`⌘⇧L`); Edit Mode `+ Add Block` popover, `FollowNoOverflow` ⇄ `FixedScroll` toggle, `Presets` popover, and `✓ Done`.
  - `CanvasLayoutSlice` & `CanvasStageView`:
    - Normal Mode: frameless `Block` cards vs `34px`-tabbed `Group` cards on `bg_canvas`.
    - Edit Mode: `24 × 16` cell guide hairlines, pointer drag (`solve_grid_dodge` vs center 50% `hit_test_merge_target` + `merge_into_item`), draggable `Group` chips (`extract_from_group` + 1-item unwrap, Review Focus #2), 8-way resize (`solve_grid_resize`), keyboard arrow nudge/resize, and **0 `AppRootView` / `TopTitlebar` renders** across 60 drag steps.
    - Mode 1 (`FollowNoOverflow`) cell-metric floor + `observe_window_bounds` `window.resize` clamp (capped to `display_work_area` with generation guard, Review Focus #3) vs Mode 2 (`FixedScroll`) scrollable stage.
  - `ToolWindowView`: session-ephemeral standalone OS windows for `SurfaceKind::ToolWindow` entries, `(entry_id, run_id)` deduplication + `activate_window`, geometry sidecar bounds memory, dirty-draft close confirmation, and true destruction on `×` / `⌘W` (preserved across preset resets, Review Focus #4).

- [ ] **Step 1: Write core GPUI shell tests in `crates/rv-ui/src/tests.rs` (replacing obsolete fixed-dock tests)**

Pin tests for:
1. First launch (`raw_workspace == None`) renders `"welcome-walkthrough"`, window-bounds resize writes zero `"workspace"` row to SQLite before completion, and selecting `"welcome-preset-blank"` persists empty `items` and enters Edit Mode (Review Focus #1).
2. Dragging `"ai"` block onto `"lyrics.live"` center merges into a 2-tab `"canvas-group-*"` card; dragging `"ai"` chip back out unwraps `"lyrics.live"` to a frameless `"canvas-block-*"` card (Review Focus #2).
3. 60 pointer-move drag and resize steps on `CanvasStageView` record `0` `AppRootView` renders.
4. `FixedScroll` → `FollowNoOverflow` compacts off-screen blocks inside `24 × 16` and clamps window bounds without re-entrant loops (Review Focus #3).
5. `View → Reset Layout` / preset switch preserves an open dirty `properties` `ToolWindow` (Review Focus #4), and `Space` + `⌘K` Enter-to-play work on `PureListening` and `Blank` layouts without `library` or `player` mounted (Review Focus #5).

- [ ] **Step 2: Implement `WelcomeWalkthroughView`, `TopTitlebar`, `CanvasLayoutSlice`, `CanvasStageView`, `ToolWindowView`, `WorkbenchHost`, and update `xtask/src/rules/component.rs`**

Wire `rv-plugin-library` and `rv-plugin-player` in `crates/rv-ui/Cargo.toml` (forwarding `test-support`). Delete the retired `dock/`, `library/`, and fixed-footer files and update `CANVAS_EXCEPTION_CAPS` in `xtask/src/rules/component.rs` to `"crates/plugins/library/src/table/mod.rs"`.

- [ ] **Step 3: Run fast structural guardrails and `rv-ui` unit tests**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo run -q -p xtask -- guardrails && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --lib`
Expected: PASS (Rules 1–5, 7–9 green; all `rv-ui` lib tests green).

- [ ] **Step 4: Commit Task 9**

```bash
git add Cargo.toml Cargo.lock xtask/src/rules/component.rs crates/rv-ui/Cargo.toml crates/rv-ui/src/
git commit -m "feat(rv-ui): implement welcome walkthrough, 24x16 modular canvas, edit mode, and standalone tool windows"
```

---

### Task 10: `rv-ui` — Playground Scenes, 11-Plugin Integration Suite, Offscreen GPU Rendering Probes & Full Gate

**Files:**
- Modify: `crates/rv-ui/examples/playground.rs`
- Modify: `crates/rv-ui/tests/plugins.rs`
- Create: `crates/rv-ui/tests/plugins/library.rs`
- Create: `crates/rv-ui/tests/plugins/player.rs`
- Modify: `crates/rv-ui/tests/plugins/{chat.rs, cover_viewer.rs, lyrics.rs, oscilloscope.rs, peak_meter.rs, playback.rs, properties.rs, spectrogram.rs, spectrum.rs, transcode.rs}`
- Modify: `crates/rv-ui/tests/rendering.rs`

**Interfaces:**
- Consumes: Complete workspace from Tasks 1–9.
- Produces:
  - Updated `playground.rs` scenes (`welcome`, `shell`, `edit-layout`, `player-card`, `track-properties`, `transcode-queue`, `ai-chat`).
  - Full 11-plugin integration coverage in `crates/rv-ui/tests/plugins.rs` (verifying `nextest_media_tools_filter_covers_every_ffmpeg_plugin_test`).
  - Updated offscreen Metal/WGPU pixel probes in `crates/rv-ui/tests/rendering.rs` verifying `WelcomeWalkthroughView`, `CanvasStageView` (Normal & Edit Mode grid hairlines, `Block` vs `Group` cards, vertical `player` card), and RTL (`ar`) layout containment with zero unexpected text overlap.

- [ ] **Step 1: Update `tests/plugins/*.rs` and `tests/rendering.rs` with end-to-end assertions for all 11 plugins and new shell scenes**

Include end-to-end test in `tests/plugins/transcode.rs`: right-click track in `library` → click `Transcode…` → `transcode.dispatch` `ToolWindow` opens → select preset & click Start → `transcode.dispatch` closes automatically while mounted `transcode.queue` `CanvasBlock` transitions from empty state to running progress to completed output with `Reveal` / `Import` (Review Focus #4).

- [ ] **Step 2: Run plugin integration tests, offscreen GPU rendering probes, and playground build**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test plugins
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test rendering
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo check -p rv-ui --example playground --features devtools,test-support
```
Expected: PASS.

- [ ] **Step 3: Run the full repository guardrail gate**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 bash scripts/guardrails.sh --full`
Expected: PASS (Rules 1–9, `cargo fmt --check`, `actionlint`, strict Clippy across all targets/backends/Windows-gnu, `cargo machete`, `cargo deny`, `nextest`, doctests, `rendering`, `rustdoc`, FFmpeg & bundle checks).

- [ ] **Step 4: Commit Task 10**

```bash
git add crates/rv-ui/examples/playground.rs crates/rv-ui/tests/
git commit -m "test(rv-ui): update playground, 11-plugin integration suites, and GPU rendering probes"
```
