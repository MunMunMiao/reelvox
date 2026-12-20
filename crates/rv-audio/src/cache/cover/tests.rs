use super::*;
use rv_taglib::{TaglibPictureInput, TaglibWriteOptions};
use std::process::Command;

#[cfg(unix)]
#[test]
fn cache_roots_and_cover_entries_do_not_follow_symlinks() {
    use crate::cache::PlaybackCache;
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), b"private").unwrap();
    fs::create_dir(outside.join("cover-1-2-3")).unwrap();
    let linked = dir.path().join("cache");
    symlink(&outside, &linked).unwrap();
    assert!(PlaybackCache::new(&linked).clear(0).is_err());
    assert!(CoverCache::new(&linked).invalidate_track(1).is_err());
    assert!(outside.join("keep").is_file());
    assert!(outside.join("cover-1-2-3").is_dir());
    let covers = dir.path().join("covers");
    fs::create_dir(&covers).unwrap();
    symlink(&outside, covers.join("cover-1-2-3")).unwrap();
    assert!(matches!(
        CoverCache::new(covers).get_cover(1, outside.join("keep"), 2, 3),
        Err(AudioCacheError::Io(error)) if error.kind() == io::ErrorKind::InvalidInput
    ));
}

fn png_1x1() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x00, 0x00, 0x03, 0x00, 0x01, 0x00, 0x05, 0xFE, 0x02, 0xFE, 0xDC, 0xCC,
        0x59, 0xE7, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ]
}

fn write_pcm_wav(path: &Path, sample_rate: u32, seconds: f64) {
    let channels: u16 = 2;
    let frames = (seconds * f64::from(sample_rate)).round() as usize;
    let data_len = u32::try_from(frames * usize::from(channels) * 2).unwrap();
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
        let value = ((t * 440.0 * std::f64::consts::TAU).sin() * 0.4 * f64::from(i16::MAX)) as i16;
        bytes.extend_from_slice(&value.to_le_bytes());
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    fs::write(path, bytes).unwrap();
}

#[test]
fn cover_cache_hit_miss_invalidate_and_corrupt_meta() {
    let ffmpeg = crate::test_support::ffmpeg();
    let dir = tempfile::tempdir().unwrap();
    let flac = dir.path().join("covered.flac");
    let plain = dir.path().join("plain.flac");
    let seed = dir.path().join("seed.wav");
    write_pcm_wav(&seed, 48_000, 0.2);
    let output = Command::new(&ffmpeg)
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(&seed)
        .args(["-c:a", "flac"])
        .arg(&plain)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "ffmpeg flac encode failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::copy(&plain, &flac).unwrap();
    let png = png_1x1();
    rv_taglib::write_audio_metadata(
        &flac,
        &TaglibWriteOptions {
            pictures: Some(vec![TaglibPictureInput {
                data: png.clone(),
                mime_type: Some("image/png".into()),
                description: Some("Front".into()),
                picture_type: Some("Front Cover".into()),
            }]),
            ..TaglibWriteOptions::default()
        },
    )
    .unwrap();

    let cache_dir = dir.path().join("covers");
    let cache = CoverCache::new(&cache_dir);
    assert_eq!(
        cache.status().unwrap(),
        CoverCacheStatus {
            entries: 0,
            bytes: 0
        }
    );
    cache.clear().unwrap();
    assert_eq!(cache.invalidate_track(1).unwrap(), 0);
    assert!(
        cache
            .get_cover(1, dir.path().join("missing.flac"), 1, 1)
            .is_err()
    );

    let expected_version = cover_hash(&png);
    assert_eq!(expected_version.len(), 64);
    assert!(expected_version.starts_with("c399fa2719bb5495"));
    let first = cache.get_cover(10, &flac, 123, 456).unwrap().unwrap();
    assert!(!first.cached);
    assert_eq!(first.bytes, png);
    assert_eq!(first.mime, "image/png");
    assert_eq!(first.version, expected_version);
    assert!(
        cache_dir
            .join("cover-10-123-456")
            .join("original")
            .is_file()
    );
    assert!(
        cache_dir
            .join("cover-10-123-456")
            .read_dir()
            .unwrap()
            .all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp-"))
    );

    let second = cache.get_cover(10, &flac, 123, 456).unwrap().unwrap();
    assert!(second.cached);
    assert_eq!(second.bytes, png);
    let file = cache.get_cover_file(10, &flac, 123, 456).unwrap().unwrap();
    assert_eq!(file.version, expected_version);
    assert_eq!(file.mime, "image/png");
    assert_eq!(fs::read(&file.file_path).unwrap(), png);

    assert!(cache.get_cover(11, &plain, 100, 200).unwrap().is_none());
    assert_eq!(cache.status().unwrap().entries, 1);

    fs::create_dir_all(cache_dir.join("other-dir")).unwrap();
    fs::write(
        cache_dir.join("cover-10-123-456").join("meta.json"),
        r#"{"version":"","mime":"image/png","sizeBytes":1}"#,
    )
    .unwrap();
    let rewritten = cache.get_cover(10, &flac, 123, 456).unwrap().unwrap();
    assert!(!rewritten.cached);
    assert_eq!(rewritten.version, expected_version);

    fs::write(cache_dir.join("cover-10-123-456").join("meta.json"), "{").unwrap();
    assert!(cache.get_cover(10, &plain, 123, 456).unwrap().is_none());
    assert_eq!(cache.status().unwrap().entries, 1);

    cache.get_cover(12, &flac, 1, 2).unwrap();
    assert_eq!(cache.invalidate_track(10).unwrap(), 1);
    assert!(cache.status().unwrap().entries >= 1);
    cache.clear().unwrap();
    assert_eq!(cache.status().unwrap().entries, 0);
    assert!(cache_dir.join("other-dir").is_dir());
}

#[test]
fn cover_cache_bounds_entries_and_bytes_with_lru_and_deduplicates_hashes() {
    let ffmpeg = crate::test_support::ffmpeg();
    let dir = tempfile::tempdir().unwrap();
    let seed = dir.path().join("seed.wav");
    write_pcm_wav(&seed, 48_000, 0.1);
    let base_flac = dir.path().join("base.flac");
    let status = Command::new(&ffmpeg)
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(&seed)
        .args(["-c:a", "flac"])
        .arg(&base_flac)
        .status()
        .unwrap();
    assert!(status.success());

    let make_covered = |name: &str, fill: u8, len: usize| {
        let path = dir.path().join(name);
        fs::copy(&base_flac, &path).unwrap();
        let payload = vec![fill; len];
        let hash = cover_hash(&payload);
        rv_taglib::write_audio_metadata(
            &path,
            &TaglibWriteOptions {
                pictures: Some(vec![TaglibPictureInput {
                    data: payload,
                    mime_type: Some("image/jpeg".into()),
                    description: Some("Front".into()),
                    picture_type: Some("Front Cover".into()),
                }]),
                ..TaglibWriteOptions::default()
            },
        )
        .unwrap();
        (path, hash)
    };

    let (f1, h1) = make_covered("t1.flac", 0x11, 2048);
    let (f2, _h2) = make_covered("t2.flac", 0x22, 2048);
    let (f3, _h3) = make_covered("t3.flac", 0x33, 2048);
    let (f4, _h4) = make_covered("t4.flac", 0x44, 2048);

    let cache_dir = dir.path().join("bounded-covers");
    // Bound entry count to 3 and max bytes to 64 KiB first.
    let cache = CoverCache::with_limits(&cache_dir, 3, 64 * 1024);
    cache.get_cover(1, &f1, 10, 1).unwrap().unwrap();
    cache.get_cover(2, &f2, 10, 1).unwrap().unwrap();
    cache.get_cover(3, &f3, 10, 1).unwrap().unwrap();
    assert_eq!(cache.status().unwrap().entries, 3);
    // Touch track 1 so track 2 becomes LRU victim.
    assert!(cache.get_cover(1, &f1, 10, 1).unwrap().unwrap().cached);
    cache.get_cover(4, &f4, 10, 1).unwrap().unwrap();
    assert_eq!(cache.status().unwrap().entries, 3);
    assert!(!cache_dir.join("cover-2-10-1").exists());
    assert!(cache_dir.join("cover-1-10-1").exists());

    // Same cover hash across multiple album tracks shares a single in-memory payload!
    cache
        .get_cover_with_hash(5, &f1, 10, 5, Some(&h1))
        .unwrap()
        .unwrap();
    let telem = cache.telemetry();
    assert!(telem.evictions >= 1);
    assert!(
        telem.unique_cover_hashes < telem.memory_entries + 1,
        "expected shared cover hash deduplication: {telem:?}"
    );

    // Tightening byte budget to 5_000 bytes evicts down to <= 2 entries (~2115 bytes each).
    cache.set_limits(10, 5_000);
    let after_trim = cache.status().unwrap();
    assert!(after_trim.bytes <= 5_000, "bytes={}", after_trim.bytes);
    assert!(after_trim.entries <= 2, "entries={}", after_trim.entries);

    // Concurrent cold reads for the same cover coalesce via single-flight deduplication.
    let cold_cache = CoverCache::with_limits(dir.path().join("single-flight"), 16, 1024 * 1024);
    let barrier = Arc::new(std::sync::Barrier::new(8));
    std::thread::scope(|s| {
        for _ in 0..8 {
            let c = cold_cache.clone();
            let b = Arc::clone(&barrier);
            let p = &f1;
            s.spawn(move || {
                b.wait();
                let res = c.get_cover(42, p, 99, 99).unwrap().unwrap();
                assert_eq!(res.bytes.len(), 2048);
            });
        }
    });
    let sf = cold_cache.telemetry();
    assert_eq!(sf.misses, 1, "expected exactly 1 leader miss, got {sf:?}");
    assert!(sf.deduped_reads >= 1 || sf.hits >= 7, "telem={sf:?}");

    // Regression tests for:
    // 1) `in_flight_hashes` ownership when a warm disk entry shares the same hint;
    // 2) Cross-track fallback when a hinted peer fails or lacks a cover (no poisoning / false hits);
    // 3) Zero-limit `get_cover_file` returning a valid on-disk file without dangling paths.
    let edge_cache = CoverCache::with_limits(dir.path().join("edge-cases"), 8, 1024 * 1024);
    // Prime disk entry for track 20, then clear in-memory LRU via a fresh CoverCache handle.
    edge_cache.get_cover(20, &f1, 10, 1).unwrap().unwrap();
    let reopened = CoverCache::with_limits(dir.path().join("edge-cases"), 8, 1024 * 1024);
    let hint = h1.clone();
    let leader_op = Arc::new(InFlightOp::new());
    reopened
        .lock_state()
        .in_flight_hashes
        .insert(hint.clone(), Arc::clone(&leader_op));
    // Track 20 has disk_stamp.is_some(), so it takes Action::Load without owning `in_flight_hashes[hint]`.
    let warm = reopened
        .get_cover_with_hash(20, &f1, 10, 1, Some(&h1))
        .unwrap()
        .unwrap();
    assert!(warm.cached);
    assert!(
        reopened
            .lock_state()
            .in_flight_hashes
            .get(&hint)
            .is_some_and(|cur| Arc::ptr_eq(cur, &leader_op)),
        "warm disk Load clobbered another thread's active in_flight_hashes entry"
    );
    // Now simulate leader failing (e.g. missing/corrupt peer track) while Track 21 waits on `hint`:
    // Track 21 must NOT be poisoned by leader's failure and must extract from its own `&f1`!
    let waiter_cache = reopened.clone();
    let f1_clone = f1.clone();
    let h1_clone = h1.clone();
    let waiter = std::thread::spawn(move || {
        waiter_cache
            .get_cover_with_hash(21, &f1_clone, 10, 2, Some(&h1_clone))
            .unwrap()
            .unwrap()
    });
    // Fail the leader only once Track 21 holds the in-flight op (this test, the map, and the
    // waiter's clone), so the waiter path is the one exercised. A sleep only made it likely.
    let registered = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while Arc::strong_count(&leader_op) < 3 {
        assert!(
            std::time::Instant::now() < registered,
            "Track 21 never waited on the in-flight hash"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    reopened.lock_state().in_flight_hashes.remove(&hint);
    leader_op.finish(InFlightOutcome::Failed("peer track failed".to_owned()));
    let recovered = waiter.join().unwrap();
    assert_eq!(recovered.bytes.len(), 2048);

    // Coverless single-flight must NOT record false cache hits.
    let plain_cache = CoverCache::with_limits(dir.path().join("plain-sf"), 8, 1024 * 1024);
    assert!(
        plain_cache
            .get_cover(99, &base_flac, 1, 1)
            .unwrap()
            .is_none()
    );
    assert_eq!(plain_cache.telemetry().hits, 0);
    assert_eq!(plain_cache.telemetry().misses, 1);

    // Zero-limit `get_cover_file` must keep `memory_entries == 0` while still returning an
    // existing, readable file on disk (never a deleted dangling path).
    let zero_cache = CoverCache::with_limits(dir.path().join("zero-limit"), 0, 0);
    let zero_file = zero_cache.get_cover_file(30, &f1, 10, 3).unwrap().unwrap();
    assert!(zero_file.file_path.is_file());
    assert_eq!(fs::read(&zero_file.file_path).unwrap().len(), 2048);
    assert_eq!(zero_cache.telemetry().memory_entries, 0);
    assert_eq!(zero_cache.telemetry().memory_bytes, 0);
}

#[test]
fn get_cover_file_with_hash_disk_hit_skips_loading_bytes_into_memory() {
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("covers");
    let audio = dir.path().join("song.bin");
    fs::write(&audio, b"stub").unwrap();
    let entry = cache_dir.join("cover-7-42-100");
    fs::create_dir_all(&entry).unwrap();
    let bytes = vec![0xAB_u8; 4096];
    let version = cover_hash(&bytes);
    fs::write(entry.join("original"), &bytes).unwrap();
    fs::write(
        entry.join("meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": version,
            "mime": "image/jpeg",
            "sizeBytes": bytes.len(),
        }))
        .unwrap(),
    )
    .unwrap();

    let cache = CoverCache::with_limits(&cache_dir, 8, 1024 * 1024);
    let hit = cache
        .get_cover_file_with_hash(7, &audio, 42, 100, Some(&version))
        .unwrap()
        .expect("disk metadata hit");
    assert_eq!(hit.version, version);
    assert_eq!(hit.mime, "image/jpeg");
    assert_eq!(hit.file_path, entry.join("original"));
    let telem = cache.telemetry();
    assert_eq!(telem.hits, 1);
    assert_eq!(telem.misses, 0);
    assert_eq!(telem.memory_entries, 0);
    assert_eq!(telem.memory_bytes, 0);
}

/// Fills `cache` with `tracks` in-memory entries and matching entry directories.
fn seed_cover_entries(cache: &CoverCache, tracks: i64) {
    fs::create_dir_all(&cache.inner.dir).unwrap();
    let mut state = cache.lock_state();
    state.max_entries = usize::MAX;
    state.max_bytes = u64::MAX;
    for track_id in 0..tracks {
        let key = CoverKey {
            track_id,
            size: 10,
            mtime: 20,
        };
        fs::create_dir(cache.inner.dir.join(key.dir_name())).unwrap();
        let stamp = DiskEntryStamp {
            meta_len: 1,
            meta_modified: None,
            bin_len: 1,
        };
        let version = format!("{track_id:064x}");
        let payload = CoverPayload::Owned(vec![1, 2, 3]);
        let _ = state.insert_and_collect_evictions(
            &cache.inner.dir,
            key,
            version,
            "image/png".into(),
            payload,
            stamp,
            false,
        );
    }
}

#[test]
fn batched_cover_invalidation_scans_once_however_many_tracks_it_drops() {
    let dir = tempfile::tempdir().unwrap();
    let scan_work = |tracks: i64, dropped: i64| {
        let cache = CoverCache::new(dir.path().join(format!("covers-{tracks}-{dropped}")));
        seed_cover_entries(&cache, tracks);
        let ids: Vec<i64> = (0..dropped).collect();
        cache.inner.scan_work.store(0, Ordering::Relaxed);
        assert_eq!(cache.invalidate_tracks(&ids).unwrap(), dropped as usize);
        assert_eq!(
            cache.telemetry().memory_entries,
            (tracks - dropped) as usize
        );
        let left = fs::read_dir(&cache.inner.dir).unwrap().count();
        assert_eq!(left, (tracks - dropped) as usize);
        cache.inner.scan_work.load(Ordering::Relaxed)
    };
    // One pass over entries, LRU order and directory: 3 slots per cached track, whatever
    // the number of ids. Looping `invalidate_track` would cost `dropped` passes.
    assert_eq!(scan_work(64, 1), 3 * 64);
    assert_eq!(scan_work(64, 32), 3 * 64);
    assert_eq!(scan_work(128, 64), 3 * 128);
    assert_eq!(scan_work(64, 0), 0, "an empty batch touches nothing");
}

#[test]
fn cover_entry_directory_names_carry_the_track_id() {
    assert_eq!(CoverKey::track_id_of_dir("cover-42-10-20"), Some(42));
    assert_eq!(CoverKey::track_id_of_dir("cover--7-10-20"), Some(-7));
    assert_eq!(CoverKey::track_id_of_dir("cover-42"), None);
    assert_eq!(CoverKey::track_id_of_dir("covers-42-1-2"), None);
    assert_eq!(CoverKey::track_id_of_dir(".tmp-cover-42-1-2"), None);
}

#[test]
fn cover_cache_reads_legacy_16_hex_meta_and_ignores_short_hash_hints() {
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("legacy-covers");
    let audio = dir.path().join("stub.bin");
    fs::write(&audio, b"stub").unwrap();
    let entry = cache_dir.join("cover-9-12-34");
    fs::create_dir_all(&entry).unwrap();
    let bytes = vec![0x5Au8; 256];
    let legacy_version = cover_hash(&bytes)[..16].to_owned();
    fs::write(entry.join("original"), &bytes).unwrap();
    fs::write(
        entry.join("meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "version": legacy_version,
            "mime": "image/png",
            "sizeBytes": bytes.len(),
        }))
        .unwrap(),
    )
    .unwrap();

    let cache = CoverCache::with_limits(&cache_dir, 8, 1024 * 1024);
    let hit = cache
        .get_cover_with_hash(9, &audio, 12, 34, Some(&legacy_version))
        .unwrap()
        .expect("legacy 16-hex on-disk entry should remain readable");
    assert!(hit.cached);
    assert_eq!(hit.version, legacy_version);
    assert_eq!(hit.bytes, bytes);

    // A short (< 64 hex) hint must NOT coalesce across tracks via `hash_blobs`.
    let short_hit_err = cache.get_cover_with_hash(10, &audio, 12, 34, Some(&legacy_version));
    // Track 10 has no disk entry and `stub.bin` is not a real audio file, so bypassing the
    // short hint reaches TagLib extraction rather than silently cloning Track 9's bytes.
    assert!(short_hit_err.is_err());
}

#[test]
fn cache_extracts_primary_cover_with_the_injected_taglib() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source.flac");
    let taglib = Arc::new(crate::taglib_exec::tests::RecordingTaglib::default());
    let cache = CoverCache::with_taglib(dir.path().join("covers"), taglib.clone());

    let art = cache.get_cover(1, &path, 100, 10).unwrap().unwrap();
    assert_eq!(art.bytes, [1, 2, 3]);
    assert_eq!(art.mime, "image/png");
    assert_eq!(art.version, cover_hash(&art.bytes));
    assert_eq!(*taglib.cover_calls.lock().unwrap(), [path]);
}

#[test]
fn cover_cache_uses_sibling_cover_jpg_for_sacd_iso_and_dff_but_ignores_it_for_mp3_and_flac() {
    let dir = tempfile::tempdir().unwrap();
    let album_dir = dir.path().join("sacd_album");
    fs::create_dir_all(&album_dir).unwrap();

    let cover_bytes = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46];
    let cover_jpg = album_dir.join("Cover.JPG");
    fs::write(&cover_jpg, &cover_bytes).unwrap();

    let iso = album_dir.join("disc.iso");
    fs::write(&iso, b"SACD_STUB").unwrap();
    let dff = album_dir.join("disc.dff");
    fs::write(&dff, b"FRM8_STUB").unwrap();
    let mp3 = album_dir.join("track.mp3");
    let flac = album_dir.join("track.flac");
    let seed = dir.path().join("seed.wav");
    write_pcm_wav(&seed, 44_100, 0.1);
    let ffmpeg = crate::test_support::ffmpeg();
    let st_mp3 = Command::new(&ffmpeg)
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(&seed)
        .args(["-c:a", "libmp3lame", "-b:a", "128k"])
        .arg(&mp3)
        .status()
        .unwrap();
    assert!(st_mp3.success());
    let st_flac = Command::new(&ffmpeg)
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(&seed)
        .args(["-c:a", "flac"])
        .arg(&flac)
        .status()
        .unwrap();
    assert!(st_flac.success());

    assert_eq!(
        find_disc_folder_artwork(&iso),
        Some((cover_jpg.clone(), "image/jpeg"))
    );
    assert_eq!(
        find_disc_folder_artwork(&dff),
        Some((cover_jpg, "image/jpeg"))
    );
    assert_eq!(find_disc_folder_artwork(&mp3), None);
    assert_eq!(find_disc_folder_artwork(&flac), None);

    let cache = CoverCache::new(dir.path().join("covers"));
    let iso_art = cache
        .get_cover(1, &iso, 9, 100)
        .unwrap()
        .expect("ISO should use sibling Cover.JPG");
    assert_eq!(iso_art.mime, "image/jpeg");
    assert_eq!(iso_art.bytes, cover_bytes);

    let dff_art = cache
        .get_cover(2, &dff, 9, 100)
        .unwrap()
        .expect("DFF should use sibling Cover.JPG");
    assert_eq!(dff_art.mime, "image/jpeg");
    assert_eq!(dff_art.bytes, cover_bytes);

    // MP3 & FLAC without embedded artwork MUST remain None (NoCover preserved).
    assert!(cache.get_cover(3, &mp3, 10, 100).unwrap().is_none());
    assert!(cache.get_cover(4, &flac, 42, 100).unwrap().is_none());
}

#[test]
fn cover_art_cache_byte_budget_evicts_lru_entries_and_clear_resets_usage() {
    use crate::CoverArtCache;

    let dir = tempfile::tempdir().unwrap();
    let cache = CoverArtCache::new(dir.path().join("covers"));
    assert_eq!(cache.max_bytes(), DEFAULT_COVER_CACHE_MAX_BYTES);

    // Prepare 3 distinct SACD folders with ~4 KiB Cover.jpg files so each has a unique hash & size.
    let mut isos = Vec::new();
    for idx in 1..=3_u8 {
        let folder = dir.path().join(format!("disc_{idx}"));
        fs::create_dir_all(&folder).unwrap();
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0];
        jpg.extend(std::iter::repeat_n(idx, 4_092));
        fs::write(folder.join("Cover.jpg"), &jpg).unwrap();
        let iso = folder.join("disc.iso");
        fs::write(&iso, b"SACD_STUB").unwrap();
        isos.push(iso);
    }

    for (i, iso) in isos.iter().enumerate() {
        let res = cache
            .get_cover((i + 1) as i64, iso, 9, 100)
            .unwrap()
            .unwrap();
        assert_eq!(res.bytes.len(), 4_096);
    }
    let used_three = cache.used_bytes().unwrap();
    assert!(
        used_three >= 12_288,
        "expected >= 12 KiB on disk, got {used_three}"
    );
    assert_eq!(cache.memory_bytes(), 12_288);

    // Shrinking max_bytes to 9 KiB must immediately evict the oldest LRU entry (track 1),
    // retaining tracks 2 and 3 within budget.
    cache.set_max_bytes(9_216);
    assert_eq!(cache.max_bytes(), 9_216);
    let used_shrunk = cache.used_bytes().unwrap();
    assert!(
        used_shrunk <= 9_216,
        "expected used_bytes <= 9216 after set_max_bytes, got {used_shrunk}"
    );
    assert_eq!(cache.memory_bytes(), 8_192);

    // Clearing the cache removes all on-disk and in-memory bytes.
    cache.clear().unwrap();
    let status = cache.status().unwrap();
    assert_eq!(status.entries, 0);
    assert_eq!(status.bytes, 0);
    assert_eq!(cache.used_bytes().unwrap(), 0);
    assert_eq!(cache.memory_bytes(), 0);
}
