# Design Primitives Overhaul, Component Reclamation & Anti-Hand-Rolling Implementation Plan

> **For agentic workers:** User-specified execution method: **Coordinator (`Antigravity`)** dispatches strictly disjoint slices in waves directly in the current directory and current branch (NO `git worktree`) to parallel **`claude -p --model sonnet --effort max --permission-mode acceptEdits`** workers, then reviews every diff, runs targeted and full gates (`guardrails.sh`, `clippy`, `nextest`, `rendering`), and fixes integration gaps between waves. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Complete Reelvox's design-primitive system (material/rim polarity, dual-layer shadows, 3-layer focus halo, concentric radii, and CDS-calibrated motion) in `rv-core` and `rv-ui-kit`, reclaim hand-rolled components onto `gpui-kit 0.11.0`, add missing primitive-backed business components to `rv-ui-kit`, migrate all app/plugin chrome onto them, and enforce zero hand-rolling via a pressure-tested Agent Skill and strengthened `xtask` guardrails.

**Architecture:** Pure-data tokens live in `crates/rv-core/src/tokens/` (Tier 0, zero GPUI deps); `crates/rv-ui-kit/src/{theme,elevation,motion}.rs` (Tier 4) projects them onto GPUI (`BoxShadow::inset`, `gpui_kit::base::motion`, `gpui_kit::Animation`); `crates/rv-ui-kit/src/components/` owns every reusable Layer-2 control and business surface (`SurfaceCard`, `SelectableCard`, `MonoSelect`, `CodeCard`, `RevealActions`, reclaimed `ToastStack` + `ContextPopup`). Business crates (`rv-ui`, `rv-plugin-api`, `crates/plugins/*`) consume only `gpui-kit` and `rv-ui-kit`, locked by `.agents/skills/ui-component-primitives/SKILL.md` (mirrored byte-identically at `.claude/skills/ui-component-primitives/SKILL.md`) and `xtask` Rules 5 & 9.

**Tech Stack:** Rust edition 2024 (`resolver = "3"`), `gpui-kit 0.11.0` (`gpui-fast 0.1.19` default + `gpui-pre 0.3.14` legacy backend, `gpui-base 0.11.0`, `gpui-component 0.11.0`), `xtask` (`proc-macro2` AST guardrails), `cargo-nextest`, Metal/WGPU offscreen rendering tests.

**Spec:** [`docs/superpowers/specs/2026-12-09-design-primitives-and-component-reclamation-design.md`](../specs/2026-12-09-design-primitives-and-component-reclamation-design.md)

## Global Constraints

- **No `git worktree`:** All edits happen directly in `/Users/munmunmiao/Documents/web/music-manage` on the current branch; parallel workers in any wave MUST touch strictly disjoint files.
- **Clean breaking design (zero shims):** Delete `shadow_soft`, `shadow_float`, `shadow_deep`, `mono_composer_shadow`, `mono_popover_shadow`, `mono_modal_shadow`, `MonoTheme::radius_{sm,md,lg,xl}`, `RADIUS_2XL = 16.8`, `RADIUS_3XL`, `RADIUS_4XL`, and `MonoRadioGroup` (`radio_group.rs`). No deprecated aliases.
- **Preserve all 10 `ColorThemeId` hues & WCAG-AA (`>= 4.5:1`) contrast** across all 20 Light/Dark palettes.
- **Preserve settled decisions:** Decision #6 (`TrackTableView` stays on `uniform_list`), modular `Canvas` grid solver, `PlotCanvas`, `ImageViewerWindow` full-bleed stage, and `#![forbid(unsafe_code)]` / `[lints] workspace = true` / zero production `.unwrap()` or `.panic!()`.
- **Dual backend parity:** Must compile and pass `clippy -- -D warnings` on both default `gpui-fast` and `--no-default-features` (`gpui-pre`), plus `x86_64-pc-windows-gnu`.
- **UI contracts:** `.test_support()` before `.track_focus(&handle)` everywhere (Rule 3); every production UI `.rs` file `<= 1200` non-test lines (Rule 3); only `crates/rv-ui-kit/src/theme.rs` builds colors from raw channels (Rule 9); `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0` on every `cargo` command.
- **Motion & test determinism:** Static headless interaction & pixel test helpers set `cx.set_reduce_motion(true)`; dedicated virtual-clock motion tests set `cx.set_reduce_motion(false)` and step `cx.background_executor().advance_clock(...)`.

## Review Focus

1. **`reduce_motion` toggle & mid-flight settle:** Enabling `reduce_motion` must immediately settle `Presence`, `MotionReveal`, `MonoSwitch` spring, `RevealActions`, and `ToastManager` without sticking at `opacity = 0` or leaving closed nodes mounted (pinned in Tasks 3, 4, 5, 6, 12).
2. **Dark inset rim & 3-layer focus halo legibility across themes (`StudioStone` & `ObsidianMono`):** Inset rims must remain crisp in Dark mode and absent in Light mode; 3-layer focus halos must render visibly without clipping or contrast collapse (pinned in Tasks 1, 3, 12).
3. **Rapid open/close reversal & paused retry-toast timers:** Double-toggling `Disclosure` mid-animation and dismissing/pausing `ToastManager` toasts while `import_dialog.scanning` is active must reverse cleanly with zero panics or leaked timers (pinned in Tasks 5, 8).
4. **RTL (`ar`) mirroring of motion & overlays:** `Disclosure` chevron rotation (`0° -> -90°`), `ContextPopup` (`Positioner::corner` logical anchor flip), and `ToastStack` bottom-start/bottom-end anchor must mirror properly in `Locale::Ar` (pinned in Tasks 4, 5, 12).
5. **`xtask` guardrail precision on `.border_1(` and `Duration::from_*`:** Rule 5 must reject hand-rolled app card borders & raw `BoxShadow::new` while allowing explicit non-card `[DOMAIN_EXCEPTION]` caps; Rule 9 must reject raw UI animation durations without breaking non-animation timeouts (e.g., `Duration::from_secs(4)` toast auto-hide or debounce) (pinned in Task 11).

---

## Wave 0 — Pure-Data Primitives & Anti-Hand-Rolling Skill (2 Parallel Disjoint Tracks)

### Task 1: Reorganize `rv-core` Tokens (`motion.rs`, `elevation.rs`, Material Tokens, Concentric Radii)

**Files:**
- Create: `crates/rv-core/src/tokens/motion.rs`
- Create: `crates/rv-core/src/tokens/elevation.rs`
- Modify: `crates/rv-core/src/tokens/mod.rs`
- Modify: `crates/rv-core/src/tokens/primitives.rs`
- Modify: `crates/rv-core/src/tokens/palettes.rs` (only if helper signatures change; preserve all 10 hues)

**Interfaces:**
- Consumes: existing `RgbaColor`, `ColorThemeId`, `ThemePreference`, 10 `ThemePaletteSpec` palettes.
- Produces (all re-exported at `rv_core::*`):
  - Radii (`f32`): `RADIUS_2XS = 2.0`, `RADIUS_XS = 4.0`, `RADIUS_SM = 6.0`, `RADIUS_MD = 8.0`, `RADIUS_LG = 12.0`, `RADIUS_XL = 14.0`, `RADIUS_2XL = 20.0`, `RADIUS_FULL = 9999.0` (deletes legacy `16.8 / 21.6 / 26.4`).
  - `ThemeTokens` new fields (deletes `shadow_soft`, `shadow_float`, `shadow_deep`):
    - `pub ring_rim: RgbaColor` (Light: `rgba(0, 0, 0, 0.0)`, Dark: `rgba(255, 255, 255, 0.065)`)
    - `pub ring_rim_elev: RgbaColor` (Light: `rgba(0, 0, 0, 0.0)`, Dark: `rgba(255, 255, 255, 0.10)`)
    - `pub focus_halo: RgbaColor` (Light: `accent @ 0.24`, Dark: `accent @ 0.32`)
    - `pub shadow_contact: RgbaColor` (Light: `fg @ 0.06`, Dark: `black @ 0.28`)
    - `pub shadow_ambient_sm: RgbaColor` (Light: `fg @ 0.035`, Dark: `black @ 0.18`)
    - `pub shadow_ambient_md: RgbaColor` (Light: `fg @ 0.095`, Dark: `black @ 0.36`)
    - `pub shadow_ambient_lg: RgbaColor` (Light: `fg @ 0.14`, Dark: `black @ 0.50`)
    - `pub divider_subtle: RgbaColor` (Light: `fg @ 0.08`, Dark: `white @ 0.07`)
  - Motion (`tokens/motion.rs`):
    - `DURATION_FAST_MS: u64 = 60`, `DURATION_SNAP_MS: u64 = 120`, `DURATION_BASE_MS: u64 = 200`, `DURATION_SHEET_MS: u64 = 300`, `DELAY_HOVER_REVEAL_MS: u64 = 100`, `DURATION_INDETERMINATE_MS: u64 = 1400`, `DURATION_SHIMMER_MS: u64 = 3000`, `DURATION_PULSE_MS: u64 = 2000`, `DURATION_REEL_SPIN_MS: u64 = 9000`
    - `#[derive(Debug, Clone, Copy, PartialEq)] pub struct BezierSpec { pub x1: f32, pub y1: f32, pub x2: f32, pub y2: f32 }` + `EASE_OUT`, `EASE_SNAP`, `EASE_OVERSHOOT`, `EASE_STANDARD`, `EASE_SHIMMER`
    - `#[derive(Debug, Clone, Copy, PartialEq)] pub struct SpringSpec { pub stiffness: f32, pub damping: f32, pub mass: f32 }` + `SPRING_SNAP`, `SPRING_PANEL`
    - `MOTION_SLIDE_SM_PX: f32 = 4.0`, `MOTION_SLIDE_MD_PX: f32 = 6.0`
  - Elevation (`tokens/elevation.rs`):
    - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)] pub enum ElevationLevel { Flat, Card, ComposerRest, ComposerFocus, Popover, Modal, ViewerStage }`
    - `#[derive(Debug, Clone, Copy, PartialEq)] pub struct ElevationSpec { pub contact_y: f32, pub contact_blur: f32, pub ambient_y: f32, pub ambient_blur: f32, pub ambient_spread: f32, pub inset_rim_px: f32 }`
    - `impl ElevationLevel { pub const fn spec(self, is_dark: bool) -> ElevationSpec }`
    - `#[derive(Debug, Clone, Copy, PartialEq)] pub struct FocusHaloSpec { pub inner_gap_px: f32, pub ring_spread_px: f32, pub halo_blur_px: f32, pub halo_spread_px: f32 }` + `pub const FOCUS_HALO_SPEC: FocusHaloSpec` (`1.0, 1.0, 6.0, 1.0`)

- [ ] **Step 1: Write failing unit tests in `crates/rv-core/src/tokens/mod.rs`**
  Add tests `concentric_radius_scale_matches_spec`, `motion_durations_and_curves_are_valid_and_monotonic`, `elevation_specs_increase_monotonically_and_dark_rim_polarity_holds`, and update existing `ThemeTokens` assertions for the 8 new material/rim/focus/shadow fields across all 10 `ColorThemeId` Light/Dark pairs.
- [ ] **Step 2: Run `rv-core` tests to confirm failure**
  Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core tokens`
  Expected: FAIL (missing `motion`, `elevation`, `ring_rim`, etc.).
- [ ] **Step 3: Implement `tokens/motion.rs`, `tokens/elevation.rs`, and update `tokens/primitives.rs` & `tokens/mod.rs`**
  Create pure `const` definitions with `#![forbid(unsafe_code)]`, `Debug` on all public types, zero foreign public types (Rule 8). Remove stale `src/styles/tokens.css` comments and legacy `shadow_soft`/`shadow_float`/`shadow_deep` & `RADIUS_3XL`/`RADIUS_4XL` constants.
- [ ] **Step 4: Verify `rv-core` tests and Clippy**
  Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-core --all-targets -- -D warnings`
  Expected: PASS (0 warnings, all 20 Light/Dark WCAG-AA checks green).

---

### Task 2: Author & TDD Pressure-Test `ui-component-primitives` Skill (Dual-Path Mirror)

**Files:**
- Create: `.agents/skills/ui-component-primitives/SKILL.md`
- Create: `.claude/skills/ui-component-primitives/SKILL.md` (byte-identical mirror)

**Interfaces:**
- Consumes: Finalized component/primitive inventory from Spec §5.1–§5.5.
- Produces: Dual-installed discipline Skill automatically loaded by both Antigravity and Claude Code CLI.

- [ ] **Step 1 (RED): Run 3 combined-pressure baseline scenarios WITHOUT the skill**
  Dispatch 3 fresh read-only subagents with realistic Reelvox UI tasks under time + minimal-diff pressure:
  1. "Add a small status summary card with subtle drop shadow and 150 ms fade-in inside `crates/plugins/transcode/src/queue_view.rs`."
  2. "Add a two-option radio card picker in `crates/rv-ui/src/settings/playback.rs` matching the theme picker."
  3. "Add a floating action pill with a 1 px border and hover fade in `crates/plugins/chat/src/message_list.rs`."
  Record verbatim choices and rationalizations (e.g., hand-rolling `div().border_1()`, raw `BoxShadow::new`, raw `Duration::from_millis(150)`, raw `Radio::new`).
- [ ] **Step 2 (GREEN): Write `.agents/skills/ui-component-primitives/SKILL.md` and mirror to `.claude/skills/ui-component-primitives/SKILL.md`**
  Follow `superpowers:writing-skills` rules:
  - Frontmatter: `name: ui-component-primitives`, `description: "Use when adding, modifying, or reviewing any GPUI view, layout, card, control, dialog, popover, shadow, border, focus ring, or animation in rv-ui, rv-plugin-api, crates/plugins/*, or rv-ui-kit."` (third-person, trigger-only, no workflow summary).
  - Structure: Iron Rule + Positive 4-Step Lookup/Creation Recipe (`gpui-component`/`gpui-base` → `rv-ui-kit` → build new primitive-backed component inside `rv-ui-kit/src/components/` → never hand-roll in app/plugins) + Quick-Reference Component/Primitive Table + Concrete Good/Bad Rust example + Rationalization Table & Red Flags directly countering every baseline rationalization from Step 1.
  - Copy byte-identically to `.claude/skills/ui-component-primitives/SKILL.md`.
- [ ] **Step 3 (GREEN Verify & REFACTOR): Re-run all 3 pressure scenarios WITH the skill**
  Verify fresh subagents strictly use `SurfaceCard`, `SelectableCard`, `RevealActions`, `rv_ui_kit::elevation`, `rv_ui_kit::motion`, or propose creating a new `rv-ui-kit` component when none fits. Patch any remaining loopholes and re-verify until 3/3 pass.
  Verify parity: `cmp -s .agents/skills/ui-component-primitives/SKILL.md .claude/skills/ui-component-primitives/SKILL.md` (exit 0).

---

## Wave 1 — `rv-ui-kit` Projections, Reclamation, Upgrades, New Components & `rv-plugin-api`

### Task 3: Project Material, Elevation & Motion Primitives in `rv-ui-kit` (`theme.rs`, `elevation.rs`, `motion.rs`)

**Files:**
- Create: `crates/rv-ui-kit/src/elevation.rs`
- Modify: `crates/rv-ui-kit/src/motion.rs`
- Modify: `crates/rv-ui-kit/src/theme.rs`
- Modify: `crates/rv-ui-kit/src/lib.rs`

**Interfaces:**
- Consumes: Task 1 (`rv_core::{ThemeTokens, ElevationLevel, ElevationSpec, BezierSpec, SpringSpec, FOCUS_HALO_SPEC, DURATION_*_MS, EASE_*, SPRING_*, RADIUS_*}`).
- Produces:
  - `rv_ui_kit::theme::metrics`: adds `RADIUS_2XL`, `MOTION_SLIDE_SM`, `MOTION_SLIDE_MD` (keeping all existing `FONT_SIZE_*`, `LINE_HEIGHT_*`, `SPACE_*`, `CONTROL_H_*`, `ICON_SIZE_*`, `RADIUS_*`).
  - `rv_ui_kit::theme::MonoTheme`: replaces `shadow_soft/float/deep` with `ring_rim`, `ring_rim_elev`, `focus_halo`, `shadow_contact`, `shadow_ambient_sm`, `shadow_ambient_md`, `shadow_ambient_lg`, `divider_subtle`; deletes `radius_sm`, `radius_md`, `radius_lg`, `radius_xl` and deletes `mono_composer_shadow`, `mono_popover_shadow`, `mono_modal_shadow`.
  - `rv_ui_kit::elevation`:
    - `pub fn elevation_shadows(level: ElevationLevel, theme: &MonoTheme) -> Vec<BoxShadow>`
    - `pub fn focus_ring_shadows(theme: &MonoTheme, surface_bg: Hsla) -> Vec<BoxShadow>`
    - `pub fn focus_ring_on_surface(theme: &MonoTheme) -> Vec<BoxShadow>`
    - `pub fn composer_shadows_lerp(t: f32, theme: &MonoTheme) -> Vec<BoxShadow>`
    - `pub fn switch_thumb_shadow(theme: &MonoTheme) -> Vec<BoxShadow>`
  - `rv_ui_kit::motion`:
    - `pub fn should_animate(cx: &App) -> bool`
    - `pub const fn dur_fast() -> Duration`, `dur_snap()`, `dur_base()`, `dur_sheet()`, `delay_hover_reveal()`, `dur_indeterminate()`, `dur_shimmer()`, `dur_pulse()`, `dur_reel_spin()`
    - `pub fn ease_out() -> Easing`, `ease_snap()`, `ease_overshoot()`, `ease_standard()`, `ease_shimmer()`
    - `pub fn transition_fast() -> Transition`, `transition_snap()`, `transition_base()`, `transition_sheet()`
    - `pub fn spring_snap() -> Spring`, `spring_panel()`
    - `pub fn sample_bool(id: impl Into<TransitionId>, active: bool, transition: Transition, window: &mut Window, cx: &mut App) -> f32`
    - `pub fn sample_spring(id: impl Into<TransitionId>, target: f32, spring: Spring, window: &mut Window, cx: &mut App) -> f32`
    - `pub fn sample_presence(id: impl Into<TransitionId>, present: bool, enter: Transition, exit: Transition, window: &mut Window, cx: &mut App) -> PresenceSample`
    - `pub fn enter_animation(duration: Duration, spec: BezierSpec) -> Animation`
    - `pub fn sample_hover_reveal(id: impl Into<TransitionId>, hovered: bool, immediate: bool, window: &mut Window, cx: &mut App) -> f32`

- [ ] **Step 1: Write failing unit tests in `elevation.rs`, `motion.rs`, and `theme.rs`**
  - `elevation.rs`: assert Light `Card`/`Popover`/`Modal` produce 2 drop shadows (0 inset); Dark `Card`/`Popover`/`Modal` produce 2 drop shadows + 1 `inset == true` 1 px rim shadow; `focus_ring_shadows` produces 3 layers (`inset 1px`, `spread 1px`, `blur 6px`); `composer_shadows_lerp(0.0)` == `ComposerRest` and `composer_shadows_lerp(1.0)` == `ComposerFocus`.
  - `motion.rs` (`#[gpui_kit::test]`): assert `sample_bool` interpolates `0 < v < 1` at half-duration and `1.0` at full duration under `reduce_motion = false`, and jumps immediately to `1.0` at `t = 0` under `reduce_motion = true`; assert `sample_hover_reveal` stays `0.0` at `50 ms` (< `100 ms` delay), rises after `100 ms`, jumps immediately to `1.0` when `immediate = true`, and drops within `60 ms` when unhovered; assert `sample_presence` uses `enter` on `false -> true` and `exit` on `true -> false` and settles immediately when `reduce_motion` toggles `true` mid-flight (Review Focus #1).
- [ ] **Step 2: Implement `elevation.rs`, `motion.rs`, `theme.rs`, and export `pub mod elevation;` in `lib.rs`**
  Ensure zero raw color constructors outside `theme.rs` (Rule 9) and zero `unsafe`. Keep `theme.rs` `<= 1200` non-test lines.
- [ ] **Step 3: Note temporary downstream compilation check**
  Run `cargo check -p rv-ui-kit` after Tasks 4–6 update internal `rv-ui-kit/src/components/` callers of `theme.radius_*` / `mono_*_shadow` (Tasks 4, 5, 6 run in parallel immediately after Step 2!).

---

### Task 4: Reclaim `ToastStack`, `ContextPopup`, `TrackSlider` Badge Anchor, and Delete `MonoRadioGroup` *(Parallel Wave 1B)*

**Files:**
- Delete: `crates/rv-ui-kit/src/components/radio_group.rs`
- Modify: `crates/rv-ui-kit/src/components/toast.rs`
- Modify: `crates/rv-ui-kit/src/components/context_popup.rs`
- Modify: `crates/rv-ui-kit/src/components/slider.rs`

**Interfaces:**
- Consumes: Task 3 (`elevation::elevation_shadows`, `motion::{dur_base, dur_snap, enter_animation}`, `theme::metrics::RADIUS_XL`), `gpui_kit::base::{ToastStack as BaseToastStack, ToastStackState, ToastMotion, ToastTransitionStatus, Positioner}`.
- Produces:
  - `ToastItem` adds `pub status: ToastTransitionStatus` (defaulting cleanly in constructor/struct so `ToastOverlay` passes `ToastManager::visible(3)` phase).
  - `pub fn toast_motion() -> ToastMotion` returning `ToastMotion` wired to `motion::dur_base()` (enter/reflow) and `motion::dur_snap()` (exit), `collapsed_visible: 3`.
  - `ToastStack` wraps `gpui_kit::base::ToastStack` inside `deferred(...)` at priority 20, anchored `Anchor::BottomRight` (LTR) / `Anchor::BottomLeft` (RTL), rendering each item via `BaseToastStack::item(...)` as our primitive-styled `Role::Status` + `Live::Polite` row (`toast-{id}`, `RADIUS_XL`, `ElevationLevel::Popover`, opacity driven by `status`).
  - `ContextPopup` and `TrackSlider`'s floating drag badge (`slider.rs:263`) replace raw `anchored()` with `gpui_kit::base::Positioner::corner(...)` + `POPUP_PRIORITY` (`ContextPopup` also applies `RADIUS_XL`, `ElevationLevel::Popover`, and `enter_animation(dur_snap(), EASE_SNAP)`), eliminating raw `anchored()` from the entire workspace.

- [ ] **Step 1: Delete `crates/rv-ui-kit/src/components/radio_group.rs`**
- [ ] **Step 2: Rewrite `toast.rs` onto `gpui_kit::base::ToastStack` + `ToastStackState` + `ToastMotion`**
  Preserve `id("toast-overlay")`, per-row `id("toast-{id}")`, `Role::Status`, `Live::Polite`, action & dismiss `MonoButton`s, RTL anchoring (`BottomLeft` in RTL, `BottomRight` in LTR — Review Focus #4). Keep `cx.set_reduce_motion(true)` in existing static `toast.rs` tests and add a `reduce_motion = false` virtual-clock test asserting Sonner stack rendering & `Ending` fade.
- [ ] **Step 3: Migrate `context_popup.rs` and `slider.rs` off `anchored()` onto `gpui_kit::base::Positioner::corner`**
  Remove `anchored` imports completely from both files. Apply `ElevationLevel::Popover`, `metrics::RADIUS_XL`, and `enter_animation(dur_snap(), EASE_SNAP)` on `ContextPopup`. Default existing clamping/interaction tests in `context_popup.rs` to `cx.set_reduce_motion(true)` and add an explicit `reduce_motion = false` enter-animation + RTL corner-mirroring test (Review Focus #4).

---

### Task 5: Upgrade Existing Layer-2 Components in `rv-ui-kit` *(Parallel Wave 1C)*

**Files:**
- Modify: `crates/rv-ui-kit/src/components/modal_dialog.rs`
- Modify: `crates/rv-ui-kit/src/components/confirm_dialog.rs`
- Modify: `crates/rv-ui-kit/src/components/anchored_popover.rs`
- Modify: `crates/rv-ui-kit/src/components/switch.rs`
- Modify: `crates/rv-ui-kit/src/components/segmented_tabs.rs`
- Modify: `crates/rv-ui-kit/src/components/disclosure.rs`
- Modify: `crates/rv-ui-kit/src/components/button.rs`
- Modify: `crates/rv-ui-kit/src/components/input.rs`
- Modify: `crates/rv-ui-kit/src/components/menu_row.rs`
- Modify: `crates/rv-ui-kit/src/components/badges.rs`
- Modify: `crates/rv-ui-kit/src/components/tabs.rs`
- Modify: `crates/rv-ui-kit/src/components/breadcrumb.rs`
- Modify: `crates/rv-ui-kit/src/components/inline_confirm.rs`
- Modify: `crates/rv-ui-kit/src/components/panel.rs`
- Modify: `crates/rv-ui-kit/src/components/cover_art.rs`
- Modify: `crates/rv-ui-kit/src/components/empty_state.rs`
- Modify: `crates/rv-ui-kit/src/components/brand_mark.rs`
- Modify: `crates/rv-ui-kit/src/components/progress.rs`

**Interfaces:**
- Consumes: Task 3 (`theme::metrics::*`, `elevation::*`, `motion::*`).
- Produces:
  - `MonoButtonVariant::Field` added to `MonoButtonVariant` (paints `surface_field`, `input_border`, hover `surface_menu_hover`/`border_strong`, `RADIUS_MD`, 3-layer `focus_ring_shadows` — used by `top_titlebar.rs` search trigger).
  - `ModalDialog::nested_dimmed(mut self, dimmed: bool) -> Self` (overlays subtle parent scrim when a stacked layer-1 modal is open); `DEFAULT_MODAL_RADIUS` updated to `rv_core::RADIUS_XL` (`14.0`); enter animation `enter_animation(dur_base(), EASE_OUT)` (`opacity 0->1` + `MOTION_SLIDE_MD -> 0`), synchronous close unmount.
  - `AnchoredPopover` uses `ElevationLevel::Popover`, `metrics::RADIUS_XL`, and directional `enter_animation(dur_snap(), EASE_SNAP)`.
  - `MonoSwitch` slides thumb via `sample_spring((id, "thumb"), target_x, spring_snap(), window, cx)`, paints `switch_thumb_shadow(&theme)` and keyboard `focus_ring_shadows`.
  - `MonoSegmentedTabs` paints `ElevationLevel::Card` on selected pill + `sample_bool` snap highlight + keyboard `focus_ring_shadows`.
  - `Disclosure::content_fn(mut self, f: impl FnOnce(&mut Window, &mut App) -> AnyElement + 'static) -> Self` (alongside existing `.content(...)` for eager callers):
    - Under `!cx.reduce_motion()`: uses `sample_presence((id, "reveal"), open, transition_base(), transition_snap(), window, cx)` + `MotionReveal`, invoking `content_fn` only when `sample.should_render()`, unmounting cleanly on `Absent`, and rotating the chevron `Svg` smoothly (`0° -> 90°` LTR / `0° -> -90°` RTL) via `Transformation::rotate`.
    - Under `cx.reduce_motion()`: bypasses `MotionReveal` completely (zero `0 px` frame-1 clip), renders `content_fn` synchronously iff `open`.
  - Replace all `px(theme.radius_*)` across all listed files with `metrics::RADIUS_*`, all `mono_*_shadow` with `elevation_shadows(...)`, all raw `Duration::from_*` in `brand_mark.rs` / `progress.rs` with `motion::dur_*()`, and add 3-layer `focus_ring_shadows` to keyboard `:focus-visible` states on `MonoButton`, `MonoInput`, `MonoTextarea`, `MonoMenuRow`, `NavTabs`, `strip_tab`, `MonoBreadcrumb`.
  - Add doc comments on `AlertBanner`, `NavTabs`, `tab_strip`, `MonoBreadcrumb`, `InlineConfirm` recording verified `gpui-kit 0.11.0` gaps.

- [ ] **Step 1: Upgrade overlays & form controls (`modal_dialog`, `confirm_dialog`, `anchored_popover`, `switch`, `segmented_tabs`, `disclosure`)**
  Default static component unit tests in these files to `cx.set_reduce_motion(true)`; add dedicated `reduce_motion = false` virtual-clock tests for:
  - `switch_thumb_springs_between_states_and_snaps_on_reduce_motion`
  - `disclosure_lazy_content_fn_animates_expand_collapse_rapid_reversal_and_unmounts_when_absent` (Review Focus #1 & #3 & #4 RTL chevron)
  - `modal_and_popover_enter_animate_and_unmount_synchronously_on_close`
- [ ] **Step 2: Upgrade `button.rs` (`MonoButtonVariant::Field` + focus halo), `input.rs`, `menu_row.rs`, `badges.rs`, `tabs.rs`, `breadcrumb.rs`, `inline_confirm.rs`, `panel.rs`, `cover_art.rs`, `empty_state.rs`, `brand_mark.rs`, `progress.rs`**
  Ensure every file stays `<= 1200` non-test lines (keep `button.rs` & `modal_dialog.rs` cleanly under limit; split helper module if needed).

---

### Task 6: Add New Primitive-Backed Business Components (`rv-ui-kit`) & Update `rv-plugin-api` *(Parallel Wave 1D → Wave 1 Integration Gate)*

**Files:**
- Create: `crates/rv-ui-kit/src/components/surface_card.rs`
- Create: `crates/rv-ui-kit/src/components/selectable_card.rs`
- Create: `crates/rv-ui-kit/src/components/select.rs`
- Create: `crates/rv-ui-kit/src/components/code_card.rs`
- Create: `crates/rv-ui-kit/src/components/reveal_actions.rs`
- Modify (Coordinator integration step after Tasks 4, 5, 6 finish): `crates/rv-ui-kit/src/components/mod.rs`
- Modify (Coordinator integration step): `crates/rv-plugin-api/src/pane.rs`, `crates/rv-plugin-api/src/settings.rs`

**Interfaces:**
- Consumes: Task 3 (`theme`, `elevation`, `motion`), `gpui_kit::base::Radio`, `gpui_kit::component::select::{Select, SelectState, SelectDelegate}`, `MonoClipboard`.
- Produces (exported from `rv_ui_kit::components`):
  - `SurfaceVariant::{Stage, Recessed, Subtle, Elevated, Composer, Code, FloatingPill, DragGhost}`
  - `SurfaceCard::new(variant: SurfaceVariant, theme: MonoTheme)` + convenience constructors `::stage(theme)`, `::recessed(theme)`, `::subtle(theme)`, `::elevated(theme)`, `::composer(id, theme)`, `::code(theme)`, `::floating_pill(id, theme)`, `::drag_ghost(theme)`:
    - Builders: `.id(...)`, `.track_focus(&handle)` (always attaches `.test_support()` before `.track_focus()`!), `.aria_label(...)`, `.role(...)`, `.border_override(Hsla)`, `.focused(bool)` (for `Composer`: animates `composer_shadows_lerp` over `transition_base()` + `focus_ring_shadows` on keyboard focus), `.animated_enter(bool)` (for `FloatingPill`), `Styled`, `ParentElement`.
  - `SelectableCard::new(id: impl Into<ElementId>, theme: MonoTheme)` (wraps `gpui_kit::base::Radio`):
    - Builders: `.checked(bool)`, `.highlighted(bool)`, `.set_position(pos, size)`, `.accessibility_label(...)`, `.radius(Pixels)`, `.on_change(impl Fn(&bool, &mut Window, &mut App) + 'static)`, `.on_double_click(impl Fn(&mut Window, &mut App) + 'static)`, `Styled`, `ParentElement`.
    - Paints selected/highlighted/rest fill & border, Dark inset rim, hover elevation/border, and 3-layer `focus_ring_shadows` on `:focus-visible`.
  - `MonoSelect<D: SelectDelegate>`:
    - `MonoSelect::new(state: &Entity<SelectState<D>>, theme: MonoTheme)` + `.id(...)`, `.size(MonoInputSize)`, `.accessibility_label(...)`, `.disabled(bool)`, `Styled`.
    - Wraps `gpui_kit::component::select::Select` with `.appearance(false)` and `MonoInput`-matched `surface_field`, `input_border`, `RADIUS_SM`/`RADIUS_MD`, hover `surface_menu_hover`, and 3-layer `focus_ring_shadows` on keyboard focus.
  - `CodeCard::new(id: impl Into<ElementId>, language: impl Into<SharedString>, copy_value: impl Into<SharedString>, theme: MonoTheme)`:
    - Builders: `.lang_id(...)`, `.copy_id(...)`, `.copy_label(...)`, `.copied(bool)`, `.on_copied(...)`, `.scroll_handle(...)`, `.body(impl IntoElement)`, `Styled`.
    - Built on `SurfaceCard::code` + standardized `bg_chrome` header with `divider_subtle` bottom hairline, truncated language label, `MonoClipboard`, and horizontal scroll viewport.
  - `RevealActions::new(id: impl Into<ElementId>, visible: bool)`:
    - Builders: `.hovered(bool)`, `.immediate(bool)` (e.g., keyboard `:focus-within` or active copied state), `.track_focus(&handle)` (`.test_support()` first!), `Styled`, `ParentElement`.
    - Uses `motion::sample_hover_reveal` (`100 ms` hover delay + `120 ms EASE_SNAP` in, `0 ms` immediate when `immediate` or focused, `60 ms` fast fade-out; instant under `reduce_motion`).

- [ ] **Step 1: Implement `surface_card.rs`, `selectable_card.rs`, `select.rs`, `code_card.rs`, `reveal_actions.rs` with unit tests**
  Include virtual-clock tests for `SurfaceCard::composer` focus-shadow interpolation and `RevealActions` (`100 ms` hover delay vs `0 ms` immediate vs `60 ms` hide vs `reduce_motion = true`).
- [ ] **Step 2 (Coordinator): Wire `crates/rv-ui-kit/src/components/mod.rs` (remove `radio_group`, export all 5 new components) & migrate `crates/rv-plugin-api/src/{pane.rs, settings.rs}`**
  Replace raw `.border_1()` in `pane.rs:78` with `SurfaceCard::recessed` / `metrics::RADIUS_SM`, and `px(theme.radius_*)` in `pane.rs` & `settings.rs` with `metrics::RADIUS_*`.
- [ ] **Step 3 (Wave 1 Verification Gate — Coordinator):**
  Run:
  ```bash
  CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core -p rv-ui-kit -p rv-plugin-api
  CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-core -p rv-ui-kit -p rv-plugin-api --all-targets -- -D warnings
  ```
  Expected: 100% PASS, 0 warnings. Review every Wave 1 diff before starting Wave 2.

---

## Wave 2 — Full App & Plugin Convergence (4 Parallel Disjoint Slices)

### Task 7: Migrate `rv-plugin-chat` onto New Primitives & Components *(Parallel Wave 2A)*

**Files:**
- Modify: `crates/plugins/chat/src/composer.rs`
- Modify: `crates/plugins/chat/src/code_block.rs`
- Modify: `crates/plugins/chat/src/thinking_trace.rs`
- Modify: `crates/plugins/chat/src/message_actions.rs`
- Modify: `crates/plugins/chat/src/message_list.rs`
- Modify: `crates/plugins/chat/src/tool_card.rs`
- Modify: `crates/plugins/chat/src/write_receipt.rs`
- Modify: `crates/plugins/chat/src/empty_state.rs`
- Modify: `crates/plugins/chat/src/header.rs`
- Modify: `crates/plugins/chat/src/history_menu.rs`
- Modify: `crates/plugins/chat/src/model_effort.rs`
- Modify: `crates/plugins/chat/src/settings/mcp/detail.rs`
- Modify: `crates/plugins/chat/src/settings/skills/detail.rs`

**Interfaces:**
- Consumes: `SurfaceCard`, `CodeCard`, `RevealActions`, `Disclosure::content_fn`, `elevation::focus_ring_shadows`, `motion::{dur_pulse, dur_shimmer}`, `theme::metrics::RADIUS_*`.
- Produces: Zero `.border_1()`, zero `mono_*_shadow`, zero `theme.radius_*`, zero raw `Duration::from_millis(...)` animations across `crates/plugins/chat/src/`.

- [ ] **Step 1: Migrate Composer, Code Blocks, Thinking Trace, Tool Card, Message Actions & Floating Jump Pill**
  - `composer.rs`: replace `chat-composer-pill` raw `div().border_1().shadow(...)` with `SurfaceCard::composer("chat-composer-pill", theme).focused(focused)`; replace attachment/queue card `.border_1()` at line 379 with `SurfaceCard::subtle`.
  - `code_block.rs`: delegate fenced code block framing/header/copy chrome to `CodeCard` while preserving `chat-code-lang-*`, `chat-code-copy-*`, `chat-code-scroll-*` IDs and `TextView::markdown` body.
  - `thinking_trace.rs`: switch `.when(open, |this| this.content(...))` to `.content_fn(...)` with `SurfaceCard::code`; set `ShimmerText::duration(motion::dur_shimmer())` (`3 s`) and active pulse dot `Animation::new(motion::dur_pulse()).repeat()` (`2 s`).
  - `tool_card.rs`: wrap card via `SurfaceCard::subtle` / `Disclosure::content_fn(...)`.
  - `message_actions.rs`: track hover state cleanly and wrap user/assistant action bars in `RevealActions` (`100 ms` hover delay, `0 ms` on copied or `actions_focused`, `60 ms` hide).
  - `message_list.rs`: replace floating jump-to-bottom pill wrapper with `SurfaceCard::floating_pill` + `animated_enter(true)`; replace markdown link `.focus_visible(|s| s.border_1().border_color(theme.accent))` (line 585) with `elevation::focus_ring_shadows(&theme, theme.bg)`.
  - `write_receipt.rs`, `settings/mcp/detail.rs` (also `.content_fn(...)`), `settings/skills/detail.rs`, `empty_state.rs`, `header.rs`, `history_menu.rs`, `model_effort.rs`: replace all remaining `.border_1()` cards with `SurfaceCard::subtle` / `SurfaceCard::recessed` / `SurfaceCard::code` and all `px(theme.radius_*)` with `metrics::RADIUS_*`.
- [ ] **Step 2: Verify `rv-plugin-chat`**
  Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-chat && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-plugin-chat --all-targets -- -D warnings`
  Expected: PASS, 0 warnings.

---

### Task 8: Migrate `rv-ui` Shell, Canvas, Layout, Dialogs & `ToastManager` State *(Parallel Wave 2B)*

**Files:**
- Modify: `crates/rv-ui/src/state.rs` (toast field type only)
- Modify: `crates/rv-ui/src/state/toasts.rs`
- Modify: `crates/rv-ui/src/layout/toast_overlay.rs`
- Modify: `crates/rv-ui/src/layout/top_titlebar.rs`
- Modify: `crates/rv-ui/src/layout/command_center.rs`
- Modify: `crates/rv-ui/src/canvas/item_view.rs`
- Modify: `crates/rv-ui/src/canvas/palette_popover.rs`
- Modify: `crates/rv-ui/src/dialogs/image_viewer_window.rs`
- Modify: `crates/rv-ui/examples/playground.rs`
- Modify: `crates/rv-ui/src/tests.rs`

**Interfaces:**
- Consumes: Task 4 (`ToastStack`, `ToastItem { status, .. }`, `toast_motion`), Task 5 (`ModalDialog`, `MonoButtonVariant::Field`), Task 6 (`SurfaceCard`), Task 3 (`elevation::elevation_shadows`, `metrics::RADIUS_*`).
- Produces:
  - `WorkbenchState::toasts` backed by `gpui_kit::base::ToastManager<u64, Toast>` (preserving `push_toast`, `push_toast_with_action`, `dismiss_toast`, `sync_retry_toast_timers`, `toasts()` view/iterator; advancing lifecycle clock smoothly, pausing auto-hide while hovered/focused or while `import_dialog.scanning` is active for retry toasts — Review Focus #3; settling `dismiss_toast` immediately when `cx.reduce_motion()` is `true`!).
  - `top_titlebar.rs` search trigger uses `MonoButton::new("command-center-trigger", ...).variant(MonoButtonVariant::Field).custom_content().build_base(theme)` (zero raw `.border_1()`!).
  - `command_center.rs` passes `.radius(rv_core::RADIUS_2XL)` (`20 px`) to `ModalDialog`.
  - `canvas/item_view.rs` frames cards with `SurfaceCard::stage` (handling `merge_target` / `selected` / `editing` border override cleanly; zero raw `.border_1()`!).
  - `dialogs/image_viewer_window.rs` replaces raw `BoxShadow::new(...)` at line 619 with `rv_ui_kit::elevation::elevation_shadows(ElevationLevel::ViewerStage, &theme)`.
  - `tests.rs` headless test harness sets `cx.set_reduce_motion(true)` by default, updates `theme.radius_*` references, and adds dedicated `reduce_motion = false` virtual-clock test `toast_manager_animates_enter_exit_and_pauses_retry_while_scanning` (Review Focus #3).

- [ ] **Step 1: Migrate `state.rs`, `state/toasts.rs`, and `layout/toast_overlay.rs` onto `gpui_kit::base::ToastManager`**
  Keep 4-second auto-hide (`Duration::from_secs(4)` — non-animation timer) and retry-toast pause while `import_dialog.scanning` or import modal is covered. Wire `ToastOverlay` to advance `ToastManager` and pass `ToastTransitionStatus` into `ToastItem`.
- [ ] **Step 2: Migrate `top_titlebar.rs`, `command_center.rs`, `canvas/item_view.rs`, `canvas/palette_popover.rs`, `dialogs/image_viewer_window.rs`, `examples/playground.rs`, and `tests.rs`**
  Remove every raw `BoxShadow::new`, every `px(theme.radius_*)`, and every card `.border_1()` (only `image_viewer_window.rs` always-dark toolbar/button/stage keeps its 3 documented `[DOMAIN_EXCEPTION]` borders).

---

### Task 9: Migrate `rv-ui` Settings & Welcome Modules *(Parallel Wave 2C)*

**Files:**
- Modify: `crates/rv-ui/src/settings/appearance.rs`
- Modify: `crates/rv-ui/src/settings/general.rs`
- Modify: `crates/rv-ui/src/settings/about.rs`
- Modify: `crates/rv-ui/src/settings/mod.rs`
- Modify: `crates/rv-ui/src/settings/search_results.rs`
- Modify: `crates/rv-ui/src/settings/tests.rs`
- Modify: `crates/rv-ui/src/welcome/mod.rs`
- Modify: `crates/rv-ui/src/welcome/presets.rs`

**Interfaces:**
- Consumes: `SelectableCard`, `MonoSelect`, `SurfaceCard`, `Disclosure::content_fn`, `metrics::RADIUS_*`.
- Produces: Zero hand-styled `Radio` cards, zero raw `Select` `.border_1()`, zero `px(theme.radius_*)` across `settings/` and `welcome/`.

- [ ] **Step 1: Migrate `settings/appearance.rs` & `welcome/{mod,presets}.rs` onto `SelectableCard` and `SurfaceCard`**
  - Replace hand-styled `Radio::new(...)` theme cards (`appearance.rs:256-285`) and layout preset cards (`presets.rs:125-162`) with `SelectableCard` (preserving `settings-color-theme-*` and preset control IDs, double-click confirm in `presets.rs`, and `set_position`).
  - Replace `welcome/mod.rs:308` raw card `.border_1()` with `SurfaceCard::elevated` / `SurfaceCard::recessed`.
  - Miniature preview swatch rects (`appearance.rs:187,220,229` & `presets.rs:179,241`) stay as documented miniature-swatch `[DOMAIN_EXCEPTION]`s.
- [ ] **Step 2: Migrate `settings/general.rs` (`MonoSelect`), `settings/about.rs` (`SurfaceCard` + `Disclosure::content_fn`), `settings/mod.rs`, `settings/search_results.rs`, and `settings/tests.rs`**
  Default static `settings/tests.rs` helper to `cx.set_reduce_motion(true)`.

---

### Task 10: Migrate Remaining Plugins & Plugin UI Test Harness *(Parallel Wave 2D)*

**Files:**
- Modify: `crates/plugins/library/src/worklist_tabs.rs`
- Modify: `crates/plugins/library/src/table/column_ghost.rs`
- Modify: `crates/plugins/library/src/table/row_ghost.rs`
- Modify: `crates/plugins/library/src/table/header.rs`
- Modify: `crates/plugins/library/src/table/mod.rs` (verify single drag-over `[DOMAIN_EXCEPTION]`)
- Modify: `crates/plugins/transcode/src/dispatch_view.rs`
- Modify: `crates/plugins/transcode/src/queue_view.rs`
- Modify: `crates/plugins/properties/src/batch/rules_view.rs`
- Modify: `crates/plugins/properties/src/batch/form_view.rs`
- Modify: `crates/plugins/lyrics/src/editor_tap.rs`
- Modify: `crates/plugins/cover-viewer/src/gallery.rs`
- Modify: `crates/plugins/cover-viewer/src/view.rs`
- Modify: `crates/rv-ui/tests/plugins/mod.rs` (or shared test harness) & `crates/rv-ui/tests/plugins/transcode.rs` (and any plugin test touching `reduce_motion` or `MonoRadioGroup`)

**Interfaces:**
- Consumes: `gpui_kit::base::RadioGroup`, `SurfaceCard`, `CoverArt`, `elevation::focus_ring_shadows`, `metrics::RADIUS_*`.
- Produces: Zero `MonoRadioGroup` references, zero raw `.border_1()` card/ghost/focus-slot hacks across all remaining plugins.

- [ ] **Step 1: Migrate `library`, `transcode`, `properties`, `lyrics`, and `cover-viewer`**
  - `library/src/table/{column_ghost,row_ghost}.rs`: replace raw bordered `div()` with `SurfaceCard::drag_ghost`.
  - `library/src/table/header.rs` (lines 194, 422): replace transparent `.border_1()` focus-slot hacks with `elevation::focus_ring_shadows(&theme, theme.bg_chrome)` (zero layout shift, zero `.border_1()`!).
  - `library/src/worklist_tabs.rs:484`: replace raw `.border_1()` with `SurfaceCard::subtle`.
  - `transcode/src/dispatch_view.rs`: replace `MonoRadioGroup::new(...)` with `gpui_kit::base::RadioGroup::new(...)`; replace raw card `.border_1()` (lines 340, 496) and `queue_view.rs:200` with `SurfaceCard::recessed` / `SurfaceCard::subtle`.
  - `properties/src/batch/{rules_view,form_view}.rs`: replace raw card `.border_1()` (`rules_view.rs:33`) with `SurfaceCard::recessed` and cover preview frame (`form_view.rs:302`) with `CoverArt` / `SurfaceCard::recessed`.
  - `lyrics/src/editor_tap.rs:171`: replace raw `.border_1()` with `SurfaceCard::recessed`; replace `px(theme.radius_*)` across `lyrics` and `cover-viewer`.
- [ ] **Step 2: Update `crates/rv-ui/tests/plugins/`**
  - Set `cx.set_reduce_motion(true)` in the shared plugin UI test harness.
  - Update `crates/rv-ui/tests/plugins/transcode.rs:241-246` to verify `Role::RadioGroup` on `transcode-dispatch-presets-{tab}` via `window.debug_a11y_tree_json()` (matching Decision #12).
- [ ] **Step 3 (Wave 2 Integration Verification Gate — Coordinator):**
  Run:
  ```bash
  CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run --workspace --profile ci -E 'not binary(=rendering)'
  CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run --locked -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'
  ```
  Expected: 100% PASS across all 24 workspace crates and all plugin UI integration suites.

---

## Wave 3 — Mechanical Guardrails, Offscreen Pixel & Motion Verification, Docs (2 Parallel Disjoint Slices)

### Task 11: Strengthen `xtask` Rules 5 & 9 + Update `AGENTS.md` *(Parallel Wave 3A)*

**Files:**
- Modify: `xtask/src/rules/component.rs`
- Modify: `xtask/src/rules/design_tokens.rs`
- Modify: `AGENTS.md`

**Interfaces:**
- Consumes: Final converged workspace after Wave 2 (exact count of residual `[DOMAIN_EXCEPTION]` `.border_1(` sites).
- Produces:
  - **Rule 5 (`component.rs`) additions**:
    - Ban outside `crates/rv-ui-kit/src/`: `BoxShadow::new(`, `Radio::new(`, `mono_composer_shadow`, `mono_popover_shadow`, `mono_modal_shadow`.
    - Ban `anchored(` **workspace-wide including `crates/rv-ui-kit/src/components/`** (since `ContextPopup` now uses `gpui_kit::base::Positioner::corner`).
    - Add `RAW_BORDER_EXCEPTION_CAPS` scanning `.border_1(` outside `crates/rv-ui-kit/src/components/` with exact zero-growth caps ONLY for:
      - `crates/rv-ui/src/dialogs/image_viewer_window.rs` (cap 3: always-dark toolbar, button, stage frame)
      - `crates/rv-ui/src/settings/appearance.rs` (cap 3: miniature theme swatch rects)
      - `crates/rv-ui/src/welcome/presets.rs` (cap 2: miniature layout diagram rects)
      - `crates/plugins/library/src/table/mod.rs` (cap 1: Decision #6 virtual table drag-over outline)
  - **Rule 9 (`design_tokens.rs`) additions**:
    - Reject raw numeric-literal animation durations (`Duration::from_millis(<literal>)`, `Duration::from_secs(<literal>)`, `Duration::from_secs_f32(<literal>)`) inside animation/motion call arguments (`Animation::new`, `Transition::new`, `ShimmerText::duration`, `with_animation`) in UI production code outside `crates/rv-ui-kit/src/motion.rs` (leaves computed `Duration::from_secs_f32(cycle_secs)` in `marquee_text.rs` and non-animation timers like 4 s toast expiry and debounce untouched — Review Focus #5).
    - Verify `.agents/skills/ui-component-primitives/SKILL.md` and `.claude/skills/ui-component-primitives/SKILL.md` both exist and are byte-identical.
  - **`AGENTS.md` §4 & §7**: Update component catalog, design-token section (motion + elevation + concentric radii), Skill reference, and Rules 5 & 9 descriptions.

- [ ] **Step 1: Add mutation unit tests in `xtask/src/rules/{component.rs, design_tokens.rs}`**
  Test that:
  - Raw `BoxShadow::new`, `Radio::new`, `mono_composer_shadow`, unallowlisted `.border_1()`, and `anchored(` inside `rv-ui-kit/src/components/` are rejected by Rule 5.
  - Raw `Animation::new(Duration::from_millis(150))` / `Transition::new(Duration::from_millis(200))` in UI production code is rejected by Rule 9, while `Duration::from_secs(4)` in a timer/debounce passes cleanly (Review Focus #5).
  - Mismatched or missing `.agents/skills/ui-component-primitives/SKILL.md` vs `.claude/skills/ui-component-primitives/SKILL.md` fails Rule 9.
- [ ] **Step 2: Implement Rules 5 & 9 extensions and update `AGENTS.md`**
- [ ] **Step 3: Verify `xtask` self-tests and live guardrails**
  Run: `bash scripts/guardrails.sh --selftest`
  Expected: PASS (0 errors, 0 unexpected warnings).

---

### Task 12: Offscreen GPU Rendering Probes & Dedicated Virtual-Clock Motion Suite *(Parallel Wave 3B)*

**Files:**
- Modify: `crates/rv-ui/tests/rendering.rs`
- Create: `crates/rv-ui-kit/tests/motion_primitives.rs`

**Interfaces:**
- Consumes: All new `rv-ui-kit` elevation, rim, focus halo, motion, and business components (`SurfaceCard`, `SelectableCard`, `MonoSelect`, `CodeCard`, `RevealActions`, `ToastStack`, `Disclosure`, `MonoSwitch`).
- Produces:
  - `rendering.rs`: `headless_context()` sets `cx.set_reduce_motion(true)` for deterministic settled captures; adds offscreen Metal/WGPU pixel probes asserting:
    1. Dark-mode `SurfaceCard::stage` & `SurfaceCard::elevated` paint a visible 1 px inset rim highlight inside the card edge on both `StudioStone` and `ObsidianMono`, while Light mode does not (Review Focus #2).
    2. Keyboard-focused `MonoButton` / `MonoInput` / `SelectableCard` paint a visible multi-layer `focus_ring_shadows` halo outside the 1 px border (Review Focus #2).
    3. `CodeCard`, `SelectableCard`, `MonoSelect`, and `SurfaceCard::composer` render cleanly with zero text overlap in `en-US`, `zh-Hans`, and `ar` (RTL) (Review Focus #4).
  - `crates/rv-ui-kit/tests/motion_primitives.rs`: Dedicated `reduce_motion = false` virtual-clock integration suite (`#[gpui_kit::test]`) testing `MonoSwitch` spring overshoot, `Disclosure::content_fn` expand/collapse/rapid-reversal/RTL-chevron, `RevealActions` `100 ms` hover delay / `0 ms` focus / `60 ms` hide, `SurfaceCard::composer` focus shadow transition, `ModalDialog`/`AnchoredPopover`/`ContextPopup` enter + synchronous close, and `reduce_motion = true` instant-settle parity (Review Focus #1, #3, #4).

- [ ] **Step 1: Update `crates/rv-ui/tests/rendering.rs` and add pixel probes**
- [ ] **Step 2: Write `crates/rv-ui-kit/tests/motion_primitives.rs`**
- [ ] **Step 3: Run rendering & motion tests**
  Run:
  ```bash
  CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui-kit --test motion_primitives
  CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test rendering
  ```
  Expected: 100% PASS.

---

## Final Full-Workspace Gate (Coordinator)

- [ ] **Gate 1 — Structural Guardrails & Mutation Self-Tests:** `bash scripts/guardrails.sh --selftest`
- [ ] **Gate 2 — Dual-Backend Clippy (`gpui-fast` + `gpui-pre` + Windows) & `cargo machete`:** `bash scripts/guardrails.sh --lint`
- [ ] **Gate 3 — Full Workspace Unit & Integration Tests:** `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run --workspace --profile ci -E 'not binary(=rendering)'`
- [ ] **Gate 4 — All Plugin UI Tests:** `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run --locked -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'`
- [ ] **Gate 5 — Offscreen GPU Pixel Verification:** `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test rendering`
