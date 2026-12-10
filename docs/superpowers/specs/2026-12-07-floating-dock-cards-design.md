# Floating Dock Cards & Floating Chip Tabs Design Specification

**Date:** 2026-12-07  
**Status:** Builder-checked, ready for user approval  
**Scope:** Recessed workspace canvas, floating rounded pane cards for every dock group and the center library card, unified `6px` gutter resize handles, and full-stage narrow right-drawer scrim (`rv-core`, `rv-ui-kit`, `rv-ui`).

---

## 1. Intent & Why

In multi-pane workbench layouts (for example, Left Dock split vertically into Lyrics + Spectrum, Center Library above a 3-way split Bottom Dock of Oscilloscope | Peak Meter | Spectrum, and Right Dock hosting AI Chat), individual dock blocks and split panes currently blur into one undifferentiated dark surface:

1. **Invisible internal splitters**: `SplitResizeHandle` (`crates/rv-ui/src/dock/split_handle.rs`) reserves a `5px` gap showing `bg_panel` (`#19191C`), and its `1px` inner line paints **no color at rest** (only tinting on hover/drag/focus). Adjacent dark analyzer canvases visually merge.
2. **Header notch from outer resize handles**: `DockZoneView` (`crates/rv-ui/src/dock/zone_view.rs`) mounts `PanelResizeHandle` (`5px` transparent) *inside* the dock panel alongside a `1px` zone border, cutting a `5px` dark notch out of each `34px` dock header before the seam.
3. **Low surface & border contrast**: `bg` (`#141416`), `bg_panel` (`#19191C`), `bg_chrome` (`#1C1C20`), and `border` (`#2A2A30`) sit only a few RGB steps apart, so adjacent panes have almost no physical separation.

### Goals

- Make every workspace block (Center Library card and every `DockGroupView` split pane, including empty dock groups) immediately legible at a glance as an independent **pure-flat rounded floating card** resting on a deeper recessed canvas trough.
- Unify every outer edge margin and inter-block seam (Left ↔ Center, Center ↔ Right, Center ↔ Bottom, and every sibling split inside Left/Right/Bottom) to a single consistent **`6px` gutter**, completely eliminating the `5px` header notch and invisible split gaps.
- Keep the unified **`34px` `HorizontalTabStrip` + `26px` `strip_tab` floating chip** system (`tab_active_bg` + `tab_active_border`, constant `FontWeight::MEDIUM`, icons, amber dirty dot, `0px`-width overlay `×`, `20px` overflow fades, `+ / ⌄ / ↗` dock actions) unchanged in interaction semantics.
- Keep all cards visually uniform with one crisp `card_border` (no active/focused-block border color shift, per user preference).
- Preserve every recorded project invariant: pure-flat Amber Warm-Neutral palette in Dark and Light modes, WCAG 2.1 AA contrast, full RTL mirroring, `DockZoneView::pane_size` accuracy (`<= 1px`), and Decision #5 (**0 `AppRootView` renders across 60 dock-resize drag steps**).

### Non-Goals & Anti-Goals

- **No focused-block border or chip color shift**: all floating cards share one uniform `card_border`, and all active `strip_tab` chips share `tab_active_border`; focus handling and keyboard shortcuts (`Cmd+W`, Spacebar, Chat composer focus) remain 100% untouched.
- **No drop shadows, gradients, or glassmorphism on cards**: cards remain strictly pure-flat (`1px` crisp border + surface luminance step over `bg_canvas`).
- **No changes to `TopTitlebar` or `UnifiedFooter` height/layout**: they stay flush full-width `bg_chrome` bands (`40px` and `72px`) framing the recessed workspace stage with their existing `1px` structural hairlines.
- **No changes to tab interaction semantics**: drag-reorder, cross-zone drop, track drop onto worklists, inline rename, `0px` overlay close `×`, wheel/drag-pan horizontal scrolling, and right-click menus keep their exact behavior and element IDs.
- **No changes to backend, engine, plugin internals, or i18n catalogs**: zero new copy keys and zero changes outside `rv-core`, `rv-ui-kit`, and `rv-ui`.
- **No outer card frame on single-tab popout windows** (`PopoutWindowKind::Tab`): a window showing one standalone tab keeps its flush `bg_panel` body directly below `popout-titlebar`.

---

## 2. Approaches Considered

| Approach | Summary | Trade-offs | Decision |
| :--- | :--- | :--- | :--- |
| **Approach A · Floating Pane Cards + Floating Chip (`Selected`)** | Paint `#workspace-stage` in a deepest recessed trough (`bg_canvas`); render each `DockGroupView` and the center `#library-card` as a pure-flat `8px`-radius card with a uniform `1px` `card_border`; turn outer `PanelResizeHandle` and inner `SplitResizeHandle` into uniform `6px` gutters with a centered `2px × 32px` amber hover/drag pill; pair with existing `26px` floating chip tabs (`strip_tab`). | Strongest physical separation between adjacent dark analyzer canvases; eliminates the `5px` header notch and invisible split gap in one unified model; keeps total inter-block seam footprint equal to today's `5px + 1px = 6px` while adding `6px` outer stage insets. Slight pixel trade-off at outer window edges (`12px` total horizontal inset across window edges). | **Selected by user** ("浮岛卡片+悬浮芯片", without per-card focus highlight). |
| **Approach B · Precision Studio Grid** | Zero-gap edge-to-edge tiling with continuous `1px` high-contrast structural lines and overlaid `5px` hitboxes, paired with minimal underline tabs. | 100% pixel utilization on very small viewports, crisp DAW look; relies purely on `1px` hairlines + luminance steps rather than physical separation, so dense adjacent dark plots separate less strongly than cards. | Rejected. |
| **Approach C · Solid `4px` Recessed Gutter + Connected Folder Tabs** | Square-corner `4px` dark solid cut-gutters flanked by hairlines, paired with folder-style tabs merging downward into pane bodies. | Clearer separation than Approach B at less space cost than Approach A, but feels more traditional IDE than modern Reelvox and discards the unified floating chip tab language. | Rejected. |

---

## 3. Semantic Color Tokens (`crates/rv-core/src/tokens.rs` & `crates/rv-ui-kit/src/theme.rs`)

Add 2 semantic fields to `ThemeTokens` (`rv-core`) and project them identically onto `MonoTheme` (`rv-ui-kit`). All existing tokens (`bg`, `bg_panel`, `bg_chrome`, `border`, `border_strong`, `tab_active_bg`, `tab_active_border`, `fg`, `fg_2`, `fg_3`, `accent`, etc.) remain unchanged so existing WCAG AA pairs, table hairlines, modal chrome, and analyzer palettes do not regress.

| Token | Dark (`ThemeTokens::dark()`) | Light (`ThemeTokens::light()`) | Role |
| :--- | :--- | :--- | :--- |
| `bg_canvas` | `#0B0B0E` (`rgb(0x0b, 0x0b, 0x0e)`) | `#E5E3DD` (`rgb(0xe5, 0xe3, 0xdd)`) | Deepest recessed workspace trough behind all floating cards (and popped-out bottom-dock split stage). |
| `card_border` | `#31313B` (`rgb(0x31, 0x31, 0x3b)`) | `#D6D4CD` (`rgb(0xd6, 0xd4, 0xcd)`) | Uniform `1px` crisp perimeter border on every floating pane card (`DockGroupView` and `#library-card`). |

- Update the token parity unit tests in `crates/rv-core/src/tokens.rs` and `crates/rv-ui-kit/src/theme.rs` to assert both new tokens in Dark and Light themes.
- Rule 9 compliance: zero raw color constructors outside `crates/rv-ui-kit/src/theme.rs`.

---

## 4. Layout Geometry, Edge Insets, Narrow Drawer & `pane_size` Contract

### 4.1 Uniform `6px` Gutter & Zero-Regression Track Adjacency

Existing tests (`crates/rv-ui/src/tests.rs` lines ~3966, ~4012, ~7759) assert that:
- `dock-left-panel`, `center-column`, and `dock-right-panel` meet flush edge-to-edge (`left.size.width + center.size.width == stage.width` at narrow clamp; `right.right() == center.left()` and `left.left() == center.right()` in RTL).
- Popped-out `dock-bottom-panel` spans flush from `popout-titlebar.bottom()` to `popout-window.bottom()`.

To deliver an **exact `6px` margin on every window edge and between every pair of blocks** while keeping every existing track-bounds invariant intact:

1. **`#workspace-stage` (`crates/rv-ui/src/app.rs`)**:
   - Paint `.bg(theme.bg_canvas)` with **zero outer padding on `#workspace-stage` itself** so zone containers keep their exact outer track bounds.
2. **Unified `6px` Gutter Constants**:
   - Set `DOCK_RESIZE_HANDLE_THICKNESS = metrics::SPACE_6` (`6px`, in `crates/rv-ui/src/layout/panel_resize_handle.rs`).
   - Set `HANDLE_THICKNESS = metrics::SPACE_6` (`6px`, in `crates/rv-ui/src/dock/split_handle.rs`).
   - Define `STAGE_INSET: Pixels = metrics::SPACE_6` (`6px`) for outer card insets.
3. **`DockZoneView` (`crates/rv-ui/src/dock/zone_view.rs`)**:
   - Remove zone-level `.bg(theme.bg_panel)` and zone-level `.border_e` / `.border_s` / `.border_t` when docked (the zone container is transparent over `#workspace-stage`'s `bg_canvas`).
   - **Docked Left (`DockZoneId::Left`)**:
     - Body wrapper inset: `py(STAGE_INSET)` (`6px` top/bottom) and `ps(STAGE_INSET, cx)` (`6px` leading window edge, mirrored in RTL).
     - Trailing child: `self.resize` (`PanelResizeHandle`, `6px` wide, `h_full()`), forming the exact `6px` gutter between Left Dock card(s) and Center column.
   - **Docked Right (`DockZoneId::Right`, both docked and `RightDrawerView`)**:
     - Leading child: `self.resize` (`PanelResizeHandle`, `6px` wide, `h_full()`), forming the `6px` gutter between Center column and Right Dock card(s) (and resize edge of the right drawer).
     - Body wrapper inset: `py(STAGE_INSET)` (`6px` top/bottom) and `pe(STAGE_INSET, cx)` (`6px` trailing window edge, mirrored in RTL).
   - **Docked Bottom (`DockZoneId::Bottom`, `!is_popout`)**:
     - Add `.flex_shrink_0()` alongside `.h(px(bottom_height)).w_full()` so flexbox never steals height from the bottom dock.
     - Leading (top) child: `self.resize` (`PanelResizeHandle`, `6px` tall, `w_full()`), forming the `6px` gutter between `#library-card` and Bottom Dock card(s).
     - No additional left/right/bottom inset on `dock-bottom-panel` because `#center-column` supplies the bottom `6px` and conditional leading/trailing `6px` window margins.
   - **Popped-out Bottom Dock (`DockZoneId::Bottom`, `is_popout == true`)**:
     - Paint `dock-bottom-panel` with `.bg(theme.bg_canvas).p(STAGE_INSET)` so its outer bounds remain flush with `popout-titlebar.bottom()` and `popout-window.bottom()` while its internal group card(s) and `6px` split gutters float cleanly on `bg_canvas`.
4. **`#center-column` (`crates/rv-ui/src/app.rs`)**:
   - Paint transparent (showing `#workspace-stage`'s `bg_canvas`).
   - Always apply `py(STAGE_INSET)` (`6px` top and bottom).
   - Apply conditional horizontal window-edge inset so edges are always `6px` and never double up with an adjacent open dock's `6px` `PanelResizeHandle`:
     - `.when(!left_open, |this| this.ps(STAGE_INSET, cx))`
     - `.when(!right_open || drawer_open, |this| this.pe(STAGE_INSET, cx))`
     - **Decision #5 check**: `WorkspaceStageView` observes `WorkbenchState` (which is notified on `set_dock_open`, NOT during pointer resize drags). Reading `left_open` / `right_open` / `drawer_open` from `self.state.read(cx)` in `WorkspaceStageView::render` therefore triggers **0 renders** across 60 dock-resize drag steps.
   - Wrap `self.tabs` (`ProjectTabsBar`) + `#library-scope` (`TrackTableView`) into a single floating card container `#library-card`:
     - `.id("library-card").test_support().flex_1().min_w_0().min_h(px(0.)).flex().flex_col().rounded(metrics::RADIUS_MD).overflow_hidden().bg(theme.bg).border_1().border_color(theme.card_border)`
     - Keep `#library-scope` (`.track_focus(&self.library_scope)` and `.min_h(px(rv_core::TABLE_HEIGHT_MIN as f32))`) unchanged inside `#library-card`.

### 4.2 Narrow-Viewport `RightDrawerView` Scrim (`[Agent Call]`)

In `crates/rv-ui/src/app.rs`, `RightDrawerView` lays out `drawer_backdrop("right-drawer-backdrop")` (`flex_1()`) and `self.right` (`dock-right-panel`) as side-by-side siblings. Leaving `dock-right-panel` transparent without extending the backdrop behind it would expose un-dimmed library rows through the `6px` drawer perimeter margins and `8px` rounded corners.

- **Resolution (`[Agent Call]`)**: Extend the Layer-2 drawer overlay helper in `crates/rv-ui-kit/src/components/modal_dialog.rs` (keeping all `theme.scrim_overlay` reads strictly inside `rv-ui-kit`, per Rule 5) so `RightDrawerView` paints a **full-stage `absolute().inset_0()` visual `scrim_overlay`** underneath the flex row, while keeping `"right-drawer-backdrop"` as a transparent `flex_1()` dismiss hitbox sibling to the leading side of `self.right`.
- Result:
  - The floating right-drawer card(s) rest cleanly over a uniform translucent scrim with zero un-dimmed leaks at corners or `6px` margins.
  - Clicking the `flex_1()` `"right-drawer-backdrop"` dismiss strip (including `window.click("right-drawer-backdrop", cx)` in `tests.rs:7824`) stays 100% unoccluded even when the drawer exceeds 50% of a narrow `720px` viewport.
  - The `6px` outer perimeter margin around `dock-right-panel` is non-dismissing / inert so dragging `right-dock-resize-handle` never accidentally dismisses the drawer.

### 4.3 Bottom Dock Height Clamp (`[Agent Call]`)

Adding `py(6px)` (`12px`) to `#center-column` plus `border_1()` (`2px`) to `#library-card` consumes `14px` of vertical chrome in `#center-column` while preserving `TABLE_HEIGHT_MIN` (`150px`) and `TABS_BAR_HEIGHT` (`34px`). Without reserving that `14px`, dragging or jumping (`End`) the bottom dock to max height on short viewports would force flexbox to either shrink `dock-bottom-panel` (breaking `pane_size <= 1px`) or clip `#library-scope` below `TABLE_HEIGHT_MIN`.

- **Resolution (`[Agent Call]`)**: Define `STAGE_VERTICAL_CHROME_PX: i32 = 14` (`STAGE_INSET * 2 + 2px` library card border, documented in `crates/rv-core/src/layout.rs`) and include it in `rv_core::clamp_bottom_dock_height`'s `reserved` sum (`TOP_BAR_HEIGHT + TABS_BAR_HEIGHT + FOOTER_HEIGHT + TABLE_HEIGHT_MIN + STAGE_VERTICAL_CHROME_PX`). Together with `.flex_shrink_0()` on docked `dock-bottom-panel`, both `TABLE_HEIGHT_MIN` and `DockZoneView::pane_size <= 1px` hold at every viewport height, and `bottom-dock-resize-handle`'s `aria_max_numeric_value` / `End`-key clamp stay 100% consistent.

### 4.4 Exact `DockZoneView::pane_size` Formula

Update `DockZoneView::pane_size` and `group_pane_size` in `crates/rv-ui/src/dock/zone_view.rs` so `host.services().pane_size(&tab, window, cx)` matches `dock-group-{id}-body.bounds().size` within `<= 1px`:

- `stage_inset = metrics::SPACE_6` (`6px`)
- `card_border = px(2.)` (`1px` × 2 sides)
- `stage_height = content_height - px(TOP_BAR_HEIGHT as f32) - px(FOOTER_HEIGHT as f32)`
- `zone_size`:
  - `DockZoneId::Left`:
    - `width = px(widths.left as f32) - stage_inset - DOCK_RESIZE_HANDLE_THICKNESS` (`widths.left - 12px`)
    - `height = stage_height - stage_inset * 2.` (`stage_height - 12px`)
  - `DockZoneId::Right`:
    - `width = px(widths.right as f32) - stage_inset - DOCK_RESIZE_HANDLE_THICKNESS` (`widths.right - 12px`)
    - `height = stage_height - stage_inset * 2.` (`stage_height - 12px`)
  - `DockZoneId::Bottom` if `popout`:
    - `width = viewport.width - stage_inset * 2.`
    - `height = popout_height - stage_inset * 2.`
  - `DockZoneId::Bottom` (docked):
    - `left_pad = if layout.dock_open(DockZoneId::Left) { px(0.) } else { stage_inset }`
    - `right_pad = if layout.dock_open(DockZoneId::Right) && !layout.right_drawer_open() { px(0.) } else { stage_inset }`
    - `width = viewport.width - px((widths.left + widths.right) as f32) - left_pad - right_pad`
    - `height = px(layout.bottom_dock_height()) - DOCK_RESIZE_HANDLE_THICKNESS`
- `group_pane_size` on `DockNode::Group`:
  - `width = (available.width - card_border).max(px(0.))`
  - `height = (available.height - card_border - chrome.header_height()).max(px(0.))`
- `group_pane_size` on `DockNode::Split`:
  - Uses updated `HANDLE_THICKNESS = metrics::SPACE_6` (`6px`).

---

## 5. Floating Pane Cards, Floating Chip Tabs & Unified `6px` Gutter Handles

### 5.1 Floating Pane Card Surface (`DockGroupView` & `#library-card`)

- Every `DockGroupView` (both active populated groups and empty dock groups where `self.id.is_none()`) wraps its `header` + `body` inside a rounded pure-flat card:
  - `.rounded(metrics::RADIUS_MD)` (`8px`)
  - `.overflow_hidden()`
  - `.bg(theme.bg_panel)`
  - `.border_1().border_color(theme.card_border)`
- Keep the exact `dock-group-{id}` / `dock-{zone}-empty-view` element ID, `dock-group-{id}-header` (`34px` `tab_strip_bar`), `dock-group-{id}-tabs`, `dock-group-{id}-body`, and `dock-group-{id}-context-menu` IDs.
- **Drop preview**: `dock-group-{id}-drop-preview` stays inside `dock-group-{id}-body`, clipping cleanly to the card's bottom `8px` corners.

### 5.2 Floating Chip Tabs (`crates/rv-ui-kit/src/components/tabs.rs`)

- Retain the existing Layer-2 `HorizontalTabStrip` + `strip_tab` + `strip_tab_overlay_close` on `theme.bg_chrome` (`34px` tall, `border_b(1px) theme.border`):
  - `strip_tab` stays `26px` tall (`CONTROL_H_TAB`), `6px` radius (`RADIUS_SM`), constant `FontWeight::MEDIUM`, `FONT_SIZE_SM` (`12px`), `tab_active_bg` + `1px` `tab_active_border` when active, `tab_hover_bg` when inactive-hovered, `0px` overlay close button `×`, and `20px` soft edge fades.
- Zero changes to focus behavior, click handling, drag-reorder, track drops, inline rename, or right-click menus.

### 5.3 Unified `6px` Gutter Resize Handles (`panel_resize_handle.rs` & `split_handle.rs`)

- Both `PanelResizeHandle` and `SplitResizeHandle`:
  - Thickness: `metrics::SPACE_6` (`6px`).
  - Background: `transparent_black()` (showing `#workspace-stage`'s recessed `bg_canvas` trough).
  - Inner indicator pill (`const RESIZE_PILL_THICKNESS: Pixels = px(2.); const RESIZE_PILL_LENGTH: Pixels = px(32.);`):
    - Vertical seam (horizontal resize): `w(RESIZE_PILL_THICKNESS).h(RESIZE_PILL_LENGTH).rounded_full()`.
    - Horizontal seam (vertical resize): `h(RESIZE_PILL_THICKNESS).w(RESIZE_PILL_LENGTH).rounded_full()`.
    - At rest: `transparent_black()` (completely clean recessed gutter).
    - On hover (`group_hover`), active pointer drag, or keyboard focus (`focus.is_focused(window) && window.last_input_was_keyboard()`): `.bg(theme.accent)` (crisp warm amber indicator pill).
  - Preserve all existing element IDs, `Role::Splitter`, `aria_*` attributes, keyboard stepping (`12px` / `Shift 40px` / `Home` / `End`), and local `DockLayoutSlice` drag path (**0 `AppRootView` renders over 60 steps — Decision #5**).

---

## 6. Verification & Guardrails Plan

1. **Automated Unit & Integration Tests**:
   - `crates/rv-core`: update Dark/Light token parity tests to verify `bg_canvas` and `card_border`; add unit test for `clamp_bottom_dock_height` reserving `STAGE_VERTICAL_CHROME_PX`; keep `wcag_aa_contrast_holds_for_both_themes` passing.
   - `crates/rv-ui-kit`: update `MonoTheme` projection tests for `bg_canvas` and `card_border`; verify extended Layer-2 drawer scrim helper.
   - `crates/rv-ui`:
     - Verify all existing dock/layout/RTL/popout/narrow-drawer tests pass (`dock_resize_drag_60_steps_emits_zero_workbench_notifies_and_skips_root_renders`, `bottom_popout_keeps_nested_groups_and_resizes_with_keys`, RTL dock adjacency, narrow clamp, `right-drawer-backdrop` click dismissal).
     - Add targeted assertions verifying:
       - `DockZoneView::pane_size` matches `dock-group-{id}-body` bounds within `<= 1px` across Left, Right, Bottom (at both default and max clamped height, with Left/Right open and closed), and Popout Bottom Dock.
       - Sibling split `DockGroupView` cards inside a multi-split Bottom Dock and Left Dock are separated by an exact `6px` gutter (`left_card.right() + 6px == right_card.left()`).
       - `dock-group-{id}-context-menu` and `+` / `⌄` dropdowns remain visible and unclipped despite `overflow_hidden()` on the floating card.
2. **Offscreen Metal Retina Visual Verification (`playground --snap`)**:
   - Capture Dark and Light `shell` scenes (plus RTL `ar` check) and visually inspect the PNGs to confirm crisp `6px` recessed gutters on all 4 sides and between splits, zero header notches next to resize handles, and clear card borders in both Dark and Light themes.
3. **Full Repository Guardrails**:
   - `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 bash scripts/guardrails.sh --full`
   - `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test rendering`

---

## 7. Explicitly Left to the Builder

1. **Context Menu Clipping Mount Strategy**: Whether `DockGroupView`'s `context` (`ContextPopup`) renders cleanly inside the `overflow_hidden()` card or should sit as a sibling inside an unclipped outer `dock-group-{id}` wrapper — choose whichever passes headless `dock/tests.rs` context-menu visibility checks cleanly.
2. **Floating Card Container Helper**: Whether the floating card styling (`rounded(RADIUS_MD) + overflow_hidden + border_1(card_border)`) is extracted as a small Layer-2 helper in `crates/rv-ui-kit/src/components/panel.rs` or applied directly in `app.rs` / `group_view.rs`, provided it obeys Rules 3, 5, and 9.
3. **Exact Clamp of `RESIZE_PILL_LENGTH` on Tiny Panes**: Clamping the `32px` hover pill on ultra-short panes (via `overflow_hidden()` on the handle or `max_h`/`max_w`) is left to the builder.
