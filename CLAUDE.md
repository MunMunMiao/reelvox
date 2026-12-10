@AGENTS.md

## Quick Reference for Claude / AI Agents

Read [AGENTS.md](AGENTS.md) for the authoritative `reelvox` architecture, crate tier boundaries, `gpui-kit` `0.13.0` testing contract, state-machine, lint and error conventions, LGPL FFmpeg sidecar rules, and build hygiene. Settled and rejected decisions are in [docs/project-decisions.md](docs/project-decisions.md).

Essential commands:

```bash
# Install the repository git hooks once per clone (pre-commit: guardrails; pre-push: --lint)
bash scripts/install-git-hooks.sh

# Mandatory pre-commit anti-drift guardrails, Rules 1–9 (<5s: crate DAG + lint inheritance, unsafe,
# UI focus/size, 10-locale i18n, components, toolchain, process/engine boundary, rv-core contract,
# design tokens) + cargo fmt --check + actionlint
bash scripts/guardrails.sh

# Lean zero-debuginfo iterative checks (prevents 20GB+ DWARF target/ bloat)
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo test -p <crate>

# Workspace lints ([workspace.lints] only; never relax them) fail with -D warnings
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo clippy -p <crate> --all-targets -- -D warnings

# Workspace and plugin UI tests as CI runs them (.config/nextest.toml)
cargo nextest run --workspace --profile ci -E 'not binary(=rendering)'
cargo nextest run --locked -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'
cargo test -p rv-ui --features test-support --test plugins

# Fast GPUI shell with live Inspector & Keyboard/Profiler DevTools (⌘⌥I / Ctrl+Shift+I)
cargo run -p rv-ui --profile dev-fast --features devtools

# Standalone shell playground
cargo run -p rv-ui --example playground --features devtools,test-support -- --scene shell

# Offscreen GPU pixel verification (macOS Metal / Linux WGPU)
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 \
  cargo test -p rv-ui --features test-support --test rendering

# Pre-push gate: every strict Clippy configuration (incl. the Windows target) + cargo machete
bash scripts/guardrails.sh --lint

# Full workspace gate (--lint + cargo deny + tests + rendering + doc + ffmpeg scripts)
bash scripts/guardrails.sh --full
```

To add a built-in plugin, create `crates/plugins/<id>/`, wire its dependency and test feature into `rv-ui`, register it in `builtin_plugins()`, and add its tests under `crates/rv-ui/tests/plugins/`. [AGENTS.md §2](AGENTS.md#add-a-built-in-plugin)
