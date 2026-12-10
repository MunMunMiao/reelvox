# Floating Dock Cards & Floating Chip Tabs Implementation Plan

> **For agentic workers:** Implement this plan task-by-task in exact order. Check off steps as completed and verify every crate's tests and guardrails before moving on.

**Goal:** Convert Reelvox's multi-pane workbench stage into pure-flat rounded floating cards separated by uniform `6px` recessed gutters (preserving the unified `34px` `HorizontalTabStrip` + `26px` `strip_tab` floating chip tabs and zero-root-render resize architecture).

**Architecture:** Paint `#workspace-stage` in a deepest recessed canvas token (`bg_canvas`) while keeping zone outer track bounds flush so every existing layout/RTL/narrow-clamp invariant stays exact. Each `DockGroupView` and `#library-card` renders as a `8px`-radius card with a uniform `1px` `card_border`, outer window margins live inside each zone (`6px`), outer `PanelResizeHandle` and inner `SplitResizeHandle` unify into `6px` transparent gutters with a centered `2px × 32px` amber hover/drag/focus pill, narrow `RightDrawerView` layers a full-stage `scrim_overlay` behind its floating drawer card, and `rv_core::clamp_bottom_dock_height` reserves the `14px` vertical stage chrome.

**Tech Stack:** Pure Rust (edition 2024), `gpui-kit` `0.11.0` (`gpui-fast` `0.1.19` default), `rv-core`, `rv-ui-kit`, `rv-ui`, `xtask` guardrails, `cargo nextest` / `cargo test`.

**Spec:** [docs/superpowers/specs/2026-12-07-floating-dock-cards-design.md](../specs/2026-12-07-floating-dock-cards-design.md)

## Global Constraints

- Prefix every `cargo` command with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0` (AGENTS.md §3).
- `#![forbid(unsafe_code)]` everywhere outside `crates/rv-taglib` (Rule 2 / Decision #8).
- `.test_support()` MUST always precede `.track_focus(&handle)` on every interactive element chain (Rule 3).
- Every production UI file in `crates/rv-ui/src/`, `crates/rv-ui-kit/src/`, `crates/rv-plugin-api/src/`, and `crates/plugins/*/src/` MUST stay `<= 1200` non-test lines (Rule 3).
- Rule 5 (`xtask/src/rules/component.rs`): never read `theme.scrim` or `theme.scrim_overlay` outside `crates/rv-ui-kit/src/theme.rs` and `crates/rv-ui-kit/src/components/`; zero growth in `CANVAS_EXCEPTION_CAPS` or `RAW_ROLE_EXCEPTION_CAPS`.
- Rule 9 (`xtask/src/rules/design_tokens.rs`): zero raw color constructors (`rgb`, `rgba`, `hsla`, `hsl`, `white`, `black`) outside `crates/rv-ui-kit/src/theme.rs`; zero `text_size(px|rems(<literal>))`; zero non-const `px(<literal>)` outside `0` and `±1` (use `metrics::SPACE_6`, `metrics::RADIUS_MD`, and named `const`s).
- Decision #5: `tests::dock_resize_drag_60_steps_emits_zero_workbench_notifies_and_skips_root_renders` MUST record **0 `AppRootView` renders** and **0 `WorkbenchState` notifications** across 60 dock-resize drag steps.
- No per-card focus border or focused-block active-chip color shift; focus handling, keyboard shortcuts (`Cmd+W`, Spacebar, Chat composer), tab interactions, and i18n catalogs remain unchanged.
- Do NOT touch backend/engine crates (`rv-db`, `rv-media`, `rv-audio`, `rv-ai`, `rv-app`, `rv-taglib`, `rv-secrets`), plugins (`crates/plugins/*`), `TopTitlebar`, `UnifiedFooter`, or single-tab popouts (`PopoutWindowKind::Tab`).
- Do NOT create git commits unless explicitly asked — leave a clean, verified working tree for final review and Retina visual snap inspection.

## Review Focus

1. **Bottom Dock dragged or jumped (`End`) to maximum height on a short viewport (`~540px–600px`)**: `#center-column` must never overflow or shrink `dock-bottom-panel`, so both `TABLE_HEIGHT_MIN` (`150px`) and `DockZoneView::pane_size <= 1px` hold simultaneously (pinned in Tasks 1 & 4).
2. **Narrow viewport (`<= 999px`) `RightDrawerView` with floating rounded drawer card**: the `6px` margins and `8px` rounded corners around `dock-right-panel` must sit over uniform `scrim_overlay` (no un-dimmed track-table rows leaking through), while `"right-drawer-backdrop"` remains an unoccluded leading click-to-dismiss target even when the drawer exceeds 50% of viewport width (pinned in Tasks 2 & 4).
3. **Dock tab right-click `ContextPopup` and `+` / `⌄` `DropdownMenu` inside an `overflow_hidden()` floating card**: menus must never be clipped by the card's `overflow_hidden()` boundary (pinned in Task 4).
4. **All docks closed (`!left_open && !right_open && !bottom_open`) and toggling Left/Right docks individually in both LTR and RTL (`ar`)**: `#center-column` must apply `6px` leading inset iff `!left_open` and `6px` trailing inset iff `!right_open || drawer_open`, while keeping `dock-left-panel`, `center-column`, and `dock-right-panel` outer bounds flush (`right.right() == center.left()` and `left.left() == center.right()` in RTL) and `DockZoneView::pane_size` exact for docked Bottom (pinned in Task 4).
5. **Popped-out Bottom Dock (`PopoutWindowKind::BottomDock`) with nested horizontal & vertical splits**: `dock-bottom-panel` must stay flush from `popout-titlebar.bottom()` to `popout-window.bottom()` while painting `bg_canvas` + `6px` inner padding around its floating split cards, with `pane_size` matching `dock-group-{id}-body` within `<= 1px` (pinned in Task 4).

---

### Task 1: Semantic Canvas & Card Border Tokens + Bottom Dock Clamp (`rv-core`)

**Files:**
- Modify: `crates/rv-core/src/tokens.rs` (`ThemeTokens` struct around lines 274–360, `ThemeTokens::light()` around lines 390–501, `ThemeTokens::dark()` around lines 503–625, unit test `light_and_dark_match_amber_warm_neutral_palette` around lines 1137–1350)
- Modify: `crates/rv-core/src/layout.rs` (constants around lines 20–27, `clamp_bottom_dock_height` lines 73–88, `mod tests` lines 197–279)

**Interfaces:**
- Produces on `rv_core::ThemeTokens`:
  - `pub bg_canvas: RgbaColor` — Dark `rgb(0x0b, 0x0b, 0x0e)` (`#0b0b0e`), Light `rgb(0xe5, 0xe3, 0xdd)` (`#e5e3dd`)
  - `pub card_border: RgbaColor` — Dark `rgb(0x31, 0x31, 0x3b)` (`#31313b`), Light `rgb(0xd6, 0xd4, 0xcd)` (`#d6d4cd`)
- Produces in `rv_core` (re-exported from `crates/rv-core/src/lib.rs` via `pub use layout::*;` — verify re-export):
  - `pub const STAGE_VERTICAL_CHROME_PX: i32 = 14;` (documented: `6px` top inset + `6px` bottom inset + `2px` library card top/bottom border)
  - Updated `pub fn clamp_bottom_dock_height(height: f64, viewport_height: Option<f64>) -> i32`

- [x] **Step 1: Add failing assertions in `crates/rv-core/src/tokens.rs` and `crates/rv-core/src/layout.rs`**

In `crates/rv-core/src/tokens.rs` inside `light_and_dark_match_amber_warm_neutral_palette`, assert:
```rust
assert_rgb(light.bg_canvas, "#e5e3dd");
assert_rgb(light.card_border, "#d6d4cd");
assert_rgb(dark.bg_canvas, "#0b0b0e");
assert_rgb(dark.card_border, "#31313b");
```

In `crates/rv-core/src/layout.rs` inside `mod tests`, add:
```rust
#[test]
fn clamp_bottom_dock_height_reserves_stage_vertical_chrome() {
    let reserved = TOP_BAR_HEIGHT
        + TABS_BAR_HEIGHT
        + FOOTER_HEIGHT
        + TABLE_HEIGHT_MIN
        + STAGE_VERTICAL_CHROME_PX;
    assert_eq!(STAGE_VERTICAL_CHROME_PX, 14);
    assert_eq!(reserved, 310);
    // On a 540px viewport, max bottom height leaves exact room for top/tabs/footer/table + 14px stage chrome.
    assert_eq!(clamp_bottom_dock_height(999.0, Some(540.0)), 540 - reserved);
    // Clamps to BOTTOM_DOCK_HEIGHT_MIN on very short viewports.
    assert_eq!(
        clamp_bottom_dock_height(999.0, Some(400.0)),
        BOTTOM_DOCK_HEIGHT_MIN
    );
    // Unconstrained viewport still caps at BOTTOM_DOCK_HEIGHT_MAX.
    assert_eq!(
        clamp_bottom_dock_height(999.0, Some(1000.0)),
        BOTTOM_DOCK_HEIGHT_MAX
    );
}
```

- [x] **Step 2: Run tests to verify they fail**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core
```
Expected: Compile error for missing `bg_canvas`, `card_border`, and `STAGE_VERTICAL_CHROME_PX`.

- [x] **Step 3: Implement tokens in `crates/rv-core/src/tokens.rs` and height reservation in `crates/rv-core/src/layout.rs`**

1. Add `pub bg_canvas: RgbaColor` (right above `pub bg`) and `pub card_border: RgbaColor` (right next to `pub border`) on `ThemeTokens`, populated with exact Dark/Light values in `ThemeTokens::light()` and `ThemeTokens::dark()`. Do not modify any existing color values.
2. In `crates/rv-core/src/layout.rs`, add `pub const STAGE_VERTICAL_CHROME_PX: i32 = 14;` and update `clamp_bottom_dock_height`:
   `let reserved = TOP_BAR_HEIGHT + TABS_BAR_HEIGHT + FOOTER_HEIGHT + TABLE_HEIGHT_MIN + STAGE_VERTICAL_CHROME_PX;`
3. Verify `crates/rv-core/src/lib.rs` re-exports `STAGE_VERTICAL_CHROME_PX` alongside `TOP_BAR_HEIGHT` / `TABLE_HEIGHT_MIN`.

- [x] **Step 4: Run `rv-core` tests to verify everything passes (including WCAG AA gate)**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core
```
Expected: All `rv-core` tests PASS, including `wcag_aa_contrast_holds_for_both_themes`, `light_and_dark_match_amber_warm_neutral_palette`, `phase0_layout_cases`, and `clamp_bottom_dock_height_reserves_stage_vertical_chrome`.

---

### Task 2: `MonoTheme` Projection & Layer-2 Full-Stage Drawer Scrim (`rv-ui-kit`)

**Files:**
- Modify: `crates/rv-ui-kit/src/theme.rs` (`MonoTheme` struct, `MonoTheme::from_tokens`, and `token_colours_match_amber_warm_neutral_in_both_themes`)
- Modify: `crates/rv-ui-kit/src/components/modal_dialog.rs` (`drawer_backdrop` around lines 35–55; add `drawer_scrim` and unit test)
- Modify: `crates/rv-ui-kit/src/components/mod.rs` (re-export `drawer_scrim` at line 48)

**Interfaces:**
- Consumes from Task 1: `rv_core::ThemeTokens::{bg_canvas, card_border}`
- Produces on `rv_ui_kit::theme::MonoTheme`:
  - `pub bg_canvas: Hsla`
  - `pub card_border: Hsla`
- Produces in `rv_ui_kit::components`:
  - `pub fn drawer_scrim(theme: &MonoTheme) -> impl IntoElement` — paints `div().absolute().inset_0().bg(theme.scrim_overlay)` behind the drawer flex row (no hitbox/dismiss handler; full-stage visual dim).
  - Updated `pub fn drawer_backdrop(id: impl Into<gpui_kit::ElementId>, theme: &MonoTheme, on_dismiss: impl Fn(&mut Window, &mut App) + 'static) -> impl IntoElement` — preserves exact signature and `flex_1().h_full().on_mouse_down(MouseButton::Left, ...).test_support()` dismiss target, removing its `.bg(theme.scrim_overlay)` so it never double-paints opacity on top of `drawer_scrim` (keep `_theme: &MonoTheme` to preserve API stability, or document that it pairs with `drawer_scrim`).

- [x] **Step 1: Add failing assertions in `crates/rv-ui-kit/src/theme.rs` and `crates/rv-ui-kit/src/components/modal_dialog.rs`**

In `crates/rv-ui-kit/src/theme.rs` inside `token_colours_match_amber_warm_neutral_in_both_themes`:
```rust
assert!(hsla_near(light.bg_canvas, palette_color(0xe5e3dd)));
assert!(hsla_near(light.card_border, palette_color(0xd6d4cd)));
assert!(hsla_near(dark.bg_canvas, palette_color(0x0b0b0e)));
assert!(hsla_near(dark.card_border, palette_color(0x31313b)));
```

In `crates/rv-ui-kit/src/components/modal_dialog.rs` `#[cfg(test)] mod tests`, add a `#[gpui_kit::test]` test `drawer_scrim_and_backdrop_dismiss_without_blocking_drawer_region` that mounts a `relative().size_full().flex_row()` container with `drawer_scrim(&theme)`, `drawer_backdrop("test-drawer-backdrop", &theme, ...)`, and a `w(px(260.)).h_full()` sibling drawer panel, renders a frame, verifies clicking `"test-drawer-backdrop"` invokes `on_dismiss` once, and clicking inside the sibling drawer panel does NOT invoke `on_dismiss`.

- [x] **Step 2: Run tests to verify they fail**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui-kit
```
Expected: Compile error for missing `bg_canvas`, `card_border`, and `drawer_scrim`.

- [x] **Step 3: Implement `MonoTheme` projection and `drawer_scrim` / `drawer_backdrop`**

1. In `crates/rv-ui-kit/src/theme.rs`, add `pub bg_canvas: Hsla` and `pub card_border: Hsla` to `MonoTheme` and project `rgba_to_hsla(tokens.bg_canvas)` / `rgba_to_hsla(tokens.card_border)` in `MonoTheme::from_tokens`.
2. In `crates/rv-ui-kit/src/components/modal_dialog.rs`:
   - Add `pub fn drawer_scrim(theme: &MonoTheme) -> impl IntoElement` returning `div().absolute().inset_0().bg(theme.scrim_overlay)`.
   - Update `drawer_backdrop` to drop `.bg(theme.scrim_overlay)` (changing `theme: &MonoTheme` to `_theme: &MonoTheme` with a concise doc comment explaining it pairs with `drawer_scrim` so the floating drawer card sits over one uniform full-stage scrim).
3. Re-export `drawer_scrim` from `crates/rv-ui-kit/src/components/mod.rs`.

- [x] **Step 4: Run `rv-ui-kit` tests and clippy**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui-kit && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-ui-kit --all-targets -- -D warnings
```
Expected: All `rv-ui-kit` tests and clippy checks PASS with 0 warnings.

---

### Task 3: Unified `6px` Gutter Resize Handles (`rv-ui`)

**Files:**
- Modify: `crates/rv-ui/src/layout/panel_resize_handle.rs` (lines 25–27, 98–160)
- Modify: `crates/rv-ui/src/dock/split_handle.rs` (lines 9–11, 58–112)

**Interfaces:**
- Produces:
  - `pub(crate) const DOCK_RESIZE_HANDLE_THICKNESS: gpui_kit::Pixels = metrics::SPACE_6;` (`6px`)
  - `pub(super) const HANDLE_THICKNESS: Pixels = metrics::SPACE_6;` (`6px`)
  - Both handles render transparent `6px` gutters with a centered `const RESIZE_PILL_THICKNESS: Pixels = px(2.);` × `const RESIZE_PILL_LENGTH: Pixels = px(32.);` `rounded_full()` pill (`transparent_black()` at rest; `theme.accent` on hover / active drag / keyboard focus), with `.overflow_hidden()` on the handle container so ultra-short panes never clip/overflow outside the gutter.

- [x] **Step 1: Update `PanelResizeHandle` in `crates/rv-ui/src/layout/panel_resize_handle.rs`**

1. Import `rv_ui_kit::theme::metrics`.
2. Change `DOCK_RESIZE_HANDLE_THICKNESS` from `px(5.)` to `metrics::SPACE_6`.
3. Define `const RESIZE_PILL_THICKNESS: gpui_kit::Pixels = px(2.);` and `const RESIZE_PILL_LENGTH: gpui_kit::Pixels = px(32.);`.
4. Keep the outer handle's exact element ID (`left-dock-resize-handle`, `right-dock-resize-handle`, `bottom-dock-resize-handle`), `Role::Splitter`, `aria_*` attributes, `.test_support()` before `.track_focus(&self.focus)`, `.tab_stop(true)`, `.bg(gpui_kit::transparent_black())`, `.overflow_hidden()`, `.group("resize-handle")`, mouse-down, and key-down handlers.
5. Change the inner indicator child from a full-span `1px` line to the centered pill:
   - Horizontal handle (`ResizeEdge::Top`): `.w(RESIZE_PILL_LENGTH).h(RESIZE_PILL_THICKNESS).rounded_full()`
   - Vertical handle (`ResizeEdge::Left | ResizeEdge::Right`): `.h(RESIZE_PILL_LENGTH).w(RESIZE_PILL_THICKNESS).rounded_full()`
   - Active/focused fill: `if dragging || focused { theme.accent } else { gpui_kit::transparent_black() }`
   - Hover fill: `.group_hover("resize-handle", move |s| s.bg(accent))` where `let accent = theme.accent;`

- [x] **Step 2: Update `SplitResizeHandle` in `crates/rv-ui/src/dock/split_handle.rs`**

1. Import `rv_ui_kit::theme::metrics`.
2. Change `HANDLE_THICKNESS` from `px(5.)` to `metrics::SPACE_6`.
3. Define `const RESIZE_PILL_THICKNESS: Pixels = px(2.);` and `const RESIZE_PILL_LENGTH: Pixels = px(32.);`.
4. Use unique group name `SharedString::from(format!("{id}-group"))` (or `"dock-split-handle"`) — using per-handle group name prevents hovering one split handle in a 3-way split from highlighting its sibling split handle simultaneously!
5. Keep exact element ID (`dock-split-{id}-{index}`), `.test_support()` before `.track_focus(&focus)`, `Role::Splitter`, `aria_orientation`, `.overflow_hidden()`, mouse-down, and key-down handlers.
6. Replace the inner full-span `1px` line with the centered pill:
   - `horizontal` (`SplitAxis::Horizontal`, vertical seam): `.h(RESIZE_PILL_LENGTH).w(RESIZE_PILL_THICKNESS).rounded_full()`
   - `!horizontal` (`SplitAxis::Vertical`, horizontal seam): `.w(RESIZE_PILL_LENGTH).h(RESIZE_PILL_THICKNESS).rounded_full()`
   - Rest: `gpui_kit::transparent_black()`; `active || keyboard_focused` or `group_hover`: `theme.accent`.

- [x] **Step 3: Compile check `rv-ui`**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo check -p rv-ui --tests
```
Expected: Clean compilation with 0 errors and 0 warnings.

---

### Task 4: Floating Pane Cards, Recessed Stage Canvas, Conditional Insets, `pane_size` Math & Full Verification (`rv-ui`)

**Files:**
- Modify: `crates/rv-ui/src/app.rs` (`WorkspaceStageView::render` around lines 480–568, `RightDrawerView::render` around lines 570–633)
- Modify: `crates/rv-ui/src/dock/zone_view.rs` (`DockZoneView::pane_size` lines 33–75, `DockZoneView::render` lines 247–335, `group_pane_size` lines 345–390)
- Modify: `crates/rv-ui/src/dock/group_view.rs` (`DockGroupView::render` lines 308–356)
- Modify: `crates/rv-ui/src/dock/tests.rs` (add targeted floating-card geometry, `pane_size`, max-bottom-height, and unclipped context-menu tests)

**Interfaces:**
- Consumes:
  - Task 1: `rv_core::STAGE_VERTICAL_CHROME_PX`, updated `rv_core::clamp_bottom_dock_height`
  - Task 2: `MonoTheme::{bg_canvas, card_border}`, `rv_ui_kit::components::{drawer_scrim, drawer_backdrop}`
  - Task 3: `DOCK_RESIZE_HANDLE_THICKNESS = metrics::SPACE_6`, `HANDLE_THICKNESS = metrics::SPACE_6`

- [x] **Step 1: Update `WorkspaceStageView` and `RightDrawerView` in `crates/rv-ui/src/app.rs`**

1. Import `drawer_scrim` alongside `drawer_backdrop` from `rv_ui_kit::components`, and define `const STAGE_INSET: Pixels = metrics::SPACE_6;` (or use `metrics::SPACE_6` directly).
2. In `WorkspaceStageView::render`:
   - Read `theme = snapshot.mono_theme()`, `left_open = snapshot.workspace().docks.left.open`, `right_open = snapshot.workspace().docks.right.open`, `drawer_open = snapshot.right_drawer_open()`.
   - Paint `#workspace-stage` with `.bg(theme.bg_canvas)` (NO padding on `#workspace-stage` itself so outer dock track bounds stay exact).
   - On `#center-column`:
     - Add `.py(metrics::SPACE_6)`
     - Add `.when(!left_open, |this| this.ps(metrics::SPACE_6, cx))`
     - Add `.when(!right_open || drawer_open, |this| this.pe(metrics::SPACE_6, cx))`
   - Wrap `self.tabs.clone()` and `#library-scope` inside `#library-card`:
     ```rust
     div()
         .id("library-card")
         .test_support()
         .flex_1()
         .min_w_0()
         .min_h(px(0.))
         .flex()
         .flex_col()
         .rounded(metrics::RADIUS_MD)
         .overflow_hidden()
         .bg(theme.bg)
         .border_1()
         .border_color(theme.card_border)
         .child(self.tabs.clone())
         .child(
             div()
                 .id("library-scope")
                 .test_support()
                 .flex_1()
                 .min_w_0()
                 .min_h(px(rv_core::TABLE_HEIGHT_MIN as f32))
                 .overflow_hidden()
                 .track_focus(&self.library_scope)
                 .child(self.table.clone()),
         )
     ```
   - Keep `.child(self.bottom.clone())` directly under `#library-card` inside `#center-column`.
3. In `RightDrawerView::render`:
   - Mount `.child(drawer_scrim(&theme))` right before `.child(drawer_backdrop("right-drawer-backdrop", &theme, ...))` and `.child(self.right.clone())`.

- [x] **Step 2: Update `DockZoneView` layout & `pane_size` math in `crates/rv-ui/src/dock/zone_view.rs`**

1. Import `rv_ui_kit::theme::metrics`. Define `const CARD_BORDER_TOTAL: Pixels = px(2.);`.
2. Update `DockZoneView::pane_size`:
   - `let inset = metrics::SPACE_6;`
   - `let stage_height = content_height - px(rv_core::TOP_BAR_HEIGHT as f32) - px(rv_core::FOOTER_HEIGHT as f32);`
   - `let zone_size = match zone {`
     - `DockZoneId::Left => size(px(widths.left as f32) - inset - DOCK_RESIZE_HANDLE_THICKNESS, stage_height - inset * 2.),`
     - `DockZoneId::Right => size(px(widths.right as f32) - inset - DOCK_RESIZE_HANDLE_THICKNESS, stage_height - inset * 2.),`
     - `DockZoneId::Bottom if popout => size(viewport.width - inset * 2., popout_height - inset * 2.),`
     - `DockZoneId::Bottom => {`
       - `let left_pad = if layout.dock_open(DockZoneId::Left) { px(0.) } else { inset };`
       - `let right_pad = if layout.dock_open(DockZoneId::Right) && !layout.right_drawer_open() { px(0.) } else { inset };`
       - `size(viewport.width - px((widths.left + widths.right) as f32) - left_pad - right_pad, px(layout.bottom_dock_height()) - DOCK_RESIZE_HANDLE_THICKNESS)`
     - `}`
   - `};`
3. Update `group_pane_size` for `DockNode::Group`:
   ```rust
   DockNode::Group { id, .. } => (id == group).then(|| {
       size(
           (available.width - CARD_BORDER_TOTAL).max(px(0.)),
           (available.height - CARD_BORDER_TOTAL - chrome.header_height()).max(px(0.)),
       )
   }),
   ```
4. Update `DockZoneView::render`:
   - Remove `.bg(theme.bg_panel)` and `.border_t` / `.border_e` / `.border_s` from `dock-{zone}-panel`.
   - When `self.is_popout`: apply `.flex_1().size_full().bg(theme.bg_canvas).p(metrics::SPACE_6)`.
   - When `!self.is_popout && is_bottom`: apply `.h(px(bottom_height)).w_full().flex_shrink_0()`.
   - When `!self.is_popout && !is_bottom`: apply `.w(px(side_width as f32)).h_full().flex_shrink_0()`.
   - Keep `.when(is_bottom, |this| this.flex_col())` and `.when(!is_bottom, |this| this.flex_row_dir(cx))`.
   - Keep `self.resize` placement: leading for Right and docked Bottom; trailing for Left.
   - On the inner body wrapper `.child(div().flex().flex_1().min_w_0().min_h_0()...)`:
     - `.when(!self.is_popout && zone == DockZoneId::Left, |this| this.py(metrics::SPACE_6).ps(metrics::SPACE_6, cx))`
     - `.when(!self.is_popout && zone == DockZoneId::Right, |this| this.py(metrics::SPACE_6).pe(metrics::SPACE_6, cx))`
     - `.child(body)`

- [x] **Step 3: Wrap `DockGroupView` as a floating card in `crates/rv-ui/src/dock/group_view.rs`**

1. In `DockGroupView::render`:
   - Keep the outer container carrying `.id(id).test_support().size_full().min_w_0().min_h_0().flex().flex_col()` and `.when(self.id.is_some(), |this| this.key_context("DockGroup").track_focus(&self.focus).on_action(...))`.
   - Mount `context` (`ContextPopup`) as a sibling OUTSIDE the `overflow_hidden()` rounded card wrapper (so popups/submenus can never be clipped by the card's `overflow_hidden()`!), while the inner `flex_1().size_full().min_w_0().min_h_0().flex().flex_col().rounded(metrics::RADIUS_MD).overflow_hidden().bg(theme.bg_panel).border_1().border_color(theme.card_border)` wraps `.child(header).child(body)`.
   - Verify `dock-group-{id}-header` stays `34px` tall and `dock-group-{id}` keeps exact outer dimensions expected by `dock/tests.rs`.
   - Verify `crates/rv-ui/src/dock/group_view.rs` stays well below `1200` non-test lines.

- [x] **Step 4: Add new tests in `crates/rv-ui/src/dock/tests.rs` covering Review Focus items 1–5**

Add these two `#[gpui_kit::test]` tests in `crates/rv-ui/src/dock/tests.rs`:

1. `pane_size_matches_floating_card_body_across_zones_and_max_bottom_height(cx: &mut TestAppContext)`:
   - Boot on a `900×540` window, open Left, Right, and Bottom docks with tabs, verify `host.services().pane_size(&tab, window, cx)` matches `dock-group-{id}-body.bounds().size` within `<= 1px` for Left, Right, and Bottom.
   - Toggle Left closed, then Right closed, then both closed, verifying docked Bottom's `pane_size` stays within `<= 1px` of `dock-group-{id}-body` in every combination (verifies conditional `#center-column` `ps`/`pe` insets).
   - Focus `bottom-dock-resize-handle` and press `"end"` to jump Bottom Dock to max height on the `540px` viewport; verify `#library-scope.bounds().size.height >= px(rv_core::TABLE_HEIGHT_MIN as f32) - px(1.)` AND Bottom's `pane_size` stays within `<= 1px` of `dock-group-{id}-body` (verifies §4.3 `STAGE_VERTICAL_CHROME_PX` + `flex_shrink_0()`).
2. `split_floating_cards_have_uniform_6px_gutters_and_unclipped_context_menu(cx: &mut TestAppContext)`:
   - Create a horizontal split in Bottom Dock (`left_group`, `right_group`) and a vertical split in Left Dock (`top_group`, `bot_group`).
   - Verify `right_card.left() - left_card.right() == px(6.)` and `bot_card.top() - top_card.bottom() == px(6.)` (exact `6px` gutters).
   - Verify both headers have exact height `px(34.)`.
   - Open tab right-click context menu on a tab in the split card (`show_tab_context_for_test`) and verify `"popup-menu"` is visible and unclipped (`visible()`).

- [x] **Step 5: Run targeted unit & UI test suites**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --lib dock::tests
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --lib dock_resize_drag_60_steps
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --lib pass3_dock_resize_drop_and_header_actions
```
Expected: All targeted tests PASS.

- [x] **Step 6: Run full repository guardrails & GPU rendering test suite**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 bash scripts/guardrails.sh --full
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test rendering
```
Expected: Exit code 0 across all 9 guardrail rules, Clippy (`-D warnings`), workspace nextest, plugin UI tests, and headless Metal rendering pixel probes. If any existing test in `rv-ui` fails because of the new `14px` bottom-dock clamp reservation or floating-card geometry, inspect carefully to confirm whether it reflects an intentional contract update from the spec or a real bug in the implementation, and fix cleanly.


## Implementation review notes

- Kept card styling inline and used `metrics::SPACE_6` directly; no additional component abstraction or dependency was needed.
- Expanded dock geometry coverage to `en-US`, `zh-Hans`, and `ar`, at `900x540` and `1280x540`, including every side-dock open/closed combination and all docks closed. The max-height assertion accounts for the platform's in-window menu height.
- Added `+` / overflow menu visibility checks and exact popped-out Bottom Dock track bounds, outer insets, and nested split gutters to the existing dock test coverage.
- Full verification exposed two old assertions in `crates/rv-ui/src/tests.rs`: project tabs now start after the `6px` stage inset and `1px` library-card border, and locate highlight painting must use the existing recursive `has_fill` helper to inspect retained GPUI child scenes. Both checks preserve their original behavioral guarantees.
- Updated the chat integration harness's shared dock-chrome expectation from `6px` to `14px` (`6px` resize + `6px` inset + `2px` card borders); plugin production code is unchanged.
