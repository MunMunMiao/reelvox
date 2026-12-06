#!/usr/bin/env bash
# Behavioural check for the configure stamp and the "already built" fast path.
#
# build.sh cannot be run for real here: it downloads the pinned FFmpeg, LAME
# and Opus archives and compiles them. This test therefore copies build.sh and
# versions.env into a temporary tree and runs the real script with a fake
# toolchain first on PATH (tar "extracts" the sources, configure records that
# it ran, make produces stand-in binaries and can be made to fail once). The
# script's own logic - the fast-path condition, the configure decision and the
# stamp write - is the code under test and is not replaced.
#
# The sequence:
#   1. a full successful build, so out/ holds binaries and the stamp;
#   2. the stamp is removed (what a changed configure line or a cache restore
#      without out/ looks like), configure succeeds, make fails;
#   3. the rerun must configure and make again and must not report "already
#      built";
#   4. a further rerun, now with a valid stamp and intact output, must take the
#      "already built" fast path without configuring or compiling again.
# With the stamp written before make, step 2 leaves a matching stamp beside
# step 1's binaries, and step 3 takes the fast path and keeps stale output.
#
# 5-8. Empty or mismatched stamps with old out/ and link products rebuild LAME
# and link; a warm cache does not compile; a matching stamp with an old ffprobe
# must not report "nothing to do".
#
# build.sh runs under the interpreter that runs this test, so executing this
# file with /bin/bash (3.2 on stock macOS) and with a bash 4/5 proves both ends
# of the supported range.
#
# Usage: ./scripts/build-ffmpeg/tests/test-configure-stamp.sh
set -uo pipefail

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
BUILD_SRC="$HERE/../build.sh"
VERSIONS_SRC="$HERE/../versions.env"
COMPONENTS_SRC="$HERE/../components.env"

FAILED=0
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$*" >&2; }
pass() { printf 'ok    %s\n' "$*"; }

[ -f "$BUILD_SRC" ] || { printf 'error: missing %s\n' "$BUILD_SRC" >&2; exit 2; }
[ -f "$VERSIONS_SRC" ] || { printf 'error: missing %s\n' "$VERSIONS_SRC" >&2; exit 2; }
[ -f "$COMPONENTS_SRC" ] || { printf 'error: missing %s\n' "$COMPONENTS_SRC" >&2; exit 2; }

TREE=$(mktemp -d "${TMPDIR:-/tmp}/rv-configure-stamp.XXXXXX")
trap 'rm -rf "$TREE"' EXIT

FAKE_BIN="$TREE/fake-bin"
STATE="$TREE/state"
SCRIPT_DIR_T="$TREE/repo/scripts/build-ffmpeg"
mkdir -p "$FAKE_BIN" "$STATE" "$SCRIPT_DIR_T"
cp "$BUILD_SRC" "$SCRIPT_DIR_T/build.sh"
cp "$VERSIONS_SRC" "$SCRIPT_DIR_T/versions.env"
cp "$COMPONENTS_SRC" "$SCRIPT_DIR_T/components.env"
chmod 755 "$SCRIPT_DIR_T/build.sh"

# --- fake toolchain --------------------------------------------------------
# Only the tools build.sh shells out to are faked. Everything else is a symlink
# whitelist, not /usr/bin (an Ubuntu runner has gpg there). xcrun and sysctl are
# linked only when this host has them; build.sh already falls back when they are
# missing. gpg is not linked, so the signature check takes its "gpg not found"
# branch. stat is faked so BSD `stat -f%z` works on Linux too.

cat >"$FAKE_BIN/curl" <<'EOS'
#!/usr/bin/env bash
# fake curl: writes an archive stub to the -o target.
out=
while [ $# -gt 0 ]; do
  case $1 in
    -o) out=$2; shift 2 ;;
    *) shift ;;
  esac
done
[ -n "$out" ] || { echo "fake curl: no -o argument" >&2; exit 1; }
printf 'fake archive\n' >"$out"
EOS

cat >"$FAKE_BIN/tar" <<'EOS'
#!/usr/bin/env bash
# fake tar: -xf <archive> -C <dir> creates the source tree with a configure.
archive=
dest=
while [ $# -gt 0 ]; do
  case $1 in
    -xf) archive=$2; shift 2 ;;
    -C) dest=$2; shift 2 ;;
    *) shift ;;
  esac
done
name=$(basename "$archive")
name=${name%.tar.xz}
name=${name%.tar.gz}
mkdir -p "$dest/$name"
cat >"$dest/$name/configure" <<'CONF'
#!/usr/bin/env bash
state=${FAKE_STATE:?}
printf '%s\n' "$PWD $*" >>"$state/configure.log"
for arg in "$@"; do
  case $arg in
    --prefix=*) printf '%s\n' "${arg#--prefix=}" >"$state/last-prefix" ;;
  esac
done
rm -f "$PWD/ffmpeg_g" "$PWD/ffprobe_g"
exit 0
CONF
chmod 755 "$dest/$name/configure"
EOS

cat >"$FAKE_BIN/shasum" <<'EOS'
#!/usr/bin/env bash
# fake shasum: -c accepts whatever it is given; -a prints a fixed digest.
skip=
for arg in "$@"; do
  if [ -n "$skip" ]; then skip=; continue; fi
  case $arg in
    -c) [ -t 0 ] || cat >/dev/null; exit 0 ;;
    -a) skip=1 ;;
    -*) ;;
    *) printf '0000000000000000000000000000000000000000000000000000000000000000  %s\n' "$arg" ;;
  esac
done
EOS

cat >"$FAKE_BIN/make" <<'EOS'
#!/usr/bin/env bash
# fake make: FFmpeg stand-ins are written only when ffmpeg_g is absent (an
# external .a does not relink). install writes a marked libmp3lame.a. Fails once.
state=${FAKE_STATE:?}
build_dir=
targets=()
while [ $# -gt 0 ]; do
  case $1 in
    -C) build_dir=$2; shift 2 ;;
    -j) shift 2 ;;
    -j*) shift ;;
    -f) shift 2 ;;
    *) targets+=("$1"); shift ;;
  esac
done
case " ${targets[*]:-} " in
  *" ffmpeg ffprobe "*)
    if [ -f "$state/fail-next-make" ]; then
      rm -f "$state/fail-next-make"
      echo "fake make: deliberate compile failure" >&2
      exit 1
    fi
    if [ -e "$build_dir/ffmpeg_g" ]; then
      exit 0
    fi
    printf 'ffmpeg\n' >>"$state/make.log"
    mkdir -p "$build_dir"
    for target in ffmpeg ffprobe; do
      cat >"$build_dir/$target" <<'PROG'
#!/bin/sh
# marker:new
[ "$1" = -version ] && echo "ffmpeg version 9.0.2 Copyright (c) 2000-2025 the FFmpeg developers"
[ "$1" = -L ] && echo "License: version 2.1 of the License"
exit 0
PROG
      chmod 755 "$build_dir/$target"
    done
    : >"$build_dir/ffmpeg_g"
    ;;
  *" install "*)
    prefix=$(cat "$state/last-prefix" 2>/dev/null || true)
    [ -n "$prefix" ] || { echo "fake make: install without --prefix" >&2; exit 1; }
    mkdir -p "$prefix/lib"
    printf 'new\n' >"$prefix/lib/libmp3lame.a"
    ;;
  *)
    printf '%s\n' "${targets[*]:-}" >>"$state/make.log"
    ;;
esac
EOS

cat >"$FAKE_BIN/ar" <<'EOS'
#!/usr/bin/env bash
[ "$1" = "-t" ] && [ -s "$2" ] || { echo "fake ar: empty or missing" >&2; exit 1; }
case $(head -1 "$2") in
  old) echo layer3.o ;;
  new) echo encoder.o ;;
  *) echo "fake ar: no marker" >&2; exit 1 ;;
esac
EOS

cat >"$FAKE_BIN/nm" <<'EOS'
#!/usr/bin/env bash
[ -s "$1" ] || { echo "fake nm: empty or missing" >&2; exit 1; }
marker=$(awk 'NR==1 && ($0=="old"||$0=="new"){print;exit} /^# marker:/{sub(/^# marker:/,"");print;exit}' "$1")
sym() { printf '0000000000000000 T %s\n' "$1"; }
case $marker in
  old) sym _lame_decode ;;
  new)
    sym _lame_init
    sym _lame_encode_buffer_interleaved
    case $(basename "$1") in
      libmp3lame.a) ;;
      *) sym _ff_mp3_decoder; sym _ff_mp3float_decoder ;;
    esac
    ;;
  *) echo "fake nm: no marker" >&2; exit 1 ;;
esac
EOS

cat >"$FAKE_BIN/stat" <<'EOS'
#!/usr/bin/env bash
if [ "$1" = "-f%z" ] && [ -f "$2" ]; then
  wc -c <"$2" | tr -d '[:space:]'
  exit 0
fi
echo "fake stat: unsupported" >&2
exit 1
EOS

for tool in cmake pkg-config strip clang; do
  cat >"$FAKE_BIN/$tool" <<'EOS'
#!/usr/bin/env bash
exit 0
EOS
done

# build.sh refuses a non-arm64 host before mkdir, and checks lipo -archs.
# These stand-ins keep that logic runnable where there is no macOS SDK.
cat >"$FAKE_BIN/uname" <<'EOS'
#!/usr/bin/env bash
case ${1:-} in
  -m) printf 'arm64\n' ;;
  -s) printf 'Darwin\n' ;;
  *) printf 'Darwin\n' ;;
esac
EOS
cat >"$FAKE_BIN/lipo" <<'EOS'
#!/usr/bin/env bash
printf 'arm64\n'
EOS

chmod 755 "$FAKE_BIN"/*

TRIPLE=aarch64-apple-darwin
STAMP="$SCRIPT_DIR_T/work/build-ffmpeg-$TRIPLE/.configure-args"
OUT="$SCRIPT_DIR_T/out/$TRIPLE"
FFMPEG_BUILD="$SCRIPT_DIR_T/work/build-ffmpeg-$TRIPLE"
PREFIX="$SCRIPT_DIR_T/work/prefix-$TRIPLE"
LAME_VERSION=$(sed -n 's/^LAME_VERSION=//p' "$VERSIONS_SRC")

# Use the interpreter running this test rather than picking a newer bash: that
# is what makes a run under /bin/bash exercise build.sh on bash 3.2.
BASH_BIN=${BASH:?BASH is not set}
printf 'build.sh runs under: %s\n' "$("$BASH_BIN" --version | head -1)"

# Build PATH: fakes first, then only the system tools the script and the fakes
# exec. gpg is deliberately absent.
SYS_BIN="$TREE/sys-bin"
mkdir -p "$SYS_BIN"
for tool in env mkdir chmod rm mv cp cat grep basename dirname date uname tr sed awk cmp mktemp head wc touch; do
  src=$(command -v "$tool") || { printf 'error: required system tool not found: %s\n' "$tool" >&2; exit 2; }
  ln -s "$src" "$SYS_BIN/$tool"
done
ln -s "$BASH_BIN" "$SYS_BIN/bash"
for tool in xcrun sysctl; do
  src=$(command -v "$tool" 2>/dev/null) || continue
  ln -s "$src" "$SYS_BIN/$tool"
done
PATH_RESTRICTED="$FAKE_BIN:$SYS_BIN"

# The real `make install` / `cmake --install` create this prefix; the fakes do
# not install anything, so the build script's stamp file needs the directory.
mkdir -p "$PREFIX"

run_build() {
  # run_build <log>
  ( PATH="$PATH_RESTRICTED"; export FAKE_STATE="$STATE"
    "$BASH_BIN" "$SCRIPT_DIR_T/build.sh" "$TRIPLE" ) >"$1" 2>&1
}

ffmpeg_configures() {
  grep -c 'build-ffmpeg-aarch64-apple-darwin' "$STATE/configure.log" 2>/dev/null || true
}

lame_configures() {
  grep -c -F -- '--disable-decoder' "$STATE/configure.log" 2>/dev/null || true
}

makes() {
  grep -cx 'ffmpeg' "$STATE/make.log" 2>/dev/null || true
}

mark() { printf '%s\n' "$1" >"$2"; }

# check_run <log> <label> <want-fast 0|1> <ffmpeg> <makes> <lame>
check_run() {
  run_build "$1"
  status=$?
  if [ "$status" -eq 0 ]; then pass "$2 ok"; else fail "$2 status $status"; tail -20 "$1" >&2; fi
  if grep -q "nothing to do" "$1"; then
    [ "$3" = 1 ] && pass "$2 takes the fast path" || fail "$2 took the fast path"
  else
    [ "$3" = 0 ] && pass "$2 did not take the fast path" || fail "$2 missed the fast path"
  fi
  if [ "$(ffmpeg_configures)" = "$4" ] && [ "$(makes)" = "$5" ] && [ "$(lame_configures)" = "$6" ]; then
    pass "$2 counts $4/$5/$6"
  else
    fail "$2 counts $(ffmpeg_configures)/$(makes)/$(lame_configures) expected $4/$5/$6"
  fi
}

# --- step 1: a successful build -------------------------------------------
run_build "$TREE/run1.log"
status=$?
if [ "$status" -eq 0 ]; then
  pass "first build succeeds"
else
  fail "first build failed (status $status); see $TREE/run1.log"
  printf '\n--- run1.log (tail) ---\n' >&2
  tail -20 "$TREE/run1.log" >&2
  printf '\n'
  exit 1
fi
for file in "ffmpeg-$TRIPLE" "ffprobe-$TRIPLE" BUILD_INFO.txt SHA256SUMS; do
  if [ -f "$OUT/$file" ]; then
    pass "first build produced $file"
  else
    fail "first build did not produce $file"
  fi
done
if [ -f "$STAMP" ]; then
  pass "first build wrote the configure stamp"
else
  fail "first build did not write the configure stamp"
fi
configured=$(ffmpeg_configures)
if [ "$configured" = 1 ]; then
  pass "first build configured ffmpeg once"
else
  fail "first build configured ffmpeg $configured times, expected 1"
fi

# --- step 2: the stamp is gone, configure succeeds, make fails -------------
rm -f "$STAMP"
touch "$STATE/fail-next-make"
run_build "$TREE/run2.log"
status=$?
if [ "$status" -ne 0 ]; then
  pass "second build fails when make fails"
else
  fail "second build reported success although make failed"
fi
configured=$(ffmpeg_configures)
if [ "$configured" = 2 ]; then
  pass "second build reconfigured ffmpeg (no valid stamp)"
else
  fail "second build configured ffmpeg $configured times in total, expected 2"
fi
if [ -f "$STAMP" ]; then
  fail "second build left a configure stamp after a failed compile"
else
  pass "second build left no configure stamp after a failed compile"
fi
if grep -q "nothing to do" "$TREE/run2.log"; then
  fail "second build took the already-built fast path"
else
  pass "second build did not take the already-built fast path"
fi

# --- step 3: the rerun must rebuild, not reuse the previous binaries -------
run_build "$TREE/run3.log"
status=$?
if [ "$status" -eq 0 ]; then
  pass "third build succeeds"
else
  fail "third build failed (status $status); see $TREE/run3.log"
fi
if grep -q "nothing to do" "$TREE/run3.log"; then
  fail "third build took the already-built fast path and kept the failed build's binaries"
else
  pass "third build did not take the already-built fast path"
fi
configured=$(ffmpeg_configures)
if [ "$configured" = 3 ]; then
  pass "third build reconfigured ffmpeg"
else
  fail "third build configured ffmpeg $configured times in total, expected 3"
fi
make_count=$(makes)
if [ "$make_count" = 2 ]; then
  pass "third build ran make again (2 successful compiles)"
else
  fail "make ran $make_count times successfully, expected 2 (the rerun must compile again)"
fi
if [ -f "$STAMP" ]; then
  pass "third build wrote the configure stamp after the successful compile"
else
  fail "third build did not write the configure stamp"
fi

# --- step 4: a valid stamp and intact output take the fast path ------------
run_build "$TREE/run4.log"
status=$?
if [ "$status" -eq 0 ]; then
  pass "fourth build succeeds"
else
  fail "fourth build failed (status $status); see $TREE/run4.log"
fi
if grep -q "nothing to do" "$TREE/run4.log"; then
  pass "fourth build takes the already-built fast path"
else
  fail "fourth build recomputed although the stamp and output were valid"
fi
configured=$(ffmpeg_configures)
if [ "$configured" = 3 ]; then
  pass "fourth build did not reconfigure ffmpeg"
else
  fail "fourth build configured ffmpeg $configured times in total, expected 3"
fi
make_count=$(makes)
if [ "$make_count" = 2 ]; then
  pass "fourth build did not run make again"
else
  fail "make ran $make_count times successfully, expected 2 (the fast path must skip compiling)"
fi

# --- step 5: empty LAME stamp, mismatched FFmpeg stamp, old out and objects
mark stale "$STAMP"
: >"$PREFIX/.lame-$LAME_VERSION.stamp"
mark old "$PREFIX/lib/libmp3lame.a"
mark old "$OUT/ffmpeg-$TRIPLE"
mark old "$OUT/ffprobe-$TRIPLE"
mark old "$FFMPEG_BUILD/ffmpeg"
mark old "$FFMPEG_BUILD/ffprobe"
mark old "$FFMPEG_BUILD/ffmpeg_g"
check_run "$TREE/run5.log" "stale stamps" 0 4 3 2
last_lame=$(grep -F -- '--disable-decoder' "$STATE/configure.log" | tail -1)
case $last_lame in
  *"--prefix="*) pass "lame configure recorded --disable-decoder and --prefix" ;;
  *) fail "lame configure did not record current args" ;;
esac

# --- step 6: valid warm cache must not compile ------------------------------
check_run "$TREE/run6.log" "warm cache after LAME rebuild" 1 4 3 2

# --- step 7: matching new stamp, but ffprobe (and link products) are old ----
mark old "$OUT/ffprobe-$TRIPLE"
mark old "$FFMPEG_BUILD/ffmpeg"
mark old "$FFMPEG_BUILD/ffprobe"
mark old "$FFMPEG_BUILD/ffmpeg_g"
check_run "$TREE/run7.log" "old ffprobe" 0 4 4 2

# --- step 8: warm again -----------------------------------------------------
check_run "$TREE/run8.log" "warm cache after relink" 1 4 4 2

# Malformed or duplicate SHA256SUMS must miss; the rebuild writes a new one.
ffline=$(grep "ffprobe-$TRIPLE" "$OUT/SHA256SUMS")
printf 'invalid  ffmpeg-%s\n%s\n' "$TRIPLE" "$ffline" >"$OUT/SHA256SUMS"
check_run "$TREE/run9.log" "malformed sums" 0 4 5 2
check_run "$TREE/run10.log" "warm after new sums" 1 4 5 2
cat "$OUT/SHA256SUMS" "$OUT/SHA256SUMS" >"$OUT/SHA256SUMS.dup"
mv "$OUT/SHA256SUMS.dup" "$OUT/SHA256SUMS"
check_run "$TREE/run11.log" "duplicate sums" 0 4 6 2
check_run "$TREE/run12.log" "warm after duplicate rebuild" 1 4 6 2

printf '\n'
if [ "$FAILED" -ne 0 ]; then
  printf '%d configure stamp check(s) failed\n' "$FAILED" >&2
  exit 1
fi
printf 'All configure stamp checks passed\n'
