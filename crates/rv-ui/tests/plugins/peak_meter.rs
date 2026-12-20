use gpui_kit::test::{TestQueryExt, TestWindowExt};
use gpui_kit::{AppContext, TestAppContext, px, size};
use rv_audio::{PlayerStateSnapshot, PlayerStatus};
use rv_core::{CanvasItem, GridRect, LayoutPresetId};
use rv_i18n::Locale;
use rv_plugin_api::realtime::STARTUP_PUMP_FRAMES;
use rv_plugin_peak_meter::test_support::{PeakMeterState, PeakMeterView};
use rv_ui::actions::OpenPlugin;
use rv_ui::test_support::{
    Boot, BootOptions, boot, boot_with, open_pane, painted_under, seed_tracks, wait_for_element,
};
use rv_ui::ui_tree_audit::{assert_no_unexpected_text_overlap, assert_within_viewport};
use serde_json::json;

const PLUGIN: &str = "peak-meter";
const LIVE_RUN_ID: &str = "live";

fn open_peak_meter(boot: &Boot, cx: &mut TestAppContext) {
    cx.update_window(boot.window, |_, window, cx| {
        if !boot.state.read(cx).is_editing_layout() {
            boot.state
                .update(cx, |state, cx| state.set_editing_layout(true, cx));
            window.render_frame(cx);
        }
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        window.click("palette-add-peak-meter", cx);
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(false, cx));
        window.render_frame(cx);
    })
    .expect("workbench");
}

fn peak_tabs(boot: &Boot, cx: &mut TestAppContext) -> Vec<String> {
    cx.read(|cx| {
        boot.state
            .read(cx)
            .workspace()
            .tabs
            .values()
            .filter(|tab| tab.plugin == PLUGIN)
            .map(|tab| tab.id.clone())
            .collect()
    })
}

fn tab_state(boot: &Boot, cx: &mut TestAppContext, tab_id: &str) -> serde_json::Value {
    cx.read(|cx| {
        boot.state
            .read(cx)
            .workspace()
            .tabs
            .get(tab_id)
            .expect("peak-meter tab")
            .state
            .clone()
    })
}

fn six_channel_signal(frames: usize, clipping: bool) -> Vec<f32> {
    let mut samples = Vec::with_capacity(frames * 6);
    for frame in 0..frames {
        for channel in 0..6 {
            let tone = ((frame + channel * 17) as f32 * 0.01).sin() * 0.35;
            let sample = if clipping && channel == 0 && frame % 32 == 0 {
                1.0
            } else {
                tone
            };
            samples.push(sample);
        }
    }
    samples
}

#[gpui_kit::test]
fn peak_meter_is_a_singleton_hides_from_add_menu_and_absent_from_row_menu(cx: &mut TestAppContext) {
    let boot = boot(cx);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.find("palette-add-peak-meter").visible());
        window.click("palette-add-peak-meter", cx);
        window.render_frame(cx);
    })
    .expect("workbench");

    let tabs = peak_tabs(&boot, cx);
    assert_eq!(tabs.len(), 1, "peak-meter is a global singleton");
    let tab = tabs[0].clone();
    cx.read(|cx| {
        let record = &boot.state.read(cx).workspace().tabs[&tab];
        assert_eq!(record.run_id, LIVE_RUN_ID);
    });
    let state = tab_state(&boot, cx, &tab);
    assert_eq!(state["palette"], json!("monochrome"));
    assert_eq!(state["rangeDb"], json!(60));

    let chat_tab = cx.read(|cx| {
        boot.state
            .read(cx)
            .workspace()
            .find_tab_by_run_id("chat", "new")
            .expect("default chat tab")
            .id
            .clone()
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("palette-add-peak-meter").is_none(),
            "running singleton must hide from + Add Block palette"
        );
        window.press("escape", cx);

        boot.state.update(cx, |state, cx| {
            let mut ws = state.workspace().clone();
            ws.items.retain(|item| !item.contains_tab(&tab));
            for item in &mut ws.items {
                if let CanvasItem::Group {
                    tab_ids,
                    active_tab_id,
                    ..
                } = item
                    && tab_ids.contains(&chat_tab)
                {
                    tab_ids.push(tab.clone());
                    *active_tab_id = chat_tab.clone();
                }
            }
            state.apply_synced_workspace(ws, "test", cx);
            state.set_editing_layout(false, cx);
        });
        window.render_frame(cx);
        assert_eq!(
            boot.state
                .read(cx)
                .workspace()
                .items
                .iter()
                .find(|item| item.contains_tab(&chat_tab))
                .map(|item| item.active_tab_id()),
            Some(chat_tab.as_str())
        );

        window.dispatch_action(
            Box::new(OpenPlugin {
                plugin: PLUGIN.into(),
            }),
            cx,
        );
    })
    .expect("workbench");
    cx.run_until_parked();
    assert_eq!(peak_tabs(&boot, cx), vec![tab.clone()]);
    cx.read(|cx| {
        let s = boot.state.read(cx);
        assert_eq!(
            s.workspace()
                .items
                .iter()
                .find(|item| item.contains_tab(&tab))
                .map(|item| item.active_tab_id()),
            Some(chat_tab.as_str())
        );
        assert!(s.tool_windows().values().any(|tw| tw.entry_id == PLUGIN));
    });

    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let tool_tab = state.launch_default_entry(PLUGIN, None, cx);
            assert!(tool_tab.is_some());
            state.set_editing_layout(true, cx);
            let focused = state.add_canvas_block(PLUGIN, cx);
            assert_eq!(focused.as_deref(), Some(tab.as_str()));
            state.set_editing_layout(false, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(peak_tabs(&boot, cx), vec![tab.clone()]);
    cx.read(|cx| {
        let s = boot.state.read(cx);
        assert_eq!(
            s.tool_windows()
                .values()
                .filter(|tw| tw.entry_id == PLUGIN)
                .count(),
            1
        );
        assert_eq!(
            s.workspace()
                .items
                .iter()
                .find(|item| item.contains_tab(&tab))
                .map(|item| item.active_tab_id()),
            Some(tab.as_str())
        );
    });

    cx.update_window(boot.window, |_, window, cx| {
        boot.state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            state.close_canvas_tabs_by_id(std::slice::from_ref(&tab), cx);
        });
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(
            window.find("palette-add-peak-meter").visible(),
            "closed singleton must reappear in + Add Block palette"
        );
        window.press("escape", cx);
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(false, cx));
    })
    .expect("workbench");

    // The module contributes no row-menu entries and no settings page.
    let module = rv_plugin_peak_meter::module();
    assert!(module.settings_pages().is_empty());
    assert_eq!(module.entries().len(), 1);
    assert!(module.entries()[0].manifest().menu_items.is_empty());

    let ids = seed_tracks(&boot.state, cx);
    wait_for_element(cx, boot.window, format!("track-row-{}", ids[0]));
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("track-row-{}", ids[0]), cx);
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("ctx-plugin-peak-meter-view").is_none());
        assert!(window.try_find("ctx-plugin-peak-meter-open").is_none());
        window.press("escape", cx);
    })
    .expect("workbench");
}

fn is_peak_menu_open(window: &gpui_kit::Window) -> bool {
    let seg = gpui_kit::ElementId::from("menu-scroll-body");
    window.elements().iter().any(|el| el.path().contains(&seg))
}

fn click_peak_menu_item(
    cx: &mut TestAppContext,
    window: gpui_kit::AnyWindowHandle,
    tab: &str,
    target_id: &str,
) {
    let config_btn = format!("peak-meter-{tab}-config-btn");
    let in_root = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            if !is_peak_menu_open(window) {
                window.click(config_btn.clone(), cx);
                window.render_frame(cx);
            }
            window.try_find(target_id.to_owned()).is_some()
        })
        .expect("workbench");
    if !in_root {
        for idx in 0..20_usize {
            let found = cx
                .update_window(window, |_, window, cx| {
                    let Some(sub) = window.try_find(("submenu-trigger", idx)) else {
                        return false;
                    };
                    let center = sub.bounds().center();
                    window.dispatch_event(
                        gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                            position: center,
                            ..Default::default()
                        }),
                        cx,
                    );
                    window.click(("submenu-trigger", idx), cx);
                    window.render_frame(cx);
                    window.try_find(target_id.to_owned()).is_some()
                })
                .expect("workbench");
            if found {
                break;
            }
        }
    }
    cx.update_window(window, |_, window, cx| {
        window.click(target_id.to_owned(), cx);
        window.render_frame(cx);
    })
    .expect("workbench");
}

#[gpui_kit::test]
fn config_popover_updates_tab_state_and_reset_restores_defaults(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_peak_meter(&boot, cx);
    let tab = peak_tabs(&boot, cx).pop().expect("peak-meter tab");
    let (pane_win, _pane) = open_pane::<PeakMeterView>(cx, &boot.state, &tab);
    let config_btn = format!("peak-meter-{tab}-config-btn");
    let palette_dark = format!("peak-meter-{tab}-opt-palette-darkscope");
    let palette_mono = format!("peak-meter-{tab}-opt-palette-monochrome");
    let range_48 = format!("peak-meter-{tab}-opt-range-48");
    let range_60 = format!("peak-meter-{tab}-opt-range-60");
    let show_ticks = format!("peak-meter-{tab}-opt-showticks");

    cx.update_window(pane_win, |_, window, cx| {
        window.render_frame(cx);
        window.click(config_btn.clone(), cx);
        window.render_frame(cx);
        assert!(is_peak_menu_open(window));
        // Clicking the ••• button a second time closes cleanly with zero reopen flicker.
        window.click(config_btn.clone(), cx);
        window.render_frame(cx);
        assert!(!is_peak_menu_open(window));
    })
    .expect("workbench");

    click_peak_menu_item(cx, pane_win, &tab, &palette_dark);
    click_peak_menu_item(cx, pane_win, &tab, &range_48);
    click_peak_menu_item(cx, pane_win, &tab, &show_ticks);

    let state = tab_state(&boot, cx, &tab);
    assert_eq!(state["palette"], json!("darkScope"));
    assert_eq!(state["rangeDb"], json!(48));
    assert_eq!(state["showTicks"], json!(false));

    click_peak_menu_item(cx, pane_win, &tab, &palette_mono);
    click_peak_menu_item(cx, pane_win, &tab, &range_60);
    click_peak_menu_item(cx, pane_win, &tab, &show_ticks);

    let state = tab_state(&boot, cx, &tab);
    assert_eq!(state["palette"], json!("monochrome"));
    assert_eq!(state["rangeDb"], json!(60));
    assert_eq!(state["peakHold"], json!("hold1_5s"));
    assert_eq!(state["latchReset"], json!("onTrackChange"));
}

#[gpui_kit::test]
fn injected_clip_signal_latches_and_click_resets_and_settles_to_idle(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let tab = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            let tab = state
                .add_canvas_block(PLUGIN, cx)
                .expect("mount peak-meter canvas block");
            state.set_editing_layout(false, cx);
            tab
        })
    });
    let (window, pane) = open_pane::<PeakMeterView>(cx, &boot.state, &tab);
    let tap = cx.read(|cx| boot.state.read(cx).app().transport().audio_tap());

    tap.inject_test_samples(
        &six_channel_signal(1024, true),
        6,
        48_000,
        1.0,
        1,
        1,
        rv_audio::TapStreamState::Active,
    );
    let keep = cx.update(|cx| pane.update(cx, |view, cx| view.step_for_test(0.016, cx)));
    assert!(keep, "an active clipping signal must keep animating");
    assert!(cx.read(|cx| pane.read(cx).is_clipped()));
    assert_eq!(
        cx.read(|cx| pane.read(cx).state_snapshot(cx)),
        PeakMeterState::default()
    );

    // The ••• menu `clear-clip` item clears the latch.
    click_peak_menu_item(cx, window, &tab, &format!("peak-meter-{tab}-clear-clip"));
    assert!(!cx.read(|cx| pane.read(cx).is_clipped()));

    // The canvas resets it too.
    tap.inject_test_samples(
        &six_channel_signal(1024, true),
        6,
        48_000,
        1.0,
        1,
        2,
        rv_audio::TapStreamState::Active,
    );
    cx.update(|cx| pane.update(cx, |view, cx| view.step_for_test(0.016, cx)));
    assert!(cx.read(|cx| pane.read(cx).is_clipped()));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(format!("peak-meter-{tab}-canvas"), cx);
    })
    .expect("dock pane");
    assert!(!cx.read(|cx| pane.read(cx).is_clipped()));

    // Playback stops: ballistics decay to the floor and the frame scheduler goes quiet.
    tap.inject_test_samples(&[], 6, 48_000, 1.0, 1, 2, rv_audio::TapStreamState::Silent);
    let mut keep = true;
    for _ in 0..200 {
        keep = cx.update(|cx| pane.update(cx, |view, cx| view.step_for_test(0.1, cx)));
        if !keep {
            break;
        }
    }
    assert!(!keep, "a settled meter stops requesting animation frames");
}

#[gpui_kit::test]
fn six_channel_meter_fits_narrow_pane_without_overlap(cx: &mut TestAppContext) {
    let boot = boot_with(
        cx,
        BootOptions {
            size: size(px(900.), px(640.)),
            ..Default::default()
        },
    );
    let tab = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            state.apply_layout_preset(LayoutPresetId::PureListening, cx);
            let tab = state
                .workspace()
                .find_tab_by_run_id(PLUGIN, LIVE_RUN_ID)
                .expect("pure listening peak-meter tab")
                .id
                .clone();
            let mut ws = state.workspace().clone();
            ws.items.retain(|item| !item.contains_tab(&tab));
            ws.items.retain(|item| !item.id().contains("pure-lyrics"));
            ws.items.push(CanvasItem::Block {
                id: "narrow-peak".into(),
                tab_id: tab.clone(),
                rect: GridRect::new(36, 0, 12, 24),
            });
            state.apply_synced_workspace(ws, "test", cx);
            state.set_editing_layout(false, cx);
            tab
        })
    });
    let tap = cx.read(|cx| boot.state.read(cx).app().transport().audio_tap());
    tap.inject_test_samples(
        &six_channel_signal(2048, false),
        6,
        48_000,
        1.0,
        1,
        1,
        rv_audio::TapStreamState::Active,
    );

    for locale in [Locale::EnUs, Locale::Ar] {
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.set_locale(locale, cx));
        });
        cx.update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            let root = format!("peak-meter-{tab}");
            let canvas = format!("peak-meter-{tab}-canvas");
            assert_within_viewport(window, &[&root, &canvas]);
            assert_no_unexpected_text_overlap(window, Some(&root));
            assert!(
                window.find(canvas).bounds().size.width <= px(240.),
                "{locale:?}: the meter must fit the 240 px dock"
            );
        })
        .expect("workbench");
    }
}

#[gpui_kit::test]
fn pre_sample_channel_labels_mid_side_mode_and_startup_pump(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let tab = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            let tab = state
                .add_canvas_block(PLUGIN, cx)
                .expect("mount peak-meter canvas block");
            state.set_editing_layout(false, cx);
            tab
        })
    });
    let (window, pane) = open_pane::<PeakMeterView>(cx, &boot.state, &tab);
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .expect("dock pane");

    // Before any audio samples arrive, default stereo device reports ["L", "R"], not ["M"].
    assert_eq!(
        cx.read(|cx| pane.read(cx).lane_labels_for_test()),
        vec!["L", "R"]
    );

    // Switching MonoMix -> All while paused preserves ["M"] -> ["L", "R"], and MidSide is selectable.
    click_peak_menu_item(
        cx,
        window,
        &tab,
        &format!("peak-meter-{tab}-opt-channel-monomix"),
    );
    assert_eq!(
        cx.read(|cx| pane.read(cx).lane_labels_for_test()),
        vec!["M"]
    );

    click_peak_menu_item(
        cx,
        window,
        &tab,
        &format!("peak-meter-{tab}-opt-channel-all"),
    );
    assert_eq!(
        cx.read(|cx| pane.read(cx).lane_labels_for_test()),
        vec!["L", "R"]
    );

    click_peak_menu_item(
        cx,
        window,
        &tab,
        &format!("peak-meter-{tab}-opt-channel-midside"),
    );
    assert_eq!(tab_state(&boot, cx, &tab)["channelMode"], json!("midSide"));
    assert_eq!(
        cx.read(|cx| pane.read(cx).lane_labels_for_test()),
        vec!["Mid", "Side"]
    );

    // PlayerChanged arms STARTUP_PUMP_FRAMES even when the audio tap is still empty.
    // Flush `PlayerChanged` in the first update, then step all pump frames in one update so
    // implicit GPUI redraws from `cx.notify()` do not double-consume frames between iterations.
    assert!(
        !cx.update(|cx| pane.update(cx, |view, cx| view.step_for_test(0.016, cx))),
        "idle meter should be settled before PlayerChanged"
    );
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_playback_preview(
                PlayerStateSnapshot {
                    track_id: Some(1),
                    status: PlayerStatus::Playing,
                    title: "Starting".to_owned(),
                    ..Default::default()
                },
                None,
                cx,
            );
        });
    });
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            let mut pumped = 0u8;
            while view.step_for_test(0.016, cx) {
                pumped += 1;
                assert!(
                    pumped <= STARTUP_PUMP_FRAMES,
                    "startup pump must settle within STARTUP_PUMP_FRAMES"
                );
            }
            assert!(
                pumped >= 1,
                "PlayerChanged must arm startup pump frames even with an empty tap"
            );
            assert!(
                !view.step_for_test(0.016, cx),
                "meter stays settled once startup frames elapse with no audio"
            );
        });
    });
}

#[gpui_kit::test]
fn real_playback_meter_holds_clip_and_peaks_on_pause_and_seek_but_resets_on_next_and_stop(
    cx: &mut TestAppContext,
) {
    use super::playback::{seed_wav, transport, wait_for_signal};
    use rv_audio::analysis::PeakHoldMode;
    use rv_ui::WorkbenchState;

    let boot = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let loud = seed_wav(&boot, cx, dir.path(), 1, "Alpha", true);
    let quiet = seed_wav(&boot, cx, dir.path(), 2, "Bravo", false);
    let config = PeakMeterState {
        peak_hold: PeakHoldMode::Infinite,
        ..Default::default()
    };
    let tab = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            let tab = state
                .add_canvas_block(PLUGIN, cx)
                .expect("mount peak-meter canvas block");
            let mut ws = state.workspace().clone();
            ws.tabs.get_mut(&tab).expect("peak-meter tab").state =
                rv_plugin_api::encode_state(&config);
            state.apply_synced_workspace(ws, "test", cx);
            state.set_editing_layout(false, cx);
            tab
        })
    });
    let (window, pane) = open_pane::<PeakMeterView>(cx, &boot.state, &tab);
    let tap = cx.read(|cx| boot.state.read(cx).app().transport().audio_tap());
    let excite = |cx: &mut TestAppContext| {
        let snapshot = wait_for_signal(cx, &tap, true);
        cx.update(|cx| {
            pane.update(cx, |view, cx| {
                assert!(view.step_for_test(0.016, cx));
                assert!(view.is_clipped());
                assert!(
                    view.channels_for_test()
                        .iter()
                        .all(|channel| channel.hold_db > -1.0)
                );
            })
        });
        snapshot
    };

    transport(
        &boot,
        cx,
        |state, cx| state.play_or_toggle_track(loud, Some(state.query().clone()), cx),
        PlayerStatus::Playing,
        Some(loud),
    );
    excite(cx);
    transport(
        &boot,
        cx,
        WorkbenchState::toggle_play_pause,
        PlayerStatus::Paused,
        Some(loud),
    );
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            assert!((0..400).any(|_| !view.step_for_test(0.1, cx)));
            assert!(!view.step_for_test(0.1, cx));
            assert!(view.is_clipped());
            assert!(
                view.channels_for_test()
                    .iter()
                    .all(|channel| channel.peak_db <= -59.9
                        && channel.rms_db <= -59.9
                        && channel.hold_db > -1.0)
            );
        })
    });

    transport(
        &boot,
        cx,
        WorkbenchState::toggle_play_pause,
        PlayerStatus::Playing,
        Some(loud),
    );
    let original = excite(cx);
    transport(
        &boot,
        cx,
        |state, cx| state.seek_for_test(12.0, cx),
        PlayerStatus::Playing,
        Some(loud),
    );
    let seek = wait_for_signal(cx, &tap, false);
    assert_eq!(seek.voice_id, original.voice_id);
    assert_ne!(seek.generation, original.generation);
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            view.step_for_test(0.016, cx);
            assert!(view.is_clipped());
            assert!(
                view.channels_for_test()
                    .iter()
                    .all(|channel| channel.hold_db > -1.0)
            );
        })
    });

    transport(
        &boot,
        cx,
        WorkbenchState::play_next,
        PlayerStatus::Playing,
        Some(quiet),
    );
    assert_ne!(wait_for_signal(cx, &tap, false).voice_id, original.voice_id);
    let assert_reset = |view: &PeakMeterView| {
        assert!(!view.is_clipped());
        assert!(
            view.channels_for_test()
                .iter()
                .all(|channel| channel.peak_db <= -59.9
                    && channel.rms_db <= -59.9
                    && channel.hold_db <= -59.9)
        );
    };
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            // Option A (default): Next clears CLIP immediately, while live bars and released
            // Infinite hold caps glide down smoothly instead of snapping to zero on frame 1.
            view.step_for_test(0.016, cx);
            assert!(!view.is_clipped());
            assert!(
                view.channels_for_test()
                    .iter()
                    .any(|channel| channel.peak_db > -59.9 && channel.hold_db > -59.9),
                "bars and released hold caps must glide down smoothly on Next"
            );
            for _ in 0..200 {
                view.step_for_test(0.05, cx);
            }
            assert_reset(view);
        })
    });
    transport(
        &boot,
        cx,
        WorkbenchState::play_previous,
        PlayerStatus::Playing,
        Some(loud),
    );
    excite(cx);
    transport(
        &boot,
        cx,
        WorkbenchState::stop_playback,
        PlayerStatus::Idle,
        None,
    );
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            // Stop smoothly decays bars & hold caps rather than vanishing on the first frame.
            assert!(view.step_for_test(0.016, cx));
            assert!(!view.is_clipped());
            assert!(
                view.channels_for_test()
                    .iter()
                    .any(|channel| channel.peak_db > -59.9),
                "bars must fall smoothly instead of popping away on Stop"
            );
            let settled = (0..400).any(|_| !view.step_for_test(0.05, cx));
            assert!(settled && !view.step_for_test(0.05, cx));
            assert_reset(view);
        })
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let readout = painted_under(window, &format!("peak-meter-{tab}-readout"));
        assert!(
            readout.contains("L -∞") && readout.contains("R -∞"),
            "settled readout must report -∞ dBFS: {readout}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn manual_latch_reset_keeps_infinite_hold_and_clip_across_next_and_stop_until_clicked(
    cx: &mut TestAppContext,
) {
    use super::playback::{seed_wav, transport, wait_for_signal};
    use rv_audio::analysis::{LatchResetMode, PeakHoldMode};
    use rv_ui::WorkbenchState;

    let boot = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let loud = seed_wav(&boot, cx, dir.path(), 1, "Alpha", true);
    let quiet = seed_wav(&boot, cx, dir.path(), 2, "Bravo", false);
    let config = PeakMeterState {
        peak_hold: PeakHoldMode::Infinite,
        latch_reset: LatchResetMode::Manual,
        ..Default::default()
    };
    let tab = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            let tab = state
                .add_canvas_block(PLUGIN, cx)
                .expect("mount peak-meter canvas block");
            let mut ws = state.workspace().clone();
            ws.tabs.get_mut(&tab).expect("peak-meter tab").state =
                rv_plugin_api::encode_state(&config);
            state.apply_synced_workspace(ws, "test", cx);
            state.set_editing_layout(false, cx);
            tab
        })
    });
    let (window, pane) = open_pane::<PeakMeterView>(cx, &boot.state, &tab);
    let tap = cx.read(|cx| boot.state.read(cx).app().transport().audio_tap());

    transport(
        &boot,
        cx,
        |state, cx| state.play_or_toggle_track(loud, Some(state.query().clone()), cx),
        PlayerStatus::Playing,
        Some(loud),
    );
    wait_for_signal(cx, &tap, true);
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            assert!(view.step_for_test(0.016, cx));
            assert!(view.is_clipped());
            assert!(
                view.channels_for_test()
                    .iter()
                    .all(|channel| channel.hold_db > -1.0)
            );
        })
    });

    // Switch to quiet track: live bars glide to -∞, while Infinite hold & CLIP stay locked.
    transport(
        &boot,
        cx,
        WorkbenchState::play_next,
        PlayerStatus::Playing,
        Some(quiet),
    );
    wait_for_signal(cx, &tap, false);
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            for _ in 0..200 {
                view.step_for_test(0.05, cx);
            }
            assert!(view.is_clipped());
            assert!(
                view.channels_for_test()
                    .iter()
                    .all(|channel| channel.peak_db <= -59.9 && channel.hold_db > -1.0)
            );
        })
    });

    // Stop: bars stay settled, Infinite hold & CLIP remain locked until manual click.
    transport(
        &boot,
        cx,
        WorkbenchState::stop_playback,
        PlayerStatus::Idle,
        None,
    );
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            let settled = (0..200).any(|_| !view.step_for_test(0.05, cx));
            assert!(settled && !view.step_for_test(0.05, cx));
            assert!(view.is_clipped());
            assert!(
                view.channels_for_test()
                    .iter()
                    .all(|channel| channel.hold_db > -1.0)
            );
        })
    });

    // Manual click clears both CLIP and Infinite hold.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(format!("peak-meter-{tab}-canvas"), cx);
    })
    .unwrap();
    cx.read(|cx| {
        let view = pane.read(cx);
        assert!(!view.is_clipped());
        assert!(
            view.channels_for_test()
                .iter()
                .all(|channel| channel.hold_db <= -59.9)
        );
    });
}
