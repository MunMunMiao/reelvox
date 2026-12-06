#!/usr/bin/env bash
# Structural regression checks for the build scripts.
#
# build-windows.sh cannot run on this host, and build.sh only reaches its
# configure/install code on a full rebuild, so the defects below are guarded at
# the level that is testable here: the script text that carries the fix. Each
# check names a defect that would come back if the line were reverted.
#
# Usage: ./scripts/build-ffmpeg/tests/test-build-scripts.sh
set -uo pipefail

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
BUILD="$HERE/../build.sh"
WINDOWS="$HERE/../build-windows.sh"
VERIFY="$HERE/../verify.sh"
CHECK_BUILD="$HERE/check-build.sh"
VERIFY_WINDOWS="$HERE/verify-windows.sh"
COMPONENTS="$HERE/../components.env"

FAILED=0
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$*" >&2; }
pass() { printf 'ok    %s\n' "$*"; }

TREE=$(mktemp -d "${TMPDIR:-/tmp}/rv-build-scripts.XXXXXX")
trap 'rm -rf "$TREE"' EXIT

for script in "$BUILD" "$WINDOWS" "$VERIFY" "$CHECK_BUILD" "$VERIFY_WINDOWS"; do
  [ -f "$script" ] || { printf 'error: missing %s\n' "$script" >&2; exit 2; }
  bash -n "$script" || fail "$(basename "$script"): syntax error"
done
[ -f "$COMPONENTS" ] || { printf 'error: missing %s\n' "$COMPONENTS" >&2; exit 2; }

# early_exit_block <script> <first line prefix>; prints the "already built"
# condition up to its terminating "then".
early_exit_block() {
  awk -v needle="$2" 'index($0, needle) > 0 { inside = 1 }
                      inside { print }
                      inside && /then$/ { exit }' "$1"
}

# ---------------------------------------------------------------------------
# build.sh: the fast path must include the configure-line stamp, otherwise a
# changed component list silently reuses stale binaries.
# ---------------------------------------------------------------------------
block=$(early_exit_block "$BUILD" 'if [ -f "$OUT_DIR/ffmpeg-$TRIPLE"')
case "$block" in
*CONFIG_SIGNATURE*) pass "build.sh: already-built fast path compares the configure stamp" ;;
*) fail "build.sh: already-built fast path ignores the configure stamp" ;;
esac
case "$block" in
*BUILD_INFO.txt*) pass "build.sh: fast path still checks the FFmpeg version" ;;
*) fail "build.sh: fast path lost the FFmpeg version check" ;;
esac

# ---------------------------------------------------------------------------
# build.sh: macOS is native arm64 only. Comment text does not count: a note
# that mentions -arch arm64 while the flags that compile stay Intel, or a host
# check that runs after mkdir, must fail this check.
# ---------------------------------------------------------------------------
arm64_target_problem() {
  # arm64_target_problem <file>; prints why the target constraint is incomplete.
  local code host_line mkdir_line
  code=$(sed 's/#.*//' "$1")
  printf '%s\n' "$code" | grep -qF -- '-arch arm64' || { printf 'missing -arch arm64'; return 0; }
  printf '%s\n' "$code" | grep -qF 'CMAKE_OSX_ARCHITECTURES=arm64' || {
    printf 'missing CMAKE_OSX_ARCHITECTURES=arm64'
    return 0
  }
  printf '%s\n' "$code" | grep -qF -- '--arch=arm64' || { printf 'missing --arch=arm64'; return 0; }
  printf '%s\n' "$code" | grep -qF 'uname -m' || { printf 'missing host arch check'; return 0; }
  if printf '%s\n' "$code" | grep -qF 'x86_64-apple-darwin'; then
    printf 'still names x86_64-apple-darwin'
    return 0
  fi
  if printf '%s\n' "$code" | grep -qF -- '-arch x86_64'; then
    printf 'still passes -arch x86_64'
    return 0
  fi
  if printf '%s\n' "$code" | grep -qF 'Rosetta'; then
    printf 'still has a Rosetta path'
    return 0
  fi
  host_line=$(printf '%s\n' "$code" | grep -nF 'uname -m' | head -1 | cut -d: -f1)
  mkdir_line=$(printf '%s\n' "$code" | grep -nF 'mkdir -p "$WORK_DIR"' | head -1 | cut -d: -f1)
  if [ -z "$host_line" ] || [ -z "$mkdir_line" ] || [ "$host_line" -ge "$mkdir_line" ]; then
    printf 'host arch check is not before mkdir'
    return 0
  fi
}

reason=$(arm64_target_problem "$BUILD")
if [ -z "$reason" ]; then
  pass "build.sh: native arm64 only, host check before mkdir"
else
  fail "build.sh: arm64 target constraint is incomplete ($reason)"
fi

# The check itself must reject a constraint that lives only in a comment.
cat >"$TREE/arm64-ok.sh" <<'EOS'
uname -m
ARCH_CFLAGS=(-arch arm64)
--arch=arm64
-DCMAKE_OSX_ARCHITECTURES=arm64
mkdir -p "$WORK_DIR"
EOS
if [ -z "$(arm64_target_problem "$TREE/arm64-ok.sh")" ]; then
  pass "arm64 check accepts a real target constraint"
else
  fail "arm64 check rejects a valid file: $(arm64_target_problem "$TREE/arm64-ok.sh")"
fi
cat >"$TREE/arm64-comment.sh" <<'EOS'
# uname -m -arch arm64 --arch=arm64 CMAKE_OSX_ARCHITECTURES=arm64
mkdir -p "$WORK_DIR"
EOS
if [ -n "$(arm64_target_problem "$TREE/arm64-comment.sh")" ]; then
  pass "arm64 check rejects a constraint that only appears in a comment"
else
  fail "arm64 check accepts a comment-only constraint"
fi

# verify.sh must refuse Intel before it creates work/verify-*.
verify_target_problem() {
  local code host_line mkdir_line
  code=$(sed 's/#.*//' "$1")
  printf '%s\n' "$code" | grep -qF 'aarch64-apple-darwin' || {
    printf 'does not name aarch64-apple-darwin'
    return 0
  }
  if printf '%s\n' "$code" | grep -qF 'x86_64-apple-darwin' ||
     printf '%s\n' "$code" | grep -qF 'arch -x86_64' ||
     printf '%s\n' "$code" | grep -qF 'Rosetta'; then
    printf 'still accepts Intel or Rosetta'
    return 0
  fi
  host_line=$(printf '%s\n' "$code" | grep -nF 'uname -m' | head -1 | cut -d: -f1)
  mkdir_line=$(printf '%s\n' "$code" | grep -nF 'mkdir -p "$VWORK"' | head -1 | cut -d: -f1)
  if [ -z "$host_line" ] || [ -z "$mkdir_line" ] || [ "$host_line" -ge "$mkdir_line" ]; then
    printf 'host arch check is not before mkdir'
    return 0
  fi
}

reason=$(verify_target_problem "$VERIFY")
if [ -z "$reason" ]; then
  pass "verify.sh: arm64 only, host check before mkdir"
else
  fail "verify.sh: arm64 target constraint is incomplete ($reason)"
fi

# ---------------------------------------------------------------------------
# build.sh: strip failures must abort, not be swallowed.
# ---------------------------------------------------------------------------
if grep -qF 'strip -x "$1" || die' "$BUILD"; then
  pass "build.sh: a failed strip aborts the build"
else
  fail "build.sh: strip failure is swallowed"
fi

# ---------------------------------------------------------------------------
# build.sh: the GPG check pins the signer, not just keyring membership.
# ---------------------------------------------------------------------------
if grep -qF 'VALIDSIG $FFMPEG_GPG_FINGERPRINT' "$BUILD"; then
  pass "build.sh: signature must carry the pinned fingerprint (VALIDSIG)"
else
  fail "build.sh: signature check does not pin the signer fingerprint"
fi

# ---------------------------------------------------------------------------
# build-windows.sh: MSVC/EXESUF specifics. --target-os=win32 means the make
# program targets are ffmpeg.exe and ffprobe.exe, and -lmp3lame resolves to
# mp3lame.lib under --toolchain=msvc.
# ---------------------------------------------------------------------------
if grep -qF 'make -C "$FFMPEG_BUILD_DIR" -j "$JOBS" ffmpeg.exe ffprobe.exe' "$WINDOWS"; then
  pass "build-windows.sh: make targets carry the .exe suffix"
else
  fail "build-windows.sh: make targets would not exist under EXESUF=.exe"
fi
if grep -qF 'cp "$LAME_SRC/output/libmp3lame-static.lib" "$PREFIX/lib/mp3lame.lib"' "$WINDOWS"; then
  pass "build-windows.sh: LAME is installed as mp3lame.lib for MSVC -lmp3lame"
else
  fail "build-windows.sh: LAME install name does not match MSVC -lmp3lame"
fi
if grep -qF 'for tool in curl tar make cmake pkg-config sha256sum cygpath nasm; do' "$WINDOWS"; then
  pass "build-windows.sh: nasm is a checked prerequisite"
else
  fail "build-windows.sh: configure needs nasm (x86asm) but it is not checked"
fi
if grep -qF 'VALIDSIG $FFMPEG_GPG_FINGERPRINT' "$WINDOWS"; then
  pass "build-windows.sh: verifies the FFmpeg signature against the pinned key"
else
  fail "build-windows.sh: no pinned-signer FFmpeg signature check"
fi
if grep -qF 'ffmpeg-$TRIPLE.exe" -L' "$WINDOWS"; then
  pass "build-windows.sh: license banner is read with -L (FFmpeg 9 has no License: line)"
else
  fail "build-windows.sh: license line would always be empty"
fi
block=$(early_exit_block "$WINDOWS" 'if [ -f "$OUT_DIR/ffmpeg-$TRIPLE.exe"')
case "$block" in
*CONFIG_SIGNATURE*) pass "build-windows.sh: already-built fast path compares the configure stamp" ;;
*) fail "build-windows.sh: already-built fast path ignores the configure stamp" ;;
esac
case "$block" in
*lame_dep_ok*out_sums_ok*check_lame_lib*)
  pass "build-windows.sh: fast path verifies LAME stamp, SHA256SUMS, and mp3lame.lib" ;;
*)
  fail "build-windows.sh: fast path must check lame_dep_ok, out_sums_ok, and check_lame_lib" ;;
esac

if grep -qF 'CONFIG_SIGNATURE=$(printf '\''%s\n'\'' "${CONFIGURE_ARGS[@]}" "--" "$LAME_SIGNATURE")' "$WINDOWS"; then
  pass "build-windows.sh: CONFIG_SIGNATURE includes LAME_SIGNATURE"
else
  fail "build-windows.sh: CONFIG_SIGNATURE is missing LAME_SIGNATURE"
fi
if grep -qF '/* #undef HAVE_MPGLIB */' "$WINDOWS" &&
   grep -qF '/* #undef DECODE_ON_THE_FLY */' "$WINDOWS" &&
   grep -qF 'failed to strip mpglib/WPO/x86 flags' "$WINDOWS"; then
  pass "build-windows.sh: strips HAVE_MPGLIB/DECODE_ON_THE_FLY and guards with post-patch grep gate"
else
  fail "build-windows.sh: missing mpglib stripping or post-patch grep gate"
fi
if grep -qF 'print "MACHINE = /machine:X64"' "$WINDOWS" &&
   grep -qF 'print "HIP_OBJ ="' "$WINDOWS" &&
   grep -qF 'mpglib_sources' "$WINDOWS" &&
   grep -qF 'rm -rf "$src/mpglib"' "$WINDOWS"; then
  pass "build-windows.sh: sets MACHINE=/machine:X64 and strips mpglib_sources/HIP_OBJ/libB/mpglib dir"
else
  fail "build-windows.sh: missing /machine:X64 switch or HIP_OBJ/mpglib stripping"
fi
if grep -qF 'cp "$LAME_SRC/configMS.h" "$LAME_SRC/config.h"' "$WINDOWS"; then
  pass "build-windows.sh: copies configMS.h to config.h before LAME nmake"
else
  fail "build-windows.sh: missing configMS.h -> config.h copy before LAME nmake"
fi
if grep -qF 'gsub(/\/GL/, "")' "$WINDOWS" &&
   ! grep -qF 'gsub(/\/MT/, "/MD")' "$WINDOWS" &&
   grep -qF -- '-DOPUS_STATIC_RUNTIME=ON' "$WINDOWS"; then
  pass "build-windows.sh: strips /GL and aligns LAME and Opus to static /MT CRT"
else
  fail "build-windows.sh: missing /GL strip or static /MT CRT alignment for LAME/Opus"
fi
if grep -qF -- '-G "NMake Makefiles"' "$WINDOWS" &&
   ! grep -qF 'Visual Studio 17 2022' "$WINDOWS"; then
  pass "build-windows.sh: builds Opus with NMake Makefiles (no hardcoded VS version)"
else
  fail "build-windows.sh: Opus must use NMake Makefiles without hardcoded VS generator"
fi
if grep -qF -- '--extra-ldflags="-libpath:$WIN_PREFIX/lib"' "$WINDOWS" &&
   ! grep -qF -- '--extra-ldflags="-L' "$WINDOWS" &&
   grep -qF 'export PATH="$MSVC_BIN_DIR:$PATH"' "$WINDOWS"; then
  pass "build-windows.sh: uses MSVC -libpath: ldflag and prepends MSVC bin dir to PATH"
else
  fail "build-windows.sh: must pass MSVC -libpath: (not -L) and prepend MSVC_BIN_DIR to PATH"
fi
if grep -qE 'cmd //c.*MPG_OBJ=' "$WINDOWS"; then
  fail "build-windows.sh: must not pass MPG_OBJ= inside cmd //c (causes MSVC LNK1181)"
else
  pass "build-windows.sh: avoids MPG_OBJ= quoting inside cmd //c"
fi
if grep -qF 'win_lib=$(cygpath -m "$lib")' "$WINDOWS" &&
   grep -qF 'MSYS2_ARG_CONV_EXCL="*" lib /NOLOGO /LIST "$win_lib"' "$WINDOWS" &&
   grep -qF 'MSYS2_ARG_CONV_EXCL="*" dumpbin /NOLOGO /SYMBOLS "$win_lib"' "$WINDOWS"; then
  pass "build-windows.sh: converts paths via cygpath -m before MSYS2_ARG_CONV_EXCL lib/dumpbin"
else
  fail "build-windows.sh: missing cygpath -m + MSYS2_ARG_CONV_EXCL lib/dumpbin verification"
fi
if grep -qF 'win_bin=$(cygpath -m "$binary")' "$VERIFY_WINDOWS" &&
   grep -qF 'MSYS2_ARG_CONV_EXCL="*" dumpbin /NOLOGO /HEADERS "$win_bin"' "$VERIFY_WINDOWS" &&
   grep -qF 'MSYS2_ARG_CONV_EXCL="*" dumpbin /NOLOGO /DEPENDENTS "$win_bin"' "$VERIFY_WINDOWS"; then
  pass "verify-windows.sh: converts paths via cygpath -m before MSYS2_ARG_CONV_EXCL dumpbin"
else
  fail "verify-windows.sh: missing cygpath -m + MSYS2_ARG_CONV_EXCL dumpbin verification"
fi
if grep -qF 'LICENSE_OUT=$("$FF" -L 2>&1 | tr -d '\''\r'\'' | tr '\''\n'\'' '\'' '\'')' "$VERIFY_WINDOWS" &&
   ! grep -qF "tr '\\r\\n' '  '" "$VERIFY_WINDOWS"; then
  pass "verify-windows.sh: strips CR before replacing LF so wrapped license text keeps single spaces"
else
  fail "verify-windows.sh: must strip CR before replacing LF (tr '\\r\\n' '  ' doubles spaces)"
fi

# ---------------------------------------------------------------------------
# Both build scripts: the configure stamp is written only after make and the
# install step, so a build whose configure succeeded and whose compile failed
# cannot leave a matching stamp beside the previous build's binaries. If the
# write moves back before make, the next run takes the already-built fast path
# and keeps stale output.
# ---------------------------------------------------------------------------
stamp_write_line() {
  grep -n '>"\$CONFIG_STAMP"' "$1" | head -1 | cut -d: -f1
}

first_line() {
  grep -nE -- "$2" "$1" | head -1 | cut -d: -f1
}

check_stamp_order() {
  # check_stamp_order <script> <label> <make regex> <install regex>
  local script=$1 label=$2 make_re=$3 install_re=$4
  local stamp make_line install_line
  stamp=$(stamp_write_line "$script")
  make_line=$(first_line "$script" "$make_re")
  install_line=$(first_line "$script" "$install_re")
  if [ -z "$stamp" ]; then
    fail "$label: no configure stamp write found"
  elif [ -z "$make_line" ] || [ "$stamp" -le "$make_line" ]; then
    fail "$label: configure stamp is written before make (a failed compile would leave a valid stamp)"
  elif [ -z "$install_line" ] || [ "$stamp" -le "$install_line" ]; then
    fail "$label: configure stamp is written before the binaries are installed"
  else
    pass "$label: configure stamp is written after make and install"
  fi
}

check_stamp_order "$BUILD" "build.sh" \
  '^make -C "\$FFMPEG_BUILD_DIR"' \
  '^mv "\$STAGE/ffprobe-\$TRIPLE" "\$OUT_DIR/ffprobe-\$TRIPLE"'
check_stamp_order "$WINDOWS" "build-windows.sh" \
  '^make -C "\$FFMPEG_BUILD_DIR"' \
  '^mv "\$STAGE/ffprobe-\$TRIPLE\.exe" "\$OUT_DIR/ffprobe-\$TRIPLE\.exe"'

# ---------------------------------------------------------------------------
# Both build scripts must source components.env and configure identical
# component flags; components.env must carry baseline audio codecs and zero
# GPL encoders.
# ---------------------------------------------------------------------------
for script in "$BUILD" "$WINDOWS"; do
  base=$(basename "$script")
  if grep -qF '. "$SCRIPT_DIR/components.env"' "$script"; then
    pass "$base: sources shared components.env"
  else
    fail "$base: does not source shared components.env"
  fi
done
if grep -qF 'docs/desktop-redesign.md' "$CHECK_BUILD"; then
  fail "check-build.sh: still references historical docs/desktop-redesign.md"
else
  pass "check-build.sh: reads authoritative components.env instead of historical docs"
fi

components() {
  grep -E '^  --enable-(protocol|demuxer|decoder|encoder|muxer|parser|filter)=' "$1"
}
mac=$(components "$BUILD")
win=$(components "$WINDOWS")
if [ -n "$mac" ] && [ "$mac" = "$win" ]; then
  pass "build.sh and build-windows.sh configure the same components"
else
  fail "component lists differ between build.sh and build-windows.sh"
fi

# shellcheck source=../components.env
. "$COMPONENTS"
for var in FFMPEG_PROTOCOLS FFMPEG_DEMUXERS FFMPEG_DECODERS FFMPEG_ENCODERS FFMPEG_MUXERS FFMPEG_PARSERS FFMPEG_FILTERS; do
  val=${!var:-}
  if [ -n "$val" ]; then
    pass "components.env defines $var"
  else
    fail "components.env is missing $var"
  fi
done
# tta and shorten are required by rv-media's import scanner whitelist.
for name in tta shorten; do
  case ",$FFMPEG_DEMUXERS," in
    *",$name,"*) pass "components.env demuxers include $name" ;;
    *) fail "components.env demuxers missing $name" ;;
  esac
  case ",$FFMPEG_DECODERS," in
    *",$name,"*) pass "components.env decoders include $name" ;;
    *) fail "components.env decoders missing $name" ;;
  esac
done
for encoder in libmp3lame libopus flac aac alac; do
  case ",$FFMPEG_ENCODERS," in
    *",$encoder,"*) pass "components.env encoders include $encoder" ;;
    *) fail "components.env encoders missing $encoder" ;;
  esac
done
for forbidden in libx264 libx265 libfdk_aac libvidstab; do
  case ",$FFMPEG_ENCODERS,$FFMPEG_DECODERS," in
    *",$forbidden,"*) fail "components.env contains forbidden GPL codec $forbidden" ;;
    *) pass "components.env excludes $forbidden" ;;
  esac
done

# ---------------------------------------------------------------------------
# verify.sh: a failing otool must not count as "only system libraries".
# ---------------------------------------------------------------------------
if grep -qF "OTOOL=\${OTOOL:-otool}" "$VERIFY" &&
   grep -qF "if ! deps=\$(\"\$OTOOL\" -L \"\$binary\"" "$VERIFY" &&
   grep -qF "reported no dependencies" "$VERIFY"; then
  pass "verify.sh: dylib check fails when otool fails or lists nothing"
else
  fail "verify.sh: dylib check can pass without inspecting the binary"
fi

# ---------------------------------------------------------------------------
# Workflows: no Intel mac target and no single-element matrix. The Windows
# job is not a matrix; a leftover matrix: means the macOS job was not flattened.
# ---------------------------------------------------------------------------
FFMPEG_YML="$HERE/../../../.github/workflows/ffmpeg.yml"
BUNDLE_YML="$HERE/../../../.github/workflows/bundle.yml"
for yml in "$FFMPEG_YML" "$BUNDLE_YML"; do
  base=$(basename "$yml")
  # The Windows job is compared separately and may mention Rosetta in a comment.
  # Only the macOS half (everything before the windows job) is under this check.
  macos_part=$(awk 'BEGIN { keep = 1 } /^  windows:$/ { keep = 0 } keep { print }' "$yml")
  if printf '%s\n' "$macos_part" | grep -qF 'x86_64-apple-darwin' ||
     printf '%s\n' "$macos_part" | grep -qF 'Rosetta'; then
    fail "$base: macOS job still mentions Intel or Rosetta"
  else
    pass "$base: macOS job has no Intel target"
  fi
  if printf '%s\n' "$macos_part" | grep -qE '^[[:space:]]+matrix:'; then
    fail "$base: macOS job is still a matrix"
  else
    pass "$base: macOS job is not a matrix"
  fi
  if printf '%s\n' "$macos_part" | grep -qF 'TRIPLE: aarch64-apple-darwin'; then
    pass "$base: macOS triple is fixed"
  else
    fail "$base: missing fixed TRIPLE"
  fi
done

printf '\n'
if [ "$FAILED" -ne 0 ]; then
  printf '%d build script check(s) failed\n' "$FAILED" >&2
  exit 1
fi
printf 'All build script checks passed\n'
