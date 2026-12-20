use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use rv_core::{
    BackendEvent, LibraryChangeReason, LyricsReadSource, LyricsSaveTarget, LyricsSettings,
};
use rv_db::NewTrack;
use rv_media::lyrics::LyricsKind;

use super::support::{open_app, write_wav};

fn dummy_track(path: &Path, cue_path: Option<&Path>) -> NewTrack {
    let path_text = path.to_string_lossy().into_owned();
    NewTrack {
        path: path_text.clone(),
        track_key: match cue_path {
            Some(cue) => format!("cue:{}:1", cue.to_string_lossy()),
            None => format!("file:{path_text}"),
        },
        cue_path: cue_path.map(|cue| cue.to_string_lossy().into_owned()),
        cue_track_no: cue_path.map(|_| 1),
        cue_start_ms: cue_path.map(|_| 0),
        cue_end_ms: cue_path.map(|_| 400),
        size: 1,
        mtime: 1,
        container: "wav".to_owned(),
        codec: "pcm_s16le".to_owned(),
        duration_ms: 400,
        bitrate: Some(128_000),
        sample_rate: Some(44_100),
        channels: Some(2),
        bit_depth: Some(16),
        title: Some("Track".to_owned()),
        artist: Some("Artist".to_owned()),
        album: Some("Album".to_owned()),
        album_artist: None,
        genre: None,
        year: None,
        track_no: Some(1),
        track_total: None,
        disc_no: None,
        disc_total: None,
        comment: None,
        has_cover: false,
        cover_hash: None,
        tags: BTreeMap::new(),
        writable: true,
        scan_error: None,
    }
}

async fn next_library_changed(
    events: &mut tokio::sync::broadcast::Receiver<BackendEvent>,
) -> rv_core::LibraryChangedPayload {
    let deadline = Duration::from_secs(5);
    loop {
        let event = tokio::time::timeout(deadline, events.recv())
            .await
            .expect("library event")
            .expect("event channel");
        if let BackendEvent::LibraryChanged(payload) = event {
            return payload;
        }
    }
}

#[test]
fn lyrics_settings_default_round_trip_and_corrupt_fallback() {
    let test = open_app();
    let app = &test.app;
    assert_eq!(
        app.get_lyrics_settings().expect("defaults"),
        LyricsSettings::default()
    );

    let settings = LyricsSettings {
        read_source: LyricsReadSource::LrcFirstThenEmbedded,
        save_target: LyricsSaveTarget::EmbeddedAndLrc,
        ..LyricsSettings::default()
    };
    assert_eq!(
        app.set_lyrics_settings(settings).expect("persist"),
        settings
    );
    assert_eq!(app.get_lyrics_settings().expect("reload"), settings);

    app.repo()
        .set_setting("lyrics", "{not json")
        .expect("corrupt row");
    app.invalidate_settings_cache();
    assert_eq!(
        app.get_lyrics_settings().expect("fallback"),
        LyricsSettings::default()
    );
}

#[tokio::test]
async fn save_lyrics_emits_library_changed_for_sidecar_only_and_cue() {
    let test = open_app();
    let app = &test.app;
    let audio = test.dir.path().join("song.wav");
    write_wav(&audio, 400);
    let track = dummy_track(&audio, None);
    let ids = app
        .repo()
        .upsert_tracks(std::slice::from_ref(&track))
        .expect("seed track");
    let track_id = ids.track_ids_by_key[&track.track_key];

    let mut events = app.subscribe_events();
    app.save_track_lyrics(
        track_id,
        LyricsKind::Synced,
        "[00:01.00]A".to_owned(),
        Some(LyricsSaveTarget::ExternalLrcOnly),
    )
    .await
    .expect("save sidecar");
    let payload = next_library_changed(&mut events).await;
    assert_eq!(payload.reason, LibraryChangeReason::Edit);
    assert_eq!(payload.track_ids, vec![track_id]);
    assert_eq!(
        std::fs::read(audio.with_extension("lrc")).expect("sidecar"),
        b"[00:01.00]A"
    );

    let resolved = app.read_track_lyrics(track_id).await.expect("read lyrics");
    assert!(resolved.selected_from_sidecar);
    assert_eq!(resolved.active_synced_lrc.as_deref(), Some("[00:01.00]A"));

    let cue = test.dir.path().join("Album.cue");
    std::fs::write(&cue, b"FILE \"song.wav\" WAVE\n").expect("cue file");
    let cue_track = dummy_track(&audio, Some(&cue));
    let ids = app
        .repo()
        .upsert_tracks(std::slice::from_ref(&cue_track))
        .expect("seed cue track");
    let cue_track_id = ids.track_ids_by_key[&cue_track.track_key];
    app.save_track_lyrics(
        cue_track_id,
        LyricsKind::Synced,
        "[00:02.00]B".to_owned(),
        Some(LyricsSaveTarget::ExternalLrcOnly),
    )
    .await
    .expect("save cue sidecar");
    let payload = next_library_changed(&mut events).await;
    assert_eq!(payload.reason, LibraryChangeReason::Edit);
    assert_eq!(payload.track_ids, vec![cue_track_id]);
    assert_eq!(
        std::fs::read(test.dir.path().join("Album.track01.lrc")).expect("cue sidecar"),
        b"[00:02.00]B"
    );
}
