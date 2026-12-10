# Reelvox Brand Identity & UI Redesign Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver Reelvox's new `NAB Hub V2 · Soft Flange` brand identity, `Studio 1.65px + Solid Transport` icon asset source, WCAG 2.1 AA-verified Amber Warm-Neutral palette (Dark & softened Light), unified Layer-2 GPUI Kit components, full-width titlebar & unified 34 px tab strips, proportional uniform-color track table, simplified flush transport footer, and built-in plugin layout polish.

**Architecture:** Evolve the pure-Rust GPUI workspace strictly along its 3-layer component contract: Layer 1 (`gpui-kit` / `gpui-base` / `gpui-component` primitives), Layer 2 (`rv-ui-kit` domain-free wrappers + `ReelvoxAssets` + `BrandMark` + `motion` + `HorizontalTabStrip`/`strip_tab` + `TrackSlider` + `MonoKbd` + `rv-core` tokens), and Layer 3 (`rv-ui` shell + `rv-plugin-api` + `crates/plugins/*`). Decisions #4, #5 (custom dock splitter: 0 root renders over 60 drags), #6 (custom track table: 0 parent renders over 60 resizes), #8 (`#![forbid(unsafe_code)]`), #30 (narrow `AppService` UI methods), and #32 (strict workspace lints) are preserved without exception.

**Tech Stack:** Rust 2024 (`resolver = "3"`), `gpui-kit 0.11.0` (`gpui-fast 0.1.19` default / `gpui-pre 0.3.14` legacy), `gpui-kit-assets 0.11.0`, `rust-embed` (or `include_bytes!`), `cargo nextest`, `scripts/guardrails.sh`, macOS `iconutil` / Python `Pillow` / SVG rasterizer for `resources/icons/*`.

**Spec:** [docs/superpowers/specs/2026-12-06-reelvox-brand-and-ui-redesign-design.md](../specs/2026-12-06-reelvox-brand-and-ui-redesign-design.md)

## Global Constraints

- Prefix all non-interactive Cargo commands with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`.
- **No hand-rolled generic controls** (Decision #4, Rule 5): inputs, menus, popovers, dialogs, sliders, checkboxes, radios, progress bars, clipboards, and `Kbd` MUST come from Layer 1 (`gpui-kit`) or Layer 2 (`crates/rv-ui-kit/src/components/`).
- **Zero `unsafe` outside `crates/rv-taglib`** (Decision #8, Rule 2); every crate root keeps `#![forbid(unsafe_code)]`.
- **`.test_support()` ALWAYS precedes `.track_focus(&handle)`** on every interactive element chain (Rule 3).
- **Module ceiling**: every production file in `crates/rv-ui/src/`, `crates/rv-ui-kit/src/`, `crates/rv-plugin-api/src/`, and `crates/plugins/*/src/` stays `<= 1200` non-test lines (Rule 3).
- **Design tokens**: zero raw `rgb`/`rgba`/`hsla`/`hsl`/`white`/`black` outside `crates/rv-ui-kit/src/theme.rs`, zero raw `text_size(px(<lit>))`, zero non-const `px(<lit>)` except `0`/`±1` (Rule 9; `TOKEN_EXCEPTION_CAPS` stays empty).
- **Zero growth** in `CANVAS_EXCEPTION_CAPS` and `RAW_ROLE_EXCEPTION_CAPS` (Rule 5).
- **Both GPUI backends must compile cleanly** (`gpui-fast` default and `--no-default-features --features devtools,test-support` legacy `gpui-pre`) with `-D warnings` (Decision #32).
- **No merged message catalogs**: if any i18n key is added, add it to all 10 `messages/parts/<area>.<locale>.json` (`ar`, `en-US`, `es`, `fr`, `ja`, `ko`, `ru`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`); reuse existing `shell.dock.openTab` where possible (Decision #3, Rule 4).
- **No engine/SQL/RPC changes**: only `crates/rv-core/src/{tokens.rs,settings.rs}` are touched below Tier 4.

## Review Focus

1. **RTL mirroring on hoisted `TopTitlebar`, `HorizontalTabStrip` edge fades, `strip_tab_overlay_close`, and `Lyrics` active indicator**: macOS traffic-light clearance stays on the physical left in Arabic (`ar`), tab fades/close-gradient flip to the physical leading/trailing edge without reversing scroll controls, and `Properties` keeps RTL row order (`TITLE/ARTIST/ALBUM`, `LYRICIST/BPM`). → *Pinned by RTL assertions in Tasks 3, 4, and 6.*
2. **`BrandMark` SVG `<mask>` rendering under GPUI's `resvg`/`usvg` rasterizer**: `usvg` may render stroked `<mask>` cutouts differently from browsers, risking a solid white disc instead of the 3-spoke NAB flange. → *Pinned by verifying the rendered pixels / `evenodd` compound path in Task 1 and offscreen Retina `about` + `player-footer` snaps in Task 7.*
3. **`HorizontalTabStrip` pointer drag-pan vs tab drag-reorder / cross-dock drop**: pan handlers on the strip container must NEVER swallow `WorklistTabDragPayload` or `DockTabDragPayload` drags or break track-to-worklist drops. → *Pinned by preserving existing worklist & dock drag tests + adding strip pan/wheel tests in Tasks 3 and 4.*
4. **Short dock tab titles (`"AI"`, `"歌词"`) & dirty dot with `strip_tab_overlay_close`**: overlay close must stay `opacity(0.)` at rest even on the active tab so titles and the warn dot are never occluded, while `dock-tab-close-{id}` stays clickable in tests and causes `0px` tab width delta. → *Pinned by Tasks 3 and 4 unit/UI tests.*
5. **GPU pixel-contrast regressions in `crates/rv-ui/tests/rendering.rs`**: Light selected track rows (`diff >= 20` vs zebra `#FCFBF9`) and Dark disabled chat send button (`diff >= 6` vs `#25252A` composer card) plus idle `PlaybackProgressView` / `BrandMark` 0-wakeup invariants must all pass without weakening any threshold. → *Pinned by Tasks 2, 5, and 7.*

---

## File Structure Map

- **Brand & OS icons (Task 1)**:
  - Create: `resources/icons/reelvox-app-icon.svg`, `scripts/generate-icons.py`
  - Modify (regenerate): `resources/icons/{icon.png,32x32.png,128x128.png,128x128@2x.png,icon.icns,icon.ico}`
  - Create: `crates/rv-ui-kit/assets/brand/{reelvox-reel.svg,reelvox-hub.svg}`, `crates/rv-ui-kit/assets/icons/{play,pause,square,skip-back,skip-forward,search,plus,x,settings,panel-left,panel-right,panel-bottom,arrow-up,arrow-up-right,volume-2,volume-x,chevron-down,chevron-right,chevron-left}.svg`
  - Create: `crates/rv-ui-kit/src/{assets.rs,motion.rs,components/brand_mark.rs}`
  - Modify: `crates/rv-ui-kit/src/{lib.rs,components/mod.rs}`, `crates/rv-ui/src/main.rs`, `crates/rv-ui/examples/playground.rs`, `crates/rv-ui/tests/rendering.rs`
- **Tokens & GPUI Theme Projection (Task 2)**:
  - Modify: `crates/rv-core/src/tokens.rs`, `crates/rv-ui-kit/src/{theme.rs,components/button.rs}`
- **Layer-2 Generic Components (Task 3)**:
  - Modify: `crates/rv-ui-kit/src/components/{tabs.rs,mod.rs}`
  - Create: `crates/rv-ui-kit/src/components/{slider.rs,kbd.rs}`
- **Shell Chrome, Full-Width Titlebar & Unified Tab Strips (Task 4)**:
  - Modify: `crates/rv-ui/src/{app.rs,layout/top_titlebar.rs,layout/project_tabs_bar.rs,dock/zone_view.rs,dock/group_view.rs,dock/group_view/context_menu.rs}`
  - Modify (tests): `crates/rv-ui/src/{tests.rs,dock/tests.rs}`
- **Track Table, Transport Footer & Settings About (Task 5)**:
  - Modify: `crates/rv-core/src/settings.rs`, `crates/rv-ui/src/{library/cells.rs,layout/unified_footer.rs,layout/playback_progress.rs,settings/about.rs}`
  - Modify (tests): `crates/rv-ui/src/{tests.rs,library/tests.rs,settings/tests.rs}`
- **Built-In Plugin Visual & Layout Polish (Task 6)**:
  - Modify: `crates/plugins/properties/src/single/common_view.rs`, `crates/plugins/transcode/src/view.rs`, `crates/plugins/chat/src/{composer.rs,tool_card.rs,code_block.rs}`, `crates/plugins/lyrics/src/viewer.rs`, `crates/rv-plugin-api/src/realtime.rs`, `crates/plugins/oscilloscope/src/render.rs`
- **Full Verification & Retina Snapshots (Task 7)**:
  - Run `scripts/guardrails.sh --full`, `tests/rendering.rs`, and `playground --snap` across all 9 scenes (Dark, Light, and `ar` RTL).

---

### Task 1: Brand Identity (`NAB Hub V2`), OS Icon Bundles, `ReelvoxAssets`, `motion`, & `BrandMark`

**Files:**
- Create: `resources/icons/reelvox-app-icon.svg`, `scripts/generate-icons.py`
- Modify: `resources/icons/{icon.png,32x32.png,128x128.png,128x128@2x.png,icon.icns,icon.ico}`
- Create: `crates/rv-ui-kit/assets/brand/{reelvox-reel.svg,reelvox-hub.svg}`
- Create: `crates/rv-ui-kit/assets/icons/{play,pause,square,skip-back,skip-forward,search,plus,x,settings,panel-left,panel-right,panel-bottom,arrow-up,arrow-up-right,volume-2,volume-x,chevron-down,chevron-right,chevron-left}.svg`
- Create: `crates/rv-ui-kit/src/{assets.rs,motion.rs,components/brand_mark.rs}`
- Modify: `crates/rv-ui-kit/src/{lib.rs,components/mod.rs}`
- Modify: `crates/rv-ui/src/main.rs:34`, `crates/rv-ui/examples/playground.rs:23,1329,1486`, `crates/rv-ui/tests/rendering.rs:32,62`

**Interfaces:**
- Consumes: `gpui_kit::{AssetSource, SpringConfig, svg, with_animation}`, `gpui_kit::assets::AllAssets`, `MonoTheme`, `metrics`
- Produces:
  - `rv_ui_kit::assets::{ReelvoxAssets, BRAND_REEL_PATH, BRAND_HUB_PATH}` (`impl AssetSource for ReelvoxAssets`)
  - `rv_ui_kit::motion::{SPRING_SNAPPY, SPRING_GENTLE, DURATION_FAST, DURATION_NORMAL, should_animate}`
  - `rv_ui_kit::components::BrandMark` (`BrandMark::new(size: Pixels, theme: MonoTheme).tile(bool).spinning(bool)`)

- [ ] **Step 1: Author canonical `NAB Hub V2 · Soft Flange` SVG & OS icon generator**
  - Create `resources/icons/reelvox-app-icon.svg` matching Spec §4.1 (`64×64` viewBox, `#1C1C20` rounded tile `rx="14.5"`, `#303038` border, `#F5F5F7` 3-spoke NAB reel `r="20.6"` with 3 `120°`-rotated rounded flange cutouts + `r="5.6"` spindle cutout, `#F07D4F` hollow hub `r="5.4"` with `r="2.1"` center hole).
  - Create `scripts/generate-icons.py` and run it to regenerate all 6 files under `resources/icons/` (`icon.png` 512×512 or 1024×1024, `32x32.png`, `128x128.png`, `128x128@2x.png` 256×256, `icon.icns`, `icon.ico`). Verify dimensions and non-empty valid file headers with `file resources/icons/*`.

- [ ] **Step 2: Author `crates/rv-ui-kit/assets/` brand & Studio icon SVGs**
  - Create `brand/reelvox-reel.svg` (`fill="currentColor"`, verify clean rendering under GPUI's `usvg`/`resvg` — prefer explicit `fill-rule="evenodd"` compound path or verified `<mask>` so the 3 rounded sector cutouts never collapse into a solid circle) and `brand/reelvox-hub.svg` (`<circle cx="32" cy="32" r="3.75" fill="none" stroke="currentColor" stroke-width="3.3"/>`).
  - Create the 5 filled rounded-corner transport SVGs (`play`, `pause`, `square`, `skip-back`, `skip-forward`) using `fill="currentColor"` (`viewBox="0 0 24 24"`) and 14 Studio `1.65px`-stroke chrome SVGs (`search`, `plus`, `x`, `settings`, `panel-left`, `panel-right`, `panel-bottom`, `arrow-up`, `arrow-up-right`, `volume-2`, `volume-x`, `chevron-down`, `chevron-right`, `chevron-left`) derived from Lucide 24×24 geometry.

- [ ] **Step 3: Write failing tests for `ReelvoxAssets`, `motion`, and `BrandMark`**
  - In `crates/rv-ui-kit/src/assets.rs` (`#[cfg(test)]`): `reelvox_assets_loads_brand_studio_overrides_and_lucide_fallback` asserting `ReelvoxAssets.load(BRAND_REEL_PATH)`, `BRAND_HUB_PATH`, `"icons/play.svg"` (contains `fill="currentColor"`), `"icons/search.svg"` (contains `stroke-width="1.65"`), and an unoverridden Lucide path `"icons/sparkles.svg"` all succeed, and `list("icons/")` is sorted/deduped.
  - In `crates/rv-ui-kit/src/components/brand_mark.rs` (`#[cfg(test)]`): `brand_mark_renders_static_and_honors_reduce_motion` verifying `BrandMark::new(px(44.), theme).tile(true).spinning(true)` mounts with stable ID/size and disables animation when `reduce_motion` is active (or idle).

- [ ] **Step 4: Implement `assets.rs`, `motion.rs`, `brand_mark.rs`, and wire `ReelvoxAssets`**
  - Implement `ReelvoxAssets` using `include_bytes!` match table (zero extra crate dependencies needed in `rv-ui-kit/Cargo.toml`!) falling back to `gpui_kit::assets::AllAssets`.
  - Implement `motion.rs` (`SPRING_SNAPPY`, `SPRING_GENTLE`, `DURATION_FAST`, `DURATION_NORMAL`, `pub fn should_animate(cx: &App) -> bool { !cx.reduce_motion() }`).
  - Implement `BrandMark` in `components/brand_mark.rs` stacking `BRAND_REEL_PATH` + `BRAND_HUB_PATH`, optional `.tile(true)` dark squircle framing (`theme.viewer_surface` / `bg_chrome` tokens — zero raw colors per Rule 9!), and `.spinning(true)` using GPUI `with_animation` only when `spinning && motion::should_animate(cx)`.
  - Export `pub mod assets; pub mod motion;` from `crates/rv-ui-kit/src/lib.rs` and `pub use brand_mark::BrandMark;` from `crates/rv-ui-kit/src/components/mod.rs`.
  - Register `rv_ui_kit::assets::ReelvoxAssets` in `crates/rv-ui/src/main.rs`, `crates/rv-ui/examples/playground.rs`, and `crates/rv-ui/tests/rendering.rs`.

- [ ] **Step 5: Verify Task 1**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui-kit && bash scripts/guardrails.sh`
  - Expected: All `rv-ui-kit` tests pass and Rules 1–9 pass (zero Rule 9 raw color/size violations).

---

### Task 2: Amber Warm-Neutral Design Tokens, WCAG 2.1 AA Gate & GPUI Theme Projection

**Files:**
- Modify: `crates/rv-core/src/tokens.rs`
- Modify: `crates/rv-ui-kit/src/theme.rs`
- Modify: `crates/rv-ui-kit/src/components/button.rs:484-502`

**Interfaces:**
- Consumes: Spec §5.1–§5.4 exact hex/rgba tables
- Produces:
  - `rv_core::ThemeTokens` with added fields: `tab_active_bg`, `tab_active_border`, `tab_hover_bg`, `accent_fill`, `accent_fill_hover`, `accent_fill_fg`
  - `rv_ui_kit::theme::MonoTheme` mirroring all 6 new `Hsla` fields
  - Updated `rv_ui_kit::theme::apply_theme_to_gpui` & `MonoButtonVariant::Primary` using `accent_fill` / `accent_fill_hover` / `accent_fill_fg`

- [ ] **Step 1: Write failing WCAG 2.1 AA contrast test & updated token parity tests**
  - In `crates/rv-core/src/tokens.rs`: add `wcag_aa_contrast_holds_for_both_themes` implementing exact WCAG 2.1 sRGB linearization, alpha compositing over surface, and contrast ratio `(L1 + 0.05) / (L2 + 0.05) >= 4.5` for:
    - `fg`, `fg_2`, `fg_3` on `bg`, `bg_panel`, `bg_chrome`, `bg_elev`, `surface_button`, `tab_active_bg`, `tab_hover_bg`
    - `accent` on `bg`, `bg_panel`, `bg_chrome`, `surface_button`
    - `accent_fill_fg` on `accent_fill` and `send_accent_fg` on `send_accent`
    - `ok`, `warn`, `err`, `cue` on `bg` and `bg_panel`
    - `err_fg` on `err`
    - Pixel-separation invariant: Dark `send_disabled_bg` vs Dark `bg_elev` max channel diff `>= 6`; Light `send_disabled_bg` vs Light `bg_elev` max channel diff `>= 6`.
  - Update legacy Monochrome Pro hex assertions in `crates/rv-core/src/tokens.rs` and `crates/rv-ui-kit/src/theme.rs` to assert the Amber Warm-Neutral palette values and GPUI theme mappings (`colors.primary == mono.accent_fill`, `colors.primary_foreground == mono.accent_fill_fg`, `colors.tab_active == mono.tab_active_bg`, `colors.slider_bar == mono.accent`).

- [ ] **Step 2: Run tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core tokens`
  - Expected: Compile error / failure on missing fields and legacy palette values.

- [ ] **Step 3: Implement Amber Warm-Neutral tokens in `rv-core`, projection in `rv-ui-kit/src/theme.rs`, and `Primary` fill in `button.rs`**
  - Add the 6 new fields to `ThemeTokens` and populate exact Dark & Softened-Airy Light values from Spec §5.2 (including `send_disabled_bg: #32323A` dark / `#EEEDE9` light, `accent_fill: #C24C21` dark / `#C44E21` light, `accent_fill_hover: #D45729` dark / `#AE431A` light, `accent_fill_fg: #FFFFFF`, warm-neutral `meter_mono` and `spectrogram_overlay`).
  - Update `ThemeTokens::primary_hover()` / `primary_active()` to use `accent_fill_hover` / `accent_fill.active_shade()`.
  - Mirror all 6 fields onto `MonoTheme` and update `paint_theme_colors` per Spec §5.3.
  - Update `crates/rv-ui-kit/src/components/button.rs:485-487` so `MonoButtonVariant::Primary` in `paint_base_variant` paints `theme.accent_fill`, `theme.accent_fill_fg`, and hover `theme.accent_fill_hover` (matching `Button::primary` via `colors.button_primary*`).

- [ ] **Step 4: Verify Task 2**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core && cargo test -p rv-ui-kit && bash scripts/guardrails.sh`
  - Expected: All `rv-core` and `rv-ui-kit` tests (including `wcag_aa_contrast_holds_for_both_themes`) pass; Rules 1–9 pass.

---

### Task 3: Layer-2 Generic Controls (`HorizontalTabStrip` / `strip_tab`, `TrackSlider`, `MonoKbd`)

**Files:**
- Modify: `crates/rv-ui-kit/src/components/tabs.rs`
- Create: `crates/rv-ui-kit/src/components/slider.rs`
- Create: `crates/rv-ui-kit/src/components/kbd.rs`
- Modify: `crates/rv-ui-kit/src/components/mod.rs`

**Interfaces:**
- Consumes: `MonoTheme::{tab_active_bg, tab_active_border, tab_hover_bg, bg_chrome, accent, border_strong, fg, fg_2, fg_3, focus, bg_elev, border}`, `gpui_kit::{ScrollHandle, linear_gradient, linear_color_stop}`, `gpui_kit::base::{Slider, SliderTrack, SliderIndicator, SliderThumb}`, `gpui_kit::component::kbd::Kbd`, `gpui_kit::component::slider::SliderState`
- Produces:
  - `rv_ui_kit::components::{HorizontalTabStrip, HorizontalTabStripState, strip_tab, strip_tab_overlay_close, tab_strip}`:
    - `HorizontalTabStripState` holding `ScrollHandle` + drag-pan state (`scroll_handle(&self) -> &ScrollHandle`, `edge_auto_scroll(&mut self, pointer_x: Pixels, viewport: Bounds<Pixels>, rtl: bool)`).
    - `HorizontalTabStrip::new(id, label, state, theme)` mounting `.overflow_x_scroll().track_scroll(...)` with zero `Scrollbar`, vertical→horizontal wheel remap + native horizontal wheel, pointer drag-pan (middle button, empty strip background, or Shift+left-drag without stealing tab `on_drag`), and dynamic 20 px `linear_gradient` leading/trailing edge fade masks (RTL-aware).
    - `strip_tab(...)` locked to constant `FontWeight::MEDIUM` & `FONT_SIZE_SM`, active `tab_active_bg` + `1px` `tab_active_border`, inactive transparent + `.hover(|s| s.bg(tab_hover_bg).text_color(fg))` on all non-inert chips.
    - `strip_tab_overlay_close(group: SharedString, selected: bool, focused: bool, theme: &MonoTheme, cx: &App, close_btn: impl IntoElement) -> AnyElement` positioned `.absolute().top_0().bottom_0().right_0()` (RTL `.left_0()`), `0px` flex width, hidden (`opacity(0.)`) at rest on BOTH active and inactive unfocused tabs, revealed on `.group_hover(group, ...)` or when `focused`, backed by a `30px` `linear_gradient` matching `tab_active_bg` (if `selected`) or `tab_hover_bg`.
  - `rv_ui_kit::components::TrackSlider`:
    - `TrackSlider::new(id: &'static str, state: &Entity<SliderState>, label: impl Into<SharedString>, theme: MonoTheme).disabled(bool).width(Pixels).min_width(Pixels).expand_on_hover(Pixels)`
    - Fixed outer `24px` (`h_6`) `SliderTrack` hit area, `4px` rest bar expanding centered to `6px`/`8px` on hover/focus/drag via `.group_hover(...)`, `12px` circular thumb, preserving `id`, `slider-bar-container`, `Role::Slider`, and RTL.
  - `rv_ui_kit::components::MonoKbd`:
    - `MonoKbd::new(stroke: Keystroke, theme: MonoTheme)` wrapping Layer-1 `Kbd` at fixed `18px` centered height (`FONT_SIZE_2XS`, monospace, `bg_elev`, `1px` `border`, `RADIUS_XS`).

- [ ] **Step 1: Write failing unit tests for `HorizontalTabStrip`/`strip_tab`, `TrackSlider`, and `MonoKbd`**
  - In `tabs.rs`:
    - `strip_tab_keeps_constant_size_and_overlay_close_adds_zero_width`: verifies active vs inactive `strip_tab` width/height do not grow on selection or when mounting `strip_tab_overlay_close`, and `dock-tab-close-test` receives clicks in both LTR and RTL.
    - `horizontal_tab_strip_scrolls_on_vertical_wheel_without_scrollbar`: verifies wheel `dy` shifts `scroll_handle.offset().x` with zero `Scrollbar` child mounted.
  - In `slider.rs`:
    - `track_slider_keeps_fixed_24px_bounds_across_rest_hover_and_focus`: verifies `TrackSlider` exposes `Role::Slider`, exact caller `id`, inner `slider-bar-container`, and identical `24px` outer height across rest, hover, and keyboard focus (0.0 px layout shift).
  - In `kbd.rs`:
    - `mono_kbd_renders_compact_18px_keycap`: verifies `MonoKbd::new(Keystroke::parse("cmd-k").unwrap(), theme)` renders at `18px` height with native formatted shortcut text.

- [ ] **Step 2: Run tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui-kit`
  - Expected: Compile failures on new types/functions.

- [ ] **Step 3: Implement `tabs.rs` upgrades, `slider.rs`, `kbd.rs`, and re-exports**
  - Keep `crates/rv-ui-kit/src/components/tabs.rs` well under `1200` non-test lines (extract `horizontal_strip` into a submodule `tabs/horizontal.rs` if needed).
  - Verify `.test_support()` precedes `.track_focus(...)` everywhere, and every `px(...)` literal is a named `const` or `metrics::*` token (Rule 9).

- [ ] **Step 4: Verify Task 3**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui-kit && bash scripts/guardrails.sh`
  - Expected: All `rv-ui-kit` unit tests pass; Rules 1–9 pass cleanly.

---

### Task 4: Full-Width `TopTitlebar`, Unified 34 px Tab Strips (`ProjectTabsBar` & `DockGroupView`), & Dock Right-Click Plugin Menu

**Files:**
- Modify: `crates/rv-ui/src/app.rs`
- Modify: `crates/rv-ui/src/layout/top_titlebar.rs`
- Modify: `crates/rv-ui/src/layout/project_tabs_bar.rs`
- Modify: `crates/rv-ui/src/dock/zone_view.rs`
- Modify: `crates/rv-ui/src/dock/group_view.rs`
- Modify: `crates/rv-ui/src/dock/group_view/context_menu.rs`
- Modify (tests): `crates/rv-ui/src/tests.rs`, `crates/rv-ui/src/dock/tests.rs`

**Interfaces:**
- Consumes: `HorizontalTabStrip`, `HorizontalTabStripState`, `strip_tab`, `strip_tab_overlay_close`, `MonoKbd`, `ContextPopup`, `PopupMenu`, `MonoMenuRow`, `MonoPopupMenuItem`, `AnchoredPopover`
- Produces:
  - Full-width 40 px `TopTitlebar` mounted in `AppRootView` directly above `self.stage`
  - Uniform 34 px `ProjectTabsBar` and `DockGroupView` tab strips on `theme.bg_chrome`
  - Dock empty-strip / header right-click opening `add_menu` (`new_tab_entries()` 8 plugins) + tab right-click `"Open Panel"` (`shell.dock.openTab`) submenu

- [ ] **Step 1: Update & add failing shell/dock tests**
  - Update `crates/rv-ui/src/tests.rs`:
    - ~L2023: remove `dock-left-drag-spacer` from window-drag hit-target loop (`top-titlebar` owns main window drag).
    - ~L3370–3450: assert `top-titlebar` starts at `x = 0`, `y = IN_WINDOW_MENU_HEIGHT`, spans full window width above `dock-left-panel` and `dock-right-panel`, and owns macOS traffic-light clearance in both LTR and RTL regardless of `left_open`.
  - Update `crates/rv-ui/src/dock/tests.rs`:
    - ~L406–432: assert BOTH top and bottom split dock group headers are uniformly `px(34.)` with zero `drag-spacer`.
  - Add new tests in `crates/rv-ui/src/dock/tests.rs`:
    - `dock_strip_empty_right_click_opens_new_tab_plugin_menu`: right-clicking an empty dock header / strip area opens a context popup listing `PluginRegistry::new_tab_entries()` and clicking an entry opens that plugin in that dock group/zone.
    - `dock_tab_right_click_includes_open_panel_submenu`: right-clicking a dock tab shows the `dock-menu-open-panel` row opening the `new_tab_entries()` submenu and launching a plugin.
    - Verify `dock-tab-close-{id}` stays clickable and dirty indicator remains mounted unobstructed at rest.

- [ ] **Step 2: Hoist `TopTitlebar` & simplify `DockZoneView` / `DockGroupView` chrome**
  - Move `TopTitlebar::new(self.state.clone())` from `WorkspaceStageView` (`app.rs:549`) to `AppRootView::render` directly above `self.stage.clone()` (after `in_window_menu` on non-macOS).
  - In `top_titlebar.rs`: compute traffic-light clearance unconditionally on macOS when `caption.is_none()` (LTR leading `MAC_TRAFFIC_LIGHTS_INSET_PX + SPACE_4`, RTL symmetric clearance), compute `compact`/`compact_toggles` from full `window.viewport_size().width`, replace inline `Kbd` styling with `MonoKbd::new(..., theme)`, style active dock toggle buttons with `accent_soft` + `theme.accent` icon/border.
  - In `dock/zone_view.rs`: set `traffic: false`, `drag_spacer: false` in `zone_chrome`; update `stage_height` in `pane_size` to subtract `TOP_BAR_HEIGHT` + `FOOTER_HEIGHT`.
  - In `dock/group_view.rs`: remove `TOP_DOCK_HEADER_HEIGHT` and `drag-spacer` so every dock header is `GROUP_HEADER_HEIGHT` (`34px`).

- [ ] **Step 3: Migrate `ProjectTabsBar` & `DockGroupView` to `HorizontalTabStrip` + `strip_tab_overlay_close` + right-click plugin menu**
  - In `project_tabs_bar.rs`: replace manual `tabs_scroll` + `div` with `HorizontalTabStripState` + `HorizontalTabStrip` on `theme.bg_chrome` (34 px), keeping `+`, inline rename, worklist drag-reorder, track drop, `worklist-attention`, and `WorklistActionsMenu`, with zero summary stats text.
  - In `dock/group_view.rs`: replace raw `.overflow_x_scroll()` with `HorizontalTabStripState` + `HorizontalTabStrip` on `theme.bg_chrome`, move `dock-tab-close-{id}` into `strip_tab_overlay_close` (0 px width shift, hidden at rest on both active & inactive tabs, revealed on `.group_hover` or focus), keep trailing chrome strictly dock-only (`+`, overflow chevron, popout, drawer close), and wire right-click on the dock header / strip background to open the `add_menu` context popup.
  - In `dock/group_view/context_menu.rs`: support strip-background context menu (reusing `add_menu` inside `ContextPopup`) AND add the `dock-menu-open-panel` submenu (`shell.dock.openTab`) to `TabContextMenu` listing `PluginRegistry::new_tab_entries()` (reusing the `AnchoredPopover` pattern from `move_menu`; split into a helper submodule if approaching 1200 lines).

- [ ] **Step 4: Verify Task 4**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run -p rv-ui --lib -E 'test(/dock::|titlebar|worklist|resize|drag/)' && bash scripts/guardrails.sh`
  - Expected: All updated & new tests pass, Decision #5 60-step dock-resize test records **0 `AppRootView` renders**, Rules 1–9 pass.

---

### Task 5: Track Table Elastic Fill & Uniform Typography, Simplified Flush Transport Footer, & Settings About Brand Header

**Files:**
- Modify: `crates/rv-core/src/settings.rs:65`
- Modify: `crates/rv-ui/src/library/cells.rs:191-331`
- Modify: `crates/rv-ui/src/layout/unified_footer.rs`
- Modify: `crates/rv-ui/src/layout/playback_progress.rs`
- Modify: `crates/rv-ui/src/settings/about.rs`
- Modify (tests): `crates/rv-ui/src/{tests.rs,library/tests.rs,settings/tests.rs}`

**Interfaces:**
- Consumes: `BrandMark`, `TrackSlider`, `MonoTheme`, `AppSettings`
- Produces:
  - `AppSettings::default().library.auto_size_columns == true`
  - Uniform `theme.fg` / `FontWeight::NORMAL` metadata cells in `TrackTableView`
  - Simplified `UnifiedFooter` without `player-locate` or `footer-audio-info`, with `BrandMark` spinning placeholder and Layer-2 `TrackSlider`
  - Branded `Settings → About` header card

- [ ] **Step 1: Update & add failing tests**
  - Update `crates/rv-ui/src/library/tests.rs` (~L668, 3465, 5251, 5259, 5408) & `crates/rv-ui/src/settings/tests.rs` (~L374–377) where default `auto_size_columns` was asserted `false` → assert `true` (preserving explicit toggle tests to `false` and back).
  - Update `crates/rv-ui/src/tests.rs`:
    - ~L8077: click `footer-title` instead of `player-locate` to verify track location, and assert `window.try_find("player-locate").is_none()`.
    - ~L9659: assert `window.try_find("footer-audio-info").is_none()` and verify `footer-title` / `footer-meta` render while `player-seek` remains `Role::Slider` with `slider-bar-container`.
  - Add assertion in `crates/rv-ui/src/settings/tests.rs` verifying the About brand card (`about-brand-header`) renders.

- [ ] **Step 2: Implement Track Table elastic fill & uniform row color**
  - Set `auto_size_columns: true` in `crates/rv-core/src/settings.rs:65` (check `#[serde(default = "default_auto_size_columns")]` vs explicit wire compatibility: keep `#[serde(default)]` if existing serialized settings omitting the field must keep deserializing cleanly, or verify `rv-app`/`rv-core` settings serde tests!).
  - In `crates/rv-ui/src/library/cells.rs`: paint all standard metadata columns (`Title`, `Artist`, `Album`, `AlbumArtist`, `Genre`, `Year`, `TrackNo`, `DiscNo`, `Duration`, `SampleSpec`, `Bitrate`, `Size`) in uniform `if row.missing { theme.fg_3 } else { theme.fg }` with `FontWeight::NORMAL`; paint `Path` & `AddedAt` in `if row.missing { theme.fg_3 } else { theme.fg_2 }`. Do not apply special bold/accent color to `Title` on normal rows (playing state stays indicated by row `bg_play` + playing indicator icon in the index/play cell). Keep `selection.rs::row_background` untouched so `rendering.rs` row-selection contrast (`>= 20`) holds.

- [ ] **Step 3: Implement Simplified Flush Transport Footer & Settings About Brand Header**
  - In `crates/rv-ui/src/layout/unified_footer.rs`:
    - Remove `#player-locate` button and `#footer-audio-info` badge/formatting.
    - In `left_zone`, when `!has_track || !player.has_cover`, render `BrandMark::new(px(28.), *theme).spinning(playing)` inside the `44×44` (`CoverSize::Md`) cover frame (keeping cover preview clickable when `has_track && player.has_cover`, and ensuring 0 timers when paused/stopped/reduced-motion).
    - Replace local `footer_slider` + `FooterSlider` struct with Layer-2 `TrackSlider::new("player-volume", &self.volume, ...)` and update `playback_progress.rs` to use `TrackSlider::new("player-seek", &self.seek, ...)`.
    - Keep all 5 center transport buttons (`player-previous`, `player-play-pause`, `player-stop`, `player-next`, `playback-mode-trigger`), with `player-play-pause` using solid circular `MonoButtonVariant::Primary` (`accent_fill` + `#FFFFFF`).
  - In `crates/rv-ui/src/settings/about.rs`: prepend a flat brand header card (`id = "about-brand-header"`) with `BrandMark::new(px(48.), theme).tile(true)`, `"Reelvox"` title (`FONT_SIZE_2XL`, `FontWeight::SEMIBOLD`), and version summary above `SectionHeader("versions", ...)`.

- [ ] **Step 4: Verify Task 5**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run -p rv-core && cargo nextest run -p rv-ui --lib -E 'test(/library::|footer|playback_progress|settings::|locate/)' && bash scripts/guardrails.sh`
  - Expected: All tests pass (including Decision #6 60-step column resize `0` parent renders and 60 Hz `PlaybackProgressView` `0` footer notifications/renders); Rules 1–9 pass.

---

### Task 6: Built-In Plugin Visual & Layout Polish (`properties`, `transcode`, `chat`, `lyrics`, `realtime` analyzers)

**Files:**
- Modify: `crates/plugins/properties/src/single/common_view.rs`
- Modify: `crates/plugins/transcode/src/view.rs`
- Modify: `crates/plugins/chat/src/{composer.rs,tool_card.rs,code_block.rs}`
- Modify: `crates/plugins/lyrics/src/viewer.rs`
- Modify: `crates/rv-plugin-api/src/realtime.rs`
- Modify: `crates/plugins/oscilloscope/src/render.rs`

**Interfaces:**
- Consumes: `MonoTheme`, `metrics`, `ReelvoxAssets` (`IconName::Square` filled stop icon), Layer 1 `Input`/`RadioGroup`/`Clipboard`/`Disclosure`
- Produces: Polished pure-flat plugin views preserving every existing element ID, focus order, and RTL test invariant

- [ ] **Step 1: Refine `properties` (`common_view.rs`)**
  - Keep `FIELD_LABEL_W` (`112px`) cover column when `width >= 360.`, center artwork nicely, and make Edit-mode cover action buttons uniform `w_full()`.
  - Keep all 14 fields backed by existing `InputState` (`Input` in Edit mode, `view_mode::field` in View mode) organized into 4 semantic groups inside the form column:
    1. Primary Text (`form_grid_cols(width)`): `TITLE`, `ARTIST`, `ALBUM`, `ALBUMARTIST`, `GENRE`, `COMPOSER`
    2. Compact Numeric (`grid_cols(if width >= 520. { 5 } else if width >= 360. { 3 } else { 2 })` — using `u16` responsive helper): `DATE`, `TRACKNUMBER`, `TRACKTOTAL`, `DISCNUMBER`, `DISCTOTAL`
    3. Credits & Tempo (`form_grid_cols(width)`): `LYRICIST`, `BPM`
    4. Full-Width Comment (`w_full()`): `COMMENT`
  - Preserve every `track-field-{tab}-{KEY}` / `track-value-{tab}-{KEY}` ID and RTL ordering (`TITLE/ARTIST/ALBUM`, `LYRICIST/BPM`).

- [ ] **Step 2: Refine `transcode` (`view.rs`)**
  - Keep single compact internal toolbar; ensure preset `RadioGroup` uses responsive 1/2/3-col grid (`width >= 540. => 3`, `width >= 320. => 2`, else `1`), pure-flat selected card style (`bg(theme.bg_sel).border_color(theme.accent)`), and `pb(metrics::SPACE_16)` inside the scroll body so the bottom preset cards never clip.

- [ ] **Step 3: Refine `chat` (`composer.rs`, `tool_card.rs`, `code_block.rs`)**
  - `composer.rs`: replace heavy drop shadow / focus halo with crisp pure-flat `bg(theme.bg_elev)` + `border_1().border_color(if focused { theme.accent } else { theme.border_strong })`; replace the manual `STOP_GLYPH_SIZE` `div()` in `round_stop` with `MonoButton::icon_only("chat-stop-btn", IconName::Square, label).variant(MonoButtonVariant::Primary)...` (using our filled rounded stop icon); verify 0 raw Unicode glyph icons remain in `crates/plugins/chat/src/`.
  - `tool_card.rs`: single-layer pure-flat bordered card (`bg(theme.bg_subtle)`, `border_1().border_color(theme.border)`, `rounded(metrics::RADIUS_MD)`).
  - `code_block.rs`: clean header strip on `theme.bg_chrome` with `border_b(px(1.)).border_color(theme.border)` above the horizontally scrollable code body.

- [ ] **Step 4: Refine `lyrics` (`viewer.rs`) & Realtime Analyzers (`realtime.rs`, `oscilloscope/src/render.rs`)**
  - `lyrics/src/viewer.rs`: active synced row gets `bg(theme.bg_sel)` + a `2px` leading accent stripe (`border_s(px(2.), cx).border_color(theme.accent)` — mirrored in RTL!) + `FontWeight::SEMIBOLD` `theme.fg`; upcoming rows `theme.fg_2`; elapsed rows `theme.fg_3`.
  - `rv-plugin-api/src/realtime.rs`: tighten `analyzer_header` horizontal spacing (`gap(metrics::SPACE_4)`, `px(metrics::SPACE_8)`) with `flex_1().min_w_0()` readout so split bottom analyzers avoid premature truncation.
  - `oscilloscope/src/render.rs`: increase `XY_CORRELATION_STRIP` from `16.0` to `26.0`, paint `-1 / 0 / +1` on a dedicated `12px` top label lane and place the correlation bar track cleanly below it (`y = top + 14.0`, `h = 8.0`) so labels NEVER overlap the filled bar or center tick! Add a unit test asserting `label_bottom <= track.y`.

- [ ] **Step 5: Verify Task 6**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run -p rv-ui --features test-support --test plugins && cargo test -p rv-plugin-oscilloscope && bash scripts/guardrails.sh`
  - Expected: All plugin integration tests (including `properties`, `transcode`, `chat`, `lyrics`, `peak-meter`, `spectrum`, `oscilloscope`, `spectrogram`) pass; Rules 1–9 pass (all UI files `<= 1200` non-test lines).

---

### Task 7: Full Guardrails, Offscreen GPU Rendering Gate & Retina Visual Verification

**Files:**
- Verification only (fix any regressions uncovered before marking complete)

**Interfaces:**
- Consumes: Completed Tasks 1–6

- [ ] **Step 1: Run full repository guardrails & test suite**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 bash scripts/guardrails.sh --full`
  - Expected: Exit 0 — Rules 1–9, `cargo fmt --check`, `actionlint`, all Clippy configs (including `gpui-fast` + `gpui-pre` + Windows target), `cargo machete`, `cargo deny`, full `nextest` workspace + plugin tests, `tests/rendering.rs` GPU pixel probes (with zero threshold weakenings!), `cargo doc -D warnings`, and FFmpeg script tests all PASS.

- [ ] **Step 2: Capture Retina Metal offscreen snapshots across Dark, Light, and RTL**
  - Build playground once: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo build -p rv-ui --example playground --features devtools,test-support`
  - Snap Dark & Light PNGs into session scratch directory for:
    - `shell` (Dark, Light, and Dark `ar` RTL)
    - `settings` (`general` Dark/Light, `about` Dark/Light)
    - `player-footer` (Dark, Light)
    - `track-properties` (Dark, Light)
    - `transcode` (Dark, Light)
    - `ai-chat` (Dark, Light)
    - `realtime-analyzers` (Dark, Light)
    - `spectrogram` (Dark)
    - `lyrics` (Dark, Light)
  - Visually inspect every generated Retina PNG with `read_file` to verify:
    - `NAB Hub V2` reel cutouts & hollow amber hub render crisply in About and Footer
    - Zero 6 px seam between 40 px full-width `TopTitlebar` and 34 px dock/worklist tab strips
    - Tabs have constant font weight, clear hover/active surfaces, zero scrollbars
    - Track table fills 100% width with uniform metadata text color
    - Footer has no locate button or codec badge, retains Stop `■` and clean sliders
    - Chat composer & search `⌘K` use crisp icons/keycaps with zero raw glyphs
    - Oscilloscope correlation labels have zero overlap; Transcode & Properties have zero clipping
    - Light mode surfaces feel soft, airy, and readable.

- [ ] **Step 3: Clean up any temporary scratch files outside artifact dir and verify clean `git status`**
  - Verify `git status` contains only intended project changes (no merged `messages/*.json`, no stray PNGs inside repo).

---

## Self-Review Checklist (Completed)

1. **Spec coverage**: Every section (§4 Brand & Icons, §5 Tokens & WCAG, §6 Layer-2 components, §7 Shell/Titlebar/Tabs/Dock Menu/Table/Footer/About, §8 Plugins, §9 Guardrails & Tests) maps 1:1 to Tasks 1–7. Zero gaps.
2. **Step scan**: Every step names exact file paths, signatures, token values, test names, and verification commands; zero vague lines ("TBD", "handle edge cases") and zero bloated full-function transcripts.
3. **Type consistency**: `ReelvoxAssets`, `BRAND_REEL_PATH`, `BRAND_HUB_PATH`, `BrandMark`, `HorizontalTabStrip`, `HorizontalTabStripState`, `strip_tab`, `strip_tab_overlay_close`, `TrackSlider`, `MonoKbd`, and all 6 new `ThemeTokens`/`MonoTheme` fields match identically across Tasks 1–6.
4. **Review Focus**: All 5 high-risk failure modes (RTL mirroring, `usvg` SVG mask rendering, drag-pan vs drag-reorder coexistence, short active tab close overlay & dirty dot, GPU pixel-contrast gates) have explicit tests pinned to their owning tasks.
5. **Proportion**: Concise, focused plan strictly smaller than the code it directs.
