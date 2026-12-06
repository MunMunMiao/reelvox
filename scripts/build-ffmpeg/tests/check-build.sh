#!/usr/bin/env bash
# Structural checks that verify.sh does not cover.
#
# - every component named in scripts/build-ffmpeg/components.env is compiled in
# - the build policy flags are the LGPL, offline, no-autodetect set
# - only the file and pipe protocols are compiled in
# - no GPL-only encoders are present
# - libmp3lame and libopus are linked statically
# - the demuxers that verify.sh does not exercise but the system ffmpeg can
#   produce (Matroska, Wave64, MOV) really decode
# - SHA256SUMS matches the shipped binaries and BUILD_INFO records the build
#
# Usage: ./scripts/build-ffmpeg/tests/check-build.sh [target-triple]
set -uo pipefail

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
VERSIONS="$HERE/../versions.env"
COMPONENTS="$HERE/../components.env"
SYS_FF=${SYS_FFMPEG:-/opt/homebrew/bin/ffmpeg}

TRIPLE=${1:-aarch64-apple-darwin}
case "$TRIPLE" in
  aarch64-apple-darwin) ;;
  *)
    printf 'error: unsupported target triple %s (only aarch64-apple-darwin)\n' "$TRIPLE" >&2
    exit 2
    ;;
esac
OUT="$HERE/../out/$TRIPLE"
FF="$OUT/ffmpeg-$TRIPLE"
FP="$OUT/ffprobe-$TRIPLE"

FAILED=0
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$*" >&2; }
pass() { printf 'ok    %s\n' "$*"; }
skip() { printf 'skip  %s\n' "$*"; }

[ -f "$VERSIONS" ] || { printf 'error: missing %s\n' "$VERSIONS" >&2; exit 2; }
[ -f "$COMPONENTS" ] || { printf 'error: missing %s\n' "$COMPONENTS" >&2; exit 2; }
# shellcheck source=../versions.env
. "$VERSIONS"
# shellcheck source=../components.env
. "$COMPONENTS"
[ -x "$FF" ] && [ -x "$FP" ] || {
  printf 'error: missing sidecars under %s; run build.sh %s first\n' "$OUT" "$TRIPLE" >&2
  exit 2
}

TMP=$(mktemp -d "${TMPDIR:-/tmp}/rv-check-build.XXXXXX")
trap 'rm -rf "$TMP"' EXIT
# One dump: piping strings into grep -q under pipefail can abort the producer
# with SIGPIPE and turn a match into a spurious failure.
strings -a "$FF" >"$TMP/strings.txt"

VERSION_OUT=$("$FF" -hide_banner -version 2>&1)
# configure quotes comma lists: --enable-decoder='aac,...'
VERSION_FLAT=$(printf '%s\n' "$VERSION_OUT" | tr -d "'")
CAN_RUN=0
case "$VERSION_OUT" in
"ffmpeg version "*) CAN_RUN=1 ;;
esac

# ---------------------------------------------------------------------------
# Policy flags (needs a runnable binary: -version prints the configuration)
# ---------------------------------------------------------------------------
if [ "$CAN_RUN" = 0 ]; then
  skip "policy, protocol and component checks: $TRIPLE cannot execute on this host"
else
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

# ---------------------------------------------------------------------------
# Component lists from scripts/build-ffmpeg/components.env
# ---------------------------------------------------------------------------
list_names() {
  "$FF" -hide_banner "-$1" 2>/dev/null |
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
    encoder)  csv=$FFMPEG_ENCODERS ;;
    muxer)    csv=$FFMPEG_MUXERS ;;
    parser)   csv=$FFMPEG_PARSERS ;;
    filter)   csv=$FFMPEG_FILTERS ;;
    *) return 1 ;;
  esac
  printf '%s\n' "$csv" | tr ',' '\n'
}

if [ "$CAN_RUN" = 1 ]; then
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
      # -demuxers prints the shorten demuxer as shn; -decoders still says shorten.
      query=$name
      [ "$listing" = demuxers ] && [ "$name" = shorten ] && query=shn
      if ! component_present "$listing" "$query"; then
        fail "missing $kind from components.env: $name"
        missing=1
      fi
    done < <(expected_components "$kind")
    [ "$missing" = 0 ] && pass "all components.env $kind components present"
  done

  # Parsers have no listing flag in the ffmpeg CLI. Configure rejects unknown
  # parser names, so a successful build already proves they exist; this checks
  # that the configure line still matches components.env.
  case "$VERSION_FLAT" in
  *"--enable-parser=$FFMPEG_PARSERS"*)
    pass "parser list matches components.env ($FFMPEG_PARSERS)" ;;
  *)
    fail "parser list does not match components.env ($FFMPEG_PARSERS)" ;;
  esac

  # -------------------------------------------------------------------------
  # Protocols: offline only
  # -------------------------------------------------------------------------
  expected_protocols=$(expected_components protocol | sort -u | tr '\n' ' ')
  protocols=$("$FF" -hide_banner -protocols 2>/dev/null |
    awk '/^ +[a-z0-9]+ *$/ { gsub(/ /, ""); print }' | sort -u | tr '\n' ' ')
  if [ "$protocols" = "$expected_protocols" ]; then
    pass "protocols match components.env ($FFMPEG_PROTOCOLS)"
  else
    fail "unexpected protocol set: '$protocols' (expected '$expected_protocols')"
  fi

  # -------------------------------------------------------------------------
  # GPL-only encoders must not be present
  # -------------------------------------------------------------------------
  gpl_encoders=0
  for encoder in libx264 libx265 libfdk_aac libvidstab; do
    if component_present encoders "$encoder"; then
      fail "GPL encoder present: $encoder"
      gpl_encoders=1
    fi
  done
  [ "$gpl_encoders" = 0 ] && pass "no GPL-only encoders"
fi

if [ -e "$OUT/ffplay-$TRIPLE" ] || [ -e "$OUT/ffplay-$TRIPLE.exe" ]; then
  fail "ffplay was built and shipped"
else
  pass "no ffplay sidecar in $OUT"
fi

# ---------------------------------------------------------------------------
# Static codec libraries (file inspection, works for cross builds too)
# ---------------------------------------------------------------------------
for symbol in "LAME$LAME_VERSION" "libopus $OPUS_VERSION"; do
  if grep -qF -- "$symbol" "$TMP/strings.txt"; then
    pass "ffmpeg contains $symbol (static link)"
  else
    fail "ffmpeg does not contain $symbol (not statically linked?)"
  fi
done
dylibs=$(otool -L "$FF" | tail -n +2 | awk '{ print $1 }')
for lib in libmp3lame libopus; do
  case "$dylibs" in
  *"/$lib"*) fail "ffmpeg dynamically links $lib" ;;
  *) pass "ffmpeg does not link $lib dynamically" ;;
  esac
done

# ---------------------------------------------------------------------------
# Platform metadata
# ---------------------------------------------------------------------------
file_info=$(file -b "$FF")
case "$file_info" in
  *x86_64*) fail "ffmpeg is not arm64-only: $file_info" ;;
  *arm64*) pass "ffmpeg architecture is arm64" ;;
  *) fail "ffmpeg architecture is not arm64: $file_info" ;;
esac
minos=$(otool -l "$FF" | awk '/LC_BUILD_VERSION/ { found = 1 } found && /minos/ { print $2; exit }')
if [ "$minos" = "$MACOS_MIN" ]; then
  pass "minimum macOS version is $MACOS_MIN"
else
  fail "minimum macOS version is '$minos', expected $MACOS_MIN"
fi

# ---------------------------------------------------------------------------
# Checksums and build information
# ---------------------------------------------------------------------------
if (cd "$OUT" && shasum -a 256 -c SHA256SUMS >"$TMP/sha.log" 2>&1); then
  pass "SHA256SUMS matches the sidecars"
else
  fail "SHA256SUMS does not match: $(cat "$TMP/sha.log")"
fi
for expected in "FFmpeg version: $FFMPEG_VERSION" "LAME version: $LAME_VERSION" \
                "Opus version: $OPUS_VERSION" "Configure line:"; do
  if grep -qF -- "$expected" "$OUT/BUILD_INFO.txt" 2>/dev/null; then
    pass "BUILD_INFO.txt has '$expected'"
  else
    fail "BUILD_INFO.txt is missing '$expected'"
  fi
done

# ---------------------------------------------------------------------------
# Demuxers that verify.sh does not exercise
# ---------------------------------------------------------------------------
if [ "$CAN_RUN" = 0 ]; then
  skip "runtime demuxer checks: $TRIPLE cannot execute on this host"
elif [ ! -x "$SYS_FF" ]; then
  skip "runtime demuxer checks: system ffmpeg not found at $SYS_FF"
else
  extra_demuxer() {
    # extra_demuxer <file> <encoder args...>
    local file=$1
    shift
    "$SYS_FF" -hide_banner -loglevel error -nostdin -y \
      -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=1" -ac 2 \
      "$@" "$TMP/$file" ||
      { fail "system ffmpeg could not create $file"; return; }
    if "$FF" -hide_banner -nostdin -v error -i "$TMP/$file" -f null - 2>"$TMP/$file.err"; then
      pass "decode $file via sidecar ffmpeg"
    else
      fail "sidecar could not decode $file: $(head -3 "$TMP/$file.err" | tr '\n' ' ')"
    fi
  }
  extra_demuxer sample.mka -c:a flac
  extra_demuxer sample.w64 -c:a pcm_s24le
  extra_demuxer sample.mov -c:a pcm_s16be
fi

printf '\n'
if [ "$FAILED" -ne 0 ]; then
  printf '%d build check(s) failed\n' "$FAILED" >&2
  exit 1
fi
printf 'All build checks passed for %s\n' "$TRIPLE"
