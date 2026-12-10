# Built-in FFmpeg Release Decoupling, Zero-Fallback Runtime & MIT License Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Consolidate Reelvox onto MIT licensing, decouple audio-only LGPL 2.1+ FFmpeg/FFprobe builds for `macos-arm64`, `windows-amd64`, and `linux-amd64` (Alpine/musl static ELF) into immutable same-repo GitHub Releases consumed via `sidecars.lock` and `scripts/fetch-ffmpeg.py`, and hardcode runtime + tests to exclusively use bundled sidecars with zero external fallback.

**Architecture:** The rollout executes in three CI-green stages to avoid both stale LGPL source-offer notices and CI bootstrap deadlock: Stage 0 switches the repository, Cargo manifests, settings UI, i18n, built-in skills, and license checks to MIT; Stage 1 fixes missing pure-audio components in `components.env`, unifies three-platform sidecar builds and self-contained verification, and publishes the immutable `ffmpeg-9.0.2-r1` Release (via `--latest=false`) containing binaries, `reelvox-ffmpeg-sources.tar.gz`, `SHA256SUMS.txt`, and `sidecars.lock`; Stage 2 commits `sidecars.lock`, adds `scripts/fetch-ffmpeg.py`, hardcodes `crates/rv-media/src/binaries.rs` with zero external fallback, migrates `rv-audio`/`rv-taglib` tests off system `ffmpeg`, and switches `ci.yml`, `cache-warm.yml`, `bundle.yml`, and `licenses/check-bundle-resources.py` to locked three-platform sidecars.

**Tech Stack:** Rust (edition 2024, GPUI / `gpui-kit` 0.11.0, `cargo-deny`, `cargo-nextest`), Bash (macOS clang, Windows MSVC+MSYS2, Linux Alpine `alpine:3.21` musl static), Python 3.9+ stdlib (`urllib`, `hashlib`, `tarfile`, `zipfile`), GitHub Actions (`gh` CLI, `actionlint`).

**Spec:** [docs/superpowers/specs/2026-12-09-builtin-ffmpeg-release-and-mit-design.md](../specs/2026-12-09-builtin-ffmpeg-release-and-mit-design.md)

## Global Constraints

- Supported target platforms are strictly limited to 3 IDs (`macos-arm64`, `windows-amd64`, `linux-amd64`); all other `(OS, ARCH)` pairs must fail with `BinaryResolveError::Unsupported`.
- Style A naming applies uniformly: build scripts `build-macos.sh`, `build-windows.sh`, `build-linux.sh`, unified `verify.sh`; bundled binaries `ffmpeg-macos-arm64`/`ffprobe-macos-arm64`, `ffmpeg-windows-amd64.exe`/`ffprobe-windows-amd64.exe`, `ffmpeg-linux-amd64`/`ffprobe-linux-amd64`; Release tag `ffmpeg-<ver>-r<rev>` (published with `gh release create --latest=false`, never `--prerelease`); Release assets `reelvox-ffmpeg-{macos-arm64.tar.gz,windows-amd64.zip,linux-amd64.tar.gz,sources.tar.gz}` and `SHA256SUMS.txt`; app bundles `reelvox-macos-arm64.dmg`, `reelvox-windows-amd64.zip`, `reelvox-linux-amd64.tar.gz`.
- License policy is pure MIT (`Copyright (c) 2026 MunMunMiao`, `license = "MIT"`, `publish = false` retained, `deny.toml` removes `private = { ignore = true }`); `CC0-1.0.txt` and `PUBLIC-DOMAIN.md` are deleted; the 7 built-in `assets/skills/*/SKILL.md` files drop their `license:` line while `rv-ai` and UI retain optional `license:` support for user-imported skills.
- Sidecar builds remain strictly LGPL 2.1+ (`--disable-gpl --disable-version3 --disable-network --disable-autodetect`, LAME `mpglib` stripped on all 3 platforms, Linux built as zero-`NEEDED` static ELF on Alpine/musl).
- Production builds (`not(any(debug_assertions, test))`) resolve ONLY `<current_exe_dir>/resources/binaries/<tool>-<platform>[.exe]`, with zero `PATH`, Homebrew, `cwd`, `RV_FFMPEG_PATH`, `RV_FFPROBE_PATH`, or `RV_RESOURCES_PATH` fallback; dev/test builds additionally check `<CARGO_MANIFEST_DIR>/../../resources/binaries/` only.
- Crate tier isolation (`AGENTS.md §2`) stays intact: `rv-taglib` (Tier 0) and `rv-audio` (Tier 2) must not depend on `rv-media` (Tier 2); `#![forbid(unsafe_code)]` holds everywhere outside `crates/rv-taglib`; prefix agent cargo commands with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`.

## Review Focus

1. **External env or `PATH` hijack attempt when bundled sidecar is absent**: Setting `RV_FFMPEG_PATH`, `RV_FFPROBE_PATH`, `RV_RESOURCES_PATH`, or placing `ffmpeg` on `PATH` must never cause `resolve_ffmpeg_binary()` / `resolve_ffprobe_binary()` to return an external binary; it must fail with `BinaryResolveError::NotFound` naming the expected bundled path (pinned in Task 6).
2. **`rv-audio` PCM pipe regression (`pcm_f32le` → `f32le`)**: Because FFmpeg's configure option `--enable-muxer=pcm_f32le` prints as `f32le` at runtime, `verify.sh` must validate both the mapped muxer name and a live `-c:a pcm_f32le -f f32le pipe:1` decode producing non-empty PCM output (pinned in Task 3).
3. **Tampered archive, path traversal, or binary hash mismatch in `scripts/fetch-ffmpeg.py`**: A modified archive, a tar/zip entry containing `../` or an absolute path, or an extracted binary whose SHA-256 differs from `sidecars.lock` must abort without modifying existing files in `--dest` (pinned in Task 5).
4. **Wrong-version or wrong-platform sidecar staged into a bundle**: Staging a binary named `ffmpeg-macos-arm64` whose SHA-256 does not match `sidecars.lock` must fail `licenses/check-bundle-resources.py --stage --require-sidecars` (pinned in Task 8).
5. **Non-executable Unix sidecar or dynamically-linked Linux ELF**: On Unix, a regular file lacking execute permission must be rejected by `binaries.rs` as `NotFound` (pinned in Task 6), and any `readelf -d` `NEEDED` entry on `linux-amd64` must fail both `build-linux.sh` and `verify.sh` (pinned in Tasks 2 & 3).

---

## File Structure Map

- **Stage 0 (MIT License Consolidation)**:
  - Create: `LICENSE`
  - Delete: `CC0-1.0.txt`, `PUBLIC-DOMAIN.md`
  - Modify: `Cargo.toml`, all 24 workspace member `Cargo.toml`s, `crates/rig-sqlite-compat/Cargo.toml`, `deny.toml`, `crates/rv-ui/src/settings/{about.rs,search_index.rs,tests.rs}`, all 10 `messages/parts/settings.*.json`, all 7 `assets/skills/*/SKILL.md`, `crates/rv-ai/src/skills.rs` (unit test), `licenses/taglib/NOTICE.txt`, `scripts/build-ffmpeg/LICENSES/{SOURCE_OFFER.md,LAME-NOTICE.md}`, `scripts/bundle-macos.sh`, `.github/workflows/bundle.yml`, `licenses/check-bundle-resources.py`, `README.md`, `docs/project-decisions.md`
- **Stage 1 (3-Platform Sidecar Builder & Immutable Release `ffmpeg-9.0.2-r1`)**:
  - Rename: `scripts/build-ffmpeg/build.sh` → `scripts/build-ffmpeg/build-macos.sh`
  - Create: `scripts/build-ffmpeg/build-linux.sh`
  - Delete: `scripts/build-ffmpeg/tests/check-build.sh`, `scripts/build-ffmpeg/tests/verify-windows.sh`
  - Modify: `scripts/build-ffmpeg/{components.env,versions.env,build-windows.sh,verify.sh}`, `scripts/build-ffmpeg/LICENSES/{SOURCE_OFFER.md,LAME-NOTICE.md}`, `scripts/build-ffmpeg/tests/{test-build-scripts.sh,test-configure-stamp.sh,test-verify-negative.sh}`, `.github/workflows/ffmpeg.yml`, transitional script-name refs in `scripts/bundle-macos.sh`, `.github/workflows/bundle.yml`, `licenses/check-bundle-resources.py`
- **Stage 2 (Lockfile Fetch, Hardcoded Runtime, Test Migration & 3-Platform CI/Bundle)**:
  - Create: `scripts/build-ffmpeg/sidecars.lock`, `scripts/fetch-ffmpeg.py`, `scripts/build-ffmpeg/tests/test-fetch-ffmpeg.py`
  - Modify: `crates/rv-media/src/{binaries.rs,lib.rs}`, `crates/rv-media/src/tests/{common.rs,cue_scan.rs,perf_bench.rs,probe_binaries.rs}`, `crates/rv-audio/src/test_support.rs`, `crates/rv-audio/src/decoder/ffmpeg/tests.rs`, `crates/rv-audio/tests/perf_and_stress.rs`, `crates/rv-taglib/src/lib.rs`, `.github/actions/linux-deps/action.yml`, `.github/workflows/{ci.yml,cache-warm.yml,bundle.yml}`, `scripts/bundle-macos.sh`, `scripts/guardrails.sh`, `licenses/check-bundle-resources.py`, `AGENTS.md`, `README.md`, `docs/ci.md`, `docs/project-decisions.md`

---

## Stage 0 — Pure MIT License Consolidation

### Task 1: Switch Workspace, Manifests, UI, Skills, Notices & Bundle Gate to MIT

**Files:**
- Create: `LICENSE`
- Delete: `CC0-1.0.txt`, `PUBLIC-DOMAIN.md`
- Modify: `Cargo.toml:35-43`, all 24 workspace member `Cargo.toml` files (`xtask/Cargo.toml`, `crates/rv-*/Cargo.toml`, `crates/plugins/*/Cargo.toml`), `crates/rig-sqlite-compat/Cargo.toml:1-8`, `deny.toml:10-14`
- Modify: `crates/rv-ui/src/settings/about.rs:629-636`, `crates/rv-ui/src/settings/search_index.rs:230-245`, `crates/rv-ui/src/settings/tests.rs:1161-1189`
- Modify: `messages/parts/settings.{ar,en-US,es,fr,ja,ko,ru,zh-Hans,zh-Hant-HK,zh-Hant-TW}.json` (`settings.about.legal.own`)
- Modify: `assets/skills/{album-cleanup,artist-normalization,import-new-music,library-health-check,metadata-lookup,tag-conventions,transcode-for-device}/SKILL.md`
- Modify: `crates/rv-ai/src/skills.rs` (unit test)
- Modify: `licenses/taglib/NOTICE.txt:1-10`, `scripts/build-ffmpeg/LICENSES/{SOURCE_OFFER.md,LAME-NOTICE.md}`, `scripts/bundle-macos.sh:1-6,165-177`, `.github/workflows/bundle.yml:155-165,243-247`, `licenses/check-bundle-resources.py:27-34,73,229-330,354-358`, `README.md:120-129`, `docs/project-decisions.md:168-188`

**Interfaces:**
- Consumes: Existing `SettingsDialogView` license list (`about-licence-app`, `about-licence-text-app`), `rv_ai::skills::SkillManager` / frontmatter parser (`license: Option<String>`), `licenses/check-bundle-resources.py`.
- Produces: Canonical root `LICENSE` (MIT, `Copyright (c) 2026 MunMunMiao`); all Cargo crates licensed `"MIT"` with `cargo deny check` enforcing private crates; zero `CC0-1.0.txt`/`PUBLIC-DOMAIN.md` references anywhere in active code/bundles; `check-bundle-resources.py` forbidding `CC0-1.0.txt` and `PUBLIC-DOMAIN.md` in staged bundles.

- [ ] **Step 1: Add failing tests for MIT UI disclosure and built-in skills having no `license` field**

In `crates/rv-ui/src/settings/tests.rs` (inside `settings_keyboard_search_focus_trap_and_license_disclosure`, right before checking `about-licence-taglib`), assert `about-licence-app` displays `"Reelvox · MIT"` and expanding it paints `include_str!("../../../../LICENSE")`.
In `crates/rv-ai/src/skills.rs` (`#[cfg(test)] mod tests`), add `builtin_skills_omit_redundant_license_frontmatter` loading every `assets/skills/*/SKILL.md` and asserting `parsed.license.is_none()` (keeping the existing `license: MIT` parser test for user-imported skills).

- [ ] **Step 2: Run the new tests to verify they fail before changes**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ai --lib builtin_skills_omit_redundant_license_frontmatter
```
Expected: FAIL because the 7 built-in `SKILL.md` files still declare `license: CC0-1.0`.

- [ ] **Step 3: Create `LICENSE` (MIT), delete `CC0-1.0.txt` and `PUBLIC-DOMAIN.md`, and update Cargo/deny manifests**

- Create `LICENSE` with standard MIT License text and `Copyright (c) 2026 MunMunMiao`.
- Remove `CC0-1.0.txt` and `PUBLIC-DOMAIN.md`.
- In root `Cargo.toml` under `[workspace.package]`, add `license = "MIT"` (keep `publish = false`).
- Add `license.workspace = true` to all 24 workspace member `Cargo.toml` files (`xtask`, `crates/rv-*`, `crates/plugins/*`) and `license = "MIT"` to `crates/rig-sqlite-compat/Cargo.toml`.
- In `deny.toml` under `[licenses]`, delete `private = { ignore = true }` and update the comment to note workspace crates declare MIT and are checked by `cargo-deny`.

- [ ] **Step 4: Update Settings UI, search index, 10-locale `settings.*.json`, and 7 built-in `SKILL.md` files**

- In `crates/rv-ui/src/settings/about.rs`: change `"Reelvox · CC0 1.0"` → `"Reelvox · MIT"` and `include_str!("../../../../CC0-1.0.txt")` → `include_str!("../../../../LICENSE")`.
- In `crates/rv-ui/src/settings/search_index.rs`: replace `"CC0"` with `"MIT"`.
- In all 10 `messages/parts/settings.<locale>.json` files: update `settings.about.legal.own` to state that Reelvox's own work is licensed under the MIT License and third-party components keep their own licenses (preserving natural localization across all 10 locales, zero `{placeholder}` drift).
- Remove the `license: CC0-1.0` line from all 7 `assets/skills/*/SKILL.md` files.

- [ ] **Step 5: Update third-party notices, staging scripts, `check-bundle-resources.py`, `README.md`, and Decision #11**

- Update `licenses/taglib/NOTICE.txt`, `scripts/build-ffmpeg/LICENSES/SOURCE_OFFER.md`, and `scripts/build-ffmpeg/LICENSES/LAME-NOTICE.md` to replace all CC0 wording with MIT boundary wording.
- Update `scripts/bundle-macos.sh` and `.github/workflows/bundle.yml` (Windows & Linux jobs) to copy `LICENSE` instead of `CC0-1.0.txt PUBLIC-DOMAIN.md`.
- Update `licenses/check-bundle-resources.py`: replace `"CC0-1.0.txt"` and `"PUBLIC-DOMAIN.md"` with `"LICENSE"` in `BASE_FILES` and workflow static checks; add `"CC0-1.0.txt"` and `"PUBLIC-DOMAIN.md"` to `FORBIDDEN_STAGED_FILES`.
- Update `README.md` (`## Licensing and third-party notices`) and `docs/project-decisions.md` `#11` (recording the adoption of MIT with `publish = false` retained).

- [ ] **Step 6: Verify Stage 0 passes all license, UI, skill, and guardrail checks**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo deny check
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ai --lib builtin_skills_omit_redundant_license_frontmatter
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --lib settings_keyboard_search_focus_trap_and_license_disclosure
python3 licenses/check-bundle-resources.py
bash scripts/guardrails.sh
```
Expected: All commands exit 0; `git grep -i "CC0\|PUBLIC-DOMAIN" assets/ crates/ licenses/ messages/ scripts/ .github/ README.md` returns only `deny.toml` (`"CC0-1.0"` third-party allowlist) if any, with zero stale app CC0 references.

- [ ] **Step 7: Commit Stage 0**

```bash
git add -A
git commit -m "chore(license): switch Reelvox to MIT and remove legacy CC0 notices"
```

---

## Stage 1 — 3-Platform FFmpeg Builder, `components.env` Fix & Immutable Release `ffmpeg-9.0.2-r1`

### Task 2: Fix `components.env`, Rename/Update macOS & Windows Builders, and Add Alpine/musl `build-linux.sh`

**Files:**
- Rename: `scripts/build-ffmpeg/build.sh` → `scripts/build-ffmpeg/build-macos.sh`
- Create: `scripts/build-ffmpeg/build-linux.sh`
- Modify: `scripts/build-ffmpeg/components.env`, `scripts/build-ffmpeg/versions.env`, `scripts/build-ffmpeg/build-windows.sh`
- Modify: `scripts/build-ffmpeg/LICENSES/{SOURCE_OFFER.md,LAME-NOTICE.md}`

**Interfaces:**
- Consumes: `scripts/build-ffmpeg/versions.env` (`FFMPEG_*`, `LAME_*`, `OPUS_*`, `MACOS_MIN`, `ALPINE_IMAGE`) and `scripts/build-ffmpeg/components.env`.
- Produces:
  - `./scripts/build-ffmpeg/build-macos.sh macos-arm64` → `scripts/build-ffmpeg/out/macos-arm64/{ffmpeg-macos-arm64,ffprobe-macos-arm64,BUILD_INFO.txt,SHA256SUMS}`
  - `./scripts/build-ffmpeg/build-windows.sh windows-amd64` → `scripts/build-ffmpeg/out/windows-amd64/{ffmpeg-windows-amd64.exe,ffprobe-windows-amd64.exe,BUILD_INFO.txt,SHA256SUMS}`
  - `./scripts/build-ffmpeg/build-linux.sh linux-amd64` → `scripts/build-ffmpeg/out/linux-amd64/{ffmpeg-linux-amd64,ffprobe-linux-amd64,BUILD_INFO.txt,SHA256SUMS}` (zero-`NEEDED` static ELF verified by `readelf -d` and `nm` mpglib screen).

- [ ] **Step 1: Update `scripts/build-ffmpeg/components.env` and `scripts/build-ffmpeg/versions.env`**

- In `scripts/build-ffmpeg/components.env`, set the complete pure-audio LGPL allowlist matching `rv-audio` and `rv-media`:
  - `FFMPEG_PROTOCOLS=file,pipe`
  - `FFMPEG_DEMUXERS=aac,aiff,ape,asf,caf,dsf,iff,flac,matroska,mov,mp3,mpc,mpc8,ogg,shorten,tak,tta,w64,wav,wv`
  - `FFMPEG_DECODERS=aac,alac,ape,dsd_lsbf,dsd_lsbf_planar,dsd_msbf,dsd_msbf_planar,dst,flac,mp3,mp3float,mpc7,mpc8,opus,shorten,tak,tta,vorbis,wavpack,wmalossless,wmapro,wmav1,wmav2,wmavoice,pcm_s16le,pcm_s16be,pcm_s24le,pcm_s24be,pcm_s32le,pcm_s32be,pcm_f32le,pcm_f32be,pcm_f64le,pcm_f64be,pcm_u8,pcm_s8`
  - `FFMPEG_ENCODERS=aac,alac,flac,libmp3lame,libopus,pcm_s16le,pcm_s24le,pcm_f32le`
  - `FFMPEG_MUXERS=pcm_f32le,flac,ipod,mp3,mp4,ogg,opus,wav,null`
  - `FFMPEG_PARSERS=aac,flac,mpegaudio,opus,vorbis`
  - `FFMPEG_FILTERS=aformat,anull,aresample,volume`
- In `scripts/build-ffmpeg/versions.env`, add `ALPINE_IMAGE=alpine:3.21` (pinned Linux static build container version).

- [ ] **Step 2: Rename `build.sh` → `build-macos.sh` and migrate macOS + Windows scripts to Style A platform IDs**

- `git mv scripts/build-ffmpeg/build.sh scripts/build-ffmpeg/build-macos.sh`.
- In `build-macos.sh`: accept only `macos-arm64` (default or required `$1`, rejecting `aarch64-apple-darwin` or any other ID before `mkdir`), emit `out/macos-arm64/{ffmpeg-macos-arm64,ffprobe-macos-arm64,BUILD_INFO.txt,SHA256SUMS}`, keep `-arch arm64`, `CMAKE_OSX_ARCHITECTURES=arm64`, LAME `--disable-decoder` + `nm` mpglib screen + `CONFIG_SIGNATURE` fast-path stamp.
- In `build-windows.sh`: accept only `windows-amd64` (default `windows-amd64`), emit `out/windows-amd64/{ffmpeg-windows-amd64.exe,ffprobe-windows-amd64.exe,BUILD_INFO.txt,SHA256SUMS}`, preserve MSVC `nmake` mpglib stripping and `lib`/`dumpbin` checks.

- [ ] **Step 3: Implement `scripts/build-ffmpeg/build-linux.sh` (Alpine/musl fully static x86_64 ELF)**

Write `scripts/build-ffmpeg/build-linux.sh` (`chmod +x`) matching the structure and safety invariants of `build-macos.sh`:
- Accept only `linux-amd64` and verify `uname -s == Linux` and `uname -m == x86_64` before creating `work/` or `out/`.
- Verify upstream archive SHA-256s (and FFmpeg GPG signature when `gpg` is present) before extracting; zero network calls during compilation.
- Build LAME `3.100` with `CFLAGS="-O2 -fPIC" LIBS="-lm" ./configure --prefix="$PREFIX" --disable-shared --enable-static --disable-frontend --disable-decoder --disable-dependency-tracking`, screen `libmp3lame.a` via `ar t` (no `MPGLIB_OBJECTS`) and `nm` (unprefixed Linux ELF symbols: forbid `hip_decode*`/`InitMP3`/`decodeMP3`/`lame_decode*`, require defined `lame_encode_buffer_interleaved`), and write `$PREFIX/lib/pkgconfig/mp3lame.pc` with `Libs: -L${libdir} -lmp3lame -lm`.
- Build Opus `1.6.1` statically (`-DCMAKE_POSITION_INDEPENDENT_CODE=ON -DBUILD_SHARED_LIBS=OFF -DOPUS_BUILD_TESTING=OFF -DOPUS_BUILD_PROGRAMS=OFF`).
- Configure FFmpeg `9.0.2` with `--target-os=linux --arch=x86_64 --disable-everything --disable-autodetect --disable-network --disable-doc --disable-ffplay --enable-small --disable-gpl --disable-version3 --enable-libmp3lame --enable-libopus`, all `components.env` lists, `--pkg-config-flags=--static`, `--extra-cflags="-I$PREFIX/include -O2"`, `--extra-ldflags="-L$PREFIX/lib -static"`, and track `CONFIG_SIGNATURE` in `$FFMPEG_BUILD_DIR/.configure-args` + `LAME_STAMP`.
- Post-link verification before installing to `out/linux-amd64/{ffmpeg-linux-amd64,ffprobe-linux-amd64}`:
  - `nm` screen on both binaries (no `mpglib` decode symbols; defined `lame_encode_buffer_interleaved`, `ff_mp3_decoder`, `ff_mp3float_decoder`);
  - `readelf -d "$bin"` asserts **zero** `NEEDED` entries (fails immediately if dynamically linked);
  - `strip` and write `BUILD_INFO.txt` + `SHA256SUMS`.

- [ ] **Step 4: Update `scripts/build-ffmpeg/LICENSES/{SOURCE_OFFER.md,LAME-NOTICE.md}` for 3 platforms & Style A script names**

- Update `SOURCE_OFFER.md` to list `build-macos.sh` (`macos-arm64`), `build-windows.sh` (`windows-amd64`), and `build-linux.sh` (`linux-amd64`), remove the "Linux packages use system ffmpeg" clause, and document `reelvox-ffmpeg-sources.tar.gz` hosted on the same GitHub Release as the sidecars.
- Update `LAME-NOTICE.md` to add the `Linux (x86_64 musl static)` section documenting `--disable-decoder` + `ar`/`nm` verification alongside macOS and Windows.

- [ ] **Step 5: Syntax-check all 3 build scripts**

Run:
```bash
bash -n scripts/build-ffmpeg/build-macos.sh
bash -n scripts/build-ffmpeg/build-windows.sh
bash -n scripts/build-ffmpeg/build-linux.sh
```
Expected: All exit 0 with no syntax errors.

- [ ] **Step 6: Commit Task 2**

```bash
git add scripts/build-ffmpeg/
git commit -m "build(ffmpeg): align components.env, rename macOS/Windows scripts to Style A, and add static Linux builder"
```

---

### Task 3: Unify Self-Contained `verify.sh`, Update Script Tests & Align Stage-1 Transitional Checks

**Files:**
- Modify: `scripts/build-ffmpeg/verify.sh`
- Delete: `scripts/build-ffmpeg/tests/check-build.sh`, `scripts/build-ffmpeg/tests/verify-windows.sh`
- Modify: `scripts/build-ffmpeg/tests/{test-build-scripts.sh,test-configure-stamp.sh,test-verify-negative.sh}`
- Modify (Stage-1 script-name alignment): `scripts/bundle-macos.sh:169-176`, `.github/workflows/bundle.yml:158-163`, `licenses/check-bundle-resources.py:35-47,233-239,287-293`

**Interfaces:**
- Consumes: `scripts/build-ffmpeg/{versions.env,components.env}`, built sidecars in `scripts/build-ffmpeg/out/<platform>/`.
- Produces:
  - `./scripts/build-ffmpeg/verify.sh <macos-arm64|windows-amd64|linux-amd64>` — single zero-system-FFmpeg verifier covering policy flags, `-L` LGPL 2.1 banner, full `components.env` parity (including `pcm_f32le` → `f32le` muxer map), platform binary/linkage audit (`otool -L` / `dumpbin` / `readelf -d` zero `NEEDED`), `SHA256SUMS` + `BUILD_INFO.txt`, self-contained WAV synthesis + 8 transcode presets + ffprobe + decode roundtrip, **`-c:a pcm_f32le -f f32le pipe:1` streaming check**, and optional `taglib/tests/data/` decode smoke test.
  - Updated structural & negative tests: `test-build-scripts.sh`, `test-configure-stamp.sh`, `test-verify-negative.sh`.

- [ ] **Step 1: Rewrite `scripts/build-ffmpeg/verify.sh` as the unified 3-platform self-contained verifier**

Merge the checks from old `verify.sh`, `tests/check-build.sh`, and `tests/verify-windows.sh` into `scripts/build-ffmpeg/verify.sh`:
- Accept `<platform>` ∈ `{macos-arm64, windows-amd64, linux-amd64}` (exit 2 on anything else; validate host OS/arch before creating `work/verify-<platform>`).
- Resolve `FF` / `FP` under `out/<platform>/ffmpeg-<platform>[.exe]` and `ffprobe-<platform>[.exe]`.
- Run shared checks (stripping `\r` for Windows compatibility):
  1. `-version` flags (`--disable-everything`, `--disable-autodetect`, `--disable-network`, `--disable-doc`, `--disable-ffplay`, `--enable-small`, `--disable-gpl`, `--disable-version3`, `--enable-libmp3lame`, `--enable-libopus`, `--pkg-config-flags=--static`; forbid `--enable-gpl`, `--enable-nonfree`, `--enable-version3`) and `-L` LGPL 2.1 banner.
  2. Component parity against `components.env` across protocol/demuxer/decoder/encoder/muxer/parser/filter, explicitly mapping muxer configure name `pcm_f32le` → runtime name `f32le`, asserting protocol set is strictly `{file, pipe}`, zero GPL-only encoders (`libx264`, `libx265`, `libxvid`), and no `ffplay` sibling.
  3. Platform linkage & arch audit:
     - `macos-arm64`: `lipo -archs` == `arm64`, `"$OTOOL" -L` allows only `/usr/lib/*` and `/System/Library/*` (preserve `OTOOL` override for negative testing).
     - `windows-amd64`: `dumpbin /headers` x64 PE, `dumpbin /dependents` allows only Windows system & MSVC CRT DLLs.
     - `linux-amd64`: `"$READELF" -h` x86-64 ELF, `"$READELF" -d` has **zero** `NEEDED` shared library lines (allow `READELF` override for negative testing).
  4. `SHA256SUMS` and `BUILD_INFO.txt` verification (skipped only when `--skip-metadata` is explicitly passed or always required when generated by `build-*.sh`; test harness generates valid metadata or passes `--skip-metadata`? Better: `test-verify-negative.sh` generates real `SHA256SUMS` + `BUILD_INFO.txt` so `verify.sh` NEVER needs an escape hatch!).
  5. Self-contained Python 3 / `gawk` 16-bit & 24-bit PCM WAV generator (zero system `ffmpeg`) driving:
     - All 8 presets (`mp3 320k`, `mp3 V0`, `aac 256k m4a`, `alac m4a`, `flac -8`, `opus 160k`, `wav 16-bit`, `wav 24-bit`) with `ffprobe` codec check + `ffmpeg -f null -` decode roundtrip.
     - **Review Focus #2 check**: `"$FF" -hide_banner -nostdin -v error -i "$VWORK/source16.wav" -ar 48000 -ac 2 -c:a pcm_f32le -f f32le pipe:1 >"$VWORK/pcm.f32le"` asserting exit 0 and byte size > 0 and divisible by 8 (stereo f32 frames).
     - Optional `taglib/tests/data/` decode/probe smoke checks when `$REPO_ROOT/taglib/tests/data` is present (`empty10ms.dsf`, `2sec-silence.shn`, `dsd_stereo.wv`, `click.mpc`, `real_example.wma`, `tagged.tta`, `empty.aiff`, `empty1s.aac`, `empty.ogg`).
- Delete `scripts/build-ffmpeg/tests/check-build.sh` and `scripts/build-ffmpeg/tests/verify-windows.sh`.

- [ ] **Step 2: Update `test-build-scripts.sh`, `test-configure-stamp.sh`, and `test-verify-negative.sh`**

- `test-build-scripts.sh`: update script paths to `build-macos.sh`, `build-windows.sh`, `build-linux.sh`, `verify.sh`; keep all macOS & Windows structural assertions; add structural assertions for `build-linux.sh` (Alpine/musl `-static`, `-fPIC`, `-lm`, `--disable-decoder`, `nm` mpglib screen, `readelf -d` zero `NEEDED`, `CONFIG_SIGNATURE` fast path, `uname -m` before `mkdir`), `components.env` (`pcm_f32le` in both `FFMPEG_ENCODERS` and `FFMPEG_MUXERS`, `caf` in `FFMPEG_DEMUXERS`), and `verify.sh` (`f32le` pipe check and `pcm_f32le -> f32le` mapping).
- `test-configure-stamp.sh`: update to exercise `build-macos.sh macos-arm64` (and `build-linux.sh linux-amd64` stamp invariants where host permits or via mock `uname`).
- `test-verify-negative.sh`: update to `macos-arm64` / `linux-amd64`, symlink `versions.env` & `components.env` plus write valid `SHA256SUMS` & `BUILD_INFO.txt` in `new_case`, and add negative cases for missing `pcm_f32le` pipe muxer failure and Linux `readelf -d` reporting a `NEEDED` `.so` library (Review Focus #2 & #5).

- [ ] **Step 3: Update transitional script-name references in `bundle-macos.sh`, `bundle.yml`, and `check-bundle-resources.py`**

Replace `scripts/build-ffmpeg/build.sh` with `scripts/build-ffmpeg/build-macos.sh` and add `scripts/build-ffmpeg/build-linux.sh` in `scripts/bundle-macos.sh`, `.github/workflows/bundle.yml`, and `licenses/check-bundle-resources.py` so `ci.yml` stays green when Stage 1 merges before Stage 2.

- [ ] **Step 4: Run script tests, bundle-resource check, and guardrails**

Run:
```bash
bash scripts/build-ffmpeg/tests/test-build-scripts.sh
bash scripts/build-ffmpeg/tests/test-configure-stamp.sh
python3 licenses/check-bundle-resources.py
bash scripts/guardrails.sh
```
Expected: All exit 0.

- [ ] **Step 5: Commit Task 3**

```bash
git add scripts/build-ffmpeg/ scripts/bundle-macos.sh .github/workflows/bundle.yml licenses/check-bundle-resources.py
git commit -m "build(ffmpeg): unify self-contained 3-platform verify.sh and update script regression tests"
```

---

### Task 4: Update `.github/workflows/ffmpeg.yml` for 3-Platform Builds & Immutable Release Publish

**Files:**
- Modify: `.github/workflows/ffmpeg.yml`

**Interfaces:**
- Consumes: `scripts/build-ffmpeg/{build-macos.sh,build-windows.sh,build-linux.sh,verify.sh,versions.env,components.env,LICENSES/}`, `scripts/build-ffmpeg/tests/test-verify-negative.sh`.
- Produces:
  - Per-PR / push verification across `macos-arm64`, `windows-amd64`, and `linux-amd64` (`permissions: contents: read`, zero publishing).
  - Manual `workflow_dispatch` with `release_tag` (e.g., `ffmpeg-9.0.2-r1`) on `main` publishing an immutable non-prerelease GitHub Release (`--latest=false`) containing:
    - `reelvox-ffmpeg-macos-arm64.tar.gz`
    - `reelvox-ffmpeg-windows-amd64.zip`
    - `reelvox-ffmpeg-linux-amd64.tar.gz`
    - `reelvox-ffmpeg-sources.tar.gz`
    - `SHA256SUMS.txt`
    - `sidecars.lock` (attached + printed in `$GITHUB_STEP_SUMMARY`).

- [ ] **Step 1: Rewrite `.github/workflows/ffmpeg.yml` with 3 build jobs and gated `publish` job**

- Remove `workflow_call` (no longer called from `bundle.yml` after Stage 2; temporarily keep `workflow_call` ONLY if Stage 1 merges before Stage 2 changes `bundle.yml` — check: `bundle.yml` only runs on manual `workflow_dispatch`, and `actionlint` validates `bundle.yml`'s `uses: ./.github/workflows/ffmpeg.yml`! Keep `workflow_call` in Stage 1 until Task 8 removes `needs: sidecars` from `bundle.yml` so `actionlint` stays 100% green across Stage 1!).
- Add `workflow_dispatch.inputs.release_tag` (`type: string`, `required: false`, `default: ''`).
- Update `macos` job (`macos-arm64`): remove `brew install ffmpeg`; keep only `pkg-config` + `cmake` if missing; run `scripts/build-ffmpeg/build-macos.sh macos-arm64`, `scripts/build-ffmpeg/verify.sh macos-arm64`, and `scripts/build-ffmpeg/tests/test-verify-negative.sh`; upload artifact `ffmpeg-macos-arm64` from `scripts/build-ffmpeg/out/macos-arm64/`.
- Update `windows` job (`windows-amd64`): run `./scripts/build-ffmpeg/build-windows.sh windows-amd64` and `./scripts/build-ffmpeg/verify.sh windows-amd64`; upload artifact `ffmpeg-windows-amd64` from `scripts/build-ffmpeg/out/windows-amd64/`.
- Add `linux` job (`linux-amd64`): `runs-on: ubuntu-latest`, `container: alpine:3.21`, install Alpine build packages (`bash build-base cmake pkgconf nasm curl tar xz gzip sed gawk coreutils binutils file python3 gnupg ca-certificates`), cache `scripts/build-ffmpeg/work` only, assert `scripts/build-ffmpeg/out` does not exist, run `scripts/build-ffmpeg/build-linux.sh linux-amd64` and `scripts/build-ffmpeg/verify.sh linux-amd64`, upload artifact `ffmpeg-linux-amd64` from `scripts/build-ffmpeg/out/linux-amd64/`.
- Add `publish` job (`needs: [macos, windows, linux]`, `if: github.event_name == 'workflow_dispatch' && inputs.release_tag != ''`, `runs-on: ubuntu-latest`, `permissions: contents: write`):
  1. Enforce `github.ref == 'refs/heads/main'` and `inputs.release_tag` matches `^ffmpeg-[0-9]+\.[0-9]+(\.[0-9]+)?-r[0-9]+$`.
  2. Enforce immutability: fail if `gh release view "$RELEASE_TAG"` succeeds.
  3. Download the 3 platform artifacts and archive `reelvox-ffmpeg-macos-arm64.tar.gz`, `reelvox-ffmpeg-windows-amd64.zip`, and `reelvox-ffmpeg-linux-amd64.tar.gz` (each containing root-level `ffmpeg-<platform>[.exe]`, `ffprobe-<platform>[.exe]`, `BUILD_INFO.txt`, `SHA256SUMS`).
  4. Download `versions.env`'s FFmpeg, LAME, and Opus tarballs, verify their SHA-256s (and FFmpeg GPG signature), and package them alongside `scripts/build-ffmpeg/{build-macos.sh,build-windows.sh,build-linux.sh,versions.env,components.env,LICENSES/}` into `reelvox-ffmpeg-sources.tar.gz`.
  5. Generate `SHA256SUMS.txt` and `sidecars.lock` (matching spec §7.1 JSON schema) via a Python 3 snippet, print `sidecars.lock` to `$GITHUB_STEP_SUMMARY`, and run `gh release create "$RELEASE_TAG" --latest=false --title "FFmpeg audio sidecars ($RELEASE_TAG)" --notes-file release-notes.md ...`.

- [ ] **Step 2: Validate workflow syntax with `actionlint` and guardrails**

Run:
```bash
actionlint
bash scripts/guardrails.sh
```
Expected: Exit 0 with zero `actionlint` or shellcheck warnings.

- [ ] **Step 3: Commit Task 4 and execute Stage-1 Release Gate**

```bash
git add .github/workflows/ffmpeg.yml
git commit -m "ci(ffmpeg): add Alpine musl Linux sidecar build and immutable release publish job"
```
**Stage-1 Manual Release Gate (before merging Stage 2):**
1. Push Stage 0 + Stage 1 to `main` (and verify `ci.yml` is green).
2. Trigger `.github/workflows/ffmpeg.yml` via `workflow_dispatch` on `main` with `release_tag: ffmpeg-9.0.2-r1`.
3. Confirm `macos`, `windows`, `linux`, and `publish` all succeed, and download the generated `sidecars.lock` from the `ffmpeg-9.0.2-r1` Release (or job summary) for Task 5.

---

## Stage 2 — Lockfile Fetch, Hardcoded Runtime, Test Migration & 3-Platform CI/Bundle

### Task 5: Commit `sidecars.lock` and Implement Cross-Platform `scripts/fetch-ffmpeg.py` with Unit Tests

**Files:**
- Create: `scripts/build-ffmpeg/sidecars.lock`
- Create: `scripts/fetch-ffmpeg.py`
- Create: `scripts/build-ffmpeg/tests/test-fetch-ffmpeg.py`

**Interfaces:**
- Consumes: `scripts/build-ffmpeg/sidecars.lock` (JSON schema v1 from spec §7.1).
- Produces:
  - `python3 scripts/fetch-ffmpeg.py [--platform <id>] [--dest <dir>] [--lock <path>] [--check] [--from-dir <dir>]`
  - Installs verified `ffmpeg-<platform>[.exe]` and `ffprobe-<platform>[.exe]` into `--dest` (default `resources/binaries`).

- [ ] **Step 1: Write failing unit tests in `scripts/build-ffmpeg/tests/test-fetch-ffmpeg.py`**

Using Python's `unittest` + local `http.server` / fixture archives in a tempdir, write tests asserting:
1. `test_offline_fast_path_skips_network_when_hashes_match`: pre-populated `--dest` matching lock hashes exits 0 even with an unreachable `--base-url` / no network.
2. `test_downloads_and_verifies_tar_gz_and_zip_archives`: fetches mock `macos-arm64` `.tar.gz`, `linux-amd64` `.tar.gz`, and `windows-amd64` `.zip`, verifies binary contents and Unix `0o755` mode.
3. `test_rejects_tampered_archive_sha256_without_touching_dest` (Review Focus #3): corrupted archive fails non-zero and preserves existing files in `--dest`.
4. `test_rejects_tar_and_zip_path_traversal` (Review Focus #3): archives containing `../evil` or `/tmp/evil` fail non-zero and write nothing outside temp dir.
5. `test_rejects_tampered_extracted_binary_sha256` (Review Focus #3): archive matching archive SHA-256 whose inner `ffmpeg-*` mismatches binary SHA-256 fails non-zero and leaves `--dest` untouched.
6. `test_check_mode_reports_ok_and_mismatch`: `--check` exits 0 on valid binaries, non-zero on missing or modified binaries.
7. `test_from_dir_installs_local_binaries_and_enforces_mode`: `--from-dir` copies `ffmpeg-*`/`ffprobe-*` into `--dest` with `0o755` on Unix.
8. `test_rejects_unsupported_platform`: `--platform macos-x64` exits non-zero.

- [ ] **Step 2: Run the test suite to verify it fails**

Run:
```bash
python3 -m unittest scripts/build-ffmpeg/tests/test-fetch-ffmpeg.py -v
```
Expected: FAIL (`ModuleNotFoundError` / missing `scripts/fetch-ffmpeg.py`).

- [ ] **Step 3: Commit populated `scripts/build-ffmpeg/sidecars.lock` and implement `scripts/fetch-ffmpeg.py`**

- Write `scripts/build-ffmpeg/sidecars.lock` with the exact hashes produced by `ffmpeg-9.0.2-r1` (Step 3 of Task 4).
- Implement `scripts/fetch-ffmpeg.py` (Python 3.9+ stdlib only, `chmod +x`):
  - Host auto-detection mapping strictly `("darwin", "arm64"|"aarch64") -> "macos-arm64"`, `("windows", "amd64"|"x86_64") -> "windows-amd64"`, `("linux", "x86_64"|"amd64") -> "linux-amd64"`; all others fail clearly.
  - Idempotent fast path checking SHA-256 of both binaries in `--dest` (plus executable bit on Unix) before attempting any network call.
  - Download strategy supporting:
    1. `--base-url` (for tests / mirrors),
    2. `GITHUB_TOKEN` / `GH_TOKEN` Bearer auth via GitHub Releases API (`GET /repos/<repo>/releases/tags/<tag>` → asset download with `Accept: application/octet-stream`),
    3. Direct HTTPS `https://github.com/<repo>/releases/download/<tag>/<asset>`,
    4. Local `gh release download` fallback when unauthenticated HTTPS returns 401/404 and `gh` is on `PATH`.
  - Archive SHA-256 verification before extraction; strict member-name check (only exact whitelisted binary names, rejecting any `/` or `\` traversal or symlinks); extracted binary SHA-256 verification; Unix `0o755`; atomic `os.replace` into `--dest`.

- [ ] **Step 4: Run `test-fetch-ffmpeg.py` and fetch live sidecars into `resources/binaries/`**

Run:
```bash
python3 -m unittest scripts/build-ffmpeg/tests/test-fetch-ffmpeg.py -v
python3 scripts/fetch-ffmpeg.py
python3 scripts/fetch-ffmpeg.py --check
```
Expected: All 8 unit tests PASS; `resources/binaries/ffmpeg-<host>[.exe]` and `ffprobe-<host>[.exe]` are installed and verified against `sidecars.lock`.

- [ ] **Step 5: Commit Task 5**

```bash
git add scripts/build-ffmpeg/sidecars.lock scripts/fetch-ffmpeg.py scripts/build-ffmpeg/tests/test-fetch-ffmpeg.py
git commit -m "build(ffmpeg): add sidecars.lock and verified cross-platform fetch-ffmpeg.py"
```

---

### Task 6: Hardcode Zero-External Binary Resolution in `crates/rv-media`

**Files:**
- Modify: `crates/rv-media/src/binaries.rs`
- Modify: `crates/rv-media/src/lib.rs:25-35`
- Modify: `crates/rv-media/src/tests/{common.rs,cue_scan.rs,perf_bench.rs,probe_binaries.rs}`

**Interfaces:**
- Consumes: Bundled sidecars at `<exe_dir>/resources/binaries/<tool>-<platform>[.exe]` (and in `debug_assertions`/`test`, `<CARGO_MANIFEST_DIR>/../../resources/binaries/<tool>-<platform>[.exe]`).
- Produces (exported from `rv_media` and `rv_media::binaries`):
  - `pub fn resolve_binary_platform(platform: &str, arch: &str) -> Result<&'static str, BinaryResolveError>` (replaces `resolve_binary_triple`)
  - `pub fn resolve_binary_filename(tool: BundledMediaTool, platform_id: &str) -> String`
  - `pub fn resolve_ffmpeg_binary() -> Result<PathBuf, BinaryResolveError>`
  - `pub fn resolve_ffprobe_binary() -> Result<PathBuf, BinaryResolveError>`
  - `pub fn probe_binary_version(tool: BundledMediaTool) -> Option<String>`
  - `pub fn probe_ffmpeg_audio_encoders(ffmpeg_path: Option<&Path>) -> Option<Arc<HashSet<String>>>`
  - `pub fn ffmpeg_supports_audio_encoder(ffmpeg_path: Option<&Path>, encoder: &str) -> bool`
  - `pub fn get_tool_versions() -> ToolVersions`
  - `#[cfg(test)] pub(crate) fn with_test_binary_override<T>(tool: BundledMediaTool, path: Option<&Path>, body: impl FnOnce() -> T) -> T` (internal test seam, zero env vars).

- [ ] **Step 1: Write failing unit tests in `crates/rv-media/src/tests/probe_binaries.rs` and `crates/rv-media/src/binaries.rs`**

Update/add tests asserting:
1. `supported_platforms_and_filenames_are_strictly_three`: `("macos", "aarch64") -> "macos-arm64"`, `("windows", "x86_64") -> "windows-amd64"`, `("linux", "x86_64") -> "linux-amd64"`; `("macos", "x86_64")`, `("windows", "aarch64")`, `("linux", "aarch64")`, `("freebsd", "x86_64")` all return `Err(BinaryResolveError::Unsupported(_))`; filenames are `ffmpeg-macos-arm64`, `ffprobe-windows-amd64.exe`, `ffmpeg-linux-amd64`.
2. `never_falls_back_to_env_vars_or_system_path` (Review Focus #1): resolving inside an empty fake `exe_dir` (with workspace fallback disabled via internal resolver helper `resolve_in_dirs`) returns `Err(BinaryResolveError::NotFound(_))` even when `RV_FFMPEG_PATH`, `RV_FFPROBE_PATH`, `RV_RESOURCES_PATH`, and `PATH` point to valid executables.
3. `rejects_non_executable_bundled_binary_on_unix` (Review Focus #5): a bundled file with mode `0o644` returns `Err(BinaryResolveError::NotFound(_))`, and flipping mode to `0o755` returns `Ok(path)`.
4. `resolve_ffmpeg_and_ffprobe_find_workspace_sidecars`: `resolve_ffmpeg_binary()` and `resolve_ffprobe_binary()` resolve to `<repo>/resources/binaries/{ffmpeg,ffprobe}-<platform>[.exe]`.

- [ ] **Step 2: Run `rv-media` binary tests to verify they fail**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-media binaries
```
Expected: FAIL (compile error / assertion failure against old triple + fallback implementation).

- [ ] **Step 3: Refactor `crates/rv-media/src/binaries.rs` and `crates/rv-media/src/lib.rs`**

- Replace `resolve_binary_triple` with `resolve_binary_platform(platform: &str, arch: &str)` accepting strictly the 3 supported `(os, arch)` pairs.
- Simplify `resolve_binary_filename(tool, platform_id)` so `"windows-amd64"` appends `".exe"` and the others append `""`.
- Delete `BinaryResolveOptions`, `allow_path_fallback`, `search_path`, `homebrew_fallback`, `cwd` lookup, `RV_FFMPEG_PATH`, `RV_FFPROBE_PATH`, `RV_RESOURCES_PATH`, and `resolve_bundled_binary` from the public API (update `crates/rv-media/src/lib.rs` re-exports accordingly).
- Implement hardcoded candidate list:
  - Production (`#[cfg(not(any(debug_assertions, test)))]`): strictly `[<current_exe_dir>/resources/binaries/<filename>]`.
  - Dev/test (`#[cfg(any(debug_assertions, test))]`): `[<current_exe_dir>/resources/binaries/<filename>, <CARGO_MANIFEST_DIR>/../../resources/binaries/<filename>]`, with `NotFound` message mentioning `python3 scripts/fetch-ffmpeg.py`.
- Require `is_executable(&candidate)` on all candidates (not just `is_file()`).
- Replace `with_env_override` with `#[cfg(test)] pub(crate) fn with_test_binary_override` (thread-local `Option<PathBuf>` per `BundledMediaTool`) and update tests in `binaries.rs`, `cue_scan.rs`, `perf_bench.rs`, `probe_binaries.rs`, and `common.rs` to use it.

- [ ] **Step 4: Run all `rv-media` tests and Clippy**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-media
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-media --all-targets -- -D warnings
```
Expected: All `rv-media` tests PASS strictly against fetched `resources/binaries/` with zero warnings.

- [ ] **Step 5: Commit Task 6**

```bash
git add crates/rv-media/
git commit -m "refactor(rv-media): hardcode bundled sidecar resolution with zero external fallback"
```

---

### Task 7: Migrate `rv-audio` and `rv-taglib` Tests off System `ffmpeg` and `-f lavfi`

**Files:**
- Modify: `crates/rv-audio/src/test_support.rs`
- Modify: `crates/rv-audio/tests/perf_and_stress.rs:10-40`
- Modify: `crates/rv-audio/src/decoder/ffmpeg/tests.rs:605-655`
- Modify: `crates/rv-taglib/src/lib.rs:1043-1075` and the 8 `-f lavfi` call sites (`1111-1125`, `1260-1275`, `1353-1361`, `1445-1456`, `1609-1616`, `1738-1750`, `1830-1842`, `1969-1980`)

**Interfaces:**
- Consumes: Workspace sidecar at `<CARGO_MANIFEST_DIR>/../../resources/binaries/ffmpeg-<platform>[.exe]` (same Style A naming as Task 6, without adding any cross-crate dependency on `rv-media`).
- Produces: Zero `RV_FFMPEG_PATH`, `PATH`, Homebrew, or `-f lavfi` usage across `rv-audio` and `rv-taglib` test suites.

- [ ] **Step 1: Replace `rv-audio` test FFmpeg lookup and eliminate system-`ffmpeg` raw `.aac` generation**

- In `crates/rv-audio/src/test_support.rs` and `crates/rv-audio/tests/perf_and_stress.rs`: delete `RV_FFMPEG_PATH`, `PATH`, Homebrew, and `path_ffmpeg()`; resolve strictly `<CARGO_MANIFEST_DIR>/../../resources/binaries/ffmpeg-<platform>[.exe]` (panicking with a hint to run `python3 scripts/fetch-ffmpeg.py` if missing).
- In `crates/rv-audio/src/decoder/ffmpeg/tests.rs` (`ffmpeg_opened_inputs_match_path_seeks_for_audio_formats_and_cue_windows`): replace the `if extension == "aac"` branch that called `path_ffmpeg()` with a pure-Rust helper that encodes `wav` → temporary `m4a` using the bundled sidecar (`-c:a aac`) and wraps each AAC raw packet from the MP4 `mdat`/`stsz`/`esds` boxes with its 7-byte ADTS header to produce `audio.aac` (or an equivalent self-contained 12s ADTS AAC generator), then runs the exact existing CUE slice + seek assertions against the bundled sidecar.

- [ ] **Step 2: Replace `rv-taglib` test FFmpeg lookup and all 8 `-f lavfi` calls**

- In `crates/rv-taglib/src/lib.rs`: replace `find_ffmpeg` (env/PATH/Homebrew lookup) with a hardcoded lookup of `<CARGO_MANIFEST_DIR>/../../resources/binaries/ffmpeg-<platform>[.exe]` (panicking with `python3 scripts/fetch-ffmpeg.py` guidance when missing).
- Add a small pure-Rust `write_pcm_wav(path: &Path, sample_rate: u32, duration_secs: f32)` test helper in `crates/rv-taglib/src/lib.rs` (440 Hz stereo 16-bit PCM WAV) and replace all 8 `-f lavfi -i sine=...` invocations so every generated `mp3` / `flac` / `m4a` / `opus` fixture transcodes from that WAV using the bundled sidecar.

- [ ] **Step 3: Run `rv-audio` and `rv-taglib` tests with `PATH=""` and unset `RV_FFMPEG_PATH` to prove zero external dependency**

Run:
```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 env -u RV_FFMPEG_PATH -u RV_FFPROBE_PATH cargo test -p rv-audio
CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 env -u RV_FFMPEG_PATH -u RV_FFPROBE_PATH cargo test -p rv-taglib
```
Expected: All tests in both crates PASS using strictly `resources/binaries/ffmpeg-<platform>[.exe]`.

- [ ] **Step 4: Commit Task 7**

```bash
git add crates/rv-audio/ crates/rv-taglib/
git commit -m "test(audio,taglib): use bundled FFmpeg sidecar and pure-Rust WAV/ADTS fixtures"
```

---

### Task 8: Switch CI, Cache-Warm, 3-Platform Bundles, Bundle Gate & Documentation

**Files:**
- Modify: `.github/actions/linux-deps/action.yml`
- Modify: `.github/workflows/ci.yml`
- Modify: `.github/workflows/cache-warm.yml`
- Modify: `.github/workflows/bundle.yml`
- Modify: `.github/workflows/ffmpeg.yml` (remove now-unused `workflow_call` trigger)
- Modify: `scripts/bundle-macos.sh`
- Modify: `scripts/guardrails.sh`
- Modify: `licenses/check-bundle-resources.py`
- Modify: `AGENTS.md`, `README.md`, `docs/ci.md`, `docs/project-decisions.md` (`#7`)

**Interfaces:**
- Consumes: `scripts/build-ffmpeg/sidecars.lock`, `scripts/fetch-ffmpeg.py`, `scripts/build-ffmpeg/tests/test-fetch-ffmpeg.py`.
- Produces:
  - Zero `brew/apt/choco install ffmpeg` and zero `RV_FFMPEG_PATH`/`RV_FFPROBE_PATH` across all workflows.
  - All 3 platforms in `bundle.yml` (`macos-arm64`, `windows-amd64`, `linux-amd64`) fetch from `sidecars.lock`, bundle sidecars + LGPL source-offer materials, and pass `licenses/check-bundle-resources.py --stage ... --require-sidecars` with SHA-256 lock verification.

- [ ] **Step 1: Add failing test / check for `check-bundle-resources.py` SHA-256 lock enforcement (Review Focus #4)**

Update `licenses/check-bundle-resources.py`:
- Add `"scripts/build-ffmpeg/sidecars.lock"` to `FFMPEG_FILES`.
- Update `SIDECARS_BY_PLATFORM` for all 3 platforms:
  - `"macos"`: `("binaries/ffmpeg-macos-arm64", "binaries/ffprobe-macos-arm64")`
  - `"windows"`: `("resources/binaries/ffmpeg-windows-amd64.exe", "resources/binaries/ffprobe-windows-amd64.exe")`
  - `"linux"`: `("resources/binaries/ffmpeg-linux-amd64", "resources/binaries/ffprobe-linux-amd64")`
- Remove the old Linux "must omit `scripts/build-ffmpeg/` and FFmpeg sidecars" rule; enforce identical sidecar + `FFMPEG_FILES` + `--require-sidecars` staging across `macos`, `windows`, and `linux` (checking execute bit on both `macos` and `linux`).
- In `check_repo_integrity`: verify `sidecars.lock` `versions.{ffmpeg,lame,opus}` match `versions.env`.
- In `check_packaging_definitions`: verify `bundle.yml` does NOT reference `ffmpeg.yml` and calls `fetch-ffmpeg.py` on all 3 jobs.
- In `check_staged_directory(..., require_sidecars=True)`: compute SHA-256 of each staged sidecar binary and fail if it does not match `sidecars.lock` (Review Focus #4).
- Add a test case in `scripts/build-ffmpeg/tests/test-fetch-ffmpeg.py` (or a small unittest) verifying `check-bundle-resources.py --stage <tmp> --platform macos --require-sidecars` rejects a binary whose bytes differ from `sidecars.lock`.

- [ ] **Step 2: Update `.github/actions/linux-deps/action.yml`, `ci.yml`, and `cache-warm.yml`**

- `.github/actions/linux-deps/action.yml`: remove `ffmpeg` from `packages` array and delete `RV_FFMPEG_PATH` / `RV_FFPROBE_PATH` exports.
- `.github/workflows/ci.yml`:
  - Remove `brew install ffmpeg`, `choco install ffmpeg`, and all `RV_FFMPEG_PATH` / `RV_FFPROBE_PATH` exports from `lint`, `test`, and `release-build`.
  - In `checks`: add `python3 -m unittest scripts/build-ffmpeg/tests/test-fetch-ffmpeg.py -v` alongside the FFmpeg script checks.
  - In `test` (and `lint` / `release-build` only if any compile-time step touches sidecars — `test` definitely needs them): restore/save `resources/binaries` via `actions/cache@55cc8345863c7cc4c66a329aec7e433d2d1c52a9` with key `sidecars-${{ runner.os }}-${{ runner.arch }}-${{ hashFiles('scripts/build-ffmpeg/sidecars.lock') }}` (trailing hex hash compatible with `cache-warm.yml`'s `prune` job!), then run `python3 scripts/fetch-ffmpeg.py` with `GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}`.
- `.github/workflows/cache-warm.yml`: remove `brew/choco install ffmpeg` and `RV_FFMPEG_PATH`/`RV_FFPROBE_PATH` exports; optionally warm the `sidecars-...` cache with `fetch-ffmpeg.py`.

- [ ] **Step 3: Update `.github/workflows/bundle.yml`, `.github/workflows/ffmpeg.yml`, `scripts/bundle-macos.sh`, and `scripts/guardrails.sh`**

- `.github/workflows/ffmpeg.yml`: remove unused `workflow_call` trigger.
- `.github/workflows/bundle.yml`:
  - Delete the `sidecars` job and all `needs: sidecars` edges.
  - Set `PLATFORM` env vars to `macos-arm64`, `windows-amd64`, `linux-amd64`; fetch sidecars in each job via `python3 scripts/fetch-ffmpeg.py --platform "$PLATFORM"` with `GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}`.
  - Update macOS signing loop to sign `ffmpeg-macos-arm64` / `ffprobe-macos-arm64` and output `release/reelvox-macos-arm64.dmg` (artifact `bundle-macos-arm64`).
  - Update Windows staging to copy `sidecars.lock`, `build-macos.sh`, `build-windows.sh`, `build-linux.sh`, output `release/reelvox-windows-amd64.zip` (artifact `bundle-windows-amd64`).
  - Update Linux staging to copy `resources/binaries/{ffmpeg,ffprobe}-linux-amd64` (`chmod +x`), `scripts/build-ffmpeg/{build-macos.sh,build-windows.sh,build-linux.sh,versions.env,components.env,sidecars.lock,LICENSES}`, run `python3 licenses/check-bundle-resources.py --stage "$stage" --platform linux --require-sidecars`, and output `release/reelvox-linux-amd64.tar.gz` (artifact `bundle-linux-amd64`).
- `scripts/bundle-macos.sh`: copy `sidecars.lock` alongside the 3 build scripts and verify `ffmpeg-macos-arm64` / `ffprobe-macos-arm64` are executable.
- `scripts/guardrails.sh`: in `--full`, run `python3 -m unittest scripts/build-ffmpeg/tests/test-fetch-ffmpeg.py -v` alongside the FFmpeg script checks.

- [ ] **Step 4: Update documentation (`AGENTS.md`, `README.md`, `docs/ci.md`, `docs/project-decisions.md`)**

- `docs/project-decisions.md` `#7`: record 3-platform Style-A sidecars (`macos-arm64`, `windows-amd64`, `linux-amd64` static Alpine/musl), immutable same-repo Release + `sidecars.lock`, and hardcoded zero-external-fallback runtime resolution.
- `AGENTS.md` §6 & §7: update resolution rule (single hardcoded `<exe_dir>/resources/binaries/<tool>-<platform>[.exe]`), remove `RV_FFMPEG_PATH`/`RV_FFPROBE_PATH`/`RV_RESOURCES_PATH`, note `python3 scripts/fetch-ffmpeg.py` prerequisite.
- `README.md` & `docs/ci.md`: document `python3 scripts/fetch-ffmpeg.py`, 3-platform sidecar architecture, `ffmpeg.yml` Release publishing (`--latest=false`), decoupled `bundle.yml`, and MIT licensing.

- [ ] **Step 5: Run full local verification suite and verify zero stale references**

Run:
```bash
git grep -n "RV_FFMPEG_PATH\|RV_FFPROBE_PATH\|RV_RESOURCES_PATH\|aarch64-apple-darwin\|x86_64-pc-windows-msvc\|x86_64-unknown-linux-gnu" crates/ scripts/ .github/ licenses/ || true
bash scripts/guardrails.sh --selftest
bash scripts/guardrails.sh --full
```
Expected:
- Zero matches for `RV_FFMPEG_PATH` / `RV_FFPROBE_PATH` / `RV_RESOURCES_PATH` in active code/workflows/scripts (only Rust target triple `x86_64-pc-windows-gnu` in `scripts/guardrails.sh` Clippy cross-check remains).
- `bash scripts/guardrails.sh --selftest` and `bash scripts/guardrails.sh --full` pass completely (including `cargo deny`, `cargo clippy`, `nextest`, `rendering`, `rustdoc`, FFmpeg script tests, `test-fetch-ffmpeg.py`, and `check-bundle-resources.py`).
- On macOS, additionally run `bash scripts/bundle-macos.sh --release --require-sidecars` (or `--profile dev-fast --require-sidecars`) to verify `Reelvox.app` staging and SHA-256 lock check pass end-to-end.

- [ ] **Step 6: Commit Task 8**

```bash
git add -A
git commit -m "ci(bundle): switch all 3 platforms to locked sidecars and update docs"
```
