#!/usr/bin/env bash
# Verify a built ffmpeg/ffprobe sidecar pair.
#
# Usage: ./verify.sh aarch64-apple-darwin
#
# Test samples are generated with the system ffmpeg (GPL build, used only to
# produce input files); every transcode and every decode uses the sidecar
# binaries under test. Exits non-zero if any check fails.
set -uo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)

SYS_FFMPEG=${SYS_FFMPEG:-/opt/homebrew/bin/ffmpeg}
SYS_FFPROBE=${SYS_FFPROBE:-/opt/homebrew/bin/ffprobe}
# Overridable so the negative test can simulate a missing/broken otool.
OTOOL=${OTOOL:-otool}

TRIPLE=${1:-}
if [ -z "$TRIPLE" ]; then
  printf 'usage: %s aarch64-apple-darwin\n' "$0" >&2
  exit 2
fi

case "$TRIPLE" in
  aarch64-apple-darwin) ;;
  *)
    printf 'error: unsupported target triple %s\n' "$TRIPLE" >&2
    printf 'supported: aarch64-apple-darwin\n' >&2
    exit 2
    ;;
esac

# Before work/verify-* is created. Intel hosts and x86_64 slices are not run.
if [ "$(uname -m)" != arm64 ]; then
  printf 'error: refusing to verify on host arch %s (Apple Silicon arm64 only)\n' "$(uname -m)" >&2
  exit 2
fi

FF="$SCRIPT_DIR/out/$TRIPLE/ffmpeg-$TRIPLE"
FP="$SCRIPT_DIR/out/$TRIPLE/ffprobe-$TRIPLE"

die() { printf 'error: %s\n' "$*" >&2; exit 2; }
[ -x "$FF" ] || die "missing binary: $FF (run build.sh $TRIPLE first)"
[ -x "$FP" ] || die "missing binary: $FP (run build.sh $TRIPLE first)"
[ -x "$SYS_FFMPEG" ] || die "system ffmpeg not found at $SYS_FFMPEG (set SYS_FFMPEG)"

FAILED=0
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$*" >&2; }
pass() { printf 'ok    %s\n' "$*"; }

run_ff() { "$FF" "$@"; }
run_fp() { "$FP" "$@"; }

VWORK="$SCRIPT_DIR/work/verify-$TRIPLE"
rm -rf "$VWORK"
mkdir -p "$VWORK"

SINE="sine=frequency=440:sample_rate=44100:duration=1"
SINE_LONG="sine=frequency=440:sample_rate=44100:duration=3"

# ---------------------------------------------------------------------------
# 3. Version: LGPL build with GPL disabled
# ---------------------------------------------------------------------------

VERSION_OUT=$(run_ff -version 2>&1)
if [ -z "$VERSION_OUT" ]; then
  fail "ffmpeg -version produced no output"
else
  pass "ffmpeg -version executed"
  if printf '%s\n' "$VERSION_OUT" | grep -q -- '--disable-gpl'; then
    pass "configuration contains --disable-gpl"
  else
    fail "configuration does not contain --disable-gpl"
  fi
  # FFmpeg 9 dropped the "License:" line from -version; the license banner is
  # printed by -L and must state LGPL 2.1.
  LICENSE_OUT=$(run_ff -L 2>&1 | tr '\n' ' ')
  if printf '%s' "$LICENSE_OUT" | grep -q 'GNU Lesser General Public License'; then
    pass "license banner names the GNU Lesser General Public License"
  else
    fail "license banner does not name the GNU Lesser General Public License"
  fi
  if printf '%s' "$LICENSE_OUT" | grep -q 'version 2.1 of the License'; then
    pass "license banner states version 2.1"
  else
    fail "license banner does not state version 2.1"
  fi
  if printf '%s\n' "$VERSION_OUT" | grep -q -- '--enable-gpl'; then
    fail "configuration contains --enable-gpl"
  fi
  if printf '%s\n' "$VERSION_OUT" | grep -q -- '--enable-nonfree'; then
    fail "configuration contains --enable-nonfree"
  fi
fi
if run_fp -version >/dev/null 2>&1; then
  pass "ffprobe -version executed"
else
  fail "ffprobe -version failed"
fi

# ---------------------------------------------------------------------------
# Source samples
# ---------------------------------------------------------------------------

"$SYS_FFMPEG" -hide_banner -loglevel error -nostdin -y \
  -f lavfi -i "$SINE_LONG" -ac 2 -c:a pcm_s16le "$VWORK/source16.wav" ||
  die "could not generate $VWORK/source16.wav with the system ffmpeg"
"$SYS_FFMPEG" -hide_banner -loglevel error -nostdin -y \
  -f lavfi -i "$SINE_LONG" -ac 2 -c:a pcm_s24le "$VWORK/source24.wav" ||
  die "could not generate $VWORK/source24.wav with the system ffmpeg"

# ---------------------------------------------------------------------------
# 1. Built-in transcode presets (rv-media)
# ---------------------------------------------------------------------------

transcode_check() {
  # transcode_check <label> <source> <expected-codec> <output> <args...>
  local label=$1 source=$2 expected=$3 output=$4
  shift 4
  if ! run_ff -hide_banner -nostdin -y -loglevel error -i "$source" -map 0:a "$@" "$output"; then
    fail "$label: transcode failed"
    return
  fi
  if [ ! -s "$output" ]; then
    fail "$label: output file is empty"
    return
  fi
  local got
  got=$(run_fp -v error -select_streams a:0 -show_entries stream=codec_name -of csv=p=0 "$output" 2>/dev/null)
  if [ "$got" = "$expected" ]; then
    pass "$label: ffprobe reports $got ($(stat -f%z "$output") bytes)"
  else
    fail "$label: ffprobe reports '${got:-no stream}' instead of $expected"
  fi
}

transcode_check "mp3 320k"     "$VWORK/source16.wav" mp3       "$VWORK/preset-mp3-320k.mp3"  -c:a libmp3lame -b:a 320k
transcode_check "mp3 V0"       "$VWORK/source16.wav" mp3       "$VWORK/preset-mp3-v0.mp3"    -c:a libmp3lame -q:a 0
transcode_check "aac 256k m4a" "$VWORK/source16.wav" aac       "$VWORK/preset-aac-256k.m4a"  -c:a aac -b:a 256k
transcode_check "alac m4a"     "$VWORK/source16.wav" alac      "$VWORK/preset-alac.m4a"      -c:a alac
transcode_check "flac -8"      "$VWORK/source16.wav" flac      "$VWORK/preset-flac.flac"     -c:a flac -compression_level 8
transcode_check "opus 160k"    "$VWORK/source16.wav" opus      "$VWORK/preset-opus.opus"     -c:a libopus -b:a 160k
transcode_check "wav 16-bit"   "$VWORK/source16.wav" pcm_s16le "$VWORK/preset-wav16.wav"     -c:a pcm_s16le
transcode_check "wav 24-bit"   "$VWORK/source24.wav" pcm_s24le "$VWORK/preset-wav24.wav"     -c:a pcm_s24le

# ---------------------------------------------------------------------------
# 2. Decode one sample of every supported source format
# ---------------------------------------------------------------------------

sys_has_encoder() {
  "$SYS_FFMPEG" -hide_banner -encoders 2>/dev/null |
    awk -v encoder="$1" '$2 == encoder { found = 1 } END { exit !found }'
}

decode_check() {
  # decode_check <label> <expected-codec> <file> <generation args...>
  local label=$1 expected=$2 file=$3
  shift 3
  if ! "$SYS_FFMPEG" -hide_banner -loglevel error -nostdin -y \
      -f lavfi -i "$SINE" -ac 2 "$@" "$VWORK/$file"; then
    fail "$label: system ffmpeg could not generate the sample"
    return
  fi
  if ! run_ff -hide_banner -nostdin -v error -i "$VWORK/$file" -f null - 2>"$VWORK/decode-$label.log"; then
    fail "$label: sidecar ffmpeg failed to decode"
    sed 's/^/      /' "$VWORK/decode-$label.log" >&2
    return
  fi
  local got
  got=$(run_fp -v error -select_streams a:0 -show_entries stream=codec_name -of csv=p=0 "$VWORK/$file" 2>/dev/null)
  if [ "$got" = "$expected" ]; then
    pass "decode $label: $got"
  else
    fail "decode $label: ffprobe reports '${got:-no stream}' instead of $expected"
  fi
}

decode_check flac   flac   sample.flac  -c:a flac
decode_check mp3    mp3    sample.mp3   -c:a libmp3lame -b:a 320k
decode_check aac    aac    sample.aac   -c:a aac -b:a 192k -f adts
decode_check alac   alac   sample.m4a   -c:a alac
decode_check vorbis vorbis sample.ogg   -c:a vorbis -strict -2
decode_check opus   opus   sample.opus  -c:a libopus -b:a 96k
decode_check wav    pcm_s16le sample.wav -c:a pcm_s16le
decode_check aiff   pcm_s16be sample.aiff -c:a pcm_s16be
decode_check wma    wmav2  sample.wma   -c:a wmav2 -f asf
decode_check tta    tta    sample.tta   -c:a tta
if sys_has_encoder wavpack; then
  decode_check wavpack wavpack sample.wv -c:a wavpack -strict -2
else
  printf 'skip  wavpack: system ffmpeg has no wavpack encoder\n'
fi
if sys_has_encoder ape; then
  decode_check ape ape sample.ape -c:a ape -strict -2
else
  printf 'skip  ape: system ffmpeg has no ape encoder\n'
fi
if sys_has_encoder shorten; then
  decode_check shn shorten sample.shn -c:a shorten
else
  printf 'skip  shn: system ffmpeg has no shorten encoder\n'
fi

# ---------------------------------------------------------------------------
# 4. Dynamic library links (macOS)
# ---------------------------------------------------------------------------

if [ "$(uname -s)" = "Darwin" ]; then
  check_dylibs() {
    local binary=$1 lib bad=0 count=0 deps
    if ! deps=$("$OTOOL" -L "$binary" 2>&1); then
      fail "$(basename "$binary"): '$OTOOL -L' failed, cannot inspect links"
      return
    fi
    while IFS= read -r lib; do
      [ -n "$lib" ] || continue
      count=$((count + 1))
      case "$lib" in
        /usr/lib/*|/System/Library/*) ;;
        *) fail "$(basename "$binary"): non-system dylib '$lib'"; bad=1 ;;
      esac
    done < <(printf '%s\n' "$deps" | tail -n +2 | awk '{print $1}')
    if [ "$count" -eq 0 ]; then
      fail "$(basename "$binary"): '$OTOOL -L' reported no dependencies"
    elif [ "$bad" = 0 ]; then
      pass "$(basename "$binary"): links only system libraries ($count dependencies)"
    fi
  }
  check_dylibs "$FF"
  check_dylibs "$FP"
else
  printf 'skip  dynamic library check (only implemented for macOS)\n'
fi

# ---------------------------------------------------------------------------
# 5. Binary sizes
# ---------------------------------------------------------------------------

printf '\nBinary sizes:\n'
for binary in "$FF" "$FP"; do
  bytes=$(stat -f%z "$binary")
  printf '  %-32s %10s bytes  (%s KiB)\n' "$(basename "$binary")" "$bytes" "$((bytes / 1024))"
done

printf '\n'
if [ "$FAILED" -ne 0 ]; then
  printf '%d check(s) failed\n' "$FAILED" >&2
  exit 1
fi
printf 'All checks passed for %s\n' "$TRIPLE"
