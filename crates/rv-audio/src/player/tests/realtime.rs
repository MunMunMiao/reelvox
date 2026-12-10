//! The real-time contract of the render path ([`super::super::render`]): no allocation, no lock,
//! silence and a count on underrun, and no stale samples after a seek. Every test here renders
//! exactly what a device callback would, on the test thread, with the feeders run inline.

use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

use super::super::feed::RING_SECONDS;
use super::super::render::{DspStage, PlaybackControl, RingReader, Voice};
use super::*;
use crate::dsp::{DEFAULT_SMOOTH_FRAMES, DspError, EqPlan, MAX_EQ_BANDS};
use std::sync::atomic::AtomicU32;

/// 10 ms of 48 kHz stereo, one device period.
const PERIOD_FRAMES: usize = 480;

fn bands(gain_db: f64, count: usize) -> Vec<EqBand> {
    (0..count)
        .map(|index| EqBand {
            freq_hz: 100.0 * (index + 1) as f64,
            gain_db,
            q: Some(1.2),
        })
        .collect()
}

/// A stereo 48 kHz file whose first second is `[0.5, -0.25]` frames and second is
/// `[-0.5, 0.125]`.
fn two_level_wav(dir: &Path) -> PathBuf {
    let wav = dir.join("levels.wav");
    let mut pcm = [16_384, -8192].repeat(48_000);
    pcm.extend([-16_384, 4096].repeat(48_000));
    write_wav(&wav, 48_000, 2, &pcm);
    wav
}

/// Renders one period on the test thread with the allocator armed; returns the violations.
fn render_counting(device: &mut TestDevice, period: &mut [f32]) -> u32 {
    reset_violation_count();
    assert_no_alloc(|| device.rt.render(period));
    violation_count()
}

#[cfg(debug_assertions)]
#[test]
fn render_never_allocates_or_frees_through_playback_seek_eq_switch_and_underrun() {
    let dir = tempfile::tempdir().unwrap();
    let wav = two_level_wav(dir.path());
    let player = headless_player();
    player.set_eq_bands(bands(4.0, 3)).unwrap();
    let (mut engine, mut device) = manual_engine(&player);
    engine.backend.as_mut().unwrap().device_format = Some(stereo_48k());
    let mut source = source_for(&wav, 1, 2.0);
    source.replay_gain_db = Some(-3.0);
    assert!(engine.start_playback(&source, PlaybackStart::LoadAt(0.0), true, false));
    let mut period = vec![0.0f32; PERIOD_FRAMES * 2];
    let mut check = |device: &mut TestDevice, what: &str| {
        // Feeding (decoding, locks, EQ compilation) happens off the callback.
        device.feeds.pump();
        for _ in 0..8 {
            assert_eq!(render_counting(device, &mut period), 0, "{what} allocated");
        }
    };

    check(&mut device, "steady playback with EQ and ReplayGain");

    // New bands: the feeder compiles them, the callback ramps to them.
    player.set_eq_bands(bands(-6.0, 5)).unwrap();
    check(&mut device, "adding EQ bands");
    player.set_eq_bands(bands(2.0, 1)).unwrap();
    check(&mut device, "retiring EQ bands");

    // An in-place seek hands over a new ring; the old one goes back to the feeder.
    assert!(engine.seek(1.5));
    check(&mut device, "adopting a seek");

    engine.pause();
    check(&mut device, "paused");
    engine.resume();
    check(&mut device, "resumed");

    // A new track: the callback adopts the new voice and hands the old one back.
    assert!(engine.start_playback(&source, PlaybackStart::LoadAt(0.5), true, false));
    check(&mut device, "switching voices");

    // Starved: the ring runs dry and the callback outputs silence.
    let ring_periods = (RING_SECONDS * 48_000.0) as usize / PERIOD_FRAMES + 2;
    for _ in 0..ring_periods {
        assert_eq!(
            render_counting(&mut device, &mut period),
            0,
            "underrun allocated"
        );
    }
    assert!(player.telemetry().buffer_underruns > 0);

    // The end of the track, then silence with no voice to play.
    engine.seek(1.99);
    device.feeds.pump();
    for _ in 0..4 {
        assert_eq!(
            render_counting(&mut device, &mut period),
            0,
            "the end allocated"
        );
    }
    assert!(control_of(&engine).ended());
    engine.stop();
    assert_eq!(
        render_counting(&mut device, &mut period),
        0,
        "silence allocated"
    );
}

#[cfg(debug_assertions)]
#[test]
fn active_audio_tap_performs_zero_allocations_in_rt_render() {
    let dir = tempfile::tempdir().unwrap();
    let wav = two_level_wav(dir.path());
    let player = headless_player();
    player.set_eq_bands(bands(3.0, 2)).unwrap();
    let tap = player.audio_tap();
    // A mounted lease is what turns the copy on; the callback must still allocate nothing.
    let _lease = tap.subscribe();
    let (mut engine, mut device) = manual_engine(&player);
    engine.backend.as_mut().unwrap().device_format = Some(stereo_48k());
    assert!(engine.start_playback(
        &source_for(&wav, 1, 2.0),
        PlaybackStart::LoadAt(0.0),
        true,
        false
    ));
    let mut period = vec![0.0f32; PERIOD_FRAMES * 2];
    let mut render = |device: &mut TestDevice, what: &str| {
        device.feeds.pump();
        for _ in 0..4 {
            assert_eq!(render_counting(device, &mut period), 0, "{what} allocated");
        }
    };

    render(&mut device, "playback with a mounted tap");

    let mut snapshot = crate::AudioTapSnapshot::default();
    tap.read_snapshot(crate::TapPoint::PreFader, 64, &mut snapshot);
    assert!(
        !snapshot.samples.is_empty(),
        "the lease receives tap blocks"
    );
    assert_eq!(tap.stream_state(), crate::TapStreamState::Active);

    player.set_volume(0.4);
    engine.apply_gain();
    render(&mut device, "a volume change");

    player.set_eq_bands(bands(-5.0, 4)).unwrap();
    render(&mut device, "an EQ update");

    assert!(engine.seek(1.5));
    render(&mut device, "a seek");

    engine.pause();
    render(&mut device, "a pause");
    tap.read_snapshot(crate::TapPoint::PreFader, 8, &mut snapshot);
    assert_eq!(snapshot.stream_state, crate::TapStreamState::Silent);

    engine.resume();
    render(&mut device, "a resume");
    engine.stop();
    render(&mut device, "silence");
}

#[cfg(debug_assertions)]
#[test]
fn eq_plans_apply_without_allocating_for_any_channel_count() {
    for channels in [2usize, 12] {
        let mut bank = BiquadEqBank::new(48_000.0, channels, &bands(3.0, 2)).unwrap();
        let grow = EqPlan::compile(48_000.0, &bands(-4.0, MAX_EQ_BANDS)).unwrap();
        let shrink = EqPlan::compile(48_000.0, &bands(1.0, 1)).unwrap();
        let mut block = vec![0.25f32; 256 * channels];
        reset_violation_count();
        assert_no_alloc(|| {
            bank.process_block(&mut block);
            bank.apply_plan(&grow);
            bank.process_block(&mut block);
            bank.apply_plan(&shrink);
            // Ramps retire the removed bands back to the spare pool.
            for _ in 0..4 {
                bank.process_block(&mut block);
            }
            bank.reset();
        });
        assert_eq!(violation_count(), 0, "{channels} channels allocated");
        assert_eq!(bank.active_stage_count(), 1);
    }
    assert_eq!(
        EqPlan::compile(48_000.0, &bands(1.0, MAX_EQ_BANDS + 1)).unwrap_err(),
        DspError::TooManyBands {
            max: MAX_EQ_BANDS,
            got: MAX_EQ_BANDS + 1
        }
    );
}

#[test]
fn render_takes_no_lock_that_another_thread_holds() {
    let dir = tempfile::tempdir().unwrap();
    let wav = two_level_wav(dir.path());
    let player = headless_player();
    player.set_eq_bands(bands(4.0, 2)).unwrap();
    let (mut engine, device) = manual_engine(&player);
    assert!(engine.start_playback(
        &source_for(&wav, 1, 2.0),
        PlaybackStart::LoadAt(0.0),
        true,
        false
    ));
    device.feeds.pump();
    player.set_eq_bands(bands(-2.0, 3)).unwrap();
    device.feeds.pump();
    assert!(engine.seek(1.0));

    // Another thread holds every lock of the player and of this engine.
    let shared = Arc::clone(&player.shared);
    let stream_error = Arc::clone(&engine.stream_error);
    let (locked, holding) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let holder = thread::spawn(move || {
        let _model = lock_mutex(&shared.model);
        let _random = lock_mutex(&shared.random);
        let _resolver = lock_mutex(&shared.resolver);
        let _bands = lock_mutex(&shared.eq_state.bands);
        let _replay_gain = lock_mutex(&shared.replay_gain);
        let _replay_gain_cache = lock_mutex(&shared.replay_gain_cache);
        let _playback_cache = lock_mutex(&shared.playback_cache);
        let _stream_error = lock_mutex(&stream_error);
        locked.send(()).unwrap();
        let _ = released.recv();
    });
    holding.recv().unwrap();

    // The callback renders on its own thread, as on a device. A lock taken there would block
    // until the holder lets go; the wait below is a hang guard, not a latency bound.
    let mut rt = device.rt;
    let (rendered, render_done) = mpsc::channel();
    let callback = thread::spawn(move || {
        let mut period = vec![0.0f32; PERIOD_FRAMES * 2];
        let mut first = None;
        for _ in 0..20 {
            rt.render(&mut period);
            first.get_or_insert([period[0], period[1]]);
        }
        rendered.send(first).unwrap();
        rt
    });
    let result = render_done.recv_timeout(Duration::from_secs(30));
    release.send(()).unwrap();
    holder.join().unwrap();
    let _rt = callback.join().unwrap();
    let [left, right] = result
        .expect("the render path blocked on a lock another thread held")
        .unwrap();
    // The second level, [-0.5, 0.125], through the EQ.
    assert!(left < -0.45 && right > 0.1, "rendered [{left}, {right}]");
}

#[test]
fn underrun_outputs_silence_counts_once_per_period_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let wav = two_level_wav(dir.path());
    let player = headless_player();
    let (mut engine, mut device) = manual_engine(&player);
    assert!(engine.start_playback(
        &source_for(&wav, 1, 2.0),
        PlaybackStart::LoadAt(0.0),
        true,
        false
    ));
    let control = control_of(&engine);
    device.feeding = false;
    let mut period = vec![0.0f32; PERIOD_FRAMES * 2];

    // The load prefilled `RING_SECONDS` of audio; nothing refills it now.
    let prefilled_periods = (RING_SECONDS * 48_000.0) as usize / PERIOD_FRAMES;
    for _ in 0..prefilled_periods {
        device.render(&mut period);
        assert_eq!(&period[..2], [0.5, -0.25]);
    }
    assert_eq!(player.telemetry().buffer_underruns, 0);
    let played = control.frame_position.load(Ordering::Relaxed);
    assert_eq!(played, (prefilled_periods * PERIOD_FRAMES) as u64);

    for expected in 1..=3 {
        period.fill(1.0);
        device.render(&mut period);
        assert!(
            period.iter().all(|sample| *sample == 0.0),
            "underrun is silent"
        );
        assert_eq!(player.telemetry().buffer_underruns, expected);
    }
    assert_eq!(control.frame_position.load(Ordering::Relaxed), played);
    assert!(!control.ended(), "an underrun is not the end of the track");

    device.feeding = true;
    device.render(&mut period);
    assert_eq!(&period[..2], [0.5, -0.25]);
    assert_eq!(player.telemetry().buffer_underruns, 3);
    assert_eq!(
        control.frame_position.load(Ordering::Relaxed),
        played + PERIOD_FRAMES as u64
    );
}

#[test]
fn seek_discards_every_sample_queued_for_the_old_position() {
    let dir = tempfile::tempdir().unwrap();
    let wav = two_level_wav(dir.path());
    let player = headless_player();
    let (mut engine, mut device) = manual_engine(&player);
    assert!(engine.start_playback(
        &source_for(&wav, 1, 2.0),
        PlaybackStart::LoadAt(0.0),
        true,
        false
    ));
    let mut period = vec![0.0f32; PERIOD_FRAMES * 2];
    device.render(&mut period);
    assert_eq!(&period[..2], [0.5, -0.25]);

    // The old ring still holds a quarter second of the first level. The seek's ring arrives
    // prefilled, so the callback needs no feeder to play the new position at once.
    device.feeding = false;
    assert!(engine.seek(1.0));
    device.render(&mut period);
    for frame in period.as_chunks::<2>().0 {
        assert_eq!(
            *frame,
            [-0.5, 0.125],
            "a stale sample played after the seek"
        );
    }
    assert_eq!(
        control_of(&engine).frame_position.load(Ordering::Relaxed),
        48_000 + PERIOD_FRAMES as u64
    );

    // Seeks that pile up while nothing renders: only the newest position plays.
    engine.pause();
    for target in [0.25, 1.5, 0.5] {
        assert!(engine.seek(target));
    }
    engine.resume();
    device.render(&mut period);
    assert!(
        period
            .as_chunks::<2>()
            .0
            .iter()
            .all(|frame| *frame == [0.5, -0.25])
    );
    assert_eq!(
        control_of(&engine).frame_position.load(Ordering::Relaxed),
        24_000 + PERIOD_FRAMES as u64
    );
}

#[test]
fn ending_a_voice_and_requesting_a_seek_ring_cannot_both_win() {
    let (channels, sample_rate) = stereo_48k();
    let control = PlaybackControl::new(true, false, 0, channels, sample_rate);
    assert_eq!(control.request_swap(), Some(1));
    assert!(
        !control.try_end(0),
        "the ring of generation 0 drained, but a seek already asked for generation 1"
    );
    assert!(!control.ended());
    assert!(control.try_end(1));
    assert!(control.ended());
    assert_eq!(
        control.request_swap(),
        None,
        "an ended voice reopens instead"
    );

    let retired = PlaybackControl::new(true, false, 0, channels, sample_rate);
    retired.end();
    assert_eq!(retired.request_swap(), None);
}

#[test]
fn voice_render_smooths_live_gain_snaps_when_muted_or_paused_and_sanitizes_bits() {
    let dir = tempfile::tempdir().unwrap();
    let wav = two_level_wav(dir.path());
    let player = headless_player();
    // Starting muted must produce exact silence from sample 0 (no ramp-down transient).
    player.set_muted(true);
    let (mut engine, mut device) = manual_engine(&player);
    engine.backend.as_mut().unwrap().device_format = Some(stereo_48k());
    assert!(engine.start_playback(
        &source_for(&wav, 1, 2.0),
        PlaybackStart::LoadAt(0.0),
        true,
        false
    ));
    let mut period = vec![0.0f32; PERIOD_FRAMES * 2];
    device.render(&mut period);
    assert!(
        period.iter().all(|&sample| sample == 0.0),
        "starting muted must output exact silence from frame 0"
    );

    // Unmute while playing: gain ramps monotonically from 0.0 to 1.0 over DEFAULT_SMOOTH_FRAMES.
    player.set_muted(false);
    engine.apply_gain();
    device.render(&mut period);
    let ramp_frames = DEFAULT_SMOOTH_FRAMES as usize;
    assert!(
        period[0] > 0.0 && period[0] < 0.05,
        "first ramp sample {}",
        period[0]
    );
    for frame in 1..ramp_frames {
        assert!(
            period[frame * 2] > period[(frame - 1) * 2],
            "ramp frame {frame} did not increase: {} vs {}",
            period[frame * 2],
            period[(frame - 1) * 2]
        );
    }
    assert!(
        (period[ramp_frames * 2] - 0.5).abs() < 1.0e-5,
        "post-ramp sample should reach steady 0.5, got {}",
        period[ramp_frames * 2]
    );

    // Pause, change volume to 0.25, render while paused (snaps smoother), then resume:
    // first resumed frame is already at 0.5 * 0.25 = 0.125 with no burst.
    engine.pause();
    player.set_volume(0.25);
    engine.apply_gain();
    device.render(&mut period);
    assert!(period.iter().all(|&sample| sample == 0.0));
    engine.resume();
    device.render(&mut period);
    assert!(
        (period[0] - 0.125).abs() < 1.0e-5,
        "paused volume change must snap cleanly before resume, got {}",
        period[0]
    );

    // Subnormal and NaN gain bits are safely sanitized (subnormal -> 0.0, NaN -> 1.0).
    let channels = rodio::ChannelCount::new(12).unwrap();
    let sample_rate = rodio::SampleRate::new(48_000).unwrap();
    let (mut pcm_tx, pcm_rx) = rtrb::RingBuffer::new(4096 * 12);
    for _ in 0..(2048 * 12) {
        pcm_tx.push(0.5).unwrap();
    }
    let control = Arc::new(PlaybackControl::new(false, false, 0, channels, sample_rate));
    let dsp = DspStage::new(
        BiquadEqBank::new(48_000.0, 12, &[]).unwrap(),
        None,
        false,
        Arc::new(AtomicU64::new(0)),
        12,
    );
    let gain_bits = Arc::new(AtomicU32::new(1.0e-35_f32.to_bits()));
    let (mut voice, _rings) = Voice::new(
        control,
        RingReader::new(pcm_rx),
        dsp,
        Arc::clone(&gain_bits),
        Arc::new(AtomicU64::new(0)),
        1,
    );
    let mut out_12ch = vec![1.0f32; 256 * 12];
    voice.render(&mut out_12ch, None);
    assert!(out_12ch.iter().all(|&sample| sample == 0.0));

    gain_bits.store(f32::NAN.to_bits(), Ordering::Relaxed);
    voice.render(&mut out_12ch, None);
    assert!(out_12ch.iter().all(|sample| sample.is_finite()));
    assert!((out_12ch[255 * 12] - 0.5).abs() < 1.0e-5);
}

#[cfg(debug_assertions)]
#[test]
fn voice_render_gain_smoothing_allocates_zero_for_stereo_and_12_channels() {
    let channels = rodio::ChannelCount::new(12).unwrap();
    let sample_rate = rodio::SampleRate::new(48_000).unwrap();
    let (mut pcm_tx, pcm_rx) = rtrb::RingBuffer::new(4096 * 12);
    for _ in 0..(2048 * 12) {
        pcm_tx.push(0.5).unwrap();
    }
    let control = Arc::new(PlaybackControl::new(false, false, 0, channels, sample_rate));
    let dsp = DspStage::new(
        BiquadEqBank::new(48_000.0, 12, &[]).unwrap(),
        None,
        false,
        Arc::new(AtomicU64::new(0)),
        12,
    );
    let gain_bits = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
    let (mut voice, _rings) = Voice::new(
        control,
        RingReader::new(pcm_rx),
        dsp,
        Arc::clone(&gain_bits),
        Arc::new(AtomicU64::new(0)),
        1,
    );
    let mut out = vec![0.0f32; 256 * 12];
    reset_violation_count();
    assert_no_alloc(|| {
        voice.render(&mut out, None);
        gain_bits.store(0.25_f32.to_bits(), Ordering::Relaxed);
        voice.render(&mut out, None);
        gain_bits.store(0.0_f32.to_bits(), Ordering::Relaxed);
        voice.render(&mut out, None);
    });
    assert_eq!(violation_count(), 0, "12-channel smoothed render allocated");
}

#[cfg(debug_assertions)]
#[test]
fn timed_tap_render_allocates_zero_with_active_lease() {
    let dir = tempfile::tempdir().unwrap();
    let wav = two_level_wav(dir.path());
    let player = headless_player();
    let tap = player.audio_tap();
    let _lease = tap.subscribe();
    let (mut engine, mut device) = manual_engine(&player);
    engine.backend.as_mut().unwrap().device_format = Some(stereo_48k());
    assert!(engine.start_playback(
        &source_for(&wav, 1, 2.0),
        PlaybackStart::LoadAt(0.0),
        true,
        false
    ));
    device.feeds.pump();
    let mut period = vec![0.0f32; PERIOD_FRAMES * 2];
    reset_violation_count();
    assert_no_alloc(|| {
        for _ in 0..4 {
            device
                .rt
                .render_with_delay(&mut period, Duration::from_millis(35));
        }
    });
    assert_eq!(
        violation_count(),
        0,
        "timed tap render with active lease allocated"
    );
}
