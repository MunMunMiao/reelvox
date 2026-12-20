# Hi-Fi Audio Architecture Overhaul (Project 3/3: 64-Bit 8-Stage DSP Workstation, Audio Forensics Microscope & AI Tuning Co-Pilot) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Complete Reelvox's batteries-included desktop replacement for `foobar2000 + Roon MUSE + FabFilter Pro-Q + XiVero MusicScope + LAC + DR Meter` by implementing a dual-stage zero-allocation 64-bit `f64` 8-stage DSP engine (24-band 8-filter RBJ PEQ + AutoEQ import, `realfft` Uniformly Partitioned Fast FFT Convolver, `bs2b` Crossfeed, `HDCD 20-bit` & `50/15 µs` CD De-emphasis, EBU R128/ReplayGain headroom, `Integer2x/4x` active upsampling, `A/B/Bypass` switching, and `PreDsp/PostDsp` live RTA tap), a single-pass deterministic Audio Forensics & Loudness core cached in SQLite (`Bit-Monitor`, brickwall + MDCT-hole fake-lossless & ultrasonic coherence detector, `ITU-R BS.1770-4 LUFS/4x dBTP`, `Official DR14`, and FLAC/WavPack `MD5` verifier), two built-in workbench plugins (`rv-plugin-dsp` and `rv-plugin-forensics`), and 4 bidirectional AI forensics/tuning tools + 2 built-in skills.

**Architecture:** `rv-core` (Tier 0) defines `DspWorkspaceSettings` (`SlotA/SlotB/Bypass` + global `ActiveUpsampleMode`) and `TrackForensicsReport`; `rv-db` (Tier 1) owns the `track_forensics` SQLite cache table (Decision #28). `rv-dsp` (Tier 1) implements pure deterministic `f64` `PeqBank`, `AutoEq` parser, `FirConvolver` (1024-frame UPOLS on existing `realfft 3.5.1`), `CrossfeedStage`, `HdcdDeemphasisStage`, `OfflineDspChain`, `LoudnessAnalyzer`, and `AudioForensicsAccumulator`; `rv-codec` (Tier 1) verifies raw lossless PCM/DSD `MD5` checksums. `rv-audio` (Tier 2) runs `HDCD/De-emphasis + FirConvolver + MasteringResampler` on `VoiceFeeder` and `< 3 ms` zero-allocation `Loudness/Headroom + Crossfeed/Balance + 24-band PEQ + Clipping Monitor` on `RtOutput` alongside `TapPoint::PreDsp`, while `rv-media` (Tier 2) runs parallel `forensics_runner` (single-pass whole-file MD5 + subtrack slicing for CUE images) and optional `bake_active_dsp` in `transcoder`. `rv-ai` (Tier 2) and `rv-app` (Tier 3) bridge 4 new agent tools and background forensics jobs into Tier-6 plugins `rv-plugin-dsp` and `rv-plugin-forensics` (zero cross-plugin crate dependencies, communicating with `spectrogram.track` and `chat` solely via `PluginHost::run_plugin_command`).

**Tech Stack:** Rust edition 2024 (`#![forbid(unsafe_code)]` outside `rv-taglib`), `realfft 3.5.1` & `rustfft 6.4.1` (already in `Cargo.lock`), `md-5 0.10` (already in `Cargo.lock`), `rubato 5.1.1`, `rtrb 0.4.1`, `rusqlite 0.43.0`, `rig 0.47.2`, `gpui-kit 0.13.0` (`rv-ui-kit` primitives), `rv-i18n` (10 locales), `xtask`, `cargo nextest`.

**Spec:** `docs/superpowers/specs/2026-12-12-hifi-dsp-workstation-and-ai-forensics-design.md`

## Global Constraints

- Prefix all `cargo` commands with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0` and clean temporary build bloat per `AGENTS.md §3`.
- `#![forbid(unsafe_code)]` at crate root of every workspace crate except `crates/rv-taglib` (Rule 2); `[lints] workspace = true` and `license.workspace = true` on every member crate including `rv-plugin-dsp` and `rv-plugin-forensics` (Rule 1).
- Strict Tier DAG & Plugin Isolation (`AGENTS.md §2`, Rule 1): `rv-plugin-dsp` and `rv-plugin-forensics` (Tier 6) must never depend on `rv-ui` or any other `rv-plugin-*` crate; cross-plugin handoffs (`spectrogram.track`, `chat`) go strictly through `PluginHost::run_plugin_command`.
- All SQL on `track_forensics` lives exclusively inside `crates/rv-db` (`migrations.rs` + `forensics_repo.rs`); `rv-app` and UI crates issue zero SQL (Decision #28, Rule 7).
- Zero new third-party `build.rs` scripts (`realfft 3.5.1`, `rustfft 6.4.1`, and `md-5 0.10` are already in `Cargo.lock`); `cargo deny check` and `cargo machete` must pass cleanly.
- `RtOutput::render` callbacks (`PeqBank`, `CrossfeedStage`, `A/B/Bypass` crossfade, `TapPoint::PreDsp` capture, clipping monitor) and `FirConvolver::process_block` must perform zero heap allocations/deallocations (`assert_no_alloc` enforced).
- Every UI production `.rs` file stays `<= 1200` non-test lines (Rule 3); `.test_support()` comes strictly before `.track_focus(&handle)` (Rule 3); zero nested popups inside `AnchoredPopover` / `BlockSettingsPopover` (Rules 5 & 9); all UI sizing/colors via `rv_ui_kit::theme::metrics::*` (`Rems`) and `MonoTheme`.
- All 10 locales (`en-US`, `zh-Hans`, `zh-Hant-HK`, `zh-Hant-TW`, `ja`, `ko`, `ar`, `es`, `fr`, `ru`) must stay key- and `{placeholder}`-identical across host and plugin catalogs (Rule 4).

## Review Focus

1. **No false-positive "Fake Lossless" flags on vintage analog roll-off vs. catching modern `320k MP3 / 256k AAC / Opus` MDCT transcodes**: A genuine lossless signal with a smooth `-9 dB/oct` analog roll-off above `14 kHz` (no steep cliff, no MDCT frame holes) must classify as `ForensicsVerdict::VerifiedLossless` with `ForensicsReasonCode::NaturalAnalogRolloff`, whereas both a `16 kHz` brickwall cliff (`>= 38 dB` drop in `1.5 kHz`) and a `20 kHz` high-band MDCT-holed signal (`mdct_hole_ratio_permille >= 320`) must classify as `SuspectLossyTranscode` — pinned in Task 3 & Task 4.
2. **Mandatory anti-clipping Preamp & `Slot B` backup when AI or AutoEQ applies positive EQ boosts**: Calling `apply_dsp_preset` (or enabling `auto_preamp`) on a profile with `+9.0 dB` bass boost must compute `recommended_anti_clip_preamp_db <= -9.2` dB across 256 log frequencies and copy the prior `SlotA` profile into `SlotB` before overwriting `SlotA` — pinned in Task 2 & Task 6.
3. **Automatic `.wav` IR sample-rate alignment & `524,288`-frame memory guard in `FirConvolver`**: Loading a `96 kHz` impulse response while playing a `44.1 kHz` track must resample the IR via `MasteringResampler` so filter tuning never pitch-shifts, while passing an audio file longer than `524,288` frames (`MAX_IR_FRAMES`) must fail cleanly with `DspError::ImpulseResponseTooLong` — pinned in Task 3 & Task 5.
4. **`Exclusive` MQA / DSD precedence & click-free `A / B / Bypass` switching without DAC clock resync**: In `OutputAccessMode::Exclusive`, activating a non-empty DSP slot overrides `mqa_passthrough` and DSD DoP/Native passthrough into the 64-bit `f64` DSP path (only `ExclusiveBitPerfect` suspends DSP and surfaces the 1-click unlock banner in `rv-plugin-dsp`), and toggling `Slot A / Slot B / Bypass` never alters physical DAC sample rate (`ActiveUpsampleMode` is workspace-global) — pinned in Task 5 & Task 7.
5. **Single-pass whole-disc CUE `MD5` verification, `auto_forensics_on_import` isolation from `scan_roots`, and RTL (`Locale::Ar`) multi-plugin layout**: Analyzing multiple subtracks of a `.flac`/`.wv` CUE image must decode the backing file once and populate `md5_valid = Some(true/false)` for each subtrack; `scan_roots` must never auto-queue full-decode forensics even when `auto_forensics_on_import == true`; and `rv-plugin-dsp` + `rv-plugin-forensics` must render cleanly across `en-US`, `zh-Hans`, and RTL `ar` with zero cross-plugin crate imports — pinned in Task 4, Task 6 & Task 8.

---

### Task 1: Tier-0 DSP & Forensics Contracts (`rv-core`), Workspace Dependencies & `rv-db` `track_forensics` Repository

**Files:**
- Modify: `Cargo.toml`
- Create: `crates/rv-core/src/dsp.rs`
- Create: `crates/rv-core/src/forensics.rs`
- Modify: `crates/rv-core/src/audio.rs`
- Modify: `crates/rv-core/src/edit.rs`
- Modify: `crates/rv-core/src/settings.rs`
- Modify: `crates/rv-core/src/lib.rs`
- Modify: `crates/rv-db/src/migrations.rs`
- Modify: `crates/rv-db/src/scan_state.rs`
- Create: `crates/rv-db/src/forensics_repo.rs`
- Modify: `crates/rv-db/src/lib.rs`

**Interfaces:**
- Produces from `rv_core`:
  - `MAX_PEQ_BANDS: usize = 24`, `MAX_CONVOLVER_IR_FRAMES: usize = 524_288`
  - `PeqFilterKind { Peaking, LowShelf, HighShelf, LowPass, HighPass, Notch, BandPass, AllPass }`
  - `PeqChannelTarget { StereoLinked, LeftOnly, RightOnly }`
  - `PeqBandConfig { pub enabled: bool, pub kind: PeqFilterKind, pub freq_hz: f64, pub gain_db: f64, pub q: f64, pub channel: PeqChannelTarget }`
  - `CrossfeedPreset { Off, DefaultBs2b, ChuMoy, JanMeier, Custom { cutoff_hz: u16, feed_tenths_db: u8 } }`
  - `HdcdMode { Off, AutoExpand }`, `CdDeemphasisMode { Off, AutoTag, ForceOn }`
  - `ActiveUpsampleMode { Off, Integer2x, Integer4x }`
  - `LoudnessNormMode { Off, Track, Album, EbuR128Target { target_lufs_tenths: i16 } }`
  - `ConvolverConfig { pub enabled: bool, pub ir_path: Option<String>, pub mix_percent: u8, pub auto_normalize: bool, pub gain_trim_db: f64 }`
  - `DspChainProfile` (`name`, `preamp_db`, `auto_preamp: bool`, `headroom_db`, `loudness_mode`, `prevent_clipping: bool`, `hdcd_mode`, `deemphasis_mode`, `crossfeed`, `stereo_balance: i8`, `stereo_invert_polarity: bool`, `mono_fold: bool`, `peq_enabled: bool`, `peq_bands: Vec<PeqBandConfig>`, `convolver: ConvolverConfig`; `pub fn has_any_active_stage(&self) -> bool`, `pub fn feeder_stages_eq(&self, other: &Self) -> bool`)
  - `DspSlotSelection { Bypass, SlotA, SlotB }` (`#[default] Bypass`)
  - `DspWorkspaceSettings { pub active_slot: DspSlotSelection, pub upsample_mode: ActiveUpsampleMode, pub slot_a: DspChainProfile, pub slot_b: DspChainProfile, pub presets: Vec<DspChainProfile> }`
  - `ForensicsVerdict { VerifiedLossless, SuspectLossyTranscode, SuspectUpsampledHiRes, PaddedBitDepth, CorruptedStream }`
  - `ForensicsReasonCode { BrickwallCutoff, HighBandMdctHoles, UltrasonicNoiseUncorrelated, LowerBitsZeroPadded, Md5Mismatch, StreamDecodeError, SevereClipping, HdcdDetected, NaturalAnalogRolloff }`
  - `TrackForensicsReport` & `WorklistForensicsOverview { pub analyzed_count: i64, pub verified_count: i64, pub suspect_transcode_count: i64, pub suspect_upsampled_count: i64, pub padded_bits_count: i64, pub corrupted_count: i64, pub average_dr: Option<f64> }`
  - `PlaybackSettings.dsp: DspWorkspaceSettings` (`#[serde(default)]`), `LibrarySettings.auto_forensics_on_import: bool` (`#[serde(default)]`), `TranscodeMasteringOptions.bake_active_dsp: bool` (`#[serde(default)]`)
  - `SignalPathSnapshot` v3 (`#[serde(default)]`): `dsp_active_slot: DspSlotSelection`, `dsp_suppressed_by_bit_perfect: bool`, `hdcd_expanded: bool`, `deemphasis_applied: bool`, `convolver_ir_name: Option<String>`, `crossfeed_active: Option<CrossfeedPreset>`, `loudness_gain_centi_db: Option<i32>`, `upsample_factor: Option<u8>`, `clipping_detected: bool`
- Produces from `rv_db::LibraryRepository`:
  - `upsert_track_forensics(&self, report: &TrackForensicsReport) -> DbResult<()>`
  - `get_track_forensics(&self, track_id: i64) -> DbResult<Option<TrackForensicsReport>>`
  - `get_track_forensics_batch(&self, track_ids: &[i64]) -> DbResult<BTreeMap<i64, TrackForensicsReport>>`
  - `worklist_forensics_overview(&self, worklist_id: Option<i64>) -> DbResult<WorklistForensicsOverview>`

- [ ] **Step 1: Write failing `rv-core` contract & `rv-db` `track_forensics` tests**
  - In `crates/rv-core/src/lib.rs` (`contract_tests`), add `project3_dsp_and_forensics_contracts_roundtrip_and_preserve_project2_defaults`.
  - In `crates/rv-db/src/forensics_repo.rs` (`#[cfg(test)]`), add `track_forensics_upserts_batches_summarizes_and_cascades_on_track_delete_or_respell`.

- [ ] **Step 2: Run tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core -p rv-db`
  - Expected: FAIL.

- [ ] **Step 3: Implement `rv-core` contracts, promote `realfft`/`rustfft`/`md-5` in root `Cargo.toml` & add `track_forensics` to `rv-db`**
  - Promote `realfft = "3.5.1"`, `rustfft = "6.4.1"`, and `md-5 = "0.10"` into `[workspace.dependencies]` in root `Cargo.toml` (matching exact `Cargo.lock` versions).
  - Implement `crates/rv-core/src/{dsp.rs, forensics.rs}` and extend `audio.rs`, `edit.rs`, `settings.rs`, and `lib.rs`.
  - Add `"track_forensics"` DDL and `"idx_track_forensics_verdict"` index to `crates/rv-db/src/migrations.rs` (bumping `CURRENT_SCHEMA_VERSION` by 1) and implement `crates/rv-db/src/forensics_repo.rs`.

- [ ] **Step 4: Verify `rv-core`, `rv-db`, `xtask`, and `cargo deny` pass**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-core -p rv-db -p xtask
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo deny check licenses bans advisories sources
    ```
  - Expected: All PASS.

---

### Task 2: Tier-1 `rv-dsp` Part A — 24-Band 8-Filter RBJ `PeqBank`, Analytic Response & Auto-Preamp, `AutoEQ` Parser, `bs2b` `CrossfeedStage` & `HdcdDeemphasisStage`

**Files:**
- Create: `crates/rv-dsp/src/peq.rs`
- Create: `crates/rv-dsp/src/autoeq.rs`
- Create: `crates/rv-dsp/src/crossfeed.rs`
- Create: `crates/rv-dsp/src/hdcd_deemph.rs`
- Modify: `crates/rv-dsp/src/eq.rs`
- Modify: `crates/rv-dsp/src/lib.rs`

**Interfaces:**
- Consumes from `rv_core`: `PeqBandConfig`, `PeqChannelTarget`, `PeqFilterKind`, `CrossfeedPreset`, `HdcdMode`, `CdDeemphasisMode`, `MAX_PEQ_BANDS`
- Produces from `rv_dsp`:
  - `PeqPlan`, `PeqBank`:
    - `PeqPlan::compile(bands: &[PeqBandConfig], channels: usize, sample_rate: f64) -> Result<Self, DspError>`
    - `PeqBank::new(channels: usize) -> Result<Self, DspError>`, `apply_plan(&mut self, plan: &PeqPlan)`, `process_inplace_f64(&mut self, samples: &mut [f64])` (`assert_no_alloc`)
    - `evaluate_peq_response_db(bands: &[PeqBandConfig], sample_rate: f64, freqs_hz: &[f64]) -> Vec<(f64, f64)>`
    - `recommended_anti_clip_preamp_db(bands: &[PeqBandConfig], sample_rate: f64) -> f64`
  - `AutoEqImport { pub preamp_db: Option<f64>, pub bands: Vec<PeqBandConfig> }`, `parse_autoeq_text(raw: &str) -> Result<AutoEqImport, DspError>`
  - `CrossfeedStage`: `new(sample_rate: u32, preset: CrossfeedPreset) -> Self`, `set_preset(&mut self, sample_rate: u32, preset: CrossfeedPreset)`, `process_stereo_inplace_f64(&mut self, interleaved_lr: &mut [f64])` (`assert_no_alloc`)
  - `HdcdDeemphasisStage`: `new(sample_rate: u32, channels: u16, hdcd: HdcdMode, deemph: CdDeemphasisMode, has_preemph_tag: bool) -> Self`, `process_s16_to_f64(&mut self, s16_in: &[i16], f64_out: &mut [f64]) -> bool` *(returns `true` once valid HDCD command packets are active)*, `process_f64_deemph_only(&mut self, samples: &mut [f64])`, `hdcd_packets_seen(&self) -> u32`, `deemphasis_active(&self) -> bool`

- [ ] **Step 1: Write failing unit tests for 8-filter RBJ `PeqBank`, `AutoEQ`, `bs2b` & `HDCD/De-emphasis`**
  - `peq_all_8_rbj_filter_types_match_analytic_transfer_function_within_0_01db_and_process_zero_alloc` (incl. `LeftOnly`/`RightOnly` channel isolation and `+9.0 dB` boost producing `recommended_anti_clip_preamp_db <= -9.2`).
  - `autoeq_parser_imports_parametric_eq_and_graphic_eq_formats`.
  - `bs2b_crossfeed_blends_lows_compensates_highs_and_runs_zero_alloc`.
  - `hdcd_decoder_ignores_random_16bit_pcm_expands_valid_lfsr_packets_and_deemphasis_hits_minus_9_47db_at_20khz`.

- [ ] **Step 2: Run `rv-dsp` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-dsp`
  - Expected: FAIL.

- [ ] **Step 3: Implement `peq.rs`, `autoeq.rs`, `crossfeed.rs` & `hdcd_deemph.rs`**
  - Implement all 8 RBJ `f64` biquad coefficient designers, complex $H(e^{j\omega})$ evaluator, `recommended_anti_clip_preamp_db`, AutoEQ parser (`PK`, `LSC`/`LS`, `HSC`/`HS`, `LP`/`LPQ`, `HP`/`HPQ`, `NO`, `BP`, `AP`, and `GraphicEQ:`), Bauer `bs2b` dual-filter crossfeed, LFSR parity-checked `HdcdDecoder`, and `50/15 µs` `DeemphasisFilter`.

- [ ] **Step 4: Verify `rv-dsp` tests & Clippy**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-dsp
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-dsp --all-targets -- -D warnings
    ```
  - Expected: All PASS.

---

### Task 3: Tier-1 `rv-dsp` Part B — Uniformly Partitioned Fast FFT `FirConvolver` (`realfft`), `OfflineDspChain`, `LoudnessAnalyzer` & `AudioForensicsAccumulator`

**Files:**
- Modify: `crates/rv-dsp/Cargo.toml`
- Create: `crates/rv-dsp/src/convolver.rs`
- Create: `crates/rv-dsp/src/offline_chain.rs`
- Create: `crates/rv-dsp/src/loudness.rs`
- Create: `crates/rv-dsp/src/forensics.rs`
- Modify: `crates/rv-dsp/src/eq.rs` (`DspError::ImpulseResponseTooLong`, `DspError::InvalidImpulseResponse`)
- Modify: `crates/rv-dsp/src/lib.rs`

**Interfaces:**
- Produces from `rv_dsp`:
  - `FirConvolver`:
    - `pub fn new(ir_interleaved: &[f64], ir_channels: u16, audio_channels: u16, mix_percent: u8, auto_normalize: bool, gain_trim_db: f64) -> Result<Self, DspError>` *(partition `B = 1024`, `realfft` `2048`-pt `f64`, rejects `ir_frames > MAX_CONVOLVER_IR_FRAMES` with `DspError::ImpulseResponseTooLong`, supports `1ch`, `2ch`, and `4ch` `[LL, LR, RL, RR]` True-Stereo)*
    - `pub fn reset(&mut self)`
    - `pub fn process_inplace_f64(&mut self, interleaved: &mut [f64])` (`assert_no_alloc`)
  - `OfflineDspChain` (unified offline processor applying `HdcdDeemphasisStage` → `FirConvolver` → `Loudness/Headroom` → `Balance/Polarity/Mono/CrossfeedStage` → `PeqBank` for batch transcode baking)
  - `LoudnessMetrics { pub integrated_lufs: Option<f32>, pub loudness_range_lu: Option<f32>, pub sample_peak_dbfs: f32, pub true_peak_dbtp: f32, pub clipped_samples: u64, pub intersample_overs: u64, pub official_dr: Option<u8> }`, `LoudnessAnalyzer`
  - `AudioForensicsAccumulator`:
    - `pub fn new(sample_rate: u32, channels: u16, sample_format: AudioSampleFormat, container_bits: Option<u8>) -> Self`
    - `pub fn feed_native_samples(&mut self, slice: SampleSlice<'_>)` *(and `feed_dsd_bytes(&mut self, dsd_bytes: &[u8], decimator: &mut DsdFirDecimator)`)*
    - `pub fn finish(self, track_id: i64, file_size: i64, file_mtime: i64, analyzed_at: String, md5_check: Option<(Option<String>, Option<String>, Option<bool>)>, decode_error: Option<String>) -> TrackForensicsReport`

- [ ] **Step 1: Write failing unit tests for `FirConvolver`, `LoudnessAnalyzer` & `AudioForensicsAccumulator`**
  - `fir_convolver_matches_direct_time_domain_convolution_to_1e_11_supports_4ch_true_stereo_rejects_oversized_ir_and_runs_zero_alloc`.
  - `loudness_analyzer_matches_ebu_3341_lufs_catches_plus_3dbtp_intersample_peaks_and_computes_official_dr14`.
  - `forensics_accumulator_catches_16_in_24_zero_padding_brickwall_and_mdct_holes_and_fake_hires_noise_while_keeping_vintage_analog_rolloff_verified`:
    1. True 24-bit wideband signal → `VerifiedLossless` (`effective_bit_depth == Some(24)`).
    2. 16-bit PCM left-shifted 8 bits in `S24` → `PaddedBitDepth` (`effective_bit_depth == Some(16)`, `zero_lsb_count == 8`).
    3. `16.0 kHz` brickwall AND `20.0 kHz` MDCT-holed (`35%` high-band frame dropouts) signals → both `SuspectLossyTranscode`.
    4. `192 kHz` signal with `44.1 kHz` music + uncorrelated `24–48 kHz` stationary Gaussian white noise → `SuspectUpsampledHiRes`.
    5. `44.1 kHz` signal with smooth `-9 dB/oct` analog tape roll-off above `12 kHz` (no brickwall cliff, no MDCT holes) → **`VerifiedLossless`** with `ForensicsReasonCode::NaturalAnalogRolloff`.

- [ ] **Step 2: Run `rv-dsp` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-dsp`
  - Expected: FAIL.

- [ ] **Step 3: Implement `convolver.rs`, `offline_chain.rs`, `loudness.rs` & `forensics.rs`**
  - Add `realfft.workspace = true` and `rustfft.workspace = true` to `crates/rv-dsp/Cargo.toml`.
  - Implement pre-allocated UPOLS `FirConvolver`, `OfflineDspChain`, ITU-R BS.1770-4 + 4x polyphase True-Peak + Official DR14 `LoudnessAnalyzer`, and single-pass `AudioForensicsAccumulator`.

- [ ] **Step 4: Run `rv-dsp` tests & Clippy**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-dsp
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-dsp --all-targets -- -D warnings
    ```
  - Expected: All PASS.

---

### Task 4: Tier-1 `rv-codec` Lossless `MD5` Verifier & Tier-2 `rv-media` `forensics_runner` (incl. Single-Pass Whole-Disc CUE MD5) + Transcode `bake_active_dsp`

**Files:**
- Modify: `crates/rv-codec/Cargo.toml`
- Create: `crates/rv-codec/src/integrity.rs`
- Modify: `crates/rv-codec/src/lib.rs`
- Create: `crates/rv-media/src/forensics_runner.rs`
- Modify: `crates/rv-media/src/transcoder.rs`
- Modify: `crates/rv-media/src/transcoder/pipeline.rs`
- Modify: `crates/rv-media/src/lib.rs`

**Interfaces:**
- Produces from `rv_codec::integrity`:
  - `read_expected_container_md5(path: &Path) -> Option<[u8; 16]>` *(extracts non-zero 16-byte FLAC `STREAMINFO` MD5 or WavPack `ID_MD5_CHECKSUM`)*
  - `RawAudioMd5Hasher` *(incrementally hashes decoded native `S16/S24/S32` little-endian signed bytes or raw DSD bytes matching FLAC / WavPack canonical MD5 byte order)*
- Produces from `rv_media`:
  - `ForensicsBatchRequest { pub track_ids: Vec<i64>, pub force_reanalyze: bool, pub concurrency: Option<usize>, pub decoder_preferences: DecoderPreferences, pub cancel: Option<Arc<AtomicBool>>, pub on_progress: Option<Arc<dyn Fn(ForensicsProgress) + Send + Sync>> }`
  - `run_forensics_batch(db: &LibraryDatabase, request: &ForensicsBatchRequest) -> Result<Vec<TrackForensicsReport>, String>`
  - `TranscodeFileRequest` & `TranscodeTracksRequest` extended with `active_dsp_profile: Option<DspChainProfile>` (honored when `mastering.bake_active_dsp == true`)

- [ ] **Step 1: Write failing lossless MD5, whole-disc CUE single-pass forensics & transcode DSP-baking tests**
  - In `crates/rv-codec/src/integrity.rs` (`tests`): encode a 24-bit FLAC with `open_flac_encoder` and a DSD64 `.wv` with `open_wavpack_dsd_encoder`, assert `RawAudioMd5Hasher` matches `read_expected_container_md5`, and corrupting 1 audio frame byte produces an MD5 mismatch.
  - In `crates/rv-media/src/forensics_runner.rs` (`tests`):
    - `forensics_runner_caches_unchanged_files_verifies_whole_disc_cue_flac_md5_in_one_pass_and_flags_corrupted_md5`
    - `transcoder_bakes_active_peq_and_crossfeed_when_bake_active_dsp_is_enabled`

- [ ] **Step 2: Run `rv-codec` & `rv-media` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-codec -p rv-media`
  - Expected: FAIL.

- [ ] **Step 3: Implement `rv-codec::integrity`, `rv-media::forensics_runner` & transcode `OfflineDspChain` baking**
  - Add `md-5.workspace = true` to `crates/rv-codec/Cargo.toml` and implement `crates/rv-codec/src/integrity.rs`.
  - Implement `crates/rv-media/src/forensics_runner.rs`: check `LibraryRepository::get_track_forensics_batch` to skip fresh `(file_size, file_mtime)` entries unless `force_reanalyze`; group multi-subtrack CUE jobs sharing the same backing `.flac`/`.wv` file into a single sequential whole-file decode pass that verifies container MD5 once while feeding each subtrack's `[cue_start_frame, cue_end_frame)` into its own `AudioForensicsAccumulator`; persist every finished report via `upsert_track_forensics`.
  - In `crates/rv-media/src/transcoder/pipeline.rs`, when `request.mastering.bake_active_dsp` is `true` and `active_dsp_profile` is `Some(profile)` with `profile.has_any_active_stage()`, load/resample any configured `.wav`/`.flac` IR via `DecoderRegistry` + `MasteringResampler` and process decoded audio through `OfflineDspChain` before target resampling and dither.

- [ ] **Step 4: Run `rv-codec` & `rv-media` tests & Clippy**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-codec -p rv-media
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-codec -p rv-media --all-targets -- -D warnings
    ```
  - Expected: All PASS.

---

### Task 5: Tier-2 `rv-audio` Dual-Stage Real-Time 64-Bit DSP Chain, `A/B/Bypass` Switching, `TapPoint::PreDsp` & `Exclusive` MQA/DSD Precedence

**Files:**
- Create: `crates/rv-audio/src/player/dsp_chain.rs`
- Modify: `crates/rv-audio/src/tap.rs`
- Modify: `crates/rv-audio/src/player/mod.rs`
- Modify: `crates/rv-audio/src/player/engine.rs`
- Modify: `crates/rv-audio/src/player/feed.rs`
- Modify: `crates/rv-audio/src/player/render.rs`

**Interfaces:**
- Produces from `rv_audio`:
  - `TapPoint::PreDsp` (alongside `PreFader` [= Post-DSP] and `PostFader`)
  - `AudioPlayer` methods:
    - `set_dsp_workspace(&self, settings: DspWorkspaceSettings)`
    - `reset_dsp_clipping_indicator(&self)`
    - `set_track_r128_lufs(&self, track_id: i64, integrated_lufs: Option<f32>)` (or `AudioTrackSource.integrated_lufs: Option<f32>`)

- [ ] **Step 1: Write failing `assert_no_alloc`, `PreDsp`/`PostDsp` tap, MQA/DSD precedence, IR resample & `A/B/Bypass` virtual-clock tests**
  - In `crates/rv-audio/src/player/tests/simulated.rs`:
    - `exclusive_mode_active_dsp_overrides_mqa_passthrough_and_dsd_dop_while_exclusive_bit_perfect_suspends_dsp`
    - `ab_bypass_toggle_crossfades_peq_in_callback_without_ring_flush_and_swaps_ring_cleanly_when_convolver_ir_differs`
    - `convolver_auto_resamples_96khz_ir_for_44k1_track_and_tap_pre_dsp_vs_post_dsp_reflects_peq_gain`
    - `positive_peq_boost_without_preamp_triggers_clipping_detected_and_reset_clears_it`
  - In `crates/rv-audio/src/player/render.rs` (`tests`):
    - `rt_output_callback_24band_peq_crossfeed_ab_fade_and_pre_dsp_tap_is_zero_alloc`

- [ ] **Step 2: Run `rv-audio` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-audio`
  - Expected: FAIL.

- [ ] **Step 3: Implement `TapPoint::PreDsp`, `dsp_chain.rs` IR cache, Feeder stages & Callback stages**
  - Extend `crates/rv-audio/src/tap.rs` with `TapPoint::PreDsp` (`pre_dsp_samples: [f32; TAP_BLOCK_SAMPLES]` inside `TapBlock`, zero heap allocation).
  - Create `crates/rv-audio/src/player/dsp_chain.rs` with a 2-entry `(PathBuf, u64, u32)` LRU impulse-response loader decoding `.wav`/`.flac`/`.aiff` IRs via `rv_codec::DecoderRegistry` and resampling to voice sample rate via `MasteringResampler`.
  - Update `OutputEngine::plan_route` (`engine.rs`):
    - When `requested_mode == OutputAccessMode::ExclusiveBitPerfect`, preserve `BitPerfectRaw` lock and set `dsp_suppressed_by_bit_perfect = dsp.active_profile_has_stages()`.
    - When `requested_mode == OutputAccessMode::Exclusive` and `dsp.active_profile_has_stages()`, bypass `NativeDsd`/`Dop` and `mqa_passthrough` locks into the 64-bit `f64` pipeline (`DsdFirDecimator` for DSD), applying `dsp.upsample_mode` (`Integer2x` / `Integer4x`) to the desired exclusive hardware sample rate.
  - Wire Feeder stages (`HdcdDeemphasisStage` + `FirConvolver`) in `feed.rs` and Callback stages (`Loudness/Headroom` + `Balance/Polarity/Mono/CrossfeedStage` + `24-band PeqBank` + `128-frame` A/B/Bypass crossfade + atomic `clipping_detected` latch) in `render.rs`; use in-place `PlaybackControl::request_swap` only when `feeder_stages_eq` changes across a slot switch.

- [ ] **Step 4: Run `rv-audio` tests & cross-target Clippy**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-audio
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-audio --all-targets -- -D warnings
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-audio --target x86_64-pc-windows-gnu -- -D warnings
    ```
  - Expected: All PASS.

---

### Task 6: Tier-2 `rv-ai` Forensics & Tuning Co-Pilot Tools (18 Tools + 9 Skills) & Tier-3 `rv-app` Orchestration

**Files:**
- Create: `assets/skills/audio-forensics/SKILL.md`
- Create: `assets/skills/headphone-eq-tuning/SKILL.md`
- Modify: `crates/rv-ai/src/tool_name.rs`
- Modify: `crates/rv-ai/src/library_tools.rs`
- Modify: `crates/rv-ai/src/skills.rs`
- Modify: `crates/rv-ai/src/parity_tests.rs`
- Modify: `crates/rv-ai/src/cap_tests.rs`
- Create: `crates/rv-app/src/forensics_queue.rs`
- Create: `crates/rv-app/src/dsp_ops.rs`
- Modify: `crates/rv-app/src/service.rs`
- Modify: `crates/rv-app/src/media_ops.rs`
- Modify: `crates/rv-app/src/transcode_queue.rs`
- Modify: `crates/rv-app/src/dispatch.rs`
- Modify: `crates/rv-app/src/lib.rs`

**Interfaces:**
- Produces from `rv_ai::tool_name`:
  - `ANALYZE_AUDIO_FORENSICS = "analyze_audio_forensics"`
  - `COMPARE_TRACK_MASTERINGS = "compare_track_masterings"`
  - `GET_DSP_CHAIN = "get_dsp_chain"`
  - `APPLY_DSP_PRESET = "apply_dsp_preset"` (included in `WRITES`)
  - `ALL: [&str; 18]`
- Produces from `rv_app::AppService` (narrow UI & agent methods, Decision #30):
  - `enqueue_forensics_audit(&self, track_ids: Vec<i64>, force_reanalyze: bool) -> u64`
  - `cancel_forensics_job(&self, job_id: u64) -> bool`
  - `forensics_jobs_snapshot(&self) -> Vec<ForensicsJobRecord>`
  - `get_track_forensics_batch_async(&self, track_ids: Vec<i64>)` / `worklist_forensics_overview_async(&self, worklist_id: Option<i64>)`
  - `dsp_workspace_settings(&self) -> DspWorkspaceSettings`, `update_dsp_workspace(&self, next: DspWorkspaceSettings) -> Result<(), RpcErrorPayload>`, `import_autoeq_into_active_slot(&self, text: &str, name: Option<String>) -> Result<DspWorkspaceSettings, RpcErrorPayload>`, `reset_dsp_clipping(&self)`

- [ ] **Step 1: Write failing `rv-ai` tool/skill parity & `rv-app` safety-guard / import-isolation tests**
  - In `crates/rv-ai/src/parity_tests.rs` & `cap_tests.rs`:
    - Assert 18 tools in `tool_name::ALL`, 9 built-in skills in `builtin_skill_parse_count()`, bounded output caps on `analyze_audio_forensics` across 500 tracks, and `apply_dsp_preset` backing up prior `SlotA` into `SlotB` while enforcing `recommended_anti_clip_preamp_db`.
  - In `crates/rv-app/src/tests/e2e.rs`:
    - `auto_forensics_on_import_runs_on_explicit_import_paths_but_never_on_scan_roots`
    - `compare_track_masterings_ranks_verified_dr13_edition_above_padded_24bit_and_clipped_brickwall_transcode`

- [ ] **Step 2: Run `rv-ai` & `rv-app` tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ai -p rv-app`
  - Expected: FAIL.

- [ ] **Step 3: Author 2 built-in skills, add 4 AI tools in `rv-ai` & wire `forensics_queue` + `dsp_ops` in `rv-app`**
  - Write `assets/skills/audio-forensics/SKILL.md` and `assets/skills/headphone-eq-tuning/SKILL.md` and register them in `crates/rv-ai/src/skills.rs`.
  - Extend `LibraryToolMediaOps` and `library_tools.rs` with the 4 tools (updating `parity_tests.rs` and `cap_tests.rs` tool/skill counts cleanly).
  - Implement `ForensicsQueueService` (`crates/rv-app/src/forensics_queue.rs`, emitting `BackendEvent` / `HostEvent` updates on progress & completion; triggered automatically at concurrency `2` only inside explicit `import_library_paths` when `settings.library.auto_forensics_on_import` is `true`, never inside `scan_roots`) and `dsp_ops.rs` (including forwarding active `DspChainProfile` into `transcode_queue.rs` when `mastering.bake_active_dsp` is `true`, and populating `AudioTrackSource.integrated_lufs` from `track_forensics` when cached).

- [ ] **Step 4: Run `rv-ai` & `rv-app` tests & Clippy**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ai -p rv-app
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-ai -p rv-app --all-targets -- -D warnings
    ```
  - Expected: All PASS.

---

### Task 7: Tier-6 `rv-plugin-dsp` (`DSP Studio` with Pre/Post RTA Canvas, AutoEQ, Convolver & Clipping LED), `chat` `"ask-prompt"` Command, Signal Path v3 & Transcode `bake_active_dsp` UI

**Files:**
- Create: `crates/plugins/dsp/Cargo.toml`
- Create: `crates/plugins/dsp/src/lib.rs`
- Create: `crates/plugins/dsp/src/view.rs`
- Create: `crates/plugins/dsp/src/rta_peq_canvas.rs`
- Create: `crates/plugins/dsp/src/peq_tab.rs`
- Create: `crates/plugins/dsp/src/spatial_ir_tab.rs`
- Create: `crates/plugins/dsp/src/mastering_tab.rs`
- Create: `crates/plugins/dsp/messages/dsp.en-US.json` (+ other 9 `dsp.<locale>.json` files)
- Modify: `crates/plugins/chat/src/{lib.rs, tab_state.rs, view.rs}`
- Modify: `crates/plugins/player/src/signal_path.rs`
- Modify: `crates/plugins/player/messages/player.en-US.json` (+ other 9 `player.<locale>.json` files)
- Modify: `crates/plugins/transcode/src/{state.rs, mastering_section.rs}`
- Modify: `crates/plugins/transcode/messages/transcode.en-US.json` (+ other 9 `transcode.<locale>.json` files)

**Interfaces:**
- Stable component IDs produced:
  - `rv-plugin-dsp` (module `"dsp"`, entry `"dsp.studio"`):
    - Header: `dsp-slot-tabs` (`dsp-slot-bypass`, `dsp-slot-a`, `dsp-slot-b`), `dsp-copy-a-to-b`, `dsp-clipping-badge`, `dsp-import-autoeq-btn`, `dsp-ask-ai-btn`, `dsp-bitperfect-unlock-banner`, `dsp-bitperfect-unlock-btn`
    - Canvas: `dsp-rta-peq-canvas` (rendering `TapPoint::PreDsp` + `TapPoint::PreFader` live FFT RTA + L/R analytic response curve + band handles `dsp-band-node-{idx}`)
    - Sub-tabs: `dsp-section-tabs` (`dsp-tab-peq`, `dsp-tab-spatial-ir`, `dsp-tab-mastering`) with `dsp-auto-preamp-switch`, `dsp-add-band-btn`, `dsp-convolver-switch`, `dsp-convolver-load-ir-btn`, `dsp-crossfeed-select`, `dsp-loudness-select`, `dsp-headroom-slider`, `dsp-hdcd-switch`, `dsp-deemphasis-select`, `dsp-upsample-select`
  - `rv-plugin-chat`: command `"ask-prompt"` accepting `Invocation.arg` to open/focus a chat tab with prefilled composer text
  - `rv-plugin-transcode`: `transcode-bake-dsp-switch` inside `transcode-mastering-disclosure`

- [ ] **Step 1: Read `.agents/skills/ui-component-primitives/SKILL.md` and write failing unit/catalog tests for `rv-plugin-dsp`, `chat` `"ask-prompt"`, Signal Path v3 & Transcode `bake_active_dsp`**
  - Add failing tests in `crates/plugins/chat/src/tests.rs` for `ChatEntry::plan_command("ask-prompt", ...)` and scaffold `crates/plugins/dsp` with failing unit tests verifying log-frequency ↔ canvas pixel projection, RTA bin aggregation, and AutoEQ import state updates.

- [ ] **Step 2: Run tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-chat -p rv-plugin-dsp`
  - Expected: FAIL.

- [ ] **Step 3: Implement `crates/plugins/dsp`, `chat` `"ask-prompt"`, Signal Path v3 rows & `transcode-bake-dsp-switch` + 10-locale catalogs**
  - Build `rv-plugin-dsp` (`#![forbid(unsafe_code)]`, `[lints] workspace = true`, `test-support` feature, registered in root `Cargo.toml`) strictly from `rv-ui-kit` primitives (`SurfaceCard`, `MonoSegmentedTabs`, `MonoButton`, `MonoSwitch`, `TrackSlider`, `FieldRow`, `AlertBanner`, `StatusBadge`, `compact_select`), keeping every `.rs` file `< 600` non-test lines and `.test_support()` before `.track_focus()`.
  - Add `"ask-prompt"` command handling in `crates/plugins/chat`, Signal Path v3 DSP/clipping badges in `crates/plugins/player/src/signal_path.rs`, and `transcode-bake-dsp-switch` in `crates/plugins/transcode/src/mastering_section.rs`, updating all 10 locales.

- [ ] **Step 4: Verify `rv-plugin-dsp`, `rv-plugin-chat`, `rv-plugin-player`, `rv-plugin-transcode` & `rv-i18n` build and pass unit tests**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-i18n -p rv-plugin-dsp -p rv-plugin-chat -p rv-plugin-player -p rv-plugin-transcode
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-plugin-dsp -p rv-plugin-chat -p rv-plugin-player -p rv-plugin-transcode --all-targets -- -D warnings
    ```
  - Expected: All PASS.

---

### Task 8: Tier-6 `rv-plugin-forensics` (`Audio Forensics & Bit-Monitor`), `rv-ui` Shell Registration, Multi-Locale UI Tests & Full Workspace Gate

**Files:**
- Create: `crates/plugins/forensics/Cargo.toml`
- Create: `crates/plugins/forensics/src/lib.rs`
- Create: `crates/plugins/forensics/src/view.rs`
- Create: `crates/plugins/forensics/src/table_pane.rs`
- Create: `crates/plugins/forensics/src/microscope_drawer.rs`
- Create: `crates/plugins/forensics/src/bit_monitor_canvas.rs`
- Create: `crates/plugins/forensics/messages/forensics.en-US.json` (+ other 9 `forensics.<locale>.json` files)
- Modify: `Cargo.toml`
- Modify: `crates/rv-ui/Cargo.toml`
- Modify: `crates/rv-ui/src/plugins/mod.rs`
- Modify: `crates/rv-plugin-api/src/host.rs` (`HostEvent::ForensicsQueueChanged` + `HostEvent::DspSettingsChanged` if needed)
- Modify: `crates/rv-ui/src/settings/general.rs`
- Modify: `crates/rv-ui/src/settings/search_index.rs`
- Modify: `messages/parts/settings.en-US.json` (+ other 9 `settings.<locale>.json` files)
- Create: `crates/rv-ui/tests/plugins/dsp.rs`
- Create: `crates/rv-ui/tests/plugins/forensics.rs`
- Modify: `crates/rv-ui/tests/plugins.rs`

**Interfaces:**
- Stable component IDs produced:
  - `rv-plugin-forensics` (module `"forensics"`, entry `"forensics.inspector"` + track context menu `"audit"`):
    - Toolbar: `forensics-analyze-selection-btn`, `forensics-analyze-worklist-btn`, `forensics-reanalyze-btn`, `forensics-cancel-btn`, `forensics-filter-tabs` (`forensics-filter-all`, `forensics-filter-verified`, `forensics-filter-suspect`, `forensics-filter-padded`, `forensics-filter-corrupted`)
    - Table & Microscope Drawer: `forensics-results-list`, `forensics-row-{track_id}`, `forensics-bit-monitor-canvas`, `forensics-spectrum-curve`, `forensics-open-spectrogram-btn` (`host.run_plugin_command("spectrogram.track", "inspect", ...)`), `forensics-ask-ai-btn` (`host.run_plugin_command("chat", "ask-prompt", ...)`)
  - `Settings → General`: `auto-forensics-on-import` (`FieldRow`), `settings-auto-forensics-switch` (`MonoSwitch`)

- [ ] **Step 1: Write failing GPUI integration & RTL geometry tests for `rv-plugin-dsp`, `rv-plugin-forensics` & `Settings → General`**
  - Synthesize deterministic pure-Rust `.flac`/`.wav` test audio fixtures via `rv_codec::encoder` (avoiding `require_media_tool` FFmpeg subprocesses so tests run parallel and satisfy `nextest_media_tools_filter_covers_every_ffmpeg_plugin_test`).
  - In `crates/rv-ui/tests/plugins/dsp.rs`:
    - `dsp_studio_switches_ab_bypass_imports_autoeq_unlocks_bitperfect_banner_and_passes_rtl_geometry`: verify `Slot A / Slot B / Bypass`, AutoEQ import, `ExclusiveBitPerfect` unlock button switching to `Exclusive`, `"AI 调音副驾"` launching `chat` via `PluginHost`, and `assert_no_unexpected_text_overlap` / `assert_visible_not_clipped` across `en-US`, `zh-Hans`, and RTL `ar`.
  - In `crates/rv-ui/tests/plugins/forensics.rs`:
    - `forensics_inspector_audits_padded_and_suspect_tracks_renders_bit_monitor_opens_spectrogram_and_chat_and_passes_rtl_geometry`: audit a true 24-bit track + a 16-in-24 zero-padded track, verify Verdict badges & `Bit-Monitor` detail drawer, click `forensics-open-spectrogram-btn` and assert `spectrogram.track` opens, click `forensics-ask-ai-btn` and assert `chat` receives the forensics prompt, and audit layout geometry across `en-US`, `zh-Hans`, and `ar`.

- [ ] **Step 2: Run plugin UI tests to verify failure**
  - Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test plugins -- dsp forensics`
  - Expected: FAIL.

- [ ] **Step 3: Implement `crates/plugins/forensics`, register both plugins in `crates/rv-ui`, and add `Settings → General` switch**
  - Implement `crates/plugins/forensics` (`#![forbid(unsafe_code)]`, `[lints] workspace = true`, `test-support` feature, 10-locale `forensics.*.json`).
  - Wire `rv-plugin-dsp` and `rv-plugin-forensics` into `crates/rv-ui/Cargo.toml` (forwarding `test-support`), `builtin_modules()` in `crates/rv-ui/src/plugins/mod.rs`, and `crates/rv-ui/tests/plugins.rs`.
  - Add `auto-forensics-on-import` in `crates/rv-ui/src/settings/general.rs` + `search_index.rs` + 10-locale `settings.*.json`.

- [ ] **Step 4: Run plugin UI suite, offscreen GPU rendering suite, and full `scripts/guardrails.sh --full` gate**
  - Run:
    ```bash
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test plugins
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test rendering
    CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 bash scripts/guardrails.sh --full
    ```
  - Expected: `scripts/guardrails.sh --full` exits `0` with 0 violations across all `xtask` rules (including DAG plugin isolation, zero `unsafe`, 10-locale parity, UI component primitives, and `<= 1200` line caps), 5-target Clippy, `cargo machete`, `cargo deny`, workspace `nextest`, plugin UI `nextest`, GPU `rendering`, and `rustdoc`.
