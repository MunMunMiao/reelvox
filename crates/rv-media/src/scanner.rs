//! Library root scans and explicit imports.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rv_core::{FileFailure, FileFailureCode, ScanReport};
use rv_db::{
    DatabaseError, LibraryDatabase, LibraryRepository, NewTrack, TrackScanState, is_below,
};
use rv_taglib::{TaglibErrorKind, TaglibExecutor, TaglibPriority};
use tokio::sync::mpsc;
use tokio::task::{JoinError, JoinSet};

use crate::cue::{
    CachedBackingAudio, CueError, CueSheet, cue_sheet_to_new_tracks, parse_cue_sheet_with_cache,
};
use crate::probe::probe_audio_file;
#[cfg(test)]
pub(crate) use crate::scan_writer::ScanProbe;
use crate::scan_writer::{FLUSH_INTERVAL, RowWriter, WriterState};
use crate::support::{
    absolute_path, canonicalize, first_tag, joined_tag, now_iso, ordinary_path, parse_int_pair,
    parse_year_prop, path_to_string, positive_i32,
};
use crate::walk::{WalkResult, walk_import_paths, walk_root_directory};

const MAX_FAILURE_RECORDS: usize = 500;
const DEFAULT_BATCH_SIZE: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanProgress {
    pub processed: i64,
    pub total: i64,
    pub added: i64,
    pub updated: i64,
    pub skipped: i64,
    pub failed: i64,
    pub current_dir: Option<String>,
}

/// How a scan or import runs.
///
/// Rows are committed in batches of `batch_size` (default 500) while files are still being
/// read, each batch together with its worklist membership. A scan that is cancelled commits
/// every row it read. A scan that fails keeps the batches it already committed (and any
/// partial batch the writer flushed on its one-second timer); only the uncommitted
/// remainder is dropped, and the error is returned.
#[derive(Default)]
pub struct ScanOptions {
    pub taglib: Option<Arc<dyn TaglibExecutor>>,
    pub concurrency: Option<usize>,
    pub batch_size: Option<usize>,
    pub full: bool,
    pub worklist_id: Option<i64>,
    pub cancel: Option<Arc<AtomicBool>>,
    pub on_progress: Option<Arc<dyn Fn(ScanProgress) + Send + Sync>>,
    #[cfg(test)]
    pub(crate) probe: Option<Arc<ScanProbe>>,
}

impl std::fmt::Debug for ScanOptions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ScanOptions")
            .field("concurrency", &self.concurrency)
            .field("batch_size", &self.batch_size)
            .field("full", &self.full)
            .field("worklist_id", &self.worklist_id)
            .field(
                "cancel",
                &self
                    .cancel
                    .as_ref()
                    .map(|flag| flag.load(Ordering::Relaxed)),
            )
            .finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    #[error(transparent)]
    Database(#[from] DatabaseError),
}

struct ExistingTrackSnapshot {
    size: i64,
    mtime: i64,
    missing: bool,
    has_error: bool,
}

#[derive(PartialEq, Eq)]
struct ExistingCueTrackSnapshot {
    track_key: String,
    path: String,
    size: i64,
    mtime: i64,
    cue_start_ms: Option<i64>,
    cue_end_ms: Option<i64>,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    album_artist: Option<String>,
    genre: Option<String>,
    year: Option<i64>,
    comment: Option<String>,
    tags: Option<BTreeMap<String, Vec<String>>>,
    missing: bool,
    has_error: bool,
}

#[derive(Default)]
struct ExistingLibrarySnapshot {
    files: HashMap<String, ExistingTrackSnapshot>,
    backing_audio: Arc<HashMap<String, CachedBackingAudio>>,
    cue_by_sheet: HashMap<String, Vec<ExistingCueTrackSnapshot>>,
    all_paths: Vec<(String, bool)>,
}

struct ScanCandidate {
    path: PathBuf,
    path_str: String,
    size: i64,
    mtime: i64,
}

struct ReadOutcome {
    row: NewTrack,
    failure: Option<FileFailure>,
}

struct IngestSummary {
    added: i64,
    updated: i64,
    skipped: i64,
    failed: i64,
    cancelled: bool,
    seen_paths: HashSet<String>,
    failures: Vec<FileFailure>,
    existing_paths: Vec<(String, bool)>,
}

/// What the readers share; the rows themselves go to the writer.
struct ReadTally {
    failures: Vec<FileFailure>,
    read_failed: i64,
    processed: i64,
}

/// The producer side's result; `added`/`updated` come from the writer.
struct Produced {
    skipped: i64,
    failed: i64,
    cancelled: bool,
    seen_paths: HashSet<String>,
    failures: Vec<FileFailure>,
    existing_paths: Vec<(String, bool)>,
}

fn default_scan_concurrency() -> usize {
    std::thread::available_parallelism()
        .map(|count| (count.get() * 2).clamp(8, 32))
        .unwrap_or(8)
}

pub async fn scan_library_root(
    handle: &LibraryDatabase,
    root_path: &Path,
    options: &ScanOptions,
) -> Result<ScanReport, ScanError> {
    let (resolved_root, resolved_text, root_paths) = {
        let handle = handle.clone();
        let root_path = root_path.to_path_buf();
        off_thread(move || {
            #[cfg(windows)]
            reconcile_windows_scan_paths(&handle)?;
            let repo = LibraryRepository::new(handle);
            let resolved_fallback = absolute_path(&root_path);
            let resolved_root = canonicalize(&resolved_fallback)
                .unwrap_or_else(|_| ordinary_path(resolved_fallback));
            let resolved_text = path_to_string(&resolved_root);
            repo.upsert_library_root(&resolved_text)?;
            let root_paths = library_root_paths(&repo)?;
            Ok((resolved_root, resolved_text, root_paths))
        })
        .await?
    };
    let walk = {
        let cancel = options.cancel.clone();
        off_thread_walk(move || walk_root_directory(&resolved_root, &root_paths, cancel.as_deref()))
            .await?
    };
    let walk = Arc::new(walk);
    let summary = ingest_walk_result(handle, &walk, options, true).await?;
    let summary = Arc::new(summary);

    let marked_missing = if !summary.cancelled && !walk.root_unavailable {
        let (handle, walk, summary, root_text) = (
            handle.clone(),
            Arc::clone(&walk),
            Arc::clone(&summary),
            resolved_text.clone(),
        );
        off_thread(move || mark_vanished_under_root(&handle, &walk, &summary, &root_text)).await?
    } else {
        0
    };

    emit(
        options,
        ScanProgress {
            processed: i64::try_from(walk.files.len()).unwrap_or(i64::MAX),
            total: i64::try_from(walk.files.len()).unwrap_or(i64::MAX),
            added: summary.added,
            updated: summary.updated,
            skipped: summary.skipped,
            failed: summary.failed,
            current_dir: Some(resolved_text),
        },
    );
    Ok(report_from_walk(&walk, &summary, marked_missing))
}

/// Marks tracks under `root_text` that this (uncancelled) scan did not see as missing, unless
/// they sit in a directory the walk could not read, and stamps the root's scan time.
fn mark_vanished_under_root(
    handle: &LibraryDatabase,
    walk: &WalkResult,
    summary: &IngestSummary,
    root_text: &str,
) -> Result<i64, ScanError> {
    let repo = LibraryRepository::new(handle.clone());
    let windows = cfg!(windows);
    let unreadable = walk
        .unreadable
        .iter()
        .map(|dir| path_to_string(dir))
        .collect::<Vec<_>>();
    let mut vanished = Vec::new();
    for (path, missing) in &summary.existing_paths {
        if *missing || !is_below(path, root_text, windows) || summary.seen_paths.contains(path) {
            continue;
        }
        let in_unreadable = unreadable
            .iter()
            .any(|dir_text| path == dir_text || is_below(path, dir_text, windows));
        if !in_unreadable {
            vanished.push(path.clone());
        }
    }
    let marked_missing = if vanished.is_empty() {
        0
    } else {
        i64::try_from(repo.mark_missing_paths(&vanished)?).unwrap_or(i64::MAX)
    };
    repo.update_root_last_scan(root_text, &now_iso())?;
    Ok(marked_missing)
}

pub async fn import_library_paths(
    handle: &LibraryDatabase,
    input_paths: &[PathBuf],
    options: &ScanOptions,
) -> Result<ScanReport, ScanError> {
    let root_paths = {
        let handle = handle.clone();
        off_thread(move || {
            #[cfg(windows)]
            reconcile_windows_scan_paths(&handle)?;
            library_root_paths(&LibraryRepository::new(handle))
        })
        .await?
    };
    let walk = {
        let (inputs, cancel) = (input_paths.to_vec(), options.cancel.clone());
        off_thread_walk(move || walk_import_paths(&inputs, &root_paths, cancel.as_deref())).await?
    };
    let summary = ingest_walk_result(handle, &walk, options, false).await?;
    Ok(report_from_walk(&walk, &summary, 0))
}

fn library_root_paths(repo: &LibraryRepository) -> Result<Vec<PathBuf>, ScanError> {
    Ok(repo
        .list_library_roots()?
        .into_iter()
        .map(|root| PathBuf::from(root.path))
        .collect())
}

/// Runs synchronous SQLite and filesystem work on the blocking pool instead of a Tokio worker.
async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ScanError> + Send + 'static,
) -> Result<T, ScanError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(scan_worker_error)?
}

#[cfg(any(windows, test))]
pub(crate) fn reconcile_windows_scan_paths(handle: &LibraryDatabase) -> Result<(), ScanError> {
    use crate::metadata_edit::repoint_edit_items_on_merge;
    use crate::support::ordinary_windows_path_text;

    LibraryRepository::new(handle.clone()).respell_stored_paths(
        r"\\[?]\*",
        ordinary_windows_path_text,
        repoint_edit_items_on_merge,
    )?;
    Ok(())
}

/// Directory walks are long runs of blocking `readdir`/`stat` calls (on their own scoped
/// threads), so run them on the blocking pool instead of stalling an async worker.
async fn off_thread_walk(
    walk: impl FnOnce() -> WalkResult + Send + 'static,
) -> Result<WalkResult, ScanError> {
    tokio::task::spawn_blocking(walk)
        .await
        .map_err(scan_worker_error)
}

fn path_cow(path: &Path) -> Cow<'_, str> {
    path.to_string_lossy()
}

/// Reads every walked candidate and streams the rows to one writer, which commits them in
/// batches as they fill (see [`ScanOptions`] for what a cancel or failure leaves behind).
///
/// CUE-sheet tracks are handed to the writer, in sheet order, before any standalone file is
/// read: they get the lower track ids and the first worklist positions, as when the scan
/// collected everything first, and their backing files are known (and skipped) before the
/// standalone reads start.
async fn ingest_walk_result(
    handle: &LibraryDatabase,
    walk: &WalkResult,
    options: &ScanOptions,
    need_vanished_paths: bool,
) -> Result<IngestSummary, ScanError> {
    let batch_size = options
        .batch_size
        .unwrap_or(DEFAULT_BATCH_SIZE)
        .clamp(1, 4096);
    let state = Arc::new(WriterState::default());
    let (rows_tx, rows_rx) = mpsc::channel::<NewTrack>(batch_size);
    #[cfg(test)]
    let disable_time_flush = options
        .probe
        .as_ref()
        .is_some_and(|probe| probe.disable_time_flush);
    #[cfg(not(test))]
    let disable_time_flush = false;
    let writer = RowWriter {
        repo: LibraryRepository::new(handle.clone()),
        worklist_id: options.worklist_id,
        batch_size,
        flush_interval: (!disable_time_flush).then_some(FLUSH_INTERVAL),
        state: Arc::clone(&state),
        #[cfg(test)]
        probe: options.probe.clone(),
    };
    let producer = async {
        let produced =
            produce_rows(handle, walk, options, need_vanished_paths, &rows_tx, &state).await;
        if produced.is_err() {
            // Before the last sender goes: the writer must see the failure when the channel
            // closes, so it drops the partial batch instead of committing it.
            state.mark_failed();
        }
        drop(rows_tx);
        produced
    };
    let (produced, written) = tokio::join!(producer, writer.run(rows_rx));
    // A writer error is the cause; the readers then only saw the closed channel.
    written?;
    let produced = produced?;
    Ok(IngestSummary {
        added: state.added(),
        updated: state.updated(),
        skipped: produced.skipped,
        failed: produced.failed,
        cancelled: produced.cancelled || is_cancelled(options) || walk.cancelled,
        seen_paths: produced.seen_paths,
        failures: produced.failures,
        existing_paths: produced.existing_paths,
    })
}

fn writer_stopped() -> ScanError {
    DatabaseError::io("Scan writer stopped before every row was committed").into()
}

/// Hands `rows` to the writer in order, waiting while its channel is full.
async fn send_rows(
    rows_tx: &mpsc::Sender<NewTrack>,
    state: &WriterState,
    rows: Vec<NewTrack>,
) -> Result<(), ScanError> {
    state.produced(rows.len());
    let mut remaining = rows.len();
    for row in rows {
        if rows_tx.send(row).await.is_err() {
            state.released(remaining);
            return Err(writer_stopped());
        }
        remaining -= 1;
    }
    Ok(())
}

/// Parsed CUE sheets, applied in candidate order.
struct CuePhase<'a> {
    options: &'a ScanOptions,
    cue_by_sheet: &'a HashMap<String, Vec<ExistingCueTrackSnapshot>>,
    track_vanished: bool,
    cue_suppressed: HashSet<String>,
    seen_paths: HashSet<String>,
    failures: Vec<FileFailure>,
    cue_failed_count: i64,
    skipped_cue_sheets: usize,
}

impl CuePhase<'_> {
    async fn accept(
        &mut self,
        outcome: Result<CueSheet, (String, String)>,
        rows_tx: &mpsc::Sender<NewTrack>,
        state: &WriterState,
    ) -> Result<(), ScanError> {
        match outcome {
            Ok(sheet) => {
                for backing in &sheet.backing_paths {
                    self.cue_suppressed.insert(backing.clone());
                    if self.track_vanished {
                        self.seen_paths.insert(backing.clone());
                    }
                }
                let new_rows = cue_sheet_to_new_tracks(&sheet);
                if !self.options.full
                    && self.options.worklist_id.is_none()
                    && cue_sheet_is_unchanged(&sheet.cue_path, &new_rows, self.cue_by_sheet)
                {
                    self.skipped_cue_sheets += 1;
                    Ok(())
                } else {
                    send_rows(rows_tx, state, new_rows).await
                }
            }
            Err((path, message)) => {
                self.cue_failed_count += 1;
                push_failure(
                    &mut self.failures,
                    FileFailure {
                        path,
                        code: FileFailureCode::Corrupt,
                        message,
                    },
                );
                Ok(())
            }
        }
    }

    fn cancelled(self, existing_paths: Vec<(String, bool)>) -> Produced {
        Produced {
            skipped: 0,
            failed: i64::try_from(self.failures.len()).unwrap_or(i64::MAX),
            cancelled: true,
            seen_paths: self.seen_paths,
            failures: self.failures,
            existing_paths,
        }
    }
}

fn cue_outcome(
    path: &Path,
    parsed: Result<CueSheet, CueError>,
) -> Result<CueSheet, (String, String)> {
    parsed.map_err(|error| (path_to_string(path), error.to_string()))
}

async fn produce_rows(
    handle: &LibraryDatabase,
    walk: &WalkResult,
    options: &ScanOptions,
    need_vanished_paths: bool,
    rows_tx: &mpsc::Sender<NewTrack>,
    state: &Arc<WriterState>,
) -> Result<Produced, ScanError> {
    let mut failures = Vec::new();
    for failure in walk.file_failures.iter().chain(walk.other_failures.iter()) {
        push_failure(&mut failures, failure.clone());
    }
    let cue_candidates: Vec<_> = walk
        .files
        .iter()
        .filter(|candidate| candidate.is_cue)
        .collect();
    let has_cue_sheets = !cue_candidates.is_empty();
    let full = options.full;
    let snapshot = {
        let handle = handle.clone();
        off_thread(move || {
            load_existing_snapshot(&handle, full, has_cue_sheets, need_vanished_paths)
        })
        .await?
    };
    let track_vanished = need_vanished_paths && !snapshot.all_paths.is_empty();

    let limit = options
        .concurrency
        .unwrap_or_else(default_scan_concurrency)
        .clamp(1, 64);

    let taglib = options
        .taglib
        .clone()
        .unwrap_or_else(crate::taglib_exec::default_taglib_executor);
    let mut cues = CuePhase {
        options,
        cue_by_sheet: &snapshot.cue_by_sheet,
        track_vanished,
        cue_suppressed: HashSet::new(),
        seen_paths: HashSet::new(),
        failures,
        cue_failed_count: 0,
        skipped_cue_sheets: 0,
    };

    if cue_candidates.len() <= 1 {
        for cue in &cue_candidates {
            if is_cancelled(options) {
                return Ok(cues.cancelled(snapshot.all_paths));
            }
            let cached = (!options.full).then_some(snapshot.backing_audio.as_ref());
            let parsed = parse_cue_sheet_with_cache(&cue.path, cached, Arc::clone(&taglib)).await;
            cues.accept(cue_outcome(&cue.path, parsed), rows_tx, state)
                .await?;
        }
    } else {
        // Sheets parse concurrently; finished sheets wait here until every earlier one has
        // been applied, so rows still reach the writer in candidate order.
        let mut cue_tasks = JoinSet::new();
        let mut finished = BTreeMap::new();
        let mut next_index = 0_usize;
        for (idx, cue) in cue_candidates.iter().enumerate() {
            if cue_tasks.len() == limit {
                let (done_idx, outcome) = cue_tasks
                    .join_next()
                    .await
                    .expect("cue worker")
                    .map_err(scan_worker_error)?;
                finished.insert(done_idx, outcome);
                while let Some(outcome) = finished.remove(&next_index) {
                    cues.accept(outcome, rows_tx, state).await?;
                    next_index += 1;
                }
            }
            if is_cancelled(options) {
                return Ok(cues.cancelled(snapshot.all_paths));
            }
            let cue_path = cue.path.clone();
            let backing = Arc::clone(&snapshot.backing_audio);
            let taglib = Arc::clone(&taglib);
            cue_tasks.spawn(async move {
                let cached = (!full).then_some(backing.as_ref());
                let parsed = parse_cue_sheet_with_cache(&cue_path, cached, taglib).await;
                (idx, cue_outcome(&cue_path, parsed))
            });
        }
        while let Some(res) = cue_tasks.join_next().await {
            let (done_idx, outcome) = res.map_err(scan_worker_error)?;
            finished.insert(done_idx, outcome);
            while let Some(outcome) = finished.remove(&next_index) {
                cues.accept(outcome, rows_tx, state).await?;
                next_index += 1;
            }
        }
    }
    let CuePhase {
        cue_suppressed,
        mut seen_paths,
        failures,
        cue_failed_count,
        skipped_cue_sheets,
        ..
    } = cues;

    let mut standalone_count = 0_usize;
    let mut skipped_paths = 0_usize;
    let mut to_read = Vec::new();
    let check_existing = !options.full && !snapshot.files.is_empty();
    for candidate in walk.files.iter().filter(|candidate| !candidate.is_cue) {
        let candidate_path = path_cow(&candidate.path);
        if !cue_suppressed.is_empty() && cue_suppressed.contains(candidate_path.as_ref()) {
            continue;
        }
        standalone_count += 1;
        let existing_unchanged = check_existing
            && snapshot
                .files
                .get(candidate_path.as_ref())
                .is_some_and(|row| {
                    !row.missing
                        && !row.has_error
                        && row.size == candidate.size
                        && row.mtime == candidate.mtime
                });
        if existing_unchanged {
            skipped_paths += 1;
            if track_vanished {
                seen_paths.insert(candidate_path.into_owned());
            }
        } else {
            let path_str = candidate_path.into_owned();
            if track_vanished {
                seen_paths.insert(path_str.clone());
            }
            to_read.push(ScanCandidate {
                path: candidate.path.clone(),
                path_str,
                size: candidate.size,
                mtime: candidate.mtime,
            });
        }
    }

    let total_count = i64::try_from(standalone_count + cue_candidates.len()).unwrap_or(i64::MAX);
    let skipped_count = i64::try_from(skipped_paths + skipped_cue_sheets).unwrap_or(i64::MAX);
    let tally = Arc::new(Mutex::new(ReadTally {
        failures,
        read_failed: 0,
        processed: skipped_count,
    }));

    let progress_aborted = Arc::new(AtomicBool::new(false));
    let mut progress_consumer = if !to_read.is_empty()
        && let Some(callback) = options.on_progress.clone()
    {
        let (tx, rx) = std::sync::mpsc::channel::<ScanProgress>();
        let consumer_state = Arc::clone(state);
        let consumer = tokio::task::spawn_blocking(move || {
            while let Ok(progress) = rx.recv() {
                let delivered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    callback(progress);
                }));
                if let Err(payload) = delivered {
                    // The scan is failing: keep the writer from committing anything further.
                    consumer_state.mark_failed();
                    std::panic::resume_unwind(payload);
                }
            }
        });
        Some((tx, consumer))
    } else {
        None
    };

    let mut tasks = JoinSet::new();
    for candidate in to_read {
        if tasks.len() == limit {
            tasks
                .join_next()
                .await
                .expect("scan worker")
                .map_err(scan_worker_error)??;
        }
        if is_cancelled(options) || progress_aborted.load(Ordering::Relaxed) {
            break;
        }
        let tally = Arc::clone(&tally);
        let state = Arc::clone(state);
        let rows_tx = rows_tx.clone();
        let progress_tx = progress_consumer.as_ref().map(|(tx, _)| tx.clone());
        let progress_aborted_worker = Arc::clone(&progress_aborted);
        let taglib = Arc::clone(&taglib);
        tasks.spawn(async move {
            let current_dir = if progress_tx.is_some() {
                candidate.path.parent().map(path_to_string)
            } else {
                None
            };
            let outcome = read_single_audio_candidate(candidate, taglib).await?;
            send_rows(&rows_tx, &state, vec![outcome.row]).await?;
            let mut guard = tally.lock().expect("scan tally");
            if let Some(failure) = outcome.failure {
                guard.read_failed += 1;
                push_failure(&mut guard.failures, failure);
            }
            guard.processed += 1;
            if let Some(tx) = progress_tx {
                let event = ScanProgress {
                    processed: guard.processed,
                    total: total_count,
                    added: state.added(),
                    updated: state.updated(),
                    skipped: skipped_count,
                    failed: i64::try_from(guard.failures.len()).unwrap_or(i64::MAX),
                    current_dir,
                };
                if tx.send(event).is_err() {
                    progress_aborted_worker.store(true, Ordering::Relaxed);
                }
            }
            drop(guard);
            Ok::<_, ScanError>(())
        });
    }
    while let Some(result) = tasks.join_next().await {
        result.map_err(scan_worker_error)??;
    }
    if let Some((tx, consumer)) = progress_consumer.take() {
        drop(tx);
        consumer.await.map_err(scan_worker_error)?;
    }

    let ReadTally {
        failures,
        read_failed,
        ..
    } = Arc::into_inner(tally)
        .expect("all scan workers joined")
        .into_inner()
        .expect("scan tally");
    let walk_failure_count =
        i64::try_from(walk.file_failures.len() + walk.other_failures.len()).unwrap_or(i64::MAX);
    Ok(Produced {
        skipped: skipped_count,
        failed: walk_failure_count + cue_failed_count + read_failed,
        cancelled: false,
        seen_paths,
        failures,
        existing_paths: snapshot.all_paths,
    })
}

fn cue_sheet_is_unchanged(
    cue_path: &str,
    new_rows: &[NewTrack],
    cue_by_sheet: &HashMap<String, Vec<ExistingCueTrackSnapshot>>,
) -> bool {
    let Some(existing_rows) = cue_by_sheet.get(cue_path) else {
        return false;
    };
    if existing_rows.len() != new_rows.len() {
        return false;
    }
    new_rows.iter().all(|new_row| {
        existing_rows.iter().any(|existing| {
            !existing.missing
                && !existing.has_error
                && existing.track_key == new_row.track_key
                && existing.path == new_row.path
                && existing.size == new_row.size
                && existing.mtime == new_row.mtime
                && existing.cue_start_ms == new_row.cue_start_ms
                && existing.cue_end_ms == new_row.cue_end_ms
                && existing.title == new_row.title
                && existing.artist == new_row.artist
                && existing.album == new_row.album
                && existing.album_artist == new_row.album_artist
                && existing.genre == new_row.genre
                && existing.year == new_row.year
                && existing.comment == new_row.comment
                && existing.tags.as_ref() == Some(&new_row.tags)
        })
    })
}

pub(crate) fn scan_worker_error(error: JoinError) -> ScanError {
    DatabaseError::io(format!("Scan worker failed: {error}")).into()
}

enum BlockingReadResult {
    Ready(Box<ReadOutcome>),
    NeedsFfprobe {
        candidate: ScanCandidate,
        taglib_message: String,
    },
}

async fn read_single_audio_candidate(
    candidate: ScanCandidate,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<ReadOutcome, ScanError> {
    let step =
        tokio::task::spawn_blocking(move || read_candidate_with_taglib(candidate, taglib.as_ref()))
            .await
            .map_err(scan_worker_error)?;

    let (candidate, taglib_message) = match step {
        BlockingReadResult::Ready(outcome) => return Ok(*outcome),
        BlockingReadResult::NeedsFfprobe {
            candidate,
            taglib_message,
        } => (candidate, taglib_message),
    };

    let ScanCandidate {
        path,
        path_str,
        size,
        mtime,
    } = candidate;
    Ok(match probe_audio_file(&path, None).await {
        Ok(probed) => {
            let mut props = BTreeMap::new();
            for (key, value) in probed.tags {
                props.insert(key, vec![value]);
            }
            let (track_no, track_total) =
                parse_int_pair(&props, "TRACK", &["TRACKTOTAL", "TOTALTRACKS"]);
            let (disc_no, disc_total) =
                parse_int_pair(&props, "DISC", &["DISCTOTAL", "TOTALDISCS"]);
            ReadOutcome {
                row: NewTrack {
                    track_key: format!("file:{path_str}"),
                    path: path_str,
                    cue_path: None,
                    cue_track_no: None,
                    cue_start_ms: None,
                    cue_end_ms: None,
                    size,
                    mtime,
                    container: probed.container,
                    codec: probed.codec,
                    duration_ms: probed.duration_ms,
                    bitrate: probed.bitrate,
                    sample_rate: probed.sample_rate,
                    channels: probed.channels,
                    bit_depth: probed.bit_depth,
                    title: first_tag(&props, "TITLE").map(str::to_owned),
                    artist: first_tag(&props, "ARTIST").map(str::to_owned),
                    album: first_tag(&props, "ALBUM").map(str::to_owned),
                    album_artist: first_tag(&props, "ALBUMARTIST").map(str::to_owned),
                    genre: first_tag(&props, "GENRE").map(str::to_owned),
                    year: parse_year_prop(&props),
                    track_no,
                    track_total,
                    disc_no,
                    disc_total,
                    comment: first_tag(&props, "COMMENT").map(str::to_owned),
                    has_cover: false,
                    cover_hash: None,
                    tags: props,
                    writable: false,
                    scan_error: None,
                },
                failure: None,
            }
        }
        Err(_) => {
            let failure_path = path_str.clone();
            let row = empty_failure_row(path_str, size, mtime, &taglib_message);
            ReadOutcome {
                failure: Some(FileFailure {
                    path: failure_path,
                    code: FileFailureCode::Corrupt,
                    message: taglib_message,
                }),
                row,
            }
        }
    })
}

fn read_candidate_with_taglib(
    candidate: ScanCandidate,
    taglib: &dyn TaglibExecutor,
) -> BlockingReadResult {
    match taglib.read_summary_with_cover_hash(&candidate.path, TaglibPriority::Background) {
        Ok((meta, streamed_hash)) => {
            let (track_no, track_total) = parse_int_pair(
                &meta.properties,
                "TRACKNUMBER",
                &["TRACKTOTAL", "TOTALTRACKS"],
            );
            let (disc_no, disc_total) =
                parse_int_pair(&meta.properties, "DISCNUMBER", &["DISCTOTAL", "TOTALDISCS"]);
            let ScanCandidate {
                path_str,
                size,
                mtime,
                ..
            } = candidate;
            let writable = meta.container != "shorten";
            BlockingReadResult::Ready(Box::new(ReadOutcome {
                row: NewTrack {
                    track_key: format!("file:{path_str}"),
                    path: path_str,
                    cue_path: None,
                    cue_track_no: None,
                    cue_start_ms: None,
                    cue_end_ms: None,
                    size,
                    mtime,
                    container: meta.container,
                    codec: meta.codec,
                    duration_ms: meta.length_ms.max(0),
                    bitrate: positive_i32(meta.bitrate),
                    sample_rate: positive_i32(meta.sample_rate),
                    channels: positive_i32(meta.channels),
                    bit_depth: positive_i32(meta.bits_per_sample),
                    title: first_tag(&meta.properties, "TITLE").map(str::to_owned),
                    artist: joined_tag(&meta.properties, "ARTIST"),
                    album: first_tag(&meta.properties, "ALBUM").map(str::to_owned),
                    album_artist: first_tag(&meta.properties, "ALBUMARTIST").map(str::to_owned),
                    genre: joined_tag(&meta.properties, "GENRE"),
                    year: parse_year_prop(&meta.properties),
                    track_no,
                    track_total,
                    disc_no,
                    disc_total,
                    comment: first_tag(&meta.properties, "COMMENT").map(str::to_owned),
                    has_cover: meta.has_pictures,
                    cover_hash: streamed_hash,
                    tags: meta.properties,
                    writable,
                    scan_error: None,
                },
                failure: None,
            }))
        }
        Err(error) => {
            let taglib_message = error.to_string();
            // A worker crash or timeout makes this file unfit for another probe.
            if candidate.size == 0
                || matches!(
                    error.kind(),
                    TaglibErrorKind::Io
                        | TaglibErrorKind::InvalidInput
                        | TaglibErrorKind::Crashed
                        | TaglibErrorKind::Timeout
                )
            {
                let code = if error.kind() == TaglibErrorKind::Io {
                    FileFailureCode::Io
                } else {
                    FileFailureCode::Corrupt
                };
                let failure_path = candidate.path_str.clone();
                let row = empty_failure_row(
                    candidate.path_str,
                    candidate.size,
                    candidate.mtime,
                    &taglib_message,
                );
                return BlockingReadResult::Ready(Box::new(ReadOutcome {
                    failure: Some(FileFailure {
                        path: failure_path,
                        code,
                        message: taglib_message,
                    }),
                    row,
                }));
            }
            BlockingReadResult::NeedsFfprobe {
                candidate,
                taglib_message,
            }
        }
    }
}

fn empty_failure_row(path_str: String, size: i64, mtime: i64, message: &str) -> NewTrack {
    NewTrack {
        track_key: format!("file:{path_str}"),
        path: path_str,
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size,
        mtime,
        container: "unknown".to_owned(),
        codec: "unknown".to_owned(),
        duration_ms: 0,
        bitrate: None,
        sample_rate: None,
        channels: None,
        bit_depth: None,
        title: None,
        artist: None,
        album: None,
        album_artist: None,
        genre: None,
        year: None,
        track_no: None,
        track_total: None,
        disc_no: None,
        disc_total: None,
        comment: None,
        has_cover: false,
        cover_hash: None,
        tags: BTreeMap::new(),
        writable: false,
        scan_error: Some(message.to_owned()),
    }
}

fn load_existing_snapshot(
    handle: &LibraryDatabase,
    full: bool,
    has_cue_sheets: bool,
    need_all_paths: bool,
) -> Result<ExistingLibrarySnapshot, ScanError> {
    if full && !need_all_paths {
        return Ok(ExistingLibrarySnapshot::default());
    }
    let repo = LibraryRepository::new(handle.clone());
    if full {
        let mut all_paths = Vec::new();
        repo.for_each_track_path(|path, missing| all_paths.push((path, missing)))?;
        return Ok(ExistingLibrarySnapshot {
            all_paths,
            ..ExistingLibrarySnapshot::default()
        });
    }

    if !has_cue_sheets {
        let mut files = HashMap::new();
        let mut all_paths = Vec::new();
        repo.for_each_track_stamp(|stamp| {
            if need_all_paths {
                all_paths.push((stamp.path.clone(), stamp.missing));
            }
            if stamp.is_file {
                files.insert(
                    stamp.path,
                    ExistingTrackSnapshot {
                        size: stamp.size,
                        mtime: stamp.mtime,
                        missing: stamp.missing,
                        has_error: stamp.has_error,
                    },
                );
            }
        })?;
        return Ok(ExistingLibrarySnapshot {
            files,
            all_paths,
            ..ExistingLibrarySnapshot::default()
        });
    }

    let mut files = HashMap::new();
    let mut backing_audio = HashMap::new();
    let mut cue_by_sheet: HashMap<String, Vec<ExistingCueTrackSnapshot>> = HashMap::new();
    let mut all_paths = Vec::new();
    repo.for_each_track_scan_state(|row| {
        let TrackScanState {
            path,
            track_key,
            cue_path,
            cue_start_ms,
            cue_end_ms,
            size,
            mtime,
            container,
            codec,
            duration_ms,
            bitrate,
            sample_rate,
            channels,
            bit_depth,
            title,
            artist,
            album,
            album_artist,
            genre,
            year,
            comment,
            has_cover,
            cover_hash,
            missing,
            has_error,
            cue_tags_json,
        } = row;

        if need_all_paths {
            all_paths.push((path.clone(), missing));
        }

        if track_key.starts_with("file:") {
            if !missing && !has_error && duration_ms > 0 {
                backing_audio
                    .entry(path.clone())
                    .or_insert_with(|| CachedBackingAudio {
                        size,
                        mtime,
                        duration_ms,
                        container: container.clone(),
                        codec: codec.clone(),
                        bitrate,
                        sample_rate,
                        channels,
                        bit_depth,
                        has_cover,
                        cover_hash: cover_hash.clone(),
                    });
            }
            files.insert(
                path,
                ExistingTrackSnapshot {
                    size,
                    mtime,
                    missing,
                    has_error,
                },
            );
        } else if let Some(sheet_path) = cue_path {
            if !missing
                && !has_error
                && let Some(end_ms) = cue_end_ms
                && end_ms > 0
            {
                backing_audio
                    .entry(path.clone())
                    .or_insert_with(|| CachedBackingAudio {
                        size,
                        mtime,
                        duration_ms: end_ms,
                        container: container.clone(),
                        codec: codec.clone(),
                        bitrate,
                        sample_rate,
                        channels,
                        bit_depth,
                        has_cover,
                        cover_hash: cover_hash.clone(),
                    });
                if let Some(entry) = backing_audio.get_mut(&path)
                    && entry.size == size
                    && entry.mtime == mtime
                    && end_ms > entry.duration_ms
                {
                    entry.duration_ms = end_ms;
                }
            }
            let tags = cue_tags_json
                .and_then(|raw| serde_json::from_str::<BTreeMap<String, Vec<String>>>(&raw).ok());
            cue_by_sheet
                .entry(sheet_path)
                .or_default()
                .push(ExistingCueTrackSnapshot {
                    track_key,
                    path,
                    size,
                    mtime,
                    cue_start_ms,
                    cue_end_ms,
                    title,
                    artist,
                    album,
                    album_artist,
                    genre,
                    year,
                    comment,
                    tags,
                    missing,
                    has_error,
                });
        }
    })?;

    Ok(ExistingLibrarySnapshot {
        files,
        backing_audio: Arc::new(backing_audio),
        cue_by_sheet,
        all_paths,
    })
}

fn push_failure(failures: &mut Vec<FileFailure>, failure: FileFailure) {
    if failures.len() < MAX_FAILURE_RECORDS {
        failures.push(failure);
    }
}

fn is_cancelled(options: &ScanOptions) -> bool {
    options
        .cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn emit(options: &ScanOptions, progress: ScanProgress) {
    if let Some(callback) = &options.on_progress {
        callback(progress);
    }
}

fn report_from_walk(walk: &WalkResult, summary: &IngestSummary, marked_missing: i64) -> ScanReport {
    ScanReport {
        total_files: i64::try_from(walk.files.len()).unwrap_or(i64::MAX),
        added: summary.added,
        updated: summary.updated,
        skipped: summary.skipped,
        failed: summary.failed,
        marked_missing,
        cancelled: summary.cancelled,
        failures: summary.failures.clone(),
    }
}

#[cfg(test)]
mod worker_tests {
    use super::*;
    use crate::taglib_exec::tests::FailingTaglib;

    #[test]
    fn worker_failures_never_enter_the_ffprobe_path() {
        for kind in [TaglibErrorKind::Crashed, TaglibErrorKind::Timeout] {
            let result = read_candidate_with_taglib(
                ScanCandidate {
                    path: "usable.wav".into(),
                    path_str: "usable.wav".into(),
                    size: 1234,
                    mtime: 1,
                },
                &FailingTaglib::new(kind),
            );
            let BlockingReadResult::Ready(outcome) = result else {
                panic!("a worker error must bypass ffprobe");
            };
            assert_eq!(outcome.failure.unwrap().code, FileFailureCode::Corrupt);
            assert!(outcome.row.scan_error.unwrap().contains(kind.as_str()));
        }
    }
}
