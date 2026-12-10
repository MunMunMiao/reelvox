use std::time::Duration;

use rv_core::{
    BackendEvent, LibraryChangeReason, LibraryQuery, PlaybackMode, SettingsKey, SettingsPatch,
};
use serde_json::json;

use crate::{AppService, PlayerStatus};

use super::support::{open_app, write_wav};

async fn seed_playable_wavs(app: &AppService, dir: &std::path::Path, count: usize) -> Vec<i64> {
    let paths: Vec<_> = (0..count)
        .map(|idx| {
            let path = dir.join(format!("playback_{idx}.wav"));
            write_wav(&path, 2_000);
            path
        })
        .collect();
    let worklist = app.db().default_worklist_id();
    app.dispatch(
        "worklists.addPaths",
        json!({"worklistId": worklist, "paths": paths}),
    )
    .await
    .unwrap();
    let mut rows = app
        .repo()
        .query_tracks(&LibraryQuery {
            worklist_id: Some(worklist),
            ..LibraryQuery::default()
        })
        .unwrap()
        .rows;
    rows.sort_by(|a, b| a.path.cmp(&b.path));
    for (idx, row) in rows.iter().enumerate() {
        let title = format!("Track {idx}");
        app.db()
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE tracks SET title = ?1, artist = 'Artist' WHERE id = ?2",
                    rusqlite::params![title, row.id],
                )?;
                Ok(())
            })
            .unwrap();
    }
    rows.into_iter().map(|row| row.id).collect()
}

async fn wait_committed<F>(
    rx: &mut tokio::sync::watch::Receiver<crate::PlaybackUiSnapshot>,
    mut predicate: F,
) -> crate::PlaybackUiSnapshot
where
    F: FnMut(&crate::PlaybackUiSnapshot) -> bool,
{
    tokio::time::timeout(Duration::from_secs(5), async {
        rx.wait_for(|snap| snap.committed && predicate(snap))
            .await
            .unwrap()
            .clone()
    })
    .await
    .expect("timed out waiting for PlaybackController snapshot")
}

#[tokio::test]
async fn playback_controller_drives_queue_seek_volume_mute_and_mode_headlessly() {
    let test = open_app();
    let app = &test.app;
    let ids = seed_playable_wavs(app, test.dir.path(), 3).await;
    let playback = app.playback();
    let mut rx = playback.subscribe();

    let idle = playback.snapshot();
    assert_eq!(idle.player_state.status, PlayerStatus::Idle);
    assert!(idle.playing_track.is_none());
    assert!(idle.committed);

    // Idle `on_library_changed` must not perform any extra SQLite queries.
    app.reset_telemetry();
    app.library_changed(LibraryChangeReason::Import, Vec::new());
    assert_eq!(app.telemetry_snapshot().sqlite.query_count, 0);

    // Play track 0 with explicit queue query -> resolves queue, TrackRow, and starts Playing.
    let queue_query = LibraryQuery {
        worklist_id: Some(app.db().default_worklist_id()),
        sort: Some(rv_core::SortSpec {
            field: rv_core::SortField::Path,
            dir: rv_core::SortDir::Asc,
        }),
        ..LibraryQuery::default()
    };
    playback.play_or_toggle_track(ids[0], Some(queue_query));
    let playing = wait_committed(&mut rx, |snap| {
        snap.player_state.status == PlayerStatus::Playing
            && snap.player_state.track_id == Some(ids[0])
            && snap.playing_track.as_ref().is_some_and(|r| r.id == ids[0])
    })
    .await;
    assert_eq!(playing.player_state.queue.len(), 3);
    assert_eq!(
        playing.playing_track.as_ref().unwrap().title.as_deref(),
        Some("Track 0")
    );

    // Calling play_or_toggle_track on the active track pauses it; toggle_play_pause resumes it.
    playback.play_or_toggle_track(ids[0], None);
    let paused = wait_committed(&mut rx, |snap| {
        snap.player_state.status == PlayerStatus::Paused
    })
    .await;
    assert_eq!(paused.playing_track.as_ref().unwrap().id, ids[0]);

    playback.toggle_play_pause();
    wait_committed(&mut rx, |snap| {
        snap.player_state.status == PlayerStatus::Playing
    })
    .await;

    // Seek within the active track and seek_or_play_track across tracks.
    playback.seek(0.4);
    let sought = wait_committed(&mut rx, |snap| snap.position_sec >= 0.35).await;
    assert_eq!(sought.player_state.track_id, Some(ids[0]));

    playback.seek_or_play_track(ids[1], 0.8);
    let switched = wait_committed(&mut rx, |snap| {
        snap.player_state.status == PlayerStatus::Playing
            && snap.player_state.track_id == Some(ids[1])
            && snap.playing_track.as_ref().is_some_and(|r| r.id == ids[1])
            && snap.position_sec >= 0.7
    })
    .await;
    assert_eq!(switched.playing_track.unwrap().id, ids[1]);

    // `seek_or_play_track` on the already-loaded track resumes & seeks cleanly.
    playback.toggle_play_pause();
    wait_committed(&mut rx, |snap| {
        snap.player_state.status == PlayerStatus::Paused
    })
    .await;
    playback.seek_or_play_track(ids[1], 1.1);
    let resumed_sought = wait_committed(&mut rx, |snap| {
        snap.player_state.status == PlayerStatus::Playing
            && snap.player_state.track_id == Some(ids[1])
            && snap.position_sec >= 1.0
    })
    .await;
    assert!(resumed_sought.position_sec >= 1.0);

    // Queue next / previous updates playing_track cleanly.
    playback.play_next();
    let next_snap = wait_committed(&mut rx, |snap| {
        snap.player_state.track_id == Some(ids[2])
            && snap.playing_track.as_ref().is_some_and(|r| r.id == ids[2])
    })
    .await;
    assert_eq!(next_snap.playing_track.unwrap().id, ids[2]);

    playback.play_previous();
    let prev_snap = wait_committed(&mut rx, |snap| {
        snap.player_state.track_id == Some(ids[1])
            && snap.playing_track.as_ref().is_some_and(|r| r.id == ids[1])
    })
    .await;
    assert_eq!(prev_snap.playing_track.unwrap().id, ids[1]);

    // Updating the active track's DB row + `library_changed(Edit)` refreshes `playing_track`.
    let target_id = ids[1];
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE tracks SET title = 'Track 1 Updated' WHERE id = ?1",
                [target_id],
            )?;
            Ok(())
        })
        .unwrap();
    app.library_changed(LibraryChangeReason::Edit, vec![ids[1]]);
    let refreshed = tokio::time::timeout(Duration::from_secs(5), async {
        rx.wait_for(|snap| {
            snap.playing_track.as_ref().and_then(|r| r.title.as_deref()) == Some("Track 1 Updated")
        })
        .await
        .unwrap()
        .clone()
    })
    .await
    .expect("timed out waiting for playing_track metadata refresh");
    assert_eq!(refreshed.playing_track.unwrap().id, ids[1]);

    // Preview volume changes live player gain WITHOUT persisting settings; commit_volume persists.
    let mut events = app.subscribe_events();
    playback.preview_volume(0.35);
    let previewed = wait_committed(&mut rx, |snap| {
        (snap.player_state.volume - 0.35).abs() < 1e-6
    })
    .await;
    assert!((previewed.player_state.volume - 0.35).abs() < 1e-6);
    assert!((app.get_settings().unwrap().playback.volume - 1.0).abs() < 1e-6);

    playback.commit_volume(0.55);
    let committed_vol = wait_committed(&mut rx, |snap| {
        (snap.player_state.volume - 0.55).abs() < 1e-6
    })
    .await;
    assert!((committed_vol.player_state.volume - 0.55).abs() < 1e-6);
    assert!((app.get_settings().unwrap().playback.volume - 0.55).abs() < 1e-6);
    let saw_playback_setting_event = std::iter::from_fn(|| events.try_recv().ok()).any(|ev| {
        matches!(ev, BackendEvent::SettingsChanged(p) if p.keys.contains(&SettingsKey::Playback))
    });
    assert!(saw_playback_setting_event);

    // Mute toggle and full 5-step mode cycle with DB persistence.
    playback.toggle_mute();
    wait_committed(&mut rx, |snap| snap.player_state.muted).await;
    playback.toggle_mute();
    wait_committed(&mut rx, |snap| !snap.player_state.muted).await;

    for expected in [
        PlaybackMode::RepeatAll,
        PlaybackMode::RepeatOne,
        PlaybackMode::Random,
        PlaybackMode::Shuffle,
        PlaybackMode::Sequential,
    ] {
        playback.cycle_mode();
        let snap = wait_committed(&mut rx, |snap| snap.player_state.mode == expected).await;
        assert_eq!(snap.player_state.mode, expected);
        assert_eq!(app.get_settings().unwrap().playback.mode, expected);
    }

    // Previewing volume before cycle_mode must not revert live volume back to DB value.
    playback.preview_volume(0.25);
    wait_committed(&mut rx, |snap| {
        (snap.player_state.volume - 0.25).abs() < 1e-6
    })
    .await;
    playback.cycle_mode();
    let cycled_with_preview = wait_committed(&mut rx, |snap| {
        snap.player_state.mode == PlaybackMode::RepeatAll
    })
    .await;
    assert!((cycled_with_preview.player_state.volume - 0.25).abs() < 1e-6);
    assert!((app.get_settings().unwrap().playback.volume - 0.55).abs() < 1e-6);
    assert_eq!(
        app.get_settings().unwrap().playback.mode,
        PlaybackMode::RepeatAll
    );

    // Stop resets back to Idle and clears active track.
    playback.stop();
    let stopped = wait_committed(&mut rx, |snap| {
        snap.player_state.status == PlayerStatus::Idle && snap.playing_track.is_none()
    })
    .await;
    assert_eq!(stopped.position_sec, 0.0);
    assert_eq!(playback.current_position(), (None, 0.0));
}

#[tokio::test]
async fn playback_controller_extrapolates_position_and_refreshes_metadata_after_stop() {
    let test = open_app();
    let app = &test.app;
    let ids = seed_playable_wavs(app, test.dir.path(), 2).await;
    let playback = app.playback();
    let mut rx = playback.subscribe();

    let queue_query = LibraryQuery {
        worklist_id: Some(app.db().default_worklist_id()),
        sort: Some(rv_core::SortSpec {
            field: rv_core::SortField::Path,
            dir: rv_core::SortDir::Asc,
        }),
        ..LibraryQuery::default()
    };

    // Start playing track 0 and verify `position_at` and `current_position` extrapolate & clamp.
    playback.play_or_toggle_track(ids[0], Some(queue_query));
    wait_committed(&mut rx, |snap| {
        snap.player_state.status == PlayerStatus::Playing
            && snap.player_state.track_id == Some(ids[0])
            && snap.playing_track.as_ref().is_some_and(|r| r.id == ids[0])
    })
    .await;

    let t_play = crate::monotonic_ms();
    let (id_now, pos_now) = playback.current_position();
    assert_eq!(id_now, Some(ids[0]));
    let (id_future, pos_future) = playback.position_at(t_play + 400);
    assert_eq!(id_future, Some(ids[0]));
    assert!(
        pos_future >= pos_now + 0.35,
        "expected extrapolated position >= {pos_now} + 0.35, got {pos_future}"
    );
    let (_, clamped) = playback.position_at(t_play + 60_000);
    assert!(
        (clamped - 2.0).abs() < 0.05,
        "expected position clamped near duration 2.0s, got {clamped}"
    );

    // Pausing holds extrapolated position constant regardless of future `now_ms`.
    playback.toggle_play_pause();
    wait_committed(&mut rx, |snap| {
        snap.player_state.status == PlayerStatus::Paused
    })
    .await;
    let (_, paused_now) = playback.current_position();
    let (paused_id, paused_later) = playback.position_at(crate::monotonic_ms() + 10_000);
    assert_eq!(paused_id, Some(ids[0]));
    assert!((paused_later - paused_now).abs() < 1e-6);

    // Stop clears cached_track; editing track 0 + library_changed while stopped must load fresh
    // metadata when playback resumes via `toggle_play_pause()`.
    playback.stop();
    wait_committed(&mut rx, |snap| {
        snap.player_state.status == PlayerStatus::Idle && snap.playing_track.is_none()
    })
    .await;
    assert_eq!(playback.current_position(), (None, 0.0));

    let first_id = ids[0];
    app.db()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE tracks SET title = 'Track 0 Reloaded After Stop' WHERE id = ?1",
                [first_id],
            )?;
            Ok(())
        })
        .unwrap();
    app.library_changed(LibraryChangeReason::Edit, vec![first_id]);

    playback.toggle_play_pause();
    let resumed = wait_committed(&mut rx, |snap| {
        snap.player_state.status == PlayerStatus::Playing
            && snap.player_state.track_id == Some(first_id)
            && snap
                .playing_track
                .as_ref()
                .is_some_and(|r| r.id == first_id)
    })
    .await;
    assert_eq!(
        resumed.playing_track.unwrap().title.as_deref(),
        Some("Track 0 Reloaded After Stop")
    );
}

#[tokio::test]
async fn playback_controller_observes_settings_changed_immediately_after_open() {
    for _ in 0..16 {
        let test = open_app();
        let mut playback = test.app.get_settings().unwrap().playback;
        playback.mode = PlaybackMode::RepeatOne;
        playback.volume = 0.25;
        test.app
            .set_settings(SettingsPatch {
                playback: Some(Some(playback)),
                ..SettingsPatch::default()
            })
            .unwrap();
        let mut rx = test.app.playback().subscribe();
        wait_committed(&mut rx, |snap| {
            snap.player_state.mode == PlaybackMode::RepeatOne
                && (snap.player_state.volume - 0.25).abs() < 0.001
        })
        .await;
    }
}

#[tokio::test]
async fn playback_controller_run_serialized_orders_with_mute_commands() {
    let test = open_app();
    let playback = test.app.playback();
    for step in 0..16 {
        playback.toggle_mute();
        let muted = playback
            .run_serialized(|app| app.transport().state().muted)
            .await
            .expect("serialized op reply");
        assert_eq!(muted, step % 2 == 0, "step {step}");
    }
}
