//! Runtime capability probing for built-in pure-Rust codecs and optional `ffmpeg` / `ffprobe`
//! sidecar binaries.
//!
//! Never searches `PATH` or environment variables; callers pass explicit binary paths.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use rv_core::{
    FormatCapabilityStatus, MediaCodecCapabilities, PlatformAacEncoder, SupportedPlatform,
    TranscodeTargetFormat,
};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

/// Platform OS enum alias matching the capability probing contract.
pub type PlatformOs = SupportedPlatform;

const CAPABILITY_PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_CAPABILITY_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_CAPABILITY_CACHE_ENTRIES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BinaryStamp {
    len: u64,
    modified_ns: Option<i128>,
}

fn binary_stamp(path: &Path) -> Option<BinaryStamp> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let modified_ns = meta
        .modified()
        .ok()
        .map(|t| match t.duration_since(UNIX_EPOCH) {
            Ok(d) => i128::try_from(d.as_nanos()).unwrap_or(i128::MAX),
            Err(e) => -i128::try_from(e.duration().as_nanos()).unwrap_or(i128::MAX),
        });
    Some(BinaryStamp {
        len: meta.len(),
        modified_ns,
    })
}

#[derive(Debug, Clone)]
struct ProbedFfmpegCapabilities {
    present: bool,
    encoders: BTreeSet<String>,
    muxers: BTreeSet<String>,
}

type FfmpegCapCache = HashMap<(PathBuf, BinaryStamp), ProbedFfmpegCapabilities>;
type FfprobeCapCache = HashMap<(PathBuf, BinaryStamp), bool>;

static FFMPEG_CAP_CACHE: OnceLock<Mutex<FfmpegCapCache>> = OnceLock::new();
static FFPROBE_CAP_CACHE: OnceLock<Mutex<FfprobeCapCache>> = OnceLock::new();

/// Probes built-in pure-Rust encoders/decoders and optional `ffmpeg` / `ffprobe` sidecar binaries.
///
/// - Pure-Rust built-ins (`FLAC`, `WAV`, `RF64`, `W64`, `AIFF`, `DSF`, `WavPack-DSD`) are always
///   available without external binaries.
/// - When `ffmpeg_path` points to a working `ffmpeg` executable, runs
///   `ffmpeg -hide_banner -nostdin -encoders` and `-muxers` under a short timeout to detect
///   `libmp3lame`, `libopus`, `libvorbis`, `alac`, `aac`, `aac_at`, `aac_mf`, `wavpack`, etc., and
///   prunes `platform_aac_encoder` according to `platform` (`Darwin` -> `aac_at`,
///   `Win32` -> `aac_mf`, `Linux` -> `None`).
pub fn probe_media_codec_capabilities(
    platform: PlatformOs,
    ffmpeg_path: Option<&Path>,
    ffprobe_path: Option<&Path>,
) -> MediaCodecCapabilities {
    let ffprobe_present = ffprobe_path.is_some_and(probe_ffprobe_binary);
    let ffmpeg_caps = ffmpeg_path.map(probe_ffmpeg_binary);

    let (ffmpeg_present, ffmpeg_encoders, ffmpeg_muxers) = match ffmpeg_caps {
        Some(caps) if caps.present => (true, caps.encoders, caps.muxers),
        _ => (false, BTreeSet::new(), BTreeSet::new()),
    };

    let platform_aac_encoder = if ffmpeg_present {
        match platform {
            SupportedPlatform::Darwin if ffmpeg_encoders.contains("aac_at") => {
                Some(PlatformAacEncoder::AppleAudioToolbox)
            }
            SupportedPlatform::Win32 if ffmpeg_encoders.contains("aac_mf") => {
                Some(PlatformAacEncoder::WindowsMediaFoundation)
            }
            SupportedPlatform::Darwin | SupportedPlatform::Win32 | SupportedPlatform::Linux => None,
        }
    } else {
        None
    };

    MediaCodecCapabilities {
        ffmpeg_present,
        ffprobe_present,
        pure_rust_flac_encoder: true,
        pure_rust_pcm_encoder: true,
        pure_rust_dsf_encoder: true,
        platform_aac_encoder,
        ffmpeg_encoders,
        ffmpeg_muxers,
    }
}

/// Returns all [`TranscodeTargetFormat`] variants currently ready to encode given `caps`,
/// checking specific detected `ffmpeg_encoders` when encoder inventory is populated.
pub fn available_transcode_formats(caps: &MediaCodecCapabilities) -> Vec<TranscodeTargetFormat> {
    const ALL_FORMATS: [TranscodeTargetFormat; 9] = [
        TranscodeTargetFormat::Flac,
        TranscodeTargetFormat::Alac,
        TranscodeTargetFormat::WavPack,
        TranscodeTargetFormat::WavRf64,
        TranscodeTargetFormat::Aiff,
        TranscodeTargetFormat::Wave64,
        TranscodeTargetFormat::Dsf,
        TranscodeTargetFormat::Aac,
        TranscodeTargetFormat::Opus,
    ];
    let mut out = Vec::with_capacity(10);
    for fmt in ALL_FORMATS {
        if is_target_format_available(caps, fmt) {
            out.push(fmt);
        }
    }
    if is_target_format_available(caps, TranscodeTargetFormat::Mp3) {
        out.push(TranscodeTargetFormat::Mp3);
    }
    out
}

fn is_target_format_available(
    caps: &MediaCodecCapabilities,
    format: TranscodeTargetFormat,
) -> bool {
    if caps.format_status(format) != FormatCapabilityStatus::Available {
        return false;
    }
    if caps.ffmpeg_encoders.is_empty() {
        return true;
    }
    match format {
        TranscodeTargetFormat::Flac => {
            caps.pure_rust_flac_encoder || caps.ffmpeg_encoders.contains("flac")
        }
        TranscodeTargetFormat::WavRf64
        | TranscodeTargetFormat::Aiff
        | TranscodeTargetFormat::Wave64 => caps.pure_rust_pcm_encoder,
        TranscodeTargetFormat::Dsf => caps.pure_rust_dsf_encoder,
        TranscodeTargetFormat::Alac => caps.ffmpeg_encoders.contains("alac"),
        TranscodeTargetFormat::WavPack => {
            caps.pure_rust_dsf_encoder && caps.ffmpeg_encoders.contains("wavpack")
                || caps.ffmpeg_encoders.contains("wavpack")
        }
        TranscodeTargetFormat::Aac => {
            caps.platform_aac_encoder.is_some() || caps.ffmpeg_encoders.contains("aac")
        }
        TranscodeTargetFormat::Opus => {
            caps.ffmpeg_encoders.contains("libopus") || caps.ffmpeg_encoders.contains("opus")
        }
        TranscodeTargetFormat::Mp3 => {
            caps.ffmpeg_encoders.contains("libmp3lame") || caps.ffmpeg_encoders.contains("mp3_mf")
        }
    }
}

fn probe_ffprobe_binary(ffprobe_path: &Path) -> bool {
    let Some(stamp) = binary_stamp(ffprobe_path) else {
        return false;
    };
    let key = (ffprobe_path.to_path_buf(), stamp);
    let cache = FFPROBE_CAP_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(&cached) = cache
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(&key)
    {
        return cached;
    }

    let binary = ffprobe_path.to_path_buf();
    let ok =
        run_in_probe_runtime(
            async move { run_sidecar_command(&binary, &["-version"]).await.is_some() },
        )
        .unwrap_or(false);

    let mut guard = cache.lock().unwrap_or_else(|poison| poison.into_inner());
    if guard.len() >= MAX_CAPABILITY_CACHE_ENTRIES {
        guard.clear();
    }
    guard.insert(key, ok);
    ok
}

fn probe_ffmpeg_binary(ffmpeg_path: &Path) -> ProbedFfmpegCapabilities {
    let Some(stamp) = binary_stamp(ffmpeg_path) else {
        return ProbedFfmpegCapabilities {
            present: false,
            encoders: BTreeSet::new(),
            muxers: BTreeSet::new(),
        };
    };
    let key = (ffmpeg_path.to_path_buf(), stamp);
    let cache = FFMPEG_CAP_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(cached) = cache
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(&key)
        .cloned()
    {
        return cached;
    }

    let binary = ffmpeg_path.to_path_buf();
    let probed = run_in_probe_runtime(async move {
        let (enc_out, mux_out) = tokio::join!(
            run_sidecar_command(&binary, &["-hide_banner", "-nostdin", "-encoders"]),
            run_sidecar_command(&binary, &["-hide_banner", "-nostdin", "-muxers"]),
        );
        let Some(enc_bytes) = enc_out else {
            return ProbedFfmpegCapabilities {
                present: false,
                encoders: BTreeSet::new(),
                muxers: BTreeSet::new(),
            };
        };
        let encoders = parse_ffmpeg_audio_encoders(&enc_bytes);
        let muxers = mux_out
            .as_deref()
            .map_or_else(BTreeSet::new, parse_ffmpeg_muxers);
        ProbedFfmpegCapabilities {
            present: true,
            encoders,
            muxers,
        }
    })
    .unwrap_or(ProbedFfmpegCapabilities {
        present: false,
        encoders: BTreeSet::new(),
        muxers: BTreeSet::new(),
    });

    let mut guard = cache.lock().unwrap_or_else(|poison| poison.into_inner());
    if guard.len() >= MAX_CAPABILITY_CACHE_ENTRIES {
        guard.clear();
    }
    guard.insert(key, probed.clone());
    probed
}

fn run_in_probe_runtime<T, F>(fut: F) -> Option<T>
where
    T: Send + 'static,
    F: std::future::Future<Output = T> + Send + 'static,
{
    let handle = thread::Builder::new()
        .name("rv-codec-cap-probe".to_owned())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
                .ok()?;
            Some(runtime.block_on(fut))
        })
        .ok()?;
    handle.join().ok().flatten()
}

async fn run_sidecar_command(binary: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut cmd = Command::new(binary);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let stderr = child.stderr.take()?;

    let outcome = tokio::time::timeout(CAPABILITY_PROBE_TIMEOUT, async {
        tokio::try_join!(child.wait(), read_bounded(stdout), read_bounded(stderr),)
    })
    .await;

    match outcome {
        Ok(Ok((status, stdout_bytes, _stderr_bytes))) if status.success() => Some(stdout_bytes),
        _ => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            None
        }
    }
}

async fn read_bounded(pipe: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.take((MAX_CAPABILITY_OUTPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > MAX_CAPABILITY_OUTPUT_BYTES {
        return Err(io::Error::other("capability probe output exceeded 4 MiB"));
    }
    Ok(bytes)
}

/// Parses `ffmpeg -hide_banner -encoders` output and extracts all audio encoder identifiers.
pub(crate) fn parse_ffmpeg_audio_encoders(bytes: &[u8]) -> BTreeSet<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut in_table = false;
    let mut encoders = BTreeSet::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if !in_table {
            if trimmed.len() >= 2 && trimmed.bytes().all(|b| b == b'-') {
                in_table = true;
            }
            continue;
        }
        let mut fields = trimmed.split_whitespace();
        let Some(flags) = fields.next() else {
            continue;
        };
        let Some(name) = fields.next() else {
            continue;
        };
        if name == "=" {
            continue;
        }
        if flags.starts_with('A') {
            let normalized = name.trim().to_ascii_lowercase();
            if !normalized.is_empty() {
                encoders.insert(normalized);
            }
        }
    }
    encoders
}

/// Parses `ffmpeg -hide_banner -muxers` output and extracts all muxer identifiers (`E` flag).
pub(crate) fn parse_ffmpeg_muxers(bytes: &[u8]) -> BTreeSet<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut in_table = false;
    let mut muxers = BTreeSet::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if !in_table {
            if trimmed.len() >= 2 && trimmed.bytes().all(|b| b == b'-') {
                in_table = true;
            }
            continue;
        }
        let mut fields = trimmed.split_whitespace();
        let Some(flags) = fields.next() else {
            continue;
        };
        let Some(names) = fields.next() else {
            continue;
        };
        if names == "=" {
            continue;
        }
        if flags.contains('E') {
            for name in names.split(',') {
                let normalized = name.trim().to_ascii_lowercase();
                if !normalized.is_empty() {
                    muxers.insert(normalized);
                }
            }
        }
    }
    muxers
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn parses_ffmpeg_encoders_and_muxers_tables() {
        let sample_encoders = b"\
Encoders:
 V..... = Video
 A..... = Audio
 S..... = Subtitle
 ------
 V....D libx264              libx264 H.264 / AVC
 A....D aac                  AAC (Advanced Audio Coding)
 A....D aac_at               aac (AudioToolbox) (codec aac)
 A....D aac_mf               AAC via MediaFoundation (codec aac)
 A....D alac                 ALAC (Apple Lossless Audio Codec)
 A....D flac                 FLAC (Free Lossless Audio Codec)
 A....D libmp3lame           libmp3lame MP3 (MPEG audio layer 3) (codec mp3)
 A....D libopus              libopus Opus (codec opus)
 A....D libvorbis            libvorbis (codec vorbis)
 A....D wavpack              WavPack
";
        let encoders = parse_ffmpeg_audio_encoders(sample_encoders);
        for expected in [
            "aac",
            "aac_at",
            "aac_mf",
            "alac",
            "flac",
            "libmp3lame",
            "libopus",
            "libvorbis",
            "wavpack",
        ] {
            assert!(encoders.contains(expected), "missing encoder {expected}");
        }
        assert!(!encoders.contains("libx264"));

        let sample_muxers = b"\
File formats:
 D. = Demuxing supported
 .E = Muxing supported
 --
 DE flac            raw FLAC
  E ipod            iPod H.264 MP4 (MPEG-4 Part 14)
 DE mp3             MP2/3 (MPEG audio layer 2/3)
 DE ogg,opus        Ogg
  D ape             Monkey's Audio
";
        let muxers = parse_ffmpeg_muxers(sample_muxers);
        assert!(muxers.contains("flac"));
        assert!(muxers.contains("ipod"));
        assert!(muxers.contains("mp3"));
        assert!(muxers.contains("ogg"));
        assert!(muxers.contains("opus"));
        assert!(!muxers.contains("ape"));
    }

    #[test]
    fn missing_binaries_keep_pure_rust_builtins_available() {
        let dir = TempDir::new().unwrap();
        let missing_ffmpeg = dir.path().join("no-such-ffmpeg");
        let missing_ffprobe = dir.path().join("no-such-ffprobe");

        let caps = probe_media_codec_capabilities(
            SupportedPlatform::Darwin,
            Some(&missing_ffmpeg),
            Some(&missing_ffprobe),
        );
        assert!(!caps.ffmpeg_present);
        assert!(!caps.ffprobe_present);
        assert!(caps.pure_rust_flac_encoder);
        assert!(caps.pure_rust_pcm_encoder);
        assert!(caps.pure_rust_dsf_encoder);
        assert_eq!(caps.platform_aac_encoder, None);

        let formats = available_transcode_formats(&caps);
        assert!(formats.contains(&TranscodeTargetFormat::Flac));
        assert!(formats.contains(&TranscodeTargetFormat::WavRf64));
        assert!(formats.contains(&TranscodeTargetFormat::Aiff));
        assert!(formats.contains(&TranscodeTargetFormat::Wave64));
        assert!(formats.contains(&TranscodeTargetFormat::Dsf));
        assert!(!formats.contains(&TranscodeTargetFormat::Mp3));
        assert!(!formats.contains(&TranscodeTargetFormat::Opus));
        assert!(!formats.contains(&TranscodeTargetFormat::Aac));
        assert!(!formats.contains(&TranscodeTargetFormat::Alac));
    }

    #[cfg(unix)]
    #[test]
    fn probes_mock_ffmpeg_and_prunes_platform_aac_by_os() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new().unwrap();
        let mock_ffmpeg = dir.path().join("ffmpeg");
        let mock_ffprobe = dir.path().join("ffprobe");

        let ffmpeg_script = "\
#!/bin/sh
for arg in \"$@\"; do
  if [ \"$arg\" = \"-encoders\" ]; then
    echo \"Encoders:\"
    echo \" ------\"
    echo \" A....D aac           AAC\"
    echo \" A....D aac_at        AudioToolbox AAC\"
    echo \" A....D aac_mf        MediaFoundation AAC\"
    echo \" A....D alac          ALAC\"
    echo \" A....D libmp3lame    LAME MP3\"
    echo \" A....D libopus       Opus\"
    echo \" A....D libvorbis     Vorbis\"
    echo \" A....D wavpack       WavPack\"
    exit 0
  fi
  if [ \"$arg\" = \"-muxers\" ]; then
    echo \"File formats:\"
    echo \" --\"
    echo \"  E ipod              MP4\"
    echo \" DE mp3               MP3\"
    echo \" DE opus              Opus\"
    exit 0
  fi
done
exit 1
";
        fs::write(&mock_ffmpeg, ffmpeg_script).unwrap();
        fs::set_permissions(&mock_ffmpeg, fs::Permissions::from_mode(0o755)).unwrap();

        fs::write(
            &mock_ffprobe,
            "#!/bin/sh\necho 'ffprobe version mock'\nexit 0\n",
        )
        .unwrap();
        fs::set_permissions(&mock_ffprobe, fs::Permissions::from_mode(0o755)).unwrap();

        let darwin_caps = probe_media_codec_capabilities(
            SupportedPlatform::Darwin,
            Some(&mock_ffmpeg),
            Some(&mock_ffprobe),
        );
        assert!(darwin_caps.ffmpeg_present);
        assert!(darwin_caps.ffprobe_present);
        assert_eq!(
            darwin_caps.platform_aac_encoder,
            Some(PlatformAacEncoder::AppleAudioToolbox)
        );
        assert!(darwin_caps.ffmpeg_encoders.contains("libmp3lame"));
        assert!(darwin_caps.ffmpeg_encoders.contains("libopus"));
        assert!(darwin_caps.ffmpeg_encoders.contains("libvorbis"));
        assert!(darwin_caps.ffmpeg_encoders.contains("alac"));
        assert!(darwin_caps.ffmpeg_encoders.contains("aac"));

        let win_caps = probe_media_codec_capabilities(
            SupportedPlatform::Win32,
            Some(&mock_ffmpeg),
            Some(&mock_ffprobe),
        );
        assert_eq!(
            win_caps.platform_aac_encoder,
            Some(PlatformAacEncoder::WindowsMediaFoundation)
        );

        let linux_caps = probe_media_codec_capabilities(
            SupportedPlatform::Linux,
            Some(&mock_ffmpeg),
            Some(&mock_ffprobe),
        );
        assert_eq!(linux_caps.platform_aac_encoder, None);
        let linux_formats = available_transcode_formats(&linux_caps);
        assert!(linux_formats.contains(&TranscodeTargetFormat::Aac));
        assert!(linux_formats.contains(&TranscodeTargetFormat::Mp3));
        assert!(linux_formats.contains(&TranscodeTargetFormat::Opus));
        assert!(linux_formats.contains(&TranscodeTargetFormat::Alac));
    }
}
