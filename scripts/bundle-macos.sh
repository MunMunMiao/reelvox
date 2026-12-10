#!/usr/bin/env bash
# Assemble a macOS Reelvox.app bundle (used both locally and by .github/workflows/bundle.yml)
# with icon, Cargo.toml version metadata, bundled skills, optional or required FFmpeg sidecars,
# and Reelvox MIT, TagLib, and FFmpeg license and source-offer resources.

set -euo pipefail

usage() {
  cat <<'EOF'
Usage: bash scripts/bundle-macos.sh [options]

Options:
  --profile <name>    Cargo profile to build/bundle (default: dev-fast)
  --release           Shorthand for --profile release
  --no-build          Skip cargo build and bundle the existing binary
  --out <path>        Output Reelvox.app path (default: target/<profile>/Reelvox.app)
  --require-sidecars  Fail if aarch64-apple-darwin FFmpeg/FFprobe sidecars are missing
  --open              Launch the assembled Reelvox.app after bundling
  -h, --help          Show this help message
EOF
}

CALLER_PWD="$PWD"
PROFILE="dev-fast"
NO_BUILD=0
OPEN_APP=0
OUT_PATH=""
REQUIRE_SIDECARS=0

while [ "$#" -gt 0 ]; do
  case "$1" in
    --profile)
      if [ "$#" -lt 2 ]; then
        echo "bundle-macos: --profile requires a value" >&2
        exit 2
      fi
      PROFILE="$2"
      shift 2
      ;;
    --release)
      PROFILE="release"
      shift
      ;;
    --no-build)
      NO_BUILD=1
      shift
      ;;
    --out)
      if [ "$#" -lt 2 ]; then
        echo "bundle-macos: --out requires a path" >&2
        exit 2
      fi
      OUT_PATH="$2"
      shift 2
      ;;
    --require-sidecars)
      REQUIRE_SIDECARS=1
      shift
      ;;
    --open)
      OPEN_APP=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "bundle-macos: unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$REPO_ROOT"

case "$PROFILE" in
  dev)     PROFILE_DIR="debug" ;;
  release) PROFILE_DIR="release" ;;
  *)       PROFILE_DIR="$PROFILE" ;;
esac

if [ -n "$OUT_PATH" ]; then
  case "$OUT_PATH" in
    ""|"/"|"."|"..")
      echo "bundle-macos: refusing unsafe --out path: $OUT_PATH" >&2
      exit 2
      ;;
    /*)
      APP_DIR="$OUT_PATH"
      ;;
    *)
      APP_DIR="$CALLER_PWD/$OUT_PATH"
      ;;
  esac
else
  APP_DIR="$REPO_ROOT/target/$PROFILE_DIR/Reelvox.app"
fi

if [ "$NO_BUILD" -eq 0 ]; then
  export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"
  export CARGO_PROFILE_TEST_DEBUG="${CARGO_PROFILE_TEST_DEBUG:-0}"
  export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"
  if [ "$PROFILE" = "release" ]; then
    cargo build -p rv-ui --release
  elif [ "$PROFILE" = "dev" ]; then
    cargo build -p rv-ui
  else
    cargo build -p rv-ui --profile "$PROFILE"
  fi
fi

BIN_PATH="$REPO_ROOT/target/$PROFILE_DIR/reelvox"
if [ ! -x "$BIN_PATH" ]; then
  echo "bundle-macos: missing compiled binary at $BIN_PATH" >&2
  exit 1
fi

ICON_PATH="$REPO_ROOT/resources/icons/icon.icns"
if [ ! -f "$ICON_PATH" ]; then
  echo "bundle-macos: missing icon at $ICON_PATH" >&2
  exit 1
fi

APP_VERSION="$(python3 - <<'PY'
import re
import sys
from pathlib import Path
text = Path("Cargo.toml").read_text(encoding="utf-8")
m = re.search(r'(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"', text)
if not m:
    sys.exit("bundle-macos: could not read [workspace.package] version from Cargo.toml")
print(m.group(1))
PY
)"

rm -rf "$APP_DIR"
mkdir -p \
  "$APP_DIR/Contents/MacOS/resources" \
  "$APP_DIR/Contents/Resources/licenses" \
  "$APP_DIR/Contents/Resources/scripts/build-ffmpeg"

cp "$BIN_PATH" "$APP_DIR/Contents/MacOS/reelvox"
chmod +x "$APP_DIR/Contents/MacOS/reelvox"
cp "$ICON_PATH" "$APP_DIR/Contents/Resources/icon.icns"

if [ -d "$REPO_ROOT/resources/binaries" ] && [ -n "$(ls -A "$REPO_ROOT/resources/binaries" 2>/dev/null)" ]; then
  mkdir -p "$APP_DIR/Contents/Resources/binaries"
  cp -R "$REPO_ROOT/resources/binaries/." "$APP_DIR/Contents/Resources/binaries/"
  chmod +x "$APP_DIR/Contents/Resources/binaries"/ffmpeg-* "$APP_DIR/Contents/Resources/binaries"/ffprobe-* 2>/dev/null || true
  # The link sits in Contents/MacOS/resources/, so Contents/Resources is two levels up.
  ln -s ../../Resources/binaries "$APP_DIR/Contents/MacOS/resources/binaries"
elif [ "$REQUIRE_SIDECARS" -eq 1 ]; then
  echo "bundle-macos: --require-sidecars set, but resources/binaries is missing or empty" >&2
  exit 1
fi

if [ -d "$REPO_ROOT/assets/skills" ]; then
  cp -R "$REPO_ROOT/assets/skills" "$APP_DIR/Contents/Resources/skills"
fi

# Stage only licenses/taglib/ (never licenses/check-bundle-resources.py), Reelvox's MIT LICENSE,
# and FFmpeg sidecar build/source-offer materials.
cp -R "$REPO_ROOT/licenses/taglib" "$APP_DIR/Contents/Resources/licenses/taglib"
cp "$REPO_ROOT/LICENSE" "$APP_DIR/Contents/Resources/"
cp \
  "$REPO_ROOT/scripts/build-ffmpeg/build-macos.sh" \
  "$REPO_ROOT/scripts/build-ffmpeg/build-windows.sh" \
  "$REPO_ROOT/scripts/build-ffmpeg/build-linux.sh" \
  "$REPO_ROOT/scripts/build-ffmpeg/versions.env" \
  "$REPO_ROOT/scripts/build-ffmpeg/components.env" \
  "$APP_DIR/Contents/Resources/scripts/build-ffmpeg/"
cp -R "$REPO_ROOT/scripts/build-ffmpeg/LICENSES" "$APP_DIR/Contents/Resources/scripts/build-ffmpeg/LICENSES"

CHECK_ARGS=(--stage "$APP_DIR/Contents/Resources" --platform macos)
if [ "$REQUIRE_SIDECARS" -eq 1 ]; then
  CHECK_ARGS+=(--require-sidecars)
fi
python3 "$REPO_ROOT/licenses/check-bundle-resources.py" "${CHECK_ARGS[@]}"

APP_PLIST="$APP_DIR/Contents/Info.plist" APP_VERSION="$APP_VERSION" python3 - <<'PY'
import os
import textwrap
from pathlib import Path

version = os.environ["APP_VERSION"]
plist = textwrap.dedent(f"""\
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key>
  <string>Reelvox</string>
  <key>CFBundleDisplayName</key>
  <string>Reelvox</string>
  <key>CFBundleIdentifier</key>
  <string>dev.reelvox.desktop</string>
  <key>CFBundleExecutable</key>
  <string>reelvox</string>
  <key>CFBundleIconFile</key>
  <string>icon.icns</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleShortVersionString</key>
  <string>{version}</string>
  <key>CFBundleVersion</key>
  <string>{version}</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
""")
Path(os.environ["APP_PLIST"]).write_text(plist, encoding="utf-8")
PY

plutil -lint "$APP_DIR/Contents/Info.plist" >/dev/null
printf '[ok] Assembled macOS bundle: %s\n' "$APP_DIR"

if [ "$OPEN_APP" -eq 1 ]; then
  open "$APP_DIR"
fi
