#!/usr/bin/env bash
# Fast repository-wide anti-drift guardrails for reelvox.
#
# Default mode (warm runs <5s; compiles the small xtask runner on first use):
#   1. Strict downward crate DAG & GPUI/core isolation (`cargo metadata --no-deps`)
#   2. `#![forbid(unsafe_code)]` & zero-unsafe boundary outside `crates/rv-taglib`
#   3. GPUI `.test_support()` before `.track_focus()` & 1200-line `rv-ui` module limit
#   4. 10-locale key & `{placeholder}` parity and unique area ownership across `messages/parts/` and `crates/plugins/<id>/messages/`
#   5. Component-first UI architecture (`gpui-kit` + `rv_ui_kit::components` boundary)
#   6. Toolchain & MSRV Parity (`rust-toolchain.toml`, workspace manifests, CI pins)
#   7. Process Spawn Boundary (no production `std::process::Command` in `rv-ui`)
#   8. Contract Surface (no foreign dependency re-exports in `rv-core`)
#   9. Design Tokens (no raw type sizes, size/spacing `px(...)` literals or colours in `rv-ui`)
#   plus `cargo fmt --check` and `actionlint` over `.github/workflows/`.
#
# Flags:
#   --lint       Also run strict `cargo clippy` in every configuration the gates use (all targets, shipping
#                lib+bins, `rv-ui` `gpui-fast`/`test-support` and `gpui-pre` `devtools`/`test-support`, and the
#                Windows target from a macOS/Linux host) plus `cargo machete`. The pre-push hook runs this.
#   --full       `--lint`, then `cargo deny`, nextest + doctests (cargo test fallback), offscreen GPU rendering
#                tests (except Windows), `cargo doc`, FFmpeg script checks, and bundle resource checks.
#   --selftest   Run Rust and shell mutation tests for Rules 1–9.
#   -h, --help   Show usage.
#
# The lints themselves live only in `[workspace.lints]` (Cargo.toml) and clippy.toml; every Clippy
# step here and in CI passes nothing but `-D warnings`. The git hooks (`.githooks/`, installed by
# `scripts/install-git-hooks.sh`) and CI call this script, so there is one definition of each gate.

set -euo pipefail

usage() {
  cat <<'EOF'
Usage: bash scripts/guardrails.sh [--lint | --full] [--selftest] [--help]

Default: fast structural checks (Rules 1-9), cargo fmt --check and actionlint.

Options:
  --lint       Also run strict cargo clippy in every gate configuration (all targets, shipping lib+bins,
               rv-ui gpui-fast/test-support & gpui-pre devtools/test-support, Windows target from macOS/Linux)
               and cargo machete. Run by the pre-push hook.
  --full       --lint, then cargo deny, nextest + doctests (cargo test fallback), offscreen GPU rendering
               tests (except Windows), rustdoc (-D warnings), FFmpeg script tests, and bundle resource checks.
  --selftest   Execute Rust/shell self-tests verifying Rules 1-9 reject drift.
  -h, --help   Show this help message.
EOF
}

check_merged_catalogs() {
  local catalog failed=0
  for catalog in "$1"/messages/*.json; do
    [ -e "$catalog" ] || [ -L "$catalog" ] || continue
    printf '[fail] %s: merged catalog must not live in messages/; keep only messages/parts/<area>.<locale>.json\n' "${catalog#"$1/"}" >&2
    failed=1
  done
  [ "$failed" -eq 0 ]
}

require_tool() {
  if ! command -v "$1" >/dev/null 2>&1; then
    printf '[fail] %s is required. Install it with: %s\n' "$1" "$2" >&2
    exit 1
  fi
}

find_python() {
  local candidate
  for candidate in python3 python; do
    if command -v "$candidate" >/dev/null 2>&1 &&
       "$candidate" -c 'import sys; sys.exit(0 if sys.version_info >= (3, 9) else 1)' >/dev/null 2>&1; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  return 1
}

selftest_merged_catalogs() (
  fixture=$(mktemp -d)
  trap 'rm -rf "$fixture"' EXIT
  trap 'exit 1' HUP INT TERM
  mkdir "$fixture/messages"
  check_merged_catalogs "$fixture"
  locales='en-US zh-Hans zh-Hant-HK zh-Hant-TW ja ko ar es fr ru'
  for locale in $locales; do
    printf '{}\n' > "$fixture/messages/$locale.json"
  done
  if output=$(check_merged_catalogs "$fixture" 2>&1); then
    printf '[fail] Merged-catalog selftest accepted generated catalogs\n' >&2
    exit 1
  fi
  for locale in $locales; do
    if ! printf '%s\n' "$output" | grep -Fq "messages/$locale.json: merged catalog"; then
      printf '[fail] Merged-catalog selftest missed %s\n' "$locale" >&2
      exit 1
    fi
  done
  printf '[ok] Merged-catalog synthetic drift checks passed.\n'
)

LINT=0
FULL=0
SELFTEST=0

for arg in "$@"; do
  case "$arg" in
    --lint)
      LINT=1
      ;;
    --full)
      LINT=1
      FULL=1
      ;;
    --selftest)
      SELFTEST=1
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "guardrails: unknown argument: $arg" >&2
      usage >&2
      exit 2
      ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$REPO_ROOT"

bash "$SCRIPT_DIR/guardrails/toolchain_parity.sh"
check_merged_catalogs "$REPO_ROOT"
printf '[ok] No merged message catalogs in messages/.\n'
if [ "$SELFTEST" -eq 1 ]; then
  bash "$SCRIPT_DIR/guardrails/toolchain_parity.sh" --selftest
  selftest_merged_catalogs
fi

# Keep target/ lean for the Rust runner and the optional full gate.
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"
export CARGO_PROFILE_TEST_DEBUG="${CARGO_PROFILE_TEST_DEBUG:-0}"
export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"

if [ -n "${RV_XTASK_BIN:-}" ] && [ -x "${RV_XTASK_BIN}" ]; then
  "$RV_XTASK_BIN" guardrails
else
  cargo run -q -p xtask -- guardrails
fi
if [ "$SELFTEST" -eq 1 ]; then
  if [ -n "${RV_XTASK_BIN:-}" ] && [ -x "${RV_XTASK_BIN}" ]; then
    printf '[ok] Rust self-tests are covered by the separate test step.\n'
  else
    cargo test -q -p xtask
  fi
fi

echo "==> Checking Rust formatting (rustfmt.toml)"
cargo fmt --all -- --check
printf '[ok] Rust sources are formatted.\n'

echo "==> Linting GitHub Actions workflows (actionlint)"
require_tool actionlint "brew install actionlint (CI pins the version in .github/workflows/ci.yml)"
actionlint
printf '[ok] Workflows pass actionlint.\n'

# `-D warnings` is the only flag: the lints are defined once, in `[workspace.lints]`.
LINT_FLAGS=(-D warnings)
WINDOWS_TARGET=x86_64-pc-windows-gnu

if [ "$LINT" -eq 1 ]; then
  echo ""
  echo "==> [lint 1/5] Running strict workspace Clippy (all targets)"
  cargo clippy --workspace --all-targets -- "${LINT_FLAGS[@]}"
  # `--all-targets` unifies dev-dependency features (e.g. gpui-kit `test-support`), so it never
  # checks the shipping build. Lint the library and binary targets alone as well.
  echo "==> [lint 2/5] Running strict Clippy on shipping targets (lib + bins, no dev features)"
  cargo clippy --workspace --lib --bins -- "${LINT_FLAGS[@]}"

  if grep -Eq '^[[:space:]]*test-support[[:space:]]*=' crates/rv-ui/Cargo.toml; then
    echo "==> [lint 3/5] Running rv-ui Clippy (default gpui-fast + test-support)"
    cargo clippy -p rv-ui --all-targets --features test-support -- "${LINT_FLAGS[@]}"
    echo "==> [lint 3/5] Running rv-ui Clippy (--no-default-features --features devtools,test-support)"
    cargo clippy -p rv-ui --all-targets --no-default-features --features devtools,test-support -- "${LINT_FLAGS[@]}"
  else
    echo "==> [lint 3/5] Running rv-ui Clippy (--no-default-features --features devtools)"
    cargo clippy -p rv-ui --all-targets --no-default-features --features devtools -- "${LINT_FLAGS[@]}"
  fi

  # Windows-only code (`#[cfg(windows)]`) is invisible to a macOS or Linux build. CI lints it on a
  # Windows runner; this catches it before the push.
  case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*)
      echo "==> [lint 4/5] Windows host: the workspace Clippy above already covers Windows code"
      ;;
    *)
      echo "==> [lint 4/5] Running strict Clippy for $WINDOWS_TARGET (Windows-only code)"
      if ! rustup target list --installed | grep -qx "$WINDOWS_TARGET"; then
        printf '[fail] Rust target %s is missing. Install it with: rustup target add %s\n' "$WINDOWS_TARGET" "$WINDOWS_TARGET" >&2
        exit 1
      fi
      require_tool x86_64-w64-mingw32-g++ "brew install mingw-w64 (macOS) or apt-get install g++-mingw-w64-x86-64 (Debian/Ubuntu)"
      cargo clippy --target "$WINDOWS_TARGET" --workspace --all-targets -- "${LINT_FLAGS[@]}"
      cargo clippy --target "$WINDOWS_TARGET" --workspace --lib --bins -- "${LINT_FLAGS[@]}"
      ;;
  esac

  echo "==> [lint 5/5] Checking for unused dependencies (cargo machete)"
  require_tool cargo-machete "cargo install cargo-machete --locked (CI pins the version in .github/workflows/ci.yml)"
  cargo machete
fi

if [ "$FULL" -eq 1 ]; then
  echo ""
  echo "==> [full 1/5] Checking advisories, licenses, bans and sources (cargo deny)"
  require_tool cargo-deny "cargo install cargo-deny --locked (CI pins the version in .github/workflows/ci.yml)"
  cargo deny check

  if cargo nextest --version >/dev/null 2>&1; then
    echo "==> [full 2/5] Running workspace tests with nextest (CI profile; rendering runs separately)"
    cargo nextest run --locked --workspace --profile ci -E 'not binary(=rendering)'
    echo "==> [full 2/5] Running plugin UI tests with nextest (CI profile)"
    cargo nextest run --locked -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'
  else
    echo "==> [full 2/5] cargo-nextest is unavailable; falling back to cargo test --locked --workspace"
    cargo test --locked --workspace
    echo "==> [full 2/5] Running plugin UI tests serially without nextest test groups"
    cargo test --locked -p rv-ui --features test-support --test plugins -- --test-threads=1
  fi
  echo "==> [full 2/5] Running workspace doctests"
  cargo test --locked --doc --workspace

  if [ "${OS:-}" = "Windows_NT" ]; then
    echo "==> [full 3/5] Skipping offscreen GPU rendering tests (no Windows headless renderer)"
  else
    echo "==> [full 3/5] Running offscreen GPU rendering pixel probes"
    cargo test --locked -p rv-ui --features test-support --test rendering
  fi

  echo "==> [full 4/5] Checking workspace rustdoc (-D warnings)"
  RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace

  echo "==> [full 5/5] Running FFmpeg build-script and bundle-resource verification"
  bash scripts/build-ffmpeg/tests/test-build-scripts.sh
  case "$(uname -s)" in
    MINGW*|MSYS*)
      ;;
    *)
      bash scripts/build-ffmpeg/tests/test-configure-stamp.sh
      ;;
  esac
  if ! PYTHON_BIN="$(find_python)"; then
    printf '[fail] python3 (>= 3.9) is required for --full bundle resource verification\n' >&2
    exit 1
  fi
  "$PYTHON_BIN" licenses/check-bundle-resources.py

  echo ""
  echo "[guardrails] Full verification suite passed."
elif [ "$LINT" -eq 1 ]; then
  echo ""
  echo "[guardrails] Lint suite passed."
fi
