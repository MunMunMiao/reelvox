#!/usr/bin/env bash
# Adversarial checks for scripts/build-ffmpeg/verify.sh.
#
# These build throwaway sidecar pairs in a temporary directory and run the
# real verify.sh against them (via a symlink, so SCRIPT_DIR resolves to the
# throwaway tree). Each case asserts the exit status and the specific failure
# line verify.sh is supposed to produce, proving verify.sh rejects each defect
# without failing blindly.
#
# Usage: ./scripts/build-ffmpeg/tests/test-verify-negative.sh
set -uo pipefail

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
VERIFY="$HERE/../verify.sh"
VERSIONS_SRC="$HERE/../versions.env"
COMPONENTS_SRC="$HERE/../components.env"
MAC=macos-arm64
LIN=linux-amd64

REAL_FF=${REAL_FF:-"$HERE/../out/$MAC/ffmpeg-$MAC"}
REAL_FP=${REAL_FP:-"$HERE/../out/$MAC/ffprobe-$MAC"}

FAILED=0
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$*" >&2; }
pass() { printf 'ok    %s\n' "$*"; }

[ -f "$VERIFY" ] || { printf 'error: missing %s\n' "$VERIFY" >&2; exit 2; }
[ -f "$VERSIONS_SRC" ] || { printf 'error: missing %s\n' "$VERSIONS_SRC" >&2; exit 2; }
[ -f "$COMPONENTS_SRC" ] || { printf 'error: missing %s\n' "$COMPONENTS_SRC" >&2; exit 2; }
[ -x "$REAL_FF" ] && [ -x "$REAL_FP" ] || {
  printf 'error: reference binaries missing (%s, %s); run build-macos.sh %s or set REAL_FF/REAL_FP\n' "$REAL_FF" "$REAL_FP" "$MAC" >&2
  exit 2
}

# shellcheck source=../versions.env
. "$VERSIONS_SRC"

WORK=$(mktemp -d "${TMPDIR:-/tmp}/rv-verify-negative.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

# new_case <label> [platform] creates <work>/<label>/{verify.sh,versions.env,components.env,out/<platform>}
new_case() {
  local label=$1 plat=${2:-$MAC}
  local dir="$WORK/$label"
  mkdir -p "$dir/out/$plat"
  ln -s "$VERIFY" "$dir/verify.sh"
  ln -s "$VERSIONS_SRC" "$dir/versions.env"
  ln -s "$COMPONENTS_SRC" "$dir/components.env"
  printf '%s\n' "$dir"
}

write_case_metadata() {
  local dir=$1 plat=${2:-$MAC}
  local out="$dir/out/$plat"
  if command -v sha256sum >/dev/null 2>&1; then
    (cd "$out" && sha256sum "ffmpeg-$plat" "ffprobe-$plat" >SHA256SUMS)
  else
    (cd "$out" && shasum -a 256 "ffmpeg-$plat" "ffprobe-$plat" >SHA256SUMS)
  fi
  cat >"$out/BUILD_INFO.txt" <<INFO
Reelvox ffmpeg sidecar build information

Target platform: $plat
FFmpeg version: $FFMPEG_VERSION
LAME version: $LAME_VERSION
LAME embedded decoder: not included
Opus version: $OPUS_VERSION

Configure line:
  ./configure --disable-gpl --disable-version3
INFO
}

# run_case <dir> <log> [platform]; generates valid SHA256SUMS + BUILD_INFO.txt first.
run_case() {
  local dir=$1 log=$2 plat=${3:-$MAC}
  write_case_metadata "$dir" "$plat"
  "$dir/verify.sh" "$plat" >"$log" 2>&1
  CASE_STATUS=$?
}

expect_exit_nonzero() {
  if [ "$CASE_STATUS" -eq 0 ]; then
    fail "$1: verify.sh exited 0, expected failure"
    return
  fi
  pass "$1: verify.sh exited $CASE_STATUS"
}

expect_log() {
  grep -qF -- "$2" "$1" || fail "$(basename "$1"): missing expected line: $2"
}

# ---------------------------------------------------------------------------
# Control: the real binaries must pass, otherwise the negative cases prove
# nothing (a broken harness would "pass" every case by always failing).
# ---------------------------------------------------------------------------
dir=$(new_case control)
ln -s "$REAL_FF" "$dir/out/$MAC/ffmpeg-$MAC"
ln -s "$REAL_FP" "$dir/out/$MAC/ffprobe-$MAC"
run_case "$dir" "$WORK/control.log"
if [ "$CASE_STATUS" -eq 0 ]; then
  pass "control: real sidecars pass verify.sh"
else
  fail "control: real sidecars should pass but verify.sh exited $CASE_STATUS"
  tail -20 "$WORK/control.log" >&2
fi

# ---------------------------------------------------------------------------
# Missing encoder: a sidecar without libmp3lame must fail the MP3 presets.
# The non-MP3 presets still succeed, proving verify.sh is not failing blindly.
# ---------------------------------------------------------------------------
dir=$(new_case no-lame)
cat >"$dir/out/$MAC/ffmpeg-$MAC" <<WRAPPER
#!/usr/bin/env bash
for arg in "\$@"; do
  if [ "\$arg" = "libmp3lame" ]; then
    printf 'Unknown encoder libmp3lame\n' >&2
    exit 1
  fi
done
exec "$REAL_FF" "\$@"
WRAPPER
chmod +x "$dir/out/$MAC/ffmpeg-$MAC"
ln -s "$REAL_FP" "$dir/out/$MAC/ffprobe-$MAC"
run_case "$dir" "$WORK/no-lame.log"
expect_exit_nonzero "missing libmp3lame"
expect_log "$WORK/no-lame.log" "FAIL  mp3 320k: transcode failed"
expect_log "$WORK/no-lame.log" "FAIL  mp3 V0: transcode failed"
expect_log "$WORK/no-lame.log" "ok    aac 256k m4a: ffprobe reports aac"

# ---------------------------------------------------------------------------
# Review Focus #2: missing pcm_f32le / f32le muxer must fail both component
# parity (pcm_f32le -> f32le) and the live `-f f32le pipe:1` streaming check.
# ---------------------------------------------------------------------------
dir=$(new_case no-pcm-f32le)
cat >"$dir/out/$MAC/ffmpeg-$MAC" <<WRAPPER
#!/usr/bin/env bash
for arg in "\$@"; do
  if [ "\$arg" = "-muxers" ]; then
    "$REAL_FF" "\$@" | grep -vE '(^|[[:space:]])f32le([[:space:]]|\$)'
    exit \${PIPESTATUS[0]}
  fi
  if [ "\$arg" = "f32le" ]; then
    printf "Requested output format 'f32le' is not a suitable output format\n" >&2
    exit 1
  fi
done
exec "$REAL_FF" "\$@"
WRAPPER
chmod +x "$dir/out/$MAC/ffmpeg-$MAC"
ln -s "$REAL_FP" "$dir/out/$MAC/ffprobe-$MAC"
run_case "$dir" "$WORK/no-pcm-f32le.log"
expect_exit_nonzero "missing pcm_f32le muxer"
expect_log "$WORK/no-pcm-f32le.log" "FAIL  missing muxer from components.env: pcm_f32le"
expect_log "$WORK/no-pcm-f32le.log" "FAIL  pcm_f32le pipe:1 streaming failed:"
expect_log "$WORK/no-pcm-f32le.log" "ok    flac -8: ffprobe reports flac"

# Truncated/unaligned f32le pipe output (not divisible by 8 bytes per stereo frame).
dir=$(new_case bad-f32le-size)
cat >"$dir/out/$MAC/ffmpeg-$MAC" <<WRAPPER
#!/usr/bin/env bash
for arg in "\$@"; do
  if [ "\$arg" = "f32le" ]; then
    printf 'abc'
    exit 0
  fi
done
exec "$REAL_FF" "\$@"
WRAPPER
chmod +x "$dir/out/$MAC/ffmpeg-$MAC"
ln -s "$REAL_FP" "$dir/out/$MAC/ffprobe-$MAC"
run_case "$dir" "$WORK/bad-f32le-size.log"
expect_exit_nonzero "unaligned f32le pipe output"
expect_log "$WORK/bad-f32le-size.log" "FAIL  pcm_f32le pipe:1 output size 3 is not a non-zero multiple of 8 bytes"

# ---------------------------------------------------------------------------
# Homebrew dylib: a Mach-O sidecar that links a library outside /usr/lib and
# /System/Library must be caught by the otool check.
# ---------------------------------------------------------------------------
dir=$(new_case brew-dylib)
cp /bin/cp "$dir/out/$MAC/ffmpeg-$MAC"
cp /bin/cp "$dir/out/$MAC/ffprobe-$MAC"
for binary in "$dir/out/$MAC/ffmpeg-$MAC" "$dir/out/$MAC/ffprobe-$MAC"; do
  if ! install_name_tool -change /usr/lib/libSystem.B.dylib \
      /opt/homebrew/opt/example/lib/libSystem.B.dylib "$binary" 2>"$WORK/install_name_tool.err"; then
    fail "brew-dylib: could not rewrite $binary: $(cat "$WORK/install_name_tool.err")"
  fi
done
run_case "$dir" "$WORK/brew-dylib.log"
expect_exit_nonzero "Homebrew dylib"
expect_log "$WORK/brew-dylib.log" "non-system dylib '/opt/homebrew/opt/example/lib/libSystem.B.dylib'"

# ---------------------------------------------------------------------------
# Broken otool: when the link inspection itself fails, the portability check
# must fail instead of silently passing on empty output.
# ---------------------------------------------------------------------------
dir=$(new_case no-otool)
ln -s "$REAL_FF" "$dir/out/$MAC/ffmpeg-$MAC"
ln -s "$REAL_FP" "$dir/out/$MAC/ffprobe-$MAC"
write_case_metadata "$dir" "$MAC"
OTOOL=/usr/bin/false "$dir/verify.sh" "$MAC" >"$WORK/no-otool.log" 2>&1
CASE_STATUS=$?
expect_exit_nonzero "broken otool"
expect_log "$WORK/no-otool.log" "FAIL  ffmpeg-$MAC: '/usr/bin/false -L' failed, cannot inspect links"

# ---------------------------------------------------------------------------
# GPL configuration: a build that enabled GPL (and reports the GPL banner)
# must be rejected even when every transcode works.
# ---------------------------------------------------------------------------
dir=$(new_case gpl)
cat >"$dir/out/$MAC/ffmpeg-$MAC" <<WRAPPER
#!/usr/bin/env bash
for arg in "\$@"; do
  case "\$arg" in
    -version) "$REAL_FF" -version; printf ' --enable-gpl\n'; exit 0 ;;
    -L)       printf 'GNU General Public License version 2 or later\n'; exit 0 ;;
  esac
done
exec "$REAL_FF" "\$@"
WRAPPER
chmod +x "$dir/out/$MAC/ffmpeg-$MAC"
ln -s "$REAL_FP" "$dir/out/$MAC/ffprobe-$MAC"
run_case "$dir" "$WORK/gpl.log"
expect_exit_nonzero "GPL build"
expect_log "$WORK/gpl.log" "FAIL  configuration contains --enable-gpl"
expect_log "$WORK/gpl.log" "FAIL  license banner does not name the GNU Lesser General Public License"
expect_log "$WORK/gpl.log" "ok    flac -8: ffprobe reports flac"

# ---------------------------------------------------------------------------
# Wrong codec: a transcode that succeeds but produces the wrong codec must be
# caught. The wrapper rewrites the AAC request to ALAC.
# ---------------------------------------------------------------------------
dir=$(new_case wrong-codec)
cat >"$dir/out/$MAC/ffmpeg-$MAC" <<WRAPPER
#!/usr/bin/env bash
args=()
for arg in "\$@"; do
  if [ "\$arg" = aac ]; then arg=alac; fi
  args+=("\$arg")
done
exec "$REAL_FF" "\${args[@]}"
WRAPPER
chmod +x "$dir/out/$MAC/ffmpeg-$MAC"
ln -s "$REAL_FP" "$dir/out/$MAC/ffprobe-$MAC"
run_case "$dir" "$WORK/wrong-codec.log"
expect_exit_nonzero "wrong codec"
expect_log "$WORK/wrong-codec.log" "FAIL  aac 256k m4a: ffprobe reports 'alac' instead of aac"

# ---------------------------------------------------------------------------
# Empty output: a transcode that exits 0 but writes nothing must be caught.
# ---------------------------------------------------------------------------
dir=$(new_case empty-output)
cat >"$dir/out/$MAC/ffmpeg-$MAC" <<WRAPPER
#!/usr/bin/env bash
last=""
for arg in "\$@"; do
  last=\$arg
done
case "\$last" in
  *preset-flac.flac) : >"\$last"; exit 0 ;;
esac
exec "$REAL_FF" "\$@"
WRAPPER
chmod +x "$dir/out/$MAC/ffmpeg-$MAC"
ln -s "$REAL_FP" "$dir/out/$MAC/ffprobe-$MAC"
run_case "$dir" "$WORK/empty-output.log"
expect_exit_nonzero "empty output"
expect_log "$WORK/empty-output.log" "FAIL  flac -8: output file is empty"

# ---------------------------------------------------------------------------
# Metadata integrity: tampered SHA256SUMS and missing BUILD_INFO.txt must fail.
# ---------------------------------------------------------------------------
dir=$(new_case bad-sha256)
ln -s "$REAL_FF" "$dir/out/$MAC/ffmpeg-$MAC"
ln -s "$REAL_FP" "$dir/out/$MAC/ffprobe-$MAC"
write_case_metadata "$dir" "$MAC"
printf '0000000000000000000000000000000000000000000000000000000000000000  ffmpeg-%s\n' "$MAC" >"$dir/out/$MAC/SHA256SUMS"
"$dir/verify.sh" "$MAC" >"$WORK/bad-sha256.log" 2>&1
CASE_STATUS=$?
expect_exit_nonzero "tampered SHA256SUMS"
expect_log "$WORK/bad-sha256.log" "FAIL  SHA256SUMS does not match ffmpeg-$MAC and ffprobe-$MAC"

dir=$(new_case missing-build-info)
ln -s "$REAL_FF" "$dir/out/$MAC/ffmpeg-$MAC"
ln -s "$REAL_FP" "$dir/out/$MAC/ffprobe-$MAC"
write_case_metadata "$dir" "$MAC"
rm -f "$dir/out/$MAC/BUILD_INFO.txt"
"$dir/verify.sh" "$MAC" >"$WORK/missing-build-info.log" 2>&1
CASE_STATUS=$?
expect_exit_nonzero "missing BUILD_INFO.txt"
expect_log "$WORK/missing-build-info.log" "FAIL  BUILD_INFO.txt is missing in"

# ---------------------------------------------------------------------------
# Review Focus #5: simulated Linux linux-amd64 readelf -d NEEDED .so check.
# Clean static readelf output must pass (control), and NEEDED .so must fail.
# ---------------------------------------------------------------------------
LIN_FAKE="$WORK/linux-fake-bin"
mkdir -p "$LIN_FAKE"
cat >"$LIN_FAKE/uname" <<'EOS'
#!/usr/bin/env bash
case ${1:-} in
  -s) printf 'Linux\n' ;;
  -m) printf 'x86_64\n' ;;
  *)  printf 'Linux\n' ;;
esac
EOS
cat >"$LIN_FAKE/readelf-clean" <<'EOS'
#!/usr/bin/env bash
case ${1:-} in
  -h) printf '  Machine:                           Advanced Micro Devices X86-64\n' ;;
  -d) printf '\nThere is no dynamic section in this file.\n' ;;
  *)  exit 1 ;;
esac
EOS
cat >"$LIN_FAKE/readelf-needed" <<'EOS'
#!/usr/bin/env bash
case ${1:-} in
  -h) printf '  Machine:                           Advanced Micro Devices X86-64\n' ;;
  -d)
    printf 'Dynamic section at offset 0x1000 contains 2 entries:\n'
    printf '  Tag        Type                         Name/Value\n'
    printf ' 0x0000000000000001 (NEEDED)             Shared library: [libc.musl-x86_64.so.1]\n'
    ;;
  *) exit 1 ;;
esac
EOS
chmod +x "$LIN_FAKE/uname" "$LIN_FAKE/readelf-clean" "$LIN_FAKE/readelf-needed"

make_linux_wrappers() {
  local dir=$1
  cat >"$dir/out/$LIN/ffmpeg-$LIN" <<WRAPPER
#!/usr/bin/env bash
exec "$REAL_FF" "\$@"
WRAPPER
  cat >"$dir/out/$LIN/ffprobe-$LIN" <<WRAPPER
#!/usr/bin/env bash
exec "$REAL_FP" "\$@"
WRAPPER
  chmod +x "$dir/out/$LIN/ffmpeg-$LIN" "$dir/out/$LIN/ffprobe-$LIN"
  write_case_metadata "$dir" "$LIN"
}

dir=$(new_case linux-control "$LIN")
make_linux_wrappers "$dir"
PATH="$LIN_FAKE:$PATH" READELF="$LIN_FAKE/readelf-clean" "$dir/verify.sh" "$LIN" >"$WORK/linux-control.log" 2>&1
CASE_STATUS=$?
if [ "$CASE_STATUS" -eq 0 ]; then
  pass "linux-control: simulated static linux-amd64 sidecars pass verify.sh"
else
  fail "linux-control: simulated static linux-amd64 should pass but exited $CASE_STATUS"
  tail -20 "$WORK/linux-control.log" >&2
fi

dir=$(new_case linux-needed "$LIN")
make_linux_wrappers "$dir"
PATH="$LIN_FAKE:$PATH" READELF="$LIN_FAKE/readelf-needed" "$dir/verify.sh" "$LIN" >"$WORK/linux-needed.log" 2>&1
CASE_STATUS=$?
expect_exit_nonzero "Linux NEEDED .so library"
expect_log "$WORK/linux-needed.log" "FAIL  ffmpeg-$LIN: dynamically links shared libraries:"
expect_log "$WORK/linux-needed.log" "libc.musl-x86_64.so.1"
expect_log "$WORK/linux-needed.log" "ok    flac -8: ffprobe reports flac"

dir=$(new_case linux-no-readelf "$LIN")
make_linux_wrappers "$dir"
PATH="$LIN_FAKE:$PATH" READELF=/usr/bin/false "$dir/verify.sh" "$LIN" >"$WORK/linux-no-readelf.log" 2>&1
CASE_STATUS=$?
expect_exit_nonzero "broken readelf"
expect_log "$WORK/linux-no-readelf.log" "FAIL  ffmpeg-$LIN: '/usr/bin/false -h' failed, cannot inspect ELF header"

# ---------------------------------------------------------------------------
# Guards: unknown platform, legacy triple, Intel host, and missing binaries.
# ---------------------------------------------------------------------------
"$VERIFY" no-such-platform >"$WORK/unknown-platform.log" 2>&1
CASE_STATUS=$?
expect_exit_nonzero "unknown platform"
expect_log "$WORK/unknown-platform.log" "unsupported target platform no-such-platform"

"$VERIFY" aarch64-apple-darwin >"$WORK/legacy-arm.log" 2>&1
CASE_STATUS=$?
expect_exit_nonzero "legacy Darwin triple"
expect_log "$WORK/legacy-arm.log" "unsupported target platform aarch64-apple-darwin"
if [ -d "$HERE/../work/verify-aarch64-apple-darwin" ]; then
  fail "legacy Darwin triple: verify.sh created a work directory"
else
  pass "legacy Darwin triple: no work directory was created"
fi

"$VERIFY" x86_64-apple-darwin >"$WORK/intel.log" 2>&1
CASE_STATUS=$?
expect_exit_nonzero "Intel triple"
expect_log "$WORK/intel.log" "unsupported target platform x86_64-apple-darwin"
if grep -qF 'Rosetta' "$WORK/intel.log" || grep -qF 'arch -x86_64' "$WORK/intel.log"; then
  fail "Intel triple: verify.sh offered a Rosetta fallback"
else
  pass "Intel triple: no Rosetta fallback"
fi
if [ -d "$HERE/../work/verify-x86_64-apple-darwin" ]; then
  fail "Intel triple: verify.sh created a work directory"
else
  pass "Intel triple: no work directory was created"
fi

INTEL_FAKE="$WORK/intel-fake-bin"
mkdir -p "$INTEL_FAKE"
cat >"$INTEL_FAKE/uname" <<'EOS'
#!/usr/bin/env bash
case ${1:-} in
  -s) printf 'Darwin\n' ;;
  -m) printf 'x86_64\n' ;;
  *)  printf 'Darwin\n' ;;
esac
EOS
chmod +x "$INTEL_FAKE/uname"
dir=$(new_case intel-host)
PATH="$INTEL_FAKE:$PATH" "$dir/verify.sh" "$MAC" >"$WORK/intel-host.log" 2>&1
CASE_STATUS=$?
expect_exit_nonzero "Intel host guard"
expect_log "$WORK/intel-host.log" "refusing to verify $MAC on host arch x86_64"
if [ -d "$dir/work/verify-$MAC" ]; then
  fail "Intel host guard: verify.sh created a work directory"
else
  pass "Intel host guard: no work directory was created before host check"
fi

dir=$(new_case only-ffprobe)
ln -s "$REAL_FP" "$dir/out/$MAC/ffprobe-$MAC"
"$dir/verify.sh" "$MAC" >"$WORK/only-ffprobe.log" 2>&1
CASE_STATUS=$?
expect_exit_nonzero "missing ffmpeg"

printf '\n'
if [ "$FAILED" -ne 0 ]; then
  printf '%d negative check(s) failed\n' "$FAILED" >&2
  exit 1
fi
printf 'All verify.sh negative checks passed\n'
