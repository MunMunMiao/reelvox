//! ffprobe wrapper that normalizes container, codec, timing, and tags, with bounded stamp caching.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use rv_core::{RpcErrorCode, RpcErrorPayload, is_ecmascript_whitespace};
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor},
};
use serde_json::{Map, Value};
use std::sync::LazyLock;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use crate::binaries::{BinaryResolveError, BinaryStamp, file_stamp, resolve_ffprobe_binary};
use crate::support::{
    BoundedLru, absolute_path, check_readable_file, parse_js_int, path_to_string,
};
use crate::taglib_exec::default_taglib_executor;
use rv_codec::{CodecErrorCode, probe_rf64_or_w64_header};
use rv_taglib::TaglibCallOptions;

const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROBE_CACHE_ENTRIES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProbeCacheKey {
    binary: PathBuf,
    binary_stamp: BinaryStamp,
    file: PathBuf,
    file_stamp: BinaryStamp,
}

static PROBE_CACHE: LazyLock<Mutex<BoundedLru<ProbeCacheKey, AudioProbeInfo>>> =
    LazyLock::new(|| Mutex::new(BoundedLru::new(MAX_PROBE_CACHE_ENTRIES)));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaProbeErrorCode {
    Io,
    Corrupt,
    Internal,
}

impl MediaProbeErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Io => "io",
            Self::Corrupt => "corrupt",
            Self::Internal => "internal",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct MediaProbeError {
    pub code: MediaProbeErrorCode,
    pub message: String,
}

impl MediaProbeError {
    pub fn new(code: MediaProbeErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self::new(MediaProbeErrorCode::Io, message)
    }

    pub fn corrupt(message: impl Into<String>) -> Self {
        Self::new(MediaProbeErrorCode::Corrupt, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(MediaProbeErrorCode::Internal, message)
    }

    pub fn to_rpc_code(&self) -> RpcErrorCode {
        match self.code {
            MediaProbeErrorCode::Io => RpcErrorCode::IoError,
            MediaProbeErrorCode::Corrupt => RpcErrorCode::UnplayableFormat,
            MediaProbeErrorCode::Internal => RpcErrorCode::Internal,
        }
    }

    pub fn to_rpc_payload(&self) -> RpcErrorPayload {
        RpcErrorPayload::new(self.to_rpc_code(), self.message.clone(), None)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioProbeInfo {
    pub container: String,
    pub codec: String,
    pub duration_ms: i64,
    pub bitrate: Option<i64>,
    pub sample_rate: Option<i64>,
    pub channels: Option<i64>,
    pub bit_depth: Option<i64>,
    pub tags: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct FfprobeOutput {
    #[serde(default)]
    format: FfprobeFormat,
    #[serde(default)]
    streams: Vec<FfprobeStream>,
}

#[derive(Default, Deserialize)]
struct FfprobeFormat {
    #[serde(default, deserialize_with = "present")]
    format_name: Option<String>,
    #[serde(default, deserialize_with = "present")]
    duration: Option<String>,
    #[serde(default, deserialize_with = "present")]
    bit_rate: Option<String>,
    #[serde(default, deserialize_with = "normalized_tags")]
    tags: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct FfprobeStream {
    #[serde(default, deserialize_with = "present")]
    codec_type: Option<String>,
    #[serde(default, deserialize_with = "present")]
    codec_name: Option<String>,
    #[serde(default, deserialize_with = "present")]
    sample_rate: Option<String>,
    #[serde(default, deserialize_with = "present")]
    channels: Option<i64>,
    #[serde(default, deserialize_with = "present")]
    bits_per_sample: Option<i64>,
    #[serde(default, deserialize_with = "present")]
    bits_per_raw_sample: Option<String>,
    #[serde(default, deserialize_with = "present")]
    bit_rate: Option<String>,
    #[serde(default, deserialize_with = "present")]
    duration: Option<String>,
    #[serde(default, deserialize_with = "normalized_tags")]
    tags: BTreeMap<String, String>,
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

fn normalized_tags<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    struct Tags;
    impl<'de> Visitor<'de> for Tags {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a map of tag names and strings")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut tags = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, String>()? {
                let key = key.trim_matches(is_ecmascript_whitespace).to_uppercase();
                if !key.is_empty() && !value.is_empty() {
                    tags.insert(key, value);
                }
            }
            Ok(tags)
        }
    }
    deserializer.deserialize_map(Tags)
}

/// Pure-Rust header probe for `RF64` / `BW64` and Sony `Wave64` (`.w64`) containers when
/// `ffprobe` is absent or unavailable.
///
/// Returns `Ok(None)` when `file_path` does not carry an `RF64`/`BW64`/`W64` header.
pub fn probe_rf64_w64_pure_rust(
    file_path: &Path,
) -> Result<Option<AudioProbeInfo>, MediaProbeError> {
    let header = match probe_rf64_or_w64_header(file_path) {
        Ok(Some(info)) => info,
        Ok(None) => return Ok(None),
        Err(err) => {
            return Err(match err.code {
                CodecErrorCode::Io => MediaProbeError::io(err.message),
                _ => MediaProbeError::corrupt(err.message),
            });
        }
    };

    let mut tags = BTreeMap::new();
    if let Ok(summary) =
        default_taglib_executor().read_tags_and_properties(file_path, TaglibCallOptions::default())
    {
        for (raw_key, values) in summary.properties {
            let key = raw_key
                .trim_matches(is_ecmascript_whitespace)
                .to_uppercase();
            if key.is_empty() {
                continue;
            }
            let joined = values
                .into_iter()
                .filter(|v| !v.is_empty())
                .collect::<Vec<_>>()
                .join("; ");
            if !joined.is_empty() {
                tags.insert(key, joined);
            }
        }
    }

    let sr = u64::from(header.spec.sample_rate);
    let duration_ms = if sr > 0 {
        i64::try_from(
            (u128::from(header.total_frames) * 1000 + u128::from(sr) / 2) / u128::from(sr),
        )
        .unwrap_or(i64::MAX)
    } else {
        0
    };
    let bits = u64::from(
        header
            .spec
            .bits_per_sample
            .unwrap_or_else(|| header.spec.sample_format.bits()),
    );
    let bps = sr
        .saturating_mul(u64::from(header.spec.channels))
        .saturating_mul(bits);
    let kbps = i64::try_from((bps + 500) / 1000).unwrap_or(0);
    let bitrate = (kbps > 0).then_some(kbps);

    Ok(Some(AudioProbeInfo {
        container: header.container.to_owned(),
        codec: header.codec.to_owned(),
        duration_ms,
        bitrate,
        sample_rate: (header.spec.sample_rate > 0).then_some(i64::from(header.spec.sample_rate)),
        channels: (header.spec.channels > 0).then_some(i64::from(header.spec.channels)),
        bit_depth: header.spec.bits_per_sample.map(i64::from),
        tags,
    }))
}

async fn try_rf64_w64_fallback(absolute: &Path) -> Result<Option<AudioProbeInfo>, MediaProbeError> {
    let target = absolute.to_path_buf();
    tokio::task::spawn_blocking(move || probe_rf64_w64_pure_rust(&target))
        .await
        .map_err(|err| MediaProbeError::internal(format!("RF64/W64 probe task failed: {err}")))?
}

pub async fn probe_audio_file(
    file_path: &Path,
    ffprobe_path: Option<&Path>,
) -> Result<AudioProbeInfo, MediaProbeError> {
    let raw = path_to_string(file_path);
    if raw.is_empty() {
        return Err(MediaProbeError::io("Audio file path must not be empty"));
    }
    let absolute = absolute_path(file_path);
    if let Err(error) = check_readable_file(&absolute).await {
        return Err(MediaProbeError::io(format!(
            "Cannot access audio file for probing: {error}"
        )));
    }

    let owned_binary;
    let binary: &Path = if let Some(path) = ffprobe_path {
        if !path.is_file()
            && let Some(fallback) = try_rf64_w64_fallback(&absolute).await?
        {
            return Ok(fallback);
        }
        path
    } else {
        match resolve_ffprobe_binary() {
            Ok(resolved) => {
                owned_binary = resolved;
                &owned_binary
            }
            Err(resolve_err) => {
                if let Some(fallback) = try_rf64_w64_fallback(&absolute).await? {
                    return Ok(fallback);
                }
                return Err(map_resolve_error(resolve_err));
            }
        }
    };

    let cache_key =
        file_stamp(binary)
            .zip(file_stamp(&absolute))
            .map(|(binary_stamp, target_stamp)| ProbeCacheKey {
                binary: binary.to_path_buf(),
                binary_stamp,
                file: absolute.clone(),
                file_stamp: target_stamp,
            });
    if let Some(key) = &cache_key
        && let Some(cached) = PROBE_CACHE
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(key)
            .cloned()
    {
        return Ok(cached);
    }

    let target = format!("file:{}", path_to_string(&absolute));
    let stdout = match run_ffprobe(binary, &target).await {
        Ok(out) => out,
        Err(ffprobe_err) => {
            if let Ok(Some(fallback)) = try_rf64_w64_fallback(&absolute).await {
                return Ok(fallback);
            }
            return Err(ffprobe_err);
        }
    };
    let parsed = parse_ffprobe_output(&stdout)?;

    let mut streams = parsed.streams.into_iter();
    let Some(first) = streams.next() else {
        return Err(MediaProbeError::corrupt(
            "No readable audio stream reported by ffprobe",
        ));
    };
    let is_audio = |stream: &FfprobeStream| stream.codec_type.as_deref() == Some("audio");
    let audio_stream = if is_audio(&first) {
        first
    } else {
        streams.find(is_audio).unwrap_or(first)
    };

    let codec = audio_stream
        .codec_name
        .as_deref()
        .unwrap_or("unknown")
        .to_lowercase();
    let mut format = parsed.format;
    let container = normalize_container_name(format.format_name.as_deref(), &codec);
    let sample_rate = audio_stream
        .sample_rate
        .as_deref()
        .and_then(parse_js_int)
        .filter(|n| *n > 0);
    let channels = audio_stream.channels.filter(|n| *n > 0);
    let mut bit_depth = audio_stream
        .bits_per_raw_sample
        .as_deref()
        .and_then(parse_js_int)
        .filter(|n| *n > 0)
        .or_else(|| audio_stream.bits_per_sample.filter(|n| *n > 0));
    if bit_depth.is_none() && (codec.starts_with("dsd_") || codec == "dst") {
        bit_depth = Some(1);
    }

    format.tags.extend(audio_stream.tags);

    let info = AudioProbeInfo {
        container,
        codec,
        duration_ms: parse_duration_ms(
            audio_stream.duration.as_deref(),
            format.duration.as_deref(),
        ),
        bitrate: parse_bitrate_kbps(
            audio_stream
                .bit_rate
                .as_deref()
                .or(format.bit_rate.as_deref()),
        ),
        sample_rate,
        channels,
        bit_depth,
        tags: format.tags,
    };

    if let Some(key) = cache_key {
        PROBE_CACHE
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(key, info.clone());
    }

    Ok(info)
}

fn parse_ffprobe_output(stdout: &str) -> Result<FfprobeOutput, MediaProbeError> {
    let invalid_output =
        |detail| MediaProbeError::corrupt(format!("Invalid ffprobe JSON output: {detail}"));
    // Parse the raw object first so exact duplicate keys have JSON.parse's last value.
    let object: Map<String, Value> =
        serde_json::from_str(stdout).map_err(|error| invalid_output(error.to_string()))?;
    if object.get("format").is_some_and(|value| !value.is_object())
        || object
            .get("streams")
            .and_then(Value::as_array)
            .is_some_and(|streams| streams.iter().any(|stream| !stream.is_object()))
    {
        return Err(invalid_output(
            "format and stream entries must be JSON objects".to_owned(),
        ));
    }
    serde_json::from_value(Value::Object(object)).map_err(|error| invalid_output(error.to_string()))
}

pub async fn probe_media(
    file_path: &Path,
    ffprobe_path: Option<&Path>,
) -> Result<AudioProbeInfo, MediaProbeError> {
    probe_audio_file(file_path, ffprobe_path).await
}

fn map_resolve_error(error: BinaryResolveError) -> MediaProbeError {
    match error {
        BinaryResolveError::Unsupported(message) => MediaProbeError::internal(message),
        BinaryResolveError::NotFound(message) => MediaProbeError::io(message),
    }
}

async fn run_ffprobe(binary: &Path, target: &str) -> Result<String, MediaProbeError> {
    let mut child = Command::new(binary)
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            target,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| MediaProbeError::corrupt(format!("ffprobe failed: {error}")))?;

    let Some(stdout) = child.stdout.take() else {
        return Err(MediaProbeError::internal("ffprobe missing piped stdout"));
    };
    let Some(stderr) = child.stderr.take() else {
        return Err(MediaProbeError::internal("ffprobe missing piped stderr"));
    };
    let outcome = tokio::time::timeout(PROBE_TIMEOUT, async {
        tokio::try_join!(
            child.wait(),
            read_probe_output(stdout),
            read_probe_output(stderr)
        )
    })
    .await
    .map_err(|_| MediaProbeError::corrupt("ffprobe failed: timed out"))
    .and_then(|joined| {
        joined.map_err(|error| MediaProbeError::corrupt(format!("ffprobe failed: {error}")))
    });
    let (status, stdout, stderr) = match outcome {
        Ok(finished) => finished,
        Err(error) => {
            // Timed out or rejected oversized output while ffprobe may still be running: kill
            // and reap it here rather than leaving `kill_on_drop` to signal it without a wait.
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(error);
        }
    };
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr);
        let stderr = stderr.trim_matches(is_ecmascript_whitespace);
        let detail = if stderr.is_empty() {
            format!("ffprobe exited ({})", status.code().unwrap_or(-1))
        } else {
            stderr.to_owned()
        };
        return Err(MediaProbeError::corrupt(format!(
            "ffprobe failed: {detail}"
        )));
    }
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

async fn read_probe_output(pipe: impl AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.take((MAX_OUTPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > MAX_OUTPUT_BYTES {
        return Err(std::io::Error::other("output exceeded 4 MiB"));
    }
    Ok(bytes)
}

fn normalize_container_name(raw_format_name: Option<&str>, codec_name: &str) -> String {
    let base = raw_format_name
        .and_then(|name| name.split(',').next())
        .map(|name| name.trim_matches(is_ecmascript_whitespace))
        .unwrap_or("")
        .to_lowercase();
    if base.is_empty() {
        return "unknown".to_owned();
    }
    if base == "iff" && (codec_name.starts_with("dsd_") || codec_name == "dst") {
        return "dsdiff".to_owned();
    }
    match base.as_str() {
        "mov" => "mp4",
        "wv" => "wavpack",
        "mpc8" => "mpc",
        "shn" => "shorten",
        other => other,
    }
    .to_owned()
}

fn parse_bitrate_kbps(raw: Option<&str>) -> Option<i64> {
    let raw = raw?;
    let bits_per_sec: f64 = raw.trim_matches(is_ecmascript_whitespace).parse().ok()?;
    if !bits_per_sec.is_finite() || bits_per_sec <= 0.0 {
        return None;
    }
    let kbps = (bits_per_sec / 1000.0).round() as i64;
    (kbps > 0).then_some(kbps)
}

fn parse_duration_ms(stream_duration: Option<&str>, format_duration: Option<&str>) -> i64 {
    let Some(chosen) = stream_duration.or(format_duration) else {
        return 0;
    };
    let seconds: f64 = chosen
        .trim_matches(is_ecmascript_whitespace)
        .parse()
        .unwrap_or(f64::NAN);
    if !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    (seconds * 1000.0).round().max(0.0) as i64
}
