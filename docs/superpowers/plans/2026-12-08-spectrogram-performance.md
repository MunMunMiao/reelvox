# Spectrogram Fast STFT & Spek-Style Progressive Streaming Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make spectrogram analysis and rendering 6–10× faster end-to-end and stream progressive left-to-right column updates onto the GPU canvas within `< 50 ms` of opening or switching tracks.

**Architecture:** Replace per-lane scalar complex FFTs and per-sample modulo ring writes in `rv-audio` with a precomputed `f32` `FftPlan` using 2-for-1 real-signal complex packing (computing `L`, `R`, `Mid`, and `Side` in 1 FFT instead of 4), half-length mono real-FFT, block-skipping ring ingestion, `O(N)` cutoff selection, and incremental `SpectrogramColumnBatch` delta streaming. Extend `reelvox-worker` and `AppService` with `SpectrogramWorkerEvent::Columns` streaming plus an opt-in pre-warmed standby worker subprocess, and upgrade `rv-plugin-spectrogram` with `dev` `opt-level = 2`, a separable `16,001`-entry `i16` LUT texture rasterizer, and coalesced Spek-style progressive GPU texture updates.

**Tech Stack:** Rust 2024 (`resolver = "3"`), `rv-audio` (`rodio` / FFmpeg sidecar DSP), `rv-app` (`reelvox-worker` stdio IPC), `rv-plugin-spectrogram` & `rv-ui` (`gpui-kit` `0.11.0` / `gpui-fast` `0.1.19`, Metal/WGPU offscreen `RenderImage`).

**Spec:** `docs/superpowers/specs/2026-12-08-spectrogram-performance-design.md`

## Global Constraints

- `#![forbid(unsafe_code)]` in every crate outside `crates/rv-taglib`; zero `unsafe` blocks anywhere in this plan (Decision #8, Rule 2).
- Zero new third-party dependencies; `Cargo.lock` and `deny.toml` must not change.
- Strict downward crate DAG: `rv-audio` (Tier 2) never depends on `rv-app` or `gpui*`; `rv-plugin-spectrogram` (Tier 6) calls engine operations exclusively through narrow `AppService` methods (Decision #30, Rule 7).
- Every production Rust file under UI source roots (`crates/plugins/*/src/`, `crates/rv-ui/src/`, `crates/rv-ui-kit/src/`, `crates/rv-plugin-api/src/`) stays `<= 1200` non-test lines (Rule 3).
- Prefix all non-interactive Cargo commands with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`.
- Do NOT run `git commit`, `git reset`, `git checkout`, or `git stash` — the workspace contains uncommitted changes that must remain untouched.

## Review Focus

1. **Online `2:1` `merge_columns` mid-stream during progressive column streaming (unknown duration or underestimated length):** When `Accumulator::merge_columns` halves already-emitted grids, `emitted_cursor` must halve in lockstep and `SpectrogramColumnBatch.merge_count` must tell `ProgressiveSpectrogramBuilder` how many `2:1` halvings to apply before appending new columns so final progressive grids match batch `compute_spectrogram` identically (pinned in Task 1).
2. **Packed Real-FFT DC (`0 Hz`), Nyquist (`fs/2`), odd channel counts (`1`, `3`, `6`), and ultra-short (`< fft_size`) streams:** Conjugate unpack index `m = (N - k) & (N - 1)` at `k = 0` and `k = N/2`, trailing odd channel `N/2` real-FFT unpack, anti-phase `Mid`/`Side` cancellation, and `< fft_size` zero-padded frames must match direct reference STFT within `±2` `i16` (`0.02 dB`) units (pinned in Task 1).
3. **Mid-stream cancellation, worker crash, and `worker_counts().spectrogram == 0` invariants:** Only final `Completed` data may enter `SpectrogramCache`; cancelling mid-stream must discard partial data and reap the worker; headless `AppService::open` and `analyze_spectrogram*` must leave `worker_counts().spectrogram == 0` unless `prewarm_spectrogram_worker` was explicitly called, and an unused standby worker must be reaped after `idle_timeout` and on `shutdown()` (pinned in Task 2).
4. **Partial snapshot under `SpectrogramTimeAlign::Normalized` multi-track comparison:** A 25%-decoded track in `Normalized` mode must map `0..decoded_sec` across `0..25%` of its `expected_duration_sec` (`row.duration_ms / 1000.0`) leaving `25%..100%` at `floor_db`, rather than stretching partial audio across `0..100%` and squishing leftward on subsequent ticks (pinned in Task 3).
5. **Stale progressive snapshots and unbounded in-flight texture jobs on rapid track / FFT switches:** Rapidly switching tracks or `fft_size` while partial snapshots and `spawn_blocking` texture builds are in flight must discard stale generations (calling `cx.drop_image` on superseded `RenderImage`s) and keep at most 1 background texture build in flight per tab via `textures_in_flight` + `textures_dirty` coalescing (pinned in Task 3 and Task 4).

---

### Task 1: Fast Real-Packed STFT, Block-Skipping Ring & Progressive Column Streamer (`rv-audio`)

**Files:**
- Modify: `crates/rv-audio/src/analysis.rs:610-656`
- Modify: `crates/rv-audio/src/spectrogram.rs`
- Modify: `crates/rv-audio/src/lib.rs:46-52`

**Interfaces:**
- Consumes: existing `AudioDecodeError`, `DecodeCancelToken`, `WindowKind`, `stream_audio_pcm`.
- Produces (re-exported from `crates/rv-audio/src/lib.rs`):
  - `pub struct SpectrogramColumnBatch` with public fields:
    - `pub sample_rate: u32`
    - `pub channels: u16`
    - `pub fft_size: usize`
    - `pub window: WindowKind`
    - `pub freq_bins: usize`
    - `pub merge_count: u32`
    - `pub appended_columns: usize`
    - `pub total_frames: u64`
    - `pub progress: f32`
    - `pub grids: Vec<Vec<i16>>`
    - `pub mid_grid: Option<Vec<i16>>`
    - `pub side_grid: Option<Vec<i16>>`
  - `pub struct ProgressiveSpectrogramBuilder` (`Default`, `Debug`, `Clone`):
    - `pub fn new() -> Self`
    - `pub fn apply_batch(&mut self, batch: SpectrogramColumnBatch) -> Result<(), AudioDecodeError>`
    - `pub fn snapshot(&self) -> Option<SpectrogramData>`
  - `pub fn compute_spectrogram_streaming(request: &SpectrogramRequest, cancel: &DecodeCancelToken, on_progress: &mut impl FnMut(f32), on_batch: &mut impl FnMut(SpectrogramColumnBatch), chunk_counter: Option<&AtomicU64>) -> Result<SpectrogramData, AudioDecodeError>`
  - Fast grid accessors on `SpectrogramData` for LUT rasterization:
    - `pub fn physical_grids(&self) -> &[Vec<i16>]`
    - `pub fn mid_grid(&self) -> Option<&[i16]>`
    - `pub fn side_grid(&self) -> Option<&[i16]>`

- [ ] **Step 1: Write failing DSP equivalence & progressive-merge unit tests in `crates/rv-audio/src/spectrogram.rs`**

Add unit tests in `crates/rv-audio/src/spectrogram.rs`:
- `packed_real_fft_matches_reference_across_dc_nyquist_channels_and_short_streams`: verifies DC offset (`0.25`), Nyquist (`sample_rate / 2`), L-only (`1 kHz`) + R-only (`7 kHz`), in-phase / anti-phase `Mid` vs `Side` (`<= -150 dB` cancelled lane, peak within `±0.5 dB` active lane), `1`, `2`, `3`, and `6` channel inputs, and `< fft_size` (`300` frames at `fft_size = 2048`) produce finite grids and `measured_cutoff_hz` consistent within `±2` `i16` (`0.02 dB`) against a direct reference complex-FFT calculation.
- `block_skipping_ring_matches_frame_by_frame_when_hop_exceeds_fft_size`: verifies a `10.0 s` `48 kHz` stereo multi-tone signal with `fft_size = 1024, max_columns = 128` (`hop = 3750 > fft_size`) yields identical `total_frames`, `peak_dbfs`, `rms_dbfs`, `clipped_samples`, `columns`, and quantized grid cells to a short-hop pass.
- `progressive_builder_matches_batch_across_online_column_merges`: writes a multi-second WAV with `expected_duration_ms: None` and `max_columns: 64` (forcing multiple `2:1` `merge_columns` halvings during decode), runs `compute_spectrogram_streaming`, feeds every emitted `SpectrogramColumnBatch` into `ProgressiveSpectrogramBuilder`, asserts `>= 2` batches were emitted with at least one `batch.merge_count >= 1`, and asserts the builder's final `snapshot().unwrap()` has identical `columns`, `freq_bins`, `grids`, `mid_grid`, and `side_grid` to the returned `SpectrogramData`.

- [ ] **Step 2: Run `rv-audio` spectrogram tests to verify they fail**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-audio spectrogram`
Expected: FAIL to compile (`SpectrogramColumnBatch`, `ProgressiveSpectrogramBuilder`, `compute_spectrogram_streaming` undefined).

- [ ] **Step 3: Implement `FftPlan` in `crates/rv-audio/src/analysis.rs` and packed real-STFT + streaming batches in `crates/rv-audio/src/spectrogram.rs` & `lib.rs`**

1. In `crates/rv-audio/src/analysis.rs`:
   - Add `pub(crate) struct FftPlan` for power-of-two `n >= 2` with precomputed `bitrev: Vec<u32>` and stage-packed `f32` twiddle vectors (`twiddles_re`, `twiddles_im`), plus `pub(crate) fn transform(&self, re: &mut [f32], im: &mut [f32])`. Update `fft_in_place` to use or match the same radix-2 convention (`exp(-2πi k n / N)`).
2. In `crates/rv-audio/src/spectrogram.rs`:
   - Remove `mid_ring` and `side_ring` from `Accumulator`. Store `fft_full: FftPlan` (`fft_size`), `fft_half: Option<FftPlan>` (`fft_size / 2`, plus half-length real-unpack twiddle table `rfft_twiddles: Vec<(f32, f32)>` for `k = 0..fft_size / 2`).
   - In `emit_column`:
     - Process channel pairs `(0, 1)`, `(2, 3)`, … by windowing two real rings (`mask = fft_size - 1`, two contiguous slices `&ring[pos..n]` and `&ring[..pos]` when `filled == n`) into `re` and `im`, running one `fft_full.transform(&mut self.re, &mut self.im)`, and unpacking `A[k]` and `B[k]` for `k in 0..=n/2` (`m = (n - k) & mask`). For pair `(0, 1)` when `analyzed >= 2`, simultaneously emit `Mid[k] = 0.5 * (A[k] + B[k])` and `Side[k] = 0.5 * (A[k] - B[k])`.
     - For a single mono channel or trailing odd channel, pack even/odd windowed samples into `n/2` complex points, run `fft_half`, and unpack `0..=n/2` via standard radix-2 real-FFT symmetry.
     - Convert power `(re*re + im*im) * scale_sq` to quantized `i16` via `10.0 * power.log10()` (`power > 1.0e-32`, clamped to `DB_FLOOR..=0.0`) with zero `sqrt` calls.
   - In `push_interleaved`: scan `&samples[..frames * stride]` in a tight slice loop for `peak_abs`, `sum_sq`, and `clipped`; step from column trigger to column trigger, writing only the surviving trailing `step.min(fft_size)` frames into `self.rings` with power-of-two masking.
   - In `decode_native`: use `BufReader::with_capacity(64 * 1024, file)` and `NATIVE_CHUNK_SAMPLES = 16_384`.
   - In `measured_cutoff`: collect `i16` values per bin (`peak > -7_500`) and use `select_nth_unstable` instead of `sort_unstable_by`.
   - Track `emitted_columns: usize` and `pending_merges: u32` on `Accumulator` (updating `emitted_columns /= 2; pending_merges += 1;` inside `merge_columns()`). Emit `SpectrogramColumnBatch` during `compute_spectrogram_streaming` once `columns - emitted_columns >= 16` (or `>= 1` after `25 ms`) on first emit and every `60 ms` thereafter when `columns > emitted_columns`.
   - Implement `ProgressiveSpectrogramBuilder` and `SpectrogramData::{physical_grids, mid_grid, side_grid}`, and re-export the new public items in `crates/rv-audio/src/lib.rs`.

- [ ] **Step 4: Run `rv-audio` unit tests & Clippy**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-audio && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-audio --all-targets -- -D warnings`
Expected: PASS with 0 warnings.

---

### Task 2: Incremental Worker Column Protocol, Warm Standby Subprocess & Narrow `AppService` Streaming API (`rv-app`)

**Files:**
- Modify: `crates/rv-app/src/worker/protocol.rs:429-541`
- Modify: `crates/rv-app/src/worker/server.rs:30-60, 198-329`
- Modify: `crates/rv-app/src/worker/spectrogram_worker.rs`
- Modify: `crates/rv-app/src/worker/mod.rs:23, 116-140`
- Modify: `crates/rv-app/src/bin/reelvox-worker.rs:11-13, 137-156`
- Modify: `crates/rv-app/src/spectrogram_ops.rs`
- Test: `crates/rv-app/tests/worker_isolation.rs`

**Interfaces:**
- Consumes from Task 1 (`rv-audio`): `SpectrogramColumnBatch`, `ProgressiveSpectrogramBuilder`, `compute_spectrogram_streaming`.
- Produces on `rv_app::AppService`:
  - `pub fn analyze_spectrogram_streaming_blocking<P, S>(&self, track_id: i64, fft_size: usize, window: WindowKind, cancel: &DecodeCancelToken, on_progress: P, on_snapshot: S) -> Result<Arc<SpectrogramData>, RpcErrorPayload> where P: FnMut(f32), S: FnMut(Arc<SpectrogramData>)`
  - `pub fn prewarm_spectrogram_worker(&self)`

- [ ] **Step 1: Write failing worker streaming, cancellation-cache, and standby prewarm tests in `crates/rv-app/tests/worker_isolation.rs`**

Add tests in `crates/rv-app/tests/worker_isolation.rs`:
- `spectrogram_streaming_emits_progressive_snapshots_and_caches_only_completed`: imports a `441_000`-frame (`10 s`) WAV, calls `app.analyze_spectrogram_streaming_blocking(...)`, asserts `>= 1` progressive partial snapshot arrives with `0 < partial.columns() <= final_data.columns()`, asserts the returned final `SpectrogramData` equals `compute_spectrogram` bit-for-bit, asserts a subsequent call hits `SpectrogramCache` immediately (`pids.len() == 1`), and asserts `app.worker_counts().spectrogram == 0`.
- `spectrogram_prewarm_reuses_standby_pid_and_reaps_when_idle`: configures `idle_timeout: Duration::from_millis(200)`, calls `app.prewarm_spectrogram_worker()`, waits until `app.worker_counts().spectrogram == 1`, runs `analyze_spectrogram_blocking` on `warm.wav` and confirms `pids("spectrogram", "warm.wav").len() == 1` and `app.worker_counts().spectrogram == 0` right after completion; then calls `app.prewarm_spectrogram_worker()` again without analyzing and confirms `app.worker_counts().spectrogram` drops back to `0` within `2 s` after `idle_timeout`.
- `streaming_cancellation_discards_partial_cache_and_reaps_worker`: cancels a streaming analysis mid-flight, asserts `RpcErrorCode::Cancelled`, `app.worker_counts().spectrogram == 0`, and verifies a subsequent uncancelled run actually executes in a fresh worker (cache was not polluted by partial data).

- [ ] **Step 2: Run `worker_isolation` tests to verify they fail**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-app --test worker_isolation spectrogram`
Expected: FAIL to compile (`analyze_spectrogram_streaming_blocking` and `prewarm_spectrogram_worker` undefined).

- [ ] **Step 3: Implement `SpectrogramWorkerEvent::Columns`, standby prewarming, and `AppService` streaming methods**

1. In `crates/rv-app/src/worker/protocol.rs`:
   - Add `SpectrogramBatchHeader` (`sample_rate`, `channels`, `fft_size`, `window`, `freq_bins`, `merge_count`, `appended_columns`, `grid_count`, `has_mid`, `has_side`, `total_frames`, `progress`) with `pack(SpectrogramColumnBatch) -> io::Result<(Self, Vec<u8>)>` and `unpack(self, blob: &[u8]) -> io::Result<SpectrogramColumnBatch>` (validating `1..=8` `grid_count`, non-zero `appended_columns * freq_bins`, and `MAX_FRAME_BYTES`).
   - Add `Columns(SpectrogramBatchHeader)` to `SpectrogramWorkerEvent` and wire `WireHeader::blob_len`.
2. In `crates/rv-app/src/worker/server.rs` and `crates/rv-app/src/bin/reelvox-worker.rs`:
   - Add `pub fn serve_spectrogram_streaming` (keeping `serve_spectrogram` as a wrapper or updating `reelvox-worker.rs` to call `compute_spectrogram_streaming`) so the worker emits `SpectrogramWorkerEvent::Columns` frames during decode alongside `Progress`, `Heartbeat`, and final `Completed(SpectrogramHeader)`.
3. In `crates/rv-app/src/worker/spectrogram_worker.rs`:
   - Add `analyze_streaming` accepting `on_progress: &mut dyn FnMut(f32)` and `on_snapshot: &mut dyn FnMut(SpectrogramData)`: on each `SpectrogramWorkerEvent::Columns(header)`, unpack the batch, apply it to a local `ProgressiveSpectrogramBuilder`, and pass `snapshot` to `on_snapshot` (also updating `last_activity` and emitting `header.progress` if monotonic).
   - Add opt-in single-standby support (`standby: Option<(SpectrogramIo, Instant)>`, `warming: bool`):
     - `prewarm(&self)` returns immediately if `closed`, `standby.is_some()`, `warming`, or `active.len() >= config.spectrogram_max_concurrent`; otherwise spawns a background thread that launches `SpectrogramIo::spawn`, validates `Ready` within `config.startup_timeout`, stores `(io, Instant::now())` in `state.standby`, and schedules an idle-timeout check (`config.idle_timeout`) that kills and reaps the standby if still unused.
     - `analyze_streaming` checks out `state.standby.take()` if present and `io.child.is_running()` (skipping `spawn` and `validate_ready`!), falling back to fresh `SpectrogramIo::spawn` + `validate_ready` otherwise.
     - `live_count(&self)` counts running `active` children plus `1` if `standby` holds a running child. `shutdown(&self)` takes and kills/reaps `standby`, interrupts `active`, and waits until `!warming && active.is_empty()`.
4. In `crates/rv-app/src/spectrogram_ops.rs`:
   - Implement `analyze_spectrogram_streaming_blocking` (using `SpectrogramWorkerRunner::analyze_streaming` when `spectrogram_runner()` is `Some`, or `compute_spectrogram_streaming` + `ProgressiveSpectrogramBuilder` when `None`, caching only the final `Arc<SpectrogramData>`) and `prewarm_spectrogram_worker`. Keep `analyze_spectrogram` and `analyze_spectrogram_blocking` delegating to the streaming inner path with `|_| {}` for `on_snapshot`.

- [ ] **Step 4: Run `rv-app` unit & `worker_isolation` tests + Clippy**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-app && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-app --all-targets -- -D warnings`
Expected: PASS (including all existing `worker_isolation` tests) with 0 warnings.

---

### Task 3: Separable `i16` LUT Colormap, `dev` `opt-level = 2` & Spek-Style Progressive `SpectrogramView` (`Cargo.toml`, `rv-plugin-spectrogram`)

**Files:**
- Modify: `Cargo.toml:114-120`
- Modify: `crates/plugins/spectrogram/src/colormap.rs`
- Create: `crates/plugins/spectrogram/src/view/textures.rs`
- Modify: `crates/plugins/spectrogram/src/view.rs`
- Modify: `crates/plugins/spectrogram/src/view/render_view.rs`
- Modify: `crates/plugins/spectrogram/src/render.rs:900-998`

**Interfaces:**
- Consumes from Task 1 & Task 2:
  - `SpectrogramData::{physical_grids, mid_grid, side_grid}`
  - `AppService::{analyze_spectrogram_streaming_blocking, prewarm_spectrogram_worker}`
- Produces in `rv-plugin-spectrogram`:
  - `TextureParams` with `pub(crate) coverage_duration_sec: Option<f64>` (or per-track expected duration handling) so partial tracks sweep left-to-right in both `Seconds` and `Normalized` alignment modes.
  - Test hooks on `SpectrogramView` (`#[cfg(any(test, feature = "test-support"))]`, also re-exported as inherent methods):
    - `pub fn has_any_texture_for_test(&self) -> bool`
    - `pub fn is_loading_for_test(&self) -> bool`

- [ ] **Step 1: Write failing LUT equivalence & partial-coverage unit tests in `crates/plugins/spectrogram/src/colormap.rs`**

Add unit tests in `crates/plugins/spectrogram/src/colormap.rs`:
- `lut_rasterizer_matches_sample_db_across_modes_scales_and_palettes`: generates a stereo multi-tone + noise `SpectrogramData`, rasterizes `128 × 96` images across all 6 `SpectrogramChannelMode`s (`Combined`, `SplitChannels`, `Left`, `Right`, `Mid`, `Side`), all 3 `SpectrogramFreqScale`s (`Linear`, `Log`, `Mel`), and light/dark `Mono` + `Spek` palettes, and asserts every pixel's RGB channels match a direct per-pixel `data.sample_db` reference within `±1` (`u8` rounding).
- `partial_track_sweeps_left_to_right_in_both_seconds_and_normalized_modes`: builds a `1.0 s` `SpectrogramData` with a steady `1 kHz` tone while setting expected full duration to `4.0 s` (`total_duration_sec: Some(4.0)`, partial `expected_track_duration_sec: Some(4.0)`), and asserts that in **both** `SpectrogramTimeAlign::Seconds` and `SpectrogramTimeAlign::Normalized`, `px < width / 4 - 2` carries the bright `1 kHz` tone while `px > width / 4 + 2` is strictly the `floor_db` background colour (no stretching across 100%).

- [ ] **Step 2: Run `rv-plugin-spectrogram` tests to verify they fail**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-spectrogram`
Expected: FAIL on the new partial-coverage / LUT assertions.

- [ ] **Step 3: Enable `dev` `opt-level = 2`, implement the LUT rasterizer, split `view/textures.rs`, and wire progressive streaming in `SpectrogramView`**

1. In `Cargo.toml`:
   - Add `[profile.dev.package.rv-core] opt-level = 2` and `[profile.dev.package.rv-plugin-spectrogram] opt-level = 2` directly beneath `[profile.dev.package.rv-audio]`.
2. In `crates/plugins/spectrogram/src/colormap.rs`:
   - Add `pub(crate) expected_track_duration_sec: Option<f64>` (defaulting to `None` when finalized) on `TextureParams` (updating callers in `export.rs` with `expected_track_duration_sec: None`).
   - Precompute `col_for_x: Vec<Option<usize>>` (`width` entries) and `bin_for_y: Vec<Option<usize>>` (`height` entries) once per `render_track_rgba` / `render_diff_rgba` / `build_track_textures` / `build_diff_texture`. When `expected_track_duration_sec` exceeds `data.stats().duration_secs` (a partial snapshot), `Normalized` maps `t_norm * expected_track_duration_sec` against `data.stats().duration_secs` so `time > decoded_secs` yields `None` (floor colour) instead of stretching!
   - Build a `16,001`-entry `[u8; 4]` LUT for single-grid lanes (writing BGRA directly for `RenderImage` builders so no second-pass channel swap is needed, and RGBA for `RgbaImage` callers) and a `OnceLock<Box<[f32; 16_001]>>` `i16 -> linear power` table (`10^(db / 10)`) for multi-channel `Combined` averaging (`0` `powf` calls per pixel).
3. Split texture lifecycle helpers out of `crates/plugins/spectrogram/src/view.rs` into `crates/plugins/spectrogram/src/view/textures.rs` (keeping `view.rs` and every file in `crates/plugins/spectrogram/src/` well under `900` non-test lines) and wire progressive streaming:
   - Add `pub(crate) is_partial: bool` to `TrackSlot` (`crates/plugins/spectrogram/src/render.rs`), plus `TrackSlot::expected_duration_sec(&self) -> f64` returning `(row.duration_ms as f64 / 1000.0).max(decoded)` while `is_partial` (when `row.duration_ms > 0`) and `decoded` once `!is_partial`.
   - Use `expected_duration_sec()` in `aligned_duration()`, `track_time_scale()`, `RenderTrackInfo.duration_sec`, and pass `total_duration_sec: Some(if compare { duration } else { slot.expected_duration_sec() })` and `expected_track_duration_sec: slot.is_partial.then(|| slot.expected_duration_sec())` into `TextureParams`.
   - Coalesce background texture builds with `textures_in_flight: bool` and `textures_dirty: bool` on `SpectrogramView`: `ensure_textures` starts at most 1 background build batch at a time; if `data_revision` or `config` changes while in flight, `textures_dirty` triggers one immediate follow-up rebuild when the in-flight batch finishes, dropping any superseded `RenderImage`s cleanly via `cx.drop_image`.
   - Update `restart_analysis` to call `app.analyze_spectrogram_streaming_blocking`, pushing partial snapshots into a shared latest-wins `Arc<Mutex<HashMap<(u64, i64), Arc<SpectrogramData>>>>` and notifying a lightweight UI pump task (or channel) that applies the latest partial snapshot (`slot.data = Some(partial); slot.is_partial = true; self.data_revision += 1; cx.notify()`), while `analysis_finished` sets `slot.is_partial = false`.
   - Update `is_loading()` to `self.slots.iter().any(|slot| (slot.data.is_none() || slot.is_partial) && slot.error.is_none())`, `all_slots_ready_for_test()` to also require `!slot.is_partial`, and add `has_any_texture_for_test(&self) -> bool` and `is_loading_for_test(&self) -> bool`.
   - Call `self.host.services().app(cx).prewarm_spectrogram_worker()` when `SpectrogramView` mounts while `visible`, transitions to `TabVisibility::Visible`, or finishes an analysis while `visible`.

- [ ] **Step 4: Run `rv-plugin-spectrogram` unit tests & Clippy**

Run: `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-plugin-spectrogram && CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy -p rv-plugin-spectrogram --all-targets -- -D warnings`
Expected: PASS with 0 warnings.

---

### Task 4: Progressive Streaming UI Integration Tests, Offscreen GPU Probe & Full Guardrails (`rv-ui`)

**Files:**
- Modify: `crates/rv-ui/tests/plugins/spectrogram.rs`
- Modify: `crates/rv-ui/tests/rendering.rs`

**Interfaces:**
- Consumes from Tasks 1–3: `SpectrogramView::{gate_decode_for_test, has_any_texture_for_test, is_loading_for_test, all_slots_ready_for_test, texture_generation_for_test}`.
- Produces: End-to-end UI and offscreen Metal GPU regression coverage plus clean whole-workspace verification.

- [ ] **Step 1: Write progressive-paint-while-loading & rapid-switch coalescing tests in `crates/rv-ui/tests/plugins/spectrogram.rs` and `crates/rv-ui/tests/rendering.rs`**

1. In `crates/rv-ui/tests/plugins/spectrogram.rs`:
   - Update `gate_decode_for_test` (if needed so it can pause *after* `progress >= 0.25` when at least 1 progressive batch has been emitted) and add `progressive_streaming_paints_partial_texture_before_decode_completes`: writes a `3.0 s` `44.1 kHz` unseeded WAV file on disk, opens `spectrogram.track`, pauses decode mid-stream via `gate_decode_for_test`, waits on the UI loop until `view.has_any_texture_for_test() && view.is_loading_for_test()`, asserts both `spectrogram-{tab}-canvas` AND `spectrogram-{tab}-progress` are mounted simultaneously while `!view.all_slots_ready_for_test()`, then releases the gate and waits until `view.all_slots_ready_for_test() && !view.is_loading_for_test()` (progress bar unmounts, final texture ready).
   - Add `rapid_track_switch_during_progressive_decode_discards_stale_snapshots`: starts decoding track A (unseeded WAV, gated mid-stream) in `spectrogram.live`, switches playback to track B (seeded) before releasing track A's gate, releases track A, and asserts `displayed_track_ids` stays `[track_b]` and `all_slots_ready_for_test()` settles cleanly without track A overwriting track B.
2. In `crates/rv-ui/tests/rendering.rs`:
   - Extend the spectrogram GPU rendering probe (or add a sub-check inside `spectrogram_renders_heatmap_diff_and_wipe_pixels`) verifying that an unseeded WAV file decoded through the real streaming path paints saturated tone pixels cleanly on the Metal offscreen surface.

- [ ] **Step 2: Run `rv-ui` spectrogram plugin tests and offscreen GPU rendering probes**

Run:
- `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test plugins -- 'spectrogram::'`
- `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -p rv-ui --features test-support --test rendering`
Expected: All `spectrogram::` plugin UI tests and all offscreen GPU rendering probes PASS.

- [ ] **Step 3: Run full workspace guardrails and nextest suites**

Run:
- `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 bash scripts/guardrails.sh --lint`
- `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run --workspace --profile ci -E 'not binary(=rendering)'`
- `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 cargo nextest run --locked -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'`
Expected: 0 guardrail violations, 0 Clippy/machete warnings across all 5 targets, and 100% test pass rate.
