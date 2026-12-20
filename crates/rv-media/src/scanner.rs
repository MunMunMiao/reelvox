//! Library root scans and explicit imports.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rv_codec::dff::{DffChapterMetadata, open_dff, read_dff_chapters};
use rv_codec::sacd::{SacdAreaMetadata, is_sacd_iso_file, read_sacd_disc_toc};
use rv_codec::{CodecErrorCode, LogicalTrackSource};
use rv_core::{
    FileFailure, FileFailureCode, SacdAreaKind, SacdAreaPreference, ScanReport,
    VirtualSubtrackLocator, is_ecmascript_whitespace,
};
use rv_db::{
    DatabaseError, LibraryDatabase, LibraryRepository, NewTrack, TrackScanState, is_below,
};
use rv_taglib::{TaglibErrorKind, TaglibExecutor, TaglibPriority};
use tokio::sync::mpsc;
use tokio::task::{JoinError, JoinSet};

use crate::cue::{
    CachedBackingAudio, CueError, CueSheet, EmbeddedCueAudioMeta, cue_sheet_to_new_tracks,
    parse_cue_sheet_with_cache, parse_embedded_cue_sheet, read_flac_binary_cuesheet,
    synthesize_cue_text_from_flac_block5,
};
use crate::probe::probe_audio_file;
#[cfg(test)]
pub(crate) use crate::scan_writer::ScanProbe;
use crate::scan_writer::{FLUSH_INTERVAL, RowWriter, WriterState};
use crate::support::{
    absolute_path, canonicalize, file_stem_name, first_tag, joined_tag, now_iso, ordinary_path,
    parse_int_pair, parse_year_prop, path_to_string, positive_i32, read_disc_folder_artwork,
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
    pub sacd_area_preference: SacdAreaPreference,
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
            .field("sacd_area_preference", &self.sacd_area_preference)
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

struct ExistingVirtualTrackSnapshot {
    track_key: String,
    size: i64,
    mtime: i64,
    missing: bool,
    has_error: bool,
}

#[derive(Default)]
struct ExistingLibrarySnapshot {
    files: HashMap<String, ExistingTrackSnapshot>,
    backing_audio: Arc<HashMap<String, CachedBackingAudio>>,
    cue_by_sheet: HashMap<String, Vec<ExistingCueTrackSnapshot>>,
    embedded_cue_by_path: HashMap<String, Vec<ExistingCueTrackSnapshot>>,
    virtual_by_path: HashMap<String, Vec<ExistingVirtualTrackSnapshot>>,
    all_paths: Vec<(String, bool)>,
}

struct ScanCandidate {
    path: PathBuf,
    path_str: String,
    size: i64,
    mtime: i64,
    full_scan: bool,
    had_standalone_row: bool,
    existing_embedded_keys: Vec<String>,
    existing_virtual_keys: Vec<String>,
    sacd_area_preference: SacdAreaPreference,
    is_root_scan: bool,
}

struct ReadOutcome {
    rows: Vec<NewTrack>,
    failure: Option<FileFailure>,
    stale_track_keys: Vec<String>,
    stale_embedded_cue_path: Option<String>,
    silently_skipped: bool,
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
    silently_skipped: i64,
    processed: i64,
    stale_track_keys: Vec<String>,
    stale_embedded_cue_paths: Vec<String>,
}

/// The producer side's result; `added`/`updated` come from the writer.
struct Produced {
    skipped: i64,
    failed: i64,
    cancelled: bool,
    seen_paths: HashSet<String>,
    failures: Vec<FileFailure>,
    existing_paths: Vec<(String, bool)>,
    stale_track_keys: Vec<String>,
    stale_embedded_cue_paths: Vec<String>,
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
    if !produced.stale_track_keys.is_empty() || !produced.stale_embedded_cue_paths.is_empty() {
        let handle = handle.clone();
        let stale_keys = produced.stale_track_keys;
        let stale_embedded_paths = produced.stale_embedded_cue_paths;
        off_thread(move || {
            let repo = LibraryRepository::new(handle);
            if !stale_keys.is_empty() {
                repo.remove_tracks_by_keys(&stale_keys)?;
            }
            for path in stale_embedded_paths {
                repo.remove_embedded_cue_tracks_for_path(&path)?;
            }
            Ok(())
        })
        .await?;
    }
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
            stale_track_keys: Vec::new(),
            stale_embedded_cue_paths: Vec::new(),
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
    let has_virtual_candidates = walk.files.iter().any(|candidate| {
        !candidate.is_cue && (is_iso_path(&candidate.path) || is_dff_path(&candidate.path))
    });
    let full = options.full;
    let snapshot = {
        let handle = handle.clone();
        off_thread(move || {
            load_existing_snapshot(
                &handle,
                full,
                has_cue_sheets,
                has_virtual_candidates,
                need_vanished_paths,
            )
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

    let mut initial_stale_embedded_paths = Vec::new();
    for suppressed_path in &cue_suppressed {
        if snapshot
            .embedded_cue_by_path
            .contains_key(suppressed_path.as_str())
        {
            initial_stale_embedded_paths.push(suppressed_path.clone());
        }
    }

    let mut standalone_count = 0_usize;
    let mut skipped_paths = 0_usize;
    let mut to_read = Vec::new();
    let check_existing = !options.full && !snapshot.files.is_empty();
    let check_existing_embedded =
        !options.full && options.worklist_id.is_none() && !snapshot.embedded_cue_by_path.is_empty();
    let check_existing_virtual =
        !options.full && options.worklist_id.is_none() && !snapshot.virtual_by_path.is_empty();
    for candidate in walk.files.iter().filter(|candidate| !candidate.is_cue) {
        let candidate_path = path_cow(&candidate.path);
        if !cue_suppressed.is_empty() && cue_suppressed.contains(candidate_path.as_ref()) {
            continue;
        }
        standalone_count += 1;
        let is_iso = is_iso_path(&candidate.path);
        let is_dff = is_dff_path(&candidate.path);
        let existing_file_unchanged = !is_iso
            && check_existing
            && snapshot
                .files
                .get(candidate_path.as_ref())
                .is_some_and(|row| {
                    !row.missing
                        && !row.has_error
                        && row.size == candidate.size
                        && row.mtime == candidate.mtime
                });
        let existing_embedded_unchanged = check_existing_embedded
            && snapshot
                .embedded_cue_by_path
                .get(candidate_path.as_ref())
                .is_some_and(|rows| {
                    !rows.is_empty()
                        && rows.iter().all(|row| {
                            !row.missing
                                && !row.has_error
                                && row.size == candidate.size
                                && row.mtime == candidate.mtime
                        })
                });
        let existing_virtual_unchanged = (is_iso || is_dff)
            && check_existing_virtual
            && snapshot
                .virtual_by_path
                .get(candidate_path.as_ref())
                .is_some_and(|rows| {
                    !rows.is_empty()
                        && rows.iter().all(|row| {
                            !row.missing
                                && !row.has_error
                                && row.size == candidate.size
                                && row.mtime == candidate.mtime
                        })
                        && (!is_iso
                            || sacd_rows_match_preference(rows, options.sacd_area_preference))
                });
        if existing_file_unchanged || existing_embedded_unchanged || existing_virtual_unchanged {
            skipped_paths += 1;
            if track_vanished {
                seen_paths.insert(candidate_path.into_owned());
            }
        } else {
            let path_str = candidate_path.into_owned();
            if track_vanished {
                seen_paths.insert(path_str.clone());
            }
            let had_standalone_row = snapshot.files.contains_key(&path_str);
            let existing_embedded_keys = snapshot
                .embedded_cue_by_path
                .get(&path_str)
                .map(|rows| rows.iter().map(|r| r.track_key.clone()).collect())
                .unwrap_or_default();
            let existing_virtual_keys = snapshot
                .virtual_by_path
                .get(&path_str)
                .map(|rows| rows.iter().map(|r| r.track_key.clone()).collect())
                .unwrap_or_default();
            to_read.push(ScanCandidate {
                path: candidate.path.clone(),
                path_str,
                size: candidate.size,
                mtime: candidate.mtime,
                full_scan: options.full,
                had_standalone_row,
                existing_embedded_keys,
                existing_virtual_keys,
                sacd_area_preference: options.sacd_area_preference,
                is_root_scan: need_vanished_paths,
            });
        }
    }

    let total_count = i64::try_from(standalone_count + cue_candidates.len()).unwrap_or(i64::MAX);
    let skipped_count = i64::try_from(skipped_paths + skipped_cue_sheets).unwrap_or(i64::MAX);
    let tally = Arc::new(Mutex::new(ReadTally {
        failures,
        read_failed: 0,
        silently_skipped: 0,
        processed: skipped_count,
        stale_track_keys: Vec::new(),
        stale_embedded_cue_paths: initial_stale_embedded_paths,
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
            if !outcome.rows.is_empty() {
                send_rows(&rows_tx, &state, outcome.rows).await?;
            }
            let mut guard = tally.lock().expect("scan tally");
            if outcome.silently_skipped {
                guard.silently_skipped += 1;
            }
            if let Some(failure) = outcome.failure {
                guard.read_failed += 1;
                push_failure(&mut guard.failures, failure);
            }
            guard.stale_track_keys.extend(outcome.stale_track_keys);
            if let Some(stale_path) = outcome.stale_embedded_cue_path {
                guard.stale_embedded_cue_paths.push(stale_path);
            }
            guard.processed += 1;
            if let Some(tx) = progress_tx {
                let event = ScanProgress {
                    processed: guard.processed,
                    total: total_count,
                    added: state.added(),
                    updated: state.updated(),
                    skipped: skipped_count + guard.silently_skipped,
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
        silently_skipped,
        stale_track_keys,
        stale_embedded_cue_paths,
        ..
    } = Arc::into_inner(tally)
        .expect("all scan workers joined")
        .into_inner()
        .expect("scan tally");
    let walk_failure_count =
        i64::try_from(walk.file_failures.len() + walk.other_failures.len()).unwrap_or(i64::MAX);
    Ok(Produced {
        skipped: skipped_count + silently_skipped,
        failed: walk_failure_count + cue_failed_count + read_failed,
        cancelled: false,
        seen_paths,
        failures,
        existing_paths: snapshot.all_paths,
        stale_track_keys,
        stale_embedded_cue_paths,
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
        existing_embedded_keys,
        ..
    } = candidate;
    let stale_embedded_cue_path = (!existing_embedded_keys.is_empty()).then(|| path_str.clone());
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
                rows: vec![NewTrack {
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
                }],
                failure: None,
                stale_track_keys: Vec::new(),
                stale_embedded_cue_path,
                silently_skipped: false,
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
                rows: vec![row],
                stale_track_keys: Vec::new(),
                stale_embedded_cue_path,
                silently_skipped: false,
            }
        }
    })
}

fn is_iso_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("iso"))
}

fn is_dff_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("dff"))
}

fn sacd_rows_match_preference(
    rows: &[ExistingVirtualTrackSnapshot],
    preference: SacdAreaPreference,
) -> bool {
    let mut has_stereo = false;
    let mut has_multi = false;
    for row in rows {
        match VirtualSubtrackLocator::from_track_key(&row.track_key) {
            Some((
                _,
                VirtualSubtrackLocator::Sacd {
                    area: SacdAreaKind::Stereo,
                    ..
                },
            )) => has_stereo = true,
            Some((
                _,
                VirtualSubtrackLocator::Sacd {
                    area: SacdAreaKind::Multichannel,
                    ..
                },
            )) => has_multi = true,
            _ => return false,
        }
    }
    match preference {
        SacdAreaPreference::PreferStereo => has_stereo && !has_multi,
        SacdAreaPreference::PreferMultichannel => has_multi && !has_stereo,
        SacdAreaPreference::ImportBoth => has_stereo && has_multi,
    }
}

fn select_sacd_areas(
    areas: &[SacdAreaMetadata],
    preference: SacdAreaPreference,
) -> Vec<&SacdAreaMetadata> {
    let stereo = areas
        .iter()
        .find(|area| area.area == SacdAreaKind::Stereo && !area.tracks.is_empty());
    let multi = areas
        .iter()
        .find(|area| area.area == SacdAreaKind::Multichannel && !area.tracks.is_empty());
    match preference {
        SacdAreaPreference::PreferStereo => {
            if let Some(area) = stereo {
                vec![area]
            } else if let Some(area) = multi {
                vec![area]
            } else {
                Vec::new()
            }
        }
        SacdAreaPreference::PreferMultichannel => {
            if let Some(area) = multi {
                vec![area]
            } else if let Some(area) = stereo {
                vec![area]
            } else {
                Vec::new()
            }
        }
        SacdAreaPreference::ImportBoth => {
            let mut selected = Vec::new();
            if let Some(area) = stereo {
                selected.push(area);
            }
            if let Some(area) = multi {
                selected.push(area);
            }
            selected
        }
    }
}

fn read_sacd_iso_candidate(candidate: ScanCandidate) -> BlockingReadResult {
    if !is_sacd_iso_file(&candidate.path) {
        if candidate.is_root_scan {
            return BlockingReadResult::Ready(Box::new(ReadOutcome {
                rows: Vec::new(),
                failure: None,
                stale_track_keys: Vec::new(),
                stale_embedded_cue_path: None,
                silently_skipped: true,
            }));
        }
        return BlockingReadResult::Ready(Box::new(ReadOutcome {
            rows: Vec::new(),
            failure: Some(FileFailure {
                path: candidate.path_str,
                code: FileFailureCode::Unsupported,
                message: "ISO image is not a valid Scarlet Book SACD disc".to_owned(),
            }),
            stale_track_keys: Vec::new(),
            stale_embedded_cue_path: None,
            silently_skipped: false,
        }));
    }

    let disc = match read_sacd_disc_toc(&candidate.path) {
        Ok(disc) => disc,
        Err(error) => {
            let code = if error.code == CodecErrorCode::Io {
                FileFailureCode::Io
            } else {
                FileFailureCode::Corrupt
            };
            let msg = error.to_string();
            let failure_path = candidate.path_str.clone();
            let row = empty_failure_row(candidate.path_str, candidate.size, candidate.mtime, &msg);
            return BlockingReadResult::Ready(Box::new(ReadOutcome {
                failure: Some(FileFailure {
                    path: failure_path,
                    code,
                    message: msg,
                }),
                rows: vec![row],
                stale_track_keys: Vec::new(),
                stale_embedded_cue_path: None,
                silently_skipped: false,
            }));
        }
    };

    let selected_areas = select_sacd_areas(&disc.areas, candidate.sacd_area_preference);
    if selected_areas.is_empty() {
        let msg = "SACD ISO contains no audio tracks".to_owned();
        let failure_path = candidate.path_str.clone();
        let row = empty_failure_row(candidate.path_str, candidate.size, candidate.mtime, &msg);
        return BlockingReadResult::Ready(Box::new(ReadOutcome {
            failure: Some(FileFailure {
                path: failure_path,
                code: FileFailureCode::Corrupt,
                message: msg,
            }),
            rows: vec![row],
            stale_track_keys: Vec::new(),
            stale_embedded_cue_path: None,
            silently_skipped: false,
        }));
    }

    let cover_hash =
        read_disc_folder_artwork(&candidate.path).map(|(bytes, _mime)| rv_db::cover_hash(&bytes));
    let has_cover = cover_hash.is_some();
    let base_album = disc.album_title.as_deref().or(disc.disc_title.as_deref());
    let disc_artist = disc.album_artist.as_deref().or(disc.disc_artist.as_deref());
    let append_mc_label = candidate.sacd_area_preference == SacdAreaPreference::ImportBoth
        && selected_areas.len() > 1;
    let fallback_stem = file_stem_name(&candidate.path);

    let mut rows = Vec::new();
    for area in selected_areas {
        let area_album = if append_mc_label && area.area == SacdAreaKind::Multichannel {
            let label = if area.channels == 6 {
                " [5.1]".to_owned()
            } else {
                format!(" [{}ch]", area.channels)
            };
            Some(match base_album {
                Some(album) => format!("{album}{label}"),
                None => format!("{fallback_stem}{label}"),
            })
        } else {
            base_album.map(str::to_owned)
        };
        let codec = if area.is_dst { "dst" } else { "dsd" };
        let track_total = i64::try_from(area.tracks.len()).ok();
        let bitrate = i64::try_from(
            u64::from(area.sample_rate).saturating_mul(u64::from(area.channels)) / 1000,
        )
        .ok()
        .filter(|rate| *rate > 0);

        for track in &area.tracks {
            let locator = VirtualSubtrackLocator::Sacd {
                area: area.area,
                track_no: track.track_no,
            };
            let track_key = locator.format_track_key(&candidate.path_str);
            let artist = track
                .performer
                .clone()
                .or_else(|| disc_artist.map(str::to_owned));
            let genre = track.genre.clone().or_else(|| disc.genre.clone());
            let mut tags = BTreeMap::new();
            if let Some(title) = &track.title {
                tags.insert("TITLE".to_owned(), vec![title.clone()]);
            }
            if let Some(artist_val) = &artist {
                tags.insert("ARTIST".to_owned(), vec![artist_val.clone()]);
            }
            if let Some(album_val) = &area_album {
                tags.insert("ALBUM".to_owned(), vec![album_val.clone()]);
            }
            if let Some(album_artist_val) = disc_artist {
                tags.insert("ALBUMARTIST".to_owned(), vec![album_artist_val.to_owned()]);
            }
            if let Some(genre_val) = &genre {
                tags.insert("GENRE".to_owned(), vec![genre_val.clone()]);
            }
            if let Some(year) = disc.year {
                tags.insert("DATE".to_owned(), vec![year.to_string()]);
            }
            tags.insert("TRACKNUMBER".to_owned(), vec![track.track_no.to_string()]);
            if let Some(total) = track_total {
                tags.insert("TRACKTOTAL".to_owned(), vec![total.to_string()]);
            }
            if let Some(disc_no) = disc.disc_number {
                tags.insert("DISCNUMBER".to_owned(), vec![disc_no.to_string()]);
            }
            if let Some(disc_total) = disc.total_discs {
                tags.insert("DISCTOTAL".to_owned(), vec![disc_total.to_string()]);
            }
            if let Some(isrc) = &track.isrc {
                tags.insert("ISRC".to_owned(), vec![isrc.clone()]);
            }
            if let Some(composer) = &track.composer {
                tags.insert("COMPOSER".to_owned(), vec![composer.clone()]);
            }
            if let Some(publisher) = &disc.publisher {
                tags.insert("PUBLISHER".to_owned(), vec![publisher.clone()]);
            }

            rows.push(NewTrack {
                track_key,
                path: candidate.path_str.clone(),
                cue_path: None,
                cue_track_no: None,
                cue_start_ms: None,
                cue_end_ms: None,
                size: candidate.size,
                mtime: candidate.mtime,
                container: "sacd-iso".to_owned(),
                codec: codec.to_owned(),
                duration_ms: track.duration_ms.max(0),
                bitrate,
                sample_rate: Some(i64::from(area.sample_rate)),
                channels: Some(i64::from(area.channels)),
                bit_depth: Some(1),
                title: track.title.clone(),
                artist,
                album: area_album.clone(),
                album_artist: disc_artist.map(str::to_owned),
                genre,
                year: disc.year.map(i64::from),
                track_no: Some(i64::from(track.track_no)),
                track_total,
                disc_no: disc.disc_number.map(i64::from),
                disc_total: disc.total_discs.map(i64::from),
                comment: None,
                has_cover,
                cover_hash: cover_hash.clone(),
                tags,
                writable: false,
                scan_error: None,
            });
        }
    }

    let new_keys: HashSet<&str> = rows.iter().map(|row| row.track_key.as_str()).collect();
    let mut stale_track_keys = Vec::new();
    if candidate.had_standalone_row {
        stale_track_keys.push(format!("file:{}", candidate.path_str));
    }
    for old_key in &candidate.existing_virtual_keys {
        if !new_keys.contains(old_key.as_str()) {
            stale_track_keys.push(old_key.clone());
        }
    }

    BlockingReadResult::Ready(Box::new(ReadOutcome {
        rows,
        failure: None,
        stale_track_keys,
        stale_embedded_cue_path: None,
        silently_skipped: false,
    }))
}

struct DffChapterContext<'a> {
    codec: &'a str,
    sample_rate: Option<i64>,
    channels: Option<i64>,
    bitrate: Option<i64>,
    has_cover: bool,
    cover_hash: Option<String>,
}

fn build_dff_chapter_rows(
    candidate: &ScanCandidate,
    chapters: &[DffChapterMetadata],
    base_props: &BTreeMap<String, Vec<String>>,
    ctx: DffChapterContext<'_>,
) -> ReadOutcome {
    let track_total = i64::try_from(chapters.len()).ok();
    let base_artist = joined_tag(base_props, "ARTIST");
    let base_album = first_tag(base_props, "ALBUM").map(str::to_owned);
    let base_album_artist = first_tag(base_props, "ALBUMARTIST").map(str::to_owned);
    let base_genre = joined_tag(base_props, "GENRE");
    let base_year = parse_year_prop(base_props);
    let (disc_no, disc_total) =
        parse_int_pair(base_props, "DISCNUMBER", &["DISCTOTAL", "TOTALDISCS"]);
    let base_comment = first_tag(base_props, "COMMENT").map(str::to_owned);

    let mut rows = Vec::with_capacity(chapters.len());
    for chapter in chapters {
        let track_key = VirtualSubtrackLocator::DffTrack {
            track_no: chapter.track_no,
        }
        .format_track_key(&candidate.path_str);
        let mut tags = base_props.clone();
        let title = chapter
            .title
            .clone()
            .or_else(|| first_tag(base_props, "TITLE").map(str::to_owned));
        if let Some(title_val) = &title {
            tags.insert("TITLE".to_owned(), vec![title_val.clone()]);
        }
        tags.insert("TRACKNUMBER".to_owned(), vec![chapter.track_no.to_string()]);
        if let Some(total) = track_total {
            tags.insert("TRACKTOTAL".to_owned(), vec![total.to_string()]);
        }

        rows.push(NewTrack {
            track_key,
            path: candidate.path_str.clone(),
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size: candidate.size,
            mtime: candidate.mtime,
            container: "dsdiff".to_owned(),
            codec: ctx.codec.to_owned(),
            duration_ms: chapter.duration_ms.max(0),
            bitrate: ctx.bitrate,
            sample_rate: ctx.sample_rate,
            channels: ctx.channels,
            bit_depth: Some(1),
            title,
            artist: base_artist.clone(),
            album: base_album.clone(),
            album_artist: base_album_artist.clone(),
            genre: base_genre.clone(),
            year: base_year,
            track_no: Some(i64::from(chapter.track_no)),
            track_total,
            disc_no,
            disc_total,
            comment: base_comment.clone(),
            has_cover: ctx.has_cover,
            cover_hash: ctx.cover_hash.clone(),
            tags,
            writable: false,
            scan_error: None,
        });
    }

    let new_keys: HashSet<&str> = rows.iter().map(|row| row.track_key.as_str()).collect();
    let mut stale_track_keys = Vec::new();
    if candidate.had_standalone_row || candidate.full_scan {
        stale_track_keys.push(format!("file:{}", candidate.path_str));
    }
    for old_key in &candidate.existing_virtual_keys {
        if !new_keys.contains(old_key.as_str()) {
            stale_track_keys.push(old_key.clone());
        }
    }

    ReadOutcome {
        rows,
        failure: None,
        stale_track_keys,
        stale_embedded_cue_path: (!candidate.existing_embedded_keys.is_empty())
            .then(|| candidate.path_str.clone()),
        silently_skipped: false,
    }
}

fn read_dff_without_taglib(candidate: &ScanCandidate) -> Option<ReadOutcome> {
    let chapters = read_dff_chapters(&candidate.path).ok()?;
    let decoder = open_dff(&LogicalTrackSource::from_path(&candidate.path)).ok()?;
    let spec = decoder.spec().clone();
    let total_frames = decoder.total_frames().unwrap_or(0);
    let duration_ms = if spec.sample_rate > 0 {
        i64::try_from(
            (u128::from(total_frames) * 1000 + u128::from(spec.sample_rate) / 2)
                / u128::from(spec.sample_rate),
        )
        .unwrap_or(i64::MAX)
    } else {
        0
    };
    let cover_hash =
        read_disc_folder_artwork(&candidate.path).map(|(bytes, _mime)| rv_db::cover_hash(&bytes));
    let has_cover = cover_hash.is_some();
    let bitrate =
        i64::try_from(u64::from(spec.sample_rate).saturating_mul(u64::from(spec.channels)) / 1000)
            .ok()
            .filter(|rate| *rate > 0);
    let sample_rate = Some(i64::from(spec.sample_rate));
    let channels = Some(i64::from(spec.channels));

    if !chapters.is_empty() {
        return Some(build_dff_chapter_rows(
            candidate,
            &chapters,
            &BTreeMap::new(),
            DffChapterContext {
                codec: "dsd",
                sample_rate,
                channels,
                bitrate,
                has_cover,
                cover_hash,
            },
        ));
    }

    Some(ReadOutcome {
        rows: vec![NewTrack {
            track_key: format!("file:{}", candidate.path_str),
            path: candidate.path_str.clone(),
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size: candidate.size,
            mtime: candidate.mtime,
            container: "dsdiff".to_owned(),
            codec: "dsd".to_owned(),
            duration_ms,
            bitrate,
            sample_rate,
            channels,
            bit_depth: Some(1),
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
            has_cover,
            cover_hash,
            tags: BTreeMap::new(),
            writable: false,
            scan_error: None,
        }],
        failure: None,
        stale_track_keys: candidate.existing_virtual_keys.clone(),
        stale_embedded_cue_path: (!candidate.existing_embedded_keys.is_empty())
            .then(|| candidate.path_str.clone()),
        silently_skipped: false,
    })
}

fn find_embedded_cuesheet_text(properties: &BTreeMap<String, Vec<String>>) -> Option<String> {
    properties
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("CUESHEET"))
        .and_then(|(_, values)| {
            values
                .iter()
                .find(|value| !value.trim_matches(is_ecmascript_whitespace).is_empty())
        })
        .cloned()
}

fn is_flac_file(path: &Path, container: &str) -> bool {
    container.eq_ignore_ascii_case("flac")
        || path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("flac"))
}

fn read_candidate_with_taglib(
    candidate: ScanCandidate,
    taglib: &dyn TaglibExecutor,
) -> BlockingReadResult {
    if is_iso_path(&candidate.path) {
        return read_sacd_iso_candidate(candidate);
    }

    match taglib.read_summary_with_cover_hash(&candidate.path, TaglibPriority::Background) {
        Ok((meta, streamed_hash)) => {
            if is_dff_path(&candidate.path) || meta.container == "dsdiff" {
                let (has_cover, cover_hash) = if meta.has_pictures {
                    (true, streamed_hash)
                } else if let Some((bytes, _mime)) = read_disc_folder_artwork(&candidate.path) {
                    (true, Some(rv_db::cover_hash(&bytes)))
                } else {
                    (false, None)
                };

                if let Ok(chapters) = read_dff_chapters(&candidate.path)
                    && !chapters.is_empty()
                {
                    return BlockingReadResult::Ready(Box::new(build_dff_chapter_rows(
                        &candidate,
                        &chapters,
                        &meta.properties,
                        DffChapterContext {
                            codec: &meta.codec,
                            sample_rate: positive_i32(meta.sample_rate),
                            channels: positive_i32(meta.channels),
                            bitrate: positive_i32(meta.bitrate),
                            has_cover,
                            cover_hash,
                        },
                    )));
                }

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
                    existing_embedded_keys,
                    existing_virtual_keys,
                    ..
                } = candidate;
                let stale_embedded_cue_path =
                    (!existing_embedded_keys.is_empty()).then(|| path_str.clone());
                return BlockingReadResult::Ready(Box::new(ReadOutcome {
                    rows: vec![NewTrack {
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
                        bit_depth: positive_i32(meta.bits_per_sample).or(Some(1)),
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
                        has_cover,
                        cover_hash,
                        tags: meta.properties,
                        writable: false,
                        scan_error: None,
                    }],
                    failure: None,
                    stale_track_keys: existing_virtual_keys,
                    stale_embedded_cue_path,
                    silently_skipped: false,
                }));
            }

            let embedded_cue_text = find_embedded_cuesheet_text(&meta.properties).or_else(|| {
                if !is_flac_file(&candidate.path, &meta.container) {
                    return None;
                }
                match read_flac_binary_cuesheet(&candidate.path) {
                    Ok(Some(block)) => {
                        let file_name = candidate
                            .path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("audio.flac");
                        let sample_rate = u32::try_from(meta.sample_rate).unwrap_or(44_100);
                        Some(synthesize_cue_text_from_flac_block5(
                            file_name,
                            sample_rate,
                            &block,
                        ))
                    }
                    Ok(None) => None,
                    Err(error) => {
                        tracing::warn!(
                            path = %candidate.path_str,
                            error = %error,
                            "Failed to read FLAC Block 5 CUESHEET; falling back to standalone track"
                        );
                        None
                    }
                }
            });

            if let Some(cue_text) = embedded_cue_text {
                let audio_meta = EmbeddedCueAudioMeta {
                    duration_ms: meta.length_ms.max(0),
                    container: meta.container.clone(),
                    codec: meta.codec.clone(),
                    bitrate: positive_i32(meta.bitrate),
                    sample_rate: positive_i32(meta.sample_rate),
                    channels: positive_i32(meta.channels),
                    bit_depth: positive_i32(meta.bits_per_sample),
                    has_cover: meta.has_pictures,
                    cover_hash: streamed_hash.clone(),
                };
                match parse_embedded_cue_sheet(
                    &candidate.path,
                    candidate.size,
                    candidate.mtime,
                    &audio_meta,
                    &cue_text,
                ) {
                    Ok(sheet) if !sheet.tracks.is_empty() => {
                        let writable =
                            !matches!(meta.container.as_str(), "shorten" | "dsdiff" | "sacd-iso");
                        let mut rows = cue_sheet_to_new_tracks(&sheet);
                        for row in &mut rows {
                            row.writable = writable;
                        }
                        let new_keys: HashSet<&str> =
                            rows.iter().map(|row| row.track_key.as_str()).collect();
                        let mut stale_track_keys = Vec::new();
                        if candidate.had_standalone_row || candidate.full_scan {
                            stale_track_keys.push(format!("file:{}", candidate.path_str));
                        }
                        for old_key in &candidate.existing_embedded_keys {
                            if !new_keys.contains(old_key.as_str()) {
                                stale_track_keys.push(old_key.clone());
                            }
                        }
                        return BlockingReadResult::Ready(Box::new(ReadOutcome {
                            rows,
                            failure: None,
                            stale_track_keys,
                            stale_embedded_cue_path: None,
                            silently_skipped: false,
                        }));
                    }
                    Ok(_) => {
                        tracing::warn!(
                            path = %candidate.path_str,
                            "Embedded CUESHEET produced zero tracks; falling back to standalone track"
                        );
                    }
                    Err(error) => {
                        tracing::warn!(
                            path = %candidate.path_str,
                            error = %error,
                            "Malformed embedded CUESHEET; falling back to standalone track"
                        );
                    }
                }
            }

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
                existing_embedded_keys,
                ..
            } = candidate;
            let writable = !matches!(meta.container.as_str(), "shorten" | "dsdiff" | "sacd-iso");
            let stale_embedded_cue_path =
                (!existing_embedded_keys.is_empty()).then(|| path_str.clone());
            BlockingReadResult::Ready(Box::new(ReadOutcome {
                rows: vec![NewTrack {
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
                }],
                failure: None,
                stale_track_keys: Vec::new(),
                stale_embedded_cue_path,
                silently_skipped: false,
            }))
        }
        Err(error) => {
            if is_dff_path(&candidate.path)
                && !matches!(
                    error.kind(),
                    TaglibErrorKind::Io | TaglibErrorKind::Crashed | TaglibErrorKind::Timeout
                )
                && let Some(outcome) = read_dff_without_taglib(&candidate)
            {
                return BlockingReadResult::Ready(Box::new(outcome));
            }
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
                let stale_embedded_cue_path =
                    (!candidate.existing_embedded_keys.is_empty()).then(|| failure_path.clone());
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
                    rows: vec![row],
                    stale_track_keys: Vec::new(),
                    stale_embedded_cue_path,
                    silently_skipped: false,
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
    has_virtual_candidates: bool,
    need_all_paths: bool,
) -> Result<ExistingLibrarySnapshot, ScanError> {
    let repo = LibraryRepository::new(handle.clone());
    if full && !has_virtual_candidates {
        let has_existing_cue = repo.has_cue_tracks()?;
        if !need_all_paths && !has_existing_cue {
            return Ok(ExistingLibrarySnapshot::default());
        }
        if !has_existing_cue {
            let mut all_paths = Vec::new();
            repo.for_each_track_path(|path, missing| all_paths.push((path, missing)))?;
            return Ok(ExistingLibrarySnapshot {
                all_paths,
                ..ExistingLibrarySnapshot::default()
            });
        }
    } else if !full && !has_cue_sheets && !has_virtual_candidates && !repo.has_cue_tracks()? {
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
    let mut embedded_cue_by_path: HashMap<String, Vec<ExistingCueTrackSnapshot>> = HashMap::new();
    let mut virtual_by_path: HashMap<String, Vec<ExistingVirtualTrackSnapshot>> = HashMap::new();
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
            let is_embedded = sheet_path == path;
            let snapshot_row = ExistingCueTrackSnapshot {
                track_key,
                path: path.clone(),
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
            };
            if is_embedded {
                embedded_cue_by_path
                    .entry(path)
                    .or_default()
                    .push(snapshot_row);
            } else {
                cue_by_sheet
                    .entry(sheet_path)
                    .or_default()
                    .push(snapshot_row);
            }
        } else if track_key.starts_with("sacd:") || track_key.starts_with("dff:") {
            virtual_by_path
                .entry(path)
                .or_default()
                .push(ExistingVirtualTrackSnapshot {
                    track_key,
                    size,
                    mtime,
                    missing,
                    has_error,
                });
        }
    })?;

    Ok(ExistingLibrarySnapshot {
        files,
        backing_audio: Arc::new(backing_audio),
        cue_by_sheet,
        embedded_cue_by_path,
        virtual_by_path,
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
                    full_scan: false,
                    had_standalone_row: false,
                    existing_embedded_keys: Vec::new(),
                    existing_virtual_keys: Vec::new(),
                    sacd_area_preference: SacdAreaPreference::default(),
                    is_root_scan: true,
                },
                &FailingTaglib::new(kind),
            );
            let BlockingReadResult::Ready(outcome) = result else {
                panic!("a worker error must bypass ffprobe");
            };
            assert_eq!(outcome.failure.unwrap().code, FileFailureCode::Corrupt);
            assert!(
                outcome.rows[0]
                    .scan_error
                    .as_deref()
                    .unwrap()
                    .contains(kind.as_str())
            );
        }
    }
}
