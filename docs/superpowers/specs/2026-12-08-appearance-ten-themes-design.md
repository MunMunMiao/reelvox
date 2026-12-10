# Primitive-Driven Color System, Surface Unification & 10 Built-In Themes Design

- **Date**: 2026-12-08
- **Status**: Approved (Clean Breaking Design — Zero Compatibility Shims)
- **Scope**: `crates/rv-core`, `crates/rv-db`, `crates/rv-i18n`, `crates/rv-ui-kit`, `crates/rv-plugin-api`, `crates/plugins/*`, `crates/rv-ui`

---

## 1. Intent & Why

In the current desktop workspace, cards sitting at the exact same structural elevation on the window stage (`bg_canvas`) paint four competing background shades:
1. `DockGroupView` (`crates/rv-ui/src/dock/group_view.rs`) and `pane_shell` / `analyzer_header` (`crates/rv-plugin-api/src/{pane.rs,realtime.rs}`) use `bg_panel` (`#FAF9F7` warm off-white in Light, `#19191C` in Dark).
2. `ChatView` and its `chat-header` (`crates/plugins/chat/src/{lib.rs,header.rs}`) plus `library-card` (`crates/rv-ui/src/app.rs`) override their background with `bg` (`#FFFFFF` stark white in Light, `#141416` darker pit in Dark).
3. Real-time analyzers (`peak-meter`, `oscilloscope`, `spectrum`) default to `MeterPaletteChoice::Monochrome`, painting `#FAF9F7` in Light while `MeterPaletteChoice::Classic` paints `#FFFFFF` in Light and achromatic `#191919` in Dark inside `#19191C` cool-slate cards.
4. `ThemeTokens::{light, dark}` in `crates/rv-core/src/tokens.rs` are 70+ disconnected RGB literals with a temperature schism (warm stone Light backgrounds paired with cool blue-violet text and cool blue-violet Dark surfaces) and non-monotonic surface roles that forced 8 `if theme.is_dark` ad-hoc surface branches across `rv-ui-kit` and `rv-ui`.

This project redesigns Reelvox's color architecture from **primitive ramps → monotonic semantic surface elevation → 10 curated built-in themes**, unifies every stage card and default analyzer plot canvas onto one consistent card surface, and introduces a dedicated **Settings → Appearance (`外观`)** menu page.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
1. **Primitive-Driven Token Architecture (`rv-core`)**: Derive every `ThemeTokens` palette from structured neutral and accent primitive ramps (`NeutralRamp` + `AccentRamp` + shared semantic status ramps) with cohesive hue temperature across Light and Dark modes.
2. **Unified L0–L3 Surface Elevation**:
   - **L0 (`bg_canvas`)**: Window bento gutter recess.
   - **L0.5 (`bg_chrome`)**: Top titlebar, bottom player footer, dock/worklist tab strips, table headers.
   - **L1 (`bg` — `bg_panel` DELETED)**: Every stage/dock card — Library table card, AI Chat pane & sub-header, Cover Viewer, Lyrics, Properties, Transcode, Peak Meter, Oscilloscope, Spectrum, and Spectrogram card/empty state — plus default `meter_mono.bg` and `meter_classic.bg` (`#FFFFFF` in Light; unified `N900` card surface in Dark; `DarkScope` remains an explicit dark CRT scope). Removing `bg_panel` makes card-surface divergence a compile-time impossibility.
   - **L2 (`bg_subtle`, `surface_inset`, `surface_field`, `surface_sidebar`, `surface_button`)**: Monotonic semantic tokens eliminating the 8 ad-hoc `if theme.is_dark` surface branches in `rv-ui-kit` and `rv-ui`.
   - **L3 (`bg_elev`)**: Floating popovers, context menus, modals, AI composer card.
3. **10 Built-In Themes (`ColorThemeId`)**: Ship `StudioStone` (Scheme A, default) plus 9 distinct studio/editorial primitive themes (`20` Light/Dark `ThemeTokens` palettes total), every one passing the full WCAG AA `>= 4.5:1` contrast suite.
4. **Dedicated `Settings → Appearance` (`SettingsTab::Appearance`) Page**: Move the `System / Light / Dark` mode selector from `General` into a new `Appearance` (`外观`) sidebar tab under `Preferences`, paired with a 2-column interactive 10-theme visual picker grid, full keyboard accessibility, localized 10-locale copy, Settings search indexing, Command Center navigation, and SQLite persistence (`SettingsKey::ColorTheme`).

### Non-Goals
- User-authored custom JSON/CSS theme import or runtime color-wheel editors.
- Changing acoustic heatmap scientific colormaps (`Spek`, `Magma`, `Viridis`, `Inferno`, `DarkScope` stops in `tokens.rs`).
- SQLite schema migrations (`settings` is already a key-value JSON table).

### Anti-Goals
- **Hue-rotation clones**: Do not generate 9 themes by pasting different button colors onto identical cold-gray backgrounds; each theme pairs a matched neutral surface temperature with its accent ramp.
- **Re-introducing card mismatch**: No dock plugin or shell card may paint a body fill that diverges from its sibling L1 cards (except explicit dark media viewports such as active spectrogram heatmaps, `DarkScope` plots, and the always-dark standalone image viewer).

---

## 3. Constraints (`AGENTS.md` & Guardrails)

1. **Single Source of Truth (Rule 9)**: All colors live as pure Rust `const` data in `crates/rv-core/src/tokens.rs` (or `crates/rv-core/src/tokens/*.rs`). `crates/rv-ui-kit/src/theme.rs` remains the sole UI module permitted to convert `RgbaColor` into GPUI `Hsla` (`rgba_to_hsla`). Zero raw `rgb(`, `rgba(`, `hsla(`, `white()`, `black()` calls in UI crates outside `theme.rs`.
2. **UI Module Size & Focus Discipline (Rule 3 & §4.6)**: Every production UI `.rs` file stays `<= 1200` non-test lines; `.test_support()` precedes `.track_focus(&handle)` on every interactive theme card.
3. **GPUI Kit Layer-2 Reuse (Rule 5)**: Build the Appearance page with `SectionHeader`, `FieldRow`, `segmented_tabs_with_icons`, and accessible button/radio primitives without banned raw overlays or raw `Role::*` violations.
4. **10-Locale Completeness**: Every new `rv-i18n` message key must exist with non-empty localized translations across all 10 locales (`en-US`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`, `ja`, `ko`, `ar`, `es`, `fr`, `ru`) and pass RTL (`ar`) layout containment tests.
5. **Safety**: `#![forbid(unsafe_code)]`, `[lints] workspace = true`, zero production `.unwrap()` / `panic!()`.

---

## 4. Approaches Considered

1. **Approach 1 (Chosen) — Orthogonal `ColorThemeId` (10 Primitive Ramps) × `ThemePreference` (`System | Light | Dark`)**:
   - Keep `ThemePreference` (`system` / `light` / `dark`) untouched for OS dark-mode sync and native View menu toggles; add `ColorThemeId` (`10` variants, `#[default] StudioStone`) as an orthogonal persisted `SettingsKey::ColorTheme`.
   - Each `ColorThemeId` defines paired Light & Dark primitive ramps compiled into `const` tables, resolved via `ThemeTokens::for_palette(color_theme, preference, system_dark)`.
   - *Trade-off*: Cleanly preserves all existing `ThemePreference` wire contracts, native OS menu items, and `System` auto-switching across all 10 themes.
2. **Approach 2 (Rejected) — Collapse 20 Light/Dark themes into a flat `ThemePreference` enum**:
   - Breaks OS `System` auto-light/dark switching, breaks existing `ThemePreference` wire/DB tests, and clutters the native OS View menu.
3. **Approach 3 (Rejected) — Dynamic runtime OKLCH math derivation from a single seed hex**:
   - Cannot be `const fn` in `rv-core`, risks subtle WCAG AA failures on translucent overlays (`bg_sel`, `accent_soft`), and produces generic synthetic grays rather than hand-tuned studio palettes.

---

## 5. Detailed Design

### 5.1 Domain Identifiers & Persistence (`rv-core`, `rv-db`, `rv-app`)

1. **`ColorThemeId` (`crates/rv-core/src/ids.rs`)**:
   ```rust
   #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
   #[serde(rename_all = "kebab-case")]
   pub enum ColorThemeId {
       #[default]
       StudioStone,
       MineralSlate,
       GraphiteCobalt,
       VinylGold,
       PhosphorJade,
       NordicFjord,
       TokyoViolet,
       SakuraRose,
       KyotoMatcha,
       ObsidianMono,
   }
   ```
   Expose `pub const ALL: [Self; 10]` and `pub const fn as_str(self) -> &'static str` matching the kebab-case wire IDs:
   `studio-stone`, `mineral-slate`, `graphite-cobalt`, `vinyl-gold`, `phosphor-jade`, `nordic-fjord`, `tokyo-violet`, `sakura-rose`, `kyoto-matcha`, `obsidian-mono`.
2. **`SettingsKey::ColorTheme` & `AppSettings` (`crates/rv-core/src/{ids.rs,settings.rs}`)**:
   - Change `SettingsKey` to `#[serde(rename_all = "camelCase")]` and add `ColorTheme` (`SettingsKey::ALL` becomes `[Self; 8]`, wire key `"colorTheme"`, zero legacy aliases).
   - Add required `pub color_theme: ColorThemeId` to `AppSettings` (defaulting to `ColorThemeId::StudioStone` in `AppSettings::default()`, no `#[serde(default)]` shim) and `pub color_theme: Option<Option<ColorThemeId>>` to `SettingsPatch`.
3. **`rv-db` (`crates/rv-db/src/settings.rs`)**:
   - Persist and decode `SettingsKey::ColorTheme` (`"colorTheme"`) alongside `SettingsKey::Theme`.

### 5.2 Primitive Ramps & Semantic Surface Tokens (`crates/rv-core/src/tokens.rs` / `tokens/*.rs`)

Split color definitions cleanly under `crates/rv-core/src/tokens/` (re-exported identically from `rv_core::tokens` / `rv_core`):
- **`primitives.rs`**:
  - `LightNeutralPrimitives` (`N0` `#FFFFFF` card/elev, `N25` zebra row, `N50` chrome, `N100` subtle/button, `N150` canvas/hover, `N175` button hover, `N200` card_border/button active/tab_active_border, `N300` input_border/slider_thumb_border, `N400` switch_track, `N500` `fg_3`, `N600` `fg_2`, `N900` `fg`).
  - `DarkNeutralPrimitives` (`N950` canvas, `N925` sidebar/code, `N900` unified card/panel, `N875` zebra row, `N850` chrome/inset, `N800` subtle/field, `N775` elev/hover, `N750` button/tab_active, `N700` card_border/button hover, `N650` button active/border_strong, `N550` input_border, `N500` switch_track, `N400` `fg_3`, `N200` `fg_2`, `N25` `fg`).
  - `AccentPrimitives` (Light `accent`, `fill`, `fill_hover`, `fill_active`, alpha tints `sel_alpha`, `play_alpha`, `soft_alpha`, `selection_alpha`; Dark `accent`, `accent_fg`, `fill`, `fill_hover`, `fill_active`, alpha tints).
  - Shared `StatusPrimitives` (`emerald`, `amber`, `crimson`, `violet`, plus `classic_series` accents).
- **10 Verified Built-in Palettes (`palettes.rs`)**:

| `ColorThemeId` | Light `(canvas, chrome, card, fg, fg_3, accent, fill)` | Dark `(canvas, card, chrome, fg, fg_3, accent, fill)` |
| :--- | :--- | :--- |
| `StudioStone` *(Default)* | `#E5E2DA`, `#F4F2ED`, `#FFFFFF`, `#191816`, `#625F58`, `#B2441A`, `#C24D1F` | `#0B0B0A`, `#151413`, `#1C1B19`, `#F5F3EF`, `#9A968D`, `#F07E50`, `#C24D1F` |
| `MineralSlate` | `#E2E5EC`, `#F2F4F7`, `#FFFFFF`, `#12151C`, `#5A616F`, `#B2441A`, `#C24D1F` | `#090B0E`, `#13161B`, `#191D24`, `#F2F4F8`, `#959DAB`, `#F07E50`, `#C24D1F` |
| `GraphiteCobalt` | `#E5E5E5`, `#F3F3F3`, `#FFFFFF`, `#171717`, `#606060`, `#1B54C4`, `#1E5AD4` | `#0A0A0A`, `#141414`, `#1B1B1B`, `#F5F5F5`, `#9C9C9C`, `#78AAFF`, `#225ED8` |
| `VinylGold` | `#E6E1D6`, `#F5F2EB`, `#FFFFFF`, `#1B1814`, `#635D53`, `#855300`, `#915B00` | `#0D0B09`, `#171411`, `#1F1B17`, `#F6F3EC`, `#A39B8E`, `#F2B84B`, `#965E00` |
| `PhosphorJade` | `#DFE6E3`, `#F0F4F2`, `#FFFFFF`, `#121916`, `#586660`, `#0D694A`, `#0F7351` | `#080D0B`, `#111715`, `#17201D`, `#EFF6F3`, `#95A69F`, `#46D9A3`, `#117855` |
| `NordicFjord` | `#DFE6EE`, `#F0F4F8`, `#FFFFFF`, `#11171F`, `#576371`, `#0B637A`, `#0D6D86` | `#090D12`, `#121820`, `#18202A`, `#F0F5FA`, `#95A3B4`, `#58C7E3`, `#0E728C` |
| `TokyoViolet` | `#E4E3EE`, `#F3F2F8`, `#FFFFFF`, `#161420`, `#5E5B70`, `#6133C4`, `#6B38D6` | `#0B0A10`, `#15131D`, `#1C1A27`, `#F3F2FA`, `#9E9AB2`, `#B79CFF`, `#6B38D6` |
| `SakuraRose` | `#EAE2E4`, `#F6F1F3`, `#FFFFFF`, `#1C1417`, `#685A5E`, `#A82552`, `#B8295A` | `#0E0A0C`, `#181315`, `#211A1D`, `#F8F2F4`, `#A7979D`, `#F783AC`, `#B8295A` |
| `KyotoMatcha` | `#E3E5DC`, `#F2F4EE`, `#FFFFFF`, `#161813`, `#5E6357`, `#39661B`, `#40721E` | `#0B0C09`, `#141612`, `#1B1E18`, `#F3F5EF`, `#9CA394`, `#96D96A`, `#40721E` |
| `ObsidianMono` | `#E4E4E7`, `#F4F4F5`, `#FFFFFF`, `#141417`, `#5E5E67`, `#27272A`, `#18181B` | `#09090B`, `#131316`, `#1A1A1E`, `#F4F4F6`, `#9E9EA8`, `#E4E4E7`, `#52525B` |

- **Semantic Token Unification & New Monotonic Surface Fields (Zero Legacy Shims)**:
  - **Delete `bg_panel`** from `ThemeTokens` and `MonoTheme`; `bg` is the sole L1 Card token (`#FFFFFF` in Light, `N900` in Dark) across every theme. Migrate all 16 `bg_panel` references across `rv-plugin-api`, `rv-ui`, and `crates/plugins/*` directly to `bg`.
  - `meter_mono.bg` and `meter_classic.bg` both resolve to `bg` so Peak Meter, Oscilloscope, and Spectrum canvases sit flush and pure white in Light mode and unified `N900` in Dark mode (`meter_dark_scope.bg` stays `VIEWER_BACKDROP`).
  - Add 3 monotonic semantic surface fields to `ThemeTokens` & `MonoTheme` to eliminate all `if theme.is_dark` UI background branches:
    - `surface_field`: Light `N0` (`#FFFFFF`), Dark `N800` (`bg_subtle`) — used by `MonoInput` / `MonoTextarea`, `top_titlebar` search trigger, `transcode` unselected preset cards, and `Settings` locale `Select` trigger.
    - `surface_inset`: Light `N25` (`bg_row_alt`), Dark `N850` (`bg_chrome`) — used by `Panel` inset cards.
    - `surface_sidebar`: Light `N50` (`bg_chrome`), Dark `N925` — used by `SettingsDialogView` sidebar while `SettingsDialogView` content & header use `bg` (`N0` Light / `N900` Dark), and `MonoSegmentedTabs` track uses `bg_chrome` (`N50` Light / `N850` Dark) in both modes.
  - Store `pub color_theme: ColorThemeId` directly on `ThemeTokens`.
  - Canonical constructors on `ThemeTokens` (no `light_for` / `dark_for` duplicate shims):
    - `ThemeTokens::light(color_theme: ColorThemeId) -> Self`
    - `ThemeTokens::dark(color_theme: ColorThemeId) -> Self`
    - `ThemeTokens::for_theme(color_theme: ColorThemeId, pref: ThemePreference, system_dark: bool) -> Self`
    - `ThemeTokens::spectrogram_overlay(&self, light_plot: bool) -> SpectrogramOverlayTokens` resolves `Self::light(self.color_theme)` / `Self::dark(self.color_theme)`.

### 5.3 GPUI Theme Projection & Surface Cleanup (`rv-ui-kit`, `rv-plugin-api`, `crates/plugins/*`, `rv-ui`)

1. **`MonoTheme` (`crates/rv-ui-kit/src/theme.rs`) — Single Canonical Signature**:
   - Store `pub color_theme: ColorThemeId` alongside `pub is_dark: bool`; remove `bg_panel`.
   - Replace 2-arg `MonoTheme::resolve` and 4-arg `apply_theme_to_gpui` directly with:
     - `MonoTheme::resolve(color_theme: ColorThemeId, pref: ThemePreference, system_dark: bool) -> Self`
     - `apply_theme_to_gpui(color_theme: ColorThemeId, pref: ThemePreference, locale: Locale, system_dark: bool, cx: &mut App)`
     All call sites (including `main.rs`, `WorkbenchState`, `playground.rs`, `test_support.rs`, and component/plugin unit tests) pass `ColorThemeId` explicitly.
   - Update `MonoTheme::spectrogram_overlay(&self, light_plot)` to use `self.color_theme`.
2. **Surface Cleanup**:
   - Migrate all `theme.bg_panel` reads in `rv-plugin-api/src/{pane.rs,realtime.rs}`, `rv-ui/src/dock/{group_view.rs,popout_window_view.rs}`, `rv-ui/examples/playground.rs`, and `crates/plugins/{chat,cover-viewer,oscilloscope,peak-meter,spectrogram,spectrum}` to `theme.bg`.
   - Replace all `if theme.is_dark` background branches in `crates/rv-ui-kit/src/components/{panel.rs,input.rs,segmented_tabs.rs}`, `crates/plugins/transcode/src/view.rs`, and `crates/rv-ui/src/{layout/top_titlebar.rs,settings/mod.rs,settings/sidebar.rs,settings/header.rs,settings/general.rs}` with `theme.surface_inset`, `theme.surface_field`, `theme.surface_sidebar`, `theme.bg_chrome`, and `theme.bg`.

### 5.4 `Settings → Appearance` (`外观`) Menu & Picker (`crates/rv-ui/src/settings/appearance.rs`)

1. **`SettingsTab::Appearance`**:
   - Add `Appearance` variant to `crate::state::SettingsTab` (`TABS` becomes `[SettingsTab::General, SettingsTab::Appearance, SettingsTab::Playback, SettingsTab::About]`, sidebar icons `[IconName::Settings, IconName::Palette, IconName::Volume2, IconName::Info]`, fallback to `IconName::Sun` if `IconName::Palette` is not in `gpui_kit::assets::IconName`).
   - Tab ID: `"settings-tab-appearance"`, section key: `"settings.section.appearance"`.
   - Move the `ThemePreference` (`System | Light | Dark`) `FieldRow` (`id = "theme"`, control `"settings-theme-options"`, option IDs `"settings-theme-{system,light,dark}"`) from `general.rs` into `appearance.rs` so `General` starts cleanly with Language, Startup, Columns, and Library Roots.
2. **10-Theme Visual Picker Grid**:
   - Below the Appearance Mode row, render `SectionHeader` `"settings-appearance-themes"` (`"settings.appearance.themesGroup"`) and a responsive 2-column `gpui_kit::base::radio::RadioGroup` grid (`1` column when dialog width `< 640px`, `2` columns at standard widths, RTL column mirroring matching `crates/plugins/transcode/src/view.rs`) with ID `"settings-color-theme-grid"`.
   - Each of the 10 themes renders an interactive `gpui_kit::base::radio::Radio` card `"settings-color-theme-{id}"` (`.checked(selected)`, native `RadioGroup` arrow-key focus/selection navigation and `Role::RadioButton` semantics without raw `.role(..)` calls that would trip Rule 5):
     - **Mini Live Workbench Swatch**: pure GPUI divs painted directly from `MonoTheme::resolve_with_palette(candidate_id, active_mode, system_dark)` showing `bg_canvas`, top `bg_chrome` bar with accent dot, two `bg_panel` mini cards, and `accent_fill` pill — so users preview each theme in the currently active Light or Dark mode!
     - **Localized Title + Default Badge** (`studio-stone` shows subtle `"默认"` / `"Default"` tag) + **Localized Subtitle** + **Selected Check Indicator**.
   - Selecting a card calls `WorkbenchState::set_color_theme(id, cx)`, immediately updating `WorkbenchState::reapply_appearance`, GPUI global `Theme`, all dock plugins (`plugin_services.appearance`), and persisting `SettingsPatch { color_theme: Some(Some(id)), .. }` asynchronously.
3. **Search, Command Center & Playground**:
   - `crates/rv-ui/src/settings/search_index.rs`: move `"theme"` entry to `SettingsTab::Appearance`, add `"appearance"` section entry, and add search entries for `"color-theme"` / all 10 theme localized names & English IDs targeting `SettingsTab::Appearance`.
   - `crates/rv-ui/src/layout/command_center.rs`: add `"shell.command.settingsAppearance"` opening `EntryKind::Settings(SettingsTab::Appearance)`.
   - `crates/rv-ui/examples/playground.rs`: support `--tab appearance` in the `settings` playground scene.

### 5.5 Localization (`messages/parts/{settings,shell}.*.json`)

Add complete, natural translations across all 10 locale part files (`en-US`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`, `ja`, `ko`, `ar`, `es`, `fr`, `ru`) for:
- `settings.section.appearance`, `settings.appearance.description`, `shell.command.settingsAppearance`
- `settings.appearance.modeGroup`, `settings.appearance.themesGroup`, `settings.appearance.themesHint`, `settings.appearance.defaultBadge`
- `settings.theme.{studio-stone,mineral-slate,graphite-cobalt,vinyl-gold,phosphor-jade,nordic-fjord,tokyo-violet,sakura-rose,kyoto-matcha,obsidian-mono}.{name,desc}` (20 keys for the 10 themes' names and one-line descriptions).

---

## 6. Verification & What Is Left to the Builder

- **Builder Latitude**:
  - Exact submodule split inside `crates/rv-core/src/tokens/` (`mod.rs`, `primitives.rs`, `palettes.rs`) as long as every public symbol currently exported by `rv_core::tokens` and `rv_core` remains backwards-compatible.
  - Choosing the closest available `gpui_kit::assets::IconName` for `SettingsTab::Appearance` (e.g. `Palette`, `SwatchBook`, `Sun`, or `Sparkles` depending on `gpui-kit` `0.11.0`'s enum variants).
- **Mandatory Test Updates & New Coverage**:
  - `crates/rv-core`: Run the full `wcag_aa_contrast_holds_for_both_themes` suite across **all 10 `ColorThemeId::ALL` × `[Light, Dark]` (20 palettes)**, plus unit tests for `ColorThemeId` serde round-trips and `bg == bg_panel == meter_mono.bg == meter_classic.bg` surface equality.
  - `crates/rv-db` & `crates/rv-app`: `SettingsKey::ColorTheme` persistence, patch, reset-to-`StudioStone`, and legacy DB default fallback tests.
  - `crates/rv-i18n`: 10-locale catalog parity test.
  - `crates/rv-ui-kit`: Update exact-hex assertions in `theme.rs` from the retired hex literals to `StudioStone` primitives, and add a 10-theme `apply_theme_with_palette_to_gpui` synchronization test.
  - `crates/rv-ui` & `rendering.rs`: Update `SettingsTab` navigation sequence tests (`General → Appearance → Playback → About` in `settings/tests.rs`, `tests/plugins/chat.rs`, `tests/plugins/chat_settings.rs`, and `tests/rendering.rs`), add UI tests clicking through all 10 theme cards in `SettingsTab::Appearance` (verifying immediate `MonoTheme` + painted quad updates, persistence, search jump, and `en-US`/`zh-Hans`/`ar` RTL layout containment), and verify offscreen Metal GPU `rendering` tests pass.
