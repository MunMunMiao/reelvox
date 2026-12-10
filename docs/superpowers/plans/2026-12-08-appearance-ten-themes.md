# Primitive Color System, Unified Card Surfaces & 10 Built-In Themes Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rebuild Reelvox's color tokens from primitive ramps with 10 built-in Light/Dark themes, delete `bg_panel` and all `if theme.is_dark` surface hacks so every stage card and analyzer canvas shares one unified surface, and add a dedicated `Settings → Appearance` (`外观`) page.

**Architecture:** `rv-core` owns `ColorThemeId` (`10` variants, default `StudioStone`), `SettingsKey::ColorTheme`, and compile-time `const` primitive ramps projecting 20 WCAG-AA-verified `ThemeTokens` palettes with a single L1 card token (`bg`) and monotonic semantic fields (`surface_field`, `surface_inset`, `surface_sidebar`). `rv-db` persists `"colorTheme"`, `rv-ui-kit` projects `MonoTheme::resolve(color_theme, preference, system_dark)` with zero legacy compatibility shims, and `rv-ui` mounts `SettingsTab::Appearance` with a 2-column `gpui_kit::base::radio::RadioGroup` visual theme picker.

**Tech Stack:** Rust 2024 (`#![forbid(unsafe_code)]`), `gpui-kit` `0.11.0`, `rusqlite` `0.43.0`, `serde` / `serde_json`, `rv-i18n` 10-locale compile-time catalogs.

**Spec:** `docs/superpowers/specs/2026-12-08-appearance-ten-themes-design.md`

## Global Constraints

- Zero backwards-compatibility shims: delete `bg_panel`, delete 2-arg `MonoTheme::resolve` / 4-arg `apply_theme_to_gpui`, do not add `#[serde(default)]` or `#[serde(alias = ...)]` shims on `AppSettings.color_theme` or `SettingsKey::ColorTheme`.
- Rule 9 (`xtask/src/rules/design_tokens.rs`): all color channels live in `crates/rv-core/src/tokens/`; only `crates/rv-ui-kit/src/theme.rs` may convert `RgbaColor` to GPUI `Hsla`; zero raw `rgb(`, `rgba(`, `hsla(`, `white()`, `black()` elsewhere in UI crates.
- Rule 5 (`xtask/src/rules/component.rs`): use `gpui_kit::base::radio::{RadioGroup, Radio}` for the 10-theme picker (zero raw `.role(Role::RadioGroup | Role::RadioButton)` calls).
- Rule 3 (`xtask/src/rules/ui_drift.rs`): every production UI `.rs` file stays `<= 1200` non-test lines; `.test_support()` precedes `.track_focus(&handle)`.
- Prefix all non-interactive Cargo commands with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`.
- Do NOT run `git commit`, `git reset`, `git checkout`, or `git stash`.

## Review Focus

1. **`ThemePreference::System` OS dark-mode toggle with non-default `ColorThemeId`**: flipping `system_dark` while `ColorThemeId::NordicFjord` + `ThemePreference::System` are active must switch between `NordicFjord` Dark and `NordicFjord` Light without reverting to `StudioStone`.
2. **Live plugin & spectrogram overlay repaint on `set_color_theme`**: changing `ColorThemeId` while dock panes are mounted must notify `plugin_services.appearance` and resolve `MonoTheme::spectrogram_overlay` with `self.color_theme` rather than `StudioStone`.
3. **Narrow dialog (`< 640px`) and Arabic RTL (`ar`) layout of 10 theme cards**: `settings-color-theme-grid` must collapse to 1 column below `640px`, mirror column order in RTL, and pass `assert_subtree_contained` / `assert_no_unexpected_text_overlap`.
4. **`SettingsKey::ALL` reset after picking a non-default theme**: `reset(SettingsKey::ALL.to_vec())` must restore `color_theme == ColorThemeId::StudioStone` and report `SettingsKey::ColorTheme` in `changed_keys`.
5. **Cold boot with persisted `color_theme`**: booting `WorkbenchState` / `main.rs` from a DB where `colorTheme = "phosphor-jade"` must apply `PhosphorJade` to both `state.mono_theme()` and global `cx.theme()` immediately on boot.

---

### Task 1: Tier 0 & Tier 1 — `ColorThemeId`, 10 Primitive Palettes, `SettingsKey::ColorTheme` & 10-Locale Catalogs (`rv-core`, `rv-db`, `rv-app`, `rv-i18n`)

**Files:**
- Modify: `crates/rv-core/src/ids.rs`
- Modify: `crates/rv-core/src/settings.rs`
- Modify: `crates/rv-core/src/lib.rs`
- Create: `crates/rv-core/src/tokens/mod.rs`
- Create: `crates/rv-core/src/tokens/primitives.rs`
- Create: `crates/rv-core/src/tokens/palettes.rs`
- Delete: `crates/rv-core/src/tokens.rs` (replaced by `crates/rv-core/src/tokens/mod.rs`)
- Modify: `crates/rv-db/src/settings.rs`
- Modify: `crates/rv-db/src/tests.rs`
- Modify: `crates/rv-app/src/tests/settings.rs`
- Modify: `messages/parts/settings.{en-US,zh-Hans,zh-Hant-HK,zh-Hant-TW,ja,ko,ar,es,fr,ru}.json`
- Modify: `messages/parts/shell.{en-US,zh-Hans,zh-Hant-HK,zh-Hant-TW,ja,ko,ar,es,fr,ru}.json`

**Interfaces:**
- Produces in `rv_core`:
  - `pub enum ColorThemeId { StudioStone, MineralSlate, GraphiteCobalt, VinylGold, PhosphorJade, NordicFjord, TokyoViolet, SakuraRose, KyotoMatcha, ObsidianMono }` (`#[derive(Default)]` on `StudioStone`, `#[serde(rename_all = "kebab-case")]`, `pub const ALL: [Self; 10]`, `pub const fn as_str(self) -> &'static str`, `Display`).
  - `SettingsKey::ColorTheme` (`#[serde(rename_all = "camelCase")]` on `SettingsKey`, `SettingsKey::ALL: [Self; 8]`).
  - `AppSettings { pub locale: Locale, pub theme: ThemePreference, pub color_theme: ColorThemeId, ... }` and `SettingsPatch { pub color_theme: Option<Option<ColorThemeId>>, ... }`.
  - `ThemeTokens` with `bg_panel` removed, `pub color_theme: ColorThemeId`, `pub surface_field: RgbaColor`, `pub surface_inset: RgbaColor`, `pub surface_sidebar: RgbaColor`, and `pub const fn light(color_theme: ColorThemeId) -> Self`, `pub const fn dark(color_theme: ColorThemeId) -> Self`, `pub const fn for_theme(color_theme: ColorThemeId, preference: ThemePreference, system_dark: bool) -> Self`, `pub fn spectrogram_overlay(&self, light_plot: bool) -> SpectrogramOverlayTokens`.

- [ ] **Step 1: Write failing unit tests in `rv-core`, `rv-db`, `rv-app`, and `rv-i18n`**
  - In `crates/rv-core/src/tokens/mod.rs` (`#[cfg(test)]`):
    - `wcag_aa_contrast_holds_for_all_ten_themes_in_light_and_dark`: iterate `for color_theme in ColorThemeId::ALL` and `[("light", ThemeTokens::light(color_theme)), ("dark", ThemeTokens::dark(color_theme))]`, running every contrast assertion (text `fg`/`fg_2`/`fg_3` >= `4.5:1` across `bg`, `bg_chrome`, `bg_elev`, `surface_button`, `surface_field`, `surface_inset`, `surface_sidebar`, `tab_active_bg`, `tab_hover_bg`; `accent`, `ok`, `warn`, `err`, `cue` >= `4.5:1`; button fills >= `4.5:1`; translucent overlays on `bg_chrome` >= `4.5:1`; `switch_track` >= `3.0`/`2.5`; light `bg_sel` vs `bg_row_alt` diff >= `20.0`).
    - `card_and_default_meter_surfaces_are_unified_for_all_themes`: assert `tokens.bg == tokens.meter_mono.bg && tokens.bg == tokens.meter_classic.bg` across all 20 palettes, and `ThemeTokens::light(theme).bg == RgbaColor::rgb(0xff, 0xff, 0xff)`.
    - `for_theme_preserves_color_theme_across_system_dark_flips`: assert `ThemeTokens::for_theme(ColorThemeId::NordicFjord, ThemePreference::System, true) == ThemeTokens::dark(ColorThemeId::NordicFjord)` and `false` -> `light(ColorThemeId::NordicFjord)`.
    - `spectrogram_overlay_uses_active_color_theme_accent`: assert `ThemeTokens::dark(ColorThemeId::GraphiteCobalt).spectrogram_overlay(false).playhead == ThemeTokens::dark(ColorThemeId::GraphiteCobalt).accent`.
  - In `crates/rv-db/src/tests.rs` & `crates/rv-app/src/tests/settings.rs`:
    - Test `SettingsPatch { color_theme: Some(Some(ColorThemeId::PhosphorJade)), .. }` persists `"colorTheme"`, emits `SettingsKey::ColorTheme`, survives reload, and resets back to `ColorThemeId::StudioStone` on `SettingsKey::ALL` reset.

- [ ] **Step 2: Implement `ColorThemeId`, `SettingsKey::ColorTheme`, primitive ramps, 10 palettes, DB persistence, and 10-locale message keys**
  - Implement `primitives.rs` and `palettes.rs` using the exact verified hex tables from Spec §5.2 (`StudioStone`, `MineralSlate`, `GraphiteCobalt`, `VinylGold`, `PhosphorJade`, `NordicFjord`, `TokyoViolet`, `SakuraRose`, `KyotoMatcha`, `ObsidianMono`).
  - Wire `SettingsKey::ColorTheme` (`"colorTheme"`) in `crates/rv-db/src/settings.rs` (`persist`, `reset`, `read_all`, `settings_key_name`).
  - Add all Appearance & 10-theme localization keys across all 10 `messages/parts/settings.<locale>.json` and `messages/parts/shell.<locale>.json` files.

- [ ] **Step 3: Verify Tier 0–3 crates pass tests and clippy**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core -p rv-i18n -p rv-db -p rv-app`
  - Expected: PASS (`0` failures across all 20 palettes, DB settings round-trips, and 10-locale parity).

---

### Task 2: Tier 4–6 — `MonoTheme` Canonical 3-Arg Projection, `bg_panel` Deletion & Plugin/Kit Surface Cleanup (`rv-ui-kit`, `rv-plugin-api`, `crates/plugins/*`)

**Files:**
- Modify: `crates/rv-ui-kit/src/theme.rs`
- Modify: `crates/rv-ui-kit/src/components/panel.rs`
- Modify: `crates/rv-ui-kit/src/components/input.rs`
- Modify: `crates/rv-ui-kit/src/components/segmented_tabs.rs`
- Modify: `crates/rv-ui-kit/src/components/*.rs` (update `MonoTheme::resolve` / `apply_theme_to_gpui` test call sites to pass `ColorThemeId::StudioStone`)
- Modify: `crates/rv-plugin-api/src/pane.rs`
- Modify: `crates/rv-plugin-api/src/realtime.rs`
- Modify: `crates/plugins/chat/src/write_receipt.rs`
- Modify: `crates/plugins/cover-viewer/src/view.rs`
- Modify: `crates/plugins/lyrics/src/viewer.rs`
- Modify: `crates/plugins/oscilloscope/src/view.rs`
- Modify: `crates/plugins/peak-meter/src/view.rs`
- Modify: `crates/plugins/spectrogram/src/render.rs`
- Modify: `crates/plugins/spectrogram/src/view/render_view.rs`
- Modify: `crates/plugins/spectrum/src/view.rs`
- Modify: `crates/plugins/transcode/src/view.rs`

**Interfaces:**
- Consumes from Task 1: `ColorThemeId`, `ThemeTokens::{light, dark, for_theme}`, `surface_field`, `surface_inset`, `surface_sidebar`.
- Produces in `rv_ui_kit::theme`:
  - `MonoTheme` (with `pub color_theme: ColorThemeId`, `pub surface_field: Hsla`, `pub surface_inset: Hsla`, `pub surface_sidebar: Hsla`, and `bg_panel` deleted).
  - `MonoTheme::resolve(color_theme: ColorThemeId, preference: ThemePreference, system_dark: bool) -> Self`
  - `apply_theme_to_gpui(color_theme: ColorThemeId, preference: ThemePreference, locale: Locale, system_dark: bool, cx: &mut App)`

- [ ] **Step 1: Update `MonoTheme` and `apply_theme_to_gpui` in `crates/rv-ui-kit/src/theme.rs` + write 10-theme GPUI sync tests**
  - Remove `bg_panel`; project `color_theme`, `surface_field`, `surface_inset`, `surface_sidebar`.
  - Update `paint_theme_colors` (`colors.accordion = mono.bg; colors.group_box = mono.bg;`).
  - Update `theme.rs` unit tests to assert `StudioStone` token projection and loop `gpui_theme_colours_match_semantic_tokens` over `ColorThemeId::ALL` × `[ThemePreference::Light, ThemePreference::Dark]`.

- [ ] **Step 2: Eliminate `if theme.is_dark` in `rv-ui-kit` components and `bg_panel` across `rv-plugin-api` & all plugins**
  - `panel.rs`: `.bg(theme.surface_inset)`.
  - `input.rs`: `fn field_fill(theme: &MonoTheme) -> Hsla { theme.surface_field }`.
  - `segmented_tabs.rs`: `.bg(theme.bg_chrome)`.
  - `transcode/src/view.rs`: replace unselected preset card `if theme.is_dark { theme.bg } else { theme.bg_elev }` with `theme.surface_field`.
  - Replace all `theme.bg_panel` reads in `rv-plugin-api` and `crates/plugins/*` with `theme.bg`, and pass `ColorThemeId::StudioStone` in `rv-ui-kit` / plugin unit test `MonoTheme::resolve` / `apply_theme_to_gpui` call sites.

- [ ] **Step 3: Verify Tier 4–6 crates compile and pass tests**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui-kit -p rv-plugin-api -p rv-plugin-chat -p rv-plugin-cover-viewer -p rv-plugin-lyrics -p rv-plugin-oscilloscope -p rv-plugin-peak-meter -p rv-plugin-properties -p rv-plugin-spectrogram -p rv-plugin-spectrum -p rv-plugin-transcode`
  - Expected: PASS.

---

### Task 3: Tier 7 — `WorkbenchState::set_color_theme`, `SettingsTab::Appearance` 10-Theme Picker, Shell Surface Unification & Full UI/GPU Verification (`rv-ui`)

**Files:**
- Modify: `crates/rv-ui/src/main.rs`
- Modify: `crates/rv-ui/src/state.rs`
- Modify: `crates/rv-ui/src/state/preferences.rs`
- Modify: `crates/rv-ui/src/state/events.rs`
- Modify: `crates/rv-ui/src/dock/group_view.rs`
- Modify: `crates/rv-ui/src/dock/popout_window_view.rs`
- Modify: `crates/rv-ui/src/layout/top_titlebar.rs`
- Modify: `crates/rv-ui/src/layout/command_center.rs`
- Create: `crates/rv-ui/src/settings/appearance.rs`
- Modify: `crates/rv-ui/src/settings/mod.rs`
- Modify: `crates/rv-ui/src/settings/general.rs`
- Modify: `crates/rv-ui/src/settings/sidebar.rs`
- Modify: `crates/rv-ui/src/settings/header.rs`
- Modify: `crates/rv-ui/src/settings/search_index.rs`
- Modify: `crates/rv-ui/src/test_support.rs`
- Modify: `crates/rv-ui/examples/playground.rs`
- Modify: `crates/rv-ui/src/settings/tests.rs`
- Modify: `crates/rv-ui/src/library/tests.rs`
- Modify: `crates/rv-ui/src/tests.rs`
- Modify: `crates/rv-ui/tests/plugins/chat.rs`
- Modify: `crates/rv-ui/tests/plugins/chat_settings.rs`
- Modify: `crates/rv-ui/tests/rendering.rs`

**Interfaces:**
- Consumes from Tasks 1–2: `ColorThemeId`, `SettingsPatch.color_theme`, `MonoTheme::resolve(color_theme, pref, system_dark)`, `apply_theme_to_gpui(color_theme, pref, locale, system_dark, cx)`, `surface_field`, `surface_sidebar`.
- Produces in `rv_ui`:
  - `SettingsTab::Appearance` (in `TABS = [General, Appearance, Playback, About]`, tab ID `"settings-tab-appearance"`, icon `IconName::Sun`).
  - `WorkbenchState::color_theme(&self) -> ColorThemeId` and `WorkbenchState::set_color_theme(&mut self, color_theme: ColorThemeId, cx: &mut Context<Self>)`.
  - `crates/rv-ui/src/settings/appearance.rs` with `"settings-theme-options"` (`System | Light | Dark`) and `"settings-color-theme-grid"` (`RadioGroup` containing 10 `Radio` cards `"settings-color-theme-{id}"`).

- [ ] **Step 1: Wire `ColorThemeId` through `WorkbenchState`, `main.rs`, `test_support.rs`, and `playground.rs`, and clean up shell surfaces**
  - Update `WorkbenchState::applied_appearance` to `Option<(ColorThemeId, ThemePreference, rv_core::Locale, bool)>`; update `reapply_appearance`, `tokens()`, `main.rs` boot `apply_theme_to_gpui`, and `test_support.rs`.
  - Add `pub fn color_theme(&self) -> ColorThemeId` and `pub fn set_color_theme(&mut self, color_theme: ColorThemeId, cx: &mut Context<Self>)` on `WorkbenchState`.
  - Replace `bg_panel` with `bg` in `dock/{group_view.rs,popout_window_view.rs}` and `playground.rs`.
  - Replace `if theme.is_dark` in `top_titlebar.rs` and `settings/general.rs` (`locale_body`) with `theme.surface_field`; in `settings/sidebar.rs` with `theme.surface_sidebar`; in `settings/header.rs` and `settings/mod.rs` (`content_bg`) with `theme.bg`.

- [ ] **Step 2: Build `crates/rv-ui/src/settings/appearance.rs` and wire `SettingsTab::Appearance`, Settings search, Command Center, and Playground**
  - Add `SettingsTab::Appearance` between `General` and `Playback` (`TABS: [SettingsTab; 4]`, `sidebar.rs` icons `[IconName::Settings, IconName::Sun, IconName::Volume2, IconName::Info]`, `section_key` -> `"settings.section.appearance"`, `tab_id` -> `"settings-tab-appearance"`).
  - Move the `ThemePreference` `FieldRow` (`"theme"`, `"settings-theme-options"`) from `general.rs` into `appearance.rs`.
  - Render `"settings-appearance-themes"` `SectionHeader` and `"settings-color-theme-grid"` (`gpui_kit::base::radio::RadioGroup`, 2 columns when dialog width `>= 640.`, 1 column below `640.`, RTL `col_start` mirroring). Each card `"settings-color-theme-{id}"` renders a miniature live workbench swatch painted using `MonoTheme::resolve(candidate, settings_theme, system_dark)` (`bg_canvas` frame, `bg_chrome` top strip with `accent_fill` dot, two `bg` cards, `accent_fill` badge), localized theme name (+ `StatusBadge` `"settings.appearance.defaultBadge"` on `StudioStone`), localized description, and selection indicator; `.on_change` invokes `state.set_color_theme(candidate, cx)`.
  - Update `search_index.rs` (moving `"theme"` to `SettingsTab::Appearance` and indexing `"appearance"` + all 10 `ColorThemeId::ALL` entries with item IDs `"color-theme-{id}"` and `reveal_row` support), `command_center.rs` (`"shell.command.settingsAppearance"` -> `EntryKind::Settings(SettingsTab::Appearance)`), and `playground.rs` (`--tab appearance` and `--color-theme <id>`).

- [ ] **Step 3: Update existing `SettingsTab` tests and add 10-theme Appearance UI & Metal GPU rendering tests**
  - Update tab order expectations (`General -> Appearance -> Playback -> About`) and moved `"settings-theme-*"` tab opens in `crates/rv-ui/src/settings/tests.rs` (including lines `299`, `1462-1505`), `crates/rv-ui/tests/plugins/chat.rs:8474`, `crates/rv-ui/tests/plugins/chat_settings.rs` (`45-47`, `256-260`, `880-905`, `3272-3285`), and `crates/rv-ui/tests/rendering.rs:1750-1775`.
  - Add UI tests in `crates/rv-ui/src/settings/tests.rs`:
    1. `appearance_tab_switches_all_ten_color_themes_and_persists`: open `SettingsTab::Appearance`, click each `"settings-color-theme-{id}"`, assert `state.read(cx).color_theme() == id`, `state.read(cx).mono_theme().color_theme == id`, `cx.theme().colors.primary == state.read(cx).mono_theme().accent_fill`, and persisted `app.get_settings().color_theme == id`.
    2. `cold_boot_applies_persisted_color_theme_and_system_dark_flip_preserves_it`: seed `ColorThemeId::PhosphorJade` + `ThemePreference::System`, boot `WorkbenchState`, assert `PhosphorJade` Light tokens on frame 1, call `set_system_dark(true, cx)`, assert `PhosphorJade` Dark tokens.
    3. `appearance_tab_search_and_rtl_narrow_layout_containment`: search by localized theme name (e.g. `"黑胶"` / `"Nordic"`), press Enter, assert `SettingsTab::Appearance` opens and highlights the theme row; audit `"settings-dialog"` across `EnUs`, `ZhHans`, and `Ar` at both `920x640` and narrow `560x640` with `assert_subtree_contained` and `assert_no_unexpected_text_overlap`.
    4. `all_stage_cards_and_default_analyzers_paint_unified_bg_surface`: assert `library-card`, `DockGroupView`, `ChatView`, and default `MeterPalette` paint identical `theme.bg` in both Light and Dark modes.

- [ ] **Step 4: Run full repository guardrails, workspace nextest, plugin UI tests, and Metal GPU rendering tests**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 bash scripts/guardrails.sh --lint`
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run --workspace --profile ci -E 'not binary(=rendering)'`
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run --locked -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'`
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test rendering`
  - Expected: ALL PASS with zero warnings and zero guardrail violations.
