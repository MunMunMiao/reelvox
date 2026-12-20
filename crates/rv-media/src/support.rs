//! Shared path, tag, and clock helpers used by the media pipeline.

use std::collections::BTreeMap;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use regex::Regex;
use rv_core::is_ecmascript_whitespace;
use std::sync::LazyLock;

static YEAR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?-u:\b)([0-9]{4})(?-u:\b)").expect("year regex"));

pub use rv_core::{dedup_ids, now_iso};

/// Small bounded LRU map for process-wide binary/probe caches.
#[derive(Debug)]
pub(crate) struct BoundedLru<K, V> {
    cap: usize,
    tick: u64,
    entries: std::collections::HashMap<K, (V, u64)>,
}

impl<K, V> BoundedLru<K, V>
where
    K: Eq + std::hash::Hash + Clone,
{
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            tick: 0,
            entries: std::collections::HashMap::new(),
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        if self.tick == 0 {
            let mut order: Vec<(K, u64)> = self
                .entries
                .iter()
                .map(|(k, (_, stamp))| (k.clone(), *stamp))
                .collect();
            order.sort_by_key(|(_, stamp)| *stamp);
            for (idx, (key, _)) in order.into_iter().enumerate() {
                if let Some(entry) = self.entries.get_mut(&key) {
                    entry.1 = (idx as u64) + 1;
                }
            }
            self.tick = (self.entries.len() as u64) + 1;
        }
        self.tick
    }

    pub(crate) fn get(&mut self, key: &K) -> Option<&V> {
        if !self.entries.contains_key(key) {
            return None;
        }
        let stamp = self.next_tick();
        self.entries.get_mut(key).map(|(value, last_used)| {
            *last_used = stamp;
            &*value
        })
    }

    pub(crate) fn insert(&mut self, key: K, value: V) {
        let stamp = self.next_tick();
        if let Some(existing) = self.entries.get_mut(&key) {
            *existing = (value, stamp);
            return;
        }
        while self.entries.len() >= self.cap {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, last_used))| *last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.entries.remove(&oldest_key);
        }
        self.entries.insert(key, (value, stamp));
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Hashes the primary picture TagLib streams while it reads `path`. The callback borrows
/// TagLib's buffer, so the artwork bytes are never copied; each file is hashed once per read,
/// and the tracks of a CUE sheet share their backing file's hash instead of re-hashing it.
pub(crate) fn streamed_cover_hash(path: &Path, bytes: &[u8]) -> String {
    #[cfg(test)]
    test_counters::cover_hashed(path);
    #[cfg(not(test))]
    let _ = path;
    rv_db::cover_hash(bytes)
}

/// Deterministic work counters for tests, keyed by path so parallel tests do not interfere.
#[cfg(test)]
pub(crate) mod test_counters {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static COVER_HASHES: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    pub(crate) fn cover_hashed(path: &Path) {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        COVER_HASHES
            .lock()
            .expect("cover hash counter")
            .push(canonical);
    }

    static UNDO_COVERS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    /// An edit wrote one undo cover backup into `dir`.
    pub(crate) fn undo_cover_written(dir: &Path) {
        UNDO_COVERS
            .lock()
            .expect("undo cover counter")
            .push(dir.to_path_buf());
    }

    /// How many undo cover backups were written into `dir`.
    pub(crate) fn undo_covers_written_in(dir: &Path) -> usize {
        UNDO_COVERS
            .lock()
            .expect("undo cover counter")
            .iter()
            .filter(|written| written.as_path() == dir)
            .count()
    }

    /// How many streamed cover hashes were computed for files under the canonical `dir`.
    pub(crate) fn cover_hashes_under(dir: &Path) -> usize {
        COVER_HASHES
            .lock()
            .expect("cover hash counter")
            .iter()
            .filter(|path| path.starts_with(dir))
            .count()
    }
}

pub fn path_to_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub fn absolute_path(path: &Path) -> PathBuf {
    let Ok(absolute) = std::path::absolute(path) else {
        return if path.as_os_str().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| path.to_path_buf())
        } else {
            path.to_path_buf()
        };
    };
    let mut resolved = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            other => resolved.push(other),
        }
    }
    resolved
}

/// Resolve a path without Windows verbatim prefixes, matching scanner storage.
pub fn canonicalize(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    fs::canonicalize(path).map(ordinary_path)
}

pub(crate) fn ordinary_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let units: Vec<_> = path.as_os_str().encode_wide().collect();
        if let Some(ordinary) = ordinary_windows_path(&units) {
            return std::ffi::OsString::from_wide(&ordinary).into();
        }
    }
    path
}

#[cfg(any(windows, test))]
fn ordinary_windows_path(path: &[u16]) -> Option<Vec<u16>> {
    const SLASH: u16 = b'\\' as u16;
    const COLON: u16 = b':' as u16;
    const VERBATIM: &[u16] = &[SLASH, SLASH, b'?' as u16, SLASH];
    const UNC: &[u16] = &[b'U' as u16, b'N' as u16, b'C' as u16, SLASH];
    let path = path.strip_prefix(VERBATIM)?;
    if let Some(unc) = path.strip_prefix(UNC) {
        return Some([&[SLASH, SLASH], unc].concat());
    }
    let [drive, COLON, SLASH, ..] = path else {
        return None;
    };
    u8::try_from(*drive)
        .is_ok_and(|byte| byte.is_ascii_alphabetic())
        .then(|| path.to_vec())
}

#[cfg(any(windows, test))]
pub(crate) fn ordinary_windows_path_text(path: &str) -> std::borrow::Cow<'_, str> {
    if path.starts_with(r"\\?\")
        && let Some(ordinary) = ordinary_windows_path(&path.encode_utf16().collect::<Vec<_>>())
    {
        return String::from_utf16(&ordinary).expect("UTF-8 path").into();
    }
    path.into()
}

pub(crate) fn require_regular_file(metadata: Metadata) -> std::io::Result<Metadata> {
    if metadata.is_file() {
        Ok(metadata)
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path is not a regular file",
        ))
    }
}

pub(crate) fn open_regular_file(path: &Path) -> io::Result<File> {
    open_regular_file_with(path, OpenOptions::new().read(true))
}

pub(crate) fn open_regular_file_with(path: &Path, options: &mut OpenOptions) -> io::Result<File> {
    require_regular_file(path.metadata()?)?;
    #[cfg(target_vendor = "apple")]
    std::os::unix::fs::OpenOptionsExt::custom_flags(options, 0x4); // O_NONBLOCK
    #[cfg(target_os = "linux")]
    std::os::unix::fs::OpenOptionsExt::custom_flags(options, 0x800); // O_NONBLOCK on desktop targets
    let file = options.open(path)?;
    require_regular_file(file.metadata()?)?;
    Ok(file)
}

pub(crate) fn read_regular_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_regular_file(path)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(crate) async fn check_readable_file(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        // `open_regular_file` uses O_NONBLOCK on Unix, so even a FIFO fails fast without blocking.
        open_regular_file(path).map(drop)
    }
    #[cfg(not(unix))]
    {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || open_regular_file(&path).map(drop))
            .await
            .map_err(std::io::Error::other)?
    }
}

/// Flush a file's contents to stable storage.
///
/// The handle is opened for writing because Windows' `FlushFileBuffers` fails with
/// `ERROR_ACCESS_DENIED` on a handle opened read-only. Every caller syncs a file it has
/// just written, and callers that restore the original permission bits do so afterwards.
pub(crate) fn sync_regular_file(path: &Path) -> io::Result<()> {
    open_regular_file_with(path, OpenOptions::new().write(true))?.sync_data()
}

/// Make completed renames durable by flushing the directories that hold `paths`.
///
/// An atomic replace is write tmp → fsync tmp → rename → fsync the parent directory: POSIX
/// only persists the new directory entry once the directory itself is synced (SQLite, git and
/// the `atomic-write-file` crate all end with that step). Pass both ends of a cross-directory
/// move. Each distinct directory is flushed once per call, so batch callers pass every path
/// they renamed before committing database state: on Apple targets `File::sync_all` is
/// `F_FULLFSYNC`, which costs on the order of 10 ms per call.
///
/// The renames have already happened when this runs, so a failed flush is logged instead of
/// returned; reporting it as an error would make callers treat a completed write as failed
/// (SQLite ignores a failed directory sync for the same reason).
///
/// On Windows this is a no-op: NTFS journals the rename itself, and flushing a directory needs
/// a handle opened with `FILE_FLAG_BACKUP_SEMANTICS`, which `std::fs` does not provide.
pub(crate) fn sync_parent_dirs<'a>(paths: impl IntoIterator<Item = &'a Path>) {
    #[cfg(unix)]
    {
        let mut synced = std::collections::HashSet::new();
        for path in paths {
            let dir = match path.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent,
                _ => Path::new("."),
            };
            if !synced.insert(dir) {
                continue;
            }
            if let Err(error) = File::open(dir).and_then(|handle| handle.sync_all()) {
                tracing::warn!(
                    directory = %dir.display(),
                    %error,
                    "could not flush directory after an atomic rename"
                );
            }
        }
    }
    #[cfg(not(unix))]
    let _ = paths;
}

/// [`sync_parent_dirs`] on the blocking pool, for async callers that batch their renames.
pub(crate) async fn sync_parent_dirs_off_thread(paths: Vec<PathBuf>) {
    if cfg!(unix) && !paths.is_empty() {
        // A join error means the flush panicked; the renames themselves already succeeded.
        let _ = tokio::task::spawn_blocking(move || {
            sync_parent_dirs(paths.iter().map(PathBuf::as_path));
        })
        .await;
    }
}

pub(crate) fn rename_to_new_file(source: &Path, destination: &Path) -> io::Result<()> {
    let source_meta = fs::symlink_metadata(source)?;
    #[cfg(unix)]
    {
        let mut path = tempfile::TempPath::try_from_path(source)?;
        path.disable_cleanup(true);
        match path.persist_noclobber(destination) {
            Ok(()) => {
                // The link/unlink fallback can succeed without removing the old name.
                return finish_published_move(source, destination, &source_meta, |path| {
                    fs::remove_file(path)
                });
            }
            Err(error)
                if matches!(
                    error.error.kind(),
                    ErrorKind::Unsupported
                        | ErrorKind::PermissionDenied
                        | ErrorKind::InvalidInput
                        | ErrorKind::TooManyLinks
                ) => {}
            Err(error) => return Err(error.error),
        }
    }
    rename_with_hard_link(source, destination, &source_meta)
}

fn rename_with_hard_link(
    source: &Path,
    destination: &Path,
    source_meta: &Metadata,
) -> io::Result<()> {
    match fs::hard_link(source, destination) {
        Ok(()) => {}
        Err(error) if hard_link_unavailable(&error) => {
            return rename_with_reservation(destination, File::write_all, || {
                fs::rename(source, destination)
            });
        }
        Err(error) => return Err(error),
    }
    finish_published_move(source, destination, source_meta, |path| {
        fs::remove_file(path)
    })
}

fn finish_published_move(
    source: &Path,
    destination: &Path,
    source_meta: &Metadata,
    remove_source: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    match fs::symlink_metadata(source) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
        Ok(meta) if same_file_identity(source_meta, &meta) => {}
        Ok(_) => return Err(io::Error::other("move source was replaced")),
    }
    if !path_has_identity(destination, source_meta) {
        return Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "move destination was replaced",
        ));
    }
    if let Err(error) = remove_source(source)
        && error.kind() != ErrorKind::NotFound
    {
        remove_if_same_file(destination, source_meta);
        return Err(error);
    }
    Ok(())
}

fn path_has_identity(path: &Path, expected: &Metadata) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| same_file_identity(expected, &meta))
}

pub(crate) fn remove_if_same_file(path: &Path, expected: &Metadata) {
    if path_has_identity(path, expected) {
        let _ = fs::remove_file(path);
    }
}

#[cfg(unix)]
fn same_file_identity(left: &Metadata, right: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    (left.dev(), left.ino()) == (right.dev(), right.ino())
}

#[cfg(windows)]
fn same_file_identity(left: &Metadata, right: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;

    // File IDs are unavailable through stable std, so require unchanged file attributes.
    left.creation_time() != 0
        && left.creation_time() == right.creation_time()
        && left.last_write_time() == right.last_write_time()
        && left.file_attributes() == right.file_attributes()
        && left.file_size() == right.file_size()
}

#[cfg(not(any(unix, windows)))]
fn same_file_identity(left: &Metadata, right: &Metadata) -> bool {
    left.created()
        .is_ok_and(|created| right.created().ok() == Some(created))
        && left
            .modified()
            .is_ok_and(|modified| right.modified().ok() == Some(modified))
        && left.file_type() == right.file_type()
        && left.len() == right.len()
}

fn hard_link_unavailable(error: &io::Error) -> bool {
    // Windows filesystems can report ERROR_INVALID_FUNCTION or ERROR_NOT_SUPPORTED.
    matches!(
        error.kind(),
        ErrorKind::Unsupported | ErrorKind::CrossesDevices | ErrorKind::TooManyLinks
    ) || (cfg!(windows) && matches!(error.raw_os_error(), Some(1 | 50)))
        || (cfg!(unix) && error.raw_os_error() == Some(1)) // EPERM
}

fn rename_with_reservation(
    destination: &Path,
    write_token: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
    rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    // shortcut: name checks and rename are separate, use an exclusive rename where supported.
    let token = uuid::Uuid::new_v4();
    let mut reservation = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    if let Err(error) = write_token(&mut reservation, token.as_bytes()) {
        if let Ok(identity) = reservation.metadata() {
            remove_if_same_file(destination, &identity);
        }
        return Err(error);
    }
    drop(reservation);
    if !reservation_matches(destination, token.as_bytes()) {
        return Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "destination reservation was replaced",
        ));
    }
    let result = rename();
    if result.is_err() && reservation_matches(destination, token.as_bytes()) {
        let _ = fs::remove_file(destination);
    }
    result
}

fn reservation_matches(path: &Path, token: &[u8; 16]) -> bool {
    if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() == 16) {
        return false;
    }
    let mut bytes = [0; 16];
    open_regular_file(path)
        .and_then(|mut file| file.read_exact(&mut bytes))
        .is_ok()
        && &bytes == token
}

pub fn mtime_unix_secs(meta: &Metadata) -> i64 {
    let Ok(time) = meta.modified() else {
        return 0;
    };
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_secs()).unwrap_or(i64::MAX),
        Err(error) => {
            let duration = error.duration();
            -i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)
                - i64::from(duration.subsec_nanos() != 0)
        }
    }
}

pub fn dotted_extension(path: &Path) -> String {
    match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) => format!(".{ext}"),
        _ => String::new(),
    }
}

pub fn file_stem_name(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// JavaScript `Number.parseInt` prefix parse. `None` when no digit prefix exists.
pub fn parse_js_int(raw: &str) -> Option<i64> {
    let trimmed = raw.trim_start_matches(is_ecmascript_whitespace);
    if trimmed.is_empty() {
        return None;
    }
    let (sign, digits) = if let Some(rest) = trimmed.strip_prefix('-') {
        (-1, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (1, rest)
    } else {
        (1, trimmed)
    };
    let mut chars = digits.chars();
    let first = chars.next()?;
    if !first.is_ascii_digit() {
        return None;
    }
    let mut value: i64 = i64::from(first.to_digit(10).unwrap_or(0));
    for ch in chars {
        if !ch.is_ascii_digit() {
            break;
        }
        value = value
            .saturating_mul(10)
            .saturating_add(i64::from(ch.to_digit(10).unwrap_or(0)));
    }
    Some(value * sign)
}

pub fn parse_positive_int_str(raw: &str) -> Option<i64> {
    parse_js_int(raw).filter(|value| *value > 0)
}

pub fn first_tag<'a>(props: &'a BTreeMap<String, Vec<String>>, key: &str) -> Option<&'a str> {
    let value = props.get(key)?.first()?;
    if value.is_empty() {
        None
    } else {
        Some(value.as_str())
    }
}

pub fn joined_tag(props: &BTreeMap<String, Vec<String>>, key: &str) -> Option<String> {
    let values = props.get(key)?;
    let joined = values
        .iter()
        .filter(|value| !value.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("; ");
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

pub fn parse_int_pair(
    props: &BTreeMap<String, Vec<String>>,
    primary_key: &str,
    total_keys: &[&str],
) -> (Option<i64>, Option<i64>) {
    let mut number = None;
    let mut total = None;
    if let Some(raw) = props.get(primary_key).and_then(|values| values.first())
        && !raw.is_empty()
    {
        let mut parts = raw.split('/');
        number = parts.next().and_then(parse_positive_int_str);
        total = parts.next().and_then(parse_positive_int_str);
    }
    if total.is_none() {
        for key in total_keys {
            if let Some(parsed) = props
                .get(*key)
                .and_then(|values| values.first())
                .and_then(|value| parse_positive_int_str(value))
            {
                total = Some(parsed);
                break;
            }
        }
    }
    (number, total)
}

pub fn parse_year_prop(props: &BTreeMap<String, Vec<String>>) -> Option<i64> {
    for key in ["DATE", "ORIGINALDATE", "YEAR"] {
        let Some(raw) = props.get(key).and_then(|values| values.first()) else {
            continue;
        };
        if let Some(year) = year_in_text(raw) {
            return Some(year);
        }
    }
    None
}

pub fn year_in_text(raw: &str) -> Option<i64> {
    let matched = YEAR_RE.captures(raw)?.get(1)?.as_str();
    let year = parse_js_int(matched)?;
    (1000..=9999).contains(&year).then_some(year)
}

pub fn positive_i32(value: i32) -> Option<i64> {
    (value > 0).then_some(i64::from(value))
}

/// JavaScript `String.split(/\s+/)` including the leading and trailing empty pieces.
pub fn split_js_whitespace(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some(index) = rest.find(is_ecmascript_whitespace) {
        parts.push(&rest[..index]);
        rest = rest[index..].trim_start_matches(is_ecmascript_whitespace);
    }
    parts.push(rest);
    parts
}

const MAX_DISC_COVER_BYTES: usize = 16 * 1024 * 1024;

/// Finds sibling disc-folder artwork (`{cover,folder,front,album}.{jpg,jpeg,png,webp}`,
/// case-insensitive) strictly for `.iso` (`sacd-iso`) and `.dff` (`dsdiff`) files.
pub(crate) fn find_disc_folder_artwork(audio_path: &Path) -> Option<(PathBuf, &'static str)> {
    let ext = audio_path.extension().and_then(|e| e.to_str())?;
    if !ext.eq_ignore_ascii_case("iso") && !ext.eq_ignore_ascii_case("dff") {
        return None;
    }
    let parent = audio_path.parent()?;
    let entries = fs::read_dir(parent).ok()?;
    let mut best: Option<((usize, usize, String), PathBuf, &'static str)> = None;
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let path = entry.path();
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(img_ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let stem_rank = if stem.eq_ignore_ascii_case("cover") {
            0
        } else if stem.eq_ignore_ascii_case("folder") {
            1
        } else if stem.eq_ignore_ascii_case("front") {
            2
        } else if stem.eq_ignore_ascii_case("album") {
            3
        } else {
            continue;
        };
        let (ext_rank, mime) = if img_ext.eq_ignore_ascii_case("jpg") {
            (0, "image/jpeg")
        } else if img_ext.eq_ignore_ascii_case("jpeg") {
            (1, "image/jpeg")
        } else if img_ext.eq_ignore_ascii_case("png") {
            (2, "image/png")
        } else if img_ext.eq_ignore_ascii_case("webp") {
            (3, "image/webp")
        } else {
            continue;
        };
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_DISC_COVER_BYTES as u64 {
            continue;
        }
        let key = (
            stem_rank,
            ext_rank,
            entry.file_name().to_string_lossy().to_ascii_lowercase(),
        );
        if best.as_ref().is_none_or(|(best_key, _, _)| key < *best_key) {
            best = Some((key, path, mime));
        }
    }
    best.map(|(_, path, mime)| (path, mime))
}

pub(crate) fn read_disc_folder_artwork(audio_path: &Path) -> Option<(Vec<u8>, &'static str)> {
    let (cover_path, mime) = find_disc_folder_artwork(audio_path)?;
    let mut bytes = Vec::new();
    let file = open_regular_file(&cover_path).ok()?;
    file.take((MAX_DISC_COVER_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty() || bytes.len() > MAX_DISC_COVER_BYTES {
        return None;
    }
    Some((bytes, mime))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_realpaths_use_ordinary_drive_and_unc_paths() {
        for (verbatim, ordinary) in [
            (r"\\?\C:\音楽\track.wav", r"C:\音楽\track.wav"),
            (
                r"\\?\UNC\server\share\track.wav",
                r"\\server\share\track.wav",
            ),
        ] {
            let units: Vec<_> = verbatim.encode_utf16().collect();
            assert_eq!(
                ordinary_windows_path(&units).unwrap(),
                ordinary.encode_utf16().collect::<Vec<_>>(),
            );
        }
        assert!(
            ordinary_windows_path(&r"C:\track.wav".encode_utf16().collect::<Vec<_>>()).is_none()
        );
        let volume_path = r"\\?\Volume{1234}\track.wav";
        assert_eq!(ordinary_windows_path_text(volume_path), volume_path);
    }

    #[test]
    fn rename_without_exclusive_rename_support_keeps_existing_files_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let destination = dir.path().join("destination");
        let rename = || {
            rename_with_reservation(&destination, File::write_all, || {
                fs::rename(&source, &destination)
            })
        };
        std::fs::write(&source, b"move me").unwrap();
        std::fs::write(&destination, b"keep me").unwrap();
        assert_eq!(rename().unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&destination).unwrap(), b"keep me");
        std::fs::remove_file(&destination).unwrap();
        rename().unwrap();
        assert!(!source.exists());
        assert_eq!(std::fs::read(&destination).unwrap(), b"move me");
        std::fs::remove_file(&destination).unwrap();
        assert!(rename().is_err());
        assert!(!destination.exists());
    }

    #[test]
    fn reservation_cleanup_keeps_a_replacement_file() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("destination");
        let foreign = b"foreign contents";
        let error = rename_with_reservation(&destination, File::write_all, || {
            fs::remove_file(&destination).unwrap();
            fs::write(&destination, foreign).unwrap();
            Err(io::Error::from(ErrorKind::PermissionDenied))
        })
        .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&destination).unwrap(), foreign);
    }

    #[test]
    fn reservation_write_failure_cleans_up_only_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("destination");
        let replacement = dir.path().join("replacement");
        for replace in [false, true] {
            let error = rename_with_reservation(
                &destination,
                |file, token| {
                    file.write_all(&token[..4]).unwrap();
                    if replace {
                        fs::rename(&destination, &replacement).unwrap();
                        fs::write(&destination, b"foreign contents").unwrap();
                    }
                    Err(io::Error::from(ErrorKind::WriteZero))
                },
                || panic!("cannot publish without the complete reservation token"),
            )
            .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::WriteZero);
            if replace {
                assert_eq!(fs::read(&destination).unwrap(), b"foreign contents");
            } else {
                assert!(!destination.exists());
            }
        }
    }

    #[test]
    fn hard_link_publication_keeps_existing_targets_and_unlinks_source_on_success() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let destination = dir.path().join("destination");
        fs::write(&source, b"source").unwrap();
        fs::write(&destination, b"existing").unwrap();
        let source_meta = fs::symlink_metadata(&source).unwrap();
        assert_eq!(
            rename_with_hard_link(&source, &destination, &source_meta)
                .unwrap_err()
                .kind(),
            ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&destination).unwrap(), b"existing");
        assert_eq!(fs::read(&source).unwrap(), b"source");
        fs::remove_file(&destination).unwrap();
        rename_with_hard_link(&source, &destination, &source_meta).unwrap();
        assert!(!source.exists());
        assert_eq!(fs::read(&destination).unwrap(), b"source");
    }

    #[test]
    fn successful_link_publication_finishes_an_unremoved_source() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let destination = dir.path().join("destination");
        fs::write(&source, b"source").unwrap();
        let source_meta = fs::symlink_metadata(&source).unwrap();
        // Simulate persist_noclobber reporting success after its unlink failed.
        fs::hard_link(&source, &destination).unwrap();
        finish_published_move(&source, &destination, &source_meta, |path| {
            fs::remove_file(path)
        })
        .unwrap();
        assert!(!source.exists());
        assert_eq!(fs::read(&destination).unwrap(), b"source");
    }

    #[test]
    fn link_rollback_keeps_a_replacement_destination() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let destination = dir.path().join("destination");
        let replacement = dir.path().join("replacement");
        fs::write(&source, b"source").unwrap();
        fs::write(&replacement, b"foreign contents").unwrap();
        let source_meta = fs::symlink_metadata(&source).unwrap();
        fs::hard_link(&source, &destination).unwrap();
        let error = finish_published_move(&source, &destination, &source_meta, |_| {
            fs::rename(&replacement, &destination).unwrap();
            Err(io::Error::from(ErrorKind::PermissionDenied))
        })
        .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&source).unwrap(), b"source");
        assert_eq!(fs::read(&destination).unwrap(), b"foreign contents");
    }

    #[cfg(unix)]
    #[test]
    fn hard_link_publication_rolls_back_when_the_source_cannot_be_unlinked() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let source_dir = dir.path().join("source-dir");
        fs::create_dir(&source_dir).unwrap();
        let source = source_dir.join("source");
        let destination = dir.path().join("destination");
        fs::write(&source, b"source").unwrap();
        fs::set_permissions(&source_dir, fs::Permissions::from_mode(0o500)).unwrap();
        let can_write = File::create(source_dir.join("probe")).is_ok();
        let source_meta = fs::symlink_metadata(&source).unwrap();
        let result = rename_with_hard_link(&source, &destination, &source_meta);
        fs::set_permissions(&source_dir, fs::Permissions::from_mode(0o700)).unwrap();
        if !can_write {
            assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
            assert_eq!(fs::read(&source).unwrap(), b"source");
            assert!(!destination.exists());
        }
    }

    #[test]
    fn javascript_whitespace_split_matches_title_case_inputs() {
        assert_eq!(
            split_js_whitespace("  alpha  beta  "),
            vec!["", "alpha", "beta", ""]
        );
        assert_eq!(split_js_whitespace("alpha"), vec!["alpha"]);
        assert_eq!(split_js_whitespace(""), vec![""]);
        assert_eq!(split_js_whitespace("   "), vec!["", ""]);
        assert_eq!(
            split_js_whitespace("\u{feff}x\u{0085}y\u{feff}"),
            ["", "x\u{0085}y", ""]
        );
    }

    #[test]
    fn node_path_and_metadata_normalization() {
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(absolute_path(Path::new("")), cwd);
        assert_eq!(
            absolute_path(Path::new("absent/../track.wav")),
            cwd.join("track.wav")
        );
        assert_eq!(dotted_extension(Path::new("track.")), ".");
        assert_eq!(year_in_text("录制2026年"), Some(2026));
        assert_eq!(parse_js_int("\u{feff}12 songs"), Some(12));
        assert_eq!(parse_js_int("\u{0085}12 songs"), None);
        let props = BTreeMap::from([
            ("TRACKNUMBER".into(), vec!["1//9".into()]),
            ("TRACKTOTAL".into(), vec!["7".into()]),
        ]);
        assert_eq!(
            parse_int_pair(&props, "TRACKNUMBER", &["TRACKTOTAL"]),
            (Some(1), Some(7))
        );
    }

    #[test]
    fn mtime_floors_before_the_epoch() {
        let file = tempfile::tempfile().unwrap();
        let time = UNIX_EPOCH - std::time::Duration::from_millis(250);
        file.set_modified(time).unwrap();
        assert_eq!(mtime_unix_secs(&file.metadata().unwrap()), -1);
    }

    #[test]
    fn bounded_lru_refreshes_hits_updates_in_place_and_evicts_oldest() {
        let mut cache = BoundedLru::new(2);
        cache.insert("a", 1);
        cache.insert("b", 2);
        assert_eq!(cache.len(), 2);
        // Touch "a" so "b" becomes the LRU victim.
        assert_eq!(cache.get(&"a"), Some(&1));
        cache.insert("c", 3);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get(&"b"), None);
        assert_eq!(cache.get(&"a"), Some(&1));
        assert_eq!(cache.get(&"c"), Some(&3));

        // Updating an existing key in place does not evict its sibling.
        cache.insert("a", 10);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get(&"a"), Some(&10));
        assert_eq!(cache.get(&"c"), Some(&3));

        // Capacity 0 clamps to 1 and keeps only the most recent entry.
        let mut single = BoundedLru::new(0);
        single.insert("x", 1);
        single.insert("y", 2);
        assert_eq!(single.len(), 1);
        assert_eq!(single.get(&"x"), None);
        assert_eq!(single.get(&"y"), Some(&2));
    }
}
