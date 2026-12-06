use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, AppContext, Entity, SharedString, TestAppContext, px, size};
use rv_audio::analysis::ChannelMode;
use rv_audio::{PlayerStateSnapshot, PlayerStatus, TapPoint};
use rv_core::DockZoneId;
use rv_i18n::Locale;
use rv_plugin_api::realtime::STARTUP_PUMP_FRAMES;
use rv_plugin_api::{decode_state, encode_state};
use rv_plugin_oscilloscope::test_support::{
    OscilloscopeState, OscilloscopeView, ScopeLineWidth, ScopeViewMode,
};
use rv_ui::WorkbenchState;
use rv_ui::test_support::{Boot, boot, open_pane, painted_under, render, run_tool_command};
use rv_ui::ui_tree_audit::{assert_no_unexpected_text_overlap, assert_within_viewport};

const PLUGIN: &str = "oscilloscope";
const SAMPLE_RATE: u32 = 48_000;

fn tab_ids(cx: &mut TestAppContext, state: &Entity<WorkbenchState>) -> Vec<String> {
    cx.read(|cx| {
        state
            .read(cx)
            .workspace()
            .tabs
            .values()
            .filter(|tab| tab.plugin == PLUGIN)
            .map(|tab| tab.id.clone())
            .collect()
    })
}

fn open_default_tab(cx: &mut TestAppContext, state: &Entity<WorkbenchState>) -> String {
    let before = tab_ids(cx, state);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            run_tool_command(state, PLUGIN, "open", Vec::new(), cx);
        });
    });
    tab_ids(cx, state)
        .into_iter()
        .find(|id| !before.contains(id))
        .expect("a new oscilloscope tab")
}

fn open_state_tab(
    cx: &mut TestAppContext,
    state: &Entity<WorkbenchState>,
    scope: &OscilloscopeState,
) -> String {
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_plugin_tab(PLUGIN, DockZoneId::Bottom, None, encode_state(scope), cx)
        })
    })
}

fn snapshot(cx: &mut TestAppContext, pane: &Entity<OscilloscopeView>) -> OscilloscopeState {
    cx.read(|cx| pane.read(cx).state_snapshot(cx))
}

fn config_popover_id(tab: &str) -> SharedString {
    SharedString::from(format!("oscilloscope-{tab}-config-popover"))
}

fn ensure_config_open(cx: &mut TestAppContext, window: AnyWindowHandle, tab: &str) {
    let open = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(config_popover_id(tab)).is_some()
        })
        .expect("workbench");
    if open {
        return;
    }
    cx.update_window(window, |_, window, cx| {
        window.click(
            SharedString::from(format!("oscilloscope-{tab}-config-btn")),
            cx,
        );
        window.render_frame(cx);
    })
    .expect("workbench");
}

fn choose(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    tab: &str,
    trigger: &str,
    option: &str,
) {
    ensure_config_open(cx, window, tab);
    cx.update_window(window, |_, window, cx| {
        window.click(
            SharedString::from(format!("oscilloscope-{tab}-sel-{trigger}")),
            cx,
        );
        window.render_frame(cx);
        window.click(
            SharedString::from(format!("oscilloscope-{tab}-opt-{option}")),
            cx,
        );
        window.render_frame(cx);
    })
    .expect("workbench");
}

fn toggle_grid(cx: &mut TestAppContext, window: AnyWindowHandle, tab: &str) {
    ensure_config_open(cx, window, tab);
    cx.update_window(window, |_, window, cx| {
        window.click(
            SharedString::from(format!("oscilloscope-{tab}-opt-grid")),
            cx,
        );
        window.render_frame(cx);
    })
    .expect("workbench");
}

fn reset_to_defaults(cx: &mut TestAppContext, window: AnyWindowHandle, tab: &str) {
    ensure_config_open(cx, window, tab);
    cx.update_window(window, |_, window, cx| {
        window.click(SharedString::from(format!("oscilloscope-{tab}-reset")), cx);
        window.render_frame(cx);
    })
    .expect("workbench");
}

#[gpui_kit::test]
fn opens_overlay_and_xy_tabs_side_by_side_independently(cx: &mut TestAppContext) {
    let boot: Boot = boot(cx);
    let first = open_default_tab(cx, &boot.state);
    let (window, first_pane) = open_pane::<OscilloscopeView>(cx, &boot.state, &first);
    render(cx, window);
    assert_eq!(snapshot(cx, &first_pane).view_mode, ScopeViewMode::Overlay);

    choose(cx, window, &first, "view", "view-xyvector");
    assert_eq!(snapshot(cx, &first_pane).view_mode, ScopeViewMode::XyVector);

    let second = open_default_tab(cx, &boot.state);
    let (second_window, second_pane) = open_pane::<OscilloscopeView>(cx, &boot.state, &second);
    render(cx, second_window);
    assert_eq!(snapshot(cx, &second_pane).view_mode, ScopeViewMode::Overlay);

    // The first tab keeps its own X-Y configuration and the second stays at the defaults.
    assert_eq!(snapshot(cx, &first_pane).view_mode, ScopeViewMode::XyVector);
    let persisted: OscilloscopeState =
        cx.read(|cx| decode_state(&boot.state.read(cx).workspace().tabs[&first].state));
    assert_eq!(persisted.view_mode, ScopeViewMode::XyVector);
    let persisted_second: OscilloscopeState =
        cx.read(|cx| decode_state(&boot.state.read(cx).workspace().tabs[&second].state));
    assert_eq!(persisted_second, OscilloscopeState::default());
}

#[gpui_kit::test]
fn config_popover_updates_state_and_reset_restores_defaults(cx: &mut TestAppContext) {
    let boot: Boot = boot(cx);
    let tab = open_default_tab(cx, &boot.state);
    let (window, pane) = open_pane::<OscilloscopeView>(cx, &boot.state, &tab);
    render(cx, window);

    choose(cx, window, &tab, "view", "view-split");
    assert_eq!(snapshot(cx, &pane).view_mode, ScopeViewMode::Split);
    choose(cx, window, &tab, "time", "time-50");
    assert_eq!(snapshot(cx, &pane).time_window_ms, 50);
    choose(cx, window, &tab, "gain", "gain-2");
    assert_eq!(snapshot(cx, &pane).vertical_gain, 2);
    choose(cx, window, &tab, "width", "width-thick");
    assert_eq!(snapshot(cx, &pane).line_width, ScopeLineWidth::Thick);
    choose(cx, window, &tab, "trail", "trail-heavy");
    choose(cx, window, &tab, "palette", "palette-classic");
    choose(cx, window, &tab, "tap", "tap-postfader");
    assert_eq!(snapshot(cx, &pane).tap_point, TapPoint::PostFader);
    toggle_grid(cx, window, &tab);
    assert!(!snapshot(cx, &pane).show_grid);

    reset_to_defaults(cx, window, &tab);
    assert_eq!(snapshot(cx, &pane), OscilloscopeState::default());
    let persisted: OscilloscopeState =
        cx.read(|cx| decode_state(&boot.state.read(cx).workspace().tabs[&tab].state));
    assert_eq!(persisted, OscilloscopeState::default());

    // Escape closes the anchored popover.
    cx.update_window(window, |_, window, cx| {
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find(config_popover_id(&tab)).is_none());
    })
    .expect("workbench");
}

#[gpui_kit::test]
fn xy_mode_reports_out_of_phase_correlation_and_handles_mono(cx: &mut TestAppContext) {
    let boot: Boot = boot(cx);
    let state = OscilloscopeState {
        view_mode: ScopeViewMode::XyVector,
        ..OscilloscopeState::default()
    };
    let tab = open_state_tab(cx, &boot.state, &state);
    let (window, pane) = open_pane::<OscilloscopeView>(cx, &boot.state, &tab);
    render(cx, window);

    let tap = cx.read(|cx| boot.state.read(cx).app().transport().audio_tap());
    let left: Vec<f32> = (0..2_048)
        .map(|index| {
            (std::f32::consts::TAU * 440.0 * index as f32 / SAMPLE_RATE as f32).sin() * 0.7
        })
        .collect();
    let mut stereo = Vec::with_capacity(left.len() * 2);
    for value in &left {
        stereo.push(*value);
        stereo.push(-*value);
    }
    tap.inject_test_samples(&stereo, 2, SAMPLE_RATE, 1.0, 1, true);
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            assert!(view.step_for_test(cx), "an active signal keeps animating");
        });
    });
    let correlation = cx.read(|cx| pane.read(cx).latest_correlation());
    assert!(
        correlation < -0.95,
        "out-of-phase correlation {correlation}"
    );
    let readout = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            painted_under(window, &format!("oscilloscope-{tab}-readout"))
        })
        .expect("workbench");
    assert!(
        readout.contains("X-Y") && readout.contains("-1.00"),
        "{readout}"
    );

    // A mono source must stay finite and report one channel.
    tap.inject_test_samples(&left, 1, SAMPLE_RATE, 1.0, 2, true);
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            let _ = view.step_for_test(cx);
            assert!(view.latest_correlation().is_finite());
        });
    });
    let readout = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            painted_under(window, &format!("oscilloscope-{tab}-readout"))
        })
        .expect("workbench");
    assert!(
        readout.contains("X-Y") && readout.contains("1ch"),
        "{readout}"
    );
}

#[gpui_kit::test]
fn oscilloscope_split_six_channel_fits_rtl_and_narrow_pane(cx: &mut TestAppContext) {
    let boot: Boot = boot(cx);
    let state = OscilloscopeState {
        view_mode: ScopeViewMode::Split,
        channel_mode: ChannelMode::All,
        ..OscilloscopeState::default()
    };
    let tab = open_state_tab(cx, &boot.state, &state);
    let (window, pane) = open_pane::<OscilloscopeView>(cx, &boot.state, &tab);
    cx.simulate_window_resize(window, size(px(360.), px(240.)));
    render(cx, window);

    let tap = cx.read(|cx| boot.state.read(cx).app().transport().audio_tap());
    let mut samples = Vec::with_capacity(2_048 * 6);
    for frame in 0..2_048 {
        let base = (std::f32::consts::TAU * 330.0 * frame as f32 / SAMPLE_RATE as f32).sin() * 0.6;
        for channel in 0..6 {
            samples.push(base * (1.0 - channel as f32 * 0.1));
        }
    }

    let root = format!("oscilloscope-{tab}");
    let canvas = format!("{root}-canvas");
    for (index, locale) in [Locale::EnUs, Locale::Ar].into_iter().enumerate() {
        let generation = 10 + index as u64;
        tap.inject_test_samples(&samples, 6, SAMPLE_RATE, 1.0, generation, true);
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.set_locale(locale, cx));
            pane.update(cx, |view, cx| {
                let _ = view.step_for_test(cx);
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_no_unexpected_text_overlap(window, Some(&root));
            assert_within_viewport(window, &[&root, &canvas]);
        })
        .expect("workbench");
    }
}

#[gpui_kit::test]
fn player_changed_arms_startup_pump_frames_then_settles(cx: &mut TestAppContext) {
    let boot: Boot = boot(cx);
    let tab = open_default_tab(cx, &boot.state);
    let (window, pane) = open_pane::<OscilloscopeView>(cx, &boot.state, &tab);
    render(cx, window);

    // Idle with empty tap settles immediately.
    assert!(
        !cx.update(|cx| pane.update(cx, |view, cx| view.step_for_test(cx))),
        "idle scope with empty tap should be settled"
    );

    // Playback starting arms STARTUP_PUMP_FRAMES so the first audio blocks are not missed.
    // Flush `PlayerChanged` in the first update, then step all pump frames in one update so
    // implicit GPUI redraws from `cx.notify()` do not double-consume frames between iterations.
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
            while view.step_for_test(cx) {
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
                !view.step_for_test(cx),
                "pump stays settled once startup frames elapse with no audio"
            );
        });
    });
}
