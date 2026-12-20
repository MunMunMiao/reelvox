//! The output engine's state machine on a virtual clock ([`SimulatedOutput`], decision 13):
//! natural ends, advance errors, wakeups, and the pause-grace suspension, with exact assertions.

use super::*;

struct Playhead {
    previous: Option<f64>,
}

impl Playhead {
    fn observe(&mut self, snap: &PlayerStateSnapshot) -> bool {
        if snap.status != PlayerStatus::Playing {
            return false;
        }
        let reset = self
            .previous
            .is_some_and(|previous| previous > 0.12 && snap.current_time + 0.08 < previous);
        self.previous = Some(snap.current_time);
        reset
    }
}

/// How often a playing playhead jumps back to the start in `snaps`.
fn playhead_resets(snaps: &[PlayerStateSnapshot]) -> usize {
    let mut playhead = Playhead { previous: None };
    snaps.iter().filter(|snap| playhead.observe(snap)).count()
}

fn brief(snaps: &[PlayerStateSnapshot]) -> String {
    snaps
        .iter()
        .map(|snap| {
            format!(
                "{:?} #{:?} t={:.3} err={}",
                snap.status,
                snap.track_id,
                snap.current_time,
                snap.error_message.is_some()
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn assert_end_pauses_reset_time(snaps: &[PlayerStateSnapshot]) {
    assert!(
        snaps
            .iter()
            .filter(|snap| snap.status == PlayerStatus::Paused)
            .all(|snap| snap.current_time == 0.0),
        "end pauses should reset time: {}",
        brief(snaps)
    );
}

fn assert_advance_error_preserved(sim: &mut SimulatedOutput) {
    let player = sim.player.clone();
    let published = sim.published();
    let state = player.state();
    assert_eq!(
        state.status,
        PlayerStatus::Error,
        "state drifted: {}",
        brief(&published)
    );
    assert!(
        state.error_message.is_some(),
        "state error_message cleared: {}",
        brief(&published)
    );
    assert_end_pauses_reset_time(&published);
    assert_end_pauses_reset_time(&sim.polled);
    assert!(
        sim.polled
            .iter()
            .any(|snap| snap.status == PlayerStatus::Error && snap.error_message.is_some()),
        "poll never saw Error: {}",
        brief(&sim.polled)
    );
    assert!(
        published
            .iter()
            .any(|snap| snap.status == PlayerStatus::Error && snap.error_message.is_some()),
        "watch never saw Error: {}",
        brief(&published)
    );

    // The failed advance stopped output: the stream is suspended and the loop parked.
    assert!(player.is_stream_suspended());
    assert_eq!(sim.engine.next_wait(), OutputWait::Forever);
    let wakes = sim.wakes();
    sim.advance(Duration::from_millis(300));
    assert_eq!(sim.wakes(), wakes, "a failed advance must not keep ticking");

    // Neither time nor a later wake (such as a stale decoder's) clears the error.
    sim.wake(Some(Cmd::Wake));
    let settled = player.state();
    assert_eq!(settled.status, PlayerStatus::Error);
    assert_eq!(settled.error_message, state.error_message);
    let latest = player.subscribe().borrow().clone();
    assert_eq!(latest.status, PlayerStatus::Error);
    assert_eq!(latest.error_message, state.error_message);
}

#[test]
fn natural_end_resets_playhead_and_preserves_advance_errors() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("loop.wav");
    write_sine(&wav, 0.3);

    {
        let player = headless_player();
        player.set_gapless_enabled(false);
        player.set_mode(PlaybackMode::RepeatOne);
        player.set_queue(vec![queue_item(1)]);
        let mut sim = SimulatedOutput::new(&player);
        assert!(sim.load(source_for(&wav, 1, 0.3), true));
        sim.advance(Duration::from_secs(1));

        let published = sim.published();
        assert_end_pauses_reset_time(&published);
        let loop_backs = published
            .windows(2)
            .filter(|pair| {
                pair[0].status == PlayerStatus::Paused
                    && pair[0].current_time == 0.0
                    && pair[0].track_id == Some(1)
                    && pair[1].status == PlayerStatus::Playing
                    && pair[1].current_time == 0.0
                    && pair[1].track_id == Some(1)
            })
            .count();
        assert!(
            loop_backs >= 2,
            "a 0.3 s RepeatOne track should loop back to Playing at least twice in 1 s: {}",
            brief(&published)
        );
        assert!(
            playhead_resets(&published) >= 1,
            "watch never saw the playhead reset: {}",
            brief(&published)
        );
        assert!(
            playhead_resets(&sim.polled) >= 1,
            "poll never saw the playhead reset: {}",
            brief(&sim.polled)
        );
        // The end pause and the restart happen inside the wake that detects the end.
        assert!(
            sim.polled
                .iter()
                .all(|snap| { snap.status == PlayerStatus::Playing && snap.track_id == Some(1) }),
            "RepeatOne left Playing between wakes: {}",
            brief(&sim.polled)
        );
        let state = player.state();
        assert_eq!(state.track_id, Some(1));
        assert_eq!(state.status, PlayerStatus::Playing);
        let subscribed = player.subscribe();
        assert_eq!(subscribed.borrow().status, PlayerStatus::Playing);
        assert_eq!(subscribed.borrow().track_id, Some(1));
        // Looping restarts in place: the stream never suspends and every period is rendered.
        assert!(!player.is_stream_suspended());
        assert_eq!(sim.callbacks(), 100);
    }

    {
        let player = headless_player();
        player.set_mode(PlaybackMode::Sequential);
        player.set_queue(vec![queue_item(1)]);
        let mut sim = SimulatedOutput::new(&player);
        assert!(sim.load(source_for(&wav, 1, 0.3), true));
        sim.advance(Duration::from_secs(1));

        let state = player.state();
        assert_eq!(state.status, PlayerStatus::Paused, "{}", brief(&sim.polled));
        assert_eq!(state.current_time, 0.0);
        assert_eq!(state.track_id, Some(1));
        let latest = player.subscribe().borrow().clone();
        assert_eq!(latest.status, PlayerStatus::Paused);
        assert_eq!(latest.current_time, 0.0);
        let published = sim.published();
        assert_end_pauses_reset_time(&published);
        assert!(
            sim.polled
                .iter()
                .any(|snap| snap.status == PlayerStatus::Paused && snap.current_time == 0.0),
            "poll missed terminal pause: {}",
            brief(&sim.polled)
        );
        let end = published
            .iter()
            .position(|snap| snap.status == PlayerStatus::Paused && snap.current_time == 0.0)
            .unwrap_or_else(|| panic!("watch missed terminal pause: {}", brief(&published)));
        assert!(
            published[end..]
                .iter()
                .all(|snap| snap.status == PlayerStatus::Paused),
            "the end of a sequential queue must stay paused: {}",
            brief(&published)
        );
        // The stream is kept for the pause grace, so the loop's only wake is its deadline.
        assert!(matches!(sim.engine.next_wait(), OutputWait::Deadline(_)));
    }

    {
        let player = headless_player();
        let missing = dir.path().join("missing-next.wav");
        player.set_mode(PlaybackMode::Sequential);
        player.set_queue(vec![queue_item(1), queue_item(2)]);
        player.set_track_resolver(Some(Arc::new({
            let wav = wav.clone();
            move |item: &PlayerQueueItem| {
                let path = if item.id == 2 { &missing } else { &wav };
                Ok(source_for(path, item.id, 0.3))
            }
        })));
        let mut sim = SimulatedOutput::new(&player);
        assert!(sim.load(source_for(&wav, 1, 0.3), true));
        sim.advance(Duration::from_secs(1));
        assert_advance_error_preserved(&mut sim);
    }

    {
        let player = headless_player();
        player.set_mode(PlaybackMode::Sequential);
        player.set_queue(vec![queue_item(1), queue_item(2)]);
        player.set_track_resolver(Some(Arc::new({
            let wav = wav.clone();
            move |item: &PlayerQueueItem| {
                if item.id == 2 {
                    Err(TrackResolveError::NotFound(item.id))
                } else {
                    Ok(source_for(&wav, item.id, 0.3))
                }
            }
        })));
        let mut sim = SimulatedOutput::new(&player);
        assert!(sim.load(source_for(&wav, 1, 0.3), true));
        sim.advance(Duration::from_secs(1));
        assert_advance_error_preserved(&mut sim);
        assert_eq!(
            player.state().error_message.as_deref(),
            Some("Track 2 not found")
        );
    }
}

#[test]
fn output_loop_parks_when_idle_paused_or_stopped_and_ticks_while_playing() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("idle_wake.wav");
    write_sine(&wav, 2.0);
    let player = headless_player();
    let mut sim = SimulatedOutput::new(&player);

    assert_eq!(sim.engine.next_wait(), OutputWait::Forever);
    let wakes = sim.wakes();
    sim.advance(Duration::from_millis(250));
    assert_eq!(
        sim.wakes() - wakes,
        0,
        "idle AudioPlayer must sleep in rx.recv() with 0 periodic wakeups"
    );

    assert!(sim.load(source_for(&wav, 1, 2.0), false));
    assert_eq!(player.state().status, PlayerStatus::Paused);
    assert_eq!(sim.engine.next_wait(), OutputWait::Forever);
    let wakes = sim.wakes();
    sim.advance(Duration::from_millis(250));
    assert_eq!(
        sim.wakes() - wakes,
        0,
        "paused AudioPlayer must sleep with 0 periodic wakeups"
    );

    // A parked loop handles a command on the wake that delivers it; no timeout is involved
    // (`recv_next_cmd` maps `Forever` to `recv()`, see `output_wait_maps_to_the_blocking_receive`).
    let (wakes, sent_at) = (sim.wakes(), sim.now());
    sim.resume();
    assert_eq!(sim.wakes() - wakes, 1);
    assert_eq!(sim.now(), sent_at);
    assert_eq!(player.state().status, PlayerStatus::Playing);
    assert!(!player.is_stream_suspended());

    let wakes = sim.wakes();
    sim.advance(Duration::from_millis(200));
    assert_eq!(
        sim.wakes() - wakes,
        10,
        "active playback should tick every {OUTPUT_TICK:?}"
    );
    assert!((player.state().current_time - 0.2).abs() < 1.0e-9);
    assert!(player.measure_rms() > 0.01);
    assert_eq!(player.telemetry().buffer_underruns, 0);

    sim.pause();
    assert_eq!(
        sim.engine.next_wait(),
        OutputWait::Deadline(sim.now() + DEFAULT_PAUSE_SUSPEND_GRACE)
    );
    let wakes = sim.wakes();
    sim.advance(Duration::from_millis(250));
    assert_eq!(
        sim.wakes() - wakes,
        0,
        "re-paused AudioPlayer must return to 0 periodic wakeups"
    );

    sim.stop();
    assert_eq!(sim.engine.next_wait(), OutputWait::Forever);
    let wakes = sim.wakes();
    sim.advance(Duration::from_millis(250));
    assert_eq!(
        sim.wakes() - wakes,
        0,
        "stopped AudioPlayer must return to 0 periodic wakeups"
    );

    assert!(sim.load(source_for(&wav, 2, 2.0), true));
    assert_eq!(player.state().status, PlayerStatus::Playing);
    sim.stop();
}

#[test]
fn output_wait_maps_to_the_blocking_receive() {
    let now = Instant::now();
    assert_eq!(OutputWait::Tick.wake_at(now), Some(now + OUTPUT_TICK));
    assert_eq!(OutputWait::Deadline(now).wake_at(now), Some(now));
    assert_eq!(OutputWait::Forever.wake_at(now), None);

    let (tx, rx) = mpsc::channel();
    // A command that is already queued ends every wait at once, a parked `recv()` included.
    for wait in [
        OutputWait::Tick,
        OutputWait::Deadline(now + Duration::from_secs(3600)),
        OutputWait::Forever,
    ] {
        tx.send(Cmd::Wake).unwrap();
        assert!(matches!(
            recv_next_cmd(&rx, wait, now),
            Some(Some(Cmd::Wake))
        ));
    }
    // A deadline that has passed is a timeout wake, and leaves the queued command in place.
    tx.send(Cmd::Wake).unwrap();
    let later = now + Duration::from_millis(1);
    assert!(matches!(
        recv_next_cmd(&rx, OutputWait::Deadline(now), later),
        Some(None)
    ));
    assert!(matches!(
        recv_next_cmd(&rx, OutputWait::Forever, later),
        Some(Some(Cmd::Wake))
    ));
    drop(tx);
    assert!(recv_next_cmd(&rx, OutputWait::Forever, later).is_none());
    assert!(recv_next_cmd(&rx, OutputWait::Tick, later).is_none());
}

#[test]
fn stream_suspends_on_stop_and_after_pause_grace_and_resumes_on_play() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("idle_suspend.wav");
    write_sine(&wav, 4.0);
    let player = headless_player();
    let grace = Duration::from_millis(40);
    player.set_pause_suspend_grace(grace);
    let mut sim = SimulatedOutput::new(&player);
    assert!(player.is_stream_suspended());

    assert!(sim.load(source_for(&wav, 1, 4.0), true));
    assert!(!player.is_stream_suspended());
    sim.advance(Duration::from_millis(100));
    assert_eq!(sim.callbacks(), 10);
    assert!(player.measure_rms() > 0.01);

    // Stop suspends the stream within the command, with 0 callbacks or wakes afterward.
    sim.stop();
    assert!(player.is_stream_suspended());
    let (callbacks, wakes) = (sim.callbacks(), sim.wakes());
    sim.advance(Duration::from_millis(80));
    assert_eq!(
        sim.callbacks() - callbacks,
        0,
        "stopped stream must have 0 hardware/drain callbacks"
    );
    assert_eq!(sim.wakes() - wakes, 0);

    // Playing again resumes the stream within the load command.
    assert!(sim.load(source_for(&wav, 2, 4.0), true));
    assert!(!player.is_stream_suspended());
    let callbacks = sim.callbacks();
    sim.advance(Duration::from_millis(50));
    assert_eq!(sim.callbacks() - callbacks, 5);
    assert!(player.measure_rms() > 0.01);

    // A pause inside the grace keeps the stream; resuming cancels the pending suspend.
    sim.pause();
    assert!(!player.is_stream_suspended());
    assert_eq!(
        sim.engine.next_wait(),
        OutputWait::Deadline(sim.now() + grace)
    );
    sim.advance(Duration::from_millis(10));
    assert!(!player.is_stream_suspended());
    sim.resume();
    assert!(!player.is_stream_suspended());
    assert_eq!(sim.engine.next_wait(), OutputWait::Tick);
    sim.advance(grace * 2);
    assert!(
        !player.is_stream_suspended(),
        "a cancelled grace must not suspend playback"
    );

    // A pause that outlives the grace suspends the stream on the one wake scheduled for it.
    sim.pause();
    let control = control_of(&sim.engine);
    let paused_frame = control.frame_position.load(Ordering::Relaxed);
    let paused_time = player.state().current_time;
    let wakes = sim.wakes();
    sim.advance(grace - Duration::from_nanos(1));
    assert!(!player.is_stream_suspended());
    assert_eq!(sim.wakes(), wakes);
    sim.advance(Duration::from_nanos(1));
    assert!(
        player.is_stream_suspended(),
        "stream did not suspend after pause grace window"
    );
    assert_eq!(sim.wakes() - wakes, 1);
    assert_eq!(sim.engine.next_wait(), OutputWait::Forever);
    let (callbacks, wakes) = (sim.callbacks(), sim.wakes());
    sim.advance(Duration::from_millis(100));
    assert_eq!(
        sim.callbacks() - callbacks,
        0,
        "paused stream after grace must have 0 callbacks"
    );
    assert_eq!(
        sim.wakes() - wakes,
        0,
        "paused stream after grace must have 0 output loop wakes"
    );

    // Resume from a suspended pause restarts the stream within the command and continues
    // from the paused position.
    sim.resume();
    assert!(!player.is_stream_suspended());
    assert_eq!(player.state().status, PlayerStatus::Playing);
    assert_eq!(control.frame_position.load(Ordering::Relaxed), paused_frame);
    let callbacks = sim.callbacks();
    sim.advance(Duration::from_millis(50));
    assert_eq!(sim.callbacks() - callbacks, 5);
    assert!(player.measure_rms() > 0.01);
    assert!(
        Arc::ptr_eq(&control_of(&sim.engine), &control),
        "resume must not reload"
    );
    assert_eq!(
        control.frame_position.load(Ordering::Relaxed),
        paused_frame + 5 * 480,
        "resume must continue from the paused frame"
    );
    assert!(player.state().current_time > paused_time);
    assert_eq!(player.telemetry().buffer_underruns, 0);
    sim.stop();
    assert!(player.is_stream_suspended());
}

#[test]
fn end_of_queue_pause_grace_suspends_stream_automatically() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("short_end.wav");
    write_sine(&wav, 0.12);
    let player = headless_player();
    let grace = Duration::from_millis(40);
    player.set_pause_suspend_grace(grace);
    let mut sim = SimulatedOutput::new(&player);
    assert!(sim.load(source_for(&wav, 1, 0.12), true));

    let mut ticks = 0;
    while player.state().status == PlayerStatus::Playing {
        assert!(ticks < 50, "0.12 s track never reached its natural end");
        sim.advance(OUTPUT_TICK);
        ticks += 1;
    }
    assert_eq!(player.state().status, PlayerStatus::Paused);
    assert_eq!(player.state().current_time, 0.0);
    assert!(
        !player.is_stream_suspended(),
        "the end keeps the stream for the grace"
    );
    sim.advance(grace - Duration::from_nanos(1));
    assert!(!player.is_stream_suspended());
    sim.advance(Duration::from_nanos(1));
    assert!(
        player.is_stream_suspended(),
        "stream did not auto-suspend after natural end of queue"
    );
    assert_eq!(sim.engine.next_wait(), OutputWait::Forever);
    let (callbacks, wakes) = (sim.callbacks(), sim.wakes());
    sim.advance(Duration::from_millis(80));
    assert_eq!(sim.callbacks() - callbacks, 0);
    assert_eq!(sim.wakes() - wakes, 0);
}

#[test]
fn headless_drain_parks_while_the_stream_is_suspended() {
    let player = headless_player();
    let mut engine = OutputEngine::new(Arc::clone(&player.shared), true);
    engine.open_backend();
    let gate = match &engine.backend.as_ref().unwrap().stream {
        StreamHandle::Headless { gate, .. } => Arc::clone(gate),
        _ => panic!("a forced-headless backend drains on a thread"),
    };
    let parked = || gate.parked.load(Ordering::SeqCst);
    // Waits below are for another thread to get scheduled; none of them is a latency bound.
    let patience = Duration::from_secs(30);

    assert!(player.is_stream_suspended());
    assert!(wait_until(parked, patience), "a new drain must park");
    assert_eq!(player.stream_callback_count(), 0);

    engine.ensure_stream_playing().unwrap();
    assert!(!player.is_stream_suspended());
    assert!(wait_until(|| player.stream_callback_count() > 0, patience));

    // Callbacks are counted under the gate lock, so none can be counted after the suspend
    // returns, even with a period in flight. The drain then parks on the gate, and a parked
    // drain leaves `wait_open` only when the gate reopens.
    engine.suspend_stream_now();
    assert!(player.is_stream_suspended());
    let suspended_callbacks = player.stream_callback_count();
    assert!(wait_until(parked, patience), "a suspended drain must park");
    assert_eq!(
        player.stream_callback_count(),
        suspended_callbacks,
        "suspended stream must have 0 drain callbacks"
    );

    engine.ensure_stream_playing().unwrap();
    assert!(!player.is_stream_suspended());
    assert!(wait_until(
        || player.stream_callback_count() > suspended_callbacks,
        patience
    ));
    drop(engine);
}

// Needs a real output device: it checks that pausing a cpal stream stops the device's own
// callback thread, which only the OS audio stack can show. The state machine behind it is
// covered deterministically by `stream_suspends_on_stop_and_after_pause_grace_and_resumes_on_play`;
// the stop-to-play and pause-to-resume latencies are measured by the
// `native_dsp_pipeline_and_hardware_idle_benchmark` in tests/perf_and_stress.rs.
#[ignore = "real audio device: checks that a paused cpal stream stops calling back; run with --ignored on a machine with audio output"]
#[test]
fn real_device_stream_stops_callbacks_on_stop_and_pause_grace() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("hw_idle.wav");
    write_sine(&wav, 4.0);
    let player = AudioPlayer::new();
    player.set_volume(0.0);
    player.set_pause_suspend_grace(Duration::from_millis(40));

    assert!(player.load_and_play(source_for(&wav, 1, 4.0)));
    if player.state().error_message.is_some() {
        // No hardware output device on this host; the simulated output covers the engine.
        return;
    }
    assert!(wait_until(
        || !player.is_stream_suspended() && player.stream_callback_count() > 0,
        Duration::from_secs(2)
    ));

    player.stop();
    assert!(player.is_stream_suspended());
    let cb_stopped = player.stream_callback_count();
    thread::sleep(Duration::from_millis(120));
    assert_eq!(
        player.stream_callback_count() - cb_stopped,
        0,
        "hardware stream kept firing callbacks after stop()"
    );

    assert!(player.load_and_play(source_for(&wav, 2, 4.0)));
    assert!(!player.is_stream_suspended());
    let cb_playing = player.stream_callback_count();
    assert!(wait_until(
        || player.stream_callback_count() > cb_playing,
        Duration::from_secs(2)
    ));

    player.pause();
    assert!(
        wait_until(|| player.is_stream_suspended(), Duration::from_secs(1)),
        "hardware stream did not suspend after pause grace"
    );
    let cb_paused = player.stream_callback_count();
    thread::sleep(Duration::from_millis(120));
    assert_eq!(
        player.stream_callback_count() - cb_paused,
        0,
        "hardware stream kept firing callbacks after pause grace"
    );

    player.resume();
    assert!(!player.is_stream_suspended());
    let cb_resumed = player.stream_callback_count();
    assert!(wait_until(
        || player.stream_callback_count() > cb_resumed,
        Duration::from_secs(2)
    ));
    assert_eq!(player.telemetry().buffer_underruns, 0);
    player.stop();
}

#[test]
fn seek_if_generation_rejects_a_seek_from_before_the_natural_end_reload() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tone.wav");
    write_sine(&wav, 0.3);
    for (mode, next_id) in [(PlaybackMode::RepeatOne, 1), (PlaybackMode::Sequential, 2)] {
        let player = headless_player();
        player.set_gapless_enabled(false);
        player.set_mode(mode);
        player.set_queue(vec![queue_item(1), queue_item(2)]);
        player.set_track_resolver(Some(Arc::new({
            let wav = wav.clone();
            move |item| Ok(source_for(&wav, item.id, 0.3))
        })));
        let mut sim = SimulatedOutput::new(&player);
        assert!(sim.load(source_for(&wav, 1, 0.3), false));
        let before_end = player.playback_generation();
        sim.resume();
        // The wake that sees the end pauses (+1 generation) and reloads (+1) before it takes
        // the next command, so a seek sent in between carries `before_end + 1`.
        let mut ticks = 0;
        while player.playback_generation() == before_end {
            assert!(ticks < 50, "{mode:?} did not reach the natural end");
            sim.advance(OUTPUT_TICK);
            ticks += 1;
        }
        let ended_generation = before_end + 1;
        assert_eq!(player.playback_generation(), ended_generation + 1);
        assert!(
            sim.published()
                .iter()
                .any(|snap| snap.status == PlayerStatus::Paused
                    && snap.current_time == 0.0
                    && snap.track_id == Some(1)),
            "{mode:?} published no end pause: {}",
            brief(&sim.published())
        );

        assert!(!sim.send(|reply| Cmd::SeekIfGeneration {
            seconds: 0.2,
            expected_generation: ended_generation,
            resume: false,
            reply,
        }));
        sim.pause();
        let reloaded = player.state();
        assert_eq!(reloaded.track_id, Some(next_id));
        assert_eq!(reloaded.status, PlayerStatus::Paused);
        assert_eq!(reloaded.current_time, 0.0);
        assert!(!sim.send(|reply| Cmd::SeekIfGeneration {
            seconds: 0.2,
            expected_generation: before_end,
            resume: false,
            reply,
        }));
        assert_eq!(player.state(), reloaded);
    }
}

#[test]
fn resolver_error_stops_playback_and_drops_previous_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("alpha.wav");
    write_sine(&wav, 1.0);
    let player = headless_player();
    let mut alpha = source_for(&wav, 1, 8.0);
    alpha.title = "Alpha".into();
    alpha.artist = Some("Alpha Artist".into());
    alpha.album = Some("Alpha Album".into());
    alpha.container = "wav".into();
    alpha.codec = "pcm_s16le".into();
    alpha.has_cover = true;
    alpha.cover_hash = Some("alpha-cover".into());

    player.set_mode(PlaybackMode::Sequential);
    player.set_queue(vec![queue_item(1), queue_item(2)]);
    player.set_track_resolver(Some(Arc::new({
        let wav = wav.clone();
        move |item: &PlayerQueueItem| {
            if item.id == 2 {
                Err(TrackResolveError::Lookup("boom".into()))
            } else {
                let mut source = source_for(&wav, item.id, 8.0);
                source.title = "Alpha".into();
                source.artist = Some("Alpha Artist".into());
                source.album = Some("Alpha Album".into());
                Ok(source)
            }
        }
    })));
    let mut sim = SimulatedOutput::new(&player);
    assert!(sim.load(alpha, true));
    let playing = player.state();
    assert_eq!(playing.status, PlayerStatus::Playing);
    assert_eq!(playing.track_id, Some(1));
    assert_eq!(playing.artist.as_deref(), Some("Alpha Artist"));
    assert_eq!(playing.album.as_deref(), Some("Alpha Album"));
    assert_eq!(playing.container.as_deref(), Some("wav"));
    assert_eq!(playing.codec.as_deref(), Some("pcm_s16le"));

    let generation = player.playback_generation();
    assert!(!sim.send(|reply| Cmd::PlayNext { auto: false, reply }));
    assert_ne!(player.playback_generation(), generation);
    let failed = player.state();
    assert_eq!(failed.status, PlayerStatus::Error);
    // The queue holds only the id: nothing of track 1 may survive into track 2's error.
    assert_eq!(failed.track_id, Some(2));
    assert_eq!(failed.title, "");
    assert_eq!(failed.error_message.as_deref(), Some("boom"));
    assert_eq!(failed.artist, None);
    assert_eq!(failed.album, None);
    assert_eq!(failed.container, None);
    assert_eq!(failed.codec, None);
    assert!(!failed.has_cover);
    assert_eq!(failed.cover_hash, None);
    assert_eq!(failed.bit_depth, None);
    assert_eq!(failed.sample_rate, None);
    assert_eq!(failed.bitrate, None);
    assert_eq!(failed.duration, 0.0);
    assert_eq!(failed.current_time, 0.0);
    assert!(failed.signal_path.is_none());
    {
        let model = lock_mutex(&player.shared.model);
        assert!(!model.loaded);
        assert!(model.active.is_none());
        assert!(!model.playback_armed);
    }
    sim.advance(Duration::from_millis(80));
    let settled = player.state();
    assert_eq!(settled.status, PlayerStatus::Error);
    assert_eq!(settled.current_time, 0.0);
    assert_eq!(settled.track_id, Some(2));
    assert_eq!(player.measure_rms(), 0.0);
}

#[test]
fn gapless_continuous_playback_has_zero_silence_and_exact_frame_count() {
    let dir = tempfile::tempdir().unwrap();
    let wav1 = dir.path().join("track1.wav");
    let wav2 = dir.path().join("track2.wav");
    // Constant non-zero DC levels so any single silent sample across the boundary stands out.
    write_wav(&wav1, 48_000, 2, &[16_384, -8_192].repeat(14_400)); // 0.30 s
    write_wav(&wav2, 48_000, 2, &[-16_384, 8_192].repeat(14_400)); // 0.30 s

    let player = headless_player();
    assert!(player.gapless_enabled());
    player.set_mode(PlaybackMode::Sequential);
    player.set_queue(vec![queue_item(1), queue_item(2)]);
    player.set_track_resolver(Some(Arc::new({
        let wav1 = wav1.clone();
        let wav2 = wav2.clone();
        move |item: &PlayerQueueItem| match item.id {
            1 => Ok(source_for(&wav1, 1, 0.30)),
            2 => Ok(source_for(&wav2, 2, 0.30)),
            id => Err(TrackResolveError::NotFound(id)),
        }
    })));

    let mut sim = SimulatedOutput::new(&player);
    sim.enable_recording();
    assert!(sim.load(source_for(&wav1, 1, 0.30), true));
    // Advance 0.50 s (50 periods * 480 frames = 24_000 stereo frames = 48_000 samples):
    // spans 14_400 frames of track 1 followed seamlessly by 9_600 frames of track 2.
    sim.advance(Duration::from_millis(500));

    let state = player.state();
    assert_eq!(state.status, PlayerStatus::Playing);
    assert_eq!(state.track_id, Some(2));
    assert!(state.signal_path.is_some());

    let published = sim.published();
    assert!(
        published.iter().all(|s| s.status == PlayerStatus::Playing),
        "gapless transition published an intermediate pause: {}",
        brief(&published)
    );
    let rec = sim.recorded.as_ref().unwrap();
    assert_eq!(rec.len(), 24_000 * 2);
    for (frame_idx, frame) in rec.as_chunks::<2>().0.iter().enumerate() {
        if frame_idx < 14_400 {
            assert_eq!(
                *frame,
                [0.5, -0.25],
                "track 1 mismatch at frame {frame_idx}"
            );
        } else {
            assert_eq!(
                *frame,
                [-0.5, 0.25],
                "track 2 gapless splice mismatch at frame {frame_idx}"
            );
        }
    }
}

#[test]
fn manual_immediate_skip_preempts_queued_gapless_next_voice() {
    let dir = tempfile::tempdir().unwrap();
    let wav1 = dir.path().join("t1.wav");
    let wav2 = dir.path().join("t2.wav");
    let wav3 = dir.path().join("t3.wav");
    write_wav(&wav1, 48_000, 2, &[8_192, 8_192].repeat(14_400)); // 0.30 s (0.25)
    write_wav(&wav2, 48_000, 2, &[16_384, 16_384].repeat(14_400)); // 0.30 s (0.50)
    write_wav(&wav3, 48_000, 2, &[-16_384, -16_384].repeat(14_400)); // 0.30 s (-0.50)

    let player = headless_player();
    player.set_mode(PlaybackMode::Sequential);
    player.set_queue(vec![queue_item(1), queue_item(2), queue_item(3)]);
    player.set_track_resolver(Some(Arc::new({
        let wav1 = wav1.clone();
        let wav2 = wav2.clone();
        let wav3 = wav3.clone();
        move |item: &PlayerQueueItem| match item.id {
            1 => Ok(source_for(&wav1, 1, 0.30)),
            2 => Ok(source_for(&wav2, 2, 0.30)),
            3 => Ok(source_for(&wav3, 3, 0.30)),
            id => Err(TrackResolveError::NotFound(id)),
        }
    })));

    let mut sim = SimulatedOutput::new(&player);
    assert!(sim.load(source_for(&wav1, 1, 0.30), true));
    // Track 1 is 0.30 s (< RING_SECONDS 0.50 s), so prefill immediately reaches EOF and submits
    // track 2 as `GaplessAfterCurrent`.
    assert!(sim.engine.queued_gapless.is_some());

    // Manual Immediate load of track 3 must preempt BOTH track 1 and the queued gapless track 2.
    assert!(sim.load(source_for(&wav3, 3, 0.30), true));
    assert!(sim.engine.queued_gapless.is_none());

    sim.enable_recording();
    sim.advance(Duration::from_millis(200));
    let rec = sim.recorded.as_ref().unwrap();
    assert_eq!(rec.len(), 9_600 * 2);
    assert!(
        rec.iter().all(|s| (*s + 0.5).abs() < 1.0e-6),
        "queued gapless track 2 leaked past manual immediate preemption"
    );
    assert_eq!(player.state().track_id, Some(3));
}

#[test]
fn device_disconnect_pauses_at_exact_frame_when_guard_enabled_and_falls_back_when_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("disconnect.wav");
    write_sine(&wav, 2.0);

    // 1. Guard enabled (default): pause at exact frame and keep error visible.
    {
        let player = headless_player();
        assert!(player.pause_on_device_disconnect());
        let mut sim = SimulatedOutput::new(&player);
        assert!(sim.load(source_for(&wav, 1, 2.0), true));
        sim.advance(Duration::from_millis(200));
        let before_pos = player.state().current_time;
        assert!((before_pos - 0.2).abs() < 1.0e-6);

        sim.disconnect_device();
        let after = player.state();
        assert_eq!(after.status, PlayerStatus::Paused);
        assert!((after.current_time - before_pos).abs() < 1.0e-6);
        assert!(after.error_message.is_some());
        assert!(player.is_stream_suspended());
    }

    // 2. Guard disabled: clear selected device and continue playing from exact position.
    {
        let player = headless_player();
        player.set_pause_on_device_disconnect(false);
        assert!(!player.pause_on_device_disconnect());
        let mut sim = SimulatedOutput::new(&player);
        sim.set_output_device(Some("usb-dac-1".into()));
        assert!(sim.load(source_for(&wav, 1, 2.0), true));
        sim.advance(Duration::from_millis(200));
        let before_pos = player.state().current_time;

        sim.disconnect_device();
        let after = player.state();
        assert_eq!(after.status, PlayerStatus::Playing);
        assert!((after.current_time - before_pos).abs() < 1.0e-6);
        assert!(player.output_device().is_none());
    }
}

#[test]
fn missing_configured_output_device_refuses_speaker_fallback_when_guard_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("dac.wav");
    write_sine(&wav, 2.0);

    let player = headless_player();
    assert!(player.pause_on_device_disconnect());
    let mut sim = SimulatedOutput::new(&player);
    sim.set_available_devices(Some(vec!["built-in-speakers".into()]));
    sim.set_output_device(Some("missing-usb-dac".into()));

    assert!(sim.load(source_for(&wav, 1, 2.0), true));
    let state = player.state();
    assert_eq!(state.status, PlayerStatus::Paused);
    assert!(
        state
            .error_message
            .as_deref()
            .is_some_and(|e| e.contains("offline"))
    );
    assert!(player.is_stream_suspended());
    assert!(sim.engine.backend.as_ref().unwrap().selected_device_offline);

    // Even advancing virtual time while offline produces 0 device callbacks and stays Paused.
    let cb_before = sim.callbacks();
    sim.advance(Duration::from_millis(100));
    assert_eq!(sim.callbacks(), cb_before);
    assert_eq!(player.state().status, PlayerStatus::Paused);
}

#[test]
fn device_disconnect_then_reconnect_resume_preserves_exact_position() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("reconnect.wav");
    write_sine(&wav, 2.0);

    let player = headless_player();
    assert!(player.pause_on_device_disconnect());
    let mut sim = SimulatedOutput::new(&player);
    assert!(sim.load(source_for(&wav, 1, 2.0), true));
    sim.advance(Duration::from_millis(360));
    let exact_pos = control_of(&sim.engine).position();
    assert!((exact_pos - 0.36).abs() < 1.0e-6);

    sim.disconnect_device();
    assert_eq!(player.state().status, PlayerStatus::Paused);
    assert!((player.state().current_time - exact_pos).abs() < 1.0e-6);

    // Reconnecting and calling `resume()` must continue from `exact_pos`, never rewind to 0.0.
    sim.resume();
    let resumed = player.state();
    assert_eq!(resumed.status, PlayerStatus::Playing);
    assert!((resumed.current_time - exact_pos).abs() < 1.0e-6);
    sim.advance(Duration::from_millis(120));
    assert!((control_of(&sim.engine).position() - (exact_pos + 0.12)).abs() < 1.0e-6);
    assert!(player.state().current_time >= exact_pos + 0.10);
}

#[test]
fn headless_heterogeneous_format_skips_gapless_and_reloads_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let wav1 = dir.path().join("stereo_48k.wav");
    let wav2 = dir.path().join("mono_44k1.wav");
    let wav3 = dir.path().join("stereo_48k_c.wav");
    write_wav(&wav1, 48_000, 2, &[8_192, -8_192].repeat(14_400)); // 0.30 s @ 48k stereo
    write_wav(&wav2, 44_100, 1, &[12_000].repeat(13_230)); // 0.30 s @ 44.1k mono
    write_wav(&wav3, 48_000, 2, &[-8_192, 8_192].repeat(14_400)); // 0.30 s @ 48k stereo

    let player = headless_player();
    assert!(player.gapless_enabled());
    // Use Shuffle with deterministic 0.0 rolls and 3 tracks so repeated `plan_next` calls on
    // every 20 ms tick would corrupt `shuffle_pool` / skip Track 2 if the skip wasn't latched!
    player.set_mode(PlaybackMode::Shuffle);
    player.set_random_source(|| 0.0);
    player.set_queue(vec![queue_item(1), queue_item(2), queue_item(3)]);
    let resolve_calls = Arc::new(AtomicU64::new(0));
    player.set_track_resolver(Some(Arc::new({
        let wav1 = wav1.clone();
        let wav2 = wav2.clone();
        let wav3 = wav3.clone();
        let resolve_calls = Arc::clone(&resolve_calls);
        move |item: &PlayerQueueItem| {
            resolve_calls.fetch_add(1, Ordering::Relaxed);
            match item.id {
                1 => Ok(source_for(&wav1, 1, 0.30)),
                2 => Ok(source_for(&wav2, 2, 0.30)),
                3 => Ok(source_for(&wav3, 3, 0.30)),
                id => Err(TrackResolveError::NotFound(id)),
            }
        }
    })));

    let mut sim = SimulatedOutput::new(&player);
    assert!(sim.engine.backend.as_ref().unwrap().device_format.is_none());
    assert!(sim.load(source_for(&wav1, 1, 0.30), true));
    // Track 1 reaches feeder EOF immediately and `plan_next` resolves Track 2 once, sees
    // heterogeneous format, and latches the per-voice skip without queueing a gapless voice.
    assert!(sim.engine.queued_gapless.is_none());
    assert_eq!(resolve_calls.load(Ordering::Relaxed), 1);

    // Advance 240 ms (12 ticks) while Track 1 is still playing: resolver MUST NOT be re-called!
    sim.advance(Duration::from_millis(240));
    assert_eq!(player.state().track_id, Some(1));
    assert_eq!(resolve_calls.load(Ordering::Relaxed), 1);

    // Finish Track 1 (natural end reloads Track 2 cleanly at 44.1kHz mono without skipping Track 2).
    sim.advance(Duration::from_millis(160));
    let state = player.state();
    assert_eq!(state.track_id, Some(2));
    assert_eq!(state.status, PlayerStatus::Playing);
    let ctrl = control_of(&sim.engine);
    assert_eq!(ctrl.channels.get(), 1);
    assert_eq!(ctrl.sample_rate.get(), 44_100);
    // Track 2's feeder also hits EOF and pre-resolves Track 3 once (`resolve_calls == 2`).
    assert_eq!(resolve_calls.load(Ordering::Relaxed), 2);
}

#[test]
fn switch_output_device_works_when_playing_paused_and_idle() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("switch.wav");
    write_sine(&wav, 2.0);

    let player = headless_player();
    let mut sim = SimulatedOutput::new(&player);
    sim.set_available_devices(Some(vec!["dac-a".into(), "dac-b".into()]));

    // 1. Switch while Idle.
    sim.set_output_device(Some("dac-a".into()));
    assert_eq!(player.state().status, PlayerStatus::Idle);
    assert_eq!(player.output_device().as_deref(), Some("dac-a"));

    // 2. Switch while Playing preserves Playing and position.
    assert!(sim.load(source_for(&wav, 1, 2.0), true));
    sim.advance(Duration::from_millis(200));
    let playing_pos = player.state().current_time;
    sim.set_output_device(Some("dac-b".into()));
    assert_eq!(player.state().status, PlayerStatus::Playing);
    assert!((player.state().current_time - playing_pos).abs() < 1.0e-6);
    assert_eq!(player.output_device().as_deref(), Some("dac-b"));

    // 3. Switch while Paused preserves Paused and position.
    sim.pause();
    let paused_pos = player.state().current_time;
    sim.set_output_device(Some("dac-a".into()));
    assert_eq!(player.state().status, PlayerStatus::Paused);
    assert!((player.state().current_time - paused_pos).abs() < 1.0e-6);
    assert_eq!(player.output_device().as_deref(), Some("dac-a"));
}

fn write_test_dsf_stereo(path: &Path, byte_frames: usize, l_msb: u8, r_msb: u8) {
    let dsd_rate = 2_822_400_u32;
    let channels = 2_u16;
    let block_size = 4096_usize;
    let sample_count = (byte_frames * 8) as u64;
    let blocks = byte_frames.div_ceil(block_size);
    let mut data = Vec::with_capacity(blocks * usize::from(channels) * block_size);
    let l_lsb = l_msb.reverse_bits();
    let r_lsb = r_msb.reverse_bits();
    let silence_lsb = 0x69_u8.reverse_bits();
    for b in 0..blocks {
        for &byte_val in &[l_lsb, r_lsb] {
            for i in 0..block_size {
                let global_frame = b * block_size + i;
                data.push(if global_frame < byte_frames {
                    byte_val
                } else {
                    silence_lsb
                });
            }
        }
    }
    let data_chunk_size = 12_u64 + data.len() as u64;
    let total_size = 28 + 52 + data_chunk_size;
    let mut dsf = Vec::with_capacity(total_size as usize);
    dsf.extend_from_slice(b"DSD ");
    dsf.extend_from_slice(&28_u64.to_le_bytes());
    dsf.extend_from_slice(&total_size.to_le_bytes());
    dsf.extend_from_slice(&0_u64.to_le_bytes());
    dsf.extend_from_slice(b"fmt ");
    dsf.extend_from_slice(&52_u64.to_le_bytes());
    dsf.extend_from_slice(&1_u32.to_le_bytes());
    dsf.extend_from_slice(&0_u32.to_le_bytes());
    dsf.extend_from_slice(&2_u32.to_le_bytes());
    dsf.extend_from_slice(&u32::from(channels).to_le_bytes());
    dsf.extend_from_slice(&dsd_rate.to_le_bytes());
    dsf.extend_from_slice(&1_u32.to_le_bytes());
    dsf.extend_from_slice(&sample_count.to_le_bytes());
    dsf.extend_from_slice(&(block_size as u32).to_le_bytes());
    dsf.extend_from_slice(&0_u32.to_le_bytes());
    dsf.extend_from_slice(b"data");
    dsf.extend_from_slice(&data_chunk_size.to_le_bytes());
    dsf.extend_from_slice(&data);
    std::fs::write(path, dsf).unwrap();
}

fn dsd_source_for(path: &Path, id: i64, duration_ms: i64) -> AudioTrackSource {
    AudioTrackSource {
        track_id: Some(id),
        file_path: path.to_path_buf(),
        title: format!("DSD Track {id}"),
        artist: Some("Artist".into()),
        album: Some("Album".into()),
        has_cover: false,
        cover_hash: None,
        container: "dsf".into(),
        codec: "dsd1".into(),
        bit_depth: Some(1),
        sample_rate: Some(2_822_400),
        bitrate: Some(5_644_800),
        duration_ms,
        cue_start_ms: None,
        cue_end_ms: None,
        replay_gain_db: None,
        integrated_lufs: None,
        subtrack: None,
    }
}

#[test]
fn exclusive_dop_locks_volume_to_0dbfs_emits_0x056969_switch_delay_and_restores_25_percent_volume_on_next_pcm_track()
 {
    use super::super::engine::SimulatedHardwarePolicy;
    use rv_core::{ActiveTransportKind, BitPerfectLockReason, DsdTransportMode, OutputAccessMode};

    let dir = tempfile::tempdir().unwrap();
    let dsf_path = dir.path().join("track1_dsd64.dsf");
    let wav_path = dir.path().join("track2_pcm44k.wav");
    // 100 ms of DSD64 = 35_280 byte-frames = 17_640 DoP frames @ 176.4 kHz.
    write_test_dsf_stereo(&dsf_path, 35_280, 0xAA, 0x55);
    // 200 ms of 44.1 kHz stereo 16-bit full-scale square wave.
    write_wav(&wav_path, 44_100, 2, &[16_384_i16; 44_100 / 5 * 2]);

    let player = headless_player();
    player.set_volume(0.25);
    player.set_output_access_mode(OutputAccessMode::Exclusive);
    player.set_dsd_transport_mode(DsdTransportMode::DopOnly);
    player.set_dac_rate_switch_delay_ms(20);

    let reopens = Arc::new(AtomicU64::new(0));
    let mut sim = SimulatedOutput::new(&player);
    sim.engine.simulated_hw = Some(SimulatedHardwarePolicy {
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        busy_on_exclusive: false,
        max_sample_rate: 192_000,
        shared_sample_rate: 48_000,
        max_exclusive_channels: None,
        hardware_reopen_count: Arc::clone(&reopens),
    });
    sim.enable_raw_recording();
    sim.enable_recording();

    player.set_queue(vec![queue_item(1), queue_item(2)]);
    player.set_track_resolver(Some(Arc::new({
        let dsf_path = dsf_path.clone();
        let wav_path = wav_path.clone();
        move |item: &PlayerQueueItem| match item.id {
            1 => Ok(dsd_source_for(&dsf_path, 1, 100)),
            2 => Ok(AudioTrackSource {
                sample_rate: Some(44_100),
                ..source_for(&wav_path, 2, 0.20)
            }),
            id => Err(TrackResolveError::NotFound(id)),
        }
    })));

    assert!(sim.load(dsd_source_for(&dsf_path, 1, 100), true));
    let st1 = player.state();
    assert!(st1.volume_locked);
    assert_eq!(st1.volume_lock_reason, Some(BitPerfectLockReason::DsdDop));
    assert!((st1.volume - 1.0).abs() < 1e-6);
    assert!(!st1.muted);
    let sp1 = st1.signal_path.as_ref().unwrap();
    assert_eq!(sp1.active_transport, ActiveTransportKind::Dop);
    assert_eq!(
        sp1.bit_perfect_lock_reason,
        Some(BitPerfectLockReason::DsdDop)
    );
    assert!(sp1.bit_perfect_integer);

    // Advance 20 ms switch delay (176_400 * 20 / 1000 = 3_528 stereo frames = 7_056 words)
    // plus 40 ms of real DoP playback.
    sim.advance(Duration::from_millis(60));
    let raw = sim.raw_recorded.as_ref().unwrap();
    let switch_words = 3_528 * 2;
    assert!(raw.len() > switch_words + 64);
    for (frame_idx, frame) in raw[..switch_words].as_chunks::<2>().0.iter().enumerate() {
        let expected = if frame_idx % 2 == 0 {
            0x0569_6900
        } else {
            0xFA69_6900
        };
        assert_eq!(
            *frame,
            [expected, expected],
            "switch silence frame {frame_idx}"
        );
    }
    // First real DoP frames carry 0xAA / 0x55 payload with alternating 0x05 / 0xFA markers.
    assert_eq!(
        raw[switch_words..switch_words + 2],
        [0x05AA_AA00, 0x0555_5500]
    );
    assert_eq!(
        raw[switch_words + 2..switch_words + 4],
        [0xFAAA_AA00, 0xFA55_5500]
    );

    // Advance across Track 1's end (~60 ms remaining) into Track 2 (44.1 kHz PCM).
    sim.advance(Duration::from_millis(120));
    let st2 = player.state();
    assert_eq!(st2.track_id, Some(2));
    assert!(!st2.volume_locked);
    assert_eq!(st2.volume_lock_reason, None);
    assert!(
        (st2.volume - 0.25).abs() < 1e-6,
        "expected restored 0.25 volume, got {}",
        st2.volume
    );
    // PCM frame 0 must already be scaled by 0.25 (source 0.5 -> ~0.125, never unattenuated 0.5!).
    let pcm_rec = sim.recorded.as_ref().unwrap();
    assert!(!pcm_rec.is_empty());
    let max_pcm = pcm_rec.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
    assert!(
        max_pcm > 0.05 && max_pcm < 0.20,
        "expected 25% attenuated PCM peak near 0.125, got {max_pcm}"
    );
}

#[test]
fn exclusive_same_rate_dsd_tracks_splice_gaplessly_without_clock_reopen() {
    use super::super::engine::SimulatedHardwarePolicy;
    use rv_core::{DsdTransportMode, OutputAccessMode};

    let dir = tempfile::tempdir().unwrap();
    let dsf1 = dir.path().join("dsd_a.dsf");
    let dsf2 = dir.path().join("dsd_b.dsf");
    // 80 ms each = 28_224 byte-frames -> 14_112 DoP frames @ 176.4 kHz.
    write_test_dsf_stereo(&dsf1, 28_224, 0xAA, 0x55);
    write_test_dsf_stereo(&dsf2, 28_224, 0xCC, 0x33);

    let player = headless_player();
    player.set_output_access_mode(OutputAccessMode::Exclusive);
    player.set_dsd_transport_mode(DsdTransportMode::DopOnly);
    player.set_dac_rate_switch_delay_ms(20);

    let reopens = Arc::new(AtomicU64::new(0));
    let mut sim = SimulatedOutput::new(&player);
    sim.engine.simulated_hw = Some(SimulatedHardwarePolicy {
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        busy_on_exclusive: false,
        max_sample_rate: 192_000,
        shared_sample_rate: 48_000,
        max_exclusive_channels: None,
        hardware_reopen_count: Arc::clone(&reopens),
    });
    sim.enable_raw_recording();

    player.set_queue(vec![queue_item(1), queue_item(2)]);
    player.set_track_resolver(Some(Arc::new({
        let dsf1 = dsf1.clone();
        let dsf2 = dsf2.clone();
        move |item: &PlayerQueueItem| match item.id {
            1 => Ok(dsd_source_for(&dsf1, 1, 80)),
            2 => Ok(dsd_source_for(&dsf2, 2, 80)),
            id => Err(TrackResolveError::NotFound(id)),
        }
    })));

    assert!(sim.load(dsd_source_for(&dsf1, 1, 80), true));
    assert_eq!(reopens.load(Ordering::Acquire), 1);

    // Advance 140 ms (20 ms switch delay + 80 ms Track 1 + 40 ms into Track 2).
    sim.advance(Duration::from_millis(140));
    assert_eq!(player.state().track_id, Some(2));
    assert_eq!(
        reopens.load(Ordering::Acquire),
        1,
        "same-rate DoP transition must splice gaplessly without reopening clock"
    );

    let raw = sim.raw_recorded.as_ref().unwrap();
    // Initial 20 ms switch silence (3_528 frames) + exact 14_112 frames of Track 1 (all 0xAAAA/0x5555),
    // immediately followed on frame 3_528 + 14_112 by Track 2 frame 0 (0x05CCCC00 / 0x05333300)
    // with ZERO intervening silence frames!
    let t2_start_word = (3_528 + 14_112) * 2;
    assert_eq!(
        raw[t2_start_word - 2..t2_start_word],
        [0xFAAA_AA00, 0xFA55_5500]
    );
    assert_eq!(
        raw[t2_start_word..t2_start_word + 2],
        [0x05CC_CC00, 0x0533_3300]
    );
}

#[test]
fn exclusive_device_busy_falls_back_cleanly_to_shared_and_marks_signal_path() {
    use super::super::engine::SimulatedHardwarePolicy;
    use rv_core::{ActiveTransportKind, DsdRate, OutputAccessMode};

    let dir = tempfile::tempdir().unwrap();
    let dsf = dir.path().join("busy_dsd64.dsf");
    write_test_dsf_stereo(&dsf, 28_224, 0xAA, 0x55);

    let player = headless_player();
    player.set_output_access_mode(OutputAccessMode::ExclusiveBitPerfect);

    let reopens = Arc::new(AtomicU64::new(0));
    let mut sim = SimulatedOutput::new(&player);
    sim.engine.simulated_hw = Some(SimulatedHardwarePolicy {
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        busy_on_exclusive: true,
        max_sample_rate: 192_000,
        shared_sample_rate: 48_000,
        max_exclusive_channels: None,
        hardware_reopen_count: Arc::clone(&reopens),
    });

    assert!(sim.load(dsd_source_for(&dsf, 1, 80), true));
    let st = player.state();
    assert_eq!(st.status, PlayerStatus::Playing);
    assert!(!st.volume_locked);
    assert_eq!(st.volume_lock_reason, None);
    let sp = st.signal_path.as_ref().unwrap();
    assert_eq!(sp.output_access_mode, OutputAccessMode::Shared);
    assert_eq!(sp.active_transport, ActiveTransportKind::Pcm);
    assert!(sp.fallback_engaged);
    assert!(sp.exclusive_fallback_reason.is_some());
    assert_eq!(
        sp.dsd_to_pcm_active.map(|d| d.source_dsd_rate),
        Some(DsdRate::Dsd64)
    );
}

#[test]
fn track_detail_maps_virtual_subtrack_and_switch_delay_clamps() {
    use rv_core::{SacdAreaKind, TrackDetail, TrackRow, VirtualSubtrackLocator};
    use std::collections::BTreeMap;

    let player = headless_player();
    player.set_dac_rate_switch_delay_ms(999);
    assert_eq!(player.dac_rate_switch_delay_ms(), 500);
    player.set_dac_rate_switch_delay_ms(0);
    assert_eq!(player.dac_rate_switch_delay_ms(), 0);

    let detail = TrackDetail {
        row: TrackRow {
            id: 7,
            title: Some("SACD Track 2".to_owned()),
            artist: None,
            album: None,
            album_artist: None,
            codec: "dsd1".to_owned(),
            container: "sacd".to_owned(),
            duration_ms: 1000,
            bitrate: None,
            sample_rate: Some(2_822_400),
            bit_depth: Some(1),
            channels: Some(2),
            genre: None,
            has_cover: false,
            cover_hash: None,
            missing: false,
            scan_error: false,
            year: None,
            track_no: Some(2),
            track_total: None,
            disc_no: None,
            disc_total: None,
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size_bytes: 0,
            mtime: 0,
            added_at: String::new(),
            writable: false,
            path: "/music/disc.iso".to_owned(),
        },
        track_key: "sacd:/music/disc.iso#stereo:2".to_owned(),
        artist_key: None,
        artist_id: None,
        album_key: None,
        album_id: None,
        comment: None,
        tags: BTreeMap::new(),
        scan_error_message: None,
        updated_at: String::new(),
    };
    let src = AudioTrackSource::from_track_detail(&detail);
    assert_eq!(
        src.subtrack,
        Some(VirtualSubtrackLocator::Sacd {
            area: SacdAreaKind::Stereo,
            track_no: 2,
        })
    );
    assert_eq!(
        src.to_logical_source().subtrack,
        Some(VirtualSubtrackLocator::Sacd {
            area: SacdAreaKind::Stereo,
            track_no: 2,
        })
    );
}

fn write_test_mqa_s24_wav(path: &Path, sample_rate: u32, frames: usize) {
    // 36-bit MQA syncword MSB-first = 0xbe0498c88 + 12 header bits (ORFS=0 -> 44.1k, prov=0 -> MQA).
    const SYNCWORD_36: u64 = 0x0000_000b_e049_8c88;
    let total_samples = frames * 2;
    let data_bytes = (total_samples * 3) as u32;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 6).to_le_bytes());
    wav.extend_from_slice(&6_u16.to_le_bytes());
    wav.extend_from_slice(&24_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for frame_idx in 0..frames {
        let xor_lsb = if frame_idx < 36 {
            ((SYNCWORD_36 >> (35 - frame_idx)) & 1) as i32
        } else {
            0
        };
        let l: i32 = 0x10_0000;
        let r: i32 = l ^ xor_lsb;
        wav.extend_from_slice(&l.to_le_bytes()[..3]);
        wav.extend_from_slice(&r.to_le_bytes()[..3]);
    }
    std::fs::write(path, wav).unwrap();
}

#[test]
fn set_volume_while_volume_locked_restores_newly_saved_volume_across_dsd_pcm_mqa_pcm() {
    use super::super::engine::SimulatedHardwarePolicy;
    use rv_core::{BitPerfectLockReason, DsdTransportMode, OutputAccessMode};

    let dir = tempfile::tempdir().unwrap();
    let dsf_path = dir.path().join("t1_dsd64.dsf");
    let pcm_a_path = dir.path().join("t2_pcm48k.wav");
    let mqa_path = dir.path().join("t3_mqa44k.wav");
    let pcm_b_path = dir.path().join("t4_pcm48k.wav");

    write_test_dsf_stereo(&dsf_path, 28_224, 0xAA, 0x55);
    write_wav(&pcm_a_path, 48_000, 2, &[16_384_i16; 48_000 / 10 * 2]);
    write_test_mqa_s24_wav(&mqa_path, 44_100, 4_410);
    write_wav(&pcm_b_path, 48_000, 2, &[16_384_i16; 48_000 / 10 * 2]);

    let player = headless_player();
    player.set_volume(0.40);
    player.set_output_access_mode(OutputAccessMode::Exclusive);
    player.set_dsd_transport_mode(DsdTransportMode::DopOnly);
    player.set_mqa_passthrough(true);
    player.set_dac_rate_switch_delay_ms(0);

    let reopens = Arc::new(AtomicU64::new(0));
    let mut sim = SimulatedOutput::new(&player);
    sim.engine.simulated_hw = Some(SimulatedHardwarePolicy {
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        busy_on_exclusive: false,
        max_sample_rate: 192_000,
        shared_sample_rate: 48_000,
        max_exclusive_channels: None,
        hardware_reopen_count: Arc::clone(&reopens),
    });

    // 1. Load DSD -> volume locked to 1.0 (DsdDop).
    assert!(sim.load(dsd_source_for(&dsf_path, 1, 80), true));
    assert!(player.state().volume_locked);
    assert_eq!(
        player.state().volume_lock_reason,
        Some(BitPerfectLockReason::DsdDop)
    );
    assert!((player.state().volume - 1.0).abs() < 1e-6);

    // 2. Call set_volume(0.15) WHILE volume_locked = true. Live volume stays 1.0.
    player.set_volume(0.15);
    sim.advance(Duration::from_millis(5));
    assert!(player.state().volume_locked);
    assert!((player.state().volume - 1.0).abs() < 1e-6);

    // 3. Transition to PCM -> must restore NEWLY saved volume 0.15 (not old 0.40).
    let pcm_a_src = AudioTrackSource {
        sample_rate: Some(48_000),
        ..source_for(&pcm_a_path, 2, 0.1)
    };
    assert!(sim.load(pcm_a_src, true));
    assert!(!player.state().volume_locked);
    assert_eq!(player.state().volume_lock_reason, None);
    assert!(
        (player.state().volume - 0.15).abs() < 1e-6,
        "expected newly saved 0.15 volume, got {}",
        player.state().volume
    );

    // 4. Transition to MQA (24-bit) -> locks volume to 1.0 (MqaPassthrough).
    let mqa_src = AudioTrackSource {
        bit_depth: Some(24),
        sample_rate: Some(44_100),
        ..source_for(&mqa_path, 3, 0.1)
    };
    assert!(sim.load(mqa_src, true));
    assert!(player.state().volume_locked);
    assert_eq!(
        player.state().volume_lock_reason,
        Some(BitPerfectLockReason::MqaPassthrough)
    );
    assert!((player.state().volume - 1.0).abs() < 1e-6);

    // Adjust volume again while locked in MQA -> 0.72.
    player.set_volume(0.72);
    sim.advance(Duration::from_millis(5));
    assert!((player.state().volume - 1.0).abs() < 1e-6);

    // 5. Transition back to PCM -> restores 0.72.
    let pcm_b_src = AudioTrackSource {
        sample_rate: Some(48_000),
        ..source_for(&pcm_b_path, 4, 0.1)
    };
    assert!(sim.load(pcm_b_src, true));
    assert!(!player.state().volume_locked);
    assert!(
        (player.state().volume - 0.72).abs() < 1e-6,
        "expected newly saved 0.72 volume after MQA->PCM, got {}",
        player.state().volume
    );
}

#[test]
fn always_stereo_downmix_vs_auto_downmix_on_6ch_and_zero_vs_500ms_switch_delay() {
    use super::super::engine::SimulatedHardwarePolicy;
    use rv_core::{DsdTransportMode, MultichannelOutputPolicy, OutputAccessMode};

    let dir = tempfile::tempdir().unwrap();
    let wav_6ch = dir.path().join("six_ch.wav");
    write_wav(&wav_6ch, 48_000, 6, &[8_192_i16; 4_800 * 6]);

    let player = headless_player();
    player.set_output_access_mode(OutputAccessMode::Exclusive);
    player.set_multichannel_policy(MultichannelOutputPolicy::AlwaysStereoDownmix);

    let reopens = Arc::new(AtomicU64::new(0));
    let mut sim = SimulatedOutput::new(&player);
    sim.engine.simulated_hw = Some(SimulatedHardwarePolicy {
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        busy_on_exclusive: false,
        max_sample_rate: 192_000,
        shared_sample_rate: 48_000,
        max_exclusive_channels: None,
        hardware_reopen_count: Arc::clone(&reopens),
    });

    let src_6ch = AudioTrackSource {
        sample_rate: Some(48_000),
        ..source_for(&wav_6ch, 10, 0.1)
    };
    assert!(sim.load(src_6ch.clone(), true));
    let sp_stereo = player.state().signal_path.unwrap();
    assert_eq!(
        sim.engine
            .backend
            .as_ref()
            .and_then(|b| b.device_format)
            .map(|(ch, _)| ch.get()),
        Some(2)
    );
    assert_eq!(
        sp_stereo
            .channel_mix
            .map(|m| (m.from_channels, m.to_channels)),
        Some((6, 2))
    );

    // Switching to AutoDownmixToDevice keeps all 6 channels on a 6ch-capable endpoint.
    player.set_multichannel_policy(MultichannelOutputPolicy::AutoDownmixToDevice);
    assert!(sim.load(src_6ch, true));
    let sp_auto = player.state().signal_path.unwrap();
    assert_eq!(
        sim.engine
            .backend
            .as_ref()
            .and_then(|b| b.device_format)
            .map(|(ch, _)| ch.get()),
        Some(6)
    );
    assert_eq!(sp_auto.channel_mix, None);

    // Switch delay 0 ms emits immediate DoP frame 0 without silence padding,
    // while 500 ms emits 88_200 silence frames @ 176.4 kHz DoP before audio.
    let dsf = dir.path().join("dsd_delay.dsf");
    write_test_dsf_stereo(&dsf, 28_224, 0xAA, 0x55);
    player.set_dsd_transport_mode(DsdTransportMode::DopOnly);
    player.set_dac_rate_switch_delay_ms(0);
    sim.enable_raw_recording();
    assert!(sim.load(dsd_source_for(&dsf, 11, 80), true));
    sim.advance(Duration::from_millis(20));
    let raw0 = sim.raw_recorded.as_ref().unwrap();
    assert_eq!(raw0[..2], [0x05AA_AA00, 0x0555_5500]);

    // Trigger 500 ms delay by clamping from 999 -> 500 and reloading from PCM->DSD.
    player.set_dac_rate_switch_delay_ms(999);
    assert_eq!(player.dac_rate_switch_delay_ms(), 500);
    assert!(sim.load(
        AudioTrackSource {
            sample_rate: Some(48_000),
            ..source_for(&wav_6ch, 12, 0.1)
        },
        true
    ));
    sim.raw_recorded.as_mut().unwrap().clear();
    assert!(sim.load(dsd_source_for(&dsf, 13, 80), true));
    sim.advance(Duration::from_millis(100));
    let raw500 = sim.raw_recorded.as_ref().unwrap();
    // 100 ms @ 176.4 kHz = 17_640 stereo frames: all must still be 0x05696900 / 0xFA696900 switch silence.
    assert!(raw500.len() >= 17_640 * 2);
    assert_eq!(raw500[0..2], [0x0569_6900, 0x0569_6900]);
    assert_eq!(raw500[2..4], [0xFA69_6900, 0xFA69_6900]);
}

#[test]
fn exclusive_mqa_and_same_rate_non_mqa_pcm_transition_restores_volume_before_frame_0() {
    use super::super::engine::SimulatedHardwarePolicy;
    use rv_core::{ActiveTransportKind, BitPerfectLockReason, OutputAccessMode};

    let dir = tempfile::tempdir().unwrap();
    let mqa1_path = dir.path().join("mqa_48k_1.wav");
    let pcm_path = dir.path().join("pcm_48k_2.wav");
    let mqa2_path = dir.path().join("mqa_48k_3.wav");
    // 50 ms each @ 48 kHz stereo
    write_test_mqa_s24_wav(&mqa1_path, 48_000, 2_400);
    write_wav(&pcm_path, 48_000, 2, &[16_384_i16; 2_400 * 2]);
    write_test_mqa_s24_wav(&mqa2_path, 48_000, 2_400);

    let player = headless_player();
    player.set_volume(0.25);
    player.set_output_access_mode(OutputAccessMode::Exclusive);
    player.set_mqa_passthrough(true);
    player.set_dac_rate_switch_delay_ms(0);

    let reopens = Arc::new(AtomicU64::new(0));
    let mut sim = SimulatedOutput::new(&player);
    sim.engine.simulated_hw = Some(SimulatedHardwarePolicy {
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        busy_on_exclusive: false,
        max_sample_rate: 192_000,
        shared_sample_rate: 48_000,
        max_exclusive_channels: None,
        hardware_reopen_count: Arc::clone(&reopens),
    });
    sim.enable_raw_recording();
    sim.enable_recording();

    let make_mqa_src = |path: &Path, id: i64| AudioTrackSource {
        bit_depth: Some(24),
        sample_rate: Some(48_000),
        ..source_for(path, id, 0.05)
    };
    let make_pcm_src = |path: &Path, id: i64| AudioTrackSource {
        sample_rate: Some(48_000),
        ..source_for(path, id, 0.05)
    };

    player.set_queue(vec![queue_item(1), queue_item(2), queue_item(3)]);
    player.set_track_resolver(Some(Arc::new({
        let mqa1_path = mqa1_path.clone();
        let pcm_path = pcm_path.clone();
        let mqa2_path = mqa2_path.clone();
        move |item: &PlayerQueueItem| match item.id {
            1 => Ok(make_mqa_src(&mqa1_path, 1)),
            2 => Ok(make_pcm_src(&pcm_path, 2)),
            3 => Ok(make_mqa_src(&mqa2_path, 3)),
            id => Err(TrackResolveError::NotFound(id)),
        }
    })));

    // Track 1: MQA passthrough @ 48 kHz -> BitPerfectRaw + MqaPassthrough lock (1.0).
    assert!(sim.load(make_mqa_src(&mqa1_path, 1), true));
    let st1 = player.state();
    assert!(st1.volume_locked);
    assert_eq!(
        st1.volume_lock_reason,
        Some(BitPerfectLockReason::MqaPassthrough)
    );
    assert!((st1.volume - 1.0).abs() < 1e-6);

    // Advance naturally across Track 1 -> Track 2 (same 48 kHz non-MQA PCM).
    sim.advance(Duration::from_millis(80));
    let st2 = player.state();
    assert_eq!(st2.track_id, Some(2));
    assert!(!st2.volume_locked);
    assert_eq!(st2.volume_lock_reason, None);
    assert!(
        (st2.volume - 0.25).abs() < 1e-6,
        "expected 0.25 restored before frame 0 of same-rate non-MQA PCM, got {}",
        st2.volume
    );
    let sp2 = st2.signal_path.as_ref().unwrap();
    assert_eq!(sp2.active_transport, ActiveTransportKind::Pcm);
    assert!(!sp2.bit_perfect_integer);

    // Non-MQA PCM must produce non-silent output scaled by 0.25 (~0.125 peak, never silent or 0.5).
    let pcm_rec = sim.recorded.as_ref().unwrap();
    let max_pcm = pcm_rec.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
    assert!(
        max_pcm > 0.05 && max_pcm < 0.20,
        "expected 25% attenuated non-MQA PCM peak near 0.125, got {max_pcm}"
    );

    // Advance naturally across Track 2 -> Track 3 (same-rate MQA) -> must re-engage lock!
    sim.advance(Duration::from_millis(70));
    let st3 = player.state();
    assert_eq!(st3.track_id, Some(3));
    assert!(st3.volume_locked);
    assert_eq!(
        st3.volume_lock_reason,
        Some(BitPerfectLockReason::MqaPassthrough)
    );
    assert!((st3.volume - 1.0).abs() < 1e-6);
}

fn write_test_dsf_6ch(path: &Path, byte_frames: usize) {
    let dsd_rate = 2_822_400_u32;
    let channels = 6_u16;
    let block_size = 4096_usize;
    let sample_count = (byte_frames * 8) as u64;
    let blocks = byte_frames.div_ceil(block_size);
    let mut data = Vec::with_capacity(blocks * usize::from(channels) * block_size);
    let pattern_lsb = 0xAA_u8.reverse_bits();
    let silence_lsb = 0x69_u8.reverse_bits();
    for b in 0..blocks {
        for _c in 0..channels {
            for i in 0..block_size {
                let global_frame = b * block_size + i;
                data.push(if global_frame < byte_frames {
                    pattern_lsb
                } else {
                    silence_lsb
                });
            }
        }
    }
    let data_chunk_size = 12_u64 + data.len() as u64;
    let total_size = 28 + 52 + data_chunk_size;
    let mut dsf = Vec::with_capacity(total_size as usize);
    dsf.extend_from_slice(b"DSD ");
    dsf.extend_from_slice(&28_u64.to_le_bytes());
    dsf.extend_from_slice(&total_size.to_le_bytes());
    dsf.extend_from_slice(&0_u64.to_le_bytes());
    dsf.extend_from_slice(b"fmt ");
    dsf.extend_from_slice(&52_u64.to_le_bytes());
    dsf.extend_from_slice(&1_u32.to_le_bytes());
    dsf.extend_from_slice(&0_u32.to_le_bytes());
    dsf.extend_from_slice(&2_u32.to_le_bytes());
    dsf.extend_from_slice(&u32::from(channels).to_le_bytes());
    dsf.extend_from_slice(&dsd_rate.to_le_bytes());
    dsf.extend_from_slice(&1_u32.to_le_bytes());
    dsf.extend_from_slice(&sample_count.to_le_bytes());
    dsf.extend_from_slice(&(block_size as u32).to_le_bytes());
    dsf.extend_from_slice(&0_u32.to_le_bytes());
    dsf.extend_from_slice(b"data");
    dsf.extend_from_slice(&data_chunk_size.to_le_bytes());
    dsf.extend_from_slice(&data);
    std::fs::write(path, dsf).unwrap();
}

#[test]
fn always_stereo_downmix_6ch_dsd_falls_back_to_2ch_exclusive_pcm() {
    use super::super::engine::SimulatedHardwarePolicy;
    use rv_core::{
        ActiveTransportKind, DsdTransportMode, MultichannelOutputPolicy, OutputAccessMode,
    };

    let dir = tempfile::tempdir().unwrap();
    let dsf_6ch = dir.path().join("six_ch_dsd64.dsf");
    write_test_dsf_6ch(&dsf_6ch, 28_224);

    let player = headless_player();
    player.set_output_access_mode(OutputAccessMode::Exclusive);
    player.set_dsd_transport_mode(DsdTransportMode::DopOnly);
    player.set_multichannel_policy(MultichannelOutputPolicy::AlwaysStereoDownmix);

    let reopens = Arc::new(AtomicU64::new(0));
    let mut sim = SimulatedOutput::new(&player);
    // 2ch-only exclusive DAC rejects 6ch DoP (`UnsupportedFormat`) -> PCM fallback MUST request 2ch!
    sim.engine.simulated_hw = Some(SimulatedHardwarePolicy {
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        busy_on_exclusive: false,
        max_sample_rate: 192_000,
        shared_sample_rate: 48_000,
        max_exclusive_channels: Some(2),
        hardware_reopen_count: Arc::clone(&reopens),
    });

    assert!(sim.load(dsd_source_for(&dsf_6ch, 1, 80), true));
    let sp = player.state().signal_path.unwrap();
    assert_eq!(sp.output_access_mode, OutputAccessMode::Exclusive);
    assert_eq!(sp.active_transport, ActiveTransportKind::Pcm);
    assert_eq!(
        sim.engine
            .backend
            .as_ref()
            .and_then(|b| b.device_format)
            .map(|(ch, _)| ch.get()),
        Some(2)
    );
    assert_eq!(
        sp.channel_mix.map(|m| (m.from_channels, m.to_channels)),
        Some((6, 2))
    );
    assert!(sp.dsd_to_pcm_active.is_some());
}

fn write_sine_wav(path: &Path, sample_rate: u32, frames: usize, freq_hz: f64, amplitude: i16) {
    let mut samples = Vec::with_capacity(frames * 2);
    for idx in 0..frames {
        let phase = 2.0 * std::f64::consts::PI * freq_hz * (idx as f64) / f64::from(sample_rate);
        let sample = (phase.sin() * f64::from(amplitude)).round() as i16;
        samples.push(sample);
        samples.push(sample);
    }
    write_wav(path, sample_rate, 2, &samples);
}

#[test]
fn exclusive_mode_active_dsp_overrides_mqa_passthrough_and_dsd_dop_while_exclusive_bit_perfect_suspends_dsp()
 {
    use super::super::engine::SimulatedHardwarePolicy;
    use rv_core::{
        ActiveTransportKind, BitPerfectLockReason, DsdTransportMode, DspChainNode,
        DspProcessorConfig, DspWorkspaceSettings, EqCurvePreset, OutputAccessMode,
        ParametricEqConfig, PeqBandConfig, PeqChannelTarget, PeqFilterKind, ResamplerAlgorithm,
        ResamplerDspConfig, ResamplerRateTarget,
    };

    let dir = tempfile::tempdir().unwrap();
    let mqa_path = dir.path().join("mqa_44k1.wav");
    let dsf_path = dir.path().join("dsd64.dsf");
    write_test_mqa_s24_wav(&mqa_path, 44_100, 4_410);
    write_test_dsf_stereo(&dsf_path, 28_224, 0xAA, 0x55);

    let player = headless_player();
    player.set_output_access_mode(OutputAccessMode::Exclusive);
    player.set_mqa_passthrough(true);
    player.set_dsd_transport_mode(DsdTransportMode::DopOnly);
    player.set_dac_rate_switch_delay_ms(0);

    let dsp_ws = DspWorkspaceSettings {
        enabled: true,
        nodes: vec![
            DspChainNode {
                id: "peq-1".to_owned(),
                enabled: true,
                processor: DspProcessorConfig::ParametricEq(ParametricEqConfig {
                    curve: EqCurvePreset::Custom,
                    auto_preamp: false,
                    preamp_db: 0.0,
                    bands: vec![PeqBandConfig {
                        enabled: true,
                        kind: PeqFilterKind::Peaking,
                        freq_hz: 1_000.0,
                        gain_db: 3.0,
                        q: 1.414,
                        channel: PeqChannelTarget::StereoLinked,
                    }],
                }),
            },
            DspChainNode {
                id: "resamp-2x".to_owned(),
                enabled: true,
                processor: DspProcessorConfig::Resampler(ResamplerDspConfig {
                    algorithm: ResamplerAlgorithm::Sinc256Hq,
                    target: ResamplerRateTarget::Integer2x,
                    phase: rv_core::ResamplerPhaseMode::LinearPhase,
                }),
            },
        ],
        ..DspWorkspaceSettings::default()
    };
    player.set_dsp_workspace(dsp_ws.clone());

    let reopens = Arc::new(AtomicU64::new(0));
    let mut sim = SimulatedOutput::new(&player);
    sim.engine.simulated_hw = Some(SimulatedHardwarePolicy {
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        busy_on_exclusive: false,
        max_sample_rate: 192_000,
        shared_sample_rate: 48_000,
        max_exclusive_channels: None,
        hardware_reopen_count: Arc::clone(&reopens),
    });

    let mqa_src = AudioTrackSource {
        bit_depth: Some(24),
        sample_rate: Some(44_100),
        ..source_for(&mqa_path, 1, 0.1)
    };
    assert!(sim.load(mqa_src.clone(), true));
    assert!(!sim.engine.is_active_voice_raw());
    let sp_mqa = player.state().signal_path.unwrap();
    assert_eq!(sp_mqa.active_transport, ActiveTransportKind::Pcm);
    assert_eq!(sp_mqa.bit_perfect_lock_reason, None);
    assert!(!sp_mqa.dsp_suppressed_by_bit_perfect);
    assert_eq!(sp_mqa.upsample_factor, Some(2));
    assert_eq!(sp_mqa.eq_active_bands, 1);
    assert_eq!(sp_mqa.internal_precision, "Enhanced 64-bit Float");
    assert!(!sp_mqa.bit_perfect_integer);
    assert!(!sp_mqa.build_signal_chain(&dsp_ws).stages.is_empty());
    assert_eq!(
        sim.engine
            .backend
            .as_ref()
            .and_then(|b| b.device_format)
            .map(|(_, sr)| sr.get()),
        Some(88_200)
    );

    // DSD64 in Exclusive with active DSP uses DsdFirDecimator -> 64-bit float PCM instead of DoP.
    assert!(sim.load(dsd_source_for(&dsf_path, 2, 80), true));
    assert!(!sim.engine.is_active_voice_raw());
    let sp_dsd = player.state().signal_path.unwrap();
    assert_eq!(sp_dsd.active_transport, ActiveTransportKind::Pcm);
    assert_eq!(sp_dsd.bit_perfect_lock_reason, None);
    assert!(sp_dsd.dsd_to_pcm_active.is_some());
    assert!(!sp_dsd.dsp_suppressed_by_bit_perfect);
    assert_eq!(sp_dsd.internal_precision, "Enhanced 64-bit Float");

    // Switching to ExclusiveBitPerfect restores DoP bit-perfect lock and flags suppression.
    player.set_output_access_mode(OutputAccessMode::ExclusiveBitPerfect);
    sim.engine.rebuild_for_output_policy();
    sim.advance(Duration::from_millis(20));
    assert!(sim.engine.is_active_voice_raw());
    let sp_bp_dsd = player.state().signal_path.unwrap();
    assert_eq!(sp_bp_dsd.active_transport, ActiveTransportKind::Dop);
    assert_eq!(
        sp_bp_dsd.bit_perfect_lock_reason,
        Some(BitPerfectLockReason::DsdDop)
    );
    assert!(sp_bp_dsd.dsp_suppressed_by_bit_perfect);
    assert!(sp_bp_dsd.bit_perfect_integer);
    assert_eq!(sp_bp_dsd.eq_active_bands, 0);

    // MQA in ExclusiveBitPerfect also keeps MqaPassthrough bit-perfect lock and flags suppression.
    assert!(sim.load(mqa_src, true));
    assert!(sim.engine.is_active_voice_raw());
    let sp_bp_mqa = player.state().signal_path.unwrap();
    assert_eq!(
        sp_bp_mqa.bit_perfect_lock_reason,
        Some(BitPerfectLockReason::MqaPassthrough)
    );
    assert!(sp_bp_mqa.dsp_suppressed_by_bit_perfect);
    assert!(sp_bp_mqa.bit_perfect_integer);
}

#[test]
fn dsp_chain_toggle_crossfades_peq_in_callback_without_ring_flush_and_swaps_ring_cleanly_when_convolver_ir_differs()
 {
    use super::super::engine::SimulatedHardwarePolicy;
    use rv_core::{
        ConvolverConfig, DspChainNode, DspProcessorConfig, DspWorkspaceSettings, EqCurvePreset,
        OutputAccessMode, ParametricEqConfig, PeqBandConfig, PeqChannelTarget, PeqFilterKind,
    };

    let dir = tempfile::tempdir().unwrap();
    let track_path = dir.path().join("tone_48k.wav");
    let ir_a_path = dir.path().join("ir_a.wav");
    let ir_b_path = dir.path().join("ir_b.wav");
    write_sine_wav(&track_path, 48_000, 48_000, 1_000.0, 10_000);

    let mut ir_a = vec![0_i16; 256 * 2];
    ir_a[0] = 16_384;
    ir_a[1] = 16_384;
    write_wav(&ir_a_path, 48_000, 2, &ir_a);

    let mut ir_b = vec![0_i16; 256 * 2];
    ir_b[0] = 8_192;
    ir_b[1] = 8_192;
    write_wav(&ir_b_path, 48_000, 2, &ir_b);

    let player = headless_player();
    player.set_output_access_mode(OutputAccessMode::Exclusive);
    player.set_dac_rate_switch_delay_ms(0);

    let make_peq_node = |gain_db: f64| DspChainNode {
        id: "peq".to_owned(),
        enabled: true,
        processor: DspProcessorConfig::ParametricEq(ParametricEqConfig {
            curve: EqCurvePreset::Custom,
            auto_preamp: false,
            preamp_db: 0.0,
            bands: vec![PeqBandConfig {
                enabled: true,
                kind: PeqFilterKind::Peaking,
                freq_hz: 1_000.0,
                gain_db,
                q: 1.414,
                channel: PeqChannelTarget::StereoLinked,
            }],
        }),
    };

    let mut ws = DspWorkspaceSettings {
        enabled: true,
        nodes: vec![make_peq_node(6.0)],
        ..DspWorkspaceSettings::default()
    };
    player.set_dsp_workspace(ws.clone());

    let reopens = Arc::new(AtomicU64::new(0));
    let mut sim = SimulatedOutput::new(&player);
    sim.engine.simulated_hw = Some(SimulatedHardwarePolicy {
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        busy_on_exclusive: false,
        max_sample_rate: 192_000,
        shared_sample_rate: 48_000,
        max_exclusive_channels: None,
        hardware_reopen_count: Arc::clone(&reopens),
    });

    assert!(sim.load(source_for(&track_path, 100, 1.0), true));
    sim.advance(Duration::from_millis(30));

    let initial_reopens = reopens.load(Ordering::Acquire);
    let initial_swap_seq = sim
        .engine
        .backend
        .as_ref()
        .and_then(|b| b.source.as_ref())
        .unwrap()
        .swap_generation();

    // 1. Update PEQ gain (+6 -> -6 dB): callback crossfade, zero ring flush, zero DAC reopen.
    ws.nodes = vec![make_peq_node(-6.0)];
    player.set_dsp_workspace(ws.clone());
    sim.advance(Duration::from_millis(20));
    assert_eq!(reopens.load(Ordering::Acquire), initial_reopens);
    let swap_after_b = sim
        .engine
        .backend
        .as_ref()
        .and_then(|b| b.source.as_ref())
        .unwrap()
        .swap_generation();
    assert_eq!(swap_after_b, initial_swap_seq);

    // 2. Toggle master `enabled = false` (Bypass): still zero ring flush, zero DAC reopen.
    ws.enabled = false;
    player.set_dsp_workspace(ws.clone());
    sim.advance(Duration::from_millis(20));
    assert_eq!(reopens.load(Ordering::Acquire), initial_reopens);
    let swap_after_bypass = sim
        .engine
        .backend
        .as_ref()
        .and_then(|b| b.source.as_ref())
        .unwrap()
        .swap_generation();
    assert_eq!(swap_after_bypass, initial_swap_seq);
    assert_eq!(
        player.state().signal_path.as_ref().unwrap().eq_active_bands,
        0
    );

    // 3. Configure differing convolver IRs: toggling swaps ring in-place without reopening DAC.
    ws.enabled = true;
    ws.nodes = vec![
        make_peq_node(6.0),
        DspChainNode {
            id: "conv".to_owned(),
            enabled: true,
            processor: DspProcessorConfig::FirConvolver(ConvolverConfig {
                enabled: true,
                ir_path: Some(ir_a_path.to_string_lossy().into_owned()),
                mix_percent: 100,
                auto_normalize: true,
                gain_trim_db: 0.0,
            }),
        },
    ];
    player.set_dsp_workspace(ws.clone());
    sim.advance(Duration::from_millis(20));
    assert_eq!(reopens.load(Ordering::Acquire), initial_reopens);
    let swap_after_ir_a = sim
        .engine
        .backend
        .as_ref()
        .and_then(|b| b.source.as_ref())
        .unwrap()
        .swap_generation();
    assert!(swap_after_ir_a > initial_swap_seq);
    assert_eq!(
        player
            .state()
            .signal_path
            .as_ref()
            .unwrap()
            .convolver_ir_name
            .as_deref(),
        Some("ir_a.wav")
    );

    ws.nodes[1].processor = DspProcessorConfig::FirConvolver(ConvolverConfig {
        enabled: true,
        ir_path: Some(ir_b_path.to_string_lossy().into_owned()),
        mix_percent: 100,
        auto_normalize: true,
        gain_trim_db: 0.0,
    });
    player.set_dsp_workspace(ws);
    sim.advance(Duration::from_millis(20));
    assert_eq!(reopens.load(Ordering::Acquire), initial_reopens);
    let swap_after_ir_b = sim
        .engine
        .backend
        .as_ref()
        .and_then(|b| b.source.as_ref())
        .unwrap()
        .swap_generation();
    assert!(swap_after_ir_b > swap_after_ir_a);
    assert_eq!(
        player
            .state()
            .signal_path
            .as_ref()
            .unwrap()
            .convolver_ir_name
            .as_deref(),
        Some("ir_b.wav")
    );
}

#[test]
fn convolver_auto_resamples_96khz_ir_for_44k1_track_and_tap_pre_dsp_vs_post_dsp_reflects_peq_gain()
{
    use super::super::engine::SimulatedHardwarePolicy;
    use crate::tap::{AudioTapSnapshot, TapPoint};
    use rv_core::{
        ConvolverConfig, DspChainNode, DspProcessorConfig, DspWorkspaceSettings, EqCurvePreset,
        OutputAccessMode, ParametricEqConfig, PeqBandConfig, PeqChannelTarget, PeqFilterKind,
    };

    let dir = tempfile::tempdir().unwrap();
    let track_path = dir.path().join("track_44k1.wav");
    let ir_96k_path = dir.path().join("ir_96k.wav");
    write_sine_wav(&track_path, 44_100, 44_100 / 2, 1_000.0, 6_000);

    let mut ir_samples = vec![0_i16; 512 * 2];
    ir_samples[0] = 24_576;
    ir_samples[1] = 24_576;
    write_wav(&ir_96k_path, 96_000, 2, &ir_samples);

    let player = headless_player();
    player.set_output_access_mode(OutputAccessMode::Exclusive);
    player.set_dac_rate_switch_delay_ms(0);
    let tap = player.audio_tap();
    let _lease = tap.subscribe();

    let ws = DspWorkspaceSettings {
        enabled: true,
        nodes: vec![
            DspChainNode {
                id: "conv".to_owned(),
                enabled: true,
                processor: DspProcessorConfig::FirConvolver(ConvolverConfig {
                    enabled: true,
                    ir_path: Some(ir_96k_path.to_string_lossy().into_owned()),
                    mix_percent: 100,
                    auto_normalize: true,
                    gain_trim_db: 0.0,
                }),
            },
            DspChainNode {
                id: "peq".to_owned(),
                enabled: true,
                processor: DspProcessorConfig::ParametricEq(ParametricEqConfig {
                    curve: EqCurvePreset::Custom,
                    auto_preamp: false,
                    preamp_db: 0.0,
                    bands: vec![PeqBandConfig {
                        enabled: true,
                        kind: PeqFilterKind::Peaking,
                        freq_hz: 1_000.0,
                        gain_db: 6.0,
                        q: 1.414,
                        channel: PeqChannelTarget::StereoLinked,
                    }],
                }),
            },
        ],
        ..DspWorkspaceSettings::default()
    };
    player.set_dsp_workspace(ws);

    let reopens = Arc::new(AtomicU64::new(0));
    let mut sim = SimulatedOutput::new(&player);
    sim.engine.simulated_hw = Some(SimulatedHardwarePolicy {
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        busy_on_exclusive: false,
        max_sample_rate: 192_000,
        shared_sample_rate: 48_000,
        max_exclusive_channels: None,
        hardware_reopen_count: Arc::clone(&reopens),
    });

    assert!(sim.load(
        AudioTrackSource {
            sample_rate: Some(44_100),
            ..source_for(&track_path, 200, 0.5)
        },
        true
    ));
    sim.advance(Duration::from_millis(80));

    let sp = player.state().signal_path.unwrap();
    assert_eq!(sp.convolver_ir_name.as_deref(), Some("ir_96k.wav"));
    assert_eq!(sp.eq_active_bands, 1);

    let mut pre_snap = AudioTapSnapshot::default();
    let mut post_snap = AudioTapSnapshot::default();
    tap.read_snapshot(TapPoint::PreDsp, 2048, &mut pre_snap);
    tap.read_snapshot(TapPoint::PreFader, 2048, &mut post_snap);
    assert!(
        pre_snap.samples.len() >= 512 && post_snap.samples.len() >= 512,
        "expected tap samples, got pre={} post={}",
        pre_snap.samples.len(),
        post_snap.samples.len()
    );
    let rms = |slice: &[f32]| -> f64 {
        let sum_sq: f64 = slice.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
        (sum_sq / slice.len() as f64).sqrt()
    };
    let tail_pre = &pre_snap.samples[pre_snap.samples.len() - 512..];
    let tail_post = &post_snap.samples[post_snap.samples.len() - 512..];
    let pre_rms = rms(tail_pre);
    let post_rms = rms(tail_post);
    assert!(pre_rms > 0.01, "expected non-silent pre-dsp tap");
    assert!(
        post_rms > pre_rms * 1.5,
        "expected +6 dB PEQ boost in Post-DSP vs PreDsp tap (pre={pre_rms}, post={post_rms})"
    );
}

#[test]
fn positive_peq_boost_without_preamp_triggers_clipping_detected_and_reset_clears_it() {
    use rv_core::{
        DspChainNode, DspProcessorConfig, DspWorkspaceSettings, EqCurvePreset, ParametricEqConfig,
        PeqBandConfig, PeqChannelTarget, PeqFilterKind,
    };

    let dir = tempfile::tempdir().unwrap();
    let track_path = dir.path().join("loud_48k.wav");
    write_sine_wav(&track_path, 48_000, 48_000 / 2, 1_000.0, 24_000);

    let player = headless_player();
    let mut ws = DspWorkspaceSettings {
        enabled: true,
        nodes: vec![DspChainNode {
            id: "peq".to_owned(),
            enabled: true,
            processor: DspProcessorConfig::ParametricEq(ParametricEqConfig {
                curve: EqCurvePreset::Custom,
                auto_preamp: false,
                preamp_db: 0.0,
                bands: vec![PeqBandConfig {
                    enabled: true,
                    kind: PeqFilterKind::Peaking,
                    freq_hz: 1_000.0,
                    gain_db: 12.0,
                    q: 1.414,
                    channel: PeqChannelTarget::StereoLinked,
                }],
            }),
        }],
        ..DspWorkspaceSettings::default()
    };
    player.set_dsp_workspace(ws.clone());

    let mut sim = SimulatedOutput::new(&player);
    assert!(sim.load(source_for(&track_path, 300, 0.5), true));
    sim.advance(Duration::from_millis(60));
    assert!(
        player.state().signal_path.unwrap().clipping_detected,
        "expected +12 dB PEQ boost on -2.7 dBFS sine to latch clipping_detected"
    );

    ws.enabled = false;
    player.set_dsp_workspace(ws);
    sim.advance(Duration::from_millis(20));
    player.reset_dsp_clipping_indicator();
    sim.advance(Duration::from_millis(20));
    assert!(
        !player.state().signal_path.unwrap().clipping_detected,
        "expected reset_dsp_clipping_indicator to clear clipping_detected"
    );
}

#[test]
fn exclusive_dsp_enabled_to_bypass_restores_dop_and_mqa_passthrough() {
    use super::super::engine::SimulatedHardwarePolicy;
    use rv_core::{
        ActiveTransportKind, BitPerfectLockReason, DsdTransportMode, DspChainNode,
        DspProcessorConfig, DspWorkspaceSettings, EqCurvePreset, OutputAccessMode,
        ParametricEqConfig, PeqBandConfig, PeqChannelTarget, PeqFilterKind,
    };

    let dir = tempfile::tempdir().unwrap();
    let dsf_path = dir.path().join("dsd64.dsf");
    let mqa_path = dir.path().join("mqa_44k1.wav");
    write_test_dsf_stereo(&dsf_path, 28_224, 0xAA, 0x55);
    write_test_mqa_s24_wav(&mqa_path, 44_100, 4_410);

    let player = headless_player();
    player.set_output_access_mode(OutputAccessMode::Exclusive);
    player.set_mqa_passthrough(true);
    player.set_dsd_transport_mode(DsdTransportMode::DopOnly);
    player.set_dac_rate_switch_delay_ms(0);

    let active_ws = DspWorkspaceSettings {
        enabled: true,
        nodes: vec![DspChainNode {
            id: "peq".to_owned(),
            enabled: true,
            processor: DspProcessorConfig::ParametricEq(ParametricEqConfig {
                curve: EqCurvePreset::Custom,
                auto_preamp: false,
                preamp_db: 0.0,
                bands: vec![PeqBandConfig {
                    enabled: true,
                    kind: PeqFilterKind::Peaking,
                    freq_hz: 1_000.0,
                    gain_db: 3.0,
                    q: 1.414,
                    channel: PeqChannelTarget::StereoLinked,
                }],
            }),
        }],
        ..DspWorkspaceSettings::default()
    };

    let reopens = Arc::new(AtomicU64::new(0));
    let mut sim = SimulatedOutput::new(&player);
    sim.engine.simulated_hw = Some(SimulatedHardwarePolicy {
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        busy_on_exclusive: false,
        max_sample_rate: 192_000,
        shared_sample_rate: 48_000,
        max_exclusive_channels: None,
        hardware_reopen_count: Arc::clone(&reopens),
    });

    // 1. DSD64: Exclusive active DSP -> Bypass must restore DoP bit-perfect lock.
    player.set_dsp_workspace(active_ws.clone());
    assert!(sim.load(dsd_source_for(&dsf_path, 1, 80), true));
    assert!(!sim.engine.is_active_voice_raw());

    let mut bypass_ws = active_ws.clone();
    bypass_ws.enabled = false;
    player.set_dsp_workspace(bypass_ws.clone());
    sim.advance(Duration::from_millis(20));
    let sp_dsd = player.state().signal_path.unwrap();
    assert!(
        sim.engine.is_active_voice_raw()
            && sp_dsd.active_transport == ActiveTransportKind::Dop
            && sp_dsd.bit_perfect_lock_reason == Some(BitPerfectLockReason::DsdDop),
        "Active DSP -> Bypass in Exclusive left DSD64 in {:?} (lock={:?})",
        sp_dsd.active_transport,
        sp_dsd.bit_perfect_lock_reason
    );

    // 2. MQA: Exclusive active DSP -> Bypass must restore MqaPassthrough bit-perfect lock.
    player.set_dsp_workspace(active_ws);
    let mqa_src = AudioTrackSource {
        bit_depth: Some(24),
        sample_rate: Some(44_100),
        ..source_for(&mqa_path, 2, 0.1)
    };
    assert!(sim.load(mqa_src, true));
    assert!(!sim.engine.is_active_voice_raw());

    player.set_dsp_workspace(bypass_ws);
    sim.advance(Duration::from_millis(20));
    let sp_mqa = player.state().signal_path.unwrap();
    assert!(
        sim.engine.is_active_voice_raw()
            && sp_mqa.bit_perfect_lock_reason == Some(BitPerfectLockReason::MqaPassthrough),
        "Active DSP -> Bypass in Exclusive left MQA in {:?} (lock={:?})",
        sp_mqa.active_transport,
        sp_mqa.bit_perfect_lock_reason
    );
}

#[test]
fn temporary_playback_speed_override_suspends_exclusive_bit_perfect_into_wsola_and_restores_at_1x()
{
    use super::super::engine::SimulatedHardwarePolicy;
    use rv_core::{ActiveTransportKind, BitPerfectLockReason, DsdTransportMode, OutputAccessMode};

    let dir = tempfile::tempdir().unwrap();
    let dsf_path = dir.path().join("dsd64.dsf");
    let wav_path = dir.path().join("track_48k.wav");
    write_test_dsf_stereo(&dsf_path, 28_224, 0xAA, 0x55);
    write_sine_wav(&wav_path, 48_000, 48_000 * 2, 440.0, 12_000);

    let player = headless_player();
    player.set_output_access_mode(OutputAccessMode::ExclusiveBitPerfect);
    player.set_dsd_transport_mode(DsdTransportMode::DopOnly);
    player.set_dac_rate_switch_delay_ms(0);

    let reopens = Arc::new(AtomicU64::new(0));
    let mut sim = SimulatedOutput::new(&player);
    sim.engine.simulated_hw = Some(SimulatedHardwarePolicy {
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        busy_on_exclusive: false,
        max_sample_rate: 192_000,
        shared_sample_rate: 48_000,
        max_exclusive_channels: None,
        hardware_reopen_count: Arc::clone(&reopens),
    });

    // 1. In ExclusiveBitPerfect at 1.0x, DSD64 plays as raw DoP.
    assert!(sim.load(dsd_source_for(&dsf_path, 1, 200), true));
    assert!(sim.engine.is_active_voice_raw());
    assert_eq!(
        player.state().signal_path.unwrap().active_transport,
        ActiveTransportKind::Dop
    );

    // 2. Setting speed to 0.75x temporarily overrides ExclusiveBitPerfect into 64-bit PCM WSOLA!
    player
        .shared
        .playback_speed_bits
        .store(0.75_f64.to_bits(), Ordering::Release);
    let (tx, _rx) = std::sync::mpsc::channel();
    sim.wake(Some(Cmd::UpdatePlaybackSpeed { reply: tx }));
    assert!(!sim.engine.is_active_voice_raw());
    let sp_slow = player.state().signal_path.unwrap();
    assert_eq!(sp_slow.active_transport, ActiveTransportKind::Pcm);
    assert!(!sp_slow.bit_perfect_integer);
    assert_eq!(sp_slow.internal_precision, "Enhanced 64-bit Float");

    // 3. Restoring speed to 1.0x restores raw DoP bit-perfect lock!
    player
        .shared
        .playback_speed_bits
        .store(1.0_f64.to_bits(), Ordering::Release);
    let (tx2, _rx2) = std::sync::mpsc::channel();
    sim.wake(Some(Cmd::UpdatePlaybackSpeed { reply: tx2 }));
    assert!(sim.engine.is_active_voice_raw());
    let sp_restored = player.state().signal_path.unwrap();
    assert_eq!(sp_restored.active_transport, ActiveTransportKind::Dop);
    assert_eq!(
        sp_restored.bit_perfect_lock_reason,
        Some(BitPerfectLockReason::DsdDop)
    );

    // 4. Verify playhead time scaling at 0.75x on a 2.0s PCM WAV: 400ms of wall-clock output
    // advances track `current_time` by ~0.30s (`400ms * 0.75`).
    // Mutate shared policy directly instead of calling `player.set_output_access_mode`, which
    // would send `Cmd::UpdateOutputPolicy` to the live background output thread and start a
    // competing real-time headless drain on the previously loaded DSD track.
    *super::super::lock_mutex(&player.shared.output_access_mode) = OutputAccessMode::Shared;
    player
        .shared
        .playback_speed_bits
        .store(0.75_f64.to_bits(), Ordering::Release);
    assert!(sim.load(source_for(&wav_path, 2, 2.0), true));
    sim.advance(Duration::from_millis(400));
    let pos = player.state().current_time;
    assert!(
        (pos - 0.30).abs() < 0.04,
        "expected 0.75x WSOLA playhead ~0.30s after 400ms output, got {pos}"
    );
}

#[test]
fn scheme_a_hardware_policies_exclusive_release_max_rate_dsd_gain_and_volume_modes() {
    use super::super::engine::SimulatedHardwarePolicy;
    use rv_core::{
        BitPerfectLockReason, DsdToPcmGainDb, DsdTransportMode, ExclusiveReleasePolicy,
        MaxHardwareSampleRate, OutputAccessMode, VolumeControlMode,
    };

    let dir = tempfile::tempdir().unwrap();
    let wav_192k = dir.path().join("hi_192k.wav");
    let dsf_path = dir.path().join("dsd64.dsf");
    write_sine_wav(&wav_192k, 192_000, 19_200, 1_000.0, 10_000);
    write_test_dsf_stereo(&dsf_path, 28_224, 0xAA, 0x55);

    let player = headless_player();
    player.set_output_access_mode(OutputAccessMode::Exclusive);
    player.set_dac_rate_switch_delay_ms(0);
    *super::super::lock_mutex(&player.shared.max_hardware_sample_rate) =
        MaxHardwareSampleRate::Hz96000;
    *super::super::lock_mutex(&player.shared.dsd_to_pcm_gain) = DsdToPcmGainDb::ZeroDb;
    *super::super::lock_mutex(&player.shared.exclusive_release_policy) =
        ExclusiveReleasePolicy::KeepHeld;

    let reopens = Arc::new(AtomicU64::new(0));
    let mut sim = SimulatedOutput::new(&player);
    sim.engine.simulated_hw = Some(SimulatedHardwarePolicy {
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        busy_on_exclusive: false,
        max_sample_rate: 384_000,
        shared_sample_rate: 48_000,
        max_exclusive_channels: None,
        hardware_reopen_count: Arc::clone(&reopens),
    });

    // 1. 192 kHz source capped to 96 kHz by `MaxHardwareSampleRate::Hz96000`.
    assert!(sim.load(
        AudioTrackSource {
            sample_rate: Some(192_000),
            bit_depth: Some(16),
            ..source_for(&wav_192k, 1, 0.1)
        },
        true
    ));
    assert_eq!(
        sim.engine
            .backend
            .as_ref()
            .and_then(|b| b.device_format)
            .map(|(_, sr)| sr.get()),
        Some(96_000)
    );

    // 2. `ExclusiveReleasePolicy::KeepHeld` keeps stream unsuspended even after 30s paused!
    let (tx_p, _) = std::sync::mpsc::channel();
    sim.wake(Some(Cmd::Pause { reply: tx_p }));
    sim.advance(Duration::from_secs(30));
    assert!(!player.is_stream_suspended());

    // Switching to `ExclusiveReleasePolicy::Immediate` suspends immediately while paused.
    *super::super::lock_mutex(&player.shared.exclusive_release_policy) =
        ExclusiveReleasePolicy::Immediate;
    sim.wake(Some(Cmd::UpdatePauseGrace));
    assert!(player.is_stream_suspended());

    // 3. `DsdToPcmGainDb::ZeroDb` propagates `0 dB` into `SignalPathDsdToPcm.gain_db`.
    *super::super::lock_mutex(&player.shared.dsd_transport_mode) = DsdTransportMode::PcmConvert;
    assert!(sim.load(dsd_source_for(&dsf_path, 2, 100), true));
    assert_eq!(
        player
            .state()
            .signal_path
            .unwrap()
            .dsd_to_pcm_active
            .unwrap()
            .gain_db,
        0
    );

    // 4. `VolumeControlMode::HardwareDevice` locks with `HardwareVolumeUnsupported` when DAC lacks
    // hardware volume, and unlocks when DAC supports hardware volume!
    *super::super::lock_mutex(&player.shared.volume_control_mode) =
        VolumeControlMode::HardwareDevice;
    let (tx_v, _) = std::sync::mpsc::channel();
    sim.wake(Some(Cmd::UpdateVolumeControlMode { reply: tx_v }));
    assert!(player.state().volume_locked);
    assert_eq!(
        player.state().volume_lock_reason,
        Some(BitPerfectLockReason::HardwareVolumeUnsupported)
    );

    sim.engine.simulated_hw_volume = true;
    let (tx_v2, _) = std::sync::mpsc::channel();
    sim.wake(Some(Cmd::UpdateVolumeControlMode { reply: tx_v2 }));
    assert!(!player.state().volume_locked);

    *super::super::lock_mutex(&player.shared.volume_control_mode) =
        VolumeControlMode::FixedZeroDbfs;
    let (tx_v3, _) = std::sync::mpsc::channel();
    sim.wake(Some(Cmd::UpdateVolumeControlMode { reply: tx_v3 }));
    assert!(player.state().volume_locked);
    assert_eq!(
        player.state().volume_lock_reason,
        Some(BitPerfectLockReason::FixedZeroDbfs)
    );
}

#[test]
fn seamless_crossfade_keep_album_gapless_automix_and_trim_edge_silence() {
    use rv_core::{AutomixStyle, SeamlessMode, SeamlessPlaybackSettings};

    let dir = tempfile::tempdir().unwrap();
    let wav_a = dir.path().join("cross_a.wav");
    let wav_b = dir.path().join("cross_b.wav");
    // 0.60 s constant DC tracks (+0.5 and -0.5) so crossfade vs exact gapless splice is unmistakable.
    write_wav(&wav_a, 48_000, 2, &[16_384, 16_384].repeat(28_800));
    write_wav(&wav_b, 48_000, 2, &[-16_384, -16_384].repeat(28_800));

    // 1. Cross-album `SeamlessMode::Crossfade` blends overlapping frames smoothly between +0.5 and -0.5.
    {
        let player = headless_player();
        player.set_seamless_playback(SeamlessPlaybackSettings {
            mode: SeamlessMode::Crossfade {
                duration_secs: 0.20,
                keep_album_gapless: true,
            },
            trim_edge_silence: false,
        });
        player.set_mode(PlaybackMode::Sequential);
        player.set_queue(vec![queue_item(1), queue_item(2)]);
        player.set_track_resolver(Some(Arc::new({
            let wav_a = wav_a.clone();
            let wav_b = wav_b.clone();
            move |item: &PlayerQueueItem| match item.id {
                1 => Ok(AudioTrackSource {
                    album: Some("Album One".to_owned()),
                    ..source_for(&wav_a, 1, 0.60)
                }),
                2 => Ok(AudioTrackSource {
                    album: Some("Album Two".to_owned()),
                    ..source_for(&wav_b, 2, 0.60)
                }),
                id => Err(TrackResolveError::NotFound(id)),
            }
        })));

        let mut sim = SimulatedOutput::new(&player);
        sim.enable_recording();
        assert!(sim.load(
            AudioTrackSource {
                album: Some("Album One".to_owned()),
                ..source_for(&wav_a, 1, 0.60)
            },
            true
        ));
        sim.advance(Duration::from_millis(900));
        assert_eq!(player.state().track_id, Some(2));
        let rec = sim.recorded.as_ref().unwrap();
        let intermediate_count = rec
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|f| f[0] > -0.45 && f[0] < 0.45)
            .count();
        assert!(
            intermediate_count > 1_000,
            "expected cross-album crossfade blend region (>1000 frames), got {intermediate_count}"
        );
    }

    // 2. Same-album with `keep_album_gapless: true` splices gaplessly with ZERO blended frames!
    {
        let player = headless_player();
        player.set_seamless_playback(SeamlessPlaybackSettings {
            mode: SeamlessMode::Crossfade {
                duration_secs: 0.20,
                keep_album_gapless: true,
            },
            trim_edge_silence: false,
        });
        player.set_mode(PlaybackMode::Sequential);
        player.set_queue(vec![queue_item(1), queue_item(2)]);
        player.set_track_resolver(Some(Arc::new({
            let wav_a = wav_a.clone();
            let wav_b = wav_b.clone();
            move |item: &PlayerQueueItem| match item.id {
                1 => Ok(AudioTrackSource {
                    album: Some("Dark Side".to_owned()),
                    ..source_for(&wav_a, 1, 0.60)
                }),
                2 => Ok(AudioTrackSource {
                    album: Some("Dark Side".to_owned()),
                    ..source_for(&wav_b, 2, 0.60)
                }),
                id => Err(TrackResolveError::NotFound(id)),
            }
        })));

        let mut sim = SimulatedOutput::new(&player);
        sim.enable_recording();
        assert!(sim.load(
            AudioTrackSource {
                album: Some("Dark Side".to_owned()),
                ..source_for(&wav_a, 1, 0.60)
            },
            true
        ));
        sim.advance(Duration::from_millis(900));
        assert_eq!(player.state().track_id, Some(2));
        let rec = sim.recorded.as_ref().unwrap();
        let intermediate_count = rec
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|f| f[0] > -0.45 && f[0] < 0.45)
            .count();
        assert_eq!(
            intermediate_count, 0,
            "same-album keep_album_gapless must splice cleanly with 0 blended frames"
        );
    }

    // 3. `SeamlessMode::Automix` + `trim_edge_silence: true` strips leading/trailing digital silence
    // and overlaps tracks smoothly.
    {
        let wav_padded = dir.path().join("padded.wav");
        let mut padded = vec![0_i16; 9_600 * 2]; // 200 ms leading digital silence
        padded.extend([16_384_i16, 16_384].repeat(24_000)); // 500 ms signal
        padded.extend(vec![0_i16; 9_600 * 2]); // 200 ms trailing digital silence
        write_wav(&wav_padded, 48_000, 2, &padded);

        let player = headless_player();
        player.set_seamless_playback(SeamlessPlaybackSettings {
            mode: SeamlessMode::Automix {
                style: AutomixStyle::FilterSweep,
            },
            trim_edge_silence: true,
        });
        player.set_mode(PlaybackMode::Sequential);
        player.set_queue(vec![queue_item(1), queue_item(2)]);
        player.set_track_resolver(Some(Arc::new({
            let wav_padded = wav_padded.clone();
            let wav_b = wav_b.clone();
            move |item: &PlayerQueueItem| match item.id {
                1 => Ok(source_for(&wav_padded, 1, 0.90)),
                2 => Ok(source_for(&wav_b, 2, 0.60)),
                id => Err(TrackResolveError::NotFound(id)),
            }
        })));

        let mut sim = SimulatedOutput::new(&player);
        sim.enable_recording();
        assert!(sim.load(source_for(&wav_padded, 1, 0.90), true));
        sim.advance(Duration::from_millis(800));
        let rec = sim.recorded.as_ref().unwrap();
        // Because the 200 ms leading silence was trimmed, non-zero audio starts immediately in frame 0!
        assert!(
            rec[0].abs() > 0.2,
            "expected trim_edge_silence to strip 200ms leading silence, got first sample {}",
            rec[0]
        );
        assert_eq!(player.state().track_id, Some(2));
    }
}
