#!/usr/bin/env bash
# Build the LGPL audio-only static ffmpeg and ffprobe sidecars for Linux x86_64
# on Alpine/musl (zero dynamic shared-library dependencies).
#
# Usage: ./build-linux.sh [linux-amd64]
#
# Other platforms: build-macos.sh (macos-arm64), build-windows.sh (windows-amd64).
#
# All third-party sources are downloaded into work/, checked against the
# pinned SHA-256 (and the FFmpeg GPG signature when gpg is available) before
# being extracted. Nothing is fetched from the network during compilation.
set -euo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=versions.env
. "$SCRIPT_DIR/versions.env"
# shellcheck source=components.env
. "$SCRIPT_DIR/components.env"

WORK_DIR="$SCRIPT_DIR/work"
OUT_ROOT="$SCRIPT_DIR/out"

log() { printf '==> %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

if [ "$#" -gt 1 ]; then
  printf 'usage: %s [linux-amd64]\n' "$0" >&2
  exit 2
fi

PLATFORM=${1:-linux-amd64}
case "$PLATFORM" in
  linux-amd64) ;;
  *)
    printf 'error: unsupported platform %s (supported: linux-amd64)\n' "$PLATFORM" >&2
    exit 2
    ;;
esac

# Refuse before any directory is created.
host_os=$(uname -s)
if [ "$host_os" != Linux ]; then
  die "refusing to build on host OS '$host_os' (Linux x86_64 only)"
fi
host_arch=$(uname -m)
if [ "$host_arch" != x86_64 ]; then
  die "refusing to build on host arch '$host_arch' (Linux x86_64 only)"
fi

for tool in curl tar sha256sum make gcc pkg-config cmake nasm ar nm strip readelf; do
  command -v "$tool" >/dev/null 2>&1 || die "required tool not found: $tool"
done
JOBS=${JOBS:-$(nproc 2>/dev/null || echo 4)}

OUT_DIR="$OUT_ROOT/$PLATFORM"
PREFIX="$WORK_DIR/prefix-$PLATFORM"
mkdir -p "$WORK_DIR" "$OUT_DIR"

# ---------------------------------------------------------------------------
# FFmpeg configure line
# ---------------------------------------------------------------------------
#
# The component allowlist lives in components.env (shared with build-macos.sh,
# build-windows.sh, and verify.sh). It includes the tta and shorten demuxers and
# decoders so ffprobe can inspect every format accepted by rv-media's import
# scanner, plus pcm_f32le for rv-audio's playback stream. DSDIFF (.dff) has no
# FFmpeg 9 demuxer; abuffer/abuffersink are compiled unconditionally in FFmpeg 9
# and are not listed.
#
# The configure line is part of the identity of the shipped binaries: the
# "already built" fast path only applies while the stamp still matches it,
# including the LAME version, source hash, configure line, and compile flags.
# FFmpeg's own mp3 and mp3float decoders and the libmp3lame encoder stay enabled.

FFMPEG_BUILD_DIR="$WORK_DIR/build-ffmpeg-$PLATFORM"
mkdir -p "$FFMPEG_BUILD_DIR"

CONFIGURE_ARGS=(
  --prefix="$PREFIX"
  --target-os=linux
  --arch=x86_64
  --cc=gcc
  --disable-everything
  --disable-autodetect
  --disable-network
  --disable-doc
  --disable-ffplay
  --disable-stripping
  --enable-small
  --disable-gpl
  --disable-version3
  --enable-libmp3lame
  --enable-libopus
  --enable-protocol="$FFMPEG_PROTOCOLS"
  --enable-demuxer="$FFMPEG_DEMUXERS"
  --enable-decoder="$FFMPEG_DECODERS"
  --enable-encoder="$FFMPEG_ENCODERS"
  --enable-muxer="$FFMPEG_MUXERS"
  --enable-parser="$FFMPEG_PARSERS"
  --enable-filter="$FFMPEG_FILTERS"
  --pkg-config-flags=--static
  --extra-cflags="-I$PREFIX/include -O2"
  --extra-ldflags="-L$PREFIX/lib -static"
)

# Defined once. Both stamps include this list. --disable-decoder drops the
# mpglib objects; an empty mpglib_interface.o wrapper may remain.
LAME_CFLAGS="-O2 -fPIC"
LAME_LIBS="-lm"
LAME_CONF=(
  --prefix="$PREFIX"
  --disable-shared
  --enable-static
  --disable-frontend
  --disable-decoder
  --disable-dependency-tracking
)
LAME_DIR="$WORK_DIR/lame-$LAME_VERSION"
LAME_ARCHIVE="$LAME_DIR/lame-$LAME_VERSION.tar.gz"
LAME_SRC="$LAME_DIR/lame-$LAME_VERSION"
LAME_LIB="$PREFIX/lib/libmp3lame.a"
LAME_PC="$PREFIX/lib/pkgconfig/mp3lame.pc"
LAME_STAMP="$PREFIX/.lame-$LAME_VERSION.stamp"
LAME_SIGNATURE=$(printf '%s\n' \
  "version=$LAME_VERSION" \
  "sha256=$LAME_SHA256" \
  "cflags=$LAME_CFLAGS" \
  "libs=$LAME_LIBS" \
  "${LAME_CONF[@]}")

CONFIG_STAMP="$FFMPEG_BUILD_DIR/.configure-args"
CONFIG_SIGNATURE=$(printf '%s\n' "${CONFIGURE_ARGS[@]}" "--" "$LAME_SIGNATURE")

# Eight mpglib objects from a LAME built without --disable-decoder.
MPGLIB_OBJECTS="common.o dct64_i386.o decode_i386.o interface.o layer1.o layer2.o layer3.o tabinit.o"

lame_dep_ok() {
  [ -s "$LAME_STAMP" ] || return 1
  [ "$(cat "$LAME_STAMP")" = "$LAME_SIGNATURE" ] || return 1
  [ -f "$LAME_ARCHIVE" ] || return 1
  [ -f "$LAME_PC" ] || return 1
  printf '%s  %s\n' "$LAME_SHA256" "$LAME_ARCHIVE" | sha256sum -c - >/dev/null 2>&1
}

# mode=lib: defined LAME encoder, no hip/decode. mode=bin: also both mp3 decoders.
# Linux ELF C symbols have no leading underscore.
# nm output is consumed fully before awk decides; grep -q would SIGPIPE under pipefail.
nm_screen() {
  local file=$1 mode=$2 symbols
  if ! symbols=$(nm "$file" 2>&1); then
    printf 'nm failed on %s (%s)\n' "$file" "$symbols" >&2
    return 1
  fi
  if [ -z "$symbols" ]; then
    printf 'nm listed no symbols in %s\n' "$file" >&2
    return 1
  fi
  printf '%s\n' "$symbols" | awk -v bin="$file" -v mode="$mode" '
    NF >= 2 && $(NF-1) ~ /^[A-Za-z]$/ {
      type = $(NF-1); name = $NF; n++
      if (name ~ /^hip_decode/ || name ~ /^InitMP3/ || name ~ /^decodeMP3/ || name ~ /^lame_decode/)
        bad = name
      if (type != "U" && type != "u") {
        if (name == "lame_encode_buffer_interleaved") enc = 1
        if (name == "ff_mp3_decoder") mp3 = 1
        if (name == "ff_mp3float_decoder") mp3f = 1
      }
    }
    END {
      why = ""
      if (n + 0 == 0) why = "nm produced no symbol records"
      else if (bad != "") why = "defines or references " bad
      else if (!enc) why = "is missing the LAME encoder"
      else if (mode == "bin" && (!mp3 || !mp3f)) why = "is missing the FFmpeg mp3/mp3float decoder"
      if (why != "") { printf "%s: %s\n", bin, why > "/dev/stderr"; exit 1 }
    }
  ' || return 1
}

check_lame_lib() {
  local lib=$1 members member base
  if ! members=$(ar -t "$lib" 2>&1); then
    printf 'ar -t failed on %s (%s)\n' "$lib" "$members" >&2
    return 1
  fi
  if [ -z "$members" ]; then
    printf 'ar -t listed no members in %s\n' "$lib" >&2
    return 1
  fi
  while IFS= read -r member; do
    [ -n "$member" ] || continue
    base=${member##*/}
    case " $MPGLIB_OBJECTS " in
      *" $base "*)
        printf '%s contains mpglib object %s\n' "$lib" "$base" >&2
        return 1
        ;;
    esac
  done <<< "$members"
  nm_screen "$lib" lib
}

check_sidecars() {
  check_lame_lib "$LAME_LIB" || return 1
  nm_screen "$1" bin || return 1
  nm_screen "$2" bin
}

# Verify x86-64 ELF architecture and zero dynamic shared-library dependencies.
# readelf -d must succeed before filtering for (NEEDED) entries.
assert_static_elf() {
  local bin=$1 headers dyn needed
  if ! headers=$(readelf -h "$bin" 2>&1); then
    printf 'readelf -h failed on %s (%s)\n' "$bin" "$headers" >&2
    return 1
  fi
  if ! grep -qE 'Machine:[[:space:]]+(Advanced Micro Devices X86-64|EM_X86_64)' <<<"$headers"; then
    printf '%s is not an x86-64 ELF binary\n' "$bin" >&2
    return 1
  fi
  if ! dyn=$(readelf -d "$bin" 2>&1); then
    printf 'readelf -d failed on %s (%s)\n' "$bin" "$dyn" >&2
    return 1
  fi
  if [ -z "$dyn" ]; then
    printf 'readelf -d produced no output on %s\n' "$bin" >&2
    return 1
  fi
  needed=$(grep -F '(NEEDED)' <<<"$dyn" || true)
  if [ -n "$needed" ]; then
    printf '%s is dynamically linked:\n%s\n' "$bin" "$needed" >&2
    return 1
  fi
}

# Same two-file text this script writes. sha256sum -c warns and exits 0 on a
# malformed line or a repeated name, so a byte compare is the check.
out_sums_ok() {
  (cd "$OUT_DIR" && sha256sum "ffmpeg-$PLATFORM" "ffprobe-$PLATFORM" | cmp -s - SHA256SUMS)
}

NEED_CONFIGURE=0
if [ ! -f "$CONFIG_STAMP" ] || [ "$(cat "$CONFIG_STAMP")" != "$CONFIG_SIGNATURE" ]; then
  NEED_CONFIGURE=1
fi

if [ -f "$OUT_DIR/ffmpeg-$PLATFORM" ] && [ -f "$OUT_DIR/ffprobe-$PLATFORM" ] &&
   grep -qx "FFmpeg version: $FFMPEG_VERSION" "$OUT_DIR/BUILD_INFO.txt" 2>/dev/null &&
   [ -f "$CONFIG_STAMP" ] && [ "$(cat "$CONFIG_STAMP")" = "$CONFIG_SIGNATURE" ] &&
   lame_dep_ok && out_sums_ok && check_lame_lib "$LAME_LIB" &&
   assert_static_elf "$OUT_DIR/ffmpeg-$PLATFORM" &&
   assert_static_elf "$OUT_DIR/ffprobe-$PLATFORM"; then
  log "ffmpeg-$PLATFORM and ffprobe-$PLATFORM are already built; nothing to do"
  exit 0
fi

# Miss: drop the success stamp before dependencies can change. A later kill
# must not look finished, and relink does not depend on an in-memory flag.
rm -f "$CONFIG_STAMP"

# ---------------------------------------------------------------------------
# Download and extraction helpers
# ---------------------------------------------------------------------------

ensure_download() {
  # ensure_download <url> <sha256> <archive>
  local url=$1 sha=$2 archive=$3
  mkdir -p "$(dirname "$archive")"
  if [ -f "$archive" ] && printf '%s  %s\n' "$sha" "$archive" | sha256sum -c - >/dev/null 2>&1; then
    return 0
  fi
  log "Downloading $(basename "$archive")"
  rm -f "$archive"
  curl -fL --retry 3 --connect-timeout 20 -o "$archive" "$url"
  printf '%s  %s\n' "$sha" "$archive" | sha256sum -c - >/dev/null 2>&1 ||
    die "SHA-256 mismatch for $archive"
  log "SHA-256 verified: $(basename "$archive")"
}

ensure_extracted() {
  # ensure_extracted <archive> <source-dir>
  if [ -d "$2" ]; then
    return 0
  fi
  log "Extracting $(basename "$1")"
  tar -xf "$1" -C "$(dirname "$2")"
  [ -d "$2" ] || die "expected source directory missing after extraction: $2"
}

verify_ffmpeg_signature() {
  # verify_ffmpeg_signature <archive> <signature>
  if ! command -v gpg >/dev/null 2>&1; then
    log "gpg not found; skipping FFmpeg signature check (SHA-256 already verified)"
    return 0
  fi
  local gpg_home="$WORK_DIR/gpg-home"
  local key_file="$WORK_DIR/ffmpeg-devel.asc"
  local sig=$2
  mkdir -p "$gpg_home"
  chmod 700 "$gpg_home"
  if [ ! -f "$key_file" ]; then
    log "Downloading FFmpeg release signing key"
    curl -fL --retry 3 --connect-timeout 20 -o "$key_file" "$FFMPEG_GPG_KEY_URL"
  fi
  if [ ! -f "$sig" ]; then
    log "Downloading FFmpeg source signature"
    curl -fL --retry 3 --connect-timeout 20 -o "$sig" "$FFMPEG_SIG_URL"
  fi
  GNUPGHOME="$gpg_home" gpg --batch --quiet --import "$key_file" 2>/dev/null ||
    die "could not import the FFmpeg release signing key"
  # A good signature is not enough: any key in the keyring can make one. The
  # VALIDSIG status line pins the signer to the release key fingerprint.
  if GNUPGHOME="$gpg_home" gpg --batch --status-fd 1 --verify "$sig" "$1" \
      >"$WORK_DIR/gpg-verify.status" 2>"$WORK_DIR/gpg-verify.log" &&
     grep -qE "^\[GNUPG:\] VALIDSIG $FFMPEG_GPG_FINGERPRINT( |$)" "$WORK_DIR/gpg-verify.status"; then
    log "GPG signature verified with key $FFMPEG_GPG_FINGERPRINT: $(basename "$1")"
  else
    cat "$WORK_DIR/gpg-verify.log" >&2
    die "GPG signature verification failed for $1 (expected signer $FFMPEG_GPG_FINGERPRINT)"
  fi
}

# ---------------------------------------------------------------------------
# Sources
# ---------------------------------------------------------------------------

FFMPEG_DIR="$WORK_DIR/ffmpeg-$FFMPEG_VERSION"
FFMPEG_ARCHIVE="$FFMPEG_DIR/ffmpeg-$FFMPEG_VERSION.tar.xz"
FFMPEG_SIG="$FFMPEG_ARCHIVE.asc"
FFMPEG_SRC="$FFMPEG_DIR/ffmpeg-$FFMPEG_VERSION"

OPUS_DIR="$WORK_DIR/opus-$OPUS_VERSION"
OPUS_ARCHIVE="$OPUS_DIR/opus-$OPUS_VERSION.tar.gz"
OPUS_SRC="$OPUS_DIR/opus-$OPUS_VERSION"

ensure_download "$FFMPEG_URL" "$FFMPEG_SHA256" "$FFMPEG_ARCHIVE"
verify_ffmpeg_signature "$FFMPEG_ARCHIVE" "$FFMPEG_SIG"
ensure_extracted "$FFMPEG_ARCHIVE" "$FFMPEG_SRC"

ensure_download "$LAME_URL" "$LAME_SHA256" "$LAME_ARCHIVE"
ensure_extracted "$LAME_ARCHIVE" "$LAME_SRC"

ensure_download "$OPUS_URL" "$OPUS_SHA256" "$OPUS_ARCHIVE"
ensure_extracted "$OPUS_ARCHIVE" "$OPUS_SRC"

# ---------------------------------------------------------------------------
# Dependencies
# ---------------------------------------------------------------------------

build_lame() {
  if [ -s "$LAME_STAMP" ] && [ "$(cat "$LAME_STAMP")" = "$LAME_SIGNATURE" ] &&
     [ -f "$LAME_LIB" ] && [ -f "$LAME_PC" ] && check_lame_lib "$LAME_LIB"; then
    log "LAME $LAME_VERSION already built for $PLATFORM"
    return 0
  fi
  # Drop a matching stamp before the build so an interrupt cannot reuse it.
  rm -f "$LAME_STAMP"
  log "Building LAME $LAME_VERSION (static libmp3lame, decoder disabled)"
  (
    cd "$LAME_SRC"
    make distclean >/dev/null 2>&1 || true
    CC=gcc CFLAGS="$LAME_CFLAGS" LIBS="$LAME_LIBS" \
      ./configure "${LAME_CONF[@]}"
    make -j"$JOBS"
    make install
  )
  mkdir -p "$(dirname "$LAME_PC")"
  cat >"$LAME_PC" <<EOF
prefix=$PREFIX
exec_prefix=\${prefix}
libdir=\${exec_prefix}/lib
includedir=\${prefix}/include

Name: mp3lame
Description: LAME MP3 encoder library
Version: $LAME_VERSION
Libs: -L\${libdir} -lmp3lame -lm
Cflags: -I\${includedir}
EOF
  check_lame_lib "$LAME_LIB" || die "installed libmp3lame.a failed the LAME library check"
  printf '%s\n' "$LAME_SIGNATURE" >"$LAME_STAMP"
}

build_opus() {
  local stamp="$PREFIX/.opus-$OPUS_VERSION.stamp"
  if [ -f "$stamp" ]; then
    log "Opus $OPUS_VERSION already built for $PLATFORM"
    return 0
  fi
  rm -f "$stamp"
  log "Building Opus $OPUS_VERSION (static libopus)"
  local build_dir="$WORK_DIR/build-opus-$PLATFORM"
  rm -rf "$build_dir"
  local cmake_args=(-S "$OPUS_SRC" -B "$build_dir"
    -DCMAKE_BUILD_TYPE=Release
    -DCMAKE_INSTALL_PREFIX="$PREFIX"
    -DCMAKE_INSTALL_LIBDIR=lib
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON
    -DBUILD_SHARED_LIBS=OFF
    -DOPUS_BUILD_SHARED_LIBRARY=OFF
    -DOPUS_BUILD_TESTING=OFF
    -DOPUS_BUILD_PROGRAMS=OFF
    -DBUILD_TESTING=OFF)
  cmake "${cmake_args[@]}"
  cmake --build "$build_dir" --config Release -j "$JOBS"
  cmake --install "$build_dir"
  touch "$stamp"
}

build_lame
build_opus

# ---------------------------------------------------------------------------
# FFmpeg
# ---------------------------------------------------------------------------

if [ "$NEED_CONFIGURE" = 1 ]; then
  log "Configuring FFmpeg $FFMPEG_VERSION for $PLATFORM"
  (
    cd "$FFMPEG_BUILD_DIR"
    export PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig"
    export PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig"
    if ! "$FFMPEG_SRC/configure" "${CONFIGURE_ARGS[@]}"; then
      if [ -f ffbuild/config.log ]; then
        printf '=== tail ffbuild/config.log ===\n' >&2
        tail -n 60 ffbuild/config.log >&2
      fi
      exit 1
    fi
  )
fi

# libmp3lame.a is an EXTRALIBS flag, not a prerequisite of ffmpeg_g. Drop the
# four link outputs before every make so a retry cannot reuse a stale ffmpeg_g.
rm -f "$FFMPEG_BUILD_DIR/ffmpeg_g" "$FFMPEG_BUILD_DIR/ffprobe_g" \
      "$FFMPEG_BUILD_DIR/ffmpeg" "$FFMPEG_BUILD_DIR/ffprobe"

log "Building ffmpeg and ffprobe (jobs: $JOBS)"
make -C "$FFMPEG_BUILD_DIR" -j "$JOBS" ffmpeg ffprobe

strip_binary() {
  strip "$1" || die "strip failed on $1"
}

# Private dir inside out/ so publish is a same-filesystem rename. A failure
# returns before any official file is replaced.
STAGE=$(mktemp -d "$OUT_DIR/rv-ffmpeg-stage.XXXXXX")
trap 'rm -rf "$STAGE"' EXIT
cp "$FFMPEG_BUILD_DIR/ffmpeg" "$STAGE/ffmpeg-$PLATFORM"
cp "$FFMPEG_BUILD_DIR/ffprobe" "$STAGE/ffprobe-$PLATFORM"
chmod 755 "$STAGE/ffmpeg-$PLATFORM" "$STAGE/ffprobe-$PLATFORM"

# Screen symbols before stripping because GNU strip removes .symtab from static ELFs.
check_sidecars "$STAGE/ffmpeg-$PLATFORM" "$STAGE/ffprobe-$PLATFORM" ||
  die "new sidecars failed the LAME decoder check; $OUT_DIR was left unchanged"
strip_binary "$STAGE/ffmpeg-$PLATFORM"
strip_binary "$STAGE/ffprobe-$PLATFORM"
if ! assert_static_elf "$STAGE/ffmpeg-$PLATFORM" || ! assert_static_elf "$STAGE/ffprobe-$PLATFORM"; then
  die "new sidecars are not static x86-64 ELF binaries; $OUT_DIR was left unchanged"
fi

# ---------------------------------------------------------------------------
# Checksums and build information
# ---------------------------------------------------------------------------

# FFmpeg 9 no longer prints a "License:" line in -version; the license banner
# is printed by -L (or -license).
if VERSION_OUTPUT=$("$STAGE/ffmpeg-$PLATFORM" -version 2>/dev/null); then
  LICENSE_LINE=$("$STAGE/ffmpeg-$PLATFORM" -L 2>/dev/null | tr '\n' ' ' |
    sed 's/.*\(version 2.1 of the License[^.]*\).*/\1/')
else
  die "ffmpeg-$PLATFORM -version failed; $OUT_DIR was left unchanged"
fi

{
  printf 'Reelvox ffmpeg sidecar build information\n'
  printf '\n'
  printf 'Built (UTC): %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  printf 'Host: %s (%s)\n' "$(uname -s)" "$(uname -m)"
  printf 'Target platform: %s\n' "$PLATFORM"
  printf 'Toolchain: gcc (x86_64 static musl)\n'
  printf 'Alpine image pin: %s\n' "$ALPINE_IMAGE"
  printf 'FFmpeg version: %s\n' "$FFMPEG_VERSION"
  printf 'LAME version: %s\n' "$LAME_VERSION"
  printf 'LAME configure: %s\n' "${LAME_CONF[*]}"
  printf 'LAME embedded decoder: not included\n'
  printf 'Opus version: %s\n' "$OPUS_VERSION"
  printf 'License: LGPL-2.1-or-later (FFmpeg), LGPL-2.0-or-later (LAME), BSD-3-Clause (Opus)\n'
  printf '\n'
  printf 'Configure line:\n'
  printf '  ./configure'
  printf ' %s' "${CONFIGURE_ARGS[@]}"
  printf '\n'
  printf '\n'
  printf 'ffmpeg -version:\n'
  printf '%s\n' "$VERSION_OUTPUT" | sed 's/^/  /'
  printf '\n'
  printf 'License line: %s\n' "${LICENSE_LINE:-unavailable}"
  printf '\n'
  printf 'Binary sizes (bytes):\n'
  printf '  ffmpeg-%s: %s\n' "$PLATFORM" "$(stat -c%s "$STAGE/ffmpeg-$PLATFORM")"
  printf '  ffprobe-%s: %s\n' "$PLATFORM" "$(stat -c%s "$STAGE/ffprobe-$PLATFORM")"
} >"$STAGE/BUILD_INFO.txt"

(
  cd "$STAGE"
  sha256sum "ffmpeg-$PLATFORM" "ffprobe-$PLATFORM" >SHA256SUMS
)

mv "$STAGE/ffmpeg-$PLATFORM" "$OUT_DIR/ffmpeg-$PLATFORM"
mv "$STAGE/ffprobe-$PLATFORM" "$OUT_DIR/ffprobe-$PLATFORM"
mv "$STAGE/BUILD_INFO.txt" "$OUT_DIR/BUILD_INFO.txt"
mv "$STAGE/SHA256SUMS" "$OUT_DIR/SHA256SUMS"

# Stamp last, after both binaries and their metadata are in place.
printf '%s\n' "$CONFIG_SIGNATURE" >"$CONFIG_STAMP"

log "Built $OUT_DIR/ffmpeg-$PLATFORM ($(stat -c%s "$OUT_DIR/ffmpeg-$PLATFORM") bytes)"
log "Built $OUT_DIR/ffprobe-$PLATFORM ($(stat -c%s "$OUT_DIR/ffprobe-$PLATFORM") bytes)"
log "Wrote $OUT_DIR/SHA256SUMS and $OUT_DIR/BUILD_INFO.txt"
