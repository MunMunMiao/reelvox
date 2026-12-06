//! Integration tests for the dual-mode lyrics viewer / editor plugin.
//!
//! Lyrics load and save only touch files: every fixture is a real, copied `taglib/tests/data`
//! stream or a written WAV plus a sidecar `.lrc`, so these tests stay parallel (no FFmpeg).

use std::path::{Path, PathBuf};

use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, AppContext, TestAppContext, px, size};
use rv_app::{LyricsKind, LyricsPluginSettings, LyricsReadSource, LyricsSaveTarget};
use rv_audio::{PlayerStateSnapshot, PlayerStatus};
use rv_core::{DockZoneId, Locale, UndoBatchParams};
use rv_media::lyrics::LoadedLyrics;
use rv_plugin_api::Invocation;
use rv_plugin_lyrics::LyricsView;
use rv_plugin_lyrics::test_support::{LyricsMode, LyricsTabState};
use rv_ui::state::SettingsTab;
use rv_ui::test_support::{
    Boot, BootOptions, boot, boot_with, open_pane, painted_under, render, sample_track,
    seed_one_track, until, write_wav,
};
use rv_ui::ui_tree_audit::{
    assert_no_unexpected_text_overlap, assert_visible_not_clipped, assert_within_viewport,
};
use rv_ui_kit::components::ToastTone;

const PLUGIN: &str = "lyrics";

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../taglib/tests/data")
        .join(name)
}

fn copy_fixture(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::copy(fixture(name), &path).expect("copy audio fixture");
    path
}

fn write_sidecar(audio: &Path, lrc: &str) -> PathBuf {
    let path = audio.with_extension("lrc");
    std::fs::write(&path, lrc).expect("write sidecar lrc");
    path
}

/// 16-bit stereo silence, long enough that real playback never ends mid-assertion.
fn write_silence_wav(path: &Path, seconds: u32) {
    let sample_rate = 8_000_u32;
    let frames = sample_rate * seconds;
    let data_len = frames * 4;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    bytes.extend_from_slice(&4_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.resize(44 + data_len as usize, 0);
    std::fs::write(path, bytes).expect("write silence wav");
}

fn seed_track(boot: &Boot, cx: &mut TestAppContext, index: i64, title: &str, path: &Path) -> i64 {
    let path = path.to_string_lossy().into_owned();
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let mut track = sample_track(index, title);
            track.path = path;
            track.container = "flac".into();
            track.codec = "flac".into();
            seed_one_track(state, cx, track)
        })
    })
}

fn seed_wav_track(
    boot: &Boot,
    cx: &mut TestAppContext,
    dir: &Path,
    index: i64,
    title: &str,
) -> i64 {
    let path = dir.join(format!("{index}-{title}.wav"));
    write_wav(&path);
    let path_text = path.to_string_lossy().into_owned();
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let mut track = sample_track(index, title);
            track.path = path_text;
            track.container = "wav".into();
            track.codec = "pcm_s16le".into();
            track.sample_rate = Some(8_000);
            track.channels = Some(2);
            seed_one_track(state, cx, track)
        })
    })
}

// ---------------------------------------------------------------------------------------------
// Workbench helpers
// ---------------------------------------------------------------------------------------------

fn click(window: AnyWindowHandle, id: &str, cx: &mut TestAppContext) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(id.to_owned(), cx);
        window.render_frame(cx);
    })
    .expect("workbench");
}

fn choose_option(window: AnyWindowHandle, trigger: &str, option: &str, cx: &mut TestAppContext) {
    click(window, trigger, cx);
    click(window, option, cx);
}

fn visible(window: AnyWindowHandle, id: &str, cx: &mut TestAppContext) -> bool {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window
            .try_find(id.to_owned())
            .is_some_and(|element| element.visible())
    })
    .expect("workbench")
}

fn all_text(window: AnyWindowHandle, cx: &mut TestAppContext) -> String {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        gpui_kit::base::test_support::texts(window)
            .into_iter()
            .map(|text| text.text().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    })
    .expect("workbench")
}

fn scoped_text(window: AnyWindowHandle, scope: &str, cx: &mut TestAppContext) -> String {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        painted_under(window, scope)
    })
    .expect("workbench")
}

fn run_command(boot: &Boot, cx: &mut TestAppContext, command: &str, track_ids: Vec<i64>) -> String {
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.run_plugin_command(
                PLUGIN,
                command,
                Invocation {
                    track_ids,
                    worklist_id: None,
                    arg: None,
                },
                None,
                cx,
            );
        });
    });
    cx.run_until_parked();
    cx.read(|cx| {
        boot.state
            .read(cx)
            .active_tab(DockZoneId::Right)
            .filter(|tab| tab.plugin == PLUGIN)
            .expect("active lyrics tab")
            .id
            .clone()
    })
}

fn lyrics_tabs(boot: &Boot, cx: &mut TestAppContext) -> Vec<(String, LyricsTabState)> {
    cx.read(|cx| {
        boot.state
            .read(cx)
            .workspace()
            .tabs
            .values()
            .filter(|tab| tab.plugin == PLUGIN)
            .map(|tab| {
                (
                    tab.id.clone(),
                    rv_plugin_api::decode_state::<LyricsTabState>(&tab.state),
                )
            })
            .collect()
    })
}

fn tab_count(boot: &Boot, cx: &mut TestAppContext) -> usize {
    lyrics_tabs(boot, cx).len()
}

fn tab_state(boot: &Boot, tab: &str, cx: &mut TestAppContext) -> LyricsTabState {
    cx.read(|cx| {
        let record = boot
            .state
            .read(cx)
            .workspace()
            .tabs
            .get(tab)
            .expect("lyrics tab record");
        rv_plugin_api::decode_state::<LyricsTabState>(&record.state)
    })
}

fn play_track(boot: &Boot, cx: &mut TestAppContext, track_id: i64, title: &str, time: f64) {
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_playback_preview(
                PlayerStateSnapshot {
                    track_id: Some(track_id),
                    status: PlayerStatus::Paused,
                    title: title.to_owned(),
                    duration: 180.0,
                    current_time: time,
                    ..Default::default()
                },
                state.track_by_id(track_id).cloned(),
                cx,
            );
        });
    });
}

fn save_embedded(
    boot: &Boot,
    cx: &mut TestAppContext,
    track_id: i64,
    kind: LyricsKind,
    text: &str,
) {
    let app = cx.read(|cx| boot.state.read(cx).app().clone());
    app.save_track_lyrics_blocking(
        track_id,
        kind,
        text.to_owned(),
        LyricsSaveTarget::EmbeddedOnly,
    )
    .expect("seed embedded lyrics");
}

fn embedded_lyrics(boot: &Boot, cx: &mut TestAppContext, track_id: i64) -> Option<LoadedLyrics> {
    let app = cx.read(|cx| boot.state.read(cx).app().clone());
    app.load_track_lyrics_blocking(track_id)
        .expect("load track lyrics")
        .embedded
}

fn set_plugin_settings(
    boot: &Boot,
    cx: &mut TestAppContext,
    read_source: LyricsReadSource,
    save_target: LyricsSaveTarget,
) {
    let app = cx.read(|cx| boot.state.read(cx).app().clone());
    app.set_lyrics_settings(LyricsPluginSettings {
        read_source,
        save_target,
    })
    .expect("persist lyrics settings");
}

fn plugin_settings(boot: &Boot, cx: &mut TestAppContext) -> LyricsPluginSettings {
    let app = cx.read(|cx| boot.state.read(cx).app().clone());
    app.get_lyrics_settings().expect("lyrics settings")
}

fn open_lyrics_tab(
    boot: &Boot,
    cx: &mut TestAppContext,
    command: &str,
    track_ids: Vec<i64>,
) -> (String, AnyWindowHandle, gpui_kit::Entity<LyricsView>) {
    let tab = run_command(boot, cx, command, track_ids);
    let (window, pane) = open_pane::<LyricsView>(cx, &boot.state, &tab);
    render(cx, window);
    (tab, window, pane)
}

// ---------------------------------------------------------------------------------------------
// 1. Follow mode lifecycle
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn lyrics_follow_mode_opens_updates_on_track_change_dedups_and_shows_empty_state(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let tab = run_command(&boot, cx, "open", Vec::new());
    let (window, _pane) = open_pane::<LyricsView>(cx, &boot.state, &tab);
    render(cx, window);

    until(cx, |cx| visible(window, "lyrics-empty-no-track", cx));

    // A second `open` focuses the existing follow tab rather than stacking another.
    assert_eq!(run_command(&boot, cx, "open", Vec::new()), tab);
    assert_eq!(tab_count(&boot, cx), 1);
    let state = tab_state(&boot, &tab, cx);
    assert!(state.follow);
    assert_eq!(state.track_id, None);
    assert_eq!(state.mode, LyricsMode::View);

    let path = copy_fixture(dir.path(), "silence-44-s.flac");
    write_sidecar(&path, "[00:01.00]First line\n[00:02.00]Second line\n");
    let track = seed_track(&boot, cx, 1, "Alpha", &path);
    play_track(&boot, cx, track, "Alpha", 0.0);

    until(cx, |cx| visible(window, "lyrics-line-1", cx));
    let painted = all_text(window, cx);
    assert!(painted.contains("First line"), "painted: {painted}");
    assert!(painted.contains("Second line"), "painted: {painted}");

    // A track with no embedded or sidecar lyrics switches to the empty-state CTAs.
    let bare = seed_wav_track(&boot, cx, dir.path(), 2, "Bravo");
    play_track(&boot, cx, bare, "Bravo", 0.0);
    until(cx, |cx| {
        visible(window, "lyrics-empty-edit", cx) && visible(window, "lyrics-empty-import", cx)
    });
    assert!(
        !visible(window, "lyrics-line-0", cx),
        "the previous track's lines must disappear"
    );
}

// ---------------------------------------------------------------------------------------------
// 2. Row context menu
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn lyrics_row_context_menu_view_and_edit_enabled_only_for_single_selection(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    let alpha = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            seed_one_track(state, cx, sample_track(1, "Alpha"))
        })
    });
    let bravo = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            seed_one_track(state, cx, sample_track(2, "Bravo"))
        })
    });
    render(cx, boot.window);

    cx.update_window(boot.window, |_, window, cx| {
        window.right_click(format!("track-row-{alpha}"), cx);
        assert_ne!(window.find("ctx-lyrics-view").disabled(), Some(true));
        assert_ne!(window.find("ctx-lyrics-edit").disabled(), Some(true));
        window.click("ctx-lyrics-view", cx);
    })
    .expect("workbench");
    cx.run_until_parked();

    let view_tab = lyrics_tabs(&boot, cx)
        .into_iter()
        .find(|(_, state)| state.track_id == Some(alpha) && state.mode == LyricsMode::View)
        .expect("pinned view tab")
        .0;
    assert!(!tab_state(&boot, &view_tab, cx).follow);

    cx.update_window(boot.window, |_, window, cx| {
        window.right_click(format!("track-row-{alpha}"), cx);
        window.click("ctx-lyrics-edit", cx);
    })
    .expect("workbench");
    cx.run_until_parked();
    let edit_tab = lyrics_tabs(&boot, cx)
        .into_iter()
        .find(|(_, state)| state.track_id == Some(alpha) && state.mode == LyricsMode::Edit)
        .expect("pinned edit tab")
        .0;
    assert_ne!(edit_tab, view_tab);
    assert_eq!(tab_count(&boot, cx), 2);

    // Repeating the command deduplicates by `(track_id, mode)`.
    assert_eq!(
        run_command(&boot, cx, "view", vec![alpha]),
        view_tab,
        "reopening the same pinned view focuses it"
    );
    assert_eq!(tab_count(&boot, cx), 2);

    // Multi-selection greys both items out and cannot open anything new.
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.select_tracks(vec![alpha, bravo], cx));
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("track-row-{alpha}"), cx);
        assert_eq!(window.find("ctx-lyrics-view").disabled(), Some(true));
        assert_eq!(window.find("ctx-lyrics-edit").disabled(), Some(true));
        window.click("ctx-lyrics-view", cx);
        window.click("ctx-lyrics-edit", cx);
    })
    .expect("workbench");
    cx.run_until_parked();
    assert_eq!(tab_count(&boot, cx), 2);
}

// ---------------------------------------------------------------------------------------------
// 3. Bilingual viewer and click-to-seek
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn lyrics_viewer_renders_bilingual_lines_and_click_seeks_track(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("bilingual.wav");
    write_silence_wav(&path, 30);
    write_sidecar(
        &path,
        "[00:01.00]Nocturne\n[00:01.00]夜曲\n[00:02.00]Second line\n[00:02.00]第二行\n",
    );
    let track = seed_track(&boot, cx, 1, "夜曲 · Nocturne", &path);
    let (tab, window, _pane) = open_lyrics_tab(&boot, cx, "view", vec![track]);
    assert_eq!(tab_state(&boot, &tab, cx).track_id, Some(track));

    until(cx, |cx| visible(window, "lyrics-line-1", cx));
    let painted = all_text(window, cx);
    for line in ["Nocturne", "夜曲", "Second line", "第二行"] {
        assert!(painted.contains(line), "missing {line:?} in {painted}");
    }

    start_real_playback(&boot, cx, track);
    click(window, "lyrics-line-1", cx);
    until(cx, |cx| {
        let snapshot = cx.read(|cx| boot.state.read(cx).player_snapshot().clone());
        snapshot.track_id == Some(track) && (snapshot.current_time - 2.0).abs() < 0.5
    });
}

fn start_real_playback(boot: &Boot, cx: &mut TestAppContext, track_id: i64) {
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.play_track(track_id, cx))
    });
    until(cx, |cx| {
        let snapshot = cx.read(|cx| boot.state.read(cx).player_snapshot().clone());
        snapshot.track_id == Some(track_id) && snapshot.status == PlayerStatus::Playing
    });
}

// ---------------------------------------------------------------------------------------------
// 4. Editor kind switch, tap bench, missing-timestamp guard
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn lyrics_editor_kind_switch_tap_to_sync_raw_sync_and_missing_timestamp_guard(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("timed.wav");
    write_silence_wav(&path, 30);
    write_sidecar(&path, "[00:01.00]First line\n[00:02.00]Second line\n");
    let track = seed_track(&boot, cx, 1, "Alpha", &path);
    let (_tab, window, _pane) = open_lyrics_tab(&boot, cx, "edit", vec![track]);
    until(cx, |cx| visible(window, "lyrics-kind-tabs", cx));

    assert!(
        window_label(window, "lyrics-target-badge", cx).contains("SYLT"),
        "a synced WAV (ID3v2) targets SYLT"
    );

    // Synced -> unsynced strips timestamps and swaps the target tag.
    click(window, "lyrics-kind-unsynced", cx);
    let unsynced_badge = window_label(window, "lyrics-target-badge", cx);
    assert!(unsynced_badge.contains("USLT"), "badge: {unsynced_badge}");
    let painted = scoped_text(window, "lyrics-text-editor", cx);
    assert!(
        !painted.contains("[00:"),
        "timestamps must be stripped: {painted}"
    );

    // Unsynced -> synced with no timestamps blocks saving.
    click(window, "lyrics-kind-synced", cx);
    until(cx, |cx| visible(window, "lyrics-save-blocked", cx));
    assert_eq!(
        cx.update_window(window, |_, window, _| window
            .find("lyrics-save-btn")
            .disabled())
            .expect("workbench"),
        Some(true)
    );

    // Tapping the playhead stamps the selected line and clears the block.
    start_real_playback(&boot, cx, track);
    click(window, "lyrics-tap-now", cx);
    until(cx, |cx| !visible(window, "lyrics-save-blocked", cx));
    assert_ne!(
        cx.update_window(window, |_, window, _| window
            .find("lyrics-save-btn")
            .disabled())
            .expect("workbench"),
        Some(true)
    );
    let tapped = scoped_text(window, "lyrics-tap-time-0", cx);
    assert!(
        tapped.contains("[00:"),
        "tap writes the playhead time: {tapped}"
    );

    // Re-select line 0 and nudge it +100 ms.
    click(window, "lyrics-tap-row-0", cx);
    click(window, "lyrics-tap-nudge-plus", cx);
    let nudged = scoped_text(window, "lyrics-tap-time-0", cx);
    assert_ne!(nudged, tapped, "nudge shifts the timestamp by 100 ms");

    // The raw LRC subtab shares the same in-memory draft; returning to Tap keeps the stamp.
    click(window, "lyrics-subtab-raw", cx);
    until(cx, |cx| visible(window, "lyrics-raw-export", cx));
    click(window, "lyrics-subtab-tap", cx);
    until(cx, |cx| {
        scoped_text(window, "lyrics-tap-time-0", cx) == nudged
    });
}

fn window_label(window: AnyWindowHandle, id: &str, cx: &mut TestAppContext) -> String {
    cx.update_window(window, |_, window, _| {
        window
            .find(id.to_owned())
            .label()
            .unwrap_or_default()
            .to_owned()
    })
    .expect("workbench")
}

// ---------------------------------------------------------------------------------------------
// 5. Dirty guard, follow lock, mutual exclusion, undo
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn lyrics_editor_dirty_guard_follow_lock_save_mutual_exclusion_and_undo(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let alpha_path = dir.path().join("alpha.flac");
    let bravo_path = dir.path().join("bravo.flac");
    std::fs::copy(fixture("silence-44-s.flac"), &alpha_path).expect("copy alpha");
    std::fs::copy(fixture("silence-44-s.flac"), &bravo_path).expect("copy bravo");
    let alpha = seed_track(&boot, cx, 1, "Alpha", &alpha_path);
    let bravo = seed_track(&boot, cx, 2, "Bravo", &bravo_path);
    save_embedded(
        &boot,
        cx,
        alpha,
        LyricsKind::Synced,
        "[00:01.00]Alpha one\n[00:02.00]Alpha two",
    );
    save_embedded(&boot, cx, bravo, LyricsKind::Synced, "[00:10.00]Bravo one");

    let tab = run_command(&boot, cx, "open", Vec::new());
    let (window, _pane) = open_pane::<LyricsView>(cx, &boot.state, &tab);
    play_track(&boot, cx, alpha, "Alpha", 1.5);
    until(cx, |cx| visible(window, "lyrics-line-0", cx));
    assert!(all_text(window, cx).contains("Alpha one"));

    // Entering edit from the follow tab locks the edit subject to Alpha.
    click(window, "lyrics-edit-toggle", cx);
    until(cx, |cx| visible(window, "lyrics-kind-tabs", cx));
    assert_eq!(tab_state(&boot, &tab, cx).mode, LyricsMode::Edit);

    click(window, "lyrics-kind-unsynced", cx);
    assert!(
        cx.read(|cx| boot.state.read(cx).tab_dirty(&tab, cx)),
        "a mode switch is an unsaved change"
    );

    // Playback moving to Bravo must not replace Alpha's draft or title.
    play_track(&boot, cx, bravo, "Bravo", 0.0);
    click(window, "lyrics-kind-synced", cx);
    let painted = all_text(window, cx);
    assert!(painted.contains("Alpha one"), "draft: {painted}");
    assert!(!painted.contains("Bravo one"), "draft: {painted}");
    click(window, "lyrics-kind-unsynced", cx);

    // Save unsynced: the synced tag is deleted and the unsynced tag is written.
    click(window, "lyrics-save-btn", cx);
    until(cx, |cx| {
        !cx.read(|cx| boot.state.read(cx).tab_dirty(&tab, cx))
    });
    assert_eq!(tab_state(&boot, &tab, cx).mode, LyricsMode::View);
    let batch = cx
        .read(|cx| boot.state.read(cx).last_edit_batch_id())
        .expect("save records an edit batch");
    let synced = embedded_lyrics(&boot, cx, alpha).expect("alpha embedded lyrics");
    assert_eq!(synced.kind, LyricsKind::Unsynced);
    assert_eq!(synced.tag_label, "UNSYNCEDLYRICS");
    assert!(synced.text.contains("Alpha one"));
    let bravo_after = embedded_lyrics(&boot, cx, bravo).expect("bravo embedded lyrics");
    assert_eq!(
        bravo_after.kind,
        LyricsKind::Synced,
        "a background track switch must not redirect the save"
    );

    // Undo restores the original synced tag.
    let app = cx.read(|cx| boot.state.read(cx).app().clone());
    let handle = cx.read(|cx| boot.state.read(cx).tokio_handle().clone());
    handle
        .block_on(app.undo_batch(&UndoBatchParams { batch_id: batch }))
        .expect("undo lyrics");
    let restored = embedded_lyrics(&boot, cx, alpha).expect("restored lyrics");
    assert_eq!(restored.kind, LyricsKind::Synced);
    assert_eq!(restored.tag_label, "LYRICS");
    assert!(restored.text.contains("Alpha two"));
}

// ---------------------------------------------------------------------------------------------
// 6. Settings page + gear popover sync
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn lyrics_settings_page_and_gear_popover_sync_read_source_and_save_target_across_tabs(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    let dir = tempfile::tempdir().expect("tempdir");

    // Phase 1: the App Settings page persists both choices and resets to defaults.
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.open_settings(
                SettingsTab::Plugin {
                    plugin: PLUGIN,
                    page: "general",
                },
                cx,
            );
        });
    });
    until(cx, |cx| visible(boot.window, "lyrics-settings-page", cx));
    choose_option(
        boot.window,
        "lyrics-settings-read-source",
        "lyrics-settings-read-sidecar-only",
        cx,
    );
    until(cx, |cx| {
        plugin_settings(&boot, cx).read_source == LyricsReadSource::SidecarOnly
    });
    choose_option(
        boot.window,
        "lyrics-settings-save-target",
        "lyrics-settings-save-both",
        cx,
    );
    until(cx, |cx| {
        plugin_settings(&boot, cx).save_target == LyricsSaveTarget::EmbeddedAndSidecar
    });
    click(boot.window, "lyrics-settings-reset", cx);
    until(cx, |cx| {
        plugin_settings(&boot, cx) == LyricsPluginSettings::default()
    });
    cx.update(|cx| boot.state.update(cx, |state, cx| state.close_settings(cx)));

    // Phase 2: a mounted tab follows the same broadcast live and the gear mirrors it.
    let path = copy_fixture(dir.path(), "silence-44-s.flac");
    write_sidecar(&path, "[00:01.00]Sidecar line\n[00:02.00]Sidecar two\n");
    let track = seed_track(&boot, cx, 1, "Alpha", &path);
    save_embedded(
        &boot,
        cx,
        track,
        LyricsKind::Synced,
        "[00:01.00]Embedded line\n[00:02.00]Embedded two",
    );
    let (tab, window, _pane) = open_lyrics_tab(&boot, cx, "view", vec![track]);
    until(cx, |cx| visible(window, "lyrics-line-0", cx));
    assert!(all_text(window, cx).contains("Embedded line"));
    assert_eq!(window_label(window, "lyrics-source-badge", cx), "LYRICS");

    // The settings write plus broadcast re-resolves this open tab's read source.
    set_plugin_settings(
        &boot,
        cx,
        LyricsReadSource::SidecarOnly,
        LyricsSaveTarget::EmbeddedAndSidecar,
    );
    cx.update(|cx| {
        rv_ui::test_support::plugin_host(boot.state.read(cx), None)
            .services()
            .notify_plugin_settings_changed(PLUGIN, cx);
    });
    until(cx, |cx| {
        window_label(window, "lyrics-source-badge", cx) == ".lrc"
            && all_text(window, cx).contains("Sidecar line")
    });

    // The gear popover mirrors the global settings and resets display config only.
    click(window, "lyrics-config-btn", cx);
    until(cx, |cx| visible(window, "lyrics-config-read-source", cx));
    assert!(all_text(window, cx).contains("Standalone .lrc only"));
    assert!(all_text(window, cx).contains("Audio tags + .lrc file"));

    click(window, "lyrics-config-bilingual", cx);
    click(window, "lyrics-config-offset-plus", cx);
    let tuned = tab_state(&boot, &tab, cx);
    assert!(!tuned.config.show_bilingual);
    assert_eq!(tuned.config.offset_ms, 100);
    let subject = (tuned.follow, tuned.track_id, tuned.mode);

    click(window, "lyrics-config-reset", cx);
    let reset = tab_state(&boot, &tab, cx);
    assert_eq!(
        reset.config,
        rv_plugin_lyrics::test_support::LyricsConfig::default()
    );
    assert_eq!(
        (reset.follow, reset.track_id, reset.mode),
        subject,
        "reset keeps the tab subject"
    );
    until(cx, |cx| {
        plugin_settings(&boot, cx) == LyricsPluginSettings::default()
    });
}

// ---------------------------------------------------------------------------------------------
// 7. Read `.lrc`, save to the embedded tag
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn lyrics_read_from_lrc_and_save_to_embedded_decoupling_in_ui(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = copy_fixture(dir.path(), "silence-44-s.flac");
    let lrc = write_sidecar(&path, "[00:01.00]From sidecar\n[00:02.00]Keep in lrc\n");
    let original = std::fs::read(&lrc).expect("read original lrc");
    let track = seed_track(&boot, cx, 1, "Alpha", &path);
    set_plugin_settings(
        &boot,
        cx,
        LyricsReadSource::SidecarOnly,
        LyricsSaveTarget::EmbeddedOnly,
    );

    let (tab, window, _pane) = open_lyrics_tab(&boot, cx, "view", vec![track]);
    until(cx, |cx| visible(window, "lyrics-line-0", cx));
    assert!(all_text(window, cx).contains("From sidecar"));
    assert_eq!(window_label(window, "lyrics-source-badge", cx), ".lrc");

    click(window, "lyrics-edit-toggle", cx);
    until(cx, |cx| {
        visible(window, "lyrics-kind-tabs", cx)
            && window_label(window, "lyrics-target-badge", cx).contains("LYRICS")
    });

    click(window, "lyrics-tap-row-0", cx);
    click(window, "lyrics-tap-nudge-plus", cx);
    click(window, "lyrics-save-btn", cx);
    until(cx, |cx| tab_state(&boot, &tab, cx).mode == LyricsMode::View);

    let embedded = embedded_lyrics(&boot, cx, track).expect("embedded lyrics written");
    assert_eq!(embedded.kind, LyricsKind::Synced);
    assert!(
        embedded.text.contains("[00:01.10]From sidecar"),
        "{}",
        embedded.text
    );
    assert_eq!(
        std::fs::read(&lrc).expect("read lrc after save"),
        original,
        "saving to the tag must leave the sidecar untouched"
    );
}

// ---------------------------------------------------------------------------------------------
// 8. Responsive geometry audit (LTR / CJK / RTL, wide and narrow, viewer and editor)
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn lyrics_responsive_layout_audit_ltr_cjk_rtl_wide_and_narrow(cx: &mut TestAppContext) {
    let boot = boot_with(
        cx,
        BootOptions {
            size: size(px(900.), px(640.)),
            ..Default::default()
        },
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let path = copy_fixture(dir.path(), "silence-44-s.flac");
    write_sidecar(
        &path,
        "[00:01.00]Blue in Green\n[00:01.00]蓝绿之间\n[00:02.00]A long second line that wraps\n[00:02.00]很长很长的第二行歌词需要折行\n",
    );
    let track = seed_track(&boot, cx, 1, "Blue in Green", &path);
    let tab = run_command(&boot, cx, "view", vec![track]);
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Right, true, cx);
            state.set_dock_width(DockZoneId::Right, 560.0, cx);
        });
    });
    render(cx, boot.window);
    until(cx, |cx| visible(boot.window, "lyrics-line-1", cx));

    let root = format!("lyrics-view-{tab}");
    let line0 = "lyrics-line-0".to_owned();
    let line1 = "lyrics-line-1".to_owned();
    for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.set_locale(locale, cx));
        });
        for width in [560.0, 220.0] {
            cx.update(|cx| {
                boot.state.update(cx, |state, cx| {
                    state.set_dock_width(DockZoneId::Right, width, cx)
                });
            });
            render(cx, boot.window);
            cx.update_window(boot.window, |_, window, cx| {
                window.render_frame(cx);
                assert_within_viewport(
                    window,
                    &[
                        root.as_str(),
                        "lyrics-viewer-list",
                        line0.as_str(),
                        line1.as_str(),
                    ],
                );
                assert_no_unexpected_text_overlap(window, Some(&root));
                assert_visible_not_clipped(
                    window,
                    &[root.as_str(), "lyrics-viewer-list", line0.as_str()],
                );
            })
            .expect("workbench");
        }
    }

    // The editor shell must survive the same narrow, RTL layouts.
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.set_locale(Locale::Ar, cx));
    });
    render(cx, boot.window);
    click(boot.window, "lyrics-edit-toggle", cx);
    until(cx, |cx| visible(boot.window, "lyrics-kind-tabs", cx));
    for width in [560.0, 220.0] {
        cx.update(|cx| {
            boot.state.update(cx, |state, cx| {
                state.set_dock_width(DockZoneId::Right, width, cx)
            });
        });
        render(cx, boot.window);
        cx.update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            assert_within_viewport(
                window,
                &[
                    root.as_str(),
                    "lyrics-tap-list",
                    "lyrics-target-badge",
                    "lyrics-save-btn",
                ],
            );
            assert_no_unexpected_text_overlap(window, Some(&root));
            assert_visible_not_clipped(
                window,
                &["lyrics-tap-list", "lyrics-target-badge", "lyrics-save-btn"],
            );
        })
        .expect("workbench");
    }
}

#[gpui_kit::test]
fn lyrics_header_done_toasts_block_reason_when_dirty_cannot_save(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("blocked.wav");
    write_silence_wav(&path, 30);
    write_sidecar(&path, "[00:01.00]First line\n[00:02.00]Second line\n");
    let track = seed_track(&boot, cx, 1, "Alpha", &path);
    let (tab, window, _pane) = open_lyrics_tab(&boot, cx, "edit", vec![track]);
    until(cx, |cx| visible(window, "lyrics-kind-tabs", cx));

    // Strip timestamps (Synced -> Unsynced -> Synced) so the draft is dirty and blocked.
    click(window, "lyrics-kind-unsynced", cx);
    click(window, "lyrics-kind-synced", cx);
    until(cx, |cx| visible(window, "lyrics-save-blocked", cx));

    let expected_warning = cx.read(|cx| {
        rv_ui::test_support::plugin_host(boot.state.read(cx), None)
            .t("lyrics.editor.blockMissingTimestamps", cx)
    });
    click(window, "lyrics-edit-toggle", cx);

    assert_eq!(
        tab_state(&boot, &tab, cx).mode,
        LyricsMode::Edit,
        "header Done must stay in Edit mode when dirty and blocked"
    );
    assert!(
        cx.read(|cx| boot.state.read(cx).tab_dirty(&tab, cx)),
        "blocked draft remains dirty"
    );
    let toast = cx.read(|cx| {
        boot.state
            .read(cx)
            .toasts()
            .iter()
            .find(|toast| toast.tone == ToastTone::Warn && toast.message == expected_warning)
            .cloned()
    });
    assert!(
        toast.is_some(),
        "header Done must surface block reason via a Warn toast ({expected_warning:?})"
    );
}

#[gpui_kit::test]
fn lyrics_uncached_track_title_backfills_asynchronously(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = copy_fixture(dir.path(), "silence-44-s.flac");
    write_sidecar(&path, "[00:01.00]Off-page lyric\n");

    // Insert track directly into SQLite without loading it into `WorkbenchState::tracks_page`.
    let track_id = cx.read(|cx| {
        let mut track = sample_track(99, "Off-Page Lyrics Title");
        track.path = path.to_string_lossy().into_owned();
        track.container = "flac".into();
        track.codec = "flac".into();
        let key = track.track_key.clone();
        let repo = boot.state.read(cx).app().repo();
        let ids = repo.upsert_tracks(&[track]).expect("insert uncached track");
        ids.track_ids_by_key[&key]
    });
    assert!(cx.read(|cx| boot.state.read(cx).track_by_id(track_id).is_none()));

    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.run_plugin_command(
                PLUGIN,
                "view",
                Invocation {
                    track_ids: vec![track_id],
                    worklist_id: None,
                    arg: None,
                },
                None,
                cx,
            );
        });
    });
    let tab = cx.read(|cx| {
        boot.state
            .read(cx)
            .active_tab(DockZoneId::Right)
            .filter(|tab| tab.plugin == PLUGIN)
            .expect("active lyrics tab")
            .id
            .clone()
    });
    assert_eq!(
        cx.read(|cx| boot.state.read(cx).workspace().tabs[&tab].title.clone()),
        None,
        "uncached track opens with title=None instead of querying SQLite on the UI thread"
    );

    let (window, _pane) = open_pane::<LyricsView>(cx, &boot.state, &tab);
    render(cx, window);
    until(cx, |cx| {
        cx.read(|cx| {
            boot.state.read(cx).workspace().tabs[&tab].title.as_deref()
                == Some("Off-Page Lyrics Title")
        })
    });
}
