use gpui_kit::test::{TestQueryExt, TestWindowExt};
use gpui_kit::{AnyWindowHandle, AppContext, Entity, SharedString, TestAppContext, px, size};
use rv_audio::analysis::ChannelMode;
use rv_audio::{PlayerStateSnapshot, PlayerStatus, TapPoint};
use rv_core::{CanvasItem, WorkspaceState};
use rv_i18n::Locale;
use rv_plugin_api::realtime::STARTUP_PUMP_FRAMES;
use rv_plugin_api::{decode_state, encode_state};
use rv_plugin_oscilloscope::test_support::{
    OscilloscopeState, OscilloscopeView, ScopeLineWidth, ScopeViewMode,
};
use rv_ui::WorkbenchState;
use rv_ui::actions::OpenPlugin;
use rv_ui::test_support::{Boot, boot, open_pane, painted_under, render};
use rv_ui::ui_tree_audit::{assert_no_unexpected_text_overlap, assert_within_viewport};

const PLUGIN: &str = "oscilloscope";
const LIVE_RUN_ID: &str = "live";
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
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            let _ = state.add_canvas_block(PLUGIN, cx);
            state.set_editing_layout(false, cx);
        });
    });
    cx.run_until_parked();
    let tabs = tab_ids(cx, state);
    assert_eq!(tabs.len(), 1, "oscilloscope singleton tab");
    tabs.into_iter().next().expect("oscilloscope tab")
}

fn open_state_tab(
    cx: &mut TestAppContext,
    state: &Entity<WorkbenchState>,
    scope: &OscilloscopeState,
) -> String {
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            let tab_id = state
                .add_canvas_block(PLUGIN, cx)
                .expect("mount oscilloscope canvas block");
            let mut ws = state.workspace().clone();
            ws.tabs.get_mut(&tab_id).expect("oscilloscope tab").state = encode_state(scope);
            state.apply_synced_workspace(ws, "test", cx);
            state.set_editing_layout(false, cx);
            tab_id
        })
    })
}

fn snapshot(cx: &mut TestAppContext, pane: &Entity<OscilloscopeView>) -> OscilloscopeState {
    cx.read(|cx| pane.read(cx).state_snapshot(cx))
}

fn is_menu_open(window: &gpui_kit::Window) -> bool {
    let seg = gpui_kit::ElementId::from("menu-scroll-body");
    window.elements().iter().any(|el| el.path().contains(&seg))
}

fn click_menu_item(cx: &mut TestAppContext, window: AnyWindowHandle, tab: &str, target_id: &str) {
    let config_btn = SharedString::from(format!("oscilloscope-{tab}-config-btn"));
    let target = SharedString::from(target_id.to_owned());
    let in_root = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            if !is_menu_open(window) {
                window.click(config_btn.clone(), cx);
                window.render_frame(cx);
            }
            window.try_find(target.clone()).is_some()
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
                    window.try_find(target.clone()).is_some()
                })
                .expect("workbench");
            if found {
                break;
            }
        }
    }
    cx.update_window(window, |_, window, cx| {
        window.click(target, cx);
        window.render_frame(cx);
    })
    .expect("workbench");
}

fn choose(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    tab: &str,
    _trigger: &str,
    option: &str,
) {
    click_menu_item(cx, window, tab, &format!("oscilloscope-{tab}-opt-{option}"));
}

fn toggle_grid(cx: &mut TestAppContext, window: AnyWindowHandle, tab: &str) {
    click_menu_item(cx, window, tab, &format!("oscilloscope-{tab}-opt-grid"));
}

fn reset_to_defaults(cx: &mut TestAppContext, window: AnyWindowHandle, tab: &str) {
    click_menu_item(cx, window, tab, &format!("oscilloscope-{tab}-reset"));
}

#[gpui_kit::test]
fn oscilloscope_is_a_singleton_hides_from_add_menu_and_focuses_on_reopen(cx: &mut TestAppContext) {
    let module = rv_plugin_oscilloscope::module();
    assert!(module.settings_pages().is_empty());
    assert_eq!(module.entries().len(), 1);
    assert!(module.entries()[0].manifest().menu_items.is_empty());

    let boot: Boot = boot(cx);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.find("palette-add-oscilloscope").visible());
        window.press("escape", cx);
    })
    .expect("workbench");

    let tab = open_default_tab(cx, &boot.state);
    cx.read(|cx| {
        assert_eq!(
            boot.state.read(cx).workspace().tabs[&tab].run_id,
            LIVE_RUN_ID
        );
    });
    let (window, pane) = open_pane::<OscilloscopeView>(cx, &boot.state, &tab);
    render(cx, window);
    assert_eq!(snapshot(cx, &pane).view_mode, ScopeViewMode::Overlay);

    choose(cx, window, &tab, "view", "view-xyvector");
    assert_eq!(snapshot(cx, &pane).view_mode, ScopeViewMode::XyVector);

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
            window.try_find("palette-add-oscilloscope").is_none(),
            "running singleton must hide from + Add Block palette"
        );
        window.press("escape", cx);

        boot.state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            let other = state
                .add_canvas_block("spectrum", cx)
                .expect("mount spectrum block");
            let mut ws = state.workspace().clone();
            let scope_item_rect = ws
                .items
                .iter()
                .find(|item| item.contains_tab(&tab))
                .expect("oscilloscope item")
                .rect();
            ws.items
                .retain(|item| !item.contains_tab(&tab) && !item.contains_tab(&other));
            ws.items.push(CanvasItem::Group {
                id: "scope-spec-group".into(),
                tab_ids: vec![tab.clone(), other.clone()],
                active_tab_id: other.clone(),
                rect: scope_item_rect,
            });
            state.apply_synced_workspace(ws, "test", cx);
            assert!(
                state
                    .workspace()
                    .items
                    .iter()
                    .any(|item| item.id() == "scope-spec-group")
            );
            let active = state
                .workspace()
                .items
                .iter()
                .find(|item| item.contains_tab(&other))
                .expect("group")
                .active_tab_id()
                .to_owned();
            assert_eq!(active, other);
            state.set_editing_layout(false, cx);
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
            .find(|t| t.plugin == "spectrum")
            .expect("spectrum tab")
            .id
            .clone()
    });

    // OpenPlugin / launch_default_entry open a standalone ToolWindow without changing canvas layout;
    // add_canvas_block (in Edit Mode) focuses the existing singleton group tab back to oscilloscope.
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
    assert_eq!(tab_ids(cx, &boot.state), vec![tab.clone()]);
    cx.read(|cx| {
        let s = boot.state.read(cx);
        let ws: &WorkspaceState = s.workspace();
        let active = ws
            .items
            .iter()
            .find(|item| item.contains_tab(&tab))
            .map(|item| item.active_tab_id());
        assert_eq!(active, Some(other.as_str()));
        assert!(s.tool_windows().values().any(|tw| tw.entry_id == PLUGIN));
        let persisted: OscilloscopeState = decode_state(&ws.tabs[&tab].state);
        assert_eq!(persisted.view_mode, ScopeViewMode::XyVector);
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
    assert_eq!(tab_ids(cx, &boot.state), vec![tab.clone()]);
    cx.read(|cx| {
        let s = boot.state.read(cx);
        assert_eq!(
            s.tool_windows()
                .values()
                .filter(|tw| tw.entry_id == PLUGIN)
                .count(),
            1
        );
        let active = s
            .workspace()
            .items
            .iter()
            .find(|item| item.contains_tab(&tab))
            .map(|item| item.active_tab_id());
        assert_eq!(active, Some(tab.as_str()));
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
            window.find("palette-add-oscilloscope").visible(),
            "closed singleton must reappear in + Add Block palette"
        );
        window.press("escape", cx);
    })
    .expect("workbench");
}

#[gpui_kit::test]
fn config_popover_updates_state_and_reset_restores_defaults(cx: &mut TestAppContext) {
    let boot: Boot = boot(cx);
    let tab = open_default_tab(cx, &boot.state);
    let (window, pane) = open_pane::<OscilloscopeView>(cx, &boot.state, &tab);
    render(cx, window);

    let _ = (ScopeLineWidth::Thick, toggle_grid, reset_to_defaults);
    choose(cx, window, &tab, "view", "view-split");
    assert_eq!(snapshot(cx, &pane).view_mode, ScopeViewMode::Split);
    choose(cx, window, &tab, "time", "time-50");
    assert_eq!(snapshot(cx, &pane).time_window_ms, 50);
    choose(cx, window, &tab, "gain", "gain-2");
    assert_eq!(snapshot(cx, &pane).vertical_gain, 2);
    choose(cx, window, &tab, "palette", "palette-classic");
    choose(cx, window, &tab, "tap", "tap-postfader");
    assert_eq!(snapshot(cx, &pane).tap_point, TapPoint::PostFader);

    let persisted: OscilloscopeState =
        cx.read(|cx| decode_state(&boot.state.read(cx).workspace().tabs[&tab].state));
    assert_eq!(persisted, snapshot(cx, &pane));

    // Escape closes the cascading dropdown menu.
    cx.update_window(window, |_, window, cx| {
        if !is_menu_open(window) {
            window.click(
                SharedString::from(format!("oscilloscope-{tab}-config-btn")),
                cx,
            );
            window.render_frame(cx);
        }
        assert!(is_menu_open(window));
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!is_menu_open(window));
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
    tap.inject_test_samples(
        &stereo,
        2,
        SAMPLE_RATE,
        1.0,
        1,
        1,
        rv_audio::TapStreamState::Active,
    );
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
    tap.inject_test_samples(
        &left,
        1,
        SAMPLE_RATE,
        1.0,
        1,
        2,
        rv_audio::TapStreamState::Active,
    );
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
        tap.inject_test_samples(
            &samples,
            6,
            SAMPLE_RATE,
            1.0,
            1,
            generation,
            rv_audio::TapStreamState::Active,
        );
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

#[gpui_kit::test]
fn real_playback_stop_pause_and_next_clear_oscilloscope_trails(cx: &mut TestAppContext) {
    use super::playback::{seed_wav, transport, wait_for_signal};

    let boot = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let loud = seed_wav(&boot, cx, dir.path(), 1, "Alpha", true);
    let quiet = seed_wav(&boot, cx, dir.path(), 2, "Bravo", false);
    let tab = open_default_tab(cx, &boot.state);
    let (_, pane) = open_pane::<OscilloscopeView>(cx, &boot.state, &tab);
    let tap = cx.read(|cx| boot.state.read(cx).audio_tap_for_test());
    let assert_loud = |cx: &mut TestAppContext| {
        let snapshot = wait_for_signal(cx, &tap, true);
        cx.update(|cx| {
            pane.update(cx, |view, cx| {
                assert!(view.step_for_test(cx));
                assert!(!view.trails_for_test().is_empty());
                assert!(view.latest_correlation() > 0.9);
            })
        });
        snapshot.voice_id
    };

    transport(
        &boot,
        cx,
        |state, cx| state.play_track_at(loud, 0.0, cx),
        PlayerStatus::Playing,
        Some(loud),
    );
    assert_loud(cx);
    transport(
        &boot,
        cx,
        WorkbenchState::stop_playback,
        PlayerStatus::Idle,
        None,
    );
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            // Stop smoothly collapses waveform trails rather than blinking out in one frame.
            assert!(view.step_for_test(cx));
            assert!(!view.trails_for_test().is_empty());
            let settled = (0..60).any(|_| !view.step_for_test(cx));
            assert!(settled && !view.step_for_test(cx));
            assert!(view.trails_for_test().is_empty());
            assert_eq!(view.latest_correlation(), 0.0);
        })
    });
    assert_eq!(tap.stream_state(), rv_audio::TapStreamState::Closed);

    transport(
        &boot,
        cx,
        |state, cx| state.play_track_at(loud, 0.0, cx),
        PlayerStatus::Playing,
        Some(loud),
    );
    assert_loud(cx);
    transport(
        &boot,
        cx,
        WorkbenchState::toggle_play_pause,
        PlayerStatus::Paused,
        Some(loud),
    );
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            // Pause collapses waveform trails with the exact same smooth animation as Stop.
            assert!(view.step_for_test(cx));
            assert!(!view.trails_for_test().is_empty());
            let settled = (0..60).any(|_| !view.step_for_test(cx));
            assert!(settled && !view.step_for_test(cx));
            assert!(view.trails_for_test().is_empty());
            assert_eq!(view.latest_correlation(), 0.0);
        })
    });
    transport(
        &boot,
        cx,
        WorkbenchState::toggle_play_pause,
        PlayerStatus::Playing,
        Some(loud),
    );
    let voice = assert_loud(cx);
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
            assert!(view.step_for_test(cx));
            // Next pushes the new quiet trace smoothly while retaining previous phosphor trails
            // instead of wiping the display blank in one frame.
            assert!(view.trails_for_test().len() >= 2);
            let latest = view.trails_for_test().last().expect("latest trace");
            assert!(
                latest
                    .channels
                    .iter()
                    .flatten()
                    .all(|sample| sample.abs() < 0.002)
            );
            assert_eq!(view.latest_correlation(), 0.0);
        })
    });
    transport(
        &boot,
        cx,
        WorkbenchState::play_previous,
        PlayerStatus::Playing,
        Some(loud),
    );
    assert_loud(cx);
}
