#!/usr/bin/env bash
# Windows x64 MSVC build script for the LGPL audio-only ffmpeg and ffprobe sidecars.
#
# Verification caveat: this script targets GitHub Actions `windows-latest`
# (MSYS2 MINGW64 shell with `path-type: inherit` and `ilammy/msvc-dev-cmd`
# x64 environment). Its MSVC `nmake` mpglib-stripping path and post-build
# `lib`/`dumpbin` checks await a green `.github/workflows/ffmpeg.yml` `windows`
# run on `windows-latest` before Windows sidecars are treated as verified.
#
# Usage: ./build-windows.sh [windows-amd64]
#
# Output: out/windows-amd64/ffmpeg-windows-amd64.exe and
# ffprobe-windows-amd64.exe (Reelvox sidecar naming), plus SHA256SUMS
# and BUILD_INFO.txt.
#
# Prerequisites (GitHub Actions windows-latest):
#   - MSYS2 with bash, curl, tar, make, cmake, pkg-config, nasm, gawk, sed, sha256sum
#   - MSVC Build Tools (NMake) (cl.exe, nmake.exe, lib.exe, dumpbin.exe on PATH,
#     INCLUDE/LIB/LIBPATH set by the MSVC developer environment)
#   - gpg is optional: when present the FFmpeg signature is verified against
#     the pinned release key, as build-macos.sh does on macOS.
#
# Sources are downloaded into work/, checked with sha256sum before extraction
# and, for FFmpeg, against the detached release signature.
set -euo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=versions.env
. "$SCRIPT_DIR/versions.env"
# shellcheck source=components.env
. "$SCRIPT_DIR/components.env"

if [ "$#" -gt 1 ]; then
  printf 'usage: %s [windows-amd64]\n' "$0" >&2
  exit 2
fi
PLATFORM=${1:-windows-amd64}
if [ "$PLATFORM" != "windows-amd64" ]; then
  printf 'error: unsupported platform %s (supported: windows-amd64)\n' "$PLATFORM" >&2
  exit 2
fi

log() { printf '==> %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

case "$(uname -s)" in
  MINGW*|MSYS*) ;;
  *) die "this script must run in an MSYS2/MINGW bash on Windows" ;;
esac
command -v cl >/dev/null 2>&1 || die "cl.exe not found: export the MSVC developer environment first"
MSVC_BIN_DIR=$(dirname "$(command -v cl)")
export PATH="$MSVC_BIN_DIR:$PATH"
command -v nmake >/dev/null 2>&1 || die "nmake.exe not found: export the MSVC developer environment first"
command -v lib >/dev/null 2>&1 || die "lib.exe not found: export the MSVC developer environment first"
command -v dumpbin >/dev/null 2>&1 || die "dumpbin.exe not found: export the MSVC developer environment first"
for tool in curl tar make cmake pkg-config sha256sum cygpath nasm; do
  command -v "$tool" >/dev/null 2>&1 || die "required tool not found: $tool"
done
[ -n "${INCLUDE:-}" ] || die "INCLUDE is not set; run inside an MSVC developer prompt"

WORK_DIR="$SCRIPT_DIR/work"
OUT_DIR="$SCRIPT_DIR/out/$PLATFORM"
PREFIX="$WORK_DIR/prefix-$PLATFORM"
mkdir -p "$WORK_DIR" "$OUT_DIR" "$PREFIX"
JOBS=${JOBS:-$(nproc)}

# Native (mixed) paths so cl.exe, lib.exe, dumpbin.exe and link.exe accept them.
WIN_PREFIX=$(cygpath -m "$PREFIX")

# ---------------------------------------------------------------------------
# FFmpeg configure line
# ---------------------------------------------------------------------------
#
# Same component allowlist as build-macos.sh and build-linux.sh (components.env).
# MSVC translates -lmp3lame to mp3lame.lib and -lopus to opus.lib, so LAME
# and Opus must be installed under exactly those names.
#
# The configure line and LAME build identity are part of the shipped binaries:
# the "already built" fast path only applies while both stamps and hashes match
# and mp3lame.lib passes the mpglib/symbol check.

FFMPEG_BUILD_DIR="$WORK_DIR/build-ffmpeg-$PLATFORM"
mkdir -p "$FFMPEG_BUILD_DIR"

CONFIGURE_ARGS=(
  --prefix="$PREFIX"
  --toolchain=msvc
  --arch=x86_64
  --target-os=win32
  --disable-everything
  --disable-autodetect
  --disable-network
  --disable-doc
  --disable-ffplay
  --enable-small
  --disable-gpl
  --disable-version3
  --enable-libmp3lame
  --enable-libopus
  --enable-mediafoundation
  --enable-protocol="$FFMPEG_PROTOCOLS"
  --enable-demuxer="$FFMPEG_DEMUXERS"
  --enable-decoder="$FFMPEG_DECODERS"
  --enable-encoder="${FFMPEG_ENCODERS},aac_mf"
  --enable-muxer="$FFMPEG_MUXERS"
  --enable-parser="$FFMPEG_PARSERS"
  --enable-filter="$FFMPEG_FILTERS"
  --pkg-config-flags=--static
  --extra-cflags="-I$WIN_PREFIX/include"
  --extra-ldflags="-libpath:$WIN_PREFIX/lib"
)

LAME_DIR="$WORK_DIR/lame-$LAME_VERSION"
LAME_ARCHIVE="$LAME_DIR/lame-$LAME_VERSION.tar.gz"
LAME_SRC="$LAME_DIR/lame-$LAME_VERSION"
LAME_LIB="$PREFIX/lib/mp3lame.lib"
LAME_STAMP="$PREFIX/.lame-$LAME_VERSION.stamp"
LAME_NMAKE_ARGS=(MSVCVER=Win64 ASM=NO COMP=MS)
LAME_SIGNATURE=$(printf '%s\n' \
  "version=$LAME_VERSION" \
  "sha256=$LAME_SHA256" \
  "mode=msvc-nmake-no-mpglib-x64-mt-nogl" \
  "${LAME_NMAKE_ARGS[@]}")

CONFIG_STAMP="$FFMPEG_BUILD_DIR/.configure-args"
CONFIG_SIGNATURE=$(printf '%s\n' "${CONFIGURE_ARGS[@]}" "--" "$LAME_SIGNATURE")

# Eight mpglib objects produced when LAME is built with HAVE_MPGLIB enabled.
MPGLIB_OBJECTS="common.obj dct64_i386.obj decode_i386.obj interface.obj layer1.obj layer2.obj layer3.obj tabinit.obj"

lame_dep_ok() {
  [ -s "$LAME_STAMP" ] || return 1
  [ "$(cat "$LAME_STAMP")" = "$LAME_SIGNATURE" ] || return 1
  [ -f "$LAME_ARCHIVE" ] || return 1
  printf '%s  %s\n' "$LAME_SHA256" "$LAME_ARCHIVE" | sha256sum -c - >/dev/null 2>&1
}

# Inspect mp3lame.lib with MSVC lib /LIST and dumpbin /SYMBOLS.
# MSYS2_ARG_CONV_EXCL="*" keeps /NOLOGO /LIST /SYMBOLS from being rewritten as
# POSIX paths, so every file argument MUST be converted via `cygpath -m` first.
check_lame_lib() {
  local lib=$1 win_lib members member base symbols
  [ -s "$lib" ] || { printf '%s is missing or empty\n' "$lib" >&2; return 1; }
  win_lib=$(cygpath -m "$lib")
  if ! members=$(MSYS2_ARG_CONV_EXCL="*" lib /NOLOGO /LIST "$win_lib" 2>&1 | tr -d '\r'); then
    printf 'lib /LIST failed on %s (%s)\n' "$lib" "$members" >&2
    return 1
  fi
  if [ -z "$members" ]; then
    printf 'lib /LIST returned no members for %s\n' "$lib" >&2
    return 1
  fi
  while IFS= read -r member; do
    [ -n "$member" ] || continue
    base=${member##*\\}
    base=${base##*/}
    case " $MPGLIB_OBJECTS " in
      *" $base "*)
        printf '%s contains mpglib object %s\n' "$lib" "$base" >&2
        return 1
        ;;
    esac
  done <<< "$members"

  if ! symbols=$(MSYS2_ARG_CONV_EXCL="*" dumpbin /NOLOGO /SYMBOLS "$win_lib" 2>&1 | tr -d '\r'); then
    printf 'dumpbin /SYMBOLS failed on %s (%s)\n' "$lib" "$symbols" >&2
    return 1
  fi
  if [ -z "$symbols" ]; then
    printf 'dumpbin /SYMBOLS produced no output for %s\n' "$lib" >&2
    return 1
  fi
  printf '%s\n' "$symbols" | awk -v bin="$lib" '
    /\|/ {
      idx = index($0, "|")
      lhs = substr($0, 1, idx - 1)
      rhs = substr($0, idx + 1)
      sub(/^[[:space:]]+/, "", rhs)
      split(rhs, tok, /[[:space:]]+/)
      name = tok[1]
      if (name == "") next
      n++
      if (name ~ /^_?(hip_decode|InitMP3|decodeMP3|lame_decode)/)
        bad = name
      if (lhs !~ /[[:space:]]UNDEF[[:space:]]/ && lhs ~ /[[:space:]]External[[:space:]]/) {
        if (name ~ /^_?lame_encode_buffer_interleaved$/) enc = 1
      }
    }
    END {
      why = ""
      if (n + 0 == 0) why = "dumpbin /SYMBOLS produced no symbol records"
      else if (bad != "") why = "defines or references forbidden mpglib symbol " bad
      else if (!enc) why = "is missing defined LAME encoder symbol lame_encode_buffer_interleaved"
      if (why != "") { printf "%s: %s\n", bin, why > "/dev/stderr"; exit 1 }
    }
  ' || return 1
}

out_sums_ok() {
  (cd "$OUT_DIR" && sha256sum "ffmpeg-$PLATFORM.exe" "ffprobe-$PLATFORM.exe" | cmp -s - SHA256SUMS)
}

NEED_CONFIGURE=0
if [ ! -f "$CONFIG_STAMP" ] || [ "$(cat "$CONFIG_STAMP")" != "$CONFIG_SIGNATURE" ]; then
  NEED_CONFIGURE=1
fi

if [ -f "$OUT_DIR/ffmpeg-$PLATFORM.exe" ] && [ -f "$OUT_DIR/ffprobe-$PLATFORM.exe" ] &&
   grep -qx "FFmpeg version: $FFMPEG_VERSION" "$OUT_DIR/BUILD_INFO.txt" 2>/dev/null &&
   [ -f "$CONFIG_STAMP" ] && [ "$(cat "$CONFIG_STAMP")" = "$CONFIG_SIGNATURE" ] &&
   lame_dep_ok && out_sums_ok && check_lame_lib "$LAME_LIB"; then
  log "Windows sidecars are already built; nothing to do"
  exit 0
fi

# Miss: drop the success stamp before dependencies can change so an interrupted
# rebuild cannot look up-to-date on the next run.
rm -f "$CONFIG_STAMP"

ensure_download() {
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
# LAME: static mp3lame.lib via MSVC makefile with mpglib stripped
# ---------------------------------------------------------------------------
# MSVC links -lmp3lame as mp3lame.lib, which is therefore the install name.
# Unlike Unix autotools (`--disable-decoder`), LAME 3.100's MSVC build enables
# HAVE_MPGLIB / DECODE_ON_THE_FLY in configMS.h and compiles/links mpglib via
# Makefile.MSVC. Patch both files before running nmake and verify the resulting
# archive with lib /LIST and dumpbin /SYMBOLS.

patch_lame_no_mpglib() {
  local src=$1
  [ -f "$src/configMS.h" ] || die "missing $src/configMS.h"
  [ -f "$src/Makefile.MSVC" ] || die "missing $src/Makefile.MSVC"

  tr -d '\r' <"$src/configMS.h" | sed -E \
    -e 's|^[[:space:]]*#[[:space:]]*define[[:space:]]+HAVE_MPGLIB([^A-Za-z0-9_].*)?$|/* #undef HAVE_MPGLIB */|' \
    -e 's|^[[:space:]]*#[[:space:]]*define[[:space:]]+DECODE_ON_THE_FLY([^A-Za-z0-9_].*)?$|/* #undef DECODE_ON_THE_FLY */|' \
    >"$src/configMS.h.patched"
  mv "$src/configMS.h.patched" "$src/configMS.h"

  # Patch LAME 3.100 Makefile.MSVC for x64 static library without mpglib:
  # - switch MACHINE from /machine:I386 to /machine:X64
  # - drop mpglib_sources, empty HIP_OBJ, drop libB and -Impglib
  # - strip /DHAVE_MPGLIB, /DDECODE_ON_THE_FLY, and /GL / /LTCG (so dumpbin
  #   /SYMBOLS reads COFF symbol tables instead of LTCG IR)
  # - preserve upstream /MT static CRT to match FFmpeg (--toolchain=msvc) and
  #   Opus (-DOPUS_STATIC_RUNTIME=ON)
  awk '
    BEGIN { skip_mpg = 0 }
    { sub(/\r$/, "") }
    skip_mpg {
      if ($0 !~ /\\[[:space:]]*$/) skip_mpg = 0
      next
    }
    /^[[:space:]]*mpglib_sources[[:space:]]*=/ {
      if ($0 ~ /\\[[:space:]]*$/) skip_mpg = 1
      next
    }
    /^[[:space:]]*HIP_OBJ[[:space:]]*=/ {
      print "HIP_OBJ ="
      next
    }
    /^[[:space:]]*MACHINE[[:space:]]*=[[:space:]]*\/machine:I386([[:space:]]|$)/ {
      print "MACHINE = /machine:X64"
      next
    }
    /^[[:space:]]*lib:[[:space:]]/ {
      gsub(/[[:space:]]+libB([[:space:]]|$)/, "")
    }
    {
      gsub(/\/DHAVE_MPGLIB/, "")
      gsub(/\/DDECODE_ON_THE_FLY/, "")
      gsub(/\$\(HIP_OBJ\)/, "")
      gsub(/[[:space:]]*-Impglib/, "")
      gsub(/\/GL/, "")
      gsub(/\/LTCG/, "")
      print
    }
  ' "$src/Makefile.MSVC" >"$src/Makefile.MSVC.patched"
  mv "$src/Makefile.MSVC.patched" "$src/Makefile.MSVC"
  rm -rf "$src/mpglib"

  if grep -Eq '^[[:space:]]*#[[:space:]]*define[[:space:]]+(HAVE_MPGLIB|DECODE_ON_THE_FLY)([^A-Za-z0-9_]|$)' "$src/configMS.h"; then
    die "failed to undefine HAVE_MPGLIB / DECODE_ON_THE_FLY in $src/configMS.h"
  fi
  if ! grep -Eq '^[[:space:]]*MACHINE[[:space:]]*=[[:space:]]*/machine:X64([[:space:]]|$)' "$src/Makefile.MSVC"; then
    die "failed to switch MACHINE to /machine:X64 in $src/Makefile.MSVC"
  fi
  if grep -Eq '/machine:I386|/D(HAVE_MPGLIB|DECODE_ON_THE_FLY)([^A-Za-z0-9_]|$)|\$\(HIP_OBJ\)|mpglib/|^[[:space:]]*mpglib_sources[[:space:]]*=|-Impglib|/GL([^A-Za-z0-9_]|$)|/LTCG([^A-Za-z0-9_]|$)' "$src/Makefile.MSVC"; then
    die "failed to strip mpglib/WPO/x86 flags from $src/Makefile.MSVC"
  fi
  [ ! -e "$src/mpglib" ] || die "failed to remove $src/mpglib"
}

build_lame() {
  if lame_dep_ok && [ -f "$LAME_LIB" ] && check_lame_lib "$LAME_LIB"; then
    log "LAME $LAME_VERSION already built for $PLATFORM (mpglib stripped)"
    return 0
  fi
  rm -f "$LAME_STAMP" "$LAME_LIB"
  log "Building LAME $LAME_VERSION (static mp3lame.lib, mpglib stripped)"
  rm -rf "$LAME_SRC"
  ensure_extracted "$LAME_ARCHIVE" "$LAME_SRC"
  patch_lame_no_mpglib "$LAME_SRC"
  cp "$LAME_SRC/configMS.h" "$LAME_SRC/config.h"
  mkdir -p "$LAME_SRC/output"
  (
    cd "$LAME_SRC"
    cmd //c "nmake -f Makefile.MSVC ${LAME_NMAKE_ARGS[*]} libmp3lame-static.lib"
  )
  mkdir -p "$PREFIX/lib" "$PREFIX/include/lame"
  cp "$LAME_SRC/output/libmp3lame-static.lib" "$PREFIX/lib/mp3lame.lib"
  cp "$LAME_SRC/include/lame.h" "$PREFIX/include/lame/lame.h"
  check_lame_lib "$LAME_LIB" || die "installed mp3lame.lib failed the LAME mpglib/symbol check"
  printf '%s\n' "$LAME_SIGNATURE" >"$LAME_STAMP"
}

# ---------------------------------------------------------------------------
# Opus: static opus.lib via CMake + MSVC Build Tools (NMake)
# ---------------------------------------------------------------------------

build_opus() {
  local stamp="$PREFIX/.opus-$OPUS_VERSION-mt.stamp"
  local win_opus_src win_opus_build
  if [ -f "$stamp" ] && [ -f "$PREFIX/lib/opus.lib" ] && [ -f "$PREFIX/lib/pkgconfig/opus.pc" ]; then
    log "Opus $OPUS_VERSION already built for $PLATFORM"
    return 0
  fi
  rm -f "$stamp"
  log "Building Opus $OPUS_VERSION (static libopus)"
  rm -rf "$WORK_DIR/build-opus-$PLATFORM"
  win_opus_src=$(cygpath -m "$OPUS_SRC")
  win_opus_build=$(cygpath -m "$WORK_DIR/build-opus-$PLATFORM")
  cmake -S "$win_opus_src" -B "$win_opus_build" \
    -G "NMake Makefiles" \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX="$WIN_PREFIX" \
    -DOPUS_STATIC_RUNTIME=ON \
    -DOPUS_BUILD_SHARED_LIBRARY=OFF \
    -DOPUS_BUILD_TESTING=OFF \
    -DOPUS_BUILD_PROGRAMS=OFF \
    -DBUILD_TESTING=OFF
  cmake --build "$win_opus_build"
  cmake --install "$win_opus_build"
  touch "$stamp"
}

build_lame
build_opus

# ---------------------------------------------------------------------------
# FFmpeg with the MSVC toolchain
# ---------------------------------------------------------------------------

if [ "$NEED_CONFIGURE" = 1 ]; then
  log "Configuring FFmpeg $FFMPEG_VERSION for $PLATFORM"
  (
    cd "$FFMPEG_BUILD_DIR"
    if ! PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig" \
      "$FFMPEG_SRC/configure" "${CONFIGURE_ARGS[@]}"; then
      if [ -f ffbuild/config.log ]; then
        printf '=== tail ffbuild/config.log ===\n' >&2
        tail -n 60 ffbuild/config.log >&2
      fi
      exit 1
    fi
  )
fi

# Drop previous link outputs before every make so an updated mp3lame.lib or
# retry cannot reuse a stale ffmpeg.exe / ffprobe.exe.
rm -f "$FFMPEG_BUILD_DIR/ffmpeg_g.exe" "$FFMPEG_BUILD_DIR/ffprobe_g.exe" \
      "$FFMPEG_BUILD_DIR/ffmpeg.exe" "$FFMPEG_BUILD_DIR/ffprobe.exe"

# --target-os=win32 sets EXESUF=.exe, so the program targets carry the suffix.
log "Building ffmpeg.exe and ffprobe.exe (jobs: $JOBS)"
make -C "$FFMPEG_BUILD_DIR" -j "$JOBS" ffmpeg.exe ffprobe.exe

# Stage inside out/ so publish is a same-filesystem rename. A failure returns
# before any published file is replaced.
STAGE=$(mktemp -d "$OUT_DIR/rv-ffmpeg-stage.XXXXXX")
trap 'rm -rf "$STAGE"' EXIT
cp "$FFMPEG_BUILD_DIR/ffmpeg.exe" "$STAGE/ffmpeg-$PLATFORM.exe"
cp "$FFMPEG_BUILD_DIR/ffprobe.exe" "$STAGE/ffprobe-$PLATFORM.exe"
check_lame_lib "$LAME_LIB" || die "mp3lame.lib failed verification; $OUT_DIR was left unchanged"

if VERSION_OUTPUT=$("$STAGE/ffmpeg-$PLATFORM.exe" -version 2>/dev/null); then
  # FFmpeg 9 dropped the "License:" line from -version; -L prints the banner.
  LICENSE_LINE=$("$STAGE/ffmpeg-$PLATFORM.exe" -L 2>/dev/null | tr '\n' ' ' |
    sed 's/.*\(version 2.1 of the License[^.]*\).*/\1/')
else
  die "ffmpeg-$PLATFORM.exe -version failed; $OUT_DIR was left unchanged"
fi

{
  printf 'Reelvox ffmpeg sidecar build information\n\n'
  printf 'Built (UTC): %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  printf 'Target platform: %s\n' "$PLATFORM"
  printf 'Toolchain: MSVC (x64) via MSYS2\n'
  printf 'FFmpeg version: %s\n' "$FFMPEG_VERSION"
  printf 'LAME version: %s\n' "$LAME_VERSION"
  printf 'LAME nmake: %s\n' "${LAME_NMAKE_ARGS[*]}"
  printf 'LAME embedded decoder: not included\n'
  printf 'Opus version: %s\n' "$OPUS_VERSION"
  printf 'License: LGPL-2.1-or-later (FFmpeg), LGPL-2.0-or-later (LAME), BSD-3-Clause (Opus)\n\n'
  printf 'Configure line:\n  ./configure'
  printf ' %s' "${CONFIGURE_ARGS[@]}"
  printf '\n\nffmpeg -version:\n'
  printf '%s\n' "$VERSION_OUTPUT" | sed 's/^/  /'
  printf '\nLicense line: %s\n' "${LICENSE_LINE:-unavailable}"
  printf '\nBinary sizes (bytes):\n'
  printf '  ffmpeg-%s.exe: %s\n' "$PLATFORM" "$(stat -c%s "$STAGE/ffmpeg-$PLATFORM.exe")"
  printf '  ffprobe-%s.exe: %s\n' "$PLATFORM" "$(stat -c%s "$STAGE/ffprobe-$PLATFORM.exe")"
} >"$STAGE/BUILD_INFO.txt"

(
  cd "$STAGE"
  sha256sum "ffmpeg-$PLATFORM.exe" "ffprobe-$PLATFORM.exe" >SHA256SUMS
)

mv "$STAGE/ffmpeg-$PLATFORM.exe" "$OUT_DIR/ffmpeg-$PLATFORM.exe"
mv "$STAGE/ffprobe-$PLATFORM.exe" "$OUT_DIR/ffprobe-$PLATFORM.exe"
mv "$STAGE/BUILD_INFO.txt" "$OUT_DIR/BUILD_INFO.txt"
mv "$STAGE/SHA256SUMS" "$OUT_DIR/SHA256SUMS"

# The stamp is written last, once the binaries and their build information are
# in place. Writing it before make would let a build whose configure succeeded
# but whose compile failed leave a matching stamp beside the previous build's
# binaries, so the next run would take the already-built fast path and keep
# stale output.
printf '%s\n' "$CONFIG_SIGNATURE" >"$CONFIG_STAMP"

log "Wrote $OUT_DIR/ffmpeg-$PLATFORM.exe and $OUT_DIR/ffprobe-$PLATFORM.exe"
