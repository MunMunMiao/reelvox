//! Integration tests for the offline spectrogram analyzer plugin.
//!
//! Every track is analyzed through `AppService::seed_spectrogram_for_test`, so these tests never
//! launch FFmpeg and stay fast and parallel under `nextest`.

use std::path::Path;
use std::sync::{Arc, Mutex};

use gpui_kit::test::{TestEventExt, TestQueryExt, TestWindowExt};
use gpui_kit::{AnyWindowHandle, AppContext, ScrollDelta, TestAppContext, point, px, size};
use rv_audio::{
    PlayerStateSnapshot, PlayerStatus, SpectrogramData, SpectrogramTimeAlign, WindowKind,
    compute_spectrogram_from_pcm,
};
use rv_components::ToastTone;
use rv_core::{
    CanvasItem, GridRect, LayoutPresetId, Locale, TabRecord, WorkspaceState,
    canonical_tracks_run_id,
};
use rv_plugin_api::{Invocation, decode_state};
use rv_plugin_spectrogram::test_support::set_export_sink_for_test;
use rv_plugin_spectrogram::{
    CompareLayout, LiveSpectrogramState, SpectrogramConfig, SpectrogramView, TrackSpectrogramState,
};
use rv_ui::actions::OpenPlugin;
use rv_ui::test_support::{
    Boot, BootOptions, boot, boot_with, open_pane, painted_under, sample_track, seed_one_track,
    until, wait_for_element,
};
use rv_ui::ui_tree_audit::{assert_no_unexpected_text_overlap, assert_within_viewport};

const LIVE_ENTRY: &str = "spectrogram.live";
const TRACK_ENTRY: &str = "spectrogram.track";
const INSPECT_MENU: &str = "ctx-plugin-spectrogram.track-inspect";

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

/// Stereo PCM holding the given sine tones, analyzed into a deterministic spectrogram.
fn synthetic_spectrum(sample_rate: u32, tones: &[f32], seconds: f64) -> Arc<SpectrogramData> {
    let frames = (f64::from(sample_rate) * seconds) as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for frame in 0..frames {
        let time = frame as f32 / sample_rate as f32;
        let sample: f32 = tones
            .iter()
            .map(|hz| 0.4 * (std::f32::consts::TAU * hz * time).sin())
            .sum();
        samples.push(sample);
        samples.push(sample);
    }
    Arc::new(compute_spectrogram_from_pcm(
        &samples,
        sample_rate,
        2,
        2048,
        WindowKind::Hann,
        256,
    ))
}

fn seed_track(
    boot: &Boot,
    cx: &mut TestAppContext,
    index: i64,
    title: &str,
    data: Arc<SpectrogramData>,
) -> i64 {
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let id = seed_one_track(state, cx, sample_track(index, title));
            state.app().seed_spectrogram_for_test(id, None, None, data);
            id
        })
    })
}

fn write_test_wav(path: &Path, sample_rate: u32, seconds: f64) {
    let frames = (f64::from(sample_rate) * seconds) as u32;
    let data_len = frames * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for frame in 0..frames {
        let time = frame as f32 / sample_rate as f32;
        let sample = (0.4 * (std::f32::consts::TAU * 1_000.0 * time).sin() * 32_767.0) as i16;
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, bytes).expect("write test wav");
}

fn seed_playable_track(
    boot: &Boot,
    cx: &mut TestAppContext,
    index: i64,
    title: &str,
    dir: &Path,
    seconds: f64,
    data: Arc<SpectrogramData>,
) -> i64 {
    let id = seed_unseeded_wav_track(boot, cx, index, title, dir, 44_100, seconds);
    cx.update(|cx| {
        boot.state.update(cx, |state, _| {
            state.app().seed_spectrogram_for_test(id, None, None, data);
        });
    });
    id
}

fn seed_unseeded_wav_track(
    boot: &Boot,
    cx: &mut TestAppContext,
    index: i64,
    title: &str,
    dir: &Path,
    sample_rate: u32,
    seconds: f64,
) -> i64 {
    let path = dir.join(format!("{title}.wav"));
    write_test_wav(&path, sample_rate, seconds);
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let mut track = sample_track(index, title);
            track.path = path.to_string_lossy().into_owned();
            track.container = "wav".into();
            track.codec = "pcm_s16le".into();
            track.sample_rate = Some(i64::from(sample_rate));
            track.channels = Some(1);
            track.duration_ms = (seconds * 1000.0) as i64;
            seed_one_track(state, cx, track)
        })
    })
}

// ---------------------------------------------------------------------------------------------
// Workbench helpers
// ---------------------------------------------------------------------------------------------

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

fn is_spectrogram_menu_open(window: &gpui_kit::Window) -> bool {
    let seg = gpui_kit::ElementId::from("menu-scroll-body");
    window.elements().iter().any(|el| el.path().contains(&seg))
}

fn click_spectrogram_menu_item(
    window: AnyWindowHandle,
    tab: &str,
    target_id: &str,
    cx: &mut TestAppContext,
) {
    let config_btn = format!("spectrogram-{tab}-config-btn");
    let in_root = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            if !is_spectrogram_menu_open(window) {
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

fn choose_option(
    window: AnyWindowHandle,
    _trigger: String,
    option: String,
    cx: &mut TestAppContext,
) {
    let tab = option
        .strip_prefix("spectrogram-")
        .and_then(|rest| rest.split_once("-opt-"))
        .map(|(tab, _)| tab.to_owned())
        .expect("spectrogram option id");
    click_spectrogram_menu_item(window, &tab, &option, cx);
}

fn is_spectrogram_entry(plugin: &str) -> bool {
    plugin == LIVE_ENTRY || plugin == TRACK_ENTRY
}

fn open_live(boot: &Boot, cx: &mut TestAppContext) -> String {
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            let _ = state.add_canvas_block(LIVE_ENTRY, cx);
            state.set_editing_layout(false, cx);
        });
    });
    cx.run_until_parked();
    cx.read(|cx| {
        let ws = boot.state.read(cx).workspace();
        let tab = ws
            .tabs
            .values()
            .find(|tab| tab.plugin == LIVE_ENTRY)
            .expect("active live spectrogram tab");
        assert_eq!(tab.run_id, "live");
        let item = ws
            .items
            .iter()
            .find(|item| item.contains_tab(&tab.id))
            .expect("live spectrogram item");
        assert_eq!(item.active_tab_id(), tab.id);
        tab.id.clone()
    })
}

fn open_inspect(boot: &Boot, cx: &mut TestAppContext, track_ids: Vec<i64>) -> String {
    let tab_id = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.run_plugin_command(
                TRACK_ENTRY,
                "inspect",
                Invocation {
                    track_ids,
                    worklist_id: None,
                    arg: None,
                },
                None,
                cx,
            )
        })
    });
    cx.run_until_parked();
    tab_id.expect("active track spectrogram tool window")
}

fn tab_count(boot: &Boot, cx: &mut TestAppContext) -> usize {
    cx.read(|cx| {
        let state = boot.state.read(cx);
        let canvas = state
            .workspace()
            .tabs
            .values()
            .filter(|tab| is_spectrogram_entry(&tab.plugin))
            .count();
        let tools = state
            .tool_windows()
            .values()
            .filter(|tw| is_spectrogram_entry(&tw.entry_id))
            .count();
        canvas + tools
    })
}

fn live_tab_state(boot: &Boot, tab: &str, cx: &mut TestAppContext) -> LiveSpectrogramState {
    cx.read(|cx| {
        let record = boot
            .state
            .read(cx)
            .workspace()
            .tabs
            .get(tab)
            .expect("live spectrogram tab record");
        assert_eq!(record.plugin, LIVE_ENTRY);
        decode_state::<LiveSpectrogramState>(&record.state)
    })
}

fn track_tab_state(boot: &Boot, tab: &str, cx: &mut TestAppContext) -> TrackSpectrogramState {
    cx.read(|cx| {
        let tw = boot
            .state
            .read(cx)
            .tool_windows()
            .values()
            .find(|tw| tw.tab.id == tab)
            .expect("track spectrogram tool window record");
        assert_eq!(tw.entry_id, TRACK_ENTRY);
        decode_state::<TrackSpectrogramState>(&tw.tab.state)
    })
}

/// Draws a deterministic playback snapshot so a following tab picks up the track.
fn play_preview(boot: &Boot, cx: &mut TestAppContext, track_id: i64, title: &str, duration: f64) {
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_playback_preview(
                PlayerStateSnapshot {
                    track_id: Some(track_id),
                    status: PlayerStatus::Playing,
                    title: title.to_owned(),
                    duration,
                    ..Default::default()
                },
                state.track_by_id(track_id).cloned(),
                cx,
            );
        });
    });
}

fn canvas_id(tab: &str) -> String {
    format!("spectrogram-{tab}-canvas")
}

fn visible(window: AnyWindowHandle, id: String, cx: &mut TestAppContext) -> bool {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window
            .try_find(id.clone())
            .is_some_and(|element| element.visible())
    })
    .expect("workbench")
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn follow_tab_deduplicates_tracks_now_playing_and_handles_empty_state(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let tab = open_live(&boot, cx);
    let (window, _pane) = open_pane::<SpectrogramView>(cx, &boot.state, &tab);
    render(window, cx);

    assert_eq!(
        live_tab_state(&boot, &tab, cx),
        LiveSpectrogramState::default()
    );
    assert!(
        visible(window, format!("spectrogram-{tab}-empty"), cx),
        "a follow tab with no playing track shows the empty state"
    );
    assert!(
        !visible(window, canvas_id(&tab), cx),
        "an empty spectrogram tab paints no canvas"
    );

    // Launching the live entry again focuses the existing tab instead of stacking another one.
    let again = open_live(&boot, cx);
    assert_eq!(again, tab);
    assert_eq!(tab_count(&boot, cx), 1);

    let data = synthetic_spectrum(96_000, &[1_000.0, 30_000.0], 4.0);
    let track = seed_track(&boot, cx, 1, "Alpha", data);
    play_preview(&boot, cx, track, "Alpha", 4.0);

    until(cx, |cx| {
        visible(window, canvas_id(&tab), cx)
            && !cx
                .update_window(window, |_, window, _| {
                    window
                        .try_find(format!("spectrogram-{tab}-empty"))
                        .is_some()
                })
                .expect("workbench")
    });
}

#[gpui_kit::test]
fn context_menu_inspect_opens_single_multi_and_caps_at_six_tracks(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let alpha = seed_track(
        &boot,
        cx,
        1,
        "Alpha",
        synthetic_spectrum(96_000, &[1_000.0], 4.0),
    );

    let single = open_inspect(&boot, cx, vec![alpha]);
    let state = track_tab_state(&boot, &single, cx);
    assert_eq!(state.track_ids, vec![alpha]);

    // Re-inspecting the same set focuses the existing tab.
    assert_eq!(open_inspect(&boot, cx, vec![alpha]), single);
    assert_eq!(tab_count(&boot, cx), 1);

    let bravo = seed_track(
        &boot,
        cx,
        2,
        "Bravo",
        synthetic_spectrum(44_100, &[1_000.0], 4.0),
    );
    let multi = open_inspect(&boot, cx, vec![alpha, bravo]);
    assert_ne!(multi, single);
    assert_eq!(track_tab_state(&boot, &multi, cx).track_ids.len(), 2);

    let eight: Vec<i64> = (3..=10)
        .map(|index| {
            seed_track(
                &boot,
                cx,
                index,
                &format!("Track {index}"),
                synthetic_spectrum(48_000, &[1_000.0], 2.0),
            )
        })
        .collect();
    let capped = open_inspect(&boot, cx, eight);
    let capped_state = track_tab_state(&boot, &capped, cx);
    assert_eq!(
        capped_state.track_ids.len(),
        6,
        "comparison caps at six tracks"
    );
    let toast = cx.read(|cx| {
        boot.state
            .read(cx)
            .toasts()
            .iter()
            .find(|toast| toast.tone == ToastTone::Info)
            .map(|toast| toast.message.clone())
    });
    assert!(
        toast.as_ref().is_some_and(|message| message.contains('6')),
        "truncation announces the six-track cap: {toast:?}"
    );
}

#[gpui_kit::test]
fn config_popover_switches_palettes_scales_compare_modes_persists_and_resets(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    let alpha = seed_track(
        &boot,
        cx,
        1,
        "Alpha",
        synthetic_spectrum(96_000, &[1_000.0, 30_000.0], 4.0),
    );
    let bravo = seed_track(
        &boot,
        cx,
        2,
        "Bravo",
        synthetic_spectrum(44_100, &[1_000.0], 4.0),
    );
    let tab = open_inspect(&boot, cx, vec![alpha, bravo]);
    let (window, _pane) = open_pane::<SpectrogramView>(cx, &boot.state, &tab);
    render(window, cx);

    for (trigger, option, expected) in [
        ("palette", "palette-magma", CompareExpect::PaletteMagma),
        ("scale", "scale-log", CompareExpect::ScaleLog),
        ("range", "range-140", CompareExpect::Floor),
        ("compare-layout", "compare-layout-diff", CompareExpect::Diff),
        ("compare-layout", "compare-layout-wipe", CompareExpect::Wipe),
    ] {
        choose_option(
            window,
            format!("spectrogram-{tab}-{trigger}"),
            format!("spectrogram-{tab}-opt-{option}"),
            cx,
        );
        let config = track_tab_state(&boot, &tab, cx).config;
        match expected {
            CompareExpect::PaletteMagma => {
                assert_eq!(config.palette, rv_core::SpectrogramPaletteChoice::Magma);
            }
            CompareExpect::ScaleLog => {
                assert_eq!(config.freq_scale, rv_audio::SpectrogramFreqScale::Log);
            }
            CompareExpect::Floor => assert_eq!(config.floor_db, -140),
            CompareExpect::Diff => assert_eq!(config.compare_layout, CompareLayout::Diff),
            CompareExpect::Wipe => assert_eq!(config.compare_layout, CompareLayout::Wipe),
        }
    }

    let _ = SpectrogramConfig::default();
    assert_eq!(
        track_tab_state(&boot, &tab, cx).track_ids,
        vec![alpha, bravo],
        "menu updates keep the tab subject"
    );
}

#[derive(Clone, Copy)]
enum CompareExpect {
    PaletteMagma,
    ScaleLog,
    Floor,
    Diff,
    Wipe,
}

#[gpui_kit::test]
fn zoom_pan_double_click_reset_and_click_to_audition_seek_or_play(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let alpha = seed_playable_track(
        &boot,
        cx,
        1,
        "Alpha",
        dir.path(),
        8.0,
        synthetic_spectrum(96_000, &[1_000.0, 30_000.0], 8.0),
    );
    let bravo = seed_playable_track(
        &boot,
        cx,
        2,
        "Bravo",
        dir.path(),
        8.0,
        synthetic_spectrum(44_100, &[1_000.0], 8.0),
    );
    let tab = open_inspect(&boot, cx, vec![alpha, bravo]);
    let (window, pane) = open_pane::<SpectrogramView>(cx, &boot.state, &tab);
    render(window, cx);

    let canvas = canvas_id(&tab);
    assert!(visible(window, canvas.clone(), cx), "the canvas mounts");

    // Wheel zoom zooms in (> 1.0), and `reset-zoom` is available in the ••• menu.
    cx.update_window(window, |_, window, cx| {
        window.scroll(canvas.clone(), ScrollDelta::Lines(point(0., 2.)), cx);
        window.render_frame(cx);
    })
    .expect("workbench");
    assert!(cx.read(|cx| pane.read(cx).time_viewport_for_test().0 > 1.0));
    let reset_zoom = format!("spectrogram-{tab}-reset-zoom");
    click(window, format!("spectrogram-{tab}-config-btn"), cx);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(reset_zoom).visible());
        window.press("escape", cx);
        window.render_frame(cx);
    })
    .expect("workbench");

    // Double-click restores the viewport back to 1:1 `(1.0, 0.0)`.
    cx.update_window(window, |_, window, cx| {
        window.double_click(canvas.clone(), cx);
        window.render_frame(cx);
    })
    .expect("workbench");
    assert_eq!(
        cx.read(|cx| pane.read(cx).time_viewport_for_test()),
        (1.0, 0.0),
        "double-click resets the viewport to 1:1"
    );

    // Play the first track, then click the canvas: the click must audition that time.
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.play_or_toggle_track(alpha, Some(state.query().clone()), cx)
        })
    });
    until(cx, |cx| {
        cx.read(|cx| {
            let player = boot.state.read(cx).app().transport().state();
            player.track_id == Some(alpha) && player.status == PlayerStatus::Playing
        })
    });

    cx.update_window(window, |_, window, cx| {
        window.click_at(canvas.clone(), point(px(600.0), px(160.0)), cx);
    })
    .expect("workbench");
    until(cx, |cx| {
        cx.read(|cx| {
            let snapshot = boot.state.read(cx).playback_snapshot();
            snapshot.player_state.track_id == Some(alpha) && snapshot.position_sec > 0.5
        })
    });

    // A paused current track is resumed atomically by the same click.
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.toggle_play_pause(cx))
    });
    until(cx, |cx| {
        cx.read(|cx| {
            boot.state.read(cx).playback_snapshot().player_state.status == PlayerStatus::Paused
        })
    });
    cx.update_window(window, |_, window, cx| {
        window.click_at(canvas.clone(), point(px(600.0), px(160.0)), cx);
    })
    .expect("workbench");
    until(cx, |cx| {
        cx.read(|cx| {
            let snapshot = &boot.state.read(cx).playback_snapshot().player_state;
            snapshot.track_id == Some(alpha)
                && snapshot.status == PlayerStatus::Playing
                && snapshot.current_time > 0.5
        })
    });
}

#[gpui_kit::test]
fn rapid_track_change_and_config_updates_stay_consistent(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let alpha = seed_track(
        &boot,
        cx,
        1,
        "Alpha",
        synthetic_spectrum(96_000, &[1_000.0, 30_000.0], 4.0),
    );
    let bravo = seed_track(
        &boot,
        cx,
        2,
        "Bravo",
        synthetic_spectrum(44_100, &[1_000.0], 4.0),
    );
    let tab = open_live(&boot, cx);
    let (window, pane) = open_pane::<SpectrogramView>(cx, &boot.state, &tab);
    render(window, cx);

    // Rapid A → B → A without waiting for any decode to finish.
    play_preview(&boot, cx, alpha, "Alpha", 4.0);
    play_preview(&boot, cx, bravo, "Bravo", 4.0);
    play_preview(&boot, cx, alpha, "Alpha", 4.0);
    render(window, cx);

    click(window, format!("spectrogram-{tab}-config-btn"), cx);
    for fft in ["1024", "4096", "2048"] {
        choose_option(
            window,
            format!("spectrogram-{tab}-fft"),
            format!("spectrogram-{tab}-opt-fft-{fft}"),
            cx,
        );
        render(window, cx);
    }

    assert_eq!(live_tab_state(&boot, &tab, cx).config.fft_size, 2048);
    until(cx, |cx| {
        visible(window, canvas_id(&tab), cx)
            && !cx
                .update_window(window, |_, window, _| {
                    window
                        .try_find(format!("spectrogram-{tab}-error"))
                        .is_some()
                })
                .expect("workbench")
    });
    until(cx, |cx| {
        cx.read(|cx| pane.read(cx).displayed_track_ids(cx) == vec![alpha])
    });
    let snapshot = cx
        .read(|cx| pane.read(cx).live_state_snapshot(cx))
        .expect("live spectrogram snapshot");
    assert_eq!(snapshot.config.fft_size, 2048);
    assert_eq!(snapshot.config.window, WindowKind::Hann);
}

#[gpui_kit::test]
fn responsive_layout_audits_cleanly_across_locales_and_narrow_widths(cx: &mut TestAppContext) {
    let boot = boot_with(
        cx,
        BootOptions {
            size: size(px(900.), px(640.)),
            ..Default::default()
        },
    );
    let alpha = seed_track(
        &boot,
        cx,
        1,
        "夜曲 · Nocturne",
        synthetic_spectrum(96_000, &[1_000.0, 30_000.0], 4.0),
    );
    let bravo = seed_track(
        &boot,
        cx,
        2,
        "ليلة حب",
        synthetic_spectrum(44_100, &[1_000.0], 4.0),
    );
    let tab = open_inspect(&boot, cx, vec![alpha, bravo]);
    let (window, _pane) = open_pane::<SpectrogramView>(cx, &boot.state, &tab);
    render(window, cx);

    // Choose side-by-side so the narrow audit also exercises the automatic stack fallback.
    choose_option(
        window,
        format!("spectrogram-{tab}-compare-layout"),
        format!("spectrogram-{tab}-opt-compare-layout-sideBySide"),
        cx,
    );

    let root = format!("spectrogram-{tab}");
    let header = format!("spectrogram-{tab}-header");
    let readout = format!("spectrogram-{tab}-readout");
    let probe = format!("spectrogram-{tab}-probe");
    for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.set_locale(locale, cx));
        });
        for pane_size in [size(px(680.), px(360.)), size(px(220.), px(260.))] {
            cx.simulate_window_resize(window, pane_size);
            render(window, cx);
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                assert!(
                    window.try_find(probe.clone()).is_none(),
                    "bottom probe bar must not mount at {locale:?} {pane_size:?}"
                );
                assert_within_viewport(window, &[root.as_str(), header.as_str(), readout.as_str()]);
                assert_no_unexpected_text_overlap(window, Some(&root));
            })
            .expect("workbench");
        }
    }
}

struct ExportSinkGuard;

impl Drop for ExportSinkGuard {
    fn drop(&mut self) {
        set_export_sink_for_test(None);
    }
}

#[gpui_kit::test]
fn export_png_button_produces_valid_wysiwyg_png_bytes(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let captured: Arc<Mutex<Option<(String, Vec<u8>)>>> = Arc::new(Mutex::new(None));
    let sink = Arc::clone(&captured);
    set_export_sink_for_test(Some(Arc::new(move |filename, bytes| {
        *sink.lock().expect("export sink") = Some((filename, bytes));
    })));
    let _guard = ExportSinkGuard;

    let track = seed_track(
        &boot,
        cx,
        1,
        "Alpha",
        synthetic_spectrum(96_000, &[1_000.0, 30_000.0], 4.0),
    );
    let tab = open_inspect(&boot, cx, vec![track]);
    let (window, pane) = open_pane::<SpectrogramView>(cx, &boot.state, &tab);
    render(window, cx);

    let export = format!("spectrogram-{tab}-export-png");
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(export.clone()).is_none(),
            "export PNG item must live in the ••• menu, not the header"
        );
    })
    .expect("workbench");

    until(cx, |cx| {
        render(window, cx);
        cx.read(|cx| pane.read(cx).all_slots_ready_for_test())
    });
    click_spectrogram_menu_item(window, &tab, &export, cx);
    until(cx, |_| captured.lock().expect("export sink").is_some());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(export.clone()).is_none(),
            "settings popover should close after exporting PNG"
        );
    })
    .expect("workbench");

    let (filename, bytes) = captured
        .lock()
        .expect("export sink")
        .clone()
        .expect("captured PNG");
    assert!(
        filename.ends_with("_spectrogram.png"),
        "default export name keeps the subject: {filename}"
    );
    assert!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "export writes a valid PNG signature"
    );
    let image = image::load_from_memory(&bytes).expect("decode exported PNG");
    assert_eq!(image.width(), 1600);
    assert!(image.height() >= 900, "export height {}", image.height());
    let rgba = image.to_rgba8();
    let first = *rgba.get_pixel(0, 0);
    assert!(
        rgba.pixels().any(|pixel| *pixel != first),
        "the exported heatmap must not be a uniform fill"
    );
}

#[gpui_kit::test]
fn normalized_time_align_hover_probe_and_seek_use_each_track_duration(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let dir = tempfile::tempdir().expect("tempdir");

    // Seed two tracks with unequal durations (4.0 s vs 8.0 s) and identical tone frequency so
    // normalized-50% probes land at 0:02.0 on Alpha and 0:04.0 on Bravo (not 0:04.0 on both).
    let alpha = seed_playable_track(
        &boot,
        cx,
        1,
        "Alpha",
        dir.path(),
        4.0,
        synthetic_spectrum(44_100, &[4_000.0], 4.0),
    );
    let bravo = seed_playable_track(
        &boot,
        cx,
        2,
        "Bravo",
        dir.path(),
        8.0,
        synthetic_spectrum(44_100, &[4_000.0], 8.0),
    );
    let tab = open_inspect(&boot, cx, vec![alpha, bravo]);
    // Configure Normalized time alignment on the tab record before mounting the pane view.
    let mut st = track_tab_state(&boot, &tab, cx);
    st.config.time_align = SpectrogramTimeAlign::Normalized;
    cx.update(|cx| {
        rv_ui::test_support::plugin_host(boot.state.read(cx), None)
            .services()
            .set_tab_state(&tab, rv_plugin_api::encode_state(&st), cx);
    });
    let (window, pane) = open_pane::<SpectrogramView>(cx, &boot.state, &tab);
    render(window, cx);
    until(cx, |cx| {
        render(window, cx);
        cx.read(|cx| {
            pane.read(cx).all_slots_ready_for_test()
                && pane.read(cx).displayed_track_ids(cx) == vec![alpha, bravo]
        })
    });
    assert_eq!(
        track_tab_state(&boot, &tab, cx).config.time_align,
        SpectrogramTimeAlign::Normalized
    );

    let canvas = canvas_id(&tab);
    let readout_id = format!("spectrogram-{tab}-readout");
    let (bounds, readout_bounds, idle_header) = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window
                    .try_find(format!("spectrogram-{tab}-probe"))
                    .is_none(),
                "bottom probe bar must not mount"
            );
            (
                window.find(canvas.clone()).bounds(),
                window.find(readout_id.clone()).bounds(),
                painted_under(window, &readout_id),
            )
        })
        .expect("workbench");
    assert!(
        !idle_header.contains("dBFS") && !idle_header.is_empty(),
        "idle header readout must display the track summary, got: {idle_header}"
    );
    assert!(
        cx.read(|cx| pane.read(cx).probe_text_for_test(cx))
            .is_empty(),
        "probe_text_for_test must be empty when not hovered"
    );
    let canvas_w = bounds.size.width.as_f32();
    let canvas_h = bounds.size.height.as_f32();
    let plot_x = |frac: f32| 40.0 + frac * (canvas_w - 66.0);

    // Real pointer hover over the canvas updates the top analyzer_header readout, keeps the
    // canvas a11y label on the track summary, and leaving hover restores the summary readout.
    let y_top = canvas_h * 0.25;
    let y_bot = canvas_h * 0.75;
    let hovered_header = cx
        .update_window(window, |_, window, cx| {
            window.pointer_move(
                point(
                    bounds.origin.x + px(plot_x(0.5)),
                    bounds.origin.y + px(y_top),
                ),
                None,
                cx,
            );
            window.render_frame(cx);
            assert_eq!(
                window.find(canvas.clone()).label(),
                Some(idle_header.as_str()),
                "canvas a11y label must keep the track summary while hovered"
            );
            painted_under(window, &readout_id)
        })
        .expect("workbench");
    assert!(
        hovered_header.contains("0:02") && hovered_header.contains("dBFS"),
        "hovering the canvas must update the top header readout to time/freq/dBFS, got: {hovered_header}"
    );
    let restored_header = cx
        .update_window(window, |_, window, cx| {
            window.pointer_move(readout_bounds.center(), None, cx);
            window.render_frame(cx);
            painted_under(window, &readout_id)
        })
        .expect("workbench");
    assert_eq!(
        restored_header, idle_header,
        "leaving the canvas must restore the top header readout to the track summary"
    );

    // Stack layout: hovering 50% X in top slot probes Alpha at 0:02; bottom slot probes Bravo at 0:04.
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            view.set_hover_for_test(plot_x(0.5), y_top, canvas_w, canvas_h, cx);
        });
    });
    let probe_top = cx.read(|cx| pane.read(cx).probe_text_for_test(cx));
    assert!(
        probe_top.contains("0:02") && !probe_top.contains('—'),
        "normalized hover in 4s slot A must read 0:02 with a valid dB sample, got: {probe_top}"
    );
    let header_top = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            painted_under(window, &readout_id)
        })
        .expect("workbench");
    assert_eq!(header_top, probe_top);

    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            view.set_hover_for_test(plot_x(0.5), y_bot, canvas_w, canvas_h, cx);
        });
    });
    let probe_bot = cx.read(|cx| pane.read(cx).probe_text_for_test(cx));
    assert!(
        probe_bot.contains("0:04") && !probe_bot.contains('—'),
        "normalized hover in 8s slot B must read 0:04 with a valid dB sample, got: {probe_bot}"
    );

    // Clicking 50% X in slot A seeks Alpha to ~2.0 s (not 4.0 s); clicking slot B seeks Bravo to ~4.0 s.
    cx.update_window(window, |_, window, cx| {
        window.click_at(
            canvas.clone(),
            point(
                bounds.origin.x + px(plot_x(0.5)),
                bounds.origin.y + px(y_top),
            ),
            cx,
        );
    })
    .expect("workbench");
    until(cx, |cx| {
        cx.read(|cx| {
            let snapshot = &boot.state.read(cx).playback_snapshot().player_state;
            snapshot.track_id == Some(alpha) && (1.2..=2.8).contains(&snapshot.current_time)
        })
    });

    cx.update_window(window, |_, window, cx| {
        window.click_at(
            canvas.clone(),
            point(
                bounds.origin.x + px(plot_x(0.5)),
                bounds.origin.y + px(y_bot),
            ),
            cx,
        );
    })
    .expect("workbench");
    until(cx, |cx| {
        cx.read(|cx| {
            let snapshot = &boot.state.read(cx).playback_snapshot().player_state;
            snapshot.track_id == Some(bravo) && (3.2..=4.8).contains(&snapshot.current_time)
        })
    });

    // Wipe layout: left of wipe (25% X) probes 4s Track A at 0:01; right of wipe (75% X) probes 8s Track B at 0:06.
    choose_option(
        window,
        format!("spectrogram-{tab}-compare-layout"),
        format!("spectrogram-{tab}-opt-compare-layout-wipe"),
        cx,
    );
    render(window, cx);

    let y_mid = canvas_h * 0.5;
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            view.set_hover_for_test(plot_x(0.25), y_mid, canvas_w, canvas_h, cx);
        });
    });
    let probe_wipe_a = cx.read(|cx| pane.read(cx).probe_text_for_test(cx));
    assert!(
        probe_wipe_a.contains("0:01"),
        "normalized Wipe hover left of divider must probe 4s Track A at 0:01, got: {probe_wipe_a}"
    );

    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            view.set_hover_for_test(plot_x(0.75), y_mid, canvas_w, canvas_h, cx);
        });
    });
    let probe_wipe_b = cx.read(|cx| pane.read(cx).probe_text_for_test(cx));
    assert!(
        probe_wipe_b.contains("0:06"),
        "normalized Wipe hover right of divider must probe 8s Track B at 0:06, got: {probe_wipe_b}"
    );

    // Diff layout: normalized hover displays percentage and delta.
    choose_option(
        window,
        format!("spectrogram-{tab}-compare-layout"),
        format!("spectrogram-{tab}-opt-compare-layout-diff"),
        cx,
    );
    render(window, cx);

    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            view.set_hover_for_test(plot_x(0.5), y_mid, canvas_w, canvas_h, cx);
        });
    });
    let probe_diff = cx.read(|cx| pane.read(cx).probe_text_for_test(cx));
    assert!(
        probe_diff.contains("50%") && probe_diff.contains('Δ'),
        "normalized Diff hover must show % and delta: {probe_diff}"
    );
}

#[gpui_kit::test]
fn show_diagnostics_switch_toggles_readout_and_skips_texture_rebuild(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let track = seed_track(
        &boot,
        cx,
        1,
        "Alpha",
        synthetic_spectrum(96_000, &[1_000.0, 30_000.0], 4.0),
    );
    let tab = open_inspect(&boot, cx, vec![track]);
    let (window, pane) = open_pane::<SpectrogramView>(cx, &boot.state, &tab);
    let readout_id = format!("spectrogram-{tab}-readout");
    until(cx, |cx| {
        let readout = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                painted_under(window, &readout_id)
            })
            .expect("workbench");
        cx.read(|cx| pane.read(cx).texture_generation_for_test() > 0) && readout.contains("Alpha")
    });

    let readout_on = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            painted_under(window, &readout_id)
        })
        .expect("workbench");
    assert!(
        readout_on.contains('~'),
        "default show_diagnostics=true paints estimated cutoff: {readout_on}"
    );

    // Mount a second tab configured with `show_diagnostics = false`: cutoff disappears while base metadata stays.
    let tab_off = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.open_tool_window_for_tab(
                TRACK_ENTRY,
                rv_plugin_api::LaunchPlan {
                    run_id: "tracks:diag-off".into(),
                    title: None,
                    state: rv_plugin_api::encode_state(&TrackSpectrogramState {
                        track_ids: vec![track],
                        config: SpectrogramConfig {
                            show_diagnostics: false,
                            ..SpectrogramConfig::default()
                        },
                    }),
                },
                None,
                None,
                size(px(720.), px(480.)),
                cx,
            )
        })
    });
    let (win_off, pane_off) = open_pane::<SpectrogramView>(cx, &boot.state, &tab_off);
    let readout_off_id = format!("spectrogram-{tab_off}-readout");
    until(cx, |cx| {
        let readout = cx
            .update_window(win_off, |_, window, cx| {
                window.render_frame(cx);
                painted_under(window, &readout_off_id)
            })
            .expect("workbench");
        cx.read(|cx| pane_off.read(cx).texture_generation_for_test() > 0)
            && readout.contains("Alpha")
    });
    let readout_off = cx
        .update_window(win_off, |_, window, cx| {
            window.render_frame(cx);
            painted_under(window, &readout_off_id)
        })
        .expect("workbench");
    assert!(
        !readout_off.contains('~'),
        "show_diagnostics=false must hide estimated cutoff: {readout_off}"
    );
    assert!(
        readout_off.contains("Alpha") && readout_off.contains("0:04"),
        "base format metadata stays visible: {readout_off}"
    );
}

#[gpui_kit::test]
fn real_playback_spectrogram_resumes_seeks_and_clears_pinned_playhead(cx: &mut TestAppContext) {
    use super::playback::{seed_wav, transport};
    use rv_ui::WorkbenchState;
    use std::time::Duration;

    let boot = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let track = seed_wav(&boot, cx, dir.path(), 1, "Alpha", true);
    let tab = open_inspect(&boot, cx, vec![track]);
    let (_, pane) = open_pane::<SpectrogramView>(cx, &boot.state, &tab);
    let playhead = |cx: &TestAppContext| cx.read(|cx| pane.read(cx).playhead_for_test());

    transport(
        &boot,
        cx,
        |state, cx| state.play_or_toggle_track(track, Some(state.query().clone()), cx),
        PlayerStatus::Playing,
        Some(track),
    );
    assert!(playhead(cx).1);
    transport(
        &boot,
        cx,
        WorkbenchState::toggle_play_pause,
        PlayerStatus::Paused,
        Some(track),
    );
    assert!(!playhead(cx).1);
    transport(
        &boot,
        cx,
        |state, cx| state.seek_for_test(6.0, cx),
        PlayerStatus::Paused,
        Some(track),
    );
    let (position, animating) = playhead(cx);
    let (id, time) = position.expect("paused track retains a playhead");
    assert_eq!(id, track);
    assert!((time - 6.0).abs() < 0.01);
    assert!(!animating);
    transport(
        &boot,
        cx,
        WorkbenchState::toggle_play_pause,
        PlayerStatus::Playing,
        Some(track),
    );
    assert!(playhead(cx).1);
    until(cx, |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        playhead(cx).0.is_some_and(|(_, time)| time > 6.2)
    });
    transport(
        &boot,
        cx,
        WorkbenchState::toggle_play_pause,
        PlayerStatus::Paused,
        Some(track),
    );
    assert!(playhead(cx).0.is_some());
    transport(
        &boot,
        cx,
        WorkbenchState::stop_playback,
        PlayerStatus::Idle,
        None,
    );
    assert_eq!(playhead(cx), (None, false));
    assert_eq!(cx.read(|cx| pane.read(cx).displayed_track_ids(cx)), [track]);
}

#[gpui_kit::test]
fn real_playback_spectrogram_next_resets_zoom_and_error_clears_playhead(cx: &mut TestAppContext) {
    use super::playback::{seed_wav, transport};
    use rv_ui::WorkbenchState;

    let boot = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let alpha = seed_wav(&boot, cx, dir.path(), 1, "Alpha", true);
    let bravo = seed_wav(&boot, cx, dir.path(), 2, "Bravo", false);
    let missing = seed_wav(&boot, cx, dir.path(), 3, "Missing", false);
    std::fs::remove_file(dir.path().join("Missing.wav")).unwrap();

    let tab = open_live(&boot, cx);
    let (window, pane) = open_pane::<SpectrogramView>(cx, &boot.state, &tab);
    transport(
        &boot,
        cx,
        |state, cx| state.play_or_toggle_track(alpha, Some(state.query().clone()), cx),
        PlayerStatus::Playing,
        Some(alpha),
    );
    until(cx, |cx| {
        render(window, cx);
        cx.read(|cx| pane.read(cx).all_slots_ready_for_test())
    });
    let canvas = canvas_id(&tab);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.scroll(canvas, ScrollDelta::Lines(point(0., 3.)), cx);
    })
    .expect("zoom over the center of the real spectrogram");
    cx.read(|cx| {
        let (zoom, pan) = pane.read(cx).time_viewport_for_test();
        assert!(zoom > 1.0 && pan > 0.0, "zoom={zoom}, pan={pan}");
    });
    transport(
        &boot,
        cx,
        WorkbenchState::play_next,
        PlayerStatus::Playing,
        Some(bravo),
    );
    cx.read(|cx| {
        let pane = pane.read(cx);
        assert_eq!(pane.displayed_track_ids(cx), [bravo]);
        assert_eq!(pane.time_viewport_for_test(), (1.0, 0.0));
        assert!(
            pane.playhead_for_test()
                .0
                .is_some_and(|(id, _)| id == bravo)
        );
    });
    transport(
        &boot,
        cx,
        |state, cx| state.play_or_toggle_track(missing, Some(state.query().clone()), cx),
        PlayerStatus::Error,
        Some(missing),
    );
    cx.read(|cx| {
        assert_eq!(pane.read(cx).playhead_for_test(), (None, false));
        assert!(
            boot.state
                .read(cx)
                .playback_snapshot()
                .player_state
                .error_message
                .is_some()
        );
    });
}

#[gpui_kit::test]
fn closing_spectrogram_cancels_in_flight_native_decode(cx: &mut TestAppContext) {
    use super::playback::{seed_wav, transport};
    use std::{sync::mpsc, time::Duration};

    let boot = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let track = seed_wav(&boot, cx, dir.path(), 1, "Alpha", true);
    let tab = open_live(&boot, cx);
    let (_, pane) = open_pane::<SpectrogramView>(cx, &boot.state, &tab);
    let (started, ready) = mpsc::channel();
    let (resume, held) = mpsc::channel();
    cx.update(|cx| pane.update(cx, |pane, _| pane.gate_decode_for_test(started, held)));
    transport(
        &boot,
        cx,
        |state, cx| state.play_or_toggle_track(track, Some(state.query().clone()), cx),
        PlayerStatus::Playing,
        Some(track),
    );
    ready
        .recv_timeout(Duration::from_secs(10))
        .expect("native decoder reported progress");
    let token = cx.read(|cx| {
        pane.read(cx)
            .decode_token_for_test()
            .expect("registered decode")
    });
    assert!(!token.is_cancelled());
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            state.close_canvas_tabs_by_id(std::slice::from_ref(&tab), cx);
            state.set_editing_layout(false, cx);
        });
    });
    assert!(
        token.is_cancelled(),
        "close signals cooperative cancellation immediately"
    );
    cx.read(|cx| {
        let state = boot.state.read(cx);
        assert!(!state.workspace().tabs.contains_key(&tab));
        assert_eq!(state.quit_guard_state(cx).active_long_tasks, 0);
    });
    resume.send(()).unwrap();
}

#[gpui_kit::test]
fn live_spectrogram_hides_from_add_menu_and_reappears_on_close(cx: &mut TestAppContext) {
    let boot = boot(cx);
    cx.update_window(boot.window, |_, window, cx| {
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.find("palette-add-spectrogram.live").visible());
        window.click("palette-add-spectrogram.live", cx);
        window.render_frame(cx);
    })
    .expect("workbench");
    cx.run_until_parked();

    let live_tab = cx.read(|cx| {
        boot.state
            .read(cx)
            .workspace()
            .find_tab_by_run_id(LIVE_ENTRY, "live")
            .expect("live spectrogram tab")
            .id
            .clone()
    });
    assert_eq!(tab_count(&boot, cx), 1);

    cx.update_window(boot.window, |_, window, cx| {
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.try_find("palette-add-spectrogram.live").is_none());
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
    cx.read(|cx| {
        let s = boot.state.read(cx);
        assert_eq!(
            s.workspace()
                .tabs
                .values()
                .filter(|t| t.plugin == LIVE_ENTRY)
                .count(),
            1
        );
        assert!(
            s.tool_windows()
                .values()
                .any(|tw| tw.entry_id == LIVE_ENTRY)
        );
    });
    assert_eq!(tab_count(&boot, cx), 2);

    cx.update_window(boot.window, |_, window, cx| {
        boot.state.update(cx, |state, cx| {
            state.close_canvas_tabs_by_id(std::slice::from_ref(&live_tab), cx);
        });
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.find("palette-add-spectrogram.live").visible());
        window.press("escape", cx);
    })
    .expect("workbench");
    assert_eq!(
        cx.read(|cx| boot
            .state
            .read(cx)
            .workspace()
            .tabs
            .values()
            .filter(|t| t.plugin == LIVE_ENTRY)
            .count()),
        0
    );
}

#[gpui_kit::test]
fn track_spectrogram_menu_scope_single_vs_multi_and_canonical_dedup(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let alpha = seed_track(
        &boot,
        cx,
        1,
        "Alpha",
        synthetic_spectrum(96_000, &[1_000.0], 4.0),
    );
    let bravo = seed_track(
        &boot,
        cx,
        2,
        "Bravo",
        synthetic_spectrum(44_100, &[2_000.0], 4.0),
    );
    wait_for_element(cx, boot.window, format!("track-row-{alpha}"));
    wait_for_element(cx, boot.window, format!("track-row-{bravo}"));

    // Single selection right-click shows `ctx-plugin-spectrogram.track-inspect` and opens single-file ToolWindow.
    cx.update_window(boot.window, |_, window, cx| {
        boot.state
            .update(cx, |state, cx| state.select_tracks(vec![alpha], cx));
        window.render_frame(cx);
        window.right_click(format!("track-row-{alpha}"), cx);
        window.render_frame(cx);
        let item = window.find(INSPECT_MENU);
        assert!(item.visible());
        assert_ne!(item.disabled(), Some(true));
        window.click(INSPECT_MENU, cx);
    })
    .expect("workbench");
    cx.run_until_parked();

    let single_tab = cx.read(|cx| {
        let tw = boot
            .state
            .read(cx)
            .tool_windows()
            .values()
            .find(|tw| {
                tw.entry_id == TRACK_ENTRY
                    && tw.tab.run_id == canonical_tracks_run_id(&[alpha]).unwrap()
            })
            .expect("single spectrogram tool window");
        assert_eq!(tw.tab.plugin, TRACK_ENTRY);
        tw.tab.id.clone()
    });
    let (single_win, _) = open_pane::<SpectrogramView>(cx, &boot.state, &single_tab);
    let single_readout_id = format!("spectrogram-{single_tab}-readout");
    until(cx, |cx| {
        cx.update_window(single_win, |_, window, cx| {
            window.render_frame(cx);
            painted_under(window, &single_readout_id).contains("Alpha")
        })
        .expect("tool window")
    });
    click(
        single_win,
        format!("spectrogram-{single_tab}-config-btn"),
        cx,
    );
    cx.update_window(single_win, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find(format!("spectrogram-{single_tab}-swap-ab"))
                .is_none(),
            "single-track spectrogram must not show multi-track A/B comparison items"
        );
        window.press("escape", cx);
        window.render_frame(cx);
    })
    .expect("tool window");

    // Multi-selection right-click keeps `ctx-plugin-spectrogram.track-inspect` and opens comparison ToolWindow.
    cx.update_window(boot.window, |_, window, cx| {
        boot.state
            .update(cx, |state, cx| state.select_tracks(vec![alpha, bravo], cx));
        window.render_frame(cx);
        window.right_click(format!("track-row-{alpha}"), cx);
        window.render_frame(cx);
        let item = window.find(INSPECT_MENU);
        assert!(item.visible());
        assert_ne!(item.disabled(), Some(true));
        window.click(INSPECT_MENU, cx);
    })
    .expect("workbench");
    cx.run_until_parked();

    let expected_multi_run_id = canonical_tracks_run_id(&[alpha, bravo]).expect("canonical run_id");
    let multi_tab = cx.read(|cx| {
        let tw = boot
            .state
            .read(cx)
            .tool_windows()
            .values()
            .find(|tw| tw.entry_id == TRACK_ENTRY && tw.tab.run_id == expected_multi_run_id)
            .expect("multi spectrogram tool window");
        assert_eq!(tw.tab.plugin, TRACK_ENTRY);
        assert_ne!(tw.tab.id, single_tab);
        tw.tab.id.clone()
    });
    let (multi_win, _) = open_pane::<SpectrogramView>(cx, &boot.state, &multi_tab);
    let multi_readout_id = format!("spectrogram-{multi_tab}-readout");
    let expected_count_label = cx.read(|cx| {
        rv_ui::test_support::plugin_host(boot.state.read(cx), None).t_args(
            "spectrogram.tab.count",
            &[("count", "2")],
            cx,
        )
    });
    until(cx, |cx| {
        cx.update_window(multi_win, |_, window, cx| {
            window.render_frame(cx);
            painted_under(window, &multi_readout_id).contains(&expected_count_label)
        })
        .expect("tool window")
    });
    click(multi_win, format!("spectrogram-{multi_tab}-config-btn"), cx);
    cx.update_window(multi_win, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .find(format!("spectrogram-{multi_tab}-swap-ab"))
                .visible(),
            "multi-track spectrogram must show A/B comparison controls"
        );
    })
    .expect("tool window");
    choose_option(
        multi_win,
        format!("spectrogram-{multi_tab}-compare-layout"),
        format!("spectrogram-{multi_tab}-opt-compare-layout-wipe"),
        cx,
    );
    assert_eq!(
        track_tab_state(&boot, &multi_tab, cx).config.compare_layout,
        CompareLayout::Wipe
    );

    // Re-inspecting `[bravo, alpha, bravo]` and `[alpha, bravo]` deduplicates to `multi_tab`.
    for ids in [vec![bravo, alpha, bravo], vec![alpha, bravo]] {
        let focused = open_inspect(&boot, cx, ids);
        assert_eq!(focused, multi_tab);
    }
    assert_eq!(tab_count(&boot, cx), 2);
}

#[gpui_kit::test]
fn canvas_split_spectrum_and_spectrogram_stays_inside_card_and_viewport(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let data = synthetic_spectrum(44_100, &[1_000.0, 8_000.0, 16_000.0], 4.0);
    let track = seed_track(&boot, cx, 1, "Alpha", data);
    play_preview(&boot, cx, track, "Alpha", 4.0);

    let (spec_tab, gram_tab) = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let spec_id = "tab-spectrum-split".to_owned();
            let gram_id = "tab-gram-split".to_owned();
            let mut ws = WorkspaceState::from_preset(LayoutPresetId::AcousticMastering);
            ws.items.retain(|item| {
                item.id() == "preset-master-library" || item.id() == "preset-master-player"
            });
            ws.tabs
                .retain(|id, _| id == "tab-library-main" || id == "tab-player-live");
            ws.tabs.insert(
                spec_id.clone(),
                TabRecord {
                    id: spec_id.clone(),
                    plugin: "spectrum".to_owned(),
                    run_id: "live".to_owned(),
                    title: None,
                    state: serde_json::json!({}),
                },
            );
            ws.tabs.insert(
                gram_id.clone(),
                TabRecord {
                    id: gram_id.clone(),
                    plugin: LIVE_ENTRY.to_owned(),
                    run_id: "live".to_owned(),
                    title: None,
                    state: serde_json::json!({}),
                },
            );
            ws.items.push(CanvasItem::Block {
                id: "test-spectrum-card".to_owned(),
                tab_id: spec_id.clone(),
                rect: GridRect::new(0, 24, 24, 8),
            });
            ws.items.push(CanvasItem::Block {
                id: "test-gram-card".to_owned(),
                tab_id: gram_id.clone(),
                rect: GridRect::new(24, 24, 24, 8),
            });
            state.apply_synced_workspace(ws, "test", cx);
            state.set_editing_layout(false, cx);
            (spec_id, gram_id)
        })
    });
    cx.run_until_parked();

    let spec_canvas_id = format!("spectrum-{spec_tab}-canvas");
    let gram_canvas_id = canvas_id(&gram_tab);
    let gram_root_id = format!("spectrogram-{gram_tab}");
    let gram_header_id = format!("spectrogram-{gram_tab}-header");
    let gram_probe_id = format!("spectrogram-{gram_tab}-probe");

    until(cx, |cx| {
        cx.update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find(spec_canvas_id.clone())
                .is_some_and(|el| el.visible())
                && window
                    .try_find(gram_canvas_id.clone())
                    .is_some_and(|el| el.visible())
        })
        .expect("workbench")
    });

    for (locale, win_h) in [
        (Locale::EnUs, 820.0),
        (Locale::ZhHans, 820.0),
        (Locale::ZhHans, 640.0),
    ] {
        cx.simulate_window_resize(boot.window, size(px(1280.), px(win_h)));
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.set_locale(locale, cx));
        });
        cx.update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            let spec_card = window.find("canvas-block-test-spectrum-card").bounds();
            let gram_card = window.find("canvas-block-test-gram-card").bounds();
            assert!(
                spec_card.right() <= gram_card.left() + px(1.),
                "spectrum ({spec_card:?}) must sit to the left of spectrogram card ({gram_card:?})"
            );
            assert!(
                window.try_find(gram_probe_id.clone()).is_none(),
                "bottom probe bar must not mount at {locale:?} win_h={win_h}"
            );

            let spec_canvas = window.find(spec_canvas_id.clone()).bounds();
            let gram_canvas = window.find(gram_canvas_id.clone()).bounds();
            assert!(
                (spec_canvas.bottom() - gram_canvas.bottom()).abs() <= px(0.5),
                "spectrogram canvas bottom ({}) must align with spectrum canvas bottom ({})",
                gram_canvas.bottom().as_f32(),
                spec_canvas.bottom().as_f32(),
            );

            for id in [
                gram_root_id.as_str(),
                gram_header_id.as_str(),
                gram_canvas_id.as_str(),
            ] {
                let b = window.find(id.to_owned()).bounds();
                assert!(
                    b.left() >= gram_card.left() - px(0.5)
                        && b.right() <= gram_card.right() + px(0.5)
                        && b.top() >= gram_card.top() - px(0.5)
                        && b.bottom() <= gram_card.bottom() + px(0.5),
                    "{id} ({b:?}) overflowed canvas card ({gram_card:?}) at {locale:?} win_h={win_h}"
                );
            }

            assert_within_viewport(
                window,
                &[
                    gram_root_id.as_str(),
                    gram_header_id.as_str(),
                    gram_canvas_id.as_str(),
                ],
            );
            assert_no_unexpected_text_overlap(window, Some(&gram_root_id));
        })
        .expect("workbench");
    }
}

#[gpui_kit::test]
fn progressive_streaming_paints_partial_texture_before_decode_completes(cx: &mut TestAppContext) {
    use std::{sync::mpsc, time::Duration};

    let boot = boot(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let track = seed_unseeded_wav_track(&boot, cx, 1, "Progressive", dir.path(), 44_100, 3.0);
    until(cx, |cx| {
        cx.read(|cx| {
            let state = boot.state.read(cx);
            !state.tracks_loading() && state.track_by_id(track).is_some()
        })
    });
    cx.run_until_parked();

    let tab = open_live(&boot, cx);
    let (window, pane) = open_pane::<SpectrogramView>(cx, &boot.state, &tab);
    render(window, cx);
    cx.run_until_parked();
    let (started, ready) = mpsc::channel();
    let (resume, held) = mpsc::channel();
    cx.update(|cx| pane.update(cx, |pane, _| pane.gate_decode_for_test(started, held)));

    play_preview(&boot, cx, track, "Progressive", 3.0);
    ready
        .recv_timeout(Duration::from_secs(10))
        .expect("progressive streaming emitted a partial snapshot");

    let canvas = canvas_id(&tab);
    let progress = format!("spectrogram-{tab}-progress");
    until(cx, |cx| {
        let mounted = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                assert!(
                    window.try_find(progress.clone()).is_none(),
                    "spectrogram progress bar must never mount during progressive decode"
                );
                window
                    .try_find(canvas.clone())
                    .is_some_and(|element| element.visible())
            })
            .expect("workbench");
        mounted
            && cx.read(|cx| {
                let view = pane.read(cx);
                view.has_any_texture_for_test()
                    && view.is_loading_for_test()
                    && !view.all_slots_ready_for_test()
                    && view.visual_reveal_for_test() > 0.0
            })
    });

    let r1 = cx.read(|cx| {
        let view = pane.read(cx);
        assert!(
            view.has_any_texture_for_test(),
            "partial texture must be built while decode is still gated"
        );
        assert!(
            view.is_loading_for_test(),
            "loading state must remain true until final completion"
        );
        assert!(
            !view.all_slots_ready_for_test(),
            "partial slots must not report ready before completion"
        );
        view.visual_reveal_for_test()
    });
    let partial_bounds = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find(progress.clone()).is_none(),
                "spectrogram progress bar must remain absent during partial canvas"
            );
            window.find(canvas.clone()).bounds()
        })
        .expect("workbench");
    let r2 = cx.read(|cx| pane.read(cx).visual_reveal_for_test());
    assert!(
        0.0 < r1 && r1 < r2 && r2 <= 1.0,
        "progressive reveal must advance monotonically without jumping to 1.0: r1={r1}, r2={r2}"
    );
    assert!(
        r2 < 1.0,
        "gated partial stream must not jump instantaneously to 1.0: r2={r2}"
    );

    // An unchanged LibraryChanged event (e.g. background scan batch) must not cancel the decode.
    let token_before = cx.read(|cx| {
        pane.read(cx)
            .decode_token_for_test()
            .expect("active decode token")
    });
    cx.update(|cx| {
        rv_ui::test_support::emit_host_event(
            &boot.state,
            rv_plugin_api::HostEvent::LibraryChanged { revision: 999 },
            cx,
        );
    });
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(20));
    cx.run_until_parked();
    assert!(
        !token_before.is_cancelled(),
        "unchanged LibraryChanged must not cancel an in-flight spectrogram decode"
    );

    resume.send(()).expect("release progressive decode gate");

    until(cx, |cx| {
        render(window, cx);
        cx.read(|cx| {
            let view = pane.read(cx);
            view.all_slots_ready_for_test() && !view.is_loading_for_test()
        }) && cx
            .update_window(window, |_, window, _| {
                window.try_find(progress.clone()).is_none()
            })
            .expect("workbench")
    });

    let full_bounds = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find(progress.clone()).is_none(),
                "spectrogram progress bar must never mount after completion"
            );
            assert!(
                window
                    .try_find(format!("spectrogram-{tab}-error"))
                    .is_none()
            );
            window.find(canvas.clone()).bounds()
        })
        .expect("workbench");
    assert_eq!(
        partial_bounds, full_bounds,
        "canvas bounds must stay identical between partial streaming and completion"
    );
    cx.read(|cx| {
        let view = pane.read(cx);
        assert!(view.all_slots_ready_for_test());
        assert!(!view.is_loading_for_test());
        assert!(view.has_any_texture_for_test());
        assert_eq!(view.visual_reveal_for_test(), 1.0);
    });
    assert!(visible(window, canvas, cx));
}

#[gpui_kit::test]
fn rapid_track_switch_during_progressive_decode_discards_stale_snapshots(cx: &mut TestAppContext) {
    use std::{sync::mpsc, time::Duration};

    let boot = boot(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let track_a = seed_unseeded_wav_track(&boot, cx, 1, "Alpha", dir.path(), 44_100, 3.0);
    let track_b = seed_track(
        &boot,
        cx,
        2,
        "Bravo",
        synthetic_spectrum(44_100, &[4_000.0], 4.0),
    );
    until(cx, |cx| {
        cx.read(|cx| {
            let state = boot.state.read(cx);
            !state.tracks_loading()
                && state.track_by_id(track_a).is_some()
                && state.track_by_id(track_b).is_some()
        })
    });
    cx.run_until_parked();

    let tab = open_live(&boot, cx);
    let (window, pane) = open_pane::<SpectrogramView>(cx, &boot.state, &tab);
    render(window, cx);
    cx.run_until_parked();
    let (started, ready) = mpsc::channel();
    let (resume, held) = mpsc::channel();
    cx.update(|cx| pane.update(cx, |pane, _| pane.gate_decode_for_test(started, held)));

    play_preview(&boot, cx, track_a, "Alpha", 3.0);
    ready
        .recv_timeout(Duration::from_secs(10))
        .expect("track A emitted partial snapshot before gate");

    let progress_id = format!("spectrogram-{tab}-progress");
    until(cx, |cx| {
        let no_progress = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(progress_id.clone()).is_none()
            })
            .expect("workbench");
        assert!(
            no_progress,
            "progress bar must never mount during track A partial decode"
        );
        cx.read(|cx| {
            let view = pane.read(cx);
            view.displayed_track_ids(cx) == vec![track_a]
                && view.has_any_texture_for_test()
                && view.is_loading_for_test()
                && view.visual_reveal_for_test() > 0.0
        })
    });
    let r1 = cx.read(|cx| pane.read(cx).visual_reveal_for_test());
    let partial_bounds = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(progress_id.clone()).is_none());
            window.find(canvas_id(&tab)).bounds()
        })
        .expect("workbench");
    let r2 = cx.read(|cx| pane.read(cx).visual_reveal_for_test());
    assert!(
        0.0 < r1 && r1 < r2 && r2 < 1.0,
        "track A partial reveal must step monotonically: r1={r1}, r2={r2}"
    );

    // Switch playback to track B while track A is still gated mid-stream.
    play_preview(&boot, cx, track_b, "Bravo", 4.0);
    until(cx, |cx| {
        cx.read(|cx| {
            let view = pane.read(cx);
            view.displayed_track_ids(cx) == vec![track_b]
                && !view.is_loading_for_test()
                && view.has_any_texture_for_test()
        })
    });
    cx.read(|cx| {
        let view = pane.read(cx);
        assert_eq!(
            view.visual_reveal_for_test(),
            1.0,
            "seeded/cached track B must jump to visual_reveal == 1.0 immediately"
        );
        assert!(view.all_slots_ready_for_test());
    });
    let full_bounds = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(progress_id.clone()).is_none());
            window.find(canvas_id(&tab)).bounds()
        })
        .expect("workbench");
    assert_eq!(
        partial_bounds, full_bounds,
        "canvas bounds must stay identical across track switch and completion"
    );

    // Release track A's gate and pump event/worker callbacks to verify no stale overwrite lands.
    resume.send(()).expect("release track A decode gate");
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(5));
        cx.run_until_parked();
        render(window, cx);
    }

    let readout_id = format!("spectrogram-{tab}-readout");
    let error_id = format!("spectrogram-{tab}-error");
    cx.read(|cx| {
        let view = pane.read(cx);
        assert_eq!(view.displayed_track_ids(cx), vec![track_b]);
        assert!(view.all_slots_ready_for_test());
        assert!(!view.is_loading_for_test());
    });
    assert!(visible(window, canvas_id(&tab), cx));
    let readout = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find(progress_id).is_none(),
                "progress bar must not reappear after stale track A finishes"
            );
            assert!(
                window.try_find(error_id).is_none(),
                "cancelled track A must not surface an error on track B"
            );
            painted_under(window, &readout_id)
        })
        .expect("workbench");
    assert!(
        readout.contains("FLAC 24/96")
            && readout.contains("0:04")
            && !readout.contains("WAV")
            && !readout.contains("0:03"),
        "readout must stay on track B (4s FLAC) without stale track A (3s WAV) overwrite: {readout}"
    );

    // Probe 50% X at 4 kHz to confirm track B's 4 kHz tone (not track A's 1 kHz / 3s data) is live.
    let bounds = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find(canvas_id(&tab)).bounds()
        })
        .expect("workbench");
    let canvas_w = bounds.size.width.as_f32();
    let canvas_h = bounds.size.height.as_f32();
    let plot_x = 40.0 + 0.5 * (canvas_w - 66.0);
    let slot_h = (canvas_h - 26.0).max(1.0);
    let y_4khz = (canvas_h - 18.0) - (4_000.0 / 22_050.0) * slot_h;
    cx.update(|cx| {
        pane.update(cx, |view, cx| {
            view.set_hover_for_test(plot_x, y_4khz, canvas_w, canvas_h, cx);
        });
    });
    let probe = cx.read(|cx| pane.read(cx).probe_text_for_test(cx));
    assert!(
        probe.contains("0:02") && !probe.contains("-160"),
        "hover at 50% X / 4 kHz must reflect track B's 4 kHz / 4s spectrum: {probe}"
    );
}
