# iOS Springboard Modular Grid, Header Symmetry & 5-Archetype Player Implementation Plan

> **For agentic workers:** User-specified execution method: **Coordinator (`Antigravity`)** dispatches strictly file-disjoint tasks in waves directly in the current directory on `main` (NO extra branch, NO `git worktree`, NO `git commit`) to parallel **`claude -p --model sonnet --effort max --permission-mode acceptEdits`** workers, reviews every diff, runs targeted and full gates (`guardrails.sh --selftest`, `--lint`, `nextest`, `plugins`, `rendering`), and fixes integration gaps between waves. Destructive clean refactors are authorized where legacy compatibility adds bloat. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a production-grade, domain-agnostic iOS Springboard component (`rv_ui_kit::components::springboard`), migrate `rv-ui` canvas onto it with `0px`-shift unified-shield Edit Mode and comfort-capped tracks, symmetrize `TopTitlebar` with concise controlled copy and menu-only Edit Layout entry (no shortcut), and upgrade `rv-plugin-player` to a gap-free 5-archetype responsive matrix with first-class iOS square widgets.

**Architecture:** Tier 0 (`rv-core`) holds pure motion timing constants, `ItemSizeBounds`, monotonic comfort-cap DAG track math, and nearest-valid dodge fallback. Tier 4 (`rv-ui-kit`) owns the complete domain-agnostic `Springboard` primitive (pure solver, composite pointer+heading+collision intent state machine, virtual-clock async dwell/reflow ticker, damped-spring frame renderer, translucent lifted preview, and top-layer Merge HUD). Tier 5 (`rv-plugin-api`) adds `PluginEntry::preferred_max_height_for_span`. Tier 6 (`rv-plugin-player`) implements the 5-archetype responsive layout (`SlimBar`, `WideBar`, `LandscapeSplit`, `SquareWidget`, `VerticalCard`). Tier 7 (`rv-ui`) shrinks `canvas/` into a thin adapter and upgrades `TopTitlebar` + `actions.rs` + tests.

**Tech Stack:** Rust edition 2024 (`resolver = "3"`), `gpui-kit 0.13.0` (`gpui-fast 0.1.22` default + `gpui-pre` legacy backend), `rv-core`, `rv-i18n`, `rv-ui-kit`, `rv-plugin-api`, `rv-plugin-player`, `rv-ui`, `cargo-nextest`, `xtask` guardrails (Rules 1–9), Metal offscreen rendering probes.

**Spec:** `docs/superpowers/specs/2026-12-10-ios-springboard-redesign-design.md`

---

## Global Constraints

- **Crate Tier DAG (`AGENTS.md §2`):** `rv-core` (Tier 0, zero GPUI deps) → `rv-i18n` (Tier 1) → `rv-ui-kit` (Tier 4, zero `rv-app`/`rv-plugin-api`/`rv-ui` deps) → `rv-plugin-api` (Tier 5) → `rv-plugin-player` (Tier 6) → `rv-ui` (Tier 7).
- **Safety & Lints:** `#![forbid(unsafe_code)]` everywhere outside `rv-taglib`; `[lints] workspace = true`; zero `.unwrap()` / `.panic!()` / `todo!()` in production code; zero lint loosenings.
- **Guardrail Rules 1–9:**
  - Rule 3: `.test_support()` MUST precede `.track_focus(&handle)` on every builder chain.
  - Rule 5 & 9: Raw `px(...)`/`rems(...)` literals only in named `const` items or `rv_ui_kit::theme::metrics`; raw `Duration::from_*` only in `crates/rv-ui-kit/src/motion.rs`; raw `BoxShadow::new` only in `crates/rv-ui-kit/src/elevation.rs`; `Role::TabList`/`Role::Tab` only in `rv-ui-kit`.
  - File ceiling: every production UI file `<= 1200` non-test lines.
  - Skill mirror: `.agents/skills/ui-component-primitives/SKILL.md` and `.claude/skills/ui-component-primitives/SKILL.md` MUST remain byte-identical.
- **Disk Hygiene:** Prefix every cargo command with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`.
- **Workspace Policy:** Work directly on current directory & branch; NO extra branch, NO git worktree, NO `git commit`.

---

## Review Focus

1. **RTL coordinate parity (`ar` locale):** Visual `left` is mirrored (`stage_w - raw_x - w`), so physical mouse delta `+dx` moves grid column `-d_cols`, and velocity heading vectors `(vx, vy)` must match the visual coordinate frame of `visual_rects` so Heading Guard never points backwards in RTL → pinned in Task 3 (`intent.rs` RTL test) and Task 7 (RTL header symmetry test).
2. **Mid-flight drag cancellation & stationary velocity decay:** Pressing `Escape`, resizing, or exiting Edit Mode during an active `MoveItem` or `TearOffTab` drag must cancel the async ticker with zero leaked preview state; stopping the mouse completely still must decay velocity to `0` via virtual-clock ticks so Heading Guard releases and commits reflow without requiring another pointer move → pinned in Task 3 (`state.rs` virtual-clock tests).
3. **Comfort-cap monotonic scaling & shared-band uncap:** Resizing `48×4` player on `1600×1080` across `4 → 5 → 6 → 7 → 8` rows must grow strictly monotonically (`96 → 128 → 160 → 196 → 252px`) with zero dead zone or cliff jump, and sharing rows `28..32` with an uncapped tile must lift the cap cleanly → pinned in Task 1 (`rv-core` tests) and Task 4 (`rv-plugin-player` tests).
4. **Infeasible merge fallthrough & packed-canvas `TearOffTab`:** Dragging tall `library` (`32×28`) onto `4`-row `player` (`48×4`) when `merge_items` is infeasible must skip dwell completely and fall through to reflow/swap; tearing `chat` out of `lyrics+chat` on 100%-packed `ClassicWorkbench` must keep `library` un-carved during merge targeting and lazily carve only on Priority 4 standalone placement → pinned in Task 3 (`intent.rs` + `solver.rs` tests).
5. **Multi-locale & `UiFontSize::ExtraLarge` (`20px` rem) resilience:** Concise 1-word Edit Mode buttons across `en-US`, `zh-Hans`, `ru`, and RTL `ar` must never truncate text or shove `⌘K` off-center at `1280×820` / `960×820`, and `SquareWidget` (`210×200`, `260×260`) + `LandscapeSplit` (`700×170` `HeaderInline` volume, `760×290`) must pass zero-overlap/zero-clipping audits across rem sizes → pinned in Task 4 and Task 7.

---

## Wave Plan Overview

| Wave | Parallel Tasks (Strictly Disjoint Files) | Gate After Wave |
| :--- | :--- | :--- |
| **Wave 0** | **Task 1** (`rv-core` tokens + comfort-cap & nearest-valid solver) \|\| **Task 2** (`rv-plugin-api` trait + `rv-i18n` menu & 10-locale copy) | `cargo test -p rv-core -p rv-plugin-api -p rv-i18n` + clippy |
| **Wave 1** | **Task 3** (`rv-ui-kit` `Springboard` component + `motion.rs` + Skill mirror) \|\| **Task 4** (`rv-plugin-player` 5-archetype matrix & monotonic cap) | `cargo test -p rv-ui-kit -p rv-plugin-player` + clippy + `guardrails.sh --selftest` |
| **Wave 2** | **Task 5** (`rv-ui` thin `Springboard` canvas adapter + Normal-mode block launch) \|\| **Task 6** (`rv-ui` symmetric `TopTitlebar` + remove shortcut) | `cargo check -p rv-ui --all-targets` + targeted `rv-ui` canvas/titlebar tests |
| **Wave 3** | **Task 7** (`rv-ui` unit, plugin & Metal rendering test migration + new regression suite) | Full `guardrails.sh --selftest`, `--lint`, `nextest`, `plugins`, `rendering`, relaunch live app |

---

### Task 1: `rv-core` Springboard Motion Tokens, Comfort-Cap Track Solver & Nearest-Valid Dodge *(Wave 0)*

**Files:**
- Modify: `crates/rv-core/src/tokens/motion.rs`
- Modify: `crates/rv-core/src/tokens/mod.rs` (re-exports & token tests)
- Modify: `crates/rv-core/src/canvas.rs` (re-exports)
- Modify: `crates/rv-core/src/canvas/solver.rs`
- Modify: `crates/rv-core/src/canvas/tests.rs` (or inline test module in `crates/rv-core/src/canvas/`)

**Interfaces:**
- Consumes: Existing `crates/rv-core/src/canvas.rs` (`CanvasItem`, `GridRect`, `CanvasResizeMode`, `CanvasSizePx`, `StageTrackLayout`, `TabRecord`).
- Produces:
  - In `rv_core::tokens::motion` (re-exported from `rv_core`):
    - `pub const DELAY_SPRINGBOARD_MERGE_DWELL_MS: u64 = 180;`
    - `pub const DELAY_SPRINGBOARD_REFLOW_MS: u64 = 110;`
    - `pub const INTERVAL_SPRINGBOARD_TICK_MS: u64 = 16;`
  - In `rv_core::canvas` (re-exported from `rv_core`):
    - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub struct ItemSizeBounds { pub min_w: i32, pub min_h: i32, pub preferred_max_h: Option<i32> }`
    - `pub fn solve_stage_tracks_bounded<F>(items: &[CanvasItem], tabs: &BTreeMap<String, TabRecord>, resize_mode: CanvasResizeMode, stage_px: CanvasSizePx, bounds_fn: F) -> StageTrackLayout where F: Fn(&str, (u16, u16)) -> ItemSizeBounds`
      - Existing `solve_stage_tracks` delegates to `solve_stage_tracks_bounded` with `preferred_max_h: None`.
      - On `FollowNoOverflow`, computes independent horizontal row bands (cuts `r ∈ 1..GRID_ROWS` where no item has `item.row < r && r < item.bottom()`). Any band where **every** item touching that band has `preferred_max_h = Some(cap)` (and at least one other band is uncapped) caps to `band_cap = max(cap_i).max(band_min_h)` if its uniform height exceeds `band_cap`, donating surplus height proportionally by row count to uncapped bands and re-solving each band's internal prefix DP.
    - `pub fn solve_grid_dodge_nearest<F>(rest_items: &[CanvasItem], tabs: &BTreeMap<String, TabRecord>, active_id: &str, desired_rect: GridRect, resize_mode: CanvasResizeMode, live_stage_px: CanvasSizePx, min_size_fn: F) -> Option<Vec<CanvasItem>> where F: Fn(&str, (u16, u16)) -> (i32, i32)`
      - Tries exact `solve_grid_dodge` at `desired_rect` first; if `None`, generates bounded candidate `(col, row)` positions (grid boundaries `0`, `max - span`, existing item edges `item.col`, `item.right()`, `item.row`, `item.bottom()`, plus a bounded local neighborhood around `desired_rect`), deduplicates, sorts by weighted Euclidean distance `((c - dc)^2 + ((r - dr) * 1.15)^2)`, and returns the first valid zero-overlap `solve_grid_dodge` solution (bounded work, deterministic).

- [ ] **Step 1: Add failing unit tests in `rv-core`**
  - `springboard_motion_tokens_are_positive_and_ordered` (`INTERVAL_SPRINGBOARD_TICK_MS < DELAY_SPRINGBOARD_REFLOW_MS < DELAY_SPRINGBOARD_MERGE_DWELL_MS`)
  - `comfort_cap_caps_full_width_player_band_and_donates_surplus_to_elastic_band` (`ClassicWorkbench` at `1600×1080` with player `preferred_max_h = Some(96)`: player `h <= 96.5`, library+lyrics absorb surplus, total height `== stage_h - 2*STAGE_PADDING_PX`)
  - `comfort_cap_monotonic_across_rows_4_to_8_and_lifts_when_shared_with_uncapped_sibling` (`4→96`, `5→128`, `6→160`, `7→196`, `8→uncapped` at `1600×1080`; adding uncapped tile in rows `28..32` lifts cap)
  - `solve_grid_dodge_nearest_resolves_wide_player_over_tall_blocks_without_deadlock` (`48×4` player dragged to `row=10` over `32×28` + `16×28` snaps to `row=0` and pushes tall blocks to `4..32`, zero overlaps, in bounds)
- [ ] **Step 2: Implement motion constants, `ItemSizeBounds`, `solve_stage_tracks_bounded`, and `solve_grid_dodge_nearest`**
- [ ] **Step 3: Verify**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-core --all-targets -- -D warnings`
  - Expected: All `rv-core` tests pass, 0 warnings.

---

### Task 2: `rv-plugin-api` Comfort-Cap Trait Hook, `rv-i18n` Menu Shortcut Removal & 10-Locale Concise Copy *(Wave 0 — Parallel with Task 1)*

**Files:**
- Modify: `crates/rv-plugin-api/src/lib.rs`
- Modify: `crates/rv-i18n/src/menu_template.rs`
- Modify: `crates/rv-i18n/src/lib.rs`
- Modify: `messages/parts/shell.{en-US,zh-Hans,zh-Hant-TW,zh-Hant-HK,ja,ko,fr,es,ru,ar}.json`

**Interfaces:**
- Consumes: None.
- Produces:
  - `PluginEntry::preferred_max_height_for_span(&self, _span: (u16, u16)) -> Option<Pixels>` (default returns `None`) in `crates/rv-plugin-api/src/lib.rs`.
  - `MenuTemplateEntry::Checkbox` for `MenuAction::ViewToggleEditLayout` in `crates/rv-i18n/src/menu_template.rs` sets `accelerator: None`.
  - Concise 1-word controlled button labels across all 10 `messages/parts/shell.*.json` files (retaining full descriptions in `resizeMode.followDesc` / `fixedScrollDesc` / `finishEditingLabel`):
    - `en-US`: `addBlock: "Add"`, `presets: "Presets"`, `finishEditing: "Done"`, `resizeMode.follow: "Fit"`, `resizeMode.fixedScroll: "Scroll"`
    - `zh-Hans`: `addBlock: "添加"`, `presets: "预设"`, `finishEditing: "完成"`, `resizeMode.follow: "自适应"`, `resizeMode.fixedScroll: "滚动"`
    - `zh-Hant-TW`: `addBlock: "新增"`, `presets: "預設"`, `finishEditing: "完成"`, `resizeMode.follow: "自適應"`, `resizeMode.fixedScroll: "捲動"`
    - `zh-Hant-HK`: `addBlock: "加入"`, `presets: "預設"`, `finishEditing: "完成"`, `resizeMode.follow: "自適應"`, `resizeMode.fixedScroll: "捲動"`
    - `ja`: `addBlock: "追加"`, `presets: "プリセット"`, `finishEditing: "完了"`, `resizeMode.follow: "自動"`, `resizeMode.fixedScroll: "スクロール"`
    - `ko`: `addBlock: "추가"`, `presets: "프리셋"`, `finishEditing: "완료"`, `resizeMode.follow: "맞춤"`, `resizeMode.fixedScroll: "스크롤"`
    - `fr`: `addBlock: "Ajouter"`, `presets: "Modèles"`, `finishEditing: "Terminer"`, `resizeMode.follow: "Ajuster"`, `resizeMode.fixedScroll: "Défiler"`
    - `es`: `addBlock: "Añadir"`, `presets: "Plantillas"`, `finishEditing: "Listo"`, `resizeMode.follow: "Ajustar"`, `resizeMode.fixedScroll: "Desplazar"`
    - `ru`: `addBlock: "Добавить"`, `presets: "Макеты"`, `finishEditing: "Готово"`, `resizeMode.follow: "Окно"`, `resizeMode.fixedScroll: "Прокрутка"`
    - `ar`: `addBlock: "إضافة"`, `presets: "قوالب"`, `finishEditing: "تم"`, `resizeMode.follow: "ملاءمة"`, `resizeMode.fixedScroll: "تمرير"`
  - New Springboard merge HUD i18n keys added across all 10 `messages/parts/shell.*.json` and registered in `crates/rv-i18n/src/lib.rs`:
    - `shell.layout.mergeCharging` (args: `{target}`, e.g. EN: `"Hold to merge into {target}…"`, ZH: `"即将并入「{target}」…"`)
    - `shell.layout.mergeLocked` (args: `{source}`, `{target}`, e.g. EN: `"Drop to merge {source} into {target}"`, ZH: `"松手将「{source}」并入「{target}」"`)
    - `shell.layout.mergeInstantHint` (EN: `"Dropped on tab bar (instant)"`, ZH: `"Tab 栏瞬时合并"`)
    - `shell.layout.mergeCancelHint` (EN: `"Move to edge to swap instead"`, ZH: `"移至边缘可改为互换"`)

- [ ] **Step 1: Update `PluginEntry` trait in `crates/rv-plugin-api/src/lib.rs` with default `preferred_max_height_for_span`**
- [ ] **Step 2: Update `ViewToggleEditLayout` accelerator to `None` in `crates/rv-i18n/src/menu_template.rs` and update its unit test** (`assert_eq!(*accelerator, None)` instead of `Some("CmdOrCtrl+Shift+L")`)
- [ ] **Step 3: Update concise Edit Mode labels and add the 4 `shell.layout.merge*` keys across all 10 `messages/parts/shell.*.json` and `crates/rv-i18n/src/lib.rs`**
- [ ] **Step 4: Verify**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-api -p rv-i18n && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-plugin-api -p rv-i18n --all-targets -- -D warnings`
  - Expected: All tests pass, catalog parity checks pass, 0 warnings.

---

### Task 3: `rv-ui-kit` Production-Grade `Springboard` Component, Motion Helpers & Skill Mirror *(Wave 1)*

**Files:**
- Modify: `crates/rv-ui-kit/src/motion.rs`
- Modify: `crates/rv-ui-kit/src/components/mod.rs`
- Create: `crates/rv-ui-kit/src/components/springboard/mod.rs`
- Create: `crates/rv-ui-kit/src/components/springboard/model.rs`
- Create: `crates/rv-ui-kit/src/components/springboard/solver.rs`
- Create: `crates/rv-ui-kit/src/components/springboard/intent.rs`
- Create: `crates/rv-ui-kit/src/components/springboard/state.rs`
- Create: `crates/rv-ui-kit/src/components/springboard/view.rs`
- Create (optional split to keep files concise): `crates/rv-ui-kit/src/components/springboard/tile_chrome.rs`
- Modify (byte-identical pair): `.agents/skills/ui-component-primitives/SKILL.md` AND `.claude/skills/ui-component-primitives/SKILL.md`

**Interfaces:**
- Consumes: Task 1 (`rv_core::{DELAY_SPRINGBOARD_MERGE_DWELL_MS, DELAY_SPRINGBOARD_REFLOW_MS, INTERVAL_SPRINGBOARD_TICK_MS, CanvasItem, GridRect, CanvasResizeMode, CanvasSizePx, ResizeDir, StageTrackLayout, ItemSizeBounds, GRID_COLS, GRID_ROWS, MAX_SCROLL_GRID_COLS, MAX_SCROLL_GRID_ROWS, GRID_GAP_PX, STAGE_PADDING_PX, GROUP_HEADER_HEIGHT_PX}`), `rv_ui_kit::{elevation, motion, theme::{MonoTheme, metrics}, components::{SurfaceCard, MonoButton, MonoButtonVariant, MonoButtonSize, MonoProgress, MonoProgressSize, StatusBadge, BadgeVariant, strip_tab, strip_tab_overlay_close, tab_strip, tab_strip_bar}}`.
- Produces:
  - In `rv_ui_kit::motion`: `pub const fn dur_springboard_merge_dwell() -> Duration`, `dur_springboard_reflow_debounce() -> Duration`, `dur_springboard_tick() -> Duration`.
  - In `rv_ui_kit::components::springboard` (re-exported from `rv_ui_kit::components`):
    - `SpringboardRect` (`From<GridRect>` / `Into<GridRect>`)
    - `SpringboardItem` (`Tile { id, tab_id, rect }` | `Group { id, tab_ids, active_tab_id, rect }`, plus `From<CanvasItem>` / `Into<CanvasItem>`)
    - `TileConstraints { pub min_width_px: i32, pub min_height_px: i32, pub preferred_max_height_px: Option<i32> }`
    - `SpringboardTabMeta { pub id: String, pub title: SharedString, pub default_span: (u16, u16) }`
    - `SpringboardConfig { pub cols: u16, pub rows: u16, pub max_scroll_cols: u16, pub max_scroll_rows: u16, pub gap_px: i32, pub padding_px: i32, pub group_header_height_px: i32, pub scaling_mode: CanvasResizeMode, pub merge_dwell_ms: u64, pub reflow_debounce_ms: u64, pub edge_strip_max_px: f32, pub edge_strip_ratio: f32, pub rtl: bool, pub editing: bool }`
    - `SpringboardCopy`: localized labels & format closures/strings for drag aria, remove aria, tab list aria, close tab aria, ungroup aria, merge charging/locked/instant/cancel hints.
    - `SpringboardEvent`: `CommitItems(Vec<SpringboardItem>)`, `ActivateTab(String)`, `RequestRemoveTab(String)`, `RequestUngroup(String)`, `SelectItem(Option<String>)`, `RequestExitEditMode`, `BackgroundMouseDown { modifiers: gpui_kit::Modifiers }`, `CardMouseDown { item_id: String, active_tab_id: String, modifiers: gpui_kit::Modifiers }`.
    - `SpringboardState` (`Entity<SpringboardState>`):
      - `sync_layout(...)`, `note_stage_bounds(...)`, `track_layout()`, `item_body_size(item_id)` / `tab_body_size(tab_id)`, `selected_item_id()`, `set_selected_item(Option<String>, cx)`, `active_interaction() -> bool`, `start_item_drag(...)`, `start_tab_tear_drag(...)`, `start_resize(...)`, `route_pointer_move(...)`, `finish_interaction(...) -> Option<SpringboardEvent>`, `cancel_interaction(cx)`, `nudge_or_resize_selected(...) -> Option<Vec<SpringboardItem>>`, `auto_place(...) -> Option<Vec<SpringboardItem>>`.
      - Owns `visual_rects: HashMap<String, (f32, f32, f32, f32)>` updated on render from `motion::sample_spring(..., motion::spring_panel(), ...)` (instant snap when `cx.reduce_motion()`).
      - Spawns cancellable virtual-clock async ticker (`cx.background_executor().timer(motion::dur_springboard_tick())`) while move/tear drag is active; dropped cleanly on finish/cancel/entity drop.
    - `Springboard` renderer element (`render(...) -> AnyElement`):
      - `0.0px`-shift Edit Mode: Tile body stays `.size_full().overflow_hidden()` identically in Normal & Edit modes; Edit Mode adds `absolute inset_0` `.occlude()` grab overlay + floating top-start title pill + floating top-end span/remove pills + 8 resize handles (`canvas-resize-{id}-{dir}`).
      - Group keeps constant `34px` `tab_strip_bar`, uses `strip_tab_overlay_close` on tab chips in Edit Mode (zero width shift), `>= 8px` tab drag initiates `TearOffTab`, single `Ungroup` button (`canvas-ungroup-{id}`), zero duplicate `×` buttons, plus `absolute inset_0` `.occlude()` body grab shield below the `34px` header.
      - 6-layer z-order: grid guides → dashed landing drop-slot (`canvas-drop-slot`) → spring-animated resting tiles → translucent lifted dragged card (`opacity 0.75` / `0.50` when merging, `ElevationLevel::Popover`) → topmost Merge HUD (`MonoProgress` charging / locked pill) → interaction pointer shield.
      - Preserves exact stable element IDs (`canvas-block-{id}`, `canvas-group-{id}`, `canvas-tab-{tab_id}`, `canvas-tab-{tab_id}-close`, `canvas-drag-{id}`, `canvas-remove-{id}`, `canvas-ungroup-{id}`, `canvas-span-{id}`, `canvas-resize-{id}-{dir}`, `canvas-merge-ring-{id}`, `canvas-drop-slot`, `canvas-grid-guides`).
      - Strictly calls `.test_support()` BEFORE `.track_focus(&handle)` everywhere (Rule 3).

- [ ] **Step 1: Add Springboard duration accessors in `crates/rv-ui-kit/src/motion.rs`**
- [ ] **Step 2: Implement `model.rs` and `solver.rs` (zero-overlap solver, comfort-cap tracks, nearest-valid fallback, lazy-carve `TearOffTab` splitting source Group along longer axis with largest-slack fallback)** + unit tests proving zero overlaps & in-bounds across every operation including packed-grid `TearOffTab`
- [ ] **Step 3: Implement `intent.rs` (composite Pointer + Velocity Heading + Block Collision arbitration engine)** + deterministic unit tests for:
  - Heading Guard preventing premature kick when dragging `32×28` toward `16×28` (both LTR and RTL!)
  - `0ms` Tab Bar instant merge (feasible vs infeasible fallthrough)
  - `180ms` Merge Core dwell charging & locking (feasible vs infeasible fallthrough)
  - `<= 22px` outer edge strip inward-motion guard vs outward/paused reflow (`110ms` debounce, `0ms` into empty space)
  - Stationary velocity decay releasing Heading Guard without further pointer moves
- [ ] **Step 4: Implement `state.rs`, `view.rs` (+ `tile_chrome.rs`), `mod.rs` and export from `crates/rv-ui-kit/src/components/mod.rs`**
- [ ] **Step 5: Write `#[gpui_kit::test]` tests in `springboard/` covering:**
  - `0.0px` body bounds delta & zero Group tab width delta when toggling Edit Mode
  - Unified `.occlude()` shield blocking body clicks in Edit Mode
  - Virtual-clock `180ms` dwell merge + `Escape` mid-dwell cancellation leaving zero orphaned state
  - `cx.set_reduce_motion(true)` snapping bounds immediately
- [ ] **Step 6: Document `Springboard` in `.agents/skills/ui-component-primitives/SKILL.md` and copy byte-identically to `.claude/skills/ui-component-primitives/SKILL.md`**
- [ ] **Step 7: Verify**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui-kit && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-ui-kit --all-targets -- -D warnings && bash scripts/guardrails.sh --selftest`
  - Expected: All `rv-ui-kit` tests pass, 0 Clippy warnings, 0 guardrail violations, skill mirror byte-identical.

---

### Task 4: `rv-plugin-player` 5-Archetype Responsive Matrix & Monotonic Comfort Cap *(Wave 1 — Parallel with Task 3)*

**Files:**
- Modify: `crates/plugins/player/src/lib.rs`
- Modify: `crates/plugins/player/src/layout.rs`
- Modify: `crates/plugins/player/src/bar.rs`
- Modify: `crates/plugins/player/src/split_card.rs`
- Delete: `crates/plugins/player/src/compact_card.rs`
- Create: `crates/plugins/player/src/square_widget.rs`
- Modify: `crates/plugins/player/src/card.rs` (if needed for consistency)

**Interfaces:**
- Consumes: Task 2 (`PluginEntry::preferred_max_height_for_span`).
- Produces:
  - `PlayerEntry::min_size_for_span((col_span, row_span))`:
    - Horizontal bar/banner (`row_span <= 6 || col_span >= row_span * 2`): `320 × 56` px
    - Square widget (`row_span > 6 && col_span < row_span * 2 && row_span <= 14`): `200 × 180` px
    - Tall vertical card (`row_span > 14 && col_span < row_span * 2`): `200 × 240` px
  - `PlayerEntry::preferred_max_height_for_span((col_span, row_span))`:
    - When `col_span >= row_span.saturating_mul(2)`: `row_span <= 4 => Some(px(96.))`, `5 => Some(px(128.))`, `6 => Some(px(160.))`, `7 => Some(px(196.))`, `_ => None`
    - Otherwise: `None`
  - `PlayerArchetype`: `Bar { two_row_center: bool }`, `LandscapeSplit`, `SquareWidget`, `VerticalCard` (gap-free 2D partition):
    - `SlimBar`: `H < 72` OR (`H < 124 && W < 420`)
    - `WideBar`: (`72 <= H < 124 && W >= 420`) OR (`124 <= H < 200 && W >= 720 && W >= H * 4.0`); cover `(H - 22).clamp(40, 64)`
    - `LandscapeSplit`: `124 <= H < 320 && W >= 360 && W >= H * 1.45` (and not `WideBar`); centered outer stage `max_w(px(760.))`, right deck `max_w(px(520.))`; `VolumePlacement::{BottomInline (H >= 212), HeaderInline (H < 212 && right_deck_w >= 320.0), Popover (otherwise)}`
    - `SquareWidget`: `124 <= H < 320` AND NOT `WideBar`/`LandscapeSplit` AND NOT tall-narrow (`H >= 220 && W < H * 0.72`); fluid square cover `(W.min(H) * 0.30).clamp(48.0, 96.0)`, optional compact spec badge row (`W >= 260 && H >= 240`), bottom inline volume (`H >= 230`, `max_w(px(200.))`) vs header popover trigger (`H < 230`), centered deck `max_w(px(420.))`
    - `VerticalCard`: `H >= 320` OR (`H >= 220 && W < H * 0.72`)

- [ ] **Step 1: Update `PlayerEntry` constraints in `crates/plugins/player/src/lib.rs`**
- [ ] **Step 2: Upgrade `crates/plugins/player/src/layout.rs` to the gap-free 5-archetype solver + `VolumePlacement` enum** (updating `bar.rs` cover cap `64px` if needed)
- [ ] **Step 3: Upgrade `crates/plugins/player/src/split_card.rs` with centered `760px` stage (`520px` deck cap) and `HeaderInline` volume row**
- [ ] **Step 4: Replace `compact_card.rs` with `square_widget.rs` implementing first-class iOS Square Widget rendering** (preserving stable IDs and Rule 3/Rule 9 compliance)
- [ ] **Step 5: Expand unit & GPUI layout/overlap tests in `crates/plugins/player/` covering:**
  - Every point in the 2D phase sweep (`SlimBar` `480×56`, `WideBar` `1280×88` & `1600×130`, `LandscapeSplit` `700×170`, `1100×200`, `700×240`, `760×290`, `SquareWidget` `210×200`, `260×260`, `300×300`, `VerticalCard` `240×340`, `380×380`) across `en-US`, `zh-Hans`, `ar`, and `Default`/`ExtraLarge` rem sizes
  - Monotonic `preferred_max_height_for_span` progression (`4/5/6/7/8` rows)
- [ ] **Step 6: Verify**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-player && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-plugin-player --all-targets -- -D warnings`
  - Expected: All player tests pass, 0 warnings.

---

### Task 5: `rv-ui` Thin `Springboard` Canvas Adapter & Normal-Mode Block Launch *(Wave 2)*

**Files:**
- Delete: `crates/rv-ui/src/canvas/item_view.rs`
- Modify: `crates/rv-ui/src/canvas/mod.rs`
- Modify: `crates/rv-ui/src/canvas/layout_slice.rs`
- Modify: `crates/rv-ui/src/canvas/stage_view.rs`
- Modify: `crates/rv-ui/src/state/canvas_workspace.rs`
- Modify (only if pointer routing signature changes): `crates/rv-ui/src/app.rs`

**Interfaces:**
- Consumes: Task 1, Task 2 (`PluginEntry::preferred_max_height_for_span`, `shell.layout.merge*` i18n keys), Task 3 (`rv_ui_kit::components::springboard::*`).
- Produces:
  - `CanvasLayoutSlice` delegates grid geometry, comfort-cap tracks, drag/resize/tear-off sessions, and spring state to `Entity<SpringboardState>`, preserving `pane_sizes` lookup (`tab_pane_size`), `FollowNoOverflow` window-floor enforcement (`compute_clamped_window_target`), and `auto_place_span`.
  - `CanvasStageView` projects `WorkspaceState` + `PluginRegistry` + `TabRuntime` into `Springboard`, forwarding `SpringboardEvent`s to `WorkbenchState`, while keeping `EmptyState` Blank-canvas CTA (`canvas-empty`, `canvas-empty-edit-cta`).
  - `WorkbenchState::open_canvas_block` no longer flips `editing_layout = true` when invoked from Normal Mode (stays in Normal Mode so newly placed blocks are immediately interactive!).
  - Zero hand-rolled canvas item chrome, drag math, merge hit-testing, or resize handle rendering remains in `crates/rv-ui/src/canvas/`.

- [ ] **Step 1: Refactor `CanvasLayoutSlice` to wrap `Entity<SpringboardState>` and supply `TileConstraints` from `PluginRegistry` (`min_size_for_span` + `preferred_max_height_for_span`)**
- [ ] **Step 2: Refactor `CanvasStageView` to mount `rv_ui_kit::components::Springboard` and delete `crates/rv-ui/src/canvas/item_view.rs`**
- [ ] **Step 3: Remove auto-entering Edit Mode inside `WorkbenchState::open_canvas_block` (`crates/rv-ui/src/state/canvas_workspace.rs`)**
- [ ] **Step 4: Verify compilation**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo check -p rv-ui --features test-support`

---

### Task 6: `rv-ui` Symmetric 3-Column `TopTitlebar` & Remove Edit Layout Shortcut *(Wave 2 — Parallel with Task 5)*

**Files:**
- Modify: `crates/rv-ui/src/layout/top_titlebar.rs`
- Modify: `crates/rv-ui/src/actions.rs`

**Interfaces:**
- Consumes: Task 2 (concise 1-word Edit Mode button labels in all 10 locales, `ViewToggleEditLayout` menu checkbox with `accelerator: None`).
- Produces:
  - `TopTitlebar` symmetric 3-column layout centered on `viewport_w / 2`:
    - Outer platform chrome counterweighting: macOS LTR/RTL traffic-light clearance (`TRAFFIC_CLEARANCE`) balanced symmetrically on the opposite physical edge; Linux CSD `client_caption_controls` width counterweighted symmetrically on the opposite physical edge so the inner 3-column bar is centered on `viewport_w / 2` and never overlaps window controls.
    - `#titlebar-leading` (`.flex_1().min_w_0()`, window drag area + selection clear).
    - `#titlebar-center` (`command_trigger`, `.w(SEARCH_MAX_W).max_w(SEARCH_MAX_W).min_w(SEARCH_MIN_W).flex_shrink(1.)`).
    - `#titlebar-trailing` (`.flex_1().min_w_0().flex_row_dir(cx).items_center().justify_flex_end()`, with internal leading drag spacer):
      - Normal Mode: renders ONLY `titlebar-transcode-pill` when active; **`titlebar-edit-layout` button is deleted!**
      - Edit Mode: renders `titlebar-add-block`, `titlebar-resize-mode`, `titlebar-presets`, `titlebar-finish-editing` with concise unclipped labels (`flex_shrink_0()`), collapsing to compact icon-only `Xs` only below `COMPACT_EDIT_WIDTH_THRESHOLD` (`760.0`) or when caption chrome squeezes width below safe fit.
  - `crates/rv-ui/src/actions.rs`: removes `KeyBinding::new("cmd-shift-l", ViewToggleEditLayout, None)` and `KeyBinding::new("ctrl-shift-l", ViewToggleEditLayout, None)`.

- [ ] **Step 1: Rewrite `TopTitlebar` layout in `crates/rv-ui/src/layout/top_titlebar.rs` to symmetric 3-column centering + remove `titlebar-edit-layout`**
- [ ] **Step 2: Remove `cmd-shift-l` / `ctrl-shift-l` bindings in `crates/rv-ui/src/actions.rs`**
- [ ] **Step 3: Verify compilation**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo check -p rv-ui --features test-support`

---

### Task 7: `rv-ui` Test Suite Migration, Regression Coverage & Offscreen Rendering Probes *(Wave 3)*

**Files:**
- Modify: `crates/rv-ui/src/tests.rs`
- Modify: `crates/rv-ui/tests/plugins/{lyrics,peak_meter,transcode,library,properties,cover_viewer,spectrogram,oscilloscope,player,spectrum,chat}.rs`
- Modify: `crates/rv-ui/tests/rendering.rs`

**Interfaces:**
- Consumes: Tasks 1–6.
- Produces:
  - Migrates legacy `window.click("titlebar-edit-layout", cx)` test helpers to toggle Edit Mode via `ViewToggleEditLayout` / `state.set_editing_layout(true, cx)`.
  - Updates `cmd-shift-l` shortcut test and `unmounted_canvas_block_enters_edit_mode_while_mounted_keeps_normal_mode` test to assert the new behavior (`ViewToggleEditLayout` has no shortcut; `open_canvas_block` from Normal Mode stays in Normal Mode).
  - Adds explicit integration & rendering regression tests:
    1. `edit_mode_toggle_causes_zero_px_content_shift_and_shields_body_clicks`: verifies `0.0px` delta on `library` body, `player` body, and `lyrics+chat` Group tab chip widths before/after Edit Mode toggle, plus verifies clicks inside tile bodies are shielded while Edit Mode is active.
    2. `titlebar_command_trigger_stays_centered_in_normal_and_edit_modes_across_locales`: verifies `|mid_x - viewport_w / 2.0| <= 1.5px` at `1280×820` and `960×820` in Normal & Edit modes across `en-US`, `zh-Hans`, `ru`, and RTL `ar`, with `titlebar-edit-layout` absent and Edit Mode buttons unclipped.
    3. `classic_workbench_at_1600x1080_keeps_player_in_wide_bar_without_bloating`: verifies player stays `<= 96px` in `Bar { two_row_center: true }` at `1600×1080`.
    4. Metal offscreen rendering probes in `crates/rv-ui/tests/rendering.rs` covering Edit Mode zero-shift overlay and Player `SquareWidget` (`260×260`) visual fidelity.

- [ ] **Step 1: Migrate all legacy `titlebar-edit-layout` / `cmd-shift-l` / `open_canvas_block` assertions across `rv-ui` tests**
- [ ] **Step 2: Add the 4 new end-to-end & rendering regression tests**
- [ ] **Step 3: Run full verification gates**
  - `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 bash scripts/guardrails.sh --selftest`
  - `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 bash scripts/guardrails.sh --lint`
  - `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run --workspace --profile ci -E 'not binary(=rendering)'`
  - `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run --locked -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'`
  - `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test rendering`
- [ ] **Step 4: Rebuild & relaunch live desktop app**
  - Kill old background app (`task-2950`), build `cargo build -p rv-ui --profile dev-fast`, launch `./target/dev-fast/reelvox` daemon.
