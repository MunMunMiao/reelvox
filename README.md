# Reelvox

Reelvox is a native desktop audio library manager, tag editor, player,
transcoder, and AI agent. The workspace is Rust (edition 2024): GPUI via
`gpui-kit` 0.13.0, the agent runtime via `rig` 0.47.2, the library database via
`rusqlite` 0.43.0, and playback via `rodio` 0.23.0 / `cpal` 0.18.2. Tag reading
and writing uses TagLib 2.3.2 (with utfcpp), linked statically through
`rv-taglib`. Decode, probe, and transcode use audio-only LGPL FFmpeg and
FFprobe sidecars, either bundled or found on `PATH`.

## Features

- Library scanning and import, with FTS5 search and CUE sheets.
- Tag and artwork editing, including undoable edit batches.
- Native audio playback with EQ, and an FFmpeg PCM fallback when the device
  backend cannot decode a file directly.
- Batch transcoding.
- AI assistant: OpenAI Responses, Chat Completions, and Anthropic Messages.
  Built-in skills live in `assets/skills/`. Remote HTTP and OAuth MCP servers
  connect through `rig-rmcp`.
- API keys and other secrets in the OS keyring.
- Ten UI locales, including right-to-left Arabic:
  `en-US`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`, `ja`, `ko`, `ar`, `es`, `fr`, `ru`.

## Workspace layout

| Path | Role |
| --- | --- |
| `crates/rv-core` | Shared domain contracts, layout metrics, design tokens, and the one definition of content hashes, loopback hosts, wire timestamps and tag-value validation. |
| `crates/rv-i18n` | Compile-time message catalogs and native menu copy. |
| `crates/rv-taglib` | Safe Rust bindings over the static TagLib wrapper. |
| `crates/rv-db` | SQLite library store: schema migrations, the repository, selection summaries, scan state, worklist order, and settings. The only crate that writes SQL against library tables. |
| `crates/rv-secrets` | OS keyring, encrypted secret store, log files, and the diagnostics export. |
| `crates/rv-media` | Scanning, CUE, metadata editing, probe, and transcode. |
| `crates/rv-audio` | Real-time `rodio`/`cpal` output, FFmpeg PCM fallback, EQ, and cover cache. |
| `crates/rv-ai` | Providers, skills, and the agent runtime. |
| `crates/rv-app` | `AppService`: RPC dispatch and the narrow methods the UI calls; wires the engines together. |
| `crates/rv-ui-kit` | Shared GPUI components, theme, and formatting. |
| `crates/rv-plugin-api` | Built-in plugin contract, contribution manifests, and host services. |
| `crates/plugins/` | Library, player, chat, cover viewer, properties, transcode, lyrics, peak meter, spectrum, oscilloscope, and spectrogram plugins compiled into the app. Each plugin owns its UI and message catalogs. |
| `crates/rv-ui` | GPUI workbench shell, plugin registry, and the `reelvox` binary. |
| `crates/rig-sqlite-compat` | Unpublished `rig-sqlite` stand-in on `rusqlite` 0.43, so `rig` 0.47.2 does not pull `rusqlite` 0.32. |
| `taglib/` | TagLib 2.3.2 submodule, including nested `taglib/3rdparty/utfcpp`. |
| `messages/parts/` | Host UI catalogs, one JSON file per area and locale. See `messages/README.md`. |
| `assets/skills/` | Built-in assistant skills. |
| `resources/` | App icons. Runtime sidecar binaries belong in `resources/binaries/` and are not committed. |
| `licenses/` | Third-party notices shipped with the app. |
| `scripts/guardrails.sh` | Fast (`<5s`) pre-commit anti-drift guardrails (Rules 1–9: crate DAG and lint inheritance, `#![forbid(unsafe_code)]`, GPUI `.test_support()` hygiene and module size, 10-locale i18n parity, component boundary, toolchain parity, process/engine boundary, `rv-core` contract surface, design tokens; plus rustfmt and actionlint), the `--lint` pre-push gate and the `--full` gate. `scripts/install-git-hooks.sh` wires them to the `.githooks/` hooks. |
| `xtask/` | The Rust implementation of the guardrail rules and their mutation self-tests. |
| `.config/nextest.toml` | `cargo nextest` profiles and the test group that serializes FFmpeg and device tests. |
| `scripts/build-ffmpeg/` | Audio-only FFmpeg / FFprobe sidecar builds and their tests. |
| `AGENTS.md` | Authoritative engineering, GPUI testing, profile, and anti-drift handbook for contributors and AI agents. |

To add a built-in plugin, create its crate and catalogs, add its dependency to
`rv-ui`, register it in `builtin_plugins()`, and add its UI tests to the shared
plugin harness. [Plugin checklist](AGENTS.md#add-a-built-in-plugin)

## Prerequisites

- A Rust toolchain that supports edition 2024, with `clippy` and `rustfmt`.
- A recursive submodule checkout so TagLib and utfcpp are present:

  ```bash
  git clone --recursive <repository-url>
  ```

  Or, after a normal clone:

  ```bash
  git submodule update --init --recursive
  ```

- A C++17 toolchain and CMake, because `rv-taglib` builds TagLib from the submodule.
  - macOS: Xcode Command Line Tools, plus `cmake` and `ninja` (`brew install cmake ninja`).
  - Linux: `build-essential`, `cmake`, `ninja-build`, `pkg-config`, and the ALSA, fontconfig, FreeType, xkbcommon, X11, and Wayland development packages (`libasound2-dev`, `libfontconfig1-dev`, `libfreetype-dev`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libxcb1-dev`, `libx11-dev`, `libwayland-dev`).
  - Windows: MSVC C++ build tools, plus `cmake` and `ninja`.
- `ffmpeg` and `ffprobe` on `PATH`, or sidecars produced by `scripts/build-ffmpeg/`.
  Runtime overrides are `RV_FFMPEG_PATH`, `RV_FFPROBE_PATH`, and `RV_RESOURCES_PATH`.
  Bundled tools are resolved as `<exe_dir>/resources/binaries/<tool>-<triple>[.exe]`
  and `$RV_RESOURCES_PATH/binaries/`.

## Build, run, and verify

```bash
bash scripts/guardrails.sh
cargo run --bin reelvox --profile dev-fast
cargo build --bin reelvox --profile perf
cargo build --release --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p rv-ui --all-targets --features test-support -- -D warnings
cargo clippy -p rv-ui --all-targets --no-default-features --features devtools,test-support -- -D warnings
cargo nextest run --locked --workspace --profile ci -E 'not binary(=rendering)'   # or: cargo test --locked --workspace
cargo nextest run --locked -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'
cargo test --locked -p rv-ui --features test-support --test rendering
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace
bash scripts/build-ffmpeg/tests/test-build-scripts.sh
bash scripts/build-ffmpeg/tests/test-configure-stamp.sh
```

See [AGENTS.md](AGENTS.md) for crate layering rules, workspace lints, zero-debuginfo `target/` sizing, and the `gpui-kit` UI testing contract, [docs/project-decisions.md](docs/project-decisions.md) for settled decisions, and [docs/ci.md](docs/ci.md) for the GitHub Actions workflows.

The first build compiles TagLib and takes longer than later incremental builds.
`crates/rv-i18n/build.rs` merges `messages/parts/` and the message directories
under `crates/plugins/`. [Message catalogs](messages/README.md)

### GPUI DevTools

```bash
cargo run -p rv-ui --features devtools
```

Open the inspector from **View → Toggle Developer Tools**, or press
**⌘⌥I** on macOS and **Ctrl+Shift+I** on Linux or Windows. Use **Element**
to pick and inspect layout bounds and **Keyboard** to inspect key contexts
and actions. The feature also compiles GPUI's frame profiler instrumentation.
GPUI Kit supplies the inspector shortcut, and Reelvox installs the
DevTools renderer after Kit initializes.

## Licensing and third-party notices

Original code, documentation, built-in skills, and original assets are licensed
under the [MIT License](LICENSE).

Third-party components keep their own terms:

- TagLib 2.3.2 is used under MPL 1.1. utfcpp is under the Boost Software License 1.0. Notices are in `licenses/taglib/` (`NOTICE.txt`, `MPL-1.1.txt`, `UTFCPP-LICENSE.txt`).
- Audio-only FFmpeg 9.0.2 (LGPL 2.1 or later), LAME 3.100, and Opus 1.6.1 are separate sidecar binaries. Notices and the source offer are in `scripts/build-ffmpeg/LICENSES/` (`SOURCE_OFFER.md`, `LAME-NOTICE.md`, `libopus-NOTICE.md`, plus the LGPL and Opus copying texts). `scripts/build-ffmpeg/versions.env` pins the upstream archives and hashes.
