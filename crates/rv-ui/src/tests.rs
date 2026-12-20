//! Shell tests. They use an in-memory app service and never touch the OS keychain.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::LayoutDirection;
use gpui_kit::test::{ElementSnapshot, TestQueryExt, TestWindowExt};
use gpui_kit::{
    Action, AppContext, Bounds, Entity, Point, TestAppContext, WindowOptions, px, size,
};
use rv_app::{AppService, AppServiceConfig};
use rv_core::{
    AttentionReason, BackendEvent, CanvasItem, CanvasResizeMode, ColorThemeId, ColumnId, GridRect,
    LayoutPresetId, LibraryFilters, LibraryView, Locale, MenuAction, PlaybackMode, SettingsPatch,
    SortDir, SortField, SupportedPlatform, TabRecord, ThemePreference, ThemeTokens, UiFontSize,
    WindowBounds as StoredWindowBounds, WorkspaceState, build_preset_workspace, current_platform,
};
use rv_db::NewTrack;
use rv_i18n::ApplicationMenuState;
use rv_ui_kit::theme::ActiveShellTheme as _;

use crate::menu::{build_gpui_menus, collect_menu_actions};
use crate::state::WorkbenchState;
use crate::test_support::{
    Boot, BootOptions, CompletionGate, boot, boot_first_run, boot_first_run_state, boot_state,
    boot_with, sample_track, seed_one_track, seed_tracks, test_runtime,
};
use crate::{AppRootView, actions};
use rv_components::ToastTone;
use rv_plugin_api::{DEFAULT_KEEP_ALIVE_TTL, KeepAliveKind, encode_state};
use rv_plugin_properties::{PROPERTIES_PLUGIN, PropertiesTabState};
use rv_ui_kit::theme::{self, MonoTheme};

const CHAT_PLUGIN: &str = "chat";

const DATA_GIF: &str = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";

mod playback_queue_contract;
mod reload_contract;
mod settings_contract;

/// Tests that reach `require_media_tool` through a file-local helper enter the serial media group.
#[test]
fn nextest_media_tools_filter_covers_every_ffmpeg_plugin_test() {
    let crate_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let config = std::fs::read_to_string(crate_root.join("../../.config/nextest.toml"))
        .expect("read nextest configuration");
    let override_filter = regex::Regex::new(
        r#"filter = 'package\(=rv-ui\) & binary\(=plugins\) & test\(/([^/]+)/\)'\s+test-group = "media-tools""#,
    )
    .expect("filter pattern");
    let captures = override_filter
        .captures(&config)
        .expect("plugin media-tools override");
    let plugin_filter = regex::Regex::new(&captures[1]).expect("nextest test() filter");

    let mut plugin_test_count = 0;
    for entry in std::fs::read_dir(crate_root.join("tests/plugins")).expect("read plugin tests") {
        let path = entry.expect("plugin test file").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
            continue;
        }
        let module = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .expect("plugin module");
        let source = std::fs::read_to_string(&path).expect("read plugin test source");
        for name in media_tool_tests(&source) {
            plugin_test_count += 1;
            assert!(
                plugin_filter.is_match(&format!("{module}::{name}")),
                "{module}::{name} launches media tools outside its nextest test group"
            );
        }
    }
    assert!(
        plugin_test_count >= 10,
        "found only {plugin_test_count} plugin media-tool tests"
    );
}

fn media_tool_tests(source: &str) -> Vec<String> {
    let header = regex::Regex::new(
        r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)",
    )
    .expect("fn header pattern");
    // (name, is a test, body)
    let mut functions = Vec::new();
    for captures in header.captures_iter(source) {
        let start = captures.get(0).expect("whole match").start();
        let open = start + source[start..].find('{').expect("fn body");
        let mut depth = 0usize;
        let mut end = source.len();
        for (offset, byte) in source.as_bytes()[open..].iter().enumerate() {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + offset + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        let is_test = source[..start]
            .lines()
            .rev()
            .map(str::trim)
            .take_while(|line| line.starts_with("#["))
            .any(|line| {
                line == "#[test]"
                    || line.starts_with("#[gpui_kit::test")
                    || line.starts_with("#[tokio::test")
            });
        functions.push((captures[1].to_owned(), is_test, &source[open..end]));
    }

    let mut reaches_ffmpeg: HashSet<String> = functions
        .iter()
        .filter(|(_, _, body)| body.contains("require_media_tool("))
        .map(|(name, _, _)| name.clone())
        .collect();
    loop {
        let callees: Vec<regex::Regex> = reaches_ffmpeg
            .iter()
            .map(|name| {
                regex::Regex::new(&format!(r"\b{name}\s*(?:::<[^>]*>)?\s*\("))
                    .expect("call pattern")
            })
            .collect();
        let callers: Vec<String> = functions
            .iter()
            .filter(|(name, _, body)| {
                !reaches_ffmpeg.contains(name) && callees.iter().any(|call| call.is_match(body))
            })
            .map(|(name, _, _)| name.clone())
            .collect();
        if callers.is_empty() {
            break;
        }
        reaches_ffmpeg.extend(callers);
    }

    functions
        .into_iter()
        .filter(|(name, is_test, _)| *is_test && reaches_ffmpeg.contains(name))
        .map(|(name, _, _)| name)
        .collect()
}

#[test]
fn image_viewer_window_bounds_respect_visible_insets_except_wayland_fullscreen() {
    let bounds = Bounds::new(Point::default(), size(px(1440.), px(900.)));
    let visible = Bounds::new(gpui_kit::point(px(0.), px(39.)), size(px(1440.), px(861.)));
    assert_eq!(
        crate::app::image_viewer_window_bounds(bounds, visible, false),
        visible
    );
    assert_eq!(
        crate::app::image_viewer_window_bounds(bounds, visible, true),
        bounds
    );
}

#[test]
fn image_viewer_fit_upscales_small_covers_and_preserves_aspect_ratio() {
    let fit = rv_ui_kit::image_zoom::fitted_image_box;
    let (width, height) = fit(300., 300., 1440., 900., 1.);
    assert!(
        width > 650. && height <= 900. * 0.78 + 0.1,
        "{width}x{height}"
    );
    assert!((width - 702.).abs() < 0.1 && (height - 702.).abs() < 0.1);
    assert_eq!(fit(1000., 500., 1000., 1000., 1.), (900., 450.));
    assert_eq!(fit(100., 100., 1440., 900., 1.), (250., 250.));
    assert_eq!(fit(500., 1000., 1000., 1000., 1.), (390., 780.));
}

#[gpui_kit::test]
fn image_viewer_controls_fit_without_clipping_or_overlap(cx: &mut TestAppContext) {
    use crate::ui_tree_audit::{assert_visible_not_clipped, assert_within_viewport};
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_native_dialogs_enabled(true);
            state.open_image_viewer(DATA_GIF.into(), "Cover".into(), None, cx);
        })
    });
    cx.run_until_parked();
    let viewer = cx.update(|cx| cx.windows().into_iter().find(|&w| w != main).unwrap());
    for (width, height) in [(1440., 861.), (600., 600.)] {
        cx.simulate_window_resize(viewer, size(px(width), px(height)));
        for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
            cx.update(|cx| state.update(cx, |state, cx| state.set_locale(locale, cx)));
            cx.update_window(viewer, |_, window, cx| {
                window.render_frame(cx);
                let ids = [
                    "image-viewer-toolbar",
                    "image-viewer-zoom-out",
                    "image-viewer-zoom",
                    "image-viewer-zoom-in",
                    "image-viewer-reset",
                    "image-viewer-close",
                ];
                assert_eq!(
                    window.find("image-viewer-toolbar-items").role(),
                    Some(gpui_kit::Role::Toolbar)
                );
                assert_within_viewport(window, &ids);
                assert_visible_not_clipped(window, &ids);
                let toolbar = window.find("image-viewer-toolbar-items").bounds();
                let zoom_in = window.find("image-viewer-zoom-in").bounds();
                let reset = window.find("image-viewer-reset").bounds();
                let close = window.find("image-viewer-close").bounds();
                assert!(
                    reset.top() >= toolbar.top()
                        && reset.bottom() <= toolbar.bottom()
                        && (reset.center().y - zoom_in.center().y).abs() < px(2.),
                    "reset button must live inside the bottom toolbar alongside zoom-in: reset={reset:?}, zoom_in={zoom_in:?}, toolbar={toolbar:?}"
                );
                let viewer_locale = state.read(cx).image_viewer().locale.unwrap_or(locale);
                if rv_core::is_rtl_locale(viewer_locale) {
                    assert!(
                        reset.right() <= zoom_in.left(),
                        "RTL toolbar must mirror reset to the left of zoom-in: reset={reset:?}, zoom_in={zoom_in:?}"
                    );
                } else {
                    assert!(
                        reset.left() >= zoom_in.right(),
                        "LTR toolbar must place reset to the right of zoom-in: reset={reset:?}, zoom_in={zoom_in:?}"
                    );
                }
                assert!(
                    !toolbar.intersects(&close),
                    "toolbar {toolbar:?} overlaps close {close:?}"
                );
                let toolbar_controls = [
                    "image-viewer-zoom-out",
                    "image-viewer-zoom",
                    "image-viewer-zoom-in",
                    "image-viewer-reset",
                ];
                for (i, id) in toolbar_controls.iter().enumerate() {
                    for other in &toolbar_controls[i + 1..] {
                        let a = window.find(*id).bounds();
                        let b = window.find(*other).bounds();
                        assert!(!a.intersects(&b), "{id} {a:?} overlaps {other} {b:?}");
                    }
                }
            })
            .unwrap();
        }
    }
}

#[track_caller]
pub(crate) fn wait_until(
    cx: &mut TestAppContext,
    mut ready: impl FnMut(&mut TestAppContext) -> bool,
) {
    let deadline = std::time::Instant::now() + crate::test_support::UI_WAIT;
    loop {
        cx.run_until_parked();
        if ready(cx) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "condition did not settle"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Lets a debounced search keystroke fire on the virtual clock, then waits for its reload.
fn settle_search(cx: &mut TestAppContext, state: &Entity<WorkbenchState>) {
    cx.executor().advance_clock(crate::state::SEARCH_DEBOUNCE);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let state = state.read(cx);
            !state.tracks_loading() && !state.search_reload_pending()
        })
    });
}

fn wait_for_element(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle, id: String) {
    wait_until(cx, |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find(gpui_kit::SharedString::from(id.clone()))
                .is_some()
        })
        .unwrap()
    });
}

fn settled_player(
    cx: &mut TestAppContext,
    state: &Entity<WorkbenchState>,
) -> rv_audio::PlayerStateSnapshot {
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).app().playback().snapshot().committed)
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.refresh_playback_snapshot(cx);
            state.playback_snapshot().player_state.clone()
        })
    })
}

fn play_track(
    state: &mut WorkbenchState,
    track_id: i64,
    cx: &mut gpui_kit::Context<WorkbenchState>,
) {
    state.play_or_toggle_track(track_id, Some(state.query().clone()), cx);
}

fn seed_canvas_block(
    state: &mut WorkbenchState,
    plugin: &'static str,
    cx: &mut gpui_kit::Context<WorkbenchState>,
) -> String {
    let was_editing = state.is_editing_layout();
    if !was_editing {
        state.set_editing_layout(true, cx);
    }
    let id = state.focus_or_place_canvas_entry(plugin, cx).unwrap();
    if !was_editing {
        state.set_editing_layout(false, cx);
    }
    id
}

fn write_wav(path: &std::path::Path, millis: u32) {
    let samples = 8 * millis;
    let data_size = samples * 2;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&[1, 0, 1, 0]);
    bytes.extend_from_slice(&8_000_u32.to_le_bytes());
    bytes.extend_from_slice(&16_000_u32.to_le_bytes());
    bytes.extend_from_slice(&[2, 0, 16, 0]);
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_size.to_le_bytes());
    bytes.resize(44 + data_size as usize, 0);
    std::fs::write(path, bytes).unwrap();
}

pub(crate) fn sample_wav(path: &std::path::Path, index: i64, title: &str, millis: u32) -> NewTrack {
    write_wav(path, millis);
    let mut track = sample_track(index, title);
    track.path = path.to_string_lossy().into_owned();
    track.container = "wav".into();
    track.codec = "pcm_s16le".into();
    track.duration_ms = i64::from(millis);
    track
}

fn render(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("render");
}

fn height_near(actual: gpui_kit::Pixels, expected: f32) -> bool {
    (actual.as_f32() - expected).abs() < 1.0
}

fn seed_properties_tab(
    state: &mut WorkbenchState,
    track_ids: Vec<i64>,
    cx: &mut gpui_kit::Context<WorkbenchState>,
) -> String {
    let run_id = rv_core::canonical_tracks_run_id(&track_ids)
        .unwrap_or_else(|| format!("tracks:{}", uuid::Uuid::new_v4()));
    let title = if let [id] = track_ids.as_slice() {
        state.track_by_id(*id).and_then(|row| row.title.clone())
    } else {
        Some(state.t("properties.batch.title"))
    };
    state.open_tool_window_for_tab(
        PROPERTIES_PLUGIN,
        rv_plugin_api::LaunchPlan {
            run_id,
            state: encode_state(&PropertiesTabState {
                track_ids,
                worklist_id: state.active_worklist_id(),
                ..Default::default()
            }),
            title,
        },
        None,
        None,
        size(px(680.), px(560.)),
        cx,
    )
}

/// Give a single-track Properties tab a persisted draft, or remove it. The quit guard is
/// derived from draft data, so a test cannot flag a tab directly.
fn set_test_draft(
    state: &mut WorkbenchState,
    tab_id: &str,
    drafted: bool,
    cx: &mut gpui_kit::Context<WorkbenchState>,
) {
    let mut value = state
        .find_tab_record(tab_id)
        .expect("tab record for test draft")
        .state;
    let track_id = value["trackIds"][0].clone();
    value["draft"] = if drafted {
        serde_json::json!({"trackId": track_id, "fields": {"TITLE": "Unsaved title"}})
    } else {
        serde_json::Value::Null
    };
    state.update_tab_state(tab_id, value, cx);
}

fn set_test_tab_dirty(
    state: &mut WorkbenchState,
    dirty: bool,
    cx: &mut gpui_kit::Context<WorkbenchState>,
) {
    let existing = state
        .tool_windows()
        .values()
        .map(|tw| &tw.tab)
        .chain(state.workspace().tabs.values())
        .find(|tab| tab.plugin == PROPERTIES_PLUGIN)
        .map(|tab| tab.id.clone());
    if let Some(id) = existing {
        set_test_draft(state, &id, dirty, cx);
    } else if dirty {
        let id = seed_properties_tab(state, vec![1], cx);
        set_test_draft(state, &id, true, cx);
    }
}

fn assert_token_parity(theme: MonoTheme, tokens: ThemeTokens) {
    assert_eq!(theme.color_theme, tokens.color_theme);
    let pairs = [
        (theme.bg, tokens.bg),
        (theme.bg_chrome, tokens.bg_chrome),
        (theme.surface_field, tokens.surface_field),
        (theme.surface_inset, tokens.surface_inset),
        (theme.surface_sidebar, tokens.surface_sidebar),
        (theme.bg_elev, tokens.bg_elev),
        (theme.bg_subtle, tokens.bg_subtle),
        (theme.bg_hover, tokens.bg_hover),
        (theme.bg_row_alt, tokens.bg_row_alt),
        (theme.bg_sel, tokens.bg_sel),
        (theme.bg_play, tokens.bg_play),
        (theme.tab_active_bg, tokens.tab_active_bg),
        (theme.tab_active_border, tokens.tab_active_border),
        (theme.tab_hover_bg, tokens.tab_hover_bg),
        (theme.border, tokens.border),
        (theme.border_strong, tokens.border_strong),
        (theme.slider_thumb, tokens.slider_thumb),
        (theme.slider_thumb_border, tokens.slider_thumb_border),
        (theme.input_border, tokens.input_border),
        (theme.switch_track, tokens.switch_track),
        (theme.selection_bg, tokens.selection_bg),
        (theme.fg, tokens.fg),
        (theme.fg_2, tokens.fg_2),
        (theme.fg_3, tokens.fg_3),
        (theme.accent, tokens.accent),
        (theme.accent_soft, tokens.accent_soft),
        (theme.accent_fg, tokens.accent_fg),
        (theme.accent_fill, tokens.accent_fill),
        (theme.accent_fill_hover, tokens.accent_fill_hover),
        (theme.accent_fill_active, tokens.accent_fill_active),
        (theme.accent_fill_fg, tokens.accent_fill_fg),
        (theme.ok, tokens.ok),
        (theme.ok_bg, tokens.ok_bg),
        (theme.warn, tokens.warn),
        (theme.warn_bg, tokens.warn_bg),
        (theme.err, tokens.err),
        (theme.err_bg, tokens.err_bg),
        (theme.err_fg, tokens.err_fg),
        (theme.cue, tokens.cue),
        (theme.cue_bg, tokens.cue_bg),
        (theme.err_fill, tokens.err_fill),
        (theme.err_fill_hover, tokens.err_fill_hover),
        (theme.err_fill_active, tokens.err_fill_active),
        (theme.err_fill_fg, tokens.err_fill_fg),
        (theme.ok_fill, tokens.ok_fill),
        (theme.ok_fill_hover, tokens.ok_fill_hover),
        (theme.ok_fill_active, tokens.ok_fill_active),
        (theme.ok_fill_fg, tokens.ok_fill_fg),
        (theme.warn_fill, tokens.warn_fill),
        (theme.warn_fill_hover, tokens.warn_fill_hover),
        (theme.warn_fill_active, tokens.warn_fill_active),
        (theme.warn_fill_fg, tokens.warn_fill_fg),
        (theme.cue_fill, tokens.cue_fill),
        (theme.cue_fill_hover, tokens.cue_fill_hover),
        (theme.cue_fill_active, tokens.cue_fill_active),
        (theme.cue_fill_fg, tokens.cue_fill_fg),
        (theme.focus, tokens.focus),
        (theme.sb_thumb, tokens.sb_thumb),
        (theme.sb_thumb_hover, tokens.sb_thumb_hover),
        (theme.sb_thumb_active, tokens.sb_thumb_active),
        (theme.sb_track, tokens.sb_track),
        (theme.send_disabled_bg, tokens.send_disabled_bg),
        (theme.send_disabled_fg, tokens.send_disabled_fg),
        (theme.surface_bubble, tokens.surface_bubble),
        (theme.surface_code, tokens.surface_code),
        (theme.surface_button, tokens.surface_button),
        (theme.surface_button_hover, tokens.surface_button_hover),
        (theme.surface_button_active, tokens.surface_button_active),
        (theme.surface_menu_hover, tokens.surface_menu_hover),
        (theme.scrim, tokens.scrim),
        (theme.scrim_overlay, tokens.scrim_overlay),
        (theme.ring_rim, tokens.ring_rim),
        (theme.ring_rim_elev, tokens.ring_rim_elev),
        (theme.focus_halo, tokens.focus_halo),
        (theme.shadow_contact, tokens.shadow_contact),
        (theme.shadow_ambient_sm, tokens.shadow_ambient_sm),
        (theme.shadow_ambient_md, tokens.shadow_ambient_md),
        (theme.shadow_ambient_lg, tokens.shadow_ambient_lg),
        (theme.divider_subtle, tokens.divider_subtle),
        (theme.brand_tile_bg, tokens.brand_tile_bg),
        (theme.brand_tile_border, tokens.brand_tile_border),
        (theme.brand_tile_hub, tokens.brand_tile_hub),
        (theme.viewer_backdrop, tokens.viewer_backdrop),
        (theme.viewer_surface, tokens.viewer_surface),
        (theme.viewer_control_hover, tokens.viewer_control_hover),
        (theme.viewer_control_active, tokens.viewer_control_active),
        (theme.viewer_fg, tokens.viewer_fg),
        (theme.viewer_shadow, tokens.viewer_shadow),
    ];
    for (actual, token) in pairs {
        assert!(theme::hsla_near(actual, theme::rgba_to_hsla(token)));
    }
}

#[gpui_kit::test]
fn arrow_input_app_dispatch_preserves_queue_but_menu_playback_advances(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let ids = ["Alpha", "Bravo", "Charlie"]
                .into_iter()
                .enumerate()
                .map(|(index, title)| {
                    let row = sample_wav(
                        &state.app().data_dir().join(format!("{title}.wav")),
                        index as i64 + 1,
                        title,
                        60_000,
                    );
                    seed_one_track(state, cx, row)
                })
                .collect::<Vec<_>>();
            state
                .app()
                .providers_create(rv_core::CreateProviderInput {
                    kind: rv_core::ProviderKind::Openai,
                    name: "Keyboard test".into(),
                    api_url: Some("http://127.0.0.1:9/v1".into()),
                    models_url: None,
                    openai_api_mode: None,
                    models: Some(vec![rv_core::ProviderModelEntry {
                        id: "gpt-4o".into(),
                        display_name: None,
                        source: rv_core::ModelSource::Manual,
                        supported_reasoning_efforts: Vec::new(),
                        enabled: true,
                    }]),
                    options: None,
                    enabled: Some(true),
                    api_key: Some("sk-test".into()),
                })
                .unwrap();
            let _ = seed_canvas_block(state, CHAT_PLUGIN, cx);
            play_track(state, ids[1], cx);
            ids
        })
    });
    settled_player(cx, &state);
    render(cx, window);
    wait_for_element(cx, window, "composer-editor-slot".into());
    for input in ["chat-composer-editor", "command-center-input"] {
        if input == "command-center-input" {
            cx.update(|cx| {
                state.update(cx, |state, cx| {
                    state.open_command_center(crate::state::CommandCenterMode::Command, cx)
                })
            });
        }
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            window.activate_window();
            if input == "chat-composer-editor" {
                window
                    .within("composer-editor-slot")
                    .click("input-state", cx);
                let editor = window.within("composer-editor-slot").find("input-state");
                assert_eq!(editor.role(), Some(gpui_kit::Role::MultilineTextInput));
                assert_eq!(editor.focused(), Some(true));
            } else {
                window.click(input, cx);
                assert_eq!(window.find(input).focused(), Some(true));
            }
            assert!(window.is_action_available(&gpui_kit::base::input::MoveHome, cx));
        })
        .unwrap();
        for action in [
            &actions::PlaybackNext as &dyn Action,
            &actions::PlaybackPrev,
        ] {
            cx.update(|cx| cx.dispatch_action(action));
            assert_eq!(
                settled_player(cx, &state).track_id,
                Some(ids[1]),
                "App action {} escaped {input}",
                action.name()
            );
        }
        cx.update_window(window, |_, window, cx| {
            for chord in ["cmd-left", "cmd-right", "ctrl-left", "ctrl-right"] {
                window.press(chord, cx);
                assert_eq!(
                    state.read(cx).playback_snapshot().player_state.track_id,
                    Some(ids[1]),
                    "{chord} escaped {input}"
                );
            }
        })
        .unwrap();
        for (action, expected) in [
            (&actions::MenuPlaybackNext as &dyn Action, ids[2]),
            (&actions::MenuPlaybackPrev, ids[1]),
        ] {
            cx.update(|cx| cx.dispatch_action(action));
            assert_eq!(settled_player(cx, &state).track_id, Some(expected));
        }
    }
    cx.update(|cx| state.update(cx, WorkbenchState::close_command_center));
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("library-track-table", cx);
        window.render_frame(cx);
        assert!(!window.is_action_available(&gpui_kit::base::input::MoveHome, cx));
    })
    .unwrap();
    let (next_chord, prev_chord) = if cfg!(target_os = "macos") {
        ("cmd-right", "cmd-left")
    } else {
        ("ctrl-right", "ctrl-left")
    };
    for (chord, expected) in [(next_chord, ids[2]), (prev_chord, ids[1])] {
        cx.update_window(window, |_, window, cx| window.press(chord, cx))
            .unwrap();
        assert_eq!(settled_player(cx, &state).track_id, Some(expected));
    }
    for (action, expected) in [
        (&actions::PlaybackNext as &dyn Action, ids[2]),
        (&actions::PlaybackPrev, ids[1]),
    ] {
        cx.update(|cx| cx.dispatch_action(action));
        assert_eq!(settled_player(cx, &state).track_id, Some(expected));
    }
}

#[gpui_kit::test]
fn deterministic_cover_art_layout_with_sized_images(cx: &mut TestAppContext) {
    use crate::cover::{TrackCover, track_cover};
    use gpui_kit::{InteractiveElement, IntoElement, ParentElement, Styled};
    use rv_components::CoverSize;

    let Boot { state, .. } = boot(cx);
    // Deterministic CoverArt sizing across all 5 CoverSize variants using a synchronous seeded RenderImage.
    let cover_buf = image::RgbaImage::from_pixel(128, 128, image::Rgba([42, 124, 198, 255]));
    let cover_img = Arc::new(gpui_kit::RenderImage::new([image::Frame::new(cover_buf)]));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.seed_cover_image(777, Some("det-hash"), Arc::clone(&cover_img), cx);
            state.seed_cover_image(778, Some("det-hash"), cover_img, cx);
        });
    });

    struct CoverGallery {
        state: Entity<WorkbenchState>,
    }
    impl gpui_kit::Render for CoverGallery {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            cx: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            gpui_kit::div()
                .id("cover-gallery")
                .flex()
                .flex_col()
                .gap_2()
                .p_2()
                .child(
                    gpui_kit::div().flex().gap_2().children(
                        [
                            CoverSize::Xs,
                            CoverSize::Sm,
                            CoverSize::Md,
                            CoverSize::Lg,
                            CoverSize::Xl,
                        ]
                        .into_iter()
                        .map(|size| {
                            track_cover(
                                &self.state,
                                TrackCover {
                                    track_id: 777,
                                    cover_hash: Some("det-hash".into()),
                                    has_cover: true,
                                    cleared: false,
                                    size,
                                    preview: true,
                                    title: None,
                                    subtitle: None,
                                },
                                cx,
                            )
                            .into_any_element()
                        }),
                    ),
                )
                .child(
                    gpui_kit::div().flex().gap_2().children(
                        [
                            CoverSize::Xs,
                            CoverSize::Sm,
                            CoverSize::Md,
                            CoverSize::Lg,
                            CoverSize::Xl,
                        ]
                        .into_iter()
                        .map(|size| {
                            track_cover(
                                &self.state,
                                TrackCover {
                                    track_id: 778,
                                    cover_hash: Some("det-hash".into()),
                                    has_cover: true,
                                    cleared: false,
                                    size,
                                    preview: false,
                                    title: None,
                                    subtitle: None,
                                },
                                cx,
                            )
                            .into_any_element()
                        }),
                    ),
                )
        }
    }

    let gallery_win =
        rv_ui_kit::test_support::open_test_window(cx, Some(size(px(500.), px(360.))), |_, cx| {
            cx.new(|_| CoverGallery {
                state: state.clone(),
            })
        })
        .0;
    render(cx, gallery_win);
    cx.update_window(gallery_win, |_, window, _| {
        for (side_str, outer_side) in [
            ("20", 20.0),
            ("40", 40.0),
            ("44", 44.0),
            ("96", 96.0),
            ("128", 128.0),
        ] {
            let interactive_id = format!("cover-777-{side_str}");
            let interactive = window.find(gpui_kit::SharedString::from(interactive_id));
            assert!(interactive.visible());
            assert_eq!(interactive.focused(), Some(false));
            // The preview button owns the single bordered frame.
            assert!(height_near(interactive.bounds().size.width, outer_side));
            assert!(height_near(interactive.bounds().size.height, outer_side));

            let static_id = format!("cover-778-{side_str}");
            let static_frame = window.find(gpui_kit::SharedString::from(static_id));
            assert!(static_frame.visible());
            assert!(height_near(static_frame.bounds().size.width, outer_side));
            assert!(height_near(static_frame.bounds().size.height, outer_side));
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn shell_theme_maps_monochrome_overlay_and_status_tokens(cx: &mut TestAppContext) {
    cx.update(|cx| {
        rv_components::init(cx);
        cx.set_reduce_motion(true);
        for preference in [ThemePreference::Light, ThemePreference::Dark] {
            theme::apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                preference,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
            let mono = MonoTheme::resolve(ColorThemeId::ArchivalStone, preference, false);
            let shell = cx.shell_theme();
            assert_eq!(shell.is_dark, mono.is_dark);
            assert!(
                shell.scrim.l <= 0.15,
                "scrim must darken the background: {:?}",
                shell.scrim
            );
            assert!(shell.scrim.a >= if mono.is_dark { 0.52 } else { 0.22 });
            for (name, actual, expected) in [
                ("overlay", shell.scrim, mono.scrim),
                ("primary", shell.accent_fill, mono.accent_fill),
                (
                    "primary_foreground",
                    shell.accent_fill_fg,
                    mono.accent_fill_fg,
                ),
                ("slider_bar", shell.accent, mono.accent),
                ("switch", shell.switch_track, mono.switch_track),
                ("success", shell.ok_fill, mono.ok_fill),
                ("warning", shell.warn_fill, mono.warn_fill),
                ("info", shell.cue_fill, mono.cue_fill),
                ("danger", shell.err_fill, mono.err_fill),
                ("tab", shell.bg_chrome, mono.bg_chrome),
                ("tab_foreground", shell.fg_2, mono.fg_2),
                ("tab_active", shell.tab_active_bg, mono.tab_active_bg),
                ("popover", shell.bg_elev, mono.bg_elev),
                ("muted", shell.bg_subtle, mono.bg_subtle),
                ("muted_foreground", shell.fg_3, mono.fg_3),
                ("surface_code", shell.surface_code, mono.surface_code),
            ] {
                assert!(
                    theme::hsla_near(actual, expected),
                    "{preference:?}: {name}: {actual:?} != {expected:?}"
                );
            }
        }
    });
}

#[gpui_kit::test]
fn theme_and_tokens_parity(cx: &mut TestAppContext) {
    let light = MonoTheme::from_tokens(ThemeTokens::light(ColorThemeId::ArchivalStone), false);
    let dark = MonoTheme::from_tokens(ThemeTokens::dark(ColorThemeId::ArchivalStone), true);
    assert_token_parity(light, ThemeTokens::light(ColorThemeId::ArchivalStone));
    assert_token_parity(dark, ThemeTokens::dark(ColorThemeId::ArchivalStone));
    assert!(!light.is_dark && dark.is_dark);
    assert_eq!(rv_ui_kit::theme::metrics::RADIUS_SM, px(rv_core::RADIUS_SM));
    assert!(MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::System, true).is_dark);
    assert!(
        !MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::System, false).is_dark
    );
    let features = theme::tabular_font_features();
    assert!(
        features
            .tag_value_list()
            .iter()
            .any(|(tag, value)| AsRef::<str>::as_ref(tag) == "tnum" && *value == 1)
    );
    cx.update(|cx| {
        rv_components::init(cx);
        cx.set_reduce_motion(true);
        theme::apply_theme_to_gpui(
            ColorThemeId::ArchivalStone,
            ThemePreference::Dark,
            Locale::EnUs,
            false,
            UiFontSize::Default,
            cx,
        );
        assert!(cx.shell_theme().is_dark);
        theme::apply_theme_to_gpui(
            ColorThemeId::ArchivalStone,
            ThemePreference::Light,
            Locale::Ar,
            true,
            UiFontSize::Default,
            cx,
        );
        assert!(!cx.shell_theme().is_dark);
        assert_eq!(LayoutDirection::global(cx), LayoutDirection::Rtl);
        for locale in [
            Locale::EnUs,
            Locale::ZhHans,
            Locale::ZhHantHk,
            Locale::ZhHantTw,
            Locale::Ja,
            Locale::Ko,
            Locale::Es,
            Locale::Fr,
            Locale::Ru,
        ] {
            theme::apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::System,
                locale,
                false,
                UiFontSize::Default,
                cx,
            );
            assert_eq!(LayoutDirection::global(cx), LayoutDirection::Ltr);
        }
    });
}

#[gpui_kit::test]
fn menu_template_covers_all_75_actions_and_10_locales(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::plugins::PluginRegistry::install(cx, crate::plugins::builtin_modules());
        for platform in [
            SupportedPlatform::Darwin,
            SupportedPlatform::Win32,
            SupportedPlatform::Linux,
        ] {
            for locale in [
                Locale::EnUs,
                Locale::ZhHans,
                Locale::ZhHantHk,
                Locale::ZhHantTw,
                Locale::Ja,
                Locale::Ko,
                Locale::Ar,
                Locale::Es,
                Locale::Fr,
                Locale::Ru,
            ] {
                let menus = build_gpui_menus(
                    ApplicationMenuState {
                        locale,
                        theme: ThemePreference::Dark,
                        playback_mode: PlaybackMode::Shuffle,
                        dsp_enabled: false,
                        platform,
                        is_dev: false,
                        editing_layout: false,
                        library_mounted: true,
                        active_worklist_is_watched: false,
                        welcome_active: false,
                    },
                    cx,
                );
                assert!(!menus.is_empty());
                let found = collect_menu_actions(&menus);
                let set = found.into_iter().collect::<HashSet<_>>();
                assert_eq!(set.len(), MenuAction::ALL.len(), "{platform:?} {locale}");
                for action in MenuAction::ALL {
                    assert!(set.contains(&action), "{action} missing for {locale}");
                }
            }
        }
    });
}

#[gpui_kit::test]
fn properties_tab_persists_sub_tab_and_draft(cx: &mut TestAppContext) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_native_dialogs_enabled(true);
            let mut track = sample_wav(&state.app().data_dir().join("alpha.wav"), 1, "Alpha", 1000);
            track.tags.insert("TITLE".into(), vec!["Alpha".into()]);
            let ids = state.app().repo().upsert_tracks(&[track]).unwrap();
            seed_properties_tab(state, vec![ids.track_ids_by_key["track-1"]], cx)
        })
    });
    cx.run_until_parked();
    let tool_window = cx
        .update(|cx| cx.windows().into_iter().find(|&w| w != main))
        .expect("properties tool window");
    let field = format!("track-field-{id}-TITLE");
    wait_for_element(cx, tool_window, field.clone());
    cx.update_window(tool_window, |_, window, cx| {
        assert_ne!(window.find(field.clone()).disabled(), Some(true));
        window.click(field.clone(), cx);
        window.press("secondary-a", cx);
    })
    .unwrap();
    crate::test_support::edit_text(cx, tool_window, "z");
    crate::test_support::until(cx, |cx| {
        cx.read(|cx| {
            state
                .read(cx)
                .find_tab_record(&id)
                .is_some_and(|rec| rec.state["draft"]["fields"]["TITLE"] == "z")
        })
    });
    cx.update(|cx| {
        let state = state.read(cx);
        assert!(state.tab_dirty(&id, cx));
    });
    cx.update_window(tool_window, |_, window, cx| {
        window.click(format!("properties-tab-file-{id}"), cx);
        window.render_frame(cx);
        assert_eq!(
            window.find(format!("properties-tab-file-{id}")).selected(),
            Some(true)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn shell_renders_exact_layout_metrics_and_stubs(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(height_near(
            window.find("top-titlebar").bounds().size.height,
            40.0
        ));
        assert!(window.try_find("canvas-stage").is_some());
        assert!(window.try_find("library-plugin-root").is_some());
        assert!(window.try_find("library-track-table").is_some());
        assert!(
            window
                .try_find("canvas-block-preset-classic-library")
                .is_some()
        );
        assert!(
            window
                .try_find("canvas-group-preset-classic-right")
                .is_some()
        );
        assert!(
            window
                .try_find("canvas-block-preset-classic-player")
                .is_some()
        );
    })
    .unwrap();
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_tracks(vec![ids[0], ids[1]], cx);
            state.open_settings(crate::state::SettingsTab::PlaybackControl, cx);
            // Switch to Blank so transcode.queue + chat can co-exist on the grid.
            state.set_editing_layout(true, cx);
            state.apply_layout_preset(LayoutPresetId::Blank, cx);
            seed_canvas_block(state, CHAT_PLUGIN, cx);
            seed_canvas_block(state, "transcode.queue", cx);
            state.set_editing_layout(false, cx);
            seed_properties_tab(state, vec![ids[0]], cx);
            state.run_plugin_command(
                PROPERTIES_PLUGIN,
                "edit",
                state.selection_invocation(),
                None,
                cx,
            );
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("settings-dialog").is_some());
        assert!(window.try_find("settings-breadcrumb-section").is_some());
        assert!(window.try_find("settings-active-tab").is_none());
    })
    .unwrap();
    let canvas_tabs = cx.update(|cx| {
        state
            .read(cx)
            .workspace()
            .tabs
            .iter()
            .map(|(id, tab)| {
                let prefix = match tab.plugin.as_str() {
                    CHAT_PLUGIN => "chat-tab-pane",
                    "transcode.queue" => "transcode-queue-pane",
                    other => panic!("unexpected canvas plugin {other}"),
                };
                (id.clone(), format!("{prefix}-{id}"))
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(canvas_tabs.len(), 2, "{canvas_tabs:?}");
    for (_, pane) in &canvas_tabs {
        let pane = pane.clone();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window
                    .try_find(gpui_kit::SharedString::from(pane.clone()))
                    .is_some(),
                "missing active canvas pane {pane}"
            );
        })
        .unwrap();
    }
    cx.read(|cx| {
        assert_eq!(state.read(cx).tool_windows().len(), 2);
    });
}

#[gpui_kit::test]
fn locale_switch_and_rtl_rendering(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_locale(Locale::ZhHans, cx));
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let label = window
            .find("command-trigger-text")
            .label()
            .unwrap_or("")
            .to_owned();
        assert_eq!(label, "搜索曲目，或输入 > 运行命令…");
        assert_eq!(LayoutDirection::global(cx), LayoutDirection::Ltr);
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_locale(Locale::Ar, cx));
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(LayoutDirection::global(cx), LayoutDirection::Rtl);
        assert_eq!(
            window.find("command-trigger-text").label(),
            Some(rv_i18n::t(Locale::Ar, "shell.commandCenter.placeholder"))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn theme_toggle_updates_gpui_theme(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_theme(ThemePreference::Light, cx));
        assert!(!cx.shell_theme().is_dark);
        assert!(!state.read(cx).mono_theme().is_dark);
        state.update(cx, |state, cx| state.set_theme(ThemePreference::Dark, cx));
        assert!(cx.shell_theme().is_dark);
        assert!(state.read(cx).mono_theme().is_dark);
        state.update(cx, |state, cx| {
            state.set_system_dark(false, cx);
            state.set_theme(ThemePreference::System, cx);
        });
        assert!(!state.read(cx).is_dark());
    });
    render(cx, window);
}

#[gpui_kit::test]
fn project_tabs_crud_switch_rename_duplicate_delete_reorder(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    render(cx, window);
    let initial = cx.update(|cx| state.read(cx).worklists().len());
    let initial_id = cx.update(|cx| state.read(cx).worklists()[0].id);
    wait_for_element(cx, window, format!("worklist-tab-{initial_id}"));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("worklist-create").is_none());
        assert!(
            window
                .try_find(format!("worklist-tab-actions-{initial_id}"))
                .is_none()
        );
        window.right_click(format!("worklist-tab-{initial_id}"), cx);
    })
    .unwrap();
    wait_for_element(cx, window, "worklist-actions-surface".into());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window
            .within("worklist-actions-surface")
            .click("menu-worklist-new", cx);
    })
    .unwrap();
    // Worklist writes from the UI land off the GPUI thread.
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).worklists().len() > initial)
    });
    let created = cx.update(|cx| state.read(cx).worklists().len());
    let active = cx.update(|cx| {
        state
            .read(cx)
            .worklists()
            .last()
            .expect("created worklist")
            .id
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.rename_worklist_now(active, "Renamed List".into(), cx)
        });
    });
    assert_eq!(
        cx.update(|cx| {
            state
                .read(cx)
                .worklists()
                .iter()
                .find(|worklist| worklist.id == active)
                .unwrap()
                .name
                .clone()
        }),
        "Renamed List"
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.apply_menu_action(MenuAction::WorklistDuplicate, cx);
        });
    });
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).worklists().len() > created)
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let ids = state
                .worklists()
                .iter()
                .map(|worklist| worklist.id)
                .rev()
                .collect();
            state.reorder_worklists_now(ids, cx);
        });
    });
    let before_delete = cx.update(|cx| state.read(cx).worklists().len());
    let active_after = cx.update(|cx| {
        state
            .read(cx)
            .worklists()
            .first()
            .expect("remaining worklist")
            .id
    });
    wait_for_element(cx, window, format!("worklist-tab-{active_after}"));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("worklist-tab-{active_after}"), cx);
    })
    .unwrap();
    wait_for_element(cx, window, "worklist-actions-surface".into());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window
            .within("worklist-actions-surface")
            .click("menu-worklist-delete", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).worklists().len() < before_delete)
    });
    assert!(cx.update(|cx| state.read(cx).worklists().len()) >= 1);
}

#[gpui_kit::test]
fn command_center_search_filters_and_sort(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("command-center-trigger", cx);
    })
    .unwrap();
    assert!(cx.update(|cx| state.read(cx).command_center_open()));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("command-item-0", cx);
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_search_text("abc", cx);
            assert!(state.search_uses_fts());
            state.set_search_text("", cx);
            assert!(state.query().text.is_none());
            state.set_view(LibraryView::NeedsAttention, cx);
            state.set_format_filter(Some("FLAC".into()), cx);
            state.set_has_cover_filter(Some(false), cx);
            state.set_year_range_filter(Some(1990), Some(2024), cx);
            state.toggle_attention_reason(AttentionReason::NoCover, cx);
            state.set_sort(SortField::Title, SortDir::Desc, cx);
        });
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_view(LibraryView::All, cx);
            state.set_format_filter(Some("mp3".into()), cx);
            state.set_has_cover_filter(Some(true), cx);
            state.set_sort(SortField::Artist, SortDir::Asc, cx);
            state.set_sort(SortField::WorklistPosition, SortDir::Asc, cx);
            state.clear_filters(cx);
        });
    });
    let query = cx.update(|cx| state.read(cx).query().clone());
    assert_eq!(query.view, Some(LibraryView::All));
    assert_eq!(
        query.sort.map(|spec| spec.field),
        Some(SortField::WorklistPosition)
    );
}

#[gpui_kit::test]
fn toast_manager_animates_enter_exit_and_pauses_retry_while_scanning(cx: &mut TestAppContext) {
    use rv_components::ToastTransitionStatus;

    let state = boot_state(cx, false, |_| {});
    cx.update(|cx| cx.set_reduce_motion(false));
    let status_of = |cx: &mut TestAppContext, id: u64| {
        cx.update(|cx| {
            state
                .read(cx)
                .toast_entries()
                .find(|(toast, _)| toast.id == id)
                .map(|(_, status)| status)
        })
    };

    let id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.push_toast("Library saved".into(), ToastTone::Ok, cx);
            state.toasts().last().expect("pushed toast").id
        })
    });
    assert_eq!(status_of(cx, id), Some(ToastTransitionStatus::Starting));

    // The enter transition settles one pump tick after `dur_base`.
    cx.executor()
        .advance_clock(rv_ui_kit::motion::dur_base() + rv_ui_kit::motion::dur_snap());
    assert_eq!(status_of(cx, id), Some(ToastTransitionStatus::Present));

    // Four seconds after entering it starts the exit transition ...
    cx.executor().advance_clock(Duration::from_secs(4));
    assert_eq!(status_of(cx, id), Some(ToastTransitionStatus::Ending));

    // ... and unmounts once the exit animation has elapsed.
    cx.executor()
        .advance_clock(rv_ui_kit::motion::dur_snap() * 2);
    assert_eq!(status_of(cx, id), None);

    // A retry toast stays mounted while the scan gate is closed ...
    let retry = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_import_scanning_for_test(true, cx);
            state.push_retry_toast_for_test("Import failed".into(), cx)
        })
    });
    cx.executor().advance_clock(Duration::from_secs(6));
    assert_eq!(status_of(cx, retry), Some(ToastTransitionStatus::Present));

    // ... and auto-hides once scanning finishes.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_import_scanning_for_test(false, cx)
        });
    });
    cx.executor()
        .advance_clock(Duration::from_secs(4) + rv_ui_kit::motion::dur_snap() * 2);
    assert_eq!(status_of(cx, retry), None);
}

#[gpui_kit::test]
fn shell_accesskit_names_footer_results_and_announces_toasts(cx: &mut TestAppContext) {
    use gpui_kit::accesskit::{Live, Role};
    use rv_components::toast::accesskit_probe;
    // The command list container is rendered by `MonoCommand` (`gpui-base` command), which gives it
    // `Role::ListBox` but no `test_support()`, so it is invisible to `ElementSnapshot`. Its
    // semantics can only be read from gpui-fast's native accessibility tree, and that tree is
    // built only when `GPUI_A11Y_ACTIVE=1` was present at process start:
    // `gpui_fast::a11y::set_a11y_active_for_tests` is `pub(crate)`, so a test cannot flip it.
    // Re-executing this one test with the variable set is therefore the only way to keep the
    // assertion rather than silently skipping it (compare `settings/tests.rs`, which skips).
    // Revisit when that setter becomes public or the list gains `test_support()`.
    //
    // The previous `assert!(node.supports_action(Action::Click))` guard could not be carried
    // over: `debug_a11y_tree_json` serialises only
    // `{accesskit_id, children, element_id, source_location, aria}` (verified by dumping the
    // node), so action data is not observable from here either. That guard stays lost until
    // gpui-fast exposes actions, and it is recorded in docs/project-decisions.md.
    if std::env::var("GPUI_A11Y_ACTIVE").as_deref() != Ok("1") {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::shell_accesskit_names_footer_results_and_announces_toasts",
                "--nocapture",
            ])
            .env("GPUI_A11Y_ACTIVE", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "accessibility tree check failed: {}\nstdout: {}\nstderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        return;
    }
    let Boot { window, state, .. } = boot(cx);
    let _ = accesskit_probe::take();
    let toast_id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_locale(Locale::ZhHans, cx);
            state.open_command_center(crate::state::CommandCenterMode::Command, cx);
            state.push_toast("Accessibility fixture".into(), ToastTone::Info, cx);
            state.toasts().last().unwrap().id
        })
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let workbench = state.read(cx);
        let results = window.find("command-results");
        let tree: serde_json::Value = serde_json::from_str(
            &window
                .debug_a11y_tree_json()
                .expect("native accessibility tree"),
        )
        .unwrap();
        let list = tree["nodes"]
            .as_object()
            .unwrap()
            .values()
            .find(|node| node["aria"]["role"] == "ListBox")
            .expect("command list accessibility node");
        assert_eq!(list["aria"]["role"], "ListBox");
        assert_eq!(
            results.label(),
            Some(workbench.t("shell.command.open").as_str())
        );
        let toast_id = gpui_kit::ElementId::from(format!("toast-{toast_id}"));
        let toast = window.find(toast_id.clone());
        assert_eq!(toast.role(), Some(Role::Status));
        let (id, node) = accesskit_probe::take().expect("toast AccessKit node");
        assert_eq!(id, toast_id);
        assert_eq!(node.role(), Role::Status);
        assert_eq!(node.label(), Some("Accessibility fixture"));
        assert_eq!(node.live(), Some(Live::Polite));
    })
    .unwrap();
}

#[gpui_kit::test]
fn command_options_expose_click_and_execute_once(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_command_center(crate::state::CommandCenterMode::Command, cx);
            state.set_command_center_query(
                ">".to_owned() + &state.t("shell.worklists.action.newList"),
                cx,
            );
        })
    });
    let before = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let option = window.find_all_by_role(gpui_kit::Role::ListBoxOption);
            assert_eq!(option.len(), 1);
            let id = option[0].path().last().unwrap().clone();
            assert_eq!(
                option[0].label(),
                Some(state.read(cx).t("shell.worklists.action.newList").as_str())
            );
            assert_ne!(option[0].disabled(), Some(true));
            let before = state.read(cx).worklists().len();
            window.click(id, cx);
            before
        })
        .unwrap();
    // Command delivers confirmation after its state update releases the entity lease; the
    // worklist itself is created off the GPUI thread.
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(state.read(cx).worklists().len(), before + 1);
        assert!(!state.read(cx).command_center_open());
    });
}

#[test]
fn shell_titlebars_keep_native_non_mac_caption_and_platform_insets() {
    for mac in [true, false] {
        let options = crate::app::shell_window_options(mac);
        let titlebar = options
            .titlebar
            .expect("native caption must remain configured");
        assert_eq!(titlebar.appears_transparent, mac);
        assert_eq!(options.app_owns_titlebar_drag, mac);
        assert_eq!(
            titlebar.traffic_light_position,
            mac.then(|| gpui_kit::point(px(12.), px(12.)))
        );
        assert!(options.is_resizable);
        assert!(options.is_minimizable);
        assert!(options.window_decorations.is_none());
        assert_eq!(options.app_id.as_deref(), Some("dev.reelvox.desktop"));
        assert_eq!(
            crate::layout::TopTitlebar::leading_padding(mac),
            if mac {
                rv_core::MAC_TRAFFIC_LIGHTS_INSET_PX as f32
            } else {
                10.0
            }
        );
    }
}

#[derive(Default)]
struct CaptionTestPlatform {
    windows: std::collections::HashMap<gpui_kit::WindowId, CaptionTestWindow>,
    actions: Vec<(
        gpui_kit::WindowId,
        crate::layout::client_caption_controls::CaptionWindowAction,
    )>,
}

impl gpui_kit::Global for CaptionTestPlatform {}

struct CaptionTestWindow {
    windows: bool,
    linux: bool,
    decorations: gpui_kit::Decorations,
    controls: gpui_kit::WindowControls,
    maximized: bool,
}

pub(crate) fn caption_environment(
    window: &gpui_kit::Window,
    cx: &gpui_kit::App,
) -> Option<(
    bool,
    bool,
    gpui_kit::Decorations,
    gpui_kit::WindowControls,
    bool,
)> {
    let test = cx
        .try_global::<CaptionTestPlatform>()?
        .windows
        .get(&window.window_handle().window_id())?;
    Some((
        test.windows,
        test.linux,
        test.decorations,
        test.controls,
        test.maximized,
    ))
}

pub(crate) fn record_caption_window_action(
    action: crate::layout::client_caption_controls::CaptionWindowAction,
    window: &gpui_kit::Window,
    cx: &mut gpui_kit::App,
) {
    use crate::layout::client_caption_controls::CaptionWindowAction;
    if !cx.has_global::<CaptionTestPlatform>() {
        return;
    }
    let platform = cx.global_mut::<CaptionTestPlatform>();
    let id = window.window_handle().window_id();
    platform.actions.push((id, action));
    if action == CaptionWindowAction::Zoom
        && let Some(test) = platform.windows.get_mut(&id)
    {
        test.maximized = !test.maximized;
    }
}

fn enable_client_caption(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle) {
    cx.update(|cx| {
        if !cx.has_global::<CaptionTestPlatform>() {
            cx.set_global(CaptionTestPlatform::default());
        }
        cx.global_mut::<CaptionTestPlatform>().windows.insert(
            window.window_id(),
            CaptionTestWindow {
                windows: false,
                linux: true,
                decorations: gpui_kit::Decorations::Client {
                    tiling: Default::default(),
                },
                controls: gpui_kit::WindowControls::default(),
                maximized: false,
            },
        );
    });
}

#[test]
fn client_caption_controls_require_linux_client_decorations_and_keep_capabilities() {
    use crate::layout::client_caption_controls::fallback_caption_controls;
    use gpui_kit::{Decorations, WindowControls};
    for (windows, linux) in [(false, false), (true, false), (false, true), (true, true)] {
        for decorations in [
            Decorations::Server,
            Decorations::Client {
                tiling: Default::default(),
            },
        ] {
            for flags in 0..16 {
                let controls = WindowControls {
                    minimize: flags & 1 != 0,
                    maximize: flags & 2 != 0,
                    fullscreen: flags & 4 != 0,
                    window_menu: flags & 8 != 0,
                };
                assert_eq!(
                    fallback_caption_controls(windows, linux, decorations, controls),
                    (!windows && linux && matches!(decorations, Decorations::Client { .. }))
                        .then_some(controls)
                );
            }
        }
    }
}

#[gpui_kit::test]
fn drag_areas_dispatch_platform_caption_actions(cx: &mut TestAppContext) {
    use crate::layout::client_caption_controls::CaptionWindowAction;
    use gpui_kit::{Decorations, MouseButton, MouseDownEvent, PlatformInput};

    let Boot { window: main, .. } = boot(cx);
    enable_client_caption(cx, main);
    for (windows, linux) in [(true, false), (false, false), (false, true)] {
        for decorations in [
            Decorations::Server,
            Decorations::Client {
                tiling: Default::default(),
            },
        ] {
            for maximize in [false, true] {
                for maximized in [false, true] {
                    let (handle, target, hit_area) = (main, "top-titlebar", "titlebar-leading");
                    cx.update_window(handle, |_, window, cx| {
                            let test = cx
                                .global_mut::<CaptionTestPlatform>()
                                .windows
                                .get_mut(&handle.window_id())
                                .unwrap();
                            test.windows = windows;
                            test.linux = linux;
                            test.decorations = decorations;
                            test.controls.maximize = maximize;
                            test.controls.window_menu = true;
                            test.maximized = maximized;
                            window.render_frame(cx);
                            let bounds = window.find(hit_area).bounds();
                            assert!(
                                bounds.size.width > px(0.) && bounds.size.height > px(0.),
                                "{target}"
                            );
                            let position = bounds.center();
                            assert!(window.find(target).bounds().contains(&position));
                            for (button, click_count, expected) in [
                                (
                                    MouseButton::Left,
                                    1,
                                    (!windows).then_some(CaptionWindowAction::Move),
                                ),
                                (
                                    MouseButton::Left,
                                    2,
                                    (!windows && maximize).then_some(CaptionWindowAction::Zoom),
                                ),
                                (
                                    MouseButton::Left,
                                    3,
                                    (!windows && maximize).then_some(CaptionWindowAction::Zoom),
                                ),
                                (
                                    MouseButton::Right,
                                    1,
                                    (!windows
                                        && linux
                                        && matches!(decorations, Decorations::Client { .. }))
                                    .then_some(CaptionWindowAction::Menu(position)),
                                ),
                            ] {
                                cx.global_mut::<CaptionTestPlatform>().actions.clear();
                                let result = window.dispatch_event(
                                    PlatformInput::MouseDown(MouseDownEvent {
                                        button,
                                        click_count,
                                        position,
                                        ..Default::default()
                                    }),
                                    cx,
                                );
                                assert_eq!(
                                    cx.global::<CaptionTestPlatform>().actions,
                                    expected.map(|action| (handle.window_id(), action))
                                        .into_iter().collect::<Vec<_>>(),
                                    "{target}: windows={windows}, linux={linux}, decorations={decorations:?}, maximize={maximize}, maximized={maximized}, button={button:?}, clicks={click_count}"
                                );
                                if windows {
                                    assert!(
                                        result.propagate,
                                        "native caption event must propagate: {target}"
                                    );
                                }
                            }
                        })
                        .unwrap();
                }
            }
        }
    }
}

#[test]
fn drag_area_actions_respect_platform_decorations_and_capabilities() {
    use crate::layout::client_caption_controls::{CaptionWindowAction, drag_area_window_action};
    use gpui_kit::{Decorations, MouseButton, MouseDownEvent, WindowControls, point};

    for (windows, linux) in [(true, false), (false, false), (false, true), (true, true)] {
        for decorations in [
            Decorations::Server,
            Decorations::Client {
                tiling: Default::default(),
            },
        ] {
            for maximize in [false, true] {
                for window_menu in [false, true] {
                    let controls = WindowControls {
                        maximize,
                        window_menu,
                        ..Default::default()
                    };
                    let position = point(px(12.), px(24.));
                    for (button, click_count, expected) in [
                        (
                            MouseButton::Left,
                            1,
                            (!windows).then_some(CaptionWindowAction::Move),
                        ),
                        (
                            MouseButton::Left,
                            2,
                            (!windows && maximize).then_some(CaptionWindowAction::Zoom),
                        ),
                        (
                            MouseButton::Left,
                            3,
                            (!windows && maximize).then_some(CaptionWindowAction::Zoom),
                        ),
                        (
                            MouseButton::Right,
                            1,
                            (!windows
                                && linux
                                && window_menu
                                && matches!(decorations, Decorations::Client { .. }))
                            .then_some(CaptionWindowAction::Menu(position)),
                        ),
                        (MouseButton::Middle, 1, None),
                    ] {
                        let event = MouseDownEvent {
                            button,
                            click_count,
                            position,
                            ..Default::default()
                        };
                        assert_eq!(
                            drag_area_window_action(windows, linux, decorations, controls, &event),
                            expected,
                            "windows={windows}, linux={linux}, decorations={decorations:?}, maximize={maximize}, window_menu={window_menu}, button={button:?}, clicks={click_count}"
                        );
                    }
                }
            }
        }
    }
}

#[gpui_kit::test]
fn client_caption_controls_render_and_interact_in_titlebar(cx: &mut TestAppContext) {
    use crate::layout::client_caption_controls::CaptionWindowAction;
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    enable_client_caption(cx, main);
    for (locale, width) in [
        (Locale::EnUs, 720.),
        (Locale::EnUs, 1280.),
        (Locale::Ar, 720.),
        (Locale::Ar, 1280.),
    ] {
        cx.update(|cx| state.update(cx, |state, cx| state.set_locale(locale, cx)));
        let handle = main;
        cx.simulate_window_resize(handle, size(px(width), px(820.)));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let copy = rv_i18n::menu_copy(locale);
            let minimize = window.find("caption-minimize");
            let zoom = window.find("caption-zoom");
            let close = window.find("caption-close");
            for (button, label) in [
                (&minimize, copy.minimize),
                (&zoom, copy.zoom),
                (&close, copy.close_window),
            ] {
                assert!(button.visible());
                assert_eq!(button.label(), Some(label));
                assert_eq!(button.role(), Some(gpui_kit::Role::Button));
                assert_eq!(button.bounds().size.width, px(35.));
            }
            let caption = window.find("client-caption-controls").bounds();
            let neighbor = window.find("titlebar-trailing").bounds();
            if locale == Locale::Ar {
                assert!(close.bounds().right() <= zoom.bounds().left());
                assert!(zoom.bounds().right() <= minimize.bounds().left());
                assert!(caption.right() <= neighbor.left());
            } else {
                assert!(minimize.bounds().right() <= zoom.bounds().left());
                assert!(zoom.bounds().right() <= close.bounds().left());
                assert!(neighbor.right() <= caption.left());
            }
            let header = window.find("top-titlebar").bounds();
            assert!(caption.left() >= header.left() && caption.right() <= header.right());
            let content = window.find("command-center-trigger").bounds();
            assert!(content.size.width > px(0.));
            assert!(content.left() >= header.left() && content.right() <= header.right());
            assert!(content.right() <= neighbor.left() || content.left() >= neighbor.right());
            cx.global_mut::<CaptionTestPlatform>().actions.clear();
            window.click("caption-minimize", cx);
            window.click("caption-zoom", cx);
            assert_eq!(
                cx.global::<CaptionTestPlatform>().actions,
                [
                    (handle.window_id(), CaptionWindowAction::Minimize),
                    (handle.window_id(), CaptionWindowAction::Zoom),
                ]
            );
            window.render_frame(cx);
            assert!(
                gpui_kit::AssetSource::load(
                    &rv_ui_kit::assets::ReelvoxAssets,
                    "icons/window-restore.svg"
                )
                .unwrap()
                .is_some()
            );
            window.click("caption-zoom", cx);
            window.render_frame(cx);
            for icon in [
                "icons/window-minimize.svg",
                "icons/window-maximize.svg",
                "icons/window-close.svg",
            ] {
                assert!(
                    gpui_kit::AssetSource::load(&rv_ui_kit::assets::ReelvoxAssets, icon)
                        .unwrap()
                        .is_some(),
                    "missing {icon}"
                );
            }
        })
        .unwrap();
    }
    let handle = main;
    for minimize in [false, true] {
        for maximize in [false, true] {
            cx.update_window(handle, |_, window, cx| {
                let test = cx
                    .global_mut::<CaptionTestPlatform>()
                    .windows
                    .get_mut(&handle.window_id())
                    .unwrap();
                test.controls.minimize = minimize;
                test.controls.maximize = maximize;
                test.controls.window_menu = false;
                window.render_frame(cx);
                assert_eq!(window.try_find("caption-minimize").is_some(), minimize);
                assert_eq!(window.try_find("caption-zoom").is_some(), maximize);
                assert!(window.find("caption-close").visible());
                cx.global_mut::<CaptionTestPlatform>().actions.clear();
                let event = gpui_kit::MouseDownEvent {
                    button: gpui_kit::MouseButton::Left,
                    click_count: 2,
                    position: window.find("titlebar-leading").bounds().center(),
                    ..Default::default()
                };
                window.dispatch_event(gpui_kit::PlatformInput::MouseDown(event), cx);
                assert_eq!(
                    cx.global::<CaptionTestPlatform>().actions.len(),
                    usize::from(maximize)
                );
                let event = gpui_kit::MouseDownEvent {
                    button: gpui_kit::MouseButton::Right,
                    position: window.find("titlebar-leading").bounds().center(),
                    ..Default::default()
                };
                cx.global_mut::<CaptionTestPlatform>().actions.clear();
                window.dispatch_event(gpui_kit::PlatformInput::MouseDown(event.clone()), cx);
                assert!(cx.global::<CaptionTestPlatform>().actions.is_empty());
                cx.global_mut::<CaptionTestPlatform>()
                    .windows
                    .get_mut(&handle.window_id())
                    .unwrap()
                    .controls
                    .window_menu = true;
                window.dispatch_event(gpui_kit::PlatformInput::MouseDown(event.clone()), cx);
                assert_eq!(
                    cx.global::<CaptionTestPlatform>().actions,
                    [(
                        handle.window_id(),
                        CaptionWindowAction::Menu(event.position)
                    )]
                );
            })
            .unwrap();
        }
    }
    for (linux, decorations) in [
        (true, gpui_kit::Decorations::Server),
        (
            false,
            gpui_kit::Decorations::Client {
                tiling: Default::default(),
            },
        ),
    ] {
        cx.update_window(handle, |_, window, cx| {
            let test = cx
                .global_mut::<CaptionTestPlatform>()
                .windows
                .get_mut(&handle.window_id())
                .unwrap();
            test.linux = linux;
            test.decorations = decorations;
            window.render_frame(cx);
            assert!(window.try_find("client-caption-controls").is_none());
            assert!(window.try_find("caption-close").is_none());
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn client_caption_main_close_keeps_quit_guard_and_closes_when_unblocked(cx: &mut TestAppContext) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    enable_client_caption(cx, main);
    let mut lease = None;
    for dirty in [true, false] {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                set_test_tab_dirty(state, dirty, cx);
                if !dirty {
                    lease = Some(state.acquire_keep_alive(
                        "caption-test",
                        KeepAliveKind::CriticalJob,
                        DEFAULT_KEEP_ALIVE_TTL,
                        cx,
                    ));
                }
            })
        });
        cx.update_window(main, |_, window, cx| {
            window.render_frame(cx);
            window.click("caption-close", cx);
            assert!(state.read(cx).quit_guard_state(cx).request_id.is_some());
            assert!(!state.read(cx).quit_confirmed());
            window.render_frame(cx);
            assert!(window.find("quit-guard-card").visible());
            window.click("quit-keep", cx);
        })
        .unwrap();
        assert!(cx.update(|cx| cx.windows().contains(&main)));
    }
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.release_keep_alive(lease.expect("caption test lease"), cx)
        })
    });
    cx.update_window(main, |_, window, cx| {
        window.render_frame(cx);
        window.click("caption-close", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.update(|cx| state.read(cx).quit_confirmed()));
    assert!(cx.update(|cx| !cx.windows().contains(&main)));
}

#[gpui_kit::test]
fn import_dialog_and_quit_guard_and_image_viewer(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_import_dialog(crate::state::ImportDialogMode::Folder, cx)
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("import-add", cx);
    })
    .unwrap();
    assert!(cx.update(|cx| state.read(cx).import_dialog().error.is_some()));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("import-full-rescan-switch", cx);
    })
    .unwrap();
    let dir = tempfile::Builder::new()
        .prefix("rv-ui-import-")
        .tempdir()
        .unwrap();
    let file = dir.path().join("imported.wav");
    write_wav(&file, 250);
    let path = dir.path().to_string_lossy().to_string();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_import_paths_text(path.clone(), cx);
            state.import_paths(vec![path], state.import_dialog().full_rescan, cx);
        });
    });
    wait_until(cx, |cx| {
        cx.update(|cx| !state.read(cx).import_dialog().scanning)
    });
    cx.update(|cx| {
        let state = state.read(cx);
        let report = state
            .import_dialog()
            .report
            .as_ref()
            .expect("successful scan report");
        assert_eq!((report.added, report.failed), (1, 0));
        assert_eq!(
            state.tracks_page().rows[0].path,
            rv_media::support::canonicalize(&file)
                .unwrap()
                .to_string_lossy()
        );
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            set_test_tab_dirty(state, true, cx);
            assert!(!state.request_quit(cx));
        });
    });
    render(cx, window);
    let request = cx.update(|cx| {
        state
            .read(cx)
            .quit_guard_state(cx)
            .request_id
            .clone()
            .unwrap()
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("quit-guard").is_some());
        window.click("quit-keep", cx);
    })
    .unwrap();
    assert!(cx.update(|cx| state.read(cx).quit_guard_state(cx).request_id.is_none()));
    assert!(!cx.update(|cx| state.read(cx).quit_confirmed()));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            set_test_tab_dirty(state, true, cx);
            assert!(!state.request_quit(cx));
            let id = state.quit_guard_state(cx).request_id.clone().unwrap();
            assert!(state.confirm_quit(&id, true, cx));
        });
    });
    assert!(cx.update(|cx| state.read(cx).quit_confirmed()));
    let _ = request;
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_image_viewer(DATA_GIF.into(), "Cover".into(), Some("Album".into()), cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("image-viewer-zoom-in", cx);
        window.click("image-viewer-reset", cx);
        window.click("image-viewer-close", cx);
    })
    .unwrap();
    let viewer = cx.update(|cx| state.read(cx).image_viewer().clone());
    assert!(!viewer.open);
    assert!((viewer.zoom - 1.0).abs() < 0.01);
}

#[gpui_kit::test]
fn image_viewer_decodes_cover_png_instead_of_src_text(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let png = rgba_png(2);
    let audio = cx.update(|cx| {
        let dir = state.read(cx).app().data_dir().to_path_buf();
        let audio = dir.join("covered.bin");
        std::fs::write(&audio, b"cover-host").unwrap();
        audio
    });
    let track_id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut track = sample_track(9, "Covered");
            track.path = audio.to_string_lossy().into_owned();
            track.has_cover = true;
            track.cover_hash = Some("coverhash".into());
            let report = state.app().repo().upsert_tracks(&[track]).unwrap();
            let id = *report.track_ids_by_key.get("track-9").unwrap();
            let worklist = state.active_worklist_id().unwrap();
            state.add_tracks_to_worklist_now(worklist, vec![id], cx);
            id
        })
    });
    let app = cx.update(|cx| state.read(cx).app().clone());
    cache_cover(&app, track_id, &audio, &png, "coverhash");
    let resolved = cx
        .update(|cx| state.read(cx).app().resolve_cover(track_id).unwrap())
        .expect("cover file");
    assert!(resolved.file_path.contains("original"));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_image_viewer(
                format!("rv-media://cover/{track_id}?v=coverhash"),
                "Covered".into(),
                None,
                cx,
            );
        });
    });
    cx.run_until_parked();
    assert!(cx.update(|cx| state.read(cx).image_viewer_image().is_some()));
    let decoded = cx.update(|cx| state.read(cx).image_viewer_image().unwrap());
    assert_eq!(decoded.size(0).width.0, 2);
    assert_eq!(decoded.size(0).height.0, 2);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let hit = state
                .resolve_cover_image(track_id, Some("coverhash"), cx)
                .unwrap();
            assert!(Arc::ptr_eq(&decoded, &hit));
            assert_eq!(hit.as_bytes(0).unwrap(), [56, 34, 12, 255].repeat(4));
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let label = window
            .find("image-viewer-image")
            .label()
            .unwrap_or("")
            .to_owned();
        assert!(!label.contains("rv-media://"), "{label}");
        assert!(
            label.contains("Covered") || label.contains("Fullscreen"),
            "{label}"
        );
        window.click("image-viewer-zoom-in", cx);
        window.click("image-viewer-reset", cx);
        window.click("image-viewer-close", cx);
    })
    .unwrap();
    assert!(!cx.update(|cx| state.read(cx).image_viewer().open));
    let updated = rgba_png(3);
    let updated_hash = rv_db::cover_hash(&updated);
    cache_cover(&app, track_id, &audio, &updated, &updated_hash[..16]);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            play_track(state, track_id, cx);
        })
    });
    assert_eq!(
        settled_player(cx, &state).cover_hash.as_deref(),
        Some("coverhash")
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut newer_row = sample_track(9, "Covered");
            newer_row.path = audio.to_string_lossy().into_owned();
            newer_row.has_cover = true;
            newer_row.cover_hash = Some(updated_hash.clone());
            state.app().repo().upsert_tracks(&[newer_row]).unwrap();
            state.apply_backend_event_for_test(
                BackendEvent::LibraryChanged(rv_core::LibraryChangedPayload {
                    reason: rv_core::LibraryChangeReason::Edit,
                    track_ids: vec![track_id],
                }),
                cx,
            );
            assert_eq!(
                state.tracks_page().rows[0].cover_hash.as_deref(),
                Some(updated_hash.as_str())
            );
            assert_eq!(
                state.playback_snapshot().player_state.cover_hash.as_deref(),
                Some("coverhash")
            );
        })
    });
    render(cx, window);
    wait_for_element(cx, window, format!("cover-{track_id}-20"));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window
            .within("library-plugin-root")
            .click(format!("cover-{track_id}-20"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        let image = state.read(cx).image_viewer_image().expect("current cover");
        assert_eq!(image.size(0).width.0, 3);
        window.press("escape", cx);
    })
    .unwrap();
    for version in ["wrong-version", ""] {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.open_image_viewer(
                    format!("rv-media://cover/{track_id}?v={version}"),
                    "Wrong".into(),
                    None,
                    cx,
                );
                assert!(state.image_viewer_image().is_none());
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let state = state.read(cx);
            assert!(!state.image_viewer_loading());
            assert!(
                state.image_viewer_image().is_none(),
                "decoded version {version:?}"
            );
        });
    }
    for version in [Some(updated_hash.as_str()), Some(&updated_hash[..16]), None] {
        let url = format!("rv-media://cover/{track_id}");
        let src = version.map_or(url.clone(), |version| format!("{url}?v={version}"));
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.open_image_viewer(src, "Updated cover".into(), None, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                let decoded = state.image_viewer_image().expect("updated cover");
                let hit = state
                    .resolve_cover_image(track_id, version, cx)
                    .expect("cached cover");
                assert!(Arc::ptr_eq(&decoded, &hit));
                assert_eq!(hit.size(0).width.0, 3);
                assert_eq!(hit.size(0).height.0, 2);
                assert_eq!(hit.as_bytes(0).unwrap(), [56, 34, 12, 255].repeat(6));
            })
        });
    }
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut no_hash = sample_track(9, "Covered");
            no_hash.path = audio.to_string_lossy().into_owned();
            no_hash.has_cover = true;
            assert_eq!(
                state
                    .app()
                    .repo()
                    .upsert_tracks(&[no_hash])
                    .unwrap()
                    .track_ids_by_key["track-9"],
                track_id
            );
            state.reload_library(cx);
            state.open_image_viewer(
                format!("rv-media://cover/{track_id}"),
                "No hash".into(),
                None,
                cx,
            );
        })
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| state.read(cx).image_viewer_image().unwrap().size(0).width.0),
        3
    );
}

#[gpui_kit::test]
fn worklist_menu_duplicate_name_and_clear_dialog(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    render(cx, window);
    let original = cx.update(|cx| state.read(cx).active_worklist().unwrap().name.clone());
    let active = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    wait_for_element(cx, window, format!("worklist-tab-{active}"));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("worklist-tab-{active}"), cx);
    })
    .unwrap();
    wait_for_element(cx, window, "worklist-actions-surface".into());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        for item_id in [
            "menu-worklist-new",
            "menu-worklist-new-watched",
            "menu-worklist-rename",
            "menu-worklist-columns",
            "menu-worklist-delete",
        ] {
            let label = window
                .within("worklist-actions-surface")
                .find(item_id)
                .label()
                .unwrap_or("")
                .to_owned();
            assert!(!label.contains("shell.") && !label.is_empty(), "{label}");
        }
        window.press("escape", cx);
        state.update(cx, |state, cx| {
            state.apply_menu_action(MenuAction::WorklistDuplicate, cx);
        });
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).worklists().len() == 2)
    });
    let expected = cx.update(|cx| {
        state.read(cx).t_args(
            "shell.worklists.duplicateName",
            &[("name", original.as_str())],
        )
    });
    let duplicated = cx.update(|cx| {
        state
            .read(cx)
            .worklists()
            .iter()
            .find(|worklist| worklist.id != active)
            .cloned()
            .expect("duplicated worklist")
    });
    assert_eq!(duplicated.name, expected);
    let from = active;
    let to = duplicated.id;
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.move_tracks_between_worklists(from, to, ids, cx);
        });
    });
    wait_for_element(cx, window, format!("worklist-tab-{to}"));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("worklist-tab-{to}"), cx);
    })
    .unwrap();
    wait_for_element(cx, window, "worklist-actions-surface".into());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window
            .within("worklist-actions-surface")
            .click("menu-worklist-delete", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).worklists().len() == 1)
    });
}

#[gpui_kit::test]
fn command_center_filters_and_localizes(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_command_center(crate::state::CommandCenterMode::Command, cx);
            state.set_command_center_query(">trans".into(), cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("command-item-0").label(),
            Some(rv_i18n::t(Locale::EnUs, "transcode.queue.open"))
        );
        window.click_at("app-root", gpui_kit::point(px(2.), px(2.)), cx);
    })
    .unwrap();
    assert!(!cx.update(|cx| state.read(cx).command_center_open()));
    for (locale, command, trigger) in [
        (
            Locale::ZhHans,
            rv_i18n::t(Locale::ZhHans, "shell.dock.newChat"),
            "搜索曲目，或输入 > 运行命令…",
        ),
        (
            Locale::Ar,
            rv_i18n::t(Locale::Ar, "shell.dock.newChat"),
            "ابحث عن المقاطع أو اكتب > للأوامر…",
        ),
    ] {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_locale(locale, cx);
                state.open_command_center(crate::state::CommandCenterMode::Command, cx);
                state.set_command_center_query(format!(">{command}"), cx);
            });
        });
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            for (id, expected) in [
                ("command-center-trigger", trigger),
                ("command-trigger-text", trigger),
                ("player-volume", rv_i18n::t(locale, "player.volume")),
            ] {
                assert_eq!(window.find(id).label(), Some(expected), "{locale} {id}");
            }
            assert!(
                window.find("player-volume-percent").visible(),
                "{locale} must render the live inline volume percentage readout"
            );
            let options = window
                .within("command-results")
                .find_all_by_role(gpui_kit::Role::ListBoxOption);
            let named = options
                .iter()
                .filter(|option| option.label() == Some(command))
                .collect::<Vec<_>>();
            assert_eq!(named.len(), 1);
            assert_eq!(named[0].label(), Some(command));
        })
        .unwrap();
        cx.update(|cx| {
            state.update(cx, |state, cx| state.close_command_center(cx));
        });
    }
}

#[gpui_kit::test]
fn command_center_lists_plugin_settings_and_opens_mcp(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update_window(window, |_, window, cx| {
        window.press(
            if cfg!(target_os = "macos") {
                "cmd-k"
            } else {
                "ctrl-k"
            },
            cx,
        );
        assert_eq!(window.find("command-center-input").focused(), Some(true));
        state.update(cx, |state, cx| {
            let plugin = state.t("coverViewer.name");
            state.set_command_center_query(format!(">{plugin} ›"), cx);
        });
        window.render_frame(cx);
        assert!(window.find("command-empty").visible());

        let (chat_name, expected_labels) = {
            let s = state.read(cx);
            let module = crate::plugins::PluginRegistry::global(cx)
                .module(CHAT_PLUGIN)
                .unwrap();
            let name = s.t(module.name_key());
            let labels = module
                .settings_pages()
                .iter()
                .map(|p| format!("{name} › {}", s.t(p.label_key)))
                .collect::<Vec<_>>();
            (name, labels)
        };
        state.update(cx, |state, cx| {
            state.set_command_center_query(format!(">{chat_name} ›"), cx);
        });
        window.render_frame(cx);
        for (index, label) in expected_labels.iter().enumerate() {
            let row = window
                .try_find(format!("command-item-{index}"))
                .expect(label);
            assert_eq!(row.label(), Some(label.as_str()));
        }
        assert!(window.try_find("command-item-3").is_none());
        window.click("command-item-2", cx);
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(!state.read(cx).command_center_open());
        assert!(state.read(cx).settings_open());
        assert_eq!(
            state.read(cx).settings_tab(),
            crate::state::SettingsTab::Plugin {
                plugin: CHAT_PLUGIN,
                page: "mcp"
            }
        );
        assert!(window.find("settings-dialog").visible());
        assert_eq!(window.find("settings-tab-chat-mcp").selected(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn titlebar_root_rerenders_for_workbench_changes(cx: &mut TestAppContext) {
    let Boot {
        window,
        view,
        state,
    } = boot_with(cx, BootOptions::NO_BRIDGES);
    render(cx, window);
    let titlebar = cx.read(|cx| view.read(cx).titlebar_for_test().clone());
    for change in 0..4 {
        let before = cx.read(|cx| titlebar.read(cx).render_count_for_test);
        cx.update(|cx| {
            state.update(cx, |state, cx| match change {
                0 => state.toggle_edit_layout(cx),
                1 => state.set_search_text("titlebar search", cx),
                2 => state.set_theme(ThemePreference::Light, cx),
                _ => state.set_locale(Locale::Ar, cx),
            })
        });
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.draw(cx).clear(cx);
            assert!(
                titlebar.read(cx).render_count_for_test > before,
                "change {change}"
            );
            if change == 0 {
                assert!(window.try_find("titlebar-add-block").is_some());
            } else if change == 1 {
                assert_eq!(
                    window.find("command-trigger-text").label(),
                    Some("titlebar search")
                );
                assert!(window.find("titlebar-search-clear").visible());
            } else if change == 2 {
                assert!(!state.read(cx).mono_theme().is_dark);
            } else {
                assert!(
                    window.find("titlebar-center").bounds().left()
                        > window.find("titlebar-trailing").bounds().left()
                );
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn titlebar_blank_drag_area_clears_single_and_multi_track_selection(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    render(cx, window);

    for selection in [vec![ids[0]], vec![ids[0], ids[1]]] {
        cx.update(|cx| {
            state.update(cx, |s, cx| s.select_tracks(selection.clone(), cx));
        });
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            window.click("titlebar-leading", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.read(|cx| {
            assert!(
                state.read(cx).selected_track_ids().is_empty(),
                "clicking titlebar-leading must clear selection {selection:?}"
            );
        });
    }
}

#[gpui_kit::test]
fn system_dark_tracks_theme_preference(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_theme(ThemePreference::System, cx));
        state.update(cx, |state, cx| state.set_system_dark(true, cx));
        assert!(state.read(cx).is_dark());
        assert!(cx.shell_theme().is_dark);
        state.update(cx, |state, cx| state.set_system_dark(false, cx));
        assert!(!state.read(cx).is_dark());
        assert!(!cx.shell_theme().is_dark);
        state.update(cx, |state, cx| state.set_theme(ThemePreference::Dark, cx));
        state.update(cx, |state, cx| state.set_system_dark(false, cx));
        assert!(state.read(cx).is_dark());
        assert!(cx.shell_theme().is_dark);
    });
}

#[gpui_kit::test]
fn workspace_sanitizer_removes_unknown_plugins_and_repairs_groups(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let mut fixture = WorkspaceState {
        grid_version: rv_core::CURRENT_GRID_VERSION,
        resize_mode: CanvasResizeMode::FollowNoOverflow,
        fixed_canvas_size: None,
        items: vec![
            CanvasItem::Block {
                id: "item-transcode".into(),
                tab_id: "transcode".into(),
                rect: GridRect::new(0, 0, 24, 32),
            },
            CanvasItem::Block {
                id: "item-unknown-block".into(),
                tab_id: "unknown-block".into(),
                rect: GridRect::new(24, 0, 12, 32),
            },
            CanvasItem::Group {
                id: "item-mixed-group".into(),
                tab_ids: vec!["unknown-group".into(), "chat".into()],
                active_tab_id: "unknown-group".into(),
                rect: GridRect::new(36, 0, 12, 32),
            },
        ],
        tabs: Default::default(),
        active_worklist_id: None,
        main_window_bounds: None,
    };
    for (id, plugin, run_id) in [
        ("transcode", "transcode.queue", "queue"),
        ("chat", CHAT_PLUGIN, "new"),
        ("unknown-block", "missing", "unknown-block"),
        ("unknown-group", "missing", "unknown-group"),
    ] {
        fixture.tabs.insert(
            id.into(),
            TabRecord {
                id: id.into(),
                plugin: plugin.into(),
                run_id: run_id.into(),
                title: None,
                state: serde_json::Value::Null,
            },
        );
    }
    fixture.validate().unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.apply_synced_workspace(fixture, "fixture", cx);
            assert_eq!(state.workspace().tabs.len(), 2);
            assert_eq!(state.workspace().items.len(), 2);
            assert!(matches!(
                &state.workspace().items[0],
                CanvasItem::Block { tab_id, .. } if tab_id == "transcode"
            ));
            assert!(matches!(
                &state.workspace().items[1],
                CanvasItem::Block { tab_id, .. } if tab_id == "chat"
            ));
            state.workspace().validate().unwrap();
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.find("transcode-queue-pane-transcode").visible());
        assert!(window.find("chat-tab-pane-chat").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn image_viewer_backdrop_closes_on_mouse_up_not_mouse_down(cx: &mut TestAppContext) {
    use gpui_kit::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, point};
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_native_dialogs_enabled(true);
            state.open_image_viewer(DATA_GIF.into(), "Cover".into(), None, cx);
        })
    });
    cx.run_until_parked();
    let viewer = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .find(|handle| *handle != main)
            .expect("native viewer")
    });
    render(cx, viewer);
    let position = point(px(20.), px(20.));
    cx.update_window(viewer, |_, window, cx| {
        window.simulate_mouse_move(position, cx);
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
    })
    .unwrap();
    assert!(
        cx.update(|cx| state.read(cx).image_viewer().open),
        "MouseDown must leave the viewer alive until release"
    );
    assert!(cx.update(crate::app::image_viewer_window_tracked));
    cx.update_window(viewer, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!cx.update(|cx| state.read(cx).image_viewer().open));
    assert!(!cx.update(crate::app::image_viewer_window_tracked));
}

#[gpui_kit::test]
fn image_viewer_backdrop_release_over_reset_keeps_viewer_open(cx: &mut TestAppContext) {
    use gpui_kit::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, point};
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_image_viewer(DATA_GIF.into(), "Cover".into(), None, cx)
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let position = point(px(20.), px(20.));
        window.simulate_mouse_move(position, cx);
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        let position = window.find("image-viewer-reset").bounds().center();
        window.simulate_mouse_move(position, cx);
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        cx.update(|cx| state.read(cx).image_viewer().open),
        "a backdrop press released over Reset is not a backdrop click"
    );
    cx.update_window(window, |_, window, cx| {
        window.press("+", cx);
        window.click("image-viewer-reset", cx);
        assert_eq!(state.read(cx).image_viewer().zoom, 1.);
        window.click_at("image-viewer", point(px(20.), px(20.)), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!cx.update(|cx| state.read(cx).image_viewer().open));
}

#[gpui_kit::test]
fn main_window_sets_localized_title_and_root_focus_has_role(cx: &mut TestAppContext) {
    let state = boot_state(cx, true, |_| {});
    let window_task = cx.update(|cx| {
        actions::install_workbench(&state, cx);
        actions::register_app_actions(cx);
        actions::bind_global_keys(cx);
        crate::app::GpuiShellRuntime::open_main(state.clone(), false, cx)
    });
    let window = rv_ui_kit::test_support::resolve_test_task(cx, window_task).unwrap();
    for (locale, expected_title) in [
        (Locale::EnUs, "Reelvox"),
        (Locale::ZhHans, "Reelvox"),
        (Locale::Ar, "Reelvox"),
    ] {
        cx.update(|cx| state.update(cx, |state, cx| state.set_locale(locale, cx)));
        render(cx, window);
        let title = gpui_kit::VisualTestContext::from_window(window, cx).window_title();
        assert_eq!(title.as_deref(), Some(expected_title));
        cx.update_window(window, |_, window, _| {
            let root = window.find("app-root");
            assert_eq!(root.focused(), Some(true));
            assert_eq!(root.role(), Some(gpui_kit::Role::Application));
        })
        .unwrap();
    }
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
}

#[gpui_kit::test]
fn image_viewer_close_window_does_not_quit(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_native_dialogs_enabled(true);
            state.open_image_viewer(DATA_GIF.into(), "Cover".into(), None, cx);
        });
    });
    for _ in 0..10 {
        cx.run_until_parked();
    }
    assert!(cx.update(crate::app::image_viewer_window_tracked));
    let viewer = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .find(|handle| *handle != window)
            .expect("viewer window")
    });
    render(cx, viewer);
    cx.update(|cx| {
        let _ = viewer.update(cx, |_view, window, _cx| window.activate_window());
    });
    cx.dispatch_action(viewer, actions::CloseWindow);
    for _ in 0..10 {
        cx.run_until_parked();
    }
    assert!(!cx.update(|cx| state.read(cx).image_viewer().open));
    assert!(!cx.update(|cx| state.read(cx).quit_confirmed()));
    assert!(!cx.update(crate::app::image_viewer_window_tracked));
}

// "Traffic lights" are macOS window controls; other platforms reserve no inset, so the
// layout this asserts only exists there.
#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn rtl_titlebar_buttons_clear_physical_traffic_lights(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot_with(
        cx,
        BootOptions {
            start_bridges: false,
            size: size(px(640.), px(820.)),
        },
    );
    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, cx| {
            state.set_locale(Locale::Ar, cx);
        });
        window.render_frame(cx);
        assert!(
            window.try_find("titlebar-edit-layout").is_none(),
            "Normal Mode must not render an edit-layout button"
        );
        let trigger = window.find("command-trigger").bounds();
        assert!(trigger.right() <= px(640.));

        state.update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        for id in [
            "titlebar-add-block",
            "titlebar-resize-mode",
            "titlebar-presets",
            "titlebar-finish-editing",
        ] {
            let bounds = window.find(id).bounds();
            assert!(
                bounds.left() >= px(rv_core::MAC_TRAFFIC_LIGHTS_INSET_PX as f32 + 8.),
                "{id} overlaps traffic lights: {bounds:?}"
            );
            assert!(bounds.right() <= px(640.));
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn titlebar_command_trigger_does_not_collide_with_traffic_lights_when_narrow(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot_with(
        cx,
        BootOptions {
            start_bridges: false,
            size: size(px(860.), px(820.)),
        },
    );
    for width in [640., 860.] {
        cx.simulate_window_resize(window, size(px(width), px(820.)));
        cx.update(|cx| state.update(cx, |state, _| state.note_viewport(width as f64, 820.)));
        cx.update_window(window, |_, window, cx| {
            for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
                state.update(cx, |state, cx| {
                    state.set_locale(locale, cx);
                    state.set_search_text(
                        "A long search that must leave room for clear and shortcut",
                        cx,
                    );
                });
                window.render_frame(cx);
                let trigger = window.find("command-trigger").bounds();
                let titlebar = window.find("top-titlebar").bounds();
                let toggles = window.find("titlebar-trailing").bounds();
                if current_platform() == SupportedPlatform::Darwin {
                    assert!(
                        trigger.left().as_f32()
                            >= rv_core::MAC_TRAFFIC_LIGHTS_INSET_PX as f32 + 8.0,
                        "trigger overlaps traffic lights: {trigger:?}"
                    );
                }
                assert!(
                    trigger.left() >= titlebar.left() && trigger.right() <= titlebar.right(),
                    "trigger escapes titlebar: trigger={trigger:?}, titlebar={titlebar:?}"
                );
                if locale == Locale::Ar {
                    assert!(
                        trigger.left() >= toggles.right() && trigger.right() <= titlebar.right(),
                        "RTL trigger overlaps dock controls: trigger={trigger:?}, toggles={toggles:?}, titlebar={titlebar:?}"
                    );
                } else {
                    assert!(
                        trigger.left() >= titlebar.left() && trigger.right() <= toggles.left(),
                        "LTR trigger overlaps dock controls: trigger={trigger:?}, titlebar={titlebar:?}, toggles={toggles:?}"
                    );
                }
                let clear = window.find("titlebar-search-clear").bounds();
                assert!(clear.left() >= trigger.left() && clear.right() <= trigger.right());
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn command_center_prefixing_gt_clears_library_search_filter(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_command_center(crate::state::CommandCenterMode::Search, cx);
            state.set_command_center_query("Alpha".into(), cx);
        })
    });
    settle_search(cx, &state);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert_eq!(state.tracks_page().total, 1);
            state.set_command_center_query(">Alpha".into(), cx);
            assert_eq!(
                state.command_center_mode(),
                crate::state::CommandCenterMode::Command
            );
            assert!(state.query().text.is_none());
        })
    });
    settle_search(cx, &state);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert_eq!(state.tracks_page().total, 3);
            state.set_command_center_query("Alpha".into(), cx);
            assert_eq!(state.query().text.as_deref(), Some("Alpha"));
        })
    });
    settle_search(cx, &state);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert_eq!(state.tracks_page().total, 1);
            state.open_command_center(crate::state::CommandCenterMode::Command, cx);
            assert!(state.query().text.is_none());
            state.set_command_center_query(String::new(), cx);
            assert_eq!(state.query().text.as_deref(), Some("Alpha"));
            assert_eq!(state.command_center_query(), "Alpha");
        })
    });
}

#[gpui_kit::test]
fn command_center_syncs_search_and_activates_rows(cx: &mut TestAppContext) {
    let Boot {
        window,
        view,
        state,
    } = boot(cx);
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_command_center(crate::state::CommandCenterMode::Search, cx);
            state.set_command_center_query("Alpha".into(), cx);
        });
    });
    assert_eq!(
        cx.update(|cx| state.read(cx).query().text.clone()),
        Some("Alpha".into())
    );
    assert_eq!(
        cx.update(|cx| state.read(cx).command_center_mode()),
        crate::state::CommandCenterMode::Search
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_command_center_query(String::new(), cx)
        });
    });
    assert!(cx.update(|cx| state.read(cx).query().text.is_none()));
    assert_eq!(
        cx.update(|cx| state.read(cx).command_center_mode()),
        crate::state::CommandCenterMode::Search
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_command_center_query(">keep".into(), cx);
            state.set_command_center_query(String::new(), cx);
        });
    });
    assert_eq!(
        cx.update(|cx| state.read(cx).command_center_mode()),
        crate::state::CommandCenterMode::Search
    );
    assert!(cx.update(|cx| state.read(cx).query().text.is_none()));
    let command = cx.update(|cx| view.read(cx).command_for_test());
    let (older_gate, mut older) = CompletionGate::new();
    cx.update(|cx| {
        command.update(cx, |command, _| command.gate_search_for_test(older_gate));
        state.update(cx, |state, cx| {
            state.set_command_center_query("alpha".into(), cx)
        });
    });
    older.assert_ready(cx);
    let (newer_gate, mut newer) = CompletionGate::new();
    cx.update(|cx| {
        command.update(cx, |command, _| command.gate_search_for_test(newer_gate));
        state.update(cx, |state, cx| {
            state.set_command_center_query("bravo".into(), cx)
        });
    });
    newer.assert_ready(cx);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("command-searching").visible());
        assert!(window.try_find("command-empty").is_none());
    })
    .unwrap();
    newer.release(cx);
    let assert_bravo = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("command-center-popover").role(),
                Some(gpui_kit::Role::Dialog)
            );
            assert!(window.find(format!("command-track-{}", ids[1])).visible());
            assert!(window.try_find("command-searching").is_none());
            assert!(
                window
                    .try_find(format!("command-track-{}", ids[0]))
                    .is_none()
            );
        })
        .unwrap();
    };
    assert_bravo(cx);
    older.release(cx);
    assert_bravo(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_command_center_query("trans".into(), cx)
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let label = window
            .find("command-item-0")
            .label()
            .unwrap_or("")
            .to_ascii_lowercase();
        assert!(label.contains("trans"), "{label}");
        assert!(
            window
                .try_find(gpui_kit::SharedString::from(format!(
                    "command-track-{}",
                    ids[0]
                )))
                .is_none()
        );
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_search_text("", cx);
            state.close_command_center(cx);
        });
    });
    render(cx, window);
    assert!(cx.update(|cx| state.read(cx).search_text().is_none()));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("command-center-trigger", cx);
        assert!(state.read(cx).command_center_open());
        window.press("escape", cx);
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_search_text("bravo", cx));
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("titlebar-search-clear").role(),
            Some(gpui_kit::Role::Button)
        );
        for _ in 0..12 {
            if window.find("titlebar-search-clear").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find("titlebar-search-clear").focused(), Some(true));
        window.press("enter", cx);
    })
    .unwrap();
    assert!(cx.update(|cx| state.read(cx).search_text().is_none()));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            // Switch to Blank layout so chat has a free spot, then return to Normal Mode.
            state.set_editing_layout(true, cx);
            state.apply_layout_preset(LayoutPresetId::Blank, cx);
            seed_canvas_block(state, CHAT_PLUGIN, cx);
            state.set_editing_layout(false, cx);
            state.open_command_center(crate::state::CommandCenterMode::Command, cx);
            state.set_command_center_query(">".into(), cx);
        });
    });
    let (tabs_before, tool_windows_before) = cx.update(|cx| {
        let s = state.read(cx);
        (s.workspace().tabs.len(), s.tool_windows().len())
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.press("up", cx);
        window.dispatch_action(Box::new(gpui_kit::base::input::SelectAll), cx);
        window.input("trans", cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(
            state.read(cx).command_center_mode(),
            crate::state::CommandCenterMode::Search
        );
        assert_eq!(state.read(cx).search_text(), Some("trans"));
    });
    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(Box::new(gpui_kit::base::input::SelectAll), cx);
        window.input(">Open Transcode Queue", cx);
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            state.read(cx).command_center_mode(),
            crate::state::CommandCenterMode::Command
        );
        assert!(state.read(cx).search_text().is_none());
        let options = window
            .within("command-results")
            .find_all_by_role(gpui_kit::Role::ListBoxOption);
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].selected(), Some(true));
        assert_eq!(
            options[0].label(),
            Some(state.read(cx).t("transcode.queue.open").as_str())
        );
        assert!(options[0].visible());
        window.press("enter", cx);
    })
    .unwrap();
    cx.update(|cx| {
        let s = state.read(cx);
        assert_eq!(s.workspace().tabs.len(), tabs_before);
        assert!(!s.is_editing_layout());
        assert_eq!(s.tool_windows().len(), tool_windows_before + 1);
        assert!(
            s.tool_windows()
                .values()
                .any(|tw| tw.entry_id == "transcode.queue")
        );
        assert!(!s.is_menu_action_enabled(MenuAction::ViewResetLayout));
    });
    cx.update_window(window, |_, window, cx| {
        let reset_query = format!(">{}", state.read(cx).t("shell.view.resetLayout"));
        state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            state.open_command_center(crate::state::CommandCenterMode::Command, cx);
            state.set_command_center_query(reset_query, cx);
        });
        window.render_frame(cx);
        window.press("enter", cx);
    })
    .unwrap();
    assert_eq!(
        cx.update(|cx| state.read(cx).workspace().items.len()),
        build_preset_workspace(LayoutPresetId::ClassicWorkbench)
            .items
            .len(),
        "reset layout command should restore ClassicWorkbench"
    );
    assert!(!cx.update(|cx| state.read(cx).command_center_open()));
}

#[gpui_kit::test]
fn idle_toggle_play_starts_the_queue(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let dir = state.app().data_dir().to_owned();
            [("Alpha", 1), ("Bravo", 2)].map(|(title, index)| {
                let track = sample_wav(&dir.join(format!("{title}.wav")), index, title, 60_000);
                seed_one_track(state, cx, track)
            })
        })
    });
    let assert_playing = |cx: &mut TestAppContext, track| {
        let player = settled_player(cx, &state);
        assert_eq!(player.track_id, Some(track));
        assert_eq!(player.status, rv_audio::PlayerStatus::Playing);
        cx.update(|cx| {
            let actual = state.read(cx).app().playback().snapshot().player_state;
            assert_eq!(actual.track_id, Some(track));
            assert_eq!(actual.status, rv_audio::PlayerStatus::Playing);
        });
    };
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            // Keep playing the selected track even if the headless drain reaches EOF.
            state.set_playback_mode(PlaybackMode::RepeatOne, cx);
            state.select_tracks(vec![ids[1]], cx);
            state.toggle_play_pause(cx);
        });
    });
    assert_playing(cx, ids[1]);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.stop_playback(cx);
            state.select_tracks(Vec::new(), cx);
            state.toggle_play_pause(cx);
        });
    });
    assert_playing(cx, ids[0]);
}

#[gpui_kit::test]
fn format_filter_matches_lowercase_container(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let flac = sample_track(1, "FlacSong");
            let mut mp3 = sample_track(2, "Mp3Song");
            mp3.container = "mp3".into();
            mp3.codec = "mp3".into();
            mp3.path = std::path::Path::new(&mp3.path)
                .with_extension("mp3")
                .to_string_lossy()
                .into_owned();
            mp3.track_key = "track-mp3".into();
            let report = state.app().repo().upsert_tracks(&[flac, mp3]).unwrap();
            let flac_id = *report.track_ids_by_key.get("track-1").unwrap();
            let mp3_id = *report.track_ids_by_key.get("track-mp3").unwrap();
            let worklist = state.active_worklist_id().unwrap();
            state.add_tracks_to_worklist_now(worklist, vec![flac_id, mp3_id], cx);
            state.set_format_filter(Some("flac".into()), cx);
            assert_eq!(
                state
                    .query()
                    .filters
                    .as_ref()
                    .and_then(|filters| filters.format.clone()),
                Some("flac".into())
            );
            assert!(
                state
                    .tracks_page()
                    .rows
                    .iter()
                    .all(|row| row.container == "flac")
            );
            assert!(state.tracks_page().rows.iter().any(|row| row.id == flac_id));
            state.set_format_filter(Some("mp3".into()), cx);
            let rows = &state.tracks_page().rows;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].id, mp3_id);
            state.set_format_filter(Some("FLAC".into()), cx);
            assert_eq!(
                state
                    .query()
                    .filters
                    .as_ref()
                    .and_then(|filters| filters.format.clone()),
                Some("flac".into())
            );
            let rows = &state.tracks_page().rows;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].id, flac_id);
            assert_eq!(rows[0].container, "flac");
        });
    });
}

#[gpui_kit::test]
fn worklist_names_multiprop_and_dirty_quit_guard(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let dir = state.app().data_dir().to_owned();
            [("Alpha", 1), ("Bravo", 2), ("Charlie", 3)]
                .map(|(title, index)| {
                    let row = sample_wav(&dir.join(format!("{title}.wav")), index, title, 1000);
                    seed_one_track(state, cx, row)
                })
                .to_vec()
        })
    });
    let (first, second, third) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let first = state.create_worklist_now(None, None, cx).unwrap();
            let second = state.create_worklist_now(None, None, cx).unwrap();
            let third = state.create_worklist_now(None, None, cx).unwrap();
            (first, second, third)
        })
    });
    assert_eq!(first.name, "New Playlist");
    assert_eq!(second.name, "New Playlist 2");
    assert_eq!(third.name, "New Playlist 3");
    cx.update(|cx| {
        state.update(cx, |state, cx| state.delete_worklist_now(second.id, cx));
    });
    let reused = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.create_worklist_now(None, None, cx).unwrap()
        })
    });
    assert_eq!(reused.name, "New Playlist 2");
    let before = cx.read(|cx| state.read(cx).tool_windows().len());
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.run_plugin_command(
                PROPERTIES_PLUGIN,
                "edit",
                state.selection_invocation(),
                None,
                cx,
            );
        })
    });
    cx.read(|cx| assert_eq!(state.read(cx).tool_windows().len(), before));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_tracks(vec![ids[0], ids[0]], cx);
            state.run_plugin_command(
                PROPERTIES_PLUGIN,
                "edit",
                state.selection_invocation(),
                None,
                cx,
            );
        })
    });
    cx.read(|cx| {
        let tracks: Vec<_> = state
            .read(cx)
            .tool_windows()
            .values()
            .filter_map(|tw| PropertiesTabState::from_record(&tw.tab))
            .map(|tab| tab.track_ids)
            .collect();
        assert_eq!(tracks, [vec![ids[0]]]);
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_tracks(vec![ids[1], ids[0], ids[1]], cx);
            state.run_plugin_command(
                PROPERTIES_PLUGIN,
                "edit",
                state.selection_invocation(),
                None,
                cx,
            );
            state.run_plugin_command(
                PROPERTIES_PLUGIN,
                "edit",
                state.selection_invocation(),
                None,
                cx,
            );
            state.select_tracks(vec![ids[0], ids[1]], cx);
            state.run_plugin_command(
                PROPERTIES_PLUGIN,
                "edit",
                state.selection_invocation(),
                None,
                cx,
            );
        })
    });
    let multi_count = cx.update(|cx| {
        state
            .read(cx)
            .tool_windows()
            .values()
            .filter(|tw| {
                PropertiesTabState::from_record(&tw.tab).is_some_and(|tab| tab.track_ids.len() > 1)
            })
            .count()
    });
    assert_eq!(multi_count, 1);
    let prop_id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let id = state
                .tool_windows()
                .values()
                .find_map(|tw| {
                    PropertiesTabState::from_record(&tw.tab)
                        .is_some_and(|tab| tab.track_ids.len() == 1)
                        .then(|| tw.tab.id.clone())
                })
                .unwrap();
            set_test_draft(state, &id, true, cx);
            assert!(state.quit_guard_state(cx).properties_dirty);
            assert!(state.app().quit_guard().is_active());
            id
        })
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let wid = state.tool_window_id_for_tab(&prop_id).unwrap();
            state.finish_close_tool_window(&wid, cx);
        });
    });
    assert!(!cx.update(|cx| state.read(cx).quit_guard_state(cx).properties_dirty));
    assert!(!cx.update(|cx| state.read(cx).app().quit_guard().is_active()));
    let multi = cx.read(|cx| {
        state
            .read(cx)
            .tool_windows()
            .values()
            .find_map(|tw| {
                PropertiesTabState::from_record(&tw.tab)
                    .is_some_and(|tab| tab.track_ids.len() > 1)
                    .then(|| tw.tab.id.clone())
            })
            .unwrap()
    });
    let (multi_win, batch) =
        crate::test_support::open_pane::<rv_plugin_properties::BatchView>(cx, &state, &multi);
    wait_for_element(cx, multi_win, format!("track-field-{multi}-TITLE"));
    cx.update(|cx| {
        batch.update(cx, |batch, cx| {
            batch.set_field_text("TITLE", "Batch draft".into(), cx)
        });
        state.update(cx, |state, cx| {
            assert!(state.quit_guard_state(cx).properties_dirty);
            state.set_editing_layout(true, cx);
            state.reset_workspace_layout(cx);
            assert!(state.quit_guard_state(cx).properties_dirty);
            let wid = state.tool_window_id_for_tab(&multi).unwrap();
            state.finish_close_tool_window(&wid, cx);
            assert!(!state.quit_guard_state(cx).properties_dirty);
            let id = seed_properties_tab(state, vec![ids[2]], cx);
            set_test_draft(state, &id, true, cx);
            let win_ids = state.tool_windows().keys().cloned().collect::<Vec<_>>();
            let worklist = state.workspace().active_worklist_id;
            let bounds = state.workspace().main_window_bounds.clone();
            state.set_editing_layout(true, cx);
            state.reset_workspace_layout(cx);
            assert!(state.quit_guard_state(cx).properties_dirty);
            assert!(state.app().quit_guard().is_active());
            assert_eq!(state.tool_windows().len(), win_ids.len());
            assert_eq!(state.workspace().active_worklist_id, worklist);
            assert_eq!(state.workspace().main_window_bounds, bounds);
        });
    });
}

#[gpui_kit::test]
fn untitled_chat_tab_chip_uses_localized_fallback(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let tab_id = "tab-chat-new".to_owned();
    let english = cx.update(|cx| state.read(cx).t("agent.name"));
    assert_eq!(english, rv_i18n::t(Locale::EnUs, "agent.name"));
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert_eq!(
            element_texts(window, &format!("canvas-tab-{tab_id}")),
            vec![english.clone()]
        );
    })
    .unwrap();

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_locale(Locale::ZhHans, cx);
        });
    });
    let chinese = rv_i18n::t(Locale::ZhHans, "agent.name").to_owned();
    assert_eq!(cx.update(|cx| state.read(cx).t("agent.name")), chinese);
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert_eq!(
            element_texts(window, &format!("canvas-tab-{tab_id}")),
            vec![chinese.clone()]
        );
    })
    .unwrap();

    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_locale(Locale::Ja, cx));
    });
    let japanese = rv_i18n::t(Locale::Ja, "agent.name").to_owned();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let snapshot = state.read(cx);
        let tab = snapshot.workspace().tabs.get(&tab_id).unwrap();
        assert!(tab.title.is_none());
        assert_eq!(snapshot.tab_title(tab, cx), japanese);
        assert_eq!(
            element_texts(window, &format!("canvas-tab-{tab_id}")),
            vec![japanese.clone()]
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn pass3_import_quit_and_image_viewer(cx: &mut TestAppContext) {
    assert_eq!(
        crate::dialogs::split_import_paths(" /tmp/a \r\n\n/tmp/b\r/tmp/c \n"),
        vec![
            "/tmp/a".to_owned(),
            "/tmp/b".to_owned(),
            "/tmp/c".to_owned()
        ]
    );
    let (zoom, pan_x, pan_y) =
        rv_ui_kit::image_zoom::anchor_zoom(1.0, 0.0, 0.0, 2.2, 100.0, 80.0, 50.0, 40.0, false);
    assert!((zoom - 2.2).abs() < 0.001);
    assert!((pan_x - -60.0).abs() < 0.001);
    assert!((pan_y - -48.0).abs() < 0.001);
    let (zoom, pan_x, pan_y) =
        rv_ui_kit::image_zoom::anchor_zoom(2.2, pan_x, pan_y, 1.0, 0.0, 0.0, 0.0, 0.0, false);
    assert!((zoom - 1.0).abs() < 0.001);
    assert_eq!((pan_x, pan_y), (0.0, 0.0));
    let (width, height) =
        rv_ui_kit::image_zoom::fitted_image_box(1000.0, 500.0, 1000.0, 1000.0, 1.0);
    assert!((width - 900.0).abs() < 0.1);
    assert!((height - 450.0).abs() < 0.1);
    assert!((rv_ui_kit::image_zoom::wheel_zoom_factor(-3.0, false) - 1.12).abs() < 0.001);
    assert!((rv_ui_kit::image_zoom::wheel_zoom_factor(3.0, false) - (1.0 / 1.12)).abs() < 0.001);
    assert!((rv_ui_kit::image_zoom::wheel_zoom_factor(-16.0, true) - 0.16_f32.exp()).abs() < 0.001);
    assert!(
        (rv_ui_kit::image_zoom::wheel_zoom_factor(16.0, true) - (-0.16_f32).exp()).abs() < 0.001
    );
    assert_eq!(rv_ui_kit::image_zoom::wheel_zoom_factor(0.0, false), 1.0);
    assert_eq!(rv_ui_kit::image_zoom::wheel_zoom_factor(0.0, true), 1.0);

    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_import_dialog(crate::state::ImportDialogMode::Files, cx)
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.press("escape", cx);
    })
    .unwrap();
    assert!(!cx.update(|cx| state.read(cx).import_dialog_open()));

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_string_lossy().to_string();
    let (active, resume) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let gate = state.gate_import_for_test();
            state.open_import_dialog(crate::state::ImportDialogMode::Folder, cx);
            state.import_paths(vec![path], false, cx);
            gate
        })
    });
    active.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(cx.update(|cx| state.read(cx).import_dialog().scanning));
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("import-scanning").visible());
        assert_eq!(window.find("import-cancel").disabled(), Some(true));
        assert_eq!(window.find("import-add").disabled(), Some(true));
        window.click("import-cancel", cx);
        assert!(window.find("import-dialog-card").visible());
        assert_eq!(window.find("import-close").disabled(), Some(true));
        window.click("import-close", cx);
        assert!(window.find("import-dialog-card").visible());
    })
    .unwrap();
    assert!(cx.update(|cx| state.read(cx).import_dialog().scanning));
    assert!(cx.update(|cx| state.read(cx).import_dialog_open()));
    resume.send(()).unwrap();
    wait_until(cx, |cx| {
        cx.read(|cx| !state.read(cx).import_dialog().scanning)
    });
    cx.update(|cx| state.update(cx, |state, cx| state.close_import_dialog(cx)));

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            set_test_tab_dirty(state, true, cx);
            assert!(!state.request_quit(cx));
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let blockers = window
            .find("quit-guard-blockers")
            .label()
            .unwrap_or("")
            .to_owned();
        assert!(
            blockers.contains("unsaved") || blockers.contains("Properties"),
            "{blockers}"
        );
        window.press("escape", cx);
    })
    .unwrap();
    assert!(cx.update(|cx| state.read(cx).quit_guard_state(cx).request_id.is_none()));

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_image_viewer(DATA_GIF.into(), "Cover".into(), None, cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.press("=", cx);
        window.press("+", cx);
        window.press("-", cx);
        window.press("0", cx);
        window.double_click("image-viewer-image", cx);
    })
    .unwrap();
    assert_eq!(cx.update(|cx| state.read(cx).image_viewer().zoom), 2.2);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.double_click("image-viewer-image", cx);
        assert_eq!(state.read(cx).image_viewer().zoom, 1.0);
        window.press("escape", cx);
    })
    .unwrap();
    assert!(!cx.update(|cx| state.read(cx).image_viewer().open));
    assert!(!cx.update(|cx| state.read(cx).quit_confirmed()));
}

#[gpui_kit::test]
fn pass11_image_viewer_scroll_direction_and_anchor(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseMoveEvent, PlatformInput, ScrollDelta, ScrollEvent, point};

    let Boot {
        window,
        state,
        view,
        ..
    } = boot_with(cx, BootOptions::NO_BRIDGES);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_image_viewer(DATA_GIF.into(), "Cover".into(), None, cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        for modifiers in [
            Modifiers::default(),
            Modifiers {
                control: true,
                ..Default::default()
            },
            Modifiers {
                platform: true,
                ..Default::default()
            },
        ] {
            for precise in [false, true] {
                for y in [-2.0_f32, -0.5, 0.0, 0.5, 2.0] {
                    state.update(cx, |state, cx| state.reset_image_zoom(cx));
                    window.render_frame(cx);
                    let stage = window.find("image-viewer-stage").bounds();
                    let position = point(
                        stage.origin.x + stage.size.width / 4.0,
                        stage.origin.y + stage.size.height / 4.0,
                    );
                    let delta = if precise {
                        ScrollDelta::Pixels(point(px(0.), px(y)))
                    } else {
                        ScrollDelta::Lines(point(0., y))
                    };
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position,
                            modifiers,
                            ..Default::default()
                        }),
                        cx,
                    );
                    window.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position,
                            delta,
                            modifiers,
                            ..Default::default()
                        }),
                        cx,
                    );
                    let zoom = state.read(cx).image_viewer();
                    if y > 0.0 {
                        assert!(zoom.zoom > 1.0, "{delta:?} {modifiers:?}");
                    } else if y < 0.0 {
                        assert!(zoom.zoom < 1.0, "{delta:?} {modifiers:?}");
                    }
                    let expected = if y == 0.0 {
                        1.0
                    } else if precise {
                        rv_ui_kit::image_zoom::precise_pixel_zoom_factor(y, modifiers.control)
                    } else if modifiers.control {
                        (y * 16.0 * 0.01).exp()
                    } else if y > 0.0 {
                        1.12
                    } else {
                        1.0 / 1.12
                    };
                    assert!((zoom.zoom - expected).abs() < 0.0001);
                    let viewport = window.viewport_size();
                    let (src_w, src_h) =
                        state
                            .read(cx)
                            .image_viewer_image()
                            .map_or((320.0, 320.0), |img| {
                                let s = img.size(0);
                                (s.width.0.max(1) as f32, s.height.0.max(1) as f32)
                            });
                    let (_, pan_x, pan_y) = rv_ui_kit::image_zoom::anchor_zoom_in_viewport(
                        1.0,
                        0.0,
                        0.0,
                        expected,
                        position.x.as_f32(),
                        position.y.as_f32(),
                        src_w,
                        src_h,
                        viewport.width.as_f32(),
                        viewport.height.as_f32(),
                    );
                    assert!((zoom.pan_x - pan_x).abs() < 0.001);
                    assert!((zoom.pan_y - pan_y).abs() < 0.001);
                }
            }
        }

        // 20 micro trackpad pixel events (0.5px each = 10px total) must zoom smoothly (~1.022x),
        // never exploding to 800% (1.12^20).
        state.update(cx, |state, cx| state.reset_image_zoom(cx));
        window.render_frame(cx);
        let stage = window.find("image-viewer-stage").bounds();
        let center = stage.center();
        for _ in 0..20 {
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: center,
                    delta: ScrollDelta::Pixels(point(px(0.), px(0.5))),
                    modifiers: Modifiers::default(),
                    ..Default::default()
                }),
                cx,
            );
        }
        let smooth_zoom = state.read(cx).image_viewer().zoom;
        let expected_smooth = rv_ui_kit::image_zoom::precise_pixel_zoom_factor(0.5, false).powi(20);
        assert!(
            (smooth_zoom - expected_smooth).abs() < 0.002,
            "20x0.5px trackpad scroll must zoom smoothly (~{expected_smooth:.4}), got {smooth_zoom}"
        );
    })
    .unwrap();

    // Screen-recording regression: a 1000x1000 cover zoomed out to ~39% and then scrolled back
    // in to ~340% with cursor over bottom-left (outside the 39% image) must NEVER fling off-screen,
    // expose dead voids, teleport across 100%, or re-render the main workbench view.
    let large_cover_uri = {
        let img = image::RgbaImage::from_pixel(1000, 1000, image::Rgba([64, 128, 192, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("encode 1000x1000 png");
        png.into_inner()
            .iter()
            .fold("data:image/png,".into(), |mut uri: String, byte| {
                use std::fmt::Write;
                write!(&mut uri, "%{byte:02X}").unwrap();
                uri
            })
    };
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_image_viewer(large_cover_uri, "Large Cover".into(), None, cx);
        });
    });
    wait_until(cx, |cx| {
        cx.update(|cx| {
            state
                .read(cx)
                .image_viewer_image()
                .is_some_and(|img| img.size(0).width.0 == 1000)
        })
    });
    render(cx, window);
    cx.run_until_parked();

    cx.update_window(window, |_, window, cx| {
        let stage = window.find("image-viewer-stage").bounds();
        let viewport = window.viewport_size();
        let vp_w = viewport.width.as_f32();
        let vp_h = viewport.height.as_f32();
        let bottom_left = point(
            stage.origin.x + stage.size.width * 0.35,
            stage.origin.y + stage.size.height * 0.72,
        );

        // First scroll event enters gpui-fast's wheel hover-freeze (100 ms wall-clock window
        // since the previous scroll block may have elapsed while encoding/decoding the 1000x1000
        // PNG under parallel CI load); settle that initial hover-freeze frame before measuring
        // that all subsequent 120 Hz scroll zoom frames emit 0 `AppRootView` renders.
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: bottom_left,
                delta: ScrollDelta::Pixels(point(px(0.), px(-28.))),
                modifiers: Modifiers::default(),
                ..Default::default()
            }),
            cx,
        );
        window.draw(cx).clear(cx);
        let root_before = view.read(cx).render_count_for_test;

        // Finish zooming out to ~39% (cursor is now outside the shrunken image).
        for _ in 1..18 {
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: bottom_left,
                    delta: ScrollDelta::Pixels(point(px(0.), px(-28.))),
                    modifiers: Modifiers::default(),
                    ..Default::default()
                }),
                cx,
            );
        }
        let low = state.read(cx).image_viewer().clone();
        assert!(low.zoom < 0.45, "expected subunit zoom, got {}", low.zoom);
        assert_eq!((low.pan_x, low.pan_y), (0.0, 0.0));
        window.draw(cx).clear(cx);

        // Reverse and scroll back IN past 300%: zero dead voids and zero off-screen flyaway.
        for _ in 0..40 {
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: bottom_left,
                    delta: ScrollDelta::Pixels(point(px(0.), px(28.))),
                    modifiers: Modifiers::default(),
                    ..Default::default()
                }),
                cx,
            );
            let m = state.read(cx).image_viewer();
            let (w, h) =
                rv_ui_kit::image_zoom::fitted_image_box(1000.0, 1000.0, vp_w, vp_h, m.zoom);
            let left = (vp_w - w) * 0.5 + m.pan_x;
            let right = left + w;
            let top = (vp_h - h) * 0.5 + m.pan_y;
            let bottom = top + h;
            if w > vp_w {
                assert!(
                    left <= 0.5 && right >= vp_w - 0.5,
                    "zoom-in exposed horizontal void at z={}: left={left}, right={right}",
                    m.zoom
                );
            } else {
                assert!(m.pan_x.abs() < 0.5, "unclipped width must stay centered");
            }
            if h > vp_h {
                assert!(
                    top <= 0.5 && bottom >= vp_h - 0.5,
                    "zoom-in exposed vertical void at z={}: top={top}, bottom={bottom}",
                    m.zoom
                );
            } else {
                assert!(m.pan_y.abs() < 0.5, "unclipped height must stay centered");
            }
        }
        assert!(state.read(cx).image_viewer().zoom > 2.5);
        window.draw(cx).clear(cx);
        if gpui_kit::GPUI_FAST {
            assert_eq!(
                view.read(cx).render_count_for_test,
                root_before,
                "120 Hz ImageViewerWindow scroll zoom must not re-render ReelvoxApp behind the lightbox"
            );
        }
    })
    .unwrap();

    // Smooth visual animation settles cleanly over virtual clock frames.
    cx.executor().advance_clock(Duration::from_millis(40));
    cx.update_window(window, |_, window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    })
    .unwrap();
    let mid_width = cx
        .update_window(window, |_, window, _| {
            window.find("image-viewer-image").bounds().size.width
        })
        .unwrap();
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.update_window(window, |_, window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    })
    .unwrap();
    let final_width = cx
        .update_window(window, |_, window, _| {
            window.find("image-viewer-image").bounds().size.width
        })
        .unwrap();
    assert!(
        final_width >= mid_width && final_width > px(1500.),
        "ZoomSmoother must converge cleanly to zoomed target: mid={mid_width:?}, final={final_width:?}"
    );
}

#[gpui_kit::test]
fn pass12_image_viewer_subunit_zoom_pan(cx: &mut TestAppContext) {
    for (target, expected_x, expected_y) in [
        (0.5, 24.0, -16.0),
        (0.625, 17.5, -30.0),
        (1.0, -2.0, -72.0),
        (1.001, -2.052, -72.112),
    ] {
        let (zoom, pan_x, pan_y) = rv_ui_kit::image_zoom::anchor_zoom(
            0.5, 24.0, -16.0, target, 100.0, 80.0, 50.0, 40.0, false,
        );
        assert_eq!(zoom, target);
        assert!((pan_x - expected_x).abs() < 0.001);
        assert!((pan_y - expected_y).abs() < 0.001);
    }
    assert_eq!(
        rv_ui_kit::image_zoom::anchor_zoom(0.5, 24.0, -16.0, 0.4, 100.0, 80.0, 50.0, 40.0, false),
        (0.4, 0.0, 0.0)
    );

    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_image_viewer(DATA_GIF.into(), "Cover".into(), None, cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        for keyboard in [false, true] {
            state.update(cx, |state, cx| {
                state.set_image_transform(0.5, 24.0, -16.0, cx)
            });
            window.render_frame(cx);
            if keyboard {
                window.press("=", cx);
            } else {
                window.click("image-viewer-zoom-in", cx);
            }
            let viewer = state.read(cx).image_viewer();
            assert_eq!(
                (viewer.zoom, viewer.pan_x, viewer.pan_y),
                (0.625, 24.0, -16.0)
            );
            if keyboard {
                window.press("-", cx);
            } else {
                window.click("image-viewer-zoom-out", cx);
            }
            let viewer = state.read(cx).image_viewer();
            assert_eq!((viewer.zoom, viewer.pan_x, viewer.pan_y), (0.5, 0.0, 0.0));
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn pass13_image_viewer_pinch_pan_reset_and_anchor(cx: &mut TestAppContext) {
    use gpui_kit::{MouseMoveEvent, PinchEvent, PlatformInput, point};

    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_image_viewer(DATA_GIF.into(), "Cover".into(), None, cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        for (scale, delta, expected) in [(0.5, 0.25, 0.625), (1.5, 0.25, 1.875), (1.2, -0.25, 0.9)]
        {
            state.update(cx, |state, cx| {
                state.set_image_transform(scale, 24.0, -16.0, cx)
            });
            window.render_frame(cx);
            let stage = window.find("image-viewer-stage").bounds();
            let position = point(
                stage.origin.x + stage.size.width / 4.0,
                stage.origin.y + stage.size.height / 4.0,
            );
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    ..Default::default()
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::Pinch(PinchEvent {
                    position,
                    delta,
                    ..Default::default()
                }),
                cx,
            );
            let viewer = state.read(cx).image_viewer();
            assert!((viewer.zoom - expected).abs() < 0.0001);
            if expected <= 1.001 {
                assert_eq!((viewer.pan_x, viewer.pan_y), (0.0, 0.0));
            } else {
                let viewport = window.viewport_size();
                let (src_w, src_h) =
                    state
                        .read(cx)
                        .image_viewer_image()
                        .map_or((320.0, 320.0), |img| {
                            let s = img.size(0);
                            (s.width.0.max(1) as f32, s.height.0.max(1) as f32)
                        });
                let (_, expected_x, expected_y) = rv_ui_kit::image_zoom::anchor_zoom_in_viewport(
                    scale,
                    24.0,
                    -16.0,
                    expected,
                    position.x.as_f32(),
                    position.y.as_f32(),
                    src_w,
                    src_h,
                    viewport.width.as_f32(),
                    viewport.height.as_f32(),
                );
                assert!((viewer.pan_x - expected_x).abs() < 0.001);
                assert!((viewer.pan_y - expected_y).abs() < 0.001);
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn pass13_image_viewer_zoom_limits_pan(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseMoveEvent, PlatformInput, ScrollDelta, ScrollEvent, point};

    assert_eq!(
        rv_ui_kit::image_zoom::anchor_zoom(0.25, 24.0, -16.0, 0.2, 100.0, 80.0, 50.0, 40.0, false),
        (0.25, 0.0, 0.0)
    );
    assert_eq!(
        rv_ui_kit::image_zoom::anchor_zoom(8.0, 24.0, -16.0, 10.0, 100.0, 80.0, 50.0, 40.0, false),
        (8.0, 24.0, -16.0)
    );

    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_image_viewer(DATA_GIF.into(), "Cover".into(), None, cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        for (scale, scroll_y, button, key, expected_pan) in [
            (0.25, -2.0, "image-viewer-zoom-out", "-", (0.0, 0.0)),
            (8.0, 2.0, "image-viewer-zoom-in", "=", (24.0, -16.0)),
        ] {
            for control in [false, true] {
                state.update(cx, |state, cx| {
                    state.set_image_transform(scale, 24.0, -16.0, cx)
                });
                window.render_frame(cx);
                let stage = window.find("image-viewer-stage").bounds();
                let position = point(
                    stage.origin.x + stage.size.width / 4.0,
                    stage.origin.y + stage.size.height / 4.0,
                );
                let modifiers = Modifiers {
                    control,
                    ..Default::default()
                };
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        modifiers,
                        ..Default::default()
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position,
                        delta: ScrollDelta::Lines(point(0., scroll_y)),
                        modifiers,
                        ..Default::default()
                    }),
                    cx,
                );
                let viewer = state.read(cx).image_viewer();
                assert_eq!(viewer.zoom, scale);
                assert_eq!((viewer.pan_x, viewer.pan_y), expected_pan);
            }
            for keyboard in [false, true] {
                state.update(cx, |state, cx| {
                    state.set_image_transform(scale, 24.0, -16.0, cx)
                });
                window.render_frame(cx);
                if keyboard {
                    window.press(key, cx);
                } else {
                    window.click(button, cx);
                }
                let viewer = state.read(cx).image_viewer();
                assert_eq!(viewer.zoom, scale);
                assert_eq!((viewer.pan_x, viewer.pan_y), expected_pan);
            }
        }
    })
    .unwrap();
}

fn element_texts(window: &gpui_kit::Window, id: &str) -> Vec<String> {
    gpui_kit::base::test_support::texts(window)
        .into_iter()
        .filter(|text| {
            text.path()
                .iter()
                .any(|element| format!("{element:?}").contains(id))
        })
        .map(|text| text.text().to_owned())
        .collect()
}

fn shell_service(
    cx: &mut TestAppContext,
) -> (
    Entity<WorkbenchState>,
    futures::channel::mpsc::UnboundedReceiver<crate::shell_bridge::ShellCommand>,
) {
    let (hooks, rx) = crate::shell_bridge::GpuiDesktopShellHooks::new();
    let state = boot_state(cx, false, |config| {
        config.shell_hooks = Some(Arc::new(hooks))
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_native_dialogs_enabled(true);
            state.set_auto_quit_on_confirm(false);
            state.start_bridges(cx);
        });
        actions::install_workbench(&state, cx);
    });
    (state, rx)
}

fn drain_shell(
    rx: &mut futures::channel::mpsc::UnboundedReceiver<crate::shell_bridge::ShellCommand>,
) -> Vec<crate::shell_bridge::ShellCommand> {
    let mut commands = Vec::new();
    while let Ok(command) = rx.try_recv() {
        commands.push(command);
    }
    commands
}

fn shell_loops_back(command: &crate::shell_bridge::ShellCommand) -> bool {
    use crate::shell_bridge::ShellCommand::*;
    matches!(
        command,
        OpenToolWindow(_)
            | CloseToolWindow(_)
            | OpenImageViewer(_)
            | CloseImageViewer
            | LocateTrack(_, _)
            | QuitRequested(_)
            | ConfirmQuit(_, _)
    )
}

fn binding_matches(cx: &gpui_kit::App, chord: &'static str, action: &dyn Action) -> bool {
    let stroke = gpui_kit::Keystroke::parse(chord).expect(chord);
    cx.all_bindings_for_input(&[stroke])
        .iter()
        .any(|binding| binding.action().partial_eq(action))
}

#[test]
fn resolve_data_dir_with_default_and_env_override() {
    use crate::shell_bridge::resolve_data_dir_with;

    let dir = tempfile::Builder::new()
        .prefix("rv-ui-data-dir-")
        .tempdir()
        .unwrap();
    let base = dir.path().to_path_buf();
    assert_eq!(resolve_data_dir_with(None, base.clone()), base);
    std::fs::write(base.join("library.db"), b"legacy").unwrap();
    assert_eq!(resolve_data_dir_with(None, base.clone()), base);
    std::fs::create_dir_all(base.join(concat!("music", "-manage-data"))).unwrap();
    assert_eq!(resolve_data_dir_with(None, base.clone()), base);
    assert_eq!(
        resolve_data_dir_with(Some("custom-data".into()), base.clone()),
        std::path::PathBuf::from("custom-data")
    );
    assert_eq!(
        resolve_data_dir_with(Some(std::ffi::OsString::new()), base.clone()),
        base
    );
}

#[gpui_kit::test]
fn shell_commands_do_not_reenter(cx: &mut TestAppContext) {
    use crate::shell_bridge::{ShellCommand, apply_shell_command};
    let (state, mut rx) = shell_service(cx);
    let _ = drain_shell(&mut rx);
    cx.update(|cx| {
        apply_shell_command(
            ShellCommand::OpenToolWindow(rv_core::OpenToolWindowInput {
                window_id: "shell-cmd-prop".into(),
                tab_id: "shell-cmd-tab".into(),
                title: "Properties".into(),
                bounds: None,
            }),
            &state,
            cx,
        );
    });
    assert!(!drain_shell(&mut rx).iter().any(shell_loops_back));
    cx.update(|cx| {
        apply_shell_command(
            ShellCommand::CloseToolWindow("shell-cmd-prop".into()),
            &state,
            cx,
        );
    });
    assert!(!drain_shell(&mut rx).iter().any(shell_loops_back));

    cx.update(|cx| {
        apply_shell_command(
            ShellCommand::OpenImageViewer(rv_core::OpenImageViewerInput {
                src: DATA_GIF.into(),
                title: "Cover".into(),
                subtitle: None,
                locale: None,
            }),
            &state,
            cx,
        );
    });
    assert!(cx.update(|cx| {
        let viewer = state.read(cx).image_viewer();
        viewer.open && !viewer.use_fallback
    }));
    assert!(!drain_shell(&mut rx).iter().any(shell_loops_back));
    cx.update(|cx| apply_shell_command(ShellCommand::CloseImageViewer, &state, cx));
    assert!(!cx.update(|cx| state.read(cx).image_viewer().open));
    assert!(!drain_shell(&mut rx).iter().any(shell_loops_back));

    let ids = seed_tracks(&state, cx);
    let _ = drain_shell(&mut rx);
    cx.update(|cx| {
        apply_shell_command(ShellCommand::LocateTrack(ids[1], None), &state, cx);
    });
    assert_eq!(
        cx.update(|cx| state.read(cx).active_track_id()),
        Some(ids[1])
    );
    assert!(!drain_shell(&mut rx).iter().any(shell_loops_back));

    let quit = cx.update(|cx| {
        state.update(cx, |state, cx| {
            set_test_tab_dirty(state, true, cx);
            assert!(!state.request_quit(cx));
            state.quit_guard_state(cx).request_id.unwrap()
        })
    });
    assert!(
        drain_shell(&mut rx)
            .iter()
            .any(|command| matches!(command, ShellCommand::QuitRequested(id) if id == &quit))
    );
    cx.update(|cx| {
        apply_shell_command(ShellCommand::QuitRequested(quit.clone()), &state, cx);
    });
    assert_eq!(
        cx.update(|cx| state.read(cx).quit_guard_state(cx).request_id),
        Some(quit.clone())
    );
    assert!(!drain_shell(&mut rx).iter().any(shell_loops_back));
    cx.update(|cx| {
        state.update(cx, |state, _| {
            assert!(state.app().confirm_quit(&quit, true))
        })
    });
    let confirm = drain_shell(&mut rx)
        .into_iter()
        .find(|command| matches!(command, ShellCommand::ConfirmQuit(id, true) if id == &quit))
        .expect("backend confirmation");
    cx.update(|cx| apply_shell_command(confirm, &state, cx));
    assert!(cx.update(|cx| {
        let workbench = state.read(cx);
        workbench.quit_confirmed() && workbench.quit_guard_state(cx).request_id.is_none()
    }));
    assert!(!drain_shell(&mut rx).iter().any(shell_loops_back));
}

#[gpui_kit::test]
fn startup_restore_playback_and_play_do_not_unmute(cx: &mut TestAppContext) {
    let (dir, handle) = test_runtime(cx);
    let app = Arc::new(
        AppService::open(AppServiceConfig::in_memory_for_testing(&dir)).expect("app service"),
    );
    let mut playback = app.get_settings().unwrap().playback;
    playback.volume = 0.25;
    playback.mode = PlaybackMode::RepeatOne;
    let mut workspace = build_preset_workspace(LayoutPresetId::AcousticMastering);
    let saved_list = app
        .create_worklist(&rv_core::CreateWorklistParams {
            name: "Saved worklist".into(),
            insert_at: None,
            watched_root_path: None,
            column_preset_id: None,
        })
        .unwrap();
    workspace.active_worklist_id = Some(saved_list.id);
    workspace.main_window_bounds = Some(StoredWindowBounds {
        x: 40,
        y: 50,
        width: 960,
        height: 660,
    });
    app.set_settings(SettingsPatch {
        playback: Some(Some(playback)),
        workspace: Some(Some(workspace.clone())),
        ..SettingsPatch::default()
    })
    .unwrap();
    let (window_task, restored_state) = cx.update(|cx| {
        rv_components::init(cx);
        cx.set_reduce_motion(true);
        let state = cx.new(|cx| {
            WorkbenchState::new_with_library_loading(app.clone(), handle.clone(), false, cx)
        });
        assert!(state.read(cx).tracks_loading());
        assert!(state.read(cx).worklists().is_empty());
        state.update(cx, WorkbenchState::start_bridges);
        let window_task = crate::app::GpuiShellRuntime::open_main(state.clone(), true, cx);
        (window_task, state)
    });
    let window = rv_ui_kit::test_support::resolve_test_task(cx, window_task).unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let state = restored_state.read(cx);
            !state.tracks_loading()
                && state.playback_snapshot().player_state.mode == PlaybackMode::RepeatOne
        })
    });
    assert_eq!(
        cx.update(|cx| restored_state.read(cx).workspace().items.clone()),
        workspace.items
    );
    let booted = cx.update(|cx| {
        restored_state
            .read(cx)
            .playback_snapshot()
            .player_state
            .clone()
    });
    assert!((booted.volume - 0.25).abs() < 0.001);
    assert_eq!(booted.mode, PlaybackMode::RepeatOne);
    let assert_geometry = |width: i64, height: i64, cx: &mut TestAppContext| {
        let persisted = app.get_settings().unwrap().workspace;
        let bounds = persisted.main_window_bounds.clone().unwrap();
        assert_eq!((bounds.width, bounds.height), (width, height));
        cx.update(|cx| {
            let state = restored_state.read(cx);
            assert!(!state.tracks_loading());
            assert_eq!(state.active_worklist_id(), Some(saved_list.id));
            assert_eq!(state.workspace().items, workspace.items);
            assert_eq!(
                state.saved_display(None, &bounds).unwrap().id,
                u64::from(cx.primary_display().unwrap().id())
            );
        });
    };
    assert_geometry(960, 660, cx);
    cx.simulate_window_resize(window, size(px(1110.), px(670.)));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    assert_geometry(1110, 670, cx);
    let reopened = cx.update(|cx| cx.new(|cx| WorkbenchState::new(Arc::clone(&app), handle, cx)));
    assert_eq!(
        cx.update(|cx| reopened.read(cx).workspace().items.clone()),
        workspace.items
    );
}

#[gpui_kit::test]
fn start_bridges_catches_playback_update_published_before_subscribe(cx: &mut TestAppContext) {
    let (dir, handle) = test_runtime(cx);
    let app = Arc::new(
        AppService::open(AppServiceConfig::in_memory_for_testing(&dir)).expect("app service"),
    );
    let state = cx.update(|cx| {
        rv_components::init(cx);
        cx.set_reduce_motion(true);
        cx.new(|cx| WorkbenchState::new_with_library_loading(app.clone(), handle.clone(), true, cx))
    });
    assert_eq!(
        cx.update(|cx| state.read(cx).playback_snapshot().player_state.mode),
        PlaybackMode::Sequential
    );

    let mut playback = app.get_settings().unwrap().playback;
    playback.mode = PlaybackMode::RepeatOne;
    app.set_settings(SettingsPatch {
        playback: Some(Some(playback)),
        ..SettingsPatch::default()
    })
    .unwrap();
    wait_until(cx, |_| {
        app.playback().snapshot().player_state.mode == PlaybackMode::RepeatOne
    });

    cx.update(|cx| {
        state.update(cx, WorkbenchState::start_bridges);
    });
    assert_eq!(
        cx.update(|cx| state.read(cx).playback_snapshot().player_state.mode),
        PlaybackMode::RepeatOne
    );
}

#[gpui_kit::test]
fn startup_and_reload_fall_back_to_the_default_worklist(cx: &mut TestAppContext) {
    let (dir, tokio) = test_runtime(cx);
    let app = Arc::new(AppService::open(AppServiceConfig::in_memory_for_testing(&dir)).unwrap());
    let default = app.list_worklists().unwrap()[0].id;
    let first = app
        .create_worklist(&rv_core::CreateWorklistParams {
            name: "First".into(),
            insert_at: Some(0),
            watched_root_path: None,
            column_preset_id: None,
        })
        .unwrap()
        .id;
    let saved = app
        .create_worklist(&rv_core::CreateWorklistParams {
            name: "Saved".into(),
            insert_at: None,
            watched_root_path: None,
            column_preset_id: None,
        })
        .unwrap()
        .id;
    for (active, expected) in [
        (None, default),
        (Some(9_007_199_254_740_991), default),
        (Some(saved), saved),
    ] {
        app.set_settings(SettingsPatch {
            workspace: Some(Some(WorkspaceState {
                active_worklist_id: active,
                ..WorkspaceState::default()
            })),
            ..SettingsPatch::default()
        })
        .unwrap();
        let state = cx.update(|cx| {
            cx.new(|cx| {
                WorkbenchState::new_with_library_loading(app.clone(), tokio.clone(), false, cx)
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let state = state.read(cx);
            assert!(!state.tracks_loading());
            let lists = state.worklists();
            assert_eq!(lists[0].id, first);
            assert!(!lists[0].is_default);
            assert_eq!(lists[1].id, default);
            assert!(lists[1].is_default);
            assert_eq!(state.active_worklist_id(), Some(expected));
            assert_eq!(state.query().worklist_id, Some(expected));
        });
    }
    cx.update(|cx| {
        let state = cx.new(|cx| WorkbenchState::new(app.clone(), tokio, cx));
        assert_eq!(state.read(cx).active_worklist_id(), Some(saved));
        app.repo().delete_worklist(saved).unwrap();
        state.update(cx, WorkbenchState::reload_library);
        assert_eq!(state.read(cx).active_worklist_id(), Some(default));
        assert_eq!(state.read(cx).query().worklist_id, Some(default));
    });
}

#[gpui_kit::test]
fn deleting_active_worklist_selects_first_remaining_before_default(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let (first, default) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let default = state.active_worklist_id().unwrap();
            let first = state
                .create_worklist_now(Some("First".into()), None, cx)
                .unwrap()
                .id;
            let active = state
                .create_worklist_now(Some("Active".into()), None, cx)
                .unwrap()
                .id;
            state.reorder_worklists_now(vec![first, active, default], cx);
            state.select_worklist(active, cx);
            state.delete_worklist(active, cx);
            (first, default)
        })
    });
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).worklists().len() == 2)
    });
    cx.update(|cx| {
        let state = state.read(cx);
        assert_eq!(
            state
                .worklists()
                .iter()
                .map(|item| item.id)
                .collect::<Vec<_>>(),
            [first, default]
        );
        assert_eq!(state.active_worklist_id(), Some(first));
        assert_eq!(state.query().worklist_id, Some(first));
        assert_eq!(state.settings().workspace.active_worklist_id, Some(first));
    });
}

#[gpui_kit::test]
fn play_and_spacebar_respect_mute_and_editing(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.toggle_mute(cx);
            state.set_playback_mode(PlaybackMode::Shuffle, cx);
            play_track(state, ids[0], cx);
        });
    });
    let snap = settled_player(cx, &state);
    assert!(snap.muted);
    assert_eq!(snap.mode, PlaybackMode::Shuffle);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.stop_playback(cx);
            state.open_settings(crate::state::SettingsTab::Appearance, cx);
            assert!(state.modal_open());
            assert!(state.active_track_id().is_some());
        });
    });
    let status_before = settled_player(cx, &state).status;
    let window = cx.update(|cx| cx.windows().into_iter().next().unwrap());
    cx.dispatch_action(window, actions::SpacebarPlaybackToggle);
    let after_modal = settled_player(cx, &state);
    assert_eq!(after_modal.status, status_before);
    assert!(after_modal.muted);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.close_settings(cx);
            state.note_text_editing(true);
            assert!(state.text_editing());
        });
    });
    cx.dispatch_action(window, actions::SpacebarPlaybackToggle);
    for _ in 0..5 {
        cx.run_until_parked();
    }
    assert_eq!(settled_player(cx, &state).status, status_before);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.note_text_editing(false);
            state.toggle_play_pause(cx);
            assert_eq!(state.active_track_id(), Some(ids[0]));
        });
    });
    assert!(settled_player(cx, &state).muted);
}

#[gpui_kit::test]
fn filters_locate_and_sort_cycle(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_search_text("Alpha", cx);
            state.set_format_filter(Some("flac".into()), cx);
            state.open_command_center(crate::state::CommandCenterMode::Search, cx);
            state.clear_filters(cx);
            assert!(state.query().text.is_none());
            assert!(state.query().filters.is_none());
            assert!(state.command_center_query().is_empty());
            state.set_search_text("zzzz-not-a-track", cx);
            state.open_command_center(crate::state::CommandCenterMode::Search, cx);
            let revision = state.pending_locate_revision();
            state.locate_track(ids[2], None, cx);
            assert_eq!(state.pending_locate_revision(), revision + 1);
            assert_eq!(state.peek_pending_locate_track_id(), Some(ids[2]));
            assert_eq!(state.active_track_id(), Some(ids[2]));
            assert_eq!(state.selected_track_ids(), &[ids[2]]);
            assert!(state.tracks_page().rows.iter().any(|row| row.id == ids[2]));
            assert!(state.query().text.is_none());
            assert!(state.command_center_query().is_empty());
            state.locate_track(i64::MAX, None, cx);
            assert_eq!(state.pending_locate_revision(), revision + 1);
            assert!(state.toasts().iter().any(|toast| {
                toast.message == state.t("library.locate.missing") && toast.tone == ToastTone::Err
            }));
            assert_eq!(state.take_pending_locate_track_id(), None);
            state.toggle_sort_field(SortField::Title, cx);
            assert_eq!(
                state.query().sort,
                Some(rv_core::SortSpec {
                    field: SortField::Title,
                    dir: SortDir::Asc
                })
            );
            state.toggle_sort_field(SortField::Title, cx);
            assert_eq!(
                state.query().sort,
                Some(rv_core::SortSpec {
                    field: SortField::Title,
                    dir: SortDir::Desc
                })
            );
            state.toggle_sort_field(SortField::Title, cx);
            assert_eq!(
                state.query().sort,
                Some(rv_core::SortSpec {
                    field: SortField::WorklistPosition,
                    dir: SortDir::Asc
                })
            );
            state.toggle_sort_field(SortField::WorklistPosition, cx);
            assert_eq!(
                state.query().sort,
                Some(rv_core::SortSpec {
                    field: SortField::WorklistPosition,
                    dir: SortDir::Asc
                })
            );
            let _ = LibraryFilters::default();
        });
    });
}

#[gpui_kit::test]
fn locate_is_applied_once_for_local_and_backend_requests(cx: &mut TestAppContext) {
    let (state, mut commands) = shell_service(cx);
    let window_task =
        cx.update(|cx| crate::app::GpuiShellRuntime::open_main(state.clone(), false, cx));
    let window = rv_ui_kit::test_support::resolve_test_task(cx, window_task).unwrap();
    let ids = seed_tracks(&state, cx);
    let (home, other) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let other = state
                .create_worklist_now(Some("Other".into()), None, cx)
                .unwrap()
                .id;
            state.select_worklist(home, cx);
            (home, other)
        })
    });
    let prior = cx.update(|cx| state.read(cx).pending_locate_revision());
    cx.update(|cx| state.update(cx, |state, cx| state.locate_track(ids[1], Some(home), cx)));
    render(cx, window);
    wait_for_element(cx, window, format!("track-row-{}", ids[1]));
    cx.update_window(window, |_, window, cx| {
        let workbench = state.read(cx);
        assert_eq!(workbench.active_track_id(), Some(ids[1]));
        assert_eq!(workbench.selected_track_ids(), &[ids[1]]);
        assert!(window.find(format!("track-row-{}", ids[1])).visible());
        assert_eq!(state.read(cx).pending_locate_revision(), prior + 1);
    })
    .unwrap();
    cx.update(|cx| state.update(cx, |state, cx| state.select_worklist(other, cx)));
    cx.run_until_parked();
    assert!(!drain_shell(&mut commands).iter().any(|command| {
        matches!(
            command,
            crate::shell_bridge::ShellCommand::LocateTrack(_, _)
        )
    }));
    cx.update(|cx| {
        assert_eq!(state.read(cx).active_worklist_id(), Some(other));
        assert_eq!(state.read(cx).pending_locate_revision(), prior + 1);
        state
            .read(cx)
            .app()
            .locate_track(&rv_core::LocateTrackParams {
                track_id: ids[2],
                worklist_id: Some(home),
            })
            .unwrap();
    });
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).pending_locate_revision() == prior + 2)
    });
    render(cx, window);
    wait_for_element(cx, window, format!("track-row-{}", ids[2]));
    cx.update_window(window, |_, window, cx| {
        assert_eq!(state.read(cx).active_worklist_id(), Some(home));
        assert_eq!(state.read(cx).active_track_id(), Some(ids[2]));
        let row = window.find(format!("track-row-{}", ids[2]));
        assert!(row.visible());
        assert!(crate::test_support::has_fill(
            window,
            format!("track-row-{}", ids[2]),
            state.read(cx).mono_theme().bg_sel,
        ));
        assert!(!drain_shell(&mut commands).iter().any(|command| {
            matches!(
                command,
                crate::shell_bridge::ShellCommand::LocateTrack(_, _)
            )
        }));
    })
    .unwrap();
}

#[gpui_kit::test]
fn locate_clears_restrictive_view_and_preserves_pending_id_until_clear(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    let target = ids[2];
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_view(LibraryView::Missing, cx);
            assert!(state.query().text.is_none());
            assert!(state.query().filters.is_none());
            assert!(state.tracks_page().rows.is_empty());

            state.locate_track(target, None, cx);

            assert_eq!(state.query().view, None);
            assert!(state.tracks_page().rows.iter().any(|row| row.id == target));
            assert_eq!(state.active_track_id(), Some(target));
            assert_eq!(state.selected_track_ids(), &[target]);
            let revision = state.pending_locate_revision();
            assert_eq!(state.peek_pending_locate_track_id(), Some(target));
            assert_eq!(state.peek_pending_locate_track_id(), Some(target));
            state.clear_pending_locate_track_id();
            assert_eq!(state.peek_pending_locate_track_id(), None);
            assert_eq!(state.take_pending_locate_track_id(), None);
            assert_eq!(state.pending_locate_revision(), revision);

            let mut query = state.query().clone();
            query.limit = Some(1);
            query.offset = Some(1);
            state.set_query(query.clone(), cx);
            assert_eq!(state.tracks_page().rows[0].id, ids[1]);
            state.locate_track(ids[0], None, cx);
            assert_eq!(state.query().offset, Some(0));
            assert_eq!(
                state.search_text(),
                None,
                "locate should return to the first unfiltered page"
            );
            assert_eq!(state.tracks_page().rows[0].id, ids[0]);
            assert_eq!(state.take_pending_locate_track_id(), Some(ids[0]));

            state.set_query(query, cx);
            assert_ne!(state.tracks_page().rows[0].id, target);
            state.locate_track(target, None, cx);
            assert_eq!(state.search_text(), Some("Charlie"));
            assert_eq!(state.query().offset, Some(0));
            assert_eq!(state.command_center_query(), "Charlie");
            assert_eq!(state.take_pending_locate_track_id(), Some(target));
            assert_eq!(state.peek_pending_locate_track_id(), None);
        });
    });
}

#[gpui_kit::test]
fn desktop_locate_survives_library_reload_and_switches_to_an_uncached_worklist(
    cx: &mut TestAppContext,
) {
    let state = boot_state(cx, true, |_| {});
    let target = seed_tracks(&state, cx)[2];
    let (home, other) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let other = state
                .app()
                .create_worklist(&rv_core::CreateWorklistParams {
                    name: "Uncached".into(),
                    insert_at: None,
                    watched_root_path: None,
                    column_preset_id: None,
                })
                .unwrap()
                .id;
            state
                .app()
                .repo()
                .move_tracks_between_worklists(home, other, &[target])
                .unwrap();
            assert!(!state.worklists().iter().any(|list| list.id == other));
            state.enable_async_track_reloads_for_test();
            state.select_worklist(other, cx);
            assert_eq!(state.active_worklist_id(), Some(other));
            state.select_worklist(home, cx);
            state.set_view(LibraryView::Missing, cx);
            (home, other)
        })
    });
    cx.run_until_parked();
    let (gate, mut completion) = CompletionGate::new();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.gate_track_reload_for_test(gate);
            state.locate_track(target, None, cx);
            assert!(state.tracks_loading());
            assert_eq!(state.active_worklist_id(), Some(home));
            assert!(state.selected_track_ids().is_empty());
            assert!(
                state
                    .workspace()
                    .tabs
                    .values()
                    .all(|tab| tab.plugin != PROPERTIES_PLUGIN)
            );
        })
    });
    completion.assert_ready(cx);
    let (refresh_gate, mut refresh) = CompletionGate::new();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.gate_track_reload_for_test(refresh_gate);
            state.apply_backend_event_for_test(
                BackendEvent::LibraryChanged(rv_core::LibraryChangedPayload {
                    reason: rv_core::LibraryChangeReason::Edit,
                    track_ids: vec![target],
                }),
                cx,
            );
        });
    });
    refresh.assert_ready(cx);
    completion.release(cx);
    cx.update(|cx| {
        let state = state.read(cx);
        assert!(state.tracks_loading());
        assert_eq!(state.active_worklist_id(), Some(home));
        assert_eq!(state.pending_locate_revision(), 0);
    });
    refresh.release(cx);
    cx.update(|cx| {
        let state = state.read(cx);
        assert_eq!(state.active_worklist_id(), Some(other));
        assert_eq!(state.query().view, None);
        assert_eq!(state.selected_track_ids(), &[target]);
        assert_eq!(state.pending_locate_revision(), 1);
        assert!(
            state
                .workspace()
                .tabs
                .values()
                .all(|tab| tab.plugin != PROPERTIES_PLUGIN)
        );
        assert_eq!(
            state
                .app()
                .get_settings()
                .unwrap()
                .workspace
                .active_worklist_id,
            Some(other)
        );
    });
}

#[gpui_kit::test]
fn async_track_reload_notifies_and_discards_superseded_results(cx: &mut TestAppContext) {
    let state = boot_state(cx, true, |_| {});
    let (app, home, other) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let other = state
                .create_worklist_now(Some("Empty".into()), None, cx)
                .unwrap()
                .id;
            state.select_worklist(home, cx);
            (state.app().clone(), home, other)
        })
    });
    let track = sample_track(1, "Alpha");
    let report = app
        .repo()
        .upsert_tracks(std::slice::from_ref(&track))
        .unwrap();
    let target = report.track_ids_by_key[&track.track_key];
    app.repo().add_tracks_to_worklist(home, &[target]).unwrap();

    let loading = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        let loading = loading.clone();
        cx.observe(&state, move |state, cx| {
            loading.borrow_mut().push(state.read(cx).tracks_loading());
        })
    });

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.enable_async_track_reloads_for_test();
            state.reload_library(cx);
            assert!(state.tracks_loading());
            assert_eq!(state.tracks_page().total, 0);
        });
    });
    wait_until(cx, |cx| cx.update(|cx| !state.read(cx).tracks_loading()));
    assert_eq!(loading.borrow().first(), Some(&true));
    assert_eq!(loading.borrow().last(), Some(&false));
    cx.update(|cx| {
        let state = state.read(cx);
        assert_eq!(state.tracks_page().total, 1);
        assert_eq!(state.tracks_page().rows[0].id, target);
        assert_eq!(state.view_counts().all, 1);
        assert_eq!(state.overview().total_tracks, 1);
        assert!(state.tracks_error().is_none());
    });

    let (older_gate, mut older) = CompletionGate::new();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_view(LibraryView::All, cx);
            state.set_format_filter(Some("flac".into()), cx);
            state.set_sort(SortField::Title, SortDir::Asc, cx);
            state.gate_track_reload_for_test(older_gate);
            state.set_search_text("Alpha", cx);
        });
    });
    older.assert_ready(cx);
    let (newer_gate, mut newer) = CompletionGate::new();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.gate_track_reload_for_test(newer_gate);
            state.select_worklist(other, cx);
            assert!(state.tracks_loading());
            assert_eq!(state.query().worklist_id, Some(other));
            assert_eq!(state.tracks_page().total, 0);
        });
    });
    newer.assert_ready(cx);
    newer.release(cx);
    let assert_empty_worklist = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let snapshot = state.read(cx);
            assert!(!snapshot.tracks_loading());
            assert_eq!(snapshot.query().worklist_id, Some(other));
            assert_eq!(snapshot.tracks_page().total, 0);
            assert_eq!(snapshot.view_counts().all, 0);
            assert_eq!(snapshot.overview().total_tracks, 0);
            assert!(snapshot.playback_snapshot().player_state.queue.is_empty());
        })
    };
    assert_empty_worklist(cx);
    older.release(cx);
    assert_empty_worklist(cx);

    let set_fts_name = |from, to| {
        app.db()
            .with_conn(|conn| {
                conn.execute_batch(&format!("ALTER TABLE {from} RENAME TO {to}"))?;
                Ok(())
            })
            .unwrap();
    };
    set_fts_name("tracks_fts", "unavailable_tracks_fts");
    cx.update(|cx| state.update(cx, |state, cx| state.select_worklist(home, cx)));
    wait_until(cx, |cx| cx.update(|cx| !state.read(cx).tracks_loading()));
    assert!(cx.update(|cx| state.read(cx).tracks_error().is_some()));
    set_fts_name("unavailable_tracks_fts", "tracks_fts");
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.reload_tracks(cx);
            assert!(state.tracks_loading());
        });
    });
    wait_until(cx, |cx| cx.update(|cx| !state.read(cx).tracks_loading()));
    cx.update(|cx| {
        assert!(state.read(cx).tracks_error().is_none());
        assert_eq!(state.read(cx).tracks_page().rows[0].id, target);
    });

    cx.update(|cx| state.update(cx, |state, cx| play_track(state, target, cx)));
    let queue = settled_player(cx, &state).queue;
    assert_eq!(
        queue.iter().map(|item| item.id).collect::<Vec<_>>(),
        [target]
    );
    assert_eq!(app.playback().snapshot().player_state.queue, queue);
    let (failed_gate, mut failed) = CompletionGate::new();
    set_fts_name("tracks_fts", "unavailable_tracks_fts");
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.gate_track_reload_for_test(failed_gate);
            state.set_search_text("Missing", cx);
            assert!(state.tracks_loading());
            assert_eq!(state.tracks_page().rows[0].id, target);
            assert_eq!(state.playback_snapshot().player_state.queue, queue);
        });
    });
    failed.assert_ready(cx);
    assert_eq!(app.playback().snapshot().player_state.queue, queue);
    failed.release(cx);
    cx.update(|cx| {
        let state = state.read(cx);
        assert!(!state.tracks_loading());
        assert!(state.tracks_error().is_some());
        assert_eq!(state.tracks_page().rows[0].id, target);
        assert_eq!(state.playback_snapshot().player_state.queue, queue);
    });
    assert_eq!(app.playback().snapshot().player_state.queue, queue);
    set_fts_name("unavailable_tracks_fts", "tracks_fts");
}

#[gpui_kit::test]
fn cmd_q_invokes_request_quit_once(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let global_calls = std::rc::Rc::new(std::cell::Cell::new(0));
    cx.update(|cx| {
        let calls = global_calls.clone();
        cx.on_action(move |_: &actions::QuitApp, cx| {
            calls.set(calls.get() + 1);
            cx.propagate();
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| window.press("cmd-q", cx))
        .unwrap();
    assert!(
        cx.update(|cx| state.read(cx).quit_confirmed()),
        "root requested quit"
    );
    assert_eq!(
        global_calls.get(),
        0,
        "root must stop the global handler requesting quit again"
    );
}

#[gpui_kit::test]
fn cmd_left_right_inside_text_input_does_not_skip_track(cx: &mut TestAppContext) {
    use gpui_kit::base::input::{Input, InputState, Textarea, TextareaState};
    use gpui_kit::prelude::*;
    use gpui_kit::test::TestSupportExt;
    let Boot { .. } = boot(cx);
    let skips = std::rc::Rc::new(std::cell::Cell::new(0));
    let calls = skips.clone();
    let (window, probe) = rv_ui_kit::test_support::open_test_window(cx, None, |window, cx| {
        cx.new(|cx| ArrowInputProbe {
            input: cx.new(|cx| InputState::new(window, cx)),
            textarea: cx.new(|cx| TextareaState::new(window, cx)),
            skips: calls,
            focus: cx.focus_handle(),
        })
    });
    cx.update_window(window, |_, window, cx| {
        let (input, textarea, focus) = {
            let probe = probe.read(cx);
            (
                probe.input.clone(),
                probe.textarea.clone(),
                probe.focus.clone(),
            )
        };
        for multiline in [false, true] {
            if multiline {
                textarea.update(cx, |input, cx| {
                    input.set_value("Alpha beta", window, cx);
                    input.focus(window, cx);
                });
            } else {
                input.update(cx, |input, cx| {
                    input.set_value("Alpha beta", window, cx);
                    input.focus(window, cx);
                });
            }
            window.render_frame(cx);
            for chord in ["cmd-left", "cmd-right", "ctrl-left", "ctrl-right"] {
                window.press(chord, cx);
                assert_eq!(
                    skips.get(),
                    0,
                    "{chord} while multiline={multiline} must stay in the editor"
                );
            }
            window.press(
                if cfg!(target_os = "macos") {
                    "cmd-left"
                } else {
                    "home"
                },
                cx,
            );
            window.input("[", cx);
            let value = if multiline {
                textarea.read(cx).value()
            } else {
                input.read(cx).value()
            };
            assert_eq!(
                value.as_ref(),
                "[Alpha beta",
                "cursor still moves to the beginning"
            );
        }
        focus.focus(window, cx);
        window.render_frame(cx);
        if cfg!(target_os = "macos") {
            window.press("cmd-left", cx);
            window.press("cmd-right", cx);
        } else {
            window.press("ctrl-left", cx);
            window.press("ctrl-right", cx);
        }
        assert_eq!(skips.get(), 2, "playback arrows still work outside inputs");
    })
    .unwrap();

    struct ArrowInputProbe {
        input: Entity<InputState>,
        textarea: Entity<TextareaState>,
        skips: std::rc::Rc<std::cell::Cell<usize>>,
        focus: gpui_kit::FocusHandle,
    }
    impl gpui_kit::Render for ArrowInputProbe {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            _: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            let prev = self.skips.clone();
            let next = self.skips.clone();
            gpui_kit::div()
                .id("arrow-input-probe")
                .test_support()
                .track_focus(&self.focus)
                .role(gpui_kit::Role::Group)
                .size_full()
                .key_context("Workbench")
                .on_action(move |_: &actions::PlaybackPrev, _, cx| {
                    prev.set(prev.get() + 1);
                    cx.stop_propagation();
                })
                .on_action(move |_: &actions::PlaybackNext, _, cx| {
                    next.set(next.get() + 1);
                    cx.stop_propagation();
                })
                .child(Input::new(&self.input))
                .child(Textarea::new(&self.textarea))
        }
    }
}

#[gpui_kit::test]
fn menu_accelerators_resolve_to_real_bindings(cx: &mut TestAppContext) {
    use gpui_kit::MenuItem;
    use rv_i18n::{MenuRole, MenuTemplateEntry, build_application_menu_template};
    fn collect<'a>(items: &'a [MenuItem], actions: &mut Vec<&'a dyn Action>) {
        for item in items {
            match item {
                MenuItem::Action { action, .. } => actions.push(action.as_ref()),
                MenuItem::Submenu(menu) => collect(&menu.items, actions),
                _ => {}
            }
        }
    }
    fn verify(
        entries: &[MenuTemplateEntry],
        actions: &[&dyn Action],
        platform: SupportedPlatform,
        cx: &gpui_kit::App,
    ) {
        for entry in entries {
            match entry {
                MenuTemplateEntry::Submenu { items, .. } => verify(items, actions, platform, cx),
                MenuTemplateEntry::Action {
                    action,
                    accelerator: Some(accelerator),
                    ..
                } => {
                    let item = *actions
                        .iter()
                        .find(|item| actions::menu_action_of(**item) == Some(*action))
                        .unwrap();
                    let chord = accelerator
                        .replace(
                            "CmdOrCtrl",
                            if platform == SupportedPlatform::Darwin {
                                "cmd"
                            } else {
                                "ctrl"
                            },
                        )
                        .replace('+', "-")
                        .to_lowercase();
                    let stroke =
                        gpui_kit::Keystroke::parse_with_os(&chord, cx.platform_info().os).unwrap();
                    assert!(
                        cx.key_bindings()
                            .borrow()
                            .bindings_for_action(item)
                            .any(
                                |binding| binding.match_keystrokes(std::slice::from_ref(&stroke))
                                    == Some(false)
                            ),
                        "{action:?} advertises unbound {chord}"
                    );
                }
                MenuTemplateEntry::Role {
                    role: MenuRole::ToggleDevTools,
                    ..
                } => {
                    let item = actions
                        .iter()
                        .find(|item| item.partial_eq(&actions::ToggleDevTools))
                        .expect("DevTools menu must use the bound shell action");
                    assert!(binding_matches(
                        cx,
                        if platform == SupportedPlatform::Darwin {
                            "cmd-alt-i"
                        } else {
                            "ctrl-shift-i"
                        },
                        *item
                    ));
                }
                _ => {}
            }
        }
    }
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    cx.update(|cx| {
        for platform in [
            SupportedPlatform::Darwin,
            SupportedPlatform::Linux,
            SupportedPlatform::Win32,
        ] {
            cx.clear_key_bindings();
            rv_components::init(cx);
            actions::bind_global_keys_for_platform(platform, cx);
            let menu_state = ApplicationMenuState {
                platform,
                is_dev: true,
                ..state.read(cx).menu_state()
            };
            let menus = build_gpui_menus(menu_state, cx);
            let mut actions = Vec::new();
            for menu in &menus {
                collect(&menu.items, &mut actions);
            }
            verify(
                &build_application_menu_template(menu_state),
                &actions,
                platform,
                cx,
            );
        }
        cx.clear_key_bindings();
        gpui_kit::base::init(cx);
        rv_components::init(cx);
        actions::bind_global_keys(cx);
    });
}

#[gpui_kit::test]
fn menu_playback_items_have_no_native_key_equivalents(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    cx.update(|cx| {
        let menus = build_gpui_menus(state.read(cx).menu_state(), cx);
        for (wanted, dedicated) in [
            (MenuAction::PlaybackPrev, &actions::MenuPlaybackPrev as &dyn Action),
            (MenuAction::PlaybackNext, &actions::MenuPlaybackNext),
        ] {
            let gpui_kit::MenuItem::Action { action, .. } = actions::menu_item_for(wanted, "Track", false, true) else { panic!("missing playback menu item") };
            assert_eq!(actions::menu_action_of(action.as_ref()), Some(wanted));
            assert!(action.partial_eq(dedicated));
            assert!(cx.key_bindings().borrow().bindings_for_action(action.as_ref()).next().is_none(), "{wanted:?} must not install an NSMenu key equivalent");
            assert!(menus.iter().flat_map(|menu| &menu.items).any(|item| matches!(item, gpui_kit::MenuItem::Action { action: built, .. } if built.partial_eq(action.as_ref()))));
        }
        assert_eq!(actions::menu_action_of(&actions::PlaybackPrev), Some(MenuAction::PlaybackPrev));
        assert_eq!(actions::menu_action_of(&actions::PlaybackNext), Some(MenuAction::PlaybackNext));
    });
}

#[gpui_kit::test]
fn global_keybindings_cover_devtools_and_menu_actions(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        if current_platform() == SupportedPlatform::Darwin {
            assert!(binding_matches(cx, "cmd-alt-i", &actions::ToggleDevTools));
            for (chord, action) in [
                ("cmd-q", &actions::QuitApp as &dyn Action),
                ("cmd-w", &actions::CloseWindow),
                ("cmd-shift-z", &actions::EditUndo),
                ("cmd-k", &actions::LibraryFocusSearch),
                ("cmd-d", &actions::AudioDspWindow),
                ("alt-cmd-d", &actions::AudioToggleDsp),
            ] {
                assert!(binding_matches(cx, chord, action), "missing {chord}");
            }
        } else {
            assert!(binding_matches(
                cx,
                "ctrl-shift-i",
                &actions::ToggleDevTools
            ));
            for (chord, action) in [
                ("ctrl-q", &actions::QuitApp as &dyn Action),
                ("ctrl-w", &actions::CloseWindow),
                ("ctrl-shift-z", &actions::EditUndo),
                ("ctrl-k", &actions::LibraryFocusSearch),
                ("ctrl-d", &actions::AudioDspWindow),
                ("ctrl-alt-d", &actions::AudioToggleDsp),
            ] {
                assert!(binding_matches(cx, chord, action), "missing {chord}");
            }
        }
        state.update(cx, |state, cx| {
            state.open_command_center(crate::state::CommandCenterMode::Command, cx)
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(
            texts.iter().any(|text| {
                text.path().iter().any(|id| {
                    format!("{id:?}").contains("kbd::") || format!("{id:?}").contains("Kbd")
                })
            }),
            "shortcut badges use Kbd"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn global_shortcuts_match_titlebar(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    cx.update(|cx| {
        for chord in ["cmd-shift-l", "ctrl-shift-l"] {
            assert!(
                !binding_matches(cx, chord, &actions::ViewToggleEditLayout),
                "Edit Layout is menu-only and must not bind {chord}"
            );
        }
        if current_platform() == SupportedPlatform::Darwin {
            assert!(binding_matches(cx, "cmd-k", &actions::LibraryFocusSearch));
            assert!(binding_matches(
                cx,
                "cmd-shift-p",
                &actions::DialogCommandPalette
            ));
            assert!(binding_matches(cx, "cmd-h", &actions::HideApp));
            assert!(binding_matches(cx, "cmd-alt-h", &actions::HideOthers));
            assert!(binding_matches(cx, "cmd-m", &actions::MinimizeWindow));
            assert!(binding_matches(
                cx,
                "ctrl-cmd-f",
                &actions::ToggleFullscreen
            ));
            assert!(!binding_matches(cx, "ctrl-k", &actions::LibraryFocusSearch));
        } else {
            assert!(binding_matches(cx, "ctrl-k", &actions::LibraryFocusSearch));
            assert!(binding_matches(
                cx,
                "ctrl-shift-p",
                &actions::DialogCommandPalette
            ));
            assert!(binding_matches(cx, "f11", &actions::ToggleFullscreen));
        }
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.apply_menu_action(MenuAction::ViewToggleEditLayout, cx);
            assert!(state.is_editing_layout(), "View menu enters Edit Mode");
            state.apply_menu_action(MenuAction::ViewToggleEditLayout, cx);
            assert!(!state.is_editing_layout(), "View menu leaves Edit Mode");
        });
    });
}

#[gpui_kit::test]
fn pass2_theme_slots_and_scrollbar(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_theme(ThemePreference::Dark, cx));
        let mono = state.read(cx).mono_theme();
        let shell = cx.shell_theme();
        assert!(rv_ui_kit::theme::hsla_near(shell.fg_3, mono.fg_3));
        assert!(rv_ui_kit::theme::hsla_near(
            shell.input_border,
            mono.input_border
        ));
        assert!(rv_ui_kit::theme::hsla_near(shell.bg_chrome, mono.bg_chrome));
        assert!(rv_ui_kit::theme::hsla_near(
            shell.accent_soft,
            mono.accent_soft
        ));
        assert_eq!(shell.font_size, px(UiFontSize::Default.rem_size_px()));
        assert!(!rv_ui_kit::theme::mono_font_family(cx).is_empty());
    });
}

#[gpui_kit::test]
fn pass2_command_center_query_focus_and_results(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_search_text("Alpha", cx);
            state.open_command_center(crate::state::CommandCenterMode::Command, cx);
        });
    });
    assert_eq!(
        cx.update(|cx| state.read(cx).command_center_query().to_owned()),
        ">"
    );
    assert!(cx.update(|cx| state.read(cx).search_text().is_none()));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_command_center(crate::state::CommandCenterMode::Search, cx);
        });
    });
    assert_eq!(
        cx.update(|cx| state.read(cx).command_center_query().to_owned()),
        "Alpha"
    );
    wait_for_element(cx, window, format!("command-track-{}", ids[0]));
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-center-input").is_some());
        assert!(
            window
                .try_find(gpui_kit::SharedString::from(format!(
                    "command-track-{}",
                    ids[0]
                )))
                .is_some()
        );
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.close_command_center(cx);
            state.set_editing_layout(true, cx);
            state.apply_layout_preset(LayoutPresetId::Blank, cx);
            seed_canvas_block(state, CHAT_PLUGIN, cx);
            state.set_editing_layout(false, cx);
        });
    });
    let (before, windows_before) = cx.update(|cx| {
        let s = state.read(cx);
        (s.workspace().tabs.len(), s.tool_windows().len())
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-center-input").is_none());
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_command_center(crate::state::CommandCenterMode::Command, cx);
            state.set_command_center_query(">trans".into(), cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("command-item-0", cx);
    })
    .unwrap();
    let (after, windows_after, tab) = cx.update(|cx| {
        let state = state.read(cx);
        let tab = state
            .tool_windows()
            .values()
            .find(|tw| tw.entry_id == "transcode.queue")
            .expect("opened transcode tool window")
            .tab
            .id
            .clone();
        (
            state.workspace().tabs.len(),
            state.tool_windows().len(),
            tab,
        )
    });
    assert_eq!(after, before);
    assert_eq!(windows_after, windows_before + 1);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_command_center(crate::state::CommandCenterMode::Search, cx);
            state.set_command_center_query(String::new(), cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find(gpui_kit::SharedString::from(format!(
                    "command-track-{}",
                    ids[0]
                )))
                .is_none()
        );
        let item = window.find(gpui_kit::SharedString::from(format!("command-tab-{tab}")));
        assert_eq!(item.role(), Some(gpui_kit::Role::ListBoxOption));
        assert!(!item.label().unwrap().is_empty());
    })
    .unwrap();
}

fn rgba_png(width: u32) -> Vec<u8> {
    let image: image::ImageBuffer<image::Rgba<u8>, Vec<u8>> =
        image::ImageBuffer::from_pixel(width, 2, image::Rgba([12, 34, 56, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn cache_cover(app: &AppService, id: i64, audio: &std::path::Path, png: &[u8], version: &str) {
    let meta = std::fs::metadata(audio).unwrap();
    let mtime = meta
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let entry = app
        .data_dir()
        .join(format!("cache/covers/cover-{id}-{}-{mtime}", meta.len()));
    std::fs::create_dir_all(&entry).unwrap();
    std::fs::write(entry.join("original"), png).unwrap();
    let meta = serde_json::json!({
        "version": version,
        "mime": "image/png",
        "sizeBytes": png.len(),
    });
    std::fs::write(entry.join("meta.json"), serde_json::to_vec(&meta).unwrap()).unwrap();
}

#[cfg(any(feature = "devtools", debug_assertions))]
#[gpui_kit::test]
fn inspector_uses_one_shortcut_and_one_renderer(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot_with(
        cx,
        BootOptions {
            start_bridges: true,
            size: size(px(1120.), px(860.)),
        },
    );
    let shortcut = if cfg!(target_os = "macos") {
        "cmd-alt-i"
    } else {
        "ctrl-shift-i"
    };
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let stroke = gpui_kit::Keystroke::parse(shortcut).unwrap();
        let (bindings, _) = cx.key_bindings().borrow().bindings_for_input(
            &[stroke],
            &[gpui_kit::KeyContext::parse("Workbench").unwrap()],
        );
        assert_eq!(bindings.len(), 1);
        let toggle = actions::ToggleDevTools;
        assert!(bindings[0].action().partial_eq(&toggle));
        let toggle = actions::ToggleDevTools;
        let menus = build_gpui_menus(state.read(cx).menu_state(), cx);
        assert!(menus.iter().flat_map(|menu| &menu.items).any(|item| {
            matches!(item, gpui_kit::MenuItem::Action { action, .. } if action.partial_eq(&toggle))
        }));
        state.update(cx, |state, cx| {
            let _ = seed_canvas_block(state, CHAT_PLUGIN, cx);
        });
    })
    .unwrap();
    let mut visual = gpui_kit::VisualTestContext::from_window(window, cx);
    let full_width = visual.update(|window, cx| {
        window.activate_window();
        window.render_frame(cx);
        let width = window.find("app-root").bounds().size.width;
        window.toggle_inspector(cx);
        window.render_frame(cx);
        assert!(window.find("app-root").bounds().size.width < width);
        width
    });
    visual.update(|window, cx| {
        window.render_frame(cx);
        let app = window.find("app-root").bounds();
        assert_eq!(
            state.read(cx).viewport().0,
            f64::from(app.size.width.as_f32())
        );
        assert!(window.find("canvas-stage").bounds().right() <= app.right());
        for id in [
            "player-play-pause",
            "player-stop",
            "player-next",
            "playback-mode-trigger",
            "player-mute",
            "player-volume",
        ] {
            let bounds = window.find(id).bounds();
            assert!(
                bounds.left() >= app.left() && bounds.right() <= app.right(),
                "{id}: {bounds:?} outside {app:?}"
            );
        }
    });
    #[cfg(all(feature = "devtools", not(feature = "gpui-fast"), debug_assertions))]
    {
        assert!(visual.debug_bounds("gpui-devtools-pick").is_some());
        assert!(visual.debug_bounds("gpui-devtools-tab-keyboard").is_some());
    }
    visual.update(|window, cx| window.press(shortcut, cx));
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("app-root").bounds().size.width, full_width);
    });
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(state.read(cx).viewport().0, f64::from(full_width.as_f32()));
    });
    #[cfg(all(feature = "devtools", not(feature = "gpui-fast"), debug_assertions))]
    assert!(visual.debug_bounds("gpui-devtools-pick").is_none());
}

#[gpui_kit::test]
fn viewer_restores_the_command_input_and_can_be_reopened(cx: &mut TestAppContext) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    cx.dispatch_action(main, actions::LibraryFocusSearch);
    let origin = cx
        .update_window(main, |_, window, cx| {
            window.activate_window();
            window.render_frame(cx);
            window.focused(cx).unwrap()
        })
        .unwrap();
    for (native, fail_open) in [(false, false), (true, true), (true, false)] {
        cx.update(|cx| {
            if fail_open {
                crate::app::fail_next_auxiliary_open_for_test(cx);
            }
            state.update(cx, |state, cx| {
                state.set_native_dialogs_enabled(native);
                state.open_image_viewer(DATA_GIF.into(), "Cover".into(), None, cx);
            })
        });
        cx.run_until_parked();
        let native_open = native && !fail_open;
        cx.update(|cx| {
            assert_eq!(state.read(cx).native_dialogs_enabled(), native);
            assert_eq!(state.read(cx).image_viewer().use_fallback, !native_open);
            assert_eq!(crate::app::image_viewer_window_tracked(cx), native_open);
            if !native_open {
                assert_eq!(cx.windows(), [main]);
            }
        });
        let viewer = if native_open {
            let viewer = cx
                .update(|cx| cx.windows().into_iter().find(|window| *window != main))
                .unwrap();
            cx.update_window(main, |_, window, cx| window.blur(cx))
                .unwrap();
            viewer
        } else {
            main
        };
        render(cx, viewer);
        cx.update_window(viewer, |_, window, cx| {
            window.press("=", cx);
            assert_eq!(element_texts(window, "image-viewer-zoom"), ["125%"]);
            window.press("0", cx);
            assert_eq!(element_texts(window, "image-viewer-zoom"), ["100%"]);
            if native_open {
                window.press("escape", cx);
            } else {
                window.click_at("image-viewer", gpui_kit::point(px(5.), px(5.)), cx);
            }
        })
        .unwrap();
        cx.run_until_parked();
        render(cx, main);
        cx.update_window(main, |_, window, cx| {
            assert_eq!(window.focused(cx), Some(origin.clone()));
        })
        .unwrap();
        assert!(!state.read_with(cx, |state, _| state.image_viewer().open));
    }
}

#[gpui_kit::test]
fn dialogs_footer_and_toasts_expose_live_semantics(cx: &mut TestAppContext) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let (volume, unexpected) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.acquire_keep_alive(
                "first-task-tab",
                KeepAliveKind::CriticalJob,
                DEFAULT_KEEP_ALIVE_TTL,
                cx,
            );
            state.acquire_keep_alive(
                "second-task-tab",
                KeepAliveKind::CriticalJob,
                DEFAULT_KEEP_ALIVE_TTL,
                cx,
            );
            state.push_toast("Queued".into(), ToastTone::Info, cx);
            state.open_import_dialog(crate::state::ImportDialogMode::Files, cx);
            (
                state.t("player.volume"),
                state.t("library.import.picker.invalid"),
            )
        })
    });
    render(cx, main);
    cx.update_window(main, |_, window, cx| {
        let slider: ElementSnapshot = window.find_by_label(&volume);
        assert_eq!(slider.role(), Some(gpui_kit::Role::Slider));
        assert_eq!(element_texts(window, "toast-1"), ["Queued"]);
        let submit = if cfg!(target_os = "macos") {
            "cmd-enter"
        } else {
            "ctrl-enter"
        };
        window.press(submit, cx);
        assert_eq!(
            window.find_by_label(&unexpected).role(),
            Some(gpui_kit::Role::Alert)
        );
        window.press("escape", cx);
        assert!(window.try_find("import-dialog-card").is_none());
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert!(!state.request_quit(cx));
            state.handle_confirm_quit_from_shell("old-request", true, cx);
            assert!(!state.quit_confirmed());
        })
    });
    render(cx, main);
    cx.update_window(main, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("quit-keep").focused(), Some(true));
        window.press("escape", cx);
        assert!(window.try_find("quit-guard-card").is_none());
        window.click("toast-dismiss-1", cx);
        assert!(window.try_find("toast-1").is_none());
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.push_toast("Done".into(), ToastTone::Ok, cx)
        })
    });
    cx.run_until_parked();
    // Enter transition, the 4 s dwell, and the exit transition, with one pump tick of
    // scheduling slack on either side.
    cx.executor().advance_clock(
        Duration::from_secs(4) + rv_ui_kit::motion::dur_base() + rv_ui_kit::motion::dur_snap() * 3,
    );
    cx.run_until_parked();
    assert!(state.read_with(cx, |state, _| state.toasts().is_empty()));
}

#[gpui_kit::test]
fn library_column_resize_60_steps_keeps_parent_renders_at_zero(cx: &mut TestAppContext) {
    use gpui_kit::{
        MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point,
    };

    let Boot {
        window,
        view,
        state,
    } = boot(cx);
    seed_tracks(&state, cx);
    for auto_size in [true, false] {
        cx.update(|cx| {
            state.update(cx, |state, cx| state.set_auto_size_columns(auto_size, cx));
        });
        let (handle, width_before, root_before, stage_before, titlebar_before) = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let handle = window.find("col-resize-title").bounds().center();
                let width = window.find("col-header-title").bounds().size.width;
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        position: handle,
                        button: MouseButton::Left,
                        click_count: 1,
                        ..Default::default()
                    }),
                    cx,
                );
                window.draw(cx).clear(cx);
                let root = view.read(cx);
                (
                    handle,
                    width,
                    root.render_count_for_test,
                    root.stage_render_count_for_test(cx),
                    root.titlebar_for_test().read(cx).render_count_for_test,
                )
            })
            .unwrap();
        for step in 1..=60 {
            cx.update_window(window, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: point(handle.x + px(step as f32), handle.y),
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    }),
                    cx,
                );
                window.draw(cx).clear(cx);
            })
            .unwrap();
        }
        cx.update_window(window, |_, window, cx| {
            assert!(window.find("col-header-title").bounds().size.width > width_before);
            // `gpui-fast 0.1.23` (`splice.rs` `read_an_offset`) walks ancestors of scroll-offset
            // subtrees at most once per step while retaining sibling views (`0` TopTitlebar renders).
            assert_eq!(
                view.read(cx)
                    .titlebar_for_test()
                    .read(cx)
                    .render_count_for_test,
                titlebar_before
            );
            assert!(view.read(cx).render_count_for_test <= root_before + 60);
            assert!(view.read(cx).stage_render_count_for_test(cx) <= stage_before + 60);
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    position: point(handle.x + px(60.), handle.y),
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn pass12_worklist_rename_input_has_a_localized_label(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    render(cx, window);
    wait_for_element(cx, window, "library-track-table".into());
    let id = cx.update(|cx| {
        let id = state.read(cx).active_worklist_id().unwrap();
        state.update(cx, |state, cx| state.request_worklist_rename(id, cx));
        id
    });
    wait_for_element(cx, window, format!("worklist-rename-{id}"));
    cx.update_window(window, |_, window, cx| {
        for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
            state.update(cx, |state, cx| state.set_locale(locale, cx));
            window.render_frame(cx);
            assert_eq!(
                window.find(format!("worklist-rename-{id}")).label(),
                Some(rv_i18n::t(locale, "shell.worklists.renameLabel"))
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn quit_guard_restores_replaced_drafts_and_rejects_settled_requests(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_tracks(vec![ids[0], ids[1]], cx);
            let batch = seed_properties_tab(state, ids[..2].to_vec(), cx);
            let single = seed_properties_tab(state, vec![ids[0]], cx);
            let legacy = seed_properties_tab(state, vec![ids[1]], cx);
            let mut batch_state = state.find_tab_record(&batch).unwrap().state;
            batch_state["draft"] = serde_json::json!({
                "trackId": ids[0], "fields": { "TITLE": "Single-file draft on a batch tab" }
            });
            state.update_tab_state(&batch, batch_state, cx);
            let mut single_state = state.find_tab_record(&single).unwrap().state;
            single_state["draft"] = serde_json::json!({
                "trackId": ids[0], "fields": { "TITLE": "Unsaved title" }
            });
            state.update_tab_state(&single, single_state, cx);
            let mut legacy_state = state.find_tab_record(&legacy).unwrap().state;
            legacy_state["draft"] = serde_json::json!({"TITLE": "Unbound draft"});
            state.update_tab_state(&legacy, legacy_state, cx);

            assert!(state.tab_dirty(&single, cx));
            assert!(!state.tab_dirty(&batch, cx));
            assert!(!state.tab_dirty(&legacy, cx));
            let legacy =
                PropertiesTabState::from_record(&state.find_tab_record(&legacy).unwrap()).unwrap();
            assert_eq!(legacy.track_ids, [ids[1]]);
            assert!(legacy.draft.is_none());
            assert!(state.app().quit_guard().is_active());
            assert!(!state.request_quit(cx));
            let id = state.quit_guard_state(cx).request_id.unwrap();
            assert!(state.confirm_quit(&id, false, cx));
            state.apply_backend_event_for_test(
                BackendEvent::QuitRequested(rv_core::QuitRequestedPayload {
                    request_id: id.clone(),
                }),
                cx,
            );
            state.handle_quit_requested_from_shell(id.clone(), cx);
            assert_eq!(state.quit_guard_state(cx).request_id, None);
            assert!(!state.request_quit(cx));
            assert_ne!(
                state.quit_guard_state(cx).request_id.as_deref(),
                Some(id.as_str())
            );
        });
    });
}

#[gpui_kit::test]
fn import_scan_cannot_be_replaced_and_retry_restores_request(cx: &mut TestAppContext) {
    use crate::state::ImportDialogMode;
    let Boot { window, state, .. } = boot(cx);
    let (home, target) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let target = state
                .create_worklist_now(Some("Imported".into()), None, cx)
                .unwrap()
                .id;
            state.select_worklist(home, cx);
            (home, target)
        })
    });
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("fresh.wav");
    write_wav(&wav, 250);
    let path = wav.to_string_lossy().into_owned();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_import_dialog(ImportDialogMode::Files, cx);
            state.import_paths_to_worklist(vec![path.clone()], Some(target), true, true, cx);
            state.close_import_dialog(cx);
            state.open_import_dialog(ImportDialogMode::Cue, cx);
            assert_eq!(state.import_dialog().mode, ImportDialogMode::Files);
            assert!(state.import_dialog().scanning);
        })
    });
    wait_until(cx, |cx| {
        cx.update(|cx| {
            state
                .read(cx)
                .app()
                .query_tracks(&rv_core::LibraryQuery {
                    worklist_id: Some(target),
                    ..Default::default()
                })
                .unwrap()
                .total
                == 1
        })
    });
    wait_until(cx, |cx| cx.update(|cx| !state.read(cx).toasts().is_empty()));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert!(state.import_dialog().report.is_some());
            state.close_import_dialog(cx);
            state.open_import_dialog(ImportDialogMode::Cue, cx);
            state.set_import_paths_text("new draft".into(), cx);
        })
    });
    cx.update(|cx| {
        let dialog = state.read(cx).import_dialog();
        assert!(dialog.open);
        assert_eq!(dialog.mode, ImportDialogMode::Cue);
        assert_eq!(dialog.paths_text, "new draft");
        assert_eq!(dialog.target_worklist_id, Some(home));
        assert!(dialog.report.is_none() && dialog.error.is_none());
    });
    let missing = dir
        .path()
        .join("missing.wav")
        .to_string_lossy()
        .into_owned();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_import_dialog(ImportDialogMode::Files, cx);
            state.import_paths_to_worklist(vec![missing.clone()], Some(target), true, true, cx);
        })
    });
    wait_until(cx, |cx| {
        cx.update(|cx| {
            state
                .read(cx)
                .toasts()
                .iter()
                .any(|toast| toast.action.is_some())
        })
    });
    let id = cx.update(|cx| {
        state
            .read(cx)
            .toasts()
            .iter()
            .find(|toast| toast.action.is_some())
            .unwrap()
            .id
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(format!("toast-action-{id}"), cx);
        let dialog = state.read(cx).import_dialog();
        assert_eq!(dialog.paths_text, missing);
        assert_eq!(dialog.target_worklist_id, Some(target));
        assert!(dialog.full_rescan && dialog.open);
        assert_eq!(dialog.mode, ImportDialogMode::Files);
    })
    .unwrap();
}

#[gpui_kit::test]
fn modal_tabs_wrap_and_space_activates_the_focused_control(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    render(cx, window);
    wait_for_element(cx, window, format!("track-row-{}", ids[0]));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("library-track-table", cx);
        window.press("space", cx);
    })
    .unwrap();
    assert!(settled_player(cx, &state).track_id.is_some());
    cx.update(|cx| state.update(cx, |state, cx| state.stop_playback(cx)));
    assert_eq!(
        settled_player(cx, &state).status,
        rv_audio::PlayerStatus::Idle
    );
    cx.update_window(window, |_, window, cx| {
        window.press("shift-tab", cx);
        for _ in 0..40 {
            if window.find("command-center-trigger").focused() == Some(true) {
                break;
            }
            window.press("shift-tab", cx);
        }
        assert_eq!(window.find("command-center-trigger").focused(), Some(true));
        window.press("space", cx);
        assert!(state.read(cx).command_center_open());
        assert_eq!(
            state.read(cx).playback_snapshot().player_state.status,
            rv_audio::PlayerStatus::Idle
        );
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.click("library-track-table", cx);
        let outside = window.focused(cx).unwrap();
        state.update(cx, |state, cx| {
            state.open_import_dialog(crate::state::ImportDialogMode::Files, cx)
        });
        window.render_frame(cx);
        for _ in 0..15 {
            if window.find("import-close").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
            assert_ne!(window.focused(cx).as_ref(), Some(&outside));
        }
        assert_eq!(window.find("import-close").focused(), Some(true));
        let close = window.focused(cx).unwrap();
        window.press("shift-tab", cx);
        let last = window.focused(cx).unwrap();
        assert_ne!(last, outside);
        assert_ne!(last, close);
        window.press("tab", cx);
        assert_eq!(window.focused(cx).as_ref(), Some(&close));
        let mut reached_add = false;
        for _ in 0..15 {
            window.press("tab", cx);
            assert_ne!(window.focused(cx).as_ref(), Some(&outside));
            reached_add |= window.find("import-add").focused() == Some(true);
            if window.focused(cx).as_ref() == Some(&close) {
                break;
            }
        }
        assert!(reached_add);
        assert_eq!(window.find("import-close").focused(), Some(true));
        window.press("space", cx);
        assert!(!state.read(cx).import_dialog_open());
        assert_eq!(
            state.read(cx).playback_snapshot().player_state.status,
            rv_audio::PlayerStatus::Idle
        );
    })
    .unwrap();
    cx.run_until_parked();
    let (dirty_tab, lease) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            state.apply_layout_preset(LayoutPresetId::Blank, cx);
            let _ = seed_canvas_block(state, "library", cx);
            let tab = seed_canvas_block(state, "transcode.queue", cx);
            let lease = state.acquire_keep_alive(
                &tab,
                rv_plugin_api::KeepAliveKind::CriticalJob,
                Duration::from_secs(60),
                cx,
            );
            state.request_close_tab_anywhere(tab.clone(), cx);
            (tab, lease)
        })
    });
    render(cx, window);
    wait_for_element(cx, window, "dirty-tab-close-dialog".into());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("dirty-tab-close-dialog").role(),
            Some(gpui_kit::Role::AlertDialog)
        );
        let cancel = window.find("dirty-tab-close-cancel").bounds();
        let confirm = window.find("dirty-tab-close-confirm").bounds();
        assert_eq!(window.find("dirty-tab-close-cancel").focused(), Some(true));
        assert_eq!(cancel.top(), confirm.top());
        assert!(cancel.right() < confirm.left());
        window.press("tab", cx);
        assert_eq!(window.find("dirty-tab-close-confirm").focused(), Some(true));
        window.press("shift-tab", cx);
        assert_eq!(window.find("dirty-tab-close-cancel").focused(), Some(true));
        window.press("shift-tab", cx);
        assert_eq!(window.find("dirty-tab-close-confirm").focused(), Some(true));
        window.press("tab", cx);
        assert_eq!(window.find("dirty-tab-close-cancel").focused(), Some(true));
        window.press("space", cx);
        window.render_frame(cx);
        assert!(window.try_find("dirty-tab-close-dialog").is_none());
        assert!(state.read(cx).workspace().tabs.contains_key(&dirty_tab));
        assert_eq!(state.read(cx).tracks_page().total, 3);
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.release_keep_alive(lease, cx);
        });
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            set_test_tab_dirty(state, true, cx);
            assert!(!state.request_quit(cx));
        })
    });
    render(cx, window);
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("quit-keep").focused(), Some(true));
        let quit_focus = window.focused(cx).unwrap();
        let blocked_shortcuts = if cfg!(target_os = "macos") {
            ["cmd-o", "cmd-shift-o", "cmd-k", "cmd-shift-p", "cmd-,"]
        } else {
            ["ctrl-o", "ctrl-shift-o", "ctrl-k", "ctrl-shift-p", "ctrl-,"]
        };
        for shortcut in blocked_shortcuts {
            window.press(shortcut, cx);
            assert_eq!(window.focused(cx).as_ref(), Some(&quit_focus));
        }
        let snapshot = state.read(cx);
        assert!(!snapshot.import_dialog_open());
        assert!(!snapshot.command_center_open());
        assert!(!snapshot.settings_open());
        window.press("shift-tab", cx);
        assert_eq!(window.find("quit-guard-close").focused(), Some(true));
        window.press("shift-tab", cx);
        assert_eq!(window.find("quit-anyway").focused(), Some(true));
        window.press("tab", cx);
        window.press("space", cx);
        assert!(!state.read(cx).quit_confirmed());
        assert!(state.read(cx).quit_guard_state(cx).request_id.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn an_import_opened_before_the_quit_guard_waits_for_focus(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_import_dialog(crate::state::ImportDialogMode::Files, cx);
            state.set_import_paths_text("draft.flac".into(), cx);
            set_test_tab_dirty(state, true, cx);
            assert!(!state.request_quit(cx));
        });
    });
    render(cx, window);
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find("import-dialog-card").is_none());
        assert_eq!(window.find("quit-keep").focused(), Some(true));
        window.press(
            if cfg!(target_os = "macos") {
                "cmd-o"
            } else {
                "ctrl-o"
            },
            cx,
        );
        assert_eq!(
            state.read(cx).import_dialog_mode(),
            crate::state::ImportDialogMode::Files
        );
        assert_eq!(window.find("quit-keep").focused(), Some(true));
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        assert_eq!(window.find("import-choose").focused(), Some(true));
        assert!(window.find("import-path-row-0").visible());
        assert_eq!(state.read(cx).import_dialog().paths_text, "draft.flac");
    })
    .unwrap();
}

#[gpui_kit::test]
fn quit_from_tool_window_focuses_main_and_preserves_blocked_retry(cx: &mut TestAppContext) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let missing = dir
        .path()
        .join("missing.wav")
        .to_string_lossy()
        .into_owned();
    for count in 1..=2 {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.open_import_dialog(crate::state::ImportDialogMode::Files, cx);
                state.import_paths(vec![missing.clone()], false, cx);
            })
        });
        wait_until(cx, |cx| {
            cx.update(|cx| {
                state
                    .read(cx)
                    .toasts()
                    .iter()
                    .filter(|toast| toast.action.is_some())
                    .count()
                    == count
            })
        });
    }
    let (_tab_id, [toast_id, expiring]) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.close_import_dialog(cx);
            state.set_native_dialogs_enabled(true);
            let prop_tab = seed_properties_tab(state, vec![1], cx);
            state.acquire_keep_alive(
                &prop_tab,
                KeepAliveKind::CriticalJob,
                DEFAULT_KEEP_ALIVE_TTL,
                cx,
            );
            (
                prop_tab,
                state
                    .toasts()
                    .iter()
                    .filter(|toast| toast.action.is_some())
                    .map(|toast| toast.id)
                    .collect::<Vec<_>>()
                    .try_into()
                    .unwrap(),
            )
        })
    });
    cx.run_until_parked();
    let tool_window = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .find(|window| *window != main)
            .unwrap()
    });
    let retry = format!("toast-action-{toast_id}");
    cx.update_window(tool_window, |_, window, cx| {
        window.activate_window();
        window.render_frame(cx);
    })
    .unwrap();
    cx.update_window(main, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(retry.clone()).visible());
        assert_eq!(
            window.find(format!("toast-{toast_id}")).role(),
            Some(gpui_kit::Role::Status)
        );
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| cx.active_window()), Some(tool_window));
    cx.dispatch_action(tool_window, actions::QuitApp);
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| cx.active_window()), Some(main));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert!(state.quit_guard_state(cx).request_id.is_some());
            state.push_toast("Expires normally".into(), ToastTone::Info, cx);
        });
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(5));
    cx.run_until_parked();
    cx.update(|cx| {
        let state = state.read(cx);
        assert!(state.quit_guard_state(cx).request_id.is_some());
        assert!(state.toasts().iter().any(|toast| toast.id == toast_id));
        assert!(state.toasts().iter().any(|toast| toast.id == expiring));
        assert!(
            state
                .toasts()
                .iter()
                .all(|toast| toast.message != "Expires normally")
        );
    });
    cx.update_window(main, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("quit-guard-card").visible());
        assert_eq!(window.find("quit-keep").focused(), Some(true));
        assert_eq!(window.find(retry.clone()).disabled(), Some(true));
        window.click(retry.clone(), cx);
        assert!(state.read(cx).quit_guard_state(cx).request_id.is_some());
        assert!(window.find(retry.clone()).visible());
        assert!(!state.read(cx).import_dialog_open());
        window.click("quit-keep", cx);
        assert!(window.find(retry.clone()).visible());
        assert_eq!(
            window.find(format!("toast-action-{expiring}")).disabled(),
            None
        );
        // Hovering the Sonner stack expands it so older toasts underneath are clickable.
        window.hover("toast-overlay", cx);
        window.render_frame(cx);
        window.click(retry.clone(), cx);
        assert!(window.try_find(retry).is_none());
        let import = state.read(cx).import_dialog();
        assert!(import.open);
        assert_eq!(import.paths_text, missing);
    })
    .unwrap();
    for (advance, visible) in [
        (Duration::from_secs(2), true),
        (Duration::from_millis(1100), false),
    ] {
        cx.executor().advance_clock(advance);
        cx.run_until_parked();
        cx.update_window(main, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window
                    .try_find(format!("toast-action-{expiring}"))
                    .is_some(),
                visible
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn command_clear_accepts_enter_and_escape_restores_focus_from_a_button(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let outside = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let outside = window.focused(cx).unwrap();
            state.update(cx, |state, cx| {
                state.open_command_center(crate::state::CommandCenterMode::Command, cx);
                state.set_command_center_query(">theme".into(), cx);
            });
            window.render_frame(cx);
            window.press("tab", cx);
            assert_eq!(window.find("command-center-clear").focused(), Some(true));
            window.press("enter", cx);
            assert!(state.read(cx).command_center_open());
            assert_eq!(state.read(cx).command_center_query(), "");
            assert_eq!(window.find("command-center-input").value(), Some(""));
            state.update(cx, |state, cx| {
                state.set_command_center_query(">theme".into(), cx)
            });
            window.render_frame(cx);
            window.press("tab", cx);
            assert_eq!(window.find("command-center-clear").focused(), Some(true));
            window.press("escape", cx);
            assert!(!state.read(cx).command_center_open());
            outside
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        assert_eq!(window.focused(cx).as_ref(), Some(&outside));
        state.update(cx, |state, cx| {
            state.open_command_center(crate::state::CommandCenterMode::Search, cx)
        });
        window.render_frame(cx);
        assert_eq!(window.find("command-center-input").value(), Some(""));
        assert!(window.try_find("command-center-clear").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn reopening_quick_find_selects_the_previous_query(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        state.update(cx, |state, cx| {
            state.set_search_text("Previously entered", cx)
        });
        window.click("command-center-trigger", cx);
        assert_eq!(
            window.find("command-center-input").value(),
            Some("Previously entered")
        );
        window.press("escape", cx);
        assert!(!state.read(cx).command_center_open());
        window.press(
            if cfg!(target_os = "macos") {
                "cmd-k"
            } else {
                "ctrl-k"
            },
            cx,
        );
        assert_eq!(window.find("command-center-input").focused(), Some(true));
        assert_eq!(
            window.find("command-center-input").value(),
            Some("Previously entered")
        );
        let mut keystroke = gpui_kit::Keystroke::parse("z").unwrap();
        keystroke.key_char = Some("z".into());
        window.dispatch_keystroke(keystroke, cx);
    })
    .unwrap();
    cx.update(|cx| assert_eq!(state.read(cx).command_center_query(), "z"));
}

#[gpui_kit::test]
fn text_menu_roles_edit_the_focused_input(cx: &mut TestAppContext) {
    use gpui_kit::base::input::{Copy, Cut, Input, InputState, Paste, Redo, SelectAll, Undo};
    let Boot { state, .. } = boot(cx);
    let input_slot = std::rc::Rc::new(std::cell::RefCell::new(None));
    let slot = input_slot.clone();
    let window_task = cx.update(|cx| {
        cx.open_window(WindowOptions::default(), move |window, cx| {
            let input = cx.new(|cx| InputState::new(window, cx));
            *slot.borrow_mut() = Some(input.clone());
            cx.new(|_| EditorMenuTest { input })
        })
    });
    let window = gpui_kit::AnyWindowHandle::from(
        rv_ui_kit::test_support::resolve_test_task(cx, window_task).unwrap(),
    );
    let input = input_slot.borrow_mut().take().unwrap();
    cx.update_window(window, |_, window, cx| {
        window.activate_window();
        input.update(cx, |input, cx| {
            input.set_value("Alpha".to_owned(), window, cx);
            input.focus(window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    let menu = cx.update(|cx| {
        state.update(cx, |state, cx| crate::menu::sync_app_menus(state, cx));
        cx.get_menus().unwrap()
    });
    fn menu_action<'a>(
        menu: &'a [gpui_kit::OwnedMenuItem],
        expected: &dyn Action,
    ) -> Option<&'a dyn Action> {
        menu.iter().find_map(|item| match item {
            gpui_kit::OwnedMenuItem::Action { action, .. } if action.partial_eq(expected) => {
                Some(action.as_ref())
            }
            gpui_kit::OwnedMenuItem::Submenu(menu) => menu_action(&menu.items, expected),
            _ => None,
        })
    }
    let dispatch = |cx: &mut TestAppContext, action: &dyn Action| {
        let item = menu
            .iter()
            .find_map(|menu| menu_action(&menu.items, action))
            .unwrap();
        // This is the same app dispatcher invoked by GPUI's native menu callback.
        cx.update(|cx| {
            assert_eq!(cx.active_window(), Some(window));
            cx.dispatch_action(item);
        });
        cx.run_until_parked();
    };
    dispatch(cx, &SelectAll);
    dispatch(cx, &Copy);
    assert_eq!(
        cx.update(|cx| cx.read_from_clipboard().unwrap().text()),
        Some("Alpha".into())
    );
    dispatch(cx, &Cut);
    assert!(cx.update(|cx| input.read(cx).value().is_empty()));
    dispatch(cx, &Undo);
    assert_eq!(cx.update(|cx| input.read(cx).value().to_string()), "Alpha");
    dispatch(cx, &Redo);
    assert!(cx.update(|cx| input.read(cx).value().is_empty()));
    dispatch(cx, &Paste);
    assert_eq!(cx.update(|cx| input.read(cx).value().to_string()), "Alpha");
    cx.dispatch_action(window, actions::SelectAllText);
    cx.dispatch_action(window, actions::CutText);
    cx.run_until_parked();
    assert!(cx.update(|cx| input.read(cx).value().is_empty()));

    struct EditorMenuTest {
        input: Entity<InputState>,
    }
    impl gpui_kit::Render for EditorMenuTest {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            _: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            Input::new(&self.input)
        }
    }
}

// TestPlatform opens windows at the requested rectangle but associates them with
// its primary display. Verify the display selected by the production options
// path as well as the bounds of the windows that are actually opened.

#[gpui_kit::test]
fn viewer_rejects_files_and_pans_a_data_image_at_fit_size(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("secret.png");
    std::fs::write(&path, rgba_png(2)).unwrap();
    let url = url::Url::from_file_path(&path).unwrap().to_string();
    let outside = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let outside = window.focused(cx).unwrap();
            state.update(cx, |state, cx| {
                for invalid in [
                    path.to_string_lossy().into_owned(),
                    url,
                    "data:text/plain,secret".into(),
                ] {
                    state.open_image_viewer(invalid, "Wrong".into(), None, cx);
                    assert!(!state.image_viewer().open);
                }
                let inline =
                    rgba_png(2)
                        .iter()
                        .fold("data:image/png,".into(), |mut uri: String, byte| {
                            use std::fmt::Write;
                            write!(&mut uri, "%{byte:02X}").unwrap();
                            uri
                        });
                state.open_image_viewer(inline, "Data PNG".into(), None, cx);
            });
            outside
        })
        .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).image_viewer_image().is_some())
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            state.read(cx).image_viewer_image().unwrap().size(0).width.0,
            2
        );
        let from = window.find("image-viewer-image").bounds().center();
        window.drag(
            from,
            gpui_kit::point(from.x + px(20.), from.y + px(12.)),
            cx,
        );
        let viewer = state.read(cx).image_viewer();
        assert_eq!(viewer.zoom, 1.);
        assert_eq!((viewer.pan_x, viewer.pan_y), (20., 12.));
        let zoom_in_bounds = window.find("image-viewer-zoom-in").bounds();
        let reset_bounds = window.find("image-viewer-reset").bounds();
        let toolbar_bounds = window.find("image-viewer-toolbar").bounds();
        assert!(
            reset_bounds.top() >= toolbar_bounds.top()
                && reset_bounds.bottom() <= toolbar_bounds.bottom()
                && (reset_bounds.center().y - zoom_in_bounds.center().y).abs() < px(2.),
            "reset button must sit inside the bottom zoom toolbar alongside zoom-in: reset={reset_bounds:?}, zoom_in={zoom_in_bounds:?}, toolbar={toolbar_bounds:?}"
        );
        window.press("tab", cx);
        assert_eq!(window.find("image-viewer-zoom-out").focused(), Some(true));
        window.press("tab", cx);
        assert_eq!(window.find("image-viewer-zoom-in").focused(), Some(true));
        window.press("space", cx);
        assert_eq!(state.read(cx).image_viewer().zoom, 1.25);
        window.press("0", cx);
        let viewer = state.read(cx).image_viewer();
        assert_eq!((viewer.zoom, viewer.pan_x, viewer.pan_y), (1., 0., 0.));
        window.press("shift-tab", cx);
        assert_eq!(window.find("image-viewer-zoom-out").focused(), Some(true));
        window.press("shift-tab", cx);
        assert_eq!(window.find("image-viewer-close").focused(), Some(true));
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!cx.update(|cx| state.read(cx).image_viewer().open));
    cx.update_window(window, |_, window, cx| {
        assert_eq!(window.focused(cx).as_ref(), Some(&outside))
    })
    .unwrap();
}

#[gpui_kit::test]
fn viewer_keeps_the_latest_request_across_backend_direct_and_native_paths(cx: &mut TestAppContext) {
    use crate::shell_bridge::{ShellCommand, apply_shell_command};
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    cx.update_window(main, |_, window, cx| {
        window.activate_window();
        window.render_frame(cx);
    })
    .unwrap();
    let (show, hide) = (
        BackendEvent::ImageViewerShow(rv_core::ImageViewerShowPayload {
            src: DATA_GIF.into(),
            title: "Backend".into(),
            subtitle: None,
            locale: None,
            vibrancy: None,
        }),
        BackendEvent::ImageViewerHide(rv_core::ImageViewerHidePayload {}),
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.apply_backend_event_for_test(show, cx);
            state.close_image_viewer(cx);
            state.apply_backend_event_for_test(hide, cx);
            state.set_native_dialogs_enabled(true);
            state.open_image_viewer(DATA_GIF.into(), "Latest".into(), None, cx);
        })
    });
    wait_until(cx, |cx| cx.update(crate::app::image_viewer_window_tracked));
    let native = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .find(|window| *window != main)
            .unwrap()
    });
    render(cx, native);
    cx.executor().advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_image_transform(2.2, 44., -31., cx)
        });
        apply_shell_command(
            ShellCommand::OpenImageViewer(rv_core::OpenImageViewerInput {
                src: DATA_GIF.into(),
                title: "Reactivated".into(),
                subtitle: None,
                locale: None,
            }),
            &state,
            cx,
        );
        assert_eq!(cx.active_window(), Some(native));
        let model = state.read(cx).image_viewer();
        assert_eq!(model.title, "Reactivated");
        assert_eq!((model.zoom, model.pan_x, model.pan_y), (1., 0., 0.));
    });
    render(cx, native);
    let mut native_window = gpui_kit::VisualTestContext::from_window(native, cx);
    native_window.deactivate_window();
    assert!(cx.update(|cx| state.read(cx).image_viewer().open));
    cx.update_window(native, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    native_window.deactivate_window();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(
            state.read(cx).image_viewer().open,
            "external focus shifts must not close an open ImageViewerWindow"
        );
        assert!(crate::app::image_viewer_window_tracked(cx));
    });
    cx.update_window(native, |_, window, cx| window.press("escape", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(!state.read(cx).image_viewer().open);
        assert!(!crate::app::image_viewer_window_tracked(cx));
        assert_eq!(cx.active_window(), Some(main));
    });
}

#[gpui_kit::test]
fn blur_drains_a_queued_show_without_dismissing_it(cx: &mut TestAppContext) {
    let Boot {
        window: main,
        state,
        ..
    } = boot_with(cx, BootOptions::NO_BRIDGES);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_native_dialogs_enabled(true);
            state.open_image_viewer_at(DATA_GIF.into(), "Before blur".into(), None, Some(main), cx);
        });
    });
    cx.run_until_parked();
    let native = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .find(|&window| window != main)
            .unwrap()
    });
    render(cx, native);
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    cx.update(|cx| {
        let model = state.read(cx);
        let opened = model
            .app()
            .open_image_viewer(&rv_core::OpenImageViewerInput {
                src: DATA_GIF.into(),
                title: "Queued after open".into(),
                subtitle: None,
                locale: None,
            })
            .unwrap();
        assert!(opened.opened);
        assert_eq!(model.image_viewer().title, "Before blur");
    });
    gpui_kit::VisualTestContext::from_window(native, cx).deactivate_window();
    cx.run_until_parked();
    cx.update(|cx| {
        let viewer = state.read(cx).image_viewer();
        assert!(viewer.open && !viewer.use_fallback);
        assert_eq!(viewer.title, "Queued after open");
        assert_eq!(cx.active_window(), Some(native));
    });
}

#[gpui_kit::test]
fn backend_image_viewer_locale_updates_labels_without_changing_the_workbench(
    cx: &mut TestAppContext,
) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let show = |title: &str, locale| {
        BackendEvent::ImageViewerShow(rv_core::ImageViewerShowPayload {
            src: DATA_GIF.into(),
            title: title.into(),
            subtitle: None,
            locale,
            vibrancy: None,
        })
    };
    cx.update_window(main, |_, window, cx| {
        window.activate_window();
        state.update(cx, |state, cx| state.set_locale(Locale::Fr, cx));
        let workbench_locale = state.read(cx).locale();
        assert_eq!(workbench_locale, Locale::Fr);
        for (event, expected) in [
            (show("", Some(Locale::Ja)), Locale::Ja),
            (show("", Some(Locale::Ar)), Locale::Ar),
            (show("", None), workbench_locale),
        ] {
            state.update(cx, |state, cx| {
                state.apply_backend_event_for_test(event, cx)
            });
            window.render_frame(cx);
            let viewer = state.read(cx).image_viewer();
            assert_eq!(viewer.locale, Some(expected));
            assert_eq!(viewer.title, rv_i18n::t(expected, "shell.viewer.label"));
            for (id, key) in [
                ("image-viewer", "shell.viewer.label"),
                ("image-viewer-close", "shell.viewer.close"),
                ("image-viewer-zoom-in", "shell.viewer.zoomIn"),
                ("image-viewer-zoom-out", "shell.viewer.zoomOut"),
                ("image-viewer-reset", "shell.viewer.reset"),
            ] {
                assert_eq!(window.find(id).label(), Some(rv_i18n::t(expected, key)));
            }
            assert_eq!(state.read(cx).locale(), workbench_locale);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn repeating_a_viewer_open_uses_the_new_origin_display(cx: &mut TestAppContext) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let primary = cx.update(|cx| cx.primary_display().unwrap().id());
    let secondary = gpui_kit::DisplayId::new(77);
    cx.simulate_display_added(secondary, None);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_native_dialogs_enabled(true);
            state.open_image_viewer_at(
                DATA_GIF.into(),
                "First display".into(),
                None,
                Some(main),
                cx,
            );
        });
    });
    cx.run_until_parked();
    let old_viewer = cx.update(|cx| {
        assert_eq!(crate::app::viewer_display_for_test(cx), Some(primary));
        cx.windows()
            .into_iter()
            .find(|&window| window != main)
            .unwrap()
    });
    // The GPUI test platform assigns new windows to its first connected display.
    cx.simulate_display_removed(primary);
    let other = rv_ui_kit::test_support::open_test_window_with_options(
        cx,
        WindowOptions {
            focus: false,
            ..WindowOptions::default()
        },
        |_, cx| cx.new(|_| gpui_kit::EmptyView),
    )
    .0;
    cx.simulate_display_added(primary, None);
    cx.simulate_display_removed(secondary);
    cx.simulate_display_added(secondary, None);
    cx.update_window(other, |_, window, cx| {
        assert_eq!(window.display(cx).unwrap().id(), secondary);
        assert_eq!(cx.primary_display().unwrap().id(), primary);
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_image_viewer_at(
                DATA_GIF.into(),
                "Second display".into(),
                None,
                Some(other),
                cx,
            );
        });
    });
    cx.run_until_parked();
    let viewer = cx.update(|cx| {
        let windows = cx.windows();
        assert!(!windows.contains(&old_viewer));
        assert_eq!(windows.len(), 3);
        let viewer = windows
            .into_iter()
            .find(|&h| h != main && h != other)
            .unwrap();
        assert_eq!(cx.active_window(), Some(viewer));
        assert_ne!(secondary, cx.primary_display().unwrap().id());
        assert_eq!(crate::app::viewer_display_for_test(cx), Some(secondary));
        viewer
    });
    cx.update_window(viewer, |_, window, cx| {
        let display = cx.find_display(secondary).unwrap();
        assert_eq!(window.window_bounds().get_bounds(), display.bounds());
        assert_eq!(state.read(cx).image_viewer().title, "Second display");
    })
    .unwrap();
}

#[gpui_kit::test]
fn command_center_shows_track_query_errors(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state
                .app()
                .db()
                .connection()
                .lock()
                .unwrap()
                .execute_batch("DROP TABLE worklist_tracks")
                .unwrap();
            state.open_command_center(crate::state::CommandCenterMode::Search, cx);
            state.set_command_center_query("missing".into(), cx);
        })
    });
    wait_for_element(cx, window, "command-search-error".into());
    cx.update_window(window, |_, window, cx| {
        let error = window.find("command-search-error");
        assert_eq!(error.role(), Some(gpui_kit::Role::Alert));
        assert_eq!(
            error.label(),
            Some(state.read(cx).t("shell.command.trackSearchError").as_str())
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn cover_decode_completion_does_not_notify_workbench_state(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    wait_until(cx, |cx| cx.update(|cx| !state.read(cx).tracks_loading()));
    cx.run_until_parked();

    let png = rgba_png(4);
    let hash = rv_db::cover_hash(&png);
    let (app, track_id) = cx.update(|cx| {
        state.update(cx, |state, _cx| {
            let app = state.app().clone();
            let audio = app.data_dir().join("cover-tick-test.bin");
            std::fs::write(&audio, b"cover-tick-test").unwrap();
            let mut track = sample_track(102, "Cover Tick Track");
            track.path = audio.to_string_lossy().into_owned();
            track.has_cover = true;
            track.cover_hash = Some(hash.clone());
            let key = track.track_key.clone();
            let report = app.repo().upsert_tracks(&[track]).unwrap();
            let id = report.track_ids_by_key[&key];
            cache_cover(&app, id, &audio, &png, &hash);
            (app, id)
        })
    });
    let _ = &app;

    let state_notifies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let cover_notifies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let _subs = cx.update(|cx| {
        let cover_tick = state.read(cx).cover_tick().clone();
        let state_counter = state_notifies.clone();
        let cover_counter = cover_notifies.clone();
        vec![
            cx.observe(&state, move |_, _| {
                state_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
            cx.observe(&cover_tick, move |_, _| {
                cover_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
        ]
    });
    state_notifies.store(0, std::sync::atomic::Ordering::SeqCst);
    cover_notifies.store(0, std::sync::atomic::Ordering::SeqCst);

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert!(
                state
                    .resolve_cover_image(track_id, Some(&hash), cx)
                    .is_none()
            );
        });
    });
    wait_until(cx, |cx| {
        cx.update(|cx| {
            state
                .read(cx)
                .cached_cover_image(track_id, Some(&hash))
                .flatten()
                .is_some()
        })
    });
    assert_eq!(
        state_notifies.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "cover thumbnail decode completion must not notify WorkbenchState"
    );
    assert!(
        cover_notifies.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "cover thumbnail decode completion must notify CoverTick"
    );
}

#[gpui_kit::test]
fn cover_cache_downscales_large_art_bounds_entries_and_frees_viewer(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let image = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_pixel(
        600,
        400,
        image::Rgba([40, 80, 120, 255]),
    );
    let mut big_png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut big_png, image::ImageFormat::Png)
        .unwrap();
    let big_png = big_png.into_inner();
    let hash = rv_db::cover_hash(&big_png);

    let (app, track_id) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let app = state.app().clone();
            let audio = app.data_dir().join("large-cover.bin");
            std::fs::write(&audio, b"large-cover").unwrap();
            let mut track = sample_track(101, "Large Cover");
            track.path = audio.to_string_lossy().into_owned();
            track.has_cover = true;
            track.cover_hash = Some(hash.clone());
            let id = seed_one_track(state, cx, track);
            cache_cover(&app, id, &audio, &big_png, &hash);
            assert!(state.resolve_cover_image(id, Some(&hash), cx).is_none());
            (app, id)
        })
    });
    let _ = &app;
    wait_until(cx, |cx| {
        cx.update(|cx| {
            state
                .read(cx)
                .cached_cover_image(track_id, Some(&hash))
                .flatten()
                .is_some()
        })
    });
    cx.update(|cx| {
        let thumb = state
            .read(cx)
            .cached_cover_image(track_id, Some(&hash))
            .flatten()
            .expect("cached cover thumbnail");
        assert!(thumb.size(0).width.0 <= 128);
        assert!(thumb.size(0).height.0 <= 128);
        assert_eq!(thumb.size(0).width.0, 128);
    });

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_image_viewer(
                format!("rv-media://cover/{track_id}?v={hash}"),
                "Large Cover".into(),
                None,
                cx,
            );
        });
    });
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).image_viewer_image().is_some())
    });
    cx.update(|cx| {
        let snapshot = state.read(cx);
        let full = snapshot.image_viewer_image().expect("viewer full image");
        assert_eq!(full.size(0).width.0, 600);
        assert_eq!(full.size(0).height.0, 400);
        let thumb = snapshot
            .cached_cover_image(track_id, Some(&hash))
            .flatten()
            .expect("thumbnail stays cached");
        assert_eq!(thumb.size(0).width.0, 128);
    });

    cx.update(|cx| state.update(cx, WorkbenchState::close_image_viewer));
    cx.update(|cx| {
        let snapshot = state.read(cx);
        assert!(snapshot.image_viewer_image().is_none());
        assert!(
            snapshot
                .cached_cover_image(track_id, Some(&hash))
                .flatten()
                .is_some()
        );
    });

    let host = cx.read(|cx| state.read(cx).plugin_host(None));
    use rv_plugin_api::CoverLoad;
    cx.update(|cx| {
        assert!(matches!(
            host.services().cover_full(track_id, Some(&hash), cx),
            CoverLoad::Loading
        ));
    });
    crate::test_support::until(cx, |cx| {
        cx.update(
            |cx| match host.services().cover_full(track_id, Some(&hash), cx) {
                CoverLoad::Loading => false,
                CoverLoad::Ready(image) => {
                    assert_eq!((image.size(0).width.0, image.size(0).height.0), (600, 400));
                    assert_eq!(
                        host.services()
                            .cover_thumbnail(track_id, Some(&hash), cx)
                            .unwrap()
                            .size(0)
                            .width
                            .0,
                        128
                    );
                    true
                }
                CoverLoad::Missing => panic!("versioned cover exists"),
            },
        )
    });

    for batch in 0..3 {
        let start = batch * 90;
        let end = start + 90;
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                for offset in start..end {
                    let id = 10_000 + offset;
                    let _ = state.resolve_cover_image(id, Some("missing"), cx);
                }
            });
        });
        let last_id = 10_000 + end - 1;
        crate::test_support::until(cx, |cx| {
            cx.update(|cx| {
                state
                    .read(cx)
                    .cached_cover_image(last_id, Some("missing"))
                    .is_some()
            })
        });
    }
    cx.update(|cx| {
        let snapshot = state.read(cx);
        assert_eq!(snapshot.cover_cache_len_for_test(), 256);
        assert!(
            snapshot
                .cached_cover_image(10_269, Some("missing"))
                .is_some()
        );
    });
}

#[gpui_kit::test]
fn ui_tree_json_snapshot_determinism_and_overlap_detector(cx: &mut TestAppContext) {
    use crate::ui_tree_audit::{
        RectSnapshot, UiTreeSnapshot, dump_ui_tree_json, find_overlaps_in_candidates,
    };

    let Boot { window, state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    seed_tracks(&state, cx);
    render(cx, window);

    let (json_first, json_second) = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let a = dump_ui_tree_json(window);
            window.render_frame(cx);
            let b = dump_ui_tree_json(window);
            (a, b)
        })
        .unwrap();
    assert_eq!(
        json_first, json_second,
        "UI tree JSON must be byte-for-byte deterministic"
    );
    assert!(json_first.contains("\"path\""));
    assert!(json_first.contains("\"role\""));
    assert!(json_first.contains("\"label\""));
    assert!(json_first.contains("\"value\""));
    assert!(json_first.contains("\"text\""));
    assert!(json_first.contains("\"bounds\""));
    assert!(json_first.contains("\"visible\""));
    assert!(json_first.contains("\"focused\""));
    assert!(json_first.contains("\"disabled\""));

    let parsed: UiTreeSnapshot =
        serde_json::from_str(&json_first).expect("valid UiTreeSnapshot JSON");
    assert!(parsed.find_element("top-titlebar").is_some());
    assert!(parsed.find_element("canvas-stage").is_some());
    assert!(
        parsed
            .find_element("canvas-block-preset-classic-library")
            .is_some()
    );
    assert!(
        parsed
            .find_element("canvas-block-preset-classic-player")
            .is_some()
    );
    assert!(parsed.nodes.iter().any(|node| node.text.is_some()));

    // Unit-check the geometric overlap detector: colliding same-layer runs fail; cross-layer overlays pass.
    let colliding = vec![
        (
            vec!["app-root".into(), "top-titlebar".into(), "a".into()],
            "Search library".into(),
            RectSnapshot {
                x: 100.0,
                y: 10.0,
                width: 120.0,
                height: 18.0,
            },
        ),
        (
            vec!["app-root".into(), "top-titlebar".into(), "b".into()],
            "Overlapping badge".into(),
            RectSnapshot {
                x: 140.0,
                y: 12.0,
                width: 90.0,
                height: 16.0,
            },
        ),
    ];
    assert_eq!(find_overlaps_in_candidates(&colliding).len(), 1);

    let cross_layer = vec![
        (
            vec!["app-root".into(), "track-table-view".into()],
            "Track Row Title".into(),
            RectSnapshot {
                x: 200.0,
                y: 200.0,
                width: 180.0,
                height: 20.0,
            },
        ),
        (
            vec![
                "app-root".into(),
                "settings-dialog-scrim".into(),
                "settings-dialog".into(),
            ],
            "Settings Modal Title".into(),
            RectSnapshot {
                x: 200.0,
                y: 200.0,
                width: 180.0,
                height: 20.0,
            },
        ),
    ];
    assert!(find_overlaps_in_candidates(&cross_layer).is_empty());
}

#[gpui_kit::test]
fn import_dialog_blocks_dismiss_while_scanning_and_shows_report_on_completion(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    write_wav(&dir.path().join("import.wav"), 250);
    let (started, resume) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_import_dialog(crate::state::ImportDialogMode::Folder, cx);
            let gate = state.gate_import_for_test();
            state.import_paths(vec![dir.path().display().to_string()], false, cx);
            gate
        })
    });
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        for id in ["import-close", "import-cancel"] {
            assert_eq!(window.find(id).disabled(), Some(true));
            window.click(id, cx);
            assert!(state.read(cx).import_dialog_open());
        }
        window.press("escape", cx);
        window.click_at("import-dialog", gpui_kit::point(px(2.), px(2.)), cx);
        state.update(cx, |state, cx| state.close_import_dialog(cx));
        assert!(state.read(cx).import_dialog_open());
        assert!(state.read(cx).import_dialog().scanning);
    })
    .unwrap();
    resume.send(()).unwrap();
    wait_until(cx, |cx| {
        cx.read(|cx| !state.read(cx).import_dialog().scanning)
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(window.find("import-report").visible());
        assert!(state.read(cx).import_dialog_open());
        window.click("import-close", cx);
        assert!(!state.read(cx).import_dialog_open());
    })
    .unwrap();
}

#[gpui_kit::test]
fn workspace_replacement_clears_rejected_inactive_draft(cx: &mut TestAppContext) {
    let Boot {
        window,
        state,
        view,
    } = boot_with(cx, BootOptions::NO_BRIDGES);
    let ids = seed_tracks(&state, cx);
    let tab = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut workspace = WorkspaceState {
                grid_version: rv_core::CURRENT_GRID_VERSION,
                resize_mode: CanvasResizeMode::FollowNoOverflow,
                fixed_canvas_size: None,
                items: vec![CanvasItem::Group {
                    id: "group-main".into(),
                    tab_ids: vec!["prop-tab".into(), "queue-tab".into()],
                    active_tab_id: "queue-tab".into(),
                    rect: GridRect::new(0, 0, 48, 32),
                }],
                tabs: Default::default(),
                active_worklist_id: None,
                main_window_bounds: None,
            };
            workspace.tabs.insert(
                "prop-tab".into(),
                TabRecord {
                    id: "prop-tab".into(),
                    plugin: PROPERTIES_PLUGIN.into(),
                    run_id: format!("tracks:{}", ids[1]),
                    title: None,
                    state: serde_json::json!({
                        "trackIds": [ids[1]],
                        "draft": {"trackId": ids[1], "fields": {"TITLE": "Restored draft"}}
                    }),
                },
            );
            workspace.tabs.insert(
                "queue-tab".into(),
                TabRecord {
                    id: "queue-tab".into(),
                    plugin: "transcode.queue".into(),
                    run_id: "queue".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            state.apply_synced_workspace(workspace, "peer-window", cx);
            "prop-tab".to_owned()
        })
    });
    render(cx, window);
    cx.read(|cx| {
        assert!(view.read(cx).mounted_view_for_test(&tab).is_none());
        assert!(state.read(cx).tab_dirty(&tab, cx));
        assert!(state.read(cx).app().quit_guard().is_active());
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut workspace = state.workspace().clone();
            workspace.tabs.get_mut(&tab).unwrap().state["draft"]["trackId"] =
                serde_json::json!(ids[0]);
            state.apply_synced_workspace(workspace, "peer-window", cx);
        })
    });
    cx.read(|cx| {
        let state = state.read(cx);
        assert!(view.read(cx).mounted_view_for_test(&tab).is_none());
        assert!(
            !state.tab_dirty(&tab, cx),
            "the rejected draft left the inactive tab dirty"
        );
        assert!(!state.quit_guard_state(cx).active);
        assert!(!state.app().quit_guard().is_active());
    });
}

#[gpui_kit::test]
fn restored_inactive_canvas_draft_requires_close_confirmation_and_quit_guard(
    cx: &mut TestAppContext,
) {
    let (dir, tokio) = test_runtime(cx);
    let app = Arc::new(AppService::open(AppServiceConfig::in_memory_for_testing(&dir)).unwrap());
    let track_id = app
        .repo()
        .upsert_tracks(&[sample_track(1, "Original title")])
        .unwrap()
        .track_ids_by_key["track-1"];
    let mut workspace = WorkspaceState {
        grid_version: rv_core::CURRENT_GRID_VERSION,
        resize_mode: CanvasResizeMode::FollowNoOverflow,
        fixed_canvas_size: None,
        items: vec![CanvasItem::Group {
            id: "group-restored".into(),
            tab_ids: vec!["restored-draft".into(), "active-tab".into()],
            active_tab_id: "active-tab".into(),
            rect: GridRect::new(0, 0, 48, 32),
        }],
        tabs: Default::default(),
        active_worklist_id: None,
        main_window_bounds: None,
    };
    workspace.tabs.insert(
        "restored-draft".into(),
        TabRecord {
            id: "restored-draft".into(),
            plugin: PROPERTIES_PLUGIN.into(),
            run_id: format!("tracks:{track_id}"),
            title: None,
            state: serde_json::json!({
                "trackIds": [track_id],
                "draft": {"trackId": track_id, "fields": {"TITLE": "Pending edit"}}
            }),
        },
    );
    workspace.tabs.insert(
        "active-tab".into(),
        TabRecord {
            id: "active-tab".into(),
            plugin: "transcode.queue".into(),
            run_id: "queue".into(),
            title: None,
            state: serde_json::Value::Null,
        },
    );
    app.set_settings(SettingsPatch {
        workspace: Some(Some(workspace)),
        ..SettingsPatch::default()
    })
    .unwrap();

    let (window_task, state) = cx.update(|cx| {
        rv_components::init(cx);
        cx.set_reduce_motion(true);
        let state = cx.new(|cx| WorkbenchState::new(app, tokio, cx));
        let window_task = crate::app::GpuiShellRuntime::open_main(state.clone(), true, cx);
        (window_task, state)
    });
    let window = rv_ui_kit::test_support::resolve_test_task(cx, window_task).unwrap();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("transcode-queue-pane-active-tab").visible());
        assert!(
            window
                .try_find("track-properties-pane-restored-draft")
                .is_none()
        );
        state.update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        window.click("canvas-tab-restored-draft-close", cx);
        window.render_frame(cx);
        assert!(
            window
                .try_find("dirty-tab-close-dialog")
                .is_some_and(|dialog| dialog.visible()),
            "closing an inactive restored draft should prompt for confirmation"
        );
        window.click("dirty-tab-close-cancel", cx);

        state.update(cx, |state, cx| {
            state.request_close_canvas_group("group-restored", cx)
        });
        window.render_frame(cx);
        assert!(window.find("dirty-tab-close-dialog").visible());
        window.click("dirty-tab-close-cancel", cx);

        state.update(cx, |state, cx| {
            assert!(state.tab_dirty("restored-draft", cx));
            assert!(!state.request_quit(cx));
        });
        window.render_frame(cx);
        assert!(window.find("quit-guard-card").visible());
        assert!(
            window
                .try_find("track-properties-pane-restored-draft")
                .is_none()
        );
        window.click("quit-keep", cx);
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.activate_canvas_tab("restored-draft", cx)
        })
    });
    let title_field = "track-field-restored-draft-TITLE";
    wait_for_element(cx, window, title_field.into());
    cx.update_window(window, |_, window, _| {
        assert_eq!(window.find(title_field).value(), Some("Pending edit"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn closing_dirty_canvas_tab_requires_confirmation(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    let tab_id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut workspace = WorkspaceState {
                grid_version: rv_core::CURRENT_GRID_VERSION,
                resize_mode: CanvasResizeMode::FollowNoOverflow,
                fixed_canvas_size: None,
                items: vec![CanvasItem::Group {
                    id: "group-dirty".into(),
                    tab_ids: vec!["dirty-prop".into(), "chat-tab".into()],
                    active_tab_id: "dirty-prop".into(),
                    rect: GridRect::new(0, 0, 48, 32),
                }],
                tabs: Default::default(),
                active_worklist_id: None,
                main_window_bounds: None,
            };
            workspace.tabs.insert(
                "dirty-prop".into(),
                TabRecord {
                    id: "dirty-prop".into(),
                    plugin: PROPERTIES_PLUGIN.into(),
                    run_id: format!("tracks:{}", ids[0]),
                    title: None,
                    state: serde_json::json!({
                        "trackIds": [ids[0]],
                        "draft": {"trackId": ids[0], "fields": {"TITLE": "Unsaved"}}
                    }),
                },
            );
            workspace.tabs.insert(
                "chat-tab".into(),
                TabRecord {
                    id: "chat-tab".into(),
                    plugin: CHAT_PLUGIN.into(),
                    run_id: "new".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            state.apply_synced_workspace(workspace, "test", cx);
            state.set_editing_layout(true, cx);
            "dirty-prop".to_owned()
        })
    });
    let close_id = format!("canvas-tab-{tab_id}-close");
    let original_focus = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let original_focus = window.focused(cx);
            window.click(close_id.clone(), cx);
            window.render_frame(cx);
            assert!(window.find("dirty-tab-close-dialog").visible());
            assert_eq!(
                window.find("dirty-tab-close-dialog").role(),
                Some(gpui_kit::Role::AlertDialog)
            );
            assert_eq!(window.find("dirty-tab-close-cancel").focused(), Some(true));
            window.press("tab", cx);
            assert_eq!(window.find("dirty-tab-close-confirm").focused(), Some(true));
            window.press("tab", cx);
            assert_eq!(window.find("dirty-tab-close-cancel").focused(), Some(true));
            window.press("shift-tab", cx);
            assert_eq!(window.find("dirty-tab-close-confirm").focused(), Some(true));
            window.click_at("app-root", gpui_kit::point(px(2.), px(2.)), cx);
            assert!(window.find("dirty-tab-close-dialog").visible());
            window.click("dirty-tab-close-cancel", cx);
            original_focus
        })
        .unwrap();
    cx.update(|cx| {
        assert!(state.read(cx).workspace().tabs.contains_key(&tab_id));
        assert!(state.read(cx).quit_guard_state(cx).properties_dirty);
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(close_id.clone(), cx);
        window.render_frame(cx);
        window.press("escape", cx);
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("dirty-tab-close-dialog").is_none());
        assert_eq!(window.focused(cx), original_focus);
        window.click(close_id, cx);
        window.render_frame(cx);
        window.click("dirty-tab-close-confirm", cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert!(!state.read(cx).workspace().tabs.contains_key(&tab_id));
        assert!(!state.read(cx).quit_guard_state(cx).properties_dirty);
        assert!(!state.read(cx).app().quit_guard().is_active());
    });
}

#[gpui_kit::test]
fn closing_canvas_group_confirms_exact_dirty_targets(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut workspace = WorkspaceState {
                grid_version: rv_core::CURRENT_GRID_VERSION,
                resize_mode: CanvasResizeMode::FollowNoOverflow,
                fixed_canvas_size: None,
                items: vec![
                    CanvasItem::Group {
                        id: "group-dirty".into(),
                        tab_ids: vec!["dirty-0".into(), "dirty-1".into()],
                        active_tab_id: "dirty-0".into(),
                        rect: GridRect::new(0, 0, 24, 32),
                    },
                    CanvasItem::Block {
                        id: "item-keep".into(),
                        tab_id: "keep".into(),
                        rect: GridRect::new(24, 0, 12, 32),
                    },
                ],
                tabs: Default::default(),
                active_worklist_id: None,
                main_window_bounds: None,
            };
            for (idx, track_id) in ids[..2].iter().enumerate() {
                workspace.tabs.insert(
                    format!("dirty-{idx}"),
                    TabRecord {
                        id: format!("dirty-{idx}"),
                        plugin: PROPERTIES_PLUGIN.into(),
                        run_id: format!("tracks:{track_id}"),
                        title: None,
                        state: serde_json::json!({
                            "trackIds": [*track_id],
                            "draft": {"trackId": *track_id, "fields": {"TITLE": "Unsaved"}}
                        }),
                    },
                );
            }
            workspace.tabs.insert(
                "keep".into(),
                TabRecord {
                    id: "keep".into(),
                    plugin: CHAT_PLUGIN.into(),
                    run_id: "new".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            state.apply_synced_workspace(workspace, "test", cx);
            state.set_editing_layout(true, cx);
            let dirty_tabs = ["dirty-0", "dirty-1"];
            state.request_close_canvas_group("group-dirty", cx);
            assert!(state.modal_open());
            state.respond_tab_close(false, cx);
            assert!(
                dirty_tabs
                    .iter()
                    .all(|id| state.workspace().tabs.contains_key(*id))
            );
            assert!(state.quit_guard_state(cx).properties_dirty);
            state.request_close_canvas_group("group-dirty", cx);
            let added_later = seed_canvas_block(state, "lyrics.live", cx);
            state.respond_tab_close(true, cx);
            assert!(
                dirty_tabs
                    .iter()
                    .all(|id| !state.workspace().tabs.contains_key(*id))
            );
            assert!(state.workspace().tabs.contains_key("keep"));
            assert!(state.workspace().tabs.contains_key(&added_later));
            assert!(!state.quit_guard_state(cx).properties_dirty);
            assert!(!state.app().quit_guard().is_active());
            state.request_remove_canvas_tab(added_later.clone(), cx);
            assert!(!state.workspace().tabs.contains_key(&added_later));
            assert!(!state.modal_open());
        })
    });
}

#[gpui_kit::test]
fn titlebar_anchors_three_flex_groups(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot_with(
        cx,
        BootOptions {
            start_bridges: false,
            size: size(px(1280.), px(800.)),
        },
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_locale(Locale::ZhHans, cx);
        });
    });

    for (width, editing) in [
        (1280., false),
        (1280., true),
        (1010., false),
        (1010., true),
        (860., false),
    ] {
        cx.simulate_window_resize(window, size(px(width), px(800.)));
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.note_viewport(width as f64, 800.);
                state.set_editing_layout(editing, cx);
            });
        });
        render(cx, window);

        cx.update_window(window, |_, window, _| {
            assert!(
                window.try_find("titlebar-app-name").is_none(),
                "titlebar app name id must never render (width={width}, editing={editing})"
            );
            assert!(
                !crate::test_support::painted_under(window, "top-titlebar").contains("Reelvox"),
                "titlebar must not paint app name text (width={width}, editing={editing})"
            );
            let titlebar = window.find("top-titlebar").bounds();
            let center = window.find("titlebar-center").bounds();
            let trailing = window.find("titlebar-trailing").bounds();
            let trigger = window.find("command-trigger").bounds();

            if rv_core::current_platform() == SupportedPlatform::Darwin {
                assert!(
                    trigger.left() >= px(rv_core::MAC_TRAFFIC_LIGHTS_INSET_PX as f32),
                    "command trigger {trigger:?} must clear macOS traffic lights"
                );
            }

            assert!(
                center.right() <= trailing.left() + px(10.),
                "groups must stay ordered: center={center:?}, trailing={trailing:?}"
            );
            assert!(
                center.left() <= trigger.left() && trigger.right() <= trailing.left(),
                "command trigger {trigger:?} must sit inside center {center:?} before trailing {trailing:?}"
            );

            if editing {
                let add = window.find("titlebar-add-block").bounds();
                let done = window.find("titlebar-finish-editing").bounds();
                assert!(add.left() >= trailing.left() && done.right() <= trailing.right());
            } else {
                assert!(
                    window.try_find("titlebar-edit-layout").is_none(),
                    "Normal Mode must not render an edit-layout button (width={width})"
                );
            }
            let trailing_gap = (titlebar.right() - trailing.right()).as_f32();
            assert!(
                (trailing_gap - rv_core::SPACE_10).abs() <= 2.0,
                "titlebar-trailing {trailing:?} drifted away from titlebar right edge {titlebar:?} (gap={trailing_gap}, width={width}, editing={editing})"
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn cover_art_supports_ax_press_and_image_viewer_ignores_external_blur(cx: &mut TestAppContext) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let png = rgba_png(8);
    let hash = rv_db::cover_hash(&png);
    let id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let app = state.app().clone();
            let audio = app.data_dir().join("cover-preview-test.wav");
            let mut track = sample_wav(&audio, 71, "Cover Preview", 60_000);
            track.has_cover = true;
            track.cover_hash = Some(hash.clone());
            let id = seed_one_track(state, cx, track);
            cache_cover(&app, id, &audio, &png, &hash);
            play_track(state, id, cx);
            id
        })
    });
    let _ = settled_player(cx, &state);
    let cover_id = format!("cover-{id}-20");
    wait_until(cx, |cx| {
        cx.update(|cx| {
            state
                .read(cx)
                .cached_cover_image(id, Some(hash.as_str()))
                .is_some()
        })
    });
    render(cx, main);
    wait_for_element(cx, main, cover_id.clone());

    // Triggering the CoverArt control via keyboard/button semantics opens the cover viewer.
    cx.update_window(main, |_, window, cx| {
        let cover = window.within("library-plugin-root").find(cover_id.clone());
        assert_eq!(cover.role(), Some(gpui_kit::Role::Button));
        assert!(cover.disabled().is_none());
        window
            .within("library-plugin-root")
            .click(cover_id.clone(), cx);
    })
    .unwrap();
    render(cx, main);
    assert!(cx.update(|cx| state.read(cx).image_viewer().open));
    cx.update_window(main, |_, window, cx| window.press("escape", cx))
        .unwrap();
    render(cx, main);
    assert!(!cx.update(|cx| state.read(cx).image_viewer().open));

    // Native window mode must survive external activation/focus shifts (>= 250ms).
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_native_dialogs_enabled(true);
            state.open_image_viewer_at(
                DATA_GIF.into(),
                "Cover Preview".into(),
                None,
                Some(main),
                cx,
            );
        });
    });
    wait_until(cx, |cx| cx.update(crate::app::image_viewer_window_tracked));
    let native = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .find(|&w| w != main)
            .expect("native image viewer window")
    });
    render(cx, native);
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    gpui_kit::VisualTestContext::from_window(native, cx).deactivate_window();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(
            state.read(cx).image_viewer().open,
            "external blur after >=250ms must not dismiss an open ImageViewerWindow"
        );
        assert!(
            crate::app::image_viewer_window_tracked(cx),
            "ImageViewerWindow handle must stay tracked across external blur"
        );
    });

    // Explicit close via Escape / Close button still closes cleanly.
    cx.update_window(native, |_, window, cx| window.press("escape", cx))
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(!state.read(cx).image_viewer().open);
        assert!(!crate::app::image_viewer_window_tracked(cx));
    });
}

#[gpui_kit::test]
fn large_worklist_paginates_past_500_tracks_and_selects_all_with_cmd_a(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot_with(
        cx,
        BootOptions {
            start_bridges: true,
            size: size(px(1280.), px(780.)),
        },
    );
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let tracks = (1..=620)
                .map(|index| sample_track(index, &format!("Large Track {index:03}")))
                .collect::<Vec<_>>();
            let report = state.app().repo().upsert_tracks(&tracks).expect("upsert");
            let ids = tracks
                .iter()
                .filter_map(|track| report.track_ids_by_key.get(&track.track_key).copied())
                .collect::<Vec<_>>();
            let worklist = state.active_worklist_id().expect("worklist");
            state.add_tracks_to_worklist_now(worklist, ids.clone(), cx);
            state.enable_async_track_reloads_for_test();
            state.reload_tracks(cx);
            ids
        })
    });
    wait_until(cx, |cx| cx.update(|cx| !state.read(cx).tracks_loading()));

    cx.update(|cx| {
        let snapshot = state.read(cx);
        assert_eq!(snapshot.tracks_page().total, 620);
        assert_eq!(
            snapshot.tracks_page().rows.len(),
            620,
            "UI tracks_page must paginate beyond rv-db's 500-row RPC batch cap"
        );
    });

    render(cx, window);
    wait_for_element(cx, window, format!("track-row-{}", ids[0]));
    cx.update_window(window, |_, window, cx| {
        window.click("library-track-table", cx);
        window.press("cmd-a", cx);
        window.render_frame(cx);
        assert_eq!(state.read(cx).selected_track_ids().len(), 620);
    })
    .unwrap();
    // Locating a track past row 500 must select it without dropping rows or installing a search filter.
    let target = ids[579];
    cx.update(|cx| state.update(cx, |state, cx| state.locate_track(target, None, cx)));
    wait_until(cx, |cx| cx.update(|cx| !state.read(cx).tracks_loading()));
    cx.update(|cx| {
        let snapshot = state.read(cx);
        assert_eq!(snapshot.tracks_page().rows.len(), 620);
        assert_eq!(snapshot.search_text(), None);
        assert_eq!(snapshot.selected_track_ids(), &[target]);
    });

    // Adding a 621st track via worklist mutation syncs the full paginated list too.
    let extra = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let track = sample_track(621, "Large Track 621");
            let report = state
                .app()
                .repo()
                .upsert_tracks(std::slice::from_ref(&track))
                .expect("upsert extra");
            let id = report.track_ids_by_key[&track.track_key];
            let worklist = state.active_worklist_id().expect("worklist");
            assert!(state.add_tracks_to_worklist_now(worklist, vec![id], cx));
            id
        })
    });
    wait_until(cx, |cx| cx.update(|cx| !state.read(cx).tracks_loading()));
    cx.update(|cx| {
        let snapshot = state.read(cx);
        assert_eq!(snapshot.tracks_page().total, 621);
        assert_eq!(snapshot.tracks_page().rows.len(), 621);
        assert_eq!(
            snapshot.tracks_page().rows.last().map(|r| r.id),
            Some(extra)
        );
    });
}

#[gpui_kit::test]
fn cover_cache_shares_arc_render_image_across_tracks_with_same_hash(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let image = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_pixel(
        400,
        300,
        image::Rgba([25, 110, 210, 255]),
    );
    let mut png_bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut png_bytes, image::ImageFormat::Png)
        .unwrap();
    let png_bytes = png_bytes.into_inner();
    let hash = rv_db::cover_hash(&png_bytes);

    let second_image = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_pixel(
        320,
        320,
        image::Rgba([210, 80, 40, 255]),
    );
    let mut png_b = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(second_image)
        .write_to(&mut png_b, image::ImageFormat::Png)
        .unwrap();
    let png_b = png_b.into_inner();
    let hash_b = rv_db::cover_hash(&png_b);

    let (id1, id2) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let app = state.app().clone();
            let mut mk = |idx: i64, name: &str, bytes: &[u8], h: &str| -> i64 {
                let audio = app.data_dir().join(format!("{name}.bin"));
                std::fs::write(&audio, name.as_bytes()).unwrap();
                let mut track = sample_track(idx, name);
                track.path = audio.to_string_lossy().into_owned();
                track.has_cover = true;
                track.cover_hash = Some(h.to_owned());
                let id = seed_one_track(state, cx, track);
                cache_cover(&app, id, &audio, bytes, h);
                id
            };
            let id1 = mk(201, "Album Track 1", &png_bytes, &hash);
            let id2 = mk(202, "Album Track 2", &png_bytes, &hash);
            assert!(state.resolve_cover_image(id1, Some(&hash), cx).is_none());
            (id1, id2)
        })
    });

    wait_until(cx, |cx| {
        cx.update(|cx| {
            state
                .read(cx)
                .cached_cover_image(id1, Some(&hash))
                .flatten()
                .is_some()
        })
    });

    // Sequential hit: resolving track 2 with the same cover_hash returns the exact same
    // Arc<RenderImage> synchronously in O(1) without spawning an extra decode.
    let (thumb1, thumb2) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let t1 = state
                .cached_cover_image(id1, Some(&hash))
                .flatten()
                .expect("track 1 thumb");
            let t2 = state
                .resolve_cover_image(id2, Some(&hash), cx)
                .expect("track 2 must reuse decoded texture immediately by cover_hash");
            (t1, t2)
        })
    });
    assert!(
        Arc::ptr_eq(&thumb1, &thumb2),
        "tracks sharing the same cover_hash must share the single decoded Arc<RenderImage>"
    );
    assert_eq!(thumb1.size(0).width.0, 128);
    assert!(thumb1.size(0).height.0 <= 128);

    // Concurrent first-frame requests for tracks sharing hash_b coalesce to one Arc<RenderImage>.
    let (id3, id4) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let app = state.app().clone();
            let mut mk = |idx: i64, name: &str| -> i64 {
                let audio = app.data_dir().join(format!("{name}.bin"));
                std::fs::write(&audio, name.as_bytes()).unwrap();
                let mut track = sample_track(idx, name);
                track.path = audio.to_string_lossy().into_owned();
                track.has_cover = true;
                track.cover_hash = Some(hash_b.clone());
                let id = seed_one_track(state, cx, track);
                cache_cover(&app, id, &audio, &png_b, &hash_b);
                id
            };
            let id3 = mk(203, "Album B Track 1");
            let id4 = mk(204, "Album B Track 2");
            assert!(state.resolve_cover_image(id3, Some(&hash_b), cx).is_none());
            assert!(state.resolve_cover_image(id4, Some(&hash_b), cx).is_none());
            (id3, id4)
        })
    });
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let snapshot = state.read(cx);
            snapshot
                .cached_cover_image(id3, Some(&hash_b))
                .flatten()
                .is_some()
                && snapshot
                    .cached_cover_image(id4, Some(&hash_b))
                    .flatten()
                    .is_some()
        })
    });
    cx.update(|cx| {
        let snapshot = state.read(cx);
        let t3 = snapshot
            .cached_cover_image(id3, Some(&hash_b))
            .flatten()
            .unwrap();
        let t4 = snapshot
            .cached_cover_image(id4, Some(&hash_b))
            .flatten()
            .unwrap();
        assert!(
            Arc::ptr_eq(&t3, &t4),
            "concurrent requests with the same cover_hash must share one Arc<RenderImage>"
        );
        assert_eq!(t3.size(0).width.0, 128);
        assert_eq!(t3.size(0).height.0, 128);
    });
}

#[gpui_kit::test]
fn cover_display_tier_bounds_resolution_deduplicates_hash_and_spawns_once(cx: &mut TestAppContext) {
    use rv_plugin_api::CoverLoad;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let Boot { state, .. } = boot(cx);
    wait_until(cx, |cx| cx.update(|cx| !state.read(cx).tracks_loading()));
    cx.run_until_parked();

    let image = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_pixel(
        1200,
        900,
        image::Rgba([60, 140, 220, 255]),
    );
    let mut png_bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut png_bytes, image::ImageFormat::Png)
        .unwrap();
    let png_bytes = png_bytes.into_inner();
    let hash = rv_db::cover_hash(&png_bytes);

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
                cache_cover(&app, id, &audio, &png_bytes, &hash);
                id
            };
            let id1 = mk(301, "Display Album Track 1");
            let id2 = mk(302, "Display Album Track 2");
            state.reset_cover_decode_spawns_for_test();
            (id1, id2)
        })
    });

    let state_notifies = Arc::new(AtomicUsize::new(0));
    let _sub = cx.update(|cx| {
        let counter = state_notifies.clone();
        cx.observe(&state, move |_, _| {
            counter.fetch_add(1, Ordering::SeqCst);
        })
    });
    let host = cx.read(|cx| state.read(cx).plugin_host(None));

    // Cold display request spawns exactly 1 decode; non-spawning preview stays None without a 2nd decode.
    cx.update(|cx| {
        assert!(matches!(
            host.services().cover_display(id1, Some(&hash), 512, cx),
            CoverLoad::Loading
        ));
        assert!(
            host.services()
                .cached_cover_preview(id1, Some(&hash), 512, cx)
                .is_none()
        );
        assert_eq!(state.read(cx).cover_decode_spawns_for_test(), 1);
    });

    crate::test_support::until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                host.services()
                    .peek_cover_display(id1, Some(&hash), 512, cx),
                Some(CoverLoad::Ready(_))
            )
        })
    });

    let (disp1, disp2, thumb1) = cx.update(|cx| {
        let d1 = match host.services().cover_display(id1, Some(&hash), 512, cx) {
            CoverLoad::Ready(img) => img,
            other => panic!("expected display 512 ready, got {other:?}"),
        };
        let d2 = match host.services().cover_display(id2, Some(&hash), 512, cx) {
            CoverLoad::Ready(img) => img,
            other => panic!("same-album track must hit display cache synchronously, got {other:?}"),
        };
        let t1 = host
            .services()
            .cover_thumbnail(id1, Some(&hash), cx)
            .expect("derived 128px thumbnail must already be populated");
        assert_eq!(
            state.read(cx).cover_decode_spawns_for_test(),
            1,
            "same-album display lookup and derived thumbnail must not spawn extra decodes"
        );
        (d1, d2, t1)
    });

    assert_eq!((disp1.size(0).width.0, disp1.size(0).height.0), (512, 384));
    assert_eq!((thumb1.size(0).width.0, thumb1.size(0).height.0), (128, 96));
    assert!(
        Arc::ptr_eq(&disp1, &disp2),
        "tracks sharing cover_hash must share one display Arc<RenderImage>"
    );
    assert_eq!(
        state_notifies.load(Ordering::SeqCst),
        0,
        "display cover decode must not notify WorkbenchState"
    );

    // Full-res CoverViewer request still gets native 1200x900 and deduplicates across same album.
    cx.update(|cx| {
        assert!(matches!(
            host.services().cover_full(id1, Some(&hash), cx),
            CoverLoad::Loading
        ));
        assert_eq!(state.read(cx).cover_decode_spawns_for_test(), 2);
    });
    crate::test_support::until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                host.services().cover_full(id1, Some(&hash), cx),
                CoverLoad::Ready(_)
            )
        })
    });
    cx.update(|cx| {
        let full1 = match host.services().cover_full(id1, Some(&hash), cx) {
            CoverLoad::Ready(img) => img,
            other => panic!("expected full ready, got {other:?}"),
        };
        let full2 = match host.services().cover_full(id2, Some(&hash), cx) {
            CoverLoad::Ready(img) => img,
            other => panic!("same-album full cover must hit hash cache, got {other:?}"),
        };
        assert_eq!((full1.size(0).width.0, full1.size(0).height.0), (1200, 900));
        assert!(Arc::ptr_eq(&full1, &full2));
        assert_eq!(state.read(cx).cover_decode_spawns_for_test(), 2);
        assert_eq!(state_notifies.load(Ordering::SeqCst), 0);
    });
}

#[gpui_kit::test]
fn refresh_playback_snapshot_skips_workbench_notify_on_position_only_ticks(
    cx: &mut TestAppContext,
) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let Boot { state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    let base = rv_audio::PlayerStateSnapshot {
        status: rv_audio::PlayerStatus::Playing,
        track_id: Some(ids[0]),
        title: "Tick Test".into(),
        duration: 180.0,
        current_time: 1.0,
        volume: 0.8,
        ..Default::default()
    };
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_playback_preview(base.clone(), None, cx);
        });
    });

    let notifies = Arc::new(AtomicUsize::new(0));
    let _sub = cx.update(|cx| {
        let counter = notifies.clone();
        cx.observe(&state, move |_, _| {
            counter.fetch_add(1, Ordering::SeqCst);
        })
    });

    for tick in 1..=10 {
        let mut next = base.clone();
        next.current_time = 1.0 + f64::from(tick) * 0.2;
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_playback_preview(next, None, cx);
            });
        });
    }
    assert_eq!(
        notifies.load(Ordering::SeqCst),
        0,
        "pure playhead ticks must not notify WorkbenchState"
    );

    let mut paused = base;
    paused.status = rv_audio::PlayerStatus::Paused;
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_playback_preview(paused, None, cx);
        });
    });
    assert!(
        notifies.load(Ordering::SeqCst) >= 1,
        "transport status changes must still notify WorkbenchState"
    );
}

#[gpui_kit::test]
fn track_selection_slice_isolates_notifies_and_skips_redundant_noop(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let Boot { state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);

    let state_notifies = Arc::new(AtomicUsize::new(0));
    let selection_notifies = Arc::new(AtomicUsize::new(0));
    let _subs = cx.update(|cx| {
        let slice = state.read(cx).selection_slice().clone();
        let sc = state_notifies.clone();
        let sel_c = selection_notifies.clone();
        vec![
            cx.observe(&state, move |_, _| {
                sc.fetch_add(1, Ordering::SeqCst);
            }),
            cx.observe(&slice, move |_, _| {
                sel_c.fetch_add(1, Ordering::SeqCst);
            }),
        ]
    });

    state_notifies.store(0, Ordering::SeqCst);
    selection_notifies.store(0, Ordering::SeqCst);

    cx.update(|cx| state.update(cx, |state, cx| state.select_tracks(vec![ids[0]], cx)));
    cx.update(|cx| state.update(cx, |state, cx| state.select_tracks(vec![ids[0]], cx))); // identical no-op
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_track_mode(ids[0], crate::state::TrackSelectMode::Replace, cx);
        });
    }); // identical no-op
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_track_mode(ids[1], crate::state::TrackSelectMode::Toggle, cx);
        });
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_track_mode(ids[2], crate::state::TrackSelectMode::Range, cx);
        });
    });

    assert_eq!(
        state_notifies.load(Ordering::SeqCst),
        0,
        "selection changes must emit 0 WorkbenchState notifies"
    );
    assert_eq!(
        selection_notifies.load(Ordering::SeqCst),
        3,
        "expected 3 TrackSelectionSlice notifies (2 identical no-ops skipped)"
    );

    cx.update(|cx| {
        let s = state.read(cx);
        let slice = s.selection_slice().read(cx);
        assert_eq!(s.selected_track_ids(), slice.selected_track_ids());
        assert_eq!(s.active_track_id(), slice.active_track_id());
        assert_eq!(s.selection_revision(), slice.selection_revision());
        assert_eq!(s.selection_summary(), slice.selection_summary());
        assert!(Arc::ptr_eq(
            s.selected_track_id_set(),
            slice.selected_track_id_set()
        ));
    });
}

fn viewer_painted_quads(window: &gpui_kit::Window) -> Vec<gpui_kit::Quad> {
    #[cfg(feature = "gpui-fast")]
    {
        fn collect(scene: &gpui_kit::Scene, out: &mut Vec<gpui_kit::Quad>) {
            out.extend(scene.quads.iter().cloned());
            for frame in &scene.layers.frames {
                if let Some(child) = frame.content.scene() {
                    collect(child, out);
                }
            }
        }
        let mut quads = Vec::new();
        collect(window.painted_scene(), &mut quads);
        quads
    }
    #[cfg(not(feature = "gpui-fast"))]
    {
        window.painted_quads()
    }
}

fn rgba_matches(actual: gpui_kit::Hsla, rgb: u32, alpha: f32) -> bool {
    let expected: gpui_kit::Hsla = gpui_kit::rgb(rgb).opacity(alpha).into();
    (actual.h - expected.h).abs() <= 0.02
        && (actual.s - expected.s).abs() <= 0.02
        && (actual.l - expected.l).abs() <= 0.02
        && (actual.a - expected.a).abs() <= 0.02
}

#[gpui_kit::test]
fn native_image_viewer_root_is_transparent_and_matches_ts_backdrop(cx: &mut TestAppContext) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let expected_native_alpha = if cfg!(any(target_os = "macos", target_os = "windows")) {
        0.24
    } else {
        0.78
    };

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_theme(ThemePreference::Light, cx);
            state.set_native_dialogs_enabled(true);
            state.open_image_viewer(DATA_GIF.into(), "Cover".into(), None, cx);
        });
    });
    cx.run_until_parked();

    let viewer = cx
        .update(|cx| cx.windows().into_iter().find(|window| *window != main))
        .expect("native image viewer window");

    for pref in [ThemePreference::Light, ThemePreference::Dark] {
        cx.update(|cx| {
            state.update(cx, |state, cx| state.set_theme(pref, cx));
        });
        render(cx, viewer);
        cx.update_window(viewer, |_, window, _| {
            let scaled_viewport = Bounds {
                origin: Point::default(),
                size: window.viewport_size(),
            }
            .scale(window.scale_factor());
            let quads = viewer_painted_quads(window);
            let full_viewport_quads = quads
                .iter()
                .filter(|quad| {
                    quad.bounds == scaled_viewport
                        && quad
                            .background
                            .as_solid()
                            .is_some_and(|color| color.a > 0.01)
                })
                .collect::<Vec<_>>();
            assert!(
                !full_viewport_quads
                    .iter()
                    .any(|quad| quad.background.as_solid().is_some_and(|c| c.a >= 0.99)),
                "native image viewer Root must stay transparent in {pref:?}; opaque quads: {full_viewport_quads:?}"
            );
            assert!(
                full_viewport_quads.iter().any(|quad| {
                    quad.background
                        .as_solid()
                        .is_some_and(|color| rgba_matches(color, 0x050505, expected_native_alpha))
                }),
                "native viewer backdrop must match VIEWER_BACKDROP rgb(0x050505) @ {expected_native_alpha}; got {full_viewport_quads:?}"
            );
        })
        .unwrap();
    }

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.close_image_viewer(cx);
            state.set_native_dialogs_enabled(false);
            state.open_image_viewer(DATA_GIF.into(), "Cover".into(), None, cx);
        });
    });
    cx.run_until_parked();
    render(cx, main);
    cx.update_window(main, |_, window, _| {
        let backdrop_bounds = window
            .find("image-viewer")
            .bounds()
            .scale(window.scale_factor());
        let quads = viewer_painted_quads(window);
        assert!(
            quads.iter().any(|quad| {
                quad.bounds == backdrop_bounds
                    && quad
                        .background
                        .as_solid()
                        .is_some_and(|color| rgba_matches(color, 0x050505, 0.78))
            }),
            "in-window fallback viewer must use non-vibrancy VIEWER_BACKDROP scrim rgb(0x050505) @ 0.78"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn cover_art_click_does_not_focus_or_paint_accent_border(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let png = rgba_png(4);
    let hash = rv_db::cover_hash(&png);
    let (app, track_id, audio) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_native_dialogs_enabled(false);
            let app = state.app().clone();
            let audio = app.data_dir().join("cover-click-focus.wav");
            let mut track = sample_wav(&audio, 1, "Cover Click", 60_000);
            track.has_cover = true;
            track.cover_hash = Some(hash.clone());
            let id = seed_one_track(state, cx, track);
            (app, id, audio)
        })
    });
    cache_cover(&app, track_id, &audio, &png, &hash[..16]);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            play_track(state, track_id, cx);
        });
    });
    let _ = settled_player(cx, &state);

    let cover_id = format!("cover-{track_id}-20");
    render(cx, window);
    wait_for_element(cx, window, cover_id.clone());
    cx.update_window(window, |_, window, cx| {
        let cover = window.within("library-plugin-root").find(cover_id.clone());
        assert_ne!(cover.disabled(), Some(true));
        let accent = rv_ui_kit::theme::MonoTheme::resolve(
            state.read(cx).color_theme(),
            state.read(cx).settings().theme,
            state.read(cx).is_dark(),
        )
        .accent;
        let is_accent_border =
            |quad: &gpui_kit::Quad, bounds: gpui_kit::Bounds<gpui_kit::ScaledPixels>| {
                quad.bounds == bounds
                    && (quad.border_color.h - accent.h).abs() <= 0.02
                    && (quad.border_color.s - accent.s).abs() <= 0.02
                    && (quad.border_color.l - accent.l).abs() <= 0.02
                    && (quad.border_color.a - accent.a).abs() <= 0.02
            };
        let cover_bounds = cover.bounds().scale(window.scale_factor());
        let quads_before = viewer_painted_quads(window);
        assert!(
            !quads_before
                .iter()
                .any(|quad| is_accent_border(quad, cover_bounds)),
            "playback cover must not paint an accent border before click"
        );

        window
            .within("library-plugin-root")
            .click(cover_id.clone(), cx);
        assert!(state.read(cx).image_viewer().open);
        assert_ne!(
            window
                .within("library-plugin-root")
                .find(cover_id.clone())
                .focused(),
            Some(true),
            "left-clicking CoverArt must not focus it or trigger an accent border"
        );

        state.update(cx, |state, cx| state.close_image_viewer(cx));
        window.render_frame(cx);
        assert!(!state.read(cx).image_viewer().open);
        assert_ne!(window.find(cover_id.clone()).focused(), Some(true));
        let quads_after = viewer_painted_quads(window);
        assert!(
            !quads_after
                .iter()
                .any(|quad| is_accent_border(quad, cover_bounds)),
            "playback cover must not paint an accent border after click"
        );

        // Keyboard Tab traversal still reaches CoverArt.
        for _ in 0..32 {
            if window.find(cover_id.clone()).focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find(cover_id).focused(), Some(true));
    })
    .unwrap();
}

fn boot_overlay_chat(
    cx: &mut TestAppContext,
) -> (
    gpui_kit::AnyWindowHandle,
    Entity<AppRootView>,
    Entity<WorkbenchState>,
    i64,
) {
    let Boot {
        window,
        view,
        state,
    } = boot_with(cx, BootOptions::NO_BRIDGES);
    let track = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let provider = state
                .app()
                .providers_create(rv_core::CreateProviderInput {
                    kind: rv_core::ProviderKind::Openai,
                    name: "Overlay provider".into(),
                    api_url: Some("http://127.0.0.1:9/v1".into()),
                    models_url: None,
                    openai_api_mode: None,
                    models: Some(vec![rv_core::ProviderModelEntry {
                        id: "gpt-4o-mini".into(),
                        display_name: None,
                        source: rv_core::ModelSource::Manual,
                        supported_reasoning_efforts: Vec::new(),
                        enabled: true,
                    }]),
                    options: None,
                    enabled: Some(true),
                    api_key: Some("fixture-key".into()),
                })
                .unwrap();
            state
                .app()
                .agent_conversation_create(rv_core::CreateConversationInput {
                    provider_id: provider.id,
                    model: Some("gpt-4o-mini".into()),
                    title: Some("Overlay history".into()),
                    worklist_id: Some(None),
                })
                .unwrap();
            let track = sample_track(1, "Overlay track");
            let report = state
                .app()
                .repo()
                .upsert_tracks(std::slice::from_ref(&track))
                .unwrap();
            let id = report.track_ids_by_key[&track.track_key];
            state.add_tracks_to_worklist_now(state.active_worklist_id().unwrap(), vec![id], cx);
            state.reload_tracks_sync(cx);
            let _ = seed_canvas_block(state, CHAT_PLUGIN, cx);
            id
        })
    });
    render(cx, window);
    wait_for_element(cx, window, "composer-editor-slot".into());
    (window, view, state, track)
}

#[gpui_kit::test]
fn slash_skills_settings_dismisses_popover_and_first_escape_closes(cx: &mut TestAppContext) {
    let (handle, _, state, _) = boot_overlay_chat(cx);
    cx.update_window(handle, |_, window, cx| {
        window.click("composer-editor-slot", cx);
        window.input("/", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("chat-skill-popover").visible());
        state.update(cx, |state, cx| {
            state.open_settings(
                crate::state::SettingsTab::Plugin {
                    plugin: CHAT_PLUGIN,
                    page: "skills",
                },
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.find("settings-dialog").visible());
        assert!(window.try_find("chat-skill-popover").is_none());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("escape", cx);
        assert!(window.try_find("settings-dialog").is_none());
        assert!(window.try_find("chat-skill-popover").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_dismisses_each_workbench_overlay_and_preserves_escape(cx: &mut TestAppContext) {
    let (handle, _, state, track) = boot_overlay_chat(cx);
    let row = format!("track-row-{track}");
    for (trigger, overlay) in [
        ("composer-editor-slot", "chat-skill-popover"),
        (
            "chat-plus-trigger",
            "Name(\"chat-plus-trigger\"):dropdown-popover",
        ),
        ("chat-header-history", "chat-history-menu"),
        (
            "chat-model-effort-trigger",
            "Name(\"chat-model-effort-trigger\"):dropdown-popover",
        ),
        (row.as_str(), "library-row-menu-surface"),
    ] {
        cx.update_window(handle, |_, window, cx| {
            if overlay == "library-row-menu-surface" {
                window.right_click(trigger.to_owned(), cx);
            } else {
                window.click(trigger.to_owned(), cx);
            }
            if overlay == "chat-skill-popover" {
                window.input("/", cx);
                window.render_frame(cx);
            }
        })
        .unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find(overlay).visible(), "{trigger}");
            state.update(cx, |state, cx| {
                state.open_settings(crate::state::SettingsTab::Appearance, cx)
            });
            window.render_frame(cx);
            assert!(window.find("settings-dialog").visible());
            assert!(
                window.try_find(overlay).is_none(),
                "{trigger}: {overlay} leaked over Settings"
            );
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find(overlay).is_none(),
                "{trigger}: {overlay} leaked after deferred dismissal"
            );
            assert_eq!(
                window.find("settings-tab-appearance").focused(),
                Some(true),
                "{trigger}: focus left Settings (background trigger focus: {:?})",
                window
                    .try_find(trigger.to_owned())
                    .and_then(|element| element.focused())
            );
            window.press("escape", cx);
            assert!(
                window.try_find("settings-dialog").is_none(),
                "{trigger}: {overlay} blocked Escape"
            );
            assert!(
                window.try_find(overlay).is_none(),
                "{overlay} reopened after Settings closed"
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn slash_picker_ignores_composer_presses_and_dismisses_outside(cx: &mut TestAppContext) {
    let (handle, _, _, _) = boot_overlay_chat(cx);
    for outside in ["library-track-table", "top-titlebar"] {
        cx.update_window(handle, |_, window, cx| {
            window.click("composer-editor-slot", cx);
            window.press(
                if cfg!(target_os = "macos") {
                    "cmd-a"
                } else {
                    "ctrl-a"
                },
                cx,
            );
            window.input("/", cx);
        })
        .unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("chat-skill-popover").visible());
            window.click("composer-editor-slot", cx);
            assert!(window.find("chat-skill-popover").visible());
            window.click(outside, cx);
            assert!(window.try_find("chat-skill-popover").is_none());
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn settings_locale_select_stays_above_modal_and_escapes_before_settings(cx: &mut TestAppContext) {
    let Boot {
        window: handle,
        state,
        ..
    } = boot_with(cx, BootOptions::NO_BRIDGES);
    cx.update_window(handle, |_, window, cx| {
        state.update(cx, |state, cx| {
            state.open_settings(crate::state::SettingsTab::Appearance, cx)
        });
        window.render_frame(cx);
        window.click("settings-locale-trigger", cx);
        window.render_frame(cx);
        assert!(window.find("settings-dialog").visible());
        assert!(window.try_find("settings-locale-en-US").is_some());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-locale-en-US").is_none());
        assert!(window.find("settings-dialog").visible());
        window.press("escape", cx);
        assert!(window.try_find("settings-dialog").is_none());
    })
    .unwrap();
}

fn record_tab_host_events(
    state: &Entity<WorkbenchState>,
    cx: &mut TestAppContext,
) -> (
    std::rc::Rc<std::cell::RefCell<Vec<rv_plugin_api::HostEvent>>>,
    gpui_kit::Subscription,
) {
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let recorded = events.clone();
    let subscription = cx.update(|cx| {
        let host = state.read(cx).plugin_host(None);
        cx.subscribe(&host.services().events(cx), move |_, event, _| {
            let relevant = match event {
                rv_plugin_api::HostEvent::TabVisibilityChanged { tab_id, visibility } => {
                    rv_plugin_api::HostEvent::TabVisibilityChanged {
                        tab_id: tab_id.clone(),
                        visibility: *visibility,
                    }
                }
                rv_plugin_api::HostEvent::TabKeepAliveExpired { tab_id, id } => {
                    rv_plugin_api::HostEvent::TabKeepAliveExpired {
                        tab_id: tab_id.clone(),
                        id: *id,
                    }
                }
                rv_plugin_api::HostEvent::TabDiscarded { tab_id } => {
                    rv_plugin_api::HostEvent::TabDiscarded {
                        tab_id: tab_id.clone(),
                    }
                }
                rv_plugin_api::HostEvent::PlayerChanged(snapshot) => {
                    rv_plugin_api::HostEvent::PlayerChanged(snapshot.clone())
                }
                _ => return,
            };
            recorded.borrow_mut().push(relevant);
        })
    });
    (events, subscription)
}

#[gpui_kit::test]
fn tab_switch_preserves_view_identity_and_emits_visibility_changes(cx: &mut TestAppContext) {
    use rv_plugin_api::{HostEvent, TabVisibility};

    let Boot {
        state,
        view,
        window,
    } = boot_with(cx, BootOptions::NO_BRIDGES);
    let (lyrics, meter) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut workspace = WorkspaceState {
                grid_version: rv_core::CURRENT_GRID_VERSION,
                resize_mode: CanvasResizeMode::FollowNoOverflow,
                fixed_canvas_size: None,
                items: vec![CanvasItem::Group {
                    id: "group-vis".into(),
                    tab_ids: vec!["tab-lyrics".into(), "tab-meter".into()],
                    active_tab_id: "tab-lyrics".into(),
                    rect: GridRect::new(0, 0, 48, 32),
                }],
                tabs: Default::default(),
                active_worklist_id: None,
                main_window_bounds: None,
            };
            workspace.tabs.insert(
                "tab-lyrics".into(),
                TabRecord {
                    id: "tab-lyrics".into(),
                    plugin: "lyrics.live".into(),
                    run_id: "live".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            workspace.tabs.insert(
                "tab-meter".into(),
                TabRecord {
                    id: "tab-meter".into(),
                    plugin: "peak-meter".into(),
                    run_id: "live".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            state.apply_synced_workspace(workspace, "test", cx);
            ("tab-lyrics".to_owned(), "tab-meter".to_owned())
        })
    });
    render(cx, window);
    let lyrics_id = cx.read(|cx| {
        view.read(cx)
            .mounted_view_for_test(&lyrics)
            .unwrap()
            .entity_id()
    });

    let (events, _subscription) = record_tab_host_events(&state, cx);
    cx.update(|cx| state.update(cx, |state, cx| state.activate_canvas_tab(&meter, cx)));
    render(cx, window);
    let tap = cx.read(|cx| state.read(cx).app().transport().audio_tap());
    let meter_id = cx.read(|cx| {
        view.read(cx)
            .mounted_view_for_test(&meter)
            .unwrap()
            .entity_id()
    });
    assert_eq!(tap.active_consumer_count_for_test(), 1);

    for (active, hidden, id, consumers) in [
        (&lyrics, &meter, lyrics_id, 0),
        (&meter, &lyrics, meter_id, 1),
    ] {
        events.borrow_mut().clear();
        cx.update(|cx| state.update(cx, |state, cx| state.activate_canvas_tab(active, cx)));
        render(cx, window);
        cx.read(|cx| {
            assert_eq!(
                view.read(cx)
                    .mounted_view_for_test(active)
                    .unwrap()
                    .entity_id(),
                id
            );
        });
        assert_eq!(tap.active_consumer_count_for_test(), consumers);
        for (tab, expected) in [
            (active, TabVisibility::Visible),
            (hidden, TabVisibility::Hidden),
        ] {
            assert!(events.borrow().iter().any(|event| matches!(event,
                HostEvent::TabVisibilityChanged { tab_id, visibility }
                    if tab_id.as_ref() == tab.as_str() && *visibility == expected
            )));
        }
    }
}

#[gpui_kit::test]
fn keep_alive_heartbeat_renewal_and_stall_expiry(cx: &mut TestAppContext) {
    use rv_plugin_api::HostEvent;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    let Boot {
        state,
        view,
        window,
    } = boot_with(cx, BootOptions::NO_BRIDGES);
    let cancelled = Arc::new(AtomicBool::new(false));
    let (tab, other) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_tab_discard_policy_for_test(crate::canvas::TabDiscardPolicy {
                idle_timeout: Duration::from_secs(1),
                ..Default::default()
            });
            let mut workspace = WorkspaceState {
                grid_version: rv_core::CURRENT_GRID_VERSION,
                resize_mode: CanvasResizeMode::FollowNoOverflow,
                fixed_canvas_size: None,
                items: vec![CanvasItem::Group {
                    id: "group-keepalive".into(),
                    tab_ids: vec!["job-tab".into(), "other-tab".into()],
                    active_tab_id: "job-tab".into(),
                    rect: GridRect::new(0, 0, 48, 32),
                }],
                tabs: Default::default(),
                active_worklist_id: None,
                main_window_bounds: None,
            };
            workspace.tabs.insert(
                "job-tab".into(),
                TabRecord {
                    id: "job-tab".into(),
                    plugin: "transcode.queue".into(),
                    run_id: "queue".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            workspace.tabs.insert(
                "other-tab".into(),
                TabRecord {
                    id: "other-tab".into(),
                    plugin: CHAT_PLUGIN.into(),
                    run_id: "new".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            state.apply_synced_workspace(workspace, "test", cx);
            ("job-tab".to_owned(), "other-tab".to_owned())
        })
    });
    render(cx, window);
    let (events, _subscription) = record_tab_host_events(&state, cx);
    let (lease, task, now) = cx.update(|cx| {
        let host = state.read(cx).plugin_host(None);
        let services = host.services();
        let lease = services.acquire_keep_alive(
            &tab,
            KeepAliveKind::CriticalJob,
            Duration::from_secs(5),
            cx,
        );
        let task = state
            .read(cx)
            .tokio_handle()
            .spawn(std::future::pending::<()>());
        let flag = cancelled.clone();
        services.register_tab_task(
            &tab,
            task.abort_handle(),
            Some(Box::new(move || {
                flag.store(true, Ordering::SeqCst);
            })),
            Some(lease),
            cx,
        );
        state.update(cx, |state, cx| state.activate_canvas_tab(&other, cx));
        assert!(services.renew_keep_alive(lease, DEFAULT_KEEP_ALIVE_TTL, cx));
        (lease, task, Instant::now())
    });

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.sweep_tab_runtime_for_test(now + Duration::from_secs(6), cx)
        })
    });
    cx.read(|cx| {
        assert_eq!(state.read(cx).quit_guard_state(cx).active_long_tasks, 1);
        assert!(view.read(cx).mounted_view_for_test(&tab).is_some());
    });
    assert!(!task.is_finished());
    assert!(!cancelled.load(Ordering::SeqCst));

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.sweep_tab_runtime_for_test(now + DEFAULT_KEEP_ALIVE_TTL, cx)
        })
    });
    assert!(cancelled.load(Ordering::SeqCst));
    crate::test_support::until(cx, |_| task.is_finished());
    assert!(
        futures::FutureExt::now_or_never(task)
            .unwrap()
            .unwrap_err()
            .is_cancelled()
    );
    cx.read(|cx| {
        assert_eq!(state.read(cx).quit_guard_state(cx).active_long_tasks, 0);
        assert!(state.read(cx).workspace().tabs.contains_key(&tab));
        assert!(view.read(cx).mounted_view_for_test(&tab).is_none());
    });
    assert!(events.borrow().iter().any(|event| matches!(event,
        HostEvent::TabKeepAliveExpired { tab_id, id } if tab_id.as_ref() == tab.as_str() && *id == lease
    )));
    assert!(events.borrow().iter().any(|event| matches!(event,
        HostEvent::TabDiscarded { tab_id } if tab_id.as_ref() == tab.as_str()
    )));
}

#[gpui_kit::test]
fn background_auto_discard_idle_timeout_lru_and_exemptions(cx: &mut TestAppContext) {
    use std::time::Instant;

    let Boot {
        state,
        view,
        window,
    } = boot_with(cx, BootOptions::NO_BRIDGES);
    let track = cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_one_track(state, cx, sample_track(1, "Baseline"))
        })
    });
    let config = serde_json::json!({"rangeDb": 48});
    let dirty = "dirty-tab".to_owned();
    let leased = "leased-tab".to_owned();
    let visible = "visible-tab".to_owned();
    let clean: Vec<String> = (0..10).map(|i| format!("clean-{i}")).collect();

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut tab_ids = vec![dirty.clone(), leased.clone()];
            tab_ids.extend(clean.clone());
            tab_ids.push(visible.clone());
            let mut workspace = WorkspaceState {
                grid_version: rv_core::CURRENT_GRID_VERSION,
                resize_mode: CanvasResizeMode::FollowNoOverflow,
                fixed_canvas_size: None,
                items: vec![CanvasItem::Group {
                    id: "group-lru".into(),
                    tab_ids,
                    active_tab_id: dirty.clone(),
                    rect: GridRect::new(0, 0, 48, 32),
                }],
                tabs: Default::default(),
                active_worklist_id: None,
                main_window_bounds: None,
            };
            workspace.tabs.insert(
                dirty.clone(),
                TabRecord {
                    id: dirty.clone(),
                    plugin: PROPERTIES_PLUGIN.into(),
                    run_id: format!("tracks:{track}"),
                    title: None,
                    state: serde_json::json!({
                        "trackIds": [track],
                        "draft": {"trackId": track, "fields": {"TITLE": "Draft"}}
                    }),
                },
            );
            workspace.tabs.insert(
                leased.clone(),
                TabRecord {
                    id: leased.clone(),
                    plugin: "peak-meter".into(),
                    run_id: "leased".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            for tab in &clean {
                workspace.tabs.insert(
                    tab.clone(),
                    TabRecord {
                        id: tab.clone(),
                        plugin: "peak-meter".into(),
                        run_id: tab.clone(),
                        title: None,
                        state: config.clone(),
                    },
                );
            }
            workspace.tabs.insert(
                visible.clone(),
                TabRecord {
                    id: visible.clone(),
                    plugin: "cover-viewer.live".into(),
                    run_id: "live".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            state.apply_synced_workspace(workspace, "test", cx);
        });
    });

    // Activate each tab briefly so GPUI mounts its view into TabRuntime in deterministic LRU order.
    render(cx, window);
    let lease = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.activate_canvas_tab(&leased, cx);
            state.acquire_keep_alive(
                &leased,
                KeepAliveKind::BackgroundWork,
                Duration::from_secs(600),
                cx,
            )
        })
    });
    render(cx, window);
    for tab in &clean {
        cx.update(|cx| state.update(cx, |state, cx| state.activate_canvas_tab(tab, cx)));
        render(cx, window);
    }
    let original_id = cx.read(|cx| {
        view.read(cx)
            .mounted_view_for_test(&clean[2])
            .unwrap()
            .entity_id()
    });
    cx.update(|cx| state.update(cx, |state, cx| state.activate_canvas_tab(&visible, cx)));
    render(cx, window);

    let now = Instant::now();
    let sweep = |cx: &mut TestAppContext, at| {
        cx.update(|cx| state.update(cx, |state, cx| state.sweep_tab_runtime_for_test(at, cx)));
    };
    let live = |cx: &TestAppContext, tab: &str| {
        cx.read(|cx| view.read(cx).mounted_view_for_test(tab).is_some())
    };
    cx.read(|cx| assert!(state.read(cx).tab_dirty(&dirty, cx)));
    sweep(cx, now);
    for (index, tab) in clean.iter().enumerate() {
        assert_eq!(live(cx, tab), index >= 2, "clean tab #{index}");
    }
    assert!(live(cx, &dirty) && live(cx, &leased));
    sweep(cx, now + Duration::from_secs(300));
    assert!(clean.iter().all(|tab| !live(cx, tab)));
    assert!(live(cx, &dirty) && live(cx, &leased) && live(cx, &visible));

    cx.update(|cx| {
        let workbench = state.read(cx);
        let host = workbench.plugin_host(None);
        let mut clean = workbench.workspace().tabs[&dirty].state.clone();
        clean["draft"] = serde_json::Value::Null;
        host.services().set_tab_state(&dirty, clean, cx);
        state.update(cx, |state, cx| state.release_keep_alive(lease, cx));
    });
    cx.read(|cx| assert!(!state.read(cx).tab_dirty(&dirty, cx)));
    sweep(cx, now + Duration::from_secs(301));
    assert!(!live(cx, &dirty) && !live(cx, &leased));
    cx.read(|cx| {
        let tabs = &state.read(cx).workspace().tabs;
        assert!(tabs.contains_key(&dirty) && tabs.contains_key(&leased));
        assert_eq!(tabs[&clean[2]].state, config);
    });
    cx.update(|cx| state.update(cx, |state, cx| state.activate_canvas_tab(&clean[2], cx)));
    render(cx, window);
    cx.read(|cx| {
        assert_ne!(
            view.read(cx)
                .mounted_view_for_test(&clean[2])
                .unwrap()
                .entity_id(),
            original_id,
        )
    });
    cx.update_window(window, |_, window, cx| {
        window.click(format!("peak-meter-{}-config-btn", clean[2]), cx);
        window.render_frame(cx);
        let range_id = format!("peak-meter-{}-opt-range-48", clean[2]);
        let items: Vec<_> = window
            .within("menu-scroll-body")
            .find_all_by_role(gpui_kit::Role::MenuItem)
            .into_iter()
            .map(|el| el.bounds().center())
            .collect();
        for pos in items {
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                    position: pos,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            if window.try_find(range_id.clone()).is_some() {
                break;
            }
        }
        let range_opt = window.find(range_id);
        assert!(
            range_opt.checked() == Some(true) || range_opt.selected() == Some(true),
            "remounted peak meter tab must preserve 48 dB selection"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn mixed_dirty_and_critical_job_close_confirmation(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicBool, Ordering};

    let Boot { state, window, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let cancelled = Arc::new(AtomicBool::new(false));
    let (dirty, job, keeper, task) = cx.update(|cx| {
        let (dirty, job, keeper) = state.update(cx, |state, cx| {
            let track = seed_one_track(state, cx, sample_track(1, "Baseline"));
            let dirty = "dirty-tab".to_owned();
            let job = "job-tab".to_owned();
            let keeper = "keeper-tab".to_owned();
            let mut workspace = WorkspaceState {
                grid_version: rv_core::CURRENT_GRID_VERSION,
                resize_mode: CanvasResizeMode::FollowNoOverflow,
                fixed_canvas_size: None,
                items: vec![
                    CanvasItem::Group {
                        id: "group-close".into(),
                        tab_ids: vec![dirty.clone(), job.clone()],
                        active_tab_id: dirty.clone(),
                        rect: GridRect::new(0, 0, 28, 32),
                    },
                    CanvasItem::Block {
                        id: "item-keeper".into(),
                        tab_id: keeper.clone(),
                        rect: GridRect::new(28, 0, 20, 32),
                    },
                ],
                tabs: Default::default(),
                active_worklist_id: None,
                main_window_bounds: None,
            };
            workspace.tabs.insert(
                dirty.clone(),
                TabRecord {
                    id: dirty.clone(),
                    plugin: PROPERTIES_PLUGIN.into(),
                    run_id: format!("tracks:{track}"),
                    title: None,
                    state: serde_json::json!({"trackIds": [track], "draft": {"trackId": track, "fields": {"TITLE": "Draft"}}}),
                },
            );
            workspace.tabs.insert(
                job.clone(),
                TabRecord {
                    id: job.clone(),
                    plugin: "transcode.queue".into(),
                    run_id: "queue".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            workspace.tabs.insert(
                keeper.clone(),
                TabRecord {
                    id: keeper.clone(),
                    plugin: "cover-viewer.live".into(),
                    run_id: "live".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            state.apply_synced_workspace(workspace, "test", cx);
            (dirty, job, keeper)
        });
        let host = state.read(cx).plugin_host(None);
        let services = host.services();
        let lease = services.acquire_keep_alive(&job, KeepAliveKind::CriticalJob, DEFAULT_KEEP_ALIVE_TTL, cx);
        let task = state.read(cx).tokio_handle().spawn(std::future::pending::<()>());
        let flag = cancelled.clone();
        services.register_tab_task(&job, task.abort_handle(), Some(Box::new(move || {
            flag.store(true, Ordering::SeqCst);
        })), Some(lease), cx);
        (dirty, job, keeper, task)
    });
    cx.update_window(window, |_, window, cx| {
        for (button, should_close) in [
            ("dirty-tab-close-cancel", false),
            ("dirty-tab-close-confirm", true),
        ] {
            state.update(cx, |state, cx| {
                state.set_editing_layout(true, cx);
                state.request_close_canvas_group("group-close", cx);
            });
            window.render_frame(cx);
            let snapshot = state.read(cx);
            assert_eq!(
                window.find("dirty-tab-close-dialog").label(),
                Some(snapshot.t("shell.dock.discardAndCancelJobTitle").as_str())
            );
            assert_eq!(
                window.find("dirty-tab-close-confirm").label(),
                Some(snapshot.t("shell.dock.discardAndCancelJobConfirm").as_str())
            );
            assert!(
                crate::test_support::painted_under(window, "dirty-tab-close-dialog")
                    .contains(&snapshot.t("shell.dock.discardAndCancelJobBody"))
            );
            window.click(button, cx);
            let snapshot = state.read(cx);
            assert_eq!(
                snapshot.workspace().tabs.contains_key(&dirty),
                !should_close
            );
            assert_eq!(snapshot.workspace().tabs.contains_key(&job), !should_close);
            assert_eq!(snapshot.tab_dirty(&dirty, cx), !should_close);
            assert_eq!(
                snapshot.quit_guard_state(cx).active_long_tasks,
                usize::from(!should_close)
            );
            assert_eq!(cancelled.load(Ordering::SeqCst), should_close);
            assert!(snapshot.workspace().tabs.contains_key(&keeper));
        }
    })
    .unwrap();
    crate::test_support::until(cx, |_| task.is_finished());
    assert!(
        futures::FutureExt::now_or_never(task)
            .unwrap()
            .unwrap_err()
            .is_cancelled()
    );
}

#[gpui_kit::test]
fn first_run_welcome_suppresses_workspace_writes_until_blank_preset_and_reenters_from_menu(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot_first_run(cx);
    render(cx, window);

    let picked_theme = ColorThemeId::ALL[1];
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("welcome-walkthrough").visible());
        assert_eq!(
            state.read(cx).shell_route(),
            crate::state::ShellRoute::Welcome
        );
        assert!(!state.read(cx).has_persisted_workspace());
        assert!(
            !state
                .read(cx)
                .app()
                .initial_settings()
                .expect("initial_settings")
                .1,
            "SQLite must not have a persisted workspace row on first run"
        );

        // Step 1 layout invariants:
        // - mode segmented tabs stay right-aligned inside welcome-mode-card (never stretched full width)
        // - trailing arrow sits to the right of the Next button label in LTR
        // - 10 languages form a balanced 5x2 grid
        let mode_card = window.find("welcome-mode-card").bounds();
        let mode_tabs = window.find("welcome-mode-tabs").bounds();
        assert!(
            mode_tabs.size.width < mode_card.size.width * 0.75,
            "welcome-mode-tabs ({:?}) must stay compact inside welcome-mode-card ({:?})",
            mode_tabs.size.width,
            mode_card.size.width
        );
        let next_label = window.find("welcome-next-label").bounds();
        let next_arrow = window.find("welcome-next-arrow").bounds();
        assert!(
            next_arrow.left() >= next_label.right() - px(1.),
            "welcome-next trailing arrow ({next_arrow:?}) must follow label ({next_label:?}) in LTR"
        );
        let mut locale_row_ys: Vec<f32> = Vec::new();
        let mut row_counts: Vec<usize> = Vec::new();
        for locale in rv_core::SUPPORTED_LOCALES {
            let y: f32 = window
                .find(format!("welcome-locale-{}", locale.code()))
                .bounds()
                .origin
                .y
                .into();
            if let Some(idx) = locale_row_ys
                .iter()
                .position(|row_y| (row_y - y).abs() <= 2.0)
            {
                row_counts[idx] += 1;
            } else {
                locale_row_ys.push(y);
                row_counts.push(1);
            }
        }
        assert_eq!(
            row_counts,
            vec![5, 5],
            "welcome-locale-grid must arrange 10 languages in a balanced 5x2 grid"
        );

        // Mutate Step 1 appearance and resize window; no workspace write may occur yet.
        window.click("welcome-mode-light", cx);
        window.click(format!("welcome-theme-{}", picked_theme.as_str()), cx);
        window.click("welcome-locale-zh-Hans", cx);
    })
    .unwrap();

    cx.simulate_window_resize(window, size(px(1080.), px(760.)));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();

    cx.update(|cx| {
        assert!(
            !state
                .read(cx)
                .app()
                .initial_settings()
                .expect("initial_settings after resize")
                .1,
            "resizing during Welcome must not persist a workspace row"
        );
        assert_eq!(state.read(cx).locale(), Locale::ZhHans);
        assert_eq!(state.read(cx).color_theme(), picked_theme);
    });

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("welcome-next", cx);
        window.render_frame(cx);
        assert_eq!(state.read(cx).welcome_step(), 2);
        window.click("welcome-preset-blank", cx);
        window.render_frame(cx);
        assert_eq!(state.read(cx).welcome_preset(), LayoutPresetId::Blank);
        window.click("welcome-confirm", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update(|cx| {
        let workbench = state.read(cx);
        assert_eq!(
            workbench.shell_route(),
            crate::state::ShellRoute::Workbench {
                editing_layout: true
            }
        );
        assert!(workbench.has_persisted_workspace());
        assert!(workbench.workspace().items.is_empty());
        let (persisted, has_ws) = workbench
            .app()
            .initial_settings()
            .expect("initial_settings after Blank completion");
        assert!(has_ws);
        assert!(persisted.settings.workspace.items.is_empty());
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("canvas-empty").visible());
        assert!(window.find("canvas-empty-edit-cta").visible());
    })
    .unwrap();

    // Help -> Welcome Walkthrough re-opens Welcome cleanly at Step 1.
    cx.update(|cx| {
        state.update(cx, |s, cx| {
            s.apply_menu_action(MenuAction::HelpWelcomeWalkthrough, cx)
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            state.read(cx).shell_route(),
            crate::state::ShellRoute::Welcome
        );
        assert_eq!(state.read(cx).welcome_step(), 1);
        assert!(window.find("welcome-walkthrough").visible());
    })
    .unwrap();

    // Ignore boot_first_run_state import warning while proving standalone first-run boot compiles too.
    let standalone = boot_first_run_state(cx, false, |_| {});
    cx.update(|cx| {
        assert_eq!(
            standalone.read(cx).shell_route(),
            crate::state::ShellRoute::Welcome
        );
    });
}

#[gpui_kit::test]
fn edit_mode_60_pointer_move_drag_and_resize_emit_zero_root_and_titlebar_renders(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{
        MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point,
    };

    let Boot {
        window,
        state,
        view,
    } = boot_with(cx, BootOptions::NO_BRIDGES);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut workspace = WorkspaceState {
                grid_version: rv_core::CURRENT_GRID_VERSION,
                resize_mode: CanvasResizeMode::FollowNoOverflow,
                fixed_canvas_size: None,
                items: vec![
                    CanvasItem::Block {
                        id: "b-lib".into(),
                        tab_id: "t-lib".into(),
                        rect: GridRect::new(0, 0, 24, 20),
                    },
                    CanvasItem::Block {
                        id: "b-chat".into(),
                        tab_id: "t-chat".into(),
                        rect: GridRect::new(28, 0, 16, 16),
                    },
                ],
                tabs: Default::default(),
                active_worklist_id: None,
                main_window_bounds: None,
            };
            workspace.tabs.insert(
                "t-lib".into(),
                TabRecord {
                    id: "t-lib".into(),
                    plugin: "library".into(),
                    run_id: "main".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            workspace.tabs.insert(
                "t-chat".into(),
                TabRecord {
                    id: "t-chat".into(),
                    plugin: CHAT_PLUGIN.into(),
                    run_id: "new".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            state.apply_synced_workspace(workspace, "test", cx);
            state.set_editing_layout(true, cx);
        });
    });
    render(cx, window);
    wait_for_element(cx, window, "library-track-table".into());
    cx.run_until_parked();

    // Phase 1: 60 pointer-move drag steps on b-chat handle.
    let drag_start = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("canvas-drag-b-chat").bounds().center()
        })
        .unwrap();

    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: drag_start,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        // Settle the initial focus-blur frame triggered by MouseDown before measuring the 60 moves.
        window.draw(cx).clear(cx);
        let root = view.read(cx);
        let root_before = root.render_count_for_test;
        let titlebar_before = root.titlebar_for_test().read(cx).render_count_for_test;
        let stage_before = root.stage_render_count_for_test(cx);
        for step in 1..=60 {
            let t = step as f32 / 60.0;
            let pos = point(drag_start.x - px(40. * t), drag_start.y + px(140. * t));
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: pos,
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }),
                cx,
            );
            window.draw(cx).clear(cx);
        }
        let root = view.read(cx);
        // `gpui-fast 0.1.23` (`splice.rs` `read_an_offset`) walks ancestors of scroll-offset
        // subtrees at most once per step while retaining sibling views (`0` TopTitlebar renders).
        assert!(
            root.render_count_for_test <= root_before + 60,
            "60 drag move steps must emit at most 1 AppRootView walk per step"
        );
        assert_eq!(
            root.titlebar_for_test().read(cx).render_count_for_test,
            titlebar_before,
            "60 drag move steps must emit 0 TopTitlebar renders"
        );
        assert!(
            root.stage_render_count_for_test(cx) > stage_before,
            "stage must update live across drag steps"
        );
        let live_rect = {
            let slice = state.read(cx).canvas_layout().read(cx);
            slice
                .springboard()
                .read(cx)
                .live_items()
                .iter()
                .find(|item| item.id() == "b-chat")
                .unwrap()
                .rect()
        };
        assert_ne!(live_rect, GridRect::new(28, 0, 16, 16));

        let end_pos = point(drag_start.x - px(40.), drag_start.y + px(140.));
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: end_pos,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();

    // Phase 2: 60 pointer-move resize steps on b-chat SE handle.
    let se_start = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("canvas-resize-b-chat-se").bounds().center()
        })
        .unwrap();

    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: se_start,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.draw(cx).clear(cx);
        let root = view.read(cx);
        let root_before = root.render_count_for_test;
        let titlebar_before = root.titlebar_for_test().read(cx).render_count_for_test;
        let stage_before = root.stage_render_count_for_test(cx);
        for step in 1..=60 {
            let t = step as f32 / 60.0;
            let pos = point(se_start.x + px(80. * t), se_start.y + px(80. * t));
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: pos,
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }),
                cx,
            );
            window.draw(cx).clear(cx);
        }
        let root = view.read(cx);
        assert!(
            root.render_count_for_test <= root_before + 60,
            "60 resize move steps must emit at most 1 AppRootView walk per step"
        );
        assert_eq!(
            root.titlebar_for_test().read(cx).render_count_for_test,
            titlebar_before,
            "60 resize move steps must emit 0 TopTitlebar renders"
        );
        assert!(root.stage_render_count_for_test(cx) > stage_before);

        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: point(se_start.x + px(80.), se_start.y + px(80.)),
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn center_drop_merges_blocks_into_group_and_chip_drag_extracts_and_unwraps(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{
        MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point,
    };

    let Boot { window, state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut workspace = WorkspaceState {
                grid_version: rv_core::CURRENT_GRID_VERSION,
                resize_mode: CanvasResizeMode::FollowNoOverflow,
                fixed_canvas_size: None,
                items: vec![
                    CanvasItem::Block {
                        id: "item-ai".into(),
                        tab_id: "tab-ai".into(),
                        rect: GridRect::new(0, 0, 16, 16),
                    },
                    CanvasItem::Block {
                        id: "item-lyrics".into(),
                        tab_id: "tab-lyrics".into(),
                        rect: GridRect::new(20, 0, 16, 20),
                    },
                ],
                tabs: Default::default(),
                active_worklist_id: None,
                main_window_bounds: None,
            };
            workspace.tabs.insert(
                "tab-ai".into(),
                TabRecord {
                    id: "tab-ai".into(),
                    plugin: CHAT_PLUGIN.into(),
                    run_id: "new".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            workspace.tabs.insert(
                "tab-lyrics".into(),
                TabRecord {
                    id: "tab-lyrics".into(),
                    plugin: "lyrics.live".into(),
                    run_id: "live".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            state.apply_synced_workspace(workspace, "test", cx);
            state.set_editing_layout(true, cx);
        });
    });
    render(cx, window);

    // Drag item-ai into center 50% of item-lyrics to merge into a Group.
    let (ai_drag, lyrics_center) = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            (
                window.find("canvas-drag-item-ai").bounds().center(),
                window.find("canvas-block-item-lyrics").bounds().center(),
            )
        })
        .unwrap();

    // Springboard starts the drag on the drag pill, then routes pointer moves through the
    // interaction shield that only exists once the drag is active — so render between events.
    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: ai_drag,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: lyrics_center,
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();
    // The merge core dwells for 180 ms before locking the merge.
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(220));
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("canvas-merge-ring-item-lyrics").visible());
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: lyrics_center,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();

    let group_id = cx.update(|cx| {
        let items = &state.read(cx).workspace().items;
        assert_eq!(items.len(), 1);
        match &items[0] {
            CanvasItem::Group { id, tab_ids, .. } => {
                assert_eq!(tab_ids, &vec!["tab-lyrics".to_owned(), "tab-ai".to_owned()]);
                id.clone()
            }
            other => panic!("expected merged Group, got {other:?}"),
        }
    });

    // Render merged Group card (34px header), then drag tab-lyrics chip > 8px out to extract and unwrap.
    let chip_center = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let header = window
                .find(format!("canvas-group-{group_id}-header"))
                .bounds();
            assert!(height_near(
                header.size.height,
                rv_core::GROUP_HEADER_HEIGHT_PX as f32
            ));
            window.find("canvas-tab-tab-lyrics").bounds().center()
        })
        .unwrap();

    let extract_step = point(chip_center.x - px(24.), chip_center.y + px(24.));
    let drop_out = point(px(160.), px(200.));
    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: chip_center,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: extract_step,
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: drop_out,
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();
    // Let the reflow debounce settle so the standalone placement is previewed.
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: drop_out,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|cx| {
        let items = &state.read(cx).workspace().items;
        assert_eq!(items.len(), 2);
        assert!(
            items
                .iter()
                .all(|item| matches!(item, CanvasItem::Block { .. })),
            "extracting the 2nd tab must unwrap the 1-tab Group back to frameless Blocks: {items:?}"
        );
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find(format!("canvas-block-{group_id}"))
                .is_some()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn tool_window_dedup_dirty_confirm_true_close_preset_preserve_and_follow_floor_compact(
    cx: &mut TestAppContext,
) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let ids = seed_tracks(&state, cx);

    // 1. Open properties ToolWindow twice for the same track -> deduplicated.
    let prop_tab = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_native_dialogs_enabled(true);
            let first = seed_properties_tab(state, vec![ids[0]], cx);
            let second = seed_properties_tab(state, vec![ids[0]], cx);
            assert_eq!(first, second);
            assert_eq!(state.tool_windows().len(), 1);
            set_test_draft(state, &first, true, cx);
            first
        })
    });
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| cx.windows().len()), 2);

    // 2. Preset switch / ViewResetLayout (in Edit Layout mode) preserves the open dirty ToolWindow intact.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            state.apply_layout_preset(LayoutPresetId::AcousticMastering, cx);
            state.set_editing_layout(true, cx);
            state.apply_menu_action(MenuAction::ViewResetLayout, cx);
            assert_eq!(state.tool_windows().len(), 1);
            assert!(state.tab_dirty(&prop_tab, cx));
        });
    });
    cx.run_until_parked();

    // 3. Cmd+W on ToolWindow shows discard confirmation; cancel keeps it, confirm truly destroys it.
    let tool_window = cx
        .update(|cx| cx.windows().into_iter().find(|&w| w != main))
        .expect("tool window");
    cx.update_window(tool_window, |_, window, cx| {
        window.activate_window();
        window.render_frame(cx);
    })
    .unwrap();
    cx.dispatch_action(tool_window, actions::CloseWindow);
    render(cx, tool_window);
    cx.update_window(tool_window, |_, window, cx| {
        assert!(window.find("tool-window-discard-dialog").visible());
        window.click("tool-window-discard-cancel", cx);
        window.render_frame(cx);
        assert!(window.try_find("tool-window-discard-dialog").is_none());
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| state.read(cx).tool_windows().len()), 1);

    cx.dispatch_action(tool_window, actions::CloseWindow);
    render(cx, tool_window);
    cx.update_window(tool_window, |_, window, cx| {
        window.click("tool-window-discard-confirm", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let workbench = state.read(cx);
        assert!(workbench.tool_windows().is_empty());
        assert!(!workbench.workspace().tabs.contains_key(&prop_tab));
        assert!(!cx.windows().contains(&tool_window));
    });

    // 4. FixedScroll -> FollowNoOverflow compacts off-screen blocks inside 48x32 and enforces min bounds without loops.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut workspace = WorkspaceState {
                grid_version: rv_core::CURRENT_GRID_VERSION,
                resize_mode: CanvasResizeMode::FixedScroll,
                fixed_canvas_size: Some(rv_core::CanvasSizePx {
                    width: 2400,
                    height: 1600,
                }),
                items: vec![
                    CanvasItem::Block {
                        id: "off-1".into(),
                        tab_id: "tab-lib".into(),
                        rect: GridRect::new(52, 0, 24, 20),
                    },
                    CanvasItem::Block {
                        id: "off-2".into(),
                        tab_id: "tab-chat".into(),
                        rect: GridRect::new(0, 36, 16, 16),
                    },
                ],
                tabs: Default::default(),
                active_worklist_id: None,
                main_window_bounds: None,
            };
            workspace.tabs.insert(
                "tab-lib".into(),
                TabRecord {
                    id: "tab-lib".into(),
                    plugin: "library".into(),
                    run_id: "main".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            workspace.tabs.insert(
                "tab-chat".into(),
                TabRecord {
                    id: "tab-chat".into(),
                    plugin: CHAT_PLUGIN.into(),
                    run_id: "new".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            state.apply_synced_workspace(workspace, "test", cx);
            state.set_editing_layout(true, cx);
            state.toggle_canvas_resize_mode(cx);
            state.set_editing_layout(false, cx);
            assert_eq!(
                state.workspace().resize_mode,
                CanvasResizeMode::FollowNoOverflow
            );
            for item in &state.workspace().items {
                let r = item.rect();
                assert!(
                    r.col + r.col_span <= rv_core::GRID_COLS
                        && r.row + r.row_span <= rv_core::GRID_ROWS,
                    "compacted item escaped 48x32 grid: {r:?}"
                );
            }
        });
    });

    // Narrow resize below FollowNoOverflow floor clamps without re-entrant panics or loops.
    cx.simulate_window_resize(main, size(px(360.), px(280.)));
    cx.run_until_parked();
    render(cx, main);
    cx.update(|cx| {
        let slice = state.read(cx).canvas_layout().read(cx);
        assert!(slice.min_stage_px.width >= rv_core::MIN_STAGE_WIDTH);
        assert!(slice.min_stage_px.height >= rv_core::MIN_STAGE_HEIGHT);
        assert!(slice.min_window_px.0 >= rv_core::MIN_WINDOW_WIDTH as f32);
        assert!(slice.min_window_px.1 >= rv_core::MIN_WINDOW_HEIGHT as f32);
    });
}

#[gpui_kit::test]
fn headless_command_center_play_global_space_toggle_and_transcode_pill_without_library_or_player(
    cx: &mut TestAppContext,
) {
    use rv_audio::PlayerStatus;

    let Boot { window, state, .. } = boot(cx);
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let dir = state.app().data_dir().to_owned();
            [("Alpha", 1), ("Bravo", 2)].map(|(title, index)| {
                let row = sample_wav(&dir.join(format!("{title}.wav")), index, title, 60_000);
                seed_one_track(state, cx, row)
            })
        })
    });

    // Test both Blank (no library, no player) and PureListening (no library) layouts.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_playback_mode(PlaybackMode::RepeatOne, cx);
            state.set_editing_layout(true, cx);
            state.apply_layout_preset(LayoutPresetId::Blank, cx);
            state.set_editing_layout(false, cx);
            assert!(!state.is_entry_mounted("library"));
            assert!(!state.is_entry_mounted("player"));
            assert!(!state.is_menu_action_enabled(MenuAction::WorklistNew));
            state.open_command_center(crate::state::CommandCenterMode::Search, cx);
            state.set_command_center_query("Alpha".into(), cx);
        });
    });
    wait_for_element(cx, window, format!("command-track-{}", ids[0]));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.press("enter", cx);
    })
    .unwrap();
    let playing = settled_player(cx, &state);
    assert_eq!(playing.track_id, Some(ids[0]));
    assert_eq!(playing.status, PlayerStatus::Playing);

    // Global Spacebar toggles playback cleanly without library/player mounted.
    cx.dispatch_action(window, actions::SpacebarPlaybackToggle);
    assert_eq!(settled_player(cx, &state).status, PlayerStatus::Paused);
    cx.dispatch_action(window, actions::SpacebarPlaybackToggle);
    assert_eq!(settled_player(cx, &state).status, PlayerStatus::Playing);

    // Transcode progress strictly belongs to rv-plugin-transcode, never a titlebar pill.
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("titlebar-transcode-pill").is_none());
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            state.apply_layout_preset(LayoutPresetId::PureListening, cx);
            state.set_transcode_jobs_for_test(
                vec![rv_app::TranscodeJobRecord {
                    job_id: 1,
                    preset_id: rv_core::TranscodePresetId::Flac,
                    dest_dir: None,
                    conflict_policy: Default::default(),
                    preset_config: None,
                    worklist_id: None,
                    track_ids: vec![ids[0], ids[1]],
                    mastering: Default::default(),
                    phase: rv_app::TranscodeJobPhase::Running {
                        processed: 1,
                        total: 2,
                        current_path: None,
                    },
                }],
                cx,
            );
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("titlebar-transcode-pill").is_none());
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.apply_backend_event_for_test(
                BackendEvent::TranscodeQueueChanged(rv_core::TranscodeQueueChangedPayload {}),
                cx,
            );
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("titlebar-transcode-pill").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn tool_window_renders_40px_titlebar_updates_window_title_and_centers_first_open(
    cx: &mut TestAppContext,
) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let ids = seed_tracks(&state, cx);

    // 1. First-time ToolWindow has no hardcoded (160, 120) origin and centers with entry default_size.
    let prop_tab = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_native_dialogs_enabled(false);
            let run_id = rv_core::canonical_tracks_run_id(&[ids[0]]).unwrap();
            state.open_tool_window_for_tab(
                PROPERTIES_PLUGIN,
                rv_plugin_api::LaunchPlan {
                    run_id,
                    state: encode_state(&PropertiesTabState {
                        track_ids: vec![ids[0]],
                        worklist_id: state.active_worklist_id(),
                        ..Default::default()
                    }),
                    title: None,
                },
                None,
                None,
                size(px(680.), px(560.)),
                cx,
            )
        })
    });
    let wid = cx.update(|cx| state.read(cx).tool_window_id_for_tab(&prop_tab).unwrap());
    cx.update(|cx| {
        let (saved_bounds, saved_display, default_size) =
            state.read(cx).tool_window_default_or_saved_bounds(&wid, cx);
        assert!(
            saved_bounds.is_none(),
            "first-time ToolWindow must not hardcode (160, 120): {saved_bounds:?}"
        );
        assert!(saved_display.is_none());
        assert_eq!(default_size, size(px(680.), px(560.)));
    });
    cx.update(|cx| {
        state.update(cx, |state, _| state.set_native_dialogs_enabled(true));
        crate::app::reconcile_shell_windows(&state, cx);
    });
    cx.run_until_parked();

    let tool_window = cx
        .update(|cx| cx.windows().into_iter().find(|&w| w != main))
        .expect("tool window");
    cx.update_window(tool_window, |_, window, cx| {
        if let Some(display) = window.display(cx) {
            let visible = display.visible_bounds();
            let bounds = window.window_bounds().get_bounds();
            assert!((bounds.center().x - visible.center().x).abs() <= px(2.));
            assert!((bounds.center().y - visible.center().y).abs() <= px(2.));
            assert_eq!(bounds.size, size(px(680.), px(560.)));
        }
    })
    .unwrap();

    // 2. Properties ToolWindow falls back to "Properties" when tab.title is None and updates
    // window title and #tool-window-title dynamically when tab title resolves to "Alpha",
    // and ToolWindowView mounts a 40px titlebar header above the body.
    render(cx, tool_window);
    cx.run_until_parked();
    cx.update(|cx| {
        state
            .read(cx)
            .plugin_host(None)
            .services()
            .set_tab_title(&prop_tab, None, cx);
    });
    render(cx, tool_window);
    assert_eq!(
        gpui_kit::VisualTestContext::from_window(tool_window, cx)
            .window_title()
            .as_deref(),
        Some("Properties")
    );
    cx.update(|cx| {
        state.read(cx).plugin_host(None).services().set_tab_title(
            &prop_tab,
            Some("Alpha".into()),
            cx,
        );
    });
    render(cx, tool_window);
    cx.run_until_parked();
    render(cx, tool_window);
    let track_title = gpui_kit::VisualTestContext::from_window(tool_window, cx).window_title();
    assert_eq!(track_title.as_deref(), Some("Alpha"));

    cx.update_window(tool_window, |_, window, cx| {
        window.render_frame(cx);
        let root_bounds = window.find(format!("tool-window-{wid}")).bounds();
        let titlebar = window.find("tool-window-titlebar").bounds();
        let title_el = window.find("tool-window-title");
        let body = window.find("tool-window-body").bounds();
        assert!(height_near(
            titlebar.size.height,
            rv_core::TOP_BAR_HEIGHT as f32
        ));
        assert!(height_near(body.top(), titlebar.bottom().as_f32()));
        assert!(height_near(body.bottom(), root_bounds.bottom().as_f32()));
        assert_eq!(title_el.label(), Some("Alpha"));
        let pane_size = state
            .read(cx)
            .tool_window_pane_size(&prop_tab, window, cx)
            .expect("tool window pane size");
        assert!(height_near(
            pane_size.height,
            window.viewport_size().height.as_f32() - rv_core::TOP_BAR_HEIGHT as f32
        ));
        if rv_core::current_platform() == SupportedPlatform::Darwin {
            assert!(
                title_el.bounds().left() >= px(rv_core::MAC_TRAFFIC_LIGHTS_INSET_PX as f32),
                "macOS ToolWindow title {:?} must clear traffic lights",
                title_el.bounds()
            );
        }
    })
    .unwrap();

    // Opening a locale-backed ToolWindow (transcode.dispatch with title: None) sets initial localized title
    // and updates both native window_title and #tool-window-title when Locale changes from EnUs to ZhHans.
    let dispatch_tab = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_tool_window_for_tab(
                rv_plugin_transcode::DISPATCH_ENTRY,
                rv_plugin_api::LaunchPlan {
                    run_id: "dispatch".into(),
                    state: encode_state(&rv_plugin_transcode::TranscodeDispatchState {
                        preset_id: rv_core::TranscodePresetId::default(),
                        dest_dir: String::new(),
                        target_track_ids: vec![ids[0]],
                        worklist_id: state.active_worklist_id(),
                        mastering: Default::default(),
                        mastering_open: false,
                        ..Default::default()
                    }),
                    title: None,
                },
                None,
                None,
                size(px(520.), px(440.)),
                cx,
            )
        })
    });
    cx.run_until_parked();
    let dispatch_window = cx
        .update(|cx| {
            cx.windows()
                .into_iter()
                .find(|&w| w != main && w != tool_window)
        })
        .expect("dispatch tool window");
    let expected_en = cx.update(|cx| state.read(cx).t("transcode.dispatch.name"));
    let dispatch_en_title =
        gpui_kit::VisualTestContext::from_window(dispatch_window, cx).window_title();
    assert_eq!(dispatch_en_title.as_deref(), Some(expected_en.as_str()));

    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_locale(Locale::ZhHans, cx));
    });
    render(cx, dispatch_window);
    let expected_zh = cx.update(|cx| state.read(cx).t("transcode.dispatch.name"));
    assert_ne!(expected_zh, expected_en);
    let zh_title = gpui_kit::VisualTestContext::from_window(dispatch_window, cx).window_title();
    assert_eq!(zh_title.as_deref(), Some(expected_zh.as_str()));
    cx.update_window(dispatch_window, |_, window, _cx| {
        assert_eq!(
            window.find("tool-window-title").label(),
            Some(expected_zh.as_str())
        );
        let _ = dispatch_tab;
    })
    .unwrap();
    let dispatch_wid = cx.update(|cx| {
        state
            .read(cx)
            .tool_window_id_for_tab(&dispatch_tab)
            .unwrap()
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_locale(Locale::EnUs, cx);
            state.finish_close_tool_window(&dispatch_wid, cx);
        });
    });
    let _ = dispatch_window.update(cx, |_, window, _| window.remove_window());
    cx.run_until_parked();

    // 3. Client caption controls work in LTR and RTL (ar) inside tool-window-titlebar.
    enable_client_caption(cx, tool_window);
    for locale in [Locale::EnUs, Locale::Ar] {
        cx.update(|cx| state.update(cx, |state, cx| state.set_locale(locale, cx)));
        cx.update_window(tool_window, |_, window, cx| {
            window.render_frame(cx);
            let titlebar = window.find("tool-window-titlebar").bounds();
            let title_bounds = window.find("tool-window-title").bounds();
            let caption = window.find("client-caption-controls").bounds();
            assert!(caption.left() >= titlebar.left() && caption.right() <= titlebar.right());
            if locale == Locale::Ar {
                assert!(caption.right() <= title_bounds.left());
            } else {
                assert!(title_bounds.right() <= caption.left());
            }
        })
        .unwrap();
    }

    // Dirty draft blocks caption-close with discard confirmation; clean closes cleanly.
    cx.update(|cx| {
        state.update(cx, |state, cx| set_test_draft(state, &prop_tab, true, cx));
    });
    cx.update_window(tool_window, |_, window, cx| {
        window.render_frame(cx);
        window.click("caption-close", cx);
        window.render_frame(cx);
        assert!(window.find("tool-window-discard-dialog").visible());
        window.click("tool-window-discard-cancel", cx);
        window.render_frame(cx);
        assert!(window.try_find("tool-window-discard-dialog").is_none());
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| set_test_draft(state, &prop_tab, false, cx));
    });
    cx.update_window(tool_window, |_, window, cx| {
        window.render_frame(cx);
        window.click("caption-close", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.update(|cx| !cx.windows().contains(&tool_window)));
}

#[gpui_kit::test]
fn canvas_block_opened_from_normal_mode_stays_in_normal_mode(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    let initial_items = cx.read(|cx| state.read(cx).workspace().items.clone());

    // 1. Opening an already-mounted entry via launch_default_entry opens a standalone ToolWindow
    //    without altering the main canvas layout or entering Edit Mode.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert!(!state.is_editing_layout());
            assert!(state.is_entry_mounted("lyrics.live"));
            state.launch_default_entry("lyrics.live", None, cx);
            assert_eq!(
                state.shell_route(),
                crate::state::ShellRoute::Workbench {
                    editing_layout: false
                }
            );
            assert!(
                state
                    .tool_windows()
                    .values()
                    .any(|tw| tw.entry_id == "lyrics.live")
            );
            assert_eq!(state.workspace().items, initial_items);
        });
    });

    // 2. OpenPlugin action for an unmounted CanvasBlock opens a standalone ToolWindow and leaves
    //    the main canvas layout untouched in Normal Mode.
    cx.update(|cx| {
        state.update(cx, |state, _| {
            assert!(!state.is_entry_mounted("peak-meter"));
        });
    });
    cx.dispatch_action(
        window,
        actions::OpenPlugin {
            plugin: "peak-meter".into(),
        },
    );
    render(cx, window);
    cx.update(|cx| {
        let workbench = state.read(cx);
        assert!(!workbench.is_entry_mounted("peak-meter"));
        assert!(
            workbench
                .tool_windows()
                .values()
                .any(|tw| tw.entry_id == "peak-meter")
        );
        assert_eq!(workbench.workspace().items, initial_items);
        assert_eq!(
            workbench.shell_route(),
            crate::state::ShellRoute::Workbench {
                editing_layout: false
            }
        );
    });

    // 3. In PureListening, launching transcode.queue opens a standalone ToolWindow with zero canvas change.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            state.apply_layout_preset(LayoutPresetId::PureListening, cx);
            assert!(!state.is_editing_layout());
            assert!(!state.is_entry_mounted("transcode.queue"));
            state.set_transcode_jobs_for_test(
                vec![rv_app::TranscodeJobRecord {
                    job_id: 7,
                    preset_id: rv_core::TranscodePresetId::Flac,
                    dest_dir: None,
                    conflict_policy: Default::default(),
                    preset_config: None,
                    worklist_id: None,
                    track_ids: vec![ids[0]],
                    mastering: Default::default(),
                    phase: rv_app::TranscodeJobPhase::Running {
                        processed: 0,
                        total: 1,
                        current_path: None,
                    },
                }],
                cx,
            );
            let before_pure = state.workspace().items.clone();
            state.launch_default_entry("transcode.queue", None, cx);
            assert_eq!(state.workspace().items, before_pure);
        });
    });
    render(cx, window);
    cx.update(|cx| {
        let workbench = state.read(cx);
        assert!(!workbench.is_entry_mounted("transcode.queue"));
        assert!(
            workbench
                .tool_windows()
                .values()
                .any(|tw| tw.entry_id == "transcode.queue")
        );
        assert_eq!(
            workbench.shell_route(),
            crate::state::ShellRoute::Workbench {
                editing_layout: false
            }
        );
    });

    // 4. CommandCenter OpenPlugin for unmounted cover-viewer.live opens a standalone ToolWindow too.
    let before_items = cx.read(|cx| state.read(cx).workspace().items.clone());
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_editing_layout(false, cx);
            assert!(!state.is_editing_layout());
            assert!(!state.is_entry_mounted("cover-viewer.live"));
            state.open_command_center(crate::state::CommandCenterMode::Command, cx);
            let cmd_label = state.t("coverViewer.command.open");
            state.set_command_center_query(format!(">{cmd_label}"), cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update(|cx| {
        let workbench = state.read(cx);
        assert!(!workbench.is_entry_mounted("cover-viewer.live"));
        assert!(
            workbench
                .tool_windows()
                .values()
                .any(|tw| tw.entry_id == "cover-viewer.live")
        );
        assert_eq!(workbench.workspace().items, before_items);
        assert_eq!(
            workbench.shell_route(),
            crate::state::ShellRoute::Workbench {
                editing_layout: false
            }
        );
    });
}

#[gpui_kit::test]
fn layout_mutations_are_hard_locked_outside_edit_mode(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    render(cx, window);

    let (snapshot_items, snapshot_tabs, group_id, group_tab_id, block_tab_id) = cx.read(|cx| {
        let s = state.read(cx);
        let ws = s.workspace();
        let group = ws
            .items
            .iter()
            .find(|i| matches!(i, rv_core::CanvasItem::Group { .. }))
            .expect("classic workbench group");
        let block = ws
            .items
            .iter()
            .find(|i| matches!(i, rv_core::CanvasItem::Block { .. }))
            .expect("classic workbench block");
        (
            ws.items.clone(),
            ws.tabs.clone(),
            group.id().to_owned(),
            group.active_tab_id().to_owned(),
            block.active_tab_id().to_owned(),
        )
    });

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert!(!state.is_editing_layout());
            assert!(!state.is_menu_action_enabled(MenuAction::ViewResetLayout));

            // Every canvas layout mutation must be a strict no-op outside Edit Mode.
            assert!(state.add_canvas_block("peak-meter", cx).is_none());
            state.commit_canvas_items(Vec::new(), cx);
            state.close_canvas_tabs_by_id(std::slice::from_ref(&block_tab_id), cx);
            state.request_close_canvas_group(&group_id, cx);
            state.request_remove_canvas_tab(group_tab_id.clone(), cx);
            state.ungroup_canvas_group(&group_id, cx);
            state.toggle_canvas_resize_mode(cx);
            state.apply_layout_preset(LayoutPresetId::Blank, cx);
            state.reset_workspace_layout(cx);
            state.apply_menu_action(MenuAction::ViewResetLayout, cx);

            let ws = state.workspace();
            assert_eq!(ws.items, snapshot_items);
            assert_eq!(ws.tabs, snapshot_tabs);
            assert_eq!(ws.resize_mode, CanvasResizeMode::FollowNoOverflow);
            assert!(!state.is_editing_layout());

            // Switching tabs inside an existing group and opening standalone ToolWindows remain allowed.
            let second_tab = ws
                .items
                .iter()
                .find_map(|item| match item {
                    rv_core::CanvasItem::Group { id, tab_ids, .. } if id == &group_id => {
                        tab_ids.get(1).cloned()
                    }
                    _ => None,
                })
                .expect("second tab in group");
            state.activate_canvas_tab(&second_tab, cx);
            assert_ne!(
                state
                    .workspace()
                    .items
                    .iter()
                    .find(|i| i.id() == group_id)
                    .unwrap()
                    .active_tab_id(),
                group_tab_id
            );

            // Entering Edit Mode unlocks layout mutations.
            state.set_editing_layout(true, cx);
            assert!(state.is_menu_action_enabled(MenuAction::ViewResetLayout));
            state.toggle_canvas_resize_mode(cx);
            assert_eq!(state.workspace().resize_mode, CanvasResizeMode::FixedScroll);
            state.apply_layout_preset(LayoutPresetId::Blank, cx);
            assert!(state.workspace().items.is_empty());
        });
    });
}

#[gpui_kit::test]
fn rtl_extract_group_tab_merge_hit_tests_mirrored_target(cx: &mut TestAppContext) {
    use gpui_kit::{
        MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point,
    };

    let Boot { window, state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_locale(Locale::Ar, cx);
            let mut workspace = WorkspaceState {
                grid_version: rv_core::CURRENT_GRID_VERSION,
                resize_mode: CanvasResizeMode::FollowNoOverflow,
                fixed_canvas_size: None,
                items: vec![
                    CanvasItem::Group {
                        id: "group-rtl".into(),
                        tab_ids: vec!["tab-chat".into(), "tab-lyrics".into()],
                        active_tab_id: "tab-lyrics".into(),
                        rect: GridRect::new(0, 0, 20, 20),
                    },
                    CanvasItem::Block {
                        id: "target-spec".into(),
                        tab_id: "tab-spec".into(),
                        rect: GridRect::new(24, 0, 20, 20),
                    },
                ],
                tabs: Default::default(),
                active_worklist_id: None,
                main_window_bounds: None,
            };
            workspace.tabs.insert(
                "tab-chat".into(),
                TabRecord {
                    id: "tab-chat".into(),
                    plugin: CHAT_PLUGIN.into(),
                    run_id: "new".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            workspace.tabs.insert(
                "tab-lyrics".into(),
                TabRecord {
                    id: "tab-lyrics".into(),
                    plugin: "lyrics.live".into(),
                    run_id: "live".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            workspace.tabs.insert(
                "tab-spec".into(),
                TabRecord {
                    id: "tab-spec".into(),
                    plugin: "spectrogram.live".into(),
                    run_id: "live".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            state.apply_synced_workspace(workspace, "test", cx);
            state.set_editing_layout(true, cx);
        });
    });
    render(cx, window);

    let (chip_center, target_center) = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let group_bounds = window.find("canvas-group-group-rtl").bounds();
            let target_bounds = window.find("canvas-block-target-spec").bounds();
            assert!(
                target_bounds.right() <= group_bounds.left(),
                "RTL layout must place grid col 24..44 to the physical left of col 0..20"
            );
            (
                window.find("canvas-tab-tab-lyrics").bounds().center(),
                target_bounds.center(),
            )
        })
        .unwrap();

    // Drag >8px first to trigger tab extraction, then move onto target-spec's center in RTL.
    let extract_step = point(chip_center.x - px(24.), chip_center.y + px(24.));
    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: chip_center,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: extract_step,
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: target_center,
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(220));
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.find("canvas-merge-ring-target-spec").visible(),
            "RTL ExtractGroupTab must hit-test mirrored target-spec center"
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: target_center,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|cx| {
        let items = &state.read(cx).workspace().items;
        assert_eq!(items.len(), 2);
        let group = items
            .iter()
            .find(|item| item.id() == "target-spec")
            .expect("target-spec merged group");
        assert_eq!(
            group.tab_ids(),
            &["tab-spec".to_owned(), "tab-lyrics".to_owned()]
        );
        let unwrapped = items
            .iter()
            .find(|item| item.id() == "group-rtl")
            .expect("group-rtl unwrapped block");
        assert!(matches!(unwrapped, CanvasItem::Block { tab_id, .. } if tab_id == "tab-chat"));
    });
}

#[gpui_kit::test]
fn follow_no_overflow_shrink_below_floor_never_fights_window_and_scrolls_gracefully(
    cx: &mut TestAppContext,
) {
    let min_stage = rv_core::CanvasSizePx {
        width: 684,
        height: 502,
    };
    assert_eq!(
        crate::canvas::layout_slice::compute_min_window_px(
            min_stage,
            CanvasResizeMode::FollowNoOverflow,
            0.0,
        ),
        (684.0, 566.0)
    );
    assert_eq!(
        crate::canvas::layout_slice::compute_min_window_px(
            min_stage,
            CanvasResizeMode::FollowNoOverflow,
            28.0,
        ),
        (684.0, 594.0)
    );

    let Boot { window, state, .. } = boot(cx);
    render(cx, window);

    let (min_w, min_h) = cx.update(|cx| state.read(cx).canvas_layout().read(cx).min_window_px);
    let expected_min_h = 390.0 + crate::menu::IN_WINDOW_MENU_HEIGHT;
    assert!(
        (min_w - 596.0).abs() < 0.5 && (min_h - expected_min_h).abs() < 0.5,
        "ClassicWorkbench tight DAG min_window_px should be (596, {expected_min_h}), got ({min_w}, {min_h})"
    );

    // Compact height (1280 x 420) fits cleanly below old uniform 528px floor without clipping player bar.
    let compact_h = 420.0 + crate::menu::IN_WINDOW_MENU_HEIGHT;
    cx.simulate_window_resize(window, size(px(1280.), px(compact_h)));
    render(cx, window);
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let vp = window.viewport_size();
        assert!(
            (f32::from(vp.height) - compact_h).abs() < 1.0,
            "compact height {compact_h} must not be forced back up, got {vp:?}"
        );
        let player = window.find("canvas-block-preset-classic-player").bounds();
        assert!(
            f32::from(player.size.height) >= 55.5,
            "player bar must keep 56px floor, got {player:?}"
        );
        assert!(
            f32::from(player.bottom()) <= compact_h - 5.0,
            "player bar must remain unclipped inside viewport, got {player:?}"
        );
    })
    .unwrap();

    // Shrinking below `min_window_px` must NEVER fight the OS window border via `window.resize`
    // (which caused 60-120 Hz tug-of-war jitter on macOS). Instead the window stays at the user's
    // requested size while the stage holds `min_stage_px` and enables temporary overflow scroll.
    for shrink in [size(px(360.), px(280.)), size(px(360.), px(260.))] {
        cx.simulate_window_resize(window, shrink);
        render(cx, window);
        cx.run_until_parked();
        let after = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let player = window.find("canvas-block-preset-classic-player").bounds();
                assert!(
                    f32::from(player.size.height) >= 55.5,
                    "player bar must keep 56px floor under sub-floor scroll, got {player:?}"
                );
                window.window_bounds().get_bounds().size
            })
            .unwrap();
        assert!(
            (f32::from(after.width) - f32::from(shrink.width)).abs() < 1.0
                && (f32::from(after.height) - f32::from(shrink.height)).abs() < 1.0,
            "sub-floor shrink must not call window.resize back up ({shrink:?} -> {after:?})"
        );
        cx.update(|cx| {
            let slice = state.read(cx).canvas_layout().read(cx);
            assert!(
                slice.live_stage_px.width >= slice.min_stage_px.width
                    && slice.live_stage_px.height >= slice.min_stage_px.height,
                "live stage must hold min_stage_px without crushing blocks"
            );
            assert!(
                slice.springboard().read(cx).overflows_viewport(),
                "sub-floor viewport must activate temporary overflow scroll"
            );
        });
    }

    // Widening back above `min_window_px` returns cleanly to zero-overflow FollowNoOverflow.
    cx.simulate_window_resize(window, size(px(900.), px(600.)));
    render(cx, window);
    cx.run_until_parked();
    cx.update(|cx| {
        let slice = state.read(cx).canvas_layout().read(cx);
        assert!(
            !slice.springboard().read(cx).overflows_viewport(),
            "widening above min_window_px must clear overflow scroll"
        );
    });

    // FixedScroll -> FollowNoOverflow validates against current viewport stage size, not fixed_canvas_size.
    cx.simulate_window_resize(window, size(px(380.), px(300.)));
    render(cx, window);
    cx.run_until_parked();
    render(cx, window);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut workspace = WorkspaceState {
                grid_version: rv_core::CURRENT_GRID_VERSION,
                resize_mode: CanvasResizeMode::FixedScroll,
                fixed_canvas_size: Some(rv_core::CanvasSizePx {
                    width: 2400,
                    height: 1600,
                }),
                items: vec![
                    CanvasItem::Block {
                        id: "b1".into(),
                        tab_id: "t-lib".into(),
                        rect: GridRect::new(0, 0, 24, 16),
                    },
                    CanvasItem::Block {
                        id: "b2".into(),
                        tab_id: "t-chat".into(),
                        rect: GridRect::new(24, 0, 24, 16),
                    },
                    CanvasItem::Block {
                        id: "b3".into(),
                        tab_id: "t-spec".into(),
                        rect: GridRect::new(0, 16, 24, 16),
                    },
                    CanvasItem::Block {
                        id: "b4".into(),
                        tab_id: "t-trans".into(),
                        rect: GridRect::new(24, 16, 24, 16),
                    },
                ],
                tabs: Default::default(),
                active_worklist_id: None,
                main_window_bounds: None,
            };
            workspace.tabs.insert(
                "t-lib".into(),
                TabRecord {
                    id: "t-lib".into(),
                    plugin: "library".into(),
                    run_id: "main".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            workspace.tabs.insert(
                "t-chat".into(),
                TabRecord {
                    id: "t-chat".into(),
                    plugin: CHAT_PLUGIN.into(),
                    run_id: "new".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            workspace.tabs.insert(
                "t-spec".into(),
                TabRecord {
                    id: "t-spec".into(),
                    plugin: "spectrogram.live".into(),
                    run_id: "live".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            workspace.tabs.insert(
                "t-trans".into(),
                TabRecord {
                    id: "t-trans".into(),
                    plugin: "transcode.queue".into(),
                    run_id: "queue".into(),
                    title: None,
                    state: serde_json::Value::Null,
                },
            );
            state.apply_synced_workspace(workspace, "test", cx);
            // Total required stage height (16 rows with 220px library/chat/spec on top & 140px transcode below = ~900px)
            // fits in 2400x1600 fixed_canvas_size, but NOT in 800x600 viewport -> must block cleanly!
            state.set_editing_layout(true, cx);
            let before_toasts = state.toasts().len();
            state.toggle_canvas_resize_mode(cx);
            assert_eq!(state.workspace().resize_mode, CanvasResizeMode::FixedScroll);
            assert_eq!(state.toasts().len(), before_toasts + 1);
            assert_eq!(state.toasts().last().unwrap().tone, ToastTone::Warn);
        });
    });
}

#[gpui_kit::test]
fn welcome_step_two_preset_cards_are_focusable_radio_buttons_with_keyboard_selection(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot_first_run(cx);
    render(cx, window);

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("welcome-next", cx);
        window.render_frame(cx);
        assert_eq!(state.read(cx).welcome_step(), 2);
        let cards = [
            "welcome-preset-classic",
            "welcome-preset-pure",
            "welcome-preset-mastering",
            "welcome-preset-blank",
        ];
        assert_eq!(
            window.find_all_by_role(gpui_kit::Role::RadioButton).len(),
            cards.len()
        );
        for id in cards {
            let card = window.find(id);
            assert_eq!(card.role(), Some(gpui_kit::Role::RadioButton));
            assert!(card.path().contains(&"welcome-presets-group".into()));
        }

        // Activate window so Tab traversal works in headless GPUI: per WAI-ARIA RadioGroup
        // roving-tabindex (gpui-base 0.13), Tab enters the group at the checked radio
        // (`welcome-preset-classic`) and arrows move focus + selection across preset cards.
        window.activate_window();
        window.render_frame(cx);
        for _ in 0..40 {
            if window.find("welcome-preset-classic").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
            window.render_frame(cx);
        }
        assert_eq!(window.find("welcome-preset-classic").focused(), Some(true));

        // Right arrow moves focus and selects PureListening.
        window.press("right", cx);
        window.render_frame(cx);
        assert_eq!(window.find("welcome-preset-pure").focused(), Some(true));
        assert_eq!(
            state.read(cx).welcome_preset(),
            LayoutPresetId::PureListening
        );

        // Down arrow moves focus and selects AcousticMastering.
        window.press("down", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("welcome-preset-mastering").focused(),
            Some(true)
        );
        assert_eq!(
            state.read(cx).welcome_preset(),
            LayoutPresetId::AcousticMastering
        );
    })
    .unwrap();
}

#[test]
fn main_window_close_policy_matches_platform_conventions() {
    assert!(!crate::app::main_window_close_quits_app(
        SupportedPlatform::Darwin
    ));
    assert!(crate::app::main_window_close_quits_app(
        SupportedPlatform::Win32
    ));
    assert!(crate::app::main_window_close_quits_app(
        SupportedPlatform::Linux
    ));
}

#[gpui_kit::test]
fn darwin_close_main_window_keeps_app_and_auxiliary_windows_alive_and_reopens_on_demand(
    cx: &mut TestAppContext,
) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let ids = seed_tracks(&state, cx);

    let (prop_tab, tool_window_id) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_native_dialogs_enabled(true);
            let tab_id = seed_properties_tab(state, vec![ids[0]], cx);
            set_test_draft(state, &tab_id, true, cx);
            state.open_settings(crate::state::SettingsTab::Appearance, cx);
            let tw_id = state
                .tool_windows()
                .keys()
                .next()
                .expect("properties tool window")
                .clone();
            (tab_id, tw_id)
        })
    });
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| cx.windows().len()), 2);

    // 1. First close closes only the open modal (Settings) without closing main or quitting.
    let allow_first = cx.update(|cx| {
        crate::app::request_main_window_close_for_platform(&state, SupportedPlatform::Darwin, cx)
    });
    assert!(!allow_first);
    cx.run_until_parked();
    cx.update(|cx| {
        let workbench = state.read(cx);
        assert!(!workbench.settings_open());
        assert!(!workbench.quit_confirmed());
        assert!(workbench.quit_guard_state(cx).request_id.is_none());
        assert!(cx.windows().contains(&main));
    });

    // 2. Second close on Darwin closes only the main window (even with dirty ToolWindow),
    // leaving the process, playback, and auxiliary ToolWindow alive.
    let allow_second = cx.update(|cx| {
        crate::app::request_main_window_close_for_platform(&state, SupportedPlatform::Darwin, cx)
    });
    assert!(allow_second);
    cx.update_window(main, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        {
            let workbench = state.read(cx);
            assert!(!workbench.quit_confirmed());
            assert!(workbench.quit_guard_state(cx).request_id.is_none());
            assert!(workbench.tab_dirty(&prop_tab, cx));
        }
        assert!(crate::app::main_window(cx).is_none());
        assert!(crate::app::tool_window_tracked(&tool_window_id, cx));
    });

    if !crate::app::main_window_close_quits_app(current_platform()) {
        // 3. Reopening via Dock/reopen (`focus_main_window`) brings back a new main window.
        cx.update(crate::app::focus_main_window);
        cx.run_until_parked();
        let reopened = cx
            .update(crate::app::main_window)
            .expect("main window reopened on macOS");
        assert_ne!(reopened, main);
        render(cx, reopened);

        // 4. Live `CloseWindow` action on macOS closes the reopened main window cleanly, and a
        // follow-up global `CloseWindow` when no main window exists is a safe no-op.
        cx.update(|cx| {
            let _ = reopened.update(cx, |_, window, _| window.activate_window());
        });
        cx.dispatch_action(reopened, actions::CloseWindow);
        cx.run_until_parked();
        gpui_kit::VisualTestContext::from_window(reopened, cx).deactivate_window();
        assert!(cx.update(crate::app::main_window).is_none());
        cx.update(|cx| cx.dispatch_action(&actions::CloseWindow));
        cx.run_until_parked();
        assert!(cx.update(crate::app::main_window).is_none());

        // 5. Removing the last auxiliary window and invoking `FrontApp` reopens main on macOS.
        cx.update(crate::app::close_auxiliary_windows);
        cx.run_until_parked();
        assert!(cx.update(|cx| cx.windows().is_empty()));
        cx.update(|cx| cx.dispatch_action(&actions::FrontApp));
        cx.run_until_parked();
        let after_front = cx
            .update(crate::app::main_window)
            .expect("FrontApp reopens main when 0 windows exist on macOS");

        // 6. Close main again with a dirty inline properties tab and trigger `QuitApp` (Cmd+Q):
        // main window must reopen so QuitGuard is visible to the user.
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                set_test_tab_dirty(state, true, cx);
            });
            let _ = after_front.update(cx, |_, window, _| window.activate_window());
        });
        cx.dispatch_action(after_front, actions::CloseWindow);
        cx.run_until_parked();
        gpui_kit::VisualTestContext::from_window(after_front, cx).deactivate_window();
        assert!(cx.update(crate::app::main_window).is_none());

        cx.update(|cx| cx.dispatch_action(&actions::QuitApp));
        cx.run_until_parked();
        let quit_prompt_window = cx
            .update(crate::app::main_window)
            .expect("blocked QuitApp reopens main window on macOS");
        render(cx, quit_prompt_window);
        cx.update_window(quit_prompt_window, |_, window, cx| {
            assert!(window.find("quit-guard-card").visible());
            window.click("quit-keep", cx);
        })
        .unwrap();
    }
}

fn assert_quitting_platform_close_behavior(cx: &mut TestAppContext, platform: SupportedPlatform) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let ids = seed_tracks(&state, cx);
    let (prop_tab, tool_window_id) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_native_dialogs_enabled(true);
            let tab_id = seed_properties_tab(state, vec![ids[0]], cx);
            set_test_draft(state, &tab_id, true, cx);
            let tw_id = state
                .tool_windows()
                .keys()
                .next()
                .expect("properties tool window")
                .clone();
            (tab_id, tw_id)
        })
    });
    cx.run_until_parked();

    // Blocked while properties ToolWindow has unsaved changes -> triggers QuitGuard.
    let allow_dirty =
        cx.update(|cx| crate::app::request_main_window_close_for_platform(&state, platform, cx));
    assert!(!allow_dirty);
    cx.run_until_parked();
    cx.update(|cx| {
        let id = state
            .read(cx)
            .quit_guard_state(cx)
            .request_id
            .expect("quit guard request");
        state.update(cx, |state, cx| state.confirm_quit(&id, false, cx));
        state.update(cx, |state, cx| set_test_draft(state, &prop_tab, false, cx));
    });
    cx.run_until_parked();

    // Clean close on Win32 / Linux -> allows closing main and tears down auxiliary windows.
    let allow_clean =
        cx.update(|cx| crate::app::request_main_window_close_for_platform(&state, platform, cx));
    assert!(allow_clean);
    cx.update_window(main, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(state.read(cx).quit_confirmed());
        assert!(!crate::app::tool_window_tracked(&tool_window_id, cx));
        assert!(crate::app::main_window(cx).is_none());
    });
}

#[gpui_kit::test]
fn win32_close_main_window_triggers_quit_guard_and_closes_auxiliaries(cx: &mut TestAppContext) {
    assert_quitting_platform_close_behavior(cx, SupportedPlatform::Win32);
}

#[gpui_kit::test]
fn linux_close_main_window_triggers_quit_guard_and_closes_auxiliaries(cx: &mut TestAppContext) {
    assert_quitting_platform_close_behavior(cx, SupportedPlatform::Linux);
}

#[gpui_kit::test]
fn edit_layout_remove_block_button_deletes_block_across_render_frame(cx: &mut TestAppContext) {
    use gpui_kit::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

    let Boot { state, window, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_editing_layout(true, cx));
    });
    render(cx, window);

    let (target_id, remove_pos, initial_count) = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let items = &state.read(cx).workspace().items;
            let block_id = items
                .iter()
                .find_map(|item| match item {
                    CanvasItem::Block { id, .. } => Some(id.clone()),
                    CanvasItem::Group { .. } => None,
                })
                .expect("at least one block in default preset");
            let pos = window
                .find(format!("canvas-remove-{block_id}"))
                .bounds()
                .center();
            (block_id, pos, items.len())
        })
        .unwrap();

    // Real clicks span multiple frames between mouse-down and mouse-up: pressing the
    // remove button must never start a header drag (which mounts the occluding shield).
    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: remove_pos,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert!(
            window.try_find("canvas-interaction-shield").is_none(),
            "pressing the block remove button must not start an item drag"
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: remove_pos,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|cx| {
        let items = &state.read(cx).workspace().items;
        assert_eq!(items.len(), initial_count - 1);
        assert!(
            items.iter().all(|item| item.id() != target_id),
            "removed block {target_id} should no longer be in workspace items"
        );
    });
}

#[gpui_kit::test]
fn command_center_rows_show_pointing_hand_cursor(cx: &mut TestAppContext) {
    use crate::state::CommandCenterMode;
    use gpui_kit::{MouseMoveEvent, PlatformInput, point};

    let Boot { state, window, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_command_center(CommandCenterMode::Search, cx);
        });
    });
    render(cx, window);

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let row_bounds = window.find("command-worklist-1").bounds();
        window.hover("command-worklist-1", cx);
        window.render_frame(cx);
        // Also probe near the top padding of the row to ensure no dead arrow band.
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: point(row_bounds.center().x, row_bounds.top() + px(1.)),
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();

    let cursor = cx.update(|cx| {
        cx.debug_state()["windows"][0]["cursor_style"]
            .as_str()
            .map(str::to_owned)
    });
    assert_eq!(
        cursor.as_deref(),
        Some("PointingHand"),
        "enabled Cmd+K rows must show PointingHand cursor"
    );
}

fn assert_bounds_zero_shift(
    label: &str,
    before: Bounds<gpui_kit::Pixels>,
    after: Bounds<gpui_kit::Pixels>,
) {
    for (edge, a, b) in [
        ("left", before.left().as_f32(), after.left().as_f32()),
        ("top", before.top().as_f32(), after.top().as_f32()),
        (
            "width",
            before.size.width.as_f32(),
            after.size.width.as_f32(),
        ),
        (
            "height",
            before.size.height.as_f32(),
            after.size.height.as_f32(),
        ),
    ] {
        assert!(
            (a - b).abs() < 0.5,
            "{label} {edge} shifted by {}px ({a} -> {b})",
            (a - b).abs()
        );
    }
}

#[gpui_kit::test]
fn edit_mode_toggle_causes_zero_px_content_shift_and_shields_body_clicks(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    seed_tracks(&state, cx);
    render(cx, window);

    let measure = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, _| {
            (
                window.find("canvas-block-preset-classic-library").bounds(),
                window.find("canvas-block-preset-classic-player").bounds(),
                window.find("canvas-tab-tab-lyrics-live").bounds(),
                window.find("canvas-tab-tab-chat-new").bounds(),
            )
        })
        .unwrap()
    };

    let normal = measure(cx);
    cx.update(|cx| state.update(cx, |state, cx| state.set_editing_layout(true, cx)));
    render(cx, window);
    let editing = measure(cx);

    assert_bounds_zero_shift("library body", normal.0, editing.0);
    assert_bounds_zero_shift("player body", normal.1, editing.1);
    assert_bounds_zero_shift("lyrics tab chip", normal.2, editing.2);
    assert_bounds_zero_shift("chat tab chip", normal.3, editing.3);

    cx.update(|cx| state.update(cx, |state, cx| state.select_tracks(Vec::new(), cx)));
    cx.update_window(window, |_, window, cx| {
        let shield = window.find("canvas-body-shield-preset-classic-library");
        assert!(shield.visible(), "Edit Mode mounts a body shield");
        assert!(
            shield.bounds().contains(
                &window
                    .find("canvas-block-preset-classic-library")
                    .bounds()
                    .center()
            ),
            "shield must cover the whole library body"
        );
        window.click("canvas-block-preset-classic-library", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.read(|cx| {
        assert!(
            state.read(cx).selected_track_ids().is_empty(),
            "Edit Mode must shield track selection inside tile bodies"
        );
        assert!(
            state.read(cx).is_editing_layout(),
            "a shielded body click never leaves Edit Mode"
        );
    });
}

#[gpui_kit::test]
fn titlebar_command_trigger_stays_centered_in_normal_and_edit_modes_across_locales(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot_with(
        cx,
        BootOptions {
            start_bridges: false,
            size: size(px(1280.), px(820.)),
        },
    );

    for width in [1280., 960., 900., 640.] {
        cx.simulate_window_resize(window, size(px(width), px(820.)));
        cx.update(|cx| state.update(cx, |state, _| state.note_viewport(width as f64, 820.)));
        for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ru, Locale::Ar] {
            let context = format!("width={width}, locale={locale:?}");
            cx.update(|cx| {
                state.update(cx, |state, cx| {
                    state.set_locale(locale, cx);
                    state.set_editing_layout(false, cx);
                });
            });
            render(cx, window);
            cx.update_window(window, |_, window, _| {
                assert!(
                    window.try_find("titlebar-edit-layout").is_none(),
                    "Normal Mode has no edit-layout button ({context})"
                );
                let viewport = window.viewport_size().width.as_f32();
                let trigger = window.find("command-trigger").bounds();
                let mid_x = (trigger.left().as_f32() + trigger.right().as_f32()) / 2.0;
                assert!(
                    (mid_x - viewport / 2.0).abs() <= 1.5,
                    "command trigger must stay centered in Normal Mode ({context}): mid={mid_x}, viewport={viewport}"
                );
            })
            .unwrap();

            cx.update(|cx| state.update(cx, |state, cx| state.set_editing_layout(true, cx)));
            render(cx, window);
            cx.update_window(window, |_, window, _| {
                let viewport = window.viewport_size().width.as_f32();
                let trigger = window.find("command-trigger").bounds();
                let mid_x = (trigger.left().as_f32() + trigger.right().as_f32()) / 2.0;
                assert!(
                    (mid_x - viewport / 2.0).abs() <= 1.5,
                    "command trigger must stay centered in Edit Mode ({context}): mid={mid_x}, viewport={viewport}"
                );
                for id in [
                    "titlebar-add-block",
                    "titlebar-resize-mode",
                    "titlebar-presets",
                    "titlebar-finish-editing",
                ] {
                    let bounds = window.find(id).bounds();
                    assert!(
                        bounds.left() >= px(0.) && bounds.right() <= px(viewport),
                        "{id} must stay inside the viewport ({context}): {bounds:?}"
                    );
                    assert!(
                        bounds.right() <= trigger.left() || bounds.left() >= trigger.right(),
                        "{id} must never overlap the command trigger ({context}): {bounds:?} vs {trigger:?}"
                    );
                }
            })
            .unwrap();
        }
    }
}

#[gpui_kit::test]
fn classic_workbench_at_1600x1080_keeps_player_in_wide_bar_without_bloating(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot_with(
        cx,
        BootOptions {
            start_bridges: false,
            size: size(px(1600.), px(1080.)),
        },
    );
    cx.update(|cx| state.update(cx, |state, _| state.note_viewport(1600., 1080.)));
    render(cx, window);

    cx.update_window(window, |_, window, _| {
        let block = window.find("canvas-block-preset-classic-player").bounds();
        assert!(
            block.size.height <= px(68.5),
            "comfort cap must keep the full-width 3-row player at bar height on 1600x1080: {block:?}"
        );
        assert!(
            window.try_find("player-bar-layout").is_some(),
            "wide player must render the bar archetype"
        );
        assert!(
            window.try_find("player-split-card-layout").is_none(),
            "wide player must never bloat into the landscape split archetype"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn permanent_24px_status_footer_signal_chain_and_mcp_health_routing(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    render(cx, window);

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let footer = window.find("status-footer");
        assert!(footer.visible());
        assert!(height_near(footer.bounds().size.height, 24.0));
        let trigger = window.find("status-signal-chain-trigger");
        assert!(trigger.visible());
        let dot = window.find("status-signal-chain-dot");
        assert!(dot.visible());
        assert!(height_near(dot.bounds().size.height, 6.0));
        assert!(
            window.try_find("status-mcp-indicator").is_none(),
            "MCP indicator stays hidden when 0 enabled MCP servers exist"
        );
        // No song count or byte-size readout anywhere in the bottom status bar.
        for text in gpui_kit::base::test_support::texts(window) {
            if text
                .path()
                .iter()
                .any(|seg| format!("{seg:?}").contains("status-footer"))
            {
                assert!(
                    !text.text().contains("信号链路") && !text.text().contains("Signal Chain"),
                    "borderless signal chain trigger must omit prefix label: {}",
                    text.text()
                );
            }
        }
        window.click("status-signal-chain-trigger", cx);
        window.render_frame(cx);
        assert!(window.find("status-signal-chain-popover").visible());
        assert!(window.find("status-signal-stage-0").visible());
        assert!(window.find("status-signal-stage-1").visible());
        assert!(window.find("status-signal-stage-2").visible());
        window.click("status-configure-dsp-btn", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        cx.update(|cx| {
            state
                .read(cx)
                .tool_windows()
                .values()
                .any(|tw| tw.entry_id == "dsp.window")
        }),
        "Configure DSP button in signal chain popover opens dsp.window"
    );
}

#[gpui_kit::test]
fn status_footer_signal_dot_dsp_badge_and_click_selects_dsp_node(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    render(cx, window);

    let dot_fill = |window: &gpui_kit::Window| -> Option<gpui_kit::Hsla> {
        let dot_bounds = window
            .find("status-signal-chain-dot")
            .bounds()
            .scale(window.scale_factor());
        viewer_painted_quads(window)
            .into_iter()
            .find(|quad| quad.bounds == dot_bounds)
            .and_then(|quad| quad.background.as_solid())
    };

    // 1. Idle -> fg_3 dot
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let theme = state.read(cx).mono_theme();
        assert_eq!(dot_fill(window), Some(theme.fg_3));
    })
    .unwrap();

    // 2. Playing bit-perfect (no active DSP) -> ok dot
    let mut playing = rv_audio::PlayerStateSnapshot {
        status: rv_audio::PlayerStatus::Playing,
        track_id: Some(ids[0]),
        title: "Signal Dot Test".into(),
        duration: 180.0,
        current_time: 12.0,
        volume: 1.0,
        signal_path: Some(rv_core::SignalPathSnapshot {
            bit_perfect_integer: true,
            source_summary: "FLAC 96kHz/24-bit".into(),
            decoder_backend: rv_core::DecoderBackendId::Symphonia,
            fallback_engaged: false,
            dts_in_wav_detected: false,
            internal_precision: "64-bit Float".into(),
            channel_mix: None,
            resampler_active: None,
            replay_gain_centi_db: None,
            eq_active_bands: 0,
            volume_percent: 100,
            dither_applied: None,
            output_device_name: "USB DAC".into(),
            output_format_summary: "96kHz/24-bit Exclusive".into(),
            output_access_mode: rv_core::OutputAccessMode::ExclusiveBitPerfect,
            active_transport: rv_core::ActiveTransportKind::Pcm,
            bit_perfect_lock_reason: None,
            mqa_info: None,
            dsd_to_pcm_active: None,
            exclusive_fallback_reason: None,
            dsp_suppressed_by_bit_perfect: false,
            hdcd_expanded: false,
            deemphasis_applied: false,
            convolver_ir_name: None,
            crossfeed_active: None,
            loudness_gain_centi_db: None,
            upsample_factor: None,
            clipping_detected: false,
        }),
        ..Default::default()
    };
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_playback_preview(playing.clone(), None, cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let theme = state.read(cx).mono_theme();
        assert_eq!(dot_fill(window), Some(theme.ok));
    })
    .unwrap();

    // 3. Playing with active DSP -> accent dot, DSP badge in popover, clicking DSP row selects node
    let mut dsp_playback = cx.update(|cx| state.read(cx).settings().playback.clone());
    dsp_playback.dsp.enabled = true;
    dsp_playback.dsp.nodes = vec![rv_core::DspChainNode::new(
        "eq-node-1",
        rv_core::DspProcessorKind::ParametricEq,
    )];
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.patch_settings(
                rv_core::SettingsPatch {
                    playback: Some(Some(dsp_playback)),
                    ..rv_core::SettingsPatch::default()
                },
                cx,
            );
            if let Some(sp) = playing.signal_path.as_mut() {
                sp.bit_perfect_integer = false;
                sp.output_access_mode = rv_core::OutputAccessMode::Shared;
            }
            state.set_playback_preview(playing.clone(), None, cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let theme = state.read(cx).mono_theme();
        assert_eq!(dot_fill(window), Some(theme.accent));
        window.click("status-signal-chain-trigger", cx);
        window.render_frame(cx);
        assert!(window.find("status-signal-chain-popover").visible());
        let badge = window.find("status-signal-stage-dsp-badge-2");
        assert!(badge.visible());
        assert_eq!(badge.label(), Some("DSP"));
        window.click("status-signal-stage-dsp-2", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let dsp_win = state
            .read(cx)
            .tool_windows()
            .values()
            .find(|tw| tw.entry_id == "dsp.window")
            .expect("clicking DSP stage opens dsp.window");
        assert_eq!(
            dsp_win.tab.state,
            serde_json::json!({ "selectedNodeId": "eq-node-1" }),
            "clicking a DSP row must pass selectedNodeId to dsp.window"
        );
    });
}

#[gpui_kit::test]
fn decoupled_tool_window_leaves_main_canvas_blocks_mounted_with_zero_holes(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            state.apply_layout_preset(LayoutPresetId::Blank, cx);
            let _ = state.add_canvas_block("library", cx);
            let _ = state.add_canvas_block("dsp.studio", cx);
            state.set_editing_layout(false, cx);
        });
    });
    render(cx, window);
    let before_items = cx.update(|cx| state.read(cx).workspace().items.clone());
    assert!(cx.update(|cx| state.read(cx).is_entry_mounted("dsp.studio")));

    // Open dsp.window via Audio menu action while dsp.studio is live on the main canvas.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.apply_menu_action(MenuAction::AudioDspWindow, cx);
        });
    });
    render(cx, window);
    cx.run_until_parked();

    let (after_items, dsp_wid) = cx.update(|cx| {
        let s = state.read(cx);
        assert!(
            s.is_entry_mounted("dsp.studio"),
            "dsp.studio must remain mounted on main canvas when dsp.window opens"
        );
        let wid = s
            .tool_windows()
            .iter()
            .find_map(|(id, tw)| (tw.entry_id == "dsp.window").then(|| id.clone()))
            .expect("dsp.window floating tool window");
        (s.workspace().items.clone(), wid)
    });
    assert_eq!(
        before_items, after_items,
        "opening a floating ToolWindow must never mutate or leave holes in main canvas items"
    );

    // Closing the floating tool window destroys ONLY that floating window.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.finish_close_tool_window(&dsp_wid, cx);
        });
    });
    render(cx, window);
    cx.update(|cx| {
        let s = state.read(cx);
        assert!(s.is_entry_mounted("dsp.studio"));
        assert!(!s.tool_windows().contains_key(&dsp_wid));
        assert_eq!(s.workspace().items, before_items);
    });
}
