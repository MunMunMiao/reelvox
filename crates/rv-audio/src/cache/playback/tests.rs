use super::*;

#[test]
fn pcm_cache_reuses_exact_windows_and_evicts_lru_complete_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cue.flac");
    fs::write(&path, b"one").unwrap();
    let cache = PlaybackCache::new(dir.path().join("cache"));
    cache.set_limit(16);
    let options = |start_ms| DecodeOptions {
        start_ms: Some(start_ms),
        duration_ms: Some(250.0),
        sample_rate: Some(48_000),
        channels: Some(2),
        ..DecodeOptions::default()
    };
    let begin = |start_ms| cache.decoded_pcm(Some(7), &path, &options(start_ms), false);
    let fill = |start_ms, samples: &[f32]| {
        let DecodedPcm::Miss(Some(fill)) = begin(start_ms) else {
            panic!("expected cache miss")
        };
        fill.push(Arc::from(samples));
        fill.finish();
    };
    fill(0.0, &[0.25, 0.5]);
    fill(250.0, &[0.75, 1.0]);
    let DecodedPcm::Hit(chunks) = begin(0.0) else {
        panic!("expected cache hit")
    };
    assert_eq!(&*chunks[0], &[0.25, 0.5]);
    fill(500.0, &[0.0, 0.125]);
    assert!(matches!(begin(0.0), DecodedPcm::Hit(_)));
    assert!(matches!(begin(250.0), DecodedPcm::Miss(_)));
    let mut new_dsp = options(0.0);
    new_dsp.replay_gain_db = Some(-3.0);
    assert!(matches!(
        cache.decoded_pcm(Some(7), &path, &new_dsp, true),
        DecodedPcm::Miss(_)
    ));
    assert_eq!(cache.status(16).unwrap().files, 2);
    fill(750.0, &[0.0; 5]);
    assert_eq!(cache.status(16).unwrap().bytes, 16);
    cache.set_limit(8);
    assert_eq!(cache.status(8).unwrap().bytes, 8);
    fs::write(&path, b"new contents").unwrap();
    assert!(matches!(begin(0.0), DecodedPcm::Miss(_)));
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
    let begin = || cache.decoded_pcm(Some(1), &path, &DecodeOptions::default(), false);
    let DecodedPcm::Miss(Some(fill)) = begin() else {
        panic!("expected fill")
    };
    fill.push(Arc::from([0.5]));
    let (release, clear_done) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        clear_done.recv().unwrap();
        fill.push(Arc::from([0.75]));
        fill.finish();
    });
    assert_eq!(cache.clear(1_024).unwrap().files, 0);
    release.send(()).unwrap();
    worker.join().unwrap();
    assert_eq!(cache.status(1_024).unwrap().bytes, 0);
    let DecodedPcm::Miss(Some(fill)) = begin() else {
        panic!("expected fresh fill")
    };
    fill.push(Arc::from([0.25]));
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
    let begin = || cache.decoded_pcm(Some(1), &path, &DecodeOptions::default(), false);
    let DecodedPcm::Miss(Some(fill)) = begin() else {
        panic!("expected cache fill");
    };
    fill.push(Arc::from([0.25, 0.5]));
    // A second decoder finds the fill in progress and decodes on its own, at once: it never
    // waits for the first (a paused player may never finish its fill).
    assert!(matches!(begin(), DecodedPcm::Miss(None)));
    fill.finish();
    let DecodedPcm::Hit(chunks) = begin() else {
        panic!("expected complete PCM");
    };
    assert_eq!(&*chunks[0], &[0.25, 0.5]);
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
    let begin = || cache.decoded_pcm(Some(1), &source, &DecodeOptions::default(), false);
    let DecodedPcm::Miss(Some(fill)) = begin() else {
        panic!("expected fill");
    };
    fill.push(Arc::from([0.0; 2]));
    fill.finish();
    assert_eq!(cache.status(16).unwrap().bytes, 12);
    let DecodedPcm::Miss(Some(fill)) = begin() else {
        panic!("oversized fill should not have been cached");
    };
    fill.push(Arc::from([0.25]));
    fill.finish();
    assert_eq!(cache.status(16).unwrap().bytes, 16);
    assert_eq!(cache.status(16).unwrap().files, 2);
    assert_eq!(cache.status(8).unwrap().bytes, 16);
    assert!(cached.is_file());
    assert!(matches!(begin(), DecodedPcm::Hit(_)));
    cache.set_limit(12);
    assert_eq!(cache.status(12).unwrap().files, 1);
    assert!(cached.is_file());
    // A request can report the old settings after set_limit has applied the new ones.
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
    for track_id in 0..64 {
        let options = DecodeOptions {
            start_ms: Some(track_id as f64),
            ..DecodeOptions::default()
        };
        let DecodedPcm::Miss(Some(fill)) =
            pcm.decoded_pcm(Some(track_id), &source, &options, false)
        else {
            panic!("expected a fill for track {track_id}");
        };
        fill.push(Arc::from(&[0.5_f32][..]));
        fill.finish();
    }
    pcm.pcm().scanned = 0;
    pcm.invalidate_tracks(&(0..32).collect::<Vec<_>>());
    assert_eq!(pcm.pcm().scanned, 64, "one pass over the PCM entries");
    assert_eq!(pcm.status(1 << 20).unwrap().files, 32);
}

#[test]
fn pcm_key_rejects_non_finite_floats_and_canonicalizes_signed_zero() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("track.flac");
    fs::write(&source, b"pcm").unwrap();
    let cache = PlaybackCache::new(dir.path().join("pcm"));
    cache.set_limit(1 << 20);

    // Non-finite float options never create unmatchable entries.
    let bad_options = [
        DecodeOptions {
            start_ms: Some(f64::NAN),
            ..DecodeOptions::default()
        },
        DecodeOptions {
            duration_ms: Some(f64::INFINITY),
            ..DecodeOptions::default()
        },
        DecodeOptions {
            replay_gain_db: Some(f64::NEG_INFINITY),
            ..DecodeOptions::default()
        },
        DecodeOptions {
            eq_bands: vec![EqBand {
                freq_hz: 1000.0,
                gain_db: f64::NAN,
                q: Some(1.0),
            }],
            ..DecodeOptions::default()
        },
        DecodeOptions {
            eq_bands: vec![EqBand {
                freq_hz: 1000.0,
                gain_db: 0.0,
                q: Some(f64::INFINITY),
            }],
            ..DecodeOptions::default()
        },
    ];
    for opts in &bad_options {
        assert!(matches!(
            cache.decoded_pcm(Some(1), &source, opts, false),
            DecodedPcm::Miss(None)
        ));
    }
    assert!(cache.pcm().entries.is_empty());

    // -0.0 and +0.0 canonicalize to the same key across all float fields.
    let neg_zero = DecodeOptions {
        start_ms: Some(-0.0),
        replay_gain_db: Some(-0.0),
        eq_bands: vec![EqBand {
            freq_hz: 1000.0,
            gain_db: -0.0,
            q: Some(1.0),
        }],
        ..DecodeOptions::default()
    };
    let DecodedPcm::Miss(Some(fill)) = cache.decoded_pcm(Some(1), &source, &neg_zero, false) else {
        panic!("expected initial fill");
    };
    fill.push(Arc::from([0.25_f32, 0.5_f32]));
    fill.finish();

    let pos_zero = DecodeOptions {
        start_ms: Some(0.0),
        replay_gain_db: Some(0.0),
        eq_bands: vec![EqBand {
            freq_hz: 1000.0,
            gain_db: 0.0,
            q: Some(1.0),
        }],
        ..DecodeOptions::default()
    };
    let DecodedPcm::Hit(chunks) = cache.decoded_pcm(Some(1), &source, &pos_zero, false) else {
        panic!("expected +0.0 to hit -0.0 entry");
    };
    assert_eq!(&*chunks[0], &[0.25_f32, 0.5_f32]);
}
