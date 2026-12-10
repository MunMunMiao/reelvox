# Unified Block Settings Primitive (`BlockSettingsPopover`) & Library Column Settings Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build one unified Tier-4 `BlockSettingsPopover` primitive in `rv-ui-kit` (with in-place drill-down sub-pages and zero nested floating dropdowns), migrate all 5 existing block settings popovers (`peak-meter`, `spectrum`, `oscilloscope`, `spectrogram`, `lyrics`) onto it, and add a matching trailing `⚙` column-settings popover to `rv-plugin-library`'s `WorklistTabsBar`.

**Architecture:** `BlockSettingsPopover` lives in `crates/rv-ui-kit/src/components/block_settings/` (Tier 4), owns the `⚙` `MonoButton::icon_only` passed directly as `AnchoredPopover::trigger(...)`, scales strictly in `Rems` (`20rem` wide, `29rem` max height), separates sticky header/footer from its scrollable body, and tracks drill-down sub-page navigation via `window.use_keyed_state`. `rv_plugin_api::realtime::analyzer_header` hosts the popover directly as its trailing config control and deletes legacy `analyzer_config_popover` / `config_row`. All 6 plugins declare sections/rows declaratively with zero `compact_select` nesting.

**Tech Stack:** Rust edition 2024, `gpui-kit 0.13.0` (`gpui-fast 0.1.22`), `rv-core` tokens (`Rems` metrics), `rv-ui-kit` primitives (`AnchoredPopover`, `MonoButton`, `MonoSegmentedTabs`, `MonoSwitch`, `MonoCheckbox`, `MonoMenuRow`), `rv-i18n` (10 locales), `xtask` guardrails, `cargo nextest`.

**Spec:** `docs/superpowers/specs/2026-12-10-block-settings-primitive-design.md`

## Global Constraints

- Work directly on `main` (no extra branch, no git worktree, no `git commit` unless user requests it).
- Prefix all `cargo` commands with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`.
- `#![forbid(unsafe_code)]` outside `rv-taglib`; zero production `.unwrap()`/`.panic!()`; every UI file `<= 1200` non-test lines.
- `.test_support()` strictly BEFORE `.track_focus(&handle)` on every builder chain (Rule 3).
- Zero hand-rolled controls, borders, shadows, focus rings, animation durations, or raw `px` typography/control metrics in app or plugin crates (Rules 5 & 9).
- Zero nested floating dropdowns (`compact_select`, `compact_select_end`, `DropdownMenu`, `PopupMenu`, `MonoSelect`) inside `AnchoredPopover` or `BlockSettingsPopover`.
- All 10 locales in `rv-i18n`: `en-US`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`, `ja`, `ko`, `ar`, `es`, `fr`, `ru`.
- `.agents/skills/ui-component-primitives/SKILL.md` and `.claude/skills/ui-component-primitives/SKILL.md` MUST remain byte-identical (Rule 9).

## Review Focus

1. **Trigger second-click close without flicker**: Clicking `⚙` while `BlockSettingsPopover` is open must close cleanly on frame 1 (never fire `on_mouse_down_out` + `on_click` reopen race) — pinned by unit test in Task 1 and analyzer integration test in Task 7.
2. **`Escape` hierarchy in drill-down sub-pages**: Pressing `Escape` while inside a drill sub-page must return to the root settings page without closing the popover; a second `Escape` must close the popover and restore focus to `⚙` (including on `SpectrogramView` where a duplicate parent `Escape` listener existed) — pinned by Task 1 unit test and Task 7 spectrogram check.
3. **Stale drill sub-page resilience**: If a conditional drill item disappears while open (e.g. Spectrogram compare slot count drops from 3 to 1 while `compareA` sub-page is active), `BlockSettingsPopover` must fall back cleanly to the root view instead of rendering an empty headerless sheet — pinned by Task 1 unit test.
4. **Last-column disable guard & continuous multi-toggle in Library**: Toggling multiple columns in `library-config-popover` must keep the popover open; unchecking down to 1 remaining visible column must disable that column's checkbox so clicks are ignored — pinned by Task 1 unit test and Task 7 `library` integration test.
5. **10-locale & 4-step `UiFontSize` + RTL zero-overlap layout**: At `Small/Default/Large/ExtraLarge` (`14/16/18/20 px`) and in RTL (`Locale::Ar`), `20rem` `BlockSettingsPopover` with sticky header (`Title` + icon-only `RotateCcw`) and full-width stacked `MonoSegmentedTabs::fill_width(true)` must keep all painted text within bounds with zero overlap and mirrored drill/back chevrons — pinned by Task 1 unit tests and Task 7 RTL `library` test.

---

### Task 1: `MonoSegmentedTabs::fill_width` & `BlockSettingsPopover` Primitive (`rv-ui-kit`)

**Files:**
- Modify: `crates/rv-ui-kit/src/components/segmented_tabs.rs`
- Create: `crates/rv-ui-kit/src/components/block_settings/mod.rs`
- Create: `crates/rv-ui-kit/src/components/block_settings/rows.rs`
- Create: `crates/rv-ui-kit/src/components/block_settings/tests.rs`
- Modify: `crates/rv-ui-kit/src/components/mod.rs`

**Interfaces:**
- Produces on `MonoSegmentedTabs`: `pub fn fill_width(mut self, fill: bool) -> Self` (when `true`, outer wrapper & `Tabs` bar use `.w_full()`, and each `Tab` uses `.flex_1().min_w(px(0.)).justify_center()` with truncated label text instead of `.flex_shrink_0()`).
- Produces from `rv_ui_kit::components`:
  - `BlockSettingsPopover`:
    - `BlockSettingsPopover::new(popover_id: impl Into<ElementId>, trigger_id: impl Into<ElementId>, trigger_label: impl Into<SharedString>, title: impl Into<SharedString>, theme: MonoTheme) -> Self`
    - `.open(bool)`
    - `.back_label(impl Into<SharedString>)`
    - `.reset(reset_id: impl Into<ElementId>, reset_label: impl Into<SharedString>, on_reset: impl Fn(&mut Window, &mut App) + 'static)`
    - `.footer_action(BlockSettingsFooterAction)`
    - `.on_open_change(impl Fn(bool, &mut Window, &mut App) + 'static)`
    - `.section(BlockSettingsSection)` / `.sections(impl IntoIterator<Item = BlockSettingsSection>)`
  - `BlockSettingsSection`: `::new(label: Option<SharedString>)`, `.badge(impl Into<SharedString>)`, `.row(BlockSettingsRow)`, `.rows(impl IntoIterator<Item = BlockSettingsRow>)`
  - `BlockSettingsRow` enum: `Segmented { .. }`, `Switch { .. }`, `Drill { .. }`, `Stepper { .. }`, `ChecklistGrid { columns: u8, items: Vec<BlockSettingsCheckItem> }`
  - `BlockSettingsSegment`, `BlockSettingsOption`, `BlockSettingsSwatch`, `BlockSettingsCheckItem`, `BlockSettingsFooterAction`
  - `BlockSettingsSwatch::from_stops(stops: impl IntoIterator<Item = Hsla>) -> Self` and `BlockSettingsSwatch::from_rgba_stops(stops: &[rv_core::RgbaColor]) -> Self`

- [ ] **Step 1**: Add `fill_width: bool` builder method and layout behavior to `MonoSegmentedTabs` in `crates/rv-ui-kit/src/components/segmented_tabs.rs`, plus unit test verifying equal-width full-fill segments fit cleanly inside `20rem` without overflow.
- [ ] **Step 2**: Implement `BlockSettingsPopover` and declarative data builders across `crates/rv-ui-kit/src/components/block_settings/{mod.rs,rows.rs}`, re-export from `crates/rv-ui-kit/src/components/mod.rs`.
  - Constants: `BLOCK_SETTINGS_W: Rems = rems(320. / rv_core::REM_BASE_PX)` (`20rem`), `BLOCK_SETTINGS_MAX_H: Rems = rems(464. / rv_core::REM_BASE_PX)` (`29rem`).
  - Trigger button: `MonoButton::icon_only(trigger_id, IconName::Settings, trigger_label).size(MonoButtonSize::Xs).active_toggle(open).build_base(&theme)` with `.aria_expanded(open)`, `.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())`, and `.on_click(...)` calling `on_open_change(!open, window, cx)`.
  - Outer `AnchoredPopover::new(popover_id, theme).open(open).trigger(trigger).align(PopoverAlign::End).w(BLOCK_SETTINGS_W).max_height(BLOCK_SETTINGS_MAX_H.to_pixels(window.rem_size())).scrollable(false).overflow_hidden().p(metrics::SPACE_0).gap(metrics::SPACE_0)`.
  - Keyed `BlockSettingsDrillState { active_subpage: Option<SharedString>, was_open: bool }`: resets `active_subpage = None` on close or if sub-page key disappears; `close_on_escape(active_subpage.is_none())` + `on_key_down` popping sub-page on `Escape`; selecting a drill option invokes `on_select`, clears `active_subpage = None`, and notifies `parent_view_id`.
  - Sticky header (`flex_shrink_0`, `border_b(px(1.))`, `px(SPACE_12)`, `py(SPACE_8)`): root shows truncated title + `MonoButton::icon_only(reset_id, IconName::RotateCcw, reset_label).variant(MonoButtonVariant::Ghost).size(MonoButtonSize::Xs).build(&theme, cx)`; drill sub-page shows `back` icon button (`ChevronLeft` in LTR / `ChevronRight` in RTL) + drill item title.
  - Scrollable body (`id = "{popover_id}-body"`, `flex_1().min_h(px(0.)).overflow_y_scroll().p(SPACE_6)`).
  - Optional sticky footer (`flex_shrink_0`, `border_t(px(1.))`, `p(SPACE_4)`, `bg(theme.bg_chrome)`), rendered on root view only.
- [ ] **Step 3**: Add comprehensive unit tests in `crates/rv-ui-kit/src/components/block_settings/tests.rs` covering:
  - trigger open + second-click close (zero reopen flicker),
  - `Escape` pops drill sub-page first, then closes popover & restores focus to `⚙` on second `Escape`,
  - option select applies value, pops back to root, keeps popover open,
  - outside press closes & resets drill state,
  - stale drill key gracefully falls back to root,
  - `ChecklistGrid` multi-toggle stays open & disabled last checkbox ignores clicks,
  - `Segmented` single-click switches without closing,
  - RTL (`Locale::Ar`) mirrors alignment & drill/back chevrons,
  - `UiFontSize` (`Small/Default/Large/ExtraLarge`) scales popover width proportionally with zero text overlap.
- [ ] **Step 4**: Run `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui-kit block_settings segmented_tabs` and verify PASS.

---

### Task 2: 10-Locale i18n Catalog Updates (`rv-i18n`)

**Files:**
- Modify: `messages/parts/shell.{en-US,zh-Hans,zh-Hant-HK,zh-Hant-TW,ja,ko,ar,es,fr,ru}.json` (+1 key: `shell.blockSettings.back`)
- Modify: `crates/plugins/library/messages/library.*.json` (+8 keys: `library.settings.{open,title,widthModeSection,widthMode,widthAuto,widthFixed,widthAutoHint,widthFixedHint}`)
- Modify: `crates/plugins/peak-meter/messages/peakMeter.*.json` (+2 keys: `peakMeter.config.{sectionDisplay,sectionMetering}`)
- Modify: `crates/plugins/spectrum/messages/spectrum.*.json` (+3 keys: `spectrum.config.{sectionDisplay,sectionAnalysis,sectionBallistics}`)
- Modify: `crates/plugins/oscilloscope/messages/oscilloscope.*.json` (+2 keys: `oscilloscope.config.{sectionDisplay,sectionCapture}`)
- Modify: `crates/plugins/spectrogram/messages/spectrogram.*.json` (+3 keys: `spectrogram.config.{sectionDisplay,sectionAnalysis,sectionCompare}`)
- Modify: `crates/rv-i18n/src/lib.rs` (update `english.len()` `1351 -> 1370`)
- Modify: `crates/rv-i18n/tests/catalog_snapshot.rs` (`shell: 172`, `library: 129`, `peakMeter: 43`, `spectrum: 49`, `oscilloscope: 38`, `spectrogram: 70`)

- [ ] **Step 1**: Add all 19 keys with natural, concise translations across all 10 locales (verifying `library.settings.widthAuto` + `widthFixed` stay crisp and fit comfortably inside `20rem` in every locale).
- [ ] **Step 2**: Update `crates/rv-i18n/src/lib.rs` and `crates/rv-i18n/tests/catalog_snapshot.rs`.
- [ ] **Step 3**: Run `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-i18n` and verify all 12 tests PASS.

---

### Task 3: `rv-plugin-api` Header Refactor & 4 Audio Analyzer Migrations

**Files:**
- Modify: `crates/rv-plugin-api/src/realtime.rs`
- Modify: `crates/plugins/peak-meter/src/view.rs`
- Modify: `crates/plugins/spectrum/src/view.rs`
- Modify: `crates/plugins/oscilloscope/src/view.rs`
- Modify: `crates/plugins/spectrogram/src/lib.rs`
- Modify: `crates/plugins/spectrogram/src/view/render_view.rs`

**Interfaces:**
- Consumes: `BlockSettingsPopover`, `BlockSettingsSection`, `BlockSettingsRow`, `BlockSettingsSegment`, `BlockSettingsOption`, `BlockSettingsSwatch`, `BlockSettingsFooterAction` from Task 1; new section keys + `shell.blockSettings.back` from Task 2.
- Produces: updated `rv_plugin_api::realtime::analyzer_header(id, readout, readout_id, trailing, config_control: AnyElement, theme, cx) -> Div` (deletes `analyzer_config_popover` and `config_row`).

- [ ] **Step 1**: Update `crates/rv-plugin-api/src/realtime.rs`: delete `analyzer_config_popover` and `config_row`; update `analyzer_header` to mount `config_control: AnyElement` at the trailing edge. Add helper `pub fn meter_palette_swatch(choice: MeterPaletteChoice, theme: &MonoTheme) -> BlockSettingsSwatch` (and/or build swatches cleanly from `theme.meter_palette(choice)` tokens) so peak-meter/spectrum/oscilloscope share one DRY swatch builder!
- [ ] **Step 2**: Migrate `crates/plugins/peak-meter/src/view.rs` per Spec §6.3 (2 sections: Display + Metering, live swatches, zero `compact_select_end`, popover hosted in `analyzer_header`, removed detached root child).
- [ ] **Step 3**: Migrate `crates/plugins/spectrum/src/view.rs` per Spec §6.4 (3 sections: Display + Analysis + Ballistics, live swatches, zero `compact_select_end`, popover hosted in `analyzer_header`).
- [ ] **Step 4**: Migrate `crates/plugins/oscilloscope/src/view.rs` per Spec §6.5 (2 sections: Display + Capture, live swatches, zero `compact_select_end`, popover hosted in `analyzer_header`).
- [ ] **Step 5**: Migrate `crates/plugins/spectrogram/src/lib.rs` and `crates/plugins/spectrogram/src/view/render_view.rs` per Spec §6.6 (2 + conditional Compare section, `[0, -12]` `ceilingDb` 2-segment row, 6 live heatmap swatches sampled from `rv_core::spectrogram_palette_rgb`, sticky footer `exportPng` action, remove duplicate parent `escape` branch in `render_view.rs`, zero `compact_select_end`).
- [ ] **Step 6**: Run `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-api -p rv-plugin-peak-meter -p rv-plugin-spectrum -p rv-plugin-oscilloscope -p rv-plugin-spectrogram` and verify PASS.

---

### Task 4: Migrate `rv-plugin-lyrics` onto `BlockSettingsPopover`

**Files:**
- Modify: `crates/plugins/lyrics/src/chrome.rs`

- [ ] **Step 1**: Replace `render_config_popover`, `read_source_select`, `save_target_select`, `switch_row`, `section_label`, and raw `AnchoredPopover` in `crates/plugins/lyrics/src/chrome.rs` with `BlockSettingsPopover` per Spec §6.2:
  - Sticky header title `lyrics.header.config`, top-right icon-only `lyrics-config-reset`,
  - Section 1 `lyrics.config.sectionDisplay`: `Segmented` `fontSize`, `Segmented` `align`, 3 `Switch` rows (`lyrics-config-bilingual`, `lyrics-config-timestamps`, `lyrics-config-autoscroll`), `Stepper` `offsetMs` (`lyrics-config-offset-minus`, `lyrics-config-offset-plus`),
  - Section 2 `lyrics.config.sectionStorage`: `Drill` `lyrics-config-read-source` (4 options, preserving exact full text for `current_value`), `Drill` `lyrics-config-save-target` (3 options).
  - Remove unused `compact_select_end`, `CONFIG_POPOVER_W`, `CONFIG_POPOVER_MAX_H`, and `rv_plugin_api::realtime::config_row` imports.
- [ ] **Step 2**: Run `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-lyrics` and verify PASS.

---

### Task 5: Add Trailing `⚙` `BlockSettingsPopover` to `rv-plugin-library` (`WorklistTabsBar`)

**Files:**
- Modify: `crates/plugins/library/src/worklist_tabs.rs`

- [ ] **Step 1**: Add `settings_open: bool` to `WorklistTabsBar` (`false` initially) and mount `BlockSettingsPopover` at the far trailing edge of `tab_strip_bar` in `WorklistTabsBar::render` (after `HorizontalTabStrip` and any inline `worklist_error` banner) per Spec §6.1:
  - `popover_id = "library-config-popover"`, `trigger_id = "library-config-btn"`, `reset_id = "library-config-reset"` (`LibraryState::reset_columns`),
  - Section 1 (`library.settings.widthModeSection`): `Segmented` (`library-config-width-mode`, segments `library-config-width-auto` / `library-config-width-fixed`, dynamic `hint`, calls `LibraryState::set_auto_size_columns`),
  - Section 2 (`library.columns.defaultGroup`, badge `"{visible}/{total}"`): `ChecklistGrid(2)` for `CORE_COLUMN_IDS` (`library-config-col-{key}`, calls `LibraryState::toggle_column`),
  - Section 3 (`library.columns.optionalGroup`): `ChecklistGrid(2)` for `OPTIONAL_COLUMN_IDS` (`library-config-col-{key}`),
  - Last remaining visible column disabled with tooltip `library.columns.keepOne`.
- [ ] **Step 2**: Run `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-library` and verify PASS.

---

### Task 6: Guardrails (`xtask`) & Skill Parity (`.agents` + `.claude`)

**Files:**
- Modify: `.agents/skills/ui-component-primitives/SKILL.md`
- Modify: `.claude/skills/ui-component-primitives/SKILL.md` (byte-identical mirror)
- Modify: `xtask/src/rules/component.rs`

- [ ] **Step 1**: Update both `.agents/skills/ui-component-primitives/SKILL.md` and `.claude/skills/ui-component-primitives/SKILL.md` with `BlockSettingsPopover` in the Quick Reference table and an explicit rule forbidding `compact_select` / `compact_select_end` / `DropdownMenu` / `MonoSelect` inside `AnchoredPopover` or `BlockSettingsPopover`.
- [ ] **Step 2**: Add mechanical check + unit test in `xtask/src/rules/component.rs` rejecting legacy `analyzer_config_popover` anywhere and rejecting `compact_select` / `compact_select_end` inside block-settings plugin views (`crates/plugins/{peak-meter,spectrum,oscilloscope,spectrogram,library}/src/` and `crates/plugins/lyrics/src/chrome.rs`).
- [ ] **Step 3**: Run `bash scripts/guardrails.sh --selftest` and verify 0 violations + all xtask tests PASS.

---

### Task 7: Integration Tests, Metal GPU Rendering Probes, Full CI Gates & Live App Relaunch

**Files:**
- Modify: `crates/rv-ui/tests/plugins/peak_meter.rs`
- Modify: `crates/rv-ui/tests/plugins/spectrum.rs`
- Modify: `crates/rv-ui/tests/plugins/oscilloscope.rs`
- Modify: `crates/rv-ui/tests/plugins/spectrogram.rs`
- Modify: `crates/rv-ui/tests/plugins/lyrics.rs`
- Modify: `crates/rv-ui/tests/plugins/library.rs` (or `crates/rv-ui/src/tests.rs` where library tests live — check exact file before editing)
- Modify: `crates/rv-ui/tests/rendering.rs`

- [ ] **Step 1**: Update analyzer & lyrics plugin integration tests and `rendering.rs` for 1-click `Segmented` controls vs 2-click in-place `Drill` controls, plus add a gear-toggle close check and `Escape` sub-page pop check.
- [ ] **Step 2**: Add integration tests for `library`'s new trailing `⚙` `BlockSettingsPopover` (open/close toggle, `auto_size_columns` persistence & live table width switch between proportional fit and fixed-width horizontal scroll, continuous multi-column toggle without popover dismissal, last-column disabled guard, reset defaults, LTR + RTL `ar` layout audit).
- [ ] **Step 3**: Run full verification gates:
  - `cargo fmt --all -- --check`
  - `bash scripts/guardrails.sh --selftest`
  - `bash scripts/guardrails.sh --lint`
  - `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run --workspace --profile ci -E 'not binary(=rendering)'`
  - `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run --locked -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'`
  - `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test rendering`
- [ ] **Step 4**: Kill running `./target/debug/reelvox` daemon (`task-3655`), rebuild `./target/debug/reelvox` with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo build -p rv-ui --bin reelvox`, and relaunch `./target/debug/reelvox` as a daemon for user live testing.
