---
name: ui-component-primitives
description: Use when adding, modifying, or reviewing any GPUI view, layout, card, control, dialog, popover, shadow, border, focus ring, or animation in rv-ui, rv-plugin-api, crates/plugins/*, rv-components, or rv-ui-kit.
---

# UI Component & Design Primitive Discipline

## Overview

Every visual surface, interactive control, elevation shadow, focus halo, and motion timing in Reelvox must flow through the 4-layer UI stack (`gpui_kit::base -> rv-ui-kit [CDK + theme/elevation/motion/icons] -> rv-components [styled components] -> app/plugins`) and pure-data primitives (`rv-core`). **`gpui-component` (`gpui_kit::component`) is permanently removed and banned** across the entire workspace (Decision #34, enforced by `xtask` Rules 1 & 5).

**Core principle:** If app or plugin code hand-rolls a single bordered card, radio option, drop shadow, focus border, or hardcoded animation duration, the app's archival matte design primitives can no longer be guaranteed.

## The Iron Rule

```
NO HAND-ROLLED CONTROLS, SURFACE CHROME, SHADOWS, FOCUS BORDERS, OR ANIMATION TIMINGS IN APP OR PLUGIN CRATES — AND ZERO gpui-component ANYWHERE.
```

This applies to `crates/rv-ui/src/`, `crates/rv-plugin-api/src/`, and `crates/plugins/*/src/` — for every new view, bug fix, or quick tweak, even if used in only one place.

**Violating the letter OR spirit is forbidden:**
- Never import or enable `gpui_component` or `gpui_kit::component` anywhere in the workspace (including `crates/rv-ui-kit/` and `crates/rv-components/`).
- Never import `rv_ui_kit::cdk::{overlay, dialog, menu, portal}` (or `cdk::*` / bare `cdk`) directly in `crates/rv-ui/src/`, `crates/rv-plugin-api/src/`, or `crates/plugins/*/src/` — compose styled overlays/dialogs/menus from `rv_components`.
- Never call `deferred(...)` directly anywhere except `crates/rv-ui-kit/src/cdk/portal.rs` (`ElementPortal` is the sole deferred-portal owner workspace-wide).
- Never use `PopoverBackdrop::None` for modal menus, selects, or dropdowns; popovers/menus default to `PopoverBackdrop::Transparent` (`.occlude()` + `ScrollStrategy::Block`), reserving `.backdrop(PopoverBackdrop::None)` strictly for explicit non-modal inline popovers (e.g. `chat-skill-popover`).
- Never style a raw `div()` with `.border_1()`, `.shadow(...)`, or custom card chrome in an app or plugin crate.
- Never style `gpui_kit::base::Radio::new(...)`, `Select::new(...)`, `Command::new(...)`, `CommandItem::new(...)`, `Checkbox::new(...)`, `Switch::new(...)`, or `Progress::new(...)` directly in an app or plugin crate.
- Never construct `BoxShadow::new(...)` outside `crates/rv-ui-kit/src/elevation.rs`.
- Never pass raw `Duration::from_millis(...)` / `Duration::from_secs(...)` literals or raw easing functions into `Animation::new`, `Transition::new`, `ShimmerText::duration`, or `.with_animation(...)` outside `crates/rv-ui-kit/src/motion.rs`.
- Never write instant `opacity(0.0)` + `group_hover(|s| s.opacity(1.0))` action bars in an app or plugin crate; use `RevealActions`.
- Never use retired `BlockSettingsPopover` or `analyzer_config_popover`; every pane/analyzer overflow menu uses `MonoButton::dropdown_menu*` (`analyzer_overflow_button`) with cascading `MonoMenu` + `MonoSubmenu`.
- Never chain direct height, vertical padding, or font-size overrides (`.h(`, `.min_h(`, `.max_h(`, `.h_full(`, `.py(`, `.pt(`, `.pb(`, `.text_size(`, `.text_xs()`, `.text_sm()`, `.text_base()`, `.text_lg()`) onto component controls (`MonoButton`, `MonoInput`, `MonoSelect`, `MonoDropdownSelect`, `MonoSegmentedTabs`, `MonoNumberInput`, `MonoToggleChip`, `MonoSwitch`) outside `crates/rv-components/src/`; use `ControlSize::{Compact, Default, Large}` (`24 / 28 / 32px`, `Default = 28px`). Multi-line `MonoTextarea` height remains opt-in via `.height(...)`.
- Never use `ControlSize::Compact` on Settings form controls (`MonoInput`, `MonoSelect`, `MonoDropdownSelect`, `MonoSegmentedTabs`, `MonoNumberInput`) or `.small()` on Settings `MonoSwitch`: every Settings page enforces Sketch `28px` (`ControlSize::Default`) form controls and `22px` switches.
- Never call `.build_base(`, `MonoButton::bare(`, or `gpui_kit::base::Button::new(` outside `crates/rv-components/src/` (`bare` and `build_base` are `pub(crate)`): finish every `MonoButton` with `.build(&theme, cx)` (or `.pill()`), render `MonoToggleChip` via `.active_toggle(bool).theme(theme)`, and use `InteractiveSurface`, `StatusBarTrigger`, or `FocusRevealLink` for custom clickable surfaces.
- Never copy an existing legacy hand-rolled pattern from another file "for consistency".

## Mandatory 4-Step Component Recipe

Follow these four steps in exact order whenever building or editing UI:

1. **Check `rv_components`, `rv_ui_kit::{theme, elevation, motion, icon}`, and `rv_ui_kit::cdk` first** (see Quick Reference below), alongside allowed headless `gpui_kit::base` layout/scroll/grouping helpers (`RadioGroup`, `Scrollbar`, `VirtualList`).
2. **If no existing component fits the business need, build it inside `crates/rv-components/src/`** — built strictly on `rv_core` tokens (`tokens/mod.rs`, `tokens/motion.rs`, `tokens/elevation.rs`), `rv_ui_kit::{theme, elevation, motion, cdk}`, and `gpui_kit::base` headless primitives (with `.test_support()` before `.track_focus()`, RTL `flex_row_dir`/`text_start`, `reduce_motion` support, and unit tests). Export it from `rv_components`, then consume it from the app/plugin crate.
3. **Keep every UI module `<= 1200` non-test lines** (`xtask` Rule 3): split large dialogs, inspectors, or settings collections into submodules cleanly.
4. **If a `[DOMAIN_EXCEPTION]` is genuinely unavoidable** (measured performance regression like Decision #6 `TrackTableView`, or verified upstream impossibility like `ImageViewerWindow`), record the exact zero-growth cap and rationale in `xtask/src/rules/component.rs` (Rule 5) and `docs/project-decisions.md` before writing the code.

## Quick Reference — Primitives & Components

| UI Need | Required API (`rv-components` / `rv-ui-kit` / `gpui_kit::base`) | Forbidden Hand-Roll |
| :--- | :--- | :--- |
| Stage / inset / subtle / elevated / composer / code / floating-pill / drag-ghost card | `SurfaceCard::{stage, recessed, subtle, elevated, composer, code, floating_pill, drag_ghost}` or `Panel` | `div().bg(...).border_1().rounded(...).shadow(...)`, overriding `Panel` with ad-hoc `.shadow(...)` |
| Radio group & radio cards | `gpui_kit::base::RadioGroup` + `SelectableCard` | `Radio::new(...).border_1().bg(...).focus_visible(...)` |
| Select dropdown | `MonoDropdownSelect` + `SelectOption`, `MonoSelect` + `MonoSelectItem`, or `compact_select` | `Select::new(...).appearance(false).border_1()`, bespoke `MonoButton::Field` dropdown wrappers |
| Command palette & `/` picker | `MonoCommand` / `MonoCommandGroup` / `MonoCommandItem` | `Command::new(...)` / `CommandItem::new(...)` |
| Checkbox (3-state vector) | `MonoCheckbox` | `Checkbox::new(...)`, unicode `'☑'`/`'☐'` |
| Cascading popup & `•••` pane menus / submenus | `OverflowMenuButton`, `MonoMenu` / `MonoSubmenu` / `MonoMenuRow` / `MonoPopupMenuItem` / `analyzer_overflow_button` | `BlockSettingsPopover`, `analyzer_config_popover`, hand-rolled `open_submenu` + `AnchoredPopover` |
| Buttons (incl. field-styled search trigger, viewer chrome, overlay loading & dropdown trigger) | `MonoButton` (`Primary`, `Secondary`, `Ghost`, `Danger`, `DangerSoft`, `DangerGhost`, `Accent`, `Subtle`, `Field`, `Viewer`, `ViewerGhost`, `Plain`; `ControlSize::{Compact, Default, Large}`; `.pill()`, `.on_press()`, `MonoButtonLoadingPlacement::{Auto, Start, End, Overlay}`, `loading_delay`, `focusable_when_disabled`) | `div().on_click(...)`, `MonoButton::bare(...)`, `.build_base(...)`, chaining `.h(...)` / `.text_size(...)` |
| Clickable list rows, starter cards, tool rows, status-footer triggers & focus-reveal links | `InteractiveSurface`, `StatusBarTrigger`, `FocusRevealLink` | Raw `gpui_kit::base::Button::new(...)` or `MonoButton::bare(...)` outside `rv-components` |
| Cross-platform `28px` window menu bar | `MonoAppMenuBar` / `MonoAppMenu` | `gpui_kit::component::menu::AppMenuBar` |
| Inputs, numbers, paths, textareas & IME Enter guard | `MonoInput`, `MonoNumberInput` (`ClampBehavior`, scrub label, Shift/Alt stepping), `PathPickerField` (`PathMode::{Folder, File}`, `PathStatus`, `middle_truncate_path`), `MonoTextarea`, `is_ime_composing` | Raw styled `Input` / `Textarea`, bespoke numeric/path picker rows |
| AI chat unified composer capsule | `ChatComposerBar` + `ChatContextChip` + `ChatComposerActionState` | Side-by-side Send + Stop buttons, external floating selection banners |
| Markdown, code blocks, skeletons & spinners | `MarkdownText`, `CodeCard`, `MonoSkeleton` (`Line`/`Circle`/`Rect`/`Card`, `MonoSkeletonParagraph`, `MonoSkeletonRow`, `.wrap()`), `MonoSpinner`, `ShimmerText` | `gpui_kit::component` `TextView` / `Spinner` / `ShimmerText`, hand-rolled loading bones |
| Collapsible / thinking / tool details | `Disclosure` with `.content_fn(...)` | `.when(open, ...)` manual toggle `div()` |
| Hover / focus-revealed row action bars | `RevealActions` | `opacity(0.0).group_hover(..., \|s\| s.opacity(1.0))` |
| Switches, sliders, EQ faders, progress, tabs | `MonoSwitch`, `TrackSlider` (`Playback` / `Volume`, `ThumbAlignment::{Center, Contain}`, `bipolar_origin`), `VerticalFader` / `VerticalFaderBank`, `MonoProgress` (`MonoProgressOrigin::{Start, End, Center}`, `buffered_value`), `MonoSegmentedTabs`, `NavTabs`, `UnderlineTabs`, `tab_strip` / `strip_tab_with_folder` | Hand-styled track/thumb/fader/tab `div()`s |
| Settings cards, rows, metrics, radio lists & theme picker | `SettingsCard`, `FieldRow` (`Standard 42px` / `Compact 36px`), `KeyValueRow`, `MetricStatCard` / `MetricStatRow`, `RadioListCard` / `RadioListOption`, `ThemePreviewCard`, `StepperControl` (`24×24` vector `-` / `+` with hold-to-spin), `FormField` (`Vertical` / `Horizontal`), `FieldSet`, `FieldGroup` | ASCII `"-"` / `"+"` text buttons, hand-rolled `border_b` / `rounded_lg` settings cards, multi-line setting descriptions |
| Collection toolbars, entity rows, Level-4 detail & loading | `CollectionToolbar`, `CollectionCard`, `EntityListRow`, `DetailPageScaffold`, `LoadingRow` | Hand-rolled list rows, custom back headers, duplicated `rv-plugin-api` settings chrome |
| Pane headers, footers, dividers, splitters, scroll & drop zones | `PaneHeader`, `PaneFooter`, `Divider` (labeled / dashed / subtle / strong), `IconTile`, `ScrollArea`, `SplitPane` (`SplitPaneState`, `9px` draggable handle, `Escape` revert, double-click reset), `DropZone` | Raw `border_b` / `border_t` / `border_r` `div()` chrome, hand-wired `Scrollbar` overlays |
| Tabular & collapsible views | `KeyValueTable` (`KeyValueTableRow`, `InlineCellEditState`, `multiple_values`), `DataTable` (`DataTableColumn`, `DataTableRow`, `ColumnSort`, `TableDensity`, `TableSelectionState`), `CollapsibleCard` | Hand-rolled zebra tables or custom bordered expandable cards |
| Modals, popovers, tooltips, context menus, toasts | `ModalDialog` (`ModalMode`), `ModalHeader`, `ModalFooter`, `ConfirmDialog`, `AnchoredPopover` (`PopoverBackdrop::{Transparent, None}`), `ContextPopup`, `OverlayMotion`, `MonoTooltipTrigger` / `build_shell_tooltip_with_shortcut` (shared `500ms`/`300ms` warmup/skip `TooltipOverlay`), `ToastStack`, `rv_ui_kit::cdk::a11y::FocusTrap` | Raw `deferred(...)`, `anchored(...)`, `theme.scrim`, custom footer button rows |
| Modular iOS-style grid, tile groups, drag/dodge/merge | `Springboard` + `SpringboardState` (`rv_components::springboard`) | Hand-rolled canvas tile/group chrome or drag/resize math |
| Alerts, badges, dots, chips, breadcrumbs, copy, shortcuts | `AlertBanner` (`inline` / `banner`), `StatusBadge` (`BadgeSize`, `.count(n, max)`), `StatusDot`, `MonoTagChip` (`Backspace`/`Delete` dismiss, `.disabled()`), `InlineCodeChip`, `MonoBreadcrumb` (3–4 level), `MonoClipboard`, `MonoKbd` / `MonoKbdGroup`, `InlineConfirm` | Raw `Role::Alert`, raw `size(px(6.)).rounded_full()` dots, raw mono code pills, toast-emitting copy buttons |
| Shared DRY interaction & CDK engines (`rv_ui_kit::{interaction, cdk}`) | `TypeaheadBuffer`, `SafePolygon`, `SlidingIndicator`, `DragPrecisionState`, `MonoPressState`, `HoldSpinSession`, `fuzzy_score`, `WindowDragCapture` (`cdk::drag_drop`) | Ad-hoc per-widget typeahead timers, submenu hover timers, drag/hold loops |
| Elevation shadows (zero top gloss) | `rv_ui_kit::elevation::{elevation_shadows, attenuated_card_shadows, composer_shadows_lerp}` | `BoxShadow::new(...)`, retired `mono_*_shadow` |
| Keyboard `1.5px` zero-blur focus ring | `rv_ui_kit::elevation::{focus_ring_shadows, focus_ring_on_surface}` or `.focus_ring()` | `.focus_visible(\|s\| s.border_1().border_color(...))` |
| Animation durations, easings & springs | `rv_ui_kit::motion::{dur_*, delay_*, ease_*, transition_*, spring_*, enter_animation, sample_*, sample_spring_bounds}` | `Duration::from_millis(150)`, `ease_out_cubic` directly in plugins |
| Radii, spacing, type & `1:1` vector icon sizes | `rv_ui_kit::theme::metrics::{RADIUS_*, SPACE_*, FONT_SIZE_*, LINE_HEIGHT_*, CONTROL_H_*, ICON_SIZE_*}` | Raw `px(...)`, `rems(...)`, stretched non-square icons |

## Example — Right vs. Wrong

```rust
// ❌ BAD: hand-rolled radio card, shadow, border, and local 150 ms duration in a plugin/settings file
const FADE: Duration = Duration::from_millis(150);
Radio::new("opt-a").border_1().border_color(theme.border).bg(theme.surface_field)
    .focus_visible(move |s| s.border_color(theme.focus));
div().rounded_full().bg(theme.bg_elev).border_1().shadow(vec![BoxShadow::new(px(0.), px(8.), theme.shadow_contact)])
    .with_animation("fade", Animation::new(FADE).with_easing(ease_out_cubic), |d, t| d.opacity(t));

// ✅ GOOD: compose exclusively from rv-components and rv-ui-kit primitives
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

### Interactive Pointer, Cascading Menu & `rem` Alignment Rules
- **Cursor contract**: Every clickable primitive and interactive row (`MonoButton`, `InteractiveSurface`, `StatusBarTrigger`, `FocusRevealLink`, `SelectableCard`, `MonoSelect`/`MonoSelectItem`, `MonoCommand`/`MonoCommandItem`, `MonoCheckbox`, `MonoSwitch`, `MonoMenuRow`, `MonoPopupMenuItem`, `MonoSegmentedTabs`, `NavTabs`, `UnderlineTabs`, `strip_tab`) sets `.cursor_pointer()` when enabled and default cursor when disabled inside the primitive itself.
- **Cascading menus (`28px` rows, symmetric `6px` vertical padding)**: Never hand-roll submenu state (`open_submenu: Option<String>` + `AnchoredPopover`) or click-to-drill popovers (`BlockSettingsPopover`) in app or plugin code; use `MonoMenu` + `MonoSubmenu` + `MonoPopupMenuItem` (pure `GPUI + gpui_kit::base::Positioner`, `POPUP_PRIORITY + depth`, `100ms` hover intent, `0ms` sibling close, RTL auto-flip, `.beyond_window()` on `gpui-fast` with Wayland clamp fallback, and full keyboard navigation).
- **`rem` zoom alignment** (enforced workspace-wide by Rules 5 & 9): `window.rem_size()` is the single global zoom axis controlled by `UiFontSize` (`14 / 16 / 18 / 20px`, default `16px`). All scalable typography, line heights, spacing, control heights, icon sizes, and virtualized row heights MUST use `Rems` (`rv_ui_kit::theme::metrics::*`), resolving to `Pixels` only via `.to_pixels(window.rem_size())` when pixel geometry math is required. Reserve `Pixels` strictly for invariant physical details (`1px` borders/hairlines, radii, shadows, motion slide travel, audio canvas pixels, `24px` bottom status bar, window min/max bounds).
- **Buttons inside drag handles**: Any clickable control nested inside an ancestor with a `MouseDown` drag handler MUST chain `.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())` so multi-frame clicks never arm a drag shield before `MouseUp`.

## Inside `crates/rv-components/src/` — `gpui-base`-First, Drag Capture & Zero-Jitter Contract

1. **`gpui-base`-first primitive wrapping**: Whenever a styled component exposes an interactive role shipped by `gpui-base 1.0.0` (`Button`, `Switch`, `CheckBox`, `RadioButton`, `Slider`, `Tab`/`TabList`, `ComboBox`, `SpinButton`, `Table`/`Row`/`ColumnHeader`, `Dialog`/`AlertDialog`, `TextInput`/`MultilineTextInput`, `Tooltip`), build on the matching `gpui_kit::base` primitive (`Button`, `Switch`, `Checkbox`, `Radio`, `Slider`, `Tabs`/`Tab`, `Select`/`Combobox`, `NumberInput`, `Table`/`TableRow`/`TableHead`, `Dialog`/`AlertDialog`/`Popover`, `Input`/`InputBase`/`Textarea`, `Tooltip`) instead of a hand-rolled `div().role(Role::...)`.
2. **Preserve `gpui-base` baseline behavior when intercepting events**: If a component intercepts `gpui-base` pointer/keyboard listeners (`on_mouse_down` + `cx.stop_propagation()`, `on_key_down` + `window.prevent_default()`) for DAW precision or custom gestures (`DragPrecisionState`, `MonoPressState`), preserve every baseline `gpui-base` invariant:
   - **Window-wide drag capture**: Pointer drags MUST use `rv_ui_kit::cdk::drag_drop::WindowDragCapture` (or `on_drag` / `on_drag_move`) so moving outside the hitbox never drops or freezes dragging, and `MouseUp` outside reliably triggers `Release`. Never use hitbox-clipped `div().on_mouse_move(...)` for drag tracking (`on_mouse_move` is allowed only for hover-only cursor tracking).
   - **Contain/Center fill & focus alignment**: Under `ThumbAlignment::Contain`, paint fill/notch geometry inside `[thumb_size/2, width - thumb_size/2]` so fill meets the thumb center in LTR and RTL; anchor drag readouts to thumb bounds, never fluctuating track heights.
3. **Constant layout border & `1px` inner-box offsets**: Never toggle layout `.border(<expr>)` width dynamically on hover/focus/selection/status (use constant `.border_1()` or `SCREAMING_SNAKE`/`px(literal)` consts and draw thickened active/error rings via zero-blur `rv_ui_kit::elevation::{status_ring_shadows, selectable_card_shadows}`). When positioning `.absolute()` children inside `.border_1()` parents (e.g., `SwitchTrack`), subtract the `1px` border on each side (`inner_w`, `inner_h`).
4. **Strict Red → Green TDD for component/CDK bugs**: Before changing production code for any `rv-components` / `rv-ui-kit` bug or `gpui-base` override regression, write a failing repro test proving the geometry/drag/jitter bug first (Red), then fix the component (Green).

## Red Flags — STOP and Move to `rv-components` / `rv-ui-kit`

If you catch yourself writing ANY of these in `crates/rv-ui/src/`, `crates/rv-plugin-api/src/`, or `crates/plugins/*/src/`, STOP immediately:
- `gpui_component` or `gpui_kit::component` (banned everywhere, including `crates/rv-ui-kit/` and `crates/rv-components/`)
- `rv_ui_kit::cdk::{overlay, dialog, menu, portal}` (or `cdk::*` / bare `cdk` imports in business crates) or `deferred(...)`
- `BlockSettingsPopover` or `analyzer_config_popover`
- `.border_1()` or `.shadow(` on a `div()`, `Radio`, `Select`, or `Panel`
- `BoxShadow::new(`
- `gpui_kit::base::Button::new(`, `MonoButton::bare(`, or `.build_base(`
- `MonoButtonSize`, `MonoInputSize` (use `ControlSize::{Compact, Default, Large}`)
- `.h(` / `.min_h(` / `.text_size(` chained on `MonoButton` / `MonoInput` / `MonoSelect` / `MonoDropdownSelect` / `MonoSegmentedTabs` / `MonoNumberInput` / `MonoToggleChip` / `MonoSwitch`
- `ControlSize::Compact` on Settings form controls or `.small()` on Settings `MonoSwitch`
- `gpui_kit::base::Radio::new(`, `Select::new(`, `Command::new(`, `CommandItem::new(`, `Checkbox::new(`, `Switch::new(`, or `Progress::new(`
- `Animation::new(Duration::from_` or `Transition::new(Duration::from_`
- `.opacity(0.0)` + `.group_hover(..., |s| s.opacity(1.0))`
- `.focus_visible(|s| s.border_color(...))` instead of `focus_ring_shadows` / `MonoButton` / `SelectableCard`

Inside `crates/rv-components/src/`, ALSO STOP if you catch yourself writing:
- `deferred(...)` outside `crates/rv-ui-kit/src/cdk/portal.rs` (`ElementPortal`)
- A raw `div().role(Role::...)` that bypasses its matching `gpui_kit::base` primitive
- Hitbox-clipped `div().on_mouse_move(...)` to implement a pointer drag (use `WindowDragCapture` or `on_drag`/`on_drag_move`)
- Dynamic `.border(if ...)` / non-constant border width that shifts layout bounds between states (use constant `.border_1()` + `rv_ui_kit::elevation` shadows)

## Verification

Before finishing any UI change, ensure `.claude/skills/ui-component-primitives/SKILL.md` is byte-identical to `.agents/skills/ui-component-primitives/SKILL.md`, visually verify component changes in the standalone Metal/WGPU showcase gallery when touching `rv-components` / `rv-ui-kit`, and run guardrails:
```bash
cargo run -p rv-components --example gallery --features test-support -- --snap-all /tmp/uikit-gallery
bash scripts/guardrails.sh
```
Rules 1, 3, 5, and 9 mechanically verify the `gpui-component` ban, focus ordering, component boundaries, design tokens, elevation/motion primitives, and skill parity.
