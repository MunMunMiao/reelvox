use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, TestAppContext, px, size};
use rv_audio::{PlayerStateSnapshot, PlayerStatus};
use rv_core::DockZoneId;
use rv_i18n::Locale;
use rv_plugin_api::realtime::STARTUP_PUMP_FRAMES;
use rv_plugin_peak_meter::test_support::{PeakMeterState, PeakMeterView};
use rv_ui::test_support::{
    Boot, BootOptions, boot, boot_with, dock_control_id, open_pane, seed_tracks,
};
use rv_ui::ui_tree_audit::{assert_no_unexpected_text_overlap, assert_within_viewport};
use serde_json::json;

const PLUGIN: &str = "peak-meter";

fn open_peak_meter(boot: &Boot, cx: &mut TestAppContext) {
    cx.update_window(boot.window, |_, window, cx| {
        boot.state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Right, true, cx)
        });
        window.render_frame(cx);
        window.click(
            dock_control_id(boot.state.read(cx), DockZoneId::Right, "add"),
            cx,
        );
        window.click("dock-menu-peak-meter", cx);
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
fn opens_multiple_independent_peak_meter_tabs_and_absent_from_row_menu(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_peak_meter(&boot, cx);
    open_peak_meter(&boot, cx);

    let tabs = peak_tabs(&boot, cx);
    assert_eq!(tabs.len(), 2, "every open command mounts a fresh tab");
    assert_ne!(tabs[0], tabs[1]);
    for tab in &tabs {
        let state = tab_state(&boot, cx, tab);
        assert_eq!(state["palette"], json!("monochrome"));
        assert_eq!(state["rangeDb"], json!(60));
    }

    // The plugin contributes no row-menu entries and no settings page.
    let plugin = rv_plugin_peak_meter::plugin();
    assert!(plugin.manifest().menu_items.is_empty());
    assert!(plugin.manifest().settings_pages.is_empty());

    let ids = seed_tracks(&boot.state, cx);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("track-row-{}", ids[0]), cx);
        window.render_frame(cx);
        assert!(window.try_find("ctx-peak-meter-view").is_none());
        assert!(window.try_find("ctx-peak-meter-open").is_none());
        window.press("escape", cx);
    })
    .expect("workbench");
}

#[gpui_kit::test]
fn config_popover_updates_tab_state_and_reset_restores_defaults(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_peak_meter(&boot, cx);
    let tab = peak_tabs(&boot, cx).pop().expect("peak-meter tab");
    let config_btn = format!("peak-meter-{tab}-config-btn");
    let palette_trigger = format!("peak-meter-{tab}-opt-palette-trigger");
    let palette_dark = format!("peak-meter-{tab}-opt-palette-darkscope");
    let range_trigger = format!("peak-meter-{tab}-opt-range-trigger");
    let range_48 = format!("peak-meter-{tab}-opt-range-48");
    let reset = format!("peak-meter-{tab}-reset");

    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.click(config_btn, cx);
        window.render_frame(cx);
    })
    .expect("workbench");

    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.click(palette_trigger, cx);
        window.render_frame(cx);
        window.click(palette_dark, cx);
        window.render_frame(cx);
    })
    .expect("workbench");

    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.click(range_trigger, cx);
        window.render_frame(cx);
        window.click(range_48, cx);
        window.render_frame(cx);
    })
    .expect("workbench");

    let state = tab_state(&boot, cx, &tab);
    assert_eq!(state["palette"], json!("darkScope"));
    assert_eq!(state["rangeDb"], json!(48));

    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.click(reset, cx);
        window.render_frame(cx);
    })
    .expect("workbench");

    let state = tab_state(&boot, cx, &tab);
    assert_eq!(state["palette"], json!("monochrome"));
    assert_eq!(state["rangeDb"], json!(60));
    assert_eq!(state["peakHold"], json!("hold1_5s"));
}

#[gpui_kit::test]
fn injected_clip_signal_latches_and_click_resets_and_settles_to_idle(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let tab = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.open_plugin_tab(PLUGIN, DockZoneId::Right, None, json!({}), cx)
        })
    });
    let (window, pane) = open_pane::<PeakMeterView>(cx, &boot.state, &tab);
    let tap = cx.read(|cx| boot.state.read(cx).app().transport().audio_tap());

    tap.inject_test_samples(&six_channel_signal(1024, true), 6, 48_000, 1.0, 1, true);
    let keep = cx.update(|cx| pane.update(cx, |view, cx| view.step_for_test(0.016, cx)));
    assert!(keep, "an active clipping signal must keep animating");
    assert!(cx.read(|cx| pane.read(cx).is_clipped()));
    assert_eq!(
        cx.read(|cx| pane.read(cx).state_snapshot(cx)),
        PeakMeterState::default()
    );

    // The header clip badge clears the latch.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(format!("peak-meter-{tab}-clip"), cx);
    })
    .expect("dock pane");
    assert!(!cx.read(|cx| pane.read(cx).is_clipped()));

    // The canvas resets it too.
    tap.inject_test_samples(&six_channel_signal(1024, true), 6, 48_000, 1.0, 2, true);
    cx.update(|cx| pane.update(cx, |view, cx| view.step_for_test(0.016, cx)));
    assert!(cx.read(|cx| pane.read(cx).is_clipped()));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(format!("peak-meter-{tab}-canvas"), cx);
    })
    .expect("dock pane");
    assert!(!cx.read(|cx| pane.read(cx).is_clipped()));

    // Playback stops: ballistics decay to the floor and the frame scheduler goes quiet.
    tap.inject_test_samples(&[], 6, 48_000, 1.0, 2, false);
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
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_dock_width(DockZoneId::Right, 240., cx);
            state.set_dock_open(DockZoneId::Right, true, cx);
        });
    });
    let tab = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.open_plugin_tab(PLUGIN, DockZoneId::Right, None, json!({}), cx)
        })
    });
    let tap = cx.read(|cx| boot.state.read(cx).app().transport().audio_tap());
    tap.inject_test_samples(&six_channel_signal(2048, false), 6, 48_000, 1.0, 1, true);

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
            state.open_plugin_tab(PLUGIN, DockZoneId::Right, None, json!({}), cx)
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
    let config_btn = format!("peak-meter-{tab}-config-btn");
    let ch_trigger = format!("peak-meter-{tab}-opt-channel-trigger");
    cx.update_window(window, |_, window, cx| {
        window.click(config_btn, cx);
        window.render_frame(cx);
        window.click(ch_trigger.clone(), cx);
        window.render_frame(cx);
        window.click(format!("peak-meter-{tab}-opt-channel-monomix"), cx);
        window.render_frame(cx);
    })
    .expect("dock pane");
    assert_eq!(
        cx.read(|cx| pane.read(cx).lane_labels_for_test()),
        vec!["M"]
    );

    cx.update_window(window, |_, window, cx| {
        window.click(ch_trigger.clone(), cx);
        window.render_frame(cx);
        window.click(format!("peak-meter-{tab}-opt-channel-all"), cx);
        window.render_frame(cx);
    })
    .expect("dock pane");
    assert_eq!(
        cx.read(|cx| pane.read(cx).lane_labels_for_test()),
        vec!["L", "R"]
    );

    cx.update_window(window, |_, window, cx| {
        window.click(ch_trigger.clone(), cx);
        window.render_frame(cx);
        window.click(format!("peak-meter-{tab}-opt-channel-midside"), cx);
        window.render_frame(cx);
        assert_eq!(window.find(ch_trigger).label(), Some("Mid / Side"));
    })
    .expect("dock pane");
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
