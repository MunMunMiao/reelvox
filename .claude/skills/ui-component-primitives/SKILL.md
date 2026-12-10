---
name: ui-component-primitives
description: Use when adding, modifying, or reviewing any GPUI view, layout, card, control, dialog, popover, shadow, border, focus ring, or animation in rv-ui, rv-plugin-api, crates/plugins/*, or rv-ui-kit.
---

# UI Component & Design Primitive Discipline

## Overview

Every visual surface, interactive control, elevation shadow, focus halo, and motion timing in Reelvox must flow through the shared component library (`gpui-kit` + `rv-ui-kit`) and pure-data primitives (`rv-core`).

**Core principle:** If app or plugin code hand-rolls a single bordered card, radio option, drop shadow, focus border, or hardcoded animation duration, the app's design primitives can no longer be guaranteed.

## The Iron Rule

```
NO HAND-ROLLED CONTROLS, SURFACE CHROME, SHADOWS, FOCUS BORDERS, OR ANIMATION TIMINGS IN APP OR PLUGIN CRATES.
```

This applies to `crates/rv-ui/src/`, `crates/rv-plugin-api/src/`, and `crates/plugins/*/src/` — for every new view, bug fix, or quick tweak, even if used in only one place.

**Violating the letter OR spirit is forbidden:**
- Never style a raw `div()` with `.border_1()`, `.shadow(...)`, or custom card chrome in an app or plugin crate.
- Never style `gpui_kit::base::Radio::new(...)`, `Select::new(...)`, `Command::new(...)`, `CommandItem::new(...)`, `Checkbox::new(...)`, or `PopupMenuItem::*` directly in an app or plugin crate.
- Never construct `BoxShadow::new(...)` outside `crates/rv-ui-kit/src/elevation.rs`.
- Never pass raw `Duration::from_millis(...)` / `Duration::from_secs(...)` literals or raw easing functions into `Animation::new`, `Transition::new`, `ShimmerText::duration`, or `.with_animation(...)` outside `crates/rv-ui-kit/src/motion.rs`.
- Never write instant `opacity(0.0)` + `group_hover(|s| s.opacity(1.0))` action bars in an app or plugin crate; use `RevealActions`.
- Never mix fixed `px` height/vertical padding/`.text_size(..)` into `PopupMenuItem::element(..)`, and never cancel upstream `gpui-component` `rem`-padded row hosts (`PopupMenuItem::element`, `CommandItem`/`MonoCommandItem`, `impl SelectItem`) with negative `Pixels` / `metrics::SPACE_*` margins (even inside `crates/rv-ui-kit/src/components/`).
- Never copy an existing legacy hand-rolled pattern from another file "for consistency".

## Mandatory 4-Step Component Recipe

Follow these four steps in exact order whenever building or editing UI:

1. **Check `gpui_kit::component` and `gpui_kit::base` first** (`Checkbox`, `RadioGroup`, `Scrollbar`, `TextView`, `ShimmerText`, `Tooltip`, `Command`, `Bubble`, `Icon`, `InputState`).
2. **Check `rv_ui_kit::components`, `rv_ui_kit::elevation`, and `rv_ui_kit::motion` next** (see Quick Reference below).
3. **If no existing component fits the business need, build it inside `crates/rv-ui-kit/src/components/`** — built strictly on `rv_core` tokens (`tokens/mod.rs`, `tokens/motion.rs`, `tokens/elevation.rs`), `rv_ui_kit::{theme, elevation, motion}`, and `gpui_kit::base` headless primitives (with `.test_support()` before `.track_focus()`, RTL `flex_row_dir`/`text_start`, `reduce_motion` support, and unit tests). Export it from `rv_ui_kit::components`, then consume it from the app/plugin crate.
4. **If a `[DOMAIN_EXCEPTION]` is genuinely unavoidable** (measured performance regression like Decision #6 `TrackTableView`, or verified upstream impossibility like `ImageViewerWindow`), record the exact zero-growth cap and rationale in `xtask/src/rules/component.rs` (Rule 5) and `docs/project-decisions.md` before writing the code.

## Quick Reference — Primitives & Components

| UI Need | Required API (`rv-ui-kit` / `gpui-kit`) | Forbidden Hand-Roll |
| :--- | :--- | :--- |
| Stage / inset / subtle / elevated / composer / code / floating-pill / drag-ghost card | `SurfaceCard::{stage, recessed, subtle, elevated, composer, code, floating_pill, drag_ghost}` or `Panel` | `div().bg(...).border_1().rounded(...).shadow(...)`, overriding `Panel` with ad-hoc `.shadow(...)` |
| Radio group & radio cards | `gpui_kit::base::RadioGroup` + `SelectableCard` | `Radio::new(...).border_1().bg(...).focus_visible(...)` |
| Select dropdown | `MonoSelect` + `MonoSelectItem` or `compact_select` | `Select::new(...).appearance(false).border_1()` |
| Command palette | `MonoCommand` / `MonoCommandGroup` / `MonoCommandItem` | `Command::new(...)` / `CommandItem::new(...)` |
| Checkbox | `MonoCheckbox` | `Checkbox::new(...)` |
| Popup & cascading menus / submenus | `MonoMenu` / `MonoSubmenu` / `MonoMenuRow` / `MonoPopupMenuItem` | `PopupMenuItem::*`, hand-rolled `open_submenu` + `AnchoredPopover` submenus |
| Buttons (incl. field-styled search trigger) | `MonoButton` (`Primary`, `Secondary`, `Ghost`, `Danger`, `DangerSoft`, `DangerGhost`, `Accent`, `Subtle`, `Field`, `Plain`) | `div().on_click(...)`, `build_base(theme).border_1()` |
| Inputs & textareas | `MonoInput`, `MonoTextarea` | Raw styled `Input` / `Textarea` |
| Code blocks with header & copy | `CodeCard` | Hand-styled bordered `div()` + header + `MonoClipboard` |
| Collapsible / thinking / tool details | `Disclosure` with `.content_fn(...)` | `.when(open, ...)` manual toggle `div()` |
| Hover / focus-revealed row action bars | `RevealActions` | `opacity(0.0).group_hover(..., \|s\| s.opacity(1.0))` |
| Switches, sliders, progress, tabs | `MonoSwitch`, `TrackSlider`, `MonoProgress`, `MonoSegmentedTabs`, `NavTabs`, `tab_strip` | Hand-styled track/thumb `div()`s |
| Modals, popovers, context menus, toasts | `ModalDialog`, `ConfirmDialog`, `AnchoredPopover`, `ContextPopup`, `ToastStack` | Raw `deferred(...)`, `anchored(...)`, `theme.scrim` |
| Block / pane `⚙` settings overlay | `BlockSettingsPopover` + `BlockSettingsSection` + `BlockSettingsRow::{Segmented, Switch, Drill, Stepper, ChecklistGrid}` | Hand-rolled settings `AnchoredPopover`, retired `analyzer_config_popover`, or nesting `compact_select` / `compact_select_end` / `DropdownMenu` inside a popover |
| Modular iOS-style grid, tile groups, drag/dodge/merge | `Springboard` + `SpringboardState` (`rv_ui_kit::components::springboard`) | Hand-rolled canvas tile/group chrome, drag/dodge/merge math, or `gpui-kit` `GridLayout`/`Dock` bolted with custom group overlays |
| Alerts, badges, chips, breadcrumbs, copy, shortcuts | `AlertBanner`, `StatusBadge`, `MonoTagChip`, `MonoBreadcrumb`, `MonoClipboard`, `MonoKbd`, `InlineConfirm` | Raw `Role::Alert`, unicode `'☑'`/`'☐'` |
| Elevation shadows & dark inset rim | `rv_ui_kit::elevation::{elevation_shadows, composer_shadows_lerp}` | `BoxShadow::new(...)`, retired `mono_*_shadow` |
| Keyboard focus ring | `rv_ui_kit::elevation::{focus_ring_shadows, focus_ring_on_surface}` or `.focus_ring()` | `.focus_visible(\|s\| s.border_1().border_color(...))` |
| Animation durations, easings & springs | `rv_ui_kit::motion::{dur_*, delay_hover_reveal, ease_*, transition_*, spring_*, enter_animation, sample_*}` | `Duration::from_millis(150)`, `ease_out_cubic` directly in plugins |
| Radii, spacing, type & icon sizes | `rv_ui_kit::theme::metrics::{RADIUS_*, SPACE_*, FONT_SIZE_*, LINE_HEIGHT_*, CONTROL_H_*, ICON_SIZE_*}` | Raw `px(...)`, `rems(...)`, `theme.radius_*` |

## Example — Right vs. Wrong

```rust
// ❌ BAD: hand-rolled radio card, shadow, border, and local 150 ms duration in a plugin/settings file
const FADE: Duration = Duration::from_millis(150);
Radio::new("opt-a").border_1().border_color(theme.border).bg(theme.surface_field)
    .focus_visible(move |s| s.border_color(theme.focus));
div().rounded_full().bg(theme.bg_elev).border_1().shadow(vec![BoxShadow::new(px(0.), px(8.), theme.shadow_contact)])
    .with_animation("fade", Animation::new(FADE).with_easing(ease_out_cubic), |d, t| d.opacity(t));

// ✅ GOOD: compose exclusively from rv-ui-kit components and primitives
SelectableCard::new("opt-a", theme)
    .checked(selected)
    .set_position(1, 2)
    .accessibility_label(label)
    .on_change(move |_, _, cx| select_a(cx))
    .child(content);

SurfaceCard::floating_pill("chat-jump-shell", theme)
    .animated_enter(true)
    .child(MonoButton::new("chat-jump-to-bottom", label).icon(IconName::ArrowDown).build(&theme, cx));
```

If `SurfaceCard` or `SelectableCard` lacks a needed business variant, add that variant or new component in `crates/rv-ui-kit/src/components/` first, test it there, and call it from the app/plugin.

### Interactive Pointer, Event & Upstream `rem` Alignment Rules
- **Cursor contract**: Every clickable primitive and interactive row (`MonoButton`, `SelectableCard`, `MonoSelect`/`MonoSelectItem`, `MonoCommand`/`MonoCommandItem`, `MonoCheckbox`, `MonoSwitch`, `MonoMenuRow`, `MonoPopupMenuItem`, `MonoSegmentedTabs`, `NavTabs`, `strip_tab`) MUST set `.cursor_pointer()` when enabled and default cursor when disabled — inside the primitive itself, never left to each call site. (`MonoSubmenu` and `MonoClipboard` delegate directly to upstream `gpui-component` `PopupMenuItem::Submenu` and `Clipboard`, which use the native macOS default arrow cursor.)
- **Cascading menus**: Never hand-roll submenu state (`open_submenu: Option<String>` + `AnchoredPopover`) in app or plugin code; use `MonoMenu` + `MonoSubmenu` + `MonoPopupMenuItem`, which wraps `gpui-component` `PopupMenu` for session caching, sibling-hover submenu close, arbitrary-depth recursion, `.extend_beyond_window()`, `POPUP_PRIORITY + 1` layering, RTL placement, modal dismissal, and keyboard navigation.
- **Block / pane settings overlays (zero popup-in-popup)**: Every canvas block's `⚙` settings overlay MUST use `rv_ui_kit::components::BlockSettingsPopover` (which owns the `⚙` trigger via `AnchoredPopover::trigger`, scales in `Rems` at `21.5rem`, matches the shell menu/picker primitive scale with `CONTROL_H_MD` 28 px interactive rows / `FONT_SIZE_SM` 12 px labels / `MonoButtonSize::Sm` segmented controls, keeps header/footer sticky, and handles multi-option/long-label choices via in-place `BlockSettingsRow::Drill` sub-pages). NEVER nest `compact_select`, `compact_select_end`, `MonoSelect`, or `DropdownMenu` inside `AnchoredPopover` or `BlockSettingsPopover`.
- **Upstream `rem` alignment** (enforced workspace-wide by Rule 5, including `crates/rv-ui-kit/src/components/`, and by Rule 9 for `metrics` token types): `Theme::font_size` (`window.rem_size()`) is the single global zoom axis controlled by `UiFontSize` (`14 / 16 / 18 / 20px`, default `16px`). All scalable typography, line heights, spacing, control heights, icon sizes, and virtualized row heights MUST use `Rems` (`rv_ui_kit::theme::metrics::*` or GPUI Tailwind helpers such as `.text_sm()`, `.px_2()`, `.gap_2()`), resolving to `Pixels` only via `.to_pixels(window.rem_size())` / `.to_pixels(metrics::app_rem_size(cx))` when pixel geometry math is required. Reserve `Pixels` strictly for invariant physical details (`1px` borders/hairlines, radii, shadows, motion slide travel, audio canvas pixels, window min/max bounds). Upstream row hosts therefore compute padding and row height in `rems` (`PopupMenu` rows = `rems(1.625)` + `.text_sm()`, `CommandState::item_row` = `.px_2()`/`.py_1p5()`, `SearchableListItemElement` = `.py_1()`). Inside `PopupMenuItem::element(..)`, always inherit upstream row height and `.text_sm()`/`.text_xs()` (never call `.h(..)`, `.min_h(..)`, `.text_size(..)`, or pixel `.py`/`.pt`/`.pb(..)`). Whenever a wrapper expands edge-to-edge across an upstream `rem`-padded row (`CommandItem`, `MonoCommandItem`, `impl SelectItem`, `PopupMenuItem::element`), declare named `const ...: Rems = rems(..)` constants matching the upstream `rem` padding rather than negating `metrics::SPACE_*` or `px(..)`.
- **Buttons inside drag handles**: Any clickable control nested inside an ancestor with a `MouseDown` drag handler MUST chain `.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())` so real multi-frame clicks never arm a drag shield before `MouseUp`.
- **Modular iOS Springboard grids**: Use `rv_ui_kit::components::springboard` (`Springboard`, `SpringboardState`, `SpringboardItem`, `SpringboardConfig`, `SpringboardCopy`, `SpringboardEvent`, `TileConstraints`). `gpui-kit 0.13.0`'s `GridLayout` only models flat single-tile areas with SE-corner resize and fixed scrolling rows, and its `Dock` is a binary split tree; neither expresses multi-tab groups, `0ms` tab-bar merge, `180ms` dwell merge with pointer+heading composite arbitration, 8-edge resize, elastic comfort-capped tracks, lazy-carve single-tab tear-off, or `0px`-shift unified-shield Edit Mode overlays. App code consumes `Springboard` as a thin domain adapter and never hand-rolls tile chrome, drag math, or resize handles.

## Rationalization Table

| Excuse | Reality |
| :--- | :--- |
| "It's only used in one view; extract to `rv-ui-kit` once reused in 2+ places." | Single-use hand-rolled chrome still breaks design-primitive guarantees, Dark inset rims, focus halos, and motion consistency. Build the component or variant in `rv-ui-kit` on the first use. |
| "I'm matching the existing pattern in `appearance.rs` / another file for consistency." | Copying a legacy hand-roll spreads drift. Use the `rv-ui-kit` component (and migrate or flag the legacy site). |
| "A local `const FADE: Duration = Duration::from_millis(150)` is the smallest single-file diff." | Hardcoded durations violate the CDS 4-tier timing scale (`60/120/200/300 ms`), break `reduce_motion` consistency, and fail Rule 9. Use `rv_ui_kit::motion::*`. |
| "I wrapped `Panel` and just added `.bg(...)`, `.border_color(...)`, `.shadow(...)`." | Overriding a component's surface, border, and shadow at the call site is hand-rolling chrome in disguise. Pick the matching `SurfaceCard` variant or add a semantic variant in `rv-ui-kit`. |
| "It's just a 3-line wrapper `div()` around `MonoButton` for a floating pill or action bar." | Floating pills and hover action bars carry elevation, dark rim polarity, and timed reveal rules. Use `SurfaceCard::floating_pill` and `RevealActions`. |
| "We're under tight time pressure; I'll clean it up into `rv-ui-kit` later." | "Later" never happens and `xtask` Rules 5 & 9 reject hand-rolled borders, shadows, radios, and animation durations at commit time anyway. |

## Red Flags — STOP and Move to `rv-ui-kit`

If you catch yourself writing ANY of these in `crates/rv-ui/src/`, `crates/rv-plugin-api/src/`, or `crates/plugins/*/src/`, STOP immediately:
- `.border_1()` or `.shadow(` on a `div()`, `Radio`, `Select`, or `Panel`
- `BoxShadow::new(`
- `gpui_kit::base::Radio::new(`, `Select::new(`, `Command::new(`, `CommandItem::new(`, `Checkbox::new(`, `Switch::new(`, `Progress::new(`, or `PopupMenuItem::`
- `compact_select(` / `compact_select_end(` inside any file hosting `AnchoredPopover` or `BlockSettingsPopover`, or retired `analyzer_config_popover`
- `Animation::new(Duration::from_` or `Transition::new(Duration::from_`
- `.opacity(0.0)` + `.group_hover(..., |s| s.opacity(1.0))`
- `.focus_visible(|s| s.border_color(...))` instead of `focus_ring_shadows` / `MonoButton` / `SelectableCard`
- `.h(..)` / `.min_h(..)` / `.text_size(..)` / pixel `.py(..)` inside `PopupMenuItem::element(..)`, or negative `metrics::SPACE_*` / `px(..)` margins inside `CommandItem`, `MonoCommandItem`, `impl SelectItem`, or `PopupMenuItem::element(..)` (even in `crates/rv-ui-kit/src/components/`)
- "Just for this one screen..." / "Matches the old file..." / "Once reused elsewhere..."

## Verification

Before finishing any UI change, run:
```bash
bash scripts/guardrails.sh
```
Rules 3, 5, and 9 mechanically verify focus ordering, component boundaries, design tokens, elevation/motion primitives, and skill parity.
