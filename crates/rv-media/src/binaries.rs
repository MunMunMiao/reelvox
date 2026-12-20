//! Bundled ffmpeg / ffprobe lookup, PATH fallback, and cached version/capability probing.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use regex::Regex;
use rv_db::blake3;
use std::sync::LazyLock;

use crate::support::{BoundedLru, open_regular_file};

static VERSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"version\s+([^\s]+)").expect("version regex"));

const VERSION_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_VERSION_OUTPUT: usize = 64 * 1024;
const MAX_ENCODER_OUTPUT: usize = 512 * 1024;
const MAX_CACHE_ENTRIES: usize = 64;
const INLINE_HASH_LIMIT: u64 = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct BinaryStamp {
    len: u64,
    modified_ns: Option<i128>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    ctime_sec: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
    inline_hash: Option<[u8; 32]>,
}

pub(crate) fn file_stamp(path: &Path) -> Option<BinaryStamp> {
    let meta = path.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let len = meta.len();
    let modified_ns = meta
        .modified()
        .ok()
        .map(|time| match time.duration_since(UNIX_EPOCH) {
            Ok(dur) => i128::try_from(dur.as_nanos()).unwrap_or(i128::MAX),
            Err(err) => -i128::try_from(err.duration().as_nanos()).unwrap_or(i128::MAX),
        });
    let inline_hash = if len <= INLINE_HASH_LIMIT {
        let mut buf = Vec::with_capacity(len as usize);
        let file = open_regular_file(path).ok()?;
        file.take(INLINE_HASH_LIMIT + 1)
            .read_to_end(&mut buf)
            .ok()?;
        Some(blake3(&buf))
    } else {
        None
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(BinaryStamp {
            len,
            modified_ns,
            dev: meta.dev(),
            ino: meta.ino(),
            ctime_sec: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
            inline_hash,
        })
    }
    #[cfg(not(unix))]
    {
        Some(BinaryStamp {
            len,
            modified_ns,
            inline_hash,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ResolveCacheKey {
    tool: BundledMediaTool,
    resources_path: Option<PathBuf>,
    cwd: Option<PathBuf>,
    fallback_dirs: Option<Vec<PathBuf>>,
    allow_path_fallback: bool,
    path_env: Option<OsString>,
}

type EncoderSet = Arc<HashSet<String>>;
type EncoderCacheMap = BoundedLru<(PathBuf, BinaryStamp), EncoderSet>;
type CapabilitiesCacheMap = BoundedLru<(PathBuf, BinaryStamp), Arc<FfmpegCapabilities>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfmpegCapabilities {
    pub encoders: HashSet<String>,
    pub muxers: HashSet<String>,
}

static RESOLVED_PATH_CACHE: LazyLock<Mutex<BoundedLru<ResolveCacheKey, PathBuf>>> =
    LazyLock::new(|| Mutex::new(BoundedLru::new(MAX_CACHE_ENTRIES)));
static VERSION_CACHE: LazyLock<Mutex<BoundedLru<(PathBuf, BinaryStamp), String>>> =
    LazyLock::new(|| Mutex::new(BoundedLru::new(MAX_CACHE_ENTRIES)));
static ENCODER_CACHE: LazyLock<Mutex<EncoderCacheMap>> =
    LazyLock::new(|| Mutex::new(BoundedLru::new(MAX_CACHE_ENTRIES)));
static CAPABILITIES_CACHE: LazyLock<Mutex<CapabilitiesCacheMap>> =
    LazyLock::new(|| Mutex::new(BoundedLru::new(MAX_CACHE_ENTRIES)));

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BundledMediaTool {
    Ffmpeg,
    Ffprobe,
}

impl BundledMediaTool {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg",
            Self::Ffprobe => "ffprobe",
        }
    }

    fn env_key(self) -> &'static str {
        match self {
            Self::Ffmpeg => "RV_FFMPEG_PATH",
            Self::Ffprobe => "RV_FFPROBE_PATH",
        }
    }
}

impl std::fmt::Display for BundledMediaTool {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BinaryResolveError {
    #[error("{0}")]
    Unsupported(String),
    #[error("{0}")]
    NotFound(String),
}

#[derive(Debug, Clone, Default)]
pub struct BinaryResolveOptions {
    pub resources_path: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub fallback_dirs: Option<Vec<PathBuf>>,
    /// When `fallback_dirs` is set, PATH lookup stays disabled so explicit dirs are exhaustive.
    pub allow_path_fallback: bool,
}

pub fn resolve_binary_triple(
    platform: &str,
    arch: &str,
) -> Result<&'static str, BinaryResolveError> {
    let os = normalize_platform(platform);
    let cpu = normalize_arch(arch);
    let triple = match (os, cpu) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        _ => {
            return Err(BinaryResolveError::Unsupported(format!(
                "Unsupported platform/architecture for bundled media tool: {platform}-{arch}"
            )));
        }
    };
    Ok(triple)
}

pub fn resolve_binary_filename(tool: BundledMediaTool, triple: &str, platform: &str) -> String {
    let exe = if is_windows_platform(platform) {
        ".exe"
    } else {
        ""
    };
    format!("{tool}-{triple}{exe}")
}

pub fn resolve_bundled_binary(
    tool: BundledMediaTool,
    options: &BinaryResolveOptions,
) -> Result<PathBuf, BinaryResolveError> {
    if let Some(override_path) = env_non_empty(tool.env_key()) {
        return Ok(crate::support::absolute_path(Path::new(&override_path)));
    }

    let effective_resources = resources_path(options);
    let path_env = if options.allow_path_fallback && options.fallback_dirs.is_none() {
        std::env::var_os("PATH")
    } else {
        None
    };
    let cache_key = ResolveCacheKey {
        tool,
        resources_path: effective_resources.clone(),
        cwd: options.cwd.clone(),
        fallback_dirs: options.fallback_dirs.clone(),
        allow_path_fallback: options.allow_path_fallback,
        path_env: path_env.clone(),
    };

    if let Some(cached) = RESOLVED_PATH_CACHE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(&cache_key)
        .cloned()
        && cached_candidate_valid(
            &cached,
            options.allow_path_fallback && options.fallback_dirs.is_none(),
        )
    {
        return Ok(cached);
    }

    let resolved = resolve_bundled_binary_uncached(
        tool,
        options,
        effective_resources.as_deref(),
        path_env.as_deref(),
    )?;

    RESOLVED_PATH_CACHE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(cache_key, resolved.clone());
    Ok(resolved)
}

fn cached_candidate_valid(path: &Path, check_exec: bool) -> bool {
    if check_exec {
        is_executable(path)
    } else {
        path.is_file()
    }
}

fn resolve_bundled_binary_uncached(
    tool: BundledMediaTool,
    options: &BinaryResolveOptions,
    effective_resources: Option<&Path>,
    path_env: Option<&OsStr>,
) -> Result<PathBuf, BinaryResolveError> {
    let platform = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let triple = resolve_binary_triple(platform, arch)?;
    let filename = resolve_binary_filename(tool, triple, platform);
    let mut candidates = Vec::new();

    if let Some(resources) = effective_resources {
        candidates.push(resources.join("binaries").join(&filename));
    }

    let fallbacks = options
        .fallback_dirs
        .clone()
        .unwrap_or_else(|| default_fallback_dirs(options));
    for dir in &fallbacks {
        candidates.push(dir.join(&filename));
    }

    if let Some(found) = candidates.iter().find(|candidate| candidate.is_file()) {
        return Ok(found.clone());
    }

    let mut checked = candidates;
    if options.allow_path_fallback && options.fallback_dirs.is_none() {
        let tool_name = executable_name(tool, platform);
        if let Some(found) = path_env
            .and_then(|paths| search_path(&tool_name, paths))
            .or_else(|| homebrew_fallback(&tool_name))
        {
            return Ok(found);
        }
        if let Some(path_var) = path_env {
            for dir in std::env::split_paths(path_var) {
                checked.push(dir.join(&tool_name));
            }
        }
        checked.push(PathBuf::from("/opt/homebrew/bin").join(&tool_name));
        checked.push(PathBuf::from("/usr/local/bin").join(&tool_name));
    }

    let rendered = checked
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(BinaryResolveError::NotFound(format!(
        "Bundled {tool} binary not found ({filename}; checked: {rendered})"
    )))
}

pub fn resolve_ffmpeg_binary() -> Result<PathBuf, BinaryResolveError> {
    resolve_bundled_binary(
        BundledMediaTool::Ffmpeg,
        &BinaryResolveOptions {
            allow_path_fallback: true,
            ..BinaryResolveOptions::default()
        },
    )
}

pub fn resolve_ffprobe_binary() -> Result<PathBuf, BinaryResolveError> {
    resolve_bundled_binary(
        BundledMediaTool::Ffprobe,
        &BinaryResolveOptions {
            allow_path_fallback: true,
            ..BinaryResolveOptions::default()
        },
    )
}

pub fn probe_binary_version(tool: BundledMediaTool) -> Option<String> {
    let binary = resolve_tool_for_version(tool).ok()?;
    if let Some(stamp) = file_stamp(&binary) {
        let key = (binary.clone(), stamp);
        if let Some(cached) = VERSION_CACHE
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(&key)
            .cloned()
        {
            return Some(cached);
        }
        let probed = version_for_binary(binary, VERSION_TIMEOUT)?;
        VERSION_CACHE
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(key, probed.clone());
        return Some(probed);
    }
    version_for_binary(binary, VERSION_TIMEOUT)
}

/// Probes and caches the set of audio encoders supported by `ffmpeg` (keyed by binary path + mtime/stamp).
pub fn probe_ffmpeg_audio_encoders(ffmpeg_path: Option<&Path>) -> Option<Arc<HashSet<String>>> {
    let binary = match ffmpeg_path {
        Some(path) => path.to_path_buf(),
        None => resolve_ffmpeg_binary().ok()?,
    };
    let stamp = file_stamp(&binary)?;
    let key = (binary.clone(), stamp);
    if let Some(cached) = ENCODER_CACHE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(&key)
        .cloned()
    {
        return Some(cached);
    }
    let bytes = read_bounded_command_output(
        Command::new(&binary).args(["-hide_banner", "-encoders"]),
        VERSION_TIMEOUT,
        MAX_ENCODER_OUTPUT,
    )?;
    let encoders: HashSet<String> = String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let flags = fields.next()?;
            let encoder = fields.next()?;
            flags.starts_with('A').then(|| encoder.to_owned())
        })
        .collect();
    let shared = Arc::new(encoders);
    ENCODER_CACHE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(key, Arc::clone(&shared));
    Some(shared)
}

pub fn ffmpeg_supports_audio_encoder(ffmpeg_path: Option<&Path>, encoder: &str) -> bool {
    probe_ffmpeg_audio_encoders(ffmpeg_path).is_some_and(|encoders| encoders.contains(encoder))
}

/// Probes and caches both audio encoders (`-encoders`) and muxers (`-muxers`) supported by
/// `ffmpeg`, keyed by `(PathBuf, BinaryStamp)`.
pub fn probe_ffmpeg_capabilities(ffmpeg_path: Option<&Path>) -> Option<Arc<FfmpegCapabilities>> {
    let binary = match ffmpeg_path {
        Some(path) => path.to_path_buf(),
        None => resolve_ffmpeg_binary().ok()?,
    };
    let stamp = file_stamp(&binary)?;
    let key = (binary.clone(), stamp);
    if let Some(cached) = CAPABILITIES_CACHE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(&key)
        .cloned()
    {
        return Some(cached);
    }
    let encoder_bytes = read_bounded_command_output(
        Command::new(&binary).args(["-hide_banner", "-encoders"]),
        VERSION_TIMEOUT,
        MAX_ENCODER_OUTPUT,
    )?;
    let encoders: HashSet<String> = String::from_utf8_lossy(&encoder_bytes)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let flags = fields.next()?;
            let encoder = fields.next()?;
            (flags.starts_with('A') && encoder != "=").then(|| encoder.to_owned())
        })
        .collect();
    let muxers: HashSet<String> = read_bounded_command_output(
        Command::new(&binary).args(["-hide_banner", "-muxers"]),
        VERSION_TIMEOUT,
        MAX_ENCODER_OUTPUT,
    )
    .map(|bytes| {
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let flags = fields.next()?;
                let muxer = fields.next()?;
                let valid_flags = !flags.is_empty()
                    && flags.bytes().all(|b| b == b'D' || b == b'E')
                    && flags.contains('E');
                valid_flags.then(|| muxer.to_owned())
            })
            .collect()
    })
    .unwrap_or_default();

    let shared = Arc::new(FfmpegCapabilities { encoders, muxers });
    CAPABILITIES_CACHE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(key, Arc::clone(&shared));
    Some(shared)
}

fn version_for_binary(binary: PathBuf, timeout: Duration) -> Option<String> {
    let bytes = read_version_output(Command::new(binary).arg("-version"), timeout)?;
    let output = String::from_utf8_lossy(&bytes);
    let first_line = output.split(['\n', '\r']).next().unwrap_or("");
    if let Some(captures) = VERSION_RE.captures(first_line) {
        return captures.get(1).map(|value| value.as_str().to_owned());
    }
    let trimmed = first_line.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn read_version_output(command: &mut Command, timeout: Duration) -> Option<Vec<u8>> {
    read_bounded_command_output(command, timeout, MAX_VERSION_OUTPUT)
}

fn read_bounded_command_output(
    command: &mut Command,
    timeout: Duration,
    max_bytes: usize,
) -> Option<Vec<u8>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    let result = (|| {
        let mut stdout = child.stdout.take()?.take((max_bytes + 1) as u64);
        let (send, receive) = sync_channel(1);
        let reader = thread::Builder::new()
            .spawn(move || {
                let mut output = Vec::new();
                let result = stdout.read_to_end(&mut output).map(|_| output);
                let _ = send.send(result);
            })
            .ok()?;
        // A descendant can keep stdout open after the child exits.
        let output = receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .ok()?;
        reader.join().ok()?;
        let output = output.ok().filter(|bytes| bytes.len() <= max_bytes)?;
        loop {
            if let Some(status) = child.try_wait().ok()? {
                return status.success().then_some(output);
            }
            let remaining = deadline.checked_duration_since(Instant::now())?;
            thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    })();
    if result.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolVersions {
    pub ffmpeg: Option<String>,
    pub ffprobe: Option<String>,
}

pub fn get_tool_versions() -> ToolVersions {
    ToolVersions {
        ffmpeg: probe_binary_version(BundledMediaTool::Ffmpeg),
        ffprobe: probe_binary_version(BundledMediaTool::Ffprobe),
    }
}

fn resolve_tool_for_version(tool: BundledMediaTool) -> Result<PathBuf, BinaryResolveError> {
    match tool {
        BundledMediaTool::Ffmpeg => resolve_ffmpeg_binary(),
        BundledMediaTool::Ffprobe => resolve_ffprobe_binary(),
    }
}

fn normalize_platform(platform: &str) -> &str {
    match platform {
        "darwin" | "macos" => "macos",
        "win32" | "windows" => "windows",
        other => other,
    }
}

fn normalize_arch(arch: &str) -> &str {
    match arch {
        "arm64" | "aarch64" => "aarch64",
        "x64" | "x86_64" => "x86_64",
        other => other,
    }
}

fn is_windows_platform(platform: &str) -> bool {
    matches!(platform, "win32" | "windows")
}

fn executable_name(tool: BundledMediaTool, platform: &str) -> String {
    if is_windows_platform(platform) {
        format!("{tool}.exe")
    } else {
        tool.as_str().to_owned()
    }
}

thread_local! {
    static ENV_OVERRIDE: RefCell<Option<HashMap<String, String>>> = const { RefCell::new(None) };
}

/// Test seam so env-override checks do not race other threads in `cargo test`.
#[cfg(test)]
pub(crate) fn with_env_override<T>(values: &[(&str, Option<&str>)], body: impl FnOnce() -> T) -> T {
    let previous = ENV_OVERRIDE.with(|slot| slot.borrow().clone());
    let mut next = previous.clone().unwrap_or_default();
    if previous.is_none() {
        next.clear();
    }
    for (key, value) in values {
        match value {
            Some(value) => {
                next.insert((*key).to_owned(), (*value).to_owned());
            }
            None => {
                next.remove(*key);
            }
        }
    }
    ENV_OVERRIDE.with(|slot| *slot.borrow_mut() = Some(next));
    let result = body();
    ENV_OVERRIDE.with(|slot| *slot.borrow_mut() = previous);
    result
}

fn env_non_empty(key: &str) -> Option<String> {
    let overridden = ENV_OVERRIDE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|map| map.get(key).cloned().filter(|value| !value.is_empty()))
    });
    if let Some(value) = overridden {
        return value;
    }
    std::env::var(key).ok().filter(|value| !value.is_empty())
}

fn resources_path(options: &BinaryResolveOptions) -> Option<PathBuf> {
    if let Some(path) = &options.resources_path {
        if path.as_os_str().is_empty() {
            return None;
        }
        return Some(path.clone());
    }
    env_non_empty("RV_RESOURCES_PATH").map(PathBuf::from)
}

fn default_fallback_dirs(options: &BinaryResolveOptions) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    dirs.push(manifest.join("../../resources/binaries"));
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        dirs.push(exe_dir.join("resources/binaries"));
    }
    let cwd = options.cwd.clone().or_else(|| std::env::current_dir().ok());
    if let Some(cwd) = cwd {
        dirs.push(cwd.join("resources/binaries"));
    }
    dirs
}

fn search_path(tool_name: &str, path_var: &OsStr) -> Option<PathBuf> {
    for dir in std::env::split_paths(path_var) {
        let candidate = dir.join(tool_name);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn homebrew_fallback(tool_name: &str) -> Option<PathBuf> {
    for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let candidate = Path::new(dir).join(tool_name);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    use std::os::unix::fs::MetadataExt;
    UNIX_IDENTITY.as_ref().is_some_and(|identity| {
        identity.can_execute(metadata.uid(), metadata.gid(), metadata.mode())
    })
}

/// Windows has no execute bit; a regular file is runnable.
#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.metadata().is_ok_and(|metadata| metadata.is_file())
}

#[cfg(unix)]
struct UnixIdentity {
    uid: u32,
    groups: Vec<u32>,
}

#[cfg(unix)]
static UNIX_IDENTITY: LazyLock<Option<UnixIdentity>> = LazyLock::new(|| {
    let id = ["/usr/bin/id", "/bin/id"]
        .into_iter()
        .find(|name| Path::new(name).is_file())?;
    let numbers = |flag| {
        let output = Command::new(id).arg(flag).output().ok()?;
        output.status.success().then_some(())?;
        std::str::from_utf8(&output.stdout)
            .ok()?
            .split_whitespace()
            .map(str::parse::<u32>)
            .collect::<Result<Vec<_>, _>>()
            .ok()
    };
    Some(UnixIdentity {
        uid: *numbers("-u")?.first()?,
        groups: numbers("-G")?,
    })
});

#[cfg(unix)]
impl UnixIdentity {
    fn can_execute(&self, owner: u32, group: u32, mode: u32) -> bool {
        let execute_bit = if self.uid == 0 {
            0o111
        } else if self.uid == owner {
            0o100
        } else if self.groups.contains(&group) {
            0o010
        } else {
            0o001
        };
        mode & execute_bit != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[cfg(unix)]
    #[test]
    fn path_lookup_checks_execute_permission_for_the_effective_identity() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let paths = std::env::join_paths([first.path(), second.path()]).unwrap();
        let blocked = if UNIX_IDENTITY.as_ref().unwrap().uid == 0 {
            0o600
        } else {
            0o601
        };
        for (dir, mode) in [(first.path(), blocked), (second.path(), 0o700)] {
            let candidate = dir.join("ffprobe");
            fs::write(&candidate, []).unwrap();
            fs::set_permissions(candidate, fs::Permissions::from_mode(mode)).unwrap();
        }
        assert_eq!(
            search_path("ffprobe", &paths),
            Some(second.path().join("ffprobe"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn execute_bits_are_selected_by_ownership_and_group_membership() {
        let user = UnixIdentity {
            uid: 1000,
            groups: vec![5, 10],
        };
        assert!(!user.can_execute(2000, 5, 0o744));
        assert!(user.can_execute(2000, 10, 0o010));
        assert!(!user.can_execute(2000, 11, 0o010));
        assert!(user.can_execute(2000, 11, 0o001));
        assert!(!user.can_execute(1000, 5, 0o011));
        let root = UnixIdentity {
            uid: 0,
            groups: Vec::new(),
        };
        assert!(root.can_execute(2000, 5, 0o744));
        assert!(!root.can_execute(2000, 5, 0o644));
    }

    /// Generous bound for waits that only fail when something hangs; never a speed assertion.
    const HANG_GUARD: Duration = Duration::from_secs(30);

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + HANG_GUARD;
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    #[test]
    fn version_probe_checks_status_bounds_output_and_times_out_inherited_pipes() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("ffprobe");
        let release = dir.path().join("release");
        // The background job keeps stdout open until the test releases it (capped at ~30 s),
        // so the only way the probe can return `None` for it is its own deadline: a probe
        // that waited for EOF would read the version once the cap expired.
        let holder = format!(
            "(i=0; while [ ! -e '{}' ] && [ $i -lt 3000 ]; do sleep 0.01; i=$((i+1)); done) & exit 0",
            release.display()
        );
        for (suffix, expect, timeout) in [
            ("exit 0", Some("9.1"), HANG_GUARD),
            ("exit 1", None, HANG_GUARD),
            ("head -c 65537 /dev/zero", None, HANG_GUARD),
            (holder.as_str(), None, Duration::from_millis(500)),
        ] {
            fs::write(
                &binary,
                format!("#!/bin/sh\nprintf 'ffprobe version 9.1\\n'\n{suffix}\n"),
            )
            .unwrap();
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(
                version_for_binary(binary.clone(), timeout).as_deref(),
                expect,
                "{suffix}"
            );
        }
        fs::write(&release, []).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn version_and_encoder_caches_hit_and_invalidate_when_binary_changes() {
        let dir = tempfile::tempdir().unwrap();
        let fake_ffmpeg = dir.path().join("ffmpeg-cache-test");
        let hits = dir.path().join("hits.log");
        fs::write(
            &fake_ffmpeg,
            format!(
                "#!/bin/sh\nprintf x >> '{}'\nif [ \"$1\" = \"-version\" ]; then\n  printf 'ffmpeg version 7.1.0\\n'\nelse\n  printf ' A..... flac FLAC\\n A..... libopus Opus\\n'\nfi\n",
                hits.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&fake_ffmpeg, fs::Permissions::from_mode(0o755)).unwrap();

        with_env_override(&[("RV_FFMPEG_PATH", fake_ffmpeg.to_str())], || {
            for _ in 0..5 {
                assert_eq!(
                    probe_binary_version(BundledMediaTool::Ffmpeg).as_deref(),
                    Some("7.1.0")
                );
                assert!(ffmpeg_supports_audio_encoder(None, "flac"));
                assert!(ffmpeg_supports_audio_encoder(None, "libopus"));
                assert!(!ffmpeg_supports_audio_encoder(None, "nonexistent"));
            }
        });
        // Exactly 1 spawn for -version and 1 spawn for -encoders across 5 loop iterations.
        assert_eq!(fs::read(&hits).unwrap().len(), 2);

        // Overwrite the binary with a new version and verify immediate stamp-based cache invalidation.
        fs::write(
            &fake_ffmpeg,
            format!(
                "#!/bin/sh\nprintf y >> '{}'\nprintf 'ffmpeg version 8.0.0\\n'\n",
                hits.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&fake_ffmpeg, fs::Permissions::from_mode(0o755)).unwrap();
        with_env_override(&[("RV_FFMPEG_PATH", fake_ffmpeg.to_str())], || {
            assert_eq!(
                probe_binary_version(BundledMediaTool::Ffmpeg).as_deref(),
                Some("8.0.0")
            );
        });
        assert_eq!(fs::read(&hits).unwrap().len(), 3);
    }

    const PIPE_DIR: &str = "RV_TEST_VERSION_PIPE_DIR";
    const PIPE_HOLDER: &str = "RV_TEST_VERSION_PIPE_HOLDER";

    /// The probe must give up on its deadline when the child has exited but a descendant still
    /// holds stdout open, instead of waiting for that descendant.
    ///
    /// On Windows every inheritable handle is inherited, so the descendant also holds the test
    /// harness's stdout/stderr; it is therefore released and awaited before the test returns,
    /// otherwise nextest reports the test as leaky.
    #[test]
    fn version_probe_returns_before_descendant_closes_stdout() {
        let dir = tempfile::tempdir().unwrap();
        // A slow fixture start can hit the probe deadline before the descendant exists; the
        // probe still returns `None`, but retry with more time so the descendant is covered.
        let mut attempt = None;
        for (index, timeout) in [1, 5, 20].into_iter().enumerate() {
            let attempt_dir = dir.path().join(index.to_string());
            fs::create_dir(&attempt_dir).unwrap();
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "binaries::tests::version_pipe_fixture",
                    "--nocapture",
                ])
                .env(PIPE_DIR, &attempt_dir);
            let output = read_version_output(&mut command, Duration::from_secs(timeout));
            // Released either way, so a holder from a cut-short attempt exits as soon as it runs.
            let spawned = attempt_dir.join("spawned").is_file();
            if !spawned {
                fs::write(attempt_dir.join("release"), []).unwrap();
                assert!(output.is_none());
                continue;
            }
            // A probe that waited for EOF would block until the holder's 30 s cap and then
            // return the fixture's output.
            assert!(output.is_none());
            attempt = Some(attempt_dir);
            break;
        }
        let attempt = attempt.expect("fixture started its stdout holder within the probe deadline");

        wait_until("the stdout holder to start", || {
            attempt.join("ready").is_file()
        });
        let alive = fs::File::open(attempt.join("alive")).unwrap();
        // The descendant still holds stdout now that the probe has returned.
        assert!(matches!(
            alive.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        fs::write(attempt.join("release"), []).unwrap();
        // Its lock is released when the process exits, closing every handle it inherited.
        wait_until("the stdout holder to exit", || alive.try_lock().is_ok());
    }

    #[test]
    fn version_pipe_fixture() {
        let Some(dir) = std::env::var_os(PIPE_DIR).map(PathBuf::from) else {
            return;
        };
        if std::env::var_os(PIPE_HOLDER).is_some() {
            // Hold the probe's stdout (inherited) and an exclusive lock that tells the test
            // when this process has exited, until the test releases us.
            let alive = fs::File::create(dir.join("alive")).unwrap();
            alive.lock().unwrap();
            fs::write(dir.join("ready"), []).unwrap();
            let deadline = Instant::now() + HANG_GUARD;
            while !dir.join("release").exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            return;
        }
        let mut descendant = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "binaries::tests::version_pipe_fixture",
                "--nocapture",
            ])
            .env(PIPE_HOLDER, "1")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        fs::write(dir.join("spawned"), []).unwrap();
        // Exit now (the probe sees its child finish) while the descendant keeps stdout open.
        assert!(descendant.try_wait().unwrap().is_none());
    }
}
