//! The real-time contract of the render path ([`super::super::render`]): no allocation, no lock,
//! silence and a count on underrun, and no stale samples after a seek. Every test here renders
//! exactly what a device callback would, on the test thread, with the feeders run inline.

use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

use super::super::feed::RING_SECONDS;
use super::super::render::{
    DspStage, PlaybackControl, RingReader, Voice, VoiceHandoff, VoiceSubmission, rt_output,
};
use super::*;
use rv_dsp::{DEFAULT_SMOOTH_FRAMES, DitherMode, DspError, EqPlan, MAX_EQ_BANDS};
use std::num::{NonZeroU16, NonZeroU32};
use std::sync::atomic::{AtomicBool, AtomicU64};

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
    assert!(engine.start_playback(&source, PlaybackStart::LoadAt(0.0), true));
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
    assert!(engine.start_playback(&source, PlaybackStart::LoadAt(0.5), true));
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
    assert!(engine.start_playback(&source_for(&wav, 1, 2.0), PlaybackStart::LoadAt(0.0), true));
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
    assert!(engine.start_playback(&source_for(&wav, 1, 2.0), PlaybackStart::LoadAt(0.0), true));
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
    assert!(engine.start_playback(&source_for(&wav, 1, 2.0), PlaybackStart::LoadAt(0.0), true));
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
    assert!(engine.start_playback(&source_for(&wav, 1, 2.0), PlaybackStart::LoadAt(0.0), true));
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
    assert!(engine.start_playback(&source_for(&wav, 1, 2.0), PlaybackStart::LoadAt(0.0), true));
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
    let channels = NonZeroU16::new(12).unwrap();
    let sample_rate = NonZeroU32::new(48_000).unwrap();
    let (mut pcm_tx, pcm_rx) = rtrb::RingBuffer::new(4096 * 12);
    for _ in 0..(2048 * 12) {
        pcm_tx.push(0.5_f64).unwrap();
    }
    let control = Arc::new(PlaybackControl::new(false, false, 0, channels, sample_rate));
    let dsp = DspStage::new(
        BiquadEqBank::new(48_000.0, 12, &[]).unwrap(),
        None,
        false,
        Arc::new(AtomicU64::new(0)),
        12,
    );
    let gain_bits = Arc::new(AtomicU64::new(1.0e-315_f64.to_bits()));
    let (mut voice, _rings) = Voice::new(
        control,
        RingReader::new(pcm_rx),
        dsp,
        Arc::clone(&gain_bits),
        Arc::new(AtomicU64::new(0)),
        1,
        Arc::new(AtomicBool::new(false)),
    );
    let mut out_12ch = vec![1.0_f64; 256 * 12];
    voice.render(&mut out_12ch, None);
    assert!(out_12ch.iter().all(|&sample| sample == 0.0));

    gain_bits.store(f64::NAN.to_bits(), Ordering::Relaxed);
    voice.render(&mut out_12ch, None);
    assert!(out_12ch.iter().all(|sample| sample.is_finite()));
    assert!((out_12ch[255 * 12] - 0.5).abs() < 1.0e-12);
}

#[cfg(debug_assertions)]
#[test]
fn voice_render_gain_smoothing_allocates_zero_for_stereo_and_12_channels() {
    let channels = NonZeroU16::new(12).unwrap();
    let sample_rate = NonZeroU32::new(48_000).unwrap();
    let (mut pcm_tx, pcm_rx) = rtrb::RingBuffer::new(4096 * 12);
    for _ in 0..(2048 * 12) {
        pcm_tx.push(0.5_f64).unwrap();
    }
    let control = Arc::new(PlaybackControl::new(false, false, 0, channels, sample_rate));
    let dsp = DspStage::new(
        BiquadEqBank::new(48_000.0, 12, &[]).unwrap(),
        None,
        false,
        Arc::new(AtomicU64::new(0)),
        12,
    );
    let gain_bits = Arc::new(AtomicU64::new(1.0_f64.to_bits()));
    let (mut voice, _rings) = Voice::new(
        control,
        RingReader::new(pcm_rx),
        dsp,
        Arc::clone(&gain_bits),
        Arc::new(AtomicU64::new(0)),
        1,
        Arc::new(AtomicBool::new(false)),
    );
    let mut out = vec![0.0_f64; 256 * 12];
    reset_violation_count();
    assert_no_alloc(|| {
        voice.render(&mut out, None);
        gain_bits.store(0.25_f64.to_bits(), Ordering::Relaxed);
        voice.render(&mut out, None);
        gain_bits.store(0.0_f64.to_bits(), Ordering::Relaxed);
        voice.render(&mut out, None);
    });
    assert_eq!(violation_count(), 0, "12-channel smoothed render allocated");
}

#[cfg(debug_assertions)]
#[test]
fn gapless_splice_across_non_tile_boundary_is_zero_alloc_and_sample_exact() {
    use std::sync::atomic::AtomicU8;

    let (channels, sample_rate) = stereo_48k();
    let dither_mode = Arc::new(AtomicU8::new(DitherMode::Off as u8));
    let (mut ends, mut rt) = rt_output(None, Arc::clone(&dither_mode), 2, 48_000);

    // Voice A has 183 stereo frames (366 samples) and drops its producer so `drained_at_end` fires
    // mid-period inside a 512-frame callback buffer.
    let (mut tx_a, rx_a) = rtrb::RingBuffer::new(512 * 2);
    for frame in 0..183 {
        let val = 0.2 + (frame as f64) * 1.0e-4;
        tx_a.push(val).unwrap();
        tx_a.push(-val).unwrap();
    }
    drop(tx_a);
    let control_a = Arc::new(PlaybackControl::new(true, false, 0, channels, sample_rate));
    let (voice_a, _rings_a) = Voice::new(
        Arc::clone(&control_a),
        RingReader::new(rx_a),
        DspStage::new(
            BiquadEqBank::new(48_000.0, 2, &[]).unwrap(),
            None,
            false,
            Arc::new(AtomicU64::new(0)),
            2,
        ),
        Arc::new(AtomicU64::new(1.0_f64.to_bits())),
        Arc::new(AtomicU64::new(0)),
        1,
        Arc::new(AtomicBool::new(false)),
    );

    // Voice B has 500 stereo frames and is queued as `GaplessAfterCurrent`.
    let (mut tx_b, rx_b) = rtrb::RingBuffer::new(1024 * 2);
    for frame in 0..500 {
        let val = -0.3 - (frame as f64) * 1.0e-4;
        tx_b.push(val).unwrap();
        tx_b.push(val * 0.5).unwrap();
    }
    drop(tx_b);
    let control_b = Arc::new(PlaybackControl::new(true, false, 0, channels, sample_rate));
    let (voice_b, _rings_b) = Voice::new(
        Arc::clone(&control_b),
        RingReader::new(rx_b),
        DspStage::new(
            BiquadEqBank::new(48_000.0, 2, &[]).unwrap(),
            None,
            false,
            Arc::new(AtomicU64::new(0)),
            2,
        ),
        Arc::new(AtomicU64::new(1.0_f64.to_bits())),
        Arc::new(AtomicU64::new(0)),
        2,
        Arc::new(AtomicBool::new(false)),
    );

    ends.inbox
        .push(VoiceSubmission {
            voice: voice_a,
            handoff: VoiceHandoff::Immediate,
            gapless_epoch: 0,
        })
        .unwrap();
    ends.inbox
        .push(VoiceSubmission {
            voice: voice_b,
            handoff: VoiceHandoff::GaplessAfterCurrent,
            gapless_epoch: 0,
        })
        .unwrap();

    let mut out_f64 = vec![0.0_f64; 512 * 2];
    reset_violation_count();
    assert_no_alloc(|| {
        rt.render_f64_with_delay(&mut out_f64, Duration::ZERO);
    });
    assert_eq!(violation_count(), 0, "gapless mid-period splice allocated");
    assert!(control_a.ended());
    assert!(!control_b.ended());
    assert_eq!(control_b.frame_position.load(Ordering::Relaxed), 329);

    for frame in 0..183 {
        let expected = 0.2 + (frame as f64) * 1.0e-4;
        assert!(
            (out_f64[frame * 2] - expected).abs() < 1.0e-12
                && (out_f64[frame * 2 + 1] + expected).abs() < 1.0e-12,
            "voice A frame {frame} mismatch"
        );
    }
    for b_frame in 0..(512 - 183) {
        let idx = (183 + b_frame) * 2;
        let expected = -0.3 - (b_frame as f64) * 1.0e-4;
        assert!(
            (out_f64[idx] - expected).abs() < 1.0e-12
                && (out_f64[idx + 1] - expected * 0.5).abs() < 1.0e-12,
            "voice B frame {b_frame} splice mismatch at output frame {}",
            183 + b_frame
        );
    }

    // Also verify TPDF & Shibata noise-shaping quantizers execute with zero allocations on `i16`
    // and `cpal::I24` hardware outputs.
    let (mut tx_c, rx_c) = rtrb::RingBuffer::new(2048 * 2);
    for _ in 0..2048 {
        tx_c.push(0.25_f64).unwrap();
        tx_c.push(-0.25_f64).unwrap();
    }
    let (voice_c, _rings_c) = Voice::new(
        Arc::new(PlaybackControl::new(true, false, 0, channels, sample_rate)),
        RingReader::new(rx_c),
        DspStage::new(
            BiquadEqBank::new(48_000.0, 2, &[]).unwrap(),
            None,
            false,
            Arc::new(AtomicU64::new(0)),
            2,
        ),
        Arc::new(AtomicU64::new(1.0_f64.to_bits())),
        Arc::new(AtomicU64::new(0)),
        3,
        Arc::new(AtomicBool::new(false)),
    );
    // Drain retired voices first so inbox/retired have plenty of room off the audio callback.
    while ends.retired.pop().is_ok() {}
    ends.inbox
        .push(VoiceSubmission {
            voice: voice_c,
            handoff: VoiceHandoff::Immediate,
            gapless_epoch: 0,
        })
        .unwrap();
    let mut out_i16 = vec![0i16; 256 * 2];
    let mut out_i24 = vec![cpal::I24::new(0).unwrap(); 256 * 2];
    dither_mode.store(DitherMode::Tpdf as u8, Ordering::Relaxed);
    reset_violation_count();
    assert_no_alloc(|| {
        rt.render_i16_with_delay(&mut out_i16, Duration::ZERO);
    });
    assert_eq!(violation_count(), 0, "TPDF i16 dither allocated");
    dither_mode.store(DitherMode::Shibata as u8, Ordering::Relaxed);
    reset_violation_count();
    assert_no_alloc(|| {
        rt.render_i24_with_delay(&mut out_i24, Duration::ZERO);
    });
    assert_eq!(violation_count(), 0, "Shibata I24 dither allocated");
}

#[cfg(debug_assertions)]
#[test]
fn stale_gapless_in_inbox_before_adopt_is_discarded_when_cleared_or_preempted() {
    use super::super::output::OutputPort;
    use std::sync::atomic::AtomicU8;

    let (channels, sample_rate) = stereo_48k();
    let dither_mode = Arc::new(AtomicU8::new(DitherMode::Off as u8));
    let (ends, mut rt) = rt_output(None, dither_mode, 2, 48_000);
    let mut port = OutputPort::new(ends);

    let make_voice = |val: f64, frames: usize, id: u64| {
        let (mut tx, rx) = rtrb::RingBuffer::new((frames + 64) * 2);
        for _ in 0..frames {
            tx.push(val).unwrap();
            tx.push(val).unwrap();
        }
        drop(tx);
        let control = Arc::new(PlaybackControl::new(true, false, 0, channels, sample_rate));
        let (voice, _rings) = Voice::new(
            Arc::clone(&control),
            RingReader::new(rx),
            DspStage::new(
                BiquadEqBank::new(48_000.0, 2, &[]).unwrap(),
                None,
                false,
                Arc::new(AtomicU64::new(0)),
                2,
            ),
            Arc::new(AtomicU64::new(1.0_f64.to_bits())),
            Arc::new(AtomicU64::new(0)),
            id,
            Arc::new(AtomicBool::new(false)),
        );
        (voice, control)
    };

    // Submit Voice A and play half of it so `Voice A` is live inside `rt.voice`.
    let (voice_a, _ctrl_a) = make_voice(0.25, 100, 1);
    port.submit(VoiceSubmission {
        voice: voice_a,
        handoff: VoiceHandoff::Immediate,
        gapless_epoch: 0,
    });
    let mut half = vec![0.0_f64; 50 * 2];
    rt.render_f64_with_delay(&mut half, Duration::ZERO);
    assert!(half.iter().all(|s| (*s - 0.25).abs() < 1.0e-12));

    // Submit Voice B (`GaplessAfterCurrent`) so it sits in `inbox` un-adopted, then call
    // `clear_gapless()` BEFORE `rt.adopt()` ever runs.
    let (voice_b, ctrl_b) = make_voice(0.75, 200, 2);
    port.submit(VoiceSubmission {
        voice: voice_b,
        handoff: VoiceHandoff::GaplessAfterCurrent,
        gapless_epoch: 0,
    });
    port.clear_gapless();

    let mut rest = vec![0.0_f64; 150 * 2];
    reset_violation_count();
    assert_no_alloc(|| {
        rt.render_f64_with_delay(&mut rest, Duration::ZERO);
    });
    assert_eq!(violation_count(), 0, "stale gapless discard allocated");
    for s in &rest[..50 * 2] {
        assert!((*s - 0.25).abs() < 1.0e-12, "remaining Voice A mismatch");
    }
    for s in &rest[50 * 2..] {
        assert_eq!(*s, 0.0, "cancelled Voice B leaked out of inbox");
    }
    assert_eq!(ctrl_b.frame_position.load(Ordering::Relaxed), 0);
}

#[cfg(debug_assertions)]
#[test]
fn mid_period_adopt_into_self_voice_and_dither_switch_are_zero_alloc_and_exact() {
    use std::sync::atomic::AtomicU8;

    let (channels, sample_rate) = stereo_48k();
    let dither_mode = Arc::new(AtomicU8::new(DitherMode::Tpdf as u8));
    let (mut ends, mut rt) = rt_output(None, Arc::clone(&dither_mode), 2, 48_000);

    // Part 1: Voice A (bit_perfect = true, 183 zero frames -> Off dither = exact 0i16) splices
    // mid-period into Voice B (bit_perfect = false, 500 zero frames -> TPDF dither = ±1i16).
    let (mut tx_a, rx_a) = rtrb::RingBuffer::new(512 * 2);
    for _ in 0..183 {
        tx_a.push(0.0_f64).unwrap();
        tx_a.push(0.0_f64).unwrap();
    }
    drop(tx_a);
    let (voice_a, _ctrl_a) = Voice::new(
        Arc::new(PlaybackControl::new(true, false, 0, channels, sample_rate)),
        RingReader::new(rx_a),
        DspStage::new(
            BiquadEqBank::new(48_000.0, 2, &[]).unwrap(),
            None,
            false,
            Arc::new(AtomicU64::new(0)),
            2,
        ),
        Arc::new(AtomicU64::new(1.0_f64.to_bits())),
        Arc::new(AtomicU64::new(0)),
        1,
        Arc::new(AtomicBool::new(true)),
    );
    let (mut tx_b, rx_b) = rtrb::RingBuffer::new(1024 * 2);
    for _ in 0..500 {
        tx_b.push(0.0_f64).unwrap();
        tx_b.push(0.0_f64).unwrap();
    }
    drop(tx_b);
    let (voice_b, _ctrl_b) = Voice::new(
        Arc::new(PlaybackControl::new(true, false, 0, channels, sample_rate)),
        RingReader::new(rx_b),
        DspStage::new(
            BiquadEqBank::new(48_000.0, 2, &[]).unwrap(),
            None,
            false,
            Arc::new(AtomicU64::new(0)),
            2,
        ),
        Arc::new(AtomicU64::new(1.0_f64.to_bits())),
        Arc::new(AtomicU64::new(0)),
        2,
        Arc::new(AtomicBool::new(false)),
    );
    ends.inbox
        .push(VoiceSubmission {
            voice: voice_a,
            handoff: VoiceHandoff::Immediate,
            gapless_epoch: 0,
        })
        .unwrap();
    ends.inbox
        .push(VoiceSubmission {
            voice: voice_b,
            handoff: VoiceHandoff::GaplessAfterCurrent,
            gapless_epoch: 0,
        })
        .unwrap();

    let mut out_i16 = vec![0i16; 512 * 2];
    reset_violation_count();
    assert_no_alloc(|| {
        rt.render_i16_with_delay(&mut out_i16, Duration::ZERO);
    });
    assert_eq!(violation_count(), 0, "mid-period i16 splice allocated");
    assert!(
        out_i16[..183 * 2].iter().all(|&s| s == 0),
        "bit-perfect Voice A segment must not be dithered"
    );
    assert!(
        out_i16[183 * 2..].iter().any(|&s| s != 0),
        "non-bit-perfect Voice B segment must activate TPDF dither right after splice"
    );

    // Part 2: When `pending_gapless` is empty and `adopt()` lands a newly arrived `Voice C`
    // directly into `self.voice` because `self.voice` just hit `ended()`,
    // `promote_or_adopt_after_end()` still adopts `Voice C` cleanly without injecting silence.
    while ends.retired.pop().is_ok() {}
    let (mut tx_short, rx_short) = rtrb::RingBuffer::new(128 * 2);
    for _ in 0..64 {
        tx_short.push(0.25_f64).unwrap();
        tx_short.push(0.25_f64).unwrap();
    }
    drop(tx_short);
    let ctrl_short = Arc::new(PlaybackControl::new(true, false, 0, channels, sample_rate));
    let (voice_short, _rings_short) = Voice::new(
        Arc::clone(&ctrl_short),
        RingReader::new(rx_short),
        DspStage::new(
            BiquadEqBank::new(48_000.0, 2, &[]).unwrap(),
            None,
            false,
            Arc::new(AtomicU64::new(0)),
            2,
        ),
        Arc::new(AtomicU64::new(1.0_f64.to_bits())),
        Arc::new(AtomicU64::new(0)),
        3,
        Arc::new(AtomicBool::new(false)),
    );
    ends.inbox
        .push(VoiceSubmission {
            voice: voice_short,
            handoff: VoiceHandoff::Immediate,
            gapless_epoch: 0,
        })
        .unwrap();
    let mut drain_short = vec![0.0_f64; 128 * 2];
    rt.render_f64_with_delay(&mut drain_short, Duration::ZERO);
    assert!(ctrl_short.ended());

    let (mut tx_next, rx_next) = rtrb::RingBuffer::new(256 * 2);
    for _ in 0..128 {
        tx_next.push(-0.4_f64).unwrap();
        tx_next.push(-0.4_f64).unwrap();
    }
    drop(tx_next);
    let ctrl_next = Arc::new(PlaybackControl::new(true, false, 0, channels, sample_rate));
    let (voice_next, _rings_next) = Voice::new(
        Arc::clone(&ctrl_next),
        RingReader::new(rx_next),
        DspStage::new(
            BiquadEqBank::new(48_000.0, 2, &[]).unwrap(),
            None,
            false,
            Arc::new(AtomicU64::new(0)),
            2,
        ),
        Arc::new(AtomicU64::new(1.0_f64.to_bits())),
        Arc::new(AtomicU64::new(0)),
        4,
        Arc::new(AtomicBool::new(false)),
    );
    ends.inbox
        .push(VoiceSubmission {
            voice: voice_next,
            handoff: VoiceHandoff::GaplessAfterCurrent,
            gapless_epoch: 0,
        })
        .unwrap();
    assert!(rt.promote_or_adopt_after_end());
    let mut out_next = vec![0.0_f64; 128 * 2];
    rt.render_f64_with_delay(&mut out_next, Duration::ZERO);
    assert!(out_next.iter().all(|s| (*s + 0.4).abs() < 1.0e-12));
    assert!(!ctrl_next.ended());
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
    assert!(engine.start_playback(&source_for(&wav, 1, 2.0), PlaybackStart::LoadAt(0.0), true));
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
