#!/usr/bin/env bash
# Unified self-contained verifier for built Reelvox FFmpeg/FFprobe sidecars.
#
# Usage: ./verify.sh <macos-arm64|windows-amd64|linux-amd64>
#
# Zero system-FFmpeg dependency: test WAV fixtures are synthesized directly
# with Python 3 (or gawk fallback), and optional TagLib fixtures are probed
# and decoded when taglib/tests/data/ is present. Exits non-zero if any
# check fails.
set -uo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
VERSIONS="$SCRIPT_DIR/versions.env"
COMPONENTS="$SCRIPT_DIR/components.env"

# Overridable so negative tests can simulate broken or non-compliant inspection tools.
OTOOL=${OTOOL:-otool}
LIPO=${LIPO:-lipo}
READELF=${READELF:-readelf}
DUMPBIN=${DUMPBIN:-dumpbin}

if [ "$#" -ne 1 ] || [ -z "${1:-}" ]; then
  printf 'usage: %s <macos-arm64|windows-amd64|linux-amd64>\n' "$0" >&2
  exit 2
fi

PLATFORM=$1
case "$PLATFORM" in
  macos-arm64|windows-amd64|linux-amd64) ;;
  *)
    printf 'error: unsupported target platform %s\n' "$PLATFORM" >&2
    printf 'supported: macos-arm64 windows-amd64 linux-amd64\n' >&2
    exit 2
    ;;
esac

# Validate host OS/arch before creating work/verify-*.
case "$PLATFORM" in
  macos-arm64)
    host_os=$(uname -s)
    if [ "$host_os" != "Darwin" ]; then
      printf 'error: refusing to verify %s on host OS %s (macOS arm64 only)\n' "$PLATFORM" "$host_os" >&2
      exit 2
    fi
    host_arch=$(uname -m)
    if [ "$host_arch" != "arm64" ]; then
      printf 'error: refusing to verify %s on host arch %s (Apple Silicon arm64 only)\n' "$PLATFORM" "$host_arch" >&2
      exit 2
    fi
    ;;
  windows-amd64)
    host_os=$(uname -s)
    case "$host_os" in
      MINGW*|MSYS*) ;;
      *)
        printf 'error: refusing to verify %s on host OS %s (MSYS2/MINGW Windows x64 only)\n' "$PLATFORM" "$host_os" >&2
        exit 2
        ;;
    esac
    command -v cygpath >/dev/null 2>&1 || {
      printf 'error: cygpath not found on PATH\n' >&2
      exit 2
    }
    command -v "$DUMPBIN" >/dev/null 2>&1 || {
      printf 'error: %s not found on PATH\n' "$DUMPBIN" >&2
      exit 2
    }
    ;;
  linux-amd64)
    host_os=$(uname -s)
    if [ "$host_os" != "Linux" ]; then
      printf 'error: refusing to verify %s on host OS %s (Linux x86_64 only)\n' "$PLATFORM" "$host_os" >&2
      exit 2
    fi
    host_arch=$(uname -m)
    if [ "$host_arch" != "x86_64" ]; then
      printf 'error: refusing to verify %s on host arch %s (Linux x86_64 only)\n' "$PLATFORM" "$host_arch" >&2
      exit 2
    fi
    ;;
esac

[ -f "$VERSIONS" ] || { printf 'error: missing %s\n' "$VERSIONS" >&2; exit 2; }
[ -f "$COMPONENTS" ] || { printf 'error: missing %s\n' "$COMPONENTS" >&2; exit 2; }
# shellcheck source=versions.env
. "$VERSIONS"
# shellcheck source=components.env
. "$COMPONENTS"

OUT="$SCRIPT_DIR/out/$PLATFORM"
EXE_SUFFIX=""
if [ "$PLATFORM" = "windows-amd64" ]; then
  EXE_SUFFIX=".exe"
fi
FF_NAME="ffmpeg-$PLATFORM$EXE_SUFFIX"
FP_NAME="ffprobe-$PLATFORM$EXE_SUFFIX"
FF="$OUT/$FF_NAME"
FP="$OUT/$FP_NAME"

die() { printf 'error: %s\n' "$*" >&2; exit 2; }
[ -x "$FF" ] || die "missing or non-executable binary: $FF (run build script for $PLATFORM first)"
[ -x "$FP" ] || die "missing or non-executable binary: $FP (run build script for $PLATFORM first)"

FAILED=0
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$*" >&2; }
pass() { printf 'ok    %s\n' "$*"; }

file_size() {
  if stat -Lc%s "$1" >/dev/null 2>&1; then
    stat -Lc%s "$1"
  elif stat -Lf%z "$1" >/dev/null 2>&1; then
    stat -Lf%z "$1"
  else
    wc -c <"$1" | tr -d '[:space:]'
  fi
}

VWORK="$SCRIPT_DIR/work/verify-$PLATFORM"
rm -rf "$VWORK"
mkdir -p "$VWORK"

# ---------------------------------------------------------------------------
# 1. Policy flags and LGPL 2.1 license banner (-version, -L)
# ---------------------------------------------------------------------------

VERSION_OUT=$("$FF" -hide_banner -version 2>&1 | tr -d '\r')
# configure quotes comma lists: --enable-decoder='aac,...'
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

# Strip CR before replacing LF so wrapped Windows license text keeps single spaces.
LICENSE_OUT=$("$FF" -L 2>&1 | tr -d '\r' | tr '\n' ' ')
if grep -q 'GNU Lesser General Public License' <<<"$LICENSE_OUT"; then
  pass "license banner names the GNU Lesser General Public License"
else
  fail "license banner does not name the GNU Lesser General Public License"
fi
if grep -q 'version 2.1 of the License' <<<"$LICENSE_OUT"; then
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
  # component_present <decoders|encoders|demuxers|muxers|filters> <name>
  # Some names are published with aliases (matroska,webm).
  [ "$(list_names "$1" | tr ',' '\n' | grep -cxF -- "$2")" -ne 0 ]
}

expected_components() {
  local csv=
  case "$1" in
    protocol) csv=$FFMPEG_PROTOCOLS ;;
    demuxer)  csv=$FFMPEG_DEMUXERS ;;
    decoder)  csv=$FFMPEG_DECODERS ;;
    encoder)
      csv=$FFMPEG_ENCODERS
      case "$PLATFORM" in
        macos-arm64)   csv="$csv,aac_at" ;;
        windows-amd64) csv="$csv,aac_mf" ;;
      esac
      ;;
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
    # -demuxers prints shorten as shn; -muxers prints configure pcm_f32le as f32le (pcm_f32le -> f32le).
    query=$name
    [ "$listing" = demuxers ] && [ "$name" = shorten ] && query=shn
    [ "$listing" = muxers ] && [ "$name" = pcm_f32le ] && query=f32le
    if ! component_present "$listing" "$query"; then
      fail "missing $kind from components.env: $name"
      missing=1
    fi
  done < <(expected_components "$kind")
  [ "$missing" = 0 ] && pass "all components.env $kind components present"
done

# Parsers have no listing flag in the ffmpeg CLI; verify the configure argument matches components.env.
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
for encoder in libx264 libx265 libxvid libfdk_aac libvidstab; do
  if component_present encoders "$encoder"; then
    fail "GPL encoder present: $encoder"
    gpl_encoders=1
  fi
done
[ "$gpl_encoders" = 0 ] && pass "no GPL-only encoders"

if [ -e "$OUT/ffplay-$PLATFORM" ] || [ -e "$OUT/ffplay-$PLATFORM.exe" ]; then
  fail "ffplay was built and shipped"
else
  pass "no ffplay sidecar in $OUT"
fi

# ---------------------------------------------------------------------------
# 3. Platform binary architecture & dynamic linkage audit
# ---------------------------------------------------------------------------

check_macos_binary() {
  local binary=$1 name archs deps lib bad=0 count=0 minos
  name=$(basename "$binary")

  if ! archs=$("$LIPO" -archs "$binary" 2>&1); then
    fail "$name: '$LIPO -archs' failed ($archs)"
  elif [ "$archs" != "arm64" ]; then
    fail "$name: architecture is '$archs', expected 'arm64'"
  else
    pass "$name: architecture is arm64"
  fi

  if ! deps=$("$OTOOL" -L "$binary" 2>&1); then
    fail "$name: '$OTOOL -L' failed, cannot inspect links"
    return
  fi
  while IFS= read -r lib; do
    [ -n "$lib" ] || continue
    count=$((count + 1))
    case "$lib" in
      /usr/lib/*|/System/Library/*) ;;
      *) fail "$name: non-system dylib '$lib'"; bad=1 ;;
    esac
  done < <(printf '%s\n' "$deps" | tail -n +2 | awk '{print $1}')
  if [ "$count" -eq 0 ]; then
    fail "$name: '$OTOOL -L' reported no dependencies"
  elif [ "$bad" = 0 ]; then
    pass "$name: links only system libraries ($count dependencies)"
  fi

  minos=$("$OTOOL" -l "$binary" 2>/dev/null | awk '/LC_BUILD_VERSION/ { found = 1 } found && /minos/ { print $2; exit }')
  if [ "$minos" = "$MACOS_MIN" ]; then
    pass "$name: minimum macOS version is $MACOS_MIN"
  else
    fail "$name: minimum macOS version is '${minos:-unknown}', expected $MACOS_MIN"
  fi
}

check_pe_binary() {
  local binary=$1 name win_bin headers deps dll lower count=0 bad=0
  name=$(basename "$binary")
  win_bin=$(cygpath -m "$binary")

  if ! headers=$(MSYS2_ARG_CONV_EXCL="*" "$DUMPBIN" /NOLOGO /HEADERS "$win_bin" 2>&1 | tr -d '\r'); then
    fail "$name: dumpbin /HEADERS failed"
    return
  fi
  if grep -q '8664 machine (x64)' <<<"$headers"; then
    pass "$name: PE machine type is x64"
  else
    fail "$name: PE machine type is not x64"
  fi

  if ! deps=$(MSYS2_ARG_CONV_EXCL="*" "$DUMPBIN" /NOLOGO /DEPENDENTS "$win_bin" 2>&1 | tr -d '\r'); then
    fail "$name: dumpbin /DEPENDENTS failed"
    return
  fi
  while IFS= read -r dll; do
    [ -n "$dll" ] || continue
    count=$((count + 1))
    lower=$(printf '%s' "$dll" | tr '[:upper:]' '[:lower:]')
    case "$lower" in
      kernel32.dll|user32.dll|advapi32.dll|bcrypt.dll|bcryptprimitives.dll|\
      ole32.dll|oleaut32.dll|shell32.dll|shlwapi.dll|ws2_32.dll|psapi.dll|ntdll.dll|\
      mfplat.dll|mfreadwrite.dll|mf.dll|propsys.dll|\
      ucrtbase.dll|vcruntime*.dll|msvcp*.dll|api-ms-win-*.dll|ext-ms-win-*.dll)
        ;;
      *)
        fail "$name: unexpected non-system DLL dependency '$dll'"
        bad=1
        ;;
    esac
  done < <(printf '%s\n' "$deps" | awk '/^[[:space:]]+[A-Za-z0-9._-]+\.[Dd][Ll][Ll][[:space:]]*$/ { gsub(/[[:space:]]/, ""); print }')

  if [ "$count" -eq 0 ]; then
    fail "$name: dumpbin /DEPENDENTS listed no DLL dependencies"
  elif [ "$bad" -eq 0 ]; then
    pass "$name: links only Windows system/CRT DLLs ($count dependencies)"
  fi
}

check_linux_elf_binary() {
  local binary=$1 name headers dyn needed
  name=$(basename "$binary")

  if ! headers=$("$READELF" -h "$binary" 2>&1 | tr -d '\r'); then
    fail "$name: '$READELF -h' failed, cannot inspect ELF header"
    return
  fi
  if grep -qE 'Machine:[[:space:]]+(Advanced Micro Devices X86-64|EM_X86_64)' <<<"$headers"; then
    pass "$name: ELF machine type is x86-64"
  else
    fail "$name: ELF machine type is not x86-64"
  fi

  if ! dyn=$("$READELF" -d "$binary" 2>&1 | tr -d '\r'); then
    fail "$name: '$READELF -d' failed, cannot inspect dynamic section"
    return
  fi
  if [ -z "$dyn" ]; then
    fail "$name: '$READELF -d' produced no output"
    return
  fi
  needed=$(printf '%s\n' "$dyn" | grep -F '(NEEDED)' || true)
  if [ -n "$needed" ]; then
    fail "$name: dynamically links shared libraries: $(printf '%s' "$needed" | tr '\n' ' ')"
  else
    pass "$name: static ELF with zero NEEDED shared libraries"
  fi
}

case "$PLATFORM" in
  macos-arm64)
    check_macos_binary "$FF"
    check_macos_binary "$FP"
    ;;
  windows-amd64)
    check_pe_binary "$FF"
    check_pe_binary "$FP"
    ;;
  linux-amd64)
    check_linux_elf_binary "$FF"
    check_linux_elf_binary "$FP"
    ;;
esac

# ---------------------------------------------------------------------------
# 4. SHA256SUMS and BUILD_INFO.txt
# ---------------------------------------------------------------------------

if [ ! -f "$OUT/SHA256SUMS" ]; then
  fail "SHA256SUMS is missing in $OUT"
else
  sha_cmd_ok=1
  if command -v sha256sum >/dev/null 2>&1; then
    (cd "$OUT" && sha256sum "$FF_NAME" "$FP_NAME") | tr -d '\r' >"$VWORK/actual.sums" || sha_cmd_ok=0
  elif command -v shasum >/dev/null 2>&1; then
    (cd "$OUT" && shasum -a 256 "$FF_NAME" "$FP_NAME") | tr -d '\r' >"$VWORK/actual.sums" || sha_cmd_ok=0
  else
    sha_cmd_ok=0
    fail "neither sha256sum nor shasum is available to verify SHA256SUMS"
  fi

  if [ "$sha_cmd_ok" -eq 1 ]; then
    tr -d '\r' <"$OUT/SHA256SUMS" >"$VWORK/recorded.sums"
    if cmp -s "$VWORK/actual.sums" "$VWORK/recorded.sums"; then
      pass "SHA256SUMS matches $FF_NAME and $FP_NAME"
    else
      fail "SHA256SUMS does not match $FF_NAME and $FP_NAME"
    fi
  fi
fi

if [ ! -f "$OUT/BUILD_INFO.txt" ]; then
  fail "BUILD_INFO.txt is missing in $OUT"
else
  tr -d '\r' <"$OUT/BUILD_INFO.txt" >"$VWORK/build_info.txt"
  for expected in "Target platform: $PLATFORM" \
                  "FFmpeg version: $FFMPEG_VERSION" \
                  "LAME version: $LAME_VERSION" \
                  "LAME embedded decoder: not included" \
                  "Opus version: $OPUS_VERSION" \
                  "Configure line:"; do
    if grep -qF -- "$expected" "$VWORK/build_info.txt"; then
      pass "BUILD_INFO.txt has '$expected'"
    else
      fail "BUILD_INFO.txt is missing '$expected'"
    fi
  done
fi

# ---------------------------------------------------------------------------
# 5. Self-contained WAV synthesis + 8 transcode presets + f32le pipe check
# ---------------------------------------------------------------------------

generate_wav_fixtures() {
  local work_dir=$1
  local py_bin="" candidate
  for candidate in python3 python; do
    if command -v "$candidate" >/dev/null 2>&1 &&
       "$candidate" -c 'import math, struct, sys; sys.exit(0 if sys.version_info >= (3, 0) else 1)' >/dev/null 2>&1; then
      py_bin=$candidate
      break
    fi
  done

  if [ -n "$py_bin" ]; then
    (
      cd "$work_dir" &&
      "$py_bin" - "source16.wav" "source24.wav" <<'PY'
import math
import struct
import sys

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
    )
    return $?
  fi

  if command -v gawk >/dev/null 2>&1; then
    (
      cd "$work_dir" &&
      LC_ALL=C gawk -b -v out16="source16.wav" -v out24="source24.wav" '
        function u16(v) { return sprintf("%c%c", v % 256, int(v / 256) % 256) }
        function u32(v) {
          return sprintf("%c%c%c%c", v % 256, int(v / 256) % 256, int(v / 65536) % 256, int(v / 16777216) % 256)
        }
        function write_wav(path, bits,    sr, ch, frames, bps, data_size, i, v, b0, b1, b2) {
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
    )
    return $?
  fi

  return 1
}

if generate_wav_fixtures "$VWORK"; then
  pass "generated 16-bit and 24-bit PCM WAV test fixtures"
else
  fail "could not generate PCM WAV test fixtures (requires python3 or gawk)"
fi

transcode_roundtrip() {
  # transcode_roundtrip <label> <source> <expected-codec> <output> <args...>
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
  if ! "$FF" -hide_banner -nostdin -v error -i "$output" -f null - 2>"$VWORK/decode.err"; then
    fail "$label: decode roundtrip failed: $(head -3 "$VWORK/decode.err" | tr -d '\r' | tr '\n' ' ')"
    return
  fi
  pass "$label: ffprobe reports $got + decode roundtrip ok ($(file_size "$output") bytes)"
}

transcode_roundtrip "mp3 320k"     "$VWORK/source16.wav" mp3       "$VWORK/preset-mp3-320k.mp3"  -c:a libmp3lame -b:a 320k
transcode_roundtrip "mp3 V0"       "$VWORK/source16.wav" mp3       "$VWORK/preset-mp3-v0.mp3"    -c:a libmp3lame -q:a 0
transcode_roundtrip "aac 256k m4a" "$VWORK/source16.wav" aac       "$VWORK/preset-aac-256k.m4a"  -c:a aac -b:a 256k
transcode_roundtrip "alac m4a"     "$VWORK/source16.wav" alac      "$VWORK/preset-alac.m4a"      -c:a alac
transcode_roundtrip "flac -8"      "$VWORK/source16.wav" flac      "$VWORK/preset-flac.flac"     -c:a flac -compression_level 8
transcode_roundtrip "opus 160k"    "$VWORK/source16.wav" opus      "$VWORK/preset-opus.opus"     -c:a libopus -b:a 160k
transcode_roundtrip "wav 16-bit"   "$VWORK/source16.wav" pcm_s16le "$VWORK/preset-wav16.wav"     -c:a pcm_s16le
transcode_roundtrip "wav 24-bit"   "$VWORK/source24.wav" pcm_s24le "$VWORK/preset-wav24.wav"     -c:a pcm_s24le

# Review Focus #2: verify rv-audio's `-c:a pcm_f32le -f f32le pipe:1` playback path produces stereo f32 frames.
if ! "$FF" -hide_banner -nostdin -v error -i "$VWORK/source16.wav" \
    -ar 48000 -ac 2 -c:a pcm_f32le -f f32le pipe:1 >"$VWORK/pcm.f32le" 2>"$VWORK/f32le-pipe.err"; then
  fail "pcm_f32le pipe:1 streaming failed: $(head -3 "$VWORK/f32le-pipe.err" | tr -d '\r' | tr '\n' ' ')"
elif [ ! -s "$VWORK/pcm.f32le" ]; then
  fail "pcm_f32le pipe:1 produced empty output"
else
  pcm_bytes=$(file_size "$VWORK/pcm.f32le")
  if [ "$pcm_bytes" -gt 0 ] && [ "$((pcm_bytes % 8))" -eq 0 ]; then
    pass "pcm_f32le pipe:1 streamed $pcm_bytes bytes (stereo f32le frames)"
  else
    fail "pcm_f32le pipe:1 output size $pcm_bytes is not a non-zero multiple of 8 bytes"
  fi
fi

# ---------------------------------------------------------------------------
# 6. Optional TagLib fixture probe + decode smoke checks
# ---------------------------------------------------------------------------

REPO_ROOT=$(cd -- "$SCRIPT_DIR/../.." 2>/dev/null && pwd || true)
TAGLIB_DATA=""
if [ -n "$REPO_ROOT" ]; then
  TAGLIB_DATA="$REPO_ROOT/taglib/tests/data"
fi

taglib_smoke_check() {
  local label=$1 expected_codec=$2 path=$3 got
  if [ ! -f "$path" ]; then
    fail "taglib $label: missing fixture $path"
    return
  fi
  got=$("$FP" -v error -select_streams a:0 -show_entries stream=codec_name -of csv=p=0 "$path" 2>/dev/null | tr -d '\r')
  if [ "$got" != "$expected_codec" ]; then
    fail "taglib $label: ffprobe reports '${got:-no stream}' instead of $expected_codec"
    return
  fi
  if ! "$FF" -hide_banner -nostdin -v error -i "$path" -f null - 2>"$VWORK/taglib-$label.err"; then
    fail "taglib $label: decode failed: $(head -3 "$VWORK/taglib-$label.err" | tr -d '\r' | tr '\n' ' ')"
    return
  fi
  pass "taglib $label: ffprobe=$got + decode ok"
}

if [ -n "$TAGLIB_DATA" ] && [ -d "$TAGLIB_DATA" ]; then
  taglib_smoke_check "dsf"     dsd_lsbf_planar "$TAGLIB_DATA/empty10ms.dsf"
  taglib_smoke_check "shorten" shorten         "$TAGLIB_DATA/2sec-silence.shn"
  taglib_smoke_check "wavpack" wavpack         "$TAGLIB_DATA/dsd_stereo.wv"
  taglib_smoke_check "mpc"     musepack7       "$TAGLIB_DATA/click.mpc"
  taglib_smoke_check "wma"     wmav2           "$TAGLIB_DATA/real_example.wma"
  taglib_smoke_check "tta"     tta             "$TAGLIB_DATA/tagged.tta"
  taglib_smoke_check "aiff"    pcm_s16be       "$TAGLIB_DATA/empty.aiff"
  taglib_smoke_check "aac"     aac             "$TAGLIB_DATA/empty1s.aac"
  taglib_smoke_check "ogg"     vorbis          "$TAGLIB_DATA/empty.ogg"
else
  printf 'skip  taglib/tests/data smoke checks (directory not present)\n'
fi

# ---------------------------------------------------------------------------
# 7. Binary sizes
# ---------------------------------------------------------------------------

printf '\nBinary sizes:\n'
for binary in "$FF" "$FP"; do
  bytes=$(file_size "$binary")
  printf '  %-32s %10s bytes  (%s KiB)\n' "$(basename "$binary")" "$bytes" "$((bytes / 1024))"
done

printf '\n'
if [ "$FAILED" -ne 0 ]; then
  printf '%d check(s) failed\n' "$FAILED" >&2
  exit 1
fi
printf 'All checks passed for %s\n' "$PLATFORM"
