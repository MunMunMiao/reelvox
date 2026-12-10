# iOS Springboard Modular Grid Component, Header Symmetry & 5-Archetype Player Redesign

- **Date:** 2026-12-10
- **Status:** Ready for User Approval (builder check completed; all 6 findings resolved)
- **Scope:** Project — spans `rv-core`, `rv-ui-kit`, `rv-plugin-api`, `rv-plugin-player`, `rv-i18n`, `messages/`, and `rv-ui`
- **Visual Prototypes Validated with User:**
  - `ios-springboard-design-lab-v2.html` (5-archetype player widget incl. iOS square widgets)
  - `ios-springboard-design-lab-v4.html` (damped spring physics, zero-overlap invariant, pointer + velocity heading + block collision composite intent arbitration, `0ms` tab-bar merge, single-tab tear-off)

---

## 1. Intent & Why

Visual inspection of the live desktop shell in Normal Mode vs. Edit Layout Mode exposed four tightly coupled architectural defects that cannot be fixed cleanly with local patches:

1. **Edit Mode causes destructive layout shift (`28px` vertical jump + group tab widening):** `crates/rv-ui/src/canvas/item_view.rs` currently injects a `28px` (`CONTROL_H_MD`) flex-flow drag header into every `CanvasItem::Block` only while `editing == true`, shrinking block content height by `28px` (which even flips the bottom player between archetypes when toggling Edit Mode!). Meanwhile, `CanvasItem::Group` injects inline `×` buttons into tab chips, shifting tab widths horizontally.
2. **Modular grid layout logic is coupled to `rv-ui` and lacks iOS Springboard interaction fidelity:** Drag, resize, dodge, and merge live directly inside `crates/rv-ui/src/canvas/` without spring physics, without intent separation between quick edge-dodge and deliberate merge, and without protection against the "soap-bar chase" bug (where dragging a large `32×28` block right causes its leading edge to prematurely kick a `16×28` neighbor to the opposite side before the pointer ever reaches it).
3. **Top header `⌘K` drifts off-center & "Edit Layout" button clutters Normal Mode:** `crates/rv-ui/src/layout/top_titlebar.rs` places `#titlebar-center` (`flex_1`) beside a variable-width `#titlebar-trailing`, shifting the `⌘K` command bar left by ~`140px` in Edit Mode. Entering Edit Mode belongs exclusively in the application View menu (without a global shortcut), not as a permanent button on the right of the Normal-mode titlebar.
4. **Player bar bloats on tall monitors and lacks first-class iOS square widget ergonomics:** On `1600×1080`, `ClassicWorkbench` allocates `4/32` rows (`~130px >= BAR_MAX_H 124px`) to the full-width bottom player strip, tripping a height-only branch in `crates/plugins/player/src/layout.rs` that turns a `12:1` wide banner into an uncapped `LandscapeSplit` with an edge-to-edge stretched progress bar and a collapsed popover volume button. Conversely, user-resized square widgets (`200×200` to `300×300`) are crushed between `CompactCard` (`40px` cover) and `VerticalCard` (which reserves `240px` for 5 stacked rows).

The root fix is to build a **production-grade, domain-agnostic "iOS Springboard" component inside `crates/rv-ui-kit`**, consume it as a thin domain adapter in `crates/rv-ui`, symmetrize the top header & app menu entry, and upgrade `rv-plugin-player` to a continuous 5-archetype 2D responsive matrix.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
- **Reusable Layer-2 GPUI Springboard Primitive (`rv-ui-kit`):** Zero domain coupling (`rv-ui-kit` never imports `rv-app`, `rv-plugin-api`, or plugin concepts). Expresses multi-size tiles, in-place Tab Groups, damped-spring reflow, composite pointer+heading+collision arbitration, single-tab tear-off, 8-edge resize, and `0px`-shift Edit Mode overlays.
- **Strict Zero-Overlap Hard Invariant:** In every committed, drag-preview, resize-preview, add-item, ungroup, and tab-extract state, no two items overlap and every item lies within grid bounds. Overlap is exclusively an intentional merge gesture that collapses two items into one `Group`.
- **Zero Layout Shift (`0.0px` delta) & Unified Layout-Layer Shield in Edit Mode:** Layout Edit Mode is a global mode owned by the layout container (`Springboard`), not by individual plugins. Toggling Edit Mode never changes the pixel bounds of any standalone Tile's body or any Group's body and never shifts Group tab widths; while Edit Mode is active, every tile enters unified drag/arrange state with direct interaction inside tile bodies completely shielded until Edit Mode is exited. Opening an unmounted module from Normal Mode auto-places it cleanly and **stays in Normal Mode** so it is immediately interactive.
- **Zero-Drift Header, Concise Controlled Copy & Menu-Only Edit Entry:** `⌘K` search trigger remains geometrically centered on `viewport_w / 2` in both Normal Mode and Edit Mode (accounting symmetrically for macOS LTR/RTL traffic lights and Linux CSD caption controls). Normal Mode header contains no `"编辑布局"` button; Edit Layout is toggled from the application **View → Edit Layout** checkbox menu (and Command Center), with **no keyboard shortcut** (`accelerator: None`, no `cmd-shift-l` / `ctrl-shift-l` keybind). Edit Mode action buttons stay right-aligned with concise, controlled 1-word i18n labels across all 10 locales — never artificially clamping or truncating button text.
- **Comfort-Capped Track Scaling + 5-Archetype Player:** Full-width horizontal player strips stay at a comfortable bar height (`<= 96px`) on tall displays (donating surplus height to elastic neighbors), while arbitrary user-resized widths/heights — including small, medium, and large iOS square widgets — render cleanly with proportional cover art and space-aware inline volume.

### Non-Goals
- Replacing or breaking the persisted `WorkspaceState` JSON schema (`GRID_COLS = 48`, `GRID_ROWS = 32`, `CanvasItem::Block | Group`, `CanvasResizeMode::{FollowNoOverflow, FixedScroll}`, `LayoutPresetId`). Existing saved workspaces load seamlessly without migration loss.
- Adding nested groups (groups inside groups) or freeform overlapping floating windows on the stage.
- Modifying audio engine (`rv-audio`), database (`rv-db`), AI (`rv-ai`), or unrelated plugins.

### Anti-Goals
- **No ad-hoc patches in `rv-ui`:** Do not keep drag/merge/spring physics duplicated in `crates/rv-ui/src/canvas/`.
- **No hand-rolled shadows, animations, or generic controls violating `ui-component-primitives`:** Every shadow comes from `rv_ui_kit::elevation`, every spring/duration from `rv_ui_kit::motion` / `rv_core::tokens::motion`, and every card/button/progress/tab chrome from `rv-ui-kit` / `gpui-kit`.
- **No accidental target fleeing ("soap-bar chase"):** Dragging a wide block (`32×28` or `48×4`) toward a smaller neighbor must never kick the neighbor away before the pointer arrives.

---

## 3. Architectural & Repository Constraints

1. **Crate Dependency Tiers (`AGENTS.md §2`, enforced by `xtask` Rule 1/2):**
   - Tier 0 (`rv-core`): Pure Rust domain contracts, persisted canvas schema, motion token constants, pure track/grid math helpers. Zero `gpui*` dependencies.
   - Tier 4 (`rv-ui-kit`): Depends only on `rv-core`, `rv-i18n`, and `gpui-kit`. Hosts `components::springboard`.
   - Tier 5 (`rv-plugin-api`): Adds non-breaking default method `PluginEntry::preferred_max_height_for_span`.
   - Tier 6 (`rv-plugin-player`): Updates `PlayerEntry` bounds and 5-archetype responsive layout.
   - Tier 7 (`rv-ui`): Thin adapter wiring `WorkbenchState` + `PluginRegistry` + `TabRuntime` into `rv_ui_kit::components::Springboard`; updates `TopTitlebar`, `actions.rs`, and tests.
2. **Strict Safety & Lint Discipline:** `#![forbid(unsafe_code)]`, `[lints] workspace = true`, zero `.unwrap()` / `.panic!()` / `todo!()` in production code, zero lint loosenings (Decision #32).
3. **GPUI Kit Testing & Guardrails (`AGENTS.md §4` & `scripts/guardrails.sh` Rules 1–9):**
   - `.test_support()` MUST precede `.track_focus(&handle)` on every interactive builder chain (Rule 3).
   - Every production UI module MUST remain `<= 1200` non-test lines (`xtask/src/rules/ui_drift.rs`). Split `springboard` cleanly by responsibility (`model.rs`, `solver.rs`, `intent.rs`, `state.rs`, `view.rs`).
   - Raw `px(...)` / `rems(...)` literals only in named `const` items or `rv_ui_kit::theme::metrics`; raw `Duration::from_*` only in `crates/rv-ui-kit/src/motion.rs`; raw `BoxShadow::new` only in `crates/rv-ui-kit/src/elevation.rs` (Rule 9).
   - Update `.agents/skills/ui-component-primitives/SKILL.md` AND `.claude/skills/ui-component-primitives/SKILL.md` byte-identically when adding `Springboard` to `rv-ui-kit`.
   - All springs and timers must honor `cx.reduce_motion()` (`ReducedMotion::Finish`) and work deterministically on GPUI's virtual test clock (`cx.executor().advance_clock(...)`).
4. **Workspace Hygiene:** Direct edits on current `main` branch (no git worktree, no `git commit` unless explicitly requested by user); prefix cargo commands with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`.

---

## 4. Approaches Considered

### Approach A: Adopt `gpui_kit::component::dock` (`PaneTree`)
- **How:** Replace the modular grid with `gpui-kit`'s built-in IDE binary-split + tabbed dock tree.
- **Tradeoffs:** Provides built-in split dividers and tab dragging, **but** forces a rigid binary split tree (no free grid spans, no empty grid slots, no multi-column bento layouts like `AcousticMastering`, no iOS-style widget sizing/dodge). Rejects the user's explicit iOS Home Screen / customizable widget mental model.

### Approach B: Adopt `gpui_kit::component::grid_layout` Directly in `rv-ui`
- **How:** Mount `gpui_kit::component::grid_layout` directly in `CanvasStageView` and bolt tab groups and merge gestures on top.
- **Tradeoffs:** Comes with `Transition`-animated `(left, top, width, height)` frames and basic drag/resize compaction, **but** only models flat single-item areas (zero concept of Tab Groups, tab tear-off, dwell-to-merge, or `0ms` tab-bar merge), only supports SE-corner resize (missing 8-direction edges), assumes fixed-height scrolling rows (no `FollowNoOverflow` DAG min-floor / comfort-cap elastic tracks), and has no pointer+heading composite arbitration. Bolting groups and merge on top from `rv-ui` would leak hand-rolled interaction chrome back into business code, violating Decision #4.

### Approach C (Chosen): Production-Grade `rv_ui_kit::components::springboard` Built on `gpui-kit` Primitives
- **How:** Build a clean, domain-agnostic Layer-2 `Springboard` component inside `crates/rv-ui-kit/src/components/springboard/` using `gpui-kit` + `rv-ui-kit` primitives (`SurfaceCard`, `MonoButton`, `MonoProgress`, `StatusBadge`, `strip_tab`, `strip_tab_overlay_close`, `rv_ui_kit::motion::sample_spring`, `rv_ui_kit::elevation::elevation_shadows`), then consume it from `crates/rv-ui/src/canvas/` as a thin adapter.
- **Why Chosen:** Preserves 100% of our existing `48×32` / `192×128` persisted schema and dual scaling modes (`FollowNoOverflow` + `FixedScroll`), satisfies Decision #4 by encapsulating all Springboard chrome and physics inside `rv-ui-kit`, delivers authentic iOS spring dodge + composite pointer/heading/collision arbitration + `0px`-shift Edit Mode, and aligns seamlessly with our symmetric header and 5-archetype player redesign. Explicitly approved by the user after hands-on testing of interactive prototypes v1–v4.

---

## 5. Detailed Design

### Part A: `rv_ui_kit::components::springboard` (Reusable GPUI iOS Springboard Component)

#### A.1 Module Structure (`crates/rv-ui-kit/src/components/springboard/`)
```
crates/rv-ui-kit/src/components/springboard/
├── mod.rs      // Public exports & component doc (explaining why gpui-kit GridLayout/Dock cannot express it)
├── model.rs    // Generic types: SpringboardItem, SpringboardRect, TileConstraints, ScalingMode, SpringboardConfig, SpringboardEvent
├── solver.rs   // Pure zero-overlap solver: DAG track layout w/ comfort cap, dodge+nearest-valid, 8-edge resize, merge/extract/ungroup/auto-place
├── intent.rs   // Composite Pointer + Velocity Heading + Block Collision arbitration engine (pure testable state machine)
├── state.rs    // Entity<SpringboardState>: viewport, track layout, drag/resize sessions, virtual-clock async dwell/reflow ticker
└── view.rs     // Renderer: 0px-shift Tile & Group cards, spring-animated bounds, translucent lifted preview, z-50 Merge HUD, guides, keyboard nav
```
Each file stays well under the `1200`-line guardrail limit.

#### A.2 Public Data Model & Contracts (`model.rs`)
- **Zero domain coupling:** The component uses opaque `String` item IDs and tab IDs plus caller-supplied metadata/renderers:
  - `SpringboardRect`: `{ col: u16, row: u16, col_span: u16, row_span: u16 }` (conversion `From<GridRect>` / `Into<GridRect>` since `rv-ui-kit` depends on `rv-core`).
  - `SpringboardItem`:
    - `Tile { id: String, tab_id: String, rect: SpringboardRect }`
    - `Group { id: String, tab_ids: Vec<String>, active_tab_id: String, rect: SpringboardRect }`
  - `TileConstraints`:
    - `min_width_px: i32`
    - `min_height_px: i32`
    - `preferred_max_height_px: Option<i32>` (optional comfort ceiling in `FollowNoOverflow` mode)
  - `SpringboardTabView`:
    - `id: String`
    - `title: SharedString`
    - `default_span: (u16, u16)`
    - `body: Option<AnyView>`
  - `SpringboardConfig`:
    - `cols: u16`, `rows: u16`, `max_scroll_cols: u16`, `max_scroll_rows: u16`
    - `gap_px: i32`, `padding_px: i32`, `group_header_height_px: i32`
    - `scaling_mode: CanvasResizeMode` (`FollowNoOverflow` | `FixedScroll`)
    - `merge_dwell_ms: u64` (default from `rv_core::DELAY_SPRINGBOARD_MERGE_DWELL_MS = 180`)
    - `reflow_debounce_ms: u64` (default from `rv_core::DELAY_SPRINGBOARD_REFLOW_MS = 110`)
    - `edge_strip_max_px: f32` (`22.0`)
    - `edge_strip_ratio: f32` (`0.17`)
    - `rtl: bool`
    - `editing: bool`
  - `SpringboardCopy`: localized strings supplied by the host (no hardcoded prose in `rv-ui-kit`):
    - `block_drag_label(title)`, `block_remove_label(title)`, `group_tab_list_label`, `group_close_tab_label`, `group_ungroup_label`, `merge_charging_label(target)`, `merge_locked_label(source, target)`, `merge_instant_sublabel`, `merge_cancel_hint_sublabel`.
  - `SpringboardEvent` (emitted to host via callback):
    - `CommitItems(Vec<SpringboardItem>)` (guaranteed zero-overlap and in-bounds)
    - `ActivateTab { tab_id: String }`
    - `RequestRemoveTab { tab_id: String }`
    - `RequestUngroup { group_id: String }`
    - `SelectItem { item_id: Option<String> }`
    - `RequestExitEditMode` (Escape when no active drag/resize)
    - `StageBackgroundMouseDown { modifiers }` (lets host clear library track selection on empty background click)

#### A.3 Pure Spatial Solver (`solver.rs` + shared `rv-core` track math)
1. **1D DAG Track Layout with Comfort-Cap Height Sharing (`FollowNoOverflow`):**
   - Preserves the exact existing longest-path min-floor DP (`solve_stage_tracks` in `rv-core`) so tight items never shrink below `min_size` down to `compute_min_stage_pixels`.
   - Adds a **Comfort-Cap Elastic Sharing pass** on the vertical axis when `avail_h > min_h`:
     - Partition rows `0..rows` into contiguous independent horizontal bands (cuts at row indices `r` where no item strictly crosses `r`, i.e., no item has `item.row < r < item.bottom()`).
     - For any band `[r0..r1)` where **every** item touching that band declares `preferred_max_height_px = Some(cap)` AND at least one other band in `0..rows` is uncapped:
       - Compute the band's uniform height `u_h` and its effective cap `band_cap = max(cap_i for i in band)` (always clamped `>= band_min_h`).
       - If `u_h > band_cap`, cap that band's allocated height to `band_cap` and redistribute the surplus `(u_h - band_cap)` proportionally across all uncapped bands according to their row counts (re-solving their internal prefixes with the enlarged available height).
     - **Result:** In `ClassicWorkbench` (`library [0..28]`, `lyrics+chat [0..28]`, `player [28..32]`), rows `0..28` and `28..32` form two clean bands. At `1600×1080` (`stage_h = 1040`), `player` stays at a crisp `96px` bar height while `library` and `lyrics+chat` receive the extra `~34px`! If the user places `spectrum` (uncapped) next to `player` in rows `28..32`, or resizes `player` taller than `6` rows (`preferred_max_height_px = None`), the band automatically behaves elastically without capping.
2. **Zero-Overlap Dodge with Nearest-Valid-Slot Fallback:**
   - First runs exact zero-overlap dodge (`solve_dodge_at`) from `rest_items` at `(desired_col, desired_row)`.
   - If exact `(desired_col, desired_row)` is geometrically infeasible (e.g., dragging a `48×4` full-width player to row `10` over `32×28` + `16×28` blocks on a `32`-row board), falls back to **`solve_nearest_valid`**: scans candidate `(col, row)` positions in increasing weighted Euclidean distance `hypot(col - desired_col, (row - desired_row) * 1.15)` (stepping cleanly along grid seams & existing item boundaries first for `O(N)` speed on `48×32`, then bounded local neighborhood scan so worst-case work is strictly bounded per Decision #15) and returns the closest zero-overlap solution (e.g., row `0`, pushing `library` + `lyrics` cleanly to rows `4..32`).
   - **Hard Invariant:** Every solver function (`solve_dodge_at`, `solve_nearest_valid`, `solve_resize`, `auto_place`, `merge_items`, `extract_tab`, `ungroup_item`) verifies `has_no_overlaps_and_in_bounds` before returning `Some(...)`.

#### A.4 Composite Intent Arbitration Engine (`intent.rs`)
Validated end-to-end in `ios-springboard-design-lab-v4.html`. Pure deterministic state machine taking `(pointer_px, timestamp, current_visual_rects, start_snapshot, config)`:

1. **Smoothed Pointer Velocity & Stationary Decay:**
   - Exponential moving average on pointer move: `v = 0.45 * v_prev + 0.55 * (delta_px / dt)`.
   - On every tick (`~16ms`) when `now - last_move > 35ms`, decays `v *= exp(-dt * 18.0)` (clamped to `0` below `5 px/s`). This ensures stopping the cursor immediately releases velocity-based guards even with no further mouse-move events.
2. **Current-Frame Visual Hit-Testing (NOT stale `start_snapshot`):**
   - For every item `other != active_id`, computes its **current spring-animated pixel rect** `B = (x, y, w, h)` and partitions `B` into 3 zones:
     - **`TabBar`** (only when `other` is `Group`): top strip of height `min(group_header_height_px, h * 0.35)`.
     - **`MergeCore`**: interior inset from each non-tabbar edge by `min(dim * 0.17, 22.0)` px (minimum `12×12` core). Capping the outer edge rim at `22px` guarantees wide blocks like `32×28` Library never create a huge `100px+` moat.
     - **`EdgeStrip`**: remaining outer `<= 22px` rim around `MergeCore`.
3. **Arbitration Priority Ladder:**
   - **Priority 1 — `TabBar` hit (`Group`):** Check `merge_items` feasibility up front *(Design call — builder check)*. If feasible: cancel pending reflow and lock merge immediately (`dwell_progress = 1.0`, `instant = true`, `0ms` dwell); target stays frozen. If geometrically infeasible (e.g., merging a tall block into a thin strip whose neighbors cannot yield), skip merge and fall through to Priority 4 reflow/swap.
   - **Priority 2 — `MergeCore` hit:** Check `merge_items` feasibility up front *(Design call — builder check)*. If feasible: cancel pending reflow, keep target frozen (never modifies `preview_items`), and advance `dwell_progress = clamp((now - dwell_start) / merge_dwell_ms, 0..=1)`, setting `merge_target_id = Some(other.id)` at `1.0`. If infeasible: never charge a dead merge progress bar — fall straight through to Priority 4 reflow/swap.
   - **Priority 3 — `EdgeStrip` hit while moving inward:** If `is_heading_toward(ptr, v, other.rect, min_dot = 0.30, max_dist = 600.0)` (`speed >= 45 px/s`), hold steady so crossing the `<= 22px` outer strip toward the center never kicks the target away.
   - **Priority 4 — Footprint Reflow (and Lazy Carve for `TearOffTab`) with Heading Guard & Debounce:**
     - Clear `dwell` and `merge_target_id`.
     - For `MoveItem`: compute desired `(target_col, target_row)` from block top-left delta and compute `candidate = solve_nearest_valid(...)`.
     - For `TearOffTab` *(Design call — builder check)*: keep `rest_items` completely un-carved during Priorities 1–3 so dragging a tab out of a Group on a 100%-packed canvas (such as `ClassicWorkbench`) never shrinks/displaces merge targets under the pointer. Only here in Priority 4: first try inserting the torn-off tile into free cells via `solve_nearest_valid`; if the canvas is 100%-packed, lazily carve space by splitting the **source Group** along its longer axis (keeping both halves `>= min_size`, falling back to carving the global largest-slack tile via `auto_place`), then run `solve_nearest_valid` toward the pointer. If no valid carve satisfies all min-size floors, keep `preview_items = rest_items` and cleanly snap the tab back into its source Group on release.
     - Find all `displaced` neighbors whose grid rect differs from current `preview_items`.
     - **Heading Guard:** If pointer is outside all items and `speed > 50 px/s`, and any `nb` in `displaced` satisfies `is_heading_toward(ptr, v, nb.visual_rect, min_dot = 0.58, max_dist = 420.0)`, **defer reflow** (cancel `pending_reflow`). This completely eliminates the "soap-bar chase" bug when dragging `32×28` Library toward `16×28` Lyrics!
     - **Commit Debounce:** If `displaced.is_empty()` (moving into empty space), commit `preview_items = candidate` immediately (`0ms`). Otherwise commit after `candidate` remains stable for `reflow_debounce_ms` (`110ms`).
4. **Virtual-Clock Async Ticker (`state.rs`):**
   - When an active move or tab-tear drag is running, `SpringboardState` spawns a single cancellable GPUI foreground task (`cx.spawn` using `cx.background_executor().timer(rv_ui_kit::motion::dur_springboard_tick())`) that ticks `evaluate_intent(now)` and calls `cx.notify()` whenever dwell progress, merge lock, velocity decay, or reflow commit changes.
   - Dropped automatically when drag ends or cancels. Works 100% deterministically in `#[gpui_kit::test]` via `cx.executor().advance_clock(...)`.

#### A.5 Spring Physics & Visual Layering (`view.rs`)
1. **Damped-Spring Motion (`rv_ui_kit::motion`):**
   - Every non-dragged item's rendered pixel frame `(x, y, w, h)` is animated via `rv_ui_kit::motion::sample_spring` with `motion::spring_panel()`, keyed by `(item.id, axis)` (4 keyed springs per item: `x`, `y`, `w`, `h`).
   - While a drag is active, the dragged item tracks the pointer smoothly with zero spring lag (`start_box + delta` for `MoveItem`, or compact pointer-centered ghost for `TearOffTab`); on pointer release, it springs from its lifted release rect into its committed landing cell!
   - When `cx.reduce_motion()` is `true`, `sample_spring` snaps immediately to target bounds (`ReducedMotion::Finish`).
   - Current sampled `(x, y, w, h)` for every item is stored back into `SpringboardState::visual_rects` on each frame so `intent.rs` always hit-tests exact on-screen spring positions.
2. **Zero-Layout-Shift & Unified Layout-Layer Shield in Edit Mode (`0.0px` Content Shift):**
   - **Architectural Ownership (User Decision):** Layout Edit Mode is a unified layout-layer mode owned by `Springboard`, not a per-plugin state. While `editing == true`, **every tile's body is shielded from direct interaction** (clicks, scrolls, sliders, context menus inside tile content are intercepted by the `occlude()` full-body grab overlay so the entire block behaves as a draggable layout unit, matching iOS Home Screen wiggle mode). Direct interaction resumes immediately when exiting Edit Mode (`完成` or `Esc`).
   - **Standalone `Tile`:**
     - Normal Mode & Edit Mode render the exact same `.size_full().overflow_hidden()` body container.
     - In Edit Mode ONLY, an `absolute inset_0` `.occlude()` overlay mounts on top of the body:
       - Subtle translucent grab surface (`bg(theme.bg_canvas.opacity(0.08))`, `cursor_grab`) wired to `start_item_drag`, blocking all pointer/scroll events from reaching the plugin body underneath.
       - Top-start floating pill (`SurfaceCard::subtle` with `GripVertical` icon + localized title, pass-through drag).
       - Top-end floating pill (`StatusBadge` showing `{col_span}×{row_span}` + `MonoButton::icon_only` `X` to remove block).
       - 8 edge/corner resize handles (`N/S/E/W/NW/NE/SW/SE`) inset along the tile perimeter (exact existing handle IDs `canvas-resize-{id}-{dir}`).
   - **Tab `Group`:**
     - Keeps constant `34px` (`GROUP_HEADER_HEIGHT_PX`) `tab_strip_bar` in both Normal and Edit modes.
     - In Edit Mode, each tab chip uses **`strip_tab_overlay_close`** (hover/focus overlaid `×` with zero flex-width change!) instead of appending an inline `×` child.
     - Pressing & dragging any tab chip `>= 8px` starts **`TearOffTab`** (allowing single-tab direct merge into another Tile/Group OR lazy-carved standalone placement, auto-collapsing a 1-tab Group back to a standalone `Tile`).
     - Trailing group header space shows drag grip area (`canvas-drag-{id}`), `{w}×{h}` `StatusBadge`, and a single `Ungroup` icon button (`canvas-ungroup-{id}`) — **zero duplicate `×` buttons**.
     - Body area in Edit Mode mounts the same `absolute inset_0` `.occlude()` grab overlay (below the `34px` tab bar) so dragging a Group works from either the header drag region OR anywhere on the body, while shielding tile content uniformly.
3. **Z-Order Layering During Drag (Zero Occlusion):**
   - Layer 1 (`z` base): Grid guide lines (Edit Mode only).
   - Layer 2: Dashed landing drop-slot (`canvas-drop-slot`, shown whenever not merge-charging/locked).
   - Layer 3: Resting/dodging tiles & groups (spring-animated). Target tile gets accent border + subtle breathing highlight while merge-charging/locked.
   - Layer 4: Lifted dragged tile (`SurfaceCard::stage` + `elevation_shadows(ElevationLevel::Popover)` + `opacity(0.75)` during move, dropping to `opacity(0.50)` when merge-hovering/locked so target underneath stays clearly visible).
   - Layer 5 (**Topmost Merge HUD**): Dedicated overlay anchored to the merge target's visual center showing `SurfaceCard::floating_pill` / `SurfaceCard::elevated` with:
     - While charging (`0% < p < 100%`): target title + `MonoProgress` bar (`0..100%`).
     - Once locked (`p == 100%`): accent-filled confirmation pill (`✓ 松手将「A」并入「B」`) + sub-hint (`Tab 栏瞬时合并` or `移至边缘改为互换`).
   - Layer 6: Pointer-capture interaction shield (`occlude`) routing `mouse_move` and `mouse_up` cleanly even over nested views.

#### A.6 Motion Tokens (`crates/rv-core/src/tokens/motion.rs` & `crates/rv-ui-kit/src/motion.rs`)
Add named constants to `rv-core`:
- `pub const DELAY_SPRINGBOARD_MERGE_DWELL_MS: u64 = 180;`
- `pub const DELAY_SPRINGBOARD_REFLOW_MS: u64 = 110;`
- `pub const INTERVAL_SPRINGBOARD_TICK_MS: u64 = 16;`

Project via `pub const fn` helpers in `crates/rv-ui-kit/src/motion.rs` (Rule 9 compliant):
- `dur_springboard_merge_dwell()`
- `dur_springboard_reflow_debounce()`
- `dur_springboard_tick()`

#### A.7 Skill Documentation Sync
Document `Springboard` in `.agents/skills/ui-component-primitives/SKILL.md` and copy byte-identically to `.claude/skills/ui-component-primitives/SKILL.md`, explaining:
- When to use `Springboard` vs `gpui-kit` `GridLayout` / `Dock`.
- Why `gpui-kit 0.13.0` `GridLayout` (flat single-item areas, no groups/merge, SE-only resize, no elastic DAG tracks) and `Dock` (binary split tree only) cannot serve the iOS Springboard workbench.

---

### Part B: `rv-plugin-api` Comfort Cap & Thin `rv-ui` Canvas Integration

1. **`crates/rv-plugin-api/src/lib.rs`:**
   - Add default method on `PluginEntry`:
     ```rust
     /// Optional preferred maximum pixel height for a given canvas `(col_span, row_span)`.
     /// Applied in `FollowNoOverflow` mode when every item in an independent row band
     /// specifies a cap, donating surplus height to elastic sibling bands.
     fn preferred_max_height_for_span(&self, _span: (u16, u16)) -> Option<Pixels> {
         None
     }
     ```
2. **`crates/rv-ui/src/canvas/` Thin Adapter:**
   - `CanvasLayoutSlice` wraps/delegates layout & drag state to `Entity<SpringboardState>` while keeping `pane_sizes`, `FollowNoOverflow` window-floor enforcement (`compute_clamped_window_target`), and `TabRuntime` mounted view lookup.
   - `CanvasStageView` mounts `Springboard`, passes projected `SpringboardItem`s + `SpringboardTabView`s + `TileConstraints` (`min_size_for_span` + `preferred_max_height_for_span`), and routes `SpringboardEvent`s to `WorkbenchState` (`commit_canvas_items`, `activate_canvas_tab`, `request_remove_canvas_tab`, `ungroup_canvas_group`, `set_editing_layout(false)`).
   - **Normal-Mode Block Launch Stays in Normal Mode (User Decision):** Remove the automatic `editing_layout = true` flip inside `WorkbenchState::open_canvas_block` (`crates/rv-ui/src/state/canvas_workspace.rs:610-614`). Because Edit Mode globally shields all tile content, opening an unmounted module from Normal Mode (clicking `#titlebar-transcode-pill`, running `OpenPlugin`, track context menu actions, or launching a plugin from Command Center) auto-places the new block cleanly and **remains in Normal Mode** so the user can interact with it immediately. Edit Mode is entered only via explicit **View → Edit Layout**, Command Center `"编辑布局"`, or the Blank-canvas CTA. Update `unmounted_canvas_block_enters_edit_mode_while_mounted_keeps_normal_mode` in `crates/rv-ui/src/tests.rs` accordingly.
   - Preserves all existing `WorkspaceState` persistence, `LayoutPresetId` presets (`ClassicWorkbench`, `PureListening`, `AcousticMastering`, `Blank`), `PalettePopoverContent`, and Blank-canvas `EmptyState` CTA.
   - Stable element IDs preserved (`canvas-stage`, `canvas-stage-surface`, `canvas-block-{id}`, `canvas-group-{id}`, `canvas-tab-{tab_id}`, `canvas-tab-{tab_id}-close`, `canvas-drag-{id}`, `canvas-remove-{id}`, `canvas-ungroup-{id}`, `canvas-span-{id}`, `canvas-resize-{id}-{dir}`, `canvas-merge-ring-{id}`, `canvas-grid-guides`, `canvas-empty`, `canvas-empty-edit-cta`).

---

### Part C: Symmetric Top Header, Controlled Concise Copy & Menu-Only Edit Layout Entry

1. **Concise Controlled Edit-Mode Toolbar Copy Across All 10 Locales (User Decision):**
   - Header button labels are 100% first-party controlled strings — never truncate or clamp button text widths. Instead, tighten the 4 Edit Mode toolbar labels in `messages/parts/shell.*.json` across all 10 locales to crisp 1-word action verbs (retaining full explanatory sentences in `resizeMode.followDesc` / `fixedScrollDesc` and accessibility labels / tooltips):
     - `en-US`: `Add` / `Fit` (`Scroll`) / `Presets` / `Done`
     - `zh-Hans`: `添加` / `自适应` (`滚动`) / `预设` / `完成`
     - `zh-Hant-TW` & `zh-Hant-HK`: `新增` (`加入`) / `自適應` (`捲動`) / `預設` / `完成`
     - `ja`, `ko`, `fr`, `de`, `es`, `ru`, `ar`: matching concise 1-word verbs (keeping the 4-button Edit Mode cluster `<= ~265px` at default `16px` rem across every locale, instead of `480–570px`).
2. **Strict 3-Column Symmetric Header (`crates/rv-ui/src/layout/top_titlebar.rs`):**
   - Replace the asymmetric `[flex_1 center] [flex_shrink_0 trailing]` structure with a **true symmetric 3-column layout** centered on **`viewport_w / 2`** across every platform and direction:
     - **Outer Platform Chrome Counterweighting:** On macOS (both LTR and RTL `ar`, where native traffic lights stay on physical-left `84px`) and on Linux CSD (`client_caption_controls` `105px` on physical-right), apply symmetric edge padding / invisible counterweight spacer on the opposite physical edge so the inner 3-column bar is itself centered on `viewport_w / 2` (and never overlaps traffic lights or window caption buttons!).
     - **Left Wing (`#titlebar-leading`):** `.flex_1().min_w_0().h_full().window_control_area(WindowControlArea::Drag)` (clicking empty drag space still clears track selection).
     - **Center Slot (`#titlebar-center`):** hosts `command_trigger` (`⌘K` box) with `.w(SEARCH_MAX_W).max_w(SEARCH_MAX_W).min_w(SEARCH_MIN_W).flex_shrink(1.)`.
       - Because `#titlebar-leading` and `#titlebar-trailing` are symmetric `flex_1 min_w_0` wings, `#titlebar-center` stays **geometrically centered (`|center_x - viewport_w / 2| <= 1.5px`)** in BOTH Normal Mode and Edit Mode whenever `viewport_w >= 2 * wing_content_w + SEARCH_MIN_W`!
       - On standard & wide windows (`>= ~1060px` at default rem, including `1280×820`), `⌘K` stays at full `460px` dead-center alongside all 4 full-text Edit Mode buttons.
       - On medium windows (`760..1060px`), `⌘K` smoothly flexes down from `460px` toward `260px` while BOTH keeping all 4 labeled buttons completely unclipped AND keeping `⌘K` dead-center!
     - **Right Wing (`#titlebar-trailing`):** `.flex_1().min_w_0().h_full().flex_row_dir(cx).items_center().justify_flex_end().gap_1p5()`:
       - Leading internal `.flex_1().min_w_0().h_full().window_control_area(WindowControlArea::Drag)` spacer so empty space between `⌘K` and trailing buttons remains window-draggable.
       - **Normal Mode:** renders ONLY the active transcode progress pill (`titlebar-transcode-pill`) when a transcode job is running. **Removes `"编辑布局"` (`titlebar-edit-layout`) button completely!**
       - **Edit Mode:** renders the 4 concise labeled buttons (`titlebar-add-block`, `titlebar-resize-mode`, `titlebar-presets`, `titlebar-finish-editing`) right-aligned with `flex_shrink_0()` (never truncating labels). Only below the extreme narrow threshold (`< COMPACT_EDIT_WIDTH_THRESHOLD = 760px`, or when viewport cannot even accommodate `SEARCH_MIN_W + 2 * labeled_wings`) do they switch to compact icon-only `Xs` buttons with tooltips so controls remain reachable without clipping.
3. **Application Menu & Shortcut Removal (`rv-i18n` & `rv-ui`):**
   - `crates/rv-i18n/src/menu_template.rs`: Keep `MenuTemplateEntry::Checkbox { action: MenuAction::ViewToggleEditLayout, label: copy.edit_layout, accelerator: None, checked: state.editing_layout, enabled: workbench_enabled }` — change `accelerator` from `Some("CmdOrCtrl+Shift+L")` to **`None`**.
   - `crates/rv-ui/src/actions.rs`: Remove `KeyBinding::new("cmd-shift-l", ViewToggleEditLayout, None)` and `KeyBinding::new("ctrl-shift-l", ViewToggleEditLayout, None)`. Keep `ViewToggleEditLayout` action definition & handler so native macOS View menu, Linux/Windows in-window View menu, and Command Center (`⌘K` → `>`) all invoke it with synchronized checkbox state.
4. **Test Harness Updates:**
   - Update tests in `crates/rv-ui/tests/plugins/*.rs`, `crates/rv-ui/tests/rendering.rs`, `crates/rv-ui/src/tests.rs`, and `crates/rv-i18n/src/menu_template.rs` that previously clicked `"titlebar-edit-layout"` or asserted `"CmdOrCtrl+Shift+L"` / `"cmd-shift-l"` to instead:
     - Assert `"titlebar-edit-layout"` is **absent** in Normal Mode.
     - Assert `ViewToggleEditLayout` menu item has `accelerator == None` and `checked` mirrors `editing_layout`.
     - Enter Edit Mode in plugin/rendering tests via `ViewToggleEditLayout` menu action / `state.set_editing_layout(true, cx)`.
     - Add explicit geometric regression test asserting `|command_center_mid_x - viewport_w / 2.0| <= 1.5` in BOTH Normal Mode and Edit Mode at `1280×820` and `960×820` across LTR (`en-US`, `zh-Hans`, `ru`) and RTL (`ar`)!

---

### Part D: `rv-plugin-player` 5-Archetype Continuous Responsive Matrix

#### D.1 Entry Constraints (`crates/plugins/player/src/lib.rs`)
- `min_size_for_span((col_span, row_span))`:
  - Horizontal bar span (`row_span <= 6 || col_span >= row_span * 2`): `320 × 56` px.
  - Square widget span (`row_span > 6 && col_span < row_span * 2 && row_span <= 14`): **`200 × 180` px** (lets users freely size small `200×180` / `220×220` iOS square widgets!).
  - Tall vertical card span (`row_span > 14 && col_span < row_span * 2`): `200 × 240` px.
- `preferred_max_height_for_span((col_span, row_span))` *(Design call — builder check)*:
  - For horizontal bar/banner spans (`col_span >= row_span * 2`), uses a **monotonic per-row comfort cap** so resizing taller never stalls in a dead zone or suffers a cliff jump:
    - `row_span <= 4` → `Some(px(96.0))` (keeps default `48×4` Classic/Mastering bar crisp at `<= 96px` on 1080p/1440p/4K)
    - `row_span == 5` → `Some(px(128.0))`
    - `row_span == 6` → `Some(px(160.0))`
    - `row_span == 7` → `Some(px(196.0))`
    - `row_span >= 8` → `None` (fully uncapped)
  - Returns `None` for all non-banner spans (`col_span < row_span * 2`), giving users unrestricted freedom to stretch into `LandscapeSplit`, `SquareWidget`, or `VerticalCard`.
  - At `1280×820` (`~24.3px/row`), uniform heights (`92/117/141/165px`) are already below these caps (100% uniform); at `1600×1080`, resizing `4 -> 5 -> 6 -> 7 -> 8` rows grows smoothly (`96 -> 128 -> 160 -> 196 -> 252px`), reaching every bar & split archetype smoothly!

#### D.2 Gap-Free 5-Archetype 2D Phase Partition (`crates/plugins/player/src/layout.rs`)

Given measured inner pane `(W, H)` and `rem_size`:

| Priority | Archetype (`PlayerArchetype`) | Geometric Condition | Key Layout Rules |
| :--- | :--- | :--- | :--- |
| 1 | **`Bar { two_row_center: false }`** (`SlimBar`) | `H < 72` OR (`H < 124 && W < 420`) | Single-row compact bar; cover `(H - 16).clamp(32, 40)`. |
| 2 | **`Bar { two_row_center: true }`** (`WideBar`) | (`72 <= H < 124 && W >= 420`) **OR** wide banner (`124 <= H < 200 && W >= 720 && W >= H * 4.0`) | Symmetric 3-column bar (`W >= 720`): centered `240..=440px` transport+progress, cover `(H - 22).clamp(40, 64)` (capped so wide banners never bloat cover), budget-aware audio spec pills + inline volume. |
| 3 | **`LandscapeSplit`** *(Design call — builder check: ceiling raised to `320`)* | `124 <= H < 320 && W >= 360 && W >= H * 1.45` (and not `WideBar`) | **Centered stage cap** (`max_w = 760px` outer stage, `max_w = 520px` right deck) so progress bar never stretches edge-to-edge on wide screens. **2D Volume placement (`VolumePlacement`)**: `BottomInline` when `H >= 212`; **`HeaderInline`** (`Mute` + `68..84px` slider at trailing end of header row) when `H < 212 && right_deck_w >= 320.0`; `Popover` only when `H < 212 && right_deck_w < 320.0`. Raising ceiling from `280` to `320` ensures wide landscape cards (`760×290`, `1280×290`) never dip into `SquareWidget` before `VerticalCard`. |
| 4 | **`SquareWidget`** (replaces & subsumes `CompactCard`) | `124 <= H < 320` AND NOT matched by `WideBar`/`LandscapeSplit` (covers iOS Small `200×180`, Medium `260×260`, Large `300×300` squares AND narrow compact `200×150` cards, except tall narrow `H >= 220 && W < H * 0.72` which goes to `VerticalCard`) | Top row: proportional fluid square cover `(min(W, H) * 0.30).clamp(48.0, 96.0)` + track title/artist/album (+ compact spec badge row when `W >= 260 && H >= 240`) + header-end volume popover trigger (only when `H < 230`). Middle: progress bar (inline or stacked by width). Bottom: centered 5-button transport + dedicated centered inline volume slider (`max_w = 200px`) when `H >= 230`. Outer deck centered with `max_w = 420px`. |
| 5 | **`VerticalCard`** | `H >= 320` OR (`H >= 220 && W < H * 0.72`) | Uncapped fluid hero cover centered above metadata, progress, transport, and inline volume (`DECK_MAX_W = 420px`). |

Notice:
- Every `(W > 0, H > 0)` point maps to exactly one archetype — **0 gaps, 0 overlaps**.
- `1600×130` (`W/H = 12.3`) hits `WideBar` (NOT `LandscapeSplit`!), keeping the crisp 3-column player bar with inline volume even if a user manually stretches a wide banner slightly above `124px`.
- `700×170` (`W/H = 4.1`, `W < 720`) or `700×190` (`W/H = 3.7`) hits `LandscapeSplit` with `HeaderInline` volume (NOT collapsed to a popover icon!) and a centered `<= 760px` stage.
- `210×200`, `260×260`, and `300×300` hit `SquareWidget` with a bold `60–90px` square cover alongside metadata (NOT squashed to `40px`!).
- `380×380` (`H >= 320`) hits `VerticalCard` where `380px` height gives plenty of room for a large centered hero cover (`~130px+`).

---

## 6. Verification & Acceptance Criteria

Every criterion must pass before completion:

1. **Pure Solver & Intent Unit Tests (`rv-core` & `rv-ui-kit`):**
   - Zero-overlap & in-bounds property verification across dodge, nearest-valid fallback (specifically testing `48×4` over `32×28` + `16×28` on `48×32`), 8-edge resize, merge, extract, ungroup, and auto-place.
   - Comfort-cap track test: `ClassicWorkbench` at `1600×1080` allocates `<= 96px` to the `4`-row player band and donates surplus height to `library` + `lyrics`; resizing player across `4 → 5 → 6 → 7 → 8` rows grows monotonically (`96 → 128 → 160 → 196 → uncapped`) with zero dead zone; adding an uncapped sibling in rows `28..32` lifts the cap cleanly.
   - Composite intent state-machine tests:
     - Heading Guard test: dragging `32×28` Library rightward toward `16×28` Lyrics does NOT prematurely displace Lyrics while velocity aims into Lyrics.
     - `0ms` Tab Bar instant merge test.
     - `180ms` Merge Core dwell test (virtual clock: `< 180ms` charges without locking; `>= 180ms` locks merge; moving to outer `22px` edge cancels merge and triggers reflow after `110ms`).
     - Infeasible merge fallthrough test: dragging tall `library` onto thin `4`-row `player` skips merge dwell and falls through to Priority 4 reflow/swap.
     - Single-tab tear-off on 100%-packed `ClassicWorkbench`: dragging `chat` onto `library` merges cleanly without shrinking `library` beforehand; dragging `chat` to an edge lazily carves space cleanly and collapses source group to a standalone Tile.
2. **GPUI Component & Integration Tests (`rv-ui-kit`, `rv-plugin-player`, `rv-ui`):**
   - **0px Edit-Mode Layout Shift & Unified Shield test:** Measure pixel bounds of `library` body, `player` body, and `lyrics` Group tab widths before and after entering Edit Mode → assert delta `== 0.0px`; assert clicks/interactions inside tile bodies are shielded while Edit Mode is active; assert opening an unmounted canvas block from Normal Mode places it cleanly and stays in Normal Mode.
   - **Header Symmetry & Menu Entry test:** Assert `|command_center_mid_x - viewport_w / 2.0| <= 1.5px` in both Normal and Edit modes at `1280×820` and `960×820` across `en-US`, `zh-Hans`, `ru`, and RTL `ar` with unclipped button labels; assert `titlebar-edit-layout` does not exist in Normal Mode; assert `ViewToggleEditLayout` menu checkbox has `accelerator: None` and toggles Edit Mode cleanly.
   - **5-Archetype Player Matrix tests:** Verify layout classification, non-overlap, non-clipping, and inline volume behavior across `SlimBar` (`480×56`), `WideBar` (`1280×88` and `1600×130`), `LandscapeSplit` (`700×170`, `1100×200`, `700×240`, `760×290`), `SquareWidget` (`210×200`, `260×260`, `300×300`), and `VerticalCard` (`240×340`, `380×380`), across `en-US`, `zh-Hans`, and RTL `ar`.
   - **Reduced Motion test:** Verify `cx.set_reduce_motion(true)` snaps springboard tile moves immediately with zero animated lag.
3. **Offscreen Rendering & Guardrails:**
   - `bash scripts/guardrails.sh --selftest` (0 violations, skill mirror byte-identical, all files `<= 1200` non-test lines).
   - `bash scripts/guardrails.sh --lint` (all 5 Clippy configurations + `cargo machete`).
   - `cargo test -p rv-ui --features test-support --test plugins` & `--test rendering` (Metal offscreen pixel tests).

---

## 7. Left to the Builder

The implementation plan and engineer are free to decide:
- Exact internal helper module splits inside `springboard/` (e.g., splitting `view.rs` into `view.rs` + `tile_chrome.rs` + `hud.rs` if approaching `600+` lines) as long as the public `Springboard` API boundary stays clean and every file remains well under `1200` non-test lines.
- Exact wording of new i18n keys (`shell.layout.mergeCharging`, `shell.layout.mergeLocked`, `shell.layout.mergeInstantHint`, `shell.layout.mergeCancelHint`) across the 10 locales in `messages/parts/shell.*.json` (keeping concise idiomatic copy matching existing `shell.layout.*` tone).
- Internal spring damping/stiffness reuse (`motion::spring_panel()` vs adding a dedicated `SPRING_SPRINGBOARD` token in `rv_core::tokens::motion` if tuning feels crisper during live verification).
- Exact local-search candidate ordering inside `solve_nearest_valid` so long as it is deterministic, `O(bounded)` on `48×32`, and satisfies the zero-overlap hard invariant.
