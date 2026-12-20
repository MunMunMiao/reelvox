//! Loads, in-place native seeks and voice replacement, rendered through a [`TestDevice`].

use std::cell::RefCell;
use std::rc::Rc;

use super::*;

#[test]
fn native_seek_never_waits_for_the_callback() {
    // Nothing renders here: a seek prepares and hands over the new ring on its own.
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tone.wav");
    write_sine(&wav, 3.0);
    for autoplay in [true, false] {
        let player = headless_player();
        let (mut engine, _device) = manual_engine(&player);
        let source = source_for(&wav, 1, 3.0);
        assert!(engine.start_playback(&source, PlaybackStart::LoadAt(0.25), autoplay));
        assert_eq!(player.state().current_time, 0.25);
        let (reply, result) = mpsc::channel();
        assert!(!handle_cmd(
            &mut engine,
            Cmd::SeekIfGeneration {
                seconds: 1.0,
                expected_generation: player.playback_generation(),
                resume: false,
                reply,
            }
        ));
        assert!(result.try_recv().unwrap());
        engine.tick();
        assert_eq!(player.state().current_time, 1.0);
        drop(engine);
        assert!(player.load_track(source));
        assert!(player.seek_if_generation(1.0, player.playback_generation()));
    }
}

#[test]
fn native_seek_refreshes_a_moved_track_while_playing_or_paused() {
    for (autoplay, move_during_seek) in [(true, false), (false, false), (true, true)] {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.wav");
        let moved = dir.path().join("moved.wav");
        write_sine(&original, 2.0);
        let player = headless_player();
        let (mut engine, _device) = manual_engine(&player);
        let source = source_for(&original, 1, 2.0);
        let mut resolved = source_for(&moved, 1, 2.0);
        resolved.title = "Updated title".into();
        let calls = Arc::new(AtomicU64::new(0));
        player.set_track_resolver(Some(Arc::new({
            let calls = Arc::clone(&calls);
            move |item| {
                assert_eq!(item.id, 1);
                calls.fetch_add(1, Ordering::Relaxed);
                Ok(resolved.clone())
            }
        })));
        assert!(engine.start_playback(&source, PlaybackStart::LoadAt(0.0), autoplay));
        let generation = player.playback_generation();
        let control = control_of(&engine);
        let status = player.state().status;

        if move_during_seek {
            let moved = moved.clone();
            engine.before_native_seek = Some(Box::new(move || {
                std::fs::rename(original, moved).unwrap();
            }));
        } else {
            std::fs::rename(original, &moved).unwrap();
        }

        assert!(
            engine.seek_if_generation(0.5, generation, false),
            "{:?}",
            player.state()
        );
        assert_eq!(player.state().status, status);
        assert_eq!(player.state().current_time, 0.5);
        assert_eq!(player.state().title, "Updated title");
        assert_eq!(
            player.lock_model().active.as_ref().unwrap().file_path,
            moved
        );
        if !move_during_seek {
            assert!(Arc::ptr_eq(&control, &control_of(&engine)));
        }
        assert!(engine.seek(1.0));
        assert_eq!(player.state().current_time, 1.0);
        assert_eq!(player.playback_generation(), generation);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn native_restart_refreshes_a_moved_track_on_resume_or_repeat_one() {
    for repeat_one in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.wav");
        let moved = dir.path().join("moved.wav");
        write_sine(&original, 1.0);
        let player = headless_player();
        let (mut engine, mut device) = manual_engine(&player);
        let resolved = source_for(&moved, 1, 1.0);
        player.set_track_resolver(Some(Arc::new(move |item| {
            assert_eq!(item.id, 1);
            Ok(resolved.clone())
        })));
        assert!(engine.start_playback(
            &source_for(&original, 1, 1.0),
            PlaybackStart::LoadAt(0.5),
            true,
        ));
        let control = control_of(&engine);
        engine.pause();
        std::fs::rename(original, &moved).unwrap();

        let expected_position = if repeat_one {
            player.set_mode(PlaybackMode::RepeatOne);
            engine.resume();
            device.pull(60_000);
            assert!(control.ended());
            engine.tick();
            0.0
        } else {
            control.end();
            engine.resume();
            0.5
        };

        assert_eq!(
            player.state().status,
            PlayerStatus::Playing,
            "{:?}",
            player.state()
        );
        assert_eq!(player.state().current_time, expected_position);
        assert_eq!(
            player.lock_model().active.as_ref().unwrap().file_path,
            moved
        );
        assert!(device.pull(4096).iter().any(|sample| sample.abs() > 0.1));
    }
}

#[test]
fn native_seek_reports_missing_track_when_resolver_cannot_reopen_it() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("original.wav");
    let moved = dir.path().join("moved.wav");
    let source = source_for(&original, 1, 1.0);
    for resolved in [
        None,
        Some(source_for(&dir.path().join("missing.wav"), 1, 1.0)),
        Some(source_for(&moved, 2, 1.0)),
    ] {
        write_sine(&original, 1.0);
        let player = headless_player();
        let (mut engine, _device) = manual_engine(&player);
        if let Some(resolved) = resolved {
            player.set_track_resolver(Some(Arc::new(move |_| Ok(resolved.clone()))));
        }
        assert!(engine.start_playback(&source, PlaybackStart::LoadAt(0.0), false));
        std::fs::rename(&original, &moved).unwrap();

        assert!(!engine.seek(0.5));
        let state = player.state();
        assert_eq!(state.status, PlayerStatus::Error);
        assert_eq!(state.track_id, Some(1));
        assert!(
            state
                .error_message
                .unwrap()
                .contains("missing or unreadable")
        );
        assert!(player.lock_model().active.is_none());
    }
}

#[test]
fn voice_replacement_switches_without_overlap() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("new.wav");
    write_wav(&wav, 48_000, 2, &[16_384; 4096]);
    let player = headless_player();
    let (mut engine, mut device) = manual_engine(&player);
    let (channels, sample_rate) = stereo_48k();
    engine.backend.as_mut().unwrap().device_format = Some((channels, sample_rate));
    let old = super::super::bench::SliceBlockSource::new(channels, sample_rate, vec![0.25; 4096]);
    engine.enqueue_f64(Box::new(old), 0.0, true);
    assert_eq!(device.pull(2), [0.25, 0.25]);
    assert!(engine.start_playback(&source_for(&wav, 2, 0.04), PlaybackStart::LoadAt(0.0), true));
    assert_eq!(device.pull(16), [0.5; 16]);
    assert!(engine.start_playback(
        &source_for(&wav, 3, 0.04),
        PlaybackStart::LoadAt(0.0),
        false
    ));
    assert_eq!(device.pull(16), [0.0; 16]);
    engine.resume();
    assert_eq!(device.next(), Some(0.5));
}

#[test]
fn voice_replacement_converts_every_track_to_the_device_format() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("stereo.wav");
    write_wav(&wav, 44_100, 2, &[16_384, -8192].repeat(4096));
    let player = headless_player();
    let (mut engine, mut device) = manual_engine(&player);
    let (channels, sample_rate) = stereo_48k();
    engine.backend.as_mut().unwrap().device_format = Some((channels, sample_rate));
    let old = super::super::bench::SliceBlockSource::new(
        std::num::NonZeroU16::new(1).unwrap(),
        sample_rate,
        vec![0.25; 4096],
    );
    engine.enqueue_f64(Box::new(old), 0.0, true);
    assert_eq!(device.pull(2), [0.25, 0.25], "mono plays on both channels");
    assert!(engine.start_playback(&source_for(&wav, 2, 0.09), PlaybackStart::LoadAt(0.0), true));
    for idx in 0..512 {
        let frame = device.pull(2);
        assert!(
            (frame[0] + 2.0 * frame[1]).abs() < 1.0e-5,
            "stereo L=-2R violated at frame {idx}: {frame:?}"
        );
        if idx >= 256 {
            assert!(
                (frame[0] - 0.5).abs() < 1.0e-3 && (frame[1] + 0.25).abs() < 1.0e-3,
                "Sinc resampler did not settle at frame {idx}: {frame:?}"
            );
        }
    }
    let position = control_of(&engine).position();
    assert!((position - 512.0 / 48_000.0).abs() < 3.0 / 44_100.0);
}

#[test]
fn repeated_paused_native_seeks_preserve_stereo_frames_and_time() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("stereo.wav");
    let mut pcm = [16_384, -8192].repeat(48_000);
    pcm.extend([-16_384, 4096].repeat(48_000));
    write_wav(&wav, 48_000, 2, &pcm);
    let source = source_for(&wav, 1, 2.0);

    for (target, frame) in [(0.0, [0.5, -0.25]), (1.0, [-0.5, 0.125])] {
        let player = headless_player();
        let (mut engine, mut device) = manual_engine(&player);
        assert!(engine.start_playback(&source, PlaybackStart::LoadAt(0.0), false));
        let generation = player.playback_generation();
        let control = control_of(&engine);
        for _ in 0..2 {
            assert!(engine.seek_if_generation(target, generation, false));
            assert_eq!(control.position(), target);
            assert_eq!(player.state().current_time, target);
        }
        assert_eq!(device.pull(2), [0.0; 2]);
        assert_eq!(player.state().status, PlayerStatus::Paused);
        assert_eq!(control.position(), target);
        engine.resume();

        for _ in 0..2048 {
            assert_eq!(device.pull(2), frame, "seek to {target}");
        }
        assert_eq!(
            control.frame_position.load(Ordering::Relaxed),
            (target * 48_000.0) as u64 + 2048
        );
        engine.tick();
        assert_eq!(player.state().current_time, control.position());
        assert_eq!(player.playback_generation(), generation);
    }
}

#[test]
fn playing_native_seek_restarts_the_resampler_at_a_stereo_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("resampled.wav");
    let mut pcm = [16_384, -8192].repeat(44_100);
    pcm.extend([-16_384, 4096].repeat(44_100));
    write_wav(&wav, 44_100, 2, &pcm);
    let player = headless_player();
    let (mut engine, mut device) = manual_engine(&player);
    engine.backend.as_mut().unwrap().device_format = Some(stereo_48k());
    assert!(engine.start_playback(&source_for(&wav, 1, 2.0), PlaybackStart::LoadAt(0.0), true,));

    let control = control_of(&engine);
    let first_l = device.next().unwrap();
    assert!(first_l > 0.4, "first_l={first_l}");
    assert!(engine.seek(1.0));
    assert_eq!(player.state().current_time, 1.0);
    let rest_r = device.next().unwrap();
    assert!(
        (first_l + 2.0 * rest_r).abs() < 1.0e-5,
        "the rendered frame did not complete cleanly: [{first_l}, {rest_r}]"
    );
    assert_eq!(control.position(), 1.0);
    for idx in 0..512 {
        let frame = device.pull(2);
        assert!(
            (frame[0] + 4.0 * frame[1]).abs() < 1.0e-5,
            "post-seek stereo L=-4R violated at frame {idx}: {frame:?}"
        );
        if idx >= 256 {
            assert!(
                (frame[0] + 0.5).abs() < 1.0e-3 && (frame[1] - 0.125).abs() < 1.0e-3,
                "post-seek Sinc resampler did not settle at frame {idx}: {frame:?}"
            );
        }
    }
    assert_eq!(control.position(), (48_000 + 512) as f64 / 48_000.0);
}

#[test]
fn native_seek_prepares_the_new_ring_while_the_callback_keeps_playing() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("prepared.wav");
    write_wav(&wav, 48_000, 2, &[-16_384, 4096].repeat(4096));
    let source = source_for(&wav, 1, 0.08);
    let player = headless_player();
    let (mut engine, device) = manual_engine(&player);
    let device = Rc::new(RefCell::new(device));
    let (channels, sample_rate) = stereo_48k();
    let old = super::super::bench::SliceBlockSource::new(
        channels,
        sample_rate,
        [0.5, -0.25].repeat(4096),
    );
    let meta = engine.enqueue_f64(Box::new(old), 0.0, true);
    engine.mark_loaded(&source, meta, PlaybackStart::LoadAt(0.0), true);
    let control = control_of(&engine);
    let callback = Rc::clone(&device);
    engine.before_native_seek = Some(Box::new(move || {
        // The decoder for the new position is being opened; the old ring still plays.
        assert_eq!(callback.borrow_mut().pull(2), [0.5, -0.25]);
    }));

    assert!(engine.seek(0.025));
    assert!(Arc::ptr_eq(&control_of(&engine), &control));
    assert_eq!(device.borrow_mut().pull(2), [-0.5, 0.125]);
}

#[test]
fn native_end_during_seek_reopens_the_track_in_the_same_transport_state() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tone.wav");
    write_sine(&wav, 3.0);
    let source = source_for(&wav, 1, 3.0);
    for autoplay in [true, false] {
        let player = headless_player();
        let (mut engine, device) = manual_engine(&player);
        let device = Rc::new(RefCell::new(device));
        let (channels, sample_rate) = stereo_48k();
        let one_sample = super::super::bench::SliceBlockSource::new(
            std::num::NonZeroU16::new(1).unwrap(),
            sample_rate,
            vec![0.25],
        );
        let _ = channels;
        let meta = engine.enqueue_f64(Box::new(one_sample), 0.0, true);
        engine.mark_loaded(&source, meta, PlaybackStart::LoadAt(0.0), true);
        let old = control_of(&engine);
        assert_eq!(device.borrow_mut().next(), Some(0.25));
        if autoplay {
            // The voice reaches its end while the seek opens the new decoder: the swap loses
            // to the end and the seek reopens the track.
            let callback = Rc::clone(&device);
            let ended = Arc::clone(&old);
            engine.before_native_seek = Some(Box::new(move || {
                callback.borrow_mut().pull(2);
                assert!(ended.ended());
            }));
        } else {
            device.borrow_mut().pull(2);
            assert!(old.ended());
            engine.pause();
        }
        let before = player.state();
        let generation = player.playback_generation();

        assert!(engine.seek_if_generation(1.0, generation, false));
        assert!(old.ended());
        assert!(!Arc::ptr_eq(&control_of(&engine), &old));
        assert_eq!(player.state().status, before.status);
        assert_eq!(player.state().current_time, 1.0);
        let rendered = device.borrow_mut().pull(4096);
        if !autoplay {
            assert!(rendered.iter().all(|sample| *sample == 0.0));
        }
        engine.tick();
        if autoplay {
            assert!((1.02..1.1).contains(&player.state().current_time));
        } else {
            assert_eq!(player.state().current_time, 1.0);
        }
        assert_eq!(player.playback_generation(), generation);
        engine.stop();
        assert!(engine.backend.as_ref().unwrap().source.is_none());
        engine.tick();
        assert_eq!(player.state().status, PlayerStatus::Idle);
    }
}

#[test]
fn native_seek_position_cannot_cross_repeat_advance_or_load() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tone.wav");
    write_sine(&wav, 0.1);
    let first = source_for(&wav, 1, 0.1);
    let next = source_for(&wav, 2, 0.1);
    for mode in [
        Some(PlaybackMode::RepeatOne),
        Some(PlaybackMode::Sequential),
        None,
    ] {
        let player = headless_player();
        player.set_gapless_enabled(false);
        player.set_queue(vec![queue_item(1), queue_item(2)]);
        player.set_track_resolver(Some(Arc::new({
            let next = next.clone();
            move |_| Ok(next.clone())
        })));
        let (mut engine, mut device) = manual_engine(&player);
        assert!(engine.start_playback(&first, PlaybackStart::LoadAt(0.0), true));
        assert!(engine.seek(0.075));
        device.pull(2500);
        assert!(control_of(&engine).ended());

        if let Some(mode) = mode {
            player.set_mode(mode);
            engine.tick();
        } else {
            engine.stop();
            assert!(engine.start_playback(&next, PlaybackStart::LoadAt(0.0), true));
        }

        let state = player.state();
        assert_eq!(state.status, PlayerStatus::Playing);
        assert_eq!(state.current_time, 0.0);
        let expected_id = if mode == Some(PlaybackMode::RepeatOne) {
            1
        } else {
            2
        };
        assert_eq!(state.track_id, Some(expected_id));
        device.pull(4096);
        engine.tick();
        assert!(
            (0.02..0.1).contains(&player.state().current_time),
            "{mode:?} applied the old seek"
        );
    }
}

#[test]
fn native_seek_preserves_stereo_alignment_and_resets_eq_and_rms() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("stereo.wav");
    let mut pcm = [4_096, -8_192].repeat(48_000);
    pcm.extend([-12_288, 2_048].repeat(48_000));
    write_wav(&wav, 48_000, 2, &pcm);
    let mut source = source_for(&wav, 1, 2.0);
    source.replay_gain_db = Some(6.0);
    for bands in [
        vec![],
        vec![EqBand {
            freq_hz: 1000.0,
            gain_db: 3.0,
            q: None,
        }],
    ] {
        let player = headless_player();
        player.set_eq_bands(bands.clone()).unwrap();
        let (mut engine, mut device) = manual_engine(&player);
        assert!(engine.start_playback(&source, PlaybackStart::LoadAt(0.0), true));
        device.pull(1025);
        assert!(player.measure_rms() > 0.1);

        assert!(engine.seek(1.25));
        assert_eq!(player.measure_rms(), 0.0);
        assert_eq!(player.state().current_time, 1.25);
        assert!(device.next().unwrap() < 0.0, "finish the old stereo frame");
        let expected =
            build_native_source(&source, 1.25, &bands, Arc::new(AtomicU64::new(0)), false).unwrap();
        let expected: Vec<f32> = expected.map(|s| s as f32).take(1024).collect();
        let actual = device.pull(1024);
        assert_eq!(actual, expected);
        assert!(actual[0] < 0.0 && actual[1] > 0.0);
        assert!((player.measure_rms() - rv_dsp::compute_pcm_rms(&expected)).abs() < 1.0e-6);
    }
}

#[test]
fn watch_position_updates_are_throttled_while_state_stays_fresh() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("throttle.wav");
    write_sine(&wav, 2.0);
    let player = headless_player();
    let (mut engine, mut device) = manual_engine(&player);
    let mut watch = player.subscribe();

    assert!(engine.start_playback(&source_for(&wav, 1, 2.0), PlaybackStart::LoadAt(0.0), true));
    watch.borrow_and_update();

    let mut watch_events = 0_usize;
    for step in 1..=50_usize {
        device.pull(961 * 2);
        engine.tick();
        assert!(
            (player.state().current_time - (step as f64 * (961.0 / 48_000.0))).abs() < 0.005,
            "snapshot current_time should stay 20ms-fresh"
        );
        if watch.has_changed().unwrap_or(false) {
            watch.borrow_and_update();
            watch_events += 1;
        }
    }
    assert!(
        (4..=6).contains(&watch_events),
        "expected ~5 Hz watch position broadcasts over 1.0s, got {watch_events}"
    );

    assert!(engine.seek(0.10));
    assert!(
        watch.has_changed().unwrap_or(false),
        "rewind seek must notify watch immediately"
    );
}

#[test]
fn pause_and_resume_mid_block_and_near_eof_preserves_every_frame() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("pause_exact_100f.wav");
    let frames = 100_usize;
    let mut pcm = Vec::with_capacity(frames * 2);
    for i in 1..=frames {
        let l = (i * 200) as i16;
        pcm.push(l);
        pcm.push(-l);
    }
    write_wav(&wav, 48_000, 2, &pcm);
    let source = source_for(&wav, 1, 100.0 / 48_000.0);
    let expected: Vec<f32> =
        build_native_source(&source, 0.0, &[], Arc::new(AtomicU64::new(0)), false)
            .unwrap()
            .map(|s| s as f32)
            .collect();
    assert_eq!(expected.len(), frames * 2);

    let player = headless_player();
    let (mut engine, mut device) = manual_engine(&player);
    assert!(engine.start_playback(&source, PlaybackStart::LoadAt(0.0), true));
    let control = control_of(&engine);

    // 1. Five frames, leaving the rest of the DSP block unread.
    assert_eq!(device.pull(5 * 2), &expected[..10]);
    assert_eq!(control.frame_position.load(Ordering::Relaxed), 5);

    // 2. Pause mid-block: silence, and nothing of the block is discarded.
    engine.pause();
    assert_eq!(device.pull(4), vec![0.0; 4]);
    assert_eq!(control.frame_position.load(Ordering::Relaxed), 5);

    // 3. Resume and play up to near the end.
    engine.resume();
    assert_eq!(device.pull(69 * 2), &expected[10..148]);
    assert_eq!(control.frame_position.load(Ordering::Relaxed), 74);

    // 4. Pause after the feeder reached the end of the file, then resume and drain.
    engine.pause();
    assert_eq!(device.pull(4), vec![0.0; 4]);
    assert_eq!(control.frame_position.load(Ordering::Relaxed), 74);

    engine.resume();
    assert_eq!(device.pull(26 * 2), &expected[148..200]);
    assert_eq!(control.frame_position.load(Ordering::Relaxed), 100);

    // The next period finds the ring drained at its end and ends the voice.
    assert!(!control.ended());
    let _ = device.next();
    assert!(control.ended());
}

#[test]
fn live_eq_update_transitions_smoothly_during_ffmpeg_playback() {
    crate::test_support::ffmpeg();
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("live_ffmpeg_eq.wav");
    write_sine(&wav, 2.0);
    let player = headless_player();
    player.set_decoder_preferences(rv_core::DecoderPreferences {
        uncompressed_pcm: rv_core::DecoderEnginePreference::FfmpegSidecar,
        ..Default::default()
    });
    let (mut engine, mut device) = manual_engine(&player);
    let mut source = source_for(&wav, 1, 2.0);
    source.cue_start_ms = Some(0);
    assert!(engine.start_playback(&source, PlaybackStart::LoadAt(0.0), true));
    assert_eq!(
        player
            .state()
            .signal_path
            .as_ref()
            .map(|sp| sp.decoder_backend),
        Some(rv_core::DecoderBackendId::FfmpegSidecar)
    );
    assert_live_eq_boost(&player, &mut device);
}

#[test]
fn live_eq_update_transitions_smoothly_during_native_playback() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("live_eq.wav");
    write_sine(&wav, 2.0);
    let player = headless_player();
    let (mut engine, mut device) = manual_engine(&player);
    assert!(engine.start_playback(&source_for(&wav, 1, 2.0), PlaybackStart::LoadAt(0.0), true));
    assert_live_eq_boost(&player, &mut device);
    assert!(player.telemetry().frames_processed >= 2048);
}

/// +12 dB at 440 Hz mid-stream: no discontinuity at the switch, then a louder steady state.
fn assert_live_eq_boost(player: &AudioPlayer, device: &mut TestDevice) {
    let before = device.pull(1024);
    let flat_rms = rv_dsp::compute_pcm_rms(&before);
    let last_sample = *before.last().unwrap();

    player
        .set_eq_bands(vec![EqBand {
            freq_hz: 440.0,
            gain_db: 12.0,
            q: Some(1.414),
        }])
        .unwrap();

    let transition = device.pull(1024);
    let steady_boosted = device.pull(2048);
    let boosted_rms = rv_dsp::compute_pcm_rms(&steady_boosted);
    assert!(
        (transition[0] - last_sample).abs() < 0.15,
        "discontinuous jump at the EQ update: {} -> {}",
        last_sample,
        transition[0]
    );
    assert!(
        boosted_rms > flat_rms * 2.0,
        "live EQ did not boost the stream: flat={flat_rms}, boosted={boosted_rms}"
    );
}

#[test]
fn load_and_play_at_starts_at_requested_offset() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("offset.wav");
    let mut pcm = [16_384, -8_192].repeat(48_000);
    pcm.extend([-16_384, 4_096].repeat(48_000));
    write_wav(&wav, 48_000, 2, &pcm);
    let source = source_for(&wav, 1, 2.0);
    let player = headless_player();
    let (mut engine, mut device) = manual_engine(&player);
    let (reply, result) = mpsc::channel();
    assert!(!handle_cmd(
        &mut engine,
        Cmd::Load {
            source: Box::new(source),
            autoplay: true,
            start_seconds: 1.0,
            reply,
        }
    ));
    assert!(result.try_recv().unwrap());
    assert_eq!(player.state().status, PlayerStatus::Playing);
    assert_eq!(player.state().current_time, 1.0);
    assert_eq!(device.pull(2), [-0.5, 0.125]);
    engine.tick();
    assert!(player.state().current_time >= 1.0);
}

#[test]
fn seek_and_play_if_generation_resumes_paused_track_atomically_and_rejects_stale_generation() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("resume.wav");
    let mut pcm = [16_384, -8_192].repeat(48_000);
    pcm.extend([-16_384, 4_096].repeat(48_000));
    write_wav(&wav, 48_000, 2, &pcm);
    let source = source_for(&wav, 1, 2.0);
    let player = headless_player();
    let (mut engine, mut device) = manual_engine(&player);
    assert!(engine.start_playback(&source, PlaybackStart::LoadAt(0.0), false));
    assert_eq!(player.state().status, PlayerStatus::Paused);
    let generation = player.playback_generation();

    // A stale generation is rejected and leaves the paused track untouched.
    let (reply, result) = mpsc::channel();
    assert!(!handle_cmd(
        &mut engine,
        Cmd::SeekIfGeneration {
            seconds: 1.0,
            expected_generation: generation + 100,
            resume: true,
            reply,
        }
    ));
    assert!(!result.try_recv().unwrap());
    assert_eq!(player.state().status, PlayerStatus::Paused);
    assert_eq!(player.state().current_time, 0.0);

    // The matching generation seeks and starts playback atomically.
    let (reply, result) = mpsc::channel();
    assert!(!handle_cmd(
        &mut engine,
        Cmd::SeekIfGeneration {
            seconds: 1.0,
            expected_generation: generation,
            resume: true,
            reply,
        }
    ));
    assert!(result.try_recv().unwrap());
    assert_eq!(player.state().status, PlayerStatus::Playing);
    assert_eq!(player.state().current_time, 1.0);
    assert_eq!(player.playback_generation(), generation);
    assert_eq!(device.pull(2), [-0.5, 0.125]);
    engine.tick();
    assert!(player.state().current_time >= 1.0);
}

#[test]
fn cue_boundary_seek_discards_errors_from_the_stopped_worker() {
    struct ErrorOnDropSource(Arc<Mutex<Option<String>>>);
    impl super::super::sources::BlockSource for ErrorOnDropSource {
        fn channels(&self) -> std::num::NonZeroU16 {
            std::num::NonZeroU16::new(2).unwrap()
        }
        fn sample_rate(&self) -> std::num::NonZeroU32 {
            std::num::NonZeroU32::new(48_000).unwrap()
        }
        fn read_block(&mut self, dst: &mut [f64]) -> usize {
            dst.fill(0.0);
            dst.len()
        }
    }
    impl Drop for ErrorOnDropSource {
        fn drop(&mut self) {
            *lock_mutex(&self.0) = Some("late decoder error".into());
        }
    }

    let player = headless_player();
    let (mut engine, _device) = manual_engine(&player);
    let mut cue = source_for(Path::new("cue.wav"), 1, 1.0);
    cue.cue_start_ms = Some(100);
    cue.cue_end_ms = Some(400);
    let errors = Arc::clone(&engine.stream_error);
    let meta = engine.enqueue_f64(Box::new(ErrorOnDropSource(errors)), 0.0, false);
    engine.mark_loaded(&cue, meta, PlaybackStart::LoadAt(0.0), false);
    *lock_mutex(&engine.stream_error) = Some("pending decoder error".into());
    assert!(engine.seek(0.3));
    engine.tick();
    let snapshot = player.state();
    assert_eq!(snapshot.status, PlayerStatus::Paused);
    assert_eq!(snapshot.current_time, 0.3);
    assert_eq!(snapshot.error_message, None);
    assert_eq!(*lock_mutex(&engine.stream_error), None);
}

#[test]
fn stop_and_fail_close_tap_stream_and_clear_history() {
    use crate::{AudioTapSnapshot, TapPoint, TapStreamState};

    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tap.wav");
    write_sine(&wav, 2.0);
    let source = source_for(&wav, 1, 2.0);
    let missing = source_for(&dir.path().join("missing.wav"), 2, 2.0);
    let player = headless_player();
    let tap = player.audio_tap();
    assert_eq!(tap.stream_state(), TapStreamState::Closed);
    let _lease = tap.subscribe();
    let (mut engine, mut device) = manual_engine(&player);
    let mut snap = AudioTapSnapshot::default();

    for fail in [false, true] {
        assert!(engine.start_playback(&source, PlaybackStart::LoadAt(0.0), true));
        device.render(&mut [0.0; 128]);
        tap.read_snapshot(TapPoint::PreFader, 64, &mut snap);
        assert_eq!(snap.stream_state, TapStreamState::Active);
        assert!(!snap.samples.is_empty());
        let before = (snap.voice_id, snap.generation, snap.seq);
        device.render(&mut [0.0; 128]); // Leave a block unread.
        if fail {
            assert!(!engine.start_playback(&missing, PlaybackStart::LoadAt(0.0), true));
            assert_eq!(player.state().status, PlayerStatus::Error);
        } else {
            engine.stop();
            assert_eq!(player.state().status, PlayerStatus::Idle);
        }
        tap.read_snapshot(TapPoint::PreFader, 64, &mut snap);
        assert_eq!(snap.stream_state, TapStreamState::Closed);
        assert!(snap.samples.is_empty());
        assert_eq!((snap.channels, snap.sample_rate), (0, 0));
        assert_ne!(snap.voice_id, before.0);
        assert_ne!(snap.generation, before.1);
        assert!(snap.seq > before.2);
        device.render(&mut [0.0; 128]);
        assert_eq!(tap.stream_state(), TapStreamState::Closed);
    }
}

#[test]
fn pause_with_zero_grace_immediately_sets_tap_silent() {
    use crate::TapStreamState;

    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tap.wav");
    write_sine(&wav, 2.0);
    let player = headless_player();
    player
        .shared
        .pause_suspend_grace_ns
        .store(0, Ordering::Release);
    let tap = player.audio_tap();
    let _lease = tap.subscribe();
    let (mut engine, mut device) = manual_engine(&player);
    assert!(engine.start_playback(&source_for(&wav, 1, 2.0), PlaybackStart::LoadAt(0.0), true));
    device.render(&mut [0.0; 128]);
    assert_eq!(tap.stream_state(), TapStreamState::Active);
    engine.pause();
    assert_eq!(tap.stream_state(), TapStreamState::Silent);
    assert!(player.shared.stream_suspended.load(Ordering::Acquire));
}

#[test]
fn seek_preserves_voice_id_on_native_and_reopen_paths_while_new_track_bumps_voice_id() {
    use crate::{AudioTapSnapshot, TapPoint, TapStreamState};

    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tap.wav");
    write_sine(&wav, 2.0);
    let first = source_for(&wav, 1, 2.0);
    let second = source_for(&wav, 2, 2.0);
    let player = headless_player();
    let tap = player.audio_tap();
    let _lease = tap.subscribe();
    let (mut engine, mut device) = manual_engine(&player);
    let read = || {
        let mut snap = AudioTapSnapshot::default();
        tap.read_snapshot(TapPoint::PreFader, 64, &mut snap);
        snap
    };
    assert!(engine.start_playback(&first, PlaybackStart::LoadAt(0.0), true));
    device.render(&mut [0.0; 128]);
    let initial = read();
    let control = control_of(&engine);

    assert!(engine.seek(0.25));
    assert!(Arc::ptr_eq(&control, &control_of(&engine)));
    device.render(&mut [0.0; 128]);
    let mut previous = read();
    assert_eq!(previous.voice_id, initial.voice_id);
    assert_ne!(previous.generation, initial.generation);

    for (source, start, same_voice) in [
        (&first, PlaybackStart::SeekTo(0.5), true),
        (&first, PlaybackStart::RestartAt(0.75), true),
        (&first, PlaybackStart::RestartAt(0.0), false),
        (&second, PlaybackStart::LoadAt(0.0), false),
    ] {
        device.render(&mut [0.0; 128]); // Leave old audio unread.
        assert!(engine.start_playback(source, start, true));
        let silent = read();
        assert_eq!(silent.stream_state, TapStreamState::Silent);
        assert!(silent.samples.is_empty());
        device.render(&mut [0.0; 128]);
        let current = read();
        assert_eq!(current.stream_state, TapStreamState::Active);
        assert_eq!(current.voice_id == previous.voice_id, same_voice);
        assert_ne!(current.generation, previous.generation);
        previous = current;
    }
}

#[test]
fn cue_reopen_preserves_voice_and_seeking_to_end_clears_the_tap() {
    use crate::{AudioTapSnapshot, TapPoint, TapStreamState};

    crate::test_support::ffmpeg();
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("cue.wav");
    write_sine(&wav, 1.0);
    let mut cue = source_for(&wav, 1, 1.0);
    cue.cue_start_ms = Some(100);
    cue.cue_end_ms = Some(400);
    let player = headless_player();
    player.set_decoder_preferences(rv_core::DecoderPreferences {
        uncompressed_pcm: rv_core::DecoderEnginePreference::FfmpegSidecar,
        ..Default::default()
    });
    let tap = player.audio_tap();
    let _lease = tap.subscribe();
    let (mut engine, mut device) = manual_engine(&player);
    assert!(engine.start_playback(&cue, PlaybackStart::LoadAt(0.0), true));
    device.render(&mut [0.0; 128]);
    let mut snap = AudioTapSnapshot::default();
    tap.read_snapshot(TapPoint::PreFader, 64, &mut snap);
    assert_eq!(snap.stream_state, TapStreamState::Active);
    let (voice, generation) = (snap.voice_id, snap.generation);
    let control = control_of(&engine);

    assert!(engine.seek(0.15));
    assert!(!Arc::ptr_eq(&control, &control_of(&engine)));
    device.render(&mut [0.0; 128]);
    tap.read_snapshot(TapPoint::PreFader, 64, &mut snap);
    assert_eq!(snap.stream_state, TapStreamState::Active);
    assert_eq!(snap.voice_id, voice);
    assert_ne!(snap.generation, generation);

    device.render(&mut [0.0; 128]);
    let (generation, format) = (snap.generation, (snap.channels, snap.sample_rate));
    assert!(engine.seek(9.0));
    assert_eq!(player.state().status, PlayerStatus::Paused);
    tap.read_snapshot(TapPoint::PreFader, 64, &mut snap);
    assert_eq!(snap.stream_state, TapStreamState::Silent);
    assert!(snap.samples.is_empty());
    assert_eq!((snap.channels, snap.sample_rate), format);
    assert_eq!(snap.voice_id, voice);
    assert_ne!(snap.generation, generation);
}
