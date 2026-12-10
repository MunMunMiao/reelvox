//! Integration tests for `rv-plugin-player` inside the modular canvas workbench.

use gpui_kit::AppContext;
use gpui_kit::test::TestWindowExt;
use rv_audio::{PlayerStateSnapshot, PlayerStatus};
use rv_core::{LayoutPresetId, Locale, PlaybackMode, WorkspaceState};
use rv_plugin_player::test_support::ID as PLAYER_PLUGIN;
use rv_ui::test_support::{
    Boot, boot, painted_under, render, sample_track, seed_one_track, seed_tracks, until,
    wait_for_element,
};
use rv_ui::ui_tree_audit::{assert_no_unexpected_text_overlap, assert_within_viewport};

#[gpui_kit::test]
fn player_singleton_canvas_block_switches_bar_and_card_layouts(cx: &mut gpui_kit::TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    render(cx, window);

    // ClassicWorkbench places player at `(0, 14, 24, 2)` -> Bar layout.
    cx.update_window(window, |_, window, cx| {
        assert!(window.find("player-root").visible());
        assert!(window.find("player-bar-layout").visible());
        assert!(window.try_find("player-card-layout").is_none());

        // Singleton "player" hides from Edit Mode Add Block while mounted.
        state.update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.try_find("palette-add-player").is_none());
        window.press("escape", cx);
        window.click("titlebar-finish-editing", cx);
    })
    .unwrap();

    // PureListening places player at `(0, 0, 9, 12)` -> Vertical Vinyl Deck Card layout.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.apply_synced_workspace(
                WorkspaceState::from_preset(LayoutPresetId::PureListening),
                "test-pure",
                cx,
            );
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.find("player-root").visible());
        assert!(window.find("player-card-layout").visible());
        assert!(window.try_find("player-bar-layout").is_none());
        assert!(window.find("player-cover-frame").visible());
    })
    .unwrap();

    // Closing player restores "player" in Edit Mode Add Block; re-adding restores player-root.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.close_canvas_tabs_by_id(&["tab-player-live".to_owned()], cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find("player-root").is_none());
        state.update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.find("palette-add-player").visible());
        window.click("palette-add-player", cx);
        window.render_frame(cx);
        window.click("titlebar-finish-editing", cx);
    })
    .unwrap();
    cx.run_until_parked();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(window.find("player-root").visible());
        assert!(
            state
                .read(cx)
                .workspace()
                .tabs
                .values()
                .any(|tab| tab.plugin == PLAYER_PLUGIN)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn player_transport_controls_mode_mute_and_error_dismiss_sync_workbench(
    cx: &mut gpui_kit::TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let row = state.track_by_id(ids[0]).cloned();
            state.set_playback_preview(
                PlayerStateSnapshot {
                    status: PlayerStatus::Playing,
                    track_id: Some(ids[0]),
                    duration: 180.0,
                    current_time: 42.0,
                    volume: 0.75,
                    ..Default::default()
                },
                row,
                cx,
            );
        });
    });
    wait_for_element(cx, window, "player-title".into());

    cx.update_window(window, |_, window, cx| {
        assert!(window.find("player-title").visible());
        assert!(window.find("player-play-pause").visible());
        assert!(window.find("player-stop").visible());
        assert!(window.find("player-next").visible());
        assert!(window.find("player-previous").visible());
        window.click("playback-mode-trigger", cx);
        window.click("player-mute", cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.read(|cx| {
            let snap = state.read(cx).app().playback().snapshot();
            snap.player_state.mode != PlaybackMode::Sequential && snap.player_state.muted
        })
    });

    // Missing-file playback error displays alert banner inside player and dismisses cleanly.
    let dir = tempfile::tempdir().unwrap();
    let missing_path = dir.path().join("missing-player.wav");
    rv_ui::test_support::write_wav(&missing_path);
    let missing_id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut track = sample_track(99, "Missing Audio");
            track.path = missing_path.display().to_string();
            seed_one_track(state, cx, track)
        })
    });
    std::fs::remove_file(&missing_path).unwrap();
    cx.read(|cx| {
        state
            .read(cx)
            .app()
            .playback()
            .play_or_toggle_track(missing_id, None);
    });
    wait_for_element(cx, window, "player-error".into());
    cx.update_window(window, |_, window, cx| {
        assert!(window.find("player-error").visible());
        window.click("player-error-dismiss", cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.read(|cx| {
            state
                .read(cx)
                .app()
                .playback()
                .snapshot()
                .player_state
                .error_message
                .is_none()
        })
    });
}

#[gpui_kit::test]
fn player_bar_and_card_preserve_rtl_containment_and_no_text_overlap(
    cx: &mut gpui_kit::TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let row = state.track_by_id(ids[0]).cloned();
            state.set_playback_preview(
                PlayerStateSnapshot {
                    status: PlayerStatus::Playing,
                    track_id: Some(ids[0]),
                    duration: 215.0,
                    current_time: 64.0,
                    volume: 0.80,
                    ..Default::default()
                },
                row,
                cx,
            );
        });
    });

    const TRANSPORT_ORDER: [&str; 5] = [
        "playback-mode-trigger",
        "player-previous",
        "player-play-pause",
        "player-next",
        "player-stop",
    ];

    for (preset, layout_id) in [
        (LayoutPresetId::ClassicWorkbench, "player-bar-layout"),
        (LayoutPresetId::PureListening, "player-card-layout"),
    ] {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.apply_synced_workspace(WorkspaceState::from_preset(preset), "test", cx);
            });
        });
        for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
            cx.update(|cx| {
                state.update(cx, |state, cx| state.set_locale(locale, cx));
            });
            render(cx, window);
            cx.update_window(window, |_, window, _| {
                assert!(window.find(layout_id).visible());
                assert_within_viewport(window, &["player-root", layout_id]);
                assert_no_unexpected_text_overlap(window, Some("player-root"));

                // Symmetric 5-button transport: strictly monotonic LTR, mirrored in RTL.
                let xs: Vec<f32> = TRANSPORT_ORDER
                    .iter()
                    .map(|id| f32::from(window.find(*id).bounds().origin.x))
                    .collect();
                for pair in xs.windows(2) {
                    if locale == Locale::Ar {
                        assert!(
                            pair[1] < pair[0],
                            "{preset:?} {locale} transport must mirror, got {xs:?}"
                        );
                    } else {
                        assert!(
                            pair[1] > pair[0],
                            "{preset:?} {locale} transport must ascend, got {xs:?}"
                        );
                    }
                }
            })
            .unwrap();
        }
    }
}

#[gpui_kit::test]
fn player_shows_separate_audio_specs_in_spacious_presets_and_omits_queue(
    cx: &mut gpui_kit::TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    let mut track = sample_track(99, "High-Res Master");
    track.codec = "flac".into();
    track.container = "flac".into();
    track.bit_depth = Some(24);
    track.sample_rate = Some(48_000);
    track.bitrate = Some(1753);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let id = seed_one_track(state, cx, track);
            let row = state.track_by_id(id).cloned().unwrap();
            assert_eq!(row.sample_rate, Some(48_000));
            assert_eq!(row.bitrate, Some(1753));
            state.set_playback_preview(
                PlayerStateSnapshot {
                    status: PlayerStatus::Playing,
                    track_id: Some(id),
                    duration: 240.0,
                    current_time: 12.0,
                    volume: 0.80,
                    ..Default::default()
                },
                Some(row),
                cx,
            );
        });
    });
    wait_for_element(cx, window, "player-title".into());

    for (preset, layout_id) in [
        (LayoutPresetId::ClassicWorkbench, "player-bar-layout"),
        (LayoutPresetId::PureListening, "player-card-layout"),
    ] {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.apply_synced_workspace(WorkspaceState::from_preset(preset), "test", cx);
            });
        });
        wait_for_element(cx, window, layout_id.into());
        wait_for_element(cx, window, "player-title".into());
        cx.update_window(window, |_, window, _| {
            assert!(window.find(layout_id).visible());
            assert_within_viewport(window, &["player-root", layout_id]);
            let title = window.find("player-title");
            let title_label = title.label().unwrap_or("");
            assert!(
                title_label.contains("High-Res Master"),
                "missing track title on player-title: {title_label}"
            );

            // Separate format/depth/rate/bitrate pills, never one merged summary string.
            for (id, expected) in [
                ("player-spec-format", "FLAC"),
                ("player-spec-bit-depth", "24-bit"),
                ("player-spec-sample-rate", "48 kHz"),
                ("player-spec-bitrate", "1753 kbps"),
            ] {
                let badge = window
                    .try_find(id)
                    .unwrap_or_else(|| panic!("{preset:?} must render {id}"));
                assert!(badge.visible(), "{preset:?} {id} must be visible");
                assert_eq!(badge.label(), Some(expected), "{preset:?} {id}");
            }

            assert!(
                window.try_find("player-volume-percent").is_none(),
                "{preset:?} must not render a permanent volume percentage"
            );
            assert_no_unexpected_text_overlap(window, Some("player-root"));

            let painted = painted_under(window, "player-root");
            let painted_lower = painted.to_ascii_lowercase();
            assert!(
                !painted.contains("1/1")
                    && !painted.contains("队列")
                    && !painted_lower.contains("queue"),
                "{preset:?} must not render queue counters: {painted}"
            );

            if layout_id == "player-bar-layout" {
                // The trailing volume control hugs the bar's trailing padding; a capped
                // center transport must never leave it bunched mid-row.
                let root = window.find("player-root").bounds();
                let volume = window.find("player-volume").bounds();
                let trailing_gap = f32::from(root.right() - volume.right());
                assert!(
                    (12.0..=20.0).contains(&trailing_gap),
                    "{preset:?} player-volume must hug the trailing padding, gap {trailing_gap}px"
                );
            }
        })
        .unwrap();
    }
}
