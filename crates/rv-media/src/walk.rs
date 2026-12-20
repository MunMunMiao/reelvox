//! Directory and import-path walks with bounded parallel traversal and symlink guards.

use std::collections::{HashSet, VecDeque};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};

use rv_core::{FileFailure, FileFailureCode};
use rv_db::is_below;

use crate::support::{absolute_path, canonicalize, mtime_unix_secs, path_to_string};

const MAX_WALK_WORKERS: usize = 8;

pub const SUPPORTED_AUDIO_EXTENSIONS: [&str; 35] = [
    "mp3", "flac", "m4a", "m4b", "mp4", "alac", "aac", "ogg", "oga", "opus", "wav", "aif", "aiff",
    "ape", "wv", "mpc", "wma", "asf", "dsf", "dff", "tak", "tta", "shn", "cue", "iso", "w64",
    "rf64", "bwf", "caf", "mka", "mlp", "thd", "truehd", "dts", "dtshd",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkCandidate {
    pub path: PathBuf,
    pub size: i64,
    pub mtime: i64,
    pub is_cue: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkResult {
    pub files: Vec<WalkCandidate>,
    pub file_failures: Vec<FileFailure>,
    pub other_failures: Vec<FileFailure>,
    pub unreadable: Vec<PathBuf>,
    pub root_unavailable: bool,
    pub cancelled: bool,
}

impl WalkResult {
    fn empty() -> Self {
        Self {
            files: Vec::new(),
            file_failures: Vec::new(),
            other_failures: Vec::new(),
            unreadable: Vec::new(),
            root_unavailable: false,
            cancelled: false,
        }
    }
}

#[derive(Default)]
struct WalkShard {
    files: Vec<WalkCandidate>,
    file_failures: Vec<FileFailure>,
    other_failures: Vec<FileFailure>,
    unreadable: Vec<PathBuf>,
}

struct DirWorkQueue {
    queue: VecDeque<PathBuf>,
    active: usize,
    done: bool,
    cancelled: bool,
}

pub fn is_supported_audio_filename(path: &Path) -> bool {
    classify_audio_extension(path).is_some()
}

fn classify_audio_extension(path: &Path) -> Option<bool> {
    let ext = path.extension().and_then(|ext| ext.to_str())?;
    path.file_stem()?;
    if ext.eq_ignore_ascii_case("cue") {
        return Some(true);
    }
    SUPPORTED_AUDIO_EXTENSIONS
        .iter()
        .any(|supported| ext.eq_ignore_ascii_case(supported))
        .then_some(false)
}

pub fn walk_root_directory(
    root_path: &Path,
    registered_roots: &[PathBuf],
    cancel: Option<&AtomicBool>,
) -> WalkResult {
    let mut walk = WalkResult::empty();
    let resolved_root = absolute_path(root_path);
    let mut canonical_roots = canonicalize_all_or_absolute(registered_roots);
    let canonical_target = match canonicalize(&resolved_root) {
        Ok(path) => path,
        Err(error) => {
            walk.root_unavailable = true;
            push_io(&mut walk, &resolved_root, &error.to_string());
            return walk;
        }
    };
    if !canonical_roots.iter().any(|root| root == &canonical_target) {
        canonical_roots.push(canonical_target.clone());
    }
    walk_directory_tree(
        &mut walk,
        None,
        &canonical_target,
        &canonical_roots,
        true,
        true,
        cancel,
    );
    walk
}

pub fn walk_import_paths(
    input_paths: &[PathBuf],
    registered_roots: &[PathBuf],
    cancel: Option<&AtomicBool>,
) -> WalkResult {
    let mut walk = WalkResult::empty();
    let mut seen = HashSet::new();
    let resolved_roots: Vec<PathBuf> = registered_roots
        .iter()
        .map(|root| canonicalize(root).unwrap_or_else(|_| absolute_path(root)))
        .collect();

    for input_path in input_paths {
        if cancelled(cancel) {
            walk.cancelled = true;
            return walk;
        }
        let canonical = match canonicalize(absolute_path(input_path)) {
            Ok(path) => path,
            Err(error) => {
                walk.other_failures.push(failure(
                    &path_to_string(input_path),
                    FileFailureCode::Io,
                    error.to_string(),
                ));
                continue;
            }
        };
        if !is_visible_os_name(canonical.file_name().unwrap_or_default()) {
            continue;
        }
        match fs::symlink_metadata(&canonical) {
            Ok(meta) if meta.is_dir() => {
                walk_directory_tree(
                    &mut walk,
                    Some(&mut seen),
                    &canonical,
                    &resolved_roots,
                    false,
                    true,
                    cancel,
                );
            }
            Ok(meta) if meta.file_type().is_file() => {
                if let Some(is_cue) = classify_audio_extension(&canonical)
                    && seen.insert(canonical.clone())
                {
                    walk.files.push(WalkCandidate {
                        path: canonical,
                        size: i64::try_from(meta.len()).unwrap_or(i64::MAX),
                        mtime: mtime_unix_secs(&meta),
                        is_cue,
                    });
                }
            }
            Ok(_) => {
                walk.other_failures.push(failure(
                    &path_to_string(&canonical),
                    FileFailureCode::Unsupported,
                    "not a regular file or directory",
                ));
            }
            Err(error) => {
                walk.other_failures.push(failure(
                    &path_to_string(&canonical),
                    FileFailureCode::Io,
                    error.to_string(),
                ));
            }
        }
    }
    walk
}

/// `seen` dedups across several walks (overlapping import inputs); a lone root walk passes
/// `None` and skips cloning every path into a set.
fn walk_directory_tree(
    walk: &mut WalkResult,
    seen: Option<&mut HashSet<PathBuf>>,
    root_dir: &Path,
    roots: &[PathBuf],
    is_root_dir: bool,
    skip_transcoded: bool,
    cancel: Option<&AtomicBool>,
) {
    if cancelled(cancel) {
        walk.cancelled = true;
        return;
    }

    let mut root_shard = WalkShard::default();
    let mut initial_subdirs = Vec::new();
    if let Err(error) = scan_single_directory(
        root_dir,
        roots,
        skip_transcoded,
        &mut root_shard,
        &mut initial_subdirs,
    ) {
        if is_root_dir {
            walk.root_unavailable = true;
        }
        push_io(walk, root_dir, &error.to_string());
        return;
    }

    let mut all_shards = vec![root_shard];
    if initial_subdirs.len() == 1 {
        let mut stack = initial_subdirs;
        let mut shard = WalkShard::default();
        while let Some(dir) = stack.pop() {
            if cancelled(cancel) {
                walk.cancelled = true;
                break;
            }
            if let Err(error) =
                scan_single_directory(&dir, roots, skip_transcoded, &mut shard, &mut stack)
            {
                shard.unreadable.push(dir.clone());
                shard.other_failures.push(failure(
                    &path_to_string(&dir),
                    FileFailureCode::Io,
                    error.to_string(),
                ));
            }
        }
        all_shards.push(shard);
    } else if initial_subdirs.len() > 1 {
        let default_workers = std::thread::available_parallelism()
            .map(|count| count.get().clamp(2, MAX_WALK_WORKERS))
            .unwrap_or(4);
        let worker_count = default_workers.min(initial_subdirs.len());
        let queue = Mutex::new(DirWorkQueue {
            queue: VecDeque::from(initial_subdirs),
            active: 0,
            done: false,
            cancelled: false,
        });
        let wakeup = Condvar::new();

        let worker_shards = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(worker_count);
            for _ in 0..worker_count {
                handles.push(scope.spawn(|| {
                    let mut shard = WalkShard::default();
                    let mut local_subdirs = Vec::new();
                    loop {
                        let next_dir = {
                            let mut guard = queue.lock().expect("walk queue lock");
                            loop {
                                if cancelled(cancel) {
                                    guard.cancelled = true;
                                    guard.done = true;
                                    wakeup.notify_all();
                                    return shard;
                                }
                                if let Some(dir) = guard.queue.pop_front() {
                                    guard.active += 1;
                                    break dir;
                                }
                                if guard.done || guard.active == 0 {
                                    guard.done = true;
                                    wakeup.notify_all();
                                    return shard;
                                }
                                guard = wakeup.wait(guard).expect("walk queue wait");
                            }
                        };

                        local_subdirs.clear();
                        let scan_res = scan_single_directory(
                            &next_dir,
                            roots,
                            skip_transcoded,
                            &mut shard,
                            &mut local_subdirs,
                        );
                        if let Err(error) = scan_res {
                            shard.unreadable.push(next_dir.clone());
                            shard.other_failures.push(failure(
                                &path_to_string(&next_dir),
                                FileFailureCode::Io,
                                error.to_string(),
                            ));
                        }

                        let mut guard = queue.lock().expect("walk queue lock");
                        guard.active -= 1;
                        if cancelled(cancel) {
                            guard.cancelled = true;
                            guard.done = true;
                            wakeup.notify_all();
                            return shard;
                        }
                        if !local_subdirs.is_empty() {
                            guard.queue.extend(local_subdirs.drain(..));
                            wakeup.notify_all();
                        } else if guard.queue.is_empty() && guard.active == 0 {
                            guard.done = true;
                            wakeup.notify_all();
                            return shard;
                        }
                    }
                }));
            }
            handles
                .into_iter()
                .map(|handle| handle.join().expect("walk worker"))
                .collect::<Vec<_>>()
        });

        if queue.into_inner().expect("walk queue").cancelled {
            walk.cancelled = true;
        }
        all_shards.extend(worker_shards);
    }

    let mut merged_files = Vec::new();
    for mut shard in all_shards {
        merged_files.append(&mut shard.files);
        walk.file_failures.append(&mut shard.file_failures);
        walk.other_failures.append(&mut shard.other_failures);
        walk.unreadable.append(&mut shard.unreadable);
    }
    merged_files.sort_unstable_by(|left, right| left.path.cmp(&right.path));
    // Each directory is listed once, so this only guards the invariant.
    merged_files.dedup_by(|left, right| left.path == right.path);
    walk.unreadable.sort_unstable();
    walk.unreadable.dedup();
    match seen {
        Some(seen) => {
            walk.files.reserve(merged_files.len());
            for candidate in merged_files {
                if seen.insert(candidate.path.clone()) {
                    walk.files.push(candidate);
                }
            }
        }
        None => walk.files.append(&mut merged_files),
    }
}

fn scan_single_directory(
    dir_path: &Path,
    roots: &[PathBuf],
    skip_transcoded: bool,
    shard: &mut WalkShard,
    subdirs: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    let entries = fs::read_dir(dir_path)?;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                shard.other_failures.push(failure(
                    &path_to_string(dir_path),
                    FileFailureCode::Io,
                    error.to_string(),
                ));
                continue;
            }
        };
        let name = entry.file_name();
        if !is_visible_os_name(&name) {
            continue;
        }
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                let full_path = dir_path.join(&name);
                shard.file_failures.push(failure(
                    &path_to_string(&full_path),
                    FileFailureCode::Io,
                    error.to_string(),
                ));
                continue;
            }
        };
        if file_type.is_dir() {
            if skip_transcoded && name.eq_ignore_ascii_case("transcoded") {
                continue;
            }
            subdirs.push(dir_path.join(&name));
            continue;
        }
        let Some(is_cue) = classify_audio_extension(Path::new(&name)) else {
            continue;
        };
        let full_path = dir_path.join(&name);
        if file_type.is_symlink() {
            consider_symlink(shard, &full_path, is_cue, roots);
            continue;
        }
        if file_type.is_file() {
            match entry.metadata() {
                Ok(meta) => shard.files.push(WalkCandidate {
                    path: full_path,
                    size: i64::try_from(meta.len()).unwrap_or(i64::MAX),
                    mtime: mtime_unix_secs(&meta),
                    is_cue,
                }),
                Err(error) => {
                    shard.file_failures.push(failure(
                        &path_to_string(&full_path),
                        FileFailureCode::Io,
                        error.to_string(),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn consider_symlink(shard: &mut WalkShard, full_path: &Path, is_cue: bool, roots: &[PathBuf]) {
    let (target_meta, target_real) = match (fs::metadata(full_path), canonicalize(full_path)) {
        (Ok(meta), Ok(real)) => (meta, real),
        _ => return,
    };
    if !target_meta.is_file() || !is_target_inside_roots(&target_real, roots) {
        return;
    }
    shard.files.push(WalkCandidate {
        path: full_path.to_path_buf(),
        size: i64::try_from(target_meta.len()).unwrap_or(i64::MAX),
        mtime: mtime_unix_secs(&target_meta),
        is_cue,
    });
}

fn is_target_inside_roots(resolved_target: &Path, roots: &[PathBuf]) -> bool {
    if roots.is_empty() {
        return true;
    }
    let target = path_to_string(resolved_target);
    let windows = cfg!(windows);
    roots.iter().any(|root| {
        let root_text = path_to_string(root);
        target == root_text || is_below(&target, &root_text, windows)
    })
}

fn canonicalize_all_or_absolute(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut resolved = Vec::with_capacity(paths.len());
    for path in paths {
        match canonicalize(path) {
            Ok(canonical) => resolved.push(canonical),
            Err(_) => return paths.iter().map(|path| absolute_path(path)).collect(),
        }
    }
    resolved
}

fn push_io(walk: &mut WalkResult, path: &Path, message: &str) {
    walk.unreadable.push(path.to_path_buf());
    walk.other_failures
        .push(failure(&path_to_string(path), FileFailureCode::Io, message));
}

fn failure(path: &str, code: FileFailureCode, message: impl Into<String>) -> FileFailure {
    FileFailure {
        path: path.to_owned(),
        code,
        message: message.into(),
    }
}

fn cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn is_visible_os_name(name: &OsStr) -> bool {
    let bytes = name.as_encoded_bytes();
    !bytes.is_empty() && bytes[0] != b'.'
}
