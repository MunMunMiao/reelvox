# Multi-Process Worker Isolation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Isolate all runtime `rv-taglib` C++ FFI operations (scanning/CUE, tag/artwork/lyrics writes & undo, transcode tagging, cover extraction, ReplayGain reads) and offline `spectrogram` decode/STFT FFT into managed, crash-isolated, idle-reclaiming child processes (`reelvox --worker <taglib|spectrogram>` in production; `reelvox-worker` binary for deterministic real-OS-process integration tests).

**Architecture:** Proceed bottom-up along `reelvox`'s existing Cargo DAG with zero new workspace crates and zero new external dependencies: define a safe 5-method `TaglibExecutor` trait in Tier 0 (`rv-taglib`), thread it through Tier 2 (`rv-audio` and `rv-media`) alongside compact binary serialization & chunk-counter heartbeats for `SpectrogramData`, build the `#![forbid(unsafe_code)]` binary-framed IPC protocol, priority-aware warm `TaglibWorkerPool`, on-demand `SpectrogramWorkerRunner`, and headless `reelvox-worker` binary in Tier 3 (`rv-app`), and add early 3-line `--worker` self-dispatch in `crates/rv-ui/src/main.rs` before GPUI/AppKit initialization.

**Tech Stack:** Rust edition 2024 (`resolver = "3"`), `serde` / `serde_json`, `tokio`, `blake3` (via `rv_core::cover_hash`), `thiserror`, `tracing`, `cargo-nextest`, `xtask` guardrails.

**Spec:** `docs/superpowers/specs/2026-12-07-multiprocess-worker-isolation-design.md`

## Global Constraints

- `#![forbid(unsafe_code)]` everywhere outside `crates/rv-taglib` (including `crates/rv-app/src/worker/**` and `crates/rv-app/src/bin/reelvox-worker.rs`). Zero `unsafe` for IPC, process supervision, or orphan prevention.
- Zero new workspace crates and zero new external Cargo dependencies (`cargo-machete` and `cargo-deny` clean).
- Zero changes to `rv-core::RpcErrorCode` (stays frozen at 25 variants).
- Every public type implements `Debug`; no `unwrap()`/`panic!()` in production code; zero `std::process::Command` in UI source roots (`xtask/src/rules/process.rs`).
- Strict isolation in production (`WorkerMode::Subprocess`): worker crash or timeout NEVER falls back to running the poisoned file in-process.
- Binary framing (`[u32 frame_len][u32 header_len][json_header][raw_binary_blob]`, `MAX_FRAME_BYTES = 64 MiB`): cover bytes and spectrogram `i16` grids travel as raw binary blobs (never JSON number arrays or base64), and scan cover hashing (`rv_core::cover_hash`) executes inside the worker process.
- Windows child processes set `CREATE_NO_WINDOW` (`0x0800_0000`); macOS `reelvox --worker` exits before GPUI/AppKit init (no Dock icon).
- Prefix all non-interactive Cargo commands with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0`.
- **Git hygiene:** Preserve all pre-existing uncommitted files in the working tree; do NOT run `git commit`, `git reset`, or `git checkout` during Codex waves.

## Review Focus

1. **Corrupted or malicious IPC frame lengths from a crashing worker:** A crashing C++ worker might flush partial bytes or arbitrary stdout garbage before dying. `read_frame` must reject `frame_len < 4`, `frame_len > 64 MiB`, `header_len > frame_len - 4`, truncated streams, and mismatched binary blob lengths before allocating large buffers, treating the worker as crashed and killing/reaping it. *(Pinned in Task 4 & Task 6)*
2. **Simultaneous bulk scan + interactive ReplayGain / CoverCache load:** Under heavy background scanning (`Background` priority), an interactive read (`Interactive` priority) must NOT starve behind queued scan tasks, and a ReplayGain read that times out at 3 s must return cleanly (`gain_db = None`) without freezing `rv-audio-output` controls. *(Pinned in Task 4 & Task 6)*
3. **Graceful `AppService::dispose()` while both a `Read` worker (e.g. blocked ReplayGain) and an in-place `Write` worker are active:** `workers.shutdown()` MUST run before `audio_player().stop()`, kill active `Read` workers immediately so `rv-audio-output` unblocks, grant active `Write` workers up to 3 s grace to finish cleanly on disk, and reap every child with zero zombies. *(Pinned in Task 4, Task 5 & Task 6)*
4. **Transcode tag-write worker crash leaving a truncated staged output file:** `transcoder.rs::write_tags_and_cover` must propagate `TaglibErrorKind::Crashed | Timeout` as a transcode error so `TemporaryOutput` deletes the damaged staging file instead of publishing it as `Completed`, while keeping `Unsupported` tag errors best-effort. *(Pinned in Task 3 & Task 6)*
5. **Orphan worker whose execution thread is permanently blocked in C++ FFI when parent dies (`SIGKILL`):** The worker's dedicated `stdin` reader thread must detect `EOF` independently of the execution thread and immediately call `std::process::exit(1)` so zero orphan processes survive parent death on macOS, Linux, or Windows. *(Pinned in Task 4 & Task 6)*

---

## File Structure Map

- **Tier 0 (`crates/rv-taglib/`):**
  - Create: `crates/rv-taglib/src/executor.rs` (`TaglibPriority`, `TaglibCallOptions`, `TaglibExecutor`)
  - Modify: `crates/rv-taglib/src/lib.rs` (`TaglibErrorKind::{Crashed, Timeout}`, `TaglibError::{crashed, timeout}`, serde derives on `TaglibPictureInput`/`TaglibWriteOptions`, re-export `executor::*`)
- **Tier 2 (`crates/rv-audio/`):**
  - Modify: `crates/rv-audio/src/decoder/mod.rs` (`AudioDecodeErrorCode::{Crashed, Timeout}` + `Serialize`/`Deserialize`)
  - Modify: `crates/rv-audio/src/spectrogram.rs` (`SpectrogramStats` serde derives, `SpectrogramData::{into_parts, from_parts}`, `compute_spectrogram_with_chunk_counter`)
  - Modify: `crates/rv-audio/src/cache/cover.rs` (`CoverCache::with_taglib`, default `in_process_taglib_executor`)
  - Modify: `crates/rv-audio/src/player/{mod,engine}.rs` (`AudioPlayerConfig.taglib`, 3 s interactive ReplayGain read)
  - Modify: `crates/rv-audio/src/lib.rs` (exports)
- **Tier 2 (`crates/rv-media/`):**
  - Create: `crates/rv-media/src/taglib_exec.rs` (`default_taglib_executor` using `rv_taglib` + `crate::support::streamed_cover_hash`)
  - Modify: `crates/rv-media/src/{lib,scanner,cue,metadata_edit,lyrics,transcoder,batch_rules}.rs` (`EditErrorCode::Timeout`, thread `Option<Arc<dyn TaglibExecutor>>` through all 5 modules, crash/timeout propagation in `scanner`, `metadata_edit`, and `transcoder`)
- **Tier 3 (`crates/rv-app/`):**
  - Create: `crates/rv-app/src/worker/mod.rs` (`WorkerSupervisor`, `WorkerMode`, `WorkerExecutable`, `WorkerPoolConfig`)
  - Create: `crates/rv-app/src/worker/protocol.rs` (framed binary IPC + unit tests)
  - Create: `crates/rv-app/src/worker/resolve.rs` (executable resolution & Windows `CREATE_NO_WINDOW`)
  - Create: `crates/rv-app/src/worker/server.rs` (`maybe_run_worker_from_args`, `run_worker_from_args`, `stdin`-EOF orphan killer, TagLib & Spectrogram worker loops)
  - Create: `crates/rv-app/src/worker/taglib_pool.rs` (`TaglibWorkerPool`, `SubprocessTaglibExecutor`, priority queue + reserved interactive slot, 30 s idle reaper, 3 s write-grace shutdown)
  - Create: `crates/rv-app/src/worker/spectrogram_worker.rs` (`SpectrogramWorkerRunner`, 60 s activity watchdog, 10 min hard cap, instant cancel kill)
  - Create: `crates/rv-app/src/bin/reelvox-worker.rs` (`#![forbid(unsafe_code)]` headless worker bin)
  - Modify: `crates/rv-app/src/{lib,service,media_ops,dispatch,lyrics_ops,spectrogram_ops,error}.rs`
  - Create: `crates/rv-app/tests/worker_isolation.rs` (real-OS-child-process integration tests covering all workloads, crash/hang/cancel/priority/orphan/dispose scenarios)
- **Tier 7 (`crates/rv-ui/`):**
  - Modify: `crates/rv-ui/src/main.rs` (3-line early `--worker` dispatch before Tokio/GPUI init)

---

### Task 1: Tier-0 `TaglibExecutor` Trait and Crash/Timeout Error Variants (`rv-taglib`)

**Files:**
- Create: `crates/rv-taglib/src/executor.rs`
- Modify: `crates/rv-taglib/src/lib.rs`

**Interfaces:**
- Produces (exported from `rv_taglib`):
  - `TaglibErrorKind::{Crashed, Timeout}` (`"crashed"`, `"timeout"`)
  - `TaglibError::crashed(message: impl Into<String>) -> Self`
  - `TaglibError::timeout(message: impl Into<String>) -> Self`
  - `Serialize, Deserialize` on `TaglibPictureInput` and `TaglibWriteOptions`
  - `TaglibPriority::{Interactive, Background}` (`Default = Interactive`)
  - `TaglibCallOptions { pub priority: TaglibPriority, pub timeout: Option<Duration> }` (`Default`)
  - `pub trait TaglibExecutor: Send + Sync + fmt::Debug` with 5 methods:
    - `read_summary_with_cover_hash(&self, path: &Path, priority: TaglibPriority) -> Result<(TaglibAudioSummary, Option<String>), TaglibError>`
    - `read_primary_cover(&self, path: &Path) -> Result<(TaglibAudioSummary, Option<(Vec<u8>, String)>), TaglibError>`
    - `read_tags_and_properties(&self, path: &Path, options: TaglibCallOptions) -> Result<TaglibAudioSummary, TaglibError>`
    - `read_metadata(&self, path: &Path) -> Result<TaglibMetadata, TaglibError>`
    - `write_metadata(&self, path: &Path, properties: Option<&BTreeMap<String, Vec<String>>>, pictures: Option<&[TaglibPictureInput]>, id3v2_version: Option<i32>) -> Result<TaglibWriteResult, TaglibError>`

- [ ] **Step 1: Add unit test in `crates/rv-taglib/src/lib.rs` covering `Crashed`/`Timeout` kinds and `TaglibPictureInput`/`TaglibWriteOptions` serde round-trip**
- [ ] **Step 2: Implement `executor.rs` and `lib.rs` additions**
- [ ] **Step 3: Verify `cargo test -p rv-taglib && cargo clippy -p rv-taglib --all-targets -- -D warnings`**

---

### Task 2: Tier-2 `rv-audio` Spectrogram Binary Parts, Chunk Heartbeat, and Injected `TaglibExecutor`

**Files:**
- Modify: `crates/rv-audio/src/decoder/mod.rs`
- Modify: `crates/rv-audio/src/spectrogram.rs`
- Modify: `crates/rv-audio/src/cache/cover.rs`
- Modify: `crates/rv-audio/src/player/mod.rs`
- Modify: `crates/rv-audio/src/player/engine.rs`
- Modify: `crates/rv-audio/src/lib.rs`

**Interfaces:**
- Consumes: `rv_taglib::{TaglibExecutor, TaglibPriority, TaglibCallOptions}` (Task 1).
- Produces (exported from `rv_audio`):
  - `AudioDecodeErrorCode::{Crashed, Timeout}` + `Serialize, Deserialize` on `AudioDecodeErrorCode` and `SpectrogramStats`.
  - `SpectrogramDataParts { pub stats: SpectrogramStats, pub fft_size: usize, pub window: WindowKind, pub columns: usize, pub freq_bins: usize, pub grids: Vec<Vec<i16>>, pub mid_grid: Option<Vec<i16>>, pub side_grid: Option<Vec<i16>> }`
  - `SpectrogramData::into_parts(self) -> SpectrogramDataParts` and `SpectrogramData::from_parts(parts: SpectrogramDataParts) -> Result<Self, AudioDecodeError>` (validating `columns`, `freq_bins`, non-empty `grids`, and exact `grid.len() == columns * freq_bins` on every grid).
  - `compute_spectrogram_with_chunk_counter(request: &SpectrogramRequest, cancel: &DecodeCancelToken, on_progress: &mut impl FnMut(f32), chunk_counter: Option<&AtomicU64>) -> Result<SpectrogramData, AudioDecodeError>` (incrementing `chunk_counter` after each decoded PCM chunk on both native and FFmpeg paths).
  - `CoverCache::with_taglib(cache_dir: impl Into<PathBuf>, taglib: Arc<dyn TaglibExecutor>) -> Self` (while `CoverCache::new` keeps working via an internal `in_process_taglib_executor()`).
  - `AudioPlayerConfig { ..., pub taglib: Option<Arc<dyn TaglibExecutor>> }` (`Default = None` → in-process executor; `OutputEngine::decode_settings` passes `TaglibCallOptions { priority: TaglibPriority::Interactive, timeout: Some(Duration::from_secs(3)) }` and maps any error/timeout gracefully to `gain_db = None`).

- [ ] **Step 1: Add unit tests in `rv-audio` for `SpectrogramData::{into_parts, from_parts}` round-trip & malformed-dimensions rejection, `chunk_counter` advancement when `expected_duration_ms == None`, and `CoverCache::with_taglib` / `AudioPlayerConfig.taglib` invocation via a recording mock `TaglibExecutor`**
- [ ] **Step 2: Implement the `rv-audio` additions**
- [ ] **Step 3: Verify `cargo test -p rv-audio && cargo clippy -p rv-audio --all-targets -- -D warnings`**

---

### Task 3: Tier-2 `rv-media` `TaglibExecutor` Routing and Crash/Timeout Safety

**Files:**
- Create: `crates/rv-media/src/taglib_exec.rs`
- Modify: `crates/rv-media/src/lib.rs`
- Modify: `crates/rv-media/src/scanner.rs`
- Modify: `crates/rv-media/src/cue.rs`
- Modify: `crates/rv-media/src/metadata_edit.rs`
- Modify: `crates/rv-media/src/batch_rules.rs`
- Modify: `crates/rv-media/src/lyrics.rs`
- Modify: `crates/rv-media/src/transcoder.rs`

**Interfaces:**
- Consumes: `rv_taglib::{TaglibExecutor, TaglibPriority, TaglibCallOptions, TaglibErrorKind}` (Task 1).
- Produces (exported from `rv_media`):
  - `EditErrorCode::Timeout` (`"timeout"`) + `EditError::timeout(...)`.
  - `ScanOptions { ..., pub taglib: Option<Arc<dyn TaglibExecutor>> }`
  - `ApplyEditsRequest { ..., pub taglib: Option<Arc<dyn TaglibExecutor>> }`
  - `TranscodeTracksRequest { ..., pub taglib: Option<Arc<dyn TaglibExecutor>> }`
  - `apply_batch_edit_with_executor` / `undo_edit_batch_with_executor` (or optional `taglib: Option<Arc<dyn TaglibExecutor>>` parameter on `apply_batch_edit_with_progress` & `undo_edit_batch_with_progress`)
  - `lyrics::load_track_lyrics_with_taglib` & `lyrics::save_track_lyrics_with_taglib` (existing `load_track_lyrics` / `save_track_lyrics` delegate with `None`)
  - `scanner.rs`: on `TaglibErrorKind::Crashed | Timeout`, record `FileFailureCode::Corrupt` directly without invoking `ffprobe` fallback or retrying in-process.
  - `metadata_edit.rs`: map `TaglibErrorKind::Crashed` → `EditError::corrupt(...)` and `TaglibErrorKind::Timeout` → `EditError::timeout(...)` in BOTH `write_file_in_place` and `restore_file_atomically_and_verify` (do not flatten inner `EditError` code to `Io`).
  - `transcoder.rs`: in `write_tags_and_cover`, propagate `TaglibErrorKind::Crashed | Timeout` as `Err(TranscodeError::failed(...))` so `TemporaryOutput` deletes the possibly truncated staging file instead of publishing it; keep non-fatal `Unsupported` tag errors best-effort.

- [ ] **Step 1: Add unit tests in `rv-media` using a mock `TaglibExecutor` proving: (a) scanner records `Corrupt` immediately on `Crashed`/`Timeout` without calling `ffprobe`; (b) `metadata_edit` & `undo` preserve `EditErrorCode::Corrupt`/`Timeout` and clean up `.rv-edit-*` temp files; (c) `transcoder` fails and deletes temp output on `Crashed`/`Timeout` while remaining best-effort on `Unsupported`**
- [ ] **Step 2: Implement `taglib_exec.rs` and route all 5 `rv-media` modules through `TaglibExecutor`**
- [ ] **Step 3: Verify `cargo test -p rv-media && cargo clippy -p rv-media --all-targets -- -D warnings`**

---

### Task 4: Tier-3 `rv-app::worker` Protocol, Server, Priority TagLib Pool, Spectrogram Runner & `reelvox-worker` Binary

**Files:**
- Create: `crates/rv-app/src/worker/mod.rs`
- Create: `crates/rv-app/src/worker/protocol.rs`
- Create: `crates/rv-app/src/worker/resolve.rs`
- Create: `crates/rv-app/src/worker/server.rs`
- Create: `crates/rv-app/src/worker/taglib_pool.rs`
- Create: `crates/rv-app/src/worker/spectrogram_worker.rs`
- Create: `crates/rv-app/src/bin/reelvox-worker.rs`

**Interfaces:**
- Consumes: `rv_taglib::*` (Task 1), `rv_audio::spectrogram::*` & `AudioDecodeErrorCode` (Task 2), `rv_core::cover_hash`.
- Produces (exported from `rv_app::worker`):
  - `pub enum WorkerMode { Subprocess, InProcess }`
  - `pub struct WorkerExecutable { pub program: PathBuf, pub prefix_args: Vec<OsString> }`
  - `pub struct WorkerPoolConfig { pub max_workers: usize, pub idle_timeout: Duration, pub read_timeout: Duration, pub write_timeout: Duration, pub startup_timeout: Duration, pub write_shutdown_grace: Duration, pub spectrogram_max_concurrent: usize, pub spectrogram_no_progress_timeout: Duration, pub spectrogram_max_duration: Duration }` (with `Default` matching spec values: `max_workers = cpus.clamp(2, 8)`, `idle = 30s`, `read = 15s`, `write = 30s`, `startup = 5s`, `write_grace = 3s`, `spec_max = (cpus/2).clamp(2, 4)`, `spec_no_progress = 60s`, `spec_max_dur = 600s`)
  - `pub fn maybe_run_worker_from_args() -> Option<i32>`
  - `pub fn run_worker_from_args() -> i32`
  - `pub(crate) struct WorkerSupervisor`:
    - `open(mode: WorkerMode, executable: Option<WorkerExecutable>, config: WorkerPoolConfig) -> Result<Self, String>`
    - `taglib_executor(&self) -> Option<Arc<dyn TaglibExecutor>>`
    - `spectrogram_runner(&self) -> Option<Arc<SpectrogramWorkerRunner>>`
    - `shutdown(&self)`
    - `#[cfg(any(test, feature = "test-support"))] pub fn live_taglib_worker_count(&self) -> usize`
    - `#[cfg(any(test, feature = "test-support"))] pub fn live_spectrogram_worker_count(&self) -> usize`
  - Protocol framing (`[u32 frame_len][u32 header_len][json_header][raw_binary_blob]`, `MAX_FRAME_BYTES = 64 MiB`, `PROTOCOL_VERSION = 1`).
  - Zero-`unsafe` cross-platform orphan prevention via dedicated `stdin` reader thread in `server.rs` (`exit(0)` when idle, `exit(1)` immediately when busy on `EOF`).
  - Priority-aware `TaglibWorkerPool` with 1 reserved `Interactive` slot whenever `max_workers >= 2`, 8 KiB bounded `stderr` ring buffer per worker, 30 s idle reaper, and safe `shutdown()` (instant kill for `Read` workers, 3 s grace for active `Write` workers).
  - On-demand `SpectrogramWorkerRunner` emitting 2 s chunk-counter `Heartbeat`s, 50 ms cancel loop (150 ms `stdin` drop grace then `kill()`+`wait()`), 60 s no-activity watchdog + 10 min hard wall-clock cap.

- [ ] **Step 1: Write unit tests in `crates/rv-app/src/worker/protocol.rs` covering TagLib multi-picture binary round-trip, Spectrogram `i16` grid bit-for-bit round-trip, oversized frame rejection (`> 64 MiB`), truncated frame rejection, and mismatched blob-length rejection**
- [ ] **Step 2: Implement `protocol.rs`, `resolve.rs`, `server.rs`, `taglib_pool.rs`, `spectrogram_worker.rs`, `mod.rs`, and `crates/rv-app/src/bin/reelvox-worker.rs`**
- [ ] **Step 3: Verify `cargo test -p rv-app --lib worker && cargo clippy -p rv-app --all-targets -- -D warnings`**

---

### Task 5: Wire `WorkerSupervisor` into `AppService`, Error Mappings, and `reelvox` Main Entrypoint

**Files:**
- Modify: `crates/rv-app/src/lib.rs`
- Modify: `crates/rv-app/src/service.rs`
- Modify: `crates/rv-app/src/media_ops.rs`
- Modify: `crates/rv-app/src/dispatch.rs`
- Modify: `crates/rv-app/src/lyrics_ops.rs`
- Modify: `crates/rv-app/src/spectrogram_ops.rs`
- Modify: `crates/rv-app/src/error.rs`
- Modify: `crates/rv-app/src/tests/errors.rs`
- Modify: `crates/rv-ui/src/main.rs`

**Interfaces:**
- Consumes: Task 2 (`rv-audio`), Task 3 (`rv-media`), Task 4 (`rv_app::worker`).
- Produces:
  - `AppServiceConfig { ..., pub worker_mode: WorkerMode, pub worker_executable: Option<WorkerExecutable>, pub worker_pool_config: WorkerPoolConfig }`:
    - `AppServiceConfig::new`: `worker_mode = WorkerMode::Subprocess`
    - `AppServiceConfig::for_testing` / `in_memory_for_testing`: `worker_mode = WorkerMode::InProcess` (unless `RV_WORKER_PATH` is explicitly set!)
  - `AppService::open` constructs `WorkerSupervisor`, injects its `Arc<dyn TaglibExecutor>` into `CoverCache::with_taglib`, `AudioPlayerConfig.taglib`, `MediaOperations`, `dispatch.rs` (`transcode_start_with_progress`, `batch_apply`), and `lyrics_ops.rs` (`load_track_lyrics`, `save_track_lyrics`), and routes `spectrogram_ops.rs` through `SpectrogramWorkerRunner` when in `WorkerMode::Subprocess`.
  - `AppService::dispose()` calls `self.inner.workers.shutdown()` **before** `self.audio_player().stop()`.
  - `crates/rv-app/src/error.rs` implements the exact frozen-25-variant `RpcErrorCode` mapping table from Spec §5.1(2) (verified by `crates/rv-app/src/tests/errors.rs`).
  - `crates/rv-ui/src/main.rs`: calls `if let Some(code) = rv_app::worker::maybe_run_worker_from_args() { std::process::exit(code); }` as the very first statement of `main()`.

- [ ] **Step 1: Add error-mapping assertions in `crates/rv-app/src/tests/errors.rs` for `TaglibErrorKind::{Crashed, Timeout}`, `EditErrorCode::Timeout`, and `AudioDecodeErrorCode::{Crashed, Timeout}`**
- [ ] **Step 2: Wire `WorkerSupervisor` across `rv-app` and early `--worker` dispatch in `crates/rv-ui/src/main.rs`**
- [ ] **Step 3: Verify `cargo test -p rv-app --lib && cargo clippy -p rv-app -p rv-ui --all-targets -- -D warnings && bash scripts/guardrails.sh`**

---

### Task 6: Real-OS-Subprocess Isolation Regression Suite & Full Workspace Verification

**Files:**
- Create: `crates/rv-app/tests/worker_isolation.rs` (plus any small pure-Rust fault-injection test binary or helper scoped strictly to tests — zero fault hooks in shipping binaries!)
- Verify: entire workspace

**Interfaces:**
- Consumes: `env!("CARGO_BIN_EXE_reelvox-worker")` + `AppServiceConfig { worker_mode: WorkerMode::Subprocess, worker_executable: ..., worker_pool_config: ... }`.
- Produces: Comprehensive real-child-process regression suite proving every requirement in Spec §6 and Review Focus items 1–5.

- [ ] **Step 1: Implement `crates/rv-app/tests/worker_isolation.rs` covering all 12 real-subprocess scenarios**:
  1. End-to-end real `WorkerMode::Subprocess` scan (matching BLAKE3 `cover_hash`), CUE scan, single & batch edit + undo, lyrics load & save, `CoverCache` extraction, and `AudioPlayer` ReplayGain read (proving execution in child PID != parent PID).
  2. Pool reuse (20 sequential reads reuse 1 worker PID) & idle reaper (`idle_timeout = 150 ms` shrinks `live_taglib_worker_count()` back to `0`).
  3. Priority isolation: saturating background scan slots still lets an `Interactive` read finish immediately on the reserved slot.
  4. Poison-file crash isolation: fault-injecting worker exits non-zero on `poison.wav` while delegating others to real `reelvox-worker`; scanning `[good1.wav, poison.wav, good2.wav]` keeps parent alive, marks `poison.wav` as `FileFailureCode::Corrupt` (no in-process retry), and scans `good1.wav` & `good2.wav` cleanly.
  5. Hang timeout & hard-kill: fault-injecting worker hangs forever on `hang.wav` (`read_timeout = 300 ms`); returns `TaglibErrorKind::Timeout` / `RpcErrorCode::Timeout`, reaps worker, and next request succeeds on fresh worker.
  6. Transcode tag-write crash safety: worker crash during `write_tags_and_cover` fails transcode and deletes staged temp file (Review Focus #4).
  7. Atomic undo crash safety: worker crash during `.rv-edit-*` temp write deletes temp file and leaves original audio file intact.
  8. Graceful `dispose()`: active `Read` worker killed immediately before `audio_player().stop()`, while active `Write` worker finishing within grace commits cleanly (Review Focus #3).
  9. Real-subprocess Spectrogram decode/FFT: bit-for-bit identical `SpectrogramData` to in-process `compute_spectrogram`, monotonic `on_progress`, worker exits immediately after completion (`live_spectrogram_worker_count() == 0`).
  10. Spectrogram heartbeat keeps unknown-duration decode alive past short watchdog (e.g. 500 ms), while silent hung worker trips watchdog (`RpcErrorCode::Timeout`).
  11. Spectrogram instant cancellation (`DecodeCancelToken::cancel()` → `RpcErrorCode::Cancelled`, worker killed & reaped) and crash (`RpcErrorCode::Internal`).
  12. Orphan prevention: spawning `reelvox-worker --worker taglib` (both idle and busy/hung), dropping parent `stdin` causes self-exit within 1 second (Review Focus #5).

- [ ] **Step 2: Run `cargo nextest run -p rv-app --test worker_isolation`**
- [ ] **Step 3: Run ALL 5 full workspace verification gates**:
  1. `bash scripts/guardrails.sh`
  2. `cargo clippy --workspace --all-targets -- -D warnings`
  3. `cargo clippy -p rv-ui --all-targets --features test-support -- -D warnings`
  4. `cargo nextest run --workspace --profile ci -E 'not binary(=rendering)'`
  5. `cargo nextest run -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'`
