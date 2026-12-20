//! Live `WatchedFolder` directory watcher (`notify` + periodic incremental reconciliation fallback).
//!
//! Monitors every `WorklistMode::WatchedFolder` worklist's root directory recursively, coalesces
//! filesystem event bursts, runs incremental library scans (`scan_library_root`), and synchronizes
//! worklist membership via [`LibraryRepository::sync_watched_folder_membership`]. A periodic
//! reconciliation timer guarantees convergence on SMB/NFS network shares or missed OS notifications.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use rv_core::{SacdAreaPreference, ScanReport, WorklistMode, WorklistSummary};
use rv_db::{LibraryDatabase, LibraryRepository};

use crate::scanner::{ScanError, ScanOptions, scan_library_root};
use crate::support::{absolute_path, canonicalize, ordinary_path, path_to_string};
use crate::walk::is_supported_audio_filename;

/// Default debounce window for coalescing filesystem write/copy bursts (`350 ms`).
pub const DEFAULT_WATCH_DEBOUNCE: Duration = Duration::from_millis(350);

/// Default periodic incremental reconciliation fallback interval (`30 s`) for network shares and
/// missed kernel watcher events.
pub const DEFAULT_WATCH_RECONCILE_INTERVAL: Duration = Duration::from_secs(30);

/// Upper bound on debounce deferral during continuous multi-file copies (`2 s`).
const MAX_DEBOUNCE_DEFERRAL: Duration = Duration::from_secs(2);

/// Result emitted after reconciling one `WorklistMode::WatchedFolder` worklist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedFolderSyncEvent {
    pub worklist_id: i64,
    pub watched_root_path: String,
    pub scan_report: ScanReport,
    pub worklist: WorklistSummary,
}

/// Configuration for [`WatchedFolderWatcher`].
#[derive(Clone)]
pub struct WatchedFolderConfig {
    /// Quiet period after a filesystem notification before running incremental reconciliation.
    pub debounce_window: Duration,
    /// Periodic fallback reconciliation interval (`Duration::ZERO` disables periodic polling).
    pub reconcile_interval: Duration,
    /// SACD `.iso` area import preference applied when scanning new/updated ISO images.
    pub sacd_area_preference: SacdAreaPreference,
    /// Optional callback invoked after each watched-folder worklist sync completes.
    pub on_synced: Option<Arc<dyn Fn(WatchedFolderSyncEvent) + Send + Sync>>,
}

impl Default for WatchedFolderConfig {
    fn default() -> Self {
        Self {
            debounce_window: DEFAULT_WATCH_DEBOUNCE,
            reconcile_interval: DEFAULT_WATCH_RECONCILE_INTERVAL,
            sacd_area_preference: SacdAreaPreference::default(),
            on_synced: None,
        }
    }
}

impl std::fmt::Debug for WatchedFolderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchedFolderConfig")
            .field("debounce_window", &self.debounce_window)
            .field("reconcile_interval", &self.reconcile_interval)
            .field("sacd_area_preference", &self.sacd_area_preference)
            .field("has_on_synced", &self.on_synced.is_some())
            .finish()
    }
}

fn resolve_canonical_root(raw_root: &str) -> PathBuf {
    let abs = absolute_path(Path::new(raw_root));
    canonicalize(&abs).unwrap_or_else(|_| ordinary_path(abs))
}

fn is_transient_hidden_filename(name: &OsStr) -> bool {
    let text = name.to_string_lossy();
    text.starts_with('.')
        || text.contains(".rv-tmp-")
        || text.ends_with(".rv-reserve")
        || text.starts_with("~$")
}

fn is_disc_artwork_filename(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    matches!(
        name.to_ascii_lowercase().as_str(),
        "cover.jpg"
            | "cover.jpeg"
            | "cover.png"
            | "cover.webp"
            | "folder.jpg"
            | "folder.jpeg"
            | "folder.png"
            | "front.jpg"
            | "front.jpeg"
            | "front.png"
    )
}

fn event_is_relevant(event: &Event) -> bool {
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    if event.paths.is_empty() {
        return true;
    }
    event.paths.iter().any(|path| {
        if let Some(name) = path.file_name()
            && is_transient_hidden_filename(name)
        {
            return false;
        }
        // Directory create/rename/remove or extensionless path notifications must trigger
        // reconciliation because deleted files no longer exist on disk to `stat`.
        if path.extension().is_none() || matches!(event.kind, EventKind::Remove(_)) {
            return true;
        }
        is_supported_audio_filename(path) || is_disc_artwork_filename(path)
    })
}

/// Incrementally scans a single `WorklistMode::WatchedFolder` worklist's bound root directory and
/// synchronizes its membership via [`LibraryRepository::sync_watched_folder_membership`].
///
/// Returns `Ok(None)` if `worklist_id` does not exist or is not in `WatchedFolder` mode.
pub async fn reconcile_watched_folder_worklist(
    db: &LibraryDatabase,
    worklist_id: i64,
    sacd_area_preference: SacdAreaPreference,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<Option<WatchedFolderSyncEvent>, ScanError> {
    let target_info = {
        let db = db.clone();
        tokio::task::spawn_blocking(move || -> Result<Option<(PathBuf, String)>, ScanError> {
            let repo = LibraryRepository::new(db);
            let summaries = repo.list_worklists()?;
            let Some(summary) = summaries.into_iter().find(|w| w.id == worklist_id) else {
                return Ok(None);
            };
            if summary.kind != WorklistMode::WatchedFolder {
                return Ok(None);
            }
            let Some(raw_root) = summary.watched_root_path else {
                return Ok(None);
            };
            let canonical_path = resolve_canonical_root(&raw_root);
            let canonical_str = path_to_string(&canonical_path);
            if canonical_path.is_dir() && canonical_str != raw_root {
                let _ = repo.bind_worklist_watched_folder(worklist_id, &canonical_str)?;
            }
            Ok(Some((canonical_path, canonical_str)))
        })
        .await
        .map_err(crate::scanner::scan_worker_error)??
    };

    let Some((root_path, root_str)) = target_info else {
        return Ok(None);
    };

    let scan_report = scan_library_root(
        db,
        &root_path,
        &ScanOptions {
            full: false,
            worklist_id: None,
            sacd_area_preference,
            cancel,
            ..ScanOptions::default()
        },
    )
    .await?;

    let updated_worklist = {
        let db = db.clone();
        tokio::task::spawn_blocking(move || -> Result<WorklistSummary, ScanError> {
            let repo = LibraryRepository::new(db);
            Ok(repo.sync_watched_folder_membership(worklist_id)?)
        })
        .await
        .map_err(crate::scanner::scan_worker_error)??
    };

    Ok(Some(WatchedFolderSyncEvent {
        worklist_id,
        watched_root_path: root_str,
        scan_report,
        worklist: updated_worklist,
    }))
}

/// Reconciles every `WorklistMode::WatchedFolder` worklist registered in `db`, deduplicating
/// incremental filesystem scans when multiple watched worklists share the same root directory.
pub async fn reconcile_all_watched_folders(
    db: &LibraryDatabase,
    sacd_area_preference: SacdAreaPreference,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<Vec<WatchedFolderSyncEvent>, ScanError> {
    let watched_worklists = {
        let db = db.clone();
        tokio::task::spawn_blocking(move || -> Result<Vec<(i64, PathBuf, String)>, ScanError> {
            let repo = LibraryRepository::new(db);
            let mut targets = Vec::new();
            for summary in repo.list_worklists()? {
                if summary.kind != WorklistMode::WatchedFolder {
                    continue;
                }
                let Some(raw_root) = summary.watched_root_path else {
                    continue;
                };
                let canonical_path = resolve_canonical_root(&raw_root);
                let canonical_str = path_to_string(&canonical_path);
                if canonical_path.is_dir() && canonical_str != raw_root {
                    let _ = repo.bind_worklist_watched_folder(summary.id, &canonical_str)?;
                }
                targets.push((summary.id, canonical_path, canonical_str));
            }
            Ok(targets)
        })
        .await
        .map_err(crate::scanner::scan_worker_error)??
    };

    if watched_worklists.is_empty() {
        return Ok(Vec::new());
    }

    let mut scanned_roots: HashMap<String, ScanReport> = HashMap::new();
    let mut events = Vec::with_capacity(watched_worklists.len());

    for (worklist_id, root_path, root_str) in watched_worklists {
        if cancel.as_ref().is_some_and(|f| f.load(Ordering::Relaxed)) {
            break;
        }
        let report = if let Some(existing) = scanned_roots.get(&root_str) {
            existing.clone()
        } else {
            let fresh = scan_library_root(
                db,
                &root_path,
                &ScanOptions {
                    full: false,
                    worklist_id: None,
                    sacd_area_preference,
                    cancel: cancel.clone(),
                    ..ScanOptions::default()
                },
            )
            .await?;
            scanned_roots.insert(root_str.clone(), fresh.clone());
            fresh
        };

        let updated_worklist = {
            let db = db.clone();
            tokio::task::spawn_blocking(move || -> Result<WorklistSummary, ScanError> {
                let repo = LibraryRepository::new(db);
                Ok(repo.sync_watched_folder_membership(worklist_id)?)
            })
            .await
            .map_err(crate::scanner::scan_worker_error)??
        };

        events.push(WatchedFolderSyncEvent {
            worklist_id,
            watched_root_path: root_str,
            scan_report: report,
            worklist: updated_worklist,
        });
    }

    Ok(events)
}

enum WatcherMsg {
    FsEvent(PathBuf),
    RefreshWatches,
    ReconcileAll,
    Stop,
}

/// Live background directory watcher managing OS `notify` subscriptions and periodic fallback
/// reconciliation for all `WorklistMode::WatchedFolder` worklists in a [`LibraryDatabase`].
pub struct WatchedFolderWatcher {
    tx: Sender<WatcherMsg>,
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for WatchedFolderWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchedFolderWatcher")
            .field("active", &self.worker.is_some())
            .finish()
    }
}

impl WatchedFolderWatcher {
    /// Starts the background watched-folder service for `db` with `config`, performing an initial
    /// watch registration and incremental reconciliation pass.
    pub fn start(db: LibraryDatabase, config: WatchedFolderConfig) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel::<WatcherMsg>();
        let notify_tx = tx.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("rv-watched-folder-rt")
            .build()
            .map_err(|err| format!("Failed to build watched-folder runtime: {err}"))?;

        let worker = thread::Builder::new()
            .name("rv-watched-folders".to_owned())
            .spawn(move || {
                run_watcher_loop(db, config, runtime, notify_tx, rx, worker_cancel);
            })
            .map_err(|err| format!("Failed to spawn watched-folder thread: {err}"))?;

        let _ = tx.send(WatcherMsg::RefreshWatches);
        let _ = tx.send(WatcherMsg::ReconcileAll);

        Ok(Self {
            tx,
            cancel,
            worker: Some(worker),
        })
    }

    /// Re-reads the `worklists` table to subscribe to newly bound watched folders and unwatch
    /// removed ones, then triggers an incremental reconciliation pass.
    pub fn refresh_watches(&self) {
        let _ = self.tx.send(WatcherMsg::RefreshWatches);
        let _ = self.tx.send(WatcherMsg::ReconcileAll);
    }

    /// Triggers an immediate incremental reconciliation pass across all watched folders.
    pub fn trigger_reconcile(&self) {
        let _ = self.tx.send(WatcherMsg::ReconcileAll);
    }

    /// Stops all active directory watches and joins the background worker thread cleanly.
    pub fn stop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        let _ = self.tx.send(WatcherMsg::Stop);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WatchedFolderWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn sync_os_watches(
    db: &LibraryDatabase,
    watcher: Option<&mut RecommendedWatcher>,
    watched_dirs: &mut HashSet<PathBuf>,
) -> Vec<(i64, PathBuf)> {
    let repo = LibraryRepository::new(db.clone());
    let Ok(summaries) = repo.list_worklists() else {
        return Vec::new();
    };

    let mut active_pairs = Vec::new();
    let mut desired_dirs = HashSet::new();
    for summary in summaries {
        if summary.kind != WorklistMode::WatchedFolder {
            continue;
        }
        let Some(raw_root) = summary.watched_root_path else {
            continue;
        };
        let canonical = resolve_canonical_root(&raw_root);
        let canonical_str = path_to_string(&canonical);
        if canonical.is_dir() && canonical_str != raw_root {
            let _ = repo.bind_worklist_watched_folder(summary.id, &canonical_str);
        }
        if canonical.is_dir() {
            desired_dirs.insert(canonical.clone());
        }
        active_pairs.push((summary.id, canonical));
    }

    if let Some(w) = watcher {
        let stale: Vec<PathBuf> = watched_dirs.difference(&desired_dirs).cloned().collect();
        for dir in stale {
            let _ = w.unwatch(&dir);
            watched_dirs.remove(&dir);
        }
        for dir in desired_dirs {
            if !watched_dirs.contains(&dir) && w.watch(&dir, RecursiveMode::Recursive).is_ok() {
                watched_dirs.insert(dir);
            }
        }
    }

    active_pairs
}

fn run_watcher_loop(
    db: LibraryDatabase,
    config: WatchedFolderConfig,
    runtime: tokio::runtime::Runtime,
    notify_tx: Sender<WatcherMsg>,
    rx: mpsc::Receiver<WatcherMsg>,
    cancel: Arc<AtomicBool>,
) {
    let mut os_watcher: Option<RecommendedWatcher> =
        notify::recommended_watcher(move |res: notify::Result<Event>| {
            if let Ok(event) = res
                && event_is_relevant(&event)
            {
                let first_path = event.paths.into_iter().next().unwrap_or_else(PathBuf::new);
                let _ = notify_tx.send(WatcherMsg::FsEvent(first_path));
            }
        })
        .map_err(|err| {
            tracing::warn!(
                error = %err,
                "OS filesystem watcher unavailable; relying on periodic reconciliation fallback"
            );
        })
        .ok();

    let mut watched_dirs: HashSet<PathBuf> = HashSet::new();
    let mut active_pairs: Vec<(i64, PathBuf)> = Vec::new();
    let mut dirty_all = false;
    let mut dirty_ids: HashSet<i64> = HashSet::new();
    let mut first_dirty_at: Option<Instant> = None;
    let mut debounce_deadline: Option<Instant> = None;
    let periodic = (!config.reconcile_interval.is_zero()).then_some(config.reconcile_interval);
    let mut next_periodic = periodic.map(|d| Instant::now() + d);

    loop {
        if cancel.load(Ordering::Acquire) {
            break;
        }

        let now = Instant::now();
        let next_wake = match (debounce_deadline, next_periodic) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };

        let msg_opt = match next_wake {
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(now);
                match rx.recv_timeout(wait) {
                    Ok(msg) => Some(msg),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            None => match rx.recv() {
                Ok(msg) => Some(msg),
                Err(_) => break,
            },
        };

        match msg_opt {
            Some(WatcherMsg::Stop) => break,
            Some(WatcherMsg::RefreshWatches) => {
                active_pairs = sync_os_watches(&db, os_watcher.as_mut(), &mut watched_dirs);
            }
            Some(WatcherMsg::ReconcileAll) => {
                dirty_all = true;
                debounce_deadline = Some(Instant::now());
            }
            Some(WatcherMsg::FsEvent(changed_path)) => {
                let event_now = Instant::now();
                let mut matched_any = false;
                if !changed_path.as_os_str().is_empty() {
                    let changed_str = path_to_string(&changed_path);
                    for (wl_id, root) in &active_pairs {
                        let root_str = path_to_string(root);
                        if changed_str == root_str
                            || rv_db::is_below(&changed_str, &root_str, cfg!(windows))
                        {
                            dirty_ids.insert(*wl_id);
                            matched_any = true;
                        }
                    }
                }
                if !matched_any {
                    dirty_all = true;
                }
                let start = *first_dirty_at.get_or_insert(event_now);
                let max_deadline = start + MAX_DEBOUNCE_DEFERRAL;
                let proposed = event_now + config.debounce_window;
                debounce_deadline = Some(proposed.min(max_deadline));
            }
            None => {}
        }

        let check_now = Instant::now();
        if let Some(period) = periodic
            && next_periodic.is_some_and(|t| check_now >= t)
        {
            active_pairs = sync_os_watches(&db, os_watcher.as_mut(), &mut watched_dirs);
            dirty_all = true;
            debounce_deadline = Some(check_now);
            next_periodic = Some(check_now + period);
        }

        if debounce_deadline.is_some_and(|d| check_now >= d) {
            debounce_deadline = None;
            first_dirty_at = None;
            let run_all = dirty_all;
            dirty_all = false;
            let specific_ids: Vec<i64> = dirty_ids.drain().collect();

            if cancel.load(Ordering::Acquire) {
                break;
            }

            let synced_events = if run_all {
                runtime
                    .block_on(reconcile_all_watched_folders(
                        &db,
                        config.sacd_area_preference,
                        Some(Arc::clone(&cancel)),
                    ))
                    .unwrap_or_else(|err| {
                        tracing::warn!(error = %err, "Watched-folder full reconciliation failed");
                        Vec::new()
                    })
            } else {
                let mut out = Vec::with_capacity(specific_ids.len());
                for wl_id in specific_ids {
                    if cancel.load(Ordering::Acquire) {
                        break;
                    }
                    match runtime.block_on(reconcile_watched_folder_worklist(
                        &db,
                        wl_id,
                        config.sacd_area_preference,
                        Some(Arc::clone(&cancel)),
                    )) {
                        Ok(Some(ev)) => out.push(ev),
                        Ok(None) => {}
                        Err(err) => {
                            tracing::warn!(
                                worklist_id = wl_id,
                                error = %err,
                                "Watched-folder reconciliation failed"
                            );
                        }
                    }
                }
                out
            };

            if let Some(cb) = &config.on_synced {
                for ev in synced_events {
                    cb(ev);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::tests::common::{open_db, write_sine_wav};

    fn wait_for(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if pred() {
                return true;
            }
            thread::sleep(Duration::from_millis(25));
        }
        pred()
    }

    #[test]
    fn live_watcher_detects_added_and_deleted_tracks_and_syncs_watched_folder_worklist() {
        let dir = tempfile::tempdir().unwrap();
        let watched_dir = dir.path().join("watched_music");
        fs::create_dir_all(&watched_dir).unwrap();

        let wav1 = watched_dir.join("01_intro.wav");
        write_sine_wav(&wav1, 44_100, 120);

        let db = open_db();
        let repo = LibraryRepository::new(db.clone());
        let created = repo
            .create_watched_worklist("Live Folder", watched_dir.to_str().unwrap(), None)
            .unwrap();
        assert_eq!(created.kind, WorklistMode::WatchedFolder);

        let events = Arc::new(Mutex::new(Vec::new()));
        let events_sink = Arc::clone(&events);

        let mut watcher = WatchedFolderWatcher::start(
            db.clone(),
            WatchedFolderConfig {
                debounce_window: Duration::from_millis(60),
                reconcile_interval: Duration::from_millis(400),
                sacd_area_preference: SacdAreaPreference::default(),
                on_synced: Some(Arc::new(move |ev| {
                    events_sink.lock().unwrap().push(ev);
                })),
            },
        )
        .unwrap();

        // 1. Initial sync discovers `01_intro.wav` and populates watched worklist membership.
        assert!(
            wait_for(Duration::from_secs(10), || {
                repo.worklist_track_ids(created.id)
                    .map(|ids| ids.len() == 1)
                    .unwrap_or(false)
            }),
            "initial watched folder sync did not populate track 1"
        );

        // 2. Adding a second audio file in a subdirectory triggers automatic incremental scan + sync.
        let sub_dir = watched_dir.join("Disc 2");
        fs::create_dir_all(&sub_dir).unwrap();
        let wav2 = sub_dir.join("02_finale.wav");
        write_sine_wav(&wav2, 48_000, 150);

        assert!(
            wait_for(Duration::from_secs(10), || {
                repo.worklist_track_ids(created.id)
                    .map(|ids| ids.len() == 2)
                    .unwrap_or(false)
            }),
            "watched folder did not auto-ingest newly added 02_finale.wav"
        );

        // 3. Deleting `01_intro.wav` marks it missing and prunes it from the watched worklist.
        fs::remove_file(&wav1).unwrap();
        assert!(
            wait_for(Duration::from_secs(10), || {
                repo.worklist_track_ids(created.id)
                    .map(|ids| ids.len() == 1)
                    .unwrap_or(false)
            }),
            "watched folder did not prune deleted 01_intro.wav"
        );

        let remaining_ids = repo.worklist_track_ids(created.id).unwrap();
        let remaining_tracks = repo.get_tracks(&remaining_ids).unwrap();
        assert_eq!(remaining_tracks.len(), 1);
        assert!(remaining_tracks[0].row.path.ends_with("02_finale.wav"));

        watcher.stop();
        assert!(!events.lock().unwrap().is_empty());
    }
}
