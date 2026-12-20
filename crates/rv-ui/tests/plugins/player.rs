//! Integration tests for `rv-plugin-player` inside the modular canvas workbench.

use gpui_kit::AppContext;
use gpui_kit::test::TestWindowExt;
use rv_audio::{PlayerStateSnapshot, PlayerStatus};
use rv_core::{BitPerfectLockReason, LayoutPresetId, Locale, PlaybackMode, WorkspaceState};
use rv_plugin_player::test_support::ID as PLAYER_PLUGIN;
use rv_ui::test_support::{
    Boot, boot, create_plugin_pane, painted_under, render, sample_track, seed_one_track,
    seed_tracks, until, wait_for_element,
};
use rv_ui::ui_tree_audit::{
    assert_no_unexpected_text_overlap, assert_visible_not_clipped, assert_within_viewport,
};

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
            state.set_editing_layout(true, cx);
            state.close_canvas_tabs_by_id(&["tab-player-live".to_owned()], cx);
            state.set_editing_layout(false, cx);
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
            let title_text = painted_under(window, "player-title");
            assert!(
                title_text.contains("High-Res Master"),
                "missing track title on player-title: {title_text}"
            );

            // UI v2 permanently removed inline audio spec badges & signal-path trigger from player
            // (signal chain lives exclusively in the permanent 24px bottom StatusFooter).
            for removed_id in [
                "player-spec-format",
                "player-spec-bit-depth",
                "player-spec-sample-rate",
                "player-spec-bitrate",
                "player-signal-path-trigger",
                "player-signal-path-popover",
            ] {
                assert!(
                    window.try_find(removed_id).is_none(),
                    "{preset:?} must omit retired {removed_id}"
                );
            }
            assert!(
                window.find("status-footer").visible()
                    && window.find("status-signal-chain-trigger").visible(),
                "workbench must mount 24px StatusFooter with borderless signal chain trigger"
            );

            if window.try_find("player-volume-inline").is_some() {
                assert!(
                    window.find("player-volume-percent").visible(),
                    "{preset:?} must render live tabular volume percentage inside the recessed pill"
                );
            }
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
                // The trailing recessed volume pill hugs the bar's trailing padding; a capped
                // center transport must never leave it bunched mid-row.
                let root = window.find("player-root").bounds();
                let volume = window.find("player-volume-inline").bounds();
                let trailing_gap = f32::from(root.right() - volume.right());
                assert!(
                    (12.0..=20.0).contains(&trailing_gap),
                    "{preset:?} player-volume-inline must hug the trailing padding, gap {trailing_gap}px"
                );
            }
        })
        .unwrap();
    }
}

struct IsolatedPlayerHarness {
    view: gpui_kit::AnyView,
    pane: Option<gpui_kit::Size<gpui_kit::Pixels>>,
}

impl gpui_kit::Render for IsolatedPlayerHarness {
    fn render(
        &mut self,
        _window: &mut gpui_kit::Window,
        _cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        use gpui_kit::{ParentElement as _, Styled as _, div};
        match self.pane {
            Some(pane) => div().size_full().flex().flex_col().justify_end().child(
                div()
                    .w(pane.width)
                    .h(pane.height)
                    .flex_shrink_0()
                    .child(self.view.clone()),
            ),
            None => div().size_full().child(self.view.clone()),
        }
    }
}

#[gpui_kit::test]
fn status_footer_signal_chain_popover_opens_closes_and_launches_decoupled_dsp_window(
    cx: &mut gpui_kit::TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    render(cx, window);

    // 1. Permanent 24px bottom StatusFooter mounts borderless live signal chain without prefix label.
    cx.update_window(window, |_, window, cx| {
        let footer = window.find("status-footer");
        assert!(footer.visible());
        assert_eq!(footer.bounds().size.height, gpui_kit::px(24.0));
        assert!(window.try_find("player-signal-path-trigger").is_none());
        assert!(window.try_find("status-signal-chain-popover").is_none());

        let text = painted_under(window, "status-signal-chain-trigger");
        assert!(
            !text.is_empty() && !text.contains("信号链路") && !text.contains("Signal Path:"),
            "status-signal-chain-trigger must render borderless summary without prefix label: {text}"
        );

        // Clicking opens the unified upward `信号链` AnchoredPopover.
        window.click("status-signal-chain-trigger", cx);
        window.render_frame(cx);
        assert!(window.find("status-signal-chain-popover").visible());
        assert!(window.find("status-signal-quality-badge").visible());
        assert!(window.find("status-configure-dsp-btn").visible());
    })
    .unwrap();

    // 2. Clean containment & zero text overlap across en-US, zh-Hans, and RTL ar while popover is open.
    for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
        cx.update(|cx| {
            state.update(cx, |state, cx| state.set_locale(locale, cx));
        });
        render(cx, window);
        cx.update_window(window, |_, window, _| {
            assert!(window.find("status-signal-chain-popover").visible());
            assert_within_viewport(
                window,
                &["status-footer", "status-signal-chain-popover-body"],
            );
            assert_no_unexpected_text_overlap(window, Some("status-signal-chain-popover-body"));
        })
        .unwrap();
    }

    // 3. Clicking `配置 DSP…` closes the popover and opens decoupled `dsp.window` without disturbing main canvas!
    let canvas_before = cx.read(|cx| state.read(cx).workspace().items.clone());
    cx.update_window(window, |_, window, cx| {
        window.click("status-configure-dsp-btn", cx);
        window.render_frame(cx);
        assert!(window.try_find("status-signal-chain-popover").is_none());
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        let s = state.read(cx);
        assert_eq!(s.workspace().items, canvas_before);
        assert!(
            s.tool_windows()
                .values()
                .any(|tw| tw.entry_id == "dsp.window"),
            "clicking Configure DSP… must open decoupled dsp.window"
        );
    });
}

#[gpui_kit::test]
fn player_slim_bar_320x56_and_medium_bar_440x80_respect_clean_rtl_bounds(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::{px, size};

    let Boot { state, .. } = boot(cx);
    let mut track = sample_track(102, "Responsive Deck Track");
    track.codec = "flac".into();
    track.container = "flac".into();
    track.bit_depth = Some(24);
    track.sample_rate = Some(96_000);
    track.bitrate = Some(2840);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let id = seed_one_track(state, cx, track);
            let row = state.track_by_id(id).cloned().unwrap();
            state.set_playback_preview(
                PlayerStateSnapshot {
                    status: PlayerStatus::Playing,
                    track_id: Some(id),
                    duration: 180.0,
                    current_time: 10.0,
                    volume: 0.70,
                    ..Default::default()
                },
                Some(row),
                cx,
            );
        });
    });

    for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
        cx.update(|cx| {
            state.update(cx, |state, cx| state.set_locale(locale, cx));
        });

        for (w, h) in [(320., 56.), (440., 80.)] {
            let state_for_pane = state.clone();
            let (win, _) = rv_ui_kit::test_support::open_test_window(
                cx,
                Some(size(px(w), px(h))),
                move |window, cx| {
                    let view =
                        create_plugin_pane(&state_for_pane, "tab-player-live".into(), window, cx);
                    cx.new(|_| IsolatedPlayerHarness { view, pane: None })
                },
            );
            render(cx, win);
            cx.run_until_parked();
            render(cx, win);
            cx.update_window(win, |_, window, _| {
                assert!(window.find("player-bar-layout").visible());
                assert_within_viewport(window, &["player-root", "player-bar-layout"]);
                assert_no_unexpected_text_overlap(window, Some("player-root"));
                assert!(
                    window.try_find("player-signal-path-trigger").is_none()
                        && window.try_find("player-spec-format").is_none(),
                    "{w}x{h} {locale}: player must omit inline specs and signal-path trigger"
                );
            })
            .unwrap();
        }
    }
}

#[gpui_kit::test]
fn player_volume_lock_badge_renders_cleanly_across_presets_locales_and_rtl(
    cx: &mut gpui_kit::TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    let mut track = sample_track(105, "SACD Master DSD64");
    track.codec = "dsd".into();
    track.container = "sacd-iso".into();
    track.bit_depth = Some(1);
    track.sample_rate = Some(2_822_400);
    track.bitrate = Some(5645);

    let (track_id, row) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let id = seed_one_track(state, cx, track);
            let row = state.track_by_id(id).cloned().unwrap();
            (id, row)
        })
    });

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_playback_preview(
                PlayerStateSnapshot {
                    status: PlayerStatus::Playing,
                    track_id: Some(track_id),
                    duration: 260.0,
                    current_time: 14.0,
                    volume: 0.25,
                    muted: true,
                    volume_locked: true,
                    volume_lock_reason: Some(BitPerfectLockReason::DsdDop),
                    ..Default::default()
                },
                Some(row.clone()),
                cx,
            );
        });
    });
    wait_for_element(cx, window, "player-volume-lock-badge".into());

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
            cx.run_until_parked();
            render(cx, window);

            cx.update_window(window, |_, window, _| {
                assert!(window.find(layout_id).visible());

                let lock_badge = window.find("player-volume-lock-badge");
                assert!(lock_badge.visible());
                assert_eq!(
                    lock_badge.label(),
                    Some(rv_i18n::t(locale, "player.volumeLocked"))
                );
                assert_eq!(
                    lock_badge.description(),
                    Some(rv_i18n::t(locale, "player.volumeLockedTooltip.dsdDop"))
                );

                let lock_value = window.find("player-volume-lock-value");
                assert!(lock_value.visible());
                assert!(
                    painted_under(window, "player-volume-lock-value").contains("0 dBFS"),
                    "{preset:?} {locale}: expected 0 dBFS"
                );

                let volume_slider = window.find("player-volume");
                assert_eq!(volume_slider.disabled(), Some(true));
                let mute_button = window.find("player-mute");
                assert_eq!(mute_button.disabled(), Some(true));

                assert_visible_not_clipped(
                    window,
                    &[
                        layout_id,
                        "player-volume",
                        "player-mute",
                        "player-volume-lock-value",
                        "player-volume-lock-badge",
                    ],
                );
                assert_no_unexpected_text_overlap(window, Some("player-root"));
            })
            .unwrap();
        }
    }

    // MqaPassthrough lock reason tooltip across locales/RTL.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.apply_synced_workspace(
                WorkspaceState::from_preset(LayoutPresetId::ClassicWorkbench),
                "test",
                cx,
            );
            state.set_playback_preview(
                PlayerStateSnapshot {
                    status: PlayerStatus::Playing,
                    track_id: Some(track_id),
                    duration: 260.0,
                    current_time: 30.0,
                    volume: 0.4,
                    volume_locked: true,
                    volume_lock_reason: Some(BitPerfectLockReason::MqaPassthrough),
                    ..Default::default()
                },
                Some(row),
                cx,
            );
        });
    });

    for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
        cx.update(|cx| {
            state.update(cx, |state, cx| state.set_locale(locale, cx));
        });
        render(cx, window);
        cx.run_until_parked();
        render(cx, window);

        cx.update_window(window, |_, window, _| {
            assert_eq!(
                window.find("player-volume-lock-badge").description(),
                Some(rv_i18n::t(
                    locale,
                    "player.volumeLockedTooltip.mqaPassthrough"
                ))
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn player_square_block_uses_bounded_display_cover_single_decode_and_shares_same_album_hash(
    cx: &mut gpui_kit::TestAppContext,
) {
    use rv_core::{CanvasItem, GridRect};
    use rv_ui::test_support::plugin_host;

    let Boot { window, state, .. } = boot(cx);
    let image = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_pixel(
        1600,
        1200,
        image::Rgba([30, 150, 210, 255]),
    );
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    let hash = rv_db::cover_hash(&png);

    let (id1, id2) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let app = state.app().clone();
            let mut mk = |idx: i64, name: &str| -> i64 {
                let audio = app.data_dir().join(format!("{name}.bin"));
                std::fs::write(&audio, name.as_bytes()).unwrap();
                let mut track = sample_track(idx, name);
                track.path = audio.to_string_lossy().into_owned();
                track.has_cover = true;
                track.cover_hash = Some(hash.clone());
                let id = seed_one_track(state, cx, track);
                let meta = std::fs::metadata(&audio).unwrap();
                let mtime = meta
                    .modified()
                    .unwrap()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs();
                let dir = app
                    .data_dir()
                    .join(format!("cache/covers/cover-{id}-{}-{mtime}", meta.len()));
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join("original"), &png).unwrap();
                std::fs::write(
                    dir.join("meta.json"),
                    serde_json::json!({
                        "version": &hash,
                        "mime": "image/png",
                        "sizeBytes": png.len() as u64,
                    })
                    .to_string(),
                )
                .unwrap();
                id
            };
            let id1 = mk(401, "Square Album Track 1");
            let id2 = mk(402, "Square Album Track 2");
            state.set_editing_layout(true, cx);
            state.commit_canvas_items(
                vec![CanvasItem::Block {
                    id: "player-square-cover-perf".to_owned(),
                    tab_id: "tab-player-live".to_owned(),
                    rect: GridRect::new(0, 0, 10, 11),
                }],
                cx,
            );
            state.set_editing_layout(false, cx);
            state.reset_cover_decode_spawns_for_test();
            state.set_playback_preview(
                PlayerStateSnapshot {
                    status: PlayerStatus::Playing,
                    track_id: Some(id1),
                    title: "Square Album Track 1".into(),
                    artist: Some("Artist".into()),
                    has_cover: true,
                    cover_hash: Some(hash.clone()),
                    duration: 180.0,
                    current_time: 1.0,
                    volume: 0.8,
                    ..Default::default()
                },
                None,
                cx,
            );
            (id1, id2)
        })
    });

    render(cx, window);
    until(cx, |cx| {
        cx.update(|cx| {
            let host = plugin_host(state.read(cx), None);
            matches!(
                host.services()
                    .peek_cover_display(id1, Some(&hash), 512, cx),
                Some(rv_plugin_api::CoverLoad::Ready(_))
            )
        })
    });
    render(cx, window);

    let img1 = cx.update(|cx| {
        assert_eq!(
            state.read(cx).cover_decode_spawns_for_test(),
            1,
            "cold square player block must spawn exactly 1 background cover decode"
        );
        let host = plugin_host(state.read(cx), None);
        match host
            .services()
            .peek_cover_display(id1, Some(&hash), 512, cx)
        {
            Some(rv_plugin_api::CoverLoad::Ready(img)) => img,
            other => panic!("expected 512 display cover ready, got {other:?}"),
        }
    });
    assert!(
        img1.size(0).width.0 <= 512 && img1.size(0).height.0 <= 512,
        "square player block must receive a bounded <= 512 px cover, got {:?}",
        img1.size(0)
    );

    // Switch to Track 2 on the same album (identical cover_hash): zero extra decodes!
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_playback_preview(
                PlayerStateSnapshot {
                    status: PlayerStatus::Playing,
                    track_id: Some(id2),
                    title: "Square Album Track 2".into(),
                    artist: Some("Artist".into()),
                    has_cover: true,
                    cover_hash: Some(hash.clone()),
                    duration: 200.0,
                    current_time: 0.0,
                    volume: 0.8,
                    ..Default::default()
                },
                None,
                cx,
            );
        });
    });
    render(cx, window);

    cx.update(|cx| {
        assert_eq!(
            state.read(cx).cover_decode_spawns_for_test(),
            1,
            "switching to another track on the same album must reuse the cached display cover"
        );
        let host = plugin_host(state.read(cx), None);
        match host
            .services()
            .peek_cover_display(id2, Some(&hash), 512, cx)
        {
            Some(rv_plugin_api::CoverLoad::Ready(img2)) => {
                assert!(std::sync::Arc::ptr_eq(&img1, &img2));
            }
            other => panic!("expected same-album cover ready immediately, got {other:?}"),
        }
    });
}
