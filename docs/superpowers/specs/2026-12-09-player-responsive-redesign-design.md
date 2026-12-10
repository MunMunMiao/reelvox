# Player Component Responsive Redesign

- **Date:** 2026-12-09
- **Status:** Approved (2026-12-09)
- **Scope:** `crates/rv-ui-kit` (reusable Layer-2 primitives), `crates/plugins/player` (4-archetype responsive player), `crates/rv-ui` (integration & rendering tests)

---

## 1. Intent & Why

`rv-plugin-player` is mounted as a freely resizable singleton `CanvasBlock` on Reelvox's `48 × 32` modular canvas (`ClassicWorkbench` `48×4`, `AcousticMastering` `48×4`, `PureListening` `18×24`, and arbitrary user-dragged spans).

The current two-mode implementation (`height < 120 || width >= height * 1.8` switching between `bar.rs` and `card.rs`) has four structural defects:

1. **The `480px` Bar cliff**: Crossing `480px` wide enables subtitle, `76px` of timestamps, and jumps `left.max_w` from `132px` to `260px` simultaneously, crushing the seek slider between `480px` and `~560px`, while `< 480px` drops controls across scattered `380 / 400 / 440` thresholds.
2. **Aspect-ratio dead zones**: Tall landscape blocks (`520 × 220`, `W/H = 2.36 ≥ 1.8`) render as a single-line `40px`-cover bar with huge vertical voids; short narrow blocks (`240 × 150`, `H ≥ 120` and `W/H < 1.8`) fall into the 5-row vertical Card and overflow vertically.
3. **Imbalanced Card composition**: Transport is asymmetric (`[Prev] [Play] [Stop] [Next]` with Play off-center), `Mode` crowds the bottom row beside `Mute` and the volume slider, and large cards (`PureListening ~470 × 560`) cap artwork at `128px` while `justify_between()` pulls the five sections apart into empty chasms.
4. **Static truncation, permanent volume clutter & underused space**: Long titles clip statically with `...` even while playing, persistent volume `%` text consumes space at rest, tight panes hide volume control instead of offering a popover, and spacious panes underuse available track metadata.

This redesign replaces the binary split with a continuous **4-archetype layout matrix**, uncapped fluid artwork, symmetric 5-button transport, drag-only volume feedback with tight-space popover fallback, progressive track metadata (split artist/album lines with wrapping + separate audio spec pills, zero queue counters), and smooth ping-pong marquee scrolling with dynamic edge fades for the track title while playing.

---

## 2. Goals, Non-Goals, and Anti-Goals

### Goals
- **Zero dead zones, zero overflow**: Every valid canvas span (`320×56` bar min, `200×240` card min, and intermediate blocks like `240×124`, `240×150`, `48×8` ≈ `187px`, `520×220`, `470×560`) fits strictly inside its measured pixel bounds with zero text overlap or clipping across LTR (`en-US`, `zh-Hans`) and RTL (`ar`).
- **Symmetric 5-button transport** (user decision): `[Mode] [Prev] [Play/Pause] [Next] [Stop]`, with Play/Pause centered (Prev/Next icons mirror in RTL via `flex_row_dir(cx)`).
- **Dedicated bottom volume row on cards (`≥ 200 × 220`)** (user decision): Volume owns the bottom row, visually restrained (`max_w: 220px` centered) so it never stretches awkwardly across wide cards.
- **Uncluttered, always-reachable volume control** (user decision):
  - Zero persistent volume `%` text at rest anywhere in the player.
  - Dragging the volume slider (or keyboard-adjusting while focused) shows a compact floating percentage badge above the slider thumb (`N%` or localized muted label at `0%`), disappearing on release.
  - Tight panes fold volume into a speaker button that opens an `AnchoredPopover` containing `[Mute] + [Volume slider]`.
- **Uncapped fluid artwork** (user decision): Artwork scales fluidly to fill remaining hero square space instead of capping at `128px`.
- **Rich progressive track metadata** (user decisions):
  - **Title**: Single line; when overflowing and **actively playing**, smoothly scrolls left-and-right with dynamic start/end edge fade gradients that disappear completely when flush with either end (resetting to start static ellipsis when paused or under `reduce_motion`).
  - **All other info (Artist, Album, Spec Badges)**: **Never marquee-scroll** — whenever text or spec chips exceed available width, they **wrap onto the next line** across every stage (with Artist & Album on separate lines whenever vertical budget allows, and a safe vertical line-cap per stage so pathological multi-hundred-character tags can never push transport controls outside the viewport).
  - **Separate audio spec badges**: Format (`FLAC`, `ALAC`, `WAV`, `MP3`, `DSF`, …), Bit Depth (`24-bit`), Sample Rate (`96 kHz` / `2.8 MHz`), Bitrate (`2840 kbps`), plus operational `CUE` and `Transcoding preview` / `Loading` badges — shown as individual pills, placed in the **right zone beside Volume** on wide bars (`ClassicWorkbench` `W ≥ 960`) and below Album in spacious cards.
  - **No queue counter** (`3/24`) anywhere.

### Non-Goals
- Modifying `rv-audio`, playback queue logic, `AppService::playback()`, or SQLite queries (every needed field is already present on `PlaybackUiSnapshot::{player_state, playing_track}`).
- Adding lyrics, EQ, queue drawer, or waveform scrubbing inside the player plugin.
- Changing canvas preset grid rects in `crates/rv-core/src/canvas/presets.rs`.

### Anti-Goals
- Never steal pointer drag capture or focus with the floating volume percentage readout while dragging.
- Never schedule animation frames when paused, when the title fits inside its container, or when `cx.reduce_motion()` is `true` (strict zero-idle-wakeup invariant).
- Never render a leading fade gradient when marquee scroll is at the start edge (`offset == 0`) or a trailing fade gradient when at the end edge (`offset == overflow`).
- Never violate `AGENTS.md` Rule 5 (`deferred(` / `anchored(` / raw `canvas(` in plugin crates) or Rule 9 (raw `px(<literal>)` / color channels outside `rv-ui-kit` / named `const`s).
- Never drop core element IDs (`player-root`, `player-title`, `player-cover-frame`, `player-previous`, `player-play-pause`, `player-stop`, `player-next`, `player-progress`, `player-elapsed`, `player-duration`, `playback-mode-trigger`, `player-mute`, `player-volume`, `player-error`, `player-error-dismiss`).

---

## 3. Architectural & Repository Constraints

1. **Verified `rv-ui-kit` Control Heights** *(calibrated against live source during builder review)*:
   - `TrackSlider`: fixed `CONTROL_H_SM = 24px` (asserted by `crates/rv-ui-kit/src/components/slider.rs:296` — kept intact).
   - Stacked `PlaybackProgressView`: `24px` slider + `2px` gap + `16px` (`LINE_HEIGHT_XS`) time row = **`42px`**. Inline `PlaybackProgressView`: **`24px`**.
   - `MonoButtonSize`: `Xs = 24px` (`CONTROL_H_SM`), `Sm = 28px` (`CONTROL_H_MD`), `Md = 32px` (`CONTROL_H_LG`).
   - `StatusBadge`: fixed `CONTROL_H_XS = 20px` (`crates/rv-ui-kit/src/components/badges.rs:86`).
   - Line heights: `LINE_HEIGHT_XS = 16px`, `LINE_HEIGHT_SM = 18px`, `LINE_HEIGHT_MD = 20px`.
   - Every height gate and `reserved_h` in §5 is derived directly from these exact heights plus `≥ 8–12px` vertical cushion for CJK/Arabic glyphs.
2. **Crate Boundaries & Guardrails (`AGENTS.md` §2, §4)**:
   - Layer-2 primitives (`CoverSize::Custom`, `TrackSlider::drag_badge`, `MarqueeText`) live in `crates/rv-ui-kit/src/components/` (`Tier 4`, exempt from Rule 5 overlay/canvas bans).
   - Player layouts live in `crates/plugins/player/src/` (`Tier 6`), `#![forbid(unsafe_code)]`, `[lints] workspace = true`, each file `<= 1200` non-test lines.
   - `.test_support()` precedes `.track_focus(&handle)` everywhere.
3. **Superseding Prior Test Contracts**:
   - `crates/rv-ui/tests/plugins/player.rs::player_omits_sample_rate_and_bitrate_badge` is replaced by progressive spec-badge tests verifying that `ClassicWorkbench` (`1280×820`) and `PureListening` (`1280×820`) render separate format/sample-rate/bitrate badges while compact/narrow panes omit them.
   - `crates/rv-ui/src/tests.rs` (lines 2364, 5268) and `crates/plugins/player/src/lib.rs` tests referencing permanent `player-volume-percent` are updated: rest state asserts `try_find("player-volume-percent").is_none()`, drag state verifies `player-volume-drag-readout`, and the i18n check at `tests.rs:2364` asserts localized labels on `player-volume` / `player-mute`.

---

## 4. Approaches Considered

| Approach | Summary | Trade-offs | Outcome |
| :--- | :--- | :--- | :--- |
| **A. 4-Archetype Continuous Matrix** | Partition `(W, H)` by actual pixel budgets into 4 archetypes: **Bar** (`H < 124`, 1-row slim or 2-row center), **Compact Mini-Card** (`124 ≤ H < 220`, narrow), **Landscape Split Deck** (`124 ≤ H < 280`, `W ≥ 360`, `W/H ≥ 1.45`), and **Vertical Deck Card** (`H ≥ 220`, uncapped fluid cover). Paired with tight-space `AnchoredPopover` volume, drag-only `%` pill, progressive metadata (right-zone specs in wide Bar), and Title-only `MarqueeText`. | Eliminates every dead zone (`480px` bar cliff, `520×220` tall-bar void, `240×150` short-card overflow, `470×560` card chasm), keeps `ClassicWorkbench` 90px bar spacious with 3-line left info + right-zone spec pills, and unifies 5-button transport across Bar and Cards. | **Selected** |
| **B. 2-Mode Enhanced (`Bar` + `Card`)** | Drop `W ≥ 1.8H`, split only at `H = 140`, add short-card header fallback and narrow-bar volume popover. | Fewer archetypes; however wide-medium spans (`520×220`) stay single-column centered with wasted horizontal room and a small height-constrained cover. | Rejected |
| **C. Single-Row DAW Bar + Split/Vertical Decks** | Keep `Bar` strictly single-row with combined `1:42/4:38` readout and top hairline progress `< 440px`. | Minimalist single scanline on wide bars; less seek-slider room in `480–680px` bars, harder hairline scrub target, and inconsistent transport grouping between Bar and Card. | Rejected |

---

## 5. Responsive Layout Matrix & Calibrated Pixel Geometry

### 5.1 Archetype Selection (`layout.rs`)

Given measured inner pane size `(w, h)` in logical pixels:

```rust
pub(crate) enum PlayerArchetype {
    /// H < 124: Horizontal bar (`two_row_center` when H >= 72 && W >= 420).
    Bar { two_row_center: bool },
    /// 124 <= H < 280 && W >= 360 && W >= H * 1.45: Left fluid cover + right deck.
    LandscapeSplit,
    /// 124 <= H < 220 (and not LandscapeSplit): Horizontal header + stacked controls.
    CompactCard,
    /// H >= 220 (and not LandscapeSplit): Vertical vinyl deck with uncapped fluid hero cover.
    VerticalCard,
}
```

Root element IDs (preserving `ClassicWorkbench` & `PureListening` host & rendering tests):
- `Bar` → `"player-bar-layout"`
- `CompactCard` → `"player-compact-card-layout"`
- `LandscapeSplit` → `"player-split-card-layout"`
- `VerticalCard` → `"player-card-layout"`

`PluginEntry::min_size_for_span((col_span, row_span))`:
- Bar-like spans (`row_span <= 6 || col_span >= row_span * 2`): `(320, 56)`
- Card-like spans: `(200, 240)`

### 5.2 Stage 1 — Horizontal Bar (`H < 124`)

#### 1A. Two-Row Center Bar (`72 <= H < 124 && W >= 420`)
Used by `ClassicWorkbench` (`48×4`, inner `~1266 × 90.5px` at `1280×820`), `AcousticMastering` (`48×4`), and half-width bars (`490×76`, `640×84`):
- Vertical padding: `SPACE_6` (`6px` top/bottom); horizontal padding: `SPACE_10` if `W < 520` else `SPACE_16`.
- **Left zone** (`flex_shrink_0`, width tiered: `136px` if `W < 540`, `196px` if `W < 720`, `256px` if `W < 960`, `300px` if `W >= 960`):
  - Fluid cover: `side = (h - 22.0).clamp(40.0, 60.0)`.
  - Track info (only Title uses `MarqueeText`; Artist/Album **wrap** cleanly inside the bar height):
    - `W < 460` → **Tier 0** (Title only, `MarqueeText`)
    - `460 <= W < 720 || H < 80` → **Tier 1** (Title `MarqueeText` + wrapping `Artist · Album` up to 2 lines, + inline operational badges `CUE` / `Transcoding` / `Loading`)
    - `W >= 720 && H >= 80` → **Tier 2** (Line 1: Title `MarqueeText`; Artist wrapping up to 2 lines; Album `(Year)` wrapping up to 2 lines when height permits + inline operational badges when right-zone specs are not shown; total bounded cleanly inside `h - 2*py` so `90.5px` ClassicWorkbench fits with zero overflow even when Artist or Album wraps).
- **Center zone** (`flex_1`, `min_w_0`, `max_w: 480px`, vertically centered 2-row stack, `gap: SPACE_2`):
  - Row 1: Symmetric transport `[Mode] [Prev] [Play/Pause] [Next] [Stop]` (`show_mode = show_stop = W >= 480`; `compact_buttons = W < 560`, i.e. Play `Sm 28px` / side `Xs 24px` when compact, Play `Md 32px` / side `Sm 28px` otherwise).
  - Row 2: Inline progress (`24px` tall): `[Elapsed (min_w 34)] [TrackSlider flex-1] [Duration (min_w 34)]`.
  - Total height: `32 + 2 + 24 = 58px` (+ `12px` pad = `70px <= 72px`!).
- **Right zone** (`flex_shrink_0`, aligned to end, `gap: SPACE_8`):
  - **Wide Bar Right-Zone Audio Specs (`W >= 960`)** *(User Decision 1A)*:
    - Renders separate spec badges horizontally before Volume: `[Format]` `[BitDepth]` `[SampleRate]` (plus `[Bitrate]` when `W >= 1100`), plus `[CUE]` and `[Transcoding preview]` / `[Loading]` when applicable.
    - Balances the left `300px` track info zone so the center transport stays visually centered on `1280×820` `ClassicWorkbench`, with zero 4-line vertical crowding!
  - **Volume control**:
    - `W < 600`: **Popover Volume** (`player-volume-trigger` opening `AnchoredPopover`).
    - `W >= 600`: **Restrained Inline Volume** (`[Mute (Sm 28px)] + [TrackSlider width = 68px if W < 860 else 84px]`, zero persistent `%`).

#### 1B. Slim Single-Row Bar (`H < 72 || W < 420`)
Used by minimum strip (`320×56`) and ultra-thin wide strips (`960×60`):
- Padding: `py: SPACE_4`, `px: SPACE_10` if `W < 520` else `SPACE_16`.
- **Left zone** (`flex_shrink_1`, `max_w: 116px` if `W < 420`, `168px` if `W < 600`, `240px` if `W >= 600`):
  - Fluid cover: `side = (h - 16.0).clamp(32.0, 40.0)`.
  - Info tier: `Tier 1` if `W >= 460 && H >= 58`, else `Tier 0`.
- **Center zone** (`flex_1`, `min_w_0`, single row):
  - Transport: `[Prev] [Play/Pause] [Next]` (`+ Mode & Stop` symmetrically when `W >= 580`; `compact_buttons = W < 720`).
  - Progress: Inline `TrackSlider flex-1` (`show_times = W >= 480`).
- **Right zone** (`flex_shrink_0`):
  - `W < 660`: **Popover Volume** (`AnchoredPopover`).
  - `W >= 660`: **Restrained Inline Volume** (`[Mute (Xs 24px)] + [TrackSlider width = 76px]`, zero persistent `%`).

### 5.3 Stage 2 — Compact Mini-Card (`124 <= H < 220`, not LandscapeSplit)
*(Builder-calibrated call: use inline `24px` progress below `H = 156` so `H = 124` fits with `10px` headroom without shrinking `TrackSlider`'s fixed `24px` hitbox.)*
- Padding: `SPACE_8` (`8px`). Vertical `justify_between`, `gap: SPACE_4` if `H < 156` else `SPACE_6`.
- **Row 1 (Horizontal Header)**: `[Cover side = 40px if H < 156 else 44px]` + `[Title MarqueeText + wrapping Artist·Album up to 2 lines (fits alongside the 40–44px cover with zero extra vertical cost)]` + (`[Popover Volume Trigger]` on end when `H < 200`).
- **Row 2 (Progress)**:
  - `124 <= H < 156`: **Inline progress (`24px`)** (`show_times = W >= 240`). Total height at `H = 124`: `16 + 38 + 24 + 28 + 8 = 114px <= 124px`.
  - `156 <= H < 220`: **Stacked progress (`42px`)**. Total height at `H = 156`: `16 + 40 + 42 + 32 + 12 = 142px <= 156px`.
- **Row 3 (Transport)**: Centered symmetric 5-button `[Mode] [Prev] [Play/Pause] [Next] [Stop]` (`compact_buttons = W < 240 || H < 156`).
- **Row 4 (Dedicated Volume, when `H >= 200`)**: Centered restrained inline volume (`[Mute (Xs 24px)] + [TrackSlider flex-1]`, `max_w: 200px`, zero persistent `%`). Total height at `H = 200`: `16 + 44 + 42 + 32 + 24 + 18 = 176px <= 200px`.

### 5.4 Stage 3 — Landscape Split Deck (`124 <= H < 280 && W >= 360 && W >= H * 1.45`)
*(Builder-calibrated call: matches live `24px` slider / `20px` badge / `32px` play button heights, including `48×8` `block-player-split` at `H ≈ 187px` and `520×220`.)*
- `pad = if H < 168 { SPACE_8 } else if H < 212 { SPACE_10 } else { SPACE_12 }`.
- **Left Column**: Fluid square Cover: `side = (h - 2.0 * pad).min(w * 0.42).max(84.0)`.
- **Right Column** (`flex_1`, `min_w_0`, vertically centered stack):
  - Let `right_w = w - side - 3.0 * pad`.
  - **`124 <= H < 168`**: Tier 1 (Title `MarqueeText` + wrapping `Artist · Album` up to 2 lines + operational badges) + `[Popover Volume Trigger]` in top-end; **Inline progress (`24px`)**; Compact 5-button Transport (`28px`). Total: `16 + 48 + 24 + 28 + 8 = 124px`.
  - **`168 <= H < 212`** *(covers `48×8` `H ≈ 187px`)*: Tier 2 (Title `MarqueeText`, wrapping Artist + wrapping Album bounded cleanly inside remaining header budget + operational badges) + `[Popover Volume Trigger]` in top-end; Stacked progress (`42px`); 5-button Transport (`32px`, compact if `right_w < 210`).
  - **`212 <= H < 236`** *(covers `520×220`)*: Tier 2 (Title `MarqueeText`, wrapping Artist & Album) + Stacked progress (`42px`) + 5-button Transport (`32px`) + **Dedicated bottom Volume row (`24px`, `Mute Xs 24px` + `TrackSlider flex-1`, `max_w: 200px`)**. (When `H >= 232 && right_w >= 230`, upgrades to **Tier 3** adding separate wrapped spec badges row.)
  - **`236 <= H < 280`**: Tier 3 (Title `MarqueeText`, wrapping Artist & Album + separate wrapped spec badges row) + Stacked progress + 5-button Transport + Dedicated bottom Volume row (`max_w: 200px`).

### 5.5 Stage 4 — Vertical Deck Card (`H >= 220`, not LandscapeSplit)
Covers `200×240` minimum cards, `270×320` side cards, `PureListening` (`~470×560`), and extra-large square/portrait decks (`580×680+`):
- `tight = w < 240.0 || h < 285.0`; `pad = if tight { SPACE_8 } else if h < 360.0 { SPACE_12 } else { SPACE_16 }`; `deck_max_w = 420.0`.
- **Info tier & wrapping**:
  - `w >= 260.0 && h >= 360.0` → **Tier 3** (Title `MarqueeText` + wrapping Artist + wrapping Album `(Year)` + separate wrapped spec badges; `compact_specs = w < 300.0`).
  - `w >= 220.0 && h >= 285.0` → **Tier 2** (Title `MarqueeText` + wrapping Artist + wrapping Album `(Year)` + operational badges).
  - Otherwise (`tight`) → **Tier 1** (Title `MarqueeText` + wrapping `Artist · Album` up to 2 lines + operational badges).
- **Uncapped Fluid Cover Calculation** *(calibrated against exact `rv-ui-kit` control heights + multi-line wrap budget)*:
  - `reserved_h` accounts for padding, all gaps, stacked progress (`42px`), 5-button transport (`28px` tight / `32px` normal), dedicated bottom volume row (`24px` tight with `Xs` mute / `28px` normal with `Sm` mute), and the active info tier including wrapped Artist/Album lines:
    - `tight` (Tier 1, 2-line wrapped `Artist · Album`): `reserved_h = 188.0`, `min_cover = 40.0` → at `200×240`, `cover_side = 52px`; at `200×220`, `cover_side = 40px` (zero vertical overflow even when `Artist · Album` wraps to 2 lines!).
    - Tier 2 (`H >= 285`, wrapped Artist + Album): `reserved_h = 240.0`, `min_cover = 56.0` → at `270×320`, `cover_side = 80px`.
    - Tier 3 (`H >= 360`, wrapped Artist + Album + wrapped spec badges): `reserved_h = if h >= 440.0 { 296.0 } else { 276.0 }`, `min_cover = 68.0` → at `260×360`, `cover_side = 84px`; at `PureListening 470×560`, `cover_side = 264px` (`> 2×` old `128px` with full room for wrapped Artist + Album + spec badges); at `580×680`, `cover_side = 384px`!
  - `cover_side = (w - 2.0 * pad).min(h - reserved_h).max(min_cover)` — **no upper cap**.
  - Requests `services.cover_full(...)` (with thumbnail fallback while decoding) whenever `cover_side > 64.0`.
- **Two-Zone Vertical Composition**:
  - **Top Hero (`flex_1`, `min_h_0`, centered)**: Fluid Cover + Centered Track Info (`max_w: 420px`, `title_size = FONT_SIZE_LG` if `cover_side >= 180` else `FONT_SIZE_SM` if `tight` else `FONT_SIZE_MD`).
  - **Bottom Control Deck (`flex_shrink_0`, `w_full`, `max_w: 420px`, cohesive spacing)**:
    1. Stacked Progress (`42px`)
    2. Centered symmetric 5-button Transport `[Mode] [Prev] [Play/Pause] [Next] [Stop]` (`compact_buttons = tight`)
    3. Dedicated bottom Volume row: centered restrained inline volume (`[Mute] + [TrackSlider flex-1]`, `max_w: 220px`, zero persistent `%`).

---

## 6. Cross-Cutting Interaction & Component Specifications

### 6.1 Progressive Track Metadata (`metadata.rs`)

All fields read directly from `PlaybackUiSnapshot` (`player_state` + `playing_track`):

- **Format badge** *(builder-review call)*: Reuse `rv_ui_kit::format::format_codec_label(container, codec, false)` so player and library table agree (`FLAC`, `ALAC`, `WAV`, `AAC`, `WMA`, `DSF`, `MP3`, etc.), omitting the badge whenever the result is `"—"` or `"UNKNOWN"`.
- **Separate Spec Badges** (individual `StatusBadge` chips, never merged into one string):
  1. **Format**: `format_codec_label(...)` (`BadgeVariant::Neutral`, monospace)
  2. **Bit Depth**: `{bit_depth}-bit` when `bit_depth > 0` (`BadgeVariant::Neutral`, monospace)
  3. **Sample Rate**: `>= 1_000_000` formatted as `{mhz:.1} MHz` (trimming `.0`), otherwise `{khz} kHz` using `rv_ui_kit::format` rounding (`44.1 kHz`, `96 kHz`) (`BadgeVariant::Neutral`, monospace)
  4. **Bitrate**: `{bitrate} kbps` when `bitrate > 0` and not `compact_specs` (`BadgeVariant::Neutral`, monospace)
  5. **CUE**: `"CUE"` when `playing_track.cue_path.is_some()` (`BadgeVariant::Cue`)
  6. **Transcoding / Loading**: `"player.transcodingPreview"` / `"player.loading"` when `is_transcoded` or `status == Loading` (`BadgeVariant::Cue`, id `"player-transcode-badge"`)
- **Operational badge continuity** *(builder-review fix)*: `CUE` and `Transcoding preview` / `Loading` remain visible across **Tier 1, Tier 2, and Tier 3** (never disappearing between Tier 1 and Tier 3).
- **Non-title wrapping** *(user decision)*: **Only the Title uses `MarqueeText`.** Artist, Album, combined `Artist · Album`, and spec badge rows **always wrap** when wider than their container across all stages (using `whitespace_normal()` with a per-stage vertical max-height / line-cap guard — 2 lines in bars/compact stages, up to 3 lines in tall spacious cards — so extreme metadata never pushes transport controls outside the viewport). Spec badge rows use `flex_wrap()` so badges flow cleanly to a second line rather than clipping.
- **Zero queue info**: Never display queue index or queue length anywhere.

### 6.2 Volume Control & Drag-Only Percentage Readout (`volume.rs` + `rv-ui-kit::TrackSlider`)

1. **Zero persistent `%`**: No static `player-volume-percent` element at rest.
2. **Drag-only floating badge on `TrackSlider`** (`crates/rv-ui-kit/src/components/slider.rs`):
   - Builder method `.drag_badge(id: &'static str, text: SharedString, aria_label: SharedString)`.
   - Rendered **only** while `*drag.read(cx)` is true OR while `keyboard_focused` is true (never on passive hover or rest).
   - Styled as a compact high-contrast floating pill (`bg(theme.fg)`, `text_color(theme.bg)`, `FONT_SIZE_XS`, `tabular_font_features()`, `px(SPACE_6)`, `py(SPACE_2)`, `rounded(RADIUS_SM)`) anchored above the slider thumb via an unclipped non-interactive overlay layer inside `rv-ui-kit/src/components/slider.rs` (zero pointer/focus interception).
   - Player volume readout ID: `"player-volume-drag-readout"`.
3. **Tight-space Volume Popover (`AnchoredPopover`)**:
   - Trigger ID: `"player-volume-trigger"` (`MonoButton::icon_only`, speaker icon reflecting `muted || gain <= 0.0`, `active_toggle(muted || popover_open)`).
   - Opens `AnchoredPopover` (`id: "player-volume-popover"`, `prefer_above(true)`, `align(PopoverAlign::End)`) containing a single compact row (`w: 152px`): `[Mute button ("player-mute")] + [TrackSlider ("player-volume") flex-1 with drag_badge]`.
   - Dismisses on outside click, `Escape`, or automatically when pane resizes into an inline-volume stage.

### 6.3 Smooth Ping-Pong Title Marquee with Dynamic Edge Fades (`crates/rv-ui-kit/src/components/marquee_text.rs`)

Reusable Layer-2 component `MarqueeText` exported from `rv_ui_kit::components`, used **exclusively for the Track Title (`player-title`)**:
- **Inputs**: `id: ElementId`, `text: SharedString`, `active: bool` *(driven by `display.playing` — User Decision 2A)*, `font_size: Pixels`, `font_weight: FontWeight`, `color: Hsla`, `fade_bg: Hsla` (`theme.bg`), `centered: bool`, `rtl: bool`.
- **Overflow measurement**:
  - Measures shaped single-line width via `window.text_system().shape_line(...)` and records container width in keyed state via `.on_prepaint(...)`.
  - `overflow = (content_width - container_width).max(0.0)`.
- **Zero-wakeup & Pause / Reduce-Motion behavior**:
  - When `!active || overflow <= 1.0 || !crate::motion::should_animate(cx)`: renders standard clipped single-line text at `offset = 0` with ellipsis truncation, **no edge fade gradients**, and **zero animation frames scheduled**.
- **Ping-Pong Motion Curve** (when `active && overflow > 1.0 && motion::should_animate(cx)`):
  - `DWELL_SECS = 1.5`, `SCROLL_SPEED_PX_PER_SEC = 32.0`, `travel_secs = (overflow / 32.0).max(1.2)`.
  - Cycle (`2 * DWELL_SECS + 2 * travel_secs`): dwell at `0` (`1.5s`) → smooth eased-end glide `0 → overflow` (`travel_secs`) → dwell at `overflow` (`1.5s`) → smooth eased-end glide `overflow → 0` (`travel_secs`) → repeat.
  - RTL mirrors cleanly (`+offset` instead of `-offset`).
  - Animation key includes `(id, text_hash, quantized_overflow)` so changing tracks or resuming resets cleanly to `offset = 0`.
- **Dynamic Edge Fade Gradients** *(user decision)*:
  - Uses GPUI `linear_gradient` (matching `tabs/horizontal.rs:303`) with width `EDGE_FADE_W = SPACE_12` (`12px`) and zero hitbox interception:
    - **Start edge fade** (left in LTR / right in RTL): opacity scaled by `start_alpha = (offset / 8.0).clamp(0.0, 1.0)` → **completely hidden (`0.0`) when flush at start (`offset <= 0.5px`)!**
    - **End edge fade** (right in LTR / left in RTL): opacity scaled by `end_alpha = ((overflow - offset) / 8.0).clamp(0.0, 1.0)` → **completely hidden (`0.0`) when flush at end (`remaining <= 0.5px`)!**
- **Clipping & UI-tree audit safety**:
  - Strict `ContentMask` / `overflow_hidden()` containment keeps both painted pixels and recorded test bounds strictly inside the container box.

### 6.4 Fluid Cover Art (`crates/rv-ui-kit/src/components/cover_art.rs`)

- Add `CoverSize::Custom(u16)` (quantized to multiples of `2px` or `4px`, min `16px`, using `theme.radius_lg` for `>= 120`, `theme.radius_md` for `32..120`, `2.0` below `32`).
- Existing `Xs / Sm / Md / Lg / Xl` variants remain untouched.
- `cover_body` placeholder icon scales proportionally `(side * 0.36).clamp(10.0, 56.0)`.

---

## 7. Planned Code Structure

1. **`crates/rv-ui-kit/src/components/`**:
   - `cover_art.rs`: `CoverSize::Custom(u16)` + proportional placeholder icon + unit test.
   - `slider.rs`: `.drag_badge(...)` floating drag-only readout pill on `TrackSlider` + unit test (absent at rest/hover, present during drag/keyboard focus, disappears on release, keeps fixed `24px` hitbox).
   - `marquee_text.rs` (new): `MarqueeText` with ping-pong animation, dynamic start/end edge fade gradients (`start_alpha == 0` at start, `end_alpha == 0` at end), zero wakeups when `!active` / fitting / `reduce_motion`, RTL mirror, and unit tests.
   - `mod.rs`: Export `MarqueeText`.
2. **`crates/plugins/player/src/`**:
   - `layout.rs` (new): `PlayerArchetype`, pure breakpoint/cover-sizing/info-tier/volume-mode solver + exhaustive table-driven geometry tests.
   - `metadata.rs` (new): Metadata extraction via `rv_ui_kit::format::format_codec_label`, sample-rate/bit-depth/bitrate badge builders, Title-only `MarqueeText` + wrapping Artist/Album renderer.
   - `volume.rs` (new): Restrained inline volume bar + `AnchoredPopover` volume popup + drag badge formatting.
   - `bar.rs`: `SlimSingleRow` and `TwoRowCenter` bar layouts (with right-zone specs at `W >= 960`).
   - `compact_card.rs` (new): `CompactCard` (`124..219` narrow).
   - `split_card.rs` (new): `LandscapeSplit` (`124..279`, `W >= 360`, `W/H >= 1.45`).
   - `card.rs`: `VerticalCard` (uncapped fluid cover, 2-zone vertical composition, symmetric 5-button transport, dedicated bottom volume row).
   - `progress.rs`: Existing 60fps virtual-clock scrubbing (unchanged `24px` slider / `42px` stacked contract).
   - `lib.rs`: Slimmed orchestration, volume popover state, shared symmetric 5-button transport renderer, unit tests.
3. **Tests**:
   - `crates/plugins/player/src/lib.rs`: Full coverage across all 4 archetypes (`320×56`, `490×76`, `640×84`, `960×90`, `1266×90`, `240×124`, `240×150`, `520×220`, `200×220`, `200×240`, `470×560`), popover volume open/close, drag-only percentage readout, Title marquee playing-vs-paused wakeups, split Artist/Album + separate spec badges, zero queue info, RTL containment.
   - `crates/rv-ui/tests/plugins/player.rs`: Replace `player_omits_sample_rate_and_bitrate_badge` with progressive spec-badge coverage on `ClassicWorkbench` & `PureListening`; assert 5-button transport order and zero text overlap across presets & locales.
   - `crates/rv-ui/src/tests.rs`: Update lines `2364` and `5268` for removal of permanent `player-volume-percent`.
   - `crates/rv-ui/tests/rendering.rs`: Verify GPU offscreen rendering for `ClassicWorkbench` (`player-bar-layout`), `block-player-split` (`48×8`), and `PureListening` (`player-card-layout`).

---

## 8. Left to the Builder

- Exact quantization step (`2px` vs `4px`) for `CoverSize::Custom(u16)` to keep `COVER_IDS` compact during live drag resizing.
- Whether `MarqueeText` uses a custom GPUI `Element` or an `overflow_hidden()` wrapper with `with_animation` + two `canvas` edge-fade quads (as in `tabs/horizontal.rs:297`), whichever ensures pixel-exact clipping and zero false positives in `ui_tree_audit`.
- Exact line-clamp helper for wrapped Artist/Album (`line_clamp(2)` if available on GPUI `Styled`, otherwise `overflow_hidden().max_h(LINE_HEIGHT * 2.0)`).
- Reusing existing `player.volume` / `player.volume.muted` i18n keys (no new catalog keys required unless a distinct label is added, in which case all 10 locale JSONs in `crates/plugins/player/messages/` must be updated together).
