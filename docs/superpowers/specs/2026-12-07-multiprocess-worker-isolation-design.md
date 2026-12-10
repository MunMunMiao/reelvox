# Multi-Process Worker Isolation for TagLib FFI and Offline Spectrogram

- **Date:** 2026-12-07
- **Status:** Ready for Approval
- **Scope:** Project 2 of 2 (follows Project 1: Plugin Tab Lifecycle, Audio-Stream Driven Analyzers, and Playback Sync)

---

## 1. Intent & Why

With Project 1 landed, dock plugin lifecycle, visibility hibernation, heartbeat keep-alive, and audio-stream synchronization are clean in-process — leaving two structural reliability and memory-isolation risks inherent to running C++ FFI and heavy offline DSP inside the main GPUI process:

1. **Unrecoverable C++ FFI crash / hang blast radius (`rv-taglib`)**:
   - `crates/rv-taglib` is the sole `unsafe` C++17 FFI boundary in `reelvox` (TagLib `2.3.2`). Even with C++ exception guards across `extern "C"`, a malformed or adversarially corrupt MP3/FLAC/M4A/OGG/APE file can still trigger a C++ segfault (`SIGSEGV`), abort (`SIGABRT`), out-of-bounds memory corruption, or an infinite parser loop inside TagLib.
   - Today, every TagLib call runs directly inside the main desktop process (`scanner.rs`, `cue.rs`, `metadata_edit.rs`, `lyrics.rs`, `transcoder.rs`, `cache/cover.rs`, `player/engine.rs`). A single corrupt file crashes the entire GPUI app and cuts off audio playback, or wedges a Tokio blocking thread permanently until process restart.
2. **Unreclaimed RSS & non-killable blocking work (`rv-taglib` scans & offline `spectrogram`)**:
   - Scanning 10k–100k tracks through C++ TagLib or decoding long lossless tracks for multi-slot offline STFT spectrograms (`crates/rv-audio/src/spectrogram.rs`, up to 20 MiB per track grid + decoder buffers) raises the main process heap high-water mark, which OS allocators rarely return completely to the kernel.
   - Cancelling a long spectrogram decode or closing the Spectrogram tab waits on cooperative polling inside `spawn_blocking`; isolating decode/FFT into a short-lived child process enables immediate OS-level `kill()` + 100% memory reclamation on exit.

---

## 2. Goals, Non-Goals, and Anti-Goals

### Goals
- **Complete runtime isolation of all `rv-taglib` C++ FFI operations**:
  - Library scan & CUE backing-audio metadata/cover-hash reads (`rv-media/src/scanner.rs`, `cue.rs`), computing BLAKE3 `cover_hash` **inside the worker** so embedded artwork bytes never cross IPC during large scans;
  - Tag / artwork / lyrics writes & undo restores (`rv-media/src/metadata_edit.rs`, `lyrics.rs`, `transcoder.rs`);
  - Primary cover extraction (`rv-audio/src/cache/cover.rs`);
  - ReplayGain tag reads (`rv-audio/src/player/engine.rs`).
- **Complete isolation of offline spectrogram decode & STFT FFT**:
  - `AppService::analyze_spectrogram` / `analyze_spectrogram_blocking` runs `rv_audio::compute_spectrogram` in an on-demand worker subprocess, streaming progress + chunk-level heartbeats back to the UI and returning the quantized `i16` grids in compact binary framing.
- **Zero-packaging-overhead single-binary deployment + deterministic headless test worker**:
  - Production desktop binary (`reelvox` / `reelvox.exe`) handles `--worker <mode>` at the very first line of `main()` **before** touching GPUI, AppKit/Win32/Wayland, SQLite, or audio devices — zero extra executables to sign/notarize/bundle on macOS/Windows/Linux and zero macOS Dock icon bounce.
  - A thin headless binary `crates/rv-app/src/bin/reelvox-worker.rs` invokes the exact same `rv_app::worker` entrypoint so `crates/rv-app/tests/worker_isolation.rs` executes real OS child processes (via `CARGO_BIN_EXE_reelvox-worker`) without compiling GPUI or risking stale-binary races in unrelated UI tests.
- **Priority-aware warm pool for TagLib; on-demand short-lived processes for Spectrogram**:
  - **TagLib Pool**: dynamically scales up to `available_parallelism().clamp(2, 8)` persistent worker processes during bursts (e.g. scanning 50k tracks), amortizing process-spawn cost across thousands of files, reserves 1 interactive slot so bulk scanning never starves playback/cover/editor responsiveness, and shuts idle workers down after **30 s** back to **0** processes to return 100% of RAM to the OS.
  - **Spectrogram Worker**: spawns on demand per analysis (capped at `(cores / 2).clamp(2, 4)` concurrent), exits immediately upon completion or cancellation.
- **Strict crash isolation, hang timeouts, safe shutdown, and zero-`unsafe` orphan prevention**:
  - Per-operation timeouts: ReplayGain read **3 s** (falls back to no ReplayGain so playback controls never freeze), general TagLib read **15 s**, TagLib write **30 s**, Spectrogram no-progress/no-heartbeat watchdog **60 s** (plus 10-minute hard wall-clock cap against infinite-PCM streams), and instant `kill()` on cancellation (`DecodeCancelToken::cancel()`).
  - On crash or timeout: kill & reap (`wait()`) the dead worker, log exit status + bounded `stderr` tail, return a typed error (`TaglibErrorKind::{Crashed, Timeout}` or `AudioDecodeErrorCode::{Crashed, Timeout}`), and **never fall back to running the poisoned file in the main process**. A fresh worker spawns on demand so scanning continues across the rest of the library.
  - Integrity on transcode tagging: `transcoder.rs::write_tags_and_cover` propagates `TaglibErrorKind::{Crashed, Timeout}` as a transcode failure so a potentially truncated temp file is deleted rather than published as completed (while non-fatal `Unsupported` tag errors remain best-effort).
  - Safe graceful quit (`AppService::dispose()`): runs `workers.shutdown()` **before** `audio_player().stop()` — immediately kills active Read & Spectrogram workers (unblocking `rv-audio-output`), grants a **3-second grace period** for any active in-place `Write` worker to finish cleanly before hard-killing, and reaps every child.
  - Pure-safe cross-platform orphan prevention: a dedicated `stdin` reader thread inside every worker observes `EOF` the instant the parent exits or crashes (`SIGKILL`) on macOS, Linux, and Windows, and calls `std::process::exit(1)` immediately even if the execution thread is stuck inside C++ FFI.

### Non-Goals
- Moving real-time audio playback (`rodio`/`cpal`/`rtrb` + `AudioTap`), GPUI rendering, SQLite (`rv-db`), or `rv-ai` out-of-process.
- Replacing the external LGPL `ffmpeg` / `ffprobe` sidecar architecture (decision #7).
- Adding external IPC dependencies (`ipc-channel`, `bincode`, `tonic`, etc.), `unsafe` shared-memory `mmap` code (decision #8), or expanding `rv-core::RpcErrorCode` beyond its frozen 25 variants.

### Anti-Goals
- Falling back to in-process `rv-taglib` after a worker crash or timeout in production (`WorkerMode::Subprocess` is strict).
- Passing embedded cover art megabytes over IPC during library scanning (cover hashing MUST happen inside the worker).
- Serializing 20 MiB spectrogram `i16` grids or 16 MiB cover images as JSON number arrays or base64 strings (raw binary framing MUST be used).
- Probing potentially stale `target/debug/reelvox-worker` artifacts silently in `rv-ui` / `rv-app --lib` tests (`WorkerMode` has explicit `Subprocess` and `InProcess` variants, zero fuzzy auto-probing).
- Violating `xtask/src/rules/{dag,unsafe_attr,process}.rs`, `#![forbid(unsafe_code)]`, or leaking zombie/orphan processes on macOS, Linux, or Windows.

---

## 3. Architectural Constraints

- **Strict Crate DAG (`xtask/src/rules/dag.rs`)**:
  - **No new crates needed**:
    - Tier 0 (`rv-taglib`): defines the safe `TaglibExecutor` trait, `TaglibCallOptions` (`priority`, `timeout`), derives `Serialize`/`Deserialize` on `TaglibPictureInput` / `TaglibWriteOptions`, and adds `TaglibErrorKind::{Crashed, Timeout}`.
    - Tier 2 (`rv-media`, `rv-audio`): remain completely independent of each other and of `rv-app`. Both accept `Arc<dyn TaglibExecutor>` injected by `rv-app` (keeping lightweight in-process default executors strictly for standalone Tier-2 unit tests). `rv-audio` adds `AudioDecodeErrorCode::{Crashed, Timeout}`, chunk-counter heartbeat support on `compute_spectrogram`, and `SpectrogramData::{into_parts, from_parts}`.
    - Tier 3 (`rv-app`): owns the `#![forbid(unsafe_code)]` `worker` module (binary framed protocol, priority-aware TagLib warm pool, Spectrogram worker runner, worker server loop, executable resolution) and the thin headless test binary `crates/rv-app/src/bin/reelvox-worker.rs`.
    - Tier 7 (`rv-ui`): `crates/rv-ui/src/main.rs` adds the 3-line early `--worker` dispatch before initializing Tokio or GPUI. UI crates never construct `std::process::Command` (Rule 7).
- **Zero `unsafe` outside `rv-taglib` (decision #8)**:
  - All framing, process spawning, `CREATE_NO_WINDOW` (Windows `CommandExt::creation_flags`), timeout enforcement, and `stdin`-EOF parent-liveness watchdog use 100% safe Rust.
- **Zero new external Cargo dependencies**:
  - Uses existing workspace `serde`, `serde_json`, `tokio`, `blake3` (via `rv_core::cover_hash`), `thiserror`, `tracing`.

---

## 4. Approaches Considered

### Approach A (Selected): Trait-Injected `TaglibExecutor` + Single-Binary Self-Spawn (`reelvox --worker`) + Priority Warm TagLib Pool & On-Demand Spectrogram Worker
- Inject `Arc<dyn rv_taglib::TaglibExecutor>` from `rv-app` into `rv-media`, `CoverCache`, and `AudioPlayer`; run `Spectrogram` workers directly from `rv-app/src/spectrogram_ops.rs`.
- Production desktop app (`WorkerMode::Subprocess`) self-spawns `reelvox --worker <taglib|spectrogram>`; dedicated multi-process integration tests (`crates/rv-app/tests/worker_isolation.rs`) pass `WorkerMode::Subprocess` + `CARGO_BIN_EXE_reelvox-worker`.
- Length-prefixed binary frames (`[u32 total_len][u32 header_json_len][header_json][raw_binary_blob]`) over `stdin`/`stdout`.
- **Why selected**: Zero crate DAG changes, zero new external crates, zero macOS/Windows/Linux bundle script changes, fast 50k-track scan throughput without starving interactive playback/UI via 2-tier priority pooling, zero-overhead binary transfer for 20 MiB spectrograms & 16 MiB covers, and deterministic real-OS-process testing with zero stale-binary hazard.

### Approach B (Rejected): New Tier-1 `rv-worker` Crate + Separate Packaged Binary
- Requires updating `xtask/src/rules/dag.rs`, `.github/workflows/bundle.yml`, `scripts/bundle-macos.sh`, and code-signing a second executable, AND a Tier-1 crate still cannot call Tier-2 `rv-audio::compute_spectrogram`.

### Approach C (Rejected): One Fresh Subprocess Per TagLib Call
- Eliminates pooling complexity, but spawning 10,000–50,000 OS processes during a library scan degrades scan performance by 10–50× (especially on Windows where `CreateProcess` costs ~5–15 ms each).

---

## 5. Detailed Design

### 5.1 Tier-0 Trait & Error Contract (`crates/rv-taglib/`, `crates/rv-audio/`, `crates/rv-media/`, `crates/rv-app/src/error.rs`)

1. **`rv-taglib` additions (`crates/rv-taglib/src/lib.rs`, `crates/rv-taglib/src/executor.rs`)**:
   - Add `TaglibErrorKind::Crashed` (`"crashed"`) and `TaglibErrorKind::Timeout` (`"timeout"`), with `TaglibError::crashed(...)` and `TaglibError::timeout(...)`.
   - Derive `Serialize, Deserialize` on `TaglibPictureInput` and `TaglibWriteOptions`.
   - Define `TaglibPriority` and `TaglibCallOptions`:
     ```rust
     #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
     pub enum TaglibPriority {
         #[default]
         Interactive,
         Background,
     }

     #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
     pub struct TaglibCallOptions {
         pub priority: TaglibPriority,
         /// Optional per-call timeout override (e.g. 3 s for ReplayGain reads on the audio thread).
         pub timeout: Option<Duration>,
     }
     ```
   - Define `TaglibExecutor` (5 core operations; `read_tags_and_properties_with` takes `TaglibCallOptions` so `AudioPlayer` can pass `timeout: Some(Duration::from_secs(3))`, and `read_summary_with_cover_hash` takes `TaglibPriority`):
     ```rust
     pub trait TaglibExecutor: Send + Sync + fmt::Debug {
         fn read_summary_with_cover_hash(
             &self,
             path: &Path,
             priority: TaglibPriority,
         ) -> Result<(TaglibAudioSummary, Option<String>), TaglibError>;

         fn read_primary_cover(
             &self,
             path: &Path,
         ) -> Result<(TaglibAudioSummary, Option<(Vec<u8>, String)>), TaglibError>;

         fn read_tags_and_properties(
             &self,
             path: &Path,
             options: TaglibCallOptions,
         ) -> Result<TaglibAudioSummary, TaglibError>;

         fn read_metadata(&self, path: &Path) -> Result<TaglibMetadata, TaglibError>;

         fn write_metadata(
             &self,
             path: &Path,
             properties: Option<&BTreeMap<String, Vec<String>>>,
             pictures: Option<&[TaglibPictureInput]>,
             id3v2_version: Option<i32>,
         ) -> Result<TaglibWriteResult, TaglibError>;
     }
     ```

2. **Frozen 25-variant `RpcErrorCode` & Exact Domain Error Mappings**:
   - `rv-core::RpcErrorCode` stays **unchanged at 25 variants** (`RpcErrorCode::Timeout`, `RpcErrorCode::WriteFailed`, `RpcErrorCode::Internal`, etc. already exist).
   - `rv-audio::AudioDecodeErrorCode` adds `Crashed` (`"crashed"`) and `Timeout` (`"timeout"`).
   - `rv-media::EditErrorCode` adds `Timeout` (`"timeout"`) alongside existing `Corrupt`; `metadata_edit.rs` maps `TaglibErrorKind::Crashed` → `EditError::corrupt(...)` and `TaglibErrorKind::Timeout` → `EditError::timeout(...)` across **both** `write_file_in_place` and `restore_file_atomically_and_verify` (preserving inner `EditError` code instead of flattening to `EditError::io`).
   - `crates/rv-app/src/error.rs` exact mapping table:
     | Source Error | `RpcErrorCode` |
     | :--- | :--- |
     | `TaglibErrorKind::Crashed` | `RpcErrorCode::WriteFailed` (consistent with `Corrupt` / `Save`) |
     | `TaglibErrorKind::Timeout` | `RpcErrorCode::Timeout` |
     | `EditErrorCode::Corrupt` | `RpcErrorCode::WriteFailed` |
     | `EditErrorCode::Timeout` | `RpcErrorCode::Timeout` |
     | `AudioDecodeErrorCode::Crashed` | `RpcErrorCode::Internal` |
     | `AudioDecodeErrorCode::Timeout` | `RpcErrorCode::Timeout` |

### 5.2 Framed Binary IPC Protocol (`crates/rv-app/src/worker/protocol.rs`)

- **Frame layout** (little-endian, over `stdin` / `stdout` pipes):
  ```
  [u32 frame_len]          // bytes following frame_len (must be >= 4 and <= MAX_FRAME_BYTES)
  [u32 header_len]         // length of UTF-8 JSON header (must be <= frame_len - 4)
  [header_len bytes]       // JSON-encoded header (request or response tag + metadata)
  [remaining bytes]        // raw binary blob (0 bytes for tag-only calls; concatenated raw
                           // cover buffers or little-endian i16 spectrogram grids for media calls)
  ```
- **`MAX_FRAME_BYTES`**: `64 * 1024 * 1024` (64 MiB — comfortably accommodates 20 MiB spectrogram grids and multi-picture 16 MiB cover writes while rejecting corrupted frames before allocation).
- **Startup handshake**:
  - Worker CLI invocation: `--worker taglib` or `--worker spectrogram`.
  - First message on startup: worker immediately writes `Ready { protocol_version: 1, pid: u32 }` to `stdout` so the supervisor verifies binary compatibility and records the worker PID before sending work.
- **TagLib messages (`TaglibRequest` / `TaglibResponse`)**:
  - `ReadSummaryWithCoverHash { path: PathBuf }` → `SummaryWithCoverHash { summary: TaglibAudioSummary, cover_hash: Option<String> }`
  - `ReadPrimaryCover { path: PathBuf }` → `PrimaryCover { summary: TaglibAudioSummary, mime: Option<String>, byte_len: usize }` + raw cover bytes in binary blob
  - `ReadTagsAndProperties { path: PathBuf }` → `TagsAndProperties { summary: TaglibAudioSummary }`
  - `ReadMetadata { path: PathBuf }` → `Metadata { ...fields, picture_metas: Vec<PictureMetaHeader> }` + concatenated raw picture bytes in binary blob
  - `WriteMetadata { path: PathBuf, properties: Option<BTreeMap<String, Vec<String>>>, picture_metas: Option<Vec<PictureInputHeader>>, id3v2_version: Option<i32> }` + concatenated raw picture bytes in binary blob → `WriteResult(TaglibWriteResult)`
  - `Error { kind: TaglibErrorKind, message: String }`
- **Spectrogram messages (`SpectrogramWorkerRequest` / `SpectrogramWorkerEvent`)**:
  - Request: `Analyze(SpectrogramRequestWire)` (file path, ffmpeg path, source rate/channels, CUE start/duration, expected duration, fft_size, window, max_columns).
  - Events (streamed on `stdout` from worker):
    - `Progress { fraction: f32 }` (throttled in worker to delta >= 0.01 or `0.0`/`1.0`)
    - `Heartbeat` (emitted at most every **2 seconds** whenever the chunk counter in `compute_spectrogram` advances — keeps the 60 s stall watchdog alive even when `expected_duration_ms` is `None` or underestimated!)
    - `Completed(SpectrogramHeader)` + raw LE `i16` grids in binary blob (`grids`, optional `mid_grid`, optional `side_grid`, verified exact byte length = `grid_count * columns * freq_bins * 2`)
    - `Failed { code: AudioDecodeErrorCode, message: String }`
  - In `crates/rv-audio/src/spectrogram.rs`:
    - Add `SpectrogramData::into_parts()` and `SpectrogramData::from_parts(...)` (with strict dimension/length validation) plus `Serialize`/`Deserialize` on `SpectrogramStats` and `AudioDecodeErrorCode`.
    - Add `compute_spectrogram_with_chunk_counter(&request, cancel, on_progress, chunk_counter: Option<&AtomicU64>)` (existing `compute_spectrogram` delegates with `None`) that increments `chunk_counter` after each decoded PCM chunk so the worker can emit `Heartbeat` frames every 2 s whenever decode is genuinely making forward progress!

### 5.3 Worker Server Loop & Zero-`unsafe` Orphan Prevention (`crates/rv-app/src/worker/server.rs`)

- **Entrypoints**:
  - `pub fn maybe_run_worker_from_args() -> Option<i32>`: inspects `std::env::args_os()`. If `args[1] == "--worker"`, runs the requested worker mode (`"taglib"` or `"spectrogram"`) and returns `Some(exit_code)`. Otherwise returns `None` immediately (zero overhead on normal app launch).
  - `crates/rv-ui/src/main.rs` calls `if let Some(code) = rv_app::worker::maybe_run_worker_from_args() { std::process::exit(code); }` as the very first statement in `main()`, before initializing tracing, Tokio, SQLite, or GPUI/AppKit.
  - `crates/rv-app/src/bin/reelvox-worker.rs` (`#![forbid(unsafe_code)]`) parses `--worker <mode>` and runs the exact same server loop.
- **Orphan killer (100% safe, macOS + Linux + Windows)**:
  - Both worker modes spawn a dedicated **reader thread** owning `io::stdin().lock()`:
    - In `taglib` mode: reader thread reads frames from `stdin` and pushes each request into a bounded `mpsc::sync_channel(1)` for the execution thread while tracking an `AtomicBool` (`busy`). The instant `stdin` returns `EOF` (pool closed idle slot OR parent crashed / `SIGKILL`ed!), the reader thread exits cleanly with `exit(0)` if `!busy`, or immediately calls `std::process::exit(1)` if `busy` (terminating even a C++ TagLib infinite loop the moment the parent dies!).
    - In `spectrogram` mode: after reading the single `Analyze` request, the reader thread stays blocked on `stdin` waiting for `EOF`. On `EOF`, it sets `DecodeCancelToken::cancel()`, waits up to 150 ms for child `ffmpeg` cleanup, and calls `std::process::exit(1)`.
- **Stderr hygiene**:
  - Workers write protocol frames ONLY to `stdout`; worker tracing (if initialized) targets `stderr` only.
  - Parent spawns a lightweight drain thread per child capturing the last 8 KiB of `stderr` in a ring buffer so child `stderr` never fills its OS pipe buffer and crash diagnostics are logged via `tracing::warn!`.

### 5.4 Priority-Aware TagLib Warm Worker Pool (`crates/rv-app/src/worker/taglib_pool.rs`)

- **`TaglibWorkerPool`** (wrapped in `SubprocessTaglibExecutor` implementing `rv_taglib::TaglibExecutor`):
  - **Configuration (`WorkerPoolConfig`)**:
    - `max_workers`: `std::thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 8))`
    - `reserved_interactive_slots`: `if max_workers >= 2 { 1 } else { 0 }` (bulk `Background` scans can use at most `max_workers - reserved_interactive_slots` concurrent workers!)
    - `idle_timeout`: `Duration::from_secs(30)`
    - `read_timeout`: `Duration::from_secs(15)`
    - `write_timeout`: `Duration::from_secs(30)`
    - `startup_timeout`: `Duration::from_secs(5)`
    - `write_shutdown_grace`: `Duration::from_secs(3)`
  - **Priority Checkout & Active Handle Tracking**:
    - `PoolState` holds `idle: Vec<IdleWorker>`, `active: HashMap<u64, ActiveWorkerHandle>` (storing `WorkerTaskClass::{Read, Write}`, `priority`, and a kill-handle), `waiting_interactive: usize`, and `shutdown: bool`:
      - `Background` requests wait if `waiting_interactive > 0` OR `active_background_count >= max_workers - reserved_interactive_slots` OR `active.len() >= max_workers`.
      - `Interactive` requests increment `waiting_interactive` while waiting, bypass the background cap, and can immediately claim the reserved slot or the next freed worker ahead of all queued scan tasks!
      - Worker spawn + `Ready` handshake (5 s timeout) runs outside the pool mutex.
      - Per-worker helper thread reads response frames into an `mpsc::Receiver`, enabling exact `recv_timeout(deadline)` on macOS, Linux, and Windows.
      - **On `Ok(response)`**: remove from `active`; if `!shutdown`, return to `idle` with `last_used = Instant::now()` (else shut down cleanly).
      - **On `Timeout` or `EOF` / protocol error**: kill & reap (`child.kill()` + `child.wait()`), remove from `active` (NEVER return to `idle`), log `tracing::warn!` with exit status + `stderr` tail, and return `Err(TaglibError::timeout(...))` or `Err(TaglibError::crashed(...))`.
  - **Idle Reaper**:
    - One lightweight reaper thread (`Condvar::wait_timeout(5 s)`) closes `stdin` and reaps any `IdleWorker` with `last_used.elapsed() >= idle_timeout`, shrinking live worker count back to `0` when idle.
  - **Safe Shutdown (`shutdown()`)**:
    - Sets `shutdown = true`, wakes all waiters (who immediately fail with `TaglibError::io("worker pool shut down")`).
    - Closes `stdin` on all `idle` workers and reaps them.
    - Immediately kills & reaps every active `WorkerTaskClass::Read` worker (unblocking any ReplayGain read on `rv-audio-output` or scan read in milliseconds).
    - Waits up to `write_shutdown_grace` (3 s) on `Condvar` for any active `WorkerTaskClass::Write` worker to finish its in-place file save cleanly; if still running after 3 s, hard-kills & reaps it.

### 5.5 Spectrogram On-Demand Worker (`crates/rv-app/src/worker/spectrogram_worker.rs`)

- **`SpectrogramWorkerRunner`** owned by `AppInner`:
  - Concurrency capped at `(cpus / 2).clamp(2, 4)` simultaneous workers.
  - `analyze(&self, request: &SpectrogramRequest, cancel: &DecodeCancelToken, on_progress: &mut dyn FnMut(f32)) -> Result<SpectrogramData, AudioDecodeError>`:
    - Rejects immediately if `cancel.is_cancelled()` or runner is shut down.
    - Spawns `worker_command --worker spectrogram` (`CREATE_NO_WINDOW` on Windows, piped `stdin`/`stdout`/`stderr`, bounded `stderr` drain thread), verifies `Ready` frame within 5 s, registers child kill-handle in `active_children`, and sends `Analyze(request)`.
    - Loops reading events from the per-child reader channel (`recv_timeout(50 ms)`):
      - `cancel.is_cancelled()` → drop `stdin` (150 ms grace so worker cancels & kills any child `ffmpeg`), then `kill()` + `wait()` → `Err(AudioDecodeError::cancelled())`.
      - `Progress { fraction }` → refresh `last_activity = Instant::now()`, call `on_progress(fraction)`.
      - `Heartbeat` → refresh `last_activity = Instant::now()`.
      - `Completed(data)` → wait for clean worker exit → `Ok(data)`.
      - `Failed { code, message }` → wait for clean worker exit → `Err(AudioDecodeError::new(code, message))`.
      - `last_activity.elapsed() >= no_progress_timeout` (default **60 s**) OR `started_at.elapsed() >= max_analysis_duration` (default **10 min**) → `kill()` + `wait()` → `Err(AudioDecodeError::new(AudioDecodeErrorCode::Timeout, ...))`.
      - Unexpected `EOF` / protocol error → `kill()` + `wait()` + log `stderr` tail → `Err(AudioDecodeError::new(AudioDecodeErrorCode::Crashed, ...))`.
  - `shutdown()` sets `shutdown = true` and immediately kills & reaps all `active_children`.

### 5.6 Wiring Across `rv-media`, `rv-audio`, `rv-app`, and `rv-ui`

1. **`crates/rv-media/`**:
   - `pub(crate) fn default_taglib_executor() -> Arc<dyn TaglibExecutor>` (in-process default ONLY when standalone Tier-2 unit tests pass `taglib: None`).
   - Route ALL 5 `rv-media` modules through `&dyn TaglibExecutor`:
     - `scanner.rs`: `ScanOptions { pub taglib: Option<Arc<dyn TaglibExecutor>>, .. }` passes `TaglibPriority::Background`; `TaglibErrorKind::Crashed | Timeout` records `FileFailureCode::Corrupt` directly (never falls back to in-process or `ffprobe`).
     - `cue.rs`: uses `taglib.read_summary_with_cover_hash(&backing_path, TaglibPriority::Background)`.
     - `metadata_edit.rs`: `ApplyEditsRequest { pub taglib: Option<Arc<dyn TaglibExecutor>>, .. }`, `apply_batch_edit_with_progress(..., taglib)`, `undo_edit_batch_with_progress(..., taglib)` use `TaglibPriority::Interactive` and preserve `EditError::corrupt` / `EditError::timeout` on both in-place edits and atomic undo restores.
     - `lyrics.rs`: `load_track_lyrics_with_taglib` / `save_track_lyrics_with_taglib` use `TaglibPriority::Interactive`.
     - `transcoder.rs`: `TranscodeTracksRequest { pub taglib: Option<Arc<dyn TaglibExecutor>>, .. }` uses `TaglibPriority::Interactive`; `write_tags_and_cover` propagates `TaglibErrorKind::Crashed | Timeout` as `Err(TranscodeError::io(...))` so `TemporaryOutput` deletes the possibly damaged temp file instead of publishing it!
2. **`crates/rv-audio/`**:
   - `pub(crate) fn in_process_taglib_executor() -> Arc<dyn TaglibExecutor>` (standalone unit-test default).
   - `CoverCache::with_taglib(cache_dir, taglib)` calls `taglib.read_primary_cover(audio_path)`.
   - `AudioPlayerConfig { pub taglib: Option<Arc<dyn TaglibExecutor>>, .. }` calls `taglib.read_tags_and_properties(&source.file_path, TaglibCallOptions { priority: TaglibPriority::Interactive, timeout: Some(Duration::from_secs(3)) })` in `OutputEngine::decode_settings` (gracefully treats errors/timeouts as `gain_db = None` so playback starts without stalling).
3. **`crates/rv-app/`**:
   - `WorkerMode` (`Subprocess` / `InProcess`) and `WorkerExecutable` (`Program { path, prefix_args }`) on `AppServiceConfig`:
     - `AppServiceConfig::new`: `worker_mode = WorkerMode::Subprocess` (strict — resolves `worker_executable` → `RV_WORKER_PATH` → `current_exe()` when named `reelvox` / `reelvox.exe`; returns `AppError` at startup if unresolved rather than silently degrading!).
     - `AppServiceConfig::for_testing` / `in_memory_for_testing`: `worker_mode = WorkerMode::InProcess` by default (deterministic, zero stale-binary hazard, zero nextest worker-pool explosion across 1,200+ unit/UI tests), unless `RV_WORKER_PATH` or `worker_executable` is explicitly provided.
   - `AppService::open` wires `WorkerSupervisor`'s `Arc<dyn TaglibExecutor>` into `CoverCache`, `AudioPlayer`, `MediaOperations`, `dispatch.rs`, and `lyrics_ops.rs`, and routes `spectrogram_ops.rs` through `SpectrogramWorkerRunner` when `WorkerMode::Subprocess`.
   - `AppService::dispose()` calls `self.inner.workers.shutdown()` **before** `self.audio_player().stop()` (and still cancels active media/agent operations first).
4. **`crates/rv-ui/src/main.rs`**:
   - First 3 lines of `main()` invoke `if let Some(code) = rv_app::worker::maybe_run_worker_from_args() { std::process::exit(code); }`.

---

## 6. Verification & Regression Test Plan

All multi-process tests in `crates/rv-app/tests/worker_isolation.rs` run with **`WorkerMode::Subprocess`** against **real OS child processes** (`env!("CARGO_BIN_EXE_reelvox-worker")` + pure-Rust fault-injecting helper binary/mode):

1. **Protocol & Binary Framing Unit Tests (`crates/rv-app/src/worker/protocol.rs`)**:
   - Round-trip `TaglibRequest`/`TaglibResponse` (including multi-picture raw binary blobs) and `SpectrogramHeader` + raw LE `i16` grids (bit-for-bit equality).
   - Reject oversized frame headers (`> 64 MiB`), truncated frames, and mismatched blob sizes cleanly without panic.
2. **Real-Subprocess TagLib Pool & Isolation Tests (`crates/rv-app/tests/worker_isolation.rs`)**:
   - **End-to-end real operations via `WorkerMode::Subprocess`**: library scan (`cover_hash` matches in-process BLAKE3), CUE scan, single & batch tag/cover edit + undo restore, lyrics load & save, `CoverCache` extraction, and `AudioPlayer` ReplayGain read — verifying execution occurs in a child PID != parent PID.
   - **Pool reuse & idle reclamation**: 20 sequential reads reuse 1 worker PID; with `idle_timeout = 150 ms`, live idle workers exit and drop count back to `0` with zero zombies.
   - **Priority isolation (interactive vs background scan)**: saturate background slots with slow background reads and assert an `Interactive` read completes immediately on the reserved slot without waiting behind queued background work.
   - **Crash isolation on poison file**: fault-injecting worker aborts (`exit(134)`) on `poison.wav` while delegating other files to real `reelvox-worker`; scanning `[good1.wav, poison.wav, good2.wav]` keeps the main process alive, records `poison.wav` as `FileFailureCode::Corrupt` (never retried in-process), and scans `good1.wav` & `good2.wav` cleanly on a freshly spawned worker.
   - **Hang timeout & hard-kill**: fault-injecting worker hangs forever on `hang.wav` with `read_timeout = 300 ms`; supervisor kills & reaps it within timeout, returns `TaglibErrorKind::Timeout` (`RpcErrorCode::Timeout`), and succeeds on subsequent files.
   - **Transcode tag-write crash safety**: worker crashing during `transcoder.rs::write_tags_and_cover` fails the transcode and removes the staged temp file instead of publishing a possibly damaged output.
   - **Atomic Undo safety on worker crash**: worker crashing while writing to `.rv-edit-*` temp file during `undo_edit_batch` cleans up the temp file and leaves the original audio file untouched.
   - **Graceful `dispose()` write grace**: active `Read` worker is killed immediately on `dispose()` while an active `Write` worker finishing within the grace window commits cleanly before exit.
3. **Real-Subprocess Spectrogram Worker Tests (`crates/rv-app/tests/worker_isolation.rs`)**:
   - **End-to-end real decode & FFT**: analyzes a real WAV file via `WorkerMode::Subprocess`, delivers monotonic `on_progress` (`0.0..=1.0`), matches in-process `compute_spectrogram` bit-for-bit, and worker process exits cleanly on completion.
   - **Heartbeat keeps unknown-duration decode alive**: worker emitting `Heartbeat` frames while `expected_duration_ms = None` does not trip a short no-progress watchdog (e.g. 500 ms), whereas a truly silent hung worker trips the watchdog and returns `RpcErrorCode::Timeout`.
   - **Instant cancellation (`DecodeCancelToken::cancel()`)**: cancelling mid-decode kills & reaps the worker promptly and returns `RpcErrorCode::Cancelled`.
   - **Worker crash**: crashing spectrogram worker returns `RpcErrorCode::Internal` without crashing `AppService`.
4. **Orphan Prevention Test**:
   - Spawn `reelvox-worker --worker taglib`, trigger a busy/hung operation (or idle wait), drop parent `stdin` handle (simulating parent `SIGKILL`) → verify child exits on its own within 1 second!
5. **Workspace Gates**:
   - `bash scripts/guardrails.sh`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo clippy -p rv-ui --all-targets --features test-support -- -D warnings`
   - `cargo nextest run --workspace --profile ci -E 'not binary(=rendering)'`
   - `cargo nextest run -p rv-ui --features test-support --profile ci -E 'binary(=plugins)'`

---

## 7. What's Left to the Builder

- Exact internal file split under `crates/rv-app/src/worker/` (`mod.rs`, `protocol.rs`, `server.rs`, `taglib_pool.rs`, `spectrogram_worker.rs`, `resolve.rs`) and `crates/rv-taglib/src/executor.rs`.
- Pure-Rust fault-injection mechanism for `crates/rv-app/tests/worker_isolation.rs` (e.g. a small `[[test]]` or env-gated test wrapper binary compiled only under `crates/rv-app/tests/` so zero fault-injection hooks ever exist in shipping binaries!).
- Exact error-message wording and `tracing` structured log fields on worker crash/timeout.
