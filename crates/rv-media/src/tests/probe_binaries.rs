use std::fs;
#[cfg(unix)]
use std::io::Write;
use std::path::{Path, PathBuf};

use super::common::{Scratch, build_pcm_caf_bytes, synth_library};
use crate::binaries::{
    BinaryResolveOptions, BundledMediaTool, get_tool_versions, resolve_binary_filename,
    resolve_binary_triple, resolve_bundled_binary, resolve_ffmpeg_binary, resolve_ffprobe_binary,
    with_env_override,
};
use crate::probe::{MediaProbeErrorCode, probe_audio_file};
use crate::taglib_worktree;

#[test]
fn triples_filenames_env_and_path_fallback() {
    assert_eq!(
        resolve_binary_triple("darwin", "arm64").unwrap(),
        "aarch64-apple-darwin"
    );
    assert_eq!(
        resolve_binary_triple("macos", "aarch64").unwrap(),
        "aarch64-apple-darwin"
    );
    assert_eq!(
        resolve_binary_triple("darwin", "x64").unwrap(),
        "x86_64-apple-darwin"
    );
    assert_eq!(
        resolve_binary_triple("win32", "x64").unwrap(),
        "x86_64-pc-windows-msvc"
    );
    assert_eq!(
        resolve_binary_triple("windows", "x86_64").unwrap(),
        "x86_64-pc-windows-msvc"
    );
    assert_eq!(
        resolve_binary_triple("win32", "arm64").unwrap(),
        "aarch64-pc-windows-msvc"
    );
    assert_eq!(
        resolve_binary_triple("linux", "x64").unwrap(),
        "x86_64-unknown-linux-gnu"
    );
    assert_eq!(
        resolve_binary_triple("linux", "aarch64").unwrap(),
        "aarch64-unknown-linux-gnu"
    );
    assert!(
        resolve_binary_triple("freebsd", "x64")
            .unwrap_err()
            .to_string()
            .contains("Unsupported platform/architecture")
    );
    assert_eq!(
        resolve_binary_filename(BundledMediaTool::Ffmpeg, "aarch64-apple-darwin", "darwin"),
        "ffmpeg-aarch64-apple-darwin"
    );
    assert_eq!(
        resolve_binary_filename(BundledMediaTool::Ffprobe, "x86_64-pc-windows-msvc", "win32"),
        "ffprobe-x86_64-pc-windows-msvc.exe"
    );
    assert_eq!(
        resolve_binary_filename(
            BundledMediaTool::Ffmpeg,
            "x86_64-pc-windows-msvc",
            "windows"
        ),
        "ffmpeg-x86_64-pc-windows-msvc.exe"
    );

    let ffmpeg_path = resolve_ffmpeg_binary().unwrap();
    let ffprobe_path = resolve_ffprobe_binary().unwrap();
    assert!(ffmpeg_path.is_file());
    assert!(ffprobe_path.is_file());

    let scratch = Scratch::new();
    let resources = scratch.path("res");
    let triple = resolve_binary_triple(std::env::consts::OS, std::env::consts::ARCH).unwrap();
    let filename = resolve_binary_filename(BundledMediaTool::Ffprobe, triple, std::env::consts::OS);
    fs::create_dir_all(resources.join("binaries")).unwrap();
    fs::write(resources.join("binaries").join(&filename), b"stub").unwrap();

    let from_resources = with_env_override(
        &[("RV_FFPROBE_PATH", None), ("RV_RESOURCES_PATH", None)],
        || {
            resolve_bundled_binary(
                BundledMediaTool::Ffprobe,
                &BinaryResolveOptions {
                    resources_path: Some(resources.clone()),
                    ..BinaryResolveOptions::default()
                },
            )
            .unwrap()
        },
    );
    assert_eq!(from_resources, resources.join("binaries").join(&filename));

    let missing = with_env_override(
        &[("RV_FFPROBE_PATH", None), ("RV_RESOURCES_PATH", None)],
        || {
            resolve_bundled_binary(
                BundledMediaTool::Ffprobe,
                &BinaryResolveOptions {
                    fallback_dirs: Some(vec![scratch.path("empty")]),
                    allow_path_fallback: true,
                    ..BinaryResolveOptions::default()
                },
            )
        },
    );
    assert!(missing.unwrap_err().to_string().contains("not found"));

    let override_path = scratch.path("explicit-ffprobe");
    let overridden = with_env_override(
        &[("RV_FFPROBE_PATH", Some(override_path.to_str().unwrap()))],
        || {
            resolve_bundled_binary(BundledMediaTool::Ffprobe, &BinaryResolveOptions::default())
                .unwrap()
        },
    );
    assert_eq!(overridden, override_path);

    let version_pattern = regex::Regex::new(
        r"^(?:n?[0-9]+\.[0-9]+(?:\.[0-9]+)?|N-[0-9]+-g[0-9a-f]+|[0-9]{4}-[0-9]{2}-[0-9]{2}-git-[0-9a-f]+)(?:[-+~][A-Za-z0-9._+~-]+)?$",
    ).unwrap();
    let versions = get_tool_versions();
    for version in [versions.ffmpeg, versions.ffprobe] {
        let version = version.expect("installed media tool must report a version");
        assert!(
            version_pattern.is_match(&version),
            "Invalid media tool version: {version}"
        );
    }
}

#[tokio::test]
async fn probes_containers_caf_and_file_failures() {
    let scratch = Scratch::new();
    let seed = synth_library(scratch.dir.path());
    let cases = [
        ("track.flac", "flac", "flac"),
        ("track.mp3", "mp3", "mp3"),
        ("track-aac.m4a", "mp4", "aac"),
        ("track-alac.m4a", "mp4", "alac"),
        ("track.opus", "ogg", "opus"),
        ("track.aiff", "aiff", "pcm_s16be"),
        ("track-24.wav", "wav", "pcm_s24le"),
        ("track-u8.wav", "wav", "pcm_u8"),
        ("track-f64.wav", "wav", "pcm_f64le"),
        ("track-24.flac", "flac", "flac"),
    ];
    for (name, container, codec) in cases {
        let info = probe_audio_file(&scratch.path(name), None).await.unwrap();
        assert_eq!(info.container, container, "{name}");
        assert_eq!(info.codec, codec, "{name}");
        assert!(info.sample_rate.unwrap_or(0) > 0, "{name}");
    }
    if scratch.path("track.wv").is_file() {
        let info = probe_audio_file(&scratch.path("track.wv"), None)
            .await
            .unwrap();
        assert_eq!(info.container, "wavpack");
        assert_eq!(info.codec, "wavpack");
        assert!(info.sample_rate.unwrap_or(0) > 0);
    }
    let flac24 = probe_audio_file(&scratch.path("track-24.flac"), None)
        .await
        .unwrap();
    assert_eq!(flac24.container, "flac");
    assert_eq!(flac24.bit_depth, Some(24));
    let u8 = probe_audio_file(&scratch.path("track-u8.wav"), None)
        .await
        .unwrap();
    assert_eq!(u8.bit_depth, Some(8));
    let f64 = probe_audio_file(&scratch.path("track-f64.wav"), None)
        .await
        .unwrap();
    assert_eq!(f64.bit_depth, Some(64));

    let caf = scratch.path("real-pcm16.caf");
    fs::write(&caf, build_pcm_caf_bytes(4410)).unwrap();
    let caf_info = probe_audio_file(&caf, None).await.unwrap();
    assert_eq!(caf_info.container, "caf");
    assert_eq!(caf_info.codec, "pcm_s16be");
    assert_eq!(caf_info.bit_depth, Some(16));
    assert_eq!(
        caf_info.tags.get("TITLE").map(String::as_str),
        Some("CAF Title")
    );

    let empty = scratch.path("empty-pcm16.caf");
    fs::write(&empty, build_pcm_caf_bytes(0)).unwrap();
    let empty_info = probe_audio_file(&empty, None).await.unwrap();
    assert_eq!(empty_info.container, "caf");
    assert_eq!(empty_info.duration_ms, 0);

    let dash = scratch.path("-leading-dash.mp3");
    fs::copy(scratch.path("track.mp3"), &dash).unwrap();
    let dash_info = probe_audio_file(&dash, None).await.unwrap();
    assert_eq!(dash_info.container, "mp3");
    assert!(dash_info.duration_ms > 100);

    let empty_path = probe_audio_file(Path::new(""), None).await.unwrap_err();
    assert_eq!(empty_path.code, MediaProbeErrorCode::Io);
    let missing = probe_audio_file(&scratch.path("missing.flac"), None)
        .await
        .unwrap_err();
    assert_eq!(missing.code, MediaProbeErrorCode::Io);

    fs::write(scratch.path("fault-empty.mp3"), b"").unwrap();
    let corrupt = probe_audio_file(&scratch.path("fault-empty.mp3"), None)
        .await
        .unwrap_err();
    assert_eq!(corrupt.code, MediaProbeErrorCode::Corrupt);
    fs::write(scratch.path("fault-truncated.flac"), b"fLaC").unwrap();
    let truncated = probe_audio_file(&scratch.path("fault-truncated.flac"), None)
        .await
        .unwrap_err();
    assert_eq!(truncated.code, MediaProbeErrorCode::Corrupt);
    assert!(seed.is_file());
}

#[tokio::test]
#[cfg(unix)]
async fn ffprobe_stubs_cover_process_failures_and_container_aliases() {
    let scratch = Scratch::new();
    let dash = scratch.path("-test.mp3");
    fs::write(&dash, b"fixture").unwrap();

    assert_eq!(
        probe_audio_file(&dash, Some(Path::new("/usr/bin/true")))
            .await
            .unwrap_err()
            .code,
        MediaProbeErrorCode::Corrupt
    );
    assert_eq!(
        probe_audio_file(&dash, Some(Path::new("/usr/bin/false")))
            .await
            .unwrap_err()
            .code,
        MediaProbeErrorCode::Corrupt
    );

    let empty_stub = write_stub(&scratch, "probe-empty.sh", "{}");
    assert_eq!(
        probe_audio_file(&dash, Some(&empty_stub))
            .await
            .unwrap_err()
            .code,
        MediaProbeErrorCode::Corrupt
    );
    let fallback = write_stub(
        &scratch,
        "probe-fallback.sh",
        r#"{"format":{},"streams":[{"codec_type":"video","bit_rate":"abc"},{"codec_type":"other","bit_rate":"100","duration":"-5"}]}"#,
    );
    let fallback_info = probe_audio_file(&dash, Some(&fallback)).await.unwrap();
    assert_eq!(fallback_info.container, "unknown");
    assert_eq!(fallback_info.codec, "unknown");
    assert_eq!(fallback_info.bitrate, None);
    assert_eq!(fallback_info.duration_ms, 0);
    let dst = write_stub(
        &scratch,
        "probe-dst.sh",
        r#"{"format":{"format_name":"iff","bit_rate":"0","duration":"1.5"},"streams":[{"codec_type":"audio","codec_name":"dst"}]}"#,
    );
    let dst_info = probe_audio_file(&dash, Some(&dst)).await.unwrap();
    assert_eq!(dst_info.container, "dsdiff");
    assert_eq!(dst_info.bit_depth, Some(1));
    assert_eq!(dst_info.bitrate, None);
    assert_eq!(dst_info.duration_ms, 1500);
    for (script, format_name, codec, container) in [
        ("probe-alias-mov.sh", "mov", "aac", "mp4"),
        ("probe-alias-wv.sh", "wv", "wavpack", "wavpack"),
        ("probe-alias-mpc8.sh", "mpc8", "mpc8", "mpc"),
        ("probe-alias-shn.sh", "shn", "shorten", "shorten"),
    ] {
        let stub = write_stub(
            &scratch,
            script,
            &format!(
                r#"{{"format":{{"format_name":"{format_name}","duration":"1.0"}},"streams":[{{"codec_type":"audio","codec_name":"{codec}","sample_rate":"44100"}}]}}"#
            ),
        );
        let info = probe_audio_file(&dash, Some(&stub)).await.unwrap();
        assert_eq!(info.container, container, "{format_name}");
    }
}

#[cfg(unix)]
fn write_stub(scratch: &Scratch, name: &str, payload: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = scratch.path(name);
    let mut file = fs::File::create(&path).unwrap();
    writeln!(file, "#!/bin/sh").unwrap();
    writeln!(file, "printf '%s' '{}'", payload).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[tokio::test]
#[cfg(unix)]
async fn ffprobe_validates_optional_types_and_merges_tags_in_source_order() {
    let scratch = Scratch::new();
    let input = scratch.path("dummy.wav");
    fs::write(&input, b"fixture").unwrap();
    let stub = write_stub(
        &scratch,
        "good.sh",
        r#"{"format":{"format_name":"mov,mp4","duration":" 0.625 ","bit_rate":" 255500 ","tags":{"title":"format","artist":"keep","comment":"discard","comment":""}},"streams":[{"codec_type":"video"},{"codec_type":"audio","codec_name":"AAC","sample_rate":"\ufeff48000","bits_per_raw_sample":"24 bits","tags":{"title":"first","TITLE":"last","title":"overwrite raw key","ARTIST":"discard","ARTIST":"","\ufeffgenre":"test","album":"discard","album":""}}]}"#,
    );
    let result = probe_audio_file(&input, Some(&stub)).await.unwrap();
    assert_eq!(result.codec, "aac");
    assert_eq!(result.container, "mp4");
    assert_eq!(result.duration_ms, 625);
    assert_eq!(result.bitrate, Some(256));
    assert_eq!(result.sample_rate, Some(48_000));
    assert_eq!(result.bit_depth, Some(24));
    assert_eq!(result.tags["TITLE"], "last");
    assert_eq!(result.tags["ARTIST"], "keep");
    assert_eq!(result.tags["GENRE"], "test");
    assert!(!result.tags.contains_key("ALBUM"));
    assert!(!result.tags.contains_key("COMMENT"));
    for payload in [
        r#"[]"#,
        r#"{"format":[],"streams":[{}]}"#,
        r#"{"streams":[[]]}"#,
        r#"{"format":null,"streams":[{}]}"#,
        r#"{"streams":[{"sample_rate":48000}]}"#,
        r#"{"streams":[{"channels":2.5}]}"#,
        r#"{"streams":[{"codec_name":null}]}"#,
        r#"{"streams":[{"tags":{"TITLE":123}}]}"#,
    ] {
        let stub = write_stub(&scratch, "bad.sh", payload);
        let error = probe_audio_file(&input, Some(&stub)).await.unwrap_err();
        assert_eq!(error.code, MediaProbeErrorCode::Corrupt, "{payload}");
        assert!(error.message.contains("Invalid ffprobe JSON output"));
    }
    let error = probe_audio_file(&input, Some(&scratch.path("missing-ffprobe")))
        .await
        .unwrap_err();
    assert_eq!(error.code, MediaProbeErrorCode::Corrupt);
}

#[tokio::test]
#[cfg(unix)]
async fn ffprobe_bounds_both_streams_before_waiting_for_process_exit() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    let scratch = Scratch::new();
    let input = scratch.path("dummy.wav");
    fs::write(&input, b"fixture").unwrap();
    let pid_file = scratch.path("ffprobe.pid");
    for redirect in ["", " >&2"] {
        let stub = scratch.path("large.sh");
        fs::write(
            &stub,
            format!(
                "#!/bin/sh\nprintf '%s' \"$$\" > '{}'\nhead -c 4194305 /dev/zero{redirect}\nexec sleep 20\n",
                pid_file.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        // The stub outlives the 15 s probe timeout, so a probe that waited for its exit would
        // report "timed out" rather than the 4 MiB bound; the outer timeout only catches hangs.
        let error = tokio::time::timeout(
            Duration::from_secs(60),
            probe_audio_file(&input, Some(&stub)),
        )
        .await
        .expect("ffprobe probe hung")
        .unwrap_err();
        assert_eq!(error.code, MediaProbeErrorCode::Corrupt);
        assert!(error.message.contains("4 MiB"), "{}", error.message);
        // The rejected ffprobe was killed and reaped before the probe returned
        // (`kill -0` still succeeds for an unreaped zombie).
        let pid = fs::read_to_string(&pid_file).unwrap();
        assert!(
            !std::process::Command::new("/bin/kill")
                .args(["-0", pid.trim()])
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success(),
            "ffprobe stub {pid} outlived the probe"
        );
    }
}

fn taglib_fixtures(root: &Path) -> PathBuf {
    taglib_worktree::taglib_source(root, std::env::var_os("RV_TAGLIB_SOURCE_DIR").as_deref())
        .expect("complete and pinned TagLib source")
        .join("tests/data")
}

#[test]
fn taglib_source_resolution_requires_headers_and_a_pinned_main_worktree() {
    fn git(dir: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=nonexistent",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    let scratch = Scratch::new();
    let root = scratch.path("main");
    let source = root.join("taglib");
    let header = source.join("3rdparty/utfcpp/source/utf8.h");
    fs::create_dir_all(header.parent().unwrap()).unwrap();
    fs::write(&header, []).unwrap();
    fs::write(source.join("CMakeLists.txt"), []).unwrap();
    git(&source, &["init", "-q"]);
    git(&source, &["add", "."]);
    git(&source, &["commit", "-qm", "pinned sources"]);
    let pin = git(&source, &["rev-parse", "HEAD"]);
    git(&root, &["init", "-q"]);
    git(
        &root,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{pin},taglib"),
        ],
    );
    git(&root, &["commit", "-qm", "pin TagLib"]);
    assert_eq!(
        taglib_worktree::taglib_source(&root, None).unwrap(),
        crate::support::canonicalize(&source).unwrap()
    );
    let linked = scratch.path("linked");
    git(
        &root,
        &["worktree", "add", "--detach", linked.to_str().unwrap()],
    );
    fs::create_dir_all(linked.join("taglib/tests/data")).unwrap();
    fs::write(linked.join("taglib/CMakeLists.txt"), []).unwrap();
    assert_eq!(
        taglib_worktree::taglib_source(&linked, None).unwrap(),
        crate::support::canonicalize(&source).unwrap()
    );
    let explicit = linked.join("source override");
    fs::create_dir_all(explicit.join("3rdparty/utfcpp/source")).unwrap();
    fs::write(explicit.join("CMakeLists.txt"), []).unwrap();
    let override_path = std::ffi::OsStr::new("source override");
    assert!(taglib_worktree::taglib_source(&linked, Some(override_path)).is_err());
    fs::write(explicit.join("3rdparty/utfcpp/source/utf8.h"), []).unwrap();
    assert_eq!(
        taglib_worktree::taglib_source(&linked, Some(override_path)).unwrap(),
        crate::support::canonicalize(&explicit).unwrap()
    );
    fs::remove_file(&header).unwrap();
    assert!(taglib_worktree::taglib_source(&linked, None).is_err());
    fs::write(&header, []).unwrap();
    fs::write(source.join("CMakeLists.txt"), "uncommitted source").unwrap();
    assert!(taglib_worktree::taglib_source(&linked, None).is_err());
    fs::write(source.join("CMakeLists.txt"), []).unwrap();
    git(
        &source,
        &[
            "commit",
            "--allow-empty",
            "-qm",
            "unrelated source revision",
        ],
    );
    assert!(
        taglib_worktree::taglib_source(&linked, None)
            .unwrap_err()
            .contains(&pin)
    );
}

#[tokio::test]
async fn ffprobe_reads_legacy_reference_audio_formats() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fixtures = taglib_fixtures(&root);
    assert!(
        fixtures.is_dir(),
        "TagLib test fixtures are missing at {}",
        fixtures.display()
    );
    for (name, container, codec, bit_depth) in [
        ("empty10ms.dff", "dsdiff", "dsd_msbf", Some(8)),
        ("empty10ms.dsf", "dsf", "dsd_lsbf_planar", Some(8)),
        ("2sec-silence.shn", "shorten", "shorten", None),
        ("dsd_stereo.wv", "wavpack", "wavpack", Some(8)),
        ("click.mpc", "mpc", "musepack7", None),
    ] {
        let info = probe_audio_file(&fixtures.join(name), None).await.unwrap();
        assert_eq!(
            (info.container.as_str(), info.codec.as_str()),
            (container, codec),
            "{name}"
        );
        assert!(info.sample_rate.is_some_and(|rate| rate > 0), "{name}");
        assert_eq!(info.bit_depth, bit_depth, "{name}");
    }
}

#[tokio::test]
async fn pure_rust_rf64_and_w64_probe_succeeds_without_ffprobe() {
    use rv_codec::{AudioStreamEncoder, SampleBuffer, open_w64_encoder};
    use rv_core::{AudioSampleFormat, AudioStreamSpec};

    let scratch = Scratch::new();
    let missing_ffprobe = scratch.path("nonexistent-ffprobe-binary");

    // 1. Sony Wave64 (.w64) written via pure-Rust encoder, probed with absent ffprobe.
    let w64_path = scratch.path("pure.w64");
    let mut w64_enc: Box<dyn AudioStreamEncoder> = open_w64_encoder(
        &w64_path,
        AudioStreamSpec {
            sample_rate: 96_000,
            channels: 2,
            bits_per_sample: Some(24),
            sample_format: AudioSampleFormat::S24,
        },
    )
    .unwrap();
    w64_enc
        .write_block(&SampleBuffer::S24(vec![0_i32; 48_000 * 2]))
        .unwrap();
    w64_enc.finalize().unwrap();

    let w64_info = probe_audio_file(&w64_path, Some(&missing_ffprobe))
        .await
        .expect("pure-Rust W64 probe must succeed without ffprobe");
    assert_eq!(w64_info.container, "w64");
    assert_eq!(w64_info.codec, "pcm_s24le");
    assert_eq!(w64_info.sample_rate, Some(96_000));
    assert_eq!(w64_info.channels, Some(2));
    assert_eq!(w64_info.bit_depth, Some(24));
    assert_eq!(w64_info.duration_ms, 500);

    // 2. EBU RF64 (.rf64) header probed with absent ffprobe.
    let rf64_path = scratch.path("pure.rf64");
    let frames = 44_100_u64;
    let data_bytes = frames * 4;
    let riff_bytes = 36 + 36 + data_bytes;
    let mut rf64 = Vec::with_capacity(usize::try_from(riff_bytes + 8).unwrap());
    rf64.extend_from_slice(b"RF64");
    rf64.extend_from_slice(&0xFFFF_FFFF_u32.to_le_bytes());
    rf64.extend_from_slice(b"WAVE");
    rf64.extend_from_slice(b"ds64");
    rf64.extend_from_slice(&28_u32.to_le_bytes());
    rf64.extend_from_slice(&riff_bytes.to_le_bytes());
    rf64.extend_from_slice(&data_bytes.to_le_bytes());
    rf64.extend_from_slice(&frames.to_le_bytes());
    rf64.extend_from_slice(&0_u32.to_le_bytes());
    rf64.extend_from_slice(b"fmt ");
    rf64.extend_from_slice(&16_u32.to_le_bytes());
    rf64.extend_from_slice(&1_u16.to_le_bytes());
    rf64.extend_from_slice(&2_u16.to_le_bytes());
    rf64.extend_from_slice(&44_100_u32.to_le_bytes());
    rf64.extend_from_slice(&(44_100_u32 * 4).to_le_bytes());
    rf64.extend_from_slice(&4_u16.to_le_bytes());
    rf64.extend_from_slice(&16_u16.to_le_bytes());
    rf64.extend_from_slice(b"data");
    rf64.extend_from_slice(&0xFFFF_FFFF_u32.to_le_bytes());
    rf64.resize(rf64.len() + usize::try_from(data_bytes).unwrap(), 0);
    fs::write(&rf64_path, rf64).unwrap();

    let rf64_info = probe_audio_file(&rf64_path, Some(&missing_ffprobe))
        .await
        .expect("pure-Rust RF64 probe must succeed without ffprobe");
    assert_eq!(rf64_info.container, "rf64");
    assert_eq!(rf64_info.codec, "pcm_s16le");
    assert_eq!(rf64_info.sample_rate, Some(44_100));
    assert_eq!(rf64_info.channels, Some(2));
    assert_eq!(rf64_info.bit_depth, Some(16));
    assert_eq!(rf64_info.duration_ms, 1_000);
}
