# Hi-Fi Audio Architecture Overhaul (Project 1/3: Codec/DSP/Playback Decoupling, Switchable Decoders, 64-Bit Sinc SRC/Dither, Device Selection & True Gapless) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Decouple Reelvox's audio stack into Tier-1 `rv-codec` (built-in user-switchable native-bit-depth decoders + `RF64/W64` + `DtsWavGuard`) and Tier-1 `rv-dsp` (end-to-end 64-bit `f64` `rubato` polyphase Sinc resampling, `ChannelMixer`, and TPDF/Shibata dithering), remove `rodio`, add embedded `CUESHEET` expansion and in-place tag editing/undo in `rv-media`, and upgrade `rv-audio`, `Settings → Playback`, and `rv-plugin-player` with output device switching, disconnect auto-pause, sample-exact True Gapless playback, and a live Signal Path popover.

**Architecture:** `rv-core` (Tier 0) defines pure data contracts (`AudioSampleFormat`, `AudioStreamSpec`, `DecoderPreferences`, `ResamplerPhaseMode`, `DitherMode`, `AudioOutputDeviceInfo`, `SignalPathSnapshot`). `rv-codec` (Tier 1) owns format probing, `DtsWavGuard`, `SymphoniaDecoder`, `Rf64W64PcmDecoder`, and raw-bit-depth `FfmpegSidecarDecoder` with zero device/output knowledge; `rv-dsp` (Tier 1) owns pure deterministic `f64` sample conversion, channel mixing, `rubato` Sinc resampling, `BiquadEqBank`, and `DitherQuantizer` with zero I/O. `rv-audio` (Tier 2) drives `cpal` devices over lock-free `f64` `rtrb` rings (`assert_no_alloc` on the render callback) with single-period `GaplessAfterCurrent` splicing, while `rv-media` (Tier 2) expands and edits embedded `CUESHEET` tracks in-place with atomic undo.

**Tech Stack:** Rust edition 2024 (`#![forbid(unsafe_code)]` outside `rv-taglib`), `symphonia 0.5.5`, `rubato 5.0`, `cpal 0.18.2`, `rtrb 0.4.1`, `rv-taglib` (TagLib `2.3.2`), external LGPL `2.1+` FFmpeg `9.0.2` sidecars, `gpui-kit 0.13.0` (`rv-ui-kit` primitives), `rv-i18n` (10 locales), `xtask` guardrails, `cargo nextest`.

**Spec:** `docs/superpowers/specs/2026-12-12-hifi-codec-decoupling-design.md`

## Global Constraints

- Prefix all `cargo` commands with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`.
- `#![forbid(unsafe_code)]` at crate root of every crate except `crates/rv-taglib` (Rule 2); `[lints] workspace = true` and `license.workspace = true` on every member crate (Rule 1).
- Tier-1 crates (`rv-i18n`, `rv-db`, `rv-secrets`, `rv-codec`, `rv-dsp`) depend only on Tier 0 (`rv-core`); zero cross-dependencies within Tier 1 or Tier 2 (Rule 1).
- `rv-codec` and `rv-audio` must never search `PATH` or environment variables for `ffmpeg`; `ffmpeg_path: Option<PathBuf>` is resolved by `rv-media::binaries` and injected by callers (`AGENTS.md §6`).
- Zero `rodio` dependency anywhere in `Cargo.toml`; zero remaining references to `LinearResampleSource`, `is_native_rodio_format`, `PlaybackSettings::transcode_fallback`, `PlayerStateSnapshot::is_transcoded`, or `player.transcodingPreview`.
- `RtOutput::render` must execute with zero heap allocations/deallocations, zero locks, and zero syscalls (`assert_no_alloc` enforced).
- Zero production `.unwrap()` or `panic!()`; every UI production `.rs` file `<= 1200` non-test lines (Rule 3); `.test_support()` strictly before `.track_focus(&handle)` (Rule 3).
- Zero nested floating popups inside `AnchoredPopover`; all UI sizing/typography/colors strictly via `rv_ui_kit::theme::metrics::*` and `MonoTheme` tokens (Rules 5 & 9).
- All 10 locales (`en-US`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`, `ja`, `ko`, `ar`, `es`, `fr`, `ru`) must stay key- and `{placeholder}`-identical (Rule 4).

## Review Focus

1. **DTS-in-WAV with leading CD pre-gap silence vs. loud music PCM**: Real DTS-CD rips often carry `16–64 KiB` of leading `0x00` pre-gap silence before the first 14-bit LE DTS syncword (`0xFF1F00E8`), while normal loud PCM music can contain an isolated 4-byte magic sequence by coincidence. `DtsWavGuard` must skip up to `256 KiB` of leading zero frames and verify `>= 2` consecutive valid sync headers at a consistent frame byte stride — pinned in Task 3.
2. **Editing & undoing a FLAC containing only RFC 9639 binary `METADATABLOCK_CUESHEET` (Block 5)**: Editing a subtrack of a binary-Block-5-only FLAC must synthesize canonical CUE text into `properties["CUESHEET"]` and refresh all sibling subtracks; calling `undo_edit_batch` must clear the synthesized text `CUESHEET` property and restore the original Block-5 fallback subtrack rows without orphaning or duplicating `track_key`s — pinned in Task 5.
3. **True Gapless mid-period splice at non-tile-aligned frame boundaries + manual skip preemption**: Ending Track A at an odd frame index (e.g. frame `183` of `512`, not divisible by `STEREO_TILE_FRAMES = 32`) must splice Track B's frame `0` into slot `183` of the same callback buffer with zero allocations and zero silent samples; and a manual `VoiceHandoff::Immediate` skip arriving while Track B sits pre-queued as `GaplessAfterCurrent` must retire Track B cleanly without leaking samples of B before C — pinned in Task 6.
4. **Unplugged saved USB DAC on startup and yanked DAC mid-song**: When `PlaybackSettings.output_device_id` names an offline device or the active stream fires a disconnect error with `pause_on_device_disconnect == true`, `OutputEngine` must immediately transition to `PlayerStatus::Paused` preserving exact `current_time` without falling back to built-in speakers, while Settings marks the missing device as disconnected and allows switching to `"System Default"` — pinned in Task 6 & Task 8.
5. **10-locale / RTL (`Locale::Ar`) & `320×56` minimum slim-bar geometry**: `player-signal-path-trigger` must preserve all four `player-spec-*` IDs in wide layouts, collapse to an `Xs` icon button on medium panes (`W >= 380px`), hide cleanly below `380px` so `320×56` slim bars never clip or overlap, and render `player-signal-path-popover` and `Settings → Playback` cleanly across LTR and RTL (`ar`) — pinned in Task 8.

---

### Task 1: Shared Contracts (`rv-core`), Tier-1 Crate Scaffolding & Guardrail Wiring

**Files:**
- Create: `crates/rv-core/src/audio.rs`
- Modify: `crates/rv-core/src/lib.rs`
- Modify: `crates/rv-core/src/settings.rs`
- Create: `crates/rv-codec/Cargo.toml`
- Create: `crates/rv-codec/src/lib.rs`
- Create: `crates/rv-dsp/Cargo.toml`
- Create: `crates/rv-dsp/src/lib.rs`
- Modify: `Cargo.toml`
- Modify: `xtask/src/rules/dag.rs`
- Modify: `scripts/build-ffmpeg/components.env`
- Modify: `.config/nextest.toml`

**Interfaces:**
- Produces from `rv_core`:
  - `AudioSampleFormat { S16, S24, S32, F32, F64 }` (`bits(self) -> u8`, `is_integer(self) -> bool`)
  - `AudioStreamSpec { pub sample_rate: u32, pub channels: u16, pub sample_format: AudioSampleFormat, pub bits_per_sample: Option<u8> }`
  - `DecoderBackendId { Symphonia, FfmpegSidecar }`
  - `DecoderEnginePreference { Auto, Symphonia, FfmpegSidecar }`
  - `DecoderPreferences { pub lossless_pcm: DecoderEnginePreference, pub uncompressed_pcm: DecoderEnginePreference, pub lossy_audio: DecoderEnginePreference, pub auto_fallback: bool }` (`Default` sets all to `Auto` and `auto_fallback = true`)
  - `ResamplerPhaseMode { LinearPhase, MinimumPhase, GentleRollOff }`
  - `DitherMode { Off, Tpdf, Shibata }`
  - `AudioOutputDeviceInfo { pub id: String, pub name: String, pub is_system_default: bool, pub default_sample_rate: Option<u32>, pub default_channels: Option<u16>, pub default_sample_format: Option<String> }`
  - `SignalPathChannelMix { pub from_channels: u16, pub to_channels: u16 }`
  - `SignalPathResampler { pub from_hz: u32, pub to_hz: u32, pub phase: ResamplerPhaseMode }`
  - `SignalPathSnapshot { pub bit_perfect_integer: bool, pub source_summary: String, pub decoder_backend: DecoderBackendId, pub fallback_engaged: bool, pub dts_in_wav_detected: bool, pub internal_precision: String, pub channel_mix: Option<SignalPathChannelMix>, pub resampler_active: Option<SignalPathResampler>, pub replay_gain_centi_db: Option<i32>, pub eq_active_bands: u8, pub volume_percent: u8, pub dither_applied: Option<DitherMode>, pub output_device_name: String, pub output_format_summary: String }`
  - Updated `PlaybackSettings` (`Clone, PartialEq` — note `output_device_id: Option<String>` makes `PlaybackSettings` `Clone` rather than `Copy`; update callers that previously copied `PlaybackSettings` by value to `.clone()`):
    ```rust
    pub struct PlaybackSettings {
        pub volume: f64,
        #[serde(deserialize_with = "Option::deserialize")]
        pub cache_limit_bytes: Option<i64>,
        #[serde(default)]
        pub mode: PlaybackMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub output_device_id: Option<String>,
        #[serde(default = "default_true")]
        pub pause_on_device_disconnect: bool,
        #[serde(default = "default_true")]
        pub gapless_enabled: bool,
        #[serde(default)]
        pub resampler_phase: ResamplerPhaseMode,
        #[serde(default)]
        pub dither_mode: DitherMode,
        #[serde(default)]
        pub decoder_preferences: DecoderPreferences,
    }
    ```
    *(Temporarily add a `pub const fn legacy_fallback_enabled(&self) -> bool { self.decoder_preferences.auto_fallback }` helper if needed so `rv-app` and `rv-ui` compile cleanly between Task 1 and Tasks 7–8, then remove it in Task 7.)*

- [ ] **Step 1: Write failing contract & DAG unit tests**
  - In `crates/rv-core/src/lib.rs` (`contract_tests`), add `playback_settings_roundtrips_new_fields_and_ignores_legacy_transcode_fallback`:
    ```rust
    let legacy: PlaybackSettings = serde_json::from_value(json!({
        "volume": 0.8,
        "transcodeFallback": false,
        "cacheLimitBytes": 536870912,
        "mode": "sequential"
    })).unwrap();
    assert_eq!(legacy.output_device_id, None);
    assert!(legacy.pause_on_device_disconnect);
    assert!(legacy.gapless_enabled);
    assert_eq!(legacy.resampler_phase, ResamplerPhaseMode::LinearPhase);
    assert_eq!(legacy.dither_mode, DitherMode::Tpdf);
    assert_eq!(legacy.decoder_preferences.lossless_pcm, DecoderEnginePreference::Auto);
    assert!(legacy.decoder_preferences.auto_fallback);
    ```
  - In `xtask/src/rules/dag.rs` (`tests`), update `valid_meta()` to include `rv-codec` and `rv-dsp` at Tier 1 and assert peer dependency `rv-codec -> rv-dsp` or `rv-dsp -> rv-db` fails with `"layering violation"`.

- [ ] **Step 2: Run tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core -p xtask`
  - Expected: FAIL (`PlaybackSettings` still requires `transcodeFallback` and lacks new types; `xtask` lacks `rv-codec` / `rv-dsp`).

- [ ] **Step 3: Implement `rv-core` contracts, scaffold `rv-codec` & `rv-dsp`, and update workspace manifests / guardrails**
  - Implement `crates/rv-core/src/audio.rs` and re-export from `crates/rv-core/src/lib.rs`; update `PlaybackSettings` in `crates/rv-core/src/settings.rs` and update `.playback` copies in `rv-app` / `rv-ui` to `.playback.clone()`.
  - Add `crates/rv-codec` and `crates/rv-dsp` to root `Cargo.toml` (`members`, `default-members`, `[workspace.dependencies]`), adding workspace dependencies `symphonia = { version = "0.5.5", default-features = false, features = ["aac", "adpcm", "aiff", "alac", "caf", "flac", "isomp4", "mkv", "mp3", "ogg", "pcm", "vorbis", "wav", "opt-simd"] }` and `rubato = { version = "5.0", default-features = false, features = ["fft_resampler"] }`.
  - Register `("rv-codec", 1)` and `("rv-dsp", 1)` in `xtask/src/rules/dag.rs` (`CRATE_TIERS` and `REQUIRED_NON_UI_CRATES`).
  - Update `scripts/build-ffmpeg/components.env`:
    - `FFMPEG_DEMUXERS`: append `,ac3,dts,eac3,spdif`
    - `FFMPEG_DECODERS`: append `,ac3,dca,eac3`
    - `FFMPEG_ENCODERS`: append `,pcm_s32le,pcm_f64le`
    - `FFMPEG_MUXERS`: append `,pcm_s16le,pcm_s24le,pcm_s32le,pcm_f64le`
    - `FFMPEG_PARSERS`: append `,ac3,dca`
  - Update `.config/nextest.toml` `media-tools` filter to include `| (package(=rv-codec) & test(/^(ffmpeg|parity)::/))`.

- [ ] **Step 4: Verify tests, guardrails, and FFmpeg build-script checks pass**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core -p xtask -p rv-codec -p rv-dsp
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo run -q -p xtask -- guardrails
    bash scripts/build-ffmpeg/tests/test-build-scripts.sh
    bash scripts/build-ffmpeg/tests/test-configure-stamp.sh
    ```
  - Expected: All PASS.

---

### Task 2: 64-Bit `rv-dsp` Crate (`ChannelMixer`, `MasteringResampler`, `BiquadEqBank`, `DitherQuantizer`)

**Files:**
- Modify: `crates/rv-dsp/Cargo.toml`
- Modify: `crates/rv-dsp/src/lib.rs`
- Create: `crates/rv-dsp/src/convert.rs`
- Create: `crates/rv-dsp/src/channel_mixer.rs`
- Create: `crates/rv-dsp/src/resampler.rs`
- Create: `crates/rv-dsp/src/eq.rs`
- Create: `crates/rv-dsp/src/dither.rs`

**Interfaces:**
- Consumes from `rv_core`: `AudioSampleFormat`, `DitherMode`, `ResamplerPhaseMode`.
- Produces from `rv_dsp`:
  - `pub const INLINE_CHANNELS: usize = 8;`
  - `SampleSlice<'a> { S16(&'a [i16]), S24(&'a [i32]), S32(&'a [i32]), F32(&'a [f32]), F64(&'a [f64]) }`
  - `pub fn samples_to_f64(src: SampleSlice<'_>, dst: &mut [f64]) -> usize`
  - `ChannelMixer`:
    - `ChannelMixer::new(in_channels: u16, out_channels: u16) -> Result<Self, DspError>`
    - `pub fn is_identity(&self) -> bool`
    - `pub fn process_interleaved(&self, src: &[f64], dst: &mut [f64]) -> usize` (returns output frame count; zero heap allocations)
  - `MasteringResampler`:
    - `MasteringResampler::new(in_rate: u32, out_rate: u32, channels: u16, phase: ResamplerPhaseMode, chunk_frames: usize) -> Result<Self, DspError>`
    - `pub fn is_bypass(&self) -> bool`
    - `pub fn input_frames_next(&self) -> usize`
    - `pub fn process_interleaved(&mut self, input: &[f64], is_eof: bool, out: &mut Vec<f64>) -> Result<usize, DspError>` (reuses internal planar buffers with zero heap allocation once `out` has capacity)
    - `pub fn reset(&mut self)`
  - Migrated & `f64`-upgraded EQ/ReplayGain types (exact API parity with `crates/rv-audio/src/dsp.rs` plus native `f64` block processing):
    - `BiquadEqBank` (adds `pub fn process_block_f64(&mut self, samples: &mut [f64])` alongside existing `f32` wrapper), `EqBand`, `EqPlan`, `DspError`, `ReplayGainMode`, `ReplayGainSettings`, `SmoothedGain`, `DENORMAL_FLUSH_THRESHOLD`, `IDENTITY_GAIN_EPSILON_DB`, `MAX_EQ_BANDS`, `DEFAULT_SMOOTH_FRAMES`, `compute_pcm_rms`, `compute_pcm_rms_f64`, `db_to_linear_f64`, `db_to_linear_f32`.
  - `DitherQuantizer`:
    - `DitherQuantizer::new(mode: DitherMode, sample_rate: u32, channels: usize, seed: u64) -> Self`
    - `pub fn set_mode(&mut self, mode: DitherMode, sample_rate: u32)`
    - `pub fn quantize_to_i16(&mut self, src: &[f64], dst: &mut [i16])`
    - `pub fn quantize_to_i24_i32(&mut self, src: &[f64], dst: &mut [i32])` (signed 24-bit in `[-8_388_608, 8_388_607]`)
    - `pub fn quantize_to_i32(&mut self, src: &[f64], dst: &mut [i32])`
    - `pub fn convert_to_f32(src: &[f64], dst: &mut [f32])` (with `1e-30` subnormal flush)

- [ ] **Step 1: Write failing acoustic & zero-allocation unit tests in `crates/rv-dsp`**
  - `convert`: `S16::MIN (-32768) -> -1.0`, `S24 (-8_388_608) -> -1.0`, `S32::MIN -> -1.0`, `0 -> 0.0`.
  - `channel_mixer`: `1 -> 2` duplicates mono identically; `6 (5.1: L, R, C, LFE, SL, SR) -> 2` preserves a Center-only `1.0` tone equally on `L` and `R` (`> 0.3` linear amplitude) and rejects LFE-only energy; `2 -> 8` places stereo on `Ch0/Ch1` and `0.0` on `Ch2..Ch8`; runs inside `assert_no_alloc`.
  - `resampler`: `44_100 -> 48_000` and `96_000 -> 48_000` on `1 kHz` + `18 kHz` sine waves across all three `ResamplerPhaseMode`s: passband gain error `< 0.05 dB`, stopband/aliasing rejection `> 120 dB`, and steady-state `process_interleaved` allocates `0` bytes under `assert_no_alloc`; `48_000 -> 48_000` reports `is_bypass() == true`.
  - `dither`: `-90 dBFS` `1 kHz` `f64` sine wave quantized to `i16` (`44.1 kHz`): `DitherMode::Off` exhibits harmonic distortion spurs `> 10 dB` above noise floor, `DitherMode::Tpdf` eliminates harmonic spurs (`< 2 dB` above flat floor), `DitherMode::Shibata` lowers `2–5 kHz` noise power by `>= 8 dB` relative to `Tpdf`, and all quantize calls allocate `0` bytes under `assert_no_alloc`.

- [ ] **Step 2: Run `rv-dsp` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-dsp`
  - Expected: FAIL.

- [ ] **Step 3: Implement `convert.rs`, `channel_mixer.rs`, `resampler.rs`, `eq.rs`, and `dither.rs`**
  - In `resampler.rs`, configure `rubato` `SincFixedIn<f64>` (or `FftFixedIn<f64>` for `LinearPhase` synchronous ratios + `SincFixedIn<f64>` with asymmetric/windowed parameters for `MinimumPhase` / `GentleRollOff`) with pre-allocated `Vec<Vec<f64>>` planar scratch buffers sized at construction.
  - In `dither.rs`, store inline PRNG state (`Xoshiro256PlusPlus` seeded deterministically) and inline `[ [f64; 16]; INLINE_CHANNELS ]` error-feedback history ring with standard 9-tap `44.1 / 48 kHz` Shibata coefficients (falling back automatically to 1-LSB `Tpdf` when `sample_rate > 48_000` or target depth `>= 24`).
  - Move `crates/rv-audio/src/dsp.rs` implementation + its existing unit tests into `crates/rv-dsp/src/eq.rs` and add `process_block_f64`.

- [ ] **Step 4: Run `rv-dsp` tests and `cargo deny` check**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-dsp
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo deny check licenses bans
    ```
  - Expected: All tests and `cargo deny` PASS.

---

### Task 3: Pure-Rust Native Decoders & Safety Guards in `rv-codec` (`Symphonia`, `RF64/W64`, `DtsWavGuard`)

**Files:**
- Modify: `crates/rv-codec/Cargo.toml`
- Modify: `crates/rv-codec/src/lib.rs`
- Create: `crates/rv-codec/src/error.rs`
- Create: `crates/rv-codec/src/buffer.rs`
- Create: `crates/rv-codec/src/dts_guard.rs`
- Create: `crates/rv-codec/src/rf64_w64.rs`
- Create: `crates/rv-codec/src/symphonia_dec.rs`

**Interfaces:**
- Consumes from `rv_core`: `AudioSampleFormat`, `AudioStreamSpec`, `DecoderBackendId`.
- Produces from `rv_codec`:
  - `CodecErrorCode { Io, UnsupportedFormat, UnsupportedBitstreamInWav, Corrupt, SeekFailed, Cancelled, SidecarUnavailable }`
  - `CodecError { pub code: CodecErrorCode, pub message: String }`
  - `LogicalTrackSource { pub path: PathBuf, pub container_hint: Option<String>, pub codec_hint: Option<String>, pub cue_start_ms: Option<i64>, pub cue_end_ms: Option<i64> }`
  - `SampleBuffer { S16(Vec<i16>), S24(Vec<i32>), S32(Vec<i32>), F32(Vec<f32>), F64(Vec<f64>) }` (`format(&self) -> AudioSampleFormat`, `frames(&self, channels: u16) -> usize`, `clear(&mut self)`)
  - `AudioDecoder` trait:
    - `fn spec(&self) -> &AudioStreamSpec`
    - `fn backend_id(&self) -> DecoderBackendId`
    - `fn total_frames(&self) -> Option<u64>`
    - `fn is_dts_in_wav(&self) -> bool { false }`
    - `fn read_chunk(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError>`
    - `fn seek_to_frame(&mut self, target_frame: u64) -> Result<u64, CodecError>`
  - `WavBitstreamKind { DtsRaw, Iec61937Spdif }`
  - `pub fn sniff_wrapped_bitstream_in_wav(path: &Path) -> io::Result<Option<WavBitstreamKind>>`
  - `pub fn open_rf64_or_w64(source: &LogicalTrackSource) -> Result<Option<Box<dyn AudioDecoder>>, CodecError>`
  - `pub fn open_symphonia(source: &LogicalTrackSource) -> Result<Box<dyn AudioDecoder>, CodecError>`

- [ ] **Step 1: Write failing unit tests for `DtsWavGuard`, `Rf64W64PcmDecoder`, and `SymphoniaDecoder`**
  - **Review Focus #1 (`dts_guard`)**:
    - Synthesize a `44.1 kHz / 16-bit` RIFF WAV with `32 KiB` of leading `0x00` silence followed by 3 valid 14-bit LE DTS frames (`0xFF, 0x1F, 0x00, 0xE8, 0xF1, 0x07` + consistent frame size header) → asserts `Some(WavBitstreamKind::DtsRaw)`.
    - Synthesize a WAV with IEC-61937 preamble (`0x72, 0xF8, 0x1F, 0x4E` LE) → asserts `Some(WavBitstreamKind::Iec61937Spdif)`.
    - Synthesize a full-scale `16-bit` sine WAV containing a single isolated `0xFF, 0x1F, 0x00, 0xE8` 4-byte sequence mid-stream without a matching second frame header → asserts `None` (zero false positive).
  - **`rf64_w64`**:
    - Synthesize an `RF64` (`ds64` chunk + `24-bit` PCM frames) and a Sony `Wave64` (`.w64` GUID header + `32-bit float` frames), verify exact `SampleBuffer::S24` / `F32` values, CUE sub-range `[start_ms, end_ms)` slicing, and `seek_to_frame`.
  - **`symphonia_dec`**:
    - Decode TagLib / synthesized `16-bit` & `24-bit` WAV, AIFF (`taglib/tests/data/empty.aiff`), CAF, FLAC, Ogg Vorbis (`empty.ogg`), AAC (`empty1s.aac`), and MP3: verify `24-bit` files yield `SampleBuffer::S24` (never coerced to `F32`), and verify CUE slice `[250 ms, 750 ms]` returns exact expected frame count `round(0.500 * sr)` and seeks relative to `cue_start_frame`.

- [ ] **Step 2: Run `rv-codec` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-codec`
  - Expected: FAIL.

- [ ] **Step 3: Implement `dts_guard.rs`, `rf64_w64.rs`, and `symphonia_dec.rs`**
  - In `dts_guard.rs`: locate the `data` chunk of RIFF/RF64/W64 WAVs, skip leading `0x00` bytes up to `256 * 1024`, then scan a `16 KiB` window checking the 4 DTS syncwords (parsing `FSIZE` from the DTS frame header to verify the next syncword lands at `offset + frame_bytes`) and IEC-61937 `Pa/Pb` syncwords (`offset + Pc/Pd` burst stride).
  - In `rf64_w64.rs`: parse `RF64`/`BW64` (`ds64` 64-bit data size) and Sony `.w64` (`riff`/`wave`/`fmt `/`data` 16-byte GUIDs + 64-bit 8-byte-aligned chunk sizes), mapping PCM format tags (`1 = int`, `3 = float`, `0xFFFE = extensible` subformat) directly to `S16 / S24 / S32 / F32 / F64` with `O(1)` byte-offset seeking and CUE frame clamping.
  - In `symphonia_dec.rs`: open `BufReader::with_capacity(64 * 1024, file)` in `MediaSourceStream`, map `AudioBufferRef` variants directly into interleaved `SampleBuffer` without float intermediate conversion, honor packet `trim_start` / `trim_end` gapless metadata, and apply sample-exact `[cue_start_frame, cue_end_frame)` seeking and EOF truncation.

- [ ] **Step 4: Run `rv-codec` pure-Rust tests**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-codec`
  - Expected: PASS.

---

### Task 4: Raw-Bit-Depth `FfmpegSidecarDecoder` & Switchable `DecoderRegistry` (`rv-codec`)

**Files:**
- Create: `crates/rv-codec/src/cancel.rs`
- Create: `crates/rv-codec/src/ffmpeg.rs`
- Create: `crates/rv-codec/src/registry.rs`
- Modify: `crates/rv-codec/src/lib.rs`

**Interfaces:**
- Consumes: Task 1 `DecoderPreferences`, `DecoderEnginePreference`, `DecoderBackendId`; Task 3 `AudioDecoder`, `LogicalTrackSource`, `SampleBuffer`, `WavBitstreamKind`.
- Produces from `rv_codec`:
  - `DecodeCancelToken` (event-driven async + sync cancel flag, migrated cleanly from `rv-audio::decoder::DecodeCancelToken`)
  - `CodecOpenOptions { pub preferences: DecoderPreferences, pub known_spec: Option<AudioStreamSpec>, pub ffmpeg_path: Option<PathBuf>, pub ffprobe_path: Option<PathBuf>, pub cancel: Option<DecodeCancelToken> }`
  - `OpenedDecoder { pub decoder: Box<dyn AudioDecoder>, pub fallback_engaged: bool, pub dts_in_wav_detected: bool }`
  - `DecoderTelemetry { pub ffmpeg_processes_spawned: u64, pub ffmpeg_processes_reaped: u64, pub ffmpeg_processes_active: u64, pub ffmpeg_frames_decoded: u64 }` + `pub fn decoder_telemetry() -> DecoderTelemetry`
  - `DecoderRegistry::open(source: &LogicalTrackSource, options: &CodecOpenOptions) -> Result<OpenedDecoder, CodecError>`

- [ ] **Step 1: Write failing parity, switching, fallback, and DTS-handoff tests (`crates/rv-codec/src/{ffmpeg,registry}.rs`)**
  - `parity::symphonia_and_ffmpeg_produce_bit_identical_pcm_for_16_and_24_bit_lossless`: synthesize `16-bit` and `24-bit` WAV & FLAC files (including a CUE range `[100 ms, 450 ms]`), open once with `DecoderEnginePreference::Symphonia` and once with `DecoderEnginePreference::FfmpegSidecar`, drain all chunks, and assert **identical `AudioSampleFormat` (`S16` / `S24`), identical frame counts, and bit-for-bit identical integer sample vectors**.
  - `registry::dts_in_wav_overrides_symphonia_preference_and_never_falls_back_to_pcm`: with `uncompressed_pcm = Symphonia` and `ffmpeg_path = None`, opening a DTS-wrapped WAV returns `Err(CodecErrorCode::SidecarUnavailable | UnsupportedBitstreamInWav)` (never opens `SymphoniaDecoder` as raw PCM!).
  - `registry::corrupt_header_engages_auto_fallback_when_enabled`: a file with `.flac` extension containing valid Ogg Opus bytes (which `Symphonia` FLAC/Ogg rejects) fails when `auto_fallback = false`, and succeeds via `FfmpegSidecar` with `fallback_engaged == true` when `auto_fallback = true`.
  - `ffmpeg::rapid_drop_and_seek_reap_every_child_process`: rapid open/read/seek/drop leaves `decoder_telemetry().ffmpeg_processes_active == 0`.

- [ ] **Step 2: Run `rv-codec` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-codec`
  - Expected: FAIL.

- [ ] **Step 3: Implement `cancel.rs`, `ffmpeg.rs`, and `registry.rs`**
  - In `ffmpeg.rs`:
    - Determine stream `(sample_rate, channels, raw_format)` from `options.known_spec` or lightweight cached `ffprobe` JSON query (`codec_name`, `sample_rate`, `channels`, `bits_per_raw_sample`, `sample_fmt`), mapping `16-bit -> s16le` (`SampleBuffer::S16`), `24-bit -> s24le` (`3 bytes/sample` sign-extended to `SampleBuffer::S24`), `32-bit int -> s32le` (`SampleBuffer::S32`), `64-bit float -> f64le` (`SampleBuffer::F64`), and lossy/float/DSD -> `f32le` (`SampleBuffer::F32`).
    - Do **not** pass `-ar` (preserve native sample rate); only pass `-ac 8` if source channels `> 8`. When `WavBitstreamKind` is `DtsRaw` or `Iec61937Spdif`, pass `-f dts` or `-f spdif` before `-i`.
    - For `seek_to_frame(target_frame)`, use hybrid seek (`-ss` coarse pre-roll `2.0s` before `-i` + exact post-`-i` frame trim, matching `transcoder.rs`'s sample-accurate seek pattern) and reap the prior child via deterministic `start_kill() + wait()` before spawning the new seek stream.
  - In `registry.rs`:
    - Classify `source` into `LosslessPcm` (`flac`, `alac`), `UncompressedPcm` (`wav`, `rf64`, `bwf`, `w64`, `aiff`, `aif`, `caf`), `LossyAudio` (`mp3`, `aac`, `m4a`, `m4b`, `mp4`, `ogg`, `oga`, `vorbis`), or `SidecarOnly` (`opus`, `ape`, `wv`, `tak`, `tta`, `shn`, `mpc`, `wma`, `asf`, `dsf`, `dff`).
    - Run `sniff_wrapped_bitstream_in_wav` first on WAV/RF64/W64 files; otherwise try preferred engine first (`Rf64W64` → `Symphonia` for native, or `FfmpegSidecar`), and on open failure when `preferences.auto_fallback` is `true`, fall back to the alternate engine and set `fallback_engaged = true`.

- [ ] **Step 4: Run all `rv-codec` tests**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-codec`
  - Expected: All PASS (`ffmpeg_processes_active == 0` at exit).

---

### Task 5: Embedded `CUESHEET` Scan Expansion & In-Place Tag Editing / Undo (`rv-media`)

**Files:**
- Modify: `crates/rv-media/Cargo.toml` (add `rv-codec.workspace = true`, `rv-dsp.workspace = true`)
- Create: `crates/rv-media/src/flac_cuesheet.rs`
- Modify: `crates/rv-media/src/cue.rs`
- Modify: `crates/rv-media/src/scanner.rs`
- Modify: `crates/rv-media/src/metadata_edit.rs`
- Modify: `crates/rv-media/src/tests/cue_scan.rs`
- Modify: `crates/rv-media/src/tests/edit_batch.rs`

**Interfaces:**
- Produces in `rv_media::cue`:
  - `pub fn is_embedded_cue_row(path: &str, cue_path: Option<&str>) -> bool` (`cue_path == Some(path)`)
  - `pub fn parse_embedded_cue_sheet(audio_path: &Path, audio_size: i64, audio_mtime: i64, audio_meta: &EmbeddedCueAudioMeta, cue_text: &str) -> Result<CueSheet, CueError>`
  - `pub fn synthesize_cue_text_from_flac_block5(file_name: &str, sample_rate: u32, block: &FlacBinaryCueSheet) -> String`
- Produces in `rv_media` (`metadata_edit.rs`):
  - Seamless handling in `apply_track_edits` and `undo_edit_batch` whenever `is_embedded_cue_row(&row.path, row.cue_path.as_deref())` is `true` (supporting both CUE subtrack tag patches via `rewrite_cue_text` → TagLib `CUESHEET` property write AND parent-file cover edits, refreshing all sibling subtracks in SQLite, and restoring atomically on undo).

- [ ] **Step 1: Write failing embedded-CUE scan, edit, and undo tests (`cue_scan.rs` & `edit_batch.rs`)**
  - `cue_scan::embedded_cuesheet_expands_subtracks_inherits_cover_and_yields_to_external_cue`:
    - Create a multi-second FLAC with an embedded `CUESHEET` Vorbis Comment (3 tracks) and an embedded PNG cover → scan expands 3 subtracks (`cue_path == Some(flac_path)`), each carrying `has_cover == true` and parent `cover_hash`, while suppressing the standalone whole-album row.
    - Add an external `Album.cue` pointing at the same FLAC and re-scan → external `.cue` wins cleanly with 3 external-CUE rows and zero duplicate embedded-CUE rows.
    - Remove `CUESHEET` from a standalone-scanned FLAC (and vice versa) → incremental scan transitions cleanly between 1 standalone row and 3 embedded-CUE rows with zero stale rows.
  - **Review Focus #2 (`edit_batch::embedded_cuesheet_text_and_binary_block5_edit_and_atomic_undo`)**:
    - Batch-edit track 1 & track 3 titles/artists on a text-`CUESHEET` FLAC → parent audio stream PCM MD5 unchanged, both subtracks and untouched sibling track 2 updated in DB, `undo_edit_batch` restores original `CUESHEET` text and DB rows.
    - Construct a FLAC containing **only** an RFC 9639 binary `METADATABLOCK_CUESHEET` (Block Type 5, 2 tracks, no Vorbis `CUESHEET` tag) → scan produces fallback `Track 01` / `Track 02`; edit `Track 02` title to `"Moonlight"` → writes synthesized Vorbis Comment `CUESHEET` and updates DB; call `undo_edit_batch` → removes synthesized text `CUESHEET` tag and restores `Track 01` / `Track 02` rows cleanly without duplicate `track_key`s.

- [ ] **Step 2: Run targeted `rv-media` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-media embedded_cuesheet`
  - Expected: FAIL.

- [ ] **Step 3: Implement `flac_cuesheet.rs`, embedded CUE scanning, and in-place embedded CUE editing + undo**
  - In `flac_cuesheet.rs`: pure-Rust parser reading `fLaC` magic and iterating metadata block headers until `last_block` or block type `5` (`CueSheet`), extracting track numbers, 64-bit sample offsets (`INDEX 01`), ISRCs, and lead-out sample offset, plus `synthesize_cue_text_from_flac_block5`.
  - In `scanner.rs`: for standalone candidates not in `cue_suppressed`, look up case-insensitive `"CUESHEET"` in TagLib `properties` (falling back to `flac_cuesheet::read_flac_binary_cuesheet` on `.flac` files). On valid `>= 1` track parse, emit `cue_sheet_to_new_tracks` rows with `cue_path = Some(audio_path_str)` and parent `has_cover`/`cover_hash`, deleting any prior standalone `file:<path>` row (and conversely deleting prior embedded `cue:<audio_path>:*` rows if `CUESHEET` was removed from the file).
  - In `metadata_edit.rs`: group embedded-CUE edit plans by parent `row.path` under `GLOBAL_WRITE_GATE`; read prior `properties.get("CUESHEET")` (`Option<Vec<String>>`), rewrite all targeted `cue_track_no`s in one `rewrite_cue_text` pass (synthesizing base CUE text from Block 5 if `None`), write updated `CUESHEET` property (and optional `CoverEdit`) via `taglib`, re-upsert all sibling subtracks in `LibraryRepository`, and record `EmbeddedCueSnapshot { prior_cuesheet: Option<Vec<String>>, ... }` in the undo item so `undo_edit_batch` performs Decision #17's atomic sibling-copy restore and refreshes sibling rows.

- [ ] **Step 4: Run `rv-media` test suite**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-media`
  - Expected: All `rv-media` tests PASS.

---

### Task 6: `rv-audio` Overhaul — Remove `rodio`, `f64` Pipeline, Device Switching, Disconnect Guard, True Gapless & `spectrogram` Migration

**Files:**
- Modify: `Cargo.toml` (remove `rodio = "0.23.0"`)
- Modify: `crates/rv-audio/Cargo.toml` (remove `rodio`, add `rv-codec.workspace = true`, `rv-dsp.workspace = true`)
- Modify: `crates/rv-audio/src/lib.rs`
- Delete: `crates/rv-audio/src/dsp.rs` (re-export `rv_dsp::*` from `crates/rv-audio/src/lib.rs`)
- Delete: `crates/rv-audio/src/decoder/ffmpeg.rs` (replace `crates/rv-audio/src/decoder/mod.rs` with thin adapter over `rv_codec` if public `decode_audio_to_pcm` is retained, or migrate callers directly)
- Modify: `crates/rv-audio/src/cache/playback.rs`
- Modify: `crates/rv-audio/src/player/mod.rs`
- Modify: `crates/rv-audio/src/player/sources.rs`
- Modify: `crates/rv-audio/src/player/feed.rs`
- Modify: `crates/rv-audio/src/player/render.rs`
- Modify: `crates/rv-audio/src/player/output.rs`
- Modify: `crates/rv-audio/src/player/engine.rs`
- Modify: `crates/rv-audio/src/player/stream.rs`
- Modify: `crates/rv-audio/src/spectrogram.rs`
- Modify: `crates/rv-audio/src/player/tests/realtime.rs`
- Modify: `crates/rv-audio/src/player/tests/simulated.rs`
- Modify: `crates/rv-audio/src/player/tests/sources.rs`

**Interfaces:**
- Consumes: `rv_core` types (Task 1), `rv_dsp` stages (Task 2), `rv_codec::DecoderRegistry` (Task 4).
- Produces on `rv_audio`:
  - `PlayerStateSnapshot`:
    - Removes `pub is_transcoded: bool`
    - Adds `pub signal_path: Option<rv_core::SignalPathSnapshot>`
  - `AudioPlayer`:
    - `pub fn list_output_devices() -> Vec<AudioOutputDeviceInfo>`
    - `pub fn set_output_device(&self, device_id: Option<String>)`
    - `pub fn set_pause_on_device_disconnect(&self, enabled: bool)`
    - `pub fn set_gapless_enabled(&self, enabled: bool)`
    - `pub fn set_resampler_phase(&self, phase: ResamplerPhaseMode)`
    - `pub fn set_dither_mode(&self, mode: DitherMode)`
    - `pub fn set_decoder_preferences(&self, prefs: DecoderPreferences)`
    - Updates `load_and_play(&self, source: AudioTrackSource) -> bool`, `load_track(&self, source: AudioTrackSource) -> bool`, `load_and_play_at(&self, source: AudioTrackSource, start_seconds: f64) -> bool` (removes boolean `allow_transcode_fallback` parameter — `DecoderPreferences` owns fallback policy!)

- [ ] **Step 1: Write failing realtime (`assert_no_alloc`), True Gapless, and device-disconnect tests**
  - **Review Focus #3 (`realtime.rs` & `simulated.rs`)**:
    - `gapless_splice_across_non_tile_boundary_is_zero_alloc_and_sample_exact`: Voice A holds `183` stereo `f64` frames (ramp `0.1..0.5`), Voice B is submitted as `VoiceHandoff::GaplessAfterCurrent` holding `500` frames (ramp `-0.5..-0.1`). Rendering one `512`-frame callback period inside `assert_no_alloc` produces `0` allocations, frames `0..183` equal Voice A's exact samples, frames `183..512` equal Voice B's frames `0..329` with zero `0.0` padding, and `DitherQuantizer` (`Tpdf` & `Shibata`) to `i16`/`I24` inside `assert_no_alloc` produces `0` allocations.
    - `manual_immediate_skip_preempts_queued_gapless_next_voice`: Queue `[Track A, Track B, Track C]`; advance virtual clock until Track A's feeder hits EOF and pre-submits Track B as `GaplessAfterCurrent`, then issue `load_and_play(Track C)` (`VoiceHandoff::Immediate`) before Track A's ring drains → next callback renders Track C directly with zero frames from Track B.
  - **Review Focus #4 (`simulated.rs`)**:
    - `device_disconnect_pauses_at_exact_frame_when_guard_enabled_and_falls_back_when_disabled`: Inject simulated device disconnect mid-playback at `1.25 s` → with `pause_on_device_disconnect = true`, status becomes `PlayerStatus::Paused` at `1.25 s`; with `false`, reopens default output and continues playing.
    - `missing_configured_output_device_refuses_speaker_fallback_when_guard_enabled`: Set `output_device_id = Some("usb-dac-offline")` and call `load_and_play` → enters `PlayerStatus::Paused` with descriptive offline device message instead of playing on default device.

- [ ] **Step 2: Run `rv-audio` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-audio`
  - Expected: FAIL.

- [ ] **Step 3: Implement `rv-audio` refactor without `rodio`**
  - Replace `rodio::ChannelCount` / `rodio::SampleRate` with `std::num::NonZeroU16` / `std::num::NonZeroU32` (or `u16` / `u32` validated `>= 1`).
  - Feeder pipeline (`sources.rs` & `feed.rs`): `DecoderRegistry::open` → `SampleBuffer` chunk read → `rv_dsp::samples_to_f64` → `ChannelMixer` → `MasteringResampler` (`rubato` `f64`) → push into `rtrb::Producer<f64>` (`RING_SECONDS = 0.50`). Track whether source + pipeline qualifies for `bit_perfect_integer` (`source_fmt.is_integer() && channel_mixer.is_identity() && resampler.is_bypass()`).
  - Callback renderer (`render.rs` & `output.rs`): `rtrb::Consumer<f64>` → stack `[f64; 1024]` `DspStage` (`ReplayGain` `f64` → `BiquadEqBank::process_block_f64` → peak limit + RMS → downcast `f32` copy to `TapWriter` only when `AudioTapLease` is active → `SmoothedGain` `f64` → `DitherQuantizer` into `cpal` slice `f32 / f64 / i16 / I24 / i32 / u16`). Support `VoiceHandoff::{Immediate, GaplessAfterCurrent}` in `RtOutput::render` so a naturally drained voice immediately adopts a waiting `GaplessAfterCurrent` voice mid-buffer, while an `Immediate` voice flushes and retires both the active voice and any queued gapless voice.
  - Device management (`output.rs` & `engine.rs`): enumerate `cpal` devices into `AudioOutputDeviceInfo` (preferring `2 ch` on `>2 ch` studio interfaces in Shared mode for `<= 2 ch` sources), support live `SwitchOutputDevice` preserving `current_time`, wire `cpal` stream error callback to `Cmd::DeviceDisconnected` honoring `pause_on_device_disconnect`, wake `OutputEngine` on feeder EOF to pre-open & submit `GaplessAfterCurrent` next track, and compute/publish `SignalPathSnapshot`.
  - Refactor `PlaybackCache` (`cache/playback.rs`) to cache raw `SampleBuffer` chunks keyed by `(track_id, stamp, cue_start_ms, cue_end_ms, backend_id)` for sidecar-decoded tracks, independent of output device rate or ReplayGain.
  - Migrate `spectrogram.rs` to decode directly via `rv_codec::DecoderRegistry` (converting `SampleBuffer` chunks to `f32` for the STFT builder) and delete `rodio` from root `Cargo.toml`.

- [ ] **Step 4: Verify `rv-audio` unit, virtual-clock, realtime `assert_no_alloc`, and `cargo machete` checks**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-audio
    ! grep -rn 'rodio' Cargo.toml crates/
    ```
  - Expected: All `rv-audio` tests PASS and `grep` finds zero `rodio` references.

---

### Task 7: `rv-app` Wiring, Narrow Transport APIs & 10-Locale i18n Catalogs (`rv-app`, `rv-i18n`)

**Files:**
- Modify: `crates/rv-app/src/service.rs`
- Modify: `crates/rv-app/src/transport.rs`
- Modify: `crates/rv-app/src/playback_controller.rs`
- Modify: `crates/rv-app/src/dispatch.rs`
- Modify: `crates/rv-app/src/validate.rs`
- Modify: `crates/rv-app/src/tests/settings.rs`
- Modify: `messages/parts/settings.{en-US,zh-Hans,zh-Hant-HK,zh-Hant-TW,ja,ko,ar,es,fr,ru}.json`
- Modify: `crates/plugins/player/messages/player.{en-US,zh-Hans,zh-Hant-HK,zh-Hant-TW,ja,ko,ar,es,fr,ru}.json`
- Modify: `crates/rv-i18n/src/lib.rs`
- Modify: `crates/rv-i18n/tests/catalog_snapshot.rs`

**Interfaces:**
- Produces on `AppService`:
  - `pub fn list_audio_output_devices(&self) -> Vec<rv_core::AudioOutputDeviceInfo>`
  - Automatic settings sync in `apply_playback_settings(&self, playback: &PlaybackSettings)` forwarding `output_device_id`, `pause_on_device_disconnect`, `gapless_enabled`, `resampler_phase`, `dither_mode`, `decoder_preferences`, `mode`, `volume`, and `cache_limit_bytes` to `AudioPlayer`.
- Produces on `PlayerTransport`:
  - Updated `load_and_play(&self, source: AudioTrackSource) -> bool` and `load_and_play_at(&self, source: AudioTrackSource, start_seconds: f64) -> bool` (without boolean `allow_transcode_fallback`).
- Produces 10-locale keys:
  - `settings.playback.*`: removes `transcode` & `transcodeHint`; adds keys for `outputDevice`, `outputDeviceHint`, `outputDeviceSystemDefault`, `outputDeviceDisconnected` (`"{name} (Disconnected)"` / localized equivalent with `{name}`), `outputDeviceRefresh`, `pauseOnDisconnect`, `pauseOnDisconnectHint`, `gapless`, `gaplessHint`, `dspGroup`, `resamplerPhase`, `resamplerPhaseHint`, `resamplerPhaseOption.{linear,minimum,gentle}`, `dither`, `ditherHint`, `ditherOption.{off,tpdf,shibata}`, `decodersDisclosure`, `decoderLossless`, `decoderLosslessHint`, `decoderUncompressed`, `decoderUncompressedHint`, `decoderLossy`, `decoderLossyHint`, `decoderOption.{auto,symphonia,ffmpeg}`, `decoderAutoFallback`, `decoderAutoFallbackHint`.
  - `player.*`: removes `player.transcodingPreview`; adds `player.signalPath.{triggerLabel,title,bitPerfect,enhanced64Bit,source,decoder,decoderSymphonia,decoderFfmpeg,fallbackBadge,dtsGuardBadge,dsp,dspDirectBypass,channelMix,resampler,replayGain,eqBands,volume,dither,output}` (keeping `{from}`, `{to}`, `{phase}`, `{db}`, `{count}`, `{percent}` placeholders identical across all 10 locales).

- [ ] **Step 1: Write failing `rv-app` settings propagation & `rv-i18n` parity tests**
  - In `crates/rv-app/src/tests/settings.rs`: test patching `PlaybackSettings` (`resampler_phase = MinimumPhase`, `dither_mode = Shibata`, `gapless_enabled = false`, `decoder_preferences.lossless_pcm = FfmpegSidecar`) bumps `SettingsSnapshot.revision` and updates live `AudioPlayer` state (`SignalPathSnapshot` reflects `FfmpegSidecar` and `Shibata` on load); test `settings.reset` with `[SettingsKey::Playback]` restores defaults cleanly.

- [ ] **Step 2: Run `rv-i18n` and `rv-app` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-i18n -p rv-app`
  - Expected: FAIL.

- [ ] **Step 3: Wire `rv-app` settings/transport and update all 10 locale catalogs**
  - Remove temporary `legacy_fallback_enabled` helper from `rv-core`; update `AppService`, `PlayerTransport`, `PlaybackController`, `dispatch.rs`, and `validate.rs`.
  - Add new `settings.playback.*` and `player.signalPath.*` translations across all 10 locale files, delete `settings.playback.{transcode,transcodeHint}` and `player.transcodingPreview`, and update key-count assertions in `crates/rv-i18n/src/lib.rs` and `crates/rv-i18n/tests/catalog_snapshot.rs`.

- [ ] **Step 4: Verify `rv-i18n`, `rv-app`, and Rule 4 i18n guardrail pass**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-i18n -p rv-app
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo run -q -p xtask -- guardrails
    ```
  - Expected: All PASS.

---

### Task 8: GPUI Playback Settings Overhaul, Player `SignalPath` Popover & Full Workspace Gate (`rv-ui`, `rv-plugin-player`)

**Files:**
- Delete: `crates/rv-ui/src/settings/playback.rs` (split into submodule directory so every file stays well under 1200 lines)
- Create: `crates/rv-ui/src/settings/playback/mod.rs`
- Create: `crates/rv-ui/src/settings/playback/output_section.rs`
- Create: `crates/rv-ui/src/settings/playback/dsp_codec_section.rs`
- Create: `crates/rv-ui/src/settings/playback/cache_section.rs`
- Modify: `crates/rv-ui/src/settings/search_index.rs`
- Modify: `crates/rv-ui/src/state/` (any caller referencing `transcode_fallback`)
- Create: `crates/plugins/player/src/signal_path.rs`
- Modify: `crates/plugins/player/src/lib.rs`
- Modify: `crates/plugins/player/src/metadata.rs`
- Modify: `crates/plugins/player/src/bar.rs`
- Modify: `crates/plugins/player/src/layout.rs`
- Modify: `crates/rv-ui/src/tests.rs`
- Modify: `crates/rv-ui/tests/plugins/player.rs`

**Interfaces:**
- Consumes: `AppService::list_audio_output_devices()`, updated `PlaybackSettings`, `PlayerStateSnapshot::signal_path`, and Task 7 i18n keys.
- Stable UI Element IDs produced:
  - Settings (`crates/rv-ui/src/settings/playback/`):
    - `"settings-output-device-select"`, `"settings-output-device-refresh"`, `"settings-output-device-disconnected-badge"`
    - `"settings-pause-on-disconnect"` (`MonoSwitch`)
    - `"settings-gapless"` (`MonoSwitch`)
    - `"settings-resampler-phase-options"` (`MonoSegmentedTabs`: `"settings-resampler-phase-linear"`, `"settings-resampler-phase-minimum"`, `"settings-resampler-phase-gentle"`)
    - `"settings-dither-options"` (`MonoSegmentedTabs`: `"settings-dither-off"`, `"settings-dither-tpdf"`, `"settings-dither-shibata"`)
    - `"settings-decoders-disclosure"` (`Disclosure` wrapping `"settings-decoder-lossless"`, `"settings-decoder-uncompressed"`, `"settings-decoder-lossy"` segmented/compact controls + `"settings-decoder-auto-fallback"` `MonoSwitch`)
  - Player (`crates/plugins/player/src/`):
    - `"player-signal-path-trigger"` (wraps the `player-spec-*` row when spec pills are visible; renders as `MonoButton::icon_only("player-signal-path-trigger", ...)` with `MonoButtonSize::Xs` beside volume on medium panes `W >= 380px` / compact cards where spec pills hide; omitted when `!has_track` or on slim bars `W < 380px`)
    - `"player-signal-path-popover"` (`AnchoredPopover` with `.trigger(...)`, zero nested popups, rendering structured `SurfaceCard` / row stages: Source, Decoder, DSP, Output)

- [ ] **Step 1: Write failing UI integration tests (`crates/rv-ui/src/tests.rs` & `crates/rv-ui/tests/plugins/player.rs`)**
  - **Review Focus #4 & #5**:
    - Settings Playback test: open Settings → Playback, assert legacy `"settings-transcode-fallback"` is gone; toggle `"settings-pause-on-disconnect"` and `"settings-gapless"`, switch `"settings-resampler-phase-minimum"` and `"settings-dither-shibata"`, expand `"settings-decoders-disclosure"` and switch `"settings-decoder-lossless"` to `FfmpegSidecar`, verifying `AppSettings.playback` persists each mutation; configure an offline `output_device_id = Some("offline-dac")` and verify `"settings-output-device-disconnected-badge"` renders and selecting System Default clears `output_device_id` to `None`.
    - Player Signal Path & Responsive Geometry test: load a track and verify `player-spec-format`, `player-spec-bit-depth`, `player-spec-sample-rate` remain queryable inside `"player-signal-path-trigger"` on `ClassicWorkbench` (`1280×820`), clicking `"player-signal-path-trigger"` opens `"player-signal-path-popover"` painting active decoder/DSP/output text (`texts(window)`), and pressing `Escape` closes it and restores focus; resize player block to `320×56` slim bar and `440×80` medium bar across `en-US`, `zh-Hans`, and RTL `ar` and assert `assert_within_viewport` and `assert_no_unexpected_text_overlap`.

- [ ] **Step 2: Run targeted UI tests to verify failure**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test plugins player
    ```
  - Expected: FAIL.

- [ ] **Step 3: Implement Playback Settings submodules & Player `SignalPath` popover**
  - Read `.agents/skills/ui-component-primitives/SKILL.md` before editing GPUI views to ensure strict adherence to `rv-ui-kit` component patterns, `.test_support()` before `.track_focus()`, and design tokens.
  - Split `crates/rv-ui/src/settings/playback.rs` into `playback/{mod.rs, output_section.rs, dsp_codec_section.rs, cache_section.rs}` and register search keywords in `crates/rv-ui/src/settings/search_index.rs`.
  - Implement `crates/plugins/player/src/signal_path.rs`, wire `signal_path_open: bool` on `PlayerView` (closing automatically if track unloads), retire `player-transcode-badge` (`PlayerStatus::Loading` continues rendering its loading badge), and update `metadata.rs` / `bar.rs` / `layout.rs`.

- [ ] **Step 4: Run UI tests, offscreen GPU rendering suite, and full workspace gate**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test plugins
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 bash scripts/guardrails.sh --full
    ```
  - Expected: 100% PASS across Rules 1–9, Clippy (all targets + `x86_64-pc-windows-gnu`), `cargo machete`, `cargo deny`, `nextest`, `rendering`, `rustdoc`, FFmpeg script checks, and bundle license parity checks.
