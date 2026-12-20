use super::*;
use rv_core::AudioSampleFormat;

fn test_spec() -> AudioStreamSpec {
    AudioStreamSpec {
        sample_rate: 48_000,
        channels: 2,
        sample_format: AudioSampleFormat::S16,
        bits_per_sample: Some(16),
    }
}

fn s16_chunk(samples: &[i16]) -> Arc<SampleBuffer> {
    Arc::new(SampleBuffer::S16(samples.to_vec()))
}

fn f32_chunk(samples: &[f32]) -> Arc<SampleBuffer> {
    Arc::new(SampleBuffer::F32(samples.to_vec()))
}

#[test]
fn pcm_cache_reuses_cue_and_backend_windows_and_evicts_lru_complete_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cue.flac");
    fs::write(&path, b"one").unwrap();
    let cache = PlaybackCache::new(dir.path().join("cache"));
    cache.set_limit(16);
    let spec = test_spec();

    let begin = |cue_start_ms: Option<i64>, backend_id: DecoderBackendId| {
        cache.decoded_pcm(
            Some(7),
            &path,
            cue_start_ms,
            Some(250),
            backend_id,
            &spec,
            None,
        )
    };
    let fill = |cue_start_ms: Option<i64>, backend_id: DecoderBackendId, samples: &[i16]| {
        let DecodedPcm::Miss(Some(fill)) = begin(cue_start_ms, backend_id) else {
            panic!("expected cache miss")
        };
        fill.push(s16_chunk(samples));
        fill.finish();
    };

    fill(
        Some(0),
        DecoderBackendId::FfmpegSidecar,
        &[100, 200, 300, 400],
    ); // 8 bytes
    fill(
        Some(250),
        DecoderBackendId::FfmpegSidecar,
        &[500, 600, 700, 800],
    ); // 8 bytes

    let DecodedPcm::Hit { chunks, .. } = begin(Some(0), DecoderBackendId::FfmpegSidecar) else {
        panic!("expected cache hit")
    };
    assert_eq!(*chunks[0], SampleBuffer::S16(vec![100, 200, 300, 400]));
    // lookup_hit also hits without spec
    assert!(
        cache
            .lookup_hit(
                Some(7),
                &path,
                Some(0),
                Some(250),
                DecoderBackendId::FfmpegSidecar,
                None,
            )
            .is_some()
    );

    fill(Some(500), DecoderBackendId::FfmpegSidecar, &[1, 2, 3, 4]); // 8 bytes, evicts Some(250)
    assert!(matches!(
        begin(Some(0), DecoderBackendId::FfmpegSidecar),
        DecodedPcm::Hit { .. }
    ));
    assert!(matches!(
        begin(Some(250), DecoderBackendId::FfmpegSidecar),
        DecodedPcm::Miss(_)
    ));

    // Different backend_id misses cleanly
    assert!(matches!(
        begin(Some(0), DecoderBackendId::Symphonia),
        DecodedPcm::Miss(_)
    ));

    assert_eq!(cache.status(16).unwrap().files, 2);
    fill(Some(750), DecoderBackendId::FfmpegSidecar, &[0; 4]); // 8 bytes, evicts Some(500) (8)
    assert_eq!(cache.status(16).unwrap().bytes, 16);
    cache.set_limit(8);
    assert_eq!(cache.status(8).unwrap().bytes, 8);
    fs::write(&path, b"new contents").unwrap();
    assert!(matches!(
        begin(Some(0), DecoderBackendId::FfmpegSidecar),
        DecodedPcm::Miss(_)
    ));
    cache.invalidate_track(7);
    assert_eq!(cache.status(8).unwrap().files, 0);
}

#[test]
fn pcm_cache_clear_does_not_publish_in_flight_or_partial_pcm() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.flac");
    fs::write(&path, b"source").unwrap();
    let cache = PlaybackCache::new(dir.path().join("cache"));
    cache.set_limit(1_024);
    let spec = test_spec();
    let begin = || {
        cache.decoded_pcm(
            Some(1),
            &path,
            None,
            None,
            DecoderBackendId::FfmpegSidecar,
            &spec,
            None,
        )
    };
    let DecodedPcm::Miss(Some(fill)) = begin() else {
        panic!("expected fill")
    };
    fill.push(f32_chunk(&[0.5]));
    let (release, clear_done) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        clear_done.recv().unwrap();
        fill.push(f32_chunk(&[0.75]));
        fill.finish();
    });
    assert_eq!(cache.clear(1_024).unwrap().files, 0);
    release.send(()).unwrap();
    worker.join().unwrap();
    assert_eq!(cache.status(1_024).unwrap().bytes, 0);
    let DecodedPcm::Miss(Some(fill)) = begin() else {
        panic!("expected fresh fill")
    };
    fill.push(f32_chunk(&[0.25]));
    drop(fill);
    assert!(matches!(begin(), DecodedPcm::Miss(Some(_))));
}

#[test]
fn incomplete_pcm_never_blocks_another_decoder() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audio.flac");
    fs::write(&path, b"source").unwrap();
    let cache = PlaybackCache::new(dir.path().join("cache"));
    cache.set_limit(1_024);
    let spec = test_spec();
    let begin = || {
        cache.decoded_pcm(
            Some(1),
            &path,
            None,
            None,
            DecoderBackendId::FfmpegSidecar,
            &spec,
            None,
        )
    };
    let DecodedPcm::Miss(Some(fill)) = begin() else {
        panic!("expected cache fill");
    };
    fill.push(f32_chunk(&[0.25, 0.5]));
    assert!(matches!(begin(), DecodedPcm::Miss(None)));
    fill.finish();
    let DecodedPcm::Hit { chunks, .. } = begin() else {
        panic!("expected complete PCM");
    };
    assert_eq!(*chunks[0], SampleBuffer::F32(vec![0.25, 0.5]));
}

#[test]
fn playback_cache_budget_includes_disk_and_pcm() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("audio.wav");
    fs::write(&source, "source").unwrap();
    let disk = dir.path().join("cache");
    fs::create_dir(&disk).unwrap();
    let cached = disk.join("legacy");
    fs::write(&cached, [0; 12]).unwrap();
    let cache = PlaybackCache::new(disk);
    cache.set_limit(16);
    let spec = test_spec();
    let begin = || {
        cache.decoded_pcm(
            Some(1),
            &source,
            None,
            None,
            DecoderBackendId::FfmpegSidecar,
            &spec,
            None,
        )
    };
    let DecodedPcm::Miss(Some(fill)) = begin() else {
        panic!("expected fill");
    };
    fill.push(f32_chunk(&[0.0; 2]));
    fill.finish();
    assert_eq!(cache.status(16).unwrap().bytes, 12);
    let DecodedPcm::Miss(Some(fill)) = begin() else {
        panic!("oversized fill should not have been cached");
    };
    fill.push(f32_chunk(&[0.25]));
    fill.finish();
    assert_eq!(cache.status(16).unwrap().bytes, 16);
    assert_eq!(cache.status(16).unwrap().files, 2);
    assert_eq!(cache.status(8).unwrap().bytes, 16);
    assert!(cached.is_file());
    assert!(matches!(begin(), DecodedPcm::Hit { .. }));
    cache.set_limit(12);
    assert_eq!(cache.status(12).unwrap().files, 1);
    assert!(cached.is_file());
    assert_eq!(cache.status(16).unwrap().limit_bytes, 16);
    assert!(matches!(begin(), DecodedPcm::Miss(None)));
    cache.set_limit(8);
    assert_eq!(cache.status(8).unwrap().bytes, 0);
    assert!(!cached.exists());
}

#[cfg(unix)]
#[test]
fn playback_cache_skips_dotfiles_directories_and_escaping_symlinks() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("playback");
    let cache = PlaybackCache::new(&cache_dir);
    assert_eq!(
        cache.status(10_000).unwrap(),
        CacheStatus {
            bytes: 0,
            files: 0,
            limit_bytes: 10_000
        }
    );
    assert_eq!(
        cache.clear(10_000).unwrap(),
        CacheStatus {
            bytes: 0,
            files: 0,
            limit_bytes: 10_000
        }
    );

    fs::create_dir_all(cache_dir.join("nested-dir")).unwrap();
    fs::write(cache_dir.join("nested-dir").join("inner.flac"), "nested").unwrap();
    fs::write(cache_dir.join("cached-item.flac"), "abcdef").unwrap();
    fs::write(cache_dir.join(".DS_Store"), "hidden").unwrap();
    let outside = dir.path().join("outside-secret.txt");
    fs::write(&outside, "keep-me").unwrap();
    symlink(&outside, cache_dir.join("escaped.flac")).unwrap();
    let inside = cache_dir.join("cached-item.flac");
    symlink(&inside, cache_dir.join("alias.flac")).unwrap();

    assert_eq!(
        cache.status(10_000).unwrap(),
        CacheStatus {
            bytes: 6,
            files: 1,
            limit_bytes: 10_000
        }
    );
    assert_eq!(
        cache.clear(10_000).unwrap(),
        CacheStatus {
            bytes: 0,
            files: 0,
            limit_bytes: 10_000
        }
    );
    assert_eq!(fs::read_to_string(&outside).unwrap(), "keep-me");
    assert!(cache_dir.join(".DS_Store").is_file());
    assert!(cache_dir.join("nested-dir").join("inner.flac").is_file());
    assert!(
        cache_dir
            .join("escaped.flac")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(!cache_dir.join("cached-item.flac").exists());
}

#[test]
fn batched_pcm_invalidation_scans_once() {
    let dir = tempfile::tempdir().unwrap();
    let pcm = PlaybackCache::new(dir.path().join("pcm"));
    pcm.set_limit(1 << 20);
    let source = dir.path().join("track.flac");
    fs::write(&source, b"pcm").unwrap();
    let spec = test_spec();
    for track_id in 0..64 {
        let DecodedPcm::Miss(Some(fill)) = pcm.decoded_pcm(
            Some(track_id),
            &source,
            Some(track_id),
            None,
            DecoderBackendId::FfmpegSidecar,
            &spec,
            None,
        ) else {
            panic!("expected a fill for track {track_id}");
        };
        fill.push(f32_chunk(&[0.5]));
        fill.finish();
    }
    pcm.pcm().scanned = 0;
    pcm.invalidate_tracks(&(0..32).collect::<Vec<_>>());
    assert_eq!(pcm.pcm().scanned, 64, "one pass over the PCM entries");
    assert_eq!(pcm.status(1 << 20).unwrap().files, 32);
}
