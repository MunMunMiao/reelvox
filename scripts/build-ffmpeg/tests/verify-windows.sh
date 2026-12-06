#!/usr/bin/env bash
# Verify built Windows x64 MSVC ffmpeg/ffprobe sidecars.
#
# Runs in MSYS2 MINGW64 (`path-type: inherit`) with MSVC `dumpbin.exe` on PATH:
# - policy flags and LGPL 2.1 license banner (-version, -L)
# - every component in scripts/build-ffmpeg/components.env is compiled in
# - only file and pipe protocols are enabled; zero GPL-only encoders; no ffplay
# - PE x64 headers and DLL imports limited to Windows system & MSVC CRT DLLs
# - SHA256SUMS and BUILD_INFO.txt match the built binaries and versions.env
# - self-contained 8-preset transcode + ffprobe + decode roundtrip (no system ffmpeg)
#
# Usage: ./scripts/build-ffmpeg/tests/verify-windows.sh [x86_64-pc-windows-msvc]
set -uo pipefail

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
VERSIONS="$HERE/../versions.env"
COMPONENTS="$HERE/../components.env"

TRIPLE=${1:-x86_64-pc-windows-msvc}
if [ "$TRIPLE" != "x86_64-pc-windows-msvc" ]; then
  printf 'error: unsupported target triple %s (only x86_64-pc-windows-msvc)\n' "$TRIPLE" >&2
  exit 2
fi

[ -f "$VERSIONS" ] || { printf 'error: missing %s\n' "$VERSIONS" >&2; exit 2; }
[ -f "$COMPONENTS" ] || { printf 'error: missing %s\n' "$COMPONENTS" >&2; exit 2; }
# shellcheck source=../versions.env
. "$VERSIONS"
# shellcheck source=../components.env
. "$COMPONENTS"

OUT="$HERE/../out/$TRIPLE"
FF="$OUT/ffmpeg-$TRIPLE.exe"
FP="$OUT/ffprobe-$TRIPLE.exe"

[ -f "$FF" ] && [ -f "$FP" ] || {
  printf 'error: missing sidecars under %s; run build-windows.sh %s first\n' "$OUT" "$TRIPLE" >&2
  exit 2
}
command -v dumpbin >/dev/null 2>&1 || {
  printf 'error: dumpbin.exe not found on PATH\n' >&2
  exit 2
}
command -v cygpath >/dev/null 2>&1 || {
  printf 'error: cygpath not found on PATH\n' >&2
  exit 2
}

FAILED=0
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$*" >&2; }
pass() { printf 'ok    %s\n' "$*"; }

TMP=$(mktemp -d "${TMPDIR:-/tmp}/rv-verify-win.XXXXXX")
trap 'rm -rf "$TMP"' EXIT

# ---------------------------------------------------------------------------
# 1. Policy flags and LGPL 2.1 license banner
# ---------------------------------------------------------------------------
VERSION_OUT=$("$FF" -hide_banner -version 2>&1 | tr -d '\r')
VERSION_FLAT=$(printf '%s\n' "$VERSION_OUT" | tr -d "'")
if [ -z "$VERSION_OUT" ]; then
  fail "ffmpeg -version produced no output"
else
  pass "ffmpeg -version executed"
  for flag in --disable-everything --disable-autodetect --disable-network \
              --disable-doc --disable-ffplay --enable-small --disable-gpl \
              --disable-version3 --enable-libmp3lame --enable-libopus \
              --pkg-config-flags=--static; do
    case "$VERSION_FLAT" in
      *"$flag"*) pass "configuration has $flag" ;;
      *) fail "configuration is missing $flag" ;;
    esac
  done
  for flag in --enable-gpl --enable-nonfree --enable-version3; do
    case "$VERSION_FLAT" in
      *"$flag"*) fail "configuration contains $flag" ;;
      *) pass "configuration has no $flag" ;;
    esac
  done
fi

LICENSE_OUT=$("$FF" -L 2>&1 | tr -d '\r' | tr '\n' ' ')
if printf '%s' "$LICENSE_OUT" | grep -q 'GNU Lesser General Public License'; then
  pass "license banner names GNU Lesser General Public License"
else
  fail "license banner does not name GNU Lesser General Public License"
fi
if printf '%s' "$LICENSE_OUT" | grep -q 'version 2.1 of the License'; then
  pass "license banner states version 2.1"
else
  fail "license banner does not state version 2.1"
fi

if "$FP" -hide_banner -version >/dev/null 2>&1; then
  pass "ffprobe -version executed"
else
  fail "ffprobe -version failed"
fi

# ---------------------------------------------------------------------------
# 2. Component parity with components.env, protocols, GPL exclusion, no ffplay
# ---------------------------------------------------------------------------
list_names() {
  "$FF" -hide_banner "-$1" 2>/dev/null | tr -d '\r' |
    sed -E 's/^ *[A-Z.]+ +//' |
    grep -v -e '^ *=' -e '^ *------' -e '^[A-Z][a-z]*:$' |
    awk 'NF >= 1 { print $1 }'
}

component_present() {
  [ "$(list_names "$1" | tr ',' '\n' | grep -cxF -- "$2")" -ne 0 ]
}

expected_components() {
  local csv=
  case "$1" in
    protocol) csv=$FFMPEG_PROTOCOLS ;;
    demuxer)  csv=$FFMPEG_DEMUXERS ;;
    decoder)  csv=$FFMPEG_DECODERS ;;
    encoder)  csv=$FFMPEG_ENCODERS ;;
    muxer)    csv=$FFMPEG_MUXERS ;;
    parser)   csv=$FFMPEG_PARSERS ;;
    filter)   csv=$FFMPEG_FILTERS ;;
    *) return 1 ;;
  esac
  printf '%s\n' "$csv" | tr ',' '\n'
}

for kind in demuxer decoder encoder muxer filter; do
  case "$kind" in
    demuxer) listing=demuxers ;;
    decoder) listing=decoders ;;
    encoder) listing=encoders ;;
    muxer)   listing=muxers ;;
    filter)  listing=filters ;;
  esac
  missing=0
  while IFS= read -r name; do
    [ -n "$name" ] || continue
    query=$name
    [ "$listing" = demuxers ] && [ "$name" = shorten ] && query=shn
    if ! component_present "$listing" "$query"; then
      fail "missing $kind from components.env: $name"
      missing=1
    fi
  done < <(expected_components "$kind")
  [ "$missing" = 0 ] && pass "all components.env $kind components present"
done

case "$VERSION_FLAT" in
  *"--enable-parser=$FFMPEG_PARSERS"*)
    pass "parser list matches components.env ($FFMPEG_PARSERS)" ;;
  *)
    fail "parser list does not match components.env ($FFMPEG_PARSERS)" ;;
esac

expected_protocols=$(expected_components protocol | sort -u | tr '\n' ' ')
protocols=$("$FF" -hide_banner -protocols 2>/dev/null | tr -d '\r' |
  awk '/^ +[a-z0-9]+ *$/ { gsub(/ /, ""); print }' | sort -u | tr '\n' ' ')
if [ "$protocols" = "$expected_protocols" ]; then
  pass "protocols match components.env ($FFMPEG_PROTOCOLS)"
else
  fail "unexpected protocol set: '$protocols' (expected '$expected_protocols')"
fi

gpl_encoders=0
for encoder in libx264 libx265 libfdk_aac libvidstab; do
  if component_present encoders "$encoder"; then
    fail "GPL encoder present: $encoder"
    gpl_encoders=1
  fi
done
[ "$gpl_encoders" = 0 ] && pass "no GPL-only encoders"

if [ -e "$OUT/ffplay-$TRIPLE" ] || [ -e "$OUT/ffplay-$TRIPLE.exe" ]; then
  fail "ffplay was built and shipped"
else
  pass "no ffplay sidecar in $OUT"
fi

# ---------------------------------------------------------------------------
# 3. PE x64 headers and dynamic library imports (system & MSVC CRT DLLs only)
# ---------------------------------------------------------------------------
check_pe_binary() {
  local binary=$1 win_bin headers deps dll lower count=0 bad=0
  win_bin=$(cygpath -m "$binary")

  if ! headers=$(MSYS2_ARG_CONV_EXCL="*" dumpbin /NOLOGO /HEADERS "$win_bin" 2>&1 | tr -d '\r'); then
    fail "$(basename "$binary"): dumpbin /HEADERS failed"
    return
  fi
  if printf '%s\n' "$headers" | grep -q '8664 machine (x64)'; then
    pass "$(basename "$binary"): PE machine type is x64"
  else
    fail "$(basename "$binary"): PE machine type is not x64"
  fi

  if ! deps=$(MSYS2_ARG_CONV_EXCL="*" dumpbin /NOLOGO /DEPENDENTS "$win_bin" 2>&1 | tr -d '\r'); then
    fail "$(basename "$binary"): dumpbin /DEPENDENTS failed"
    return
  fi
  while IFS= read -r dll; do
    [ -n "$dll" ] || continue
    count=$((count + 1))
    lower=$(printf '%s' "$dll" | tr '[:upper:]' '[:lower:]')
    case "$lower" in
      kernel32.dll|user32.dll|advapi32.dll|bcrypt.dll|bcryptprimitives.dll|\
      ole32.dll|shell32.dll|shlwapi.dll|ws2_32.dll|psapi.dll|ntdll.dll|\
      ucrtbase.dll|vcruntime*.dll|msvcp*.dll|api-ms-win-*.dll|ext-ms-win-*.dll)
        ;;
      *)
        fail "$(basename "$binary"): unexpected non-system DLL dependency '$dll'"
        bad=1
        ;;
    esac
  done < <(printf '%s\n' "$deps" | awk '/^[[:space:]]+[A-Za-z0-9._-]+\.[Dd][Ll][Ll][[:space:]]*$/ { gsub(/[[:space:]]/, ""); print }')

  if [ "$count" -eq 0 ]; then
    fail "$(basename "$binary"): dumpbin /DEPENDENTS listed no DLL dependencies"
  elif [ "$bad" -eq 0 ]; then
    pass "$(basename "$binary"): links only Windows system/CRT DLLs ($count dependencies)"
  fi
}

check_pe_binary "$FF"
check_pe_binary "$FP"

# ---------------------------------------------------------------------------
# 4. SHA256SUMS and BUILD_INFO.txt
# ---------------------------------------------------------------------------
if (cd "$OUT" && sha256sum -c SHA256SUMS >"$TMP/sha.log" 2>&1); then
  pass "SHA256SUMS matches the sidecars"
else
  fail "SHA256SUMS does not match: $(cat "$TMP/sha.log")"
fi

for expected in "FFmpeg version: $FFMPEG_VERSION" \
                "LAME version: $LAME_VERSION" \
                "LAME embedded decoder: not included" \
                "Opus version: $OPUS_VERSION" \
                "Configure line:"; do
  if grep -qF -- "$expected" "$OUT/BUILD_INFO.txt" 2>/dev/null; then
    pass "BUILD_INFO.txt has '$expected'"
  else
    fail "BUILD_INFO.txt is missing '$expected'"
  fi
done

# ---------------------------------------------------------------------------
# 5. Self-contained 8-preset transcode + ffprobe + decode roundtrip
# ---------------------------------------------------------------------------
generate_wav_fixtures() {
  local wav16=$1 wav24=$2
  if command -v python3 >/dev/null 2>&1 && python3 -c 'import math, struct' >/dev/null 2>&1; then
    python3 - "$wav16" "$wav24" <<'PY'
import math, struct, sys

sr = 44100
channels = 2
frames = sr  # 1 second

def write_wav(path: str, bits: int) -> None:
    bps = bits // 8
    data = bytearray()
    scale = (1 << (bits - 1)) - 1
    for i in range(frames):
        sample = int(round(0.25 * scale * math.sin(2.0 * math.pi * 440.0 * i / sr)))
        if bits == 16:
            packed = struct.pack("<h", sample)
        else:
            packed = struct.pack("<i", sample)[:3]
        data.extend(packed * channels)
    data_size = len(data)
    header = struct.pack(
        "<4sI4s4sIHHIIHH4sI",
        b"RIFF",
        36 + data_size,
        b"WAVE",
        b"fmt ",
        16,
        1,
        channels,
        sr,
        sr * channels * bps,
        channels * bps,
        bits,
        b"data",
        data_size,
    )
    with open(path, "wb") as f:
        f.write(header)
        f.write(data)

write_wav(sys.argv[1], 16)
write_wav(sys.argv[2], 24)
PY
    return 0
  fi

  # Fallback when python3 is unavailable: pure gawk -b PCM WAV generator.
  LC_ALL=C gawk -b -v out16="$wav16" -v out24="$wav24" '
    function u16(v) { return sprintf("%c%c", v % 256, int(v / 256) % 256) }
    function u32(v) {
      return sprintf("%c%c%c%c", v % 256, int(v / 256) % 256, int(v / 65536) % 256, int(v / 16777216) % 256)
    }
    function write_wav(path, bits,    sr, ch, frames, bps, data_size, i, s, b0, b1, b2, v) {
      sr = 44100; ch = 2; frames = 44100; bps = bits / 8; data_size = frames * ch * bps
      printf "RIFF%sWAVEfmt %s%s%s%s%s%s%sdata%s",
        u32(36 + data_size), u32(16), u16(1), u16(ch), u32(sr),
        u32(sr * ch * bps), u16(ch * bps), u16(bits), u32(data_size) > path
      for (i = 0; i < frames; i++) {
        v = int(sin(6.283185307179586 * 440 * i / sr) * (bits == 16 ? 8192 : 2097152))
        if (v < 0) v += (bits == 16 ? 65536 : 16777216)
        b0 = v % 256; b1 = int(v / 256) % 256
        if (bits == 16) {
          printf "%c%c%c%c", b0, b1, b0, b1 > path
        } else {
          b2 = int(v / 65536) % 256
          printf "%c%c%c%c%c%c", b0, b1, b2, b0, b1, b2 > path
        }
      }
      close(path)
    }
    BEGIN { write_wav(out16, 16); write_wav(out24, 24) }
  '
}

if generate_wav_fixtures "$TMP/source16.wav" "$TMP/source24.wav"; then
  pass "generated 16-bit and 24-bit PCM WAV test fixtures"
else
  fail "could not generate PCM WAV test fixtures"
fi

transcode_roundtrip() {
  local label=$1 source=$2 expected=$3 output=$4
  shift 4
  if ! "$FF" -hide_banner -nostdin -y -loglevel error -i "$source" -map 0:a "$@" "$output"; then
    fail "$label: transcode failed"
    return
  fi
  if [ ! -s "$output" ]; then
    fail "$label: output file is empty"
    return
  fi
  local got
  got=$("$FP" -v error -select_streams a:0 -show_entries stream=codec_name -of csv=p=0 "$output" 2>/dev/null | tr -d '\r')
  if [ "$got" != "$expected" ]; then
    fail "$label: ffprobe reports '${got:-no stream}' instead of $expected"
    return
  fi
  if ! "$FF" -hide_banner -nostdin -v error -i "$output" -f null - 2>"$TMP/decode.err"; then
    fail "$label: decode roundtrip failed: $(head -3 "$TMP/decode.err" | tr -d '\r' | tr '\n' ' ')"
    return
  fi
  pass "$label: ffprobe=$got + decode roundtrip ok ($(stat -c%s "$output") bytes)"
}

transcode_roundtrip "mp3 320k"     "$TMP/source16.wav" mp3       "$TMP/preset-mp3-320k.mp3"  -c:a libmp3lame -b:a 320k
transcode_roundtrip "mp3 V0"       "$TMP/source16.wav" mp3       "$TMP/preset-mp3-v0.mp3"    -c:a libmp3lame -q:a 0
transcode_roundtrip "aac 256k m4a" "$TMP/source16.wav" aac       "$TMP/preset-aac-256k.m4a"  -c:a aac -b:a 256k
transcode_roundtrip "alac m4a"     "$TMP/source16.wav" alac      "$TMP/preset-alac.m4a"      -c:a alac
transcode_roundtrip "flac -8"      "$TMP/source16.wav" flac      "$TMP/preset-flac.flac"     -c:a flac -compression_level 8
transcode_roundtrip "opus 160k"    "$TMP/source16.wav" opus      "$TMP/preset-opus.opus"     -c:a libopus -b:a 160k
transcode_roundtrip "wav 16-bit"   "$TMP/source16.wav" pcm_s16le "$TMP/preset-wav16.wav"     -c:a pcm_s16le
transcode_roundtrip "wav 24-bit"   "$TMP/source24.wav" pcm_s24le "$TMP/preset-wav24.wav"     -c:a pcm_s24le

printf '\n'
if [ "$FAILED" -ne 0 ]; then
  printf '%d Windows verification check(s) failed\n' "$FAILED" >&2
  exit 1
fi
printf 'All Windows verification checks passed for %s\n' "$TRIPLE"
