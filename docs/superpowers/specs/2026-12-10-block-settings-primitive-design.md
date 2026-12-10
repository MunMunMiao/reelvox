# Unified Block Settings Primitive (`BlockSettingsPopover`) & Library Column Settings Design

**Date**: 2026-12-10
**Status**: Pending user approval (after Builder Check review)
**Scope**: `rv-ui-kit` (new Tier-4 primitive), `rv-plugin-api` (header integration & legacy deletion), all 6 block-configurable plugins (`rv-plugin-library`, `rv-plugin-lyrics`, `rv-plugin-peak-meter`, `rv-plugin-spectrum`, `rv-plugin-oscilloscope`, `rv-plugin-spectrogram`), `rv-i18n` (10 locales), `xtask` & `ui-component-primitives` skill, and plugin/rendering tests.

---

## 1. Intent & Why

Every configurable canvas block (`peak-meter`, `spectrum`, `oscilloscope`, `spectrogram`, `lyrics`, and now `library`) must expose its block-level settings through **one single `rv-ui-kit` primitive** so interaction semantics, visual polish, font-scale responsiveness, RTL mirroring, and accessibility are guaranteed across the entire app.

### Root Causes in the Current Implementation
1. **Popup-in-Popup Layer Collision**: `rv_plugin_api::realtime::analyzer_config_popover` and `crates/plugins/lyrics/src/chrome.rs` place `compact_select_end` (`gpui-component` `DropdownMenu` → `gpui_base::Popup` at `POPUP_PRIORITY = 100`) *inside* a scrollable `AnchoredPopover` (also `deferred(...).with_priority(POPUP_PRIORITY).extend_beyond_window()`). Expanding any select row inside the settings popover creates a second floating popup fighting at the same deferred priority and clipping/dismissing inconsistently.
2. **Broken Trigger Anchoring & Toggle Flicker**: The 4 audio analyzers render `analyzer_config_popover` as a detached child on the pane root `div` without `.trigger(gear_btn)`, computing a `0×0` anchor at the pane's top-right edge. Clicking `⚙` while open triggers `on_mouse_down_out` (close) immediately followed by `on_click` (re-open), and the popover detaches from the `⚙` trigger geometry.
3. **Hardcoded Non-`rem` Width & Unstructured 10–16 Row Dumps**: `CONFIG_POPOVER_W = px(260.)` does not scale with `UiFontSize` (`14 / 16 / 18 / 20 px`), crushing long localized labels (e.g., Chinese/German) against dropdown buttons, while all 10–16 analyzer controls sit in one flat ungrouped column of dropdowns — even for 2-state and 3-state choices.
4. **Fragmented Chrome**: `lyrics` hand-built a second incompatible popover (no title bar, bottom `Subtle` Reset button) instead of sharing the analyzer header/popover contract.
5. **Library Missing Visible Block Settings**: `WorklistTabsBar` has no `⚙` button on its trailing edge. Column width strategy (`auto_size_columns`) and the 16 visible column toggles are buried in the column-header right-click `MonoMenu` (`header_menu.rs`), which dismisses after every single click, making multi-column customization tedious.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
- Introduce **one** reusable, domain-agnostic Tier-4 primitive: `rv_ui_kit::components::BlockSettingsPopover` (and its declarative section/row/option/swatch builders).
- Eliminate **all** nested floating dropdowns inside block settings popovers across the entire workspace.
- Migrate all 5 existing `⚙` popovers (`lyrics`, `peak-meter`, `spectrum`, `oscilloscope`, `spectrogram`) onto `BlockSettingsPopover` and delete legacy `rv_plugin_api::realtime::{analyzer_config_popover, config_row}`.
- Add a `⚙` `BlockSettingsPopover` at the trailing end of `rv-plugin-library`'s `WorklistTabsBar` to toggle column width mode (`Auto-fit` / `Fixed width`), toggle any of the 16 columns continuously without closing the popover, and reset column defaults.
- Scale cleanly across all 4 `UiFontSize` steps (`14 / 16 / 18 / 20 px`), all 10 locales (including RTL `ar`), and both Light & Dark themes (including `reduce_motion`).

### Non-Goals
- Adding `⚙` block settings to plugins that have no block-level settings (`player`, `cover-viewer`, `chat`, `properties`, `transcode`).
- Removing or rewriting App Settings pages (`SettingsWindow` / `LyricsSettingsPage`) or `compact_select` on non-popover forms (`properties/src/batch/form_view.rs`, `lyrics/src/settings_page.rs`).
- Adding column drag-reordering UI inside the Library `⚙` popover (direct column-header drag-and-drop in `table/header.rs` remains the reorder mechanism — *Architect's Call #2*).

### Anti-Goals (Failure Conditions)
- Any second floating popup (`DropdownMenu`, `PopupMenu`, `compact_select`, `MonoSelect`) rendered inside `BlockSettingsPopover`.
- Any `px(...)` width/height/font-size on text or control rows inside `BlockSettingsPopover` (must use `Rems` / `metrics::*` tokens; `Pixels` reserved strictly for `1px` hairlines, radii, and shadows).
- Hand-rolled borders, shadows, switches, checkboxes, or animation durations in `rv-plugin-api` or `crates/plugins/*`.
- Closing the popover when toggling a switch, clicking a segment, adjusting a stepper, picking a drill-down option, or toggling a Library column checkbox.
- Losing `.test_support()`-before-`.track_focus()` ordering or violating any `xtask` guardrail (Rules 1–9).

---

## 3. Approaches Considered

| Approach | Summary | Trade-offs | Decision |
| :--- | :--- | :--- | :--- |
| **A. Pure Cascading `MonoMenu`** | Attach `MonoMenu` + `MonoSubmenu` to `⚙` via `AnchoredPopover::popup_menu`. | Zero z-order issues and tiny footprint, but single-click dismissal ruins multi-column toggling and multi-parameter tuning; cannot natively host steppers (`±100 ms`), swatches, or side-by-side width-mode segments. | Rejected |
| **B. Unified `BlockSettingsPopover` + Inline Drill-down** | Single `rv-ui-kit` popover primitive (`.trigger(gear)` + `20rem` width + sticky header/reset icon + scrollable body). Short 2–4 enums use full-width stacked `MonoSegmentedTabs`; booleans use `MonoSwitch`; checklists use 2-col `MonoCheckbox` grid; 4–6+ / multi-word / swatch enums push an **in-place drill-down sub-page** (`‹ Back` + `MonoMenuRow` list) inside the same popover surface. | Zero popup-in-popup collisions; scales cleanly across all 10 locales and `UiFontSize` steps with zero truncation; multi-toggle stays open; long labels and color-ramp swatches have generous room. Minor cost: long/multi-word enums take 2 clicks (row → option, auto-returns to root). | **Selected by user** |
| **C. Unified `BlockSettingsPopover` + Inline Chips & `Disclosure`** | Same popover shell, but replaces drill-down with wrapped `MonoToggleChip` grids and `Disclosure` collapsible groups. | 1-click access when expanded, but long localized labels wrap awkwardly in chips and 14-item analyzers grow tall when sections are open. | Rejected |

---

## 4. Tier-4 Primitive Design: `crates/rv-ui-kit/src/components/block_settings.rs`

Exported from `rv_ui_kit::components`:
- `BlockSettingsPopover`
- `BlockSettingsSection`
- `BlockSettingsRow`
- `BlockSettingsSegment`
- `BlockSettingsOption`
- `BlockSettingsSwatch`
- `BlockSettingsCheckItem`
- `BlockSettingsFooterAction`

### 4.1 Shell Geometry, Anchoring & Trigger Contract
- **Trigger ownership**: `BlockSettingsPopover` builds and owns the `⚙` icon button (`MonoButton::icon_only(trigger_id, IconName::Settings, trigger_label).size(MonoButtonSize::Xs).active_toggle(open).build_base(&theme)`) and passes it to `AnchoredPopover::new(popover_id, theme).trigger(trigger)`.
  - The trigger chains `.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())` (preventing ancestor drag handles from intercepting clicks) and `.aria_expanded(open)`.
  - Clicking the trigger invokes `on_open_change(!open, window, cx)`. Because the trigger is wired directly into `AnchoredPopover::trigger(...)`, `AnchoredPopover`'s `outside_trigger_cell` suppresses `on_mouse_down_out` on trigger clicks, completely fixing the click-to-close flicker bug.
- **Dimensions (`Rems`-only scaling)**:
  - Width: `BLOCK_SETTINGS_W: Rems = rems(320. / rv_core::REM_BASE_PX)` (`20rem` = `320px` at `16px`, leaving `~292px` inner width after `SPACE_6` body padding + `SPACE_8` row insets so every stacked `Segmented` control fits comfortably across all 10 locales).
  - Max height: `BLOCK_SETTINGS_MAX_H: Rems = rems(464. / rv_core::REM_BASE_PX)` (`29rem`), converted via `.to_pixels(window.rem_size())` when passed to `AnchoredPopover::max_height(...)` so it clamps further against available viewport space above/below the trigger.
- **Layout structure (Sticky Header + Scrollable Body + Optional Sticky Footer)**:
  - Outer `AnchoredPopover` is configured with:
    - `.open(open)`
    - `.align(PopoverAlign::End)` (automatically mirrors in RTL)
    - `.scrollable(false)` (critical: prevents the header/footer from scrolling away!)
    - `.overflow_hidden()` + `.p(metrics::SPACE_0)` + `.gap(metrics::SPACE_0)` (so header/body/footer hairlines span edge-to-edge cleanly inside the elevated `RADIUS_XL` card)
  - **Sticky Header** (`flex_shrink_0`, `px(metrics::SPACE_12)`, `py(metrics::SPACE_8)`, bottom `1px` `theme.border`):
    - **Root view**: title (`FONT_SIZE_SM`, `FontWeight::SEMIBOLD`, `theme.fg`, `text_start(cx)`, `min_w(px(0.))`, `truncate`) on start; optional Reset button (`MonoButton::icon_only(reset_id, IconName::RotateCcw, reset_label).variant(MonoButtonVariant::Ghost).size(MonoButtonSize::Xs).tooltip(true)`) on end. Using `icon_only` with hover tooltip preserves every plugin's existing full-phrase reset key as accessible label & tooltip while guaranteeing zero title/button collision across all 10 locales (e.g., Spanish `"Restablecer columnas predeterminadas"`).
    - **Drill sub-page view**: Back button (`MonoButton::icon_only(format!("{popover_id}-back"), back_icon, back_label).variant(MonoButtonVariant::Ghost).size(MonoButtonSize::Xs)` where `back_icon` is `IconName::ChevronLeft` in LTR and `IconName::ChevronRight` in RTL) + sub-page title (`item.label`).
  - **Scrollable Body** (`id = "{popover_id}-body"`, `flex_1()`, `min_h(px(0.))`, `overflow_y_scroll()`, `p(metrics::SPACE_6)`):
    - In root view: renders `BlockSettingsSection` list separated by `1px` `theme.divider_subtle` hairlines.
    - In drill sub-page view: renders the active drill item's `BlockSettingsOption` rows (`flex_col`, `gap(metrics::SPACE_2)`), with optional slide/fade entrance animation gated by `motion::should_animate(cx)` using `motion::dur_snap()` and `rv_core::EASE_SNAP`.
  - **Optional Sticky Footer** (`flex_shrink_0`, top `1px` `theme.border`, `p(metrics::SPACE_4)`, `bg(theme.bg_chrome)`):
    - Only rendered on the root view when `footer_action` is present (e.g., Spectrogram `Export PNG…`).

### 4.2 In-Place Drill-Down State & Keyboard / Dismissal Contract
- `BlockSettingsPopover` stores a tiny keyed state via `window.use_keyed_state((popover_id.clone(), "block-settings-drill"), cx, |_, _| BlockSettingsDrillState::default())`:
  ```rust
  #[derive(Default)]
  struct BlockSettingsDrillState {
      active_subpage: Option<SharedString>,
      was_open: bool,
  }
  ```
- **Reset on close**: Whenever `!open` (or `state.was_open && !open`), `state.active_subpage = None` so every fresh open starts on the root page.
- **Invalid sub-page guard**: If `active_subpage` names a key no longer present in the current render's `sections` (e.g. Spectrogram compare tracks removed while open), fall back cleanly to `None` (root view).
- **`Escape` hierarchy**:
  - Pass `.close_on_escape(active_subpage.is_none())` to `AnchoredPopover`.
  - Attach `.on_key_down(...)` on `AnchoredPopover`: when `event.keystroke.key == "escape"` and `active_subpage.is_some()`, clear `active_subpage = None`, `cx.notify(parent_view_id)`, and `cx.stop_propagation()`.
  - Pressing `Escape` on a sub-page therefore returns to the root settings page; pressing `Escape` again closes the popover and restores focus to the `⚙` trigger.
- **Selection auto-return**: Clicking an option inside a drill sub-page calls `(opt.on_select)(window, cx)`, clears `active_subpage = None`, and calls `cx.notify(parent_view_id)`. The popover stays open on the root view showing the newly chosen value.
- **Outside press & modal occlusion**: Delegated directly to `AnchoredPopover` (`close_on_outside_press(true)`, background dismisser registered with `OverlayLayerRegistry`). Clicking outside or opening a modal closes the popover and clears `active_subpage`.

### 4.3 Row Primitives (`BlockSettingsRow`)
Every row uses `flex_row_dir(cx)`, `text_start(cx)`, `Rems` spacing/type tokens, `.cursor_pointer()` on interactive elements (inherited from underlying primitives), and `.test_support()` before `.track_focus()` where focusable:

1. **`BlockSettingsRow::Segmented`**
   - Fields: `id: ElementId`, `label: SharedString`, `segments: Vec<BlockSettingsSegment>` (`id: ElementId`, `label: SharedString`, `aria_label: Option<SharedString>`), `selected_index: usize`, `hint: Option<SharedString>`, `on_select: Rc<dyn Fn(usize, &mut Window, &mut App)>`.
   - Layout: **Consistent stacked layout** (`px(SPACE_8)`, `py(SPACE_4)`, `flex_col`, `gap(SPACE_4)`): `label` (`FONT_SIZE_XS`, `theme.fg_2`, `text_start(cx)`) sits above a full-width `MonoSegmentedTabs::new(id, theme).size(MonoButtonSize::Xs).fill_width(true)`. Optional `hint` renders directly underneath in `FONT_SIZE_2XS` `theme.fg_3`.
   - **`MonoSegmentedTabs::fill_width(bool)` enhancement (`crates/rv-ui-kit/src/components/segmented_tabs.rs`)**: Add `.fill_width(true)` on `MonoSegmentedTabs` so the segmented track uses `.w_full()` and each segment tab uses `.flex_1().min_w(px(0.))` with centered `.overflow_hidden().whitespace_nowrap().text_ellipsis()`. Every `Segmented` row in §§6.1–6.6 has been verified across all 10 locales to fit inside `20rem` without truncation; `.fill_width(true)` both aligns every segmented bar cleanly edge-to-edge and guarantees an ironclad zero-overflow safety belt under extreme font metrics. Also verify `MonoButtonSize::Xs` uses `CONTROL_H_XS` and `FONT_SIZE_XS` cleanly.

2. **`BlockSettingsRow::Switch`**
   - Fields: `id: ElementId`, `label: SharedString`, `checked: bool`, `disabled: bool`, `on_change: Rc<dyn Fn(bool, &mut Window, &mut App)>`.
   - Layout: Hover-tinted interactive row (`px(SPACE_8)`, `py(SPACE_4)`, `rounded(RADIUS_SM)`, `hover(|s| s.bg(theme.surface_menu_hover))`, `.cursor_pointer()`) with label on start and `MonoSwitch::new(id, theme).small().checked(checked).disabled(disabled).accessibility_label(label)` on end. Clicking the switch toggles immediately; popover stays open. (Ensure the `ElementId` lives on the `MonoSwitch` itself so existing tests clicking `window.click("lyrics-config-bilingual", cx)` and `window.click("spectrum-{tab}-toggle-grid", cx)` hit the exact `Role::Switch` control without duplicate IDs!)

3. **`BlockSettingsRow::Drill`**
   - Fields: `id: ElementId`, `subpage_key: SharedString`, `label: SharedString`, `current_value: SharedString`, `current_swatch: Option<BlockSettingsSwatch>`, `options: Vec<BlockSettingsOption>`.
   - Each `BlockSettingsOption` has: `id: ElementId`, `label: SharedString`, `swatch: Option<BlockSettingsSwatch>`, `selected: bool`, `disabled: bool`, `on_select: Rc<dyn Fn(&mut Window, &mut App)>`.
   - Root row layout: Interactive row (`id`, `.test_support()`, `Role::Button`, `aria_label = "{label}: {current_value}"`, `.cursor_pointer()`, `px(SPACE_8)`, `py(SPACE_4)`, `rounded(RADIUS_SM)`, `hover(|s| s.bg(theme.surface_menu_hover))`):
     - Start: `label` (`FONT_SIZE_XS`, `theme.fg_2`).
     - End: optional `current_swatch` + `current_value` (`FONT_SIZE_XS`, `theme.fg`, `truncate`, `max_w(rems(8.5))`) + chevron (`IconName::ChevronRight` in LTR, `IconName::ChevronLeft` in RTL, `ICON_SIZE_SM`, `theme.fg_3`).
   - Sub-page option row layout: Interactive row (`opt.id`, `.test_support()`, `.cursor_pointer()`, `px(SPACE_8)`, `py(SPACE_6)`, `rounded(RADIUS_SM)`, active tint `theme.accent_soft` + `theme.accent` text when `opt.selected`, hover `theme.surface_menu_hover` when inactive):
     - Start: optional `opt.swatch` + full `opt.label` (`FONT_SIZE_SM`, wrapping cleanly if very long).
     - End: `IconName::Check` (`ICON_SIZE_SM`, `theme.accent`) when `opt.selected`.

4. **`BlockSettingsRow::Stepper`**
   - Fields: `label: SharedString`, `value_text: SharedString`, `minus_id: ElementId`, `minus_label: SharedString`, `minus_disabled: bool`, `on_minus: Rc<dyn Fn(&mut Window, &mut App)>`, `plus_id: ElementId`, `plus_label: SharedString`, `plus_disabled: bool`, `on_plus: Rc<dyn Fn(&mut Window, &mut App)>`.
   - Layout: Start `label` (`FONT_SIZE_XS`, `theme.fg_2`); end `[MonoButton XS Ghost minus] [tabular mono readout] [MonoButton XS Ghost plus]`.

5. **`BlockSettingsRow::ChecklistGrid`**
   - Fields: `columns: u8` (default `2`, supports `1` or `2`), `items: Vec<BlockSettingsCheckItem>`.
   - Each `BlockSettingsCheckItem`: `id: ElementId`, `label: SharedString`, `checked: bool`, `disabled: bool`, `tooltip: Option<SharedString>`, `on_toggle: Rc<dyn Fn(bool, &mut Window, &mut App)>`.
   - Layout: CSS-flex row-wrapped 2-column grid (pairs of `div().flex_row_dir(cx).gap(metrics::SPACE_2)` with two `flex_1().min_w(px(0.))` cells so every column aligns crisply in Taffy without wrapping bugs!). Each cell hosts `MonoCheckbox::new(item.id).xsmall().checked(item.checked).disabled(item.disabled).accessibility_label(item.label)` + truncated label text inside the clickable checkbox/label container. Never closes the popover on toggle!

6. **`BlockSettingsSection`**
   - Fields: `label: Option<SharedString>`, `badge: Option<SharedString>` (e.g., `"6 / 16"` tabular counter on Library's `默认列` header), `rows: Vec<BlockSettingsRow>`.

7. **`BlockSettingsSwatch`**
   - Pure color stops (`Vec<Hsla>`, 2–6 colors) rendered inside `block_settings.rs` as a crisp `rems(1.375) × rems(0.625)` (`22×10px` at 16px) rounded swatch strip with `1px` `theme.border_strong` frame, divided into equal horizontal stop segments (zero external CSS or hand-rolled shadows). Built cleanly from `rv_core::spectrogram_palette_rgb` / `MonoTheme::meter_palette` tokens so swatches automatically reflect the live theme!

8. **`BlockSettingsFooterAction`**
   - Fields: `id: ElementId`, `icon: IconName`, `label: SharedString`, `close_on_click: bool`, `on_click: Rc<dyn Fn(&mut Window, &mut App)>`.

---

## 5. `rv-plugin-api` Cleanup (`crates/rv-plugin-api/src/realtime.rs`)

- **Delete** `pub fn analyzer_config_popover(...)` and `pub fn config_row(...)` completely.
- Update `pub fn analyzer_header(...)`:
  - Replace the 4 split config parameters (`config_btn_id`, `config_label`, `config_open`, `on_toggle_config`) with a single `config_control: AnyElement` (callers pass `BlockSettingsPopover::new(...).into_any_element()`).
  - `analyzer_header` keeps its exact layout (`CONTROL_H_MD`, `border_b(px(1.))`, truncating monospace `readout`, optional `trailing` badge/buttons, and `config_control` at the trailing edge).
- Result: all 4 analyzer views (`PeakMeterView`, `SpectrumView`, `OscilloscopeView`, `SpectrogramView`) render `BlockSettingsPopover` directly inside `analyzer_header` and remove their detached `root.child(popover)` code entirely.

---

## 6. Per-Plugin Migration Matrix (All 6 Blocks)

### 6.1 `rv-plugin-library` (NEW `⚙` on `WorklistTabsBar` Right Side)
- **Host view**: `WorklistTabsBar` (`crates/plugins/library/src/worklist_tabs.rs`) gains `settings_open: bool` (defaults to `false`). Keeping `settings_open` on `WorklistTabsBar` preserves Decision #6 (opening/closing the popover does NOT re-render `TrackTableView`; toggling a column or width mode calls `LibraryState`, which updates `TrackTableView` directly).
- **Placement**: Far trailing edge of `tab_strip_bar` (`WorklistTabsBar::render`), right after `HorizontalTabStrip` (and after any inline `worklist_error` banner). **Clean chrome**: only the `⚙` icon button is rendered on the right — no debug status pill (*Architect's Call #2*).
- **Header**: Title `library.settings.title` ("曲库设置" / "Library Settings"), Reset `library-config-reset` (`library.columns.resetDefaults` → `LibraryState::reset_columns`).
- **Sections**:
  1. `library.settings.widthModeSection` ("列宽模式" / "Column Width"):
     - `Segmented` (`id: "library-config-width-mode"`, label `library.settings.widthMode`):
       - `library-config-width-auto`: `library.settings.widthAuto` ("自动缩放" / "Auto-fit") → `set_auto_size_columns(true)`
       - `library-config-width-fixed`: `library.settings.widthFixed` ("固定列宽" / "Fixed") → `set_auto_size_columns(false)`
       - Dynamic `hint`: `library.settings.widthAutoHint` when `auto_size == true`, `library.settings.widthFixedHint` when `auto_size == false`.
  2. `library.columns.defaultGroup` ("默认列" / "Default Columns"), trailing counter badge `"{visible_count}/{total_count}"`:
     - `ChecklistGrid(2)` of `CORE_COLUMN_IDS` (`cover`, `title`, `artist`, `album`, `format`, `duration`), each `id = format!("library-config-col-{}", col.as_str())`, calling `LibraryState::toggle_column(col, cx)`.
  3. `library.columns.optionalGroup` ("更多列" / "More Columns"):
     - `ChecklistGrid(2)` of `OPTIONAL_COLUMN_IDS` (`genre`, `year`, `trackNo`, `discNo`, `albumArtist`, `sampleSpec`, `bitrate`, `size`, `path`, `addedAt`), same ID pattern.
  - **Last-column guard**: If `visible_cols.len() <= 1` and `col` is the sole visible column, its checkbox is `.disabled(true)` with tooltip `library.columns.keepOne`.
- **Header right-click menu (`crates/plugins/library/src/table/header_menu.rs`)**: Keep existing right-click column toggles and auto-size item intact as a secondary shortcut so existing right-click muscle memory and `col-menu-*` tests remain unbroken (*Architect's Call #1*).
- **Stable Element IDs**: `library-config-btn`, `library-config-popover`, `library-config-reset`, `library-config-width-mode`, `library-config-width-auto`, `library-config-width-fixed`, `library-config-col-{key}`.

### 6.2 `rv-plugin-lyrics` (`crates/plugins/lyrics/src/chrome.rs`)
- Replace `render_config_popover` + inline `AnchoredPopover` with `BlockSettingsPopover`:
  - `popover_id`: `"lyrics-config-popover"`, `trigger_id`: `"lyrics-config-btn"`, `title`: `lyrics.header.config`, `reset_id`: `"lyrics-config-reset"`, `reset_label`: `lyrics.config.resetDefaults`.
- **Sections**:
  1. `lyrics.config.sectionDisplay`:
     - `Segmented` (`"lyrics-config-font-size"`): `Sm / Md / Lg / Xl` (ids `lyrics-config-font-size-{label_key}`).
     - `Segmented` (`"lyrics-config-align"`): `Center / Left` (ids `lyrics-config-align-{label_key}`).
     - `Switch` (`"lyrics-config-bilingual"`): `lyrics.config.showBilingual`.
     - `Switch` (`"lyrics-config-timestamps"`): `lyrics.config.showTimestamps`.
     - `Switch` (`"lyrics-config-autoscroll"`): `lyrics.config.autoScroll`.
     - `Stepper` (`"lyrics-config-offset-minus"`, `"lyrics-config-offset-plus"`): `lyrics.config.offset`, `"{offset_ms} ms"`.
  2. `lyrics.config.sectionStorage`:
     - `Drill` (`"lyrics-config-read-source"`, subpage `"read-source"`): 4 `LyricsReadSource` options (ids keep exact catalog keys `lyrics.settings.read*`, current value uses concise or truncated full label so existing test `all_text().contains("Standalone .lrc only")` continues passing!).
     - `Drill` (`"lyrics-config-save-target"`, subpage `"save-target"`): 3 `LyricsSaveTarget` options (ids keep exact catalog keys `lyrics.settings.save*`).
- Note: `lyrics/src/settings_page.rs` (App Settings page, not a popover) is left unchanged.

### 6.3 `rv-plugin-peak-meter` (`crates/plugins/peak-meter/src/view.rs`)
- `popover_id`: `peak-meter-{tab}-config-popover`, `trigger_id`: `peak-meter-{tab}-config-btn`, `reset_id`: `peak-meter-{tab}-reset`.
- **Section 1 — Display (`peakMeter.config.sectionDisplay`)**:
  - `Drill` `palette` (`peak-meter-{tab}-opt-palette-trigger` → `peak-meter-{tab}-opt-palette-{monochrome,classic,darkscope}`) with 3-color live `BlockSettingsSwatch`.
  - `Segmented` `barStyle` (`Smooth` / `SegmentedLed`, segment ids `peak-meter-{tab}-opt-bar-{smooth,segmentedled}`).
  - `Drill` `orientation` (`peak-meter-{tab}-opt-orientation-trigger` → `peak-meter-{tab}-opt-orientation-{auto,vertical,horizontal}`; French `"Automatique / Verticale / Horizontale"` exceeds segmented width, so `Drill` avoids truncation across all 10 locales).
  - `Switch` `showRms` (`peak-meter-{tab}-opt-showrms`).
  - `Switch` `showTicks` (`peak-meter-{tab}-opt-showticks`).
- **Section 2 — Metering (`peakMeter.config.sectionMetering`)**:
  - `Segmented` `tapPoint` (`PreFader` / `PostFader`, segment ids `peak-meter-{tab}-opt-tap-{prefader,postfader}`).
  - `Drill` `channelMode` (4 options, `peak-meter-{tab}-opt-channel-trigger` → `peak-meter-{tab}-opt-channel-{slug}`).
  - `Segmented` `rangeDb` (4 options: `-48 / -60 / -72 / -90 dB`, segment ids `peak-meter-{tab}-opt-range-{48,60,72,90}`).
  - `Drill` `peakHold` (4 options: `Off / 1.5s / 3s / Infinite`, `peak-meter-{tab}-opt-hold-trigger` → `peak-meter-{tab}-opt-hold-{slug}`).
  - `Segmented` `falloff` (3 options: `Fast / Medium / Slow`, segment ids `peak-meter-{tab}-opt-falloff-{fast,medium,slow}`).
  - `Drill` `latchReset` (`peak-meter-{tab}-opt-latchreset-trigger` → `peak-meter-{tab}-opt-latchreset-{ontrackchange,manual}`; multi-word French/English labels fit cleanly in `Drill` without new locale keys).

### 6.4 `rv-plugin-spectrum` (`crates/plugins/spectrum/src/view.rs`)
- `popover_id`: `spectrum-{tab}-config-popover`, `trigger_id`: `spectrum-{tab}-config-btn`, `reset_id`: `spectrum-{tab}-reset`.
- **Section 1 — Display (`spectrum.config.sectionDisplay`)**:
  - `Drill` `palette` (`spectrum-{tab}-palette` → `spectrum-{tab}-opt-palette-{slug}`) with 3 live swatches.
  - `Segmented` `displayMode` (`Bars / Curve / SegmentedLed`, segment ids `spectrum-{tab}-opt-mode-{slug}`).
  - `Segmented` `bandCount` (`16 / 32 / 64 / 128`, segment ids `spectrum-{tab}-opt-bands-{n}`).
  - `Switch` `showGrid` (`spectrum-{tab}-toggle-grid`).
- **Section 2 — Signal & Analysis (`spectrum.config.sectionAnalysis`)**:
  - `Segmented` `tapPoint` (`PreFader / PostFader`, segment ids `spectrum-{tab}-opt-tap-{slug}`).
  - `Drill` `channelMode` (4 options, `spectrum-{tab}-channels` → `spectrum-{tab}-opt-channels-{slug}`).
  - `Segmented` `freqScale` (`Log / Linear`, segment ids `spectrum-{tab}-opt-scale-{slug}`).
  - `Segmented` `fftSize` (`1024 / 2048 / 4096 / 8192` or `1K / 2K / 4K / 8K`, segment ids `spectrum-{tab}-opt-fft-{n}`).
  - `Segmented` `windowKind` (`Hann / Blackman-Harris`, segment ids `spectrum-{tab}-opt-window-{slug}`).
  - `Segmented` `rangeDb` (`-60 / -72 / -90 / -120`, segment ids `spectrum-{tab}-opt-range-{n}`).
  - `Drill` `slope` (3 options: `Flat0 / Pink3 / Master4_5`, `spectrum-{tab}-slope` → `spectrum-{tab}-opt-slope-{slug}`).
- **Section 3 — Ballistics (`spectrum.config.sectionBallistics`)**:
  - `Segmented` `smoothing` (`Fast / Medium / Slow`, segment ids `spectrum-{tab}-opt-smoothing-{slug}`).
  - `Drill` `peakHold` (`spectrum-{tab}-peak` → `spectrum-{tab}-opt-peak-{slug}`; Spanish `"Desactivado / Decaimiento / Infinito"` fits cleanly in `Drill`).
  - `Drill` `latchReset` (`spectrum-{tab}-latchreset` → `spectrum-{tab}-opt-latchreset-{slug}`).

### 6.5 `rv-plugin-oscilloscope` (`crates/plugins/oscilloscope/src/view.rs`)
- `popover_id`: `{self.id}-config-popover`, `trigger_id`: `{self.id}-config-btn`, `reset_id`: `{self.id}-reset`.
- **Section 1 — Display (`oscilloscope.config.sectionDisplay`)**:
  - `Drill` `palette` (`{self.id}-sel-palette` → `{self.id}-opt-palette-{slug}`) with 3 live swatches.
  - `Segmented` `viewMode` (`Overlay / Split / X-Y`, segment ids `{self.id}-opt-view-{slug}`).
  - `Segmented` `lineWidth` (`Thin / Medium / Thick`, segment ids `{self.id}-opt-width-{slug}`).
  - `Segmented` `trail` (`Off / Light / Heavy`, segment ids `{self.id}-opt-trail-{slug}`).
  - `Switch` `showGrid` (`{self.id}-opt-grid`).
- **Section 2 — Capture (`oscilloscope.config.sectionCapture`)**:
  - `Segmented` `tapPoint` (`Pre / Post`, segment ids `{self.id}-opt-tap-{slug}`).
  - `Drill` `channelMode` (4 options, `{self.id}-sel-channel` → `{self.id}-opt-channel-{slug}`).
  - `Drill` `trigger` (`{self.id}-sel-trigger` → `{self.id}-opt-trigger-{slug}`; Spanish/French/Russian 3-word trigger labels exceed segmented width, so `Drill` avoids truncation cleanly).
  - `Drill` `timeWindowMs` (5 options: `5 / 10 / 20 / 50 / 100 ms`, `{self.id}-sel-time` → `{self.id}-opt-time-{ms}`).
  - `Segmented` `verticalGain` (`1× / 2× / 4×`, segment ids `{self.id}-opt-gain-{g}`).

### 6.6 `rv-plugin-spectrogram` (`crates/plugins/spectrogram/src/lib.rs` & `view/render_view.rs`)
- `popover_id`: `spectrogram-{tab}-config`, `trigger_id`: `spectrogram-{tab}-config-btn`, `reset_id`: `spectrogram-{tab}-reset`.
- **Section 1 — Display (`spectrogram.config.sectionDisplay`)**:
  - `Drill` `palette` (`spectrogram-{tab}-palette` → `spectrogram-{tab}-opt-palette-{slug}`) with 6 live heatmap swatches sampled from `rv_core::spectrogram_palette_rgb`.
  - `Segmented` `freqScale` (`Linear / Log / Mel`, segment ids `spectrogram-{tab}-opt-scale-{slug}`).
  - `Switch` `showGrid` (`spectrogram-{tab}-grid`).
  - `Switch` `showCutoffGuides` (`spectrogram-{tab}-guides`).
  - `Switch` `showDiagnostics` (`spectrogram-{tab}-diag`).
- **Section 2 — Analysis (`spectrogram.config.sectionAnalysis`)**:
  - `Drill` `floorDb` (`spectrogram-{tab}-floor` → `spectrogram-{tab}-opt-floor-{db}`).
  - `Segmented` `ceilingDb` (preserves live `[0, -12]` choices: `0 dB / -12 dB`, segment ids `spectrogram-{tab}-opt-ceiling-{0,-12}`).
  - `Segmented` `fftSize` (`1024 / 2048 / 4096 / 8192`, segment ids `spectrogram-{tab}-opt-fft-{n}`).
  - `Drill` `window` (`spectrogram-{tab}-window` → 3 options).
  - `Drill` `channelMode` (`spectrogram-{tab}-channels` → 6 options).
  - `Drill` `cap24khz` (`spectrogram-{tab}-max-freq` → `spectrogram-{tab}-opt-max-freq-{auto,cap24k}`; French `"Automatique (Nyquist) / Limiter à 24 kHz"` fits cleanly in `Drill`).
- **Section 3 — Compare (`spectrogram.config.sectionCompare`, only when `slots.len() >= 2`)**:
  - `Drill` `compareLayout` (`spectrogram-{tab}-compare-layout` → `spectrogram-{tab}-opt-compare-layout-{slug}`).
  - `Drill` `timeAlign` (`spectrogram-{tab}-time-align` → `spectrogram-{tab}-opt-time-align-{slug}`; French `"Aligner sur les secondes / Étirer à la largeur"` fits cleanly in `Drill`).
  - When `slots.len() >= 3`: `Drill` `compareA` and `Drill` `compareB`.
- **Sticky Footer Action**:
  - `exportPng` (`id: spectrogram-{tab}-export-png`, `IconName::Download`, `spectrogram.header.exportPng`, `close_on_click: true`).
- Note: Removing the manual `escape` handler in `spectrogram/src/view/render_view.rs:199-200` is safe once `BlockSettingsPopover` owns `Escape` handling, or keep it guarded cleanly so `Escape` pops drill sub-page before closing `config_open`. (Specifically: remove the duplicate parent-level `if event.keystroke.key == "escape" && view.config_open` in `render_view.rs` so it doesn't prematurely swallow `Escape` when a drill sub-page is active!)

---

## 7. i18n, Guardrails & Skill Parity

### 7.1 i18n Keys (All 10 Locales)
Add the following keys across all 10 locale catalogs (`en-US`, `zh-Hans`, `zh-Hant`, `ja`, `ko`, `de`, `fr`, `es`, `ru`, `ar`) and update `crates/rv-i18n/src/lib.rs` total message count + `crates/rv-i18n/tests/catalog_snapshot.rs`:
- **Host / shared (`messages/parts/shell.*.json`)**:
  - `shell.blockSettings.back` (accessible label for the `‹` back button in drill sub-pages, passed via `BlockSettingsPopover::back_label(...)`).
- **`library` (`crates/plugins/library/messages/library.*.json`)**:
  - `library.settings.open` ("曲库设置" / "Library settings")
  - `library.settings.title` ("曲库设置" / "Library Settings")
  - `library.settings.widthModeSection` ("列宽模式" / "Column Width")
  - `library.settings.widthMode` ("宽度策略" / "Sizing")
  - `library.settings.widthAuto` ("自动缩放" / "Auto-fit")
  - `library.settings.widthFixed` ("固定列宽" / "Fixed")
  - `library.settings.widthAutoHint` ("按比例填满面板宽度，无需横向滚动" / "Scale columns proportionally to fill the panel width")
  - `library.settings.widthFixedHint` ("保持每列固定宽度，超出时支持横向滚动" / "Keep fixed pixel widths with horizontal scrolling")
- **`peak-meter` (`crates/plugins/peak-meter/messages/peakMeter.*.json`)**:
  - `peakMeter.config.sectionDisplay`, `peakMeter.config.sectionMetering`
- **`spectrum` (`crates/plugins/spectrum/messages/spectrum.*.json`)**:
  - `spectrum.config.sectionDisplay`, `spectrum.config.sectionAnalysis`, `spectrum.config.sectionBallistics`
- **`oscilloscope` (`crates/plugins/oscilloscope/messages/oscilloscope.*.json`)**:
  - `oscilloscope.config.sectionDisplay`, `oscilloscope.config.sectionCapture`
- **`spectrogram` (`crates/plugins/spectrogram/messages/spectrogram.*.json`)**:
  - `spectrogram.config.sectionDisplay`, `spectrogram.config.sectionAnalysis`, `spectrogram.config.sectionCompare`

*(Also note: harmonize `lyrics` / `oscilloscope` / `peakMeter` / `spectrogram` Reset copy only if desired, or preserve existing keys to minimize churn — keeping existing reset keys is cleaner and avoids unnecessary churn across 10 locales.)*

### 7.2 Skill & `xtask` Guardrails
- Update `.agents/skills/ui-component-primitives/SKILL.md` AND `.claude/skills/ui-component-primitives/SKILL.md` (byte-identical, Rule 9):
  - Add `BlockSettingsPopover` to the Quick Reference table as the **only** permitted block/pane `⚙` settings overlay.
  - Add rule: **Never** nest `compact_select` / `compact_select_end` / `MonoSelect` / `DropdownMenu` inside `AnchoredPopover` or `BlockSettingsPopover` (use `BlockSettingsRow::Segmented` or `BlockSettingsRow::Drill` instead).
- Update `xtask/src/rules/component.rs`:
  - Forbid `analyzer_config_popover` (deleted legacy API) and forbid `compact_select_end` / `compact_select` inside any block-settings popover file (`crates/plugins/{peak-meter,spectrum,oscilloscope,spectrogram,library}/src/` and `crates/plugins/lyrics/src/chrome.rs`), preventing regression back to popup-in-popup.

---

## 8. Test & Verification Strategy

1. **Primitive Unit Tests (`crates/rv-ui-kit/src/components/block_settings.rs`)**:
   - Trigger click opens and second trigger click cleanly closes (no flicker / reopen race).
   - `Escape` on drill sub-page pops back to root without closing popover; second `Escape` closes popover and restores focus to `⚙`.
   - Selecting an option in a drill sub-page invokes callback, returns to root view, and keeps popover open.
   - Outside click closes popover and resets drill state so reopening always starts on root.
   - `ChecklistGrid` toggles multiple items without dismissing popover; disabled item ignores clicks.
   - `Segmented` switches on single click without closing popover.
   - RTL (`Locale::Ar`) mirrors alignment (`PopoverAlign::End`) and flips drill/back chevrons.
   - `UiFontSize` scaling (`Small / Default / Large / ExtraLarge`) scales popover width proportionally with `window.rem_size()` with zero text overlap (`assert_no_unexpected_text_overlap` / `assert_within_viewport`).
2. **Plugin Integration Tests (`crates/rv-ui/tests/plugins/`)**:
   - **`library.rs` (NEW tests)**:
     - Clicking `library-config-btn` opens `library-config-popover`; switching `library-config-width-fixed` / `library-config-width-auto` persists `auto_size_columns` and switches table geometry between proportional fit and fixed-width horizontal scrolling.
     - Clicking multiple `library-config-col-*` checkboxes toggles columns live in one session without closing the popover; unchecking down to 1 column disables the last remaining column checkbox; clicking `library-config-reset` restores the 6 default columns + auto-size mode.
     - Verify `library-config-btn` renders cleanly in LTR (`en-US`, `zh-Hans`) and RTL (`ar`) without clipping or overlapping worklist tabs.
   - **Update `peak_meter.rs`, `spectrum.rs`, `oscilloscope.rs`, `spectrogram.rs`, `lyrics.rs`, `rendering.rs`**:
     - Update test helpers where options moved from 2-click dropdown to 1-click `MonoSegmentedTabs` (drill items keep their 2-click trigger → option flow, now in-place with zero nested popup!).
     - Add test verifying clicking `⚙` twice cleanly closes the popover on analyzer panes.
     - Keep all Metal GPU rendering probes (`crates/rv-ui/tests/rendering.rs`) passing.
3. **Full Workspace Gates**:
   - `cargo fmt --all -- --check`
   - `bash scripts/guardrails.sh --selftest`
   - `bash scripts/guardrails.sh --lint`
   - `cargo nextest run --workspace --profile ci -E 'not binary(=rendering)'`
   - `cargo nextest run --locked -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'`
   - `cargo test -p rv-ui --features test-support --test rendering`

---

## 9. Explicit Calls & What's Left to the Builder

### Calls Made in This Spec (User May Override Before Approval)
1. **Header Right-Click Menu (`header_menu.rs`)**: Keep existing column visibility & auto-size toggles in the column-header right-click menu as a secondary shortcut alongside the new `WorklistTabsBar` `⚙` popover.
2. **Library `WorklistTabsBar` Trailing Chrome & Column Reorder**: Render **only** the clean `⚙` button on the right of `WorklistTabsBar` (no status badge), and keep column reordering via direct column-header drag-and-drop rather than adding up/down reorder buttons inside `⚙`.
3. **Sub-page Selection Return**: Clicking an option inside a drill sub-page immediately applies the change and returns to the root settings page (keeping the popover open so the user can adjust another setting immediately).
4. **Sticky Header Reset Control**: Render Reset as a crisp `MonoButton::icon_only(RotateCcw)` with hover tooltip carrying each plugin's existing localized reset text — zero header overflow across all 10 locales (`es`/`fr` full sentences won't crush the title).
5. **10-Locale `Segmented` vs `Drill` Boundary**: Inside the `20rem` (`320px` at 16px) popover, all `Segmented` rows render stacked full-width (`MonoSegmentedTabs::fill_width(true)`), and the 7 multi-word enums that exceed `~260px` in `es`/`fr`/`ru` (`peakMeter.{orientation,latchReset}`, `spectrum.{peakHold,latchReset}`, `oscilloscope.trigger`, `spectrogram.{cap24khz,timeAlign}`) use `Drill` instead so zero truncation occurs in any locale.
6. **Spectrogram `ceilingDb`**: Preserve the live `[0, -12]` choices (`0 dB / -12 dB`) rather than expanding the option set.

### Left to the Builder
- Exact Rust module breakdown inside `crates/rv-ui-kit/src/components/block_settings.rs` (or `block_settings/` directory if `> 600` lines to stay well under the `1200`-line limit).
- Exact concise numeric formatting for 4-segment `fftSize` (`1024 / 2048 / 4096 / 8192` vs `1K / 2K / 4K / 8K` — both fit comfortably inside `20rem`; verify at `14–20 px` `UiFontSize`).
