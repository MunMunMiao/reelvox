#!/usr/bin/env bash
# Structural regression checks for the FFmpeg sidecar build and verify scripts.
#
# build-windows.sh and build-linux.sh cannot run natively on macOS, and
# build-macos.sh only reaches its configure/install code on a full rebuild, so
# the defects below are guarded at the level that is testable here: the script
# text that carries each fix.
#
# Usage: ./scripts/build-ffmpeg/tests/test-build-scripts.sh
set -uo pipefail

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
MACOS="$HERE/../build-macos.sh"
WINDOWS="$HERE/../build-windows.sh"
LINUX="$HERE/../build-linux.sh"
VERIFY="$HERE/../verify.sh"
COMPONENTS="$HERE/../components.env"

FAILED=0
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$*" >&2; }
pass() { printf 'ok    %s\n' "$*"; }

TREE=$(mktemp -d "${TMPDIR:-/tmp}/rv-build-scripts.XXXXXX")
trap 'rm -rf "$TREE"' EXIT

for script in "$MACOS" "$WINDOWS" "$LINUX" "$VERIFY"; do
  [ -f "$script" ] || { printf 'error: missing %s\n' "$script" >&2; exit 2; }
  bash -n "$script" || fail "$(basename "$script"): syntax error"
done
[ -f "$COMPONENTS" ] || { printf 'error: missing %s\n' "$COMPONENTS" >&2; exit 2; }

if [ ! -e "$HERE/check-build.sh" ] && [ ! -e "$HERE/verify-windows.sh" ]; then
  pass "obsolete check-build.sh and verify-windows.sh were removed"
else
  fail "obsolete check-build.sh or verify-windows.sh still exists"
fi

# early_exit_block <script> <first line prefix>; prints the "already built"
# condition up to its terminating "then".
early_exit_block() {
  awk -v needle="$2" 'index($0, needle) > 0 { inside = 1 }
                      inside { print }
                      inside && /then$/ { exit }' "$1"
}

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

# ---------------------------------------------------------------------------
# build-macos.sh: fast path, native arm64 only, strip, GPG fingerprint, stamp
# ---------------------------------------------------------------------------
block=$(early_exit_block "$MACOS" 'if [ -f "$OUT_DIR/ffmpeg-$PLATFORM"')
case "$block" in
  *CONFIG_SIGNATURE*) pass "build-macos.sh: already-built fast path compares the configure stamp" ;;
  *) fail "build-macos.sh: already-built fast path ignores the configure stamp" ;;
esac
case "$block" in
  *BUILD_INFO.txt*) pass "build-macos.sh: fast path still checks the FFmpeg version" ;;
  *) fail "build-macos.sh: fast path lost the FFmpeg version check" ;;
esac

arm64_target_problem() {
  # arm64_target_problem <file>; prints why the target constraint is incomplete.
  local code host_line mkdir_line
  code=$(sed 's/#.*//' "$1")
  grep -qF -- '-arch arm64' <<<"$code" || { printf 'missing -arch arm64'; return 0; }
  grep -qF 'CMAKE_OSX_ARCHITECTURES=arm64' <<<"$code" || {
    printf 'missing CMAKE_OSX_ARCHITECTURES=arm64'
    return 0
  }
  grep -qF -- '--arch=arm64' <<<"$code" || { printf 'missing --arch=arm64'; return 0; }
  grep -qF 'uname -m' <<<"$code" || { printf 'missing host arch check'; return 0; }
  if grep -qF 'x86_64-apple-darwin' <<<"$code" ||
     grep -qF 'aarch64-apple-darwin' <<<"$code"; then
    printf 'still names legacy Darwin triple'
    return 0
  fi
  if grep -qF -- '-arch x86_64' <<<"$code"; then
    printf 'still passes -arch x86_64'
    return 0
  fi
  if grep -qF 'Rosetta' <<<"$code"; then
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

reason=$(arm64_target_problem "$MACOS")
if [ -z "$reason" ]; then
  pass "build-macos.sh: native arm64 only, host check before mkdir"
else
  fail "build-macos.sh: arm64 target constraint is incomplete ($reason)"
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

if grep -qF 'strip -x "$1" || die' "$MACOS"; then
  pass "build-macos.sh: a failed strip aborts the build"
else
  fail "build-macos.sh: strip failure is swallowed"
fi

if grep -qF 'VALIDSIG $FFMPEG_GPG_FINGERPRINT' "$MACOS"; then
  pass "build-macos.sh: signature must carry the pinned fingerprint (VALIDSIG)"
else
  fail "build-macos.sh: signature check does not pin the signer fingerprint"
fi

check_stamp_order "$MACOS" "build-macos.sh" \
  '^make -C "\$FFMPEG_BUILD_DIR"' \
  '^mv "\$STAGE/ffprobe-\$PLATFORM" "\$OUT_DIR/ffprobe-\$PLATFORM"'

# ---------------------------------------------------------------------------
# build-windows.sh: MSVC/EXESUF specifics, mpglib stripping, stamp order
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
if grep -qF 'ffmpeg-$PLATFORM.exe" -L' "$WINDOWS"; then
  pass "build-windows.sh: license banner is read with -L (FFmpeg 9 has no License: line)"
else
  fail "build-windows.sh: license line would always be empty"
fi
block=$(early_exit_block "$WINDOWS" 'if [ -f "$OUT_DIR/ffmpeg-$PLATFORM.exe"')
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

check_stamp_order "$WINDOWS" "build-windows.sh" \
  '^make -C "\$FFMPEG_BUILD_DIR"' \
  '^mv "\$STAGE/ffprobe-\$PLATFORM\.exe" "\$OUT_DIR/ffprobe-\$PLATFORM\.exe"'

# ---------------------------------------------------------------------------
# build-linux.sh: Alpine/musl static ELF, LAME mpglib screen, readelf -d, stamp
# ---------------------------------------------------------------------------
linux_target_problem() {
  local code host_line mkdir_line
  code=$(sed 's/#.*//' "$1")
  grep -qF 'linux-amd64' <<<"$code" || { printf 'missing linux-amd64'; return 0; }
  grep -qF -- '--target-os=linux' <<<"$code" || { printf 'missing --target-os=linux'; return 0; }
  grep -qF -- '--arch=x86_64' <<<"$code" || { printf 'missing --arch=x86_64'; return 0; }
  grep -qF -- '--extra-ldflags="-L$PREFIX/lib -static"' <<<"$code" || {
    printf 'missing static ldflags'
    return 0
  }
  grep -qF 'uname -m' <<<"$code" || { printf 'missing host arch check'; return 0; }
  host_line=$(printf '%s\n' "$code" | grep -nF 'uname -m' | head -1 | cut -d: -f1)
  mkdir_line=$(printf '%s\n' "$code" | grep -nF 'mkdir -p "$WORK_DIR"' | head -1 | cut -d: -f1)
  if [ -z "$host_line" ] || [ -z "$mkdir_line" ] || [ "$host_line" -ge "$mkdir_line" ]; then
    printf 'host arch check is not before mkdir'
    return 0
  fi
}

reason=$(linux_target_problem "$LINUX")
if [ -z "$reason" ]; then
  pass "build-linux.sh: static linux-amd64 target, host check before mkdir"
else
  fail "build-linux.sh: target constraint is incomplete ($reason)"
fi

block=$(early_exit_block "$LINUX" 'if [ -f "$OUT_DIR/ffmpeg-$PLATFORM"')
case "$block" in
  *CONFIG_SIGNATURE*) pass "build-linux.sh: already-built fast path compares the configure stamp" ;;
  *) fail "build-linux.sh: already-built fast path ignores the configure stamp" ;;
esac
case "$block" in
  *lame_dep_ok*out_sums_ok*check_lame_lib*assert_static_elf*)
    pass "build-linux.sh: fast path verifies LAME stamp, SHA256SUMS, LAME lib, and static ELF" ;;
  *)
    fail "build-linux.sh: fast path must check lame_dep_ok, out_sums_ok, check_lame_lib, and assert_static_elf" ;;
esac

if grep -qF 'LAME_CFLAGS="-O2 -fPIC"' "$LINUX" &&
   grep -qF 'LAME_LIBS="-lm"' "$LINUX" &&
   grep -qF -- '--disable-decoder' "$LINUX" &&
   grep -qF -- '-DCMAKE_POSITION_INDEPENDENT_CODE=ON' "$LINUX" &&
   grep -qF -- '-DBUILD_SHARED_LIBS=OFF' "$LINUX"; then
  pass "build-linux.sh: builds LAME (-fPIC, -lm, --disable-decoder) and Opus (-fPIC static)"
else
  fail "build-linux.sh: missing -fPIC, -lm, --disable-decoder, or static Opus flags"
fi

if grep -qF 'nm_screen()' "$LINUX" &&
   grep -qF 'hip_decode' "$LINUX" &&
   grep -qF 'lame_encode_buffer_interleaved' "$LINUX" &&
   grep -qF 'ff_mp3_decoder' "$LINUX" &&
   grep -qF 'ff_mp3float_decoder' "$LINUX"; then
  pass "build-linux.sh: screens LAME and sidecar ELF symbols for mpglib removal and mp3 decoders"
else
  fail "build-linux.sh: missing nm mpglib/mp3 symbol screen"
fi

if grep -qF -- '--disable-stripping' "$LINUX"; then
  pass "build-linux.sh: passes --disable-stripping so make keeps .symtab for nm_screen"
else
  fail "build-linux.sh: missing --disable-stripping (make strips static ELFs before nm_screen)"
fi

screen_line=$(first_line "$LINUX" '^check_sidecars "\$STAGE/ffmpeg-\$PLATFORM"')
strip_call_line=$(first_line "$LINUX" '^strip_binary "\$STAGE/ffmpeg-\$PLATFORM"')
if [ -n "$screen_line" ] && [ -n "$strip_call_line" ] && [ "$screen_line" -lt "$strip_call_line" ]; then
  pass "build-linux.sh: runs nm symbol screen before strip removes .symtab"
else
  fail "build-linux.sh: nm symbol screen must run before strip_binary"
fi

if grep -qF 'readelf -h "$bin"' "$LINUX" &&
   grep -qF 'readelf -d "$bin"' "$LINUX" &&
   grep -qF '(NEEDED)' "$LINUX"; then
  pass "build-linux.sh: verifies x86-64 ELF header and zero NEEDED dynamic dependencies via readelf"
else
  fail "build-linux.sh: missing readelf -h / readelf -d zero-NEEDED verification"
fi

if grep -qF 'VALIDSIG $FFMPEG_GPG_FINGERPRINT' "$LINUX"; then
  pass "build-linux.sh: verifies the FFmpeg signature against the pinned key"
else
  fail "build-linux.sh: signature check does not pin the signer fingerprint"
fi

if grep -qF 'strip "$1" || die' "$LINUX"; then
  pass "build-linux.sh: a failed strip aborts the build"
else
  fail "build-linux.sh: strip failure is swallowed"
fi

check_stamp_order "$LINUX" "build-linux.sh" \
  '^make -C "\$FFMPEG_BUILD_DIR"' \
  '^mv "\$STAGE/ffprobe-\$PLATFORM" "\$OUT_DIR/ffprobe-\$PLATFORM"'

# ---------------------------------------------------------------------------
# All 3 build scripts share components.env and configure identical components.
# ---------------------------------------------------------------------------
for script in "$MACOS" "$WINDOWS" "$LINUX"; do
  base=$(basename "$script")
  if grep -qF '. "$SCRIPT_DIR/components.env"' "$script"; then
    pass "$base: sources shared components.env"
  else
    fail "$base: does not source shared components.env"
  fi
done

shared_components() {
  grep -E '^  --enable-(protocol|demuxer|decoder|muxer|parser|filter)=' "$1"
}
encoder_arg() {
  grep -E '^  --enable-encoder=' "$1"
}
mac=$(shared_components "$MACOS")
win=$(shared_components "$WINDOWS")
lin=$(shared_components "$LINUX")
if [ -n "$mac" ] && [ "$mac" = "$win" ] && [ "$mac" = "$lin" ]; then
  pass "build-macos.sh, build-windows.sh, and build-linux.sh configure identical shared components"
else
  fail "shared component lists differ across build-macos.sh, build-windows.sh, and build-linux.sh"
fi

mac_enc=$(encoder_arg "$MACOS")
win_enc=$(encoder_arg "$WINDOWS")
lin_enc=$(encoder_arg "$LINUX")
if [ "$mac_enc" = '  --enable-encoder="${FFMPEG_ENCODERS},aac_at"' ] &&
   [ "$win_enc" = '  --enable-encoder="${FFMPEG_ENCODERS},aac_mf"' ] &&
   [ "$lin_enc" = '  --enable-encoder="$FFMPEG_ENCODERS"' ]; then
  pass "build scripts configure shared encoders plus platform hardware AAC (aac_at / aac_mf)"
else
  fail "encoder configure lines mismatch: mac='$mac_enc' win='$win_enc' lin='$lin_enc'"
fi

if grep -qF -- '--enable-audiotoolbox' "$MACOS"; then
  pass "build-macos.sh enables --enable-audiotoolbox"
else
  fail "build-macos.sh missing --enable-audiotoolbox"
fi

if grep -qF -- '--enable-mediafoundation' "$WINDOWS"; then
  pass "build-windows.sh enables --enable-mediafoundation"
else
  fail "build-windows.sh missing --enable-mediafoundation"
fi

if grep -qF 'macos-arm64)   csv="$csv,aac_at"' "$VERIFY" &&
   grep -qF 'windows-amd64) csv="$csv,aac_mf"' "$VERIFY" &&
   grep -qF 'mfplat.dll' "$VERIFY" &&
   grep -qF 'oleaut32.dll' "$VERIFY"; then
  pass "verify.sh checks platform AAC encoders and allows Media Foundation system DLLs"
else
  fail "verify.sh missing platform AAC encoder checks or Media Foundation DLL allowlist"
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
# tta and shorten are required by rv-media's import scanner whitelist; caf is required for Core Audio Format.
for name in tta shorten mlp truehd; do
  case ",$FFMPEG_DEMUXERS," in
    *",$name,"*) pass "components.env demuxers include $name" ;;
    *) fail "components.env demuxers missing $name" ;;
  esac
  case ",$FFMPEG_DECODERS," in
    *",$name,"*) pass "components.env decoders include $name" ;;
    *) fail "components.env decoders missing $name" ;;
  esac
done
case ",$FFMPEG_DEMUXERS," in
  *",caf,"*) pass "components.env demuxers include caf" ;;
  *) fail "components.env demuxers missing caf" ;;
esac
case ",$FFMPEG_PARSERS," in
  *",mlp,"*) pass "components.env parsers include mlp" ;;
  *) fail "components.env parsers missing mlp" ;;
esac
for encoder in libmp3lame libopus flac aac alac pcm_f32le wavpack pcm_s16be pcm_s24be pcm_s32be pcm_f32be pcm_f64be; do
  case ",$FFMPEG_ENCODERS," in
    *",$encoder,"*) pass "components.env encoders include $encoder" ;;
    *) fail "components.env encoders missing $encoder" ;;
  esac
done
for muxer in pcm_f32le aiff w64 wv; do
  case ",$FFMPEG_MUXERS," in
    *",$muxer,"*) pass "components.env muxers include $muxer" ;;
    *) fail "components.env muxers missing $muxer" ;;
  esac
done
for forbidden in libx264 libx265 libxvid libfdk_aac libvidstab; do
  case ",$FFMPEG_ENCODERS,$FFMPEG_DECODERS," in
    *",$forbidden,"*) fail "components.env contains forbidden GPL codec $forbidden" ;;
    *) pass "components.env excludes $forbidden" ;;
  esac
done

# ---------------------------------------------------------------------------
# verify.sh: self-contained 3-platform verification invariants
# ---------------------------------------------------------------------------
verify_target_problem() {
  local code host_line mkdir_line
  code=$(sed 's/#.*//' "$1")
  for p in macos-arm64 windows-amd64 linux-amd64; do
    grep -qF "$p" <<<"$code" || {
      printf 'does not name %s' "$p"
      return 0
    }
  done
  if grep -qF 'x86_64-apple-darwin' <<<"$code" ||
     grep -qF 'aarch64-apple-darwin' <<<"$code" ||
     grep -qF 'arch -x86_64' <<<"$code" ||
     grep -qF 'Rosetta' <<<"$code"; then
    printf 'still references legacy Darwin triple or Rosetta'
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
  pass "verify.sh: 3-platform targets, host check before mkdir"
else
  fail "verify.sh: target constraint is incomplete ($reason)"
fi

if grep -qF 'docs/desktop-redesign.md' "$VERIFY"; then
  fail "verify.sh: still references historical docs/desktop-redesign.md"
else
  pass "verify.sh: reads authoritative components.env instead of historical docs"
fi

if grep -qE 'SYS_FFMPEG|SYS_FF' "$VERIFY"; then
  fail "verify.sh: still references system FFmpeg"
else
  pass "verify.sh: self-contained without system FFmpeg dependency"
fi

if grep -qF 'OTOOL=${OTOOL:-otool}' "$VERIFY" &&
   grep -qF 'if ! deps=$("$OTOOL" -L "$binary"' "$VERIFY" &&
   grep -qF "reported no dependencies" "$VERIFY"; then
  pass "verify.sh: macOS dylib check fails when otool fails or lists nothing"
else
  fail "verify.sh: macOS dylib check can pass without inspecting the binary"
fi

if grep -qF 'READELF=${READELF:-readelf}' "$VERIFY" &&
   grep -qF 'if ! dyn=$("$READELF" -d "$binary"' "$VERIFY" &&
   grep -qF '(NEEDED)' "$VERIFY"; then
  pass "verify.sh: Linux ELF check fails when readelf fails or finds NEEDED dependencies"
else
  fail "verify.sh: Linux ELF check missing READELF override or NEEDED rejection"
fi

if grep -qF 'win_bin=$(cygpath -m "$binary")' "$VERIFY" &&
   grep -qF 'MSYS2_ARG_CONV_EXCL="*" "$DUMPBIN" /NOLOGO /HEADERS "$win_bin"' "$VERIFY" &&
   grep -qF 'MSYS2_ARG_CONV_EXCL="*" "$DUMPBIN" /NOLOGO /DEPENDENTS "$win_bin"' "$VERIFY"; then
  pass "verify.sh: Windows PE check converts paths via cygpath -m before MSYS2_ARG_CONV_EXCL dumpbin"
else
  fail "verify.sh: missing cygpath -m + MSYS2_ARG_CONV_EXCL dumpbin verification"
fi

if grep -qF 'LICENSE_OUT=$("$FF" -L 2>&1 | tr -d '\''\r'\'' | tr '\''\n'\'' '\'' '\'')' "$VERIFY" &&
   ! grep -qF "tr '\\r\\n' '  '" "$VERIFY"; then
  pass "verify.sh: strips CR before replacing LF so wrapped license text keeps single spaces"
else
  fail "verify.sh: must strip CR before replacing LF (tr '\\r\\n' '  ' doubles spaces)"
fi

if grep -qF '[ "$listing" = muxers ] && [ "$name" = pcm_f32le ] && query=f32le' "$VERIFY" &&
   grep -qF -- '-c:a pcm_f32le -f f32le pipe:1' "$VERIFY"; then
  pass "verify.sh: maps muxer pcm_f32le -> f32le and exercises -f f32le pipe:1 streaming"
else
  fail "verify.sh: missing pcm_f32le -> f32le muxer mapping or pipe:1 streaming check"
fi

if grep -qF -- '--skip-metadata' "$VERIFY"; then
  fail "verify.sh: must not provide a --skip-metadata bypass"
else
  pass "verify.sh: enforces SHA256SUMS and BUILD_INFO.txt unconditionally"
fi

# ---------------------------------------------------------------------------
# Workflows:
# - ffmpeg.yml (Task 4): Style A 3-platform builds (macos-arm64, windows-amd64,
#   linux-amd64 via Alpine docker + versions.env ALPINE_IMAGE), self-contained
#   verify.sh (no brew install ffmpeg / SYS_FFMPEG), and immutable publish job
#   (--latest=false, no --prerelease). Keeps workflow_call during Stage 1 until
#   Task 8 decouples bundle.yml.
# - bundle.yml: keeps TRIPLE: aarch64-apple-darwin until Stage 2 Task 8.
# ---------------------------------------------------------------------------
FFMPEG_YML="$HERE/../../../.github/workflows/ffmpeg.yml"
BUNDLE_YML="$HERE/../../../.github/workflows/bundle.yml"

workflow_job() {
  awk -v job="$2" '
    /^  [A-Za-z0-9_-]+:[[:space:]]*$/ {
      if (inside) exit
      if ($0 == "  " job ":") { inside = 1; next }
    }
    inside { print }
  ' "$1"
}

ffmpeg_top=$(awk '/^jobs:[[:space:]]*$/ { exit } { print }' "$FFMPEG_YML")
ffmpeg_code=$(sed 's/#.*//' "$FFMPEG_YML")
ffmpeg_macos=$(workflow_job "$FFMPEG_YML" macos | sed 's/#.*//')
ffmpeg_windows=$(workflow_job "$FFMPEG_YML" windows | sed 's/#.*//')
ffmpeg_linux=$(workflow_job "$FFMPEG_YML" linux | sed 's/#.*//')
ffmpeg_publish=$(workflow_job "$FFMPEG_YML" publish | sed 's/#.*//')

if grep -qF 'workflow_call:' <<<"$ffmpeg_top" &&
   grep -qF 'workflow_dispatch:' <<<"$ffmpeg_top" &&
   grep -qF 'release_tag:' <<<"$ffmpeg_top" &&
   grep -qF 'contents: read' <<<"$ffmpeg_top"; then
  pass "ffmpeg.yml: keeps Stage-1 workflow_call, workflow_dispatch.inputs.release_tag, and read-only top permissions"
else
  fail "ffmpeg.yml: missing Stage-1 triggers or top-level contents: read permissions"
fi

if grep -qF 'brew install ffmpeg' <<<"$ffmpeg_code" ||
   grep -qE 'SYS_FFMPEG|SYS_FFPROBE|check-build\.sh|verify-windows\.sh' <<<"$ffmpeg_code" ||
   grep -qF 'build.sh' <<<"$ffmpeg_code"; then
  fail "ffmpeg.yml: still references system ffmpeg or obsolete build/verify scripts"
else
  pass "ffmpeg.yml: no brew install ffmpeg, SYS_FFMPEG, or obsolete scripts"
fi

if grep -qF 'x86_64-apple-darwin' <<<"$ffmpeg_macos" ||
   grep -qF 'aarch64-apple-darwin' <<<"$ffmpeg_macos" ||
   grep -qF 'Rosetta' <<<"$ffmpeg_macos" ||
   grep -qE '^[[:space:]]+matrix:' <<<"$ffmpeg_macos"; then
  fail "ffmpeg.yml: macos job contains legacy Darwin triple, Rosetta, or matrix"
else
  pass "ffmpeg.yml: macos job has no legacy triple, Rosetta, or matrix"
fi

if grep -qF 'SIDECAR_PLATFORM: macos-arm64' <<<"$ffmpeg_macos" &&
   grep -qF 'scripts/build-ffmpeg/build-macos.sh' <<<"$ffmpeg_macos" &&
   grep -qF 'scripts/build-ffmpeg/verify.sh' <<<"$ffmpeg_macos" &&
   grep -qF 'scripts/build-ffmpeg/tests/test-verify-negative.sh' <<<"$ffmpeg_macos"; then
  pass "ffmpeg.yml: macos job runs build-macos.sh, verify.sh, and test-verify-negative.sh for macos-arm64"
else
  fail "ffmpeg.yml: macos job missing macos-arm64 build/verify/negative-test steps"
fi

if grep -qF 'SIDECAR_PLATFORM: windows-amd64' <<<"$ffmpeg_windows" &&
   ! grep -qE '^[[:space:]]+PLATFORM:' <<<"$ffmpeg_windows" &&
   grep -qF 'scripts/build-ffmpeg/build-windows.sh' <<<"$ffmpeg_windows" &&
   grep -qF 'scripts/build-ffmpeg/verify.sh' <<<"$ffmpeg_windows"; then
  pass "ffmpeg.yml: windows job runs build-windows.sh and verify.sh for windows-amd64 without PLATFORM collision"
else
  fail "ffmpeg.yml: windows job missing windows-amd64 build/verify steps or reintroduces PLATFORM env collision"
fi

if grep -qF 'SIDECAR_PLATFORM: linux-amd64' <<<"$ffmpeg_linux" &&
   grep -qF 'versions.env' <<<"$ffmpeg_linux" &&
   grep -qF 'ALPINE_IMAGE' <<<"$ffmpeg_linux" &&
   grep -qF 'docker run' <<<"$ffmpeg_linux" &&
   ! grep -qE '^[[:space:]]+container:' <<<"$ffmpeg_linux" &&
   grep -qF 'scripts/build-ffmpeg/build-linux.sh' <<<"$ffmpeg_linux" &&
   grep -qF 'scripts/build-ffmpeg/verify.sh' <<<"$ffmpeg_linux"; then
  pass "ffmpeg.yml: linux job runs build-linux.sh and verify.sh inside pinned Alpine docker for linux-amd64"
else
  fail "ffmpeg.yml: linux job missing linux-amd64 Alpine docker build/verify configuration"
fi

if grep -qF 'contents: write' <<<"$ffmpeg_publish" &&
   grep -qF 'refs/heads/main' <<<"$ffmpeg_publish" &&
   grep -qF 'VALIDSIG $FFMPEG_GPG_FINGERPRINT' <<<"$ffmpeg_publish" &&
   grep -qF 'reelvox-ffmpeg-sources.tar.gz' <<<"$ffmpeg_publish" &&
   grep -qF 'SHA256SUMS.txt' <<<"$ffmpeg_publish" &&
   grep -qF 'sidecars.lock' <<<"$ffmpeg_publish" &&
   grep -qF 'chmod 0755' <<<"$ffmpeg_publish" &&
   grep -qF 'gh release create' <<<"$ffmpeg_publish" &&
   grep -qF -- '--latest=false' <<<"$ffmpeg_publish" &&
   ! grep -qF -- '--prerelease' <<<"$ffmpeg_publish"; then
  pass "ffmpeg.yml: publish job enforces main/immutability, GPG/SHA256, chmod +x, sidecars.lock, and --latest=false (no --prerelease)"
else
  fail "ffmpeg.yml: publish job missing required immutability, archive, lockfile, or release flags"
fi

# bundle.yml remains on TRIPLE: aarch64-apple-darwin until Stage 2 Task 8.
bundle_macos_part=$(awk 'BEGIN { keep = 1 } /^  windows:$/ { keep = 0 } keep { print }' "$BUNDLE_YML")
if grep -qF 'x86_64-apple-darwin' <<<"$bundle_macos_part" ||
   grep -qF 'Rosetta' <<<"$bundle_macos_part"; then
  fail "bundle.yml: macOS job still mentions Intel or Rosetta"
else
  pass "bundle.yml: macOS job has no Intel target"
fi
if grep -qE '^[[:space:]]+matrix:' <<<"$bundle_macos_part"; then
  fail "bundle.yml: macOS job is still a matrix"
else
  pass "bundle.yml: macOS job is not a matrix"
fi
if grep -qF 'TRIPLE: aarch64-apple-darwin' <<<"$bundle_macos_part"; then
  pass "bundle.yml: macOS triple is fixed"
else
  fail "bundle.yml: missing fixed TRIPLE"
fi

printf '\n'
if [ "$FAILED" -ne 0 ]; then
  printf '%d build script check(s) failed\n' "$FAILED" >&2
  exit 1
fi
printf 'All build script checks passed\n'
