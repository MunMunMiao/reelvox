# Reelvox Brand Identity & UI Redesign Specification

**Date:** 2026-12-06  
**Status:** Builder-checked, ready for user approval  
**Scope:** Brand icon assets, icon asset source, semantic design tokens, Layer-2 GPUI Kit wrappers, main desktop shell (`rv-ui`), and built-in plugin visual/layout polish (`crates/plugins/*`, `crates/rv-plugin-api`).  
**Self-Contained Spec:** All approved brand SVG geometry, exact Dark/Light WCAG 2.1 tokens, 3-layer boundaries, and layout contracts are inlined directly below.

---

## 1. Intent, Audit Findings & Scope

### Why This Redesign Exists

An offscreen Metal Retina audit of the live pure-Rust GPUI workbench (`playground --snap` across 7 scenes: `shell-dark`, `shell-light`, `settings`, `track-properties`, `ai-chat`, `realtime-analyzers`, `lyrics`) and `resources/icons/icon.png` surfaced concrete visual, ergonomic, and consistency defects:

1. **Brand & Iconography**: The existing app icon is a generic monochrome placeholder; transport controls use thin outline Lucide icons alongside thicker chrome icons, and `round_stop` in Chat renders a raw `div()` square instead of an icon component.
2. **Surface Flatness & Contrast**: The legacy Monochrome Pro palette uses pure neutral greys (`#191919`/`#1f1f1f`/`#232323` dark, `#f5f5f5`/`#f8f8f8` light) with weak depth separation, muted text (`fg_3`) dipping near WCAG borders on elevated controls, and zero brand warmth.
3. **Shell Geometry Seam**: `TopTitlebar` (40 px) currently lives inside `#center-column` between the left and right docks, creating a 6 px vertical seam against 34 px dock headers and forcing `DockZoneView`/`DockGroupView` to manage macOS traffic-light insets and `drag-spacer` hacks.
4. **Tab Bar Inconsistencies**:
   - `strip_tab` switches `FontWeight::NORMAL` → `FontWeight::MEDIUM` when selected, making active tab labels visibly swell and jitter.
   - `ProjectTabsBar` paints on `theme.bg` while `DockGroupView` paints on `theme.bg_chrome`; inactive worklist tabs lack clear hover elevation.
   - `DockGroupView` tab close buttons (`×`) sit in normal flex flow, reserving permanent dead space on inactive tabs or shifting layout, and dock tab strips lack wheel remapping, drag-panning, and soft edge fades when overflowing.
   - Right-clicking empty space on a Dock Tab Strip cannot open built-in plugins.
5. **Track Table**: `AppSettings::default().library.auto_size_columns` is `false`, leaving ~35% empty void on the right of standard 1440 px viewports; `Title` renders in `theme.fg` while `Artist`/`Album`/`Duration` render in `theme.fg_2`, creating an unintended color discrepancy across normal row columns.
6. **Transport Footer**: The left zone is cluttered with a redundant `#player-locate` button (clicking `#footer-title` already locates the track) and `#footer-audio-info` codec text; seek/volume sliders lack tactile hover thickening and crisp thumb feedback.
7. **Plugin Layout Polish**: `properties` stacks short numeric fields (`Year`, `Track`, `Disc`, `BPM`) at full grid width; `transcode` bottom preset cards risk tight vertical clipping; `oscilloscope` X-Y correlation bar `-1 / 0 / +1` text collides with the bar track/center tick; `analyzer_header` truncates readouts aggressively on compact panes; `chat` composer uses drop-shadowed legacy styling instead of crisp pure-flat hairlines.
8. **Zero Motion Polish**: Both `gpui-fast` (`0.1.19`) and `gpui-pre` (`0.3.14`) provide native `with_spring`, `linear_gradient`, and `App::reduce_motion()`, and `gpui-base` provides `motion`, yet `rv-ui-kit` and `rv-ui` use zero micro-motion.

### Goals

- Establish **Reelvox's** pure-flat modern web aesthetic in **Amber Warm-Neutral** (Dark + softened airy Light), with **WCAG 2.1 AA (≥ 4.5:1)** verified text and primary-button contrast enforced by automated unit tests.
- Ship the **`NAB Hub V2 · Soft Flange`** brand mark across all OS icon bundles (`resources/icons/*`), the About page, and the playback cover placeholder.
- Unify iconography via a thin `ReelvoxAssets` (`gpui::AssetSource`) wrapper over `gpui_kit::assets::AllAssets` (**Studio 1.65 px chrome + solid rounded-corner media transport icons**).
- Strictly enforce the **3-Layer Component Architecture** (Layer 1 `gpui-kit`, Layer 2 `rv-ui-kit` generic wrappers, Layer 3 `rv-ui`/`plugins` business views) with **zero hand-rolled generic controls**.
- Hoist `TopTitlebar` to a full-width 40 px band above all docks; unify worklist tabs and all 3 dock tab strips onto one shared Layer-2 `HorizontalTabStrip` + `strip_tab` component (constant font weight, clear hover fill, zero scrollbars with drag-pan + wheel + soft edge fade masks, and 0 px-shift blurred/gradient-backed overlay close buttons on dock tabs).
- Eliminate table dead space (`auto_size_columns: true` default) and unify row text color across metadata columns.
- Simplify the flush flat transport footer while keeping all 5 controls (including Stop `■`), zero-shift hover-thickening `TrackSlider`, and the 60 Hz isolation invariant.
- Polish layout and visual cohesion across all built-in plugins (`properties`, `transcode`, `chat`, `lyrics`, `peak-meter`, `spectrum`, `oscilloscope`, `spectrogram`, `cover-viewer`).

### Non-Goals & Anti-Goals

- **No backend/engine/SQL/RPC changes**: `rv-db`, `rv-media`, `rv-audio`, `rv-ai`, `rv-app`, `rv-taglib`, and `rv-secrets` remain untouched (only `rv-core`'s `tokens.rs` and `settings.rs` default change).
- **No gradients/glassmorphism/neumorphism/heavy shadows**: Surfaces remain pure-flat (`1px` hairlines, restrained opacity washes). The only allowed gradients are functional edge-fade masks (overflowing tab strips and tab close-button overlays).
- **No violation of recorded Project Decisions**: Specifically preserve Decision #4 (no hand-rolled generic controls), Decision #5 (custom dock splitter with 0 root renders over 60 drag steps), Decision #6 (custom virtualized track table with 0 parent renders over 60 column-resize steps), Decision #8 (`#![forbid(unsafe_code)]`), Decision #30 (narrow `AppService` UI methods), and Decision #32 (lints only tightened).
- **No plugin actions leaked into Dock Tab Strips**: `+ 新会话` stays in Chat, transcode actions stay in Transcode, `.lrc` controls stay in Lyrics.
- **No track-count/duration/lossless summary stats on the Worklist Tab Bar**.
- **No app logo, app title, or settings gear icon in `TopTitlebar`**.

---

## 2. Approaches Considered

| Approach | Summary | Decision |
| :--- | :--- | :--- |
| **Approach A (Selected)** | Evolve `rv-core` tokens + `rv-ui-kit` Layer-2 generic components (`ReelvoxAssets`, `BrandMark`, `motion`, `HorizontalTabStrip`/`strip_tab`, `TrackSlider`, `MonoKbd`) + targeted Layer-3 upgrades in `rv-ui` and `crates/plugins/*`. | **Selected.** Preserves Decisions #5 & #6 zero-root-render guarantees, keeps cross-dock drag-drop, worklist track-drop, and inline rename intact, satisfies every guardrail Rule 1–9, and cleanly enforces the 3-layer component contract. |
| **Approach B (Rejected)** | Replace `DockZoneView`, `DockGroupView`, `tab_strip`, and `TrackTableView` with upstream `gpui-component` `Dock`/`TabBar`/`DataTable`. | **Rejected.** Directly violates Decisions #5 and #6 (upstream drag/resize paths trigger full-window `Window::refresh()`, causing 60–117 root renders per drag) and drops cross-zone dock drag-drop, worklist track-drop, and inline rename. |

---

## 3. Strict 3-Layer Component Boundary

Every UI change in this redesign **must** obey the three-layer boundary below (enforced by Rule 5 and Decision #4):

| Layer | Crate(s) | Responsibility | Mandatory Rules |
| :--- | :--- | :--- | :--- |
| **Layer 1: Upstream Generic Primitives** | `gpui-kit` (`gpui-base`, `gpui-component`, `gpui-kit-assets`) | Inputs (`Input`, `Textarea`), selects (`Select`), menus (`PopupMenu`, `ContextMenu`, `DropdownMenu`), toggles (`Checkbox`, `Switch`, `RadioGroup`/`Radio`), sliders (`base::Slider`, `SliderTrack`, `SliderIndicator`, `SliderThumb`), overlays (`BaseDialog`, `DialogBackdrop`, `DialogPopup`, `Popover`, `Tooltip`), `Kbd`, `Progress`, `Collapsible`, `Clipboard`, `Spinner`, `motion`, and Lucide `AllAssets`. | **Never** hand-roll a generic control that exists here. |
| **Layer 2: Design-System Generic Wrappers** | `crates/rv-ui-kit` | Domain-free wrappers projecting `ThemeTokens` & motion presets onto Layer 1: `MonoButton`, `HorizontalTabStrip` & `strip_tab`, `NavTabs`, `MonoSegmentedTabs`, `TrackSlider`, `MonoKbd`, `ModalDialog`, `ConfirmDialog`, `AnchoredPopover`, `ContextPopup`, `MonoMenuRow`, `StatusBadge`, `AlertBanner`, `EmptyState`, `CoverArt`, `FieldRow`, `SectionHeader`, `Disclosure`, `BrandMark`, `ReelvoxAssets`, and `motion`. | Zero domain/music/library types (`TrackRow`, `Worklist`, `DockZoneId`, `WorkbenchState`). Owns all generic `Role::*`, focus rings, hover/active tokens, and RTL mirroring. |
| **Layer 3: Business / Domain Views** | `crates/rv-ui`, `crates/rv-plugin-api`, `crates/plugins/*` | Workbench shell (`AppRootView`, `TopTitlebar`, `ProjectTabsBar`, `DockZoneView`, `DockGroupView`, `TrackTableView`, `UnifiedFooter`, `SettingsDialogView`) and the 9 built-in plugins. | Strictly compose Layer 1 & Layer 2 components with domain state and callbacks. Only documented exceptions (`PanelResizeHandle`, `TrackTableView`, `PlotCanvas`) remain custom. |

---

## 4. Brand Identity & Icon System

### 4.1 Brand Mark: `NAB Hub V2 · Soft Flange`

Pure-flat classic 3-spoke NAB precision reel with optically rounded sector windows and a hollow warm-amber center hub ring.

**Canonical `viewBox="0 0 64 64"` Geometry (authoritative source — inlined from approved visual prototype)**:

```xml
<!-- Canonical App Icon Tile + Two-Tone Mark (64x64 coordinate space) -->
<svg viewBox="0 0 64 64" fill="none" xmlns="http://www.w3.org/2000/svg">
  <defs>
    <mask id="nab-reel-mask">
      <rect width="64" height="64" fill="white"/>
      <path d="M24.4 18.84 A15.2 15.2 0 0 1 39.6 18.84 L36.5 24.21 A9 9 0 0 0 27.5 24.21 Z"
            fill="black" stroke="black" stroke-width="3.2" stroke-linejoin="round"/>
      <path d="M24.4 18.84 A15.2 15.2 0 0 1 39.6 18.84 L36.5 24.21 A9 9 0 0 0 27.5 24.21 Z"
            fill="black" stroke="black" stroke-width="3.2" stroke-linejoin="round" transform="rotate(120 32 32)"/>
      <path d="M24.4 18.84 A15.2 15.2 0 0 1 39.6 18.84 L36.5 24.21 A9 9 0 0 0 27.5 24.21 Z"
            fill="black" stroke="black" stroke-width="3.2" stroke-linejoin="round" transform="rotate(240 32 32)"/>
      <circle cx="32" cy="32" r="5.6" fill="black"/>
    </mask>
    <mask id="nab-hub-mask">
      <rect width="64" height="64" fill="white"/>
      <circle cx="32" cy="32" r="2.1" fill="black"/>
    </mask>
  </defs>
  <!-- App Icon Tile (used for OS bundles and About tile; omitted when tile=false) -->
  <rect x="0.75" y="0.75" width="62.5" height="62.5" rx="14.5"
        fill="#1C1C20" stroke="#303038" stroke-width="1.5"/>
  <!-- Reel Flange (solid filled disc with 3 optically-rounded 120° cutouts + center cutout) -->
  <circle cx="32" cy="32" r="20.6" fill="#F5F5F7" mask="url(#nab-reel-mask)"/>
  <!-- Hollow NAB Center Hub Ring (outer r=5.4, inner hole r=2.1) -->
  <circle cx="32" cy="32" r="5.4" fill="#F07D4F" mask="url(#nab-hub-mask)"/>
</svg>
```

- **GPUI Two-Tone Embedded SVG Layers (`crates/rv-ui-kit/assets/brand/`)**: Because GPUI's `svg()` tints a single monochrome SVG via `.text_color(...)`, `BrandMark` stacks two aligned `viewBox="0 0 64 64"` SVG assets inside a fixed square container:
  1. `brand/reelvox-reel.svg`: the `r="20.6"` solid disc with the 3 `120°`-rotated rounded flange cutouts + `r="5.6"` center cutout (using `fill="currentColor"` with `<mask>` or pre-expanded `fill-rule="evenodd"` compound path; verify GPUI `usvg`/`resvg` mask rendering in a headless Metal snap and fall back to pre-baked `fill-rule="evenodd"` geometry if `usvg` clips strokes differently), tinted with `theme.fg` (or `#F5F5F7` when `tile=true`).
  2. `brand/reelvox-hub.svg`: the hollow center NAB spindle ring (equivalent to `<circle cx="32" cy="32" r="3.75" fill="none" stroke="currentColor" stroke-width="3.3"/>` — outer radius `5.4`, inner hole `2.1`, zero `<mask>` needed!), tinted with `theme.accent` (`#F07D4F` dark / `#B8471C` light, or `#F07D4F` when `tile=true`).
- **OS App Icon Bundles (`resources/icons/*`)**: Commit the canonical source SVG at `resources/icons/reelvox-app-icon.svg` (using the exact dark-ink tile `#1C1C20` + `#303038` border + `#F5F5F7` reel + `#F07D4F` hub above) and regenerate all 6 bundle files:
  - `resources/icons/icon.png` (1024×1024 or 512×512 matching existing CI bundle expectations)
  - `resources/icons/128x128.png`
  - `resources/icons/128x128@2x.png` (256×256)
  - `resources/icons/32x32.png`
  - `resources/icons/icon.icns` (macOS iconset via `iconutil`)
  - `resources/icons/icon.ico` (multi-resolution Windows ICO: 16/32/48/256)
- Keep a reproducible generator script (e.g., `scripts/generate-icons.py` or `scripts/generate-icons.sh`) so future regenerations are deterministic.

### 4.2 Icon Asset Source: `ReelvoxAssets` (`Studio 1.65 px + Solid Transport`)

Create `crates/rv-ui-kit/src/assets.rs` exporting `pub struct ReelvoxAssets;` implementing `gpui_kit::AssetSource`:

- **Resolution order**:
  1. Check embedded Reelvox SVG overrides & brand assets (`include_bytes!` or `rust_embed` from `crates/rv-ui-kit/assets/`).
  2. Fall back to `gpui_kit::assets::AllAssets.load(path)` (all 1,818 Lucide 1.43.0 icons).
  3. `list(path)` merges and deduplicates Reelvox asset paths with `AllAssets.list(path)`.
- **Registration points** (replace `gpui_kit::assets::AllAssets` with `rv_ui_kit::assets::ReelvoxAssets`):
  - `crates/rv-ui/src/main.rs`
  - `crates/rv-ui/examples/playground.rs`
  - Any headless rendering test harness in `crates/rv-ui/tests/rendering.rs` (if it constructs a platform app with assets).
- **SVG Override Set (`crates/rv-ui-kit/assets/icons/*.svg`)**:
  - **Filled rounded-corner transport icons** (clean flat solid fills using `fill="currentColor"`, `viewBox="0 0 24 24"`):
    - `icons/play.svg`
    - `icons/pause.svg`
    - `icons/square.svg` (solid rounded-corner stop square — used by both footer `player-stop` and chat `chat-stop-btn`)
    - `icons/skip-back.svg`
    - `icons/skip-forward.svg`
  - **Studio `1.65px` stroke core chrome icons** (`stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" fill="none"`, `viewBox="0 0 24 24"`):
    - `icons/search.svg`, `icons/plus.svg`, `icons/x.svg`, `icons/settings.svg`, `icons/panel-left.svg`, `icons/panel-right.svg`, `icons/panel-bottom.svg`, `icons/arrow-up.svg`, `icons/arrow-up-right.svg`, `icons/volume-2.svg`, `icons/volume-x.svg`, `icons/chevron-down.svg`, `icons/chevron-right.svg`, `icons/chevron-left.svg`.
  - **Brand SVG layers (`crates/rv-ui-kit/assets/brand/*.svg`)**:
    - `brand/reelvox-reel.svg`
    - `brand/reelvox-hub.svg`
- **No Raw Unicode Icons**: Audit all UI source roots (`crates/rv-ui/src/`, `crates/rv-ui-kit/src/`, `crates/rv-plugin-api/src/`, `crates/plugins/*/src/`) so zero raw glyphs (`▾`, `↑`, `↗`, `✕`, `✓`, `×`, `■`) or manual square `div()` substitutes (such as `STOP_GLYPH_SIZE` in `crates/plugins/chat/src/composer.rs`) are used where an `Icon` (`IconName::*`) belongs.

---

## 5. Semantic Token Contract & WCAG 2.1 Verification

All color tokens live exclusively in `crates/rv-core/src/tokens.rs` (`ThemeTokens`) and project to GPUI `Hsla` exclusively in `crates/rv-ui-kit/src/theme.rs` (`MonoTheme`, `apply_theme_to_gpui`) per Rule 9.

### 5.1 New Semantic Fields on `ThemeTokens` and `MonoTheme`

Add the following fields to both `ThemeTokens` (`rv-core`) and `MonoTheme` (`rv-ui-kit`):

| Field | Role |
| :--- | :--- |
| `tab_active_bg` | Background fill of the selected chip in `HorizontalTabStrip` (`strip_tab`). |
| `tab_active_border` | 1 px hairline border of the selected chip in `strip_tab`. |
| `tab_hover_bg` | Flat hover fill of an inactive chip in `strip_tab` (both worklist & dock tabs). |
| `accent_fill` | Solid brand fill for primary CTA buttons (`Primary`, Play/Pause, Save, Confirm) and active filled badges, paired with `accent_fill_fg` (`#FFFFFF`). |
| `accent_fill_hover` | Hover fill for `accent_fill`. |
| `accent_fill_fg` | Foreground on `accent_fill` (`#FFFFFF` in both themes). |

> **Dual-Accent Separation Rationale**: `accent` (`#F07D4F` dark / `#B8471C` light) is optimized for text, icons, sort indicators, active borders, and focus rings against surfaces (≥ 5.3:1 / 6.8:1). `accent_fill` (`#C24C21` dark / `#C44E21` light) is darkened specifically so `#FFFFFF` foreground text/icons on filled primary buttons clear WCAG 2.1 AA (4.83:1 dark / 4.71:1 light). `send_accent` / `send_accent_hover` / `send_accent_fg` align with `accent_fill` / `accent_fill_hover` / `accent_fill_fg` so Chat Send and Primary actions share one unified brand accent fill.

### 5.2 Exact Palette Table — Amber Warm-Neutral (Dark & Softened Light)

| Token | Dark (`ThemeTokens::dark()`) | Light — Softened Airy (`ThemeTokens::light()`) | Notes / Verified Contrast |
| :--- | :--- | :--- | :--- |
| `bg` | `#141416` | `#FFFFFF` | Main content / table canvas |
| `bg_panel` | `#19191C` | `#FAF9F7` | Dock panel bodies & secondary panes |
| `bg_chrome` | `#1C1C20` | `#F5F4F1` | Titlebar, unified tab strips, transport footer, table header |
| `bg_elev` | `#25252A` | `#FFFFFF` | Modals, popovers, command center, search keycap, chat composer |
| `bg_subtle` | `#202025` | `#F4F3F0` | Inputs, search trigger pill, subtle chips, cover placeholder |
| `bg_hover` | `#242429` | `#F4F3F0` | Table row hover, menu/control ghost hover |
| `bg_row_alt` | `rgba(255, 255, 255, 0.016)` | `#FCFBF9` | Subtle table zebra stripe |
| `bg_sel` | `rgba(240, 125, 79, 0.13)` | `rgba(184, 71, 28, 0.06)` | Selected table rows & sidebar active item |
| `bg_play` | `rgba(240, 125, 79, 0.07)` | `rgba(184, 71, 28, 0.04)` | Currently playing track row tint |
| `tab_active_bg` | `#26262C` | `#FFFFFF` | Active tab chip fill on `bg_chrome` |
| `tab_active_border` | `#383842` | `#DAD8D2` | Active tab chip 1 px hairline |
| `tab_hover_bg` | `#25252C` | `#EAE9E4` | Inactive tab chip hover fill on `bg_chrome` |
| `border` | `#2A2A30` | `#E8E6E1` | Standard 1 px structural hairline |
| `border_strong` | `#3D3D47` | `#D4D2CC` | Emphasized control / composer / active border |
| `fg` | `#F5F5F7` | `#18181B` | Primary text (Dark 16.9:1 on `bg`; Light 17.7:1 on `bg`) |
| `fg_2` | `#B8B8C2` | `#505058` | Secondary text (Dark 9.4:1; Light 8.0:1 / 6.82:1 on control) |
| `fg_3` | `#92929E` | `#64646E` | Muted/caption text (Dark 6.0:1 / 4.83:1 on control; Light 5.85:1 / 4.99:1 on control) |
| `accent` | `#F07D4F` | `#B8471C` | Text/icon/ring accent (Dark 6.8:1 on `bg`; Light 5.31:1 on `bg`, 4.53:1 on control) |
| `accent_soft` | `rgba(240, 125, 79, 0.14)` | `rgba(184, 71, 28, 0.09)` | Active toggle pill / soft accent wash |
| `accent_fg` | `#FFFFFF` | `#FFFFFF` | Foreground on primary fill (`accent_fill`) |
| `accent_fill` | `#C24C21` | `#C44E21` | Solid primary CTA & Play/Send fill (Dark 4.83:1, Light 4.71:1 with `#FFFFFF`) |
| `accent_fill_hover` | `#D45729` | `#AE431A` | Primary CTA hover |
| `accent_fill_fg` | `#FFFFFF` | `#FFFFFF` | Foreground on `accent_fill` |
| `send_accent` | `#C24C21` | `#C44E21` | Matches `accent_fill` |
| `send_accent_hover` | `#D45729` | `#AE431A` | Matches `accent_fill_hover` |
| `send_accent_fg` | `#FFFFFF` | `#FFFFFF` | Matches `accent_fill_fg` |
| `send_disabled_bg` | `#32323A` | `#EEEDE9` | Disabled send control fill (Dark delta 16 vs `bg_elev` `#25252A`, Light delta 22 vs `#FFFFFF` — satisfies `rendering.rs` `>= 6` separation gate) |
| `send_disabled_fg` | `#7A7A86` | `#8A8A94` | Disabled send icon (non-text disabled state) |
| `surface_button` | `#27272D` | `#EEEDE9` | Secondary button / recessed control fill |
| `surface_button_hover` | `#313139` | `#E3E1DB` | Secondary button hover fill |
| `surface_menu_hover` | `#2D2D35` | `#EBEAE5` | Floating menu row hover fill |
| `surface_bubble` | `#222227` | `#F3F2EE` | Chat user message bubble |
| `surface_code` | `#17171B` | `#F6F5F2` | Fenced code & tool JSON blocks |
| `surface_error_box` | `#351E20` | `rgba(196, 43, 43, 0.07)` | Inline error callout fill |
| `ok` / `ok_bg` | `#4ADE80` / `rgba(74, 222, 128, 0.12)` | `#166534` / `rgba(22, 101, 52, 0.09)` | Healthy / connected |
| `warn` / `warn_bg` | `#F5B041` / `rgba(245, 176, 65, 0.14)` | `#9A5B00` / `rgba(154, 91, 0, 0.10)` | Warning / dirty / attention |
| `err` / `err_bg` / `err_fg` | `#FCA5A5` / `rgba(252, 165, 165, 0.14)` / `#141416` | `#C42B2B` / `rgba(196, 43, 43, 0.09)` / `#FFFFFF` | Destructive / error |
| `cue` / `cue_bg` | `#C4B5FD` / `rgba(196, 181, 253, 0.14)` | `#6D28D9` / `rgba(109, 40, 217, 0.09)` | CUE sheet / protocol tag |
| `focus` | `#F07D4F` | `#B8471C` | Focus ring (brand amber accent) |
| `sb_thumb` / `hover` / `active` | `rgba(255,255,255,0.20)` / `0.34` / `0.48` | `rgba(24,24,27,0.18)` / `0.32` / `0.48` | Subtle scrollbars on vertical lists |
| `scrim` / `scrim_overlay` | `rgba(0,0,0,0.52)` / `rgba(0,0,0,0.42)` | `rgba(24,24,27,0.22)` / `rgba(24,24,27,0.34)` | Modal & right-drawer backdrops |
| `shadow_soft` / `float` / `deep` | `rgba(0,0,0,0.14)` / `0.32` / `0.44` | `rgba(24,24,27,0.04)` / `0.08` / `0.13` | Restrained flat elevation (composer/popover/modal) |

### 5.3 GPUI Theme Projection (`crates/rv-ui-kit/src/theme.rs`)

Update `paint_theme_colors(...)` so `gpui-component` controls automatically inherit the Amber Warm-Neutral palette:
- `colors.primary = mono.accent_fill`
- `colors.primary_foreground = mono.accent_fill_fg`
- `colors.primary_hover = mono.accent_fill_hover`
- `colors.primary_active = rgba_to_hsla(tokens.accent_fill.active_shade())`
- `colors.button_primary*` mirrors `colors.primary*`
- `colors.tab = mono.bg_chrome`, `colors.tab_active = mono.tab_active_bg`, `colors.tab_bar = mono.bg_chrome`
- `colors.slider_bar = mono.accent`, `colors.slider_thumb = mono.fg`
- `colors.ring = mono.focus`, `colors.link = mono.accent`
- `colors.input = mono.border`, `colors.border = mono.border`
- `meter_mono` (default analyzer palette) uses warm-neutral background (`bg_panel`), `border`/`border_strong` gridlines, `fg_2` labels, and warm-amber peak/series highlights (`accent`, `fg_2`, `ok`, `cue`) so audio analyzers feel native to the workspace.

### 5.4 Automated WCAG 2.1 Contrast Gate (`crates/rv-core/src/tokens.rs`)

Add a deterministic unit test `wcag_aa_contrast_holds_for_both_themes` in `crates/rv-core/src/tokens.rs` computing exact WCAG 2.1 relative luminance and contrast ratio (including alpha compositing over background) and asserting `>= 4.5:1` for:
- `fg`, `fg_2`, `fg_3` against `bg`, `bg_panel`, `bg_chrome`, `bg_elev`, `surface_button` (and `tab_active_bg` / `tab_hover_bg`)
- `accent` against `bg`, `bg_panel`, `bg_chrome`, `surface_button`
- `accent_fill_fg` against `accent_fill` (and `send_accent_fg` against `send_accent`)
- `ok`, `warn`, `err`, `cue` against `bg` and `bg_panel`
- `err_fg` against `err` (or `>= 4.5:1` for filled danger buttons; note in Dark mode `#141416` on `#FCA5A5` is 9.6:1; in Light mode `#FFFFFF` on `#C42B2B` is 5.6:1).

Replace the legacy Monochrome Pro hex parity tests (`light_and_dark_match_tokens_css`, `extended_colour_tokens_keep_the_former_ui_literals` in `rv-core`, and `token_colours_match_the_former_ui_literals_in_both_themes` in `rv-ui-kit`) with parity tests asserting the new Amber Warm-Neutral tokens and their GPUI projection.

---

## 6. Layer-2 Generic Component Upgrades (`crates/rv-ui-kit`)

### 6.1 `rv_ui_kit::brand::BrandMark`

A small domain-free component rendering the stacked two-tone `NAB Hub V2` SVG (`brand/reelvox-reel.svg` + `brand/reelvox-hub.svg`):
- `BrandMark::new(size: Pixels, theme: MonoTheme)`
- `.tile(bool)` — optionally wraps the mark inside the dark app-icon tile (`#1C1C20` fill, subtle `1px` border, rounded proportionally `~22%` radius) for Settings → About.
- `.spinning(bool)` — when `true` AND `!cx.reduce_motion()`, applies a smooth slow studio reel rotation (e.g., 1 revolution per 8–10 seconds using GPUI `with_animation` with `.repeat()`). When `false` or `cx.reduce_motion()` is `true`, renders statically with **zero animation wakeups**.

### 6.2 `rv_ui_kit::motion`

A shared Layer-2 motion preset module wrapping `gpui_kit::SpringConfig` (`with_spring`) and `gpui_kit::base::motion` (`Easing`, `ReducedMotion`):
- Presets: `SPRING_SNAPPY` (critically damped ~160 ms settle), `SPRING_GENTLE` (~200 ms settle), `DURATION_FAST` (120 ms), `DURATION_NORMAL` (180 ms).
- Helper `should_animate(cx: &App) -> bool` returning `!cx.reduce_motion()`.
- **Scope in this pass**: `BrandMark` uses GPUI `with_animation` (respecting `should_animate(cx)`) for its slow playback reel rotation. `TrackSlider` hover thickening and Layer-2 overlays (`ModalDialog`, `AnchoredPopover`, `ContextPopup`) remain state-driven / instant in this pass so single-frame `tests/rendering.rs` pixel captures stay 100% deterministic with zero mid-interpolation flakes. `rv_ui_kit::motion` provides the canonical presets for future opt-in `with_spring` transitions.
- Strict rule: **never spawn background timers for idle states**.

### 6.3 Unified `HorizontalTabStrip` & `strip_tab` (`crates/rv-ui-kit/src/components/tabs.rs`)

Both `ProjectTabsBar` (Worklist tabs) and `DockGroupView` (Left/Right/Bottom dock tabs) share this single Layer-2 tab-strip system:

1. **Constant Typography (Zero Selection Jump)**:
   - `strip_tab` sets `.text_size(metrics::FONT_SIZE_SM)` (12 px) and **constant `.font_weight(FontWeight::MEDIUM)`** regardless of `selected` state. Selecting a tab changes ONLY surface/border/color (`bg`, `border_color`, `text_color`), never font weight or font size.
2. **Unified Active & Hover Styling**:
   - Bar container (`HorizontalTabStrip`): `h(px(TABS_BAR_HEIGHT as f32))` (34 px), `bg(theme.bg_chrome)`, `border_b(px(1.)).border_color(theme.border)`.
   - Active `strip_tab`: `bg(theme.tab_active_bg)`, `border_1().border_color(theme.tab_active_border)`, `text_color(theme.fg)`.
   - Inactive `strip_tab`: `bg(transparent_black())`, `border_1().border_color(transparent_black())`, `text_color(theme.fg_2)`, and **`.hover(|s| s.bg(theme.tab_hover_bg).text_color(theme.fg))`** on every interactive tab (worklist and dock alike). Inert chips (e.g., active inline-rename input) omit hover and `Role::Tab`.
3. **Zero Scrollbar + Wheel & Pointer Drag-Pan + Dynamic Soft Edge Fades**:
   - `HorizontalTabStrip` renders its scrolling track using GPUI's `ScrollHandle` + `.overflow_x_scroll().track_scroll(&scroll)` with **zero `Scrollbar` element mounted** (no scrollbar thumb or track ever appears).
   - **Wheel scroll**: Remaps vertical wheel deltas (`dy`) to horizontal scroll offset when `|dy| > |dx|`, while preserving native horizontal trackpad/wheel deltas (`dx`), respecting RTL direction.
   - **Pointer drag-to-pan (coexisting cleanly with tab drag-reorder)**:
     - The strip tracks pointer drag-pan state (`HorizontalTabStripState` held by caller alongside `ScrollHandle`).
     - Middle-button drag anywhere on the strip, OR left-button drag starting on the strip background/gaps (or on any non-reorderable strip), pans `ScrollHandle` directly in 1:1 pointer coordinates.
     - While dragging a tab (`WorklistTabDragPayload` or `DockTabDragPayload`), pointer proximity within `28px` of the strip's left or right edge auto-scrolls the strip smoothly so users can reorder/drop into off-screen tabs without a scrollbar.
     - Shift + left-drag on tabs also pans the strip directly without initiating tab reorder (optional power-user affordance; left-click-drag on a tab preserves existing reorder/cross-dock drop behavior so zero drag tests regress).
   - **Dynamic soft edge fade masks**:
     - Two `absolute().top_0().bottom_0().w(px(20.))` sibling overlays inside the strip's `relative()` viewport (rendered above the scrolled chips, never intercepting pointer hits):
       - Leading edge fade: `linear_gradient(90., linear_color_stop(theme.bg_chrome, 0.), linear_color_stop(theme.bg_chrome.opacity(0.), 1.))` — rendered only when `scroll_handle.offset().x < px(-1.)` (inverted in RTL).
       - Trailing edge fade: `linear_gradient(270., linear_color_stop(theme.bg_chrome, 0.), linear_color_stop(theme.bg_chrome.opacity(0.), 1.))` — rendered only when `scroll_handle.offset().x > -max_scroll + px(1.)` (inverted in RTL).
4. **Overlay Close Button Slot (`strip_tab_overlay_close`)**:
   - For closeable tabs (dock tabs), `strip_tab` remains `relative().overflow_hidden()` and provides a helper `strip_tab_overlay_close(group_name, selected, focused, theme, cx, close_button)` that mounts the `×` button in an **absolute overlay at the trailing edge** (`top_0().bottom_0().right_0()`, mirrored `left_0()` in RTL) occupying **0 px of flex width** (0 px tab width change on hover/select!).
   - **Visibility (Never Occludes Short Active Tabs or Dirty Dot at Rest)**: Hidden (`opacity(0.)`) at rest on **both active and inactive** tabs when not hovered or keyboard-focused, so short localized tab titles (`"AI"`, `"歌词"`, `"转码"`) and the `6px` `theme.warn` dirty indicator remain 100% unobstructed at rest. Reveals (`opacity(1.)`) on **`.group_hover(group_name, ...)`** OR when the tab / close button holds keyboard focus (`focus.contains_focused(window, cx)`). Because the element remains mounted in the layout tree, `window.click("dock-tab-close-{id}", cx)` continues to work cleanly in headless tests.
   - **Backdrop**: A `30px`-wide trailing gradient (`linear_gradient(270., linear_color_stop(backdrop_color, 0.), linear_color_stop(backdrop_color.opacity(0.), 1.))` in LTR, `90.` in RTL), where `backdrop_color` matches `theme.tab_active_bg` when `selected` or `theme.tab_hover_bg` when inactive-hovered — softly dissolving underlying tab text behind `×` without hard-chopping characters. Keeps the exact `dock-tab-close-{id}` element ID and click handler.

### 6.4 `TrackSlider` (`crates/rv-ui-kit/src/components/slider.rs`)

Extract `footer_slider` out of `crates/rv-ui/src/layout/unified_footer.rs` into a domain-free Layer-2 component `TrackSlider` wrapping Layer-1 `gpui_kit::base::{Slider, SliderTrack, SliderIndicator, SliderThumb}`:

- **Zero-Shift Fixed Hit Area**: Outer `SliderTrack` has a permanent fixed height of **`24px` (`h_6`)** (`flex().items_center()`). Hovering, focusing, or dragging **never** alters outer height or shifts sibling elements by even 0.5 px.
- **Tactile Track Thickening**: Inside the fixed 24 px track container (using `.group(slider_group)`), the visual bar is **`4px` (`h_1`)** at rest and expands centered vertically to **`6px`** (or **`8px`** for seek) on `.group_hover(...)`, focus, or active drag. Filled range uses `theme.accent` (amber) on `theme.border_strong` (unfilled track).
- **Refined Thumb**: `12px` circular `SliderThumb` (`bg(theme.fg)`, crisp `1px` `theme.bg_chrome` border; focus ring uses `theme.focus`), subtly visible (`opacity(0.)` at rest on idle non-focused sliders, `opacity(1.)` on hover/focus/drag — or always visible while dragging/focused for keyboard accessibility).
- **Contract Preservation**: Preserves exact caller element ID (`player-seek`, `player-volume`), inner `SliderIndicator` (`slider-bar-container` test hook), `Role::Slider`, `accessibility_label`, disabled handling, and RTL mirroring.

### 6.5 `MonoKbd` (`crates/rv-ui-kit/src/components/kbd.rs`)

Thin Layer-2 styling wrapper over Layer-1 `gpui_kit::component::kbd::Kbd`:
- Fixed compact height **`18px`** (`const KBD_H: Pixels = px(18.)`), `.flex().items_center().justify_center()`, `.py(px(0.)).px(metrics::SPACE_4)`, `.rounded(metrics::RADIUS_XS)`, `.bg(theme.bg_elev)`, `.border_1().border_color(theme.border)`, `.font_family(mono_font_family(cx))`, `.text_size(metrics::FONT_SIZE_2XS)`, `.text_color(theme.fg_3)`.
- Preserves `Kbd`'s native OS formatting (`⌘K` on macOS, `Ctrl+K` on Windows/Linux), `debug_selector`, and `test_text`.

---

## 7. Layer-3 Shell & Layout Upgrades (`crates/rv-ui`)

### 7.1 Full-Width 40 px `TopTitlebar` (`app.rs`, `top_titlebar.rs`, `dock/zone_view.rs`, `dock/group_view.rs`)

- **Structural Hoist**: Move `TopTitlebar::new(self.state.clone())` out of `WorkspaceStageView`'s `#center-column` up into `AppRootView`, directly above `self.stage.clone()` (and below `in_window_menu` on non-macOS).
  - **Decision #5 Isolation Verification**: Dock resize drags notify only `DockLayoutSlice`, never `WorkbenchState`, and never change `WorkspaceStageView`'s outer bounds. Therefore `AppRootView` retains **0 renders** across 60 dock-resize drag steps.
- **Titlebar Content (Minimal & Uncluttered)**:
  - **Leading**: macOS traffic-light clearance (`MAC_TRAFFIC_LIGHTS_INSET_PX + SPACE_4` whenever `mac && caption.is_none()`, mirrored cleanly in RTL — independent of dock open state!) + **Left Dock toggle (`⌘B`) ONLY**. No app logo, no app title.
  - **Center**: Symmetrical `WindowControlArea::Drag` spacers flanking the centered **`⌘K` search pill** (`SEARCH_MAX_W = 460px`, `CONTROL_H_MD = 28px`, `bg_subtle`, `1px` `border`, hover `border_strong`, `Search` icon + placeholder/query text + clear button when non-empty + `MonoKbd` `⌘K`). Width breakpoints use full `window.viewport_size().width` (no longer cramped by side dock widths!).
  - **Trailing**: **Bottom Dock (`⌘J`)** + **Right Dock (`⌘\`)** toggles ONLY (+ client caption controls on Windows/Linux CSD). No settings gear icon. Active toggles use crisp flat `accent_soft` fill + `1px` `accent` (or `border_strong`) border + `theme.accent` icon color.
- **Dock Zone & Group Simplification**:
  - `DockZoneView::zone_chrome`: `traffic: false`, `drag_spacer: false` for all docked zones. Every `DockGroupView` header has uniform height **`GROUP_HEADER_HEIGHT = 34px`** (`TABS_BAR_HEIGHT`), aligning flush horizontally with `ProjectTabsBar` (34 px).
  - Remove `TOP_DOCK_HEADER_HEIGHT` and the dock header `drag-spacer` element.
  - `DockZoneView::pane_size`: compute `stage_height = content_height - px(TOP_BAR_HEIGHT as f32) - px(FOOTER_HEIGHT as f32)` so split pane geometry matches the hoisted titlebar.
  - `RightDrawerView` remains `absolute().inset_0()` inside `WorkspaceStageView`, so it naturally opens below the 40 px `TopTitlebar` without overlapping traffic lights or titlebar toggles.

### 7.2 Worklist Tabs (`crates/rv-ui/src/layout/project_tabs_bar.rs`)

- Migrates to Layer-2 `HorizontalTabStrip` + `strip_tab` on `theme.bg_chrome` (34 px tall, `border_b(1px) theme.border`).
- **No summary statistics text** (`"6 首 · 38:03 · 无损"`, track counts, or duration totals) is shown on the worklist tab bar.
- Inactive worklist tabs show clear `theme.tab_hover_bg` hover fill + `theme.fg` text lift; active tab shows `theme.tab_active_bg` + `1px` `theme.tab_active_border`; font weight stays constant (`MEDIUM`) across active and inactive states.
- Zero scrollbar; horizontal overflow scrolls via mouse wheel, trackpad, or pointer drag-pan with dynamic left/right edge fade masks.
- Preserves inline rename (`Input`), worklist tab drag-reorder, track drop onto worklist tabs, `+` create button, `worklist-attention` badge (only when `attention > 0`), and `WorklistActionsMenu`.

### 7.3 Dock Tab Strips & Right-Click Plugin Context Menu (`crates/rv-ui/src/dock/group_view.rs`, `context_menu.rs`)

- Uses the identical Layer-2 `HorizontalTabStrip` + `strip_tab` + `strip_tab_overlay_close` on `theme.bg_chrome` (34 px tall).
- Trailing chrome remains strictly dock-level (`+`, overflow chevron, popout `↗`, and `right-drawer-close` in narrow drawer mode) — zero plugin-specific buttons.
- **Right-click anywhere on Dock Tab Strip (Follows Existing `new_tab_entries()` Contract)**:
  - **Empty strip / header right-click** (including empty dock zones): opens a `ContextPopup` / `PopupMenu` populated by the existing `add_menu` helper (`PluginRegistry::global(cx).new_tab_entries()`), listing all **8 standalone dock-launchable plugins** grouped by category (`chat`, `cover-viewer`, `transcode`, `lyrics`, `peak-meter`, `spectrum`, `oscilloscope`, `spectrogram`), opening the selected plugin directly in that dock group/zone. (`properties` intentionally retains `new_tab_command: None` because it requires a track selection, preserving `add_menu_lists_only_plugins_with_new_tab_command` and `dock/tests.rs`.)
  - **Tab chip right-click**: keeps all existing tab commands (Close, Close Others, Close Right, Split 4 directions, Move To, Popout, Plugin Settings) and adds an **"Open Panel" (`shell.dock.openPanel`)** submenu (reusing `AnchoredPopover` like `move_menu`) listing those same `new_tab_entries()` dock-launchable plugins so right-clicking anywhere on the strip can launch a panel.

### 7.4 Track Table (`crates/rv-ui/src/library/`, `crates/rv-core/src/settings.rs`)

- **Default Proportional Elastic Fill**: Change `AppSettings::default().library.auto_size_columns` in `crates/rv-core/src/settings.rs` from `false` to **`true`** so `compute_auto_sized_column_widths` proportionally fills 100% of the table's available width by default (eliminating the right-side void). Manual fixed-width mode remains fully functional when the user disables `auto_size_columns` in settings or header menu.
- **Uniform Row Text Color**: In `crates/rv-ui/src/library/cells.rs`:
  - All standard metadata cells (`Title`, `Artist`, `Album`, `AlbumArtist`, `Genre`, `Year`, `TrackNo`, `DiscNo`, `Duration`, `SampleSpec`, `Bitrate`, `Size`) render with **uniform `theme.fg`** (or `theme.fg_3` when `row.missing`) and **`FontWeight::NORMAL`**.
  - `Path` and `AddedAt` use `theme.fg_2` (subtle technical metadata) or `theme.fg_3` when `row.missing`.
  - **No special color/weight treatment for `Title` on normal rows**. When `current == true` (currently playing track), highlight the row via `theme.bg_play` background tint and the playing indicator icon in the index/play cell (`theme.accent`), keeping `Title` consistent in color/weight with the rest of the row (or subtle `theme.accent` on the playing icon only, not turning Title into an outlier column).
- **Flat Table Chrome & Selection Contrast**: Table header (`25px`) sits on `theme.bg_chrome` with `theme.fg_2` labels, `1px` `theme.border` hairline dividers, and `theme.accent` sort chevrons; hover uses `theme.bg_hover`. **Selected track rows keep `selection.rs::row_background`'s existing accent-tinted derivation (`theme.accent.opacity(if theme.is_dark { 0.22 } else { 0.14 })`)** plus the `3px` `theme.accent` start-edge bar (`selected_edge_bar`) so selected rows maintain clear visual contrast over zebra `#FCFBF9` / `#141416` rows and pass `tests/rendering.rs::assert_row_selection_highlight_pixels` (`max_channel_diff >= 20`) without weakening GPU contrast gates. Zero changes to Decision #6 virtualized row rendering or column-resize isolation.

### 7.5 Transport Footer (`crates/rv-ui/src/layout/unified_footer.rs`, `playback_progress.rs`)

- **Flush Full-Width Flat Bar**: `h(px(FOOTER_HEIGHT as f32))` (`[Agent Call]` keep `FOOTER_HEIGHT = 72` in `rv_core::layout` to preserve `phase0_layout_cases` and give comfortable vertical margin around the 32 px Play button + 24 px fixed `TrackSlider`), `bg(theme.bg_chrome)`, `border_t(px(1.)).border_color(theme.border)`.
- **Left Zone**:
  - Cover art (`44×44`, `CoverSize::Md`): when the playing track has artwork, show `CoverArt`; when idle or the track has no cover, render `BrandMark` (`NAB Hub V2`) inside the cover slot, gently spinning ONLY while `PlayerStatus::Playing && !cx.reduce_motion()`.
  - Track text block: `#footer-title` (`Role::Link`, clicking locates the track in the library, `FONT_SIZE_MD`, `FontWeight::MEDIUM`, `theme.fg`) + `#footer-meta` (`Artist — Album`, `FONT_SIZE_SM`, `theme.fg_2`).
  - **Removed**: `#player-locate` button and `#footer-audio-info` badge.
- **Center Zone**:
  - 5 transport controls: `Prev` (`SkipBack`), **`Play/Pause`** (32 px circular `MonoButtonVariant::Primary` using `theme.accent_fill` + `#FFFFFF` filled `Play`/`Pause` icon), **`Stop`** (`Square` filled icon — retained!), `Next` (`SkipForward`), and `Playback Mode` (active non-sequential modes tint icon with `theme.accent`).
  - `PlaybackProgressView`: uses Layer-2 `TrackSlider` (`id = "player-seek"`) flanked by tabular `player-elapsed` / `player-duration` (`theme.fg_3`). Strictly preserves the 60 Hz isolation invariant (0 `UnifiedFooter` notifications/renders on progress ticks, 0 timers when idle/paused/stopped).
- **Right Zone**:
  - Mute button + Layer-2 `TrackSlider` (`id = "player-volume"`) + tabular percentage (`player-volume-percent`), plus selection/background job badges when active.

### 7.6 Settings → About (`crates/rv-ui/src/settings/about.rs`)

- Add a crisp pure-flat Reelvox identity header card at the top of the About pane featuring `BrandMark::new(px(48.), theme).tile(true)`, "Reelvox" display wordmark (`FONT_SIZE_2XL`, `FontWeight::SEMIBOLD`), and current version badge/subtitle above the existing Component Versions matrix.

---

## 8. Built-In Plugin Visual & Layout Polish (`crates/plugins/*`, `crates/rv-plugin-api`)

All plugin changes strictly reuse Layer 1 & Layer 2 components and obey the `<= 1200` non-test lines/file guardrail:

1. **Properties (`crates/plugins/properties/src/single/common_view.rs`)**:
   - Preserve the existing `FIELD_LABEL_W` (`112px`) cover column width when `width >= 360px` (matching `tests/plugins/properties.rs:963,975`), and align cover preview (`96×96`) and its Edit-mode action buttons (`Extract`, `Replace`, `Remove`, `Cancel`) cleanly with uniform `w_full()` sizing inside that column.
   - Keep **all 14 existing fields** (`TITLE`, `ARTIST`, `ALBUM`, `ALBUMARTIST`, `GENRE`, `COMPOSER`, `DATE`, `TRACKNUMBER`, `TRACKTOTAL`, `DISCNUMBER`, `DISCTOTAL`, `LYRICIST`, `BPM`, `COMMENT`) backed by their existing `InputState` (`Input` in Edit mode, preserving Enter-key save semantics and existing edit tests; multi-line wrapped display in View mode via `view_mode::field`).
   - Organize the 14 fields into clean semantic sections while preserving every `properties.rs` responsive & RTL layout invariant:
     - **Primary Text Grid** (`form_grid_cols(width)` — 1/2/3 cols): `TITLE`, `ARTIST`, `ALBUM`, `ALBUMARTIST`, `GENRE`, `COMPOSER` (preserves `TITLE`/`ARTIST`/`ALBUM` row alignment at 350/380/620 px and RTL mirroring).
     - **Compact Numeric Row** (`grid_cols(if width >= 520 { 5 } else if width >= 360 { 3 } else { 2 })` or 2 compact rows): `DATE`, `TRACKNUMBER`, `TRACKTOTAL`, `DISCNUMBER`, `DISCTOTAL` — compactly pairing Track/Total and Disc/Total alongside Year.
     - **Credits & Tempo Row** (`form_grid_cols(width)`): `LYRICIST`, `BPM` (keeps `LYRICIST` and `BPM` horizontally paired in LTR/RTL, preserving `tests/plugins/properties.rs:3852-3858`).
     - **Full-Width Comment Row**: `COMMENT` spans `w_full()` across the entire form container (never cramped into a narrow column).
2. **Transcode (`crates/plugins/transcode/src/view.rs`)**:
   - Keep one compact internal toolbar (`Add selected`, `Clear`, `Start`/`Cancel`) inside the pane (never in the dock tab strip).
   - Ensure the preset `RadioGroup` grid responds cleanly to container width (`3` cols when `>= 540px`, `2` cols when `>= 320px`, `1` col narrow), applies crisp pure-flat active card styling (`bg_sel` + `1px` `accent` border), and adds bottom scroll breathing room (`pb(metrics::SPACE_16)`) so the last row of preset cards is never clipped.
3. **AI Chat (`crates/plugins/chat/src/{header.rs,composer.rs,tool_card.rs,code_block.rs}`)**:
   - Keep the compact `38px` internal conversation header (`history`, `context_budget`, `compact`, `new chat`).
   - Composer (`composer.rs`): pure-flat surface (`bg_elev`, `1px` `border_strong` rest, `1px` `theme.accent` focus border without fuzzy glow/heavy shadow); replace the hand-drawn `STOP_GLYPH_SIZE` `div()` in `round_stop` with `MonoButton::icon_only("chat-stop-btn", IconName::Square, ...)` using our Studio filled stop SVG; verify 100% of composer controls (`+`, model/effort picker, send/stop, queued actions) use `Icon` (`IconName::*`).
   - Tool receipt (`tool_card.rs`): crisp single-layer flat bordered card (`bg_subtle` / `surface_code`, `1px` `border`, `RADIUS_MD`) with status dot (`ok`/`err`/`fg_3`) and clean collapsible JSON payload.
   - Code blocks (`code_block.rs`): keep horizontal scroll + `Clipboard` copy button; style header strip cleanly on `bg_chrome` with `1px` bottom hairline.
4. **Lyrics (`crates/plugins/lyrics/src/viewer.rs`)**:
   - Active line: `theme.fg`, `FontWeight::SEMIBOLD`, `bg(theme.bg_sel)` highlight pill with a crisp `2px` leading accent bar (`theme.accent`) so the sung line anchors the eye instantly without blurring neighboring lines.
   - Upcoming lines: `theme.fg_2` (high legibility); elapsed lines: `theme.fg_3` (still WCAG AA `>= 4.8:1` — readable, never washed out).
5. **Realtime Analyzers & Spectrogram (`crates/rv-plugin-api/src/realtime.rs`, `crates/plugins/{peak-meter,spectrum,oscilloscope,spectrogram}/`)**:
   - `analyzer_header`: tighten horizontal padding (`SPACE_8`), keep readout `flex_1().min_w_0()` with compact `gap(SPACE_4)` and compact trailing badge/settings icon so readouts don't truncate prematurely in split bottom docks.
   - `oscilloscope/src/render.rs`: fix X-Y correlation strip overlap by increasing `XY_CORRELATION_STRIP` from `16.0` to `26.0`, drawing the `-1 / 0 / +1` labels cleanly on their own top text lane above the correlation bar track (zero collision with the filled bar or `0` center tick!).
   - `meter_mono` (in `rv-core/src/tokens.rs`): align default monochrome analyzer strokes/bars with the warm-neutral surfaces and amber accent highlight so Peak Meter, Spectrum, and Oscilloscope look cohesive in both Light and Dark themes.

---

## 9. i18n, RTL, Accessibility, Guardrails & Test Plan

### 9.1 10-Locale i18n Parity (Rule 4 & Decision #3)

- Any new copy keys (e.g., `shell.dock.openPanel` for the dock tab context-menu submenu) MUST be added to all 10 `messages/parts/shell.<locale>.json` files (`ar`, `de`, `en-US`, `es`, `fr`, `ja`, `ko`, `pt-BR`, `zh-Hans`, `zh-Hant`).
- Never commit merged `messages/<locale>.json` files.

### 9.2 Guardrails Compliance (Rules 1–9)

- **Rule 1 (`dag.rs`)**: Zero new cross-crate cycles; `rv-ui-kit` remains Tier 4 (depends only on `rv-core`, `rv-i18n`, `gpui-kit`).
- **Rule 2 (`unsafe_attr.rs`)**: `#![forbid(unsafe_code)]` preserved in every touched crate; zero `unsafe` blocks.
- **Rule 3 (`ui_drift.rs`)**: `.test_support()` ALWAYS precedes `.track_focus(&handle)` on every interactive element chain; every modified production UI module stays `<= 1200` non-test lines (split into submodules if approaching the cap).
- **Rule 5 (`component.rs`)**: Zero raw `deferred(`, `anchored(`, `MODAL_SCRIM`, scrim reads, legacy buttons, or generic `Role::*` outside `crates/rv-ui-kit/src/components/`; zero growth in `CANVAS_EXCEPTION_CAPS` or `RAW_ROLE_EXCEPTION_CAPS`.
- **Rule 9 (`design_tokens.rs`)**: Zero raw color constructors outside `crates/rv-ui-kit/src/theme.rs`; zero raw `text_size(px(<lit>))` or non-const `px(<lit>)` outside `0`, `±1`, and named `const`s; `TOKEN_EXCEPTION_CAPS` stays empty.

### 9.3 Intentional Updates to Existing Tests

The following existing tests assert superseded layout/color behavior and must be updated intentionally alongside the implementation:

| Test File | Assertion Changed | Updated Contract |
| :--- | :--- | :--- |
| `crates/rv-core/src/tokens.rs` | Legacy Monochrome Pro hex assertions | Assert Amber Warm-Neutral Dark/Light tokens + new `wcag_aa_contrast_holds_for_both_themes` test. |
| `crates/rv-ui-kit/src/theme.rs` | `token_colours_match_the_former_ui_literals_in_both_themes`, `gpui_theme_shades_match_the_former_inline_derivations` | Assert new Amber Warm-Neutral `MonoTheme` & `paint_theme_colors` (`primary == accent_fill`, `tab_active == tab_active_bg`, etc.). |
| `crates/rv-ui/src/library/tests.rs` & `settings/tests.rs` | Default `auto_size_columns() == false` | Default `auto_size_columns() == true` (keep explicit toggle tests for switching to `false` and back). |
| `crates/rv-ui/src/tests.rs` (~L2023, ~L3370–3450) | `dock-left-drag-spacer` hit target; `top-titlebar` nested between left/right docks and `left dock owns traffic-light inset` | `top-titlebar` spans full window width at `y = IN_WINDOW_MENU_HEIGHT` above left & right docks and owns macOS traffic-light inset regardless of `left_open`. |
| `crates/rv-ui/src/dock/tests.rs` (~L406–432) | Top dock group header height `40px` + `drag-spacer` presence | All dock group headers uniformly `34px`, no `drag-spacer`. |
| `crates/rv-ui/src/tests.rs` (~L8077, ~L9659) | Clicking `player-locate`; reading `footer-audio-info` | Click `footer-title` to locate playing track; assert `player-locate` and `footer-audio-info` are absent while `footer-title` and `footer-meta` render cleanly. |

### 9.4 New Automated & Visual Verification Gates

1. **Unit & Component Tests**:
   - `rv-core`: `wcag_aa_contrast_holds_for_both_themes` (all Dark & Light token pairs ≥ 4.5:1).
   - `rv-ui-kit`: `ReelvoxAssets` loads brand SVGs + Studio icon overrides + falls back to Lucide `AllAssets`; `BrandMark` respects `reduce_motion`; `strip_tab` uses constant font weight and preserves `Role::Tab`; `TrackSlider` maintains constant `24px` outer bounds across rest/hover/focus/drag; `MonoKbd` renders `18px` height.
   - `rv-ui`: Full-width `TopTitlebar` geometry (LTR + RTL, docks open/closed); Dock Tab Strip empty-area right-click opens `add_menu` (all 8 `new_tab_entries()` plugins); Dock Tab right-click includes Open Panel submenu; Worklist tab bar renders zero stats text; Dock splitter 60-step drag still records **0 `AppRootView` renders** (Decision #5); Track table 60-step resize still records **0 parent renders** (Decision #6); `PlaybackProgressView` 60 Hz test still records **0 `UnifiedFooter` notifications/renders**.
2. **Offscreen Metal Retina Visual Verification (`playground --snap`)**:
   - Capture Dark + Light screenshots across `shell`, `settings` (`general` + `about`), `player-footer`, `track-properties`, `transcode`, `ai-chat`, `realtime-analyzers`, `spectrogram`, and `lyrics` (plus RTL `ar` check on `shell`), and visually inspect every PNG against the specifications in Sections 4–8 (the approved prototype is stored in the session artifact directory, not inside the repo).
3. **Repository Full Gate**:
   - Run `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 bash scripts/guardrails.sh --full` (plus `cargo test -p rv-ui --features test-support --test rendering` and legacy `gpui-pre` Clippy check).

---

## 10. Explicitly Left to the Builder

The following implementation details are deliberately left to the builder's engineering judgment, provided all contracts above hold:

1. **Icon Rasterization Pipeline**: Exact CLI toolchain (`rsvg-convert` / `resvg` / `qlmanage` / `sips` / `iconutil` / Python `Pillow`) used to rasterize `resources/icons/reelvox-app-icon.svg` into `icon.png`, `32x32.png`, `128x128.png`, `128x128@2x.png`, `icon.icns`, and `icon.ico`, as long as every output file is valid, crisp at Retina scale, and matches the dark-tile `NAB Hub V2 · Soft Flange` design.
2. **SVG Path Exactness for Studio Chrome Overrides**: Exact path coordinates for the `1.65px` stroke Lucide overrides (derivable directly from `gpui-kit-assets`'s Lucide SVGs with `stroke-width="1.65"`, plus filled rounded-corner variants for `play`, `pause`, `square`, `skip-back`, `skip-forward`).
3. **Spring Tuning**: Exact stiffness/damping values in `rv_ui_kit::motion` within a snappy pure-flat ~120–200 ms settle envelope (no bouncy overshoot).
4. **Module Decomposition**: How new code in `rv-ui-kit` or split submodules in `rv-ui` / `plugins/*` is organized internally to stay comfortably under the `1200` non-test line ceiling per file.
5. **Tab Overflow Chevron Visibility**: Whether the dock group header's `overflow` chevron button (`dock-group-{id}-overflow`) remains visible as a quick tab switcher alongside wheel/drag-panning or auto-hides when not overflowing — keep the stable element ID reachable if existing tests query `dock-group-*-overflow` (check existing dock tests before hiding it).
