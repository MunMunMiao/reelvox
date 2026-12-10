#!/usr/bin/env bash
# Behavioural check for the configure stamp and the "already built" fast path
# across both build-macos.sh (macos-arm64) and build-linux.sh (linux-amd64).
#
# build-macos.sh and build-linux.sh cannot run for real in unit tests: they
# download upstream tarballs and compile them. This test copies each script
# together with versions.env and components.env into an isolated temporary tree
# and executes the real script under a fake toolchain first on PATH. The
# script's own fast-path logic, configure decision, and stamp ordering are the
# code under test and are not mocked.
#
# Executing this file with /bin/bash (3.2 on stock macOS) and bash 4/5 proves
# both ends of the supported bash range.
#
# Usage: ./scripts/build-ffmpeg/tests/test-configure-stamp.sh
set -uo pipefail

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
MACOS_SRC="$HERE/../build-macos.sh"
LINUX_SRC="$HERE/../build-linux.sh"
VERSIONS_SRC="$HERE/../versions.env"
COMPONENTS_SRC="$HERE/../components.env"

FAILED=0
fail() { FAILED=$((FAILED + 1)); printf 'FAIL  %s\n' "$*" >&2; }
pass() { printf 'ok    %s\n' "$*"; }

[ -f "$MACOS_SRC" ] || { printf 'error: missing %s\n' "$MACOS_SRC" >&2; exit 2; }
[ -f "$LINUX_SRC" ] || { printf 'error: missing %s\n' "$LINUX_SRC" >&2; exit 2; }
[ -f "$VERSIONS_SRC" ] || { printf 'error: missing %s\n' "$VERSIONS_SRC" >&2; exit 2; }
[ -f "$COMPONENTS_SRC" ] || { printf 'error: missing %s\n' "$COMPONENTS_SRC" >&2; exit 2; }

TREE=$(mktemp -d "${TMPDIR:-/tmp}/rv-configure-stamp.XXXXXX")
trap 'rm -rf "$TREE"' EXIT

BASH_BIN=${BASH:?BASH is not set}
printf 'build scripts run under: %s\n' "$("$BASH_BIN" --version | head -1)"

# Build restricted system tool directory (gpg is deliberately absent).
SYS_BIN="$TREE/sys-bin"
mkdir -p "$SYS_BIN"
for tool in env mkdir chmod rm mv cp cat grep basename dirname date uname tr sed awk cmp mktemp head wc touch tail cksum; do
  src=$(command -v "$tool") || { printf 'error: required system tool not found: %s\n' "$tool" >&2; exit 2; }
  ln -s "$src" "$SYS_BIN/$tool"
done
ln -s "$BASH_BIN" "$SYS_BIN/bash"
for tool in xcrun sysctl; do
  src=$(command -v "$tool" 2>/dev/null) || continue
  ln -s "$src" "$SYS_BIN/$tool"
done

LAME_VERSION=$(sed -n 's/^LAME_VERSION=//p' "$VERSIONS_SRC")

write_common_fakes() {
  local fake_bin=$1
  mkdir -p "$fake_bin"

  cat >"$fake_bin/curl" <<'EOS'
#!/usr/bin/env bash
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

  cat >"$fake_bin/tar" <<'EOS'
#!/usr/bin/env bash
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

  cat >"$fake_bin/make" <<'EOS'
#!/usr/bin/env bash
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

  cat >"$fake_bin/ar" <<'EOS'
#!/usr/bin/env bash
[ "$1" = "-t" ] && [ -s "$2" ] || { echo "fake ar: empty or missing" >&2; exit 1; }
case $(head -1 "$2") in
  old) echo layer3.o ;;
  new) echo encoder.o ;;
  *) echo "fake ar: no marker" >&2; exit 1 ;;
esac
EOS

  for tool in cmake pkg-config strip; do
    cat >"$fake_bin/$tool" <<'EOS'
#!/usr/bin/env bash
exit 0
EOS
  done
}

run_stamp_suite() {
  local label=$1 script_name=$2 platform=$3 fake_bin=$4 state=$5 script_dir_t=$6
  local path_restricted="$fake_bin:$SYS_BIN"
  local stamp="$script_dir_t/work/build-ffmpeg-$platform/.configure-args"
  local out="$script_dir_t/out/$platform"
  local ffmpeg_build="$script_dir_t/work/build-ffmpeg-$platform"
  local prefix="$script_dir_t/work/prefix-$platform"

  mkdir -p "$prefix"

  run_build() {
    ( PATH="$path_restricted"; export FAKE_STATE="$state"
      "$BASH_BIN" "$script_dir_t/$script_name" "$platform" ) >"$1" 2>&1
  }

  ffmpeg_configures() {
    grep -c "build-ffmpeg-$platform" "$state/configure.log" 2>/dev/null || true
  }

  lame_configures() {
    grep -c -F -- '--disable-decoder' "$state/configure.log" 2>/dev/null || true
  }

  makes() {
    grep -cx 'ffmpeg' "$state/make.log" 2>/dev/null || true
  }

  mark() { printf '%s\n' "$1" >"$2"; }

  check_run() {
    local log=$1 step_label=$2 want_fast=$3 want_cfg=$4 want_make=$5 want_lame=$6
    local status
    run_build "$log"
    status=$?
    if [ "$status" -eq 0 ]; then pass "$label/$step_label ok"; else fail "$label/$step_label status $status"; tail -20 "$log" >&2; fi
    if grep -q "nothing to do" "$log"; then
      if [ "$want_fast" = 1 ]; then
        pass "$label/$step_label takes the fast path"
      else
        fail "$label/$step_label took the fast path"
      fi
    else
      if [ "$want_fast" = 0 ]; then
        pass "$label/$step_label did not take the fast path"
      else
        fail "$label/$step_label missed the fast path"
      fi
    fi
    if [ "$(ffmpeg_configures)" = "$want_cfg" ] && [ "$(makes)" = "$want_make" ] && [ "$(lame_configures)" = "$want_lame" ]; then
      pass "$label/$step_label counts $want_cfg/$want_make/$want_lame"
    else
      fail "$label/$step_label counts $(ffmpeg_configures)/$(makes)/$(lame_configures) expected $want_cfg/$want_make/$want_lame"
    fi
  }

  # --- step 1: a successful build -------------------------------------------
  run_build "$TREE/$label-run1.log"
  local status=$?
  if [ "$status" -eq 0 ]; then
    pass "$label: first build succeeds"
  else
    fail "$label: first build failed (status $status); see $TREE/$label-run1.log"
    tail -20 "$TREE/$label-run1.log" >&2
    return
  fi
  for file in "ffmpeg-$platform" "ffprobe-$platform" BUILD_INFO.txt SHA256SUMS; do
    if [ -f "$out/$file" ]; then
      pass "$label: first build produced $file"
    else
      fail "$label: first build did not produce $file"
    fi
  done
  if [ -f "$stamp" ]; then
    pass "$label: first build wrote the configure stamp"
  else
    fail "$label: first build did not write the configure stamp"
  fi
  local configured
  configured=$(ffmpeg_configures)
  if [ "$configured" = 1 ]; then
    pass "$label: first build configured ffmpeg once"
  else
    fail "$label: first build configured ffmpeg $configured times, expected 1"
  fi

  # --- step 2: the stamp is gone, configure succeeds, make fails -------------
  rm -f "$stamp"
  touch "$state/fail-next-make"
  run_build "$TREE/$label-run2.log"
  status=$?
  if [ "$status" -ne 0 ]; then
    pass "$label: second build fails when make fails"
  else
    fail "$label: second build reported success although make failed"
  fi
  configured=$(ffmpeg_configures)
  if [ "$configured" = 2 ]; then
    pass "$label: second build reconfigured ffmpeg (no valid stamp)"
  else
    fail "$label: second build configured ffmpeg $configured times in total, expected 2"
  fi
  if [ -f "$stamp" ]; then
    fail "$label: second build left a configure stamp after a failed compile"
  else
    pass "$label: second build left no configure stamp after a failed compile"
  fi
  if grep -q "nothing to do" "$TREE/$label-run2.log"; then
    fail "$label: second build took the already-built fast path"
  else
    pass "$label: second build did not take the already-built fast path"
  fi

  # --- step 3: the rerun must rebuild, not reuse the previous binaries -------
  run_build "$TREE/$label-run3.log"
  status=$?
  if [ "$status" -eq 0 ]; then
    pass "$label: third build succeeds"
  else
    fail "$label: third build failed (status $status)"
    tail -20 "$TREE/$label-run3.log" >&2
  fi
  if grep -q "nothing to do" "$TREE/$label-run3.log"; then
    fail "$label: third build took the already-built fast path"
  else
    pass "$label: third build did not take the already-built fast path"
  fi
  if [ "$(ffmpeg_configures)" = 3 ]; then
    pass "$label: third build reconfigured ffmpeg"
  else
    fail "$label: third build configured ffmpeg $(ffmpeg_configures) times, expected 3"
  fi
  if [ "$(makes)" = 2 ]; then
    pass "$label: third build ran make again (2 successful compiles)"
  else
    fail "$label: make ran $(makes) times, expected 2"
  fi
  if [ -f "$stamp" ]; then
    pass "$label: third build wrote the configure stamp after the successful compile"
  else
    fail "$label: third build did not write the configure stamp"
  fi

  # --- step 4: a valid stamp and intact output take the fast path ------------
  run_build "$TREE/$label-run4.log"
  status=$?
  if [ "$status" -eq 0 ]; then
    pass "$label: fourth build succeeds"
  else
    fail "$label: fourth build failed (status $status)"
  fi
  if grep -q "nothing to do" "$TREE/$label-run4.log"; then
    pass "$label: fourth build takes the already-built fast path"
  else
    fail "$label: fourth build recomputed although the stamp and output were valid"
  fi
  if [ "$(ffmpeg_configures)" = 3 ] && [ "$(makes)" = 2 ]; then
    pass "$label: fourth build skipped configure and make"
  else
    fail "$label: fourth build counts $(ffmpeg_configures)/$(makes) expected 3/2"
  fi

  # --- step 5: stale stamps and old objects rebuild LAME + FFmpeg -----------
  mark stale "$stamp"
  : >"$prefix/.lame-$LAME_VERSION.stamp"
  mark old "$prefix/lib/libmp3lame.a"
  mark old "$out/ffmpeg-$platform"
  mark old "$out/ffprobe-$platform"
  mark old "$ffmpeg_build/ffmpeg"
  mark old "$ffmpeg_build/ffprobe"
  mark old "$ffmpeg_build/ffmpeg_g"
  check_run "$TREE/$label-run5.log" "stale stamps" 0 4 3 2
  local last_lame
  last_lame=$(grep -F -- '--disable-decoder' "$state/configure.log" | tail -1)
  case $last_lame in
    *"--prefix="*) pass "$label: lame configure recorded --disable-decoder and --prefix" ;;
    *) fail "$label: lame configure did not record current args" ;;
  esac

  # --- step 6: valid warm cache must not compile ----------------------------
  check_run "$TREE/$label-run6.log" "warm cache after LAME rebuild" 1 4 3 2

  # --- step 7: matching stamp, old ffprobe and link products must relink ----
  mark old "$out/ffprobe-$platform"
  mark old "$ffmpeg_build/ffmpeg"
  mark old "$ffmpeg_build/ffprobe"
  mark old "$ffmpeg_build/ffmpeg_g"
  check_run "$TREE/$label-run7.log" "old ffprobe" 0 4 4 2

  # --- step 8: warm again ---------------------------------------------------
  check_run "$TREE/$label-run8.log" "warm cache after relink" 1 4 4 2

  # --- step 9-12: malformed or duplicate SHA256SUMS must miss & rebuild -----
  local ffline
  ffline=$(grep "ffprobe-$platform" "$out/SHA256SUMS")
  printf 'invalid  ffmpeg-%s\n%s\n' "$platform" "$ffline" >"$out/SHA256SUMS"
  check_run "$TREE/$label-run9.log" "malformed sums" 0 4 5 2
  check_run "$TREE/$label-run10.log" "warm after new sums" 1 4 5 2
  cat "$out/SHA256SUMS" "$out/SHA256SUMS" >"$out/SHA256SUMS.dup"
  mv "$out/SHA256SUMS.dup" "$out/SHA256SUMS"
  check_run "$TREE/$label-run11.log" "duplicate sums" 0 4 6 2
  check_run "$TREE/$label-run12.log" "warm after duplicate rebuild" 1 4 6 2
}

# ===========================================================================
# Suite 1: build-macos.sh (macos-arm64)
# ===========================================================================
MAC_FAKE="$TREE/mac-fake-bin"
MAC_STATE="$TREE/mac-state"
MAC_DIR="$TREE/mac-repo/scripts/build-ffmpeg"
mkdir -p "$MAC_STATE" "$MAC_DIR"
cp "$MACOS_SRC" "$MAC_DIR/build-macos.sh"
cp "$VERSIONS_SRC" "$MAC_DIR/versions.env"
cp "$COMPONENTS_SRC" "$MAC_DIR/components.env"
chmod 755 "$MAC_DIR/build-macos.sh"

write_common_fakes "$MAC_FAKE"

cat >"$MAC_FAKE/shasum" <<'EOS'
#!/usr/bin/env bash
skip=
for arg in "$@"; do
  if [ -n "$skip" ]; then skip=; continue; fi
  case $arg in
    -c) [ -t 0 ] || cat >/dev/null; exit 0 ;;
    -a) skip=1 ;;
    -*) ;;
    *)
      read -r crc sz _ < <(cksum "$arg")
      printf '%08x%08x000000000000000000000000000000000000000000000000  %s\n' "$crc" "$sz" "$arg"
      ;;
  esac
done
EOS

cat >"$MAC_FAKE/nm" <<'EOS'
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

cat >"$MAC_FAKE/stat" <<'EOS'
#!/usr/bin/env bash
if [ "$1" = "-f%z" ] && [ -f "$2" ]; then
  wc -c <"$2" | tr -d '[:space:]'
  exit 0
fi
echo "fake stat: unsupported" >&2
exit 1
EOS

cat >"$MAC_FAKE/clang" <<'EOS'
#!/usr/bin/env bash
exit 0
EOS

cat >"$MAC_FAKE/uname" <<'EOS'
#!/usr/bin/env bash
case ${1:-} in
  -m) printf 'arm64\n' ;;
  -s) printf 'Darwin\n' ;;
  *) printf 'Darwin\n' ;;
esac
EOS

cat >"$MAC_FAKE/lipo" <<'EOS'
#!/usr/bin/env bash
printf 'arm64\n'
EOS

chmod 755 "$MAC_FAKE"/*
run_stamp_suite "macos" "build-macos.sh" "macos-arm64" "$MAC_FAKE" "$MAC_STATE" "$MAC_DIR"

# ===========================================================================
# Suite 2: build-linux.sh (linux-amd64)
# ===========================================================================
LIN_FAKE="$TREE/lin-fake-bin"
LIN_STATE="$TREE/lin-state"
LIN_DIR="$TREE/lin-repo/scripts/build-ffmpeg"
mkdir -p "$LIN_STATE" "$LIN_DIR"
cp "$LINUX_SRC" "$LIN_DIR/build-linux.sh"
cp "$VERSIONS_SRC" "$LIN_DIR/versions.env"
cp "$COMPONENTS_SRC" "$LIN_DIR/components.env"
chmod 755 "$LIN_DIR/build-linux.sh"

write_common_fakes "$LIN_FAKE"

cat >"$LIN_FAKE/sha256sum" <<'EOS'
#!/usr/bin/env bash
for arg in "$@"; do
  if [ "$arg" = "-c" ]; then
    [ -t 0 ] || cat >/dev/null
    exit 0
  fi
done
for arg in "$@"; do
  case $arg in
    -*) ;;
    *)
      read -r crc sz _ < <(cksum "$arg")
      printf '%08x%08x000000000000000000000000000000000000000000000000  %s\n' "$crc" "$sz" "$arg"
      ;;
  esac
done
EOS

cat >"$LIN_FAKE/nm" <<'EOS'
#!/usr/bin/env bash
[ -s "$1" ] || { echo "fake nm: empty or missing" >&2; exit 1; }
marker=$(awk 'NR==1 && ($0=="old"||$0=="new"){print;exit} /^# marker:/{sub(/^# marker:/,"");print;exit}' "$1")
sym() { printf '0000000000000000 T %s\n' "$1"; }
case $marker in
  old) sym lame_decode ;;
  new)
    sym lame_init
    sym lame_encode_buffer_interleaved
    case $(basename "$1") in
      libmp3lame.a) ;;
      *) sym ff_mp3_decoder; sym ff_mp3float_decoder ;;
    esac
    ;;
  *) echo "fake nm: no marker" >&2; exit 1 ;;
esac
EOS

cat >"$LIN_FAKE/stat" <<'EOS'
#!/usr/bin/env bash
if [ "$1" = "-c%s" ] && [ -f "$2" ]; then
  wc -c <"$2" | tr -d '[:space:]'
  exit 0
fi
echo "fake stat: unsupported" >&2
exit 1
EOS

for tool in gcc nasm; do
  cat >"$LIN_FAKE/$tool" <<'EOS'
#!/usr/bin/env bash
exit 0
EOS
done

cat >"$LIN_FAKE/nproc" <<'EOS'
#!/usr/bin/env bash
printf '4\n'
EOS

cat >"$LIN_FAKE/uname" <<'EOS'
#!/usr/bin/env bash
case ${1:-} in
  -m) printf 'x86_64\n' ;;
  -s) printf 'Linux\n' ;;
  *) printf 'Linux\n' ;;
esac
EOS

cat >"$LIN_FAKE/readelf" <<'EOS'
#!/usr/bin/env bash
case ${1:-} in
  -h) printf '  Machine:                           Advanced Micro Devices X86-64\n' ;;
  -d) printf '\nThere is no dynamic section in this file.\n' ;;
  *) echo "fake readelf: unsupported flag ${1:-}" >&2; exit 1 ;;
esac
EOS

chmod 755 "$LIN_FAKE"/*
run_stamp_suite "linux" "build-linux.sh" "linux-amd64" "$LIN_FAKE" "$LIN_STATE" "$LIN_DIR"

printf '\n'
if [ "$FAILED" -ne 0 ]; then
  printf '%d configure stamp check(s) failed\n' "$FAILED" >&2
  exit 1
fi
printf 'All configure stamp checks passed\n'
