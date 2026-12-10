# Player Component Responsive Redesign Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rebuild `rv-plugin-player` around a continuous 4-archetype responsive matrix with uncapped fluid artwork, symmetric 5-button transport, drag-only volume percentage badge + tight-space volume popover, progressive wrapping metadata with separate audio spec pills, and Title-only ping-pong marquee scrolling with dynamic edge fades.

**Architecture:** First add three clean Layer-2 primitives/extensions in `crates/rv-ui-kit/src/components/` (`CoverSize::Custom(u16)`, `TrackSlider::drag_badge`, and `MarqueeText`) so all overlay/gradient/animation work stays inside the Rule-5-exempt UI kit boundary. Then decompose `crates/plugins/player/src/` into a pure layout solver (`layout.rs`), metadata/spec renderer (`metadata.rs`), volume/popover module (`volume.rs`), and four focused archetype renderers (`bar.rs`, `compact_card.rs`, `split_card.rs`, `card.rs`), finishing with updated host integration, rendering, and guardrail checks.

**Tech Stack:** Rust 2024, GPUI (`gpui-kit 0.11.0`, `gpui-fast 0.1.19`), `rv-ui-kit` (Layer-2 primitives + `MonoTheme` / `metrics`), `rv-plugin-api`, `rv-app`, `rv-i18n`, `xtask` guardrails (`scripts/guardrails.sh`).

**Spec:** `docs/superpowers/specs/2026-12-09-player-responsive-redesign-design.md`

## Global Constraints

- `#![forbid(unsafe_code)]` and `[lints] workspace = true` in every crate touched; zero `unsafe`, zero `clippy::unwrap_used` / `clippy::panic` in production code, zero stale `#[allow]` (`#[expect]` only if ever required).
- Every production Rust file stays `<= 1200` non-test lines (`xtask` `ui_drift`).
- Rule 5 (`xtask/src/rules/component.rs`): Zero `deferred(`, `anchored(`, or raw `canvas(` in `crates/plugins/player/`; all overlay/canvas primitives live in `crates/rv-ui-kit/src/components/`.
- Rule 9 (`xtask/src/rules/design_tokens.rs`): Use `metrics::*` and `MonoTheme` tokens; layout dimensions and breakpoint thresholds live in named `const` declarations; zero raw `rgb(`/`hsla(`/`px(<literal>)` in render expressions (except `0.` and `±1.` hairlines).
- `.test_support()` MUST precede `.track_focus(&handle)` on every interactive element chain (`AGENTS.md` §4.1).
- Prefix all non-interactive Cargo commands with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`.
- Strict zero-idle-wakeup invariant: `MarqueeText` schedules `0` animation frames when `!active` (paused), when `overflow <= 1.0`, or when `cx.reduce_motion()` is `true`.
- Only Track Title (`player-title`) uses `MarqueeText`; Artist, Album, combined `Artist · Album`, and spec pill rows wrap when wider than their container (never scroll).
- Zero persistent `player-volume-percent` element at rest; zero queue counter (`3/24`) anywhere.
- Preserve stable core IDs: `player-root`, `player-bar-layout`, `player-card-layout`, `player-cover-frame`, `player-title`, `player-previous`, `player-play-pause`, `player-stop`, `player-next`, `player-progress`, `player-elapsed`, `player-duration`, `playback-mode-trigger`, `player-mute`, `player-volume`, `player-error`, `player-error-dismiss`.

## Review Focus

1. **Pane resize while volume popover is open or volume slider is mid-drag**: Resizing from a popover-volume stage (`W < 600` Bar / `H < 200` CompactCard / `H < 212` Split) into an inline-volume stage must automatically close `player-volume-popover` so no stale floating overlay remains, and never leave `volume_dragging` stuck `true`. *(Pinned in Task 6 & Task 7.)*
2. **Track change, pause, and resume while Title marquee is mid-scroll**: Pausing mid-scroll must reset offset to `0`, hide both edge fades, and schedule `0` animation frames; switching to a different long track while playing must restart the marquee from `offset = 0` with `start_fade == 0.0` (never mid-phrase). *(Pinned in Task 3 & Task 7.)*
3. **Pathological CJK, Arabic RTL, and unbroken long Artist/Album strings wrapping in tight stages**: Very long wrapping Artist/Album strings inside `1266×90` Bar, `240×124` CompactCard, `520×187` LandscapeSplit, and `200×220`/`200×240` VerticalCard must remain strictly inside pane bounds (`assert_elements_within_viewport`, `assert_text_runs_non_overlapping`) and never push transport buttons out of view. *(Pinned in Task 7.)*
4. **Missing, zero, unknown, or DSD/CUE audio metadata**: Tracks with `codec = "unknown"`, `sample_rate = None`, `bitrate = Some(0)`, DSD (`2_822_400 Hz`), or CUE sheet paths must omit empty/zero/unknown pills cleanly, format DSD as `2.8 MHz`, and keep `CUE` / `Transcoding preview` / `Loading` visible across Tier 1, Tier 2, and Tier 3. *(Pinned in Task 5.)*
5. **Keyboard accessibility & non-interference for Volume Popover and Drag Readout**: Tabbing to `player-volume-trigger` opens `player-volume-popover` and Escape closes it; keyboard-focusing `player-volume` shows `player-volume-drag-readout` with localized aria-label while passive mouse hover keeps it hidden, and drag badge never alters `TrackSlider`'s fixed `24px` hitbox or steals pointer capture. *(Pinned in Task 2 & Task 6.)*

---

## File Structure

| File | Action | Single Responsibility |
| :--- | :--- | :--- |
| `crates/rv-ui-kit/src/components/cover_art.rs` | Modify | Add `CoverSize::Custom(u16)` (2px-quantized, `>= 16px`) and proportional placeholder icon scaling. |
| `crates/rv-ui-kit/src/components/slider.rs` | Modify | Add `.drag_badge(id, text, aria_label)` floating pill above thumb when dragging or keyboard-focused. |
| `crates/rv-ui-kit/src/components/marquee_text.rs` | Create | `MarqueeText` smooth ping-pong scrolling component with dynamic edge fade gradients (`0.0` at both ends) and zero-wakeup contract. |
| `crates/rv-ui-kit/src/components/mod.rs` | Modify | Export `marquee_text::MarqueeText`. |
| `crates/plugins/player/src/layout.rs` | Create | Pure 4-archetype responsive solver (`PlayerArchetype`, `InfoTier`, `VolumeMode`, `LayoutPlan`, `solve_layout`). |
| `crates/plugins/player/src/metadata.rs` | Create | `TrackMetadata` extraction (`format_codec_label`, spec formatters), Title-only `MarqueeText`, wrapping Artist/Album, and separate `StatusBadge` spec pills. |
| `crates/plugins/player/src/volume.rs` | Create | Restrained inline volume bar and tight-space `AnchoredPopover` volume control (`player-volume-trigger` / `player-volume-popover`). |
| `crates/plugins/player/src/bar.rs` | Modify | `SlimSingleRow` and `TwoRowCenter` horizontal bars, including right-zone spec pills at `W >= 960`. |
| `crates/plugins/player/src/compact_card.rs` | Create | `CompactCard` (`124 <= H < 220`, narrow) with inline progress `< 156` and popover volume `< 200`. |
| `crates/plugins/player/src/split_card.rs` | Create | `LandscapeSplit` (`124 <= H < 280 && W >= 360 && W >= H * 1.45`) with fluid left cover and right deck. |
| `crates/plugins/player/src/card.rs` | Modify | `VerticalCard` (`H >= 220`) with uncapped fluid hero cover, 2-zone composition, symmetric 5-button transport, and dedicated bottom volume row. |
| `crates/plugins/player/src/lib.rs` | Modify | Wire `layout`, `metadata`, `volume`, 4 archetype modules, popover open state, symmetric 5-button transport, and expanded unit tests. |
| `crates/rv-ui/src/ui_tree_audit.rs` | Modify | Add `"player-volume-popover"` to `OVERLAY_LAYER_IDS`. |
| `crates/rv-ui/tests/plugins/player.rs` | Modify | Replace `player_omits_sample_rate_and_bitrate_badge` with progressive spec-badge coverage and verify 5-button order + RTL containment. |
| `crates/rv-ui/src/tests.rs` | Modify | Update lines `2364` and `5268` for removal of permanent `player-volume-percent`. |

---

### Task 1: Add `CoverSize::Custom(u16)` Fluid Cover Support (`rv-ui-kit`)

**Files:**
- Modify: `crates/rv-ui-kit/src/components/cover_art.rs`

**Interfaces:**
- Consumes: Existing `CoverArt`, `CoverSize`, `MonoTheme::{radius_md, radius_lg}`.
- Produces:
  - `CoverSize::Custom(u16)` variant and `pub fn CoverSize::custom_px(side: f32) -> Self` (clamps `>= 16.0`, quantizes to nearest even `u16` to keep `COVER_IDS` bounded).
  - `pub fn CoverSize::side_px(self) -> Pixels` so callers (`BrandMark`, layout code) read the exact quantized side without duplicating match tables.

- [ ] **Step 1: Write failing unit tests in `crates/rv-ui-kit/src/components/cover_art.rs`**

Add `cover_size_custom_quantizes_clamps_and_renders_exact_square_bounds`:
```rust
#[gpui_kit::test]
fn cover_size_custom_quantizes_clamps_and_renders_exact_square_bounds(cx: &mut TestAppContext) {
    assert_eq!(CoverSize::custom_px(10.0), CoverSize::Custom(16));
    assert_eq!(CoverSize::custom_px(277.3), CoverSize::Custom(278));
    assert_eq!(CoverSize::custom_px(396.0).side_px(), px(396.));
    // Render CoverArt::new(10, None, CoverSize::custom_px(280.0), theme) and
    // CoverArt::new(11, None, CoverSize::custom_px(48.0), theme) in a 400x400 window,
    // asserting bounds sizes match size(px(280.), px(280.)) and size(px(48.), px(48.)).
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui-kit cover_size_custom`
Expected: FAIL to compile (`CoverSize::Custom` / `custom_px` / `side_px` not defined).

- [ ] **Step 3: Implement `CoverSize::Custom(u16)`, `custom_px`, `side_px`, and proportional placeholder scaling in `crates/rv-ui-kit/src/components/cover_art.rs`**

- Add `Custom(u16)` to `CoverSize`.
- `pub fn custom_px(side: f32) -> Self`: clamp finite positive input to `>= 16.0` (cap at `u16::MAX as f32`, fallback `16.0` if non-finite), round to nearest even `u16` (`((clamped / 2.0).round() as u16).saturating_mul(2).max(16)`).
- `pub fn side_px(self) -> Pixels`: returns `px(self.side_f32())`.
- Update `CoverSize::metrics`: for `Custom(side)` return `(f32::from(side), radius)` where `radius = if side >= 120 { theme.radius_lg } else if side >= 32 { theme.radius_md } else { 2.0 }`.
- Update `cover_body` placeholder icon size to `(side * 0.36).round().clamp(10.0, 56.0)` so `280px+` covers get balanced artwork placeholders.

- [ ] **Step 4: Run `rv-ui-kit` cover tests to verify pass**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui-kit cover_art`
Expected: PASS (both existing `cover_art_preview_enablement_is_independent_of_image` and new `cover_size_custom_quantizes_clamps_and_renders_exact_square_bounds`).

- [ ] **Step 5: Commit**

```bash
git add crates/rv-ui-kit/src/components/cover_art.rs
git commit -m "feat(rv-ui-kit): add fluid CoverSize::Custom support to CoverArt"
```

---

### Task 2: Add Floating Drag-Only Value Badge to `TrackSlider` (`rv-ui-kit`)

**Files:**
- Modify: `crates/rv-ui-kit/src/components/slider.rs`

**Interfaces:**
- Consumes: Existing `TrackSlider`, `MonoTheme`, `metrics::*`, `tabular_font_features`, `gpui_kit::{anchored, deferred}` (allowed inside `crates/rv-ui-kit/src/components/`).
- Produces:
  - `pub fn TrackSlider::drag_badge(mut self, id: &'static str, text: impl Into<SharedString>, aria_label: impl Into<SharedString>) -> Self`

- [ ] **Step 1: Write failing unit tests in `crates/rv-ui-kit/src/components/slider.rs`**

Add `track_slider_drag_badge_shows_only_on_drag_or_keyboard_focus_and_preserves_24px_bounds`:
- Mount `TrackSlider::new("test-vol", ...).width(px(120.)).drag_badge("test-vol-badge", "75%", "Volume: 75%")` beside an outside focusable/hoverable div (`"outside-slider"`).
- Assert at rest: `window.try_find("test-vol-badge").is_none()` and `window.find("test-vol").bounds().size == size(px(120.), px(24.))`.
- Hover `"test-vol"` (passive hover, no drag): assert `window.try_find("test-vol-badge").is_none()`.
- Press `"tab"` to keyboard-focus `"test-vol"`: assert `window.find("test-vol-badge").visible()`, `.label() == Some("Volume: 75%")`, and `"test-vol"` bounds remain `size(px(120.), px(24.))`.
- Click `"outside-slider"` (blur + pointer interaction): assert `window.try_find("test-vol-badge").is_none()`.
- Start pointer mouse-down on `"test-vol"` thumb (without releasing): assert `window.find("test-vol-badge").visible()` and its bottom edge is at or above the slider track center (floating above thumb).
- Complete pointer mouse-up: assert `window.try_find("test-vol-badge").is_none()`.

- [ ] **Step 2: Run test to verify it fails**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui-kit track_slider_drag_badge`
Expected: FAIL to compile (`drag_badge` method not found).

- [ ] **Step 3: Implement `TrackSlider::drag_badge` in `crates/rv-ui-kit/src/components/slider.rs`**

- Store `drag_badge: Option<(&'static str, SharedString, SharedString)>` on `TrackSlider`.
- Compute `show_badge = !self.disabled && (*drag.read(cx) || keyboard_focused)`.
- When `show_badge` and `let Some((badge_id, badge_text, badge_aria)) = self.drag_badge`:
  - Record slider bounds in keyed state via `.on_prepaint(...)` on `SliderIndicator` (or anchor relative to the thumb position `bounds.origin.x + pct * bounds.size.width` in LTR, mirrored in RTL) and render the badge inside `deferred(anchored().position(point(thumb_x, bounds.origin.y - metrics::SPACE_4)).anchor(Corner::BottomLeft)...).with_priority(POPUP_PRIORITY)` (centered horizontally on `thumb_x` via `Corner::BottomLeft` / negative half-width or `anchored().snap_to_window_with_margin(metrics::SPACE_4)`), with NO interactive handlers (zero hitbox / zero focus steal!).
  - Style: `bg(theme.fg)`, `text_color(theme.bg)`, `text_size(metrics::FONT_SIZE_XS)`, `font_features(tabular_font_features())`, `px(metrics::SPACE_6)`, `py(metrics::SPACE_2)`, `rounded(metrics::RADIUS_SM)`, `shadow_sm()`, `.id(badge_id).test_support().aria_label(badge_aria)`.
  - Ensure the outer slider layout height stays strictly `CONTROL_H_SM` (`24px`) so `track_slider_keeps_fixed_24px_bounds_across_rest_hover_and_focus` stays green.

- [ ] **Step 4: Run all `rv-ui-kit` slider tests**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui-kit slider`
Expected: PASS (all 3 slider tests pass in both LTR and RTL).

- [ ] **Step 5: Commit**

```bash
git add crates/rv-ui-kit/src/components/slider.rs
git commit -m "feat(rv-ui-kit): add floating drag_badge readout to TrackSlider"
```

---

### Task 3: Create `MarqueeText` Smooth Ping-Pong Component with Dynamic Edge Fades (`rv-ui-kit`)

**Files:**
- Create: `crates/rv-ui-kit/src/components/marquee_text.rs`
- Modify: `crates/rv-ui-kit/src/components/mod.rs`

**Interfaces:**
- Consumes: `crate::motion::should_animate`, `crate::theme::metrics`, `gpui_kit::{Animation, AnimationExt, ContentMask, Hsla, FontWeight, Pixels, SharedString, linear_color_stop, linear_gradient, fill, canvas}`.
- Produces:
  - `pub struct MarqueeText` exported via `rv_ui_kit::components::MarqueeText`:
    - `pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>, font_size: Pixels, color: Hsla, fade_bg: Hsla) -> Self`
    - `pub fn active(self, active: bool) -> Self`
    - `pub fn font_weight(self, weight: FontWeight) -> Self`
    - `pub fn centered(self, centered: bool) -> Self`
    - `pub fn rtl(self, rtl: bool) -> Self`
  - Pure helper (pub(crate) or pub for tests): `marquee_phase_state(elapsed_secs: f32, overflow_px: f32) -> MarqueeFrame { pub offset_px: f32, pub start_fade_alpha: f32, pub end_fade_alpha: f32 }` and `marquee_cycle_secs(overflow_px: f32) -> f32`.

- [ ] **Step 1: Write failing unit tests in `crates/rv-ui-kit/src/components/marquee_text.rs`**

Write 3 tests:
1. `marquee_phase_math_dwells_at_ends_and_hides_flush_edge_fades`:
   - For `overflow = 160.0` (`DWELL_SECS = 1.5`, `SPEED = 32.0`, `travel = 5.0`, `total = 13.0`):
   - At `t = 0.0` and `t = 1.4`: `offset_px == 0.0`, `start_fade_alpha == 0.0`, `end_fade_alpha == 1.0`.
   - At `t = 4.0` (mid forward travel): `0.0 < offset_px < 160.0`, `start_fade_alpha == 1.0`, `end_fade_alpha == 1.0`.
   - At `t = 6.5` and `t = 7.9` (end dwell): `(offset_px - 160.0).abs() < 0.01`, `start_fade_alpha == 1.0`, `end_fade_alpha == 0.0`.
   - At `t = 10.5` (mid return travel): `0.0 < offset_px < 160.0`, both fades `1.0`.
2. `marquee_text_schedules_zero_frames_when_fitting_paused_or_reduced_motion` (`#[gpui_kit::test]`):
   - Short text inside `240px` width with `active(true)` → `window.simulate_next_frame(cx) == 0`.
   - Long overflowing text inside `120px` width with `active(false)` (paused) → `window.simulate_next_frame(cx) == 0`.
   - Flip to `active(true)` → `window.simulate_next_frame(cx) > 0` (animates smoothly).
   - Flip back to `active(false)` (paused mid-scroll) → `window.simulate_next_frame(cx) == 0`.
   - Flip `active(true)` + `cx.set_reduce_motion(true)` → `window.simulate_next_frame(cx) == 0`.
3. `marquee_text_resets_phase_on_text_change_and_stays_within_bounds_in_ltr_and_rtl` (`#[gpui_kit::test]`):
   - Render long overflowing title in both `LTR` and `RTL` inside a `120px` container, verifying `window.find("test-marquee").bounds().size.width <= px(120.5)` and changing the text string re-keys the animation to `offset = 0`.

- [ ] **Step 2: Run test to verify it fails**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui-kit marquee_text`
Expected: FAIL (`marquee_text` module does not exist yet).

- [ ] **Step 3: Implement `MarqueeText` in `crates/rv-ui-kit/src/components/marquee_text.rs` and export from `mod.rs`**

Implementation approach (matching `tabs/horizontal.rs:297` and `brand_mark.rs:59`):
- Constants: `DWELL_SECS = 1.5`, `SCROLL_SPEED_PX_PER_SEC = 32.0`, `MIN_TRAVEL_SECS = 1.2`, `FADE_RAMP_PX = 8.0`, `EDGE_FADE_W = metrics::SPACE_12`, `OVERFLOW_EPSILON_PX = 1.0`.
- Measure single-line shaped width via `window.text_system().shape_line(self.text.clone(), self.font_size, &[text_run], None).width` using the window's active `text_style().font()` with `self.font_weight`.
- Record measured container width in keyed state (`window.use_keyed_state((id, "width"), ...)`) updated via `.on_prepaint(...)` (calling `window.defer` + `cx.notify` only when quantized width changes across frames — or painting directly via a custom `Element` / `canvas` so width is known synchronously on frame 1!).
- **Recommended clean GPU path**: Use `div().id(self.id).test_support().relative().w_full().min_w_0().overflow_hidden()` as the outer box.
  - When `!should_scroll` (`!self.active || overflow <= OVERFLOW_EPSILON_PX || !crate::motion::should_animate(cx)`): render a single `div().w_full().min_w_0().truncate().when(self.centered, |d| d.text_center())...child(self.text)` — **zero animation frames, zero fades**.
  - When `should_scroll`: compute `cycle_secs = marquee_cycle_secs(overflow)` and key `Animation::new(Duration::from_secs_f32(cycle_secs)).repeat()` on `(id, text_hash, quantized_overflow)` so any text/track change immediately resets `phase = 0.0`.
  - Inside the `.with_animation(..., move |el, phase| { ... })` callback, compute `MarqueeFrame { offset_px, start_fade_alpha, end_fade_alpha } = marquee_phase_state(phase * cycle_secs, overflow)`:
    - Shift inner `whitespace_nowrap()` text via `ml(px(-offset_px))` in LTR (`mr(px(-offset_px))` / `justify_end()` in RTL), painted inside `overflow_hidden()`.
    - Paint left & right edge fade strips (`w(EDGE_FADE_W)`, zero hitbox `canvas(...)` using `linear_gradient` with `linear_color_stop(fade_bg.opacity(alpha), 0.)` → `linear_color_stop(fade_bg.opacity(0.), 1.)`) ONLY when `alpha > 0.001` (so at `offset <= 0.5` start fade paints NOTHING, and at `overflow - offset <= 0.5` end fade paints NOTHING!).
  - Ensure any test text bounds stay clipped inside the outer box (if `gpui-fast` records unclipped child text bounds beyond container width, paint the scrolling line via `ShapedLine::paint` inside `window.with_content_mask(Some(ContentMask { bounds }))` + `.test_text(...)` on the outer box so `texts(window)` reports the container bounds — verify directly in Step 4!).

- [ ] **Step 4: Run `rv-ui-kit` marquee tests**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui-kit marquee_text`
Expected: PASS (all 3 tests pass, including zero-frame checks and RTL containment).

- [ ] **Step 5: Commit**

```bash
git add crates/rv-ui-kit/src/components/marquee_text.rs crates/rv-ui-kit/src/components/mod.rs
git commit -m "feat(rv-ui-kit): add MarqueeText with ping-pong scroll and dynamic edge fades"
```

---

### Task 4: Create Pure 4-Archetype Responsive Layout Solver (`crates/plugins/player/src/layout.rs`)

**Files:**
- Create: `crates/plugins/player/src/layout.rs`
- Modify: `crates/plugins/player/src/lib.rs` (add `mod layout;`)

**Interfaces:**
- Consumes: `gpui_kit::{Pixels, Size, px}`, `rv_ui_kit::components::CoverSize`.
- Produces:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub(crate) enum PlayerArchetype {
      Bar { two_row_center: bool },
      CompactCard,
      LandscapeSplit,
      VerticalCard,
  }

  #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
  pub(crate) enum InfoTier {
      TitleOnly = 0,
      CombinedSubtitle = 1,
      SplitArtistAlbum = 2,
      FullWithSpecs = 3,
  }

  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub(crate) enum VolumeMode {
      Inline,
      Popover,
  }

  #[derive(Debug, Clone, Copy, PartialEq)]
  pub(crate) struct LayoutPlan {
      pub(crate) archetype: PlayerArchetype,
      pub(crate) cover_size: CoverSize,
      pub(crate) info_tier: InfoTier,
      pub(crate) right_zone_specs: bool,
      pub(crate) show_bitrate: bool,
      pub(crate) volume_mode: VolumeMode,
      pub(crate) inline_volume_width: Option<Pixels>,
      pub(crate) compact_buttons: bool,
      pub(crate) show_mode_and_stop: bool,
      pub(crate) progress_stacked: bool,
      pub(crate) progress_compact: bool,
      pub(crate) progress_show_times: bool,
      pub(crate) max_wrap_lines: usize,
  }

  pub(crate) fn solve_layout(pane_size: Size<Pixels>) -> LayoutPlan
  ```

- [ ] **Step 1: Write failing table-driven unit tests in `crates/plugins/player/src/layout.rs`**

Cover every exact spec boundary in `solve_layout_matches_spec_across_all_archetypes`:
- `(320, 56)` → `Bar { two_row_center: false }`, `TitleOnly`, `Popover`, `show_mode_and_stop = false`, `progress_show_times = false`, `cover_size = Custom(40)`.
- `(490, 76)` → `Bar { two_row_center: true }`, `CombinedSubtitle`, `Popover`, `show_mode_and_stop = true`, `progress_show_times = true`.
- `(640, 84)` → `Bar { two_row_center: true }`, `CombinedSubtitle`, `Inline`, `right_zone_specs = false`.
- `(960, 90)` → `Bar { two_row_center: true }`, `SplitArtistAlbum`, `Inline`, `right_zone_specs = true`, `show_bitrate = false`.
- `(1266, 90.5)` (`ClassicWorkbench`) → `Bar { two_row_center: true }`, `SplitArtistAlbum`, `Inline`, `right_zone_specs = true`, `show_bitrate = true`.
- `(240, 124)` → `CompactCard`, `progress_stacked = false`, `Popover`, `CombinedSubtitle`.
- `(240, 160)` → `CompactCard`, `progress_stacked = true`, `Popover`.
- `(240, 204)` → `CompactCard`, `progress_stacked = true`, `Inline`.
- `(360, 124)` → `LandscapeSplit`, `progress_stacked = false`, `Popover`, `CombinedSubtitle`.
- `(520, 187)` (`48×8` split) → `LandscapeSplit`, `progress_stacked = true`, `Popover`, `SplitArtistAlbum`.
- `(520, 220)` → `LandscapeSplit`, `progress_stacked = true`, `Inline`, `SplitArtistAlbum`.
- `(560, 236)` → `LandscapeSplit`, `progress_stacked = true`, `Inline`, `FullWithSpecs`.
- `(200, 220)` → `VerticalCard`, `Inline`, `CombinedSubtitle`, `cover_size.side_px() >= px(40.)` and `<= px(44.)`.
- `(200, 240)` → `VerticalCard`, `Inline`, `CombinedSubtitle`, `cover_size.side_px() == px(52.)`.
- `(270, 320)` → `VerticalCard`, `Inline`, `SplitArtistAlbum`, `cover_size.side_px() == px(80.)`.
- `(470, 560)` (`PureListening`) → `VerticalCard`, `Inline`, `FullWithSpecs`, `show_bitrate = true`, `cover_size.side_px() == px(264.)`.
- `(580, 680)` → `VerticalCard`, `FullWithSpecs`, `cover_size.side_px() == px(384.)` (verifying uncapped fluid growth!).

- [ ] **Step 2: Run test to verify it fails**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-player solve_layout`
Expected: FAIL (`layout` module not yet implemented).

- [ ] **Step 3: Implement `crates/plugins/player/src/layout.rs`**

Implement every threshold and calibrated `reserved_h` formula verbatim from Spec §5.1–§5.5 using named `const`s (Rule 9 compliant).

- [ ] **Step 4: Run layout unit tests**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-player layout::`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/plugins/player/src/layout.rs crates/plugins/player/src/lib.rs
git commit -m "feat(player): add pure 4-archetype responsive layout solver"
```

---

### Task 5: Track Metadata Extraction, Separate Spec Badges & Wrapping Renderer (`crates/plugins/player/src/metadata.rs`)

**Files:**
- Create: `crates/plugins/player/src/metadata.rs`
- Modify: `crates/plugins/player/src/lib.rs` (add `mod metadata;`)

**Interfaces:**
- Consumes: `rv_ui_kit::components::{MarqueeText, StatusBadge, BadgeVariant, MonoButton}`, `rv_ui_kit::format::format_codec_label`, `crate::layout::InfoTier`, `crate::PlayerDisplay`.
- Produces:
  - `pub(crate) struct AudioSpecs { pub(crate) format: Option<String>, pub(crate) bit_depth: Option<String>, pub(crate) sample_rate: Option<String>, pub(crate) bitrate: Option<String>, pub(crate) is_cue: bool }`
  - `pub(crate) fn extract_audio_specs(state: &rv_audio::PlayerStateSnapshot, row: Option<&rv_core::TrackRow>) -> AudioSpecs`
  - `pub(crate) fn format_sample_rate(sample_rate_hz: i64) -> Option<String>` (`<= 0` → `None`; `>= 1_000_000` → `"{:.1} MHz"` trimmed; else kHz trimmed)
  - `pub(crate) fn render_spec_badges(display: &PlayerDisplay, show_bitrate: bool, centered: bool, wrap: bool, theme: MonoTheme, cx: &App) -> impl IntoElement`
  - `pub(crate) fn render_track_info(display: &PlayerDisplay, tier: InfoTier, title_size: Pixels, centered: bool, max_wrap_lines: usize, show_specs_here: bool, show_bitrate: bool, show_op_inline: bool, host: &PluginHost, app: &Arc<AppService>, theme: MonoTheme, cx: &App) -> impl IntoElement`

- [ ] **Step 1: Write failing unit tests in `crates/plugins/player/src/metadata.rs`**

Write tests covering Review Focus #4 and core formatting rules:
1. `audio_specs_extracts_separate_format_bit_depth_sample_rate_bitrate_and_cue`:
   - FLAC `24-bit`, `96_000 Hz`, `2840 kbps`, `cue_path = Some(...)` → `format = Some("FLAC")`, `bit_depth = Some("24-bit")`, `sample_rate = Some("96 kHz")`, `bitrate = Some("2840 kbps")`, `is_cue = true`.
   - DSD `1-bit`, `2_822_400 Hz`, `container = "dsf"`, `codec = "dsd_lsbf_planar"` → `format = Some("DSF")`, `bit_depth = Some("1-bit")`, `sample_rate = Some("2.8 MHz")`.
   - `44_100 Hz` → `Some("44.1 kHz")`.
   - Unknown / empty / zero values (`container = ""`, `codec = "unknown"`, `bit_depth = Some(0)`, `sample_rate = Some(0)`, `bitrate = Some(0)`) → all `None` (no `"UNKNOWN"`, `"—"`, or `"0 kbps"`).
2. `album_display_appends_year_only_when_present_and_omits_queue_info`:
   - Verifies `"All Melody (2018)"` when `year = Some(2018)` and `"All Melody"` when `year = None`.

- [ ] **Step 2: Run test to verify it fails**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-player metadata::`
Expected: FAIL (`metadata` module not yet implemented).

- [ ] **Step 3: Implement `crates/plugins/player/src/metadata.rs`**

- Extract `format` via `format_codec_label(container, codec, false)`; filter out `""`, `"—"`, and ASCII case-insensitive `"unknown"`.
- Render `player-title` as a `MonoButton::bare("player-title").focus_ring().on_press(locate_track)` wrapping **`MarqueeText::new("player-title-marquee", display.title, title_size, theme.fg, theme.bg).active(display.playing).font_weight(FontWeight::MEDIUM).centered(centered).rtl(display.rtl)`**.
- Render Artist, Album, and combined `Artist · Album` as **non-scrolling wrapping divs** (`whitespace_normal()`, capped cleanly to `max_wrap_lines` via `max_h(line_height * max_wrap_lines)` + `overflow_hidden()`, never `MarqueeText`!).
- Render separate `StatusBadge` chips with distinct stable IDs: `"player-spec-format"`, `"player-spec-bit-depth"`, `"player-spec-sample-rate"`, `"player-spec-bitrate"`, `"player-spec-cue"`, and `"player-transcode-badge"` (all `.mono(true)` for technical values; `BadgeVariant::Neutral` for specs, `BadgeVariant::Cue` for `CUE` and `Transcoding/Loading`). Ensure operational badges (`CUE` + `Transcoding/Loading`) appear in Tier 1, Tier 2, and Tier 3 whenever `show_op_inline` or `show_specs_here` is active.
- Never render any queue index or queue count anywhere.

- [ ] **Step 4: Run metadata unit tests**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-player metadata::`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/plugins/player/src/metadata.rs crates/plugins/player/src/lib.rs
git commit -m "feat(player): add progressive metadata, separate spec badges, and wrapping renderer"
```

---

### Task 6: Volume Control, Drag-Only Readout & Tight-Space Popover (`crates/plugins/player/src/volume.rs`)

**Files:**
- Create: `crates/plugins/player/src/volume.rs`
- Modify: `crates/plugins/player/src/lib.rs` (add `mod volume;`, add `volume_popover_open: bool` to `PlayerView`)
- Modify: `crates/rv-ui/src/ui_tree_audit.rs:17-36` (add `"player-volume-popover"` to `OVERLAY_LAYER_IDS`)

**Interfaces:**
- Consumes: `rv_ui_kit::components::{AnchoredPopover, PopoverAlign, MonoButton, MonoButtonSize, MonoButtonVariant, TrackSlider}`, `crate::PlayerView`, `crate::PlayerDisplay`.
- Produces:
  - `pub(crate) fn format_volume_badge(display: &PlayerDisplay) -> (SharedString, SharedString)` → `(short_text, aria_label)` (e.g. `("75%", "Volume: 75%")` or `("Muted", "Muted")` when muted / `0%`).
  - `pub(crate) fn render_inline_volume(display: &PlayerDisplay, volume_slider: &Entity<SliderState>, mute_tooltip_suppressed: bool, slider_width: Option<Pixels>, max_width: Option<Pixels>, compact_button: bool, theme: MonoTheme, cx: &mut Context<PlayerView>) -> impl IntoElement`
  - `pub(crate) fn render_popover_volume(display: &PlayerDisplay, volume_slider: &Entity<SliderState>, popover_open: bool, mute_tooltip_suppressed: bool, compact_button: bool, theme: MonoTheme, cx: &mut Context<PlayerView>) -> impl IntoElement`

- [ ] **Step 1: Write failing unit tests in `crates/plugins/player/src/volume.rs`**

Test `format_volume_badge_formats_active_and_muted_states`:
- `muted = false, gain = 0.75` → `("75%", "Volume: 75%")`.
- `muted = true, gain = 0.75` → `(t("player.volume.muted"), t("player.volume.muted"))`.
- `muted = false, gain = 0.0` → `(t("player.volume.muted"), t("player.volume.muted"))`.

- [ ] **Step 2: Run test to verify it fails**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-player volume::`
Expected: FAIL (`volume` module not yet implemented).

- [ ] **Step 3: Implement `crates/plugins/player/src/volume.rs` and update `OVERLAY_LAYER_IDS` in `crates/rv-ui/src/ui_tree_audit.rs`**

- `render_inline_volume`: Renders `[Mute button ("player-mute")] + [TrackSlider::new("player-volume", ...).drag_badge("player-volume-drag-readout", short_text, aria_label)]`, optional fixed width (`slider_width`) or `flex_1().min_width(VOLUME_SLIDER_MIN_W)` inside optional `max_w(max_width)`. Zero permanent `%` label!
- `render_popover_volume`: Wraps speaker trigger (`MonoButton::icon_only("player-volume-trigger", volume_icon(...), t("player.volume")).active_toggle(display.muted || popover_open)`) in `AnchoredPopover::new("player-volume-popover", theme).open(popover_open).trigger(trigger).prefer_above(true).align(PopoverAlign::End).scrollable(false).on_open_change(...)` containing a compact horizontal row (`w(POPOVER_VOLUME_WIDTH)` = `152px`, `px(SPACE_8)`, `py(SPACE_6)`): `[Mute button ("player-mute")] + [TrackSlider::new("player-volume", ...).flex_1().drag_badge("player-volume-drag-readout", ...)]`.
- Add `"player-volume-popover"` to `OVERLAY_LAYER_IDS` in `crates/rv-ui/src/ui_tree_audit.rs`.

- [ ] **Step 4: Run `rv-plugin-player` volume unit tests**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-player volume::`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/plugins/player/src/volume.rs crates/plugins/player/src/lib.rs crates/rv-ui/src/ui_tree_audit.rs
git commit -m "feat(player): add drag-badge inline volume and tight-space volume popover"
```

---

### Task 7: Implement All 4 Responsive Archetypes & Wire `PlayerView` (`crates/plugins/player`)

**Files:**
- Modify: `crates/plugins/player/src/bar.rs`
- Create: `crates/plugins/player/src/compact_card.rs`
- Create: `crates/plugins/player/src/split_card.rs`
- Modify: `crates/plugins/player/src/card.rs`
- Modify: `crates/plugins/player/src/lib.rs`

**Interfaces:**
- Consumes: `crate::layout::{LayoutPlan, PlayerArchetype, VolumeMode, solve_layout}`, `crate::metadata::{extract_audio_specs, render_spec_badges, render_track_info}`, `crate::volume::{render_inline_volume, render_popover_volume}`.
- Produces: Complete `PlayerView` rendering all 4 archetypes (`player-bar-layout`, `player-compact-card-layout`, `player-split-card-layout`, `player-card-layout`) with symmetric 5-button transport `[Mode][Prev][Play/Pause][Next][Stop]`.

- [ ] **Step 1: Update `render_transport_controls` in `lib.rs` to the symmetric 5-button order and implement `bar.rs`, `compact_card.rs`, `split_card.rs`, `card.rs`, and `PlayerView` dispatch in `lib.rs`**

Exact requirements from Spec §5 & §6:
- `render_transport_controls(display, app, compact_buttons, show_mode_and_stop, theme, cx)`:
  - Order: `[Mode ("playback-mode-trigger", when show_mode_and_stop)]` → `[Prev ("player-previous")]` → `[Play/Pause ("player-play-pause")]` → `[Next ("player-next")]` → `[Stop ("player-stop", when show_mode_and_stop)]`.
  - Button sizes: `compact_buttons` → side `MonoButtonSize::Xs` (`24px`), Play `MonoButtonSize::Sm` (`28px`); standard → side `MonoButtonSize::Sm` (`28px`), Play `MonoButtonSize::Md` (`32px`).
- `PlayerView::on_pane_resized`:
  - Recomputes `plan = layout::solve_layout(measured)`.
  - If `plan.volume_mode == VolumeMode::Inline && self.volume_popover_open`, sets `self.volume_popover_open = false` (Review Focus #1!).
  - Syncs `PlaybackProgressView` flags `(plan.progress_compact, plan.progress_stacked, plan.progress_show_times)` whenever changed.
- `PlayerView::render`:
  - Uses `plan = layout::solve_layout(measured)`.
  - Calls `build_display(self, plan.cover_size.side_px() > px(64.), cx)` so full-res cover loads for all large covers (Split & VerticalCard).
  - Dispatches cleanly to `bar::render_bar`, `compact_card::render_compact_card`, `split_card::render_split_card`, or `card::render_card`.
  - Remove retired `render_volume_percent`, `is_bar_layout`, `bar_progress_flags`, `card_progress_flags`.
- `bar.rs`:
  - `TwoRowCenter`: Left tiered width (`136/196/256/300px`) with fluid cover + wrapping `render_track_info`; Center (`max_w 480px`) 2-row `[Transport]` over `[Progress]`; Right (`plan.right_zone_specs` at `W >= 960` → `render_spec_badges(..., wrap = false)` beside `render_inline_volume`, or `render_popover_volume` at `W < 600`).
  - `SlimSingleRow`: Single-row budget-protected strip with popover volume `< 660` and inline restrained volume `>= 660`.
- `compact_card.rs`: `"player-compact-card-layout"`, horizontal cover + wrapping Tier-1 header, inline progress (`H < 156`) vs stacked progress (`H >= 156`), 5-button transport, popover volume in header (`H < 200`) vs dedicated bottom inline volume (`H >= 200`).
- `split_card.rs`: `"player-split-card-layout"`, left fluid cover `min(h - 2*pad, w * 0.42).max(84)` + right deck (info + inline/stacked progress + 5-button transport + popover volume `< 212` or dedicated bottom volume `>= 212`).
- `card.rs`: `"player-card-layout"`, two-zone vertical composition (Top Hero `flex_1 min_h_0` centered with uncapped fluid cover + wrapping info; Bottom Control Deck `max_w 420px` with stacked progress + 5-button transport + dedicated centered bottom volume `max_w 220px`).

- [ ] **Step 2: Write comprehensive `rv-plugin-player` unit tests in `crates/plugins/player/src/lib.rs`**

Update existing tests (removing permanent `player-volume-percent` checks) and add tests pinning every Review Focus item:
1. `all_four_archetypes_render_within_bounds_with_long_cjk_and_rtl_wrapping` (Review Focus #3):
   - Seed a track with a 70-char CJK+EN title, 65-char Artist, 70-char Album, `FLAC`, `24-bit`, `96_000 Hz`, `2840 kbps`.
   - Test across `(320, 56)`, `(490, 76)`, `(960, 90)`, `(1266, 90)`, `(240, 124)`, `(240, 150)`, `(520, 187)`, `(520, 236)`, `(200, 220)`, `(200, 240)`, `(470, 560)` in both `Locale::EnUs` and `Locale::Ar` (RTL):
     - Assert exact root layout ID, `assert_elements_within_viewport`, `assert_text_runs_non_overlapping`, `window.try_find("player-volume-percent").is_none()`, and absence of queue counters.
2. `card_and_wide_bar_enforce_symmetric_five_button_transport_order`:
   - Verify X-coordinate monotonicity: `playback-mode-trigger < player-previous < player-play-pause < player-next < player-stop` in LTR (and reversed in RTL), and `player-volume` sits strictly below `player-play-pause` on `VerticalCard` (`200×240`, `470×560`).
3. `tight_volume_popover_opens_adjusts_and_closes_automatically_on_resize_to_inline` (Review Focus #1 & #5):
   - Open at `(490, 76)` → click `"player-volume-trigger"` → assert `"player-volume-popover"` & `"player-volume"` & `"player-mute"` visible → press `"escape"` → popover closes; re-open popover → simulate resize to `(960, 90)` → assert `"player-volume-popover"` automatically closes and inline `"player-volume"` is visible.
4. `volume_drag_badge_appears_only_during_drag_and_clears_on_release`:
   - At `(960, 90)` assert `window.try_find("player-volume-drag-readout").is_none()`, emit `SliderEvent::Change(60.0)` / mouse-down drag → verify drag readout shows `"60%"` and clears after `SliderEvent::Release(60.0)`.
5. `title_marquee_animates_only_while_playing_and_resets_on_pause_or_track_change` (Review Focus #2):
   - Playing long title → animates; pause → `0` wakeups and resets; resume / switch track → starts cleanly from `0`.

- [ ] **Step 3: Run full `rv-plugin-player` test suite and clippy**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-player
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-ui-kit -p rv-plugin-player --all-targets -- -D warnings
```
Expected: All tests PASS and zero clippy warnings.

- [ ] **Step 4: Commit**

```bash
git add crates/plugins/player/src/
git commit -m "feat(player): implement 4-archetype responsive player redesign"
```

---

### Task 8: Update Host Integration Tests, GPU Rendering Verification & Full Guardrails (`crates/rv-ui`)

**Files:**
- Modify: `crates/rv-ui/tests/plugins/player.rs`
- Modify: `crates/rv-ui/src/tests.rs:2345-2380` and `crates/rv-ui/src/tests.rs:5260-5276`
- Verify: `crates/rv-ui/tests/rendering.rs`

**Interfaces:**
- Consumes: Updated `rv-plugin-player` element IDs (`player-spec-format`, `player-spec-sample-rate`, `player-spec-bitrate`, `player-volume`, `player-mute`, `player-bar-layout`, `player-card-layout`).
- Produces: Passing workspace UI integration tests, GPU offscreen rendering tests, and `scripts/guardrails.sh`.

- [ ] **Step 1: Update `crates/rv-ui/tests/plugins/player.rs` and `crates/rv-ui/src/tests.rs`**

1. In `crates/rv-ui/tests/plugins/player.rs`:
   - Replace `player_omits_sample_rate_and_bitrate_badge` with `player_shows_separate_audio_specs_in_spacious_presets_and_omits_queue`:
     - Seed a track with `codec = "flac"`, `container = "flac"`, `bit_depth = Some(24)`, `sample_rate = Some(48_000)`, `bitrate = Some(1753)`.
     - Verify both `ClassicWorkbench` (`player-bar-layout`, right-zone specs) and `PureListening` (`player-card-layout`, card specs) render separate visible badges `"player-spec-format"` (`"FLAC"`), `"player-spec-bit-depth"` (`"24-bit"`), `"player-spec-sample-rate"` (`"48 kHz"`), and `"player-spec-bitrate"` (`"1753 kbps"`), with `try_find("player-volume-percent").is_none()`, zero text overlap, and no queue counter text.
   - Extend `player_bar_and_card_preserve_rtl_containment_and_no_text_overlap` to also check `Locale::ZhHans` and assert symmetric 5-button X ordering.
2. In `crates/rv-ui/src/tests.rs`:
   - Line `2364` (locale i18n check): replace `("player-volume-percent", volume)` with checking `"player-volume"`'s localized accessibility label (`rv_i18n::t(locale, "player.volume")`) and verifying `window.try_find("player-volume-percent").is_none()`.
   - Line `5268` (devtools resize viewport bounds check): remove `"player-volume-percent"` from the permanent bounds list (keeping `"player-volume"` and `"player-mute"`).

- [ ] **Step 2: Run host plugin tests, affected `rv-ui` unit tests, and GPU rendering tests**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test plugins player
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --lib -- command_center_filters_and_localizes inspector_uses_one_shortcut_and_one_renderer
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test rendering -- player spectrogram_bottom_dock_split
```
Expected: All PASS with zero overlap, zero viewport overflow, and clean GPU screenshots.

- [ ] **Step 3: Run full repository guardrails & workspace clippy**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 ./scripts/guardrails.sh
```
Expected: All guardrail rules (DAG, `unsafe`, `.test_support()` order, Rule 5 component contract, Rule 9 design tokens, `ui_drift` file size `<= 1200`, i18n parity, clippy `-D warnings`) PASS cleanly.

- [ ] **Step 4: Commit**

```bash
git add crates/rv-ui/tests/plugins/player.rs crates/rv-ui/src/tests.rs docs/superpowers/specs/2026-12-09-player-responsive-redesign-design.md docs/superpowers/plans/2026-12-09-player-responsive-redesign.md
git commit -m "test(rv-ui): update player integration and i18n tests for responsive redesign"
```
