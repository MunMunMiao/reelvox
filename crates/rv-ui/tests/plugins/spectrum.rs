use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, AppContext, TestAppContext, px, size};
use rv_core::{CanvasItem, GridRect, Locale};
use rv_plugin_api::{decode_state, encode_state};
use rv_plugin_spectrum::test_support::{SpectrumDisplayMode, SpectrumState, SpectrumView};
use rv_ui::actions::OpenPlugin;
use rv_ui::test_support::{Boot, BootOptions, boot, boot_with, open_pane, until};
use rv_ui::ui_tree_audit::{assert_no_unexpected_text_overlap, assert_within_viewport};

const PLUGIN: &str = "spectrum";
const LIVE_RUN_ID: &str = "live";

fn open_spectrum(boot: &Boot, cx: &mut TestAppContext) -> String {
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.launch_default_entry(PLUGIN, None, cx);
        });
    });
    cx.run_until_parked();
    active_spectrum(boot, cx)
}

fn active_spectrum(boot: &Boot, cx: &mut TestAppContext) -> String {
    cx.read(|cx| {
        let ws = boot.state.read(cx).workspace();
        let tab = ws
            .tabs
            .values()
            .find(|tab| tab.plugin == PLUGIN)
            .expect("active spectrum tab");
        let item = ws
            .items
            .iter()
            .find(|item| item.contains_tab(&tab.id))
            .expect("spectrum canvas item");
        assert_eq!(item.active_tab_id(), tab.id);
        tab.id.clone()
    })
}

fn spectrum_tab_count(boot: &Boot, cx: &mut TestAppContext) -> usize {
    cx.read(|cx| {
        boot.state
            .read(cx)
            .workspace()
            .tabs
            .values()
            .filter(|tab| tab.plugin == PLUGIN)
            .count()
    })
}

fn tab_state(boot: &Boot, tab: &str, cx: &mut TestAppContext) -> SpectrumState {
    cx.read(|cx| {
        let record = boot
            .state
            .read(cx)
            .workspace()
            .tabs
            .get(tab)
            .expect("spectrum tab record");
        decode_state::<SpectrumState>(&record.state)
    })
}

fn render(window: AnyWindowHandle, cx: &mut TestAppContext) {
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .expect("workbench");
}

fn click(window: AnyWindowHandle, id: String, cx: &mut TestAppContext) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    })
    .expect("workbench");
}

fn choose_option(
    window: AnyWindowHandle,
    tab: &str,
    trigger: &str,
    option: &str,
    cx: &mut TestAppContext,
) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let opt_id = format!("spectrum-{tab}-opt-{option}");
        if window.try_find(opt_id.clone()).is_none() {
            window.click(format!("spectrum-{tab}-{trigger}"), cx);
            window.render_frame(cx);
        }
        window.click(opt_id, cx);
        window.render_frame(cx);
    })
    .expect("workbench");
}

#[gpui_kit::test]
fn spectrum_is_a_singleton_hides_from_add_menu_and_focuses_on_reopen(cx: &mut TestAppContext) {
    let module = rv_plugin_spectrum::module();
    assert!(module.settings_pages().is_empty());
    assert_eq!(module.entries().len(), 1);
    assert!(module.entries()[0].manifest().menu_items.is_empty());

    let boot = boot(cx);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.find("palette-add-spectrum").visible());
        window.press("escape", cx);
    })
    .expect("workbench");

    let tab = open_spectrum(&boot, cx);
    assert_eq!(spectrum_tab_count(&boot, cx), 1);
    cx.read(|cx| {
        assert_eq!(
            boot.state.read(cx).workspace().tabs[&tab].run_id,
            LIVE_RUN_ID
        );
    });

    let (pane_window, pane) = open_pane::<SpectrumView>(cx, &boot.state, &tab);
    render(pane_window, cx);
    click(pane_window, format!("spectrum-{tab}-config-btn"), cx);
    choose_option(pane_window, &tab, "bands", "bands-16", cx);
    choose_option(pane_window, &tab, "mode", "mode-curve", cx);

    assert_eq!(tab_state(&boot, &tab, cx).band_count, 16);
    assert_eq!(
        tab_state(&boot, &tab, cx).display_mode,
        SpectrumDisplayMode::Curve
    );
    assert_eq!(
        cx.read(|cx| pane.read(cx).state_snapshot(cx)),
        tab_state(&boot, &tab, cx)
    );

    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        if !boot.state.read(cx).is_editing_layout() {
            boot.state
                .update(cx, |state, cx| state.set_editing_layout(true, cx));
            window.render_frame(cx);
        }
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("palette-add-spectrum").is_none(),
            "running singleton must hide from + Add Block palette"
        );
        window.press("escape", cx);

        boot.state.update(cx, |state, cx| {
            let other = state
                .add_canvas_block("oscilloscope", cx)
                .expect("mount oscilloscope block");
            let mut ws = state.workspace().clone();
            let spec_rect = ws
                .items
                .iter()
                .find(|item| item.contains_tab(&tab))
                .expect("spectrum item")
                .rect();
            ws.items
                .retain(|item| !item.contains_tab(&tab) && !item.contains_tab(&other));
            ws.items.push(CanvasItem::Group {
                id: "spec-scope-group".into(),
                tab_ids: vec![tab.clone(), other.clone()],
                active_tab_id: other.clone(),
                rect: GridRect::new(
                    spec_rect.col,
                    spec_rect.row,
                    spec_rect.col_span.max(20),
                    spec_rect.row_span.max(8),
                ),
            });
            state.apply_synced_workspace(ws, "test", cx);
        });
    })
    .expect("workbench");
    cx.run_until_parked();
    let other = cx.read(|cx| {
        boot.state
            .read(cx)
            .workspace()
            .tabs
            .values()
            .find(|t| t.plugin == "oscilloscope")
            .expect("oscilloscope tab")
            .id
            .clone()
    });

    cx.update_window(boot.window, |_, window, cx| {
        window.dispatch_action(
            Box::new(OpenPlugin {
                plugin: PLUGIN.into(),
            }),
            cx,
        );
    })
    .expect("workbench");
    cx.run_until_parked();
    assert_eq!(spectrum_tab_count(&boot, cx), 1);
    assert_eq!(active_spectrum(&boot, cx), tab);
    assert_eq!(tab_state(&boot, &tab, cx).band_count, 16);
    assert_eq!(
        tab_state(&boot, &tab, cx).display_mode,
        SpectrumDisplayMode::Curve
    );

    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.activate_canvas_tab(&other, cx));
        boot.state
            .update(cx, |state, cx| state.launch_default_entry(PLUGIN, None, cx));
    });
    cx.run_until_parked();
    assert_eq!(spectrum_tab_count(&boot, cx), 1);
    assert_eq!(active_spectrum(&boot, cx), tab);

    cx.update_window(boot.window, |_, window, cx| {
        boot.state.update(cx, |state, cx| {
            state.close_canvas_tabs_by_id(std::slice::from_ref(&tab), cx);
            state.set_editing_layout(true, cx);
        });
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(
            window.find("palette-add-spectrum").visible(),
            "closed singleton must reappear in + Add Block palette"
        );
        window.press("escape", cx);
    })
    .expect("workbench");
}

#[gpui_kit::test]
fn config_popover_updates_state_and_reset_restores_defaults(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let tab = open_spectrum(&boot, cx);
    let (window, pane) = open_pane::<SpectrumView>(cx, &boot.state, &tab);
    render(window, cx);

    let popover = format!("spectrum-{tab}-config-popover");
    assert!(
        cx.update_window(window, |_, window, _| window
            .try_find(popover.clone())
            .is_none())
            .expect("workbench")
    );

    click(window, format!("spectrum-{tab}-config-btn"), cx);
    assert!(
        cx.update_window(window, |_, window, _| window
            .try_find(popover.clone())
            .is_some())
            .expect("workbench"),
        "the gear opens the anchored popover"
    );

    choose_option(window, &tab, "bands", "bands-128", cx);
    choose_option(window, &tab, "mode", "mode-curve", cx);
    choose_option(window, &tab, "fft", "fft-4096", cx);
    choose_option(window, &tab, "range", "range-120", cx);
    choose_option(window, &tab, "channels", "channels-stereoLr", cx);
    choose_option(window, &tab, "peak", "peak-infinite", cx);
    choose_option(window, &tab, "latchreset", "latchreset-manual", cx);
    click(window, format!("spectrum-{tab}-toggle-grid"), cx);

    let changed = tab_state(&boot, &tab, cx);
    assert_eq!(changed.band_count, 128);
    assert_eq!(changed.display_mode, SpectrumDisplayMode::Curve);
    assert_eq!(changed.fft_size, 4096);
    assert_eq!(changed.range_db, 120);
    assert_eq!(
        changed.latch_reset,
        rv_audio::analysis::LatchResetMode::Manual
    );
    assert!(!changed.show_grid);
    assert_eq!(cx.read(|cx| pane.read(cx).state_snapshot(cx)), changed);

    click(window, format!("spectrum-{tab}-reset"), cx);

    let reset = tab_state(&boot, &tab, cx);
    assert_eq!(reset, SpectrumState::default());
    assert_eq!(
        cx.read(|cx| pane.read(cx).state_snapshot(cx)),
        SpectrumState::default()
    );
    assert_eq!(cx.read(|cx| pane.read(cx).peak_band_index()), None);
}

#[gpui_kit::test]
fn injected_1khz_sine_lights_spectrum_and_settles_on_stop(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let tab = open_spectrum(&boot, cx);
    let (_window, pane) = open_pane::<SpectrumView>(cx, &boot.state, &tab);

    let rate = 48_000u32;
    let sine: Vec<f32> = (0..4096)
        .map(|index| (std::f32::consts::TAU * 1_000.0 * index as f32 / rate as f32).sin() * 0.9)
        .collect();
    let tap = cx.read(|cx| boot.state.read(cx).app().transport().audio_tap());
    tap.inject_test_samples(&sine, 1, rate, 1.0, 1, 7, rv_audio::TapStreamState::Active);

    let keep_animating = cx.update(|cx| pane.update(cx, |view, cx| view.step_for_test(0.016, cx)));
    assert!(keep_animating, "live audio keeps requesting frames");
    let peak = cx
        .read(|cx| pane.read(cx).peak_band_index())
        .expect("the sine lights one band");
    assert!(
        (30..=42).contains(&peak),
        "1 kHz must land in the log band around 1 kHz, got {peak}"
    );

    tap.inject_test_samples(
        &[0.0; 2048],
        1,
        rate,
        1.0,
        1,
        8,
        rv_audio::TapStreamState::Silent,
    );
    let mut settled = false;
    for _ in 0..400 {
        settled = !cx.update(|cx| pane.update(cx, |view, cx| view.step_for_test(0.05, cx)));
        if settled {
            break;
        }
    }
    assert!(settled, "silence decays to a settled spectrum");
    assert_eq!(cx.read(|cx| pane.read(cx).peak_band_index()), None);
}

#[gpui_kit::test]
fn spectrum_layout_holds_in_rtl_and_narrow_pane(cx: &mut TestAppContext) {
    let boot = boot_with(
        cx,
        BootOptions {
            size: size(px(900.), px(640.)),
            ..Default::default()
        },
    );
    let tab = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_locale(Locale::Ar, cx);
            let tab = state
                .add_canvas_block(PLUGIN, cx)
                .expect("mount spectrum canvas block");
            state.set_editing_layout(false, cx);
            tab
        })
    });
    let root = format!("spectrum-{tab}");
    let header = format!("spectrum-{tab}-header");
    let readout = format!("spectrum-{tab}-readout");
    let canvas = format!("spectrum-{tab}-canvas");

    for locale in [Locale::Ar, Locale::EnUs] {
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.set_locale(locale, cx));
        });
        render(boot.window, cx);
        cx.update_window(boot.window, |_, window, _| {
            assert!(window.find(root.clone()).visible());
            assert!(window.find(canvas.clone()).visible());
            assert!(window.find(readout.clone()).visible());
            assert_within_viewport(
                window,
                &[
                    root.as_str(),
                    header.as_str(),
                    readout.as_str(),
                    canvas.as_str(),
                ],
            );
            assert_no_unexpected_text_overlap(window, Some(&root));
        })
        .expect("workbench");
    }

    until(cx, |cx| {
        cx.update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            window.find(canvas.clone()).visible()
        })
        .expect("workbench")
    });
}

#[gpui_kit::test]
fn real_playback_spectrum_holds_caps_on_pause_and_seek_but_clears_on_next_and_stop(
    cx: &mut TestAppContext,
) {
    use super::playback::{seed_wav, transport, wait_for_signal};
    use rv_audio::{PlayerStatus, analysis::SpectrumPeakMode};
    use rv_ui::WorkbenchState;

    let boot = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let loud = seed_wav(&boot, cx, dir.path(), 1, "Alpha", true);
    let quiet = seed_wav(&boot, cx, dir.path(), 2, "Bravo", false);
    let config = SpectrumState {
        peak_hold: SpectrumPeakMode::Infinite,
        ..Default::default()
    };
    let tab = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let tab = state
                .add_canvas_block(PLUGIN, cx)
                .expect("mount spectrum canvas block");
            let mut ws = state.workspace().clone();
            ws.tabs.get_mut(&tab).expect("spectrum tab").state = encode_state(&config);
            state.apply_synced_workspace(ws, "test", cx);
            state.set_editing_layout(false, cx);
            tab
        })
    });
    let (_, pane) = open_pane::<SpectrumView>(cx, &boot.state, &tab);
    let tap = cx.read(|cx| boot.state.read(cx).app().transport().audio_tap());
    let excite = |cx: &mut TestAppContext| {
        let snapshot = wait_for_signal(cx, &tap, true);
        let cap = cx.update(|cx| {
            pane.update(cx, |view, cx| {
                assert!(view.step_for_test(0.1, cx));
                assert!(view.peak_band_index().is_some());
                let cap = view.peak_caps_for_test();
                assert!(cap > 0.1);
                cap
            })
        });
        (snapshot.voice_id, snapshot.generation, cap)
    };
    transport(
        &boot,
        cx,
        |state, cx| state.play_or_toggle_track(loud, Some(state.query().clone()), cx),
        PlayerStatus::Playing,
        Some(loud),
    );
    let (_, _, cap) = excite(cx);
    transport(
        &boot,
        cx,
        WorkbenchState::toggle_play_pause,
        PlayerStatus::Paused,
        Some(loud),
    );
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            let settled = (0..400).any(|_| !view.step_for_test(0.05, cx));
            assert!(settled && !view.step_for_test(0.05, cx));
            assert_eq!(view.peak_band_index(), None);
            assert!(view.peak_caps_for_test() >= cap);
            assert!(
                !view.is_idle_for_test(cx),
                "held caps keep the analyzer non-idle"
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
    let (voice, generation, cap) = excite(cx);
    transport(
        &boot,
        cx,
        |state, cx| state.seek_for_test(12.0, cx),
        PlayerStatus::Playing,
        Some(loud),
    );
    let seek = wait_for_signal(cx, &tap, false);
    assert_eq!(seek.voice_id, voice);
    assert_ne!(seek.generation, generation);
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            assert!(view.step_for_test(0.1, cx));
            assert!(view.peak_caps_for_test() >= cap);
        })
    });

    transport(
        &boot,
        cx,
        WorkbenchState::play_next,
        PlayerStatus::Playing,
        Some(quiet),
    );
    assert_ne!(wait_for_signal(cx, &tap, false).voice_id, voice);
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            // Option A (default): live bars and released Infinite caps glide down smoothly on Next
            // instead of popping away in 1 frame.
            view.step_for_test(0.016, cx);
            assert!(
                view.peak_caps_for_test() > 0.05 && view.peak_band_index().is_some(),
                "bars and released caps must glide down smoothly on Next"
            );
            for _ in 0..200 {
                view.step_for_test(0.05, cx);
            }
            assert_eq!(view.peak_caps_for_test(), 0.0);
            assert_eq!(view.peak_band_index(), None);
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
            // Stop smoothly decays both bars and Infinite caps rather than popping away in 1 frame.
            assert!(view.step_for_test(0.016, cx));
            assert!(
                view.peak_caps_for_test() > 0.05,
                "bars and caps must glide down smoothly on Stop"
            );
            let settled = (0..400).any(|_| !view.step_for_test(0.05, cx));
            assert!(settled && !view.step_for_test(0.05, cx));
            assert_eq!(view.peak_caps_for_test(), 0.0);
            assert_eq!(view.peak_band_index(), None);
            assert!(view.is_idle_for_test(cx));
        })
    });
}

#[gpui_kit::test]
fn manual_latch_reset_keeps_spectrum_infinite_caps_across_next_and_stop_until_canvas_click(
    cx: &mut TestAppContext,
) {
    use super::playback::{seed_wav, transport, wait_for_signal};
    use rv_audio::{
        PlayerStatus,
        analysis::{LatchResetMode, SpectrumPeakMode},
    };
    use rv_ui::WorkbenchState;

    let boot = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let loud = seed_wav(&boot, cx, dir.path(), 1, "Alpha", true);
    let quiet = seed_wav(&boot, cx, dir.path(), 2, "Bravo", false);
    let config = SpectrumState {
        peak_hold: SpectrumPeakMode::Infinite,
        latch_reset: LatchResetMode::Manual,
        ..Default::default()
    };
    let tab = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let tab = state
                .add_canvas_block(PLUGIN, cx)
                .expect("mount spectrum canvas block");
            let mut ws = state.workspace().clone();
            ws.tabs.get_mut(&tab).expect("spectrum tab").state = encode_state(&config);
            state.apply_synced_workspace(ws, "test", cx);
            state.set_editing_layout(false, cx);
            tab
        })
    });
    let (window, pane) = open_pane::<SpectrumView>(cx, &boot.state, &tab);
    let tap = cx.read(|cx| boot.state.read(cx).app().transport().audio_tap());

    transport(
        &boot,
        cx,
        |state, cx| state.play_or_toggle_track(loud, Some(state.query().clone()), cx),
        PlayerStatus::Playing,
        Some(loud),
    );
    wait_for_signal(cx, &tap, true);
    let cap = cx.update(|cx| {
        pane.update(cx, |view, cx| {
            assert!(view.step_for_test(0.1, cx));
            let cap = view.peak_caps_for_test();
            assert!(cap > 0.1);
            cap
        })
    });

    // Switch to quiet track: bars glide to 0 while Infinite caps remain locked.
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
            assert_eq!(view.peak_band_index(), None);
            assert!(view.peak_caps_for_test() >= cap);
        })
    });

    // Stop: spectrum settles to 0% CPU while retaining locked Infinite caps.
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
            assert!(view.peak_caps_for_test() >= cap);
        })
    });

    // Clicking the spectrum canvas manually clears the locked Infinite caps.
    click(window, format!("spectrum-{tab}-canvas"), cx);
    assert_eq!(cx.read(|cx| pane.read(cx).peak_caps_for_test()), 0.0);
}
