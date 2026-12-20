# Hi-Fi Audio Architecture Overhaul (Project 2/3: 3-OS Exclusive Bit-Perfect Drivers, DoP/Native DSD, Pure-Rust SACD Engine & Switchable Mastering Encoders) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver 100% safe-Rust desktop 3-OS exclusive bit-perfect hardware output drivers (macOS CoreAudio Hog/Integer, Windows WASAPI Exclusive Event/Push, Linux ALSA `hw:` Native USB DSD & DoP), dual-plane 1-bit DSD decoding & 64-bit FIR PCM fallback for SACD `.iso` (`scarletbook`), `.dsf`, `.dff`, and `WavPack-DSD`, Blu-ray/DVD-A lossless multichannel (`mlp/truehd`) & read-only MQA passthrough identification, and a unified codec-fed mastering transcoder with user-switchable built-in encoders (`flacenc`, `aac_at`/`aac_mf`, `WavPack`, `DSF`, `AIFF`, `Wave64`, `WAV/RF64`).

**Architecture:** `rv-core` (Tier 0) defines `AudioSampleFormat::Dsd1`, exclusive/DSD/multichannel/SACD/encoder preferences, `VirtualSubtrackLocator` (`sacd:*` & `dff:*` track keys requiring zero SQLite DDL migration), `TranscodeMasteringOptions`, and `SignalPathSnapshot` v2. `rv-codec` (Tier 1) decodes SACD `.iso`, `.dsf`, `.dff`, and `WavPack-DSD` into MSB-first byte-interleaved `SampleBuffer::Dsd`, sniffs MQA syncwords read-only, and houses pure-Rust encoders (`flacenc` + 8 KB `PADDING`, `WAV/RF64`, `AIFF`, `W64`, `DSF`, `WavPackDsd`); `rv-dsp` (Tier 1) provides zero-allocation `DopPacker` v1.1 and 64-bit lookup+halfband `DsdFirDecimator`. `rv-audio` (Tier 2) adds platform-gated safe exclusive drivers, a lock-free `u32` `VoicePayload::BitPerfectRaw` ring with `0 dBFS` volume interlock and DAC rate-switch silence, and DSD spectrogram support, while `rv-media` (Tier 2) scans read-only SACD/`.dff` subtracks and feeds all transcodes through `rv-codec` → `rv-dsp` → selected Rust or FFmpeg-pipe encoder.

**Tech Stack:** Rust edition 2024 (`#![forbid(unsafe_code)]` outside `rv-taglib`), `scarletbook 1.3.2`, `flacenc 0.5.1`, `coreaudio-rs 0.14.2` (macOS), `wasapi 0.28.0` (Windows), `alsa 0.11` (Linux), `cpal 0.18.2`, `rubato 5.1.1`, `rtrb 0.4.1`, `rv-taglib` (TagLib `2.3.2`), external LGPL `2.1+` FFmpeg `9.0.2` sidecars, `gpui-kit 0.13.0` (`rv-ui-kit`), `rv-i18n` (10 locales), `xtask`, `cargo nextest`.

**Spec:** `docs/superpowers/specs/2026-12-12-hifi-exclusive-dsd-sacd-encoders-design.md`

## Global Constraints

- Prefix all `cargo` commands with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`.
- `#![forbid(unsafe_code)]` at crate root of every workspace crate except `crates/rv-taglib` (Rule 2); `[lints] workspace = true` and `license.workspace = true` on every member crate (Rule 1).
- Strict Tier DAG (Rule 1): `rv-codec` (Tier 1) and `rv-dsp` (Tier 1) depend only on `rv-core` (Tier 0) and third-party crates; zero peer dependencies within Tier 1 or Tier 2.
- Third-party crates must pass `cargo deny check licenses bans advisories sources` (MIT / Apache-2.0 / BSD-compatible only; zero GPL/ASIO/`libsacd`; register any new crate build scripts in `deny.toml` `[bans.build] allow-build-scripts`) and `cargo machete`.
- `scripts/build-ffmpeg/components.env` lists only cross-platform LGPL `2.1+` components (`--disable-gpl --disable-version3`); OS-specific `aac_at` (`build-macos.sh`) and `aac_mf` (`build-windows.sh`) live in their platform scripts and `rv-media` probes `ffmpeg -encoders`/`-muxers` at runtime before invoking optional components.
- `RtOutput` callbacks (`Float64Pcm` and `BitPerfectRaw`) must execute with zero heap allocations/deallocations, zero locks, and zero syscalls (`assert_no_alloc` enforced).
- Zero SQLite table DDL breaks: virtual subtracks reuse `tracks.{track_key, path, writable, container, codec, tags}` (`sacd:*` and `dff:*` with `writable = false`).
- Every UI production `.rs` file stays `<= 1200` non-test lines (Rule 3); `.test_support()` comes before `.track_focus(&handle)` (Rule 3); zero nested popups (`compact_select` / `MonoSelect` / `DropdownMenu`) inside `AnchoredPopover` (Rules 5 & 9); all sizing/colors via `rv_ui_kit::theme::metrics::*` (`Rems`) and `MonoTheme`.
- All 10 locales (`en-US`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`, `ja`, `ko`, `ar`, `es`, `fr`, `ru`) must remain key- and `{placeholder}`-identical (Rule 4).

## Review Focus

1. **Non-SACD bonus `.iso` files in album folders vs. explicit single-file import**: `scan_roots` encountering an ISO-9660 data or DVD-Video `.iso` without `"SACDMTOC"` at sector `510` (`2048`- or `2064`-byte sectors) must silently ignore it (`failed == 0`, zero rows inserted), whereas `import_files` given that `.iso` explicitly must return `FileFailureCode::UnsupportedFormat` — pinned in Task 3 & Task 6.
2. **DoP marker continuity during pause/rate-switch & odd-byte DSD tail padding**: Emitting `0x000000` PCM zeros in DoP mode makes USB DACs drop DoP lock and pop, and padding an odd trailing DSD byte with `0x00` injects full-scale negative PDM DC; `DopPacker` must maintain continuous `0x05/0xFA` marker alternation across blocks/silence and pad half-frames & silence exclusively with zero-DC DSD byte `0x69` (`0b0110_1001`) — pinned in Task 2 & Task 5.
3. **Volume restoration on transition from `0 dBFS`-locked DSD/MQA back to PCM + `DeviceBusy` exclusive fallback**: When a user's saved volume is `0.25`, playing a DoP/Native-DSD/MQA track locks hardware gain to `1.0` (`0 dBFS`), and transitioning to a normal PCM track must restore `0.25` gain before frame `0` (never blasting PCM at `100%`); if opening Exclusive fails with `DeviceBusy`, `OutputEngine` must fall back to `Shared` with `fallback_engaged = true` — pinned in Task 5.
4. **Refusing PCM → `.dsf` fake upsampling & dynamic fallback on older local FFmpeg binaries**: Requesting `TranscodePresetId::Dsf` for a PCM source must fail cleanly with `TranscodeErrorCode::InvalidInput` and zero leftover `.rv-tmp-*` files, while transcoding an SACD `.iso` subtrack to `Aac256` against an FFmpeg binary lacking `aac_at`/`aac_mf` must detect capabilities dynamically, fall back to `aac`, and embed Scarlet Book metadata plus sibling disc-folder `cover.jpg` — pinned in Task 6.
5. **RAII macOS Hog-mode release & 10-locale / RTL (`Locale::Ar`) UI layout**: Dropping `HogLease` (on stop, device switch, or error) must idempotently release Hog Mode and restore nominal sample rate, and the expanded Settings disclosures, locked Player volume slider, Signal Path v2 popover, and 11-preset Transcode Dispatch window with open Mastering `Disclosure` must render without text overlap or clipping across `en-US`, `zh-Hans`, and RTL `ar` — pinned in Task 5 & Task 8.

---

### Task 1: Tier-0 Contracts (`rv-core`), Dependencies (`Cargo.toml`, `deny.toml`), `rv-taglib` WavPack-DSD Fix & FFmpeg Build Scripts

**Files:**
- Modify: `Cargo.toml`
- Modify: `deny.toml`
- Modify: `.config/nextest.toml`
- Modify: `crates/rv-core/src/audio.rs`
- Modify: `crates/rv-core/src/ids.rs`
- Modify: `crates/rv-core/src/edit.rs`
- Modify: `crates/rv-core/src/settings.rs`
- Modify: `crates/rv-core/src/lib.rs`
- Modify: `crates/rv-taglib/native/rv_taglib.cpp`
- Modify: `scripts/build-ffmpeg/components.env`
- Modify: `scripts/build-ffmpeg/build-macos.sh`
- Modify: `scripts/build-ffmpeg/build-windows.sh`
- Modify: `scripts/build-ffmpeg/verify.sh`
- Modify: `scripts/build-ffmpeg/tests/test-build-scripts.sh`

**Interfaces:**
- Produces from `rv_core`:
  - `AudioSampleFormat::Dsd1` (`bits(self) -> u8` returns `1`; `is_integer(self) -> bool` stays `false` for `Dsd1`; add `pub const fn is_dsd(self) -> bool`)
  - `DsdRate { Dsd64, Dsd128, Dsd256, Dsd512 }` (`from_bit_rate(hz: u32) -> Option<Self>`, `dop_carrier_hz(hz: u32) -> Option<u32>`)
  - `MqaVariant { Mqa, MqaStudio }`, `MqaStreamInfo { pub variant: MqaVariant, pub original_sample_rate: Option<u32> }`
  - `DecoderBackendId { Symphonia, FfmpegSidecar, PureRustDsd, ScarletBook }`
  - `DsdDecoderPreference { Auto, PureRustDsd, FfmpegSidecar }`, `DecoderPreferences.dsd_audio: DsdDecoderPreference` (`#[serde(default)]`)
  - `OutputAccessMode { Shared, Exclusive, ExclusiveBitPerfect }`
  - `DsdTransportMode { Auto, DopOnly, PcmConvert }`
  - `MultichannelOutputPolicy { AutoDownmixToDevice, AlwaysStereoDownmix, MultichannelPassthrough }`
  - `SacdAreaPreference { PreferStereo, PreferMultichannel, ImportBoth }`
  - `SacdAreaKind { Stereo, Multichannel }`, `VirtualSubtrackLocator { Sacd { area: SacdAreaKind, track_no: u16 }, DffTrack { track_no: u16 } }` with `format_track_key(&self, path: &str) -> String` and `from_track_key(track_key: &str) -> Option<( &str, Self )>`
  - `FlacEncoderPreference { Auto, PureRustFlacenc, Ffmpeg }`, `AacEncoderPreference { Auto, PlatformNative, Ffmpeg }`, `PcmEncoderPreference { Auto, PureRustPcm, Ffmpeg }`, `EncoderPreferences { pub flac_encoder: FlacEncoderPreference, pub aac_encoder: AacEncoderPreference, pub uncompressed_pcm_encoder: PcmEncoderPreference }`
  - `ActiveTransportKind { Pcm, Dop, NativeDsd }`, `BitPerfectLockReason { NativeDsd, DsdDop, MqaPassthrough, UserExclusiveBitPerfect }`, `SignalPathDsdToPcm { pub source_dsd_rate: DsdRate, pub target_pcm_hz: u32, pub gain_db: i8 }`
  - Extended `SignalPathSnapshot` (`#[serde(default)]` on new fields): `output_access_mode: OutputAccessMode`, `active_transport: ActiveTransportKind`, `bit_perfect_lock_reason: Option<BitPerfectLockReason>`, `mqa_info: Option<MqaStreamInfo>`, `dsd_to_pcm_active: Option<SignalPathDsdToPcm>`, `exclusive_fallback_reason: Option<String>`
  - `TranscodePresetId::{WavPack, Dsf, Aiff, W64}` (`"wavpack"`, `"dsf"`, `"aiff"`, `"w64"`)
  - `TranscodeTargetBitDepth { Int16, Int24, Float32 }`, `TranscodeMasteringOptions { pub target_sample_rate_hz: Option<u32>, pub target_bit_depth: Option<TranscodeTargetBitDepth>, pub dither_mode: Option<DitherMode>, pub dsd_pcm_gain_db: i8 }` (`Default` sets `None, None, None, 6`), `@opt mastering: TranscodeMasteringOptions` on `TranscodeStartParams`
  - `LibrarySettings.sacd_area_preference: SacdAreaPreference` (`#[serde(default)]`)
  - `PlaybackSettings` (`#[serde(default)]` on new fields): `output_access_mode: OutputAccessMode`, `dsd_transport_mode: DsdTransportMode`, `dac_rate_switch_delay_ms: u16` (default `150`, clamped `0..=500`), `multichannel_policy: MultichannelOutputPolicy`, `mqa_passthrough: bool` (default `true`), `encoder_preferences: EncoderPreferences`

- [ ] **Step 1: Write failing contract, subtrack-key, TagLib WavPack-DSD & FFmpeg build-script tests**
  - In `crates/rv-core/src/lib.rs` (`contract_tests`), add:
    - `project2_settings_and_mastering_contracts_roundtrip_with_backward_compatible_defaults`: deserialize Project-1 JSON lacking new fields and verify `output_access_mode == Shared`, `dsd_transport_mode == Auto`, `dac_rate_switch_delay_ms == 150`, `multichannel_policy == AutoDownmixToDevice`, `mqa_passthrough == true`, `sacd_area_preference == PreferStereo`, and `TranscodeStartParams.mastering == None`.
    - `virtual_subtrack_locator_parses_and_formats_sacd_and_dff_keys`: assert round-trip for `"sacd:/music/disc.iso#stereo:1"`, `"sacd:/music/disc.iso#multi:12"`, `"dff:/music/master.dff#track:3"`, and `None` for `"file:/music/a.flac"` / `"cue:/music/a.cue#1"`.
  - In `crates/rv-taglib/src/lib.rs` (`#[cfg(test)]`), add `wavpack_dsd_header_reports_1bit_2822400hz_dsd_properties` synthesizing a minimal valid 1-block WavPack v5 DSD64 `.wv` file (`"wvpk"`, version `0x410`, `DSD_FLAG = 0x8000_0000`, `SRATE = 88_200`, `ID_DSD_BLOCK = 0x0e` with shift `2` -> `352_800` byte-rate) and asserting `bits_per_sample == 1` and `sample_rate == 2_822_400`.
  - In `scripts/build-ffmpeg/tests/test-build-scripts.sh`, assert `components.env` contains `mlp`, `truehd`, `wavpack`, `aiff`, `w64`, `build-macos.sh` enables `--enable-audiotoolbox` and `aac_at`, and `build-windows.sh` enables `--enable-mediafoundation` and `aac_mf`.

- [ ] **Step 2: Run tests to verify failure**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core -p rv-taglib
    bash scripts/build-ffmpeg/tests/test-build-scripts.sh
    ```
  - Expected: FAIL on missing `rv-core` types, TagLib reporting `352_800 Hz / 8-bit` on WavPack-DSD, and missing FFmpeg flags.

- [ ] **Step 3: Implement `rv-core` contracts, `rv-taglib` WavPack-DSD normalization, workspace manifests & FFmpeg scripts**
  - Implement all types listed in **Interfaces** across `crates/rv-core/src/{audio, ids, edit, settings, lib}.rs` (temporarily fill sensible defaults at existing `SignalPathSnapshot` / `LibrarySettings` / `TranscodePresetId` match arms so workspace compiles cleanly).
  - In `crates/rv-taglib/native/rv_taglib.cpp`, `dynamic_cast<const TagLib::WavPack::Properties*>(props)`: when `wvProps && wvProps->isDsd()`, report `bits_per_sample = 1`, `sample_rate = wvProps->sampleRate() * 8`, and codec hint `"dsd"`.
  - Add workspace dependencies to root `Cargo.toml`:
    - `scarletbook = { version = "1.3.2", default-features = false }`
    - `flacenc = { version = "0.5.1", default-features = false }`
    - `coreaudio-rs = "0.14.2"`
    - `wasapi = "0.28.0"`
    - `alsa = "0.11"`
    Update `deny.toml` `[bans.build] allow-build-scripts` for any build-script crates added (e.g. `"built"`, `"flacenc"`, `"num-integer"` — verify directly via `cargo deny check`).
  - Update `scripts/build-ffmpeg/{components.env, build-macos.sh, build-windows.sh, verify.sh}` per Spec §3.2 (`--enable-encoder="${FFMPEG_ENCODERS},aac_at"` on macOS with `--enable-audiotoolbox`; `--enable-encoder="${FFMPEG_ENCODERS},aac_mf"` on Windows with `--enable-mediafoundation` and `mfplat.dll|oleaut32.dll` in `check_pe_binary`; platform-aware encoder checks in `verify.sh`) and `.config/nextest.toml` (`package(=rv-codec) & test(/^(ffmpeg|encoder::wavpack_dsd_enc)::/)`).

- [ ] **Step 4: Verify contracts, TagLib, `cargo deny`, `xtask`, and FFmpeg script tests pass**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core -p rv-taglib -p xtask
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo deny check licenses bans advisories sources
    bash scripts/build-ffmpeg/tests/test-build-scripts.sh
    bash scripts/build-ffmpeg/tests/test-configure-stamp.sh
    ```
  - Expected: All PASS.

---

### Task 2: Tier-1 `rv-dsp` 1-Bit DSD Operators (`DopPacker` v1.1, 64-Bit `DsdFirDecimator`) & `MultichannelOutputPolicy`

**Files:**
- Create: `crates/rv-dsp/src/dop.rs`
- Create: `crates/rv-dsp/src/dsd_pcm.rs`
- Modify: `crates/rv-dsp/src/channel_mixer.rs`
- Modify: `crates/rv-dsp/src/lib.rs`

**Interfaces:**
- Consumes from `rv_core`: `DsdRate`, `MultichannelOutputPolicy`
- Produces from `rv_dsp`:
  - `DopContainerFormat { S24LsbInU32, S24MsbInU32 }`
  - `DopPacker`:
    - `pub fn new(channels: u16, format: DopContainerFormat) -> Self`
    - `pub fn reset(&mut self)`
    - `pub fn pack_dsd_bytes(&mut self, msb_interleaved_dsd: &[u8], out_words: &mut [u32]) -> usize` *(packs 2 DSD bytes/ch into 1 DoP frame; pads a trailing odd DSD byte-frame with `0x69` zero-DC DSD silence)*
    - `pub fn fill_dop_silence(&mut self, out_words: &mut [u32], frames: usize)` *(emits `0x056969` / `0xFA6969` aligned per `DopContainerFormat`, keeping `marker_toggle` continuous)*
  - `DsdFirDecimator`:
    - `pub fn new(channels: u16, dsd_bit_rate_hz: u32, target_pcm_hz: u32, gain_db: i8) -> Result<Self, DspError>` *(supports `÷8, ÷16, ÷32, ÷64, ÷128` ratios, e.g. `2_822_400 -> 88_200` or `176_400`, `3_072_000 -> 96_000` or `192_000`)*
    - `pub const fn target_sample_rate(&self) -> u32`
    - `pub fn reset(&mut self)`
    - `pub fn process_dsd_bytes(&mut self, msb_interleaved_dsd: &[u8], out_interleaved_f64: &mut [f64]) -> usize` *(returns PCM frames written; zero heap allocations)*
  - `ChannelMixer::with_policy(source_channels: u16, target_channels: u16, policy: MultichannelOutputPolicy) -> Self`

- [ ] **Step 1: Write failing `DopPacker`, `DsdFirDecimator` & `ChannelMixer` unit tests (`assert_no_alloc`)**
  - In `crates/rv-dsp/src/dop.rs` (`tests`):
    - `dop_packer_alternates_0x05_0xfa_across_chunks_and_silence_and_pads_odd_tail_with_0x69`: verify stereo MSB-first input `[0xAA, 0x55, 0x12, 0x34]` produces frame 0 `0x05AA1200` / `0x05553400` in `S24MsbInU32`, subsequent `fill_dop_silence` starts with `0xFA696900`, an odd 1-byte-per-channel tail pads the low byte with `0x69` (never `0x00`), and `assert_no_alloc::assert_no_alloc` passes.
  - In `crates/rv-dsp/src/dsd_pcm.rs` (`tests`):
    - `dsd_fir_decimator_reconstructs_1khz_sdm_sine_with_100db_ultrasonic_rejection_and_zero_alloc`: generate 2nd-order Sigma-Delta 1-bit DSD64 (`2_822_400 Hz`) of a `-6 dBFS` `1 kHz` sine wave, decimate to `88_200 Hz` with `gain_db = 6`, assert reconstructed `1 kHz` peak reaches `0 dBFS ± 0.15 dB`, ultrasonic quantization noise energy above `30 kHz` is attenuated accurately (`> 100 dB` filter stopband above `50 kHz` on impulse response FFT), and `process_dsd_bytes` performs zero allocations inside `assert_no_alloc`.
  - In `crates/rv-dsp/src/channel_mixer.rs` (`tests`):
    - `multichannel_policy_honors_always_stereo_and_passthrough`: verify 6ch → 6ch with `AlwaysStereoDownmix` folds ITU 5.1 into L/R and zeros ch 2..5, while `AutoDownmixToDevice` / `MultichannelPassthrough` preserves 6ch bit-identically.

- [ ] **Step 2: Run `rv-dsp` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-dsp`
  - Expected: FAIL (missing `dop`, `dsd_pcm`, and `ChannelMixer::with_policy`).

- [ ] **Step 3: Implement `DopPacker`, `DsdFirDecimator` & `ChannelMixer::with_policy`**
  - Implement `crates/rv-dsp/src/dop.rs` with branch-free byte packing and `0x69` zero-DC silence/tail padding.
  - Implement `crates/rv-dsp/src/dsd_pcm.rs`: precompute the 128-tap Kaiser ($\beta = 10.5$) `16 × 256` `f64` byte-convolution lookup table (`8:1` first stage) plus 1–4 cascaded symmetric linear-phase halfband `2:1` FIR stages using fixed pre-allocated per-channel ring histories (`Vec<f64>` allocated once in `new`), applying linear gain `10^(gain_db / 20.0)`.
  - Extend `ChannelMixer` in `crates/rv-dsp/src/channel_mixer.rs` with `with_policy` and export new symbols in `crates/rv-dsp/src/lib.rs`.

- [ ] **Step 4: Run `rv-dsp` tests & Clippy**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-dsp
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-dsp --all-targets -- -D warnings
    ```
  - Expected: All PASS.

---

### Task 3: Tier-1 `rv-codec` Dual-Plane `SampleBuffer::Dsd`, Pure-Rust SACD `.iso` (`scarletbook`), `.dsf`, `.dff`, `WavPackDsdDecoder` & Read-Only `MqaDetector`

**Files:**
- Modify: `crates/rv-codec/Cargo.toml`
- Modify: `crates/rv-codec/src/buffer.rs`
- Modify: `crates/rv-codec/src/error.rs`
- Create: `crates/rv-codec/src/sacd.rs`
- Create: `crates/rv-codec/src/dsf.rs`
- Create: `crates/rv-codec/src/dff.rs`
- Create: `crates/rv-codec/src/wavpack_dsd.rs`
- Create: `crates/rv-codec/src/mqa.rs`
- Modify: `crates/rv-codec/src/symphonia_dec.rs`
- Modify: `crates/rv-codec/src/rf64_w64.rs`
- Modify: `crates/rv-codec/src/registry.rs`
- Modify: `crates/rv-codec/src/lib.rs`

**Interfaces:**
- Consumes from `rv_core`: `AudioSampleFormat::Dsd1`, `DecoderBackendId`, `DsdDecoderPreference`, `MqaStreamInfo`, `MqaVariant`, `SacdAreaKind`, `VirtualSubtrackLocator`
- Produces from `rv_codec`:
  - `LogicalTrackSource.subtrack: Option<VirtualSubtrackLocator>` (with `.with_subtrack(subtrack: Option<VirtualSubtrackLocator>) -> Self`)
  - `SampleBuffer::Dsd(Vec<u8>)` (MSB-first byte-interleaved; `SampleBuffer::frames(channels)` returns `(bytes.len() / ch) * 8` 1-bit frames; `SampleBuffer::dsd_byte_frames(channels) -> usize` returns `bytes.len() / ch`)
  - `AudioDecoder::mqa_info(&self) -> Option<MqaStreamInfo> { None }`
  - `sacd::{SacdAreaMetadata, SacdDiscMetadata, SacdTrackMetadata, is_sacd_iso_file(path: &Path) -> bool, read_sacd_disc_toc(path: &Path) -> Result<SacdDiscMetadata, CodecError>, open_sacd_subtrack(source: &LogicalTrackSource, area: SacdAreaKind, track_no: u16) -> Result<Box<dyn AudioDecoder>, CodecError>}`
  - `dsf::{BIT_REVERSE_LUT, open_dsf(source: &LogicalTrackSource) -> Result<Box<dyn AudioDecoder>, CodecError>}`
  - `dff::{DffChapterMetadata, read_dff_chapters(path: &Path) -> Result<Vec<DffChapterMetadata>, CodecError>, open_dff(source: &LogicalTrackSource) -> Result<Box<dyn AudioDecoder>, CodecError>}`
  - `wavpack_dsd::{WavPackDsdHeaderInfo, probe_wavpack_dsd_header(path: &Path) -> Result<Option<WavPackDsdHeaderInfo>, CodecError>, open_wavpack_dsd(source: &LogicalTrackSource) -> Result<Box<dyn AudioDecoder>, CodecError>}`
  - `mqa::{detect_mqa_from_tags_and_s24_frames(tags: Option<&BTreeMap<String, Vec<String>>>, interleaved_s24: &[i32], channels: u16, sample_rate: u32) -> Option<MqaStreamInfo>}`

- [ ] **Step 1: Write failing SACD `.iso`, `.dsf`, `.dff`, `WavPackDsdDecoder` & `MqaDetector` tests**
  - In `crates/rv-codec/src/sacd.rs` (`tests`):
    - Synthesize a minimal Scarlet Book SACD `.iso` fixture in memory (sector `510` `"SACDMTOC"`, Master TOC + 2.0 Stereo Area TOC + 5.1 Multichannel Area TOC + raw DSD audio sectors) AND a non-SACD ISO-9660 `.iso` fixture: assert `is_sacd_iso_file` returns `true` for the SACD fixture (both 2048-byte and 2064-byte raw sectors) and `false` for the ISO-9660 fixture; assert `read_sacd_disc_toc` reads both areas' titles/performers/durations; assert `open_sacd_subtrack` decodes `SampleBuffer::Dsd` MSB-first frames and seeks accurately.
  - In `crates/rv-codec/src/dsf.rs` & `dff.rs` (`tests`):
    - Assert `.dsf` LSB-first 4096-byte blocks reverse via `BIT_REVERSE_LUT` to MSB-first byte-interleaved output and trim padding past `sample_count`; assert `.dff` with two `DIIN/MARK` track markers enumerates 2 chapters and slices each cleanly.
  - In `crates/rv-codec/src/wavpack_dsd.rs` (`tests`):
    - Test `ID_DSD_DATA` modes `0x00` (raw), `0x01` (fast probability table), and `0x03` (high-compression history lookup) decode bit-identically to expected MSB-first DSD bytes, while a PCM `.wv` header returns `probe_wavpack_dsd_header == Ok(None)`.
  - In `crates/rv-codec/src/mqa.rs` (`tests`):
    - Construct stereo `S24` frames carrying the 36-bit MQA LSB XOR syncword `0xbe0498c88` (plus Studio bit and `352_800 Hz` original sample rate) and assert `MqaStreamInfo { variant: MqaVariant::MqaStudio, original_sample_rate: Some(352_800) }` is reported without modifying any decoded PCM sample.

- [ ] **Step 2: Run `rv-codec` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-codec`
  - Expected: FAIL (new modules and `SampleBuffer::Dsd` do not exist).

- [ ] **Step 3: Implement SACD, DSF, DFF, WavPack-DSD, MQA detection & `DecoderRegistry` routing**
  - Add `scarletbook.workspace = true` and `flacenc.workspace = true` to `crates/rv-codec/Cargo.toml`.
  - Extend `SampleBuffer` and `LogicalTrackSource` in `crates/rv-codec/src/buffer.rs` (updating exhaustive matches in `rv-codec` / `rv-audio` temporarily with a clean error on unexpected `Dsd` until Task 5 wires DSD playback).
  - Implement `sacd.rs` (wrapping `scarletbook::Disc` + `scarletbook::dst` decompression), `dsf.rs`, `dff.rs`, `wavpack_dsd.rs` (all 3 WavPack v5 DSD sub-modes), and `mqa.rs` (invoked non-destructively on the first chunk in `symphonia_dec.rs` and `rf64_w64.rs` when `channels == 2 && sample_format == S24`).
  - Update `DecoderRegistry::open` in `crates/rv-codec/src/registry.rs`:
    - `VirtualSubtrackLocator::Sacd { area, track_no }` or `.iso` → `open_sacd_subtrack` (`DecoderBackendId::ScarletBook`).
    - `.dff` or `VirtualSubtrackLocator::DffTrack` → `open_dff` (`DecoderBackendId::PureRustDsd`).
    - `.dsf` → honor `options.preferences.dsd_audio` (`Auto` / `PureRustDsd` → `open_dsf`, `FfmpegSidecar` → `FfmpegSidecarDecoder`, with `auto_fallback`).
    - `.wv` → if `probe_wavpack_dsd_header(&source.path)?` is `Some(_)` and `dsd_audio != FfmpegSidecar`, open `WavPackDsdDecoder`; otherwise fall through to `FfmpegSidecarDecoder`.

- [ ] **Step 4: Run `rv-codec` tests & Clippy**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-codec
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-codec --all-targets -- -D warnings
    ```
  - Expected: All PASS.

---

### Task 4: Tier-1 `rv-codec` Pure-Rust Built-In Encoders (`flacenc` + 8 KB `PADDING`, `WAV/RF64 Auto`, `AIFF/AIFC`, `Wave64`, `DSF`, `WavPackDsdEncoder`)

**Files:**
- Create: `crates/rv-codec/src/encoder/mod.rs`
- Create: `crates/rv-codec/src/encoder/flac.rs`
- Create: `crates/rv-codec/src/encoder/wav_rf64.rs`
- Create: `crates/rv-codec/src/encoder/aiff.rs`
- Create: `crates/rv-codec/src/encoder/w64.rs`
- Create: `crates/rv-codec/src/encoder/dsf_enc.rs`
- Create: `crates/rv-codec/src/encoder/wavpack_dsd_enc.rs`
- Modify: `crates/rv-codec/src/lib.rs`

**Interfaces:**
- Produces from `rv_codec::encoder`:
  - `EncodedStreamSummary { pub total_frames: u64, pub bytes_written: u64, pub upgraded_to_rf64: bool }`
  - `pub trait AudioStreamEncoder: Send { fn write_block(&mut self, block: &SampleBuffer) -> Result<(), CodecError>; fn finalize(self: Box<Self>) -> Result<EncodedStreamSummary, CodecError>; }`
  - `open_flac_encoder(path: &Path, spec: AudioStreamSpec, compression_level: u8) -> Result<Box<dyn AudioStreamEncoder>, CodecError>` *(supports `S16`/`S24`, `1..=8` ch, pre-allocates 8192-byte `PADDING` metadata block)*
  - `open_wav_rf64_encoder(path: &Path, spec: AudioStreamSpec) -> Result<Box<dyn AudioStreamEncoder>, CodecError>` *(plus `open_wav_rf64_encoder_with_threshold` for deterministic unit testing of `RF64 + ds64` promotion)*
  - `open_aiff_encoder(path: &Path, spec: AudioStreamSpec) -> Result<Box<dyn AudioStreamEncoder>, CodecError>`
  - `open_w64_encoder(path: &Path, spec: AudioStreamSpec) -> Result<Box<dyn AudioStreamEncoder>, CodecError>`
  - `open_dsf_encoder(path: &Path, spec: AudioStreamSpec) -> Result<Box<dyn AudioStreamEncoder>, CodecError>`
  - `open_wavpack_dsd_encoder(path: &Path, spec: AudioStreamSpec) -> Result<Box<dyn AudioStreamEncoder>, CodecError>`

- [ ] **Step 1: Write failing bit-exact encoder round-trip unit tests**
  - Add round-trip tests in `crates/rv-codec/src/encoder/`:
    - `flac_encoder_writes_8kb_padding_valid_md5_and_roundtrips_24bit_pcm_via_symphonia`
    - `wav_rf64_encoder_stays_riff_below_threshold_and_upgrades_in_place_to_rf64_ds64_above_threshold`
    - `aiff_and_w64_encoders_roundtrip_s24_and_f32_bit_identically`
    - `dsf_and_wavpack_dsd_encoders_roundtrip_1bit_dsd64_bit_identically_and_pass_taglib_dsd_probe`

- [ ] **Step 2: Run encoder tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-codec encoder::`
  - Expected: FAIL (missing `encoder` module).

- [ ] **Step 3: Implement pure-safe-Rust encoders in `crates/rv-codec/src/encoder/`**
  - `flac.rs`: stream fixed `4096`-frame blocks through `flacenc` (`0.5.1`), incrementally update raw little-endian PCM MD5 (`md-5` or pure-Rust MD5 helper / `flacenc` `StreamInfo`), reserve `fLaC` + 38-byte `STREAMINFO` + 8196-byte `PADDING` (`type = 1, is_last = true, len = 8192`) at file start, write encoded frames directly to buffered file, and seek back to offset `4` in `finalize` to patch exact `total_samples`, `min/max_frame_size`, and `md5_signature`.
  - `wav_rf64.rs`: write `RIFF` + 36-byte `JUNK` + `fmt ` (WAVEFORMATEXTENSIBLE for `>2ch` or `>16-bit`) + `data`; if total RIFF payload exceeds `rf64_threshold` (default `u32::MAX as u64`), seek to `0` on `finalize`, overwrite `RIFF` → `RF64`, `JUNK` → `ds64` with 64-bit sizes/frame count, and set `0xFFFF_FFFF` sentinels.
  - `aiff.rs`, `w64.rs`, `dsf_enc.rs`, and `wavpack_dsd_enc.rs` (`0x410` blocks of `32_768` DSD byte-frames with `WV_DSD_FLAG`, `ID_DSD_DATA` mode `0x01`/`0x00` choosing whichever is smaller per block, `ID_SAMPLE_RATE`, and final-block `ID_MD5_CHECKSUM`).

- [ ] **Step 4: Run `rv-codec` tests & Clippy**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-codec
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-codec --all-targets -- -D warnings
    ```
  - Expected: All PASS.

---

### Task 5: Tier-2 `rv-audio` 3-OS Safe Exclusive Drivers, `VoicePayload::BitPerfectRaw`, Volume Interlock, Rate-Switch Silence, DSD Spectrogram & Disc Folder Cover Cache

**Files:**
- Modify: `crates/rv-audio/Cargo.toml`
- Create: `crates/rv-audio/src/player/drivers/mod.rs`
- Create: `crates/rv-audio/src/player/drivers/cpal_shared.rs`
- Create: `crates/rv-audio/src/player/drivers/coreaudio_exclusive.rs`
- Create: `crates/rv-audio/src/player/drivers/wasapi_exclusive.rs`
- Create: `crates/rv-audio/src/player/drivers/alsa_direct.rs`
- Modify: `crates/rv-audio/src/player/output.rs`
- Modify: `crates/rv-audio/src/player/render.rs`
- Modify: `crates/rv-audio/src/player/feed.rs`
- Modify: `crates/rv-audio/src/player/engine.rs`
- Modify: `crates/rv-audio/src/player/mod.rs`
- Modify: `crates/rv-audio/src/spectrogram.rs`
- Modify: `crates/rv-audio/src/cache/cover.rs`

**Interfaces:**
- Consumes from `rv_core` / `rv_codec` / `rv_dsp`: `OutputAccessMode`, `DsdTransportMode`, `MultichannelOutputPolicy`, `ActiveTransportKind`, `BitPerfectLockReason`, `VirtualSubtrackLocator`, `SampleBuffer::Dsd`, `DopPacker`, `DsdFirDecimator`
- Produces from `rv_audio`:
  - `AudioTrackSource.subtrack: Option<VirtualSubtrackLocator>` (and `AudioTrackSource::from_track_detail(detail: &TrackDetail) -> Self`)
  - `PlayerStateSnapshot.{volume_locked: bool, volume_lock_reason: Option<BitPerfectLockReason>}`
  - `AudioPlayer` methods: `set_output_access_mode(OutputAccessMode)`, `set_dsd_transport_mode(DsdTransportMode)`, `set_dac_rate_switch_delay_ms(u16)`, `set_multichannel_policy(MultichannelOutputPolicy)`, `set_mqa_passthrough(bool)`
  - `cache::find_disc_folder_artwork(audio_path: &Path) -> Option<(PathBuf, &'static str)>` *(strictly matches `{cover,folder,front,album}.{jpg,jpeg,png,webp}` when `audio_path` extension is `iso` or `dff`)*

- [ ] **Step 1: Write failing `assert_no_alloc`, SimulatedOutput exclusive/DoP/volume-lock, DSD spectrogram & disc-cover tests**
  - In `crates/rv-audio/src/player/tests/simulated.rs`:
    - `exclusive_dop_locks_volume_to_0dbfs_emits_0x056969_switch_delay_and_restores_25_percent_volume_on_next_pcm_track`
    - `exclusive_same_rate_dsd_tracks_splice_gaplessly_without_clock_reopen`
    - `exclusive_device_busy_falls_back_cleanly_to_shared_and_marks_signal_path`
  - In `crates/rv-audio/src/player/render.rs` (`tests`):
    - `bit_perfect_raw_render_dop_and_native_dsd_is_zero_alloc_and_preserves_dop_silence_markers_on_underrun_or_pause`
  - In `crates/rv-audio/src/spectrogram.rs` (`tests`):
    - `compute_spectrogram_decodes_1bit_dsf_via_dsd_fir_decimator`
  - In `crates/rv-audio/src/cache/cover.rs` (`tests`):
    - `cover_cache_uses_sibling_cover_jpg_for_sacd_iso_and_dff_but_ignores_it_for_mp3_and_flac`

- [ ] **Step 2: Run `rv-audio` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-audio`
  - Expected: FAIL (missing driver layer, `BitPerfectRaw` ring, volume lock, DSD spectrogram, and disc-cover fallback).

- [ ] **Step 3: Implement 3-OS safe exclusive drivers, `BitPerfectRaw` ring, volume interlock, DSD spectrogram & disc-cover fallback**
  - Add target-gated dependencies in `crates/rv-audio/Cargo.toml`:
    - `[target.'cfg(target_os = "macos")'.dependencies] coreaudio-rs.workspace = true`
    - `[target.'cfg(target_os = "windows")'.dependencies] wasapi.workspace = true`
    - `[target.'cfg(target_os = "linux")'.dependencies] alsa.workspace = true`
  - Build `crates/rv-audio/src/player/drivers/`:
    - `cpal_shared.rs`: existing `cpal` shared stream (with `PIPEWIRE_RATE` hint support on Linux when configured).
    - `coreaudio_exclusive.rs` (`macos`): `HogLease` RAII struct checking `get_hogging_pid`, calling `toggle_hog_mode`, saving/setting `NominalSampleRate` & integer physical stream format, returning `DeviceOpenError::DeviceBusy` if another PID holds hog mode, and restoring nominal rate + releasing hog mode idempotently in `Drop`.
    - `wasapi_exclusive.rs` (`windows`): dedicated `wasapi::initialize_mta` thread, `ShareMode::Exclusive` format negotiation (`S24-in-S32`, `S24`, `S32`, `S16`, `F32` at exact or `2x` rate), `StreamMode::EventsExclusive` primary with alignment retry and `StreamMode::PollingExclusive` fallback.
    - `alsa_direct.rs` (`linux`): `hw:CARD=...,DEV=...` enumeration and `HwParams` negotiation probing `Format::{DSDU32BE, DSDU32LE, DSDU16BE, DSDU16LE}` (Native USB DSD) → DoP (`S32LE`/`S243LE`) → Integer PCM.
  - Extend `render.rs`, `feed.rs`, and `engine.rs`:
    - Add `VoicePayload::BitPerfectRaw` (`rtrb::Consumer<u32>`, zero DSP/volume/dither mutation, protocol-aware silence word generator for `PcmZero`, `NativeDsd0x69`, and `DopAlternating0x05Fa0x69`, plus parallel read-only `f32` tap feed from feeder thread).
    - Prepend `dac_rate_switch_delay_ms` silence frames whenever physical `(driver_mode, transport_kind, sample_rate)` changes; keep `GaplessAfterCurrent` `0 ms` splicing when consecutive tracks match physical transport spec.
    - Engage `volume_locked = true` (`1.0` gain) whenever `NativeDsd`, `Dop`, `MqaPassthrough` (`mqa_info.is_some() && mqa_passthrough && access_mode != Shared`), or `ExclusiveBitPerfect` is active; restore user `PlaybackSettings.volume` immediately when switching to a non-locked PCM voice.
  - Update `spectrogram.rs` to route `SampleBuffer::Dsd` through `DsdFirDecimator` (`88.2 kHz` / `96 kHz`), and update `cache/cover.rs` (`extract_and_write_cover`) to fall back to `find_disc_folder_artwork` strictly for `.iso` and `.dff`.

- [ ] **Step 4: Run `rv-audio` tests & cross-target Clippy (including Windows MinGW target)**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-audio
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-audio --all-targets -- -D warnings
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-audio --target x86_64-pc-windows-gnu -- -D warnings
    ```
  - Expected: All PASS (`WasapiExclusiveDriver` type-checks cleanly under `--target x86_64-pc-windows-gnu`).

---

### Task 6: Tier-1 `rv-db` Subtrack Scan State & Tier-2 `rv-media` SACD/DFF Scanner, Read-Only Guard & Unified Mastering Transcoder

**Files:**
- Modify: `crates/rv-db/src/scan_state.rs`
- Modify: `crates/rv-media/Cargo.toml`
- Modify: `crates/rv-media/src/walk.rs`
- Modify: `crates/rv-media/src/binaries.rs`
- Modify: `crates/rv-media/src/scanner.rs`
- Modify: `crates/rv-media/src/editor.rs`
- Modify: `crates/rv-media/src/transcoder.rs`

**Interfaces:**
- Consumes from `rv_core` / `rv_codec` / `rv_dsp`: `SacdAreaPreference`, `VirtualSubtrackLocator`, `EncoderPreferences`, `TranscodeMasteringOptions`, `TranscodePresetId`, `DecoderRegistry`, `rv_codec::encoder::*`, `DsdFirDecimator`, `MasteringResampler`, `DitherQuantizer`
- Produces from `rv_media`:
  - `ScanOptions.sacd_area_preference: SacdAreaPreference`
  - `binaries::FfmpegCapabilities { pub encoders: HashSet<String>, pub muxers: HashSet<String> }` + `probe_ffmpeg_capabilities(ffmpeg_path: &Path) -> Arc<FfmpegCapabilities>` (cached by `(path, mtime, size)`)
  - `TranscodeFileRequest` & `TranscodeTracksRequest` extended with: `subtrack: Option<VirtualSubtrackLocator>`, `mastering: TranscodeMasteringOptions`, `encoder_preferences: EncoderPreferences`, `decoder_preferences: DecoderPreferences`

- [ ] **Step 1: Write failing `rv-db` respell, SACD/`.dff` scan, read-only guard & mastering transcode tests**
  - In `crates/rv-db/src/scan_state.rs` (`#[cfg(test)]`):
    - `respell_stored_paths_rewrites_and_merges_sacd_and_dff_track_keys`
  - In `crates/rv-media/src/tests/`:
    - `sacd_iso_scan_respects_area_preference_skips_non_sacd_data_iso_attaches_folder_cover_and_reconciles_area_switch_incrementally`:
      - Scan root containing a dual-area SACD `.iso` + `cover.jpg` + a non-SACD ISO-9660 `bonus.iso`: assert `PreferStereo` imports only stereo tracks (`writable == false`, `has_cover == true`, `bonus.iso` silently skipped with `failed == 0`); re-run incremental scan with `ImportBoth` and assert stereo + `[5.1]` multichannel albums both exist; switch to `PreferMultichannel` and assert stereo virtual rows are pruned.
      - Call `import_files` directly on `bonus.iso` and assert `FileFailureCode::UnsupportedFormat`.
      - Attempt `apply_track_edits` on an SACD `.iso` track and assert read-only rejection error.
    - `mastering_transcoder_converts_sacd_subtracks_to_wavpack_dsd_dsf_flac_88k2_and_aac_and_rejects_pcm_to_dsf`:
      - Transcode SACD `.iso` track 1 to `WavPack` (`1-bit DSD`), `Dsf` (`1-bit DSD`), `Flac` (`24-bit / 88.2 kHz` via `PureRustFlacenc`), `Aiff`, `W64`, and `Aac256`, asserting Scarlet Book tags + `cover.jpg` are embedded in outputs; assert transcoding a PCM `.flac` to `Dsf` returns `TranscodeErrorCode::InvalidInput` with zero leftover `.rv-tmp-*` files.

- [ ] **Step 2: Run `rv-db` & `rv-media` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-db -p rv-media`
  - Expected: FAIL.

- [ ] **Step 3: Implement `rv-db` subtrack scan state, SACD/DFF scanner, read-only guard & codec-fed mastering transcoder**
  - Update `crates/rv-db/src/scan_state.rs` (`for_each_track_scan_state` `CASE` predicates and `respell_stored_paths` `GLOB` / prefix matching) to cover `sacd:` and `dff:` alongside `file:` and `cue:`.
  - Add `rv-dsp.workspace = true` to `crates/rv-media/Cargo.toml`; expand `SUPPORTED_AUDIO_EXTENSIONS` in `walk.rs` with `"iso"`, `"w64"`, `"rf64"`, `"bwf"`, `"caf"`, `"mka"`, `"mlp"`, `"thd"`, `"truehd"`, `"dts"`, `"dtshd"`.
  - Implement SACD `.iso` and multi-track `.dff` expansion in `scanner.rs` (including incremental area-set comparison against `ScanOptions.sacd_area_preference` and sibling disc-folder artwork hashing) and read-only rejection in `editor.rs`.
  - Implement cached `probe_ffmpeg_capabilities` in `binaries.rs` and upgrade `transcoder.rs` to the unified pipeline (`DecoderRegistry` → Fast-Path A `DsfEncoder` / `WavPackDsdEncoder` for 1-bit DSD, or Path B `DsdFirDecimator` → `MasteringResampler` → `DitherQuantizer` → pure-Rust `Flac/WavRf64/Aiff/W64` or FFmpeg stdin-pipe `aac_at`/`aac_mf`/`aac`/`alac`/`wavpack`/`libopus`/`libmp3lame`), pulling source tags from `TrackDetail` + sibling disc-folder cover when transcoding `.iso`/`.dff` virtual tracks.

- [ ] **Step 4: Run `rv-db` & `rv-media` tests & Clippy**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-db -p rv-media
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-db -p rv-media --all-targets -- -D warnings
    ```
  - Expected: All PASS.

---

### Task 7: Tier-3 `rv-app` Orchestration & 10-Locale Catalog Parity (`rv-i18n`)

**Files:**
- Modify: `crates/rv-app/src/service.rs`
- Modify: `crates/rv-app/src/media_ops.rs`
- Modify: `crates/rv-app/src/playback_controller.rs`
- Modify: `crates/rv-app/src/spectrogram_ops.rs`
- Modify: `crates/rv-app/src/transcode_queue.rs`
- Modify: `crates/rv-app/src/dispatch.rs`
- Modify: `messages/parts/settings.en-US.json` (+ other 9 `settings.<locale>.json` files)
- Modify: `crates/plugins/player/messages/player.en-US.json` (+ other 9 `player.<locale>.json` files)
- Modify: `crates/plugins/transcode/messages/transcode.en-US.json` (+ other 9 `transcode.<locale>.json` files)

**Interfaces:**
- Consumes: Tasks 1–6 APIs across `rv_core`, `rv_audio`, `rv_media`
- Produces from `rv_app`:
  - `EnqueueTranscodeInput` & `TranscodeJobRecord` extended with `pub mastering: TranscodeMasteringOptions`
  - `PlaybackUiSnapshot` exposing `volume_locked: bool` and `volume_lock_reason: Option<BitPerfectLockReason>`
  - Live `AppService` propagation of `sacd_area_preference` into scans/imports, `encoder_preferences` + `mastering` into transcode jobs, `VirtualSubtrackLocator` into `TrackResolver` & `spectrogram_ops`, and exclusive/DSD/multichannel/MQA settings into `AudioPlayer` (preventing `set_volume` RPC/UI mutations from overriding hardware `0 dBFS` while `volume_locked` is engaged, while still persisting user's desired PCM volume preference).

- [ ] **Step 1: Write failing `rv-app` end-to-end SACD playback/transcode/spectrogram & `rv-i18n` catalog tests**
  - In `crates/rv-app/src/tests/e2e.rs`:
    - `sacd_iso_import_resolves_subtracks_for_playback_spectrogram_cover_and_queued_mastering_transcode`
    - `patching_exclusive_and_dsd_settings_updates_live_player_signal_path`

- [ ] **Step 2: Run `rv-app` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-app sacd_iso_import`
  - Expected: FAIL.

- [ ] **Step 3: Wire `rv-app` services and update all 10 locale catalogs**
  - Update `service.rs` (`TrackResolver` using `AudioTrackSource::from_track_detail`), `media_ops.rs` (passing `sacd_area_preference`), `spectrogram_ops.rs` (passing `LogicalTrackSource.subtrack` and `DecoderPreferences`), `transcode_queue.rs` & `dispatch.rs` (forwarding `mastering`, `encoder_preferences`, `decoder_preferences`), and `playback_controller.rs`.
  - Add all new settings, signal-path, volume-lock, preset (`WavPack`, `DSF`, `AIFF`, `Wave64`), and mastering-option keys across all **10** locale JSON files in `messages/parts/settings.*.json`, `crates/plugins/player/messages/player.*.json`, and `crates/plugins/transcode/messages/transcode.*.json`.

- [ ] **Step 4: Run `rv-i18n`, `rv-app`, and `xtask` locale guardrails**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-i18n -p rv-app
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo run -q -p xtask -- guardrails
    ```
  - Expected: All PASS (10-locale parity Rule 4 reports 0 violations).

---

### Task 8: Tiers 6–7 GPUI UI (`Settings`, `rv-plugin-player`, `rv-plugin-transcode`) & Full Workspace Gate

**Files:**
- Modify: `crates/rv-ui/src/settings/general.rs`
- Modify: `crates/rv-ui/src/settings/search_index.rs`
- Modify: `crates/rv-ui/src/settings/playback/mod.rs`
- Modify: `crates/rv-ui/src/settings/playback/output_section.rs`
- Create: `crates/rv-ui/src/settings/playback/exclusive_dsd_section.rs`
- Modify: `crates/rv-ui/src/settings/playback/dsp_codec_section.rs`
- Create: `crates/rv-ui/src/settings/playback/encoder_section.rs`
- Modify: `crates/plugins/player/src/lib.rs`
- Modify: `crates/plugins/player/src/signal_path.rs`
- Modify: `crates/plugins/transcode/src/state.rs`
- Modify: `crates/plugins/transcode/src/dispatch_view.rs`
- Modify: `crates/rv-ui/src/settings/tests.rs`
- Modify: `crates/rv-ui/tests/plugins/player.rs`
- Modify: `crates/rv-ui/tests/plugins/transcode.rs`

**Interfaces:**
- Stable component IDs produced for UI tests & accessibility:
  - `Settings → General`: `sacd-area-preference` (`FieldRow`), `settings-sacd-area-select` (`compact_select`)
  - `Settings → Playback`:
    - `output-access-mode` (`settings-output-access-shared`, `settings-output-access-exclusive`, `settings-output-access-bit-perfect`)
    - `dsd-transport-mode` (`settings-dsd-transport-auto`, `settings-dsd-transport-dop`, `settings-dsd-transport-pcm`)
    - `dac-switch-delay` (`settings-dac-delay-select`)
    - `multichannel-policy` (`settings-multichannel-policy-select`)
    - `mqa-passthrough` (`settings-mqa-passthrough-switch`)
    - `settings-decoder-dsd-select` inside `settings-decoders-disclosure`
    - `encoders` (`FieldRow`/host), `settings-encoders-disclosure`, `settings-encoder-flac-select`, `settings-encoder-aac-select`, `settings-encoder-pcm-select`
  - `rv-plugin-player`: `player-volume-lock-badge` (shown when `volume_locked == true`, disabling volume slider thumb interaction), Signal Path v2 rows/badges (`player-signal-path-transport-badge`, `player-signal-path-mqa-badge`, `player-signal-path-lock-row`, `player-signal-path-dsd-pcm-row`)
  - `rv-plugin-transcode`: new preset cards `transcode-preset-wavpack`, `transcode-preset-dsf`, `transcode-preset-aiff`, `transcode-preset-w64`; `transcode-mastering-disclosure`, `transcode-target-rate-select`, `transcode-target-depth-select`, `transcode-dither-select`

- [ ] **Step 1: Read `.agents/skills/ui-component-primitives/SKILL.md` and write failing GPUI UI tests**
  - In `crates/rv-ui/src/settings/tests.rs`:
    - `general_sacd_area_and_playback_exclusive_dsd_encoder_controls_persist_and_pass_rtl_geometry`: test switching `sacd-area-preference`, `output-access-mode`, `dsd-transport-mode`, `dac-switch-delay`, expanding `settings-decoders-disclosure` & `settings-encoders-disclosure`, and run `assert_no_unexpected_text_overlap` / `assert_visible_not_clipped` across `en-US`, `zh-Hans`, and `ar`.
  - In `crates/rv-ui/tests/plugins/player.rs`:
    - `player_volume_lock_badge_and_signal_path_dsd_mqa_badges_render_cleanly_across_locales_and_rtl`
  - In `crates/rv-ui/tests/plugins/transcode.rs`:
    - `transcode_dispatch_renders_11_presets_and_mastering_disclosure_forwards_options_to_queue`

- [ ] **Step 2: Run UI tests to verify failure**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --lib settings::tests::general_sacd_area
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test plugins
    ```
  - Expected: FAIL (new controls, badges, preset cards, and mastering disclosure missing).

- [ ] **Step 3: Implement GPUI Settings, Player Volume Lock / Signal Path v2 & Transcode Mastering UI**
  - Implement all controls using `rv-ui-kit` primitives (`FieldRow`, `SectionHeader`, `segmented_tabs_control`, `compact_select`, `MonoSwitch`, `Disclosure`, `SelectableCard`, `StatusBadge`, `AnchoredPopover` with zero nested selects), keeping `.test_support()` strictly before `.track_focus()` and every UI `.rs` file well below `1200` non-test lines.

- [ ] **Step 4: Run targeted UI tests, offscreen GPU rendering suite, and full `scripts/guardrails.sh --full` gate**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --lib settings::tests
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test plugins
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test rendering
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 bash scripts/guardrails.sh --full
    ```
  - Expected: `scripts/guardrails.sh --full` exits `0` (all `xtask` rules, 5-target Clippy, `cargo machete`, `cargo deny`, FFmpeg build script verification, workspace `nextest`, plugin UI `nextest`, GPU `rendering`, and `rustdoc` pass with 0 warnings/failures).
