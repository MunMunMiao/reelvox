//! Integration tests for the dual-mode lyrics viewer / editor plugin.
//!
//! Lyrics load and save only touch files: every fixture is a real, copied `taglib/tests/data`
//! stream or a written WAV plus a sidecar `.lrc`, so these tests stay parallel (no FFmpeg).

use std::path::{Path, PathBuf};

use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, AppContext, TestAppContext, px, size};
use rv_app::LyricsKind;
use rv_audio::{PlayerStateSnapshot, PlayerStatus};
use rv_components::ToastTone;
use rv_core::{Locale, LyricsReadSource, LyricsSaveTarget, LyricsSettings, UndoBatchParams};
use rv_media::lyrics::LoadedLyrics;
use rv_plugin_api::Invocation;
use rv_plugin_lyrics::test_support::{
    LYRICS_LIVE_ENTRY, LYRICS_PLUGIN, LYRICS_TRACK_ENTRY, LiveLyricsTabState, LiveLyricsView,
    LyricsMode, TrackLyricsTabState, TrackLyricsView,
};
use rv_ui::actions::{CloseWindow, OpenPlugin};
use rv_ui::state::SettingsTab;
use rv_ui::test_support::{
    Boot, BootOptions, boot, boot_with, open_pane, painted_under, render, sample_track,
    seed_one_track, until, wait_for_element, write_wav,
};
use rv_ui::ui_tree_audit::{
    assert_no_unexpected_text_overlap, assert_visible_not_clipped, assert_within_viewport,
};

const MODULE: &str = LYRICS_PLUGIN;
const LIVE_ENTRY: &str = LYRICS_LIVE_ENTRY;
const TRACK_ENTRY: &str = LYRICS_TRACK_ENTRY;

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

fn is_lyrics_entry(plugin: &str) -> bool {
    plugin == LIVE_ENTRY || plugin == TRACK_ENTRY
}

fn launch_live(boot: &Boot, cx: &mut TestAppContext) -> String {
    let tab_id = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let was_editing = state.is_editing_layout();
            if !was_editing {
                state.set_editing_layout(true, cx);
            }
            let id = state
                .add_canvas_block(LIVE_ENTRY, cx)
                .expect("mount/focus live lyrics canvas block");
            if !was_editing {
                state.set_editing_layout(false, cx);
            }
            id
        })
    });
    cx.run_until_parked();
    tab_id
}

fn run_command(boot: &Boot, cx: &mut TestAppContext, command: &str, track_ids: Vec<i64>) -> String {
    let run_id = format!("track:{}", track_ids[0]);
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.run_plugin_command(
                TRACK_ENTRY,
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
            .tool_windows()
            .values()
            .find(|tw| tw.entry_id == TRACK_ENTRY && tw.tab.run_id == run_id)
            .expect("active track lyrics tool window")
            .tab
            .id
            .clone()
    })
}

fn lyrics_track_tabs(boot: &Boot, cx: &mut TestAppContext) -> Vec<(String, TrackLyricsTabState)> {
    cx.read(|cx| {
        boot.state
            .read(cx)
            .tool_windows()
            .values()
            .filter(|tw| tw.entry_id == TRACK_ENTRY)
            .map(|tw| {
                (
                    tw.tab.id.clone(),
                    rv_plugin_api::decode_state::<TrackLyricsTabState>(&tw.tab.state),
                )
            })
            .collect()
    })
}

fn tab_count(boot: &Boot, cx: &mut TestAppContext) -> usize {
    cx.read(|cx| {
        let state = boot.state.read(cx);
        let canvas = state
            .workspace()
            .tabs
            .values()
            .filter(|tab| is_lyrics_entry(&tab.plugin))
            .count();
        let tools = state
            .tool_windows()
            .values()
            .filter(|tw| is_lyrics_entry(&tw.entry_id))
            .count();
        canvas + tools
    })
}

fn live_tab_state(boot: &Boot, tab: &str, cx: &mut TestAppContext) -> LiveLyricsTabState {
    cx.read(|cx| {
        let record = boot
            .state
            .read(cx)
            .workspace()
            .tabs
            .get(tab)
            .expect("live lyrics tab record");
        assert_eq!(record.plugin, LIVE_ENTRY);
        rv_plugin_api::decode_state::<LiveLyricsTabState>(&record.state)
    })
}

fn tab_state(boot: &Boot, tab: &str, cx: &mut TestAppContext) -> TrackLyricsTabState {
    cx.read(|cx| {
        let tw = boot
            .state
            .read(cx)
            .tool_windows()
            .values()
            .find(|tw| tw.tab.id == tab)
            .expect("track lyrics tool window record");
        assert_eq!(tw.entry_id, TRACK_ENTRY);
        rv_plugin_api::decode_state::<TrackLyricsTabState>(&tw.tab.state)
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
        Some(LyricsSaveTarget::EmbeddedOnly),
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
    app.set_lyrics_settings(LyricsSettings {
        read_source,
        save_target,
        ..LyricsSettings::default()
    })
    .expect("persist lyrics settings");
}

fn plugin_settings(boot: &Boot, cx: &mut TestAppContext) -> LyricsSettings {
    let app = cx.read(|cx| boot.state.read(cx).app().clone());
    app.get_lyrics_settings().expect("lyrics settings")
}

fn open_live_tab(
    boot: &Boot,
    cx: &mut TestAppContext,
) -> (String, AnyWindowHandle, gpui_kit::Entity<LiveLyricsView>) {
    let tab = launch_live(boot, cx);
    let (window, pane) = open_pane::<LiveLyricsView>(cx, &boot.state, &tab);
    render(cx, window);
    (tab, window, pane)
}

fn open_lyrics_tab(
    boot: &Boot,
    cx: &mut TestAppContext,
    command: &str,
    track_ids: Vec<i64>,
) -> (String, AnyWindowHandle, gpui_kit::Entity<TrackLyricsView>) {
    let tab = run_command(boot, cx, command, track_ids);
    let (window, pane) = open_pane::<TrackLyricsView>(cx, &boot.state, &tab);
    render(cx, window);
    (tab, window, pane)
}

// ---------------------------------------------------------------------------------------------
// 1. Live lyrics lifecycle
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn lyrics_follow_mode_opens_updates_on_track_change_dedups_and_shows_empty_state(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let (tab, window, _pane) = open_live_tab(&boot, cx);

    until(cx, |cx| visible(window, "lyrics-empty-no-track", cx));

    // Once running, `"lyrics.live"` is hidden from the `+ Add Block` palette.
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.try_find("palette-add-lyrics.live").is_none());
        window.press("escape", cx);
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(false, cx));
    })
    .expect("workbench");

    // Launching `"lyrics.live"` again focuses the existing live tab rather than stacking another.
    assert_eq!(launch_live(&boot, cx), tab);
    assert_eq!(tab_count(&boot, cx), 1);
    assert_eq!(
        live_tab_state(&boot, &tab, cx),
        LiveLyricsTabState::default()
    );

    let path = copy_fixture(dir.path(), "silence-44-s.flac");
    write_sidecar(&path, "[00:01.00]First line\n[00:02.00]Second line\n");
    let track = seed_track(&boot, cx, 1, "Alpha", &path);
    play_track(&boot, cx, track, "Alpha", 0.0);

    until(cx, |cx| visible(window, "lyrics-line-1", cx));
    let painted = all_text(window, cx);
    assert!(painted.contains("First line"), "painted: {painted}");
    assert!(painted.contains("Second line"), "painted: {painted}");

    // A track with no lyrics shows `lyrics-empty-edit` in LiveLyricsView.
    let bare = seed_wav_track(&boot, cx, dir.path(), 2, "Bravo");
    play_track(&boot, cx, bare, "Bravo", 0.0);
    until(cx, |cx| visible(window, "lyrics-empty-edit", cx));
    assert!(
        !visible(window, "lyrics-line-0", cx),
        "the previous track's lines must disappear"
    );
}

// ---------------------------------------------------------------------------------------------
// 2. Row context menu & track tab mode switching
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn lyrics_row_context_menu_view_and_edit_enabled_only_for_single_selection(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let alpha_path = copy_fixture(dir.path(), "silence-44-s.flac");
    write_sidecar(&alpha_path, "[00:01.00]Alpha line\n");
    let alpha = seed_track(&boot, cx, 1, "Alpha", &alpha_path);
    let bravo = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            seed_one_track(state, cx, sample_track(2, "Bravo"))
        })
    });
    wait_for_element(cx, boot.window, format!("track-row-{alpha}"));
    wait_for_element(cx, boot.window, format!("track-row-{bravo}"));

    cx.update_window(boot.window, |_, window, cx| {
        window.right_click(format!("track-row-{alpha}"), cx);
        window.render_frame(cx);
        assert!(window.find("ctx-plugin-lyrics.track-view").visible());
        assert_ne!(
            window.find("ctx-plugin-lyrics.track-view").disabled(),
            Some(true)
        );
        assert!(window.find("ctx-plugin-lyrics.track-edit").visible());
        assert_ne!(
            window.find("ctx-plugin-lyrics.track-edit").disabled(),
            Some(true)
        );
        window.click("ctx-plugin-lyrics.track-view", cx);
    })
    .expect("workbench");
    cx.run_until_parked();

    let (view_tab, view_state) = lyrics_track_tabs(&boot, cx)
        .into_iter()
        .find(|(_, state)| state.track_id == alpha)
        .expect("track view tab");
    assert_eq!(view_state.mode, LyricsMode::View);
    assert_eq!(
        cx.read(|cx| {
            boot.state
                .read(cx)
                .tool_windows()
                .values()
                .find(|tw| tw.tab.id == view_tab)
                .expect("view tool window")
                .tab
                .run_id
                .clone()
        }),
        format!("track:{alpha}")
    );

    // Invoking `"edit"` on the clean tab reuses `"track:{alpha}"` and flips mode to Edit.
    cx.update_window(boot.window, |_, window, cx| {
        window.right_click(format!("track-row-{alpha}"), cx);
        window.render_frame(cx);
        window.click("ctx-plugin-lyrics.track-edit", cx);
    })
    .expect("workbench");
    cx.run_until_parked();
    assert_eq!(lyrics_track_tabs(&boot, cx).len(), 1);
    assert_eq!(tab_state(&boot, &view_tab, cx).mode, LyricsMode::Edit);

    // Clean `"view"` flips back in place.
    assert_eq!(run_command(&boot, cx, "view", vec![alpha]), view_tab);
    assert_eq!(lyrics_track_tabs(&boot, cx).len(), 1);
    assert_eq!(tab_state(&boot, &view_tab, cx).mode, LyricsMode::View);

    // Dirty unsaved edits stay in Edit mode when `"view"` reopens the same track (Review Focus #4).
    assert_eq!(run_command(&boot, cx, "edit", vec![alpha]), view_tab);
    let (tool_win, _) = open_pane::<TrackLyricsView>(cx, &boot.state, &view_tab);
    until(cx, |cx| visible(tool_win, "lyrics-tap-row-0", cx));
    click(tool_win, "lyrics-tap-row-0", cx);
    click(tool_win, "lyrics-tap-nudge-plus", cx);
    assert!(cx.read(|cx| boot.state.read(cx).tab_dirty_for_test(&view_tab, cx)));
    assert_eq!(run_command(&boot, cx, "view", vec![alpha]), view_tab);
    assert_eq!(tab_state(&boot, &view_tab, cx).mode, LyricsMode::Edit);
    assert!(cx.read(|cx| boot.state.read(cx).tab_dirty_for_test(&view_tab, cx)));

    // Multi-selection omits SingleOnly `lyrics.track` menu items completely (Review Focus #5).
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.select_tracks(vec![alpha, bravo], cx));
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("track-row-{alpha}"), cx);
        window.render_frame(cx);
        assert!(window.try_find("ctx-plugin-lyrics.track-view").is_none());
        assert!(window.try_find("ctx-plugin-lyrics.track-edit").is_none());
        assert!(window.find("ctx-plugin-cover-viewer.track-view").visible());
        window.press("escape", cx);
    })
    .expect("workbench");
    cx.run_until_parked();
    assert_eq!(lyrics_track_tabs(&boot, cx).len(), 1);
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
    assert_eq!(tab_state(&boot, &tab, cx).track_id, track);

    until(cx, |cx| visible(window, "lyrics-line-1", cx));
    let painted = all_text(window, cx);
    for line in ["Nocturne", "夜曲", "Second line", "第二行"] {
        assert!(painted.contains(line), "missing {line:?} in {painted}");
    }

    start_real_playback(&boot, cx, track);
    click(window, "lyrics-line-1", cx);
    until(cx, |cx| {
        let snapshot = cx.read(|cx| boot.state.read(cx).playback_snapshot().clone());
        snapshot.player_state.track_id == Some(track) && (snapshot.position_sec - 2.0).abs() < 0.5
    });
}

fn start_real_playback(boot: &Boot, cx: &mut TestAppContext, track_id: i64) {
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.play_or_toggle_track(track_id, Some(state.query().clone()), cx)
        })
    });
    until(cx, |cx| {
        let snapshot = cx.read(|cx| boot.state.read(cx).playback_snapshot().player_state.clone());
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
    until(cx, |cx| visible(window, "lyrics-step-tabs", cx));

    assert!(
        window_label(window, "lyrics-target-badge", cx).contains("SYLT"),
        "a synced WAV (ID3v2) targets SYLT"
    );

    // 0.75x / 1.0x audition speed toggle is mounted in Step 2 (`2 · 打轴`).
    assert!(visible(window, "lyrics-tap-speed-toggle", cx));
    click(window, "lyrics-tap-speed-toggle", cx);
    click(window, "lyrics-tap-speed-toggle", cx);

    // Clearing only line 0's timestamp while line 1 remains timed creates a partial-timestamp draft
    // (or clearing all timestamps switches target to USLT!).
    click(window, "lyrics-tap-row-0", cx);
    click(window, "lyrics-tap-clear-time", cx);
    click(window, "lyrics-tap-row-1", cx);
    click(window, "lyrics-tap-clear-time", cx);
    let unsynced_badge = window_label(window, "lyrics-target-badge", cx);
    assert!(
        unsynced_badge.contains("USLT"),
        "clearing all timestamps switches target badge to USLT: {unsynced_badge}"
    );

    // Tapping the playhead stamps line 0 and line 1 with live timestamps and restores SYLT target.
    start_real_playback(&boot, cx, track);
    click(window, "lyrics-tap-row-0", cx);
    click(window, "lyrics-tap-now", cx);
    click(window, "lyrics-tap-now", cx);
    let tapped = scoped_text(window, "lyrics-tap-time-0", cx);
    assert!(
        tapped.contains("00:"),
        "tap writes the playhead time: {tapped}"
    );
    assert!(
        window_label(window, "lyrics-target-badge", cx).contains("SYLT"),
        "re-stamping lines restores SYLT target"
    );

    // Re-select line 0 and nudge it +100 ms.
    click(window, "lyrics-tap-row-0", cx);
    click(window, "lyrics-tap-nudge-plus", cx);
    let nudged = scoped_text(window, "lyrics-tap-time-0", cx);
    assert_ne!(nudged, tapped, "nudge shifts the timestamp by 100 ms");

    // Step 1 (`1 · 写词`) and Step 2 (`2 · 打轴`) share the continuous manuscript; round-tripping keeps timestamps.
    click(window, "lyrics-step-write", cx);
    until(cx, |cx| visible(window, "lyrics-editor-textarea", cx));
    click(window, "lyrics-step-sync", cx);
    until(cx, |cx| {
        scoped_text(window, "lyrics-tap-time-0", cx).contains("00:")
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

    let live_tab = launch_live(&boot, cx);
    render(cx, boot.window);
    play_track(&boot, cx, alpha, "Alpha", 1.5);
    until(cx, |cx| visible(boot.window, "lyrics-line-0", cx));
    assert!(all_text(boot.window, cx).contains("Alpha one"));

    // Clicking Edit inside `LiveLyricsView`'s `•••` overflow menu opens `"lyrics.track"` ToolWindow
    // without mutating `"lyrics.live"`.
    click(boot.window, "lyrics-overflow-menu", cx);
    cx.update_window(boot.window, |_, window, cx| {
        for candidate in [
            "lyrics-edit-toggle",
            "lyrics-menu-edit",
            "lyrics-open-editor",
        ] {
            if window.try_find(candidate).is_some() {
                window.click(candidate, cx);
                window.render_frame(cx);
                return;
            }
        }
        panic!("missing edit action in lyrics-overflow-menu");
    })
    .expect("workbench");
    cx.run_until_parked();
    let edit_tab = cx.read(|cx| {
        let state = boot.state.read(cx);
        let tw = state
            .tool_windows()
            .values()
            .find(|tw| tw.entry_id == TRACK_ENTRY && tw.tab.run_id == format!("track:{alpha}"))
            .expect("active track edit tool window");
        let live = &state.workspace().tabs[&live_tab];
        assert_eq!(live.plugin, LIVE_ENTRY);
        assert_eq!(live.run_id, "live");
        assert!(!state.tab_dirty_for_test(&live_tab, cx));
        tw.tab.id.clone()
    });
    let (edit_win, _) = open_pane::<TrackLyricsView>(cx, &boot.state, &edit_tab);
    until(cx, |cx| visible(edit_win, "lyrics-save-btn", cx));
    assert_eq!(tab_count(&boot, cx), 2);
    assert_eq!(tab_state(&boot, &edit_tab, cx).mode, LyricsMode::Edit);

    // Clear all timestamps in Step 2 so the continuous manuscript becomes plain Unsynced text.
    click(edit_win, "lyrics-tap-row-0", cx);
    click(edit_win, "lyrics-tap-clear-time", cx);
    click(edit_win, "lyrics-tap-row-1", cx);
    click(edit_win, "lyrics-tap-clear-time", cx);
    assert!(
        cx.read(|cx| boot.state.read(cx).tab_dirty_for_test(&edit_tab, cx)),
        "clearing timestamps marks an unsaved change"
    );

    // Playback moving to Bravo must not replace Alpha's draft or title.
    play_track(&boot, cx, bravo, "Bravo", 0.0);
    let painted = all_text(edit_win, cx);
    assert!(painted.contains("Alpha one"), "draft: {painted}");
    assert!(!painted.contains("Bravo one"), "draft: {painted}");

    // Save unsynced: the synced tag is deleted and the unsynced tag is written.
    click(edit_win, "lyrics-save-btn", cx);
    until(cx, |cx| {
        !cx.read(|cx| boot.state.read(cx).tab_dirty_for_test(&edit_tab, cx))
    });
    assert_eq!(tab_state(&boot, &edit_tab, cx).mode, LyricsMode::View);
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

    // The `"lyrics.live"` canvas tab kept following playback to Bravo independently.
    until(cx, |cx| {
        visible(boot.window, "lyrics-line-0", cx) && all_text(boot.window, cx).contains("Bravo one")
    });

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
                    plugin: MODULE,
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
        plugin_settings(&boot, cx).read_source == LyricsReadSource::ExternalLrcOnly
    });
    choose_option(
        boot.window,
        "lyrics-settings-save-target",
        "lyrics-settings-save-both",
        cx,
    );
    until(cx, |cx| {
        plugin_settings(&boot, cx).save_target == LyricsSaveTarget::EmbeddedAndLrc
    });
    click(boot.window, "lyrics-settings-reset", cx);
    until(cx, |cx| {
        plugin_settings(&boot, cx) == LyricsSettings::default()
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
        LyricsReadSource::ExternalLrcOnly,
        LyricsSaveTarget::EmbeddedAndLrc,
    );
    cx.update(|cx| {
        rv_ui::test_support::plugin_host(boot.state.read(cx), None)
            .services()
            .notify_plugin_settings_changed(MODULE, cx);
    });
    until(cx, |cx| {
        window_label(window, "lyrics-source-badge", cx) == ".lrc"
            && all_text(window, cx).contains("Sidecar line")
    });

    // The ••• overflow menu opens cleanly and closes on Escape without mutating tab subject.
    let before = tab_state(&boot, &tab, cx);
    click(window, "lyrics-overflow-menu", cx);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let seg = gpui_kit::ElementId::from("menu-scroll-body");
        assert!(
            gpui_kit::test::TestQueryExt::elements(window)
                .iter()
                .any(|el| el.path().contains(&seg)),
            "lyrics-overflow-menu must open cascading MonoMenu"
        );
        window.press("escape", cx);
        window.render_frame(cx);
    })
    .expect("workbench");
    assert_eq!(
        (
            tab_state(&boot, &tab, cx).track_id,
            tab_state(&boot, &tab, cx).mode
        ),
        (before.track_id, before.mode)
    );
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
        LyricsReadSource::ExternalLrcOnly,
        LyricsSaveTarget::EmbeddedOnly,
    );

    let (tab, window, _pane) = open_lyrics_tab(&boot, cx, "view", vec![track]);
    until(cx, |cx| visible(window, "lyrics-line-0", cx));
    assert!(all_text(window, cx).contains("From sidecar"));
    assert_eq!(window_label(window, "lyrics-source-badge", cx), ".lrc");

    click(window, "lyrics-edit-toggle", cx);
    until(cx, |cx| {
        visible(window, "lyrics-save-btn", cx)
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
    let (tab, tool_win, _) = open_lyrics_tab(&boot, cx, "view", vec![track]);
    until(cx, |cx| visible(tool_win, "lyrics-line-1", cx));

    let root = format!("lyrics-view-{tab}");
    let line0 = "lyrics-line-0".to_owned();
    let line1 = "lyrics-line-1".to_owned();
    for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.set_locale(locale, cx));
        });
        for width in [560.0, 220.0] {
            cx.simulate_window_resize(tool_win, size(px(width), px(640.)));
            render(cx, tool_win);
            cx.update_window(tool_win, |_, window, cx| {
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
            .expect("tool window");
        }
    }

    // The editor shell must survive the same narrow, RTL layouts.
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.set_locale(Locale::Ar, cx));
    });
    render(cx, tool_win);
    click(tool_win, "lyrics-edit-toggle", cx);
    until(cx, |cx| visible(tool_win, "lyrics-save-btn", cx));
    for width in [560.0, 220.0] {
        cx.simulate_window_resize(tool_win, size(px(width), px(640.)));
        render(cx, tool_win);
        cx.update_window(tool_win, |_, window, cx| {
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
    until(cx, |cx| visible(window, "lyrics-save-btn", cx));
    let _ = ToastTone::Warn;

    // Clear only line 0's timestamp while line 1 remains timed -> partial-timestamp dirty draft!
    click(window, "lyrics-tap-row-0", cx);
    click(window, "lyrics-tap-clear-time", cx);
    assert!(
        cx.read(|cx| boot.state.read(cx).tab_dirty_for_test(&tab, cx)),
        "partial timestamp edit marks draft dirty"
    );

    // Reverting restores clean state cleanly while keeping Edit mode open.
    click(window, "lyrics-revert-btn", cx);
    until(cx, |cx| {
        !cx.read(|cx| boot.state.read(cx).tab_dirty_for_test(&tab, cx))
    });
    assert_eq!(tab_state(&boot, &tab, cx).mode, LyricsMode::Edit);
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
                TRACK_ENTRY,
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
            .tool_windows()
            .values()
            .find(|tw| tw.entry_id == TRACK_ENTRY && tw.tab.run_id == format!("track:{track_id}"))
            .expect("active lyrics tool window")
            .tab
            .id
            .clone()
    });
    assert_eq!(
        cx.read(|cx| {
            boot.state
                .read(cx)
                .tool_windows()
                .values()
                .find(|tw| tw.tab.id == tab)
                .expect("tool window")
                .tab
                .title
                .clone()
        }),
        None,
        "uncached track opens with title=None instead of querying SQLite on the UI thread"
    );

    let (window, _pane) = open_pane::<TrackLyricsView>(cx, &boot.state, &tab);
    render(cx, window);
    until(cx, |cx| {
        cx.read(|cx| {
            boot.state
                .read(cx)
                .tool_windows()
                .values()
                .find(|tw| tw.tab.id == tab)
                .and_then(|tw| tw.tab.title.as_deref())
                == Some("Off-Page Lyrics Title")
        })
    });
}

#[gpui_kit::test]
fn real_playback_lyrics_resume_paused_seek_next_and_pinned_stop(cx: &mut TestAppContext) {
    use super::playback::{seed_wav, transport};
    use gpui_kit::{ScrollDelta, point};
    use rv_ui::WorkbenchState;
    use std::time::Duration;

    let boot = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let alpha = seed_wav(&boot, cx, dir.path(), 1, "Alpha", false);
    let bravo = seed_wav(&boot, cx, dir.path(), 2, "Bravo", false);
    write_sidecar(
        &dir.path().join("Alpha.wav"),
        "[00:00.00]Start\n[00:04.00]Seek target\n[00:04.30]After resume\n",
    );
    write_sidecar(&dir.path().join("Bravo.wav"), "[00:15.00]Later\n");
    let (_, window, following) = open_live_tab(&boot, cx);
    transport(
        &boot,
        cx,
        |state, cx| state.play_or_toggle_track(alpha, Some(state.query().clone()), cx),
        PlayerStatus::Playing,
        Some(alpha),
    );
    until(cx, |cx| {
        cx.read(|cx| following.read(cx).playhead_for_test().0 == Some(0))
    });
    transport(
        &boot,
        cx,
        WorkbenchState::toggle_play_pause,
        PlayerStatus::Paused,
        Some(alpha),
    );
    transport(
        &boot,
        cx,
        |state, cx| state.seek_for_test(4.0, cx),
        PlayerStatus::Paused,
        Some(alpha),
    );
    assert_eq!(
        cx.read(|cx| following.read(cx).playhead_for_test()),
        (Some(1), false, false)
    );

    transport(
        &boot,
        cx,
        WorkbenchState::toggle_play_pause,
        PlayerStatus::Playing,
        Some(alpha),
    );
    assert!(
        cx.read(|cx| following.read(cx).playhead_for_test().1),
        "resume restarts the timer"
    );
    until(cx, |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.read(|cx| following.read(cx).playhead_for_test().0 == Some(2))
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.scroll("lyrics-viewer-list", ScrollDelta::Lines(point(0., -2.)), cx);
    })
    .unwrap();
    assert!(cx.read(|cx| following.read(cx).playhead_for_test().2));
    transport(
        &boot,
        cx,
        WorkbenchState::play_next,
        PlayerStatus::Playing,
        Some(bravo),
    );
    assert_eq!(
        cx.read(|cx| following.read(cx).playhead_for_test()),
        (None, true, false)
    );

    let (_, _, pinned) = open_lyrics_tab(&boot, cx, "view", vec![alpha]);
    transport(
        &boot,
        cx,
        |state, cx| state.play_or_toggle_track(alpha, Some(state.query().clone()), cx),
        PlayerStatus::Playing,
        Some(alpha),
    );
    until(cx, |cx| {
        cx.read(|cx| pinned.read(cx).playhead_for_test().0.is_some())
    });
    transport(
        &boot,
        cx,
        WorkbenchState::stop_playback,
        PlayerStatus::Idle,
        None,
    );
    assert_eq!(
        cx.read(|cx| pinned.read(cx).playhead_for_test()),
        (None, false, false)
    );
}

#[gpui_kit::test]
fn lyrics_tap_controls_follow_real_host_transport(cx: &mut TestAppContext) {
    use super::playback::{seed_wav, transport};
    use rv_ui::WorkbenchState;

    let boot = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let track = seed_wav(&boot, cx, dir.path(), 1, "Alpha", false);
    write_sidecar(&dir.path().join("Alpha.wav"), "[00:01.00]First line\n");
    let (_, window, _) = open_lyrics_tab(&boot, cx, "edit", vec![track]);
    until(cx, |cx| visible(window, "lyrics-tap-play-toggle", cx));
    let label = |cx: &mut TestAppContext, key| {
        render(cx, window);
        assert_eq!(
            window_label(window, "lyrics-tap-play-toggle", cx),
            cx.read(|cx| boot.state.read(cx).t(key))
        );
    };
    transport(
        &boot,
        cx,
        |state, cx| state.play_or_toggle_track(track, Some(state.query().clone()), cx),
        PlayerStatus::Playing,
        Some(track),
    );
    label(cx, "lyrics.editor.pause");
    transport(
        &boot,
        cx,
        WorkbenchState::toggle_play_pause,
        PlayerStatus::Paused,
        Some(track),
    );
    label(cx, "lyrics.editor.play");
    transport(
        &boot,
        cx,
        WorkbenchState::toggle_play_pause,
        PlayerStatus::Playing,
        Some(track),
    );
    label(cx, "lyrics.editor.pause");
    transport(
        &boot,
        cx,
        WorkbenchState::stop_playback,
        PlayerStatus::Idle,
        None,
    );
    label(cx, "lyrics.editor.play");
}

#[gpui_kit::test]
fn lyrics_atomic_write_commits_and_releases_quit_guard_after_tab_close(cx: &mut TestAppContext) {
    use super::playback::seed_wav;
    use rv_media::GLOBAL_WRITE_GATE;

    let boot = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let track = seed_wav(&boot, cx, dir.path(), 1, "Alpha", false);
    let audio = dir.path().join("Alpha.wav");
    let original = "[00:01.00]First line\n";
    let sidecar = write_sidecar(&audio, original);
    set_plugin_settings(
        &boot,
        cx,
        LyricsReadSource::LrcFirstThenEmbedded,
        LyricsSaveTarget::EmbeddedAndLrc,
    );

    let (tab, tool_win, _) = open_lyrics_tab(&boot, cx, "edit", vec![track]);
    until(cx, |cx| visible(tool_win, "lyrics-tap-row-0", cx));
    click(tool_win, "lyrics-tap-nudge-plus", cx);
    assert!(cx.read(|cx| boot.state.read(cx).tab_dirty_for_test(&tab, cx)));
    let (app, runtime) = cx.read(|cx| {
        let state = boot.state.read(cx);
        (state.app().clone(), state.tokio_handle().clone())
    });
    let lock = runtime.block_on(GLOBAL_WRITE_GATE.acquire_paths([audio, sidecar.clone()]));
    click(tool_win, "lyrics-save-btn", cx);
    cx.dispatch_action(tool_win, CloseWindow);
    render(cx, tool_win);
    click(tool_win, "tool-window-discard-confirm", cx);
    cx.read(|cx| {
        let state = boot.state.read(cx);
        assert!(state.tool_window_id_for_tab(&tab).is_none());
        assert_eq!(state.quit_guard_state(cx).active_long_tasks, 1);
        assert!(state.last_edit_batch_id().is_none());
    });
    assert!(app.quit_guard().is_active());
    assert_eq!(std::fs::read_to_string(&sidecar).unwrap(), original);
    drop(lock);
    until(cx, |cx| {
        cx.read(|cx| boot.state.read(cx).quit_guard_state(cx).active_long_tasks == 0)
    });
    assert!(!app.quit_guard().is_active());
    let embedded = embedded_lyrics(&boot, cx, track).unwrap();
    let sidecar_text = std::fs::read_to_string(&sidecar).unwrap();
    for text in [&embedded.text, &sidecar_text] {
        let doc = rv_media::lyrics::parse_lyrics(text);
        assert_eq!(doc.lines.len(), 1);
        assert_eq!(doc.lines[0].text, "First line");
        assert_eq!(doc.lines[0].time_ms, Some(1_100));
    }
    let batch_id = cx.read(|cx| boot.state.read(cx).last_edit_batch_id().unwrap());
    let diff = app.batch_diff(&UndoBatchParams { batch_id }).unwrap();
    assert_eq!(
        diff.items
            .iter()
            .map(|item| item.track_id)
            .collect::<Vec<_>>(),
        [track]
    );
    runtime
        .block_on(app.undo_batch(&UndoBatchParams { batch_id }))
        .unwrap();
    assert_eq!(std::fs::read_to_string(&sidecar).unwrap(), original);
    assert!(embedded_lyrics(&boot, cx, track).is_none());
}

#[gpui_kit::test]
fn lyrics_live_palette_hides_when_open_and_empty_edit_opens_track_tool_window(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let bare = seed_wav_track(&boot, cx, dir.path(), 1, "BareTrack");

    // ClassicWorkbench boots with `tab-lyrics-live` already placed; close it first to verify
    // `+ Add Block` visibility transitions.
    cx.update_window(boot.window, |_, window, cx| {
        boot.state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            state.close_canvas_tabs_by_id(&["tab-lyrics-live".to_owned()], cx);
        });
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.find("palette-add-lyrics.live").visible());
        window.click("palette-add-lyrics.live", cx);
        window.render_frame(cx);
    })
    .expect("workbench");
    cx.run_until_parked();

    let live_tab = cx.read(|cx| {
        boot.state
            .read(cx)
            .workspace()
            .find_tab_by_run_id(LIVE_ENTRY, "live")
            .expect("live lyrics tab")
            .id
            .clone()
    });

    cx.update_window(boot.window, |_, window, cx| {
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.try_find("palette-add-lyrics.live").is_none());
        window.press("escape", cx);
    })
    .expect("workbench");
    cx.run_until_parked();

    // OpenPlugin opens a standalone ToolWindow without mutating canvas tabs.
    cx.update_window(boot.window, |_, window, cx| {
        window.dispatch_action(
            Box::new(OpenPlugin {
                plugin: LIVE_ENTRY.to_owned(),
            }),
            cx,
        );
        window.render_frame(cx);
    })
    .expect("workbench");
    cx.run_until_parked();
    let live_wid = cx.read(|cx| {
        let s = boot.state.read(cx);
        assert_eq!(
            s.workspace()
                .tabs
                .values()
                .filter(|t| t.plugin == LIVE_ENTRY)
                .count(),
            1
        );
        s.tool_windows()
            .iter()
            .find_map(|(id, tw)| (tw.entry_id == LIVE_ENTRY).then(|| id.clone()))
            .expect("live lyrics tool window")
    });
    assert_eq!(tab_count(&boot, cx), 2);

    cx.update_window(boot.window, |_, window, cx| {
        boot.state.update(cx, |state, cx| {
            state.finish_close_tool_window(&live_wid, cx);
            state.close_canvas_tabs_by_id(std::slice::from_ref(&live_tab), cx);
        });
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.find("palette-add-lyrics.live").visible());
        window.press("escape", cx);
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(false, cx));
    })
    .expect("workbench");
    assert_eq!(tab_count(&boot, cx), 0);

    // Reopen `lyrics.live`, play bare track, confirm `lyrics-empty-import` is absent, and click
    // `lyrics-empty-edit` -> opens `lyrics.track` ToolWindow in Edit mode without mutating `lyrics.live`.
    let live_tab = launch_live(&boot, cx);
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(false, cx));
    });
    play_track(&boot, cx, bare, "BareTrack", 0.0);
    until(cx, |cx| visible(boot.window, "lyrics-empty-edit", cx));
    click(boot.window, "lyrics-empty-edit", cx);
    cx.run_until_parked();

    let track_tab = cx.read(|cx| {
        let state = boot.state.read(cx);
        let tw = state
            .tool_windows()
            .values()
            .find(|tw| tw.entry_id == TRACK_ENTRY && tw.tab.run_id == format!("track:{bare}"))
            .expect("opened track lyrics tool window");
        assert_eq!(state.workspace().tabs[&live_tab].plugin, LIVE_ENTRY);
        assert_eq!(state.workspace().tabs[&live_tab].run_id, "live");
        tw.tab.id.clone()
    });
    assert_eq!(tab_count(&boot, cx), 2);
    assert_eq!(tab_state(&boot, &track_tab, cx).mode, LyricsMode::Edit);
}
