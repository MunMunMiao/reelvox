use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rv_audio::{
    AudioPlayer, AudioPlayerConfig, AudioTrackSource, BiquadEqBank, CoverCache, EqBand,
    PlayerStatus, ReplayGainMode, ReplayGainSettings, cover_hash, decoder_telemetry,
    global_audio_telemetry,
};
use rv_core::{DecoderBackendId, DecoderEnginePreference, DecoderPreferences};
use rv_taglib::{TaglibPictureInput, TaglibWriteOptions};

/// The machine's `ffmpeg`, standing in for the sidecar path `rv-app` injects: `RV_FFMPEG_PATH`
/// (set by CI), then `PATH`, then the Homebrew prefixes.
fn ffmpeg() -> PathBuf {
    std::env::var_os("RV_FFMPEG_PATH")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let name = if cfg!(windows) {
                "ffmpeg.exe"
            } else {
                "ffmpeg"
            };
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|dir| dir.join(name))
                .find(|candidate| candidate.is_file())
        })
        .or_else(|| {
            ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"]
                .into_iter()
                .map(PathBuf::from)
                .find(|path| path.is_file())
        })
        .expect("ffmpeg binary is required: set RV_FFMPEG_PATH or put it on PATH")
}

fn test_player(headless: bool) -> AudioPlayer {
    AudioPlayer::with_config(AudioPlayerConfig {
        taglib: None,
        headless,
        ffmpeg_path: Some(ffmpeg()),
        ffprobe_path: None,
    })
}

fn ten_band_eq(gain_db: f64) -> Vec<EqBand> {
    [
        31.25, 62.5, 125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 16_000.0,
    ]
    .into_iter()
    .map(|freq_hz| EqBand {
        freq_hz,
        gain_db,
        q: Some(1.414),
    })
    .collect()
}

fn write_pcm_wav(path: &Path, sample_rate: u32, seconds: f64) {
    let channels: u16 = 2;
    let frames = (seconds * f64::from(sample_rate)).round() as usize;
    let data_len =
        u32::try_from(frames * usize::from(channels) * 2).expect("test WAV data fits in RIFF");
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    let byte_rate = sample_rate * u32::from(channels) * 2;
    bytes.extend_from_slice(&byte_rate.to_le_bytes());
    bytes.extend_from_slice(&(channels * 2).to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for frame in 0..frames {
        let t = frame as f64 / f64::from(sample_rate);
        let l = ((t * 440.0 * std::f64::consts::TAU).sin() * 0.35 * f64::from(i16::MAX)) as i16;
        let r = ((t * 880.0 * std::f64::consts::TAU).sin() * 0.35 * f64::from(i16::MAX)) as i16;
        bytes.extend_from_slice(&l.to_le_bytes());
        bytes.extend_from_slice(&r.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write test WAV");
}

fn make_source(path: &Path, id: i64, seconds: f64, cue_start_ms: Option<i64>) -> AudioTrackSource {
    AudioTrackSource {
        track_id: Some(id),
        file_path: path.to_path_buf(),
        title: format!("Bench {id}"),
        artist: Some("Bench".into()),
        album: Some("Bench".into()),
        has_cover: false,
        cover_hash: None,
        container: "wav".into(),
        codec: "pcm_s16le".into(),
        bit_depth: Some(16),
        sample_rate: Some(48_000),
        bitrate: Some(1_536_000),
        duration_ms: (seconds * 1000.0).round() as i64,
        cue_start_ms,
        cue_end_ms: None,
        replay_gain_db: None,
        integrated_lufs: None,
        subtrack: None,
    }
}

#[cfg(unix)]
fn count_open_fds() -> Option<usize> {
    for candidate in ["/dev/fd", "/proc/self/fd"] {
        if let Ok(entries) = std::fs::read_dir(candidate) {
            return Some(entries.count());
        }
    }
    None
}

#[test]
fn dsp_throughput_and_denormal_stability_benchmark() {
    let block_samples = 1024usize; // 512 stereo frames
    let blocks = 10_000usize;
    let total_samples = block_samples * blocks;
    let mut template = vec![0.0f32; block_samples];
    for (idx, s) in template.iter_mut().enumerate() {
        *s = ((idx as f32) * 0.031).sin() * 0.4;
    }

    // 1. Flat 0 dB and near-zero epsilon EQ must both fast-bypass.
    let mut flat_bank = BiquadEqBank::new(48_000.0, 2, &ten_band_eq(0.0)).unwrap();
    let near_zero_bank = BiquadEqBank::new(48_000.0, 2, &ten_band_eq(1.0e-7)).unwrap();
    assert!(flat_bank.is_bypassed());
    assert!(near_zero_bank.is_bypassed());

    let mut buf = template.clone();
    let t0 = Instant::now();
    for _ in 0..blocks {
        flat_bank.process_in_place(&mut buf);
        std::hint::black_box(&buf);
    }
    let flat_elapsed = t0.elapsed();
    let flat_msps = (total_samples as f64 / 1e6) / flat_elapsed.as_secs_f64();

    // 2. Active 10-band EQ on 512-frame blocks (best of 5 passes to filter OS preemption jitter).
    let active_bands = ten_band_eq(3.0);
    let mut active_bank = BiquadEqBank::new(48_000.0, 2, &active_bands).unwrap();
    let mut active_block_msps = 0.0f64;
    for _ in 0..5 {
        let t0 = Instant::now();
        for _ in 0..blocks {
            buf.copy_from_slice(&template);
            active_bank.process_in_place(&mut buf);
            std::hint::black_box(&buf);
        }
        let msps = (total_samples as f64 / 1e6) / t0.elapsed().as_secs_f64();
        active_block_msps = active_block_msps.max(msps);
    }

    // 3. Active 10-band EQ on 1-frame (2-sample) slices.
    let mut frame_bank = BiquadEqBank::new(48_000.0, 2, &active_bands).unwrap();
    let single_frames = 1_000_000usize;
    let mut pair;
    let mut single_frame_msps = 0.0f64;
    for _ in 0..3 {
        let t0 = Instant::now();
        for _ in 0..single_frames {
            pair = [0.25f32, -0.25f32];
            frame_bank.process_in_place(&mut pair);
            std::hint::black_box(&pair);
        }
        let msps = ((single_frames * 2) as f64 / 1e6) / t0.elapsed().as_secs_f64();
        single_frame_msps = single_frame_msps.max(msps);
    }

    // 4. Denormal stability on post-impulse silence tail vs active signal (best of 5 passes).
    let silence_blocks = 2_000usize;
    let mut tail_msps = 0.0f64;
    for _ in 0..5 {
        let mut tail_bank = BiquadEqBank::new(48_000.0, 2, &active_bands).unwrap();
        buf.copy_from_slice(&template);
        tail_bank.process_in_place(&mut buf);
        let t0 = Instant::now();
        for _ in 0..silence_blocks {
            buf.fill(0.0);
            tail_bank.process_in_place(&mut buf);
            std::hint::black_box(&buf);
        }
        let msps = ((silence_blocks * block_samples) as f64 / 1e6) / t0.elapsed().as_secs_f64();
        tail_msps = tail_msps.max(msps);
        assert!(
            buf.iter().all(|s| s.is_finite() && !s.is_subnormal()),
            "denormal tail leaked subnormal or non-finite samples"
        );
    }
    // Without denormal flushing, IIR silence tails suffer 10-100x slowdowns; verify no degradation!
    assert!(
        tail_msps > active_block_msps * 0.65,
        "denormal slowdown detected: tail={tail_msps:.2} Msps vs active={active_block_msps:.2} Msps"
    );

    println!(
        "\n[DSP BENCHMARK]\n\
         dsp_flat_10band_msps={flat_msps:.2}\n\
         dsp_active_10band_block512_msps={active_block_msps:.2}\n\
         dsp_active_10band_frame1_msps={single_frame_msps:.2}\n\
         dsp_silence_tail_10band_msps={tail_msps:.2}"
    );
}

#[test]
fn rapid_track_switch_seek_stress_and_corrupted_fallback_benchmark() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("bench.wav");
    write_pcm_wav(&wav, 48_000, 6.0);
    let active_bands = ten_band_eq(3.0);

    // 1. Native seek latency (ReplayGain Track mode + 10-band EQ).
    let player = test_player(true);
    player.reset_telemetry();
    player.set_eq_bands(active_bands.clone()).unwrap();
    player.set_replay_gain(ReplayGainSettings {
        mode: ReplayGainMode::Track,
        preamp_db: 0.0,
        prevent_clipping: true,
    });
    assert!(player.load_track(make_source(&wav, 1, 6.0, None)));

    let mut seek_us = Vec::with_capacity(50);
    for i in 0..50 {
        let target = ((i % 50) as f64) * 0.1 + 0.05;
        let s0 = Instant::now();
        player.seek(target);
        seek_us.push(s0.elapsed().as_micros() as u64);
    }
    seek_us.sort_unstable();
    let seek_p50_us = seek_us[seek_us.len() / 2];
    let seek_p95_us = seek_us[(seek_us.len() * 95) / 100];
    let seek_mean_us = seek_us.iter().sum::<u64>() as f64 / seek_us.len() as f64;
    assert_eq!(player.telemetry().seek_count, 50);

    // Verify accurate position across seek -> resume -> pause -> seek.
    player.seek(2.25);
    assert!((player.state().current_time - 2.25).abs() < 1.0e-6);
    player.resume();
    std::thread::sleep(Duration::from_millis(60));
    player.pause();
    let paused_pos = player.state().current_time;
    assert_eq!(player.state().status, PlayerStatus::Paused);
    assert!((2.25..2.6).contains(&paused_pos), "paused_pos={paused_pos}");
    std::thread::sleep(Duration::from_millis(40));
    assert!(
        (player.state().current_time - paused_pos).abs() < 1.0e-6,
        "paused position drifted"
    );

    // 2. FFmpeg stream decode throughput (6.0 s stereo 48 kHz + 10-band EQ).
    let mut chunks = 0usize;
    let mut total_frames = 0u64;
    let t0 = Instant::now();
    let logical = rv_codec::LogicalTrackSource {
        path: wav.clone(),
        container_hint: Some("wav".into()),
        codec_hint: Some("pcm_s16le".into()),
        cue_start_ms: None,
        cue_end_ms: None,
        subtrack: None,
    };
    let mut opened = rv_codec::DecoderRegistry::open(
        &logical,
        &rv_codec::CodecOpenOptions {
            preferences: DecoderPreferences {
                uncompressed_pcm: DecoderEnginePreference::FfmpegSidecar,
                ..Default::default()
            },
            ffmpeg_path: Some(ffmpeg()),
            ffprobe_path: None,
            known_spec: None,
            cancel: None,
        },
    )
    .unwrap();
    let spec = opened.decoder.spec();
    let mut bank = BiquadEqBank::new(
        f64::from(spec.sample_rate),
        usize::from(spec.channels),
        &active_bands,
    )
    .unwrap();
    let mut raw = rv_codec::SampleBuffer::S16(Vec::new());
    let mut f64_buf = Vec::new();
    loop {
        let frames = opened.decoder.read_chunk(&mut raw).unwrap();
        if frames == 0 {
            break;
        }
        chunks += 1;
        total_frames += frames as u64;
        let slice = match &raw {
            rv_codec::SampleBuffer::S16(v) => rv_dsp::SampleSlice::S16(v),
            rv_codec::SampleBuffer::S24(v) => rv_dsp::SampleSlice::S24(v),
            rv_codec::SampleBuffer::S32(v) => rv_dsp::SampleSlice::S32(v),
            rv_codec::SampleBuffer::F32(v) => rv_dsp::SampleSlice::F32(v),
            rv_codec::SampleBuffer::F64(v) => rv_dsp::SampleSlice::F64(v),
            rv_codec::SampleBuffer::Dsd(_) => rv_dsp::SampleSlice::F32(&[]),
        };
        rv_dsp::samples_to_f64(slice, &mut f64_buf);
        bank.process_block_f64(&mut f64_buf);
        std::hint::black_box(f64_buf.len());
    }
    drop(opened);
    let ffmpeg_decode_elapsed = t0.elapsed();
    let ffmpeg_msps = ((total_frames * 2) as f64 / 1e6) / ffmpeg_decode_elapsed.as_secs_f64();

    // 3. Rapid FFmpeg fallback track-switch + seek stress with FD & zombie-process leak verification!
    #[cfg(unix)]
    let fds_before = count_open_fds();

    player.set_decoder_preferences(DecoderPreferences {
        uncompressed_pcm: DecoderEnginePreference::FfmpegSidecar,
        ..Default::default()
    });
    let t0 = Instant::now();
    for i in 0..15 {
        let src = make_source(&wav, 100 + i, 6.0, Some(50));
        assert!(player.load_and_play(src));
    }
    for i in 0..10 {
        player.seek(0.2 + f64::from(i) * 0.25);
    }
    player.stop();
    let switch_and_seek_elapsed = t0.elapsed();

    // Measure pure 15-track switch average matching baseline_probe identically:
    let t0 = Instant::now();
    for i in 0..15 {
        let src = make_source(&wav, 200 + i, 6.0, Some(50));
        assert!(player.load_and_play(src));
    }
    player.stop();
    let switch_avg_ms = t0.elapsed().as_secs_f64() * 1000.0 / 15.0;
    player.set_decoder_preferences(DecoderPreferences::default());

    // 4. Corrupted native header fallback recovery check.
    let ffmpeg = ffmpeg();
    let corrupted_wav = dir.path().join("corrupted_header.wav");
    let status = std::process::Command::new(&ffmpeg)
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(&wav)
        .args(["-t", "0.4", "-c:a", "libopus", "-f", "ogg"])
        .arg(&corrupted_wav)
        .status()
        .unwrap();
    assert!(status.success());
    assert!(player.load_and_play(make_source(&corrupted_wav, 999, 0.4, None)));
    assert!(player.state().signal_path.as_ref().is_some_and(|sp| {
        sp.fallback_engaged && sp.decoder_backend == DecoderBackendId::FfmpegSidecar
    }));
    assert!(player.telemetry().native_fallback_recoveries >= 1);
    player.stop();
    drop(player);

    let dec_telem = decoder_telemetry();
    assert_eq!(
        dec_telem.ffmpeg_processes_active, 0,
        "leaked active ffmpeg child process: {dec_telem:?}"
    );
    assert_eq!(
        dec_telem.ffmpeg_processes_spawned, dec_telem.ffmpeg_processes_reaped,
        "spawned != reaped: {dec_telem:?}"
    );

    #[cfg(unix)]
    if let (Some(before), Some(after)) = (fds_before, count_open_fds()) {
        assert!(
            after <= before + 2,
            "file descriptor leak across rapid FFmpeg switches: before={before}, after={after}"
        );
    }

    println!(
        "\n[DECODER & PLAYER BENCHMARK]\n\
         native_seek_mean_us={seek_mean_us:.1} p50_us={seek_p50_us} p95_us={seek_p95_us}\n\
         ffmpeg_stream_msps={ffmpeg_msps:.2} chunks={chunks} elapsed_ms={:.2}\n\
         ffmpeg_rapid_switch_avg_ms={switch_avg_ms:.2}\n\
         stress_switch_plus_seek_ms={:.2}\n\
         global_telemetry={:?}",
        ffmpeg_decode_elapsed.as_secs_f64() * 1000.0,
        switch_and_seek_elapsed.as_secs_f64() * 1000.0,
        global_audio_telemetry(),
    );
}

#[test]
fn bounded_cover_cache_eviction_and_concurrent_throughput_benchmark() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("seed.wav");
    write_pcm_wav(&wav, 48_000, 0.25);
    let flac = dir.path().join("cover.flac");
    let ffmpeg = ffmpeg();
    let status = std::process::Command::new(&ffmpeg)
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(&wav)
        .args(["-t", "0.2", "-c:a", "flac"])
        .arg(&flac)
        .status()
        .unwrap();
    assert!(status.success());

    let cover_payload = vec![0xABu8; 256 * 1024];
    let expected_hash = cover_hash(&cover_payload);
    rv_taglib::write_audio_metadata(
        &flac,
        &TaglibWriteOptions {
            pictures: Some(vec![TaglibPictureInput {
                data: cover_payload,
                mime_type: Some("image/jpeg".into()),
                description: Some("Front".into()),
                picture_type: Some("Front Cover".into()),
            }]),
            ..TaglibWriteOptions::default()
        },
    )
    .unwrap();

    let cache = CoverCache::with_limits(dir.path().join("covers"), 8, 2 * 1024 * 1024);
    assert!(cache.get_cover(1, &flac, 100, 200).unwrap().is_some());

    // 1. 8 threads x 200 get_cover hits (256 KiB cover).
    let t0 = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..8 {
            let cache = cache.clone();
            let flac = &flac;
            s.spawn(move || {
                for _ in 0..200 {
                    let res = cache.get_cover(1, flac, 100, 200).unwrap().unwrap();
                    std::hint::black_box(res.bytes.len());
                }
            });
        }
    });
    let cover_bytes_elapsed = t0.elapsed();
    let cover_bytes_ops_sec = 1600.0 / cover_bytes_elapsed.as_secs_f64();

    // 2. 8 threads x 200 get_cover_file hits (zero-copy path!).
    let t0 = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..8 {
            let cache = cache.clone();
            let flac = &flac;
            s.spawn(move || {
                for _ in 0..200 {
                    let res = cache.get_cover_file(1, flac, 100, 200).unwrap().unwrap();
                    std::hint::black_box(&res.file_path);
                }
            });
        }
    });
    let cover_file_elapsed = t0.elapsed();
    let cover_file_ops_sec = 1600.0 / cover_file_elapsed.as_secs_f64();

    // 3. Album cover hash deduplication across 6 tracks + LRU entry/byte bound enforcement.
    for track_id in 2..=6 {
        let hit = cache
            .get_cover_with_hash(track_id, &flac, 100, 200 + track_id, Some(&expected_hash))
            .unwrap()
            .unwrap();
        assert_eq!(hit.version, expected_hash);
    }
    let telem = cache.telemetry();
    assert_eq!(telem.unique_cover_hashes, 1);
    assert_eq!(telem.memory_bytes, 256 * 1024);

    // Lower entry limit to 2 and verify immediate eviction of older entries.
    cache.set_limits(2, 2 * 1024 * 1024);
    assert_eq!(cache.status().unwrap().entries, 2);
    assert!(cache.telemetry().evictions >= 4);

    let barrier = Arc::new(std::sync::Barrier::new(6));
    let cold = CoverCache::with_limits(dir.path().join("cold"), 4, 1024 * 1024);
    std::thread::scope(|s| {
        for _ in 0..6 {
            let cold = cold.clone();
            let b = Arc::clone(&barrier);
            let flac = &flac;
            s.spawn(move || {
                b.wait();
                assert_eq!(
                    cold.get_cover(55, flac, 1, 1).unwrap().unwrap().bytes.len(),
                    256 * 1024
                );
            });
        }
    });
    assert_eq!(cold.telemetry().misses, 1);

    println!(
        "\n[COVER CACHE BENCHMARK]\n\
         cover_get_bytes_8t_ops_sec={cover_bytes_ops_sec:.1} elapsed_ms={:.2}\n\
         cover_get_file_8t_ops_sec={cover_file_ops_sec:.1} elapsed_ms={:.2}\n\
         cover_telemetry={:?}",
        cover_bytes_elapsed.as_secs_f64() * 1000.0,
        cover_file_elapsed.as_secs_f64() * 1000.0,
        cache.telemetry(),
    );
}

#[test]
fn replay_gain_metadata_read_with_large_cover_benchmark() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("seed.wav");
    write_pcm_wav(&wav, 48_000, 0.25);
    let ffmpeg = ffmpeg();

    let mut flacs = Vec::new();
    let cover_payload = vec![0xCDu8; 4 * 1024 * 1024];
    for idx in 0..2 {
        let flac = dir.path().join(format!("rg_cover_{idx}.flac"));
        let status = std::process::Command::new(&ffmpeg)
            .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
            .arg(&wav)
            .args(["-t", "0.2", "-c:a", "flac"])
            .arg(&flac)
            .status()
            .unwrap();
        assert!(status.success());
        rv_taglib::write_audio_metadata(
            &flac,
            &TaglibWriteOptions {
                properties: Some(std::collections::BTreeMap::from([(
                    "REPLAYGAIN_TRACK_GAIN".into(),
                    vec!["-4.25 dB".into()],
                )])),
                pictures: Some(vec![TaglibPictureInput {
                    data: cover_payload.clone(),
                    mime_type: Some("image/jpeg".into()),
                    description: Some("Front".into()),
                    picture_type: Some("Front Cover".into()),
                }]),
                ..TaglibWriteOptions::default()
            },
        )
        .unwrap();
        let mut src = make_source(&flac, idx + 1, 0.2, None);
        src.container = "flac".into();
        src.codec = "flac".into();
        flacs.push(src);
    }

    // 1. Direct ReplayGain property extraction: old `read_audio_metadata` vs `read_audio_tags_and_properties`.
    let probe_path = &flacs[0].file_path;
    let t_before = Instant::now();
    for _ in 0..100 {
        let meta = rv_taglib::read_audio_metadata(probe_path).unwrap();
        assert!(meta.pictures[0].data.len() == cover_payload.len());
        std::hint::black_box(&meta.properties);
    }
    let before_ms = t_before.elapsed().as_secs_f64() * 1000.0;

    let t_after = Instant::now();
    for _ in 0..100 {
        let summary = rv_taglib::read_audio_tags_and_properties(probe_path).unwrap();
        assert_eq!(summary.properties["REPLAYGAIN_TRACK_GAIN"], ["-4.25 dB"]);
        std::hint::black_box(&summary.properties);
    }
    let after_ms = t_after.elapsed().as_secs_f64() * 1000.0;

    // 2. End-to-end player track load with ReplayGain Track mode enabled (misses cache each switch).
    let player = test_player(true);
    player.set_replay_gain(ReplayGainSettings {
        mode: ReplayGainMode::Track,
        preamp_db: 0.0,
        prevent_clipping: true,
    });
    let loads = 40usize;
    let t0 = Instant::now();
    for i in 0..loads {
        assert!(player.load_track(flacs[i % 2].clone()));
    }
    let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "\n[REPLAYGAIN METADATA BENCHMARK]\n\
         taglib_read_100x_4mib_cover_before_ms={before_ms:.2} after_ms={after_ms:.2} speedup={:.2}x\n\
         player_load_40x_4mib_cover_ms={load_ms:.2} per_load_ms={:.3}",
        before_ms / after_ms.max(0.001),
        load_ms / loads as f64,
    );
}

#[test]
fn active_playback_44k1_cpu_and_watch_cadence_benchmark() {
    let bench_secs: f64 = std::env::var("RV_BENCH_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.35);
    let track_secs = (bench_secs + 1.5).max(3.0);
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("track_44k1.wav");
    write_pcm_wav(&wav, 44_100, track_secs);
    let ffmpeg = ffmpeg();
    let flac = dir.path().join("track_44k1.flac");
    let st = std::process::Command::new(&ffmpeg)
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(&wav)
        .args(["-c:a", "flac"])
        .arg(&flac)
        .status()
        .unwrap();
    assert!(st.success());

    let mut source = make_source(&flac, 1, track_secs, None);
    source.container = "flac".into();
    source.codec = "flac".into();
    source.sample_rate = Some(44_100);

    let player = test_player(false);
    player.set_volume(0.0);
    let mut watch = player.subscribe();
    watch.borrow_and_update();

    let watch_count = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let stop_watch = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let wc = Arc::clone(&watch_count);
    let sw = Arc::clone(&stop_watch);
    let watch_thread = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async move {
            while !sw.load(std::sync::atomic::Ordering::Relaxed) {
                match tokio::time::timeout(Duration::from_millis(25), watch.changed()).await {
                    Ok(Ok(())) => {
                        let _ = watch.borrow();
                        wc.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    Ok(Err(_)) => break,
                    Err(_) => {}
                }
            }
        });
    });

    assert!(player.load_and_play(source));
    std::thread::sleep(Duration::from_secs_f64(bench_secs));
    player.stop();
    stop_watch.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = watch_thread.join();

    let state = player.state();
    let telem = player.telemetry();
    let watches = watch_count.load(std::sync::atomic::Ordering::Relaxed);
    println!(
        "\n[ACTIVE PLAYBACK 44.1kHz FLAC BENCHMARK]\n\
         bench_secs={bench_secs:.2} watch_events={watches} ({:.1}/s) frames={} underruns={} err={:?}",
        watches as f64 / bench_secs,
        telem.frames_processed,
        telem.buffer_underruns,
        state.error_message,
    );
    assert_eq!(telem.buffer_underruns, 0);
    let max_expected_watches = (bench_secs * 6.0).ceil() as u64 + 3;
    assert!(
        watches <= max_expected_watches,
        "watch position broadcasts exceeded ~5 Hz throttle: watches={watches} max={max_expected_watches}"
    );
}

fn wait_for(mut condition: impl FnMut() -> bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    condition()
}

// Wall-clock benchmark: see docs/project-decisions.md #15. It times how fast the real output
// thread and headless drain wake from their parked states; the state machine itself is covered
// deterministically by the simulated-output unit tests in src/player.rs.
#[ignore = "wall-clock latency benchmark; run with --ignored on a quiet machine"]
#[test]
fn headless_wake_and_resume_latency_benchmark() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("wake.wav");
    write_pcm_wav(&wav, 48_000, 4.0);
    let player = test_player(true);
    player.set_pause_suspend_grace(Duration::from_millis(40));

    // 1. Resume of a loaded track from an idle, parked output thread.
    assert!(player.load_track(make_source(&wav, 1, 4.0, None)));
    std::thread::sleep(Duration::from_millis(250));
    let t0 = Instant::now();
    player.resume();
    let idle_resume = t0.elapsed();
    assert_eq!(player.state().status, PlayerStatus::Playing);
    assert!(wait_for(
        || player.stream_callback_count() > 0 && player.measure_rms() > 0.01,
        Duration::from_secs(2)
    ));

    // 2. Restart after stop: the drain must not call back while stopped.
    player.stop();
    assert!(player.is_stream_suspended());
    let cb_stopped = player.stream_callback_count();
    std::thread::sleep(Duration::from_millis(80));
    let stopped_callbacks = player.stream_callback_count() - cb_stopped;
    let t0 = Instant::now();
    assert!(player.load_and_play(make_source(&wav, 2, 4.0, None)));
    let stop_to_play = t0.elapsed();
    assert!(!player.is_stream_suspended());

    // 3. Resume after the pause grace suspended the stream.
    player.pause();
    assert!(wait_for(
        || player.is_stream_suspended(),
        Duration::from_secs(1)
    ));
    let cb_paused = player.stream_callback_count();
    std::thread::sleep(Duration::from_millis(100));
    let suspended_callbacks = player.stream_callback_count() - cb_paused;
    let cb_before_resume = player.stream_callback_count();
    let t0 = Instant::now();
    player.resume();
    let suspended_resume = t0.elapsed();
    assert!(!player.is_stream_suspended());
    assert!(wait_for(
        || player.stream_callback_count() > cb_before_resume && player.measure_rms() > 0.01,
        Duration::from_secs(2)
    ));
    let underruns = player.telemetry().buffer_underruns;
    player.stop();

    println!(
        "\n[HEADLESS WAKE & RESUME LATENCY BENCHMARK]\n\
         idle_resume_ms={:.3} stop_to_play_ms={:.3} suspended_resume_ms={:.3}\n\
         stopped_callbacks_80ms={stopped_callbacks} suspended_callbacks_100ms={suspended_callbacks} \
         underruns={underruns}",
        idle_resume.as_secs_f64() * 1000.0,
        stop_to_play.as_secs_f64() * 1000.0,
        suspended_resume.as_secs_f64() * 1000.0,
    );
    assert!(idle_resume < Duration::from_millis(100));
    assert!(stop_to_play < Duration::from_millis(50));
    assert!(suspended_resume < Duration::from_millis(50));
    assert_eq!(stopped_callbacks, 0);
    assert_eq!(suspended_callbacks, 0);
    assert_eq!(underruns, 0);
}

// Wall-clock benchmark: see docs/project-decisions.md #15. Shared machines, including CI
// runners, cannot reproduce these numbers.
#[ignore = "wall-clock DSP benchmark; run with --ignored on a quiet machine"]
#[test]
fn native_dsp_pipeline_and_hardware_idle_benchmark() {
    let active_bands = ten_band_eq(3.5);
    let (legacy_msps, iter_msps, block_eq_msps, block_bypass_msps) =
        rv_audio::bench_native_dsp_source_msps(262_144, &active_bands);
    let block_speedup = block_eq_msps / legacy_msps.max(1e-9);
    let iter_speedup = iter_msps / legacy_msps.max(1e-9);

    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("dsp_bench.wav");
    write_pcm_wav(&wav, 44_100, 6.0);
    let ffmpeg = ffmpeg();
    let flac = dir.path().join("dsp_bench.flac");
    let st = std::process::Command::new(&ffmpeg)
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(&wav)
        .args(["-c:a", "flac"])
        .arg(&flac)
        .status()
        .unwrap();
    assert!(st.success());

    let mut source = make_source(&flac, 77, 6.0, None);
    source.container = "flac".into();
    source.codec = "flac".into();
    source.sample_rate = Some(44_100);
    source.replay_gain_db = Some(-2.5);

    // 1. Seek latency & EQ playback stability under headless drain with active 10-band EQ + ReplayGain.
    let headless = test_player(true);
    headless.set_eq_bands(active_bands.clone()).unwrap();
    headless.set_replay_gain(ReplayGainSettings {
        mode: ReplayGainMode::Track,
        preamp_db: -1.0,
        prevent_clipping: true,
    });
    assert!(headless.load_and_play(source.clone()));
    let mut seek_us = Vec::with_capacity(40);
    for i in 0..40 {
        let pos_secs = 0.2 + (i % 10) as f64 * 0.45;
        let t0 = Instant::now();
        headless.seek(pos_secs);
        seek_us.push(t0.elapsed().as_micros() as u64);
    }
    std::thread::sleep(Duration::from_millis(40));
    let headless_telem = headless.telemetry();
    headless.stop();

    seek_us.sort_unstable();
    let seek_mean_us = seek_us.iter().sum::<u64>() as f64 / seek_us.len() as f64;
    let seek_p95_us = seek_us[(seek_us.len() * 95) / 100];

    // 2. Real CoreAudio/hardware output idle suspend (0 callbacks) and <50ms resume latency.
    let player = test_player(false);
    player.set_volume(0.0);
    player.set_eq_bands(active_bands).unwrap();
    player.set_pause_suspend_grace(Duration::from_millis(40));
    assert!(player.load_and_play(source.clone()));

    let (
        hw_available,
        stop_cb_120ms,
        stop_resume_ms,
        pause_cb_120ms,
        pause_resume_ms,
        hw_underruns,
    ) = if player.state().error_message.is_none() {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline
            && (player.is_stream_suspended() || player.stream_callback_count() == 0)
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!player.is_stream_suspended());
        assert!(player.stream_callback_count() > 0);

        player.stop();
        assert!(player.is_stream_suspended());
        let cb0 = player.stream_callback_count();
        std::thread::sleep(Duration::from_millis(120));
        let stop_cb = player.stream_callback_count() - cb0;

        let t_play = Instant::now();
        assert!(player.load_and_play(source));
        let stop_res_ms = t_play.elapsed().as_secs_f64() * 1000.0;
        assert!(!player.is_stream_suspended());

        player.pause();
        let pause_deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < pause_deadline && !player.is_stream_suspended() {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(player.is_stream_suspended());
        let cb1 = player.stream_callback_count();
        std::thread::sleep(Duration::from_millis(120));
        let pause_cb = player.stream_callback_count() - cb1;

        let t_res = Instant::now();
        player.resume();
        let pause_res_ms = t_res.elapsed().as_secs_f64() * 1000.0;
        assert!(!player.is_stream_suspended());
        std::thread::sleep(Duration::from_millis(30));
        let hw_ur = player.telemetry().buffer_underruns;
        player.stop();
        (true, stop_cb, stop_res_ms, pause_cb, pause_res_ms, hw_ur)
    } else {
        (false, 0, 0.0, 0, 0.0, 0)
    };

    println!(
        "\n[NATIVE DSP PIPELINE & HARDWARE IDLE BENCHMARK]\n\
         native_dsp_legacy_sample_msps={legacy_msps:.2}\n\
         native_dsp_iter_next_msps={iter_msps:.2} ({iter_speedup:.2}x)\n\
         native_dsp_block512_eq_msps={block_eq_msps:.2} ({block_speedup:.2}x)\n\
         native_dsp_block512_bypass_msps={block_bypass_msps:.2}\n\
         eq_replaygain_seek_mean_us={seek_mean_us:.1} p95_us={seek_p95_us} underruns={}\n\
         hw_available={hw_available} idle_stop_callbacks_120ms={stop_cb_120ms} \
         idle_pause_callbacks_120ms={pause_cb_120ms} \
         stop_to_play_ms={stop_resume_ms:.3} pause_to_resume_ms={pause_resume_ms:.3} \
         hw_underruns={hw_underruns}",
        headless_telem.buffer_underruns,
    );

    assert!(
        block_eq_msps > legacy_msps,
        "expected block-vectorized NativeDspSource ({block_eq_msps:.2} MSPS) > legacy per-sample ({legacy_msps:.2} MSPS)"
    );
    assert_eq!(headless_telem.buffer_underruns, 0);
    if hw_available {
        assert_eq!(stop_cb_120ms, 0);
        assert_eq!(pause_cb_120ms, 0);
        assert!(stop_resume_ms < 50.0);
        assert!(pause_resume_ms < 50.0);
        assert_eq!(hw_underruns, 0);
    }
}
