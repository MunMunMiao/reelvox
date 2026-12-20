# AGENTS.md — Reelvox Engineering & AI Agent Handbook

This document is the authoritative engineering contract for human contributors and AI coding agents working in `reelvox`. Every rule below reflects the live pure-Rust GPUI desktop workspace and is enforced by `scripts/guardrails.sh` and `.github/workflows/ci.yml`.

---

## 1. Architecture & Repository Truth

`reelvox` is a pure-Rust (edition **2024**, `resolver = "3"`) native desktop audio library manager, tag/artwork editor, audio player, batch transcoder, and AI assistant:

- **UI shell**: `gpui-kit` `1.0.0` (`default-features = false`, pure `GPUI + gpui-base` without `gpui-component`; default `gpui-fast` `0.1.23` backend) + optional `gpui-devtools` `0.8.0` on `gpui` `0.3.0` (`crates/rv-ui`, binary `reelvox`).
- **Built-in plugins** use the `PluginModule` / `PluginEntry` traits, contribution manifests, and host services from `crates/rv-plugin-api` (Tier 6), consuming headless CDK primitives & tokens from `crates/rv-ui-kit` (Tier 4) and styled Layer-2 components from `crates/rv-components` (Tier 5). `crates/plugins/*` (Tier 7, packages `rv-plugin-*`) contains the 13 compiled-in `library`, `player`, `chat`, `cover-viewer`, `properties`, `transcode`, `lyrics`, `dsp`, `forensics`, `peak-meter`, `spectrum`, `oscilloscope`, and `spectrogram` plugins. Their registry lives in `crates/rv-ui/src/plugins/`.
- **AI runtime**: `rig` `0.47.2` + `rig-rmcp` `0.47.2` (`crates/rv-ai`), supporting Anthropic, OpenAI (Responses & Chat Completions), and Google Gemini, 100% SQLite-persisted user/remote skills + bundled read-only built-in skills (`assets/skills/`), unified 3-mode network proxy (`Direct / System / Custom`), and visual Streamable HTTP/HTTPS MCP servers with `Auto` auth discovery and 3-state tool approval.
- **Storage & secrets**: `rusqlite` `0.43.0` (`bundled-full`, `crates/rv-db`) and OS keyring + AES-GCM secret storage (`crates/rv-secrets`). Note: `[patch.crates-io]` maps `rig-sqlite` to `crates/rig-sqlite-compat` so `rig` never pulls a conflicting `libsqlite3-sys`.
- **Metadata & media**: Static TagLib `2.3.2` + `utfcpp` via a safe C++17 FFI wrapper (`crates/rv-taglib`, submodule `taglib/`), plus external audio-only LGPL `2.1+` `ffmpeg` and `ffprobe` sidecar binaries (`crates/rv-media`, `scripts/build-ffmpeg/`).
- **Audio playback**: `rodio` `0.23.0` / `cpal` `0.18.2` with biquad parametric EQ, cover cache, and FFmpeg raw-PCM fallback (`crates/rv-audio`). The queue holds track ids only; `rv-app` installs the `TrackResolver` that turns an id into a playable `AudioTrackSource` (failures are a typed `TrackResolveError`).
- **Shared policies (`crates/rv-core`)**: every crate applies one definition of each cross-cutting rule — content hashes (`hash`: BLAKE3 track identity, `cover_hash`, cover-cache versions), the loopback host list (`net::is_loopback_host`, decision #23), wire timestamps (`time::now_iso`), tag-value validation (`tag_value`, decision #22), `i64` id sets (`id_set`), ECMAScript number semantics inherited from the wire contract (`js`), and design tokens (`tokens`).

> **Historical docs warning**: There is **no** Tauri (`src-tauri`), Electron, Node/npm, Vite, React, Paraglide, or `rv-api` crate in the active workspace. Treat `docs/desktop-redesign.md` and `docs/README-desktop.md` as historical design notes only.

Decisions that have been made and rejected are recorded in
[`docs/project-decisions.md`](docs/project-decisions.md). Read it before proposing an
architectural change; a PR re-proposing a rejected decision will be closed with a link to it.

### Submodule Prerequisite

`crates/rv-taglib` compiles TagLib `2.3.2` and nested `taglib/3rdparty/utfcpp` from source:

```bash
git submodule update --init --recursive
```

---

## 2. Crate Dependency Tiers & Isolation Rules

Workspace dependencies form a strict downward DAG with **zero cycles** (enforced in `<200ms` by `xtask/src/rules/dag.rs`):

| Tier | Crate(s) | Allowed Internal Dependencies | Key Responsibility & Boundary |
| :--- | :--- | :--- | :--- |
| **Tier -1 (tooling)** | `xtask` | *None* | Repository guardrails; no product crate may depend on tooling. Excluded from default builds. |
| **Tier 0** | `rv-core` | *None* | Domain contracts, wire types, layout metrics, design tokens, and the shared `hash` / `net` / `time` / `tag_value` / `id_set` / `js` policies. |
| **Tier 0** | `rv-taglib` | *None* | **Sole FFI crate** (`native/rv_taglib.cpp`). Exposes 100% safe Rust APIs. |
| **Tier 0** | `rig-sqlite-compat` | *None* | `[patch.crates-io]` `rusqlite` `0.43` compatibility stand-in. |
| **Tier 1** | `rv-i18n` | `rv-core` | Compile-time merged 10-locale host and plugin catalogs and native menu copy. |
| **Tier 1** | `rv-db` | `rv-core` | SQLite connection PRAGMAs, every table's migrations, BLAKE3 track identity, and all SQL on the library and settings tables: repository, selection summaries (`summarize_selection`), scan-state reads and path respelling (`scan_state`), worklist order/paste/membership (`worklist_order`), view counts (`library_stats`), and `shared_rows` for other crates' transactions (decision #28). |
| **Tier 1** | `rv-secrets` | `rv-core` | OS keyring & encrypted secret storage, non-destructive secret-backend capability probe, frontend log files and the redacted diagnostics export. |
| **Tier 1** | `rv-codec` | `rv-core` | Pure-Rust lossless/DSD/SACD/RF64/W64 decoders & encoders and cross-platform FFmpeg/native codec capability probing. |
| **Tier 1** | `rv-dsp` | `rv-core` | Zero-allocation 64-bit `f64` ordered 10-processor DSP pipeline, 5-algorithm Sinc/FFT/NOS resampler, and dither quantization. |
| **Tier 2** | `rv-media` | `rv-core`, `rv-taglib`, `rv-db` | Parallel scanner with a streaming batch writer (`scan_writer`), CUE sheets, tag/artwork writes and the edit journal, batch rules (ECMAScript regex in `js_regex`), FFmpeg probe/transcode. |
| **Tier 2** | `rv-audio` | `rv-core`, `rv-taglib` | Real-time `rodio`/`cpal` output, biquad DSP/EQ, FFmpeg PCM fallback, bounded cover cache. Never searches for binaries or reads the library itself. |
| **Tier 2** | `rv-ai` | `rv-core`, `rv-db`, `rv-secrets` | LLM adapters, library tools and their output caps, CJK-aware compaction, session persistence, skills, HTTP/OAuth MCP and MCP JSON import, provider/MCP URL policy. |
| **Tier 3** | `rv-app` | Tiers 0–2 | Headless-testable `AppService` with narrow UI methods (`transport()`, worklist and UI reads; engine handles only behind `test-support`, decision #30), RPC/command dispatch, telemetry. Issues no SQL. |
| **Tier 4** | `rv-ui-kit` | `rv-core`, `rv-i18n` + `gpui-kit` | Headless CDK primitives (`cdk`), archival design tokens, `MonoTheme`, elevation, motion, and vector icons. |
| **Tier 5** | `rv-components` | `rv-core`, `rv-ui-kit` + `gpui-kit` | Styled archival matte Layer-2 GPUI components built on `gpui_kit::base` and `rv_ui_kit::cdk`. |
| **Tier 6** | `rv-plugin-api` | `rv-ui-kit`, `rv-components`, `rv-core`, `rv-i18n`, `rv-app` + `gpui-kit` | Plugin trait, contribution manifests, and host services. |
| **Tier 7** | `rv-plugin-*` (`crates/plugins/*`) | `rv-plugin-api`, `rv-ui-kit`, `rv-components`, `rv-app`, Tiers 0–2 for types and pure functions + `gpui-kit` | Built-in dock panes, commands, menu contributions, and plugin settings pages. |
| **Tier 8** | `rv-ui` | Tiers 0–7 + `gpui-kit` (+ optional `gpui-devtools` on `gpui-pre`) | Workbench shell, built-in plugin registry, dialogs, menus, `reelvox` binary. |

### Non-Negotiable Isolation Invariants

1. **GPUI confinement** applies to every dependency kind, including `[dev-dependencies]` and `[build-dependencies]`. Only UI-layer crates may depend on `gpui*` (`rv-ui-kit`, `rv-components`, `rv-plugin-api`, `rv-plugin-*`, and `rv-ui`).
2. **Engine independence**: `rv-media`, `rv-audio`, and `rv-ai` **MUST NEVER** depend on `rv-app` or cross-depend on one another. Cross-engine workflows belong in `rv-app`.
3. **`#![forbid(unsafe_code)]` everywhere except `rv-taglib`**:
   - Every workspace crate `src/lib.rs` and `src/main.rs` outside `crates/rv-taglib` **MUST** declare `#![forbid(unsafe_code)]` at crate root, and zero `unsafe` blocks may appear anywhere outside `crates/rv-taglib/`.
   - `crates/rv-taglib` confines all `unsafe` FFI internally, catches all C++ exceptions across the `extern "C"` boundary in `native/rv_taglib.cpp`, disables TagLib global string management, and **never** exports `pub unsafe fn`.
   - Every workspace member (including `xtask`) and the patched, non-member `crates/rig-sqlite-compat` inherit the workspace lints via `[lints] workspace = true` (see §5, *Lint & error conventions*).
4. **Plugin isolation** applies to every dependency kind. Plugins may never depend on `rv-ui` or one another. They may use engine crates for types and pure functions only. Engine operations go through `AppService`'s narrow methods (decision #30), and cross-plugin commands and tabs go through `PluginHost`.

### Add a built-in plugin

1. Create `crates/plugins/<id>/` with a `Cargo.toml` for package `rv-plugin-<id>` that declares `[lints] workspace = true` and a `test-support` feature. Add `src/lib.rs` with `#![forbid(unsafe_code)]` and `pub fn plugin()`, plus a `messages/` directory for its catalogs.
2. Register the crate in the root `[workspace.dependencies]` and add `rv-plugin-<id>.workspace = true` to `crates/rv-ui/Cargo.toml`. Forward `rv-plugin-<id>/test-support` from `rv-ui`'s `test-support` feature.
3. Add one entry to `builtin_plugins()` in `crates/rv-ui/src/plugins/mod.rs`, following `rv_plugin_cover_viewer::plugin()`.
4. Add the plugin's UI tests in `crates/rv-ui/tests/plugins/<id>.rs` and register the module in `crates/rv-ui/tests/plugins.rs`.

---

## 3. Build Profiles, DevTools Workflow & `target/` Size Hygiene

### Cargo Profiles (`Cargo.toml`)

- **`dev` / `test` (default)**: `debug = 0` with `[profile.dev.package."*"] opt-level = 2`. Full DWARF debuginfo on a GPUI + `rig` workspace bloats `target/` past **21 GB**; `debug = 0` cuts `target/` by ~75–80% and speeds linking while keeping `#[track_caller]` panic/assertion locations and GPUI inspector metadata intact.
- **`dev-fast` (`--profile dev-fast`)**: `inherits = "dev"`, `debug = 0`, `codegen-units = 64` for fast daily GPUI UI iteration (uses the default `gpui-fast` backend):
  ```bash
  cargo build -p rv-ui --profile dev-fast
  ```
- **`perf` (`--profile perf`)**: `inherits = "release"`, `lto = false`, `codegen-units = 16`, `debug = 1` for `samply` / Instruments / `perf` flamegraphs with line tables:
  ```bash
  cargo build --bin reelvox --profile perf
  ```

### Disk-Space Hygiene (Mandatory for Agents & Parallel Worktrees)

1. Prefix non-interactive / agent / CI `cargo` commands with:
   ```bash
   CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0
   ```
2. Scope checks and tests to the crate(s) you are editing (`cargo test -p rv-db`, `cargo clippy -p rv-audio --all-targets -- -D warnings`) before running full-workspace gates.
3. In temporary or parallel git worktrees, run `rm -rf target` inside that worktree before handing off or deleting the worktree.

### GPUI DevTools (`⌘⌥I`) & Standalone Playground

- **Live Inspector & Profiler**:
  ```bash
  # Default gpui-fast backend (uses gpui-kit's built-in inspector + profiler)
  cargo run -p rv-ui --profile dev-fast --features devtools

  # Upstream gpui 0.3.0 backend with gpui-devtools 0.8.0 (adds Keyboard tab)
  cargo run -p rv-ui --profile dev-fast --no-default-features --features devtools
  ```
  Open **View → Toggle Developer Tools** or press **`⌘⌥I`** (macOS) / **`Ctrl+Shift+I`** (Linux/Windows):
  - **Element tab**: Pick elements in the live window to inspect computed bounds, flex sizing, overflow clipping, and padding.
  - **Keyboard tab** (`gpui-devtools` via `--no-default-features --features devtools`): Inspect active `key_context` scopes, focus handles, and bound actions when debugging shortcuts or modal focus traps.
- **Fast Isolated Scene Playground (`crates/rv-ui/examples/playground.rs`)**:
  Render isolated `rv-ui` scenes (`shell`, `settings`, `player-footer`, `track-properties`, `transcode`, `ai-chat`) with deterministic in-memory fixtures in ~1s, or capture offscreen PNGs headlessly:
  ```bash
  cargo run -p rv-ui --example playground --features devtools,test-support -- \
    --scene shell --theme dark --locale en-US --size 1280x820 --snap /tmp/shell-dark.png
  ```

---

## 4. 100% GPUI Kit (`1.0.0`) Testing & UI Quality Contract

UI components and integration tests must follow `gpui-kit` `1.0.0` testing semantics. The UI source roots are `crates/rv-ui/src/`, `crates/rv-ui-kit/src/`, `crates/rv-components/src/`, `crates/rv-plugin-api/src/`, and `crates/plugins/*/src/`.

Before editing any GPUI view or component, read `.agents/skills/ui-component-primitives/SKILL.md`; `.claude/skills/ui-component-primitives/SKILL.md` is its mandatory byte-identical mirror, checked by Rule 9.

1. **`.test_support()` BEFORE `.track_focus(&handle)` (CRITICAL)**:
   - Import `gpui_kit::TestSupportExt` (or `gpui_kit::test::TestSupportExt`) and call `.test_support()` on identified interactive elements **before** `.track_focus(&handle)` on the same builder chain:
     ```rust
     div()
         .id("my-control")
         .test_support()           // MUST come first!
         .track_focus(&self.focus) // Observed focus binding registered cleanly
     ```
   - Calling `.track_focus(&handle)` before `.test_support()` causes `ElementSnapshot::focused()` to report `<binding missed>` and fails `scripts/guardrails.sh` (Rule 3).
   - When wrapping a `gpui-kit` native base inside a custom component, forward both `interactivity()` and public `track_focus` to the inner observed base.

2. **Scoped Queries, Stable IDs & Immutable `ElementSnapshot`s**:
   - Write UI tests with `#[gpui_kit::test]` and `gpui_kit::test::{TestWindowExt, TestAppContextExt, TestQueryExt, TestEventExt, ElementSnapshot}`.
   - Query by stable component IDs rather than localized copy; disambiguate repeated subtrees with `window.within("scope-id")` (`find`, `try_find`, `elements()`, `find_by_label`, `find_all_by_role`).
   - `ElementSnapshot` is immutable: always re-query (`window.find(...)`) after `click`, `click_at`, `press`, `input`, or `render_frame`. Remember `Option<bool>` states mean *unreported* when `None`, not `false`.
   - Use `press` for native key commands (`Enter`, `Escape`, `Tab`, shortcuts) and `input` for typed characters; use `gpui_kit::test::TestInput` (UTF-16 code-unit ranges) when testing IME preedit/composition (`compose_text`, `commit_text`, `unmark_text`).

3. **Painted Text, Deterministic Images & Virtual-Clock Waits**:
   - Accessibility `label` and `value` do **not** prove text was visibly painted or unclipped. Use `gpui_kit::base::test_support::{snapshots, texts}` (`texts(window)`) and geometric layout audit helpers (`assert_no_unexpected_text_overlap`, `assert_within_viewport`, `assert_visible_not_clipped`) across LTR (`en-US`, `zh-Hans`) and RTL (`ar`) locales and narrow/standard viewports.
   - Use `sized_image_source(width, height)` in tests for deterministic cover-art and markdown image geometry without filesystem decoding flakiness.
   - Use `TestAppContextExt::wait_for` virtual-clock waits for pure GPUI async/deferred UI transitions instead of `std::thread::sleep` (only poll real wall time when awaiting external Tokio/OS worker threads).

4. **Test Scheduling (`.config/nextest.toml`)**:
   - CI and `--full` run `cargo nextest run --workspace --profile ci -E 'not binary(=rendering)'`. Tests run fully parallel except the serial `media-tools` group: tests that launch FFmpeg/FFprobe or open a real audio device, selected by binary and module path (`decoder::ffmpeg`, `player::tests::{seek,transport}`, `rv-media` `tests::{cue_scan,edit_batch,…}`, `rv-app` `tests::{e2e,…}`, all of `rv-taglib`). Put a new FFmpeg test in one of those modules rather than adding a name to the config.
   - Plugin UI tests share `crates/rv-ui/tests/plugins.rs`. Run them with `cargo test -p rv-ui --features test-support --test plugins`. Each plugin's `test-support` feature exposes its test hooks to this harness.
   - CI and `--full` also run `cargo nextest run --locked -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'`. The `media-tools` group selects `binary(=plugins) & test(/^(transcode|properties)::/)` in `rv-ui`. `nextest_media_tools_filter_covers_every_ffmpeg_plugin_test` checks coverage for tests that reach `require_media_tool`.
   - The audio state-machine tests (`player::tests::{simulated,realtime,sources}`) run on the virtual clock (decision #13) and stay parallel; `real_device` tests and wall-clock benchmarks are `#[ignore]` and run only with `--run-ignored`.

5. **Offscreen GPU Pixel Probes (`crates/rv-ui/tests/rendering.rs`)**:
   - Real Metal (macOS) and WGPU/Vulkan (Linux) offscreen pixel verification runs via `HeadlessAppContext::with_platform(..., gpui_kit::platform::current_headless_renderer)` + `cx.capture_screenshot(handle)`:
     ```bash
     cargo test -p rv-ui --features test-support --test rendering
     ```
   - Set `RV_RENDERING_DUMP_DIR=/tmp/rv-render-dump` to write captured PNGs and amplified `|a - b| * 4` red pixel-diff heatmaps when diagnosing theme contrast, focus rings, or CJK/RTL text wrapping. (Skipped cleanly on Windows where GPUI `0.3.8` has no headless renderer.)

6. **Module Size Discipline (No New God-Files)**:
   - Every production Rust module in the UI source roots stays `<= 1200` non-test lines (`xtask/src/rules/ui_drift.rs`). When a dialog, pane or state slice approaches the limit, split it by responsibility into submodules (see `crates/rv-ui/src/state/`, `crates/plugins/library/src/`, and `crates/plugins/properties/src/batch/`), re-exporting from the parent so call sites keep their paths.

### Pure `GPUI + gpui-base + rv-ui-kit + rv-components` Component-First Contract (Zero `gpui-component`)

- `gpui-component` (`gpui_kit::component`) is **permanently removed and banned** across all workspace manifests and UI sources (Decision #34, enforced by `xtask` Rules 1 & 5). `gpui` provides layout and styling; `gpui-base` (`gpui_kit::base`) provides headless accessible primitives; `crates/rv-ui-kit` provides headless CDK primitives (`rv_ui_kit::cdk`), theme, elevation, motion, and icons; `crates/rv-components` provides 100% of Reelvox's archival matte styled Layer-2 components.
- Contributors and AI agents **MUST compose UI from `rv_components` (plus `rv_ui_kit::{theme, elevation, motion, icon}` and headless `gpui_kit::base::RadioGroup` / `Scrollbar` / `VirtualList`)** instead of hand-rolling generic controls, borders, shadows, or durations:
  - **Buttons & chrome** — `MonoButton` (`Primary`, `Secondary`, `Ghost`, `Danger`, `DangerSoft`, `DangerGhost`, `Accent`, `Subtle`, `Field`, `Plain`; `Xs 22px`, `Sm 26px`, `Md 30px`; `.build(&theme, cx)` with `.dropdown_menu(...)` or `.build_base(&theme)`), `MonoKbd`, `MonoAppMenuBar` (`28px` cross-platform SSD/CSD menu bar), `MonoClipboard` (`1.2s` inline green check, zero toast), `InlineConfirm`, `RevealActions`.
  - **Surfaces, inputs & loading** — `SurfaceCard` (`Stage`, `Recessed`, `Subtle`, `Elevated`, `Composer`, `Code`, `FloatingPill`, `DragGhost`, zero top gloss), `SelectableCard` (description-free & swatch-free `Radio` host), `MonoInput` & `MonoTextarea` (with UTF-16 `is_ime_composing` Enter guard), `MarkdownText`, `CodeCard`, `MonoCheckbox` (3-state vector), `MonoSwitch`, `MonoProgress`, `MonoSpinner`, `ShimmerText`, and `ChatComposerBar`.
  - **Elevation & motion** — `rv_ui_kit::elevation::{elevation_shadows, focus_ring_shadows, focus_ring_on_surface, composer_shadows_lerp}` (`1.5px` solid zero-blur `Focus-Visible` ring) and `rv_ui_kit::motion::{dur_*, delay_hover_reveal, ease_*, transition_*, spring_*, enter_animation, sample_*}`. `BoxShadow::new` exists only in `crates/rv-ui-kit/src/elevation.rs`; raw `Duration::from_*` animation literals only in `crates/rv-ui-kit/src/motion.rs`.
  - **Dialogs, menus & overlays** — `ModalDialog` & `ModalHeader`, `ConfirmDialog`, `AnchoredPopover` (`PopoverBackdrop::{Transparent, None}` with full-viewport `.occlude()` + `ScrollStrategy::Block` mask by default; `.backdrop_top_inset(...)` for menu bars), `ContextPopup`, `ToastStack`, `MonoMenu` / `MonoSubmenu` / `MonoPopupMenu` / `MonoMenuEntry` / `MonoPopupMenuItem` / `MonoMenuRow` (pure-GPUI arbitrary-depth recursive hover/keyboard cascading menus with `28px` rows, symmetric `6px` vertical padding, and single-root transparent backdrop; retired `BlockSettingsPopover` is deleted and banned), `MonoSelect` / `MonoSelectItem`, `compact_select`, and `MonoCommand` / `MonoCommandGroup` / `MonoCommandItem`. (`FocusTrap`, `ElementPortal`, `OverlayBackdrop`, and `OverlayRegistry` live inside `rv_ui_kit::cdk`.)
  - **Navigation, forms, status & media** — `NavTabs` / `NavTab` (unified 4-level vertical navigation with `14px` vector icons and `2.5×14px` vermilion bar), `UnderlineTabs` / `UnderlineTab` (4th-level Settings horizontal underline tabs), `tab_strip` / `strip_tab_with_folder` (no trailing `+` button; folder icon only on `WatchedFolder`), `MonoSegmentedTabs`, `MonoBreadcrumb` / `Crumb` (4-level clickable ancestors), single-line description-free `FieldRow`, `StepperControl`, `SectionHeader`, `FieldLabel`, `Panel`, `TrackSlider` (`Playback` vermilion / `Volume` graphite + `.locked_zero_dbfs`), `Disclosure`, `AlertBanner`, `StatusBadge`, `MonoTagChip`, `EmptyState`, `CoverArt`, `PlotCanvas`, and `Springboard`.
  Preserve their stable IDs, accessibility semantics, focus behavior, RTL layout, and theme contrast when changing any underlying component. Shared plugin helpers live in `crates/rv-plugin-api/src/{settings,pane,realtime}.rs`. Host settings probes live in `crates/rv-ui/src/settings/chrome.rs`.
- **Rule 5 (`xtask/src/rules/component.rs` + `xtask/src/rules/kit_primitives.rs`)** bans `crates/rv-ui-kit/src/components` existence, `gpui_component` and `gpui_kit::component` workspace-wide (including inside `rv-ui-kit` and `rv-components`), direct `rv_ui_kit::cdk::{overlay, dialog, menu, portal}` imports (plus `cdk::*` / bare `cdk`) in business UI crates (`rv-ui`, `rv-plugin-api`, `crates/plugins/*`), retired `BlockSettingsPopover` and `analyzer_config_popover`, raw `deferred(` anywhere outside `crates/rv-ui-kit/src/cdk/portal.rs`, `MODAL_SCRIM`, `modal_scrim(`, `bounded_popover`, `checkbox_button`, unicode `'☑'`/`'☐'` checkboxes, `status_tag`, `chat_button`, `confirm_danger_action(`, the retired `mono_*button` and `mono_*_shadow` helpers, `anchored(`, `BoxShadow::new(` outside `crates/rv-ui-kit/src/elevation.rs`, and raw `Radio::new(`, `Command::new(`, `CommandGroup::new(`, `CommandItem::new(`, `Checkbox::new(`, `Switch::new(`, `Progress::new(`, `Select::new(`, and `PopupMenuItem::*` outside `crates/rv-components/src/`. Zero-growth `[DOMAIN_EXCEPTION]` caps cover raw `canvas(`, non-Layer-2 generic `Role::*` (with headless `ListBox`/`Menu`/`TabList`/`Tab` allowed inside `crates/rv-ui-kit/src/cdk/`), and raw `.border_1(` outside `crates/rv-components/src/`. Inside `crates/rv-components/src/`, `kit_primitives.rs` additionally enforces zero-growth caps for `gpui-base` role bypasses (`KIT_BASE_BYPASS_EXCEPTION_CAPS`), hitbox-clipped `.on_mouse_move(` handlers (`KIT_ON_MOUSE_MOVE_EXCEPTION_CAPS`), and dynamic non-constant `.border(<expr>)` widths (`KIT_DYNAMIC_BORDER_EXCEPTION_CAPS`).
- **Inside `crates/rv-components/src/` — `gpui-base`-First, Drag Capture & Zero-Jitter Contract**:
  - **Compose on `gpui_kit::base` first**: Every interactive role shipped by `gpui-base 1.0.0` (`Button`, `Switch`, `CheckBox`, `RadioButton`, `Slider`, `Tab`/`TabList`, `ComboBox`, `SpinButton`, `Table`/`Row`/`ColumnHeader`, `Dialog`/`AlertDialog`, `TextInput`/`MultilineTextInput`, `Tooltip`) MUST wrap its `gpui_kit::base` primitive (`Button`, `Switch`, `Checkbox`, `Radio`, `Slider`, `Tabs`/`Tab`, `Select`/`Combobox`, `NumberInput`, `Table`/`TableRow`/`TableHead`, `Dialog`/`AlertDialog`/`Popover`, `Input`/`InputBase`/`Textarea`, `Tooltip`) rather than building a competing `div().role(Role::...)`.
  - **Preserve `gpui-base` baseline behaviors on intercept**: Whenever a component layers DAW-grade behavior (`DragPrecisionState`, `MonoPressState`, custom double-click/Alt-reset/Escape-cancel) via `on_mouse_down` + `cx.stop_propagation()` or `on_key_down` + `window.prevent_default()`, it MUST preserve every baseline `gpui-base` guarantee (continuing pointer drags outside the hitbox via `rv_ui_kit::cdk::drag_drop::WindowDragCapture` or `on_drag`/`on_drag_move` — never hitbox-clipped `.on_mouse_move(` for drags — plus reliable `Release`, focus/keyboard, RTL mirroring, and AccessKit state).
  - **Zero-jitter border & inner-box math**: Never switch layout `.border(<expr>)` width dynamically on hover/focus/selection/status (keep constant `.border_1()` or `SCREAMING_SNAKE`/`px(literal)` consts and paint thickened active/error rings with zero-blur `rv_ui_kit::elevation::{status_ring_shadows, selectable_card_shadows}`); inside `.border_1()` parents (such as `SwitchTrack`), subtract the `1px` border on each edge (`inner_w`, `inner_h`) when positioning `.absolute()` children.
  - **Strict Red → Green TDD for component/CDK bug fixes**: Fix geometry, drag, or jitter defects strictly in `rv-components` / `rv-ui-kit` under Red → Green TDD: write and observe a failing test covering the broken invariant first, then apply the component fix.
- The application uses `gpui-base::Root`. Compose standalone confirmations from `ModalDialog` / `ConfirmDialog` (backed by `BaseDialog` + `DialogBackdrop` + `DialogPopup`); do not mount a component `Dialog` / `AlertDialog` without its required component `WindowState` dialog layer.

### Design Tokens (one source for size, spacing, type and colour)

- **Source of truth**: `crates/rv-core/src/tokens/mod.rs` (pure data, no GPUI types) holds `ThemeTokens` (light/dark semantic colours — surface, scrim, image-viewer, contact/ambient shadows, Dark ring rims, focus halo, `divider_subtle` — plus `primary_hover()`-style shade derivations), the type scale `FONT_SIZE_{2XS,XS,SM,MD,READING,LG,XL,2XL,3XL}` (10/11/12/13/13.5/14/16/18/24 px) with `LINE_HEIGHT_*`, the 2 px-grid spacing scale `SPACE_{0,1,2,4,6,8,10,12,14,16,20,24,28,32}` (suffix = pixels), `CONTROL_H_{XS,SM,TAB,MD,LG,XL}` (20/24/26/28/32/36), `ICON_SIZE_*`, and concentric `RADIUS_*` (2/4/6/8/12/14/20/9999).
- **Motion & elevation data**: `crates/rv-core/src/tokens/motion.rs` owns the CDS timing tiers (`DURATION_{FAST,SNAP,BASE,SHEET}_MS`, `DELAY_HOVER_REVEAL_MS`, indeterminate/shimmer/pulse/reel-spin), the `BezierSpec` easings and `SpringSpec` springs; `crates/rv-core/src/tokens/elevation.rs` owns `ElevationLevel` (`Flat`, `Card`, `ComposerRest`, `ComposerFocus`, `Popover`, `Modal`, `ViewerStage`) with per-mode shadow geometry and `FOCUS_HALO_SPEC`.
- **GPUI access**: `rv_core::REM_BASE_PX = 16.0` is the canonical `1rem` baseline (`UiFontSize::Default` = `16px`; `Compact = 14px`, `Large = 18px`, `ExtraLarge = 20px`), synced to `Theme::font_size` / `window.rem_size()`. `rv_ui_kit::theme::metrics` projects scalable scales (`FONT_SIZE_*`, `LINE_HEIGHT_*`, `SPACE_*`, `CONTROL_H_*`, `ICON_SIZE_*`) as GPUI `Rems` (`rems(value / REM_BASE_PX)`), so they share one zoom axis with GPUI Tailwind helpers (`.text_sm()`, `.px_2()`, `.gap_2()`) and all upstream `gpui-component` controls (`PopupMenu`, `Tooltip`, `Command`, `Select`, `Checkbox`, `Kbd`). Invariant physical tokens (`RADIUS_*`, `MOTION_SLIDE_*`, `1px` hairlines, audio canvas plots, window bounds) stay `Pixels`. `MonoTheme` projects every colour token as `Hsla` (`rv_ui_kit::theme` is the only module allowed to build colours from channels, `rgba_to_hsla`); `rv_ui_kit::elevation` projects shadows, rims and focus rings; `rv_ui_kit::motion` projects durations, transitions and springs.
- **Usage**: write `.text_size(metrics::FONT_SIZE_SM)`, `.px(metrics::SPACE_12)`, `.h(metrics::CONTROL_H_MD)`, `.bg(theme.surface_button)`, `elevation_shadows(ElevationLevel::Popover, &theme)`, `motion::dur_base()`. Custom virtualized views (like `TrackTableView`) compute live pixel row heights from `Rems` via `.to_pixels(window.rem_size())`. Component-specific layout dimensions (dialog widths, list-pane widths, menu minimums, popover max heights) are named `const`s next to their component, never new global tokens. `px(0.)` and 1 px hairlines may stay literal.
- **New sizes**: snap to the nearest scale step; add a step to `rv-core` only for a new role, documented in a doc comment (the 13.5 px `FONT_SIZE_READING` transcript step is the one deliberate half-step).
- **Rule 9 (`xtask/src/rules/design_tokens.rs`)** checks production code across the UI source roots. It rejects `text_size(px|rems(<literal>))`. For other `px(<literal>)` / `rems(<literal>)` calls, including literal branches such as `px(if compact { 44. } else { 80. })`, allowed sites are `0`, ±1 px hairlines, and named `const`/`static` initializers. Raw `rgb(`, `rgba(`, `hsla(`, `hsl(`, `white()`, `black()` are allowed only in `crates/rv-ui-kit/src/theme.rs`. Numeric-literal `Duration::from_*(<literal>)` arguments to `Animation::new`, `Transition::new`, `Spring::new`, `ShimmerText::duration`, `.duration` or `with_animation` are allowed only in `crates/rv-ui-kit/src/motion.rs` (computed arguments such as `Duration::from_secs_f32(cycle_secs)` and non-animation timers stay legal). Scalable `metrics::*` tokens in `crates/rv-ui-kit/src/theme.rs` (`FONT_SIZE_*`, `LINE_HEIGHT_*`, `SPACE_*`, `CONTROL_H_*`, `ICON_SIZE_*`) must stay `Rems` (`rem_tokens!(...)` / `rems(...)`); defining them as `Pixels` inside `pixel_tokens!(...)` or as `const NAME: Pixels = ...` is rejected so `UiFontSize` / `window.rem_size()` scales the whole app on one zoom axis. `RADIUS_*` and `MOTION_SLIDE_*` may remain `Pixels`. It also requires both `.agents/skills/ui-component-primitives/SKILL.md` and `.claude/skills/ui-component-primitives/SKILL.md` to exist and be byte-identical. Anything left on purpose goes into `TOKEN_EXCEPTION_CAPS` under a zero-growth `[DOMAIN_EXCEPTION]` cap (currently empty). The rule prints its counts on every run.

---

## 5. State-Machine, Concurrency, Database & i18n Rules

- **Explicit state machines over boolean soup**: Model mutually exclusive UI and service states as explicit enums/structs — e.g. `Modal` priority stack and `ResizeDrag` in `crates/rv-ui/src/state.rs`, `MediaPhase` in `rv-app`, inline cell editors, and AI streaming turn state — so invalid combinations cannot exist.
- **Never hold locks or `RefCell` borrows across `.await`**: Enforced by `clippy::await_holding_lock = "deny"` and `clippy::await_holding_refcell_ref = "deny"`. Perform blocking filesystem I/O outside global mutexes.
- **No `dbg!`, `todo!`, or `unimplemented!` in committed code**: Denied workspace-wide by Clippy.
- **Lint & error conventions** (`[workspace.lints]` in `Cargo.toml` and `clippy.toml` are the only lint definitions; every Clippy run in `scripts/guardrails.sh` and CI passes only `-D warnings`, so `warn` lints fail the gate — see [decision #32](docs/project-decisions.md#32-lints-are-defined-once-and-only-ever-tightened)):
  - Lints are only ever tightened. Never relax a lint, add a member-level `[lints]` override, pass `-A`/`--cap-lints`, or widen a suppression to get a change through; fix the code. Every member crate (and `rig-sqlite-compat`) has `[lints] workspace = true`, enforced by Rule 1.
  - `unreachable_pub`: `pub` marks an item another crate can reach. Everything else is `pub(crate)` / `pub(super)`, including `xtask`, test helpers and integration-test support modules.
  - `missing_debug_implementations`: every public type implements `Debug`. Derive it; a type holding closures, GPUI elements or secrets writes it by hand with `finish_non_exhaustive()` and never prints secret material (tokens, PKCE verifiers, cipher or store handles).
  - `clippy::unwrap_used` / `clippy::panic` (deny): production code handles the failure or states with `.expect("why it cannot fail")` that it cannot happen; build scripts return an error from `main`. `#[test]` and `#[cfg(test)]` code is exempt (`allow-unwrap-in-tests`, `allow-panic-in-tests` in `clippy.toml`); integration-test helpers use `expect` too.
  - `clippy::undocumented_unsafe_blocks` (deny): every `unsafe` block in `rv-taglib` is preceded by a `// SAFETY:` comment.
  - `clippy::print_stdout` / `clippy::print_stderr`: library code reports through `tracing`. The `xtask` CLI, the playground example, the `rendering` harness and benchmark helpers opt out with a scoped suppression with a reason; `#[cfg(test)]` code is exempt (`allow-print-in-tests` in `clippy.toml`).
  - `clippy::allow_attributes` / `clippy::allow_attributes_without_reason`: a suppression is `#[expect(.., reason = "..")]`, which fails once its lint stops firing, so a stale one is deleted instead of kept "just in case". When the lint fires only in some builds, scope the `expect` with `#[cfg_attr(<cfg>, expect(..))]`; a module-level `#![allow(.., reason = "..")]` is reserved for code that compiles away on some platforms (the `rendering` harness).
  - Engine APIs return typed `thiserror` errors (`TrackResolveError`, `BatchRuleError`, `DatabaseError`, …), not `String`. The one deliberate exception is `rv_ai::LibraryToolMediaOps`, whose strings are model-facing tool text.
  - A dependency no target uses is removed from the manifest, never kept alive with a `use crate_name as _;` stub. Test-only crates are `[dev-dependencies]`.
- **SQLite & large-library scalability (10k–100k tracks)**:
  - SQL lives with the crate that owns the table ([decision #28](docs/project-decisions.md#28-sql-lives-with-the-crate-that-owns-the-table)): only `rv-db` touches `tracks`, `worklists`, `worklist_tracks`, `library_roots` and `settings`; engine crates query their own tables through `LibraryDatabase::with_read` / `with_transaction` and use `rv_db::shared_rows` for owned rows inside their transactions. `rv-app` and `rv-ui` issue no SQL, and `rv-ui` reaches engines only through `AppService`'s narrow methods (decision #30).
  - Use `prepare_cached` for repeated queries in `rv-db`, `rv-ai`, `rv-media`, `rv-secrets`, and `rig-sqlite-compat`.
  - Avoid O(N²) selection/worklist scans and N+1 repository queries; cap/paginate AI library tool payloads (`library_tools.rs`) so large libraries never overflow model context windows.
  - Keep all tag/artwork mutations atomic (sibling temp staging + rename) and undoable (`undo_edit` batch receipts); AI agent tools must never delete user audio files.
  - Preserve `<skill_content>` blocks and recent undoable write-batch IDs during AI history compaction; repair dangling `tool_call` entries on mid-stream cancellation so subsequent turns never fail protocol validation.
- **10-Locale i18n Parity**
  - The two host areas (`shell`, `settings`) live in `messages/parts/<area>.<locale>.json`. Plugins keep their areas in `crates/plugins/<id>/messages/<area>.<locale>.json`. Area names are unique across the host and all plugins.
  - Every area has all **10 locales** (`en-US`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`, `ja`, `ko`, `ar`, `es`, `fr`, `ru`).
  - Every key must start with `<area>.`, appear in all 10 locales, and keep identical `{placeholder}` tokens to `en-US`. Never commit merged `messages/<locale>.json` files (`rv-i18n/build.rs` merges into Cargo `$OUT_DIR`).
  - `ar` is right-to-left: use direction-aware layout helpers (`flex_row_dir(cx)`, `ps`/`pe`, `text_start(cx)`) rather than hardcoded left/right margins where directional mirroring applies.

---

## 6. Audio Playback & LGPL FFmpeg Sidecar Governance

- **Real-time audio hot-path (`crates/rv-audio`)** — see [decision 25](docs/project-decisions.md):
  - The device callback (and the headless drain) runs only `RtOutput::render` in `src/player/render.rs`: it pops samples from lock-free `rtrb` rings, runs the fixed-size `DspStage`, and applies EQ through `BiquadEqBank::apply_plan` / `process_block` in `src/dsp.rs`. Zero heap allocations or frees, zero locks, zero blocking syscalls, and no decoding or file/pipe reads per callback. `src/player/tests/realtime.rs` proves this with a counting allocator (`assert_no_alloc`) and by rendering while another thread holds every player lock.
  - Decoding (Symphonia through `rodio`, or the FFmpeg PCM stream) and conversion to the device format run on the voice's `rv-audio-feed` thread (`src/player/feed.rs`, `sources.rs`, `stream.rs`), which keeps a 250 ms ring full. On underrun the callback outputs silence and counts `buffer_underruns`; it never waits.
  - Parameters reach the callback lock-free. Volume, pause and the playhead are atomics. EQ coefficients are compiled off the callback (`EqPlan::compile`) and handed over through a ring. A seek hands over a prefilled ring tagged with a generation (`PlaybackControl::request_swap`), so stale samples never play.
  - Anything that owns heap memory, such as a replaced voice or a ring a seek left behind, goes back over a ring and is freed off the callback.
  - Guard biquad filter state against IEEE-754 denormals, `NaN`, and `Inf` so silence tails never spike CPU, and fast-bypass flat `0 dB` bands.
  - Always `kill()` and `wait()` spawned `ffmpeg` fallback child processes on drop, seek, or track switch so rapid skipping never leaks zombie processes or pipe descriptors. The stream's `DecodeWorker` (`src/player/stream.rs`) is cancelled and joined on the output thread, never on the callback.
- **External LGPL `2.1+` FFmpeg / FFprobe Sidecars (`scripts/build-ffmpeg/`)**:
  - `ffmpeg` and `ffprobe` are **strictly external child-process sidecars** built with `--disable-gpl` and the audio-only allowlist in `scripts/build-ffmpeg/components.env` (LAME `mpglib` is stripped on macOS via `--disable-decoder` and on Windows via `build-windows.sh` MSVC patching + `lib`/`dumpbin` checks, pending a green `ffmpeg.yml` `windows` run). macOS and Windows bundles ship these sidecars plus `scripts/build-ffmpeg/` source-offer materials; Linux bundles use system `ffmpeg`/`ffprobe` from `PATH` or `RV_FFMPEG_PATH` and intentionally omit FFmpeg sidecars and `scripts/build-ffmpeg/`. Never statically link FFmpeg into any workspace crate.
  - Runtime binary resolution order (`crates/rv-media/src/binaries.rs`):
    1. `RV_FFMPEG_PATH` / `RV_FFPROBE_PATH` environment overrides
    2. `<exe_dir>/resources/binaries/<tool>-<triple>[.exe]`
    3. `$RV_RESOURCES_PATH/binaries/<tool>-<triple>[.exe]`
    4. System `PATH`

    `rv-app` resolves `ffmpeg` once at startup through this order and passes it to `AudioPlayerConfig::ffmpeg_path`. `rv-audio` never searches for binaries.
  - Any change to `scripts/build-ffmpeg/` or packaging must keep `versions.env` SHA-256 + GPG fingerprints and `components.env` verified, pass `scripts/build-ffmpeg/tests/test-build-scripts.sh`, `test-configure-stamp.sh`, and `python3 licenses/check-bundle-resources.py`, and keep `licenses/taglib/*` and `scripts/build-ffmpeg/LICENSES/*` (`SOURCE_OFFER.md`) accurate.

---

## 7. Mandatory Pre-Commit & Pre-Push Checklist

Run fast structural guardrails (warm runs `<5s`; compiles the small `xtask` runner on first use) **before every commit**:

- **Rule 1 (`xtask/src/rules/dag.rs`)** checks the strictly downward crate DAG, plugin isolation, GPUI/core isolation, and workspace lint inheritance using `cargo metadata --no-deps`.
- **Rule 2 (`xtask/src/rules/unsafe_attr.rs`)**: `#![forbid(unsafe_code)]` & zero-`unsafe` boundary outside `crates/rv-taglib`.
- **Rule 3 (`xtask/src/rules/ui_drift.rs`)** enforces `.test_support()` before `.track_focus(...)` in UI crates and the 1200 non-test line limit in the UI source roots.
- **Rule 4 (`xtask/src/rules/i18n.rs`)** checks unique area ownership and 10-locale key and `{placeholder}` parity across `messages/parts/` and `crates/plugins/*/messages/`.
- **Rule 5 (`xtask/src/rules/component.rs` + `xtask/src/rules/kit_primitives.rs`)** enforces the `gpui-kit`, `rv_ui_kit::cdk`, and `rv_components` boundary across the UI source roots. It bans retired `crates/rv-ui-kit/src/components`, direct `rv_ui_kit::cdk::{overlay, dialog, menu, portal}` imports in business UI crates, raw `deferred(` anywhere outside `crates/rv-ui-kit/src/cdk/portal.rs`, `MODAL_SCRIM`/scrim colours/legacy controls (including the retired `mono_*button` helpers and hand-rolled inline confirmations), and workspace-wide `anchored(`, the retired `mono_*_shadow` helpers, `BoxShadow::new(` outside `crates/rv-ui-kit/src/elevation.rs`, `Radio::new(` / raw upstream interactive controls outside `crates/rv-components/src/`, fixed sizing/typography inside `PopupMenuItem::element(..)`, and negative non-`Rems` margins inside upstream `rem`-padded row hosts (`PopupMenuItem::element`, `CommandItem`/`MonoCommandItem`, `impl SelectItem`). `Theme::font_size` / `window.rem_size()` defaults to `16px` (`UiFontSize::Default`) and scales dynamically across `14 / 16 / 18 / 20px`. Zero-growth `[DOMAIN_EXCEPTION]` caps cover raw `canvas(`, generic `Role::*` (dialog, alert, progress, menu, radio, tab, list-box, switch, checkbox and slider roles, with headless CDK roles allowed in `crates/rv-ui-kit/src/cdk/`), and raw `.border_1(` outside the component layer, as well as `gpui-base` role bypasses (`KIT_BASE_BYPASS_EXCEPTION_CAPS`), hitbox-clipped `.on_mouse_move(` (`KIT_ON_MOUSE_MOVE_EXCEPTION_CAPS`), and non-constant `.border(<expr>)` widths (`KIT_DYNAMIC_BORDER_EXCEPTION_CAPS`) inside `crates/rv-components/src/`.
- **Rule 6 (`scripts/guardrails/toolchain_parity.sh`)**: Toolchain & MSRV parity across `rust-toolchain.toml`, workspace manifests, and CI pins.
- **Rule 7 (`xtask/src/rules/process.rs`)** bans production `std::process::Command` construction and `AppService` engine-handle calls (`.db()`, `.repo()`, `.persistence()`, `.audio_player()`, …) across the UI source roots.
- **Rule 8 (`xtask/src/rules/contract.rs`)**: Contract surface — no foreign dependency re-exports or paths in public `rv-core` items outside the allowlist.
- **Rule 9 (`xtask/src/rules/design_tokens.rs`)** enforces design tokens across production UI sources, with zero-growth `[DOMAIN_EXCEPTION]` caps. It bans raw `text_size(px(<literal>))`, limits size/spacing literals to `0` / ±1 px hairlines and named `const` definitions, reserves raw colour constructors for `crates/rv-ui-kit/src/theme.rs`, rejects literal animation `Duration::from_*(<n>)` arguments outside `crates/rv-ui-kit/src/motion.rs`, requires scalable `metrics::*` tokens in `crates/rv-ui-kit/src/theme.rs` (`FONT_SIZE_*`, `LINE_HEIGHT_*`, `SPACE_*`, `CONTROL_H_*`, `ICON_SIZE_*`) to stay `Rems` (never `Pixels`; `RADIUS_*` and `MOTION_SLIDE_*` may stay `Pixels`), and requires the two `ui-component-primitives` skill mirrors to exist and match byte-for-byte.

The fast gate runs Rule 6 before Cargo, rejects merged message catalogs, then runs Rules 1–5 and 7–9 in one `cargo run -q -p xtask -- guardrails` command, then `cargo fmt --all -- --check` and `actionlint` (GitHub Actions workflows, with shellcheck on their `run:` scripts). The workspace lints (§5) are checked by `cargo clippy … -- -D warnings` in `--lint`, `--full` and CI, not by the fast gate. It no longer needs Python. `cargo test -p xtask` runs the Rust rules' mutation self-tests; `--selftest` also runs the toolchain and merged-catalog shell self-tests.

The three tiers are one script, called by the git hooks, by CI and by hand:

| Tier | Runs | Called by |
| :--- | :--- | :--- |
| `bash scripts/guardrails.sh` | Rules 1–9, `cargo fmt --check`, `actionlint` | `pre-commit` hook, CI `checks` |
| `bash scripts/guardrails.sh --lint` | fast tier + strict Clippy in every configuration (all targets, shipping lib+bins, both `rv-ui` backends, the `x86_64-pc-windows-gnu` target from macOS/Linux) + `cargo machete` | `pre-push` hook |
| `bash scripts/guardrails.sh --full` | `--lint` + `cargo deny`, nextest + doctests, rendering, rustdoc, FFmpeg script checks, bundle resource checks (`python3 >= 3.9`) | before marking multi-crate work complete |

Install the repository hooks once per clone. Hooks that were already active (a global `core.hooksPath` or `.git/hooks`) keep running first through `.githooks/run-chained`:

```bash
bash scripts/install-git-hooks.sh
```

Required tools: `actionlint` (`brew install actionlint`), `cargo-machete` (`cargo install cargo-machete --locked`), `cargo-deny`, the `x86_64-pc-windows-gnu` Rust target and a MinGW-w64 C++ compiler (`brew install mingw-w64`), and `python3` (`>= 3.9`, required by `--full` only; the fast gate remains Python-free). CI pins actionlint, cargo-deny, cargo-machete and cargo-nextest by version. Never bypass a hook with `--no-verify` to land a change; fix what it reports.

```bash
# Fast structural checks + Rust and shell mutation self-tests
bash scripts/guardrails.sh --selftest

# Every Clippy configuration + unused dependencies (the pre-push gate)
bash scripts/guardrails.sh --lint

# Full workspace gate (--lint + cargo deny + tests + rendering + rustdoc + ffmpeg script checks)
bash scripts/guardrails.sh --full
```
