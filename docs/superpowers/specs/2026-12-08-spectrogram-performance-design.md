# Spectrogram Fast STFT & Spek-Style Progressive Streaming Design

- **Date:** 2026-12-08
- **Status:** Approved
- **Scope:** `Cargo.toml`, `crates/rv-audio`, `crates/rv-app`, `crates/plugins/spectrogram`, `crates/rv-ui` (integration & GPU rendering tests)

---

## 1. Intent & Why

Opening `实时声谱图` (`spectrogram.live`) or `曲目声谱图` (`spectrogram.track`) and switching tracks currently feels slow for five compounding reasons:

1. **All-or-nothing batch rendering:** `SpectrogramView` displays nothing (only a progress bar) until the entire audio file is decoded from `0:00` to EOF, transformed, serialized across the worker pipe, and rasterized into a texture.
2. **4× redundant FFT work on stereo tracks:** `Accumulator::emit_column` in `crates/rv-audio/src/spectrogram.rs` runs four separate full `N`-point complex FFTs per column (`Left`, `Right`, `Mid`, `Side`) plus `4 × (N/2 + 1)` `sqrt` and `log10` calls.
3. **Unoptimized scalar FFT, per-sample ring writes, and `O(B · C log C)` cutoff sorting:** `fft_in_place` recomputes `f64` trig steps and bit-reversal indices on every column; `push_interleaved` writes and modulo-indexes every PCM frame even when `hop >> fft_size` (overwriting 70%–97% of ring entries unread); `decode_native` uses an 8 KiB default `BufReader`; and `measured_cutoff` runs `1,025` full float sorts.
4. **Slow texture rasterization & unoptimized `dev` profile:** `crates/plugins/spectrogram/src/colormap.rs` evaluates `sample_db` (`2 × 10.0f64.powf` + `log10` in `Combined` mode) and `RgbaImage::put_pixel` `640 × 320 = 204,800` times per texture, while `rv-plugin-spectrogram` and `rv-core` compile at `opt-level = 0` in `[profile.dev]`.
5. **Subprocess cold-start per analysis:** `SpectrogramWorkerRunner` spawns a brand-new `reelvox-worker --worker spectrogram` child and waits for its `Ready` handshake on every uncached track switch.

The user wants spectrogram rendering to feel immediate and responsive like Spek: fast end-to-end throughput for normal tracks and immediate left-to-right progressive visual feedback while decoding.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
- **First visual column slice on screen within `< 50 ms`** of opening or switching tracks (for readable local files), sweeping left-to-right across the full expected timeline (`0:00 .. total_duration`) as decoding progresses.
- **4–10× faster full-track STFT throughput** in `rv-audio` without adding external FFT crates or `unsafe` code, while preserving all four `Left`, `Right`, `Mid`, `Side` grids for instant zero-redecode channel-mode switching.
- **Sub-millisecond (`< 1 ms` optimized) `640 × 320` texture rasterization** in `rv-plugin-spectrogram`, compiled with `opt-level = 2` in `dev` builds too.
- **Zero worker spawn latency on live UI track switches** via an opt-in pre-warmed standby `reelvox-worker --worker spectrogram` process that keeps one-request-per-process crash/cancel isolation intact.
- **Bit-compatible acoustic accuracy:** final `SpectrogramData` columns, `Peak`/`RMS`/`Clips`, `measured_cutoff_hz`, Mid/Side phase cancellation, and `SpectrogramCache` behavior match existing DSP contracts within `±0.02 dB` (`±2` quantized `0.01 dB` `i16` units).

### Non-Goals
- Changing FFmpeg sidecar licensing or linking (FFmpeg/ffprobe remain external LGPL sidecars per Decision #7).
- Persisting spectrogram caches to SQLite or disk (the existing 12-entry / 128 MiB in-memory `SpectrogramCache` remains authoritative).
- Changing PNG export resolution (`1600 × 900+`) or layout geometry.

### Anti-Goals
- **Never introduce `unsafe`** outside `crates/rv-taglib` (Decision #8 / Rule 2).
- **Never weaken worker isolation:** a hung or crashing decoder/FFmpeg child must still terminate promptly on stdin EOF / `DecodeCancelToken` cancellation without poisoning subsequent requests, and headless `AppService::open` / `analyze_spectrogram` calls must still leave `worker_counts().spectrogram == 0` when `prewarm_spectrogram_worker` was not requested.
- **Never introduce `O(N²)` IPC traffic** by resending full multi-megabyte grids on every progressive tick, and never queue unbounded stale texture-rasterization jobs on the UI blocking pool.

---

## 3. Constraints

- **Crate DAG & isolation (`AGENTS.md` §2):** `rv-audio` (Tier 2) must not depend on `rv-app` or `gpui*`; `rv-plugin-spectrogram` (Tier 6) accesses engine operations only through narrow `AppService` methods (Decision #30, Rule 7).
- **Zero new third-party dependencies:** `Cargo.lock` and `deny.toml` remain untouched.
- **Module size limit (Rule 3):** Every UI production Rust file under `crates/plugins/spectrogram/src/` and `crates/rv-ui/src/` must remain `<= 1200` non-test lines (split submodules if any file approaches the cap).
- **Git hygiene:** Do not run `git commit`, `git reset`, `git checkout`, or `git stash` in the dirty working tree.

---

## 4. Approaches Considered

1. **Approach A — Compute & pipeline acceleration only (batch-only display):**
   Optimize STFT math, LUT colormap rasterization, `dev` `opt-level = 2`, and warm standby worker, but still wait for 100% decode completion before painting.
   - *Trade-off:* Simpler worker protocol, but 40–60 minute CUE album images, `192 kHz` Hi-Res files, FFmpeg-decoded formats, and `8192`-point FFTs still show a blank canvas until EOF.
2. **Approach B (Selected) — Full compute/pipeline acceleration + Spek-style progressive column streaming:**
   Combine all Approach A optimizations with incremental column-delta streaming (`rv-audio` → `reelvox-worker` → `AppService` → `SpectrogramView`) so partial `SpectrogramData` snapshots render left-to-right during decode and finalize into `SpectrogramCache` on completion.
   - *Why selected:* Delivers both ~6–10× faster total completion time AND `< 50 ms` time-to-first-pixels regardless of track length or codec.

---

## 5. Detailed Design

### 5.1 Fast Real-Packed STFT & Ring Ingestion (`crates/rv-audio`)

1. **Reusable `FftPlan` (`crates/rv-audio/src/analysis.rs`):**
   - Add an internal safe `FftPlan` struct for power-of-two `N` holding precomputed `bitrev: Vec<u32>` and per-stage `f32` twiddle tables (`twiddles_re: Vec<f32>`, `twiddles_im: Vec<f32>`), eliminating per-column `sin`/`cos` calls, `f32↔f64` butterfly casts, and `O(N)` bit-reversal index computation.
   - Keep `fft_in_place` available (delegating to `FftPlan` or keeping existing callers working) so `SpectrumAnalyzer` also benefits or remains unchanged.

2. **2-for-1 Real-Signal Complex FFT & DFT-Linear `Mid/Side` (`crates/rv-audio/src/spectrogram.rs`):**
   - Remove `mid_ring` and `side_ring` completely (saving 2 ring buffers and 2 per-frame writes).
   - **Channel pairs (`(0, 1)`, `(2, 3)`, …):** Pack two windowed real channels into one `N`-point complex buffer `z[n] = (ch_a[n] * w[n]) + i * (ch_b[n] * w[n])`, execute **one** `N`-point `FftPlan::transform`, and unpack bins `k in 0..=N/2` (`m = (N - k) & (N - 1)`) via conjugate symmetry:
     - `A[k] = (0.5 * ( zr[k] + zr[m]),  0.5 * (zi[k] - zi[m]))`
     - `B[k] = (0.5 * ( zi[k] + zi[m]), -0.5 * (zr[k] - zr[m]))`
   - **Stereo `Mid` / `Side` from `(A, B)` of channels `(0, 1)` (`analyzed >= 2`):**
     By linearity of windowing and the DFT:
     - `Mid[k]  = (0.5 * (A_re + B_re), 0.5 * (A_im + B_im))`
     - `Side[k] = (0.5 * (A_re - B_re), 0.5 * (A_im - B_im))`
     Stereo column cost drops from **4 `N`-point FFTs to 1 `N`-point FFT** while producing all 4 grids (`L`, `R`, `Mid`, `Side`).
   - **Single / trailing odd channel (`analyzed == 1` or odd `analyzed`):**
     Pack `N` windowed real samples `x[0..N]` into an `N/2`-point complex FFT `z[j] = x[2j] + i * x[2j + 1]` (`j = 0..N/2 - 1`) using an `N/2`-point `FftPlan` and standard real-FFT radix-2 post-twiddle unpack (halving mono FFT cost as well).
   - **Power-domain dB without `sqrt`:**
     Compute `scale_sq = (2.0 / window_sum) * (2.0 / window_sum)` once; per bin, `power = (re * re + im * im) * scale_sq`, and `db = if power > 1.0e-32 { (10.0 * power.log10()).max(DB_FLOOR) } else { DB_FLOOR }`.

3. **Block-Skipping Ring Ingestion, 64 KiB `BufReader`, and `O(N)` Cutoff Selection:**
   - In `decode_native`, wrap `File` in `BufReader::with_capacity(64 * 1024, file)` and increase `NATIVE_CHUNK_SAMPLES` to `16_384` samples.
   - In `Accumulator::push_interleaved`:
     - Compute `peak_abs`, `sum_sq`, and `clipped` in a tight slice pass over `&samples[..frames * stride]`.
     - Advance through the input frames by `step = (frames - cursor)` bounded by the next column trigger (`needed = if filled < fft_size { (fft_size - filled).max(hop - since_column) } else { hop - since_column }`).
     - When advancing by `advance` frames, only the trailing `copy_frames = advance.min(fft_size)` frames can survive in the `fft_size` ring buffer! Skip writing the overwritten prefix `(advance - copy_frames)` frames into `self.rings` entirely, and write `copy_frames` using `(pos + offset) & (fft_size - 1)` (two contiguous slice loops, zero `%` division).
   - In `Accumulator::measured_cutoff`:
     - Operate directly on quantized `i16` values (`-75.0 dB` = `-7500 i16`) and replace `values.sort_unstable_by(f32::total_cmp)` across all `1,025` bins with `values.select_nth_unstable(index)` (`O(C)` linear-time selection).

---

### 5.2 Incremental Progressive Column Streaming (`rv-audio` → `rv-app`)

1. **`rv-audio` Streaming Entry Point (`crates/rv-audio/src/spectrogram.rs`):**
   - Define `SpectrogramColumnBatch`:
     ```rust
     #[derive(Debug, Clone, PartialEq)]
     pub struct SpectrogramColumnBatch {
         pub sample_rate: u32,
         pub channels: u16,
         pub fft_size: usize,
         pub window: WindowKind,
         pub freq_bins: usize,
         /// Number of 2:1 `merge_columns` halvings applied to previously emitted columns before appending `grids`.
         pub merge_count: u32,
         pub appended_columns: usize,
         pub total_frames: u64,
         pub progress: f32,
         /// Column-major appended slices (`appended_columns * freq_bins` each), one per analysed channel.
         pub grids: Vec<Vec<i16>>,
         pub mid_grid: Option<Vec<i16>>,
         pub side_grid: Option<Vec<i16>>,
     }
     ```
   - Define `ProgressiveSpectrogramBuilder` in `rv-audio` that incrementally applies `SpectrogramColumnBatch`es (running `merge_grid` `batch.merge_count` times and `extend_from_slice` on each lane) and builds a partial `SpectrogramData` snapshot (`snapshot(&self) -> Option<SpectrogramData>`) with `stats.duration_secs = total_frames as f64 / sample_rate as f64` (`measured_cutoff_hz: None` until finalization).
   - Add `compute_spectrogram_streaming`:
     ```rust
     pub fn compute_spectrogram_streaming(
         request: &SpectrogramRequest,
         cancel: &DecodeCancelToken,
         on_progress: &mut impl FnMut(f32),
         on_batch: &mut impl FnMut(SpectrogramColumnBatch),
         chunk_counter: Option<&AtomicU64>,
     ) -> Result<SpectrogramData, AudioDecodeError>
     ```
     - Emits the **first** batch as soon as `unsent_columns >= 16` (or `>= 1` column after `25 ms` elapsed), and subsequent batches when `unsent_columns >= 1 && last_emit.elapsed() >= Duration::from_millis(60)`.
     - Tracks `merges_since_emit` and `emitted_cursor` (halving `emitted_cursor /= 2` whenever `merge_columns` runs!) so every batch transfers **only newly appended columns** (`O(total_columns)` total bytes across the entire run).
     - `compute_spectrogram` and `compute_spectrogram_with_chunk_counter` become thin wrappers passing `&mut |_| {}` for `on_batch`, preserving 100% backwards compatibility.

2. **Worker Wire Protocol (`crates/rv-app/src/worker/{protocol.rs, server.rs, spectrogram_worker.rs}`):**
   - Extend `SpectrogramWorkerEvent` with `Columns(SpectrogramBatchHeader)` carrying the delta metadata and packing only `appended_columns * freq_bins * sizeof(i16) * lane_count` bytes in `Frame.blob`.
   - `serve_spectrogram_streaming` (with `serve_spectrogram` preserved or updated cleanly for `reelvox-worker`) emits `SpectrogramWorkerEvent::Columns` frames as `on_batch` fires, which also count as worker activity for watchdog renewal alongside `Progress` and `Heartbeat`, followed by the authoritative `SpectrogramWorkerEvent::Completed(SpectrogramHeader)` at EOF.
   - `SpectrogramWorkerRunner::analyze_streaming` feeds each `Columns` frame into a `ProgressiveSpectrogramBuilder` and invokes `on_partial(Arc<SpectrogramData>)` before returning the final `SpectrogramData` on `Completed`.

3. **Narrow `AppService` Streaming & Prewarm API (`crates/rv-app/src/spectrogram_ops.rs`):**
   - Add `AppService::analyze_spectrogram_streaming_blocking`:
     ```rust
     pub fn analyze_spectrogram_streaming_blocking<P, S>(
         &self,
         track_id: i64,
         fft_size: usize,
         window: WindowKind,
         cancel: &DecodeCancelToken,
         on_progress: P,
         on_snapshot: S,
     ) -> Result<Arc<SpectrogramData>, RpcErrorPayload>
     where
         P: FnMut(f32),
         S: FnMut(Arc<SpectrogramData>),
     ```
     - On a `SpectrogramCache` hit (or `test_seeds` hit), returns immediately (`on_progress(1.0)`, no partial callback needed).
     - On a cache miss, streams partial `Arc<SpectrogramData>` snapshots via `on_snapshot` (either from `SpectrogramWorkerRunner::analyze_streaming` in `WorkerMode::Subprocess` or in-process `ProgressiveSpectrogramBuilder` in `WorkerMode::InProcess`), and inserts only the final completed `Arc<SpectrogramData>` into `SpectrogramCache`.
   - Add `AppService::prewarm_spectrogram_worker(&self)`:
     - Hint method (Decision #30 narrow API): in `WorkerMode::Subprocess`, asynchronously spawns at most **1** standby `reelvox-worker --worker spectrogram` child if none is currently warming, standby, or at `spectrogram_max_concurrent`, validates its `Ready` frame, and holds it in `SpectrogramWorkerRunner` until either the next `analyze*` call pops it (`0 ms` spawn + `0 ms` handshake!) or `config.idle_timeout` / `shutdown()` reaps it.
     - Direct `AppService::open` and `analyze_spectrogram*` never auto-spawn a lingering standby on their own, so `worker_counts().spectrogram` remains `0` on startup and `0` right after headless `analyze_spectrogram*` completes.

---

### 5.3 Fast Separable LUT Colormap & Progressive View (`Cargo.toml`, `crates/plugins/spectrogram`)

1. **`Cargo.toml` Dev Profile Optimization:**
   - Add `[profile.dev.package.rv-core] opt-level = 2` and `[profile.dev.package.rv-plugin-spectrogram] opt-level = 2` so palette math and `640 × 320` pixel loops run with full LLVM vectorization in `dev` and `dev-fast` builds.

2. **Separable X/Y Indexing & `i16` LUT Rasterizer (`crates/plugins/spectrogram/src/colormap.rs`):**
   - Add `SpectrogramData::grid_slice(mode, lane)` / raw quantized cell accessors in `rv-audio` (or a batch row/texture sampler on `SpectrogramData`) so `colormap.rs` does not recompute `time_sec -> column`, `hz -> bin`, and `10.0f64.powf` `204,800` times:
     - Precompute `col_for_x: Vec<Option<usize>>` of length `width` (`640`) once per texture.
     - Precompute `bin_for_y: Vec<Option<usize>>` of length `height` (`320`) once per texture.
     - For single-lane modes (`Left`, `Right`, `Mid`, `Side`, `SplitChannels`, and 1-channel `Combined`), build a `16,001`-entry `[u8; 4]` LUT (`64 KiB`, covering `-160.00 dB ..= 0.00 dB` at `0.01 dB` resolution) directly in target channel order (RGBA for PNG export, BGRA for `RenderImage` so `rgba_to_render_image` needs no second-pass channel-swap scan!).
     - For multi-channel `Combined` (`2..=8` physical channels), use a `OnceLock<Box<[f32; 16_001]>>` static `i16 -> linear power` table (`10^(db / 10)`) to average channel power with simple float additions + one `log10()` per covered pixel (zero `powf` calls per pixel), and fill uncovered columns (`col_for_x[px] == None`, i.e. the undecoded right-hand region during progressive streaming) directly with the precomputed `floor` pixel.

3. **Progressive UI Updates & Coalesced Texture Uploads (`crates/plugins/spectrogram/src/view.rs`):**
   - Add `is_partial: bool` on `TrackSlot`.
   - Call `app.prewarm_spectrogram_worker()` when `SpectrogramView` mounts while visible, when becoming visible, and after an analysis finishes while visible (keeping 1 warm worker ready for the next track switch).
   - Switch `SpectrogramView::restart_analysis` from `analyze_spectrogram_blocking` to `analyze_spectrogram_streaming_blocking`:
     - Partial snapshots arrive over a lightweight channel / UI update callback coalesced to the latest snapshot per `(generation, track_id)`, setting `slot.data = Some(partial)`, `slot.is_partial = true`, bumping `data_revision`, and triggering `ensure_textures`.
     - Coalesce in-flight `spawn_blocking` texture builds per view (`textures_in_flight: bool` + `textures_dirty: bool`): if a new partial snapshot arrives while the previous `640 × 320` texture is still uploading, it marks `textures_dirty = true` and immediately builds the newest snapshot once the in-flight build returns — guaranteeing at most 1 background texture build in flight per tab.
   - **Stable Spek-style full-width timeline from frame 1:**
     - Add `TrackSlot::expected_duration_sec(&self) -> f64` returning `(row.duration_ms as f64 / 1000.0)` while `is_partial` (falling back to `data.stats().duration_secs` when `row` is unavailable or `duration_ms <= 0`), and exact `data.stats().duration_secs` once `!is_partial`.
     - Use `expected_duration_sec()` in `aligned_duration()`, `track_time_scale()`, `RenderTrackInfo.duration_sec`, and pass `total_duration_sec: Some(slot_or_aligned_duration)` into `TextureParams` for **both single-track and multi-track** textures (updating `Normalized` alignment for partial tracks so partial `0..decoded_sec` maps to `0 .. decoded_sec / expected_duration_sec` of the width instead of stretching partial data across `100%`).
     - Keep `is_loading()` returning `true` while `slot.data.is_none() || slot.is_partial` (provided `slot.error.is_none()`) so the thin `2 px` top progress bar and `KeepAliveKind::BackgroundWork` lease stay active until final completion, while the canvas already renders the live growing spectrogram!
     - Disable `Export PNG` (or let it wait / export current view; builder call: keep `export_png` guarded until `!self.is_loading()` or export what's ready — guarding/using current data cleanly without panic; specifically, if `slot.data.is_some()` export works at any moment, and once `!is_partial` full stats are present).

---

## 6. Verification & Left to Builder

### Left to Builder
- Exact helper module split if `crates/rv-audio/src/spectrogram.rs` or `crates/plugins/spectrogram/src/view.rs` benefits from submodules (`fft` / `streaming` helpers), keeping UI files well below `1200` non-test lines.
- Exact micro-tuning of progressive batch interval (`50–75 ms`) and initial batch column threshold (`8–16` columns).

### Required Verification
1. **DSP Equivalence & Edge-Case Unit Tests (`rv-audio`):**
   - Packed stereo `L + i·R` + linear `Mid/Side` and packed mono `N/2` Real-FFT match reference DFT energies on DC (`0 Hz`), Nyquist (`fs/2`), asymmetric L-only / R-only tones, in-phase (`Mid` peak, `Side` `-160 dB`), anti-phase (`Mid` `-160 dB`, `Side` peak), surround (`6` channels), ultra-short (`< fft_size` frames), and `merge_columns` tracks within `±2` `i16` (`0.02 dB`) units.
   - `ProgressiveSpectrogramBuilder` applying streamed `SpectrogramColumnBatch`es (including across `2:1` `merge_columns` events!) produces the exact same grid dimensions and values as `compute_spectrogram`.
2. **Subprocess Streaming & Prewarm Isolation Tests (`rv-app`):**
   - `analyze_spectrogram_streaming_blocking` delivers `>= 1` partial snapshot before the final `Completed` result on multi-chunk files, and caches only the final `SpectrogramData`.
   - `prewarm_spectrogram_worker` spawns 1 `Ready` standby child (`worker_counts().spectrogram == 1`), the next analysis reuses its exact PID and drops `worker_counts().spectrogram` back to `0`, and an unused standby is reaped after `idle_timeout` and on `shutdown()`.
   - Existing `worker_isolation` cancellation, crash, and heartbeat watchdog tests pass unchanged.
3. **Colormap & Progressive UI Integration Tests (`rv-plugin-spectrogram` & `rv-ui`):**
   - LUT/separable `render_track_rgba` & `render_diff_rgba` match `sample_db` reference rendering across `Linear`/`Log`/`Mel`, `Seconds`/`Normalized`, all 6 channel modes, and partial `decoded_secs < total_duration_sec` (left portion coloured, right undecoded portion strictly at floor colour).
   - UI test in `crates/rv-ui/tests/plugins/spectrogram.rs` verifying progressive partial snapshot paints the canvas while the loading progress bar is still active, then transitions cleanly to completed state.
   - Full `bash scripts/guardrails.sh --lint` and `rendering` GPU pixel probes pass with zero warnings.
