# Modular Fine-Grid Canvas, First-Run Walkthrough & Full 11-Plugin Unification Design

- **Date:** 2026-12-08
- **Status:** Builder-checked, ready for user approval
- **Scope:** Destructive workspace-wide architectural redesign across `rv-core`, `rv-db`, `rv-i18n`, `rv-app`, `rv-plugin-api`, `crates/plugins/*` (9 existing + 2 new plugins `rv-plugin-library` and `rv-plugin-player`), `rv-ui`, and `xtask`.

---

## 1. Intent & Why

Today `reelvox` hardcodes a rigid five-slot shell in `crates/rv-ui/src/app.rs` (`TopTitlebar` + `Left / Right / Bottom` `DockZoneView`s + hardcoded center `#library-card` + hardcoded bottom `72px` `UnifiedFooter`), coupled to a monolithic 25-submodule `WorkbenchState` (`crates/rv-ui/src/state.rs`). That architecture creates four structural problems:

1. **Users cannot assemble their own workspace**: Listeners who want a minimalist vinyl + synced-lyrics view cannot remove the track table or morph the bottom footer; mastering engineers cannot place transport controls at the top with a full-width analyzer wall underneath; everything is trapped inside fixed `Left / Center / Bottom / Right + Footer` slots.
2. **No first-run layout onboarding**: When the SQLite `settings` table has no `"workspace"` record on first launch, `AppService::settings_snapshot` silently substitutes `WorkspaceState::default()` (an empty open right dock) and drops the user directly into an unconfigured home screen.
3. **Core capabilities are trapped inside `rv-ui` views**: Playback queue synchronization, playback clock interpolation, worklist query revisions, atomic paste/reorder coordination, selection algebra, and track clipboards live inside `crates/rv-ui/src/state/*` (~140 KB), preventing `Library` and `Player` from being treated as first-class modular plugins while keeping playback/library control operable headlessly from OS menus, shortcuts, and Command Center (`⌘K`).
4. **Right-click file tools and transcode conflate standalone tasks with persistent canvas panes**:
   - Track context-menu inspectors/editors (`properties`, `lyrics.track`, `cover-viewer.track`, `spectrogram.track`) open inside dock zones alongside live playback followers (`*.live`), and popping them out uses `dock_back_popout` on window close instead of true window destruction.
   - `rv-plugin-transcode` mixes a persistent task-initiation form (preset radio group, destination folder input, "add selected" staging) with the job queue inside one tab-bound `TabStore<Job>`.

### Vision

- **Only the top `40px` `Header` (`TopTitlebar`) is fixed.** Everything below `Header` is an iOS-Home-Screen-inspired **desktop fine-grained grid canvas (`24 × 16`)** where blocks can be freely dragged, resized in 8 directions, automatically dodge collisions without stacking, and merge into in-place switchable **Groups (`组`)** when dropped onto another block's center.
- **First launch shows a full-stage VS Code-style Welcome Walkthrough** (instead of entering the workbench) whenever the database has no persisted workspace layout, letting the user configure Appearance and pick either a built-in layout preset or a **Blank Layout (`空白布局`)** that opens directly in Layout Edit Mode.
- **All canvas blocks are equal Tier-6 plugins (`11` plugin modules total)**: `Library` (`rv-plugin-library`, unified single-instance worklist-tabs + track-table block) and `Player` (`rv-plugin-player`, single-instance aspect-adaptive player block) become regular `PluginModule`s; all underlying playback, worklist/query, selection, and global transcode-queue capabilities move down into **`rv-core` (Tier 0)** and **`rv-app` (Tier 3)**.
- **Strict orthogonal split between Canvas Blocks and Right-Click Standalone Tool Windows**: Every file-targeted right-click plugin action (`properties`, `lyrics.track`, `cover-viewer.track`, `spectrogram.track`, and the split `transcode.dispatch` task-creation dialog) opens a **true standalone OS window** (`×` destroys the window cleanly; duplicate `(entry_id, run_id)` focuses the existing window), while the main canvas hosts only pure persistent/live/queue blocks (including a form-free, monitor-only `transcode.queue` block).

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals

1. **First-Run Full-Stage Welcome Walkthrough (`WelcomeWalkthroughView`)**:
   - Detect missing `"workspace"` row in SQLite (`SettingsService::get_with_raw_workspace()` returning `None`, or unrecoverable schema mismatch) without any SQLite DDL migration.
   - Render a full-stage 2-step walkthrough below `TopTitlebar` (`1. Appearance Theme & Mode` → `2. Initial Layout`: 3 built-in presets + `Blank Layout`, with **no** music-folder step).
   - Suppress automatic `settings.workspace` writes (such as window-bounds observers) until the user explicitly confirms a preset or enters `Blank Layout` (which commits an empty canvas and activates `layout_edit_mode = true`).
2. **Fine-Grid Modular Canvas (`24 × 16`) with Zero Stacking, Auto-Dodge & `Group` Merging**:
   - Integer fine grid (`GRID_COLS = 24`, `GRID_ROWS = 16`, `6px` inter-cell and perimeter gutters on `bg_canvas`).
   - **Zero overlap invariant**: Blocks never stack. Dragging across edges or resizing into neighbors runs a `rest_rect`-anchored 2D dodge solver (displaced neighbors snap back to `rest_rect` when passed over).
   - **iOS-style `Group` (`组`) lifecycle**: Standalone items are pure `CanvasItem::Block`s with zero redundant tab bar; dropping a block onto the center merge zone of another `Block` or `Group` creates/extends a `CanvasItem::Group` with an in-place tab switcher; dragging a member out extracts it back to a `Block`, and a 1-member `Group` unwraps automatically into a `Block`.
3. **Dual Window-Resize Canvas Modes & Dynamic Minimum-Window Enforcement**:
   - **Mode 1 (`CanvasResizeMode::FollowNoOverflow`, Default)**: The `24 × 16` grid scales with the viewport with zero overflow and zero scrollbar. Each `Block` / `Group` enforces its span-aware pixel `min_size`, from which `rv-core` computes the exact minimum bearable main-window `(min_width, min_height)` and clamps live window shrinking at that threshold.
   - **Mode 2 (`CanvasResizeMode::FixedScroll`)**: Grid pixel dimensions freeze at their reference canvas size (expanding right/down if edited past bounds); shrinking the main window unlocks the layout min-size clamp down to the shell baseline (`360 × 260`) and scrolls horizontally/vertically inside the stage.
4. **Core/App Capability Push-Down & 11-Plugin Unification**:
   - Move pure models/algorithms (grid layout/dodge/merge/min-window math, track selection algebra, sort transitions, column width math, `TrackClipboard`, `PlaybackClock`) into `rv-core`.
   - Move headless orchestration (`PlaybackController`, revisioned `LibrarySession` + atomic paste/reorder coordinator, and tab-independent `TranscodeQueueService`) into `rv-app`.
   - Extract `crates/plugins/library` (`rv-plugin-library`, single-instance unified `ProjectTabsBar` + `TrackTableView`) and `crates/plugins/player` (`rv-plugin-player`, single-instance horizontal-bar / vertical-card adaptive player), migrating `library.<locale>.json` and `player.<locale>.json` into those plugin crates.
5. **100% Standalone OS Windows for File-Targeted Right-Click Operations & Split Transcode**:
   - Partition all `PluginEntry` registrations via `SurfaceKind::{CanvasBlock, ToolWindow}`.
   - Open all 5 file-targeted right-click entries (`properties`, `lyrics.track`, `cover-viewer.track`, `spectrogram.track`, `transcode.dispatch`) as session-ephemeral standalone OS `ToolWindow`s (`×` / `⌘W` checks unsaved drafts and destroys the window; retire `dock_back_popout` and `DockZoneId` completely).
   - Split `rv-plugin-transcode` into `transcode.dispatch` (`ToolWindow`: right-click preset & destination setup → enqueues batch into `AppService::transcode_queue()` and closes) and `transcode.queue` (`CanvasBlock`: pure queue progress/results monitor with cancel/clear-finished/reveal/import-output actions and zero initiation form controls).

### Non-Goals

- Splitting `rv-plugin-library` into separate Worklist-tree and Track-table blocks or supporting multiple simultaneous `library` block instances (user explicitly chose `1A` single unified block + `2A` single global instance with internal worklist tabs).
- Decomposing `rv-plugin-player` into micro-widgets (separate play button, seekbar, volume blocks); it remains one cohesive adaptive plugin block whose underlying transport lives in `rv-app`.
- Adding a music-directory picker step to First-Run Onboarding (Reelvox is worklist-centric).
- Backward-compatible migration shims for legacy `docks: { left, right, bottom }` JSON in `settings.workspace` (clean break: legacy JSON fails validation and cleanly triggers First-Run Onboarding).
- Changes to SQLite DDL schemas (`crates/rv-db/src/migrations.rs` untouched), real-time audio callback paths (`crates/rv-audio`, Decision #25), or FFmpeg sidecars.

### Anti-Goals

- **Upward gravity compaction**: Never auto-suck blocks toward `row = 0` like web dashboard waterfalls; users must be able to place a player bar at the bottom of an otherwise empty canvas and have it stay at `row = 14..16`.
- **Initiation forms inside `transcode.queue`**: Never render format radio buttons, destination path inputs, or "Add Selected Tracks" buttons inside the `transcode.queue` canvas block.
- **Special-case host blocks on the canvas**: `CanvasItem` must not contain `CoreBlock::Library | CoreBlock::Player` enum branches; every canvas item references `TabRecord`s backed by `PluginEntry` registrations.
- **Silent layout mutation in Normal Mode**: Normal Mode (`editing_layout == false`) must never quietly insert, resize, or rearrange `WorkspaceState.items` behind the user's back.
- **Relaxing any workspace guardrail**: Zero `unsafe` outside `rv-taglib`, `[lints] workspace = true` everywhere, `<= 1200` non-test lines per UI `.rs` file (Rule 3), 10-locale i18n parity (Rule 4), zero growth in `CANVAS_EXCEPTION_CAPS` / `RAW_ROLE_EXCEPTION_CAPS` (Rule 5), and design-token compliance (Rule 9).

---

## 3. Architectural Constraints

1. **Strict Downward Crate DAG (`xtask/src/rules/dag.rs`, Rule 1)**:
   - Tier 0: `rv-core` (zero internal deps, zero foreign types in public signatures outside `serde`, `serde_json`, `thiserror` per Rule 8).
   - Tier 1: `rv-i18n` (`AREAS` in `crates/rv-i18n/build.rs` and `xtask/src/rules/i18n.rs` narrowed from `["shell", "player", "library", "settings"]` to `["shell", "settings"]` as `player` and `library` move to plugin catalogs), `rv-db`, `rv-secrets`.
   - Tier 2: `rv-media`, `rv-audio`, `rv-ai` (independent engines).
   - Tier 3: `rv-app` (owns `PlaybackController`, `LibrarySession`, `TranscodeQueueService`; issues no SQL directly per Decision #28; exposes narrow public methods while keeping raw engine handles `pub(crate)` / `test-support` per Decision #30 & Rule 7).
   - Tier 4: `rv-ui-kit` (Layer-2 GPUI components & theme projections).
   - Tier 5: `rv-plugin-api` (`PluginModule`, `PluginEntry`, `SurfaceKind`, `HostServices`).
   - Tier 6: `crates/plugins/*` (`11` `rv-plugin-*` crates; zero dependency on `rv-ui` or on one another).
   - Tier 7: `rv-ui` (`reelvox` binary, `TopTitlebar`, `WelcomeWalkthroughView`, `CanvasStageView`, `ToolWindowView`, `SettingsDialogView`, `CommandCenter`, menus).
2. **Zero-Root-Render Drag & Resize Performance (extending Decision #5 & Decision #6)**:
   - Live pointer drag/resize/dodge/merge-ring updates in `CanvasStageView` mutate only `Entity<CanvasLayoutSlice>`, producing **0 `AppRootView` renders** and **0 `TopTitlebar` renders** over 60 pointer-move steps.
   - `TrackTableView` inside `rv-plugin-library` keeps its hand-rolled virtualized list and local column-resize drag (Decision #6); update `CANVAS_EXCEPTION_CAPS` in `xtask/src/rules/component.rs` from `"crates/rv-ui/src/library/mod.rs"` to `"crates/plugins/library/src/table/mod.rs"` (total workspace cap remains `2`).
3. **Settings Revision & Atomic Write Ordering (Decisions #21 & #24)**:
   - Single debounced settings writer per window ordered by monotonic `SettingsSnapshot.revision`; atomic worklist paste/reorder commits in one transaction and drains its own `LibraryChanged` echo so each write triggers exactly one reload.

---

## 4. Approaches Considered

| Approach | Summary | Trade-offs | Decision |
| :--- | :--- | :--- | :--- |
| **Approach A · Mixed Host Core Blocks + Plugin Blocks** | Keep `TrackTableView` and `UnifiedFooter` inside `rv-ui` while wrapping them alongside Tier-6 plugins via a `BlockKind::{Core, Plugin}` enum on the grid canvas. | Smaller file move initially, but leaves ~140 KB of playback/library business state coupled to `rv-ui`, introduces dual code paths for canvas rendering and `Group` merging, and contradicts treating playback/library controls as core capabilities with pluggable UIs. | Rejected. |
| **Approach B · Core/App Capability Push-Down + Full 11-Plugin Unification (`Selected`)** | Push pure selection/sort/clipboard/clock/grid algorithms to `rv-core` and headless playback, library coordination, and global transcode queue to `rv-app`; extract `rv-plugin-library` and `rv-plugin-player` as Tier-6 plugins so 100% of canvas items and standalone tool windows are uniform `PluginEntry` instances. | Cleanest architectural separation: `rv-ui` shrinks to a thin shell; playback, OS menus, and `⌘K` work headlessly even on zero-player / zero-library layouts; `CanvasItem` has zero special cases; requires moving `library` and `player` UI + message catalogs into `crates/plugins/{library,player}`. | **Selected by user.** |
| **Approach C · Continuous Float Percentage `(x%, y%, w%, h%)` Canvas** | Store `0.0..1.0` floating-point rectangles in `rv-core` and snap to virtual guides only in UI pointer handlers. | Float rounding across DPIs produces uneven `5px / 7px` gutters, makes 2D auto-avoidance prone to dead-space fragmentation, and complicates exact `min_size` → window min-size inversion compared to a `24 × 16` integer grid. | Rejected. |

---

## 5. Detailed Design

### 5.1 Fine-Grid Workspace Schema & Pure Solvers (`crates/rv-core`)

Replace `DockZoneId`, `DockZone`, `DockZones`, `DockNode`, `Placement`, `DropEdge`, and `PopoutWindowKind` with `crates/rv-core/src/canvas.rs` and an updated `crates/rv-core/src/workspace.rs`:

```rust
pub const GRID_COLS: u16 = 24;
pub const GRID_ROWS: u16 = 16;
pub const MAX_SCROLL_GRID_COLS: u16 = 96;
pub const MAX_SCROLL_GRID_ROWS: u16 = 64;
pub const GRID_GAP_PX: i32 = 6;
pub const STAGE_PADDING_PX: i32 = 6;
pub const GROUP_HEADER_HEIGHT_PX: i32 = 34;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CanvasResizeMode {
    /// Mode 1 (Default): 24x16 grid scales with viewport; zero overflow; enforces dynamic min window size.
    #[default]
    FollowNoOverflow,
    /// Mode 2: Grid uses fixed reference pixel dimensions; viewport scrolls when smaller than canvas.
    FixedScroll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasSizePx {
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GridRect {
    pub col: u16,
    pub row: u16,
    pub col_span: u16,
    pub row_span: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum CanvasItem {
    /// Standalone single block — rendered with zero outer tab-strip chrome.
    Block {
        id: String,
        tab_id: String,
        rect: GridRect,
    },
    /// Merged container of >= 2 blocks — rendered with a 34px in-place switcher strip.
    Group {
        id: String,
        tab_ids: Vec<String>,
        active_tab_id: String,
        rect: GridRect,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceState {
    #[serde(default)]
    pub resize_mode: CanvasResizeMode,
    /// Reference stage pixel dimensions used when `resize_mode == FixedScroll`.
    #[serde(default)]
    pub fixed_canvas_size: Option<CanvasSizePx>,
    pub items: Vec<CanvasItem>,
    /// Canvas-placed tab records only (`ToolWindow`s are session-ephemeral and live outside `WorkspaceState`).
    pub tabs: BTreeMap<String, TabRecord>,
    #[serde(default)]
    pub active_worklist_id: Option<i64>,
    #[serde(default)]
    pub main_window_bounds: Option<WindowBounds>,
}
```

- **Default value (`WorkspaceState::default()`) (`[Agent Call]`)**: Constructs the **Classic List Workbench (`经典列表工作台`)** preset (`library` at `0..16, 0..14`, `Group(lyrics.live, chat)` at `16..24, 0..14`, `player` at `0..24, 14..16`), used by headless unit tests and when an already-initialized user sets `settings.startup.restore_workspace = false` (see §5.5.1).
- **Session-ephemeral `ToolWindow`s (`[Agent Call]`)**: Open right-click inspector/editor `ToolWindow`s (`properties`, `lyrics.track`, `cover-viewer.track`, `spectrogram.track`, `transcode.dispatch`) are tracked in runtime `WorkbenchState` (`HashMap<String, LiveToolWindow>`) rather than persisted in `WorkspaceState`. Quitting and relaunching the app does not re-pop transient file dialogs, eliminates quit-close vs workspace-flush ordering races, and stores per-entry remembered window bounds in the window-display geometry sidecar (`window-displays.json`).

#### Validation Invariants (`WorkspaceState::validate`)
- Every `GridRect` satisfies `col_span >= 1`, `row_span >= 1`; in `FollowNoOverflow` mode `col + col_span <= GRID_COLS (24)` and `row + row_span <= GRID_ROWS (16)` (in `FixedScroll` mode `<= 96 × 64`, and `fixed_canvas_size` when present is at least `360 × 220`).
- **Strict zero-overlap check**: No two `CanvasItem`s in `items` intersect in grid space (`a.rect.overlaps(b.rect) == false` for all `i != j`).
- **Group cardinality check**: Every `CanvasItem::Group` has `tab_ids.len() >= 2` and `tab_ids.contains(&active_tab_id)`. `WorkspaceState::normalize()` automatically unwraps any 1-tab `Group` into `CanvasItem::Block` and removes any 0-tab item.
- **Bijection & `(plugin, run_id)` uniqueness**: Every `TabRecord` in `tabs` has non-empty `id`, `plugin`, and `run_id`, globally unique `(plugin, run_id)`, and appears in **exactly one** `CanvasItem` (and every `tab_id` referenced by `items` exists in `tabs`).

#### Pure Grid Physics in `rv-core::canvas`
1. **Span-Aware Effective Minimum Pixel Size (`[Agent Call]`)**:
   - An adaptive plugin such as `rv-plugin-player` requires wide-and-short minimums as a horizontal bar (`320 × 56 px` when `row_span <= 3` or `col_span >= row_span * 2`) and narrow-and-tall minimums as a vertical vinyl card (`200 × 240 px` otherwise). `rv-core::canvas` accepts a lookup callback `min_size_fn(plugin_id: &str, span: (u16, u16)) -> (i32, i32)`:
     - `Block`: `(min_w, min_h) = min_size_fn(&tab.plugin, (rect.col_span, rect.row_span))`.
     - `Group`: `min_w = max_i(member_i.min_w)`, `min_h = max_i(member_i.min_h) + GROUP_HEADER_HEIGHT_PX (34)` evaluated at `(rect.col_span, rect.row_span)`.
2. **Dynamic Main-Window Minimum Size (`compute_min_stage_pixels`)**:
   - Chrome sums: horizontal non-cell chrome `H_CHROME = (24 - 1) * 6 + 2 * 6 = 150 px`; vertical non-cell chrome `V_CHROME = (16 - 1) * 6 + 2 * 6 = 102 px`.
   - For each item `k` with `(min_w_k, min_h_k)` and `(col_span_k, row_span_k)`:
     - `req_cell_w_k = ((min_w_k as f64 - ((col_span_k as i32 - 1) * GRID_GAP_PX) as f64) / col_span_k as f64).max(8.0)`
     - `req_cell_h_k = ((min_h_k as f64 - ((row_span_k as i32 - 1) * GRID_GAP_PX) as f64) / row_span_k as f64).max(8.0)`
   - `min_stage_w = (GRID_COLS as f64 * max_k(req_cell_w_k)).ceil() as i32 + H_CHROME`
   - `min_stage_h = (GRID_ROWS as f64 * max_k(req_cell_h_k)).ceil() as i32 + V_CHROME`
   - When `items.is_empty()` (Blank Layout) or `resize_mode == FixedScroll`, minimum stage size falls back to `(360, 220)` (`min_window = 360 × (220 + TOP_BAR_HEIGHT + menu_height)`).
3. **Safe GPUI Enforcement of Dynamic Minimum Window Size (`[Agent Call]`)**:
   - Because `gpui-fast 0.1.19` and `gpui-pre 0.3.14` accept `WindowOptions::window_min_size` only at `open_window` time and `#![forbid(unsafe_code)]` forbids native OS window FFI in `rv-ui`, Mode 1 (`FollowNoOverflow`) enforces the dynamic minimum size safely in two coordinated layers without recreating the GPUI window:
     1. **Cell-metric floor**: `CanvasStageView` computes cell widths/heights from `(viewport_w.max(min_stage_w), viewport_h.max(min_stage_h))` so blocks never crush below `min_size` during an OS live-resize frame;
     2. **Bounds clamp**: `AppRootView`'s `observe_window_bounds` (and any discrete layout commit or switch into `FollowNoOverflow`) clamps `min_win = min_window_size.min(display_work_area)` and calls `window.resize(...)` whenever the window is shrunk below `min_win` (guarded by a generation check against re-entrant resize notifications). Switching to `FixedScroll` disables this clamp down to the static `360 × 260` `WindowOptions::window_min_size` floor.
4. **Zero-Gravity `rest_rect` Auto-Dodge Solver (`solve_grid_dodge`)**:
   - Input: `rest_items: &[CanvasItem]` (snapshot captured on `pointerdown`), `active_id: &str`, `candidate_rect: GridRect`, `bounds: (u16, u16)` (`(24, 16)` in `FollowNoOverflow`; `(96, 64)` in `FixedScroll`), and `live_stage_px: (i32, i32)`.
   - Resets all non-active items to `rest_items`, places `active_id` at `candidate_rect`, and runs up to `16` deterministic relaxation passes:
     - Any stationary item `B` colliding with `A` (or a displaced item `O`) evaluates 6 candidate placements: 4 cardinal pushes (`Left`, `Right`, `Up`, `Down` of `O`) plus 2 vacated-slot swap anchors aligned to `rest[A]`'s top-left and bottom-right corners.
     - Candidates outside `bounds` or overlapping `candidate_rect` are discarded; valid candidates are scored by `L1_distance(cand, rest[B]) + 64 * secondary_overlap_count` (deterministic tie-break: `Down`, `Right`, `Up`, `Left`, `Swap`).
   - Returns `Some(Vec<CanvasItem>)` only if all overlaps resolve within `bounds` and (in `FollowNoOverflow`) `compute_min_stage_pixels` fits within `live_stage_px`; otherwise returns `None` and the UI retains the last valid preview frame.
   - For **8-way edge/corner resize (`solve_grid_resize`)**: enforces `col_span >= ceil_cells(min_w)` and `row_span >= ceil_cells(min_h)` at the current cell metrics; colliding neighbors along the resized edge translate outward first, then compress their `col_span` / `row_span` down to their own minimum cell spans before hard-stopping cleanly.
5. **iOS-Style Center Merge Hit-Test (`hit_test_merge_target`)**:
   - In `CanvasStageView` Edit Mode, while dragging an item (or a tab chip dragged out of a `Group`), if the pointer lies inside the **inner 50% core rectangle** (`25%` inset from each pixel edge) of stationary item `B`:
     - All stationary items snap back to `rest_items` (no dodge), and `B` enters `MergeTarget` highlight state.
     - On `pointerup`, `merge_into_item` appends the dragged `tab_ids` into `B` (converting `Block` → `Group` if needed, setting `active_tab_id` to the first newly merged tab). If `B.rect` is smaller than the new `Group`'s minimum cell span, `B.rect` expands minimally and runs `solve_grid_dodge` to make room.
6. **Mode Switching (`set_resize_mode`)**:
   - `FollowNoOverflow → FixedScroll`: Captures the current live stage `(width, height)` into `fixed_canvas_size` so no visual jump occurs on toggle.
   - `FixedScroll → FollowNoOverflow`: If any item lies beyond `(24, 16)`, proportionally maps and clamps coordinates back into `(24, 16)` via `solve_grid_dodge`; clears `fixed_canvas_size` and triggers the `FollowNoOverflow` window-bounds clamp.

#### Pure Library & Playback Models Moved to `rv-core`
- `crates/rv-core/src/selection.rs`: `TrackSelectMode::{Single, Toggle, Range}`, deterministic selection-set transitions, keyboard cursor movement, `insertion_reorder`, and `TrackClipboard { mode: TrackClipboardMode, from_worklist_id: i64, track_ids: Arc<[i64]> }`.
- `crates/rv-core/src/table_math.rs`: Primary and `Shift`-secondary `SortSpec` state transitions, column width clamping/auto-fit math, and TSV row export formatting.
- `crates/rv-core/src/playback_clock.rs`: Lock-free `PlaybackClock` elapsed-position interpolation from `(base_position, anchor_instant, status, duration)`.

---

### 5.2 Headless Services Push-Down (`crates/rv-app`)

`AppService` gains three headless controllers (zero GPUI types, testable directly in `crates/rv-app/src/tests/`):

1. **First-Run Workspace Initialization Detection**:
   - Add `pub fn initial_settings(&self) -> Result<(SettingsSnapshot, bool), RpcErrorPayload>` where `has_persisted_workspace: bool` is `true` iff SQLite's `settings` table contains a `"workspace"` row that parses and passes `WorkspaceState::validate()`.
2. **Headless `PlaybackController` (`crates/rv-app/src/playback_controller.rs`)**:
   - Absorbs the logic previously in `crates/rv-ui/src/state/{player.rs, playback_queue.rs}`:
     - Tracks `playing_track: Option<TrackRow>`, active queue source `LibraryQuery`, `PlaybackClock`, serialized non-blocking command & gain dispatch onto `PlayerTransport`, `seek_or_play_track(track_id, seconds)`, `play_or_toggle_track(track_id, query)`, `toggle_play_pause()`, `play_next()`, `play_previous()`, and debounced volume/mode persistence into `SettingsKey::Playback`.
   - Emits playback state updates so OS native menus (`Play / Pause / Next / Previous / Repeat / Shuffle`), global `Space` key, `CommandCenter` (`⌘K` Enter-to-play), `rv-plugin-player`, `rv-plugin-library`, and all real-time analyzer/lyrics/cover plugins stay in lockstep **even when `rv-plugin-player` is absent from the canvas**.
3. **Headless `LibrarySession` (`crates/rv-app/src/library_session.rs`)**:
   - Absorbs revision-ordered track page queries, worklist list + `ViewCounts` + `Overview` snapshots, `SelectionSummary` queries, and atomic worklist cut/copy/paste & checked reorder helpers (preserving Decision #21's single-transaction write + echo-revision tracking).
4. **App-Global `TranscodeQueueService` (`crates/rv-app/src/transcode_queue.rs`) (`[Agent Call]`)**:
   - Owns an ordered list of `TranscodeJobRecord`s (`job_id: u64`, `preset_id: TranscodePresetId`, `dest_dir: Option<PathBuf>`, `worklist_id: Option<i64>`, `track_ids: Vec<i64>`, `phase: Queued | Running { processed, total, current_path } | Completed(Arc<TranscodeTracksResult>) | Cancelled | Failed(String)`).
   - Supports `worklist_id: Option<i64>` (`crates/rv-media/src/scope.rs` gains a track-ID-only loader alongside worklist-scoped loading so jobs dispatched outside an active worklist execute cleanly).
   - Executes queued UI jobs sequentially on the worker/FFmpeg sidecar pool independently of any open UI tab and registers active jobs with `QuitGuard`. Direct `transcode.start` RPC and the AI agent's `transcode_tracks` tool keep their existing synchronous/async request-response semantics unchanged so existing RPC/agent contracts do not regress.
   - Exposes narrow methods on `AppService`: `transcode_enqueue(...) -> u64`, `transcode_jobs_snapshot() -> Vec<TranscodeJobRecord>`, `transcode_cancel(job_id)`, `transcode_clear_finished()`, and emits `BackendEvent::TranscodeQueueChanged`.
5. **RPC, MenuAction & Shell Hooks Cleanup (`crates/rv-core/src/{rpc,menu_action}.rs`, `crates/rv-app/src/{dispatch,shell,validate}.rs`) (`[Agent Call]`)**:
   - Replace `PopoutWindowManager` and `windows.{openPopout, dockBack, closePopout}` with `ToolWindowManager` and `windows.openToolWindow` (`{ windowId, tabId, title, bounds? } -> { ok: true }`) / `windows.closeToolWindow` (`{ windowId } -> { ok: true }`), keeping `windows.{syncWorkspace, openImageViewer, closeImageViewer, locateTrack}`.
   - Remove `MenuAction::ViewToggle{Left,Right,Bottom}Dock` (`⌘B`, `⌘J`, `⌘\`) from `rv_core::MenuAction`; add `MenuAction::ViewToggleEditLayout` (`⌘⇧L` / `Ctrl+Shift+L`) and `MenuAction::HelpWelcomeWalkthrough` (enabling the top-level `Help` menu on macOS as well as Windows/Linux in `rv-i18n`).

---

### 5.3 Unified Two-Surface Plugin Contract (`crates/rv-plugin-api`)

Update `EntryManifest` and `PluginEntry` in `crates/rv-plugin-api/src/` (removing `default_zone: DockZoneId`):

```rust
/// Where a `PluginEntry` mounts in the desktop shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceKind {
    /// Assemblable block on the main 24x16 grid canvas (may be standalone Block or in a Group).
    CanvasBlock {
        default_span: (u16, u16),
    },
    /// Standalone OS window opened by context menus, shortcuts, or commands. Closing (`×`) destroys it.
    ToolWindow {
        default_size: Size<Pixels>,
    },
}
```

- **`PluginEntry::min_size_for_span(&self, span: (u16, u16)) -> Size<Pixels>`**: Defaults to `self.manifest().min_size`; overridden by `rv-plugin-player` for horizontal-bar vs vertical-card spans.
- **`HostServices` additions (lean, zero cross-plugin coupling)**:
  - `fn track_menu_items(&self, ctx: &MenuContext, cx: &App) -> Vec<ResolvedTrackMenuItem>`: Aggregates `MenuContribution`s across all registered plugins matching `SelectionScope` so `rv-plugin-library` renders the track right-click context menu without depending on `rv-ui` or sibling plugins.
  - `fn set_selection(&self, worklist_id: Option<i64>, selected_ids: Arc<[i64]>, active_id: Option<i64>, cx: &mut App)` and `fn search_query(&self, cx: &App) -> Option<SharedString>`: Synchronizes selection state and `⌘K` filter queries between the shell and `rv-plugin-library`.
  - Remove obsolete `tab_is_popped_out` and `zone: Option<DockZoneId>` from `LaunchPlan`.

---

### 5.4 Complete 11-Plugin Roster & Calibrated Minimum Sizes (`crates/plugins/*`)

Every visual module in `reelvox` is a Tier-6 `PluginModule`. Canvas block minimum heights reflect pure frameless `Block` cards (without the former `34px` dock header; `Group` adds `34px` automatically in `rv-core::canvas`):

| Crate (`crates/plugins/<id>`) | Entry ID | `SurfaceKind` | `min_size` (px) | Cardinality & `run_id` | Track Right-Click Menu | Key Responsibilities |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`rv-plugin-library` *(New)*** | `library` | `CanvasBlock` (`16×14`) | `360 × 220` | Singleton (`"main"`) | *Host of track row menu* | Unified single block (`1A` + `2A`): `ProjectTabsBar` worklist tabs on top + hand-rolled virtualized `TrackTableView` below; inline cell edits; drag tracks to worklist tabs. Migrates `messages/library.<locale>.json`. |
| **`rv-plugin-player` *(New)*** | `player` | `CanvasBlock` (`24×2`) | Bar: `320 × 56`<br>Card: `200 × 240` | Singleton (`"live"`) | None | Pure UI over `AppService::playback()`. Adapts by `pane_size`: **Horizontal Bar** (`h < 120` or `w >= 1.8 * h`) vs **Vertical Vinyl Deck Card** (`h >= 120` and `w < 1.8 * h`). Migrates `messages/player.<locale>.json`. |
| **`rv-plugin-transcode` *(Refactored)*** | `transcode.queue` | `CanvasBlock` (`8×6`) | `220 × 140` | Singleton (`"queue"`) | None | **Pure queue monitor block**: displays jobs from `AppService::transcode_jobs_snapshot()` (progress, status, cancel running, clear finished, plus per-output Reveal & Import to Worklist on completed jobs; empty state when idle). **Zero** initiation form controls. |
| *(same crate)* | `transcode.dispatch` | `ToolWindow` (`520×440`) | `420 × 360` | Singleton (`"dispatch"`, replaces target selection on `on_reopen`) | **Process**: `Transcode…` (`⌘T`, `SingleOrMulti`), `Transcode As ▸ [Presets]` | **Standalone task setup window** (`SelectionScope::SingleOrMulti`): receives `Invocation` tracks & preset arg, lets user pick format & output folder, clicks **Start** → calls `app.transcode_enqueue(...)` and closes `self`. |
| **`rv-plugin-properties`** | `properties` | `ToolWindow` (`680×560`) | `440 × 380` | Per-selection (`"track:<id>"` / `"batch:<hash>"`) | **View**: `View Properties`<br>**Edit**: `Edit Properties` (`⌘E`) | Single-track tag/artwork editor & multi-track batch rule editor in a standalone OS window with dirty-draft close confirmation. |
| **`rv-plugin-lyrics`** | `lyrics.live` | `CanvasBlock` (`8×10`) | `200 × 160` | Singleton (`"live"`) | None | Live playback-following synced lyrics block. |
| *(same crate)* | `lyrics.track` | `ToolWindow` (`560×620`) | `360 × 360` | Per-track (`"track:<id>"`) | **View**: `View Lyrics` (`SingleOnly`)<br>**Edit**: `Edit Lyrics` (`SingleOnly`) | Standalone viewer & LRC timestamp editor window for a specific track without interrupting `lyrics.live`. |
| **`rv-plugin-cover-viewer`** | `cover-viewer.live` | `CanvasBlock` (`7×8`) | `160 × 160` | Singleton (`"live"`) | None | Live playback-following cover art block. |
| *(same crate)* | `cover-viewer.track` | `ToolWindow` (`540×560`) | `320 × 320` | Per-selection | **View**: `View Cover` (`SingleOrMulti`) | Standalone static cover inspector / multi-track cover comparison window (full-bleed zoom still opens `ImageViewerWindow`). |
| **`rv-plugin-spectrogram`** | `spectrogram.live` | `CanvasBlock` (`10×8`) | `220 × 140` | Singleton (`"live"`) | None | Live audio-tap scrolling waterfall spectrogram block. |
| *(same crate)* | `spectrogram.track` | `ToolWindow` (`780×520`) | `460 × 340` | Per-selection | **View**: `Inspect Spectrogram` (`SingleOrMulti`) | Standalone full-file offline FFT lossless inspector / multi-track comparison window (Spek-style). |
| **`rv-plugin-peak-meter`** | `peak-meter` | `CanvasBlock` (`6×4`) | `120 × 96` | Singleton (`"live"`) | None | Real-time stereo peak/RMS/LUFS meter block. |
| **`rv-plugin-spectrum`** | `spectrum` | `CanvasBlock` (`10×4`) | `180 × 96` | Singleton (`"live"`) | None | Real-time FFT spectrum analyzer block. |
| **`rv-plugin-oscilloscope`** | `oscilloscope` | `CanvasBlock` (`8×4`) | `160 × 96` | Singleton (`"live"`) | None | Real-time waveform oscilloscope block. |
| **`rv-plugin-chat`** | `chat` | `CanvasBlock` (`8×14`) | `220 × 220` | Multi-session (`"new"` / `"session:<id>"`) | None | Session-bound AI assistant block. |

---

### 5.5 Shell Views, Onboarding Presets & Cross-Surface Routing (`crates/rv-ui`)

#### 1. Startup Routing (`ShellRoute` & `restore_workspace`) (`[Agent Call]`)
- If `has_persisted_workspace == false` at boot: enter `ShellRoute::Welcome`. Window geometry changes stay in memory and **never** write `settings.workspace` until onboarding finishes, so quitting early re-opens `WelcomeWalkthroughView` next boot.
- If `has_persisted_workspace == true`:
  - `settings.startup.restore_workspace == true` (default): mount `ShellRoute::Workbench { editing_layout: false }` with the persisted `WorkspaceState`.
  - `settings.startup.restore_workspace == false`: mount `ShellRoute::Workbench { editing_layout: false }` with `WorkspaceState::default()` (Classic List Workbench) for this session without overwriting the stored SQLite `"workspace"` row unless the user subsequently edits the layout.

#### 2. `WelcomeWalkthroughView` & Verified Preset Geometry
- Rendered full-stage beneath `TopTitlebar`.
- **Step 1 — Appearance (`外观主题`)**: Light / Dark / System mode + 10-theme grid (`ColorThemeId`) + Locale picker, applied live.
- **Step 2 — Initial Layout (`选择初始布局`)** (every built-in preset fits well within `960 × 720` headless and `1280 × 820` desktop displays):
  1. **Classic List Workbench (`经典列表工作台`)** (`min_stage = 684 × 502 px`, `min_window <= 684 × 570 px`):
     - `library`: `col 0..16, row 0..14` (`16×14`)
     - `Group(lyrics.live, chat)`: `col 16..24, row 0..14` (`8×14`)
     - `player` (Horizontal Bar): `col 0..24, row 14..16` (`24×2`)
  2. **Pure Listening (`纯享听歌台`)** (`min_stage = 556 × 414 px`, `min_window <= 556 × 482 px`):
     - `player` (Vertical Vinyl Deck): `col 0..9, row 0..12` (`9×12`)
     - `lyrics.live`: `col 9..24, row 0..12` (`15×12`)
     - `spectrum`: `col 0..17, row 12..16` (`17×4`)
     - `peak-meter`: `col 17..24, row 12..16` (`7×4`)
  3. **Acoustic Mastering (`母带仪表台`)** (`min_stage = 634 × 502 px`, `min_window <= 634 × 570 px`):
     - `player` (Horizontal Bar): `col 0..24, row 0..2` (`24×2`)
     - `library`: `col 0..14, row 2..12` (`14×10`)
     - `spectrogram.live`: `col 14..24, row 2..12` (`10×10`)
     - `spectrum`: `col 0..9, row 12..16` (`9×4`)
     - `oscilloscope`: `col 9..17, row 12..16` (`8×4`)
     - `peak-meter`: `col 17..24, row 12..16` (`7×4`)
  4. **Blank Layout (`空白布局`)** (`min_stage = 360 × 220 px`):
     - `items: []`; commits empty `WorkspaceState` and enters `ShellRoute::Workbench { editing_layout: true }`.
- **Preset Replacement & Reset Preservation (`[Agent Call]`)**: Applying a preset, clearing to Blank Canvas, or choosing `View → Reset Layout` / `Help → Welcome Walkthrough` routes through `WelcomeWalkthroughView` (retaining the live workspace until a new preset/Blank Layout is confirmed) and replaces **only** `WorkspaceState.{items, tabs}`, leaving `active_worklist_id` and any open standalone `ToolWindow`s (including unsaved tag/LRC drafts) completely untouched.

#### 3. Cross-Plugin Actions When a Target `CanvasBlock` Is Unmounted (`[Agent Call]`)
- **`View → Plugins` / `⌘K` opening a `CanvasBlock` in Normal Mode (`editing_layout == false`)**:
  - If `(entry_id, run_id)` is already mounted on the canvas, activates its `Group` tab (if grouped) and focuses it in Normal Mode.
  - If unmounted, transitions to **Edit Layout Mode (`editing_layout = true`)** and auto-places the block onto the first free grid region (or carves space from the largest-slack item via `solve_grid_dodge`, showing a warning toast if saturated), never mutating the layout silently in Normal Mode.
- **Background Transcode without `transcode.queue` on Canvas**:
  - Enqueuing from `transcode.dispatch` does **not** forcibly alter the canvas; `TranscodeQueueService` runs headlessly, emits enqueue/completion/error toasts, and displays a compact active-job progress pill (`"⟳ 2/5"`) in `TopTitlebar` while jobs are running (clicking the pill focuses `transcode.queue` if mounted, or enters Edit Mode to place it).
- **`locate_track` / Worklist Menu Actions without `library` on Canvas**:
  - When `library` is unmounted, `locate_track` emits `HostEvent::LocateFailed { track_id }` with an informational toast rather than mutating the canvas, and `Rename Worklist` disables cleanly in the native menu.

#### 4. Fixed `40px` `TopTitlebar` & `CanvasStageView`
- Removes `titlebar-dock-{left,bottom,right}`.
- **Normal Mode**: Leading macOS traffic-light clearance; centered `⌘K` `CommandCenter` trigger; trailing optional active-transcode status pill + `✎ Edit Layout` (`⌘⇧L` / `Ctrl+Shift+L`) button (+ client caption controls on Windows/Linux).
- **Edit Layout Mode**: Leading/trailing toolbar controls expose `+ Add Block` (`AnchoredPopover`), `CanvasResizeMode` selector (`FollowNoOverflow` ⇄ `FixedScroll`), `Presets` menu (`AnchoredPopover`), and `✓ Done` (`Primary` button).
- **`CanvasStageView`**:
  - Normal Mode: pure `bg_canvas` stage; `CanvasItem::Block` renders a frameless rounded card (`bg`, `card_border`); `CanvasItem::Group` renders a `34px` top `HorizontalTabStrip` (`strip_tab` chips) over the active member view.
  - Edit Mode: `24 × 16` cell guide hairlines, drag grip header with `col_span × row_span` badge and `×` remove button, draggable group chips to extract a member back onto the grid, iOS-style center merge ring, and 8-direction resize handles updating `CanvasLayoutSlice` with **0 `AppRootView` renders**.

#### 5. `ToolWindowView` (Session-Ephemeral Standalone OS Windows)
- Replaces `PopoutWindowView` for all `SurfaceKind::ToolWindow` entries (`properties`, `lyrics.track`, `cover-viewer.track`, `spectrogram.track`, `transcode.dispatch`).
- `40px` window titlebar with localized/dynamic title and standard close controls (no "Dock Back" button).
- Global `(entry_id, run_id)` deduplication across open `ToolWindow`s: hits invoke `entry.on_reopen(...)` and bring the existing OS window to front; misses spawn a new OS window at remembered per-entry bounds (falling back to `SurfaceKind::ToolWindow.default_size`).
- Closing (`×` / `⌘W`) checks `entry.has_unsaved_changes(...)` (prompting dirty-draft confirmation when dirty), then destroys the window, cancels its `TabRuntime` tasks, and drops its runtime record.

---

## 6. Guardrails, i18n & Testing Plan

- **i18n Catalog Migration & 10-Locale Parity (Rule 4)**:
  - Move `messages/parts/library.<locale>.json` → `crates/plugins/library/messages/library.<locale>.json` and `messages/parts/player.<locale>.json` → `crates/plugins/player/messages/player.<locale>.json`.
  - Update `AREAS` in `crates/rv-i18n/build.rs` and `xtask/src/rules/i18n.rs` to `&["shell", "settings"]`.
  - Add new `shell.welcome.*`, `shell.layout.*`, native `Help` menu copy, and `transcode.queue.*` / `transcode.dispatch.*` keys across all 10 locales (`en-US`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`, `ja`, `ko`, `ar`, `es`, `fr`, `ru`).
- **Module Size & Component Guardrails (Rules 3, 5, 9)**:
  - Keep every production UI `.rs` file `<= 1200` non-test lines; place `.test_support()` before `.track_focus(&handle)` on every interactive element; update the single `TrackTableView` path in `xtask/src/rules/component.rs` `CANVAS_EXCEPTION_CAPS` with zero cap growth.
- **Verification Coverage**:
  - `rv-core` unit tests: 2D grid dodge (`rest_rect` elastic return, wall-swap dodge, saturation rejection), center-merge `Block` ↔ `Group` & 1-item unwrap, span-aware `compute_min_stage_pixels` (asserting all 3 built-in presets `<= 684 × 570 px`), Mode 1 ↔ Mode 2 transitions, selection/sort/clipboard/clock models, and `WorkspaceState::validate`.
  - `rv-app` headless tests: `initial_settings` first-run detection, headless `PlaybackController` without UI, `LibrarySession` revision/echo ordering, and `TranscodeQueueService` (`worklist_id: Some/None`, cancel, clear, `QuitGuard`).
  - `rv-ui` & `tests/plugins.rs` GPUI tests: First-run `WelcomeWalkthroughView` (quitting early writes no `"workspace"`), preset & Blank Layout flows, Edit Mode drag-dodge / merge-to-group / split-from-group, 0 `AppRootView` renders across 60 drag/resize steps, Mode 1 bounds clamp vs Mode 2 scrollable stage, adaptive `rv-plugin-player` bar vs card, headless playback & `⌘K` without `library`/`player` mounted, pure `transcode.queue` vs self-closing `transcode.dispatch`, and `ToolWindow` deduplication + true close destruction across LTR and RTL (`ar`).

---

## 7. What Is Left to the Builder

- Exact sub-module file splits inside `crates/rv-core/src/`, `crates/rv-app/src/`, `crates/plugins/library/src/`, `crates/plugins/player/src/`, and `crates/rv-ui/src/` (subject to `<= 1200` non-test lines per UI file and `unreachable_pub` compliance).
- Visual polish details of the Edit Mode `24 × 16` cell guide overlay and 8-direction resize handles using existing `MonoTheme` semantic tokens (zero raw color literals outside `crates/rv-ui-kit/src/theme.rs`).
- Keyboard accessibility bindings for Edit Mode block nudging/resizing (e.g. arrow keys to move selected block by 1 grid cell and `Shift+Arrow` to resize by 1 cell, running through `solve_grid_dodge` / `solve_grid_resize`).
- Exact aspect-ratio threshold tuning inside `rv-plugin-player` for smooth switching between Horizontal Bar and Vertical Card layouts across compact grid spans.
