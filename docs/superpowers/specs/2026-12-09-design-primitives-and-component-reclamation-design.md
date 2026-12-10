# Design Primitives Overhaul, Component Reclamation & Anti-Hand-Rolling Enforcement

- **Date**: 2026-12-09
- **Status**: Approved (Builder Check Completed — Clean Breaking Design, Zero Compatibility Shims)
- **Execution Mode**: Direct on current branch in current working directory (no `git worktree`); orchestrated by coordinator with parallel `claude -p --model sonnet --effort max` implementation waves on strictly disjoint crate/file slices.
- **Reference Audit**: `claude.ai` full-module design, motion, animation, and material audit (CDS Light/Dark ring polarity, dual-layer shadows, 3-layer focus halo, 4-tier durations, cubic-bezier & spring curves, concentric radii, delayed hover reveals).
- **Scope**: `crates/rv-core`, `crates/rv-ui-kit`, `crates/rv-plugin-api`, `crates/plugins/*`, `crates/rv-ui`, `xtask`, `.agents/skills/`, `.claude/skills/`, `AGENTS.md`

---

## 1. Intent & Why

Reelvox recently unified its 10 WCAG-AA color themes and L0–L3 surface hierarchy (`2026-12-08`), but two structural gaps still prevent the application from achieving cohesive, tactile `claude.ai`-caliber craft:

1. **Incomplete Design Primitives (Material Depth & Motion)**:
   - `crates/rv-core/src/tokens/` defines color ramps, spacing, type sizes, and control heights, but has **zero motion primitives** (durations, easing curves, spring configs) and **zero elevation geometry tokens**. Legacy fractional radii (`RADIUS_2XL = 16.8`, `RADIUS_3XL = 21.6`, `RADIUS_4XL = 26.4`) and stale `src/styles/tokens.css` doc comments remain unused.
   - `crates/rv-ui-kit/src/motion.rs` is only 7 lines (`should_animate(cx)`). Almost every interactive component (`ModalDialog`, `AnchoredPopover`, `ContextPopup`, `ToastStack`, `MonoSwitch`, `MonoSegmentedTabs`, `Disclosure`, message hover action bars) snaps instantaneously in 0 frames, despite `gpui-base 0.11.0` already shipping a full motion engine (`Transition`, `Easing::cubic_bezier`, `Spring`, `Presence`, `MotionReveal`) and both `gpui-fast 0.1.19` and `gpui-pre 0.3.14` supporting `BoxShadow::inset()` + `spread_radius()`.
   - `crates/rv-ui-kit/src/theme.rs` provides only 3 single-layer drop-shadow helpers (`mono_composer_shadow`, `mono_popover_shadow`, `mono_modal_shadow`), with no contact+ambient shadow stack, no Light-outer / Dark-inset 1 px hairline rim polarity, and no 3-layer keyboard focus halo.
2. **Hand-Rolled Component & Chrome Bypasses Undermine Primitive Guarantees**:
   - Inside `crates/rv-ui-kit/src/components/`, several Layer-2 components duplicate or bypass `gpui-base 0.11.0` primitives that now exist upstream:
     - `MonoRadioGroup` duplicates `gpui_kit::base::RadioGroup` byte-for-byte.
     - `ToastStack` hand-rolls `deferred(div())` instead of delegating to `gpui_kit::base::ToastStack` + `ToastMotion`.
     - `ContextPopup` uses raw `deferred(anchored())` instead of `gpui_kit::base::Positioner::corner`.
   - Across `crates/rv-ui`, `crates/rv-plugin-api`, and `crates/plugins/*`, ~35+ call sites hand-style bordered/shadowed cards, radio cards, code blocks, composer frames, and floating action pills directly on raw `div()` / `gpui_kit::base::Radio` (`.border_1()`, `.shadow(...)`, `BoxShadow::new(...)`). Because business code paints its own borders and shadows instead of consuming component-library surfaces, reorganizing design primitives cannot guarantee consistent look, material polarity, focus halos, or motion across the app.

This project completes Reelvox's design-primitive layer (material, elevation, focus halo, concentric radii, and motion), reclaims hand-rolled components into `gpui-kit` and `rv-ui-kit`, adds the missing primitive-backed business components to `rv-ui-kit`, migrates all app and plugin call sites onto them, and locks the architecture permanently with both a TDD-verified Agent Skill and strengthened `xtask` guardrails.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
1. **Complete Pure-Data Design Primitives (`crates/rv-core/src/tokens/`)**:
   - Preserve all 10 curated `ColorThemeId` WCAG-AA themes (`>= 4.5:1` across all 20 Light/Dark palettes).
   - Add semantic material/rim/focus-halo/elevation color tokens to `ThemeTokens`, reorganize shadow tokens into typed elevation levels, clean up concentric radii (`2/4/6/8/12/14/20/9999 px`), and remove unused fractional radii and stale CSS comments.
   - Add pure-data **Motion & Elevation primitive modules** (`tokens/motion.rs`, `tokens/elevation.rs`) defining the 4-tier duration scale (`60 / 120 / 200 / 300 ms`), hover-reveal delay (`100 ms`), ambient cycles (`3000 ms` shimmer, `2000 ms` pulse, `9000 ms` reel spin), cubic-bezier curves (`EASE_OUT`, `EASE_SNAP`, `EASE_OVERSHOOT`, `EASE_STANDARD`, `EASE_SHIMMER`), spring specs (`SPRING_SNAP`, `SPRING_PANEL`), and dual-layer elevation geometry (`Flat`, `Card`, `ComposerRest`, `ComposerFocus`, `Popover`, `Modal`, `ViewerStage`).
2. **GPUI Projection Modules (`crates/rv-ui-kit/src/{theme.rs, elevation.rs, motion.rs}`)**:
   - `elevation.rs`: Projects `ElevationLevel` into dual-layer contact+ambient `Vec<BoxShadow>` with Light outer hairline border vs Dark `1 px` `BoxShadow::inset()` rim highlight, plus 3-layer `focus_ring_shadows(&MonoTheme)` (`1 px` inner page-bg gap + `1 px` spread accent ring + `6 px` blur `focus_halo`). Compiles identically on both `gpui-fast` and `gpui-pre`.
   - `motion.rs`: Exposes typed duration, easing, `Transition`, `Spring`, `Presence` + `MotionReveal`, enter micro-slide/fade (`overlay_enter`, `popover_enter`), and delayed hover reveal (`hover_reveal_opacity`) built on `gpui_kit::base::motion` and `gpui_kit::{Animation, SpringAnimation}`, honoring `cx.reduce_motion()` everywhere.
3. **Reclaim Hand-Rolled Components & Upgrade `rv-ui-kit/src/components/`**:
   - Delete duplicate `MonoRadioGroup` (`radio_group.rs`) and use `gpui_kit::base::RadioGroup` directly; migrate `ToastStack` + `WorkbenchState::toasts` onto `gpui_kit::base::{ToastStack, ToastStackState, ToastMotion, ToastManager}` (Sonner collapsed overlapping deck with hover/focus spring expand + enter/exit motion, keeping our `Role::Status` + `Live::Polite` row element instead of `base::Toast`'s hardcoded `Role::Alert`); migrate `ContextPopup` onto `gpui_kit::base::Positioner::corner`.
   - Upgrade existing Layer-2 components (`ModalDialog`, `AnchoredPopover`, `ContextPopup`, `MonoSwitch`, `MonoSegmentedTabs`, `Disclosure` with lazy `.content_fn(...)`, `MonoButton` adding `MonoButtonVariant::Field`, `MonoInput`, `MonoTextarea`, `MonoMenuRow`, `AlertBanner`, `NavTabs`, `tab_strip`, `MonoBreadcrumb`, `InlineConfirm`, `Panel`) onto the new elevation, rim, focus-halo, and motion primitives.
   - Add missing primitive-backed business components to `rv-ui-kit`: `SurfaceCard` (unified L1/recessed/elevated/composer/code/floating-pill/drag-ghost surface primitive), `SelectableCard` (backed by `gpui_kit::base::Radio`), `MonoSelect` (wrapping `gpui_kit::component::select::Select`), `CodeCard`, and `RevealActions` (Claude-style `100 ms` hover delay / `0 ms` keyboard focus / `60 ms` exit action bar).
4. **Full App & Plugin Convergence**:
   - Migrate every hand-styled `.border_1()` card/composer/code/radio/floating-pill chrome and raw `BoxShadow::new(...)` across `rv-ui`, `rv-plugin-api`, and `crates/plugins/*` onto `rv-ui-kit` components and `rv_ui_kit::{elevation, motion}` primitives.
5. **Permanent Anti-Hand-Rolling Enforcement (Skill + `xtask`)**:
   - Author and pressure-test a project discipline Skill `ui-component-primitives` installed identically at `.agents/skills/ui-component-primitives/SKILL.md` (Antigravity) and `.claude/skills/ui-component-primitives/SKILL.md` (Claude CLI).
   - Strengthen `xtask` Rule 5 (`component.rs`) and Rule 9 (`design_tokens.rs`) to forbid raw `BoxShadow::new`, raw animation `Duration::from_*`, raw `gpui_kit::base::Radio::new` outside `rv-ui-kit`, raw `anchored(` even inside `rv-ui-kit`, unallowlisted raw `.border_1()` card chrome in app/plugins, and skill-mirror drift.

### Non-Goals
- Replacing or re-hueing the 10 built-in `ColorThemeId` palettes (WCAG-AA `>= 4.5:1` invariants stay intact).
- Reopening settled performance decisions in `docs/project-decisions.md`: Decision #6 (`TrackTableView` stays on `uniform_list`, NOT `DataTable`), modular `Canvas` grid solver (`rv-core/src/canvas`), `PlotCanvas` audio scopes, or `ImageViewerWindow` full-bleed stage (these stay as domain widgets while strictly consuming `rv-core`/`rv-ui-kit` primitives).
- Faking per-div CSS `backdrop-filter: blur(...)`, arbitrary `div` 2D `scale(...)` transforms, SVG `<feTurbulence>` paper grain, or variable-font `GRAD` axes not supported by GPUI `0.11`.
- Creating git worktrees or maintaining backwards-compatible shims for renamed/replaced internal APIs.

### Anti-Goals
- **Zero compatibility shims**: Old helpers (`mono_composer_shadow`, `mono_popover_shadow`, `mono_modal_shadow`, `RADIUS_2XL = 16.8`, `RADIUS_3XL`, `RADIUS_4XL`) are deleted, not deprecated or aliased.
- **Zero animated test flakiness**: Headless interaction tests must never fail due to delayed unmount ghost hitboxes, and offscreen rendering tests (`rendering.rs`) must capture deterministic settled frames.
- **Zero shallow pass-through wrappers**: Every component added to `rv-ui-kit` must genuinely own semantic surface/material/focus/accessibility/RTL/motion behavior, not wrap a bare unstyled `div()`.

---

## 3. Approaches Considered

| Approach | Summary | Trade-offs | Decision |
| :--- | :--- | :--- | :--- |
| **A (Chosen)** | Primitives-First (`rv-core` + `rv-ui-kit`) + reclaim `gpui-kit` foundations + add missing business surface components in `rv-ui-kit` + migrate all app/plugins + Skill & `xtask` enforcement, preserving 10 WCAG-AA theme hues and Decision #6 | Cleanly guarantees primitives across the entire app in one coordinated pass; ideal for parallel disjoint Claude CLI waves; zero palette regressions or fragile upstream hacks | **Selected by user** |
| **B (Rejected)** | Approach A + rewrite all 10 theme palettes into `claude.ai`'s neutral ink CTA (`#191919`/`#efefef`) & force `NavTabs`/`tab_strip`/`MonoBreadcrumb` back into `gpui-component` | Overturns 12-08 approved 10-theme design; collides with verified upstream gaps (private `FocusHandle` in `Base Tab`, index-rewritten IDs & missing drag-reorder in `TabBar`, non-focusable `BreadcrumbItem`) | Rejected |
| **C (Rejected)** | Primitives + `rv-ui-kit` reclamation + Skill/guardrails only; lock existing app hand-rolls under zero-growth caps and migrate only Chat/Settings/Canvas now | Smaller initial diff, but leaves remaining plugins on legacy hand-rolled borders and static interactions, failing the user's goal of guaranteeing primitives app-wide | Rejected |

---

## 4. Constraints & Architectural Invariants

1. **Crate DAG (`AGENTS.md §2`, Rule 1)**: `rv-core` (Tier 0) stays 100% pure Rust with **zero** GPUI dependencies and zero foreign public types (Rule 8). All GPUI projections (`Hsla`, `Pixels`, `BoxShadow`, `Animation`, `Transition`, `Spring`, `Presence`, `MotionReveal`) live in `rv-ui-kit` (Tier 4).
2. **Dual GPUI Backend Parity**: Every change must pass strict Clippy (`-D warnings`) on **both** default `gpui-fast` (`0.11.0` / `0.1.19`) and `--no-default-features` `gpui-pre` (`0.3.14`), plus `x86_64-pc-windows-gnu` check (`scripts/guardrails.sh --lint`). Verified: `BoxShadow { color, offset, blur_radius, spread_radius, inset }` exists identically on both backends.
3. **Safety & Lint Policy (Rules 1, 2, §5)**: `#![forbid(unsafe_code)]`, `[lints] workspace = true`, `missing_debug_implementations`, `unreachable_pub`, zero production `.unwrap()` / `.panic!()`.
4. **UI Testing & Size Discipline (Rule 3)**: `.test_support()` strictly before `.track_focus(&handle)` on every interactive element; every production UI `.rs` file stays `<= 1200` non-test lines; preserve stable test IDs, AccessKit roles, RTL (`ar`) mirroring, and keyboard navigation.
5. **Color Construction Boundary (Rule 9)**: `crates/rv-ui-kit/src/theme.rs` remains the **only** UI file permitted to construct raw colors (`rgba_to_hsla` / `hsla`). `elevation.rs` and all components combine only `MonoTheme` `Hsla` tokens (plus `.opacity(...)`).
6. **Engine-Specific Motion & Test Determinism Contract**:
   - GPUI `TestAppContext` and `HeadlessAppContext` default to `reduce_motion = false`.
   - **Rule for overlay close**: `ModalDialog`, `AnchoredPopover`, and `ContextPopup` animate **enter** smoothly (`opacity 0 -> 1` + `4–6 px` micro-slide) while keeping interactive hitboxes/focus live on frame 1, and unmount **synchronously** when `open == false` so Escape/dismiss immediately restores focus without ghost hitboxes.
   - **Rule for `Disclosure` reveal/collapse**: `Disclosure` accepts a lazy `.content_fn(move |window, cx| ...)` callback alongside `.content(...)`. When `!cx.reduce_motion()`, it runs `Presence` (`enter: 200 ms EASE_OUT`, `exit: 120 ms EASE_SNAP`) + `MotionReveal`, invoking `content_fn` only while `sample.should_render()` and unmounting cleanly once `Absent` (zero hidden DOM when closed). When `cx.reduce_motion()` is `true`, it bypasses `MotionReveal` completely (zero `0 px` frame-1 clip) and mounts/unmounts synchronously.
   - **Rule for `ToastStack` + `ToastManager`**: `WorkbenchState::toasts` delegates lifecycle to `gpui_kit::base::ToastManager` (`DURATION_BASE_MS` enter / `DURATION_SNAP_MS` exit). Under `cx.reduce_motion()`, transitions settle synchronously (0 ms) so dismiss immediately removes the toast from the tree; under `!cx.reduce_motion()`, toasts animate enter, Sonner collapsed-deck hover/focus expand, and exit cleanly.
   - **Rule for test harnesses**: Static interaction & offscreen pixel test harnesses (`rv-ui-kit` component test helpers, `rv-ui` / `plugins` harnesses, and `rendering.rs` `headless_context()`) default to `cx.set_reduce_motion(true)` so frame-1 visibility, viewport clamping, and settled screenshot assertions stay 100% deterministic without hacking live animations. A dedicated virtual-clock motion test suite explicitly sets `cx.set_reduce_motion(false)` and steps `cx.background_executor().advance_clock(...)` to verify intermediate frames (`0 < p < 1`), settled end states (`p == 1.0`), delayed hover reveal, ToastManager enter/exit, Disclosure expand/collapse unmount, and `reduce_motion = true` instant-settle parity.
7. **Direct Workspace Execution**: No `git worktree`. Parallel Claude CLI tasks must own **strictly disjoint files/crates** per wave; coordinator runs full `guardrails.sh`, `cargo clippy`, `cargo nextest`, and `rendering` checks between waves and fixes any integration issues before dispatching the next wave.

---

## 5. Detailed Design

### 5.1 Layer 0 — Pure-Data Design Primitives (`crates/rv-core/src/tokens/`)

Reorganize `crates/rv-core/src/tokens/` into four focused submodules (all re-exported at `rv_core::*`):

```text
crates/rv-core/src/tokens/
├── mod.rs         # RgbaColor, ThemeTokens, typography, spacing, concentric radii, control/icon scales, WCAG tests
├── primitives.rs  # LightNeutralPrimitives, DarkNeutralPrimitives, AccentPrimitives, StatusPrimitives, token builders
├── palettes.rs    # 10 curated WCAG-AA ColorThemeId palettes (unchanged hues/contrast)
├── motion.rs      # Durations (ms), delays, ambient cycles, BezierSpec, SpringSpec
└── elevation.rs   # ElevationLevel, ShadowLayerSpec, ElevationSpec, FocusHaloSpec
```

#### A. Concentric Radius Scale (`tokens/mod.rs`)
Delete unused legacy constants `RADIUS_2XL = 16.8`, `RADIUS_3XL = 21.6`, `RADIUS_4XL = 26.4` and stale `src/styles/tokens.css` comments. Replace with concentric 2 px-grid steps aligned to `outer = inner + pad`:

| Token | Value (px) | Concentric Role |
| :--- | :--- | :--- |
| `RADIUS_2XS` | `2.0` | Hairline bars, progress tracks, swatch minis |
| `RADIUS_XS` | `4.0` | Keycaps (`MonoKbd`), inline code, compact badges |
| `RADIUS_SM` | `6.0` | Compact buttons (`Xs`), menu rows, segmented inner pill, nested chips |
| `RADIUS_MD` | `8.0` | Default buttons (`Sm`/`Md`), inputs, inset cards, stage cards, selectable cards |
| `RADIUS_LG` | `12.0` | Chat bubbles, code cards, tool cards, panels |
| `RADIUS_XL` | `14.0` | Popovers, context menus, AI composer (`RADIUS_MD + SPACE_6`), standard modals, toasts |
| `RADIUS_2XL` | `20.0` | Command palette & wide modal dialogs (`RADIUS_XL + SPACE_6`) |
| `RADIUS_FULL` | `9999.0` | Pills, circular icon buttons, switches, dots |

Project **all** steps (`RADIUS_2XS` through `RADIUS_2XL` and `RADIUS_FULL`) into `rv_ui_kit::theme::metrics`. Remove the redundant `radius_sm/md/lg/xl: f32` fields on `MonoTheme` *(builder note: keep or remove cleanly — see §5.1 Decision Call: remove `MonoTheme::radius_*` so `metrics::RADIUS_*` is the single GPUI radius accessor, eliminating `px(theme.radius_lg)` duplication)*.

#### B. Material, Rim & Shadow Tokens (`tokens/mod.rs` & `tokens/primitives.rs`)
Add to `ThemeTokens` (and mirror in `MonoTheme`), keeping all 10 palettes WCAG-AA compliant:
- `ring_rim: RgbaColor`: Surface hairline rim — Light: `rgba(0, 0, 0, 0.0)` (Light relies on outer `card_border`/`border_strong`); Dark: `rgba(255, 255, 255, 0.065)` (`1 px` `inset` rim highlight on cards & composer).
- `ring_rim_elev: RgbaColor`: Floating surface rim — Light: `rgba(0, 0, 0, 0.0)`; Dark: `rgba(255, 255, 255, 0.10)` (`1 px` `inset` rim highlight on popovers, menus, toasts, and modals).
- `focus_halo: RgbaColor`: Outer diffused keyboard focus glow — `rgba(accent.r, accent.g, accent.b, 0.24)` (Light) / `0.32` (Dark).
- `shadow_contact: RgbaColor`: Crisp close contact shadow — Light: `rgba(fg.r, fg.g, fg.b, 0.06)`; Dark: `rgba(0, 0, 0, 0.28)`.
- `shadow_ambient_sm: RgbaColor`: Soft resting lift (cards / composer rest / segmented active thumb) — Light: `rgba(fg.r, fg.g, fg.b, 0.035)`; Dark: `rgba(0, 0, 0, 0.18)`.
- `shadow_ambient_md: RgbaColor`: Elevated lift (composer focus / popovers / menus / toasts / floating pills) — Light: `rgba(fg.r, fg.g, fg.b, 0.095)`; Dark: `rgba(0, 0, 0, 0.36)`.
- `shadow_ambient_lg: RgbaColor`: Deep modal lift — Light: `rgba(fg.r, fg.g, fg.b, 0.14)`; Dark: `rgba(0, 0, 0, 0.50)`.
- `divider_subtle: RgbaColor`: Translucent inner hairline separator — Light: `rgba(fg.r, fg.g, fg.b, 0.08)`; Dark: `rgba(255, 255, 255, 0.07)`.

Delete the superseded 3 fields (`shadow_soft`, `shadow_float`, `shadow_deep`) cleanly.

#### C. Motion Primitives (`crates/rv-core/src/tokens/motion.rs`)
```rust
/// Four-tier interaction timing scale (ms), aligned to CDS motion rhythm.
pub const DURATION_FAST_MS: u64 = 60;   // focus halo, hover-out fade, micro color/border snaps
pub const DURATION_SNAP_MS: u64 = 120;  // switch thumb, popover enter, hover-in reveal, chevron rotate
pub const DURATION_BASE_MS: u64 = 200;  // modals, composer focus shadow, disclosures, toasts
pub const DURATION_SHEET_MS: u64 = 300; // drawers, large panel sheets

/// Deliberate interaction delays and ambient animation cycles (ms).
pub const DELAY_HOVER_REVEAL_MS: u64 = 100; // message action bar hover debounce
pub const DURATION_SHIMMER_MS: u64 = 3000;  // calm thinking-status shimmer sweep
pub const DURATION_PULSE_MS: u64 = 2000;    // calm active-status dot pulse
pub const DURATION_REEL_SPIN_MS: u64 = 9000;// BrandMark playback reel spin

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BezierSpec { pub x1: f32, pub y1: f32, pub x2: f32, pub y2: f32 }

pub const EASE_OUT: BezierSpec       = BezierSpec { x1: 0.165, y1: 0.84,  x2: 0.44,  y2: 1.0   };
pub const EASE_SNAP: BezierSpec      = BezierSpec { x1: 0.32,  y1: 0.72,  x2: 0.0,   y2: 1.0   };
pub const EASE_OVERSHOOT: BezierSpec = BezierSpec { x1: 0.34,  y1: 1.30,  x2: 0.64,  y2: 1.0   };
pub const EASE_STANDARD: BezierSpec  = BezierSpec { x1: 0.40,  y1: 0.0,   x2: 0.20,  y2: 1.0   };
pub const EASE_SHIMMER: BezierSpec   = BezierSpec { x1: 0.714, y1: 0.121, x2: 0.211, y2: 0.888 };

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringSpec { pub stiffness: f32, pub damping: f32, pub mass: f32 }

/// Crisp, subtle-overshoot tactile spring (switch thumb, active pills).
pub const SPRING_SNAP: SpringSpec  = SpringSpec { stiffness: 460.0, damping: 28.0, mass: 1.0 };
/// Critically damped smooth settle (disclosures, drawers, toast reflow).
pub const SPRING_PANEL: SpringSpec = SpringSpec { stiffness: 320.0, damping: 32.0, mass: 1.0 };

/// Micro-slide travel distances (px) for enter transitions.
pub const MOTION_SLIDE_SM_PX: f32 = 4.0; // popovers, context menus, floating pills
pub const MOTION_SLIDE_MD_PX: f32 = 6.0; // modals, command palette, banners
```

#### D. Elevation Primitives (`crates/rv-core/src/tokens/elevation.rs`)
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ElevationLevel {
    Flat,
    Card,          // subtle resting lift + dark 1px inset rim (stage cards, active segmented pill)
    ComposerRest,  // soft 4px/20px ambient + contact + dark 1px inset rim
    ComposerFocus, // deeper 6px/24px ambient + contact + dark 1px inset rim
    Popover,       // floating menus, popovers, toasts, floating action pills + dark inset rim_elev
    Modal,         // centered dialogs & command palette + dark inset rim_elev
    ViewerStage,   // always-dark standalone image viewer stage frame
}
```
Each `ElevationLevel` resolves via a pure `const fn` table to `(contact_y, contact_blur, ambient_y, ambient_blur, ambient_spread, inset_rim_px)` in `rv-core`, unit-tested for monotonicity and non-negative blur.

---

### 5.2 Layer 1 — GPUI Material, Elevation & Motion Projections (`crates/rv-ui-kit/src/`)

1. **`crates/rv-ui-kit/src/elevation.rs` (new module, exported from `rv_ui_kit`)**:
   - `pub fn elevation_shadows(level: ElevationLevel, theme: &MonoTheme) -> Vec<BoxShadow>`:
     - Builds `[contact_shadow, ambient_shadow]` + (when `theme.is_dark` and `inset_rim_px > 0.0`) an `inset()` `1 px` hairline `BoxShadow::new(px(0.), px(0.), rim_color).spread_radius(px(1.)).inset()` (or `0, 1px` top sheen + `0, 0, spread 1px inset` — verified by offscreen Metal pixel test in `rendering.rs`!).
     - Replaces `mono_composer_shadow`, `mono_popover_shadow`, `mono_modal_shadow` (all three deleted cleanly from `theme.rs`).
   - `pub fn focus_ring_shadows(theme: &MonoTheme, page_bg: Hsla) -> Vec<BoxShadow>` (plus convenience `focus_ring_on_surface(theme: &MonoTheme)` defaulting `page_bg` to `theme.bg`):
     - Layer 1: `BoxShadow::new(px(0.), px(0.), page_bg).spread_radius(px(1.)).inset()` (crisp 1 px inner separation)
     - Layer 2: `BoxShadow::new(px(0.), px(0.), theme.focus).spread_radius(px(1.))` (crisp 1 px outer accent ring)
     - Layer 3: `BoxShadow::new(px(0.), px(0.), theme.focus_halo).blur_radius(px(6.)).spread_radius(px(1.))` (soft diffused outer halo)
   - `pub fn composer_shadows_lerp(t: f32, theme: &MonoTheme) -> Vec<BoxShadow>`:
     - Smoothly interpolates `ComposerRest -> ComposerFocus` shadow parameters for `t in 0.0..=1.0`, driven by `motion::transition_base()`.
   - `pub fn switch_thumb_shadow(theme: &MonoTheme) -> Vec<BoxShadow>`: subtle tactile thumb shadow (`0 1px 2px shadow_contact`).

2. **`crates/rv-ui-kit/src/motion.rs` (expanded from 7 lines)**:
   - Duration helpers: `dur_fast()`, `dur_snap()`, `dur_base()`, `dur_sheet()`, `delay_hover_reveal()`, `dur_shimmer()`, `dur_pulse()`, `dur_reel_spin()` (all derived from `rv_core::DURATION_*_MS` — zero raw literals!).
   - Easing helpers: `ease_out()`, `ease_snap()`, `ease_overshoot()`, `ease_standard()`, `ease_shimmer()` returning `gpui_kit::base::motion::Easing::CubicBezier { .. }` (validated const/exact from `rv_core::EASE_*`).
   - `Transition` & `Spring` builders: `transition_fast()`, `transition_snap()`, `transition_base()`, `transition_sheet()`, `spring_snap()`, `spring_panel()` built on `gpui_kit::base::motion::{Transition, Spring, ReducedMotion}`.
   - Reusable interaction combinators:
     - `pub fn sample_bool(id: impl Into<TransitionId>, active: bool, transition: Transition, window: &mut Window, cx: &mut App) -> f32` (wraps `gpui_kit::base::motion::transition` for `0.0 <-> 1.0`, instant under `reduce_motion`).
     - `pub fn sample_spring(id: impl Into<TransitionId>, target: f32, spring: Spring, window: &mut Window, cx: &mut App) -> f32` (wraps `gpui_kit::base::motion::spring`).
     - `pub fn sample_presence(id: impl Into<TransitionId>, present: bool, enter: Transition, window: &mut Window, cx: &mut App) -> PresenceSample` (wraps `gpui_kit::base::motion::Presence`).
     - `pub fn enter_animation(duration: Duration, easing: BezierSpec) -> Animation` (oneshot `Animation` with `gpui_kit::base::animation::cubic_bezier` / `unclamped_cubic_bezier` — used for non-blocking overlay entrance fade + micro-slide without delaying close unmount!).
     - `pub fn sample_hover_reveal(id: impl Into<TransitionId>, hovered: bool, keyboard_focused: bool, window: &mut Window, cx: &mut App) -> f32`:
       - When `keyboard_focused` → immediate `1.0` (`0 ms` delay).
       - When `hovered` transitions `false -> true` → `Transition` with `DELAY_HOVER_REVEAL_MS` (`100 ms`) delay + `DURATION_SNAP_MS` (`120 ms`) `EASE_SNAP`.
       - When hiding → `0 ms` delay + `DURATION_FAST_MS` (`60 ms`) `EASE_SNAP`.
       - Under `cx.reduce_motion()` → instant `0.0` or `1.0`.
   - `pub fn should_animate(cx: &App) -> bool` preserved.

---

### 5.3 Layer 2 — Component Reclamation & New Primitive-Backed Components (`crates/rv-ui-kit/src/components/`)

#### A. Reclaimed Directly onto `gpui-kit 0.11.0` Foundations
| Component | Before (Hand-Rolled) | After (Reclaimed) |
| :--- | :--- | :--- |
| **`MonoRadioGroup`** (`radio_group.rs`) | Duplicated `gpui_kit::base::RadioGroup` manually (and `base::RadioGroup` is `RenderOnce`, so `.test_support()` cannot attach to it) | **Delete `radio_group.rs` cleanly**; use `gpui_kit::base::RadioGroup` directly everywhere (`transcode/dispatch_view.rs`, `settings/appearance.rs`, `welcome/presets.rs`) and verify `Role::RadioGroup` in `crates/rv-ui/tests/plugins/transcode.rs` via `window.debug_a11y_tree_json()` (matching Decision #12) |
| **`ToastStack`** (`toast.rs`) + **`WorkbenchState::toasts`** (`crates/rv-ui/src/state/toasts.rs`) | Hand-rolled `deferred(div())` always-expanded column with synchronous dismiss and 0-frame pop-in/out | Built on **`gpui_kit::base::ToastStack` + `ToastStackState` + `ToastMotion` + `ToastManager`** (Sonner collapsed overlapping deck expanding on hover/focus with spring reflow, `dur_base()` enter / `dur_snap()` exit). Because `gpui_kit::base::Toast` hardcodes `Role::Alert` with no `Live::Polite`, pass our primitive-styled **`Role::Status` + `Live::Polite`** row (`toast-{id}`, `ElevationLevel::Popover`, `RADIUS_XL`, action/dismiss buttons) into `base::ToastStack::item(...)` |
| **`ContextPopup`** (`context_popup.rs`) | Hand-rolled `deferred(anchored()...)` with manual viewport clamping math | Built on **`gpui_kit::base::Positioner::corner(resolved_anchor, position)`** + `POPUP_PRIORITY` + `enter_animation(dur_snap(), EASE_SNAP)` micro-slide + `ElevationLevel::Popover` + `RADIUS_XL`; eliminates raw `anchored()` from the entire workspace |

#### B. Upgraded Existing `rv-ui-kit` Primitives (Material + Motion + Documented Upstream Rationale)
- **`ModalDialog` & `ConfirmDialog`** (`modal_dialog.rs`, `confirm_dialog.rs`):
  - Backdrop fades `0.0 -> 1.0` and card rises `MOTION_SLIDE_MD_PX (6 px) -> 0 px` + `opacity 0 -> 1` via `enter_animation(dur_base(), EASE_OUT)` (unmounts synchronously on `open = false` for deterministic focus restore & tests).
  - Default radius upgraded to `RADIUS_XL` (`14 px`); `CommandCenter` passes `RADIUS_2XL` (`20 px`).
  - Elevation uses `ElevationLevel::Modal` (dual shadow + Dark `1 px` inset rim); supports `.nested_dimmed(bool)` when a stacked layer-1 modal opens above a layer-0 modal (mirroring Claude's parent-dialog dim).
- **`AnchoredPopover`** (`anchored_popover.rs`):
  - Enters via `enter_animation(dur_snap(), EASE_SNAP)` (`opacity 0 -> 1` + directional `4 px` micro-slide away from anchor), `ElevationLevel::Popover`, `RADIUS_XL`.
- **`MonoSwitch`** (`switch.rs`):
  - Thumb translates horizontally via `sample_spring((id, "thumb"), target_x, spring_snap(), window, cx)` (subtle overshoot feel), carries `switch_thumb_shadow(&theme)`, and shows `focus_ring_shadows(&theme, theme.bg)` on keyboard focus.
- **`MonoSegmentedTabs`** (`segmented_tabs.rs`):
  - Active tab paints `ElevationLevel::Card` subtle shadow + animated color/elevation settle (`sample_bool` with `transition_snap()`), concentric `RADIUS_MD` track + `RADIUS_SM` pill, `focus_ring_shadows` on keyboard focus.
- **`Disclosure`** (`disclosure.rs`):
  - Chevron SVG rotates smoothly (`0° -> 90°` LTR / `0° -> -90°` RTL) via `Transformation::rotate(radians)` driven by `sample_bool(..., transition_snap())` instead of hard icon swapping.
  - Adds lazy `.content_fn(impl FnOnce(&mut Window, &mut App) -> AnyElement + 'static)` so callers avoid building closed subtrees while still animating collapse.
  - Content reveal is enabled by default via `Presence` (`enter: transition_base()`, `exit: transition_snap()`) + `MotionReveal`: smoothly animates height expand and collapse, unmounts cleanly when `PresencePhase::Absent`, and bypasses `MotionReveal` completely under `cx.reduce_motion()` (zero `0 px` frame-1 clip).
- **`MonoButton`** (`button.rs`):
  - Adds **`MonoButtonVariant::Field`** (recessed `surface_field` fill + `input_border` + `border_strong` hover + 3-layer `focus_ring_shadows`) for field-styled trigger buttons such as the titlebar command-center search trigger (`top_titlebar.rs`).
  - Keyboard `:focus-visible` renders 3-layer `focus_ring_shadows` on base buttons; `Secondary` / `Primary` / `Accent` buttons adopt `ElevationLevel` subtle contact polish and `metrics::RADIUS_SM` (`Xs`) / `metrics::RADIUS_MD` (`Sm`/`Md`).
- **`MonoInput` & `MonoTextarea`** (`input.rs`):
  - Keyboard focus applies `focus_ring_shadows` alongside `theme.focus` border; pointer focus applies crisp elevated border (`theme.border_strong` / `theme.fg_3`).
- **`MonoMenuRow` & `mono_menu_surface`** (`menu_row.rs`):
  - `mono_menu_surface` uses `RADIUS_XL`, `SPACE_6` padding, `ElevationLevel::Popover`, `divider_subtle` separators; rows use concentric `RADIUS_SM` and `focus_ring_shadows`.
- **`AlertBanner` (`badges.rs`), `NavTabs` & `tab_strip` (`tabs.rs`), `MonoBreadcrumb` (`breadcrumb.rs`), `InlineConfirm` (`inline_confirm.rs`), `Panel` / `FieldRow` / `SectionHeader` (`panel.rs`)**:
  - Kept in `rv-ui-kit` with explicit doc comments recording verified `gpui-kit 0.11.0` gaps (`Alert` lacks action/footer/`Role::Status`/focusable close; `Base Tab` hides `FocusHandle`; `TabBar` rewrites IDs & lacks drag-reorder; `Breadcrumb` overwrites IDs & lacks focus).
  - Upgraded to consume `metrics::RADIUS_*`, `elevation_shadows`, `focus_ring_shadows`, and `theme.divider_subtle` (`Panel` becomes a thin preset over `SurfaceCard::recessed` or shares identical primitive styling!).

#### C. New Primitive-Backed Business Components in `crates/rv-ui-kit/src/components/`
Built strictly on `rv-core` primitives + `gpui-base` headless primitives so **no app or plugin file ever hand-rolls bordered/shadowed chrome**:

1. **`SurfaceCard` (`surface_card.rs`)**:
   - Variants (`SurfaceVariant`):
     - `Stage`: L1 workbench/canvas card (`bg: theme.bg`, `radius: RADIUS_MD`, Light `1 px card_border` / Dark `card_border` + `ElevationLevel::Card` `1 px` inset rim). Supports state borders (`selected`, `editing`, `merge_target`).
     - `Recessed`: Inset summary/metadata block (`bg: theme.surface_inset`, `border: theme.border`, `radius: RADIUS_MD`, `ElevationLevel::Flat`).
     - `Subtle`: Soft tinted card (`bg: theme.bg_subtle`, `border: theme.border`, `radius: RADIUS_MD`, `ElevationLevel::Flat`, e.g., tool rows, write receipts, MCP/skill blocks).
     - `Elevated`: Raised card (`bg: theme.bg_elev`, `border: theme.border_strong`, `radius: RADIUS_LG`, `ElevationLevel::Card`).
     - `Composer`: Chat composer pill (`bg: theme.bg_elev`, `radius: RADIUS_XL`, rest/focus border + smooth `composer_shadows_lerp` animated `200 ms EASE_OUT` via `sample_bool`, plus 3-layer `focus_ring_shadows` when keyboard-focused).
     - `Code`: Fenced code / trace container (`bg: theme.surface_code`, `border: theme.border`, `radius: RADIUS_LG`, `overflow_hidden`).
     - `FloatingPill`: Circular/pill floating action container (`bg: theme.bg_elev`, `border: theme.border`, `radius: RADIUS_FULL`, `ElevationLevel::Popover`, optional `enter_animation(dur_snap(), EASE_SNAP)` — e.g., chat jump-to-bottom button).
     - `DragGhost`: Compact floating drag preview (`bg: theme.bg_elev`, `border: theme.border_strong`, `radius: RADIUS_SM`, `ElevationLevel::Popover` — replaces raw `.border_1()` in `column_ghost.rs` / `row_ghost.rs`).
   - Implements `Styled`, `ParentElement`, optional `.id(...)` + `.test_support()` + `.track_focus(...)` (always preserving `.test_support()` before `.track_focus()`!).
2. **`SelectableCard` (`selectable_card.rs`)**:
   - Built strictly on `gpui_kit::base::Radio` (preserving `Role::RadioButton`, `checked`, `set_position`, `accessibility_label`, `on_change`).
   - Standardizes selected tint (`theme.bg_sel`), search-highlight tint (`theme.accent_soft`), rest fill (`theme.surface_field` / `theme.bg`), hover border/fill, concentric radius (`RADIUS_MD` or `RADIUS_LG`), Dark inset rim, and 3-layer `focus_ring_shadows`.
   - Replaces hand-styled `Radio` cards in `settings/appearance.rs` (10 theme cards) and `welcome/presets.rs` (layout preset cards).
3. **`CodeCard` (`code_card.rs`)**:
   - Built on `SurfaceCard::code` with standardized header bar (`bg_chrome` + `divider_subtle` bottom hairline), truncated language label, `MonoClipboard` copy button, and horizontal scroll slot.
   - Replaces hand-rolled code card chrome in `plugins/chat/src/code_block.rs` (and reusable by skill/JSON viewers).
4. **`MonoSelect` (`select.rs`)**:
   - Wraps `gpui_kit::component::select::Select` with standardized `MonoInput`-matched `surface_field` fill, `input_border`, `RADIUS_SM`/`RADIUS_MD`, and 3-layer `focus_ring_shadows` on keyboard focus.
   - Replaces raw `.appearance(false).border_1()` select styling in `crates/rv-ui/src/settings/general.rs`.
5. **`RevealActions` (`reveal_actions.rs`)**:
   - Container for hover-revealed / focus-revealed action bars implementing Claude's exact timing: `sample_hover_reveal(id, hovered, force_visible_or_focused, window, cx)` (`100 ms` hover delay + `120 ms EASE_SNAP` fade-in, `0 ms` immediate on keyboard focus or active state like "copied", `60 ms` fast fade-out).
   - Replaces instant `opacity(0.0) / group_hover(opacity(1.0))` in `plugins/chat/src/message_actions.rs`.

---

### 5.4 Layer 3 — Full App & Plugin Convergence

Every production `.border_1()` and `.shadow(...)` site outside `crates/rv-ui-kit/src/` is migrated as follows:

| Crate / Area | Files Migrated | Replacement Component / Primitive |
| :--- | :--- | :--- |
| **`rv-ui` Canvas, Layout & State** | `canvas/item_view.rs`, `layout/top_titlebar.rs`, `layout/command_center.rs`, `layout/toast_overlay.rs`, `state/toasts.rs`, `dialogs/image_viewer_window.rs` | `SurfaceCard::stage`, `MonoButtonVariant::Field` (command-center search trigger), `ModalDialog` (`RADIUS_2XL`), reclaimed `ToastStack` + `ToastManager`, `elevation_shadows(ElevationLevel::ViewerStage, &theme)` (eliminates raw `BoxShadow::new`!) |
| **`rv-ui` Settings & Welcome** | `settings/{appearance,about,general}.rs`, `welcome/{mod,presets}.rs` | `SelectableCard` (theme & preset radio cards), `MonoSelect` (`settings/general.rs`), `Disclosure::content_fn` (`settings/about.rs`), `SurfaceCard::recessed` / `SurfaceCard::subtle` / `Panel` (tiny miniature theme/preset preview swatches remain explicit `[DOMAIN_EXCEPTION]`s) |
| **`rv-plugin-api`** | `pane.rs` (`preview_table`) | `SurfaceCard::recessed` / framed table wrapper using `metrics::RADIUS_SM` + `theme.divider_subtle` |
| **`rv-plugin-chat`** | `composer.rs`, `code_block.rs`, `thinking_trace.rs`, `message_actions.rs`, `message_list.rs`, `tool_card.rs`, `write_receipt.rs`, `settings/{mcp,skills}/detail.rs` | `SurfaceCard::composer` (with smooth rest/focus shadow transition), `CodeCard`, `Disclosure::content_fn` (`thinking_trace`, `tool_card`, `mcp/detail` + `3s` `ShimmerText` + `dur_pulse()` dot), `RevealActions`, `SurfaceCard::floating_pill`, `focus_ring_shadows` (markdown link focus in `message_list.rs:585`), `SurfaceCard::subtle` / `SurfaceCard::code` |
| **`rv-plugin-library`** | `worklist_tabs.rs`, `table/{column_ghost,row_ghost,header,mod}.rs` | `SurfaceCard::drag_ghost` for ghosts; `table/header.rs` replaces `.border_1()` focus slots with `focus_ring_shadows` (zero layout shift!); `table/mod.rs` keeps Decision #6 virtual table with a single `[DOMAIN_EXCEPTION]` for the external-file drag-over outline |
| **`rv-plugin-transcode`, `properties`, `lyrics`** | `transcode/{dispatch_view,queue_view}.rs`, `properties/batch/{rules_view,form_view}.rs`, `lyrics/editor_tap.rs` | `gpui_kit::base::RadioGroup` directly (`dispatch_view.rs`), `SurfaceCard::recessed` / `SurfaceCard::subtle` / `Panel`, and `CoverArt` / `SurfaceCard` frame for batch cover preview (`form_view.rs:302`) |

---

### 5.5 Anti-Hand-Rolling Skill & Strengthened `xtask` Guardrails

#### A. Discipline-Enforcing Skill: `ui-component-primitives`
- **Locations**:
  - `.agents/skills/ui-component-primitives/SKILL.md` (discovered automatically by Antigravity)
  - `.claude/skills/ui-component-primitives/SKILL.md` (discovered automatically by Claude Code CLI)
  - Byte-identical parity verified automatically by `xtask` (`scripts/guardrails.sh`).
- **Authored via `superpowers:writing-skills` TDD**:
  1. **RED**: Run 3 combined-pressure scenarios against fresh subagents WITHOUT the skill (e.g., "add a new quick card with subtle drop shadow and 150ms fade animation in a plugin under time pressure" / "build a custom radio selector card in settings" / "hand-roll a compact alert box with border_1"). Capture verbatim rationalizations.
  2. **GREEN**: Write minimal, binding `SKILL.md` (`name: ui-component-primitives`, third-person `description: "Use when..."` with concrete triggers) containing:
     - **Iron Rule**: App and plugin crates (`rv-ui`, `rv-plugin-api`, `crates/plugins/*`) NEVER hand-roll UI controls, borders/shadows/elevation chrome, or raw animation timings.
     - **Mandatory 4-Step Component Lookup Recipe**:
       1. Check `gpui_kit::component` & `gpui_kit::base` first.
       2. Check `rv_ui_kit::components` + `rv_ui_kit::{elevation, motion}` next.
       3. If no business-fit component exists, **build it inside `crates/rv-ui-kit/src/components/`** strictly on `rv-core` primitives + `gpui-base` headless primitives (with tests, RTL, a11y, `reduce_motion`), export it, and consume it from the app/plugin.
       4. Documented `[DOMAIN_EXCEPTION]` requires a measured benchmark or verified upstream impossibility recorded in `xtask` and `docs/project-decisions.md`.
     - **Component Quick-Reference Table** mapping every UI need (buttons, cards, composer, code, radio cards, popovers, context menus, modals, toasts, disclosures, hover actions, shadows, durations/curves) to its exact `rv-ui-kit` / `gpui-kit` API.
     - **Rationalization Table & Red Flags** explicitly countering every baseline bypass excuse.
  3. **REFACTOR**: Re-run pressure scenarios WITH the skill until 100% compliant; close any new loopholes.

#### B. Strengthened `xtask` Guardrails (`scripts/guardrails.sh`)
- **Rule 5 (`xtask/src/rules/component.rs`)**:
  - Add hard bans across `rv-ui`, `rv-plugin-api`, and `crates/plugins/*`:
    - `BoxShadow::new(` (must use `rv_ui_kit::elevation::*`)
    - `gpui_kit::base::Radio::new(` / `Radio::new(` (must use `SelectableCard` or `gpui_kit::component::radio`)
    - Retired shadow helpers `mono_composer_shadow`, `mono_popover_shadow`, `mono_modal_shadow`
  - Add zero-growth cap `RAW_BORDER_EXCEPTION_CAPS` for `.border_1(` outside `crates/rv-ui-kit/src/components/` — after Wave 2 migration, ONLY verified non-card domain exceptions remain under tight explicit `[DOMAIN_EXCEPTION]` caps: `ImageViewerWindow` always-dark toolbar/button/stage chrome (`image_viewer_window.rs`), miniature visual swatch rects (`settings/appearance.rs`, `welcome/presets.rs`), and the `TrackTableView` external-file drag-over indicator (`table/mod.rs`). Zero hand-rolled card divs, select borders, trigger borders, or focus-slot borders remain in app/plugins!
  - Add `rv-ui-kit` internal hygiene check: forbid raw `anchored(` even inside `crates/rv-ui-kit/src/components/` (since `ContextPopup` now uses `Positioner::corner`).
- **Rule 9 (`xtask/src/rules/design_tokens.rs`)**:
  - Extend token scanning to reject raw animation duration literals (`Duration::from_millis(...)` / `Duration::from_secs(...)` / `Duration::from_secs_f32(...)` inside `Animation::new`, `Transition::new`, `ShimmerText::duration`, `with_animation` — or anywhere in UI animation modules outside `crates/rv-ui-kit/src/motion.rs` and `marquee_text.rs` computed scroll speed) so all UI animation timings come from `rv_ui_kit::motion::*`.
  - Add skill-mirror parity check asserting `.agents/skills/ui-component-primitives/SKILL.md` == `.claude/skills/ui-component-primitives/SKILL.md`.
- Update `AGENTS.md` §4 & §7 to document the new primitives, components, Skill, and expanded Rules 5 & 9.

---

## 6. Execution Topology (Coordinator + Parallel Claude CLI `sonnet 5.5 max`)

All work runs directly in `/Users/munmunmiao/Documents/web/music-manage` on the current branch (no worktrees). The coordinator (`Antigravity`) creates the step-by-step plan, dispatches waves of `claude -p --model sonnet --effort max --permission-mode acceptEdits ...` workers with **strictly disjoint file lists**, then reviews every diff, runs targeted & full verification (`guardrails.sh`, `clippy` on both backends, `nextest`, `plugins`, `rendering`), and fixes any gaps before launching the next wave:

- **Wave 0 (Foundation — Serial / 2 disjoint slices)**:
  - Slice 0A (`crates/rv-core/src/tokens/*`): Material/rim/focus-halo tokens, concentric radii cleanup, `tokens/motion.rs`, `tokens/elevation.rs`, WCAG & unit tests.
  - Slice 0B (Skill TDD — Coordinator-led with fresh subagent pressure tests): Author, pressure-test, and install `.agents/skills/ui-component-primitives/SKILL.md` & `.claude/skills/ui-component-primitives/SKILL.md`.
- **Wave 1 (`rv-ui-kit` Core Projections & New Components — Parallel disjoint slices after Wave 0 passes)**:
  - Slice 1A (`rv-ui-kit`: `theme.rs`, `elevation.rs`, `motion.rs`, `lib.rs`): Project all new `rv-core` tokens, dual-layer shadows + dark inset rim, 3-layer focus halo, and full `gpui-base::motion` helper suite + tests.
  - *(After 1A compiles cleanly)* Parallel component slices inside `crates/rv-ui-kit/src/components/`:
    - Slice 1B: Delete `radio_group.rs`; reclaim `toast.rs` (`base::ToastStack` + `ToastMotion` + `Role::Status` row) & `context_popup.rs` (`base::Positioner::corner`) + unit tests.
    - Slice 1C: Upgrade overlays & interactive controls (`modal_dialog.rs`, `anchored_popover.rs`, `switch.rs`, `segmented_tabs.rs`, `disclosure.rs` with lazy `.content_fn(...)`, `button.rs` with `MonoButtonVariant::Field`, `input.rs`, `menu_row.rs`, `badges.rs`, `tabs.rs`, `breadcrumb.rs`, `panel.rs`) with material/rim/focus-halo/motion + tests.
    - Slice 1D: Create new primitive-backed business components (`surface_card.rs`, `selectable_card.rs`, `select.rs` [`MonoSelect`], `code_card.rs`, `reveal_actions.rs`) + register in `components/mod.rs` + tests.
- **Wave 2 (App & Plugin Convergence — 4 Parallel Disjoint Slices after Wave 1 passes)**:
  - Slice 2A: `crates/plugins/chat/` (`composer.rs`, `code_block.rs`, `thinking_trace.rs`, `message_actions.rs`, `message_list.rs`, `tool_card.rs`, `write_receipt.rs`, `settings/{mcp,skills}/detail.rs`).
  - Slice 2B: `crates/rv-ui/src/{canvas,layout,dialogs,state/toasts.rs}/` (`item_view.rs`, `top_titlebar.rs`, `command_center.rs`, `toast_overlay.rs`, `state/toasts.rs` on `base::ToastManager`, `image_viewer_window.rs`).
  - Slice 2C: `crates/rv-ui/src/{settings,welcome}/` (`appearance.rs`, `about.rs`, `general.rs`, `welcome/mod.rs`, `welcome/presets.rs`).
  - Slice 2D: `crates/rv-plugin-api/` + `crates/plugins/{library,transcode,properties,lyrics,player}/` + `crates/rv-ui/tests/plugins/transcode.rs` (`debug_a11y_tree_json` RadioGroup check).
- **Wave 3 (Guardrails, Rendering Verification & Docs — 2 Parallel Disjoint Slices after Wave 2 passes)**:
  - Slice 3A: `xtask/src/rules/{component.rs, design_tokens.rs}` + mutation self-tests + `AGENTS.md` update.
  - Slice 3B: `crates/rv-ui/tests/rendering.rs` (add `reduce_motion(true)` default for settled pixel probes + new offscreen GPU pixel verification for Dark inset rim, 3-layer focus halo, `SurfaceCard`, `SelectableCard`, `CodeCard`, plus virtual-clock motion tests for `MonoSwitch`, `Disclosure`, `RevealActions`, `ToastStack`).
- **Final Gate (Coordinator)**:
  - `bash scripts/guardrails.sh --selftest`
  - `bash scripts/guardrails.sh --lint` (both `gpui-fast` & `gpui-pre` + Windows check + `cargo machete`)
  - `cargo nextest run --workspace --profile ci -E 'not binary(=rendering)'`
  - `cargo nextest run --locked -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'`
  - `cargo test -p rv-ui --features test-support --test rendering`

---

## 7. Calls Made by Architect (Check During Review) & What's Left to the Builder

### Architect Calls (Flagged for Your Verification)
1. **Remove `MonoTheme::radius_{sm,md,lg,xl}` fields** in favor of `rv_ui_kit::theme::metrics::RADIUS_*` everywhere (single source of truth for GPUI radii; clean breaking change).
2. **Delete duplicate `MonoRadioGroup` (`radio_group.rs`) completely** — `gpui_kit::base::RadioGroup` is `RenderOnce` so `.test_support()` cannot attach to it; use `gpui_kit::base::RadioGroup` directly and verify `Role::RadioGroup` in `transcode.rs` via `window.debug_a11y_tree_json()` (matching Decision #12).
3. **Add `MonoSelect` (`select.rs`) and `MonoButtonVariant::Field`**, and replace `.border_1()` focus-ring slots (`message_list.rs`, `table/header.rs`) with `focus_ring_shadows` so `RAW_BORDER_EXCEPTION_CAPS` contains ONLY genuine non-card domain exceptions (`ImageViewerWindow` dark chrome, miniature swatches, `TrackTableView` drag-over).
4. **Overlay close stays synchronous; `Disclosure` uses lazy `.content_fn(...)` + `Presence` + `MotionReveal`**: Overlays animate enter smoothly (`120–200 ms`) and unmount synchronously on close; `Disclosure` animates both expand (`200 ms`) and collapse (`120 ms`) without building collapsed subtrees, unmounting cleanly when `Absent`, and bypassing `MotionReveal` under `reduce_motion()`.
5. **Static headless test harnesses default to `cx.set_reduce_motion(true)`**: Existing interaction and `rendering.rs` pixel tests stay 100% deterministic at settled state without distorting live animations; a dedicated virtual-clock motion suite explicitly runs with `reduce_motion = false` + `advance_clock(...)` to verify intermediate frames, settled end states, and `reduce_motion = true` parity.
6. **Skill lives identically in both `.agents/skills/ui-component-primitives/SKILL.md` and `.claude/skills/ui-component-primitives/SKILL.md`** with an `xtask` parity guard so both Antigravity and Claude CLI automatically load and enforce it.
7. **Keep `AlertBanner`, `NavTabs`, `tab_strip`, `MonoBreadcrumb`, `InlineConfirm` in `rv-ui-kit`** (verified upstream `gpui-kit 0.11.0` lacks required action/footer/focus-handle/drag-reorder/stable-ID support), while reclaiming `ToastStack` + `ToastManager`, `ContextPopup` (`Positioner::corner`), and `base::RadioGroup` onto `gpui-base 0.11.0`.

### Left to the Builder (Implementation Plan & Workers)
- Exact pixel offsets/blur radii tuning within each `ElevationLevel` (as long as monotonic across `Flat < Card < ComposerRest < ComposerFocus < Popover < Modal` and verified in Light + Dark offscreen Metal renders).
- Exact `ToastStackState` keying strategy inside `rv-ui-kit/src/components/toast.rs` (`window.use_keyed_state`) and bridging `ToastItem` slices to `gpui_kit::base::ToastStack`.
- Exact helper method names on `SurfaceCard` / `SelectableCard` / `CodeCard` / `RevealActions` and internal file splitting so every UI module stays `<= 1200` non-test lines.
- Exact AST token matching logic for the new `xtask` Rule 5 / Rule 9 checks and their mutation unit tests.
