//! Shell tests. They use an in-memory app service and never touch the OS keychain.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::LayoutDirection;
use gpui_kit::component::ActiveTheme;
use gpui_kit::test::{ElementSnapshot, TestQueryExt, TestWindowExt};
use gpui_kit::{
    Action, AppContext, Bounds, Entity, Point, TestAppContext, WindowBounds, WindowOptions, px,
    size,
};
use rv_app::{AppService, AppServiceConfig};
use rv_core::{
    AttentionReason, BackendEvent, CORE_COLUMN_IDS, ColumnId, DockZoneId, LibraryFilters,
    LibraryView, Locale, MenuAction, Placement, PlaybackMode, SettingsPatch, SortDir, SortField,
    SupportedPlatform, TabRecord, ThemePreference, ThemeTokens, WindowBounds as StoredWindowBounds,
    WorkspaceState, current_platform,
};
use rv_db::NewTrack;
use rv_i18n::ApplicationMenuState;

use crate::menu::{build_gpui_menus, collect_menu_actions};
use crate::state::{WorkbenchState, active_group_placement};
use crate::test_support::{
    Boot, BootOptions, CompletionGate, boot, boot_state, boot_with, dock_control_id, sample_track,
    seed_one_track, seed_tracks, test_runtime,
};
use crate::{AppRootView, actions};
use rv_plugin_api::encode_state;
use rv_plugin_properties::{PROPERTIES_PLUGIN, PropertiesTabState};
use rv_ui_kit::components::ToastTone;
use rv_ui_kit::theme::{self, MonoTheme};

const CHAT_PLUGIN: &str = "chat";
const TRANSCODE_PLUGIN: &str = "transcode";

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

#[gpui_kit::test]
fn batch_b_tab_popout_sets_and_updates_native_title(cx: &mut TestAppContext) {
    assert_batch_b_popout_title(cx, false);
}

#[gpui_kit::test]
fn batch_b_bottom_popout_sets_and_updates_native_title(cx: &mut TestAppContext) {
    assert_batch_b_popout_title(cx, true);
}

fn assert_batch_b_popout_title(cx: &mut TestAppContext, bottom: bool) {
    let Boot { state, .. } = boot(cx);
    let id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            if bottom {
                state.popout_bottom_dock(cx);
            } else {
                seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
                let tab = state
                    .active_tab(DockZoneId::Right)
                    .map(|tab| tab.id.clone())
                    .unwrap();
                state.open_popout_tab(tab, cx);
            }
            state.workspace().popouts.keys().next().cloned().unwrap()
        })
    });
    let window = cx.update(|cx| crate::app::open_popout_window(state.clone(), id, cx).unwrap());
    let key = if bottom {
        "shell.dock.bottomTitle"
    } else {
        "agent.name"
    };
    for locale in [Locale::EnUs, Locale::ZhHans, Locale::EnUs] {
        cx.update(|cx| state.update(cx, |state, cx| state.set_locale(locale, cx)));
        render(cx, window);
        let title = gpui_kit::VisualTestContext::from_window(window, cx).window_title();
        assert_eq!(
            title.as_deref(),
            Some(rv_i18n::t(locale, key)),
            "{locale} bottom={bottom}"
        );
    }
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
                    "image-viewer-reset",
                    "image-viewer-close",
                ];
                assert_eq!(
                    window.find("image-viewer-toolbar-items").role(),
                    Some(gpui_kit::Role::Toolbar)
                );
                assert_within_viewport(window, &ids);
                assert_visible_not_clipped(window, &ids);
                assert_eq!(
                    window.find("image-viewer-reset").bounds().top(),
                    window.find("image-viewer-close").bounds().top()
                );
                for (i, id) in ids.iter().enumerate() {
                    for other in &ids[i + 1..] {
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

pub(crate) fn wait_until(
    cx: &mut TestAppContext,
    mut ready: impl FnMut(&mut TestAppContext) -> bool,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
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
        cx.update(|cx| state.read(cx).player_worker_idle_for_test())
    });
    cx.update(|cx| state.read(cx).player().state())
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

fn seed_dock_tab(
    state: &mut WorkbenchState,
    zone: DockZoneId,
    plugin: &str,
    cx: &mut gpui_kit::Context<WorkbenchState>,
) -> String {
    state.open_plugin_tab(plugin, zone, None, serde_json::Value::Null, cx)
}

fn seed_properties_tab(
    state: &mut WorkbenchState,
    track_ids: Vec<i64>,
    cx: &mut gpui_kit::Context<WorkbenchState>,
) -> String {
    let title = if let [id] = track_ids.as_slice() {
        state.track_by_id(*id).and_then(|row| row.title.clone())
    } else {
        Some(state.t("properties.batch.title"))
    };
    state.open_plugin_tab(
        PROPERTIES_PLUGIN,
        DockZoneId::Bottom,
        title,
        encode_state(&PropertiesTabState {
            track_ids,
            worklist_id: state.active_worklist_id(),
            ..Default::default()
        }),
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
    let mut value = state.workspace().tabs[tab_id].state.clone();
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
        .workspace()
        .tabs
        .values()
        .find(|tab| tab.plugin == PROPERTIES_PLUGIN)
        .map(|tab| tab.id.clone());
    if let Some(id) = existing {
        set_test_draft(state, &id, dirty, cx);
    } else if dirty {
        let was_open = state.workspace().docks.bottom.open;
        let id = state.open_plugin_tab(
            PROPERTIES_PLUGIN,
            DockZoneId::Bottom,
            None,
            encode_state(&PropertiesTabState {
                track_ids: vec![1],
                ..PropertiesTabState::default()
            }),
            cx,
        );
        set_test_draft(state, &id, true, cx);
        state.set_dock_open(DockZoneId::Bottom, was_open, cx);
    }
}

fn assert_token_parity(theme: MonoTheme, tokens: ThemeTokens) {
    let pairs = [
        (theme.bg, tokens.bg),
        (theme.bg_chrome, tokens.bg_chrome),
        (theme.bg_panel, tokens.bg_panel),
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
        (theme.shadow_soft, tokens.shadow_soft),
        (theme.shadow_float, tokens.shadow_float),
        (theme.shadow_deep, tokens.shadow_deep),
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
                    base_url: Some("http://127.0.0.1:9/v1".into()),
                    default_model: "gpt-4o".into(),
                    visible_models: None,
                    options: None,
                    enabled: Some(true),
                    is_default: Some(true),
                    api_key: Some("sk-test".into()),
                })
                .unwrap();
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            state.play_track(ids[1], cx);
            ids
        })
    });
    settled_player(cx, &state);
    render(cx, window);
    wait_for_element(cx, window, "chat-composer-input".into());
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
                window.click("chat-composer-input", cx);
                let editor = window
                    .within("chat-composer-input")
                    .find_by_label(&state.read(cx).t("agent.composer.label"));
                assert_eq!(editor.role(), Some(gpui_kit::Role::MultilineTextInput));
                assert_eq!(editor.focused(), Some(true));
            } else {
                window.click(input, cx);
                assert_eq!(window.find(input).focused(), Some(true));
            }
            assert!(window.is_action_available(&gpui_kit::component::input::MoveHome, cx));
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
                    state.read(cx).player_snapshot().track_id,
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
        window.click("track-table-view", cx);
        window.render_frame(cx);
        assert!(!window.is_action_available(&gpui_kit::component::input::MoveHome, cx));
    })
    .unwrap();
    for (chord, expected) in [("cmd-right", ids[2]), ("cmd-left", ids[1])] {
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
    use rv_ui_kit::components::CoverSize;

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

    let gallery_win = cx.update(|cx| {
        let state = state.clone();
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(500.), px(360.)),
                })),
                ..WindowOptions::default()
            },
            cx,
            |_, cx| cx.new(|_| CoverGallery { state }),
        )
        .unwrap()
        .0
    });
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
fn gpui_component_theme_maps_monochrome_overlay_and_status_tokens(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        for preference in [ThemePreference::Light, ThemePreference::Dark] {
            theme::apply_theme_to_gpui(preference, Locale::EnUs, false, cx);
            let mono = MonoTheme::resolve(preference, false);
            let colors = &cx.theme().colors;
            assert!(
                colors.overlay.l <= 0.15,
                "scrim must darken the background: {:?}",
                colors.overlay
            );
            assert!(colors.overlay.a >= if mono.is_dark { 0.52 } else { 0.22 });
            for (name, actual, expected) in [
                ("overlay", colors.overlay, mono.scrim),
                ("primary", colors.primary, mono.accent_fill),
                (
                    "primary_foreground",
                    colors.primary_foreground,
                    mono.accent_fill_fg,
                ),
                ("slider_bar", colors.slider_bar, mono.accent),
                ("switch", colors.switch, mono.switch_track),
                ("switch_thumb", colors.switch_thumb, mono.accent_fill_fg),
                ("success", colors.success, mono.ok_fill),
                (
                    "success_foreground",
                    colors.success_foreground,
                    mono.ok_fill_fg,
                ),
                ("warning", colors.warning, mono.warn_fill),
                (
                    "warning_foreground",
                    colors.warning_foreground,
                    mono.warn_fill_fg,
                ),
                ("info", colors.info, mono.cue_fill),
                ("info_foreground", colors.info_foreground, mono.cue_fill_fg),
                ("danger", colors.danger, mono.err_fill),
                (
                    "danger_foreground",
                    colors.danger_foreground,
                    mono.err_fill_fg,
                ),
                ("tab", colors.tab, mono.bg_chrome),
                ("tab_foreground", colors.tab_foreground, mono.fg_2),
                ("tab_active", colors.tab_active, mono.tab_active_bg),
                (
                    "tab_active_foreground",
                    colors.tab_active_foreground,
                    mono.fg,
                ),
                ("tab_bar", colors.tab_bar, mono.bg_chrome),
                (
                    "tab_bar_segmented",
                    colors.tab_bar_segmented,
                    mono.bg_subtle,
                ),
                ("popover", colors.popover, mono.bg_elev),
                ("popover_foreground", colors.popover_foreground, mono.fg),
                ("muted", colors.muted, mono.bg_subtle),
                ("muted_foreground", colors.muted_foreground, mono.fg_3),
            ] {
                assert!(
                    theme::hsla_near(actual, expected),
                    "{preference:?}: {name}: {actual:?} != {expected:?}"
                );
            }
            assert!(!cx.theme().focus_ring);
            assert!(theme::hsla_near(
                cx.theme()
                    .highlight_theme
                    .style
                    .editor_background
                    .expect("editor background"),
                mono.surface_code,
            ));
            assert!(theme::hsla_near(
                cx.theme().tokens.muted.color,
                mono.bg_subtle
            ));
        }
    });
}

#[gpui_kit::test]
fn theme_and_tokens_parity(cx: &mut TestAppContext) {
    let light = MonoTheme::from_tokens(ThemeTokens::light(), false);
    let dark = MonoTheme::from_tokens(ThemeTokens::dark(), true);
    assert_token_parity(light, ThemeTokens::light());
    assert_token_parity(dark, ThemeTokens::dark());
    assert!(!light.is_dark && dark.is_dark);
    assert_eq!(light.radius_sm, rv_core::RADIUS_SM);
    assert!(MonoTheme::resolve(ThemePreference::System, true).is_dark);
    assert!(!MonoTheme::resolve(ThemePreference::System, false).is_dark);
    let features = theme::tabular_font_features();
    assert!(
        features
            .tag_value_list()
            .iter()
            .any(|(tag, value)| tag == "tnum" && *value == 1)
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::apply_theme_to_gpui(ThemePreference::Dark, Locale::EnUs, false, cx);
        assert!(cx.theme().is_dark());
        theme::apply_theme_to_gpui(ThemePreference::Light, Locale::Ar, true, cx);
        assert!(!cx.theme().is_dark());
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
            theme::apply_theme_to_gpui(ThemePreference::System, locale, false, cx);
            assert_eq!(LayoutDirection::global(cx), LayoutDirection::Ltr);
        }
    });
}

#[gpui_kit::test]
fn menu_template_covers_all_75_actions_and_10_locales(cx: &mut TestAppContext) {
    cx.update(|cx| {
        crate::plugins::PluginRegistry::install(cx, crate::plugins::builtin_plugins());
        let columns = CORE_COLUMN_IDS.to_vec();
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
                        visible_columns: Some(&columns),
                        platform,
                        is_dev: false,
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
fn fresh_start_seeds_chat_in_right_zone(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let id = cx.update(|cx| {
        let workspace = state.read(cx).workspace();
        let json = serde_json::to_value(workspace).unwrap();
        let group = &json["docks"]["right"]["root"];
        assert_eq!(group["type"], "group");
        let ids = group["tabIds"].as_array().expect("right group tabs");
        assert_eq!(ids.len(), 1);
        let id = ids[0].as_str().unwrap();
        assert_eq!(json["tabs"][id]["plugin"], "chat");
        id.to_owned()
    });
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.find(format!("chat-tab-pane-{id}")).visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn properties_tab_persists_sub_tab_and_draft(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut track = sample_track(1, "Alpha");
            track.tags.insert("TITLE".into(), vec!["Alpha".into()]);
            let ids = state.app().repo().upsert_tracks(&[track]).unwrap();
            state.set_bottom_height(360.0, cx);
            seed_properties_tab(state, vec![ids.track_ids_by_key["track-1"]], cx);
            state.active_tab(DockZoneId::Bottom).unwrap().id.clone()
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click(format!("track-sub-all-tags-{id}"), cx);
    })
    .unwrap();
    let field = format!("track-raw-{id}-TITLE");
    wait_for_element(cx, window, field.clone());
    cx.update_window(window, |_, window, cx| {
        window.click(field.clone(), cx);
        window.press("secondary-a", cx);
        assert_eq!(window.find(field).focused(), Some(true));
        // Dispatch without drawing again so the input subscriber can commit the edit first.
        let mut key = gpui_kit::Keystroke::parse_with_os("z", cx.platform_info().os).unwrap();
        key.key_char = Some("z".into());
        window.dispatch_keystroke(key, cx);
    })
    .unwrap();
    cx.update(|cx| {
        let state = state.read(cx);
        let record = &state.workspace().tabs[&id];
        assert_eq!(record.state["singleSubTab"], "allTags");
        assert_eq!(
            record.state["draft"]["trackId"],
            record.state["trackIds"][0]
        );
        assert_eq!(record.state["draft"]["fields"]["TITLE"], "z");
        assert!(state.tab_dirty(&id, cx));
        assert_eq!(
            state.app().get_settings().unwrap().workspace.tabs[&id],
            *record
        );
    });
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
        assert!(height_near(
            window.find("project-tabs-bar").bounds().size.height,
            34.0
        ));
        assert!(height_near(
            window.find("unified-footer").bounds().size.height,
            72.0
        ));
        assert!(window.try_find("track-table-view").is_some());
    })
    .unwrap();
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_tracks(vec![ids[0], ids[1]], cx);
            state.open_settings(crate::state::SettingsTab::Playback, cx);
            seed_dock_tab(state, DockZoneId::Bottom, TRANSCODE_PLUGIN, cx);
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
        assert!(window.try_find("dock-right-panel").is_some());
        assert!(window.try_find("dock-bottom-panel").is_some());
    })
    .unwrap();
    let mounted = cx.update(|cx| {
        state
            .read(cx)
            .workspace()
            .tabs
            .iter()
            .map(|(id, tab)| {
                let zone = state.read(cx).zone_of_tab(id).unwrap_or(DockZoneId::Bottom);
                let prefix = match tab.plugin.as_str() {
                    CHAT_PLUGIN => "chat-tab-pane",
                    TRANSCODE_PLUGIN => "transcode-pane",
                    PROPERTIES_PLUGIN
                        if PropertiesTabState::from_record(tab)
                            .unwrap()
                            .track_ids
                            .len()
                            == 1 =>
                    {
                        "track-properties-pane"
                    }
                    PROPERTIES_PLUGIN => "multi-properties-pane",
                    other => panic!("unexpected plugin {other}"),
                };
                (zone, id.clone(), format!("{prefix}-{id}"))
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(mounted.len(), 4, "{mounted:?}");
    for (_, id, pane) in &mounted {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.activate_dock_tab(id, cx);
            });
        });
        render(cx, window);
        let pane = pane.clone();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let query = gpui_kit::SharedString::from(pane.clone());
            assert!(
                window.try_find(query).is_some(),
                "missing active pane {pane}"
            );
        })
        .unwrap();
    }
    let bottom = mounted
        .iter()
        .filter(|(zone, _, _)| *zone == DockZoneId::Bottom)
        .cloned()
        .collect::<Vec<_>>();
    assert!(bottom.len() >= 2, "{bottom:?}");
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.activate_dock_tab(&bottom[0].1, cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find(gpui_kit::SharedString::from(bottom[0].2.clone()))
                .is_some()
        );
        assert!(
            window
                .try_find(gpui_kit::SharedString::from(bottom[1].2.clone()))
                .is_none(),
            "inactive dock pane stayed mounted"
        );
    })
    .unwrap();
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
        assert!(!cx.theme().is_dark());
        assert!(!state.read(cx).mono_theme().is_dark);
        state.update(cx, |state, cx| state.set_theme(ThemePreference::Dark, cx));
        assert!(cx.theme().is_dark());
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
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("worklist-create", cx);
    })
    .unwrap();
    // Worklist writes from the UI land off the GPUI thread.
    cx.run_until_parked();
    let created = cx.update(|cx| state.read(cx).worklists().len());
    assert!(created > initial);
    let active = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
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
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("worklist-tab-{active}"), cx);
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        click_popup_action(window, &state, "shell.worklists.action.duplicate", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.update(|cx| state.read(cx).worklists().len()) > created);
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
    let active_after = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("worklist-tab-{active_after}"), cx);
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        click_popup_action(window, &state, "shell.worklists.action.delete", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.update(|cx| state.read(cx).worklists().len()) < before_delete);
    assert!(cx.update(|cx| state.read(cx).worklists().len()) >= 1);
}

#[gpui_kit::test]
fn docks_open_close_tab_switch_resize_move_popout_dock_back(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Left, true, cx);
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            seed_dock_tab(state, DockZoneId::Bottom, TRANSCODE_PLUGIN, cx);
            seed_dock_tab(state, DockZoneId::Left, TRANSCODE_PLUGIN, cx);
        });
    });
    render(cx, window);
    let chat = cx.update(|cx| {
        state
            .read(cx)
            .active_tab(DockZoneId::Right)
            .map(|tab| tab.id.clone())
            .unwrap()
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_dock_width(DockZoneId::Left, 10_000.0, cx);
            state.set_bottom_height(10_000.0, cx);
            state.move_tab(
                chat.clone(),
                DockZoneId::Bottom,
                crate::state::active_group_placement(),
                cx,
            );
        });
    });
    let left = cx.update(|cx| state.read(cx).workspace().docks.left.size);
    let bottom = cx.update(|cx| state.read(cx).workspace().docks.bottom.size);
    assert!(left <= i64::from(rv_core::LEFT_DOCK_WIDTH_MAX));
    assert!(bottom <= i64::from(rv_core::BOTTOM_DOCK_HEIGHT_MAX));
    assert!(cx.update(|cx| {
        state
            .read(cx)
            .root_tab_ids(DockZoneId::Bottom)
            .iter()
            .any(|id| id == &chat)
    }));
    cx.update(|cx| {
        state.update(cx, |state, cx| state.open_popout_tab(chat.clone(), cx));
    });
    let popout_id = cx.update(|cx| {
        state
            .read(cx)
            .workspace()
            .popouts
            .keys()
            .next()
            .cloned()
            .unwrap()
    });
    let popout_window = cx
        .update(|cx| crate::app::open_popout_window(state.clone(), popout_id.clone(), cx).unwrap());
    cx.update_window(popout_window, |_, window, cx| {
        window.render_frame(cx);
        window.click("popout-dock-back", cx);
    })
    .unwrap();
    assert!(cx.update(|cx| !state.read(cx).workspace().popouts.contains_key(&popout_id)));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.popout_bottom_dock(cx);
            let id = state
                .workspace()
                .bottom_dock_popped_out_window_id
                .clone()
                .unwrap();
            state.dock_back_popout(id, cx);
        });
    });
    assert!(cx.update(|cx| {
        state
            .read(cx)
            .workspace()
            .bottom_dock_popped_out_window_id
            .is_none()
    }));
}

#[gpui_kit::test]
fn popping_out_sole_bottom_dock_tab_auto_collapses_bottom_dock(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let chat = state.active_tab(DockZoneId::Right).unwrap().id.clone();
            state.close_dock_tab(&chat, cx);
            for zone in [DockZoneId::Bottom, DockZoneId::Left, DockZoneId::Right] {
                seed_dock_tab(state, zone, TRANSCODE_PLUGIN, cx);
                let id = state.active_tab(zone).unwrap().id.clone();
                state.open_popout_tab(id.clone(), cx);
                let dock = match zone {
                    DockZoneId::Bottom => &state.workspace().docks.bottom,
                    DockZoneId::Left => &state.workspace().docks.left,
                    DockZoneId::Right => &state.workspace().docks.right,
                };
                assert!(dock.root.is_none());
                assert!(!dock.open, "empty {zone:?} dock must collapse");
                let popout = state
                    .workspace()
                    .popouts
                    .iter()
                    .find(|(_, popout)| popout.tab_id.as_deref() == Some(id.as_str()))
                    .unwrap()
                    .0
                    .clone();
                state.dock_back_popout(popout, cx);
                assert_eq!(state.active_tab(zone).unwrap().id, id);
            }
        })
    });
}

#[gpui_kit::test]
async fn dock_and_worklist_menus_use_left_aligned_popup_menu_with_icons(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_dock_tab(state, DockZoneId::Bottom, TRANSCODE_PLUGIN, cx)
        })
    });
    let active_wl = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    let worklist_tab = format!("worklist-tab-{active_wl}");
    let (bottom_popout, bottom_add) = cx.read(|cx| {
        let snapshot = state.read(cx);
        (
            dock_control_id(snapshot, DockZoneId::Bottom, "popout"),
            dock_control_id(snapshot, DockZoneId::Bottom, "add"),
        )
    });
    for (trigger, right_click, keys) in [
        (
            bottom_popout.as_str(),
            false,
            vec!["shell.dock.popoutTab", "shell.dock.popoutBottomDock"],
        ),
        (
            bottom_add.as_str(),
            false,
            vec!["agent.name", "transcode.name"],
        ),
        (
            worklist_tab.as_str(),
            true,
            vec![
                "shell.worklists.action.insertLeft",
                "shell.worklists.action.rename",
                "shell.worklists.action.clear",
            ],
        ),
    ] {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            if right_click {
                window.right_click(trigger.to_owned(), cx);
            } else {
                window.click(trigger.to_owned(), cx);
            }
            assert_eq!(window.find("popup-menu").role(), Some(gpui_kit::Role::Menu));
            let mut row_lefts = Vec::new();
            let mut label_lefts = Vec::new();
            for key in keys {
                let label = popup_action(window, &state, key, cx);
                let row = popup_menu_item_for(window, &label);
                assert_eq!(row.role(), Some(gpui_kit::Role::MenuItem));
                assert!(row.visible());
                assert!(label.visible());
                assert!(row.bounds().size.width >= px(160.));
                row_lefts.push(row.bounds().left().as_f32());
                label_lefts.push(label.bounds().left().as_f32());
            }
            assert!(
                row_lefts
                    .iter()
                    .all(|left| (*left - row_lefts[0]).abs() < 1.)
            );
            assert!(
                label_lefts
                    .iter()
                    .all(|left| (*left - label_lefts[0]).abs() < 1.)
            );
            window.press("escape", cx);
        })
        .unwrap();
        await_popup_closed(cx, window).await;
    }
}

async fn await_popup_closed(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle) {
    use gpui_kit::test::TestAppContextExt;
    cx.wait_for(window, Duration::from_secs(1), |window, _| {
        window.try_find("popup-menu").is_none()
    })
    .await;
}

fn popup_action(
    window: &mut gpui_kit::Window,
    state: &Entity<WorkbenchState>,
    key: &str,
    cx: &gpui_kit::App,
) -> ElementSnapshot {
    window
        .within("popup-menu")
        .find_by_label(&state.read(cx).t(key))
}

fn popup_menu_item_for(
    window: &mut gpui_kit::Window,
    content: &ElementSnapshot,
) -> ElementSnapshot {
    window
        .within("popup-menu")
        .find_all_by_role(gpui_kit::Role::MenuItem)
        .into_iter()
        .find(|item| content.path().starts_with(item.path()))
        .unwrap_or_else(|| {
            panic!(
                "missing MenuItemElement ancestor for popup content path {:?}",
                content.path()
            )
        })
}

fn popup_action_item(
    window: &mut gpui_kit::Window,
    state: &Entity<WorkbenchState>,
    key: &str,
    cx: &gpui_kit::App,
) -> ElementSnapshot {
    let content = popup_action(window, state, key, cx);
    popup_menu_item_for(window, &content)
}

fn try_popup_action(
    window: &mut gpui_kit::Window,
    state: &Entity<WorkbenchState>,
    key: &str,
    cx: &gpui_kit::App,
) -> Option<ElementSnapshot> {
    window.try_find("popup-menu")?;
    window
        .within("popup-menu")
        .try_find_by_label(&state.read(cx).t(key))
}

fn click_popup_action(
    window: &mut gpui_kit::Window,
    state: &Entity<WorkbenchState>,
    key: &str,
    cx: &mut gpui_kit::App,
) {
    let row = popup_action(window, state, key, cx);
    let id = row.path().last().unwrap().clone();
    window.within("popup-menu").click(id, cx);
}

#[gpui_kit::test]
async fn worklist_and_dock_menus_support_keyboard_navigation(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let original = cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_dock_tab(state, DockZoneId::Left, TRANSCODE_PLUGIN, cx);
            state
                .active_tab(DockZoneId::Left)
                .map(|tab| tab.id.clone())
                .unwrap()
        })
    });
    let active_wl = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("worklist-tab-{active_wl}"), cx);
        assert_eq!(window.find("popup-menu").focused(), Some(true));
        for (key, label) in [
            ("down", "shell.worklists.action.insertLeft"),
            ("down", "shell.worklists.action.insertRight"),
            ("up", "shell.worklists.action.insertLeft"),
            ("up", "shell.worklists.action.clear"),
            ("down", "shell.worklists.action.insertLeft"),
        ] {
            window.press(key, cx);
            assert_eq!(
                popup_action_item(window, &state, label, cx).selected(),
                Some(true)
            );
        }
        click_popup_action(window, &state, "shell.worklists.action.delete", cx);
        assert_eq!(state.read(cx).worklists().len(), 1);
        window.press("escape", cx);
    })
    .unwrap();
    await_popup_closed(cx, window).await;
    let remaining_wl = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("worklist-tab-{remaining_wl}"), cx);
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    // The inserted worklist is created off the GPUI thread.
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| state.read(cx).worklists().len()), 2);
    await_popup_closed(cx, window).await;
    cx.update_window(window, |_, window, cx| {
        window.click(dock_control_id(state.read(cx), DockZoneId::Left, "add"), cx);
        assert_eq!(window.find("popup-menu").role(), Some(gpui_kit::Role::Menu));
        for (key, label) in [
            ("down", "coverViewer.name"),
            ("down", "lyrics.name"),
            ("down", "peakMeter.name"),
            ("down", "spectrum.name"),
            ("down", "oscilloscope.name"),
            ("down", "spectrogram.name"),
            ("down", "agent.name"),
            ("down", "transcode.name"),
            ("up", "agent.name"),
            ("up", "spectrogram.name"),
            ("up", "oscilloscope.name"),
            ("up", "spectrum.name"),
            ("up", "peakMeter.name"),
            ("up", "lyrics.name"),
            ("up", "coverViewer.name"),
            ("up", "transcode.name"),
            ("down", "coverViewer.name"),
            ("down", "lyrics.name"),
            ("down", "peakMeter.name"),
        ] {
            window.press(key, cx);
            assert_eq!(
                popup_action_item(window, &state, label, cx).selected(),
                Some(true)
            );
        }
        window.press("enter", cx);
    })
    .unwrap();
    cx.read(|cx| {
        assert_ne!(
            Some(&original),
            state
                .read(cx)
                .active_tab(DockZoneId::Left)
                .map(|tab| &tab.id)
        );
    });
    await_popup_closed(cx, window).await;
    cx.update_window(window, |_, window, cx| {
        window.click(
            dock_control_id(state.read(cx), DockZoneId::Left, "overflow"),
            cx,
        );
        window.press("down", cx);
        assert_eq!(
            window.within("popup-menu").find(0usize).selected(),
            Some(true)
        );
        window.press("down", cx);
        assert_eq!(
            window.within("popup-menu").find(1usize).selected(),
            Some(true)
        );
        window.press("up", cx);
        window.press("enter", cx);
        assert_eq!(
            state
                .read(cx)
                .active_tab(DockZoneId::Left)
                .map(|tab| &tab.id),
            Some(&original)
        );
    })
    .unwrap();
    await_popup_closed(cx, window).await;
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("dock-tab-{original}"), cx);
        assert_eq!(window.find("popup-menu").role(), Some(gpui_kit::Role::Menu));
        window.press("down", cx);
        assert_eq!(window.find("dock-menu-close").focused(), Some(true));
        window.press("down", cx);
        assert_eq!(window.find("dock-menu-close-others").focused(), Some(true));
        window.press("escape", cx);
    })
    .unwrap();
    await_popup_closed(cx, window).await;
    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, cx| {
            seed_dock_tab(state, DockZoneId::Bottom, TRANSCODE_PLUGIN, cx)
        });
        window.render_frame(cx);
        window.click(
            dock_control_id(state.read(cx), DockZoneId::Bottom, "popout"),
            cx,
        );
        window.press("down", cx);
        assert_eq!(
            popup_action_item(window, &state, "shell.dock.popoutTab", cx).selected(),
            Some(true)
        );
        window.press("down", cx);
        assert_eq!(
            popup_action_item(window, &state, "shell.dock.popoutBottomDock", cx).selected(),
            Some(true)
        );
        window.press("escape", cx);
    })
    .unwrap();
    await_popup_closed(cx, window).await;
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
        window.click("command-item-5", cx);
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
fn footer_player_controls_and_error_dismiss(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.play_track(ids[0], cx);
            state.toggle_play_pause(cx);
            state.play_next(cx);
            state.play_previous(cx);
            state.cycle_playback_mode(cx);
            state.toggle_mute(cx);
            state.set_volume(0.4, cx);
            state.seek(12.0, cx);
        });
    });
    let snapshot = cx.update(|cx| state.read(cx).player_snapshot().clone());
    assert!((snapshot.volume - 0.4).abs() < 0.02);
    assert_eq!(snapshot.mode, PlaybackMode::RepeatAll);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        for id in ["player-previous", "player-stop", "player-next"] {
            assert_eq!(
                window.find(id).checked(),
                None,
                "transport actions are not toggles"
            );
        }
        assert_eq!(window.find("playback-mode-trigger").checked(), Some(true));

        window.click("player-play-pause", cx);
        window.click("player-next", cx);
        window.click("player-mute", cx);
        window.click("player-stop", cx);
    })
    .unwrap();
    assert_eq!(
        cx.update(|cx| state.read(cx).player_snapshot().status),
        rv_audio::PlayerStatus::Idle
    );
    settled_player(cx, &state);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut missing = sample_track(4, "Missing");
            missing.path = state
                .app()
                .data_dir()
                .join("missing.flac")
                .display()
                .to_string();
            let id = seed_one_track(state, cx, missing);
            state.play_track(id, cx);
        })
    });
    let failure = settled_player(cx, &state);
    assert_eq!(failure.status, rv_audio::PlayerStatus::Error);
    assert!(failure.error_message.is_some());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("player-error-dismiss").visible());
        window.click("player-error-dismiss", cx);
        assert!(state.read(cx).player_snapshot().error_message.is_none());
        assert!(window.try_find("player-error-dismiss").is_none());
    })
    .unwrap();
    assert!(settled_player(cx, &state).error_message.is_none());
}

#[gpui_kit::test]
fn shell_accesskit_names_footer_results_and_announces_toasts(cx: &mut TestAppContext) {
    use gpui_kit::accesskit::{Live, Role};
    use rv_ui_kit::components::toast::accesskit_probe;
    // The command list container is rendered by `gpui_component::command`, which gives it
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
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::shell_accesskit_names_footer_results_and_announces_toasts",
                "--nocapture",
            ])
            .env("GPUI_A11Y_ACTIVE", "1")
            .status()
            .unwrap();
        assert!(
            status.success(),
            "accessibility tree check failed: {status}"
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
        let footer = window.find("unified-footer");
        assert_eq!(footer.role(), Some(Role::ContentInfo));
        assert_eq!(
            footer.label(),
            Some(workbench.t("shell.footer.label").as_str())
        );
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
            .find(|node| node["element_id"] == "Name(\"command-list-container\")")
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
    icons: std::cell::RefCell<HashSet<String>>,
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
            gpui_kit::component::set_icon_resolver(cx, |path, cx| {
                cx.global::<CaptionTestPlatform>()
                    .icons
                    .borrow_mut()
                    .insert(path.to_owned());
                None
            });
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

    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let popout = cx.update(|cx| {
        let id = state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Left, true, cx);
            state.set_dock_width(DockZoneId::Left, 400., cx);
            state.set_dock_open(DockZoneId::Right, false, cx);
            state.popout_bottom_dock(cx);
            state
                .workspace()
                .bottom_dock_popped_out_window_id
                .clone()
                .unwrap()
        });
        crate::app::open_popout_window(state.clone(), id, cx).unwrap()
    });
    for handle in [main, popout] {
        enable_client_caption(cx, handle);
    }
    for (windows, linux) in [(true, false), (false, false), (false, true)] {
        for decorations in [
            Decorations::Server,
            Decorations::Client {
                tiling: Default::default(),
            },
        ] {
            for maximize in [false, true] {
                for maximized in [false, true] {
                    for (handle, target, hit_area) in [
                        (main, "top-titlebar", "titlebar-drag-leading"),
                        (popout, "popout-title", "popout-title"),
                    ] {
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
fn client_caption_controls_render_and_interact_in_both_headers(cx: &mut TestAppContext) {
    use crate::layout::client_caption_controls::CaptionWindowAction;
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let popout = cx.update(|cx| {
        let id = state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Right, false, cx);
            state.popout_bottom_dock(cx);
            state
                .workspace()
                .bottom_dock_popped_out_window_id
                .clone()
                .unwrap()
        });
        crate::app::open_popout_window(state.clone(), id, cx).unwrap()
    });
    for window in [main, popout] {
        enable_client_caption(cx, window);
    }
    for (locale, width) in [
        (Locale::EnUs, 720.),
        (Locale::EnUs, 1280.),
        (Locale::Ar, 720.),
        (Locale::Ar, 1280.),
    ] {
        cx.update(|cx| state.update(cx, |state, cx| state.set_locale(locale, cx)));
        for handle in [main, popout] {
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
                let neighbor = window
                    .find(if handle == main {
                        "titlebar-trailing"
                    } else {
                        "popout-dock-back"
                    })
                    .bounds();
                if locale == Locale::Ar {
                    assert!(close.bounds().right() <= zoom.bounds().left());
                    assert!(zoom.bounds().right() <= minimize.bounds().left());
                    assert!(caption.right() <= neighbor.left());
                } else {
                    assert!(minimize.bounds().right() <= zoom.bounds().left());
                    assert!(zoom.bounds().right() <= close.bounds().left());
                    assert!(neighbor.right() <= caption.left());
                }
                let header = window
                    .find(if handle == main {
                        "top-titlebar"
                    } else {
                        "popout-titlebar"
                    })
                    .bounds();
                assert!(caption.left() >= header.left() && caption.right() <= header.right());
                let content = window
                    .find(if handle == main {
                        "command-center-trigger"
                    } else {
                        "popout-title"
                    })
                    .bounds();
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
                cx.global::<CaptionTestPlatform>()
                    .icons
                    .borrow_mut()
                    .clear();
                window.render_frame(cx);
                assert!(
                    cx.global::<CaptionTestPlatform>()
                        .icons
                        .borrow()
                        .contains("icons/window-restore.svg")
                );
                window.click("caption-zoom", cx);
                cx.global::<CaptionTestPlatform>()
                    .icons
                    .borrow_mut()
                    .clear();
                window.render_frame(cx);
                let icons = cx.global::<CaptionTestPlatform>().icons.borrow();
                for icon in [
                    "icons/window-minimize.svg",
                    "icons/window-maximize.svg",
                    "icons/window-close.svg",
                ] {
                    assert!(icons.contains(icon), "missing {icon}");
                }
            })
            .unwrap();
        }
    }
    for handle in [main, popout] {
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
                        position: window
                            .find(if handle == main {
                                "titlebar-drag-leading"
                            } else {
                                "popout-title"
                            })
                            .bounds()
                            .center(),
                        ..Default::default()
                    };
                    window.dispatch_event(gpui_kit::PlatformInput::MouseDown(event), cx);
                    assert_eq!(
                        cx.global::<CaptionTestPlatform>().actions.len(),
                        usize::from(maximize)
                    );
                    let event = gpui_kit::MouseDownEvent {
                        button: gpui_kit::MouseButton::Right,
                        position: window
                            .find(if handle == main {
                                "titlebar-drag-leading"
                            } else {
                                "popout-title"
                            })
                            .bounds()
                            .center(),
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
}

#[gpui_kit::test]
fn client_caption_main_close_keeps_quit_guard_and_closes_when_unblocked(cx: &mut TestAppContext) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    enable_client_caption(cx, main);
    for dirty in [true, false] {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                set_test_tab_dirty(state, dirty, cx);
                if !dirty {
                    state.begin_long_task("caption-test", cx);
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
    cx.update(|cx| state.update(cx, |state, cx| state.end_long_task("caption-test", cx)));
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
fn client_caption_popout_close_docks_tabs_back_once(cx: &mut TestAppContext) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    for bottom in [false, true] {
        let (id, tabs) = cx.update(|cx| {
            state.update(cx, |state, cx| {
                if bottom {
                    state.popout_bottom_dock(cx);
                } else {
                    seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
                    let tab = state
                        .active_tab(DockZoneId::Right)
                        .map(|tab| tab.id.clone())
                        .unwrap();
                    state.open_popout_tab(tab, cx);
                }
                let popout = state.workspace().popouts.values().next().unwrap();
                let tabs = if bottom {
                    state.root_tab_ids(DockZoneId::Bottom).to_vec()
                } else {
                    vec![popout.tab_id.clone().unwrap()]
                };
                (popout.window_id.clone(), tabs)
            })
        });
        let popout =
            cx.update(|cx| crate::app::open_popout_window(state.clone(), id.clone(), cx).unwrap());
        enable_client_caption(cx, popout);
        cx.update_window(popout, |_, window, cx| {
            window.render_frame(cx);
            window.click("caption-close", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            let workspace = state.read(cx).workspace();
            assert!(!workspace.popouts.contains_key(&id));
            assert!(workspace.bottom_dock_popped_out_window_id.is_none());
            let zone = if bottom {
                DockZoneId::Bottom
            } else {
                DockZoneId::Right
            };
            for tab in tabs {
                assert!(workspace.tabs.contains_key(&tab));
                assert_eq!(workspace.docks.locate(&tab).unwrap().zone, zone);
            }
            workspace.validate().unwrap();
            assert!(!state.read(cx).quit_confirmed());
        });
        cx.run_until_parked();
        assert!(cx.update(|cx| !cx.windows().contains(&popout) && cx.windows().contains(&main)));
    }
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
    let resume = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let resume = state.gate_player_for_test(cx);
            state.play_track(track_id, cx);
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
                state.player_snapshot().cover_hash.as_deref(),
                Some("coverhash")
            );
            resume
        })
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(format!("cover-{track_id}-44"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        let image = state.read(cx).image_viewer_image().expect("current cover");
        assert_eq!(image.size(0).width.0, 3);
        window.press("escape", cx);
    })
    .unwrap();
    resume.send(()).unwrap();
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
fn footer_previews_the_first_cover_added_during_playback(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let (app, id, mut track) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let app = state.app().clone();
            let audio = app.data_dir().join("first-cover.wav");
            let track = sample_wav(&audio, 1, "Before the edit", 60_000);
            let id = seed_one_track(state, cx, track.clone());
            state.set_has_cover_filter(Some(false), cx);
            // The headless sink advances faster than wall-clock time.
            state.set_playback_mode(PlaybackMode::RepeatOne, cx);
            state.play_track(id, cx);
            (app, id, track)
        })
    });
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).player_worker_idle_for_test())
    });
    assert_eq!(
        app.audio_player().state().status,
        rv_audio::PlayerStatus::Playing
    );
    let cover = format!("cover-{id}-44");
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(cover.clone()).is_none());
        assert_eq!(
            window.find("footer-brand-mark").bounds().size,
            size(px(28.), px(28.))
        );
    })
    .unwrap();

    let png = rgba_png(4);
    let hash = rv_db::cover_hash(&png);
    cache_cover(
        &app,
        id,
        std::path::Path::new(&track.path),
        &png,
        &hash[..16],
    );
    track.title = Some("After the edit".into());
    track.has_cover = true;
    track.cover_hash = Some(hash);
    assert_eq!(
        app.repo().upsert_tracks(&[track]).unwrap().track_ids_by_key["track-1"],
        id
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.enable_async_track_reloads_for_test();
            state.apply_backend_event_for_test(
                BackendEvent::LibraryChanged(rv_core::LibraryChangedPayload {
                    reason: rv_core::LibraryChangeReason::Edit,
                    track_ids: vec![id],
                }),
                cx,
            );
        });
    });
    wait_until(cx, |cx| cx.update(|cx| !state.read(cx).tracks_loading()));
    cx.update_window(window, |_, window, cx| {
        let snapshot = state.read(cx);
        assert!(
            snapshot.tracks_page().rows.is_empty(),
            "the missing-cover filter should hide the edited row"
        );
        assert!(
            !snapshot.player_snapshot().has_cover,
            "the loaded audio still has its original metadata"
        );
        assert_eq!(
            snapshot.player_snapshot().status,
            rv_audio::PlayerStatus::Playing
        );
        window.render_frame(cx);
        assert_eq!(window.find("footer-title").label(), Some("After the edit"));
        window.click(cover, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let snapshot = state.read(cx);
        assert_eq!(snapshot.image_viewer().title, "After the edit");
        assert_eq!(snapshot.image_viewer_image().unwrap().size(0).width.0, 4);
    });
}

#[gpui_kit::test]
fn footer_refreshes_the_track_reached_during_a_filtered_reload(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let (app, ids, mut bravo) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let app = state.app().clone();
            let alpha = sample_wav(&app.data_dir().join("alpha.wav"), 1, "Alpha", 60_000);
            let bravo = sample_wav(&app.data_dir().join("bravo.wav"), 2, "Old Bravo", 60_000);
            let ids = [
                seed_one_track(state, cx, alpha),
                seed_one_track(state, cx, bravo.clone()),
            ];
            state.set_has_cover_filter(Some(false), cx);
            state.play_track(ids[0], cx);
            (app, ids, bravo)
        })
    });
    assert_eq!(settled_player(cx, &state).track_id, Some(ids[0]));

    let png = rgba_png(5);
    let hash = rv_db::cover_hash(&png);
    cache_cover(
        &app,
        ids[1],
        std::path::Path::new(&bravo.path),
        &png,
        &hash[..16],
    );
    bravo.title = Some("Fresh Bravo".into());
    bravo.has_cover = true;
    bravo.cover_hash = Some(hash.clone());
    app.repo().upsert_tracks(&[bravo.clone()]).unwrap();

    let (gate, mut reload) = CompletionGate::new();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.enable_async_track_reloads_for_test();
            state.gate_track_reload_for_test(gate);
            state.apply_backend_event_for_test(
                BackendEvent::LibraryChanged(rv_core::LibraryChangedPayload {
                    reason: rv_core::LibraryChangeReason::Edit,
                    track_ids: vec![ids[1]],
                }),
                cx,
            );
        });
    });
    reload.assert_ready(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.play_next(cx);
            assert_eq!(state.player_snapshot().track_id, Some(ids[1]));
            assert!(state.tracks_loading());
        });
    });
    let audio = settled_player(cx, &state);
    assert_eq!(audio.track_id, Some(ids[1]));
    assert_eq!(audio.title, "Fresh Bravo");
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("footer-title").label(), Some("Fresh Bravo"));
    })
    .unwrap();

    bravo.title = Some("Latest Bravo".into());
    app.repo().upsert_tracks(&[bravo]).unwrap();
    reload.release(cx);
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).playing_track().is_some())
    });
    cx.update_window(window, |_, window, cx| {
        let snapshot = state.read(cx);
        assert!(!snapshot.tracks_loading());
        assert_eq!(
            snapshot
                .tracks_page()
                .rows
                .iter()
                .map(|row| row.id)
                .collect::<Vec<_>>(),
            [ids[0]]
        );
        let playing = snapshot.playing_track().expect("refreshed playing row");
        assert_eq!(playing.id, ids[1]);
        assert_eq!(playing.title.as_deref(), Some("Latest Bravo"));
        assert_eq!(playing.cover_hash.as_deref(), Some(hash.as_str()));
        window.render_frame(cx);
        assert_eq!(window.find("footer-title").label(), Some("Latest Bravo"));
        window.click(format!("cover-{}-44", ids[1]), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let image = state
            .read(cx)
            .image_viewer_image()
            .expect("updated player cover");
        assert_eq!(image.size(0).width.0, 5);
    });
}

#[gpui_kit::test]
fn popout_windows_close_when_docked_back(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let tab_id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_native_dialogs_enabled(true);
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            state
                .active_tab(DockZoneId::Right)
                .map(|tab| tab.id.clone())
                .unwrap()
        })
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| state.open_popout_tab(tab_id, cx));
    });
    for _ in 0..10 {
        cx.run_until_parked();
    }
    let popout_id = cx.update(|cx| {
        state
            .read(cx)
            .workspace()
            .popouts
            .keys()
            .next()
            .cloned()
            .unwrap()
    });
    assert!(cx.update(|cx| crate::app::popout_window_tracked(&popout_id, cx)));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.dock_back_popout(popout_id.clone(), cx)
        });
    });
    for _ in 0..10 {
        cx.run_until_parked();
    }
    assert!(cx.update(|cx| !state.read(cx).workspace().popouts.contains_key(&popout_id)));
    assert!(cx.update(|cx| !crate::app::popout_window_tracked(&popout_id, cx)));
    render(cx, window);
}

#[gpui_kit::test]
fn resize_drag_tracks_outside_the_handle(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Left, true, cx);
            state.set_dock_width(DockZoneId::Left, 220.0, cx);
            state.begin_resize_drag(DockZoneId::Left, 0.0, cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.simulate_mouse_move(gpui_kit::point(px(90.), px(240.)), cx);
    })
    .unwrap();
    let width = cx.update(|cx| {
        let state = state.read(cx);
        assert_eq!(state.workspace().docks.left.size, 220);
        state
            .dock_layout_slice()
            .read(cx)
            .dock_size(DockZoneId::Left)
    });
    assert!(
        width > 220,
        "drag outside the strip should grow the dock, got {width}"
    );
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("top-titlebar", cx);
    })
    .unwrap();
    cx.update(|cx| {
        let state = state.read(cx);
        assert!(!state.dock_layout_slice().read(cx).docks_resizing());
        let committed = state
            .dock_layout_slice()
            .read(cx)
            .dock_size(DockZoneId::Left);
        assert!(committed >= width);
        assert_eq!(state.workspace().docks.left.size, committed);
    });
}

#[gpui_kit::test]
fn worklist_menu_duplicate_name_and_clear_dialog(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    render(cx, window);
    let original = cx.update(|cx| state.read(cx).active_worklist().unwrap().name.clone());
    let active = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("worklist-tab-{active}"), cx);
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let label = popup_action(window, &state, "shell.worklists.action.duplicate", cx)
            .label()
            .unwrap_or("")
            .to_owned();
        assert!(!label.contains("shell."), "{label}");
        click_popup_action(window, &state, "shell.worklists.action.duplicate", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let copy_name = cx.update(|cx| state.read(cx).active_worklist().unwrap().name.clone());
    let expected = cx.update(|cx| {
        state.read(cx).t_args(
            "shell.worklists.duplicateName",
            &[("name", original.as_str())],
        )
    });
    assert_eq!(copy_name, expected);
    let from = cx.update(|cx| state.read(cx).worklists()[0].id);
    let to = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.move_tracks_between_worklists(from, to, ids, cx);
            state.request_clear_worklist(to, cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let dialog = window.find("clear-confirm-dialog").bounds();
        assert!(dialog.size.height.as_f32() > 34.0);
        assert!(dialog.origin.y.as_f32() > 34.0 || dialog.size.height.as_f32() > 80.0);
        window.click("worklist-clear-cancel", cx);
    })
    .unwrap();
    assert!(cx.update(|cx| state.read(cx).clear_confirm_worklist_id().is_none()));
}

#[gpui_kit::test]
fn footer_mute_modes_and_narrow_width(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("player-mute").label(),
            Some(state.read(cx).t("player.mute").as_str())
        );
        window.click("player-mute", cx);
        let volume = window
            .find("player-volume-percent")
            .label()
            .unwrap_or("")
            .to_owned();
        assert_eq!(volume, "Muted 0%");
        assert_eq!(
            window.find("player-mute").label(),
            Some(state.read(cx).t("player.unmute").as_str())
        );
        let toggle = window
            .find("player-play-pause-wrap")
            .label()
            .unwrap_or("")
            .to_owned();
        let next = window
            .find("player-next-wrap")
            .label()
            .unwrap_or("")
            .to_owned();
        assert_eq!(toggle, "Play");
        assert_eq!(next, "Next track");
        let slider = window.find("player-volume");
        assert_eq!(slider.role(), Some(gpui_kit::Role::Slider));
        assert_eq!(slider.label(), Some("Volume"));
        assert_eq!(
            window.find("player-previous").role(),
            Some(gpui_kit::Role::Button)
        );
        assert!(
            window
                .within("player-volume")
                .find("slider-bar-container")
                .visible()
        );
        window.click("player-volume", cx);
        assert_eq!(window.find("player-volume").focused(), Some(true));
    })
    .unwrap();
    for key in ["home", "up"] {
        cx.update_window(window, |_, window, cx| window.press(key, cx))
            .unwrap();
    }
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("player-volume-percent").label(),
            Some("Volume 1%")
        );
    })
    .unwrap();
    for (mode, locale_key) in [
        (PlaybackMode::RepeatAll, "player.mode.repeatAll"),
        (PlaybackMode::RepeatOne, "player.mode.repeatOne"),
        (PlaybackMode::Random, "player.mode.random"),
        (PlaybackMode::Shuffle, "player.mode.shuffle"),
        (PlaybackMode::Sequential, "player.mode.sequential"),
    ] {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("playback-mode-trigger", cx);
            let state = state.read(cx);
            assert_eq!(state.player_snapshot().mode, mode);
            let label = format!("{}: {}", state.t("player.mode.label"), state.t(locale_key));
            assert_eq!(
                window.find("playback-mode-trigger").label(),
                Some(label.as_str())
            );
        })
        .unwrap();
    }
    let narrow = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(720.), px(540.)),
                })),
                ..WindowOptions::default()
            },
            cx,
            |window, cx| cx.new(|cx| crate::AppRootView::new(state.clone(), window, cx)),
        )
        .unwrap()
        .0
    });
    render(cx, narrow);
    cx.update_window(narrow, |_, window, cx| {
        window.render_frame(cx);
        let footer = window.find("unified-footer").bounds();
        assert!(
            footer.size.width.as_f32() <= 720.5,
            "{}",
            footer.size.width.as_f32()
        );
        let children = window.within("unified-footer").elements();
        assert!(children.len() >= 12, "footer controls {children:?}");
        for element in children {
            let bounds = element.bounds();
            let hidden_thumb =
                element.path().last() == Some(&gpui_kit::ElementId::named_usize("slider-thumb", 0));
            assert!(hidden_thumb || element.visible(), "{element:?}");
            assert!(
                bounds.left() >= footer.left()
                    && bounds.right() <= footer.right()
                    && bounds.top() >= footer.top()
                    && bounds.bottom() <= footer.bottom(),
                "{element:?} exceeds {footer:?}"
            );
        }
    })
    .unwrap();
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
            Some(rv_i18n::t(Locale::EnUs, "transcode.command.open"))
        );
        window.click("command-center-backdrop", cx);
    })
    .unwrap();
    assert!(!cx.update(|cx| state.read(cx).command_center_open()));
    for (locale, command, trigger, volume) in [
        (
            Locale::ZhHans,
            rv_i18n::t(Locale::ZhHans, "shell.dock.newChat"),
            "搜索曲目，或输入 > 运行命令…",
            "音量 100%",
        ),
        (
            Locale::Ar,
            rv_i18n::t(Locale::Ar, "shell.dock.newChat"),
            "ابحث عن المقاطع أو اكتب > للأوامر…",
            "مستوى الصوت 100%",
        ),
    ] {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_locale(locale, cx);
                state.open_command_center(crate::state::CommandCenterMode::Command, cx);
            });
        });
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            for (id, expected) in [
                ("command-center-trigger", trigger),
                ("command-trigger-text", trigger),
                ("player-volume-percent", volume),
            ] {
                assert_eq!(window.find(id).label(), Some(expected), "{locale} {id}");
            }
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
            let plugin = state.t("transcode.name");
            state.set_command_center_query(format!(">{plugin} ›"), cx);
        });
        window.render_frame(cx);
        assert!(window.find("command-empty").visible());

        state.update(cx, |state, cx| {
            state.set_command_center_query(">AI Chat ›".into(), cx);
        });
        window.render_frame(cx);
        for (index, label) in ["AI Chat › Providers", "AI Chat › Skills", "AI Chat › MCP"]
            .into_iter()
            .enumerate()
        {
            let row = window
                .try_find(format!("command-item-{index}"))
                .expect(label);
            assert_eq!(row.label(), Some(label));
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
        assert!(window.find("mcp-workbench").visible());
    })
    .unwrap();
}

fn near(actual: f32, expected: f32) -> bool {
    (actual - expected).abs() < 2.0
}

#[gpui_kit::test]
fn workspace_layout_titlebar_spans_docks_and_owns_traffic_clearance(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    for locale in [Locale::EnUs, Locale::Ar] {
        for left_open in [true, false] {
            cx.update(|cx| {
                state.update(cx, |state, cx| {
                    state.set_locale(locale, cx);
                    state.set_dock_open(DockZoneId::Left, left_open, cx);
                    state.set_dock_open(DockZoneId::Right, true, cx);
                    state.set_dock_width(DockZoneId::Left, 300.0, cx);
                    state.set_dock_width(DockZoneId::Right, 360.0, cx);
                })
            });
            render(cx, window);
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let title = window.find("top-titlebar").bounds();
                let tabs = window.find("project-tabs-bar").bounds();
                let footer = window.find("unified-footer").bounds();
                let top = crate::menu::IN_WINDOW_MENU_HEIGHT;
                assert_eq!(title.left(), px(0.));
                assert_eq!(title.top(), px(top));
                assert_eq!(title.size.width, window.viewport_size().width);
                assert_eq!(title.size.height, px(rv_core::TOP_BAR_HEIGHT as f32));
                assert_eq!(tabs.top(), title.bottom());
                assert_eq!(tabs.size.height, px(34.));
                let zones = if left_open {
                    vec!["left", "right"]
                } else {
                    vec!["right"]
                };
                for zone in zones {
                    let dock = window.find(format!("dock-{zone}-panel")).bounds();
                    assert_eq!(dock.top(), title.bottom(), "{locale:?} {zone}");
                    assert_eq!(dock.bottom(), footer.top());
                }
                if current_platform() == SupportedPlatform::Darwin {
                    let inset = rv_core::MAC_TRAFFIC_LIGHTS_INSET_PX as f32;
                    let leading = window.find("titlebar-leading").bounds();
                    if locale == Locale::Ar {
                        let trailing = window.find("titlebar-trailing").bounds();
                        assert!(near(trailing.left().as_f32(), inset + rv_core::SPACE_8));
                        assert!(near(
                            (title.right() - leading.right()).as_f32(),
                            inset + rv_core::SPACE_8
                        ));
                    } else {
                        assert!(near(leading.left().as_f32(), inset + rv_core::SPACE_4));
                    }
                }
            })
            .unwrap();
        }
    }
}

#[gpui_kit::test]
fn titlebar_root_rerenders_for_workbench_changes(cx: &mut TestAppContext) {
    let Boot {
        window,
        view,
        state,
    } = boot_with(cx, BootOptions::NO_BRIDGES);
    render(cx, window);
    for change in 0..4 {
        let before = cx.read(|cx| view.read(cx).render_count_for_test);
        cx.update(|cx| {
            state.update(cx, |state, cx| match change {
                0 => state.toggle_dock(DockZoneId::Left, cx),
                1 => state.set_search_text("titlebar search", cx),
                2 => state.set_theme(ThemePreference::Light, cx),
                _ => state.set_locale(Locale::Ar, cx),
            })
        });
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.draw(cx).clear(cx);
            assert!(
                view.read(cx).render_count_for_test > before,
                "change {change}"
            );
            if change == 0 {
                assert!(window.try_find("dock-left-panel").is_some());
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
                    window.find("titlebar-leading").bounds().left()
                        > window.find("titlebar-trailing").bounds().left()
                );
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn system_dark_tracks_theme_preference(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_theme(ThemePreference::System, cx));
        state.update(cx, |state, cx| state.set_system_dark(true, cx));
        assert!(state.read(cx).is_dark());
        assert!(cx.theme().is_dark());
        state.update(cx, |state, cx| state.set_system_dark(false, cx));
        assert!(!state.read(cx).is_dark());
        assert!(!cx.theme().is_dark());
        state.update(cx, |state, cx| state.set_theme(ThemePreference::Dark, cx));
        state.update(cx, |state, cx| state.set_system_dark(false, cx));
        assert!(state.read(cx).is_dark());
        assert!(cx.theme().is_dark());
    });
}

#[gpui_kit::test]
fn dock_tab_body_unmounts_closed_and_moved_panes(cx: &mut TestAppContext) {
    let Boot {
        window,
        view,
        state,
    } = boot(cx);
    let (chat, transcode) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            seed_dock_tab(state, DockZoneId::Right, TRANSCODE_PLUGIN, cx);
            let ids = state.root_tab_ids(DockZoneId::Right).to_vec();
            state.activate_dock_tab(&ids[0], cx);
            (ids[0].clone(), ids[1].clone())
        })
    });
    let pane = format!("chat-tab-pane-{chat}");
    let other = format!("transcode-pane-{transcode}");
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .within("dock-right-panel")
                .try_find(gpui_kit::SharedString::from(pane.clone()))
                .is_some()
        );
        assert!(
            window
                .within("dock-right-panel")
                .try_find(gpui_kit::SharedString::from(other))
                .is_none(),
            "inactive pane stayed mounted"
        );
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.move_tab(
                chat.clone(),
                DockZoneId::Left,
                crate::state::active_group_placement(),
                cx,
            );
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .within("dock-right-panel")
                .try_find(gpui_kit::SharedString::from(pane.clone()))
                .is_none(),
            "moved pane stayed in the old zone"
        );
        assert!(
            window
                .within("dock-left-panel")
                .try_find(gpui_kit::SharedString::from(pane.clone()))
                .is_some()
        );
    })
    .unwrap();
    let (body, mounted_pane) = cx.update(|cx| {
        let panel = view.read(cx).dock_for_test(DockZoneId::Left);
        let group_id = state
            .read(cx)
            .workspace()
            .docks
            .locate(&chat)
            .unwrap()
            .group_id;
        let group = panel.read(cx).group_for_test(&group_id);
        let body = group.read(cx).body_for_test().expect("left dock body");
        let mounted = body
            .upgrade()
            .unwrap()
            .read(cx)
            .mounted_pane_for_test()
            .unwrap();
        (body, mounted)
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| state.close_dock_tab(&chat, cx));
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find(gpui_kit::SharedString::from(pane))
                .is_none()
        );
    })
    .unwrap();
    cx.run_until_parked();
    assert!(body.upgrade().is_none(), "last dock body stayed alive");
    assert!(
        mounted_pane.upgrade().is_none(),
        "last dock pane stayed mounted"
    );
}

#[gpui_kit::test]
fn failed_single_tab_popout_restores_its_slot_and_active_tab(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let zone = DockZoneId::Left;
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            for plugin in [CHAT_PLUGIN, TRANSCODE_PLUGIN, CHAT_PLUGIN] {
                seed_dock_tab(state, zone, plugin, cx);
            }
            state.set_native_dialogs_enabled(true);
            state.root_tab_ids(zone).to_vec()
        })
    });
    for active in [&ids[0], &ids[1]] {
        cx.update(|cx| {
            crate::app::fail_next_auxiliary_open_for_test(cx);
            state.update(cx, |state, cx| {
                state.activate_dock_tab(active, cx);
                state.open_popout_tab(ids[1].clone(), cx);
                assert_eq!(state.root_tab_ids(zone), [ids[0].clone(), ids[2].clone()]);
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let state = state.read(cx);
            assert!(state.workspace().popouts.is_empty());
            assert_eq!(state.root_tab_ids(zone), ids);
            assert_eq!(&state.active_tab(zone).unwrap().id, active);
            assert!(state.workspace().docks.left.open);
            assert_eq!(cx.windows(), [window]);
        });
    }

    let (app, handle, popout_id) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_dock_open(zone, false, cx);
            state.open_popout_tab(ids[1].clone(), cx);
            let id = state.workspace().popouts.keys().next().unwrap().clone();
            (state.app().clone(), state.tokio_handle().clone(), id)
        })
    });
    cx.run_until_parked();
    assert!(cx.update(|cx| crate::app::popout_window_tracked(&popout_id, cx)));
    cx.update(|cx| {
        crate::app::close_auxiliary_windows(cx);
        let restored = cx.new(|cx| WorkbenchState::new(app.clone(), handle, cx));
        restored.update(cx, |state, _| state.set_native_dialogs_enabled(true));
        crate::app::GpuiShellRuntime::open_main(restored.clone(), true, cx);
        assert_eq!(
            restored.read(cx).root_tab_ids(zone),
            [ids[0].clone(), ids[2].clone()]
        );
        crate::app::fail_next_auxiliary_open_for_test(cx);
        crate::app::GpuiShellRuntime::restore_popouts(&restored, cx);
        let saved = app.get_settings().unwrap().workspace;
        let restored = restored.read(cx);
        assert_eq!(restored.root_tab_ids(zone), ids);
        assert_eq!(restored.active_tab(zone).unwrap().id, ids[1]);
        assert!(!restored.workspace().docks.left.open);
        assert_eq!(saved, *restored.workspace());
        assert!(saved.popouts.is_empty());
    });
}

#[gpui_kit::test]
fn popout_restart_prunes_orphans_and_recovers_the_saved_group_slot(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let zone = DockZoneId::Left;
    let (app, tokio, tabs, window, group) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            for _ in 0..3 {
                seed_dock_tab(state, zone, TRANSCODE_PLUGIN, cx);
            }
            let tabs = state.root_tab_ids(zone).to_vec();
            let group = state
                .workspace()
                .docks
                .left
                .active_group_id
                .clone()
                .unwrap();
            state.open_popout_tab(tabs[1].clone(), cx);
            assert_eq!(state.root_tab_ids(zone), [tabs[0].clone(), tabs[2].clone()]);
            let window = state.workspace().popouts.keys().next().unwrap().clone();
            (
                state.app().clone(),
                state.tokio_handle().clone(),
                tabs,
                window,
                group,
            )
        })
    });
    let sidecar = app.data_dir().join("popout-positions.json");
    let mut saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&sidecar).unwrap()).unwrap();
    assert_eq!(
        saved[&window],
        serde_json::json!({"zone":"left","group_id":group,"index":1})
    );
    saved["orphan"] = saved[&window].clone();
    std::fs::write(&sidecar, serde_json::to_vec(&saved).unwrap()).unwrap();

    cx.update(|cx| {
        let restored = cx.new(|cx| WorkbenchState::new(app.clone(), tokio, cx));
        restored.update(cx, |state, cx| {
            assert_eq!(
                state.prepare_popout_restore(cx),
                std::slice::from_ref(&window)
            );
            let pruned: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&sidecar).unwrap()).unwrap();
            assert!(pruned.get("orphan").is_none());
            state.dock_back_popout(window, cx);
            assert_eq!(state.root_tab_ids(zone), tabs);
            assert_eq!(state.active_tab_in_group(&group).unwrap().id, tabs[1]);
            assert_eq!(app.get_settings().unwrap().workspace, *state.workspace());
        });
    });
    let persisted: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&sidecar).unwrap()).unwrap();
    assert_eq!(persisted, serde_json::json!({}));
}

#[gpui_kit::test]
fn dock_back_creates_a_group_when_the_original_collapsed(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let zone = DockZoneId::Left;
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_dock_tab(state, zone, TRANSCODE_PLUGIN, cx);
            let id = state.active_tab(zone).unwrap().id.clone();
            let original = state.workspace().docks.locate(&id).unwrap();
            state.open_popout_tab(id.clone(), cx);
            assert!(state.workspace().docks.left.root.is_none());
            let window = state.workspace().popouts.keys().next().unwrap().clone();
            state.dock_back_popout(window, cx);
            let restored = state.workspace().docks.locate(&id).unwrap();
            assert_eq!((restored.zone, restored.index), (zone, 0));
            assert_ne!(restored.group_id, original.group_id);
            assert_eq!(state.active_tab(zone).unwrap().id, id);
            state.workspace().validate().unwrap();
        });
    });
}

#[gpui_kit::test]
fn old_popout_sidecar_falls_back_to_the_active_group(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let zone = DockZoneId::Left;
    let (app, tokio, tabs, window) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            for _ in 0..2 {
                seed_dock_tab(state, zone, TRANSCODE_PLUGIN, cx);
            }
            let tabs = state.root_tab_ids(zone).to_vec();
            state.open_popout_tab(tabs[0].clone(), cx);
            let window = state.workspace().popouts.keys().next().unwrap().clone();
            (
                state.app().clone(),
                state.tokio_handle().clone(),
                tabs,
                window,
            )
        })
    });
    std::fs::write(
        app.data_dir().join("popout-positions.json"),
        serde_json::json!({
            (&window): {"index":0,"tab_order":tabs,"active_tab_id":tabs[0],"open":true}
        })
        .to_string(),
    )
    .unwrap();
    cx.update(|cx| {
        let restored = cx.new(|cx| WorkbenchState::new(app, tokio, cx));
        restored.update(cx, |state, cx| {
            assert_eq!(
                state.prepare_popout_restore(cx),
                std::slice::from_ref(&window)
            );
            state.dock_back_popout(window, cx);
            assert_eq!(state.root_tab_ids(zone), [tabs[1].clone(), tabs[0].clone()]);
            assert!(state.workspace().popouts.is_empty());
        });
    });
}

#[gpui_kit::test]
fn workspace_sanitizer_removes_unknown_plugins_and_repairs_groups(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let mut fixture = WorkspaceState::default();
    for (id, plugin) in [
        ("transcode", TRANSCODE_PLUGIN),
        ("unknown-left", "missing"),
        ("unknown-right", "missing"),
        ("unknown-popout", "missing"),
    ] {
        fixture.tabs.insert(
            id.into(),
            TabRecord {
                id: id.into(),
                plugin: plugin.into(),
                title: None,
                state: serde_json::Value::Null,
            },
        );
    }
    fixture
        .docks
        .place(
            "transcode".into(),
            DockZoneId::Left,
            Placement::ActiveGroup {
                new_group_id: "left".into(),
            },
        )
        .unwrap();
    fixture
        .docks
        .place(
            "unknown-left".into(),
            DockZoneId::Left,
            Placement::Split {
                group_id: "left".into(),
                edge: rv_core::DropEdge::Bottom,
                new_group_id: "removed".into(),
                new_split_id: "split".into(),
            },
        )
        .unwrap();
    fixture
        .docks
        .place(
            "unknown-right".into(),
            DockZoneId::Right,
            active_group_placement(),
        )
        .unwrap();
    fixture.popouts.insert(
        "popout".into(),
        rv_core::PopoutWindowState {
            window_id: "popout".into(),
            kind: rv_core::PopoutWindowKind::Tab,
            tab_id: Some("unknown-popout".into()),
            origin_dock: DockZoneId::Right,
            bounds: None,
        },
    );
    fixture.validate().unwrap();
    let chat = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.apply_synced_workspace(fixture, "fixture", cx);
            assert_eq!(state.workspace().tabs.len(), 2);
            assert!(state.workspace().popouts.is_empty());
            assert_eq!(state.root_tab_ids(DockZoneId::Left), ["transcode"]);
            assert_eq!(state.active_tab_in_group("left").unwrap().id, "transcode");
            state.workspace().validate().unwrap();
            let chat = state.active_tab(DockZoneId::Right).unwrap();
            assert_eq!(chat.plugin, CHAT_PLUGIN);
            chat.id.clone()
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.find("transcode-pane-transcode").visible());
        assert!(window.find(format!("chat-tab-pane-{chat}")).visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn dock_popout_clamp_overflow_and_context_menu(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_native_dialogs_enabled(true);
            state.set_dock_open(DockZoneId::Bottom, true, cx);
            state.set_dock_width(DockZoneId::Bottom, 400.0, cx);
            state.popout_bottom_dock(cx);
        });
    });
    for _ in 0..10 {
        cx.run_until_parked();
    }
    let popout = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .find(|handle| *handle != window)
            .expect("popout window")
    });
    render(cx, popout);
    cx.update_window(popout, |_, window, cx| {
        window.render_frame(cx);
        let panel = window.find("dock-bottom-panel").bounds();
        let host = window.find("popout-window").bounds();
        let titlebar = window.find("popout-titlebar").bounds();
        assert!(
            panel.size.height.as_f32() > 300.0,
            "popout bottom dock should fill the window, got {}",
            panel.size.height.as_f32()
        );
        assert!(height_near(panel.top(), titlebar.bottom().as_f32()));
        assert!(height_near(panel.bottom(), host.bottom().as_f32()));
        assert!(
            window
                .try_find(dock_control_id(
                    state.read(cx),
                    DockZoneId::Bottom,
                    "popout"
                ))
                .is_none()
        );
    })
    .unwrap();
    let narrow = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(720.), px(540.)),
                })),
                ..WindowOptions::default()
            },
            cx,
            |window, cx| cx.new(|cx| crate::AppRootView::new(state.clone(), window, cx)),
        )
        .unwrap()
        .0
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Left, true, cx);
            seed_dock_tab(state, DockZoneId::Right, TRANSCODE_PLUGIN, cx);
            state.set_dock_width(DockZoneId::Left, 480.0, cx);
            state.set_dock_width(DockZoneId::Right, 500.0, cx);
        });
    });
    render(cx, narrow);
    cx.update_window(narrow, |_, window, cx| {
        window.render_frame(cx);
        let center_min = px(rv_core::NARROW_CENTER_WIDTH_MIN as f32);
        let max_dock_width = window.find("workspace-stage").bounds().size.width - center_min;
        let left = window.find("dock-left-panel").bounds();
        let right = window
            .within("right-drawer")
            .find("dock-right-panel")
            .bounds();
        assert_eq!(left.size.width, max_dock_width);
        assert_eq!(right.size.width, max_dock_width);
        assert_eq!(window.find("center-column").bounds().size.width, center_min);
        window.press("escape", cx);
        assert!(
            window
                .find(dock_control_id(
                    state.read(cx),
                    DockZoneId::Left,
                    "overflow"
                ))
                .disabled()
                == Some(true)
        );
    })
    .unwrap();
    cx.update_window(narrow, |_, window, cx| {
        window.render_frame(cx);
        window.click(
            dock_control_id(state.read(cx), DockZoneId::Left, "overflow"),
            cx,
        );
    })
    .unwrap();
    render(cx, narrow);
    cx.update_window(narrow, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
    })
    .unwrap();
    let tab = cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_dock_tab(state, DockZoneId::Left, CHAT_PLUGIN, cx);
            state
                .active_tab(DockZoneId::Left)
                .map(|tab| tab.id.clone())
                .unwrap()
        })
    });
    render(cx, narrow);
    cx.update_window(narrow, |_, window, cx| {
        window.render_frame(cx);
        assert_ne!(
            window
                .find(dock_control_id(
                    state.read(cx),
                    DockZoneId::Left,
                    "overflow"
                ))
                .disabled(),
            Some(true)
        );
        window.right_click(gpui_kit::SharedString::from(format!("dock-tab-{tab}")), cx);
    })
    .unwrap();
    render(cx, narrow);
    cx.update_window(narrow, |_, window, cx| {
        window.render_frame(cx);
        window.hover("dock-menu-move-to", cx);
        assert!(window.try_find("dock-menu-move-left").is_none());
        assert!(window.find("dock-menu-move-right").visible());
        assert!(window.find("dock-menu-move-bottom").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn short_popout_overflow_menu_scrolls_the_keyboard_focus_into_view(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let (id, tabs) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            for _ in 0..12 {
                seed_dock_tab(state, DockZoneId::Bottom, TRANSCODE_PLUGIN, cx);
            }
            state.popout_bottom_dock(cx);
            let workspace = state.workspace();
            (
                workspace.bottom_dock_popped_out_window_id.clone().unwrap(),
                state.root_tab_ids(DockZoneId::Bottom).to_vec(),
            )
        })
    });
    let popout = cx.update(|cx| crate::app::open_popout_window(state.clone(), id, cx).unwrap());
    cx.simulate_window_resize(popout, size(px(720.), px(220.)));
    cx.update_window(popout, |_, window, cx| {
        window.activate_window();
        window.render_frame(cx);
        window.click(
            dock_control_id(state.read(cx), DockZoneId::Bottom, "overflow"),
            cx,
        );
        assert_eq!(tabs.len(), 12);
        let viewport = window.find("popout-window").bounds();
        let menu = window.find("popup-menu").bounds();
        assert!(menu.top() >= viewport.top());
        assert!(
            menu.bottom() <= viewport.bottom() - px(6.),
            "{menu:?} in {viewport:?}"
        );
        for (key, index) in [
            ("up", 11),
            ("up", 10),
            ("down", 11),
            ("down", 0),
            ("down", 1),
        ] {
            window.press(key, cx);
            let item = window.within("popup-menu").find(index as usize);
            assert_eq!(item.selected(), Some(true), "{key}");
            assert!(item.visible(), "{key}");
            let bounds = item.bounds();
            assert!(
                bounds.top() >= menu.top() && bounds.bottom() <= menu.bottom(),
                "{key}: {bounds:?} outside {menu:?}"
            );
        }
        window.press("enter", cx);
        assert_eq!(
            state
                .read(cx)
                .active_tab(DockZoneId::Bottom)
                .map(|tab| &tab.id),
            Some(&tabs[1])
        );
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
    let Boot { state, .. } = boot(cx);
    let window = cx.update(|cx| crate::app::GpuiShellRuntime::open_main(state.clone(), false, cx));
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
fn footer_volume_slider_release_persists_volume(cx: &mut TestAppContext) {
    use gpui_kit::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, point};
    let Boot { window, state, .. } = boot(cx);
    render(cx, window);
    let position = cx
        .update_window(window, |_, window, cx| {
            let bounds = window
                .within("player-volume")
                .find("slider-bar-container")
                .bounds();
            let position = point(bounds.left() + bounds.size.width * 0.25, bounds.center().y);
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
            position
        })
        .unwrap();
    cx.update(|cx| {
        let state = state.read(cx);
        assert!((state.player_snapshot().volume - 0.25).abs() < 0.02);
        assert_eq!(
            state.app().get_settings().unwrap().playback.volume,
            1.0,
            "Change only previews gain"
        );
    });
    cx.update_window(window, |_, window, cx| {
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
    settled_player(cx, &state);
    cx.update(|cx| {
        let state = state.read(cx);
        assert!(
            (state.app().get_settings().unwrap().playback.volume - 0.25).abs() < 0.02,
            "Release must persist gain"
        );
        assert!((state.settings().playback.volume - 0.25).abs() < 0.02);
    });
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
fn rtl_titlebar_dock_buttons_clear_physical_traffic_lights(cx: &mut TestAppContext) {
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
            state.set_dock_open(DockZoneId::Left, false, cx);
            state.set_dock_open(DockZoneId::Right, false, cx);
        });
        window.render_frame(cx);
        for id in [
            "titlebar-dock-left",
            "titlebar-dock-bottom",
            "titlebar-dock-right",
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
                    state.set_dock_open(DockZoneId::Left, false, cx);
                    state.set_dock_open(DockZoneId::Right, true, cx);
                    state.set_search_text(
                        "A long search that must leave room for clear and shortcut",
                        cx,
                    );
                });
                window.render_frame(cx);
                let trigger = window.find("command-trigger").bounds();
                let titlebar = window.find("top-titlebar").bounds();
                let leading = window.find("titlebar-leading").bounds();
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
                        trigger.left() >= toggles.right() && trigger.right() <= leading.left(),
                        "RTL trigger overlaps dock controls: trigger={trigger:?}, toggles={toggles:?}, leading={leading:?}"
                    );
                } else {
                    assert!(
                        trigger.left() >= leading.right() && trigger.right() <= toggles.left(),
                        "LTR trigger overlaps dock controls: trigger={trigger:?}, leading={leading:?}, toggles={toggles:?}"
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
fn unified_footer_keeps_volume_controls_within_viewport_at_narrow_width(cx: &mut TestAppContext) {
    use crate::ui_tree_audit::{assert_visible_not_clipped, assert_within_viewport};
    let Boot { window, state, .. } = boot_with(
        cx,
        BootOptions {
            start_bridges: false,
            size: size(px(600.), px(860.)),
        },
    );
    cx.update(|cx| state.update(cx, |state, cx| {
        let row = sample_wav(&state.app().data_dir().join("footer.wav"), 1, "A very long track title that must shrink to keep all playback and volume controls usable", 60_000);
        let id = seed_one_track(state, cx, row);
        state.play_track(id, cx);
        seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
    }));
    settled_player(cx, &state);
    for width in [600., 520., 640., 560., 1280.] {
        cx.simulate_window_resize(window, size(px(width), px(860.)));
        for right_open in [false, true] {
            cx.update(|cx| {
                state.update(cx, |state, cx| {
                    state.note_viewport(width as f64, 860.);
                    state.set_dock_open(DockZoneId::Right, right_open, cx);
                    assert_eq!(
                        state.right_drawer_open(),
                        right_open && width <= rv_core::RIGHT_DRAWER_MAX_WIDTH as f32
                    );
                })
            });
            for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
                cx.update(|cx| state.update(cx, |state, cx| state.set_locale(locale, cx)));
                render(cx, window);
                cx.update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    let ids = [
                        "unified-footer",
                        "footer-left",
                        "footer-center",
                        "footer-right",
                        "player-previous",
                        "player-play-pause",
                        "player-stop",
                        "player-next",
                        "playback-mode-trigger",
                        "player-mute",
                        "player-volume",
                        "player-volume-percent",
                    ];
                    assert_within_viewport(window, &ids);
                    assert_visible_not_clipped(window, &ids);
                    let left = window.find("footer-left").bounds();
                    let center = window.find("footer-center").bounds();
                    let right = window.find("footer-right").bounds();
                    assert!(
                        !left.intersects(&center)
                            && !center.intersects(&right)
                            && !left.intersects(&right)
                    );
                })
                .unwrap();
            }
        }
    }
}

#[gpui_kit::test]
fn unified_footer_stays_below_right_drawer_at_devtools_width(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot_with(
        cx,
        BootOptions {
            start_bridges: false,
            size: size(px(600.), px(860.)),
        },
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            state.note_viewport(600., 860.);
            state.set_dock_open(DockZoneId::Right, true, cx);
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let overlay = window.find("right-drawer").bounds();
        let footer = window.find("unified-footer").bounds();
        assert!(
            overlay.bottom() <= footer.top() + px(1.),
            "overlay {overlay:?} covers footer {footer:?}"
        );
    })
    .unwrap();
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
            state.set_dock_open(DockZoneId::Left, true, cx);
            state.set_dock_open(DockZoneId::Bottom, true, cx);
            state.open_command_center(crate::state::CommandCenterMode::Command, cx);
            state.set_command_center_query(">".into(), cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.press("up", cx);
        window.dispatch_action(Box::new(gpui_kit::component::input::SelectAll), cx);
        window.input("trans", cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(
            state.read(cx).command_center_mode(),
            crate::state::CommandCenterMode::Search
        );
        assert_eq!(state.read(cx).query().text.as_deref(), Some("trans"));
    });
    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(Box::new(gpui_kit::component::input::SelectAll), cx);
        window.input(">trans", cx);
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            state.read(cx).command_center_mode(),
            crate::state::CommandCenterMode::Command
        );
        assert!(state.read(cx).query().text.is_none());
        let options = window
            .within("command-results")
            .find_all_by_role(gpui_kit::Role::ListBoxOption);
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].selected(), Some(true));
        assert_eq!(
            options[0].label(),
            Some(state.read(cx).t("transcode.command.open").as_str())
        );
        assert!(options[0].visible());
        state.update(cx, |state, cx| {
            state.set_command_center_query(">".into(), cx)
        });
        window.render_frame(cx);
        window.press("up", cx);
        window.press("enter", cx);
    })
    .unwrap();
    let docks = cx.update(|cx| state.read(cx).workspace().docks.clone());
    assert!(
        !docks.left.open,
        "up should wrap to the last command and enter should reset the layout"
    );
    assert!(!docks.bottom.open);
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
        wait_until(cx, |cx| {
            cx.update(|cx| state.read(cx).player_worker_idle_for_test())
        });
        cx.update(|cx| {
            let state = state.read(cx);
            let actual = state.app().audio_player().state();
            for player in [state.player_snapshot(), &actual] {
                assert_eq!(player.track_id, Some(track));
                assert_eq!(player.status, rv_audio::PlayerStatus::Playing);
            }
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
            state.apply_menu_action(MenuAction::ViewFilterFormatFlac, cx);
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
    let ids = seed_tracks(&state, cx);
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
    let before = cx.read(|cx| state.read(cx).workspace().tabs.len());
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
    cx.read(|cx| assert_eq!(state.read(cx).workspace().tabs.len(), before));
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
            .workspace()
            .tabs
            .values()
            .filter_map(PropertiesTabState::from_record)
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
            .workspace()
            .tabs
            .values()
            .filter(|tab| {
                PropertiesTabState::from_record(tab).is_some_and(|tab| tab.track_ids.len() > 1)
            })
            .count()
    });
    assert_eq!(multi_count, 1);
    let prop_id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let id = state
                .workspace()
                .tabs
                .iter()
                .find_map(|(id, tab)| {
                    (PropertiesTabState::from_record(tab)
                        .is_some_and(|tab| tab.track_ids.len() == 1))
                    .then(|| id.clone())
                })
                .unwrap();
            set_test_draft(state, &id, true, cx);
            assert!(state.quit_guard_state(cx).properties_dirty);
            assert!(state.app().quit_guard().is_active());
            id
        })
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| state.close_dock_tab(&prop_id, cx));
    });
    assert!(!cx.update(|cx| state.read(cx).quit_guard_state(cx).properties_dirty));
    assert!(!cx.update(|cx| state.read(cx).app().quit_guard().is_active()));
    let multi = cx.read(|cx| {
        state
            .read(cx)
            .workspace()
            .tabs
            .iter()
            .find_map(|(id, tab)| {
                (PropertiesTabState::from_record(tab).is_some_and(|tab| tab.track_ids.len() > 1))
                    .then(|| id.clone())
            })
            .unwrap()
    });
    let (_, batch) =
        crate::test_support::open_pane::<rv_plugin_properties::BatchView>(cx, &state, &multi);
    cx.update(|cx| {
        batch.update(cx, |batch, cx| {
            batch.set_field_text("TITLE", "Batch draft".into(), cx)
        });
        state.update(cx, |state, cx| {
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            let chat = state
                .active_tab(DockZoneId::Right)
                .map(|tab| tab.id.clone())
                .unwrap();
            state.close_dock_tab(&chat, cx);
            assert!(state.quit_guard_state(cx).properties_dirty);
            state.reset_layout(cx);
            assert!(state.quit_guard_state(cx).properties_dirty);
            state.close_dock_tab(&multi, cx);
            assert!(!state.quit_guard_state(cx).properties_dirty);
            seed_properties_tab(state, vec![ids[2]], cx);
            let id = state
                .active_tab(DockZoneId::Bottom)
                .map(|tab| tab.id.clone())
                .unwrap();
            set_test_draft(state, &id, true, cx);
            state.set_dock_open(DockZoneId::Left, true, cx);
            state.set_dock_width(DockZoneId::Left, 420.0, cx);
            state.set_dock_width(DockZoneId::Right, 420.0, cx);
            state.set_bottom_height(320.0, cx);
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            let chat = state
                .active_tab(DockZoneId::Right)
                .map(|tab| tab.id.clone())
                .unwrap();
            state.open_popout_tab(chat, cx);
            let tab_ids = state.workspace().tabs.keys().cloned().collect::<Vec<_>>();
            let popouts = state.workspace().popouts.len();
            let worklist = state.workspace().active_worklist_id;
            let bounds = state.workspace().main_window_bounds.clone();
            let bottom_popout = state.workspace().bottom_dock_popped_out_window_id.clone();
            state.reset_layout(cx);
            assert!(state.quit_guard_state(cx).properties_dirty);
            assert!(state.app().quit_guard().is_active());
            assert!(state.workspace().tabs.contains_key(&id));
            assert_eq!(state.workspace().tabs.len(), tab_ids.len());
            for tab_id in tab_ids {
                assert!(state.workspace().tabs.contains_key(&tab_id));
            }
            assert_eq!(state.workspace().popouts.len(), popouts);
            assert_eq!(state.workspace().active_worklist_id, worklist);
            assert_eq!(state.workspace().main_window_bounds, bounds);
            assert_eq!(
                state.workspace().bottom_dock_popped_out_window_id,
                bottom_popout
            );
            assert!(!state.workspace().docks.left.open);
            assert_eq!(
                state.workspace().docks.left.size,
                i64::from(rv_core::LEFT_DOCK_WIDTH_DEFAULT)
            );
            assert!(state.workspace().docks.right.open);
            assert_eq!(
                state.workspace().docks.right.size,
                i64::from(rv_core::RIGHT_DOCK_WIDTH_DEFAULT)
            );
            assert!(!state.workspace().docks.bottom.open);
            assert_eq!(
                state.workspace().docks.bottom.size,
                i64::from(rv_core::BOTTOM_DOCK_HEIGHT_DEFAULT)
            );
            assert!(
                state
                    .root_tab_ids(DockZoneId::Bottom)
                    .iter()
                    .any(|tab_id| tab_id == &id)
            );
        });
    });
}

#[gpui_kit::test]
fn untitled_chat_tab_chip_uses_localized_fallback(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let tab_id = cx.update(|cx| {
        let snapshot = state.read(cx);
        let id = snapshot
            .active_tab(DockZoneId::Right)
            .map(|tab| tab.id.clone())
            .expect("chat tab");
        let tab = &snapshot.workspace().tabs[&id];
        assert_eq!(tab.plugin, CHAT_PLUGIN);
        assert!(tab.title.is_none());
        assert_eq!(
            crate::state::localized_tab_title(snapshot, tab, cx),
            snapshot.t("agent.name")
        );
        id
    });
    let english = cx.update(|cx| state.read(cx).t("agent.name"));
    assert_eq!(english, rv_i18n::t(Locale::EnUs, "agent.name"));
    assert_tab_chip(cx, window, &tab_id, &english);

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_locale(Locale::ZhHans, cx);
        });
    });
    let chinese = rv_i18n::t(Locale::ZhHans, "agent.name").to_owned();
    assert_eq!(cx.update(|cx| state.read(cx).t("agent.name")), chinese);
    assert_tab_chip(cx, window, &tab_id, &chinese);

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(
            dock_control_id(state.read(cx), DockZoneId::Right, "overflow"),
            cx,
        );
        window.render_frame(cx);
        let item = window.within("popup-menu").find(0usize);
        let content = window
            .within("popup-menu")
            .find(format!("dock-overflow-{tab_id}"));
        assert_eq!(item.role(), Some(gpui_kit::Role::MenuItem));
        assert!(content.path().starts_with(item.path()));
        assert_eq!(content.label(), Some(chinese.as_str()));
        assert!(item.visible() && content.visible());
    })
    .unwrap();

    cx.update(|cx| {
        state.update(cx, |state, cx| state.open_popout_tab(tab_id.clone(), cx));
    });
    let popout_id = cx.update(|cx| {
        state
            .read(cx)
            .workspace()
            .popouts
            .keys()
            .next()
            .cloned()
            .expect("popout")
    });
    let popout = cx
        .update(|cx| crate::app::open_popout_window(state.clone(), popout_id.clone(), cx).unwrap());
    cx.update_window(popout, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("popout-title").label(), Some(chinese.as_str()));
        let texts = element_texts(window, "popout-title");
        assert!(!texts.is_empty(), "popout title painted no text");
        assert!(
            texts.iter().all(|text| text == &chinese),
            "popout title painted {texts:?}"
        );
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_locale(Locale::Ja, cx));
    });
    let japanese = rv_i18n::t(Locale::Ja, "agent.name").to_owned();
    cx.update_window(popout, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("popout-title").label(), Some(japanese.as_str()));
        let texts = element_texts(window, "popout-title");
        assert!(!texts.is_empty(), "popout title painted no text");
        assert!(
            texts.iter().all(|text| text == &japanese),
            "popout title painted {texts:?}"
        );
    })
    .unwrap();
    cx.update(|cx| {
        let snapshot = state.read(cx);
        let tab = snapshot.workspace().tabs.get(&tab_id).unwrap();
        assert!(tab.title.is_none());
        assert_eq!(
            crate::state::localized_tab_title(snapshot, tab, cx),
            japanese
        );
    });
}

#[gpui_kit::test]
fn pass3_dock_resize_drop_and_header_actions(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Bottom, true, cx);
            state.set_dock_open(DockZoneId::Left, true, cx);
            state.set_dock_width(DockZoneId::Bottom, 240.0, cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let handle = window.find("bottom-dock-resize-handle").bounds();
        let header = window
            .find(dock_control_id(
                state.read(cx),
                DockZoneId::Bottom,
                "header",
            ))
            .bounds();
        assert!(
            handle.origin.y.as_f32() < header.origin.y.as_f32(),
            "bottom resize handle should sit above the header {handle:?} {header:?}"
        );
        assert_eq!(
            window
                .find(dock_control_id(state.read(cx), DockZoneId::Left, "popout"))
                .disabled(),
            Some(true)
        );
        assert_ne!(
            window
                .find(dock_control_id(state.read(cx), DockZoneId::Right, "popout"))
                .disabled(),
            Some(true)
        );
        window.click(
            dock_control_id(state.read(cx), DockZoneId::Bottom, "popout"),
            cx,
        );
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
        assert!(try_popup_action(window, &state, "shell.dock.popoutTab", cx).is_some());
        assert!(try_popup_action(window, &state, "shell.dock.popoutBottomDock", cx).is_some());
    })
    .unwrap();
    let tab = cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            seed_dock_tab(state, DockZoneId::Right, TRANSCODE_PLUGIN, cx);
            seed_dock_tab(state, DockZoneId::Right, TRANSCODE_PLUGIN, cx);
            state.root_tab_ids(DockZoneId::Right)[0].clone()
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let header = window
            .find(dock_control_id(state.read(cx), DockZoneId::Right, "header"))
            .bounds();
        let add = window
            .find(dock_control_id(state.read(cx), DockZoneId::Right, "add"))
            .bounds();
        let overflow = window
            .find(dock_control_id(
                state.read(cx),
                DockZoneId::Right,
                "overflow",
            ))
            .bounds();
        let popout = window
            .find(dock_control_id(state.read(cx), DockZoneId::Right, "popout"))
            .bounds();
        let right = header.origin.x.as_f32() + header.size.width.as_f32();
        for (name, bounds) in [("add", add), ("overflow", overflow), ("popout", popout)] {
            let end = bounds.origin.x.as_f32() + bounds.size.width.as_f32();
            assert!(
                end <= right + 1.0,
                "{name} clips the header end {end} header {right}"
            );
        }
        assert_ne!(
            window
                .find(dock_control_id(state.read(cx), DockZoneId::Right, "popout"))
                .disabled(),
            Some(true)
        );
        window.drag_to(
            gpui_kit::SharedString::from(format!("dock-tab-{tab}")),
            dock_control_id(state.read(cx), DockZoneId::Left, "body"),
            cx,
        );
    })
    .unwrap();
    let moved = cx.update(|cx| {
        state
            .read(cx)
            .root_tab_ids(DockZoneId::Left)
            .iter()
            .any(|id| id == &tab)
    });
    assert!(
        moved,
        "dropping a dock tab onto an empty zone should move it"
    );
}

#[gpui_kit::test]
fn pass3_popout_bounds_and_import_quit_viewer(cx: &mut TestAppContext) {
    let bottom = crate::app::popout_bounds_for(rv_core::PopoutWindowKind::BottomDock, None);
    let tab = crate::app::popout_bounds_for(rv_core::PopoutWindowKind::Tab, None);
    assert!(near(bottom.size.width.as_f32(), 780.0));
    assert!(near(bottom.size.height.as_f32(), 420.0));
    assert!(near(tab.size.width.as_f32(), 480.0));
    assert!(near(tab.size.height.as_f32(), 640.0));
    let clamped = crate::app::popout_bounds_for(
        rv_core::PopoutWindowKind::Tab,
        Some(rv_core::WindowBounds {
            x: 12,
            y: 8,
            width: 100,
            height: 80,
        }),
    );
    assert!(near(clamped.size.width.as_f32(), 320.0));
    assert!(near(clamped.size.height.as_f32(), 260.0));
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

    let Boot { window, state, .. } = boot(cx);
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
                    } else if modifiers.control {
                        (y * if precise { 1.0 } else { 16.0 } * 0.01).exp()
                    } else if y > 0.0 {
                        1.12
                    } else {
                        1.0 / 1.12
                    };
                    assert!((zoom.zoom - expected).abs() < 0.0001);
                    let viewport = window.viewport_size();
                    let (pan_x, pan_y) = if expected > 1.001 {
                        (
                            (position.x - viewport.width / 2.0).as_f32() * (1.0 - expected),
                            (position.y - viewport.height / 2.0).as_f32() * (1.0 - expected),
                        )
                    } else {
                        (0.0, 0.0)
                    };
                    assert!((zoom.pan_x - pan_x).abs() < 0.001);
                    assert!((zoom.pan_y - pan_y).abs() < 0.001);
                }
            }
        }
    })
    .unwrap();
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
                let dx = (position.x - viewport.width / 2.0).as_f32();
                let dy = (position.y - viewport.height / 2.0).as_f32();
                assert!((viewer.pan_x - (dx - (dx - 24.0) * 1.25)).abs() < 0.001);
                assert!((viewer.pan_y - (dy - (dy + 16.0) * 1.25)).abs() < 0.001);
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

fn move_tab_to_index(
    state: &mut WorkbenchState,
    tab_id: String,
    zone: DockZoneId,
    index: usize,
    cx: &mut gpui_kit::Context<WorkbenchState>,
) {
    let placement = state
        .workspace()
        .docks
        .zone(zone)
        .active_group_id
        .clone()
        .map(|group_id| Placement::Into {
            group_id,
            index: Some(index),
        })
        .unwrap_or_else(active_group_placement);
    state.move_tab(tab_id, zone, placement, cx);
}

#[gpui_kit::test]
fn pass11_dock_move_close_and_popout_active_fallbacks(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            for _ in 0..2 {
                seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            }
            let [a, b, c]: [String; 3] = state
                .root_tab_ids(DockZoneId::Right)
                .to_vec()
                .try_into()
                .unwrap();
            state.activate_dock_tab(&b, cx);
            move_tab_to_index(state, b.clone(), DockZoneId::Left, 0, cx);
            assert_eq!(
                state.root_tab_ids(DockZoneId::Right),
                [a.clone(), c.clone()]
            );
            assert_eq!(
                state.active_tab(DockZoneId::Right).map(|tab| &tab.id),
                Some(&c)
            );
            assert_eq!(
                state.root_tab_ids(DockZoneId::Left),
                std::slice::from_ref(&b)
            );
            assert_eq!(
                state.active_tab(DockZoneId::Left).map(|tab| &tab.id),
                Some(&b)
            );

            move_tab_to_index(state, b.clone(), DockZoneId::Right, 1, cx);
            assert!(state.root_tab_ids(DockZoneId::Left).is_empty());
            assert_eq!(state.active_tab(DockZoneId::Left).map(|tab| &tab.id), None);
            state.activate_dock_tab(&c, cx);
            move_tab_to_index(state, b.clone(), DockZoneId::Left, 0, cx);
            assert_eq!(
                state.root_tab_ids(DockZoneId::Right),
                [a.clone(), c.clone()]
            );
            assert_eq!(
                state.active_tab(DockZoneId::Right).map(|tab| &tab.id),
                Some(&c)
            );

            move_tab_to_index(state, b.clone(), DockZoneId::Right, 1, cx);
            move_tab_to_index(state, b.clone(), DockZoneId::Right, 0, cx);
            assert_eq!(
                state.root_tab_ids(DockZoneId::Right),
                [b.clone(), a.clone(), c.clone()]
            );
            assert_eq!(
                state.active_tab(DockZoneId::Right).map(|tab| &tab.id),
                Some(&b)
            );

            move_tab_to_index(state, b.clone(), DockZoneId::Right, 1, cx);
            assert_eq!(
                state.root_tab_ids(DockZoneId::Right),
                [a.clone(), b.clone(), c.clone()]
            );
            state.open_popout_tab(b.clone(), cx);
            assert_eq!(
                state.root_tab_ids(DockZoneId::Right),
                [a.clone(), c.clone()]
            );
            assert_eq!(
                state.active_tab(DockZoneId::Right).map(|tab| &tab.id),
                Some(&c)
            );
            assert!(
                state
                    .workspace()
                    .popouts
                    .values()
                    .any(|popout| popout.tab_id.as_ref() == Some(&b))
            );

            move_tab_to_index(state, b.clone(), DockZoneId::Right, 1, cx);
            assert_eq!(
                state.root_tab_ids(DockZoneId::Right),
                [a.clone(), b.clone(), c.clone()]
            );
            assert_eq!(
                state.active_tab(DockZoneId::Right).map(|tab| &tab.id),
                Some(&b)
            );
            state.close_dock_tab(&b, cx);
            assert_eq!(state.root_tab_ids(DockZoneId::Right), [a, c.clone()]);
            assert_eq!(
                state.active_tab(DockZoneId::Right).map(|tab| &tab.id),
                Some(&c)
            );
        });
    });
}

fn assert_tab_chip(
    cx: &mut TestAppContext,
    window: gpui_kit::AnyWindowHandle,
    tab_id: &str,
    expected: &str,
) {
    let id = format!("dock-tab-{tab_id}");
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window
                .find(gpui_kit::SharedString::from(id.clone()))
                .label(),
            Some(expected)
        );
        let texts = element_texts(window, &id);
        assert!(!texts.is_empty(), "dock chip painted no label for {id}");
        assert!(
            texts.iter().all(|text| text == expected),
            "dock chip painted {texts:?}, expected only {expected:?}"
        );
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
        DockBack(_)
            | ClosePopout(_)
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
        state.update(cx, |state, cx| {
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            let tab_id = state
                .active_tab(DockZoneId::Right)
                .map(|tab| tab.id.clone())
                .unwrap();
            state.open_popout_tab(tab_id, cx);
        });
    });
    let _ = drain_shell(&mut rx);
    let popout_id = cx.update(|cx| {
        state
            .read(cx)
            .workspace()
            .popouts
            .keys()
            .next()
            .cloned()
            .unwrap()
    });
    let origin_tabs = cx.update(|cx| {
        let workspace = state.read(cx).workspace();
        workspace.docks.tab_ids().len()
    });
    cx.update(|cx| apply_shell_command(ShellCommand::DockBack(popout_id.clone()), &state, cx));
    assert!(!cx.update(|cx| state.read(cx).workspace().popouts.contains_key(&popout_id)));
    let docked_tabs = cx.update(|cx| {
        let workspace = state.read(cx).workspace();
        workspace.docks.tab_ids().len()
    });
    assert!(docked_tabs > origin_tabs);
    assert!(!drain_shell(&mut rx).iter().any(shell_loops_back));

    cx.update(|cx| {
        state.update(cx, |state, cx| state.popout_bottom_dock(cx));
    });
    let _ = drain_shell(&mut rx);
    let bottom_id = cx.update(|cx| {
        state
            .read(cx)
            .workspace()
            .bottom_dock_popped_out_window_id
            .clone()
            .unwrap()
    });
    assert!(!cx.update(|cx| state.read(cx).workspace().docks.bottom.open));
    cx.update(|cx| apply_shell_command(ShellCommand::ClosePopout(bottom_id.clone()), &state, cx));
    assert!(cx.update(|cx| {
        let workspace = state.read(cx).workspace();
        workspace.bottom_dock_popped_out_window_id.is_none()
            && !workspace.popouts.contains_key(&bottom_id)
            && !workspace.docks.bottom.open
    }));
    assert!(!drain_shell(&mut rx).iter().any(shell_loops_back));

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_dock_tab(state, DockZoneId::Left, CHAT_PLUGIN, cx);
            let tab_id = state
                .active_tab(DockZoneId::Left)
                .map(|tab| tab.id.clone())
                .unwrap();
            state.open_popout_tab(tab_id, cx);
        });
    });
    let _ = drain_shell(&mut rx);
    let (window_id, tab_id) = cx.update(|cx| {
        let popout = state
            .read(cx)
            .workspace()
            .popouts
            .values()
            .next()
            .cloned()
            .unwrap();
        (popout.window_id.clone(), popout.tab_id.clone().unwrap())
    });
    cx.update(|cx| apply_shell_command(ShellCommand::ClosePopout(window_id.clone()), &state, cx));
    assert!(cx.update(|cx| {
        let workspace = state.read(cx).workspace();
        !workspace.popouts.contains_key(&window_id)
            && workspace.docks.locate(&tab_id).is_none()
            && !workspace.tabs.contains_key(&tab_id)
            && workspace.validate().is_ok()
    }));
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
    let mut workspace = WorkspaceState::default();
    workspace.docks.left.open = true;
    workspace.docks.left.size = 800;
    workspace.docks.right.size = 800;
    workspace.docks.bottom.size = 800;
    let saved_list = app.repo().create_worklist("Saved worklist", None).unwrap();
    workspace.active_worklist_id = Some(saved_list.id);
    workspace.main_window_bounds = Some(StoredWindowBounds {
        x: 40,
        y: 50,
        width: 960,
        height: 660,
    });
    for id in ["docked-chat", "popped-chat"] {
        workspace.tabs.insert(
            id.into(),
            TabRecord {
                id: id.into(),
                plugin: CHAT_PLUGIN.into(),
                title: Some(id.into()),
                state: serde_json::Value::Null,
            },
        );
    }
    workspace
        .docks
        .place(
            "docked-chat".into(),
            DockZoneId::Left,
            active_group_placement(),
        )
        .unwrap();
    workspace.popouts.insert(
        "saved-popout".into(),
        rv_core::PopoutWindowState {
            window_id: "saved-popout".into(),
            kind: rv_core::PopoutWindowKind::Tab,
            tab_id: Some("popped-chat".into()),
            origin_dock: DockZoneId::Left,
            bounds: None,
        },
    );
    let mut startup = app.get_settings().unwrap().startup;
    startup.restore_workspace = false;
    app.set_settings(SettingsPatch {
        playback: Some(Some(playback)),
        startup: Some(Some(startup)),
        workspace: Some(Some(workspace.clone())),
        ..SettingsPatch::default()
    })
    .unwrap();
    let (window, skipped) = cx.update(|cx| {
        gpui_kit::init(cx);
        let state = cx.new(|cx| {
            WorkbenchState::new_with_library_loading(app.clone(), handle.clone(), false, cx)
        });
        assert!(state.read(cx).tracks_loading());
        assert!(state.read(cx).worklists().is_empty());
        state.update(cx, WorkbenchState::start_bridges);
        let window = crate::app::GpuiShellRuntime::open_main(state.clone(), false, cx);
        (window, state)
    });
    cx.run_until_parked();
    assert!(!cx.update(|cx| skipped.read(cx).workspace().docks.left.open));
    assert_eq!(
        cx.update(|cx| skipped.read(cx).workspace().docks.left.size),
        i64::from(rv_core::LEFT_DOCK_WIDTH_DEFAULT)
    );
    let booted = cx.update(|cx| skipped.read(cx).player_snapshot().clone());
    assert!((booted.volume - 0.25).abs() < 0.001);
    assert_eq!(booted.mode, PlaybackMode::RepeatOne);
    let assert_geometry_only = |width: i64, height: i64, cx: &mut TestAppContext| {
        let persisted = app.get_settings().unwrap().workspace;
        let bounds = persisted.main_window_bounds.clone().unwrap();
        assert_eq!((bounds.width, bounds.height), (width, height));
        let mut expected = workspace.clone();
        expected.main_window_bounds = Some(bounds.clone());
        assert_eq!(persisted, expected);
        cx.update(|cx| {
            let state = skipped.read(cx);
            assert!(!state.tracks_loading());
            assert!(
                state
                    .worklists()
                    .iter()
                    .any(|list| list.id == saved_list.id)
            );
            assert_ne!(state.active_worklist_id(), Some(saved_list.id));
            assert_eq!(state.workspace().tabs.len(), 1);
            assert_eq!(
                state.active_tab(DockZoneId::Right).unwrap().plugin,
                CHAT_PLUGIN
            );
            assert!(state.workspace().popouts.is_empty());
            assert_eq!(
                state.saved_display(None, &bounds).unwrap().id,
                u64::from(cx.primary_display().unwrap().id())
            );
        });
    };
    assert_geometry_only(1280, 820, cx);
    cx.simulate_window_resize(window, size(px(1110.), px(670.)));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    assert_geometry_only(1110, 670, cx);
    startup.restore_workspace = true;
    app.set_settings(SettingsPatch {
        startup: Some(Some(startup)),
        ..SettingsPatch::default()
    })
    .unwrap();
    let restored = cx.update(|cx| cx.new(|cx| WorkbenchState::new(Arc::clone(&app), handle, cx)));
    assert!(cx.update(|cx| restored.read(cx).workspace().docks.left.open));
    assert_eq!(
        cx.update(|cx| restored.read(cx).workspace().docks.left.size),
        i64::from(rv_core::LEFT_DOCK_WIDTH_MAX)
    );
    assert_eq!(
        cx.update(|cx| restored.read(cx).workspace().docks.right.size),
        i64::from(rv_core::RIGHT_DOCK_WIDTH_MAX)
    );
    assert_eq!(
        cx.update(|cx| restored.read(cx).workspace().docks.bottom.size),
        i64::from(rv_core::BOTTOM_DOCK_HEIGHT_MAX)
    );
}

#[gpui_kit::test]
fn startup_and_reload_fall_back_to_the_default_worklist(cx: &mut TestAppContext) {
    let (dir, tokio) = test_runtime(cx);
    let app = Arc::new(AppService::open(AppServiceConfig::in_memory_for_testing(&dir)).unwrap());
    let default = app.list_worklists().unwrap()[0].id;
    let first = app.repo().create_worklist("First", Some(0)).unwrap().id;
    let saved = app.repo().create_worklist("Saved", None).unwrap().id;
    let mut startup = app.get_settings().unwrap().startup;
    for (restore, active, expected) in [
        (false, Some(saved), default),
        (true, None, default),
        (true, Some(9_007_199_254_740_991), default),
        (true, Some(saved), saved),
    ] {
        startup.restore_workspace = restore;
        app.set_settings(SettingsPatch {
            startup: Some(Some(startup)),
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
            state.apply_menu_action(MenuAction::WorklistDelete, cx);
            (first, default)
        })
    });
    // The menu's delete runs off the GPUI thread.
    cx.run_until_parked();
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
fn cut_paste_failures_preserve_source_clipboard_and_report_only_error(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    let (source, app) = cx.update(|cx| {
        let state = state.read(cx);
        (state.active_worklist_id().unwrap(), state.app().clone())
    });
    let order = |worklist_id| app.worklist_track_ids_blocking(worklist_id).unwrap();
    for failure in ["query", "reorder", "remove"] {
        let (target, before) = cx.update(|cx| {
            state.update(cx, |state, cx| {
                let target = state.create_worklist_now(Some(failure.into()), None, cx).unwrap().id;
                state.add_tracks_to_worklist_now(target, vec![ids[0], ids[1]], cx);
                state.cut_tracks_to_clipboard(source, vec![ids[0], ids[2]], cx);
                let sql = match failure {
                    "query" => "ALTER TABLE worklist_tracks RENAME COLUMN position TO unavailable_position".to_owned(),
                    "reorder" => format!("CREATE TRIGGER fail_paste BEFORE UPDATE OF position ON worklist_tracks WHEN NEW.worklist_id = {target} BEGIN SELECT RAISE(ABORT, 'reorder failed'); END"),
                    _ => format!("CREATE TRIGGER fail_paste BEFORE DELETE ON worklist_tracks WHEN OLD.worklist_id = {source} BEGIN SELECT RAISE(ABORT, 'remove failed'); END"),
                };
                app.db().with_conn(|conn| { conn.execute_batch(&sql)?; Ok(()) }).unwrap();
                let before = state.toasts().len();
                state.paste_tracks_from_clipboard(target, Some(ids[0]), cx);
                (target, before)
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let state = state.read(cx);
            assert_eq!(state.track_clipboard().unwrap().track_ids, [ids[0], ids[2]]);
            let toasts = &state.toasts()[before..];
            assert_eq!(toasts.len(), 1, "{failure}");
            assert_eq!(toasts[0].tone, ToastTone::Err, "{failure}");
        });
        let restore = if failure == "query" {
            "ALTER TABLE worklist_tracks RENAME COLUMN unavailable_position TO position"
        } else {
            "DROP TRIGGER fail_paste"
        };
        app.db()
            .with_conn(|conn| {
                conn.execute_batch(restore)?;
                Ok(())
            })
            .unwrap();
        // The paste is one transaction: a failure keeps neither target additions nor removals.
        assert_eq!(order(source), ids, "{failure}: cut source changed");
        assert_eq!(order(target), [ids[0], ids[1]], "{failure}: target changed");
        // A successful retry inserts after the anchor and removes the source in one step.
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.paste_tracks_from_clipboard(target, Some(ids[0]), cx);
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let state = state.read(cx);
            assert!(state.track_clipboard().is_none());
            assert_eq!(state.toasts().last().unwrap().tone, ToastTone::Ok);
        });
        assert_eq!(order(source), [ids[1]]);
        assert_eq!(order(target), [ids[0], ids[2], ids[1]]);
        app.add_tracks(&rv_core::WorklistTracksParams {
            worklist_id: source,
            track_ids: vec![ids[0], ids[2]],
        })
        .unwrap();
        app.reorder_tracks(&rv_core::ReorderTracksParams {
            worklist_id: source,
            ordered_track_ids: ids.to_vec(),
        })
        .unwrap();
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn play_and_spacebar_respect_mute_and_editing(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.app().audio_player().set_muted(true);
            state.set_playback_mode(PlaybackMode::Shuffle, cx);
            state.play_track(ids[0], cx);
            assert!(state.player_snapshot().muted);
            assert_eq!(state.player_snapshot().mode, PlaybackMode::Shuffle);
            state.stop_playback(cx);
            state.open_settings(crate::state::SettingsTab::General, cx);
            assert!(state.modal_open());
            assert!(state.active_track_id().is_some());
        });
    });
    let status_before = cx.update(|cx| state.read(cx).player_snapshot().status);
    let window = cx.update(|cx| cx.windows().into_iter().next().unwrap());
    cx.dispatch_action(window, actions::SpacebarPlaybackToggle);
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).player_worker_idle_for_test())
    });
    assert_eq!(
        cx.update(|cx| state.read(cx).player_snapshot().status),
        status_before
    );
    assert!(cx.update(|cx| state.read(cx).player_snapshot().muted));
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
    assert_eq!(
        cx.update(|cx| state.read(cx).player_snapshot().status),
        status_before
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.note_text_editing(false);
            state.toggle_play_pause(cx);
            assert_eq!(state.active_track_id(), Some(ids[0]));
            assert!(state.player_snapshot().muted);
        });
    });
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
    let window = cx.update(|cx| crate::app::GpuiShellRuntime::open_main(state.clone(), false, cx));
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
    cx.update_window(window, |_, window, cx| {
        assert_eq!(state.read(cx).active_worklist_id(), Some(home));
        assert_eq!(state.read(cx).active_track_id(), Some(ids[2]));
        let row = window.find(format!("track-row-{}", ids[2]));
        assert!(row.visible());
        let bounds = row.bounds().scale(window.scale_factor());
        let highlight = gpui_kit::Background::from(state.read(cx).mono_theme().bg_sel);
        assert!(
            window
                .painted_quads()
                .iter()
                .any(|quad| { quad.bounds == bounds && quad.background == highlight })
        );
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
    let Boot { state, .. } = boot(cx);
    let target = seed_tracks(&state, cx)[2];
    let (home, other) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let other = state
                .app()
                .repo()
                .create_worklist("Uncached", None)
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
    let Boot { window, state, .. } = boot(cx);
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

    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, cx| {
            state.enable_async_track_reloads_for_test();
            state.reload_library(cx);
            assert!(state.tracks_loading());
            assert_eq!(state.tracks_page().total, 0);
        });
        window.render_frame(cx);
        assert!(window.find("track-table-loading").visible());
    })
    .unwrap();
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
    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, _| state.gate_track_reload_for_test(newer_gate));
        window.render_frame(cx);
        window.click(format!("worklist-tab-{other}"), cx);
        let snapshot = state.read(cx);
        assert!(snapshot.tracks_loading());
        assert_eq!(snapshot.query().worklist_id, Some(other));
        assert_eq!(snapshot.tracks_page().total, 0);
    })
    .unwrap();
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
            assert!(snapshot.player_snapshot().queue.is_empty());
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
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("track-table-retry", cx);
        assert!(state.read(cx).tracks_loading());
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| !state.read(cx).tracks_loading()));
    cx.update(|cx| {
        assert!(state.read(cx).tracks_error().is_none());
        assert_eq!(state.read(cx).tracks_page().rows[0].id, target);
    });

    cx.update(|cx| state.update(cx, |state, cx| state.play_track(target, cx)));
    let queue = cx.update(|cx| state.read(cx).player_snapshot().queue.clone());
    assert_eq!(
        queue.iter().map(|item| item.id).collect::<Vec<_>>(),
        [target]
    );
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).player_worker_idle_for_test())
    });
    assert_eq!(app.audio_player().state().queue, queue);
    let (failed_gate, mut failed) = CompletionGate::new();
    set_fts_name("tracks_fts", "unavailable_tracks_fts");
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.gate_track_reload_for_test(failed_gate);
            state.set_search_text("Missing", cx);
            assert!(state.tracks_loading());
            assert_eq!(state.tracks_page().rows[0].id, target);
            assert_eq!(state.player_snapshot().queue, queue);
        });
    });
    failed.assert_ready(cx);
    assert_eq!(app.audio_player().state().queue, queue);
    failed.release(cx);
    cx.update(|cx| {
        let state = state.read(cx);
        assert!(!state.tracks_loading());
        assert!(state.tracks_error().is_some());
        assert_eq!(state.tracks_page().rows[0].id, target);
        assert_eq!(state.player_snapshot().queue, queue);
    });
    assert_eq!(app.audio_player().state().queue, queue);
    set_fts_name("unavailable_tracks_fts", "tracks_fts");
}

#[gpui_kit::test]
fn dock_popout_columns_clipboard_and_jobs(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.popout_bottom_dock(cx);
            let first = state.workspace().bottom_dock_popped_out_window_id.clone();
            assert!(!state.workspace().docks.bottom.open);
            state.toggle_dock(DockZoneId::Bottom, cx);
            state.set_dock_open(DockZoneId::Bottom, true, cx);
            assert!(!state.workspace().docks.bottom.open);
            assert_eq!(state.workspace().popouts.len(), 1);
            state.popout_bottom_dock(cx);
            assert_eq!(state.workspace().bottom_dock_popped_out_window_id, first);
            assert_eq!(state.workspace().popouts.len(), 1);

            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            let tabs = state.root_tab_ids(DockZoneId::Right).to_vec();
            state.open_popout_tab(tabs[0].clone(), cx);
            let popouts_before = state.workspace().popouts.len();
            state.open_popout_tab(tabs[0].clone(), cx);
            assert_eq!(state.workspace().popouts.len(), popouts_before);
            state.activate_dock_tab(&tabs[1], cx);
            state.close_dock_tab(&tabs[1], cx);
            assert_eq!(
                state
                    .active_tab(DockZoneId::Right)
                    .map(|tab| tab.id.as_str()),
                Some(tabs[2].as_str())
            );
            move_tab_to_index(state, tabs[2].clone(), DockZoneId::Left, 0, cx);
            assert_eq!(
                state
                    .root_tab_ids(DockZoneId::Left)
                    .first()
                    .map(String::as_str),
                Some(tabs[2].as_str())
            );
            move_tab_to_index(state, tabs[0].clone(), DockZoneId::Bottom, 0, cx);
            assert!(
                state
                    .workspace()
                    .popouts
                    .values()
                    .all(|popout| { popout.tab_id.as_deref() != Some(tabs[0].as_str()) })
            );

            state.set_visible_columns(vec![ColumnId::Path, ColumnId::Cover, ColumnId::Title], cx);
            assert_eq!(
                state.visible_columns(),
                &[ColumnId::Path, ColumnId::Cover, ColumnId::Title]
            );
            state.set_column_width(ColumnId::Cover, 36, cx);
            assert_eq!(state.column_widths().get("cover"), Some(&36));
            state.set_column_width(ColumnId::Cover, 10, cx);
            assert_eq!(state.column_widths().get("cover"), Some(&36));
            state.set_column_weight(ColumnId::Title, 40, cx);
            assert_eq!(state.column_weights().get("title"), Some(&40));
            state.reset_columns(cx);
            assert!(state.column_weights().is_empty());
        });
    });
    let (source, other) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let source = state.active_worklist_id().unwrap();
            let other = state
                .create_worklist_now(Some("Paste Target".into()), None, cx)
                .unwrap();
            state.copy_tracks_to_clipboard(source, vec![ids[0], ids[1]], cx);
            state.paste_tracks_from_clipboard(other.id, None, cx);
            (source, other)
        })
    });
    cx.run_until_parked();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert!(state.track_clipboard().is_some());
            state.select_worklist(other.id, cx);
            assert!(state.tracks_page().rows.iter().any(|row| row.id == ids[0]));
            state.cut_tracks_to_clipboard(other.id, vec![ids[0]], cx);
            state.paste_tracks_from_clipboard(source, Some(ids[2]), cx);
        })
    });
    cx.run_until_parked();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert!(state.track_clipboard().is_none());
            assert!(
                state
                    .toasts()
                    .iter()
                    .any(|toast| toast.message.contains("Pasted"))
            );

            let history_id = source;
            state.push_playlist_history(history_id, vec![1, 2], cx);
            state.push_playlist_history(history_id, vec![2, 1], cx);
            assert!(state.can_undo_playlist_order(history_id));
            assert_eq!(
                state.pop_undo_playlist_order(history_id, vec![3], cx),
                Some(vec![2, 1])
            );
            assert!(state.can_redo_playlist_order(history_id));
            assert_eq!(
                state.pop_redo_playlist_order(history_id, vec![2, 1], cx),
                Some(vec![3])
            );
            state.begin_long_task("first-tab", cx);
            state.begin_long_task("first-tab", cx);
            state.begin_long_task("second-tab", cx);
            assert_eq!(state.quit_guard_state(cx).active_long_tasks, 3);
            state.end_long_task("first-tab", cx);
            assert_eq!(state.quit_guard_state(cx).active_long_tasks, 2);
            state.end_long_task("second-tab", cx);
            state.end_long_task("second-tab", cx);
            assert_eq!(state.quit_guard_state(cx).active_long_tasks, 1);
            state.end_long_task("first-tab", cx);
            assert_eq!(state.quit_guard_state(cx).active_long_tasks, 0);
            state.apply_menu_action(MenuAction::EditUndo, cx);
            assert!(
                state
                    .toasts()
                    .iter()
                    .all(|toast| toast.message != state.t("library.bulk.undoDone"))
            );
            let worklist = state.active_worklist_id().unwrap();
            state.remove_tracks_from_worklist(worklist, vec![ids[1]], cx);
            assert!(state.active_track_id().is_none());
        });
    });
    cx.run_until_parked();
    cx.update(|cx| {
        state.update(cx, |state, _| {
            assert!(state.selected_track_ids().is_empty());
            assert!(state.toasts().iter().any(|toast| {
                toast.message == state.t("library.bulk.removedFromList")
                    && toast.tone == ToastTone::Ok
            }));
            let _ = StoredWindowBounds {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            };
        });
    });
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
    use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
    use gpui_kit::prelude::*;
    use gpui_kit::test::TestSupportExt;
    let Boot { .. } = boot(cx);
    let skips = std::rc::Rc::new(std::cell::Cell::new(0));
    let calls = skips.clone();
    let (window, probe) = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| ArrowInputProbe {
                input: cx.new(|cx| InputState::new(window, cx)),
                textarea: cx.new(|cx| TextareaState::new(window, cx)),
                skips: calls,
                focus: cx.focus_handle(),
            })
        })
        .unwrap()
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
        window.press("cmd-left", cx);
        window.press("cmd-right", cx);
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
        for chord in ["cmd-alt-i", "ctrl-shift-i"] {
            assert!(
                binding_matches(cx, chord, &actions::ToggleDevTools),
                "missing {chord}"
            );
        }
        for (chord, action) in [
            ("cmd-q", &actions::QuitApp as &dyn Action),
            ("ctrl-q", &actions::QuitApp),
            ("cmd-w", &actions::CloseWindow),
            ("ctrl-w", &actions::CloseWindow),
            ("cmd-shift-z", &actions::EditUndo),
            ("ctrl-shift-z", &actions::EditUndo),
            ("cmd-k", &actions::LibraryFocusSearch),
            ("ctrl-k", &actions::LibraryFocusSearch),
        ] {
            assert!(binding_matches(cx, chord, action), "missing {chord}");
        }
        state.update(cx, |state, cx| {
            state.open_command_center(crate::state::CommandCenterMode::Command, cx)
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        let texts = gpui_kit::base::test_support::texts(window);
        assert!(
            texts.iter().any(|text| text
                .path()
                .iter()
                .any(|id| format!("{id:?}").contains("kbd::Kbd"))),
            "shortcut badges use Kbd"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn global_shortcuts_match_titlebar(cx: &mut TestAppContext) {
    let Boot { .. } = boot(cx);
    cx.update(|cx| {
        assert!(binding_matches(cx, "cmd-b", &actions::ViewToggleLeftDock));
        assert!(binding_matches(cx, "ctrl-b", &actions::ViewToggleLeftDock));
        assert!(binding_matches(cx, "cmd-j", &actions::ViewToggleBottomDock));
        assert!(binding_matches(cx, "cmd-\\", &actions::ViewToggleRightDock));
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
        assert!(binding_matches(cx, "f11", &actions::ToggleFullscreen));
    });
}

#[gpui_kit::test]
fn pass2_theme_slots_and_scrollbar(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_theme(ThemePreference::Dark, cx));
        let mono = state.read(cx).mono_theme();
        let theme = cx.theme();
        assert!(rv_ui_kit::theme::hsla_near(
            theme.colors.muted_foreground,
            mono.fg_3
        ));
        assert!(rv_ui_kit::theme::hsla_near(
            theme.colors.input,
            mono.input_border
        ));
        assert!(rv_ui_kit::theme::hsla_near(
            theme.colors.sidebar,
            mono.bg_chrome
        ));
        assert!(rv_ui_kit::theme::hsla_near(
            theme.colors.sidebar_accent,
            mono.accent_soft
        ));
        assert_eq!(theme.font_size, px(13.));
        let expected = if current_platform() == SupportedPlatform::Darwin {
            gpui_kit::component::scroll::ScrollbarMode::Hover
        } else {
            gpui_kit::component::scroll::ScrollbarMode::Always
        };
        assert_eq!(theme.scrollbar_mode, expected);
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
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
        });
    });
    let before = cx.update(|cx| state.read(cx).root_tab_ids(DockZoneId::Right).len());
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-center-input").is_none());
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_command_center(crate::state::CommandCenterMode::Command, cx);
            state.set_command_center_query(">new ai".into(), cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("command-item-0", cx);
    })
    .unwrap();
    let (after, tab) = cx.update(|cx| {
        let state = state.read(cx);
        (
            state.root_tab_ids(DockZoneId::Right).len(),
            state.active_tab(DockZoneId::Right).unwrap().id.clone(),
        )
    });
    assert_eq!(after, before + 1);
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
        let option = window
            .within("command-results")
            .find(item.path()[item.path().len() - 2].clone());
        assert_eq!(option.label(), item.label());
        assert_eq!(option.role(), Some(gpui_kit::Role::ListBoxOption));
        assert!(!item.label().unwrap().is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn pass2_resize_keys_and_footer_transport(cx: &mut TestAppContext) {
    use crate::layout::{ResizeEdge, format_clock, resize_key_delta, volume_icon};
    assert_eq!(
        resize_key_delta(ResizeEdge::Right, "left", 12.0, false),
        Some(12.0)
    );
    assert_eq!(
        resize_key_delta(ResizeEdge::Right, "right", 12.0, false),
        Some(-12.0)
    );
    assert_eq!(resize_key_delta(ResizeEdge::Right, "up", 12.0, false), None);
    assert_eq!(
        resize_key_delta(ResizeEdge::Left, "right", 12.0, false),
        Some(12.0)
    );
    assert_eq!(
        resize_key_delta(ResizeEdge::Left, "left", 12.0, false),
        Some(-12.0)
    );
    assert_eq!(
        resize_key_delta(ResizeEdge::Left, "down", 12.0, false),
        None
    );
    assert_eq!(
        resize_key_delta(ResizeEdge::Top, "up", 12.0, false),
        Some(12.0)
    );
    assert_eq!(
        resize_key_delta(ResizeEdge::Top, "down", 12.0, false),
        Some(-12.0)
    );
    assert_eq!(resize_key_delta(ResizeEdge::Top, "left", 12.0, false), None);
    assert_eq!(
        resize_key_delta(ResizeEdge::Right, "left", 12.0, true),
        Some(-12.0)
    );
    assert_eq!(format_clock(3725.0), "1:02:05");
    assert_eq!(format_clock(65.0), "1:05");
    assert_eq!(volume_icon(false, 0.0), gpui_kit::assets::IconName::VolumeX);
    assert_eq!(volume_icon(true, 0.4), gpui_kit::assets::IconName::VolumeX);
    assert_eq!(volume_icon(false, 0.4), gpui_kit::assets::IconName::Volume2);

    let Boot { window, state, .. } = boot(cx);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("player-play-pause").disabled(), Some(true));
        assert_eq!(window.find("player-next").disabled(), Some(true));
        assert_eq!(window.find("player-previous").disabled(), Some(true));
        assert!(window.try_find("footer-dock-left").is_none());
        assert!(window.try_find("footer-dock-bottom").is_none());
        assert!(window.try_find("footer-dock-right").is_none());
        let seek = window.find_by_label(&state.read(cx).t("player.seek"));
        assert_eq!(seek.role(), Some(gpui_kit::Role::Slider));
        assert_eq!(seek.disabled(), Some(true));
    })
    .unwrap();
    let _ = state;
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
            size: size(px(1010.), px(860.)),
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
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
        });
    })
    .unwrap();
    let mut visual = gpui_kit::VisualTestContext::from_window(window, cx);
    let full_width = visual.update(|window, cx| {
        window.activate_window();
        window.render_frame(cx);
        let width = window.find("app-root").bounds().size.width;
        assert!(window.try_find("right-drawer").is_none());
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
        assert!(window.find("right-drawer").visible());
        assert!(window.find("dock-right-panel").bounds().right() <= app.right());
        let footer = window.find("unified-footer").bounds();
        assert!(window.find("right-drawer").bounds().bottom() <= footer.top() + px(1.));
        for id in [
            "player-play-pause",
            "player-stop",
            "player-next",
            "playback-mode-trigger",
            "player-mute",
            "player-volume",
            "player-volume-percent",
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
        assert!(window.try_find("right-drawer").is_none());
    });
    #[cfg(all(feature = "devtools", not(feature = "gpui-fast"), debug_assertions))]
    assert!(visual.debug_bounds("gpui-devtools-pick").is_none());
}

#[gpui_kit::test]
fn mirrors_shell_bounds_and_resizes_the_drawer_at_the_breakpoint(cx: &mut TestAppContext) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let ids = seed_tracks(&state, cx);
    let breakpoint = rv_core::RIGHT_DRAWER_MAX_WIDTH as f32;
    cx.simulate_window_resize(main, size(px(breakpoint + 1.), px(650.)));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_locale(Locale::Ar, cx);
            state.set_dock_open(DockZoneId::Left, true, cx);
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
        })
    });
    let outside = cx
        .update_window(main, |_, window, cx| {
            window.render_frame(cx);
            let left = window.find("dock-left-panel").bounds();
            let right = window.find("dock-right-panel").bounds();
            let center = window.find("center-column").bounds();
            assert_eq!(right.right(), center.left());
            assert_eq!(left.left(), center.right());
            assert!(window.find("right-dock-resize-handle").bounds().right() > right.center().x);
            assert!(window.find("left-dock-resize-handle").bounds().left() < left.center().x);
            let trigger = window.find("command-center-trigger").bounds();
            assert!(window.find("titlebar-dock-right").bounds().right() < trigger.left());
            assert!(window.try_find("right-drawer").is_none());
            let row_id = format!("track-row-{}", ids[0]);
            let row = window.find(row_id.clone()).bounds();
            window.click_at(
                row_id,
                gpui_kit::point(center.center().x - row.left(), row.size.height / 2.),
                cx,
            );
            assert_eq!(state.read(cx).selected_track_ids(), [ids[0]]);
            window.focused(cx).unwrap()
        })
        .unwrap();
    cx.simulate_window_resize(main, size(px(breakpoint), px(650.)));
    cx.update_window(main, |_, window, cx| {
        window.render_frame(cx);
        let drawer_focus = window.focused(cx).unwrap();
        assert_ne!(drawer_focus, outside);
        for key in ["delete", "backspace"] {
            outside.focus(window, cx);
            window.press(key, cx);
            assert_eq!(window.focused(cx).as_ref(), Some(&drawer_focus));
        }
        window.dispatch_action(Box::new(actions::WorklistRemoveSelected), cx);
        let state = state.read(cx);
        let committed = state.app().query_tracks(state.query()).unwrap();
        assert_eq!(
            committed.rows.iter().map(|row| row.id).collect::<Vec<_>>(),
            ids
        );
        assert_eq!(state.selected_track_ids(), [ids[0]]);
        let panel = window.find("dock-right-panel").bounds();
        let left_width = window.find("dock-left-panel").bounds().size.width;
        window.press("tab", cx);
        for _ in 0..12 {
            assert_ne!(window.focused(cx).as_ref(), Some(&outside));
            if window.find("right-drawer-close").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find("right-drawer-close").focused(), Some(true));
        assert_eq!(panel.left(), px(0.));
        assert_eq!(window.find("center-column").bounds().left(), px(0.));
        let handle = window.find("right-dock-resize-handle").bounds().center();
        window.drag(handle, gpui_kit::point(handle.x + px(35.), handle.y), cx);
        assert!(window.find("dock-right-panel").bounds().size.width > panel.size.width);
        assert_eq!(
            window.find("dock-left-panel").bounds().size.width,
            left_width
        );
        assert_ne!(window.focused(cx).as_ref(), Some(&outside));
        window.press("escape", cx);
        assert!(window.try_find("right-drawer").is_none());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(main, |_, window, cx| {
        assert_eq!(window.focused(cx).as_ref(), Some(&outside));
        window.press("ctrl-\\", cx);
        window.click("right-drawer-backdrop", cx);
        assert!(window.try_find("right-drawer").is_none());
        window.press("ctrl-\\", cx);
        window.click("right-drawer-close", cx);
        assert!(window.try_find("right-drawer").is_none());
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_dock_tab(state, DockZoneId::Right, TRANSCODE_PLUGIN, cx);
        })
    });
    cx.update_window(main, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .within("right-drawer")
                .find("dock-right-panel")
                .visible()
        );
        assert_eq!(window.find("center-column").bounds().left(), px(0.));
    })
    .unwrap();
}

#[gpui_kit::test]
fn narrow_right_drawer_prioritizes_textarea_and_wraps_unhandled_tabs(cx: &mut TestAppContext) {
    use gpui_kit::Focusable;
    use gpui_kit::component::input::TextareaState;

    let Boot {
        window: main,
        view,
        state,
    } = boot(cx);
    cx.simulate_window_resize(
        main,
        size(px(rv_core::RIGHT_DRAWER_MAX_WIDTH as f32), px(650.)),
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
        });
    });
    wait_for_element(cx, main, "chat-provider-missing".into());
    cx.update_window(main, |_, window, cx| {
        assert!(window.find("right-drawer").visible());
        let scope = window.focused(cx).unwrap();
        let input = cx.new(|cx| TextareaState::new(window, cx));
        view.update(cx, |view, cx| {
            view.drawer_test_input = Some(input.clone());
            cx.notify();
        });
        window.render_frame(cx);
        input.update(cx, |input, cx| input.focus(window, cx));
        for (key, value) in [("tab", "  "), ("shift-tab", "")] {
            window.press(key, cx);
            assert_eq!(input.read(cx).value().as_ref(), value);
            assert!(input.read(cx).focus_handle(cx).is_focused(window));
        }

        view.update(cx, |view, cx| {
            view.drawer_test_input = None;
            cx.notify();
        });
        scope.focus(window, cx);
        window.press("tab", cx);
        let first = window.focused(cx).unwrap();
        assert_ne!(first, scope);
        assert!(scope.contains_focused(window, cx));
        window.press("shift-tab", cx);
        let last = window.focused(cx).unwrap();
        assert_ne!(last, first);
        assert_ne!(last, scope);
        assert!(scope.contains_focused(window, cx));
        window.press("tab", cx);
        assert!(first.is_focused(window));
    })
    .unwrap();
}

#[gpui_kit::test]
fn remove_selected_cannot_reach_a_worklist_covered_by_quick_find(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    cx.simulate_window_resize(
        window,
        size(px(rv_core::RIGHT_DRAWER_MAX_WIDTH as f32), px(650.)),
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            state.select_tracks(vec![ids[0]], cx);
        })
    });
    cx.update_window(window, |_, window, cx| {
        window.activate_window();
        window.render_frame(cx);
        assert!(window.find("right-drawer").visible());
    })
    .unwrap();
    cx.dispatch_action(window, actions::LibraryFocusSearch);
    let reached_global = std::rc::Rc::new(std::cell::Cell::new(false));
    cx.update(|cx| {
        let reached_global = reached_global.clone();
        cx.on_action(move |_: &actions::WorklistRemoveSelected, _| reached_global.set(true));
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("command-center-popover").visible());
        window.input("abc", cx);
        window.press("backspace", cx);
        assert_eq!(window.find("command-center-input").value(), Some("ab"));
        window.press("left", cx);
        window.press("delete", cx);
        assert_eq!(window.find("command-center-input").value(), Some("a"));
        let input_focus = window.focused(cx).unwrap();
        input_focus.dispatch_action(&actions::WorklistRemoveSelected, window, cx);
        assert!(!reached_global.get());
        state.update(cx, |state, cx| {
            state.apply_menu_action(MenuAction::WorklistRemoveSelected, cx)
        });
        assert!(input_focus.is_focused(window));
        assert!(state.read(cx).right_drawer_open());
        assert!(state.read(cx).dialog_open());
        assert_eq!(state.read(cx).selected_track_ids(), [ids[0]]);
        let committed = state
            .read(cx)
            .app()
            .query_tracks(&rv_core::LibraryQuery {
                worklist_id: state.read(cx).active_worklist_id(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            committed
                .rows
                .iter()
                .map(|row| row.id)
                .collect::<HashSet<_>>(),
            HashSet::from_iter(ids)
        );
    })
    .unwrap();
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
            state.begin_long_task("first-task-tab", cx);
            state.begin_long_task("second-task-tab", cx);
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
        assert!(element_texts(window, "footer-background-status")[0].ends_with('2'));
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
    cx.executor().advance_clock(Duration::from_secs(4));
    cx.run_until_parked();
    assert!(state.read_with(cx, |state, _| state.toasts().is_empty()));
}

#[test]
fn restored_popout_bounds_fit_negative_origin_displays() {
    let display = Bounds {
        origin: gpui_kit::point(px(-1920.), px(24.)),
        size: size(px(1920.), px(1000.)),
    };
    let saved = Bounds {
        origin: gpui_kit::point(px(-50.), px(950.)),
        size: size(px(600.), px(1100.)),
    };
    let clamped = crate::app::clamp_to_display(saved, display);
    assert_eq!(clamped.right(), display.right());
    assert_eq!(clamped.top(), display.top());
    assert_eq!(clamped.bottom(), display.bottom());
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
        let (handle, width_before, root_before, stage_before) = cx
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
                (
                    handle,
                    width,
                    view.read(cx).render_count_for_test,
                    view.read(cx).stage_render_count_for_test(cx),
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
            assert_eq!(view.read(cx).render_count_for_test, root_before);
            assert_eq!(view.read(cx).stage_render_count_for_test(cx), stage_before);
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
fn worklist_switch_delete_and_footer_locate_leave_no_stale_selection(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    let (home, other) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let other = state
                .create_worklist_now(Some("Second".into()), None, cx)
                .unwrap()
                .id;
            state.add_tracks_to_worklist_now(other, vec![ids[2]], cx);
            state.select_worklist(home, cx);
            state.select_tracks(vec![ids[1]], cx);
            (home, other)
        })
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(format!("worklist-tab-{home}"), cx);
        assert_eq!(state.read(cx).selected_track_ids(), &[ids[1]]);
        window.click(format!("worklist-tab-{other}"), cx);
        let snapshot = state.read(cx);
        assert_eq!(snapshot.active_worklist_id(), Some(other));
        assert_eq!(snapshot.active_track_id(), None);
        assert!(snapshot.selected_track_ids().is_empty());
        window.click("player-play-pause", cx);
        assert_eq!(state.read(cx).player_snapshot().track_id, Some(ids[2]));
    })
    .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_tracks(vec![ids[2]], cx);
            state.delete_worklist_now(other, cx);
            assert_eq!(state.active_worklist_id(), Some(home));
            assert_eq!(state.settings().workspace.active_worklist_id, Some(home));
            assert_eq!(state.active_track_id(), None);
            assert!(state.selected_track_ids().is_empty());
            assert_eq!(state.selection_summary().count, 0);
            state.select_track_mode(ids[0], crate::state::TrackSelectMode::Range, cx);
            assert_eq!(state.selected_track_ids(), &[ids[0]]);
            state.set_search_text("Charlie", cx);
            assert!(
                state.player_snapshot().queue.is_empty(),
                "the playback source worklist was deleted"
            );
            let elsewhere = state
                .create_worklist_now(Some("Elsewhere".into()), None, cx)
                .unwrap()
                .id;
            state.add_tracks_to_worklist_now(elsewhere, vec![ids[0]], cx);
            state.remove_tracks_from_worklist(home, vec![ids[0]], cx);
            state.select_worklist(home, cx);
            state.play_track(ids[0], cx);
        });
    });
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("player-locate").is_none());
        window.click("footer-title", cx);
        let workbench = state.read(cx);
        assert_ne!(workbench.active_worklist_id(), Some(home));
        assert_eq!(workbench.selected_track_ids(), &[ids[0]]);
    })
    .unwrap();
    cx.read(|cx| {
        assert!(
            state
                .read(cx)
                .workspace()
                .tabs
                .values()
                .all(|tab| tab.plugin != PROPERTIES_PLUGIN)
        );
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let active = state.active_worklist_id().unwrap();
            state.remove_tracks_from_worklist(active, vec![ids[0]], cx);
        })
    });
    cx.run_until_parked();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_tracks(vec![ids[0]], cx);
            let before = state.workspace().tabs.len();
            state.locate_track(ids[0], None, cx);
            assert_eq!(state.workspace().tabs.len(), before);
            assert!(
                state
                    .toasts()
                    .iter()
                    .any(|toast| toast.message == state.t("library.locate.missing"))
            );
        })
    });
}

#[gpui_kit::test]
fn pass12_worklist_rename_input_has_a_localized_label(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update_window(window, |_, window, cx| {
        let id = state.read(cx).active_worklist_id().unwrap();
        state.update(cx, |state, cx| state.request_worklist_rename(id, cx));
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
fn worklist_tab_rename_drag_clear_and_inline_error(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    let (home, other, third) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let other = state
                .create_worklist_now(Some("Other".into()), None, cx)
                .unwrap()
                .id;
            let third = state
                .create_worklist_now(Some("Third".into()), None, cx)
                .unwrap()
                .id;
            state.add_tracks_to_worklist_now(other, vec![ids[2]], cx);
            state.select_worklist(home, cx);
            state.select_tracks(vec![ids[0]], cx);
            (home, other, third)
        })
    });
    let other_tab = format!("worklist-tab-{other}");
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(other_tab.clone(), cx);
        assert_eq!(state.read(cx).active_worklist_id(), Some(home));
        click_popup_action(window, &state, "shell.worklists.action.rename", cx);
        assert_eq!(state.read(cx).selected_track_ids(), &[ids[0]]);
        let confirm = format!("worklist-draft-confirm-{other}");
        window.press("backspace", cx);
        assert_eq!(window.find(confirm.clone()).disabled(), Some(true));
        window.press("enter", cx);
        assert!(state.read(cx).toasts().is_empty());
        window.press("r", cx);
        assert_ne!(window.find(confirm.clone()).disabled(), Some(true));
        window.click(confirm, cx);
    })
    .unwrap();
    // Worklist writes from the UI land off the GPUI thread.
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(state.read(cx).active_worklist().unwrap().name, "r");
        window.click(format!("worklist-tab-{home}"), cx);
        window.drag_to(other_tab.clone(), format!("worklist-tab-{third}"), cx);
        assert_eq!(state.read(cx).active_worklist_id(), Some(home));
        assert_eq!(
            state
                .read(cx)
                .worklists()
                .iter()
                .map(|worklist| worklist.id)
                .collect::<Vec<_>>(),
            [home, third, other]
        );
        window.right_click(other_tab, cx);
        click_popup_action(window, &state, "shell.worklists.action.clear", cx);
        window.click("worklist-clear-confirm", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, _, cx| {
        let state = state.read(cx);
        assert_eq!(state.active_worklist_id(), Some(other));
        assert!(state.tracks_page().rows.is_empty());
        assert!(state.player_snapshot().queue.is_empty());
        assert!(state.player().state().queue.is_empty());
        assert!(state.selected_track_ids().is_empty());
        assert_eq!(state.active_track_id(), None);
    })
    .unwrap();
    cx.update(|cx| state.update(cx, |state, cx| state.request_clear_worklist(i64::MAX, cx)));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("worklist-clear-confirm", cx);
        assert!(window.try_find("clear-confirm-dialog").is_none());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let error = window.find("worklist-inline-error");
        assert_eq!(error.role(), Some(gpui_kit::Role::Status));
        assert_eq!(
            error.label(),
            Some(state.read(cx).t("shell.worklists.error.notFound").as_str())
        );
    })
    .unwrap();
    for key in [
        "shell.worklists.error.invalid",
        "shell.worklists.error.notFound",
        "shell.worklists.error.notFound",
    ] {
        cx.update_window(window, |_, window, cx| {
            state.update(cx, |state, cx| match key {
                "shell.worklists.error.invalid" => {
                    assert!(
                        state
                            .create_worklist_now(Some("".into()), None, cx)
                            .is_none()
                    );
                }
                _ if state.worklist_draft_request().is_none() => {
                    state.request_worklist_rename(i64::MAX, cx);
                    state.rename_worklist_now(i64::MAX, "New name".into(), cx);
                }
                _ => {
                    state.duplicate_worklist_now(i64::MAX, "Copy".into(), cx);
                }
            });
            window.render_frame(cx);
            assert_eq!(
                window.find("worklist-inline-error").label(),
                Some(state.read(cx).t(key).as_str())
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn clearing_the_active_worklist_empties_the_page_and_audio_queues_before_reload(
    cx: &mut TestAppContext,
) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let (worklist, track) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let worklist = state.active_worklist_id().unwrap();
            let track = sample_wav(
                &state.app().data_dir().join("clear.wav"),
                1,
                "Clear",
                60_000,
            );
            let track = seed_one_track(state, cx, track);
            state.play_track(track, cx);
            (worklist, track)
        })
    });
    let player = settled_player(cx, &state);
    assert_eq!(player.queue[0].id, track);
    let (gate, mut reload) = CompletionGate::new();
    let resume = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let resume = state.gate_player_for_test(cx);
            state.reload_library(cx);
            state.locate_track(track, Some(worklist), cx);
            assert_eq!(state.tracks_page().total, 1);
            assert_eq!(state.active_track_id(), Some(track));
            assert_eq!(state.selected_track_ids(), [track]);
            assert_eq!(state.peek_pending_locate_track_id(), Some(track));
            assert_eq!(state.playing_track().map(|row| row.id), Some(track));
            state.enable_async_track_reloads_for_test();
            state.gate_track_reload_for_test(gate);

            state.clear_worklist_now(worklist, cx);
            assert!(state.tracks_loading());
            assert_eq!(state.tracks_page().total, 0);
            assert!(state.tracks_page().rows.is_empty());
            assert!(state.active_track_id().is_none());
            assert!(state.selected_track_ids().is_empty());
            assert!(state.peek_pending_locate_track_id().is_none());
            assert!(state.playing_track().is_none());
            assert!(state.player_snapshot().queue.is_empty());
            assert!(state.player().state().queue.is_empty());
            resume
        })
    });
    reload.assert_ready(cx);
    resume.send(()).unwrap();
    let player = settled_player(cx, &state);
    assert!(player.queue.is_empty());
    assert_eq!(player.track_id, None);
    assert!(
        cx.update(|cx| state.read(cx).tracks_loading()),
        "reload must still be held"
    );
    reload.release(cx);
}

#[gpui_kit::test]
fn worklist_inline_error_is_dismissible_by_keyboard(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update_window(window, |_, window, cx| {
        window.activate_window();
        state.update(cx, |state, cx| {
            assert!(
                state
                    .create_worklist_now(Some(String::new()), None, cx)
                    .is_none()
            );
        });
        window.render_frame(cx);
        let dismiss = "worklist-inline-error-dismiss";
        let strip = window.find("project-tabs-bar").bounds();
        let error = window.find("worklist-inline-error").bounds();
        let close = window.find(dismiss).bounds();
        assert!(height_near(strip.size.height, 34.0));
        assert!(strip.contains(&error.origin) && strip.contains(&error.bottom_right()));
        assert!(error.contains(&close.origin) && error.contains(&close.bottom_right()));
        assert_eq!(window.find(dismiss).role(), Some(gpui_kit::Role::Button));
        assert_eq!(
            window.find(dismiss).label(),
            Some(state.read(cx).t("shell.close").as_str())
        );
        for _ in 0..40 {
            if window.find(dismiss).focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find(dismiss).focused(), Some(true));
        window.press("enter", cx);
        assert!(window.try_find("worklist-inline-error").is_none());
        assert!(state.read(cx).worklist_error().is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn table_paste_records_undo_before_the_same_worklist_reload_finishes(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let ids = seed_tracks(&state, cx);
    let row_ids = |state: &WorkbenchState| {
        state
            .tracks_page()
            .rows
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>()
    };
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(format!("track-row-{}", ids[0]), cx);
        window.press("cmd-c", cx);
        window.click(format!("track-row-{}", ids[2]), cx);
        window.press("cmd-v", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let state = state.read(cx);
        assert_eq!(row_ids(state), ids);
        assert!(!state.can_undo_playlist_order(state.active_worklist_id().unwrap()));
    });

    let (gate, mut reload) = CompletionGate::new();
    let (worklist, new_track) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let worklist = state.active_worklist_id().unwrap();
            let new_track = state
                .app()
                .repo()
                .upsert_tracks(&[sample_track(4, "Delta")])
                .unwrap()
                .track_ids_by_key["track-4"];
            state.copy_tracks_to_clipboard(worklist, vec![ids[0], new_track], cx);
            state.enable_async_track_reloads_for_test();
            state.gate_track_reload_for_test(gate);
            (worklist, new_track)
        })
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(format!("track-row-{}", ids[1]), cx);
        window.press("cmd-v", cx);
    })
    .unwrap();
    reload.assert_ready(cx);
    cx.update(|cx| {
        // The paste landed and recorded its undo step while its reload is still held.
        let state = state.read(cx);
        assert!(state.tracks_loading());
        assert_eq!(row_ids(state), ids);
        let saved = state.app().query_tracks(state.query()).unwrap();
        assert_eq!(
            saved.rows.iter().map(|row| row.id).collect::<Vec<_>>(),
            [ids[0], ids[1], new_track, ids[2]]
        );
        assert!(state.can_undo_playlist_order(worklist));
    });
    let (undo_gate, mut undo_reload) = CompletionGate::new();
    cx.update(|cx| state.update(cx, |state, _| state.gate_track_reload_for_test(undo_gate)));
    cx.update_window(window, |_, window, cx| window.press("cmd-z", cx))
        .unwrap();
    undo_reload.assert_ready(cx);
    let order = [ids[0], ids[1], ids[2], new_track];
    cx.update(|cx| {
        let state = state.read(cx);
        assert!(state.can_redo_playlist_order(worklist));
        assert_eq!(row_ids(state), ids);
        let saved = state.app().query_tracks(state.query()).unwrap();
        assert_eq!(
            saved.rows.iter().map(|row| row.id).collect::<Vec<_>>(),
            order
        );
    });
    // The paste's reload was superseded by the undo's: releasing it changes nothing.
    reload.release(cx);
    cx.update(|cx| assert_eq!(row_ids(state.read(cx)), ids));
    undo_reload.release(cx);
    cx.update(|cx| {
        assert_eq!(row_ids(state.read(cx)), order);
    });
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
            let mut replacement = state.workspace().clone();
            replacement.tabs.get_mut(&batch).unwrap().state["draft"] = serde_json::json!({
                "trackId": ids[0], "fields": { "TITLE": "Single-file draft on a batch tab" }
            });
            replacement.tabs.get_mut(&single).unwrap().state["draft"] = serde_json::json!({
                "trackId": ids[0], "fields": { "TITLE": "Unsaved title" }
            });
            replacement.tabs.get_mut(&legacy).unwrap().state["draft"] =
                serde_json::json!({"TITLE": "Unbound draft"});
            state.apply_synced_workspace(replacement, "fixture", cx);

            assert!(state.tab_dirty(&single, cx));
            assert!(!state.tab_dirty(&batch, cx));
            assert!(!state.tab_dirty(&legacy, cx));
            let legacy = PropertiesTabState::from_record(&state.workspace().tabs[&legacy]).unwrap();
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
async fn dock_context_menus_fit_each_zone_and_cross_zone_drops_keep_the_slot(
    cx: &mut TestAppContext,
) {
    let Boot {
        window,
        view,
        state,
    } = boot(cx);
    let (left, right, bottom_first, bottom_last) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut add = |zone, plugin| {
                seed_dock_tab(state, zone, plugin, cx);
                state.active_tab(zone).unwrap().id.clone()
            };
            (
                add(DockZoneId::Left, CHAT_PLUGIN),
                add(DockZoneId::Right, TRANSCODE_PLUGIN),
                add(DockZoneId::Bottom, TRANSCODE_PLUGIN),
                add(DockZoneId::Bottom, CHAT_PLUGIN),
            )
        })
    });
    for (side, zone, id) in [
        ("left", DockZoneId::Left, &left),
        ("right", DockZoneId::Right, &right),
        ("bottom", DockZoneId::Bottom, &bottom_last),
    ] {
        let (menu, viewport) = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let chip = format!("dock-tab-{id}");
                let anchor = window.find(chip.clone()).bounds().center();
                window.right_click(chip, cx);
                let menu = window.find("popup-menu").bounds();
                let viewport = window.viewport_size();
                assert!(
                    menu.left() >= px(8.) && menu.right() <= viewport.width - px(8.),
                    "{side}: {menu:?}"
                );
                assert!(
                    menu.top() >= px(8.) && menu.bottom() <= viewport.height - px(8.),
                    "{side}: {menu:?}"
                );
                assert!(height_near(
                    menu.top(),
                    anchor
                        .y
                        .clamp(px(8.), viewport.height - menu.size.height - px(8.))
                        .as_f32()
                ));
                assert!(height_near(
                    menu.left(),
                    anchor
                        .x
                        .clamp(px(8.), viewport.width - menu.size.width - px(8.))
                        .as_f32()
                ));
                window.press("escape", cx);
                (menu, viewport)
            })
            .unwrap();
        await_popup_closed(cx, window).await;
        for (x, y) in [
            (px(4.), px(4.)),
            (
                viewport.width - menu.size.width - px(4.),
                viewport.height - menu.size.height - px(4.),
            ),
        ] {
            cx.update_window(window, |_, window, cx| {
                let panel = view.read(cx).dock_for_test(zone);
                let group_id = state
                    .read(cx)
                    .workspace()
                    .docks
                    .locate(id)
                    .unwrap()
                    .group_id;
                let group = panel.read(cx).group_for_test(&group_id);
                group.update(cx, |group, cx| {
                    group.show_tab_context_for_test(id.clone(), gpui_kit::point(x, y), cx)
                });
                window.render_frame(cx);
                let bounds = window.find("popup-menu").bounds();
                assert!(
                    bounds.left() >= px(8.) && bounds.top() >= px(8.),
                    "{bounds:?}"
                );
                assert!(bounds.right() <= viewport.width - px(8.), "{bounds:?}");
                // Native menu heights can round by half a pixel at the window edge.
                assert!(bounds.bottom() <= viewport.height - px(7.), "{bounds:?}");
                window.press("escape", cx);
            })
            .unwrap();
            await_popup_closed(cx, window).await;
        }
    }
    cx.update_window(window, |_, window, cx| {
        window.drag_to(
            format!("dock-tab-{right}"),
            format!("dock-tab-{bottom_first}"),
            cx,
        );
        assert_eq!(
            state.read(cx).root_tab_ids(DockZoneId::Bottom),
            [right.clone(), bottom_first, bottom_last]
        );
        assert_eq!(
            state
                .read(cx)
                .active_tab(DockZoneId::Bottom)
                .map(|tab| &tab.id),
            Some(&right)
        );
        state.update(cx, |state, cx| {
            for _ in 0..6 {
                seed_dock_tab(state, DockZoneId::Left, CHAT_PLUGIN, cx);
            }
        });
        window.render_frame(cx);
        let first = format!("dock-tab-{left}");
        let before = window.find(first.clone()).bounds().left();
        window.scroll(
            dock_control_id(state.read(cx), DockZoneId::Left, "tabs"),
            gpui_kit::ScrollDelta::Lines(gpui_kit::point(0., -4.)),
            cx,
        );
        window.render_frame(cx);
        assert!(window.find(first).bounds().left() < before);
    })
    .unwrap();
}

#[gpui_kit::test]
fn dock_resize_preserves_preferred_width_and_cancels_when_window_blurs(cx: &mut TestAppContext) {
    use gpui_kit::{MouseButton, MouseDownEvent, MouseMoveEvent, PlatformInput, point};
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Left, true, cx);
            seed_dock_tab(state, DockZoneId::Right, TRANSCODE_PLUGIN, cx);
            state.set_dock_width(DockZoneId::Left, 400., cx);
            state.set_dock_width(DockZoneId::Right, 410., cx);
        })
    });
    for (viewport, expected_left) in [(820., 400.), (690., 390.), (820., 400.), (1280., 400.)] {
        cx.simulate_window_resize(window, size(px(viewport), px(720.)));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let workspace = state.read(cx).workspace();
            assert_eq!(
                (workspace.docks.left.size, workspace.docks.right.size),
                (400, 410)
            );
            let left = window.find("dock-left-panel").bounds().size.width;
            assert_eq!(left, px(expected_left));
        })
        .unwrap();
    }
    cx.simulate_window_resize(window, size(px(820.), px(720.)));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.press("escape", cx);
        assert!(window.try_find("right-drawer").is_none());
        window.click("track-table-view", cx);
        let table_focus = window.focused(cx).unwrap();
        let position = window.find("left-dock-resize-handle").bounds().center();
        let start = window.find("dock-left-panel").bounds().size.width;
        assert_eq!(start, px(400.));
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
        assert_eq!(
            state
                .read(cx)
                .dock_layout_slice()
                .read(cx)
                .resize_drag()
                .unwrap()
                .start_size,
            start.as_f32()
        );
        for delta in [12., -20.] {
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(position.x + px(delta), position.y),
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(height_near(
                window.find("dock-left-panel").bounds().size.width,
                start.as_f32() + delta
            ));
        }
        table_focus.focus(window, cx);
        window.press("escape", cx);
        assert!(
            state
                .read(cx)
                .dock_layout_slice()
                .read(cx)
                .resize_drag()
                .is_none()
        );
        assert_eq!(state.read(cx).workspace().docks.left.size, 400);
        assert_eq!(
            state
                .read(cx)
                .dock_layout_slice()
                .read(cx)
                .dock_size(DockZoneId::Left),
            400
        );
        assert_eq!(window.find("dock-left-panel").bounds().size.width, start);
    })
    .unwrap();
    cx.simulate_window_resize(window, size(px(1280.), px(720.)));
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Right, true, cx)
        });
        window.activate_window();
        window.render_frame(cx);
        let grip = window.find("left-dock-resize-handle");
        assert_eq!(grip.role(), Some(gpui_kit::Role::Splitter));
        let position = grip.bounds().center();
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                ..Default::default()
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: point(position.x + px(65.), position.y),
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }),
            cx,
        );
        assert!(state.read(cx).dock_layout_slice().read(cx).docks_resizing());
        assert_eq!(
            state
                .read(cx)
                .dock_layout_slice()
                .read(cx)
                .dock_size(DockZoneId::Left),
            465
        );
        assert_eq!(state.read(cx).workspace().docks.left.size, 400);
    })
    .unwrap();
    cx.simulate_window_resize(window, size(px(1210.), px(700.)));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    cx.update(|cx| {
        let state = state.read(cx);
        let layout = state.dock_layout_slice().read(cx);
        assert!(layout.resize_drag().is_some());
        assert_eq!(layout.dock_size(DockZoneId::Left), 465);
        assert_eq!(state.workspace().docks.left.size, 400);
        let saved = state.app().get_settings().unwrap().workspace;
        assert_eq!(saved.main_window_bounds.unwrap().width, 1210);
        assert_eq!(saved.docks.left.size, 400);
    });
    gpui_kit::VisualTestContext::from_window(window, cx).deactivate_window();
    cx.update(|cx| {
        let state = state.read(cx);
        let layout = state.dock_layout_slice().read(cx);
        assert!(!layout.docks_resizing());
        assert_eq!(layout.dock_size(DockZoneId::Left), 400);
        assert_eq!(state.workspace().docks.left.size, 400);
        assert_eq!(
            state
                .app()
                .get_settings()
                .unwrap()
                .workspace
                .docks
                .left
                .size,
            400
        );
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
    seed_tracks(&state, cx);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click("track-table-view", cx);
        window.press("space", cx);
        assert!(state.read(cx).player_snapshot().track_id.is_some());
        state.update(cx, |state, cx| state.stop_playback(cx));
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
            state.read(cx).player_snapshot().status,
            rv_audio::PlayerStatus::Idle
        );
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.click("track-table-view", cx);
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
            state.read(cx).player_snapshot().status,
            rv_audio::PlayerStatus::Idle
        );
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, cx| {
            state.request_clear_worklist(state.active_worklist_id().unwrap(), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            window.find("worklist-clear-dialog").role(),
            Some(gpui_kit::Role::AlertDialog)
        );
        let cancel = window.find("worklist-clear-cancel").bounds();
        let confirm = window.find("worklist-clear-confirm").bounds();
        assert_eq!(window.find("worklist-clear-cancel").focused(), Some(true));
        assert_eq!(cancel.top(), confirm.top());
        assert!(cancel.right() < confirm.left());
        window.press("tab", cx);
        assert_eq!(window.find("worklist-clear-confirm").focused(), Some(true));
        window.press("shift-tab", cx);
        assert_eq!(window.find("worklist-clear-cancel").focused(), Some(true));
        window.press("shift-tab", cx);
        assert_eq!(window.find("worklist-clear-confirm").focused(), Some(true));
        window.press("tab", cx);
        assert_eq!(window.find("worklist-clear-cancel").focused(), Some(true));
        window.press("space", cx);
        assert!(window.try_find("clear-confirm-dialog").is_none());
        assert_eq!(state.read(cx).tracks_page().total, 3);
    })
    .unwrap();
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
        for shortcut in ["ctrl-o", "ctrl-shift-o", "ctrl-k", "ctrl-shift-p", "ctrl-,"] {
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
        window.press("ctrl-o", cx);
        assert_eq!(
            state.read(cx).import_dialog_mode(),
            crate::state::ImportDialogMode::Files
        );
        assert_eq!(window.find("quit-keep").focused(), Some(true));
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, _| {
        let input = window.within("import-dialog-card").find("input-state");
        assert_eq!(input.focused(), Some(true));
        assert_eq!(input.value(), Some("draft.flac"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn quit_from_popout_focuses_main_and_preserves_blocked_retry(cx: &mut TestAppContext) {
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
    let (tab_id, [toast_id, expiring]) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.close_import_dialog(cx);
            state.set_native_dialogs_enabled(true);
            seed_dock_tab(state, DockZoneId::Bottom, TRANSCODE_PLUGIN, cx);
            state.popout_bottom_dock(cx);
            state.begin_long_task(
                &state.active_tab(DockZoneId::Bottom).unwrap().id.clone(),
                cx,
            );
            (
                state
                    .active_tab(DockZoneId::Bottom)
                    .map(|tab| tab.id.clone())
                    .unwrap(),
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
    let popout = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .find(|window| *window != main)
            .unwrap()
    });
    let tab = format!("dock-tab-{tab_id}");
    let retry = format!("toast-action-{toast_id}");
    cx.update_window(popout, |_, window, cx| {
        window.activate_window();
        window.render_frame(cx);
        window.right_click(tab.clone(), cx);
        assert!(popup_action(window, &state, "shell.dock.closeTab", cx).visible());
        assert!(window.find(retry.clone()).visible());
        assert_eq!(
            window.find(format!("toast-{toast_id}")).role(),
            Some(gpui_kit::Role::Status)
        );
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| cx.active_window()), Some(popout));
    cx.dispatch_action(popout, actions::QuitApp);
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
    cx.update_window(popout, |_, window, cx| {
        window.render_frame(cx);
        assert!(try_popup_action(window, &state, "shell.dock.closeTab", cx).is_none());
        window.right_click(tab, cx);
        assert!(try_popup_action(window, &state, "shell.dock.closeTab", cx).is_none());
        window.click(retry.clone(), cx);
        assert!(state.read(cx).quit_guard_state(cx).request_id.is_some());
        assert!(window.find(retry.clone()).visible());
    })
    .unwrap();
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
        window.press("ctrl-k", cx);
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
    use gpui_kit::component::input::{Copy, Cut, Input, InputState, Paste, Redo, SelectAll, Undo};
    let Boot { state, .. } = boot(cx);
    let (window, input) = cx.update(|cx| {
        let input = std::rc::Rc::new(std::cell::RefCell::new(None));
        let slot = input.clone();
        let window = cx
            .open_window(WindowOptions::default(), move |window, cx| {
                let input = cx.new(|cx| InputState::new(window, cx));
                *slot.borrow_mut() = Some(input.clone());
                cx.new(|_| EditorMenuTest { input })
            })
            .unwrap();
        let input = input.borrow_mut().take().unwrap();
        (gpui_kit::AnyWindowHandle::from(window), input)
    });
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
fn popout_restores_geometry_and_saved_display_from_the_ui_sidecar(cx: &mut TestAppContext) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let mut display_id = gpui_kit::DisplayId::new(77);
    cx.simulate_display_added(display_id, None);
    let (app, tokio, id, bounds, main_bounds) = cx.update(|cx| {
        let display = cx
            .displays()
            .into_iter()
            .find(|display| display.id() == display_id)
            .unwrap();
        let saved = crate::app::SavedDisplay {
            id: display_id.into(),
            uuid: Some(display.uuid().unwrap().to_string()),
        };
        state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Bottom, true, cx);
            state.popout_bottom_dock(cx);
            let id = state
                .workspace()
                .bottom_dock_popped_out_window_id
                .clone()
                .unwrap();
            let bounds = StoredWindowBounds {
                x: 1550,
                y: 900,
                width: 710,
                height: 420,
            };
            let main_bounds = StoredWindowBounds {
                x: 22,
                y: 30,
                width: 1150,
                height: 640,
            };
            state.save_window_geometry(Some(&id), bounds.clone(), Some(saved.clone()), cx);
            state.save_window_geometry(None, main_bounds.clone(), Some(saved), cx);
            (
                state.app().clone(),
                state.tokio_handle().clone(),
                id,
                bounds,
                main_bounds,
            )
        })
    });
    let sidecar = app.data_dir().join("window-displays.json");
    let mut records: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&sidecar).unwrap()).unwrap();
    records["popout:malformed"] = serde_json::json!({ "bounds": "bad", "display": 4 });
    std::fs::write(&sidecar, serde_json::to_vec(&records).unwrap()).unwrap();
    let (restored, new_main, popout, expected) = cx.update(|cx| {
        let restored = cx.new(|cx| WorkbenchState::new(app, tokio, cx));
        let display = restored.read(cx).saved_display(None, &main_bounds).unwrap();
        assert_eq!(display.id, u64::from(display_id));
        let popout = &restored.read(cx).workspace().popouts[&id];
        assert_eq!(popout.bounds.as_ref(), Some(&bounds));
        let (rect, saved_id) = crate::app::popout_open_geometry(restored.read(cx), popout, cx);
        assert_eq!(saved_id, Some(display_id));
        assert_eq!(rect.origin, gpui_kit::point(px(1210.), px(660.)));
        let new_main = crate::app::GpuiShellRuntime::open_main(restored.clone(), true, cx);
        let native = crate::app::open_popout_window(restored.clone(), id.clone(), cx).unwrap();
        (restored, new_main, native, rect)
    });
    assert_ne!(main, new_main);
    cx.update_window(new_main, |_, window, _| {
        assert_eq!(window.bounds().origin, gpui_kit::point(px(22.), px(30.)));
        assert_eq!(window.bounds().size, size(px(1150.), px(640.)));
    })
    .unwrap();
    cx.update_window(popout, |_, window, _| assert_eq!(window.bounds(), expected))
        .unwrap();
    cx.simulate_display_removed(display_id);
    cx.simulate_display_added(display_id, None);
    let reused_id = display_id;
    display_id = cx.update(|cx| cx.primary_display().unwrap().id());
    cx.update(|cx| {
        let popout = &restored.read(cx).workspace().popouts[&id];
        let (fallback, target) = crate::app::popout_open_geometry(restored.read(cx), popout, cx);
        assert_eq!(target, Some(display_id));
        assert_ne!(target, Some(reused_id));
        assert_ne!(fallback.origin, expected.origin);
        assert_eq!(fallback.size, expected.size);
    });
    cx.update(|cx| {
        restored.update(cx, |state, cx| {
            let track_id = seed_one_track(state, cx, sample_track(15, "Properties"));
            seed_properties_tab(state, vec![track_id], cx);
            assert!(!state.workspace().docks.bottom.open);
            assert!(matches!(
                state.active_tab(DockZoneId::Bottom).and_then(PropertiesTabState::from_record),
                Some(tab) if tab.track_ids == [track_id]
            ));
            state.recover_failed_popout(&id, cx);
            assert!(state.workspace().docks.bottom.open);
            assert!(state.workspace().popouts.is_empty());
            assert!(matches!(
                state.active_tab(DockZoneId::Bottom).and_then(PropertiesTabState::from_record),
                Some(tab) if tab.track_ids == [track_id]
            ));
        })
    });
}

#[gpui_kit::test]
fn old_saved_bounds_gain_display_records_when_windows_open(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let (id, bounds, sidecar) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.popout_bottom_dock(cx);
            let id = state
                .workspace()
                .bottom_dock_popped_out_window_id
                .clone()
                .unwrap();
            let bounds = StoredWindowBounds {
                x: 50,
                y: 60,
                width: 740,
                height: 580,
            };
            state.set_main_window_bounds(bounds.clone(), cx);
            state.set_popout_bounds(&id, bounds.clone(), cx);
            (
                id,
                bounds,
                state.app().data_dir().join("window-displays.json"),
            )
        })
    });
    assert!(!sidecar.exists());
    cx.update(|cx| {
        crate::app::GpuiShellRuntime::open_main(state.clone(), true, cx);
        crate::app::open_popout_window(state.clone(), id.clone(), cx).unwrap();
        let state = state.read(cx);
        for popout in [None, Some(id.as_str())] {
            let record = state
                .saved_display(popout, &bounds)
                .expect("display captured on open");
            assert_eq!(record.id, u64::from(cx.primary_display().unwrap().id()));
        }
    });
    let records: serde_json::Value =
        serde_json::from_slice(&std::fs::read(sidecar).unwrap()).unwrap();
    assert_eq!(records.as_object().unwrap().len(), 2);
}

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
fn footer_seek_stays_with_its_track_and_gain_is_live(cx: &mut TestAppContext) {
    use gpui_kit::{
        MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point,
    };
    let Boot { window, state, .. } = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let paths = [dir.path().join("short.wav"), dir.path().join("long.wav")];
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            [400, 4_000]
                .into_iter()
                .zip(&paths)
                .enumerate()
                .map(|(i, (duration, path))| {
                    let row = sample_wav(
                        path,
                        i as i64 + 1,
                        if i == 0 { "Short" } else { "Long" },
                        duration,
                    );
                    seed_one_track(state, cx, row)
                })
                .collect::<Vec<_>>()
        })
    });
    let (app, resume, ready) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let resume = state.gate_player_for_test(cx);
            let ready = state.signal_after_player_commands_for_test(cx);
            (state.app().clone(), resume, ready)
        })
    });
    // Load the subsecond fixture paused before releasing the command worker.
    let details = app.repo().get_tracks(&[ids[0]]).unwrap();
    let source = rv_audio::AudioTrackSource::from_track_row(&details[0].row);
    assert!(app.audio_player().load_track(source, false));
    assert_eq!(
        app.audio_player().state().status,
        rv_audio::PlayerStatus::Paused
    );
    resume.send(()).unwrap();
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).player_worker_idle_for_test())
    });
    cx.update(|cx| {
        let snapshot = state.read(cx).player_snapshot();
        assert_eq!(snapshot.track_id, Some(ids[0]));
        assert_eq!(snapshot.status, rv_audio::PlayerStatus::Paused);
    });
    render(cx, window);
    let position = cx
        .update_window(window, |_, window, cx| {
            assert!(window.try_find("footer-audio-info").is_none());
            assert_eq!(window.find("footer-title").label(), Some("Short"));
            assert!(!element_texts(window, "footer-meta").is_empty());
            let seek = window.find("player-seek");
            assert_eq!(seek.role(), Some(gpui_kit::Role::Slider));
            assert_eq!(seek.label(), Some(state.read(cx).t("player.seek").as_str()));
            let mut seek = window.within("player-seek");
            let position = seek.find("slider-bar-container").bounds().center();
            seek.click("slider-bar-container", cx);
            position
        })
        .unwrap();
    let time = settled_player(cx, &state).current_time;
    assert!(
        (time - 0.2).abs() < 0.03,
        "halfway through a 0.4 s track gave {time}"
    );

    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                ..Default::default()
            }),
            cx,
        );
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
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.play_track(ids[1], cx);
            state.toggle_play_pause(cx);
        })
    });
    let long = settled_player(cx, &state);
    assert_eq!(long.track_id, Some(ids[1]));
    assert_eq!(long.status, rv_audio::PlayerStatus::Paused);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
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
    let after_release = settled_player(cx, &state);
    assert_eq!(after_release.track_id, Some(ids[1]));
    assert_eq!(after_release.current_time, long.current_time);
    let position = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let position = window
                .within("player-seek")
                .find("slider-bar-container")
                .bounds()
                .center();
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
            position
        })
        .unwrap();
    cx.update(|cx| state.update(cx, WorkbenchState::stop_playback));
    let stopped = settled_player(cx, &state);
    assert_eq!(stopped.status, rv_audio::PlayerStatus::Idle);
    assert_eq!(stopped.track_id, None);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("player-seek").disabled(), Some(true));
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
    assert_eq!(settled_player(cx, &state).track_id, None);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.play_track(ids[1], cx);
            state.toggle_play_pause(cx);
        })
    });
    assert_eq!(settled_player(cx, &state).track_id, Some(ids[1]));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window
            .within("player-seek")
            .click("slider-bar-container", cx);
    })
    .unwrap();
    let time = settled_player(cx, &state).current_time;
    assert!(
        (time - 2.0).abs() < 0.06,
        "first scrub after stop gave {time}"
    );
    cx.update_window(window, |_, window, cx| {
        let bounds = window
            .find_by_label(&state.read(cx).t("player.volume"))
            .bounds();
        window.drag(
            bounds.center(),
            point(bounds.left() + bounds.size.width * 0.25, bounds.center().y),
            cx,
        );
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).player_worker_idle_for_test())
    });
    cx.update(|cx| {
        let actual_volume = state.read(cx).app().audio_player().state().volume;
        assert!((actual_volume - 0.25).abs() < 0.10);
        assert!((state.read(cx).player_snapshot().volume - 0.25).abs() < 0.10);
        let persisted = state.read(cx).app().get_settings().unwrap().playback.volume;
        assert!((persisted - 0.25).abs() < 0.10);
        state.update(cx, |state, cx| {
            state.set_playback_mode(PlaybackMode::RepeatOne, cx)
        });
    });
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).player_worker_idle_for_test())
    });
    cx.update(|cx| {
        let app = state.read(cx).app();
        let audio = app.audio_player().state();
        assert_eq!(audio.mode, PlaybackMode::RepeatOne);
        assert!((audio.volume - 0.25).abs() < 0.10);
        assert!((app.get_settings().unwrap().playback.volume - 0.25).abs() < 0.10);
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let missing = seed_one_track(state, cx, sample_track(9, "Missing"));
            state.play_track(missing, cx);
        })
    });
    wait_for_element(cx, window, "footer-error".into());
    cx.update_window(window, |_, window, _| {
        assert_eq!(
            window.find("footer-error").role(),
            Some(gpui_kit::Role::Status)
        );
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
    let old_viewer = cx.update(|cx| {
        assert_eq!(crate::app::viewer_display_for_test(cx), Some(primary));
        cx.windows()
            .into_iter()
            .find(|&window| window != main)
            .unwrap()
    });
    // The GPUI test platform assigns new windows to its first connected display.
    cx.simulate_display_removed(primary);
    let other = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                focus: false,
                ..WindowOptions::default()
            },
            cx,
            |_, cx| cx.new(|_| gpui_kit::EmptyView),
        )
        .unwrap()
        .0
    });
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
fn playback_queue_queries_wait_for_the_background_transport_worker(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let ids = seed_tracks(&state, cx);
    settled_player(cx, &state);
    let resume = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let resume = state.gate_player_for_test(cx);
            let before = state
                .app()
                .telemetry_snapshot()
                .operation("db.query_tracks")
                .unwrap()
                .call_count;
            state.play_track(ids[0], cx);
            let after = state
                .app()
                .telemetry_snapshot()
                .operation("db.query_tracks")
                .unwrap()
                .call_count;
            assert_eq!(
                after, before,
                "play must enqueue queue queries instead of running them on GPUI"
            );
            resume
        })
    });
    resume.send(()).unwrap();
    assert_eq!(
        settled_player(cx, &state)
            .queue
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        ids
    );
}

#[gpui_kit::test]
fn unrelated_worklist_events_do_not_reload_the_playback_source(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| state.update(cx, |state, cx| state.play_track(ids[0], cx)));
    settled_player(cx, &state);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state
                .app()
                .create_worklist(&rv_core::CreateWorklistParams {
                    name: "Unrelated".into(),
                    insert_at: None,
                })
                .unwrap();
            let before = state
                .app()
                .telemetry_snapshot()
                .operation("db.query_tracks")
                .unwrap()
                .call_count;
            state.apply_backend_event_for_test(
                BackendEvent::LibraryChanged(rv_core::LibraryChangedPayload {
                    reason: rv_core::LibraryChangeReason::Worklists,
                    track_ids: Vec::new(),
                }),
                cx,
            );
            let after = state
                .app()
                .telemetry_snapshot()
                .operation("db.query_tracks")
                .unwrap()
                .call_count;
            assert_eq!(
                after - before,
                1,
                "only the browsing page should reload for unrelated worklist metadata"
            );
            assert!(state.player_worker_idle_for_test());
        })
    });
}

#[gpui_kit::test]
fn switching_to_empty_worklist_preserves_active_playback_queue(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let (home, empty, ids) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let ids = ["Alpha", "Bravo"]
                .into_iter()
                .enumerate()
                .map(|(i, title)| {
                    let row = sample_wav(
                        &state.app().data_dir().join(format!("{title}.wav")),
                        i as i64 + 1,
                        title,
                        60_000,
                    );
                    seed_one_track(state, cx, row)
                })
                .collect::<Vec<_>>();
            state.play_track(ids[0], cx);
            let empty = state
                .create_worklist_now(Some("Empty".into()), None, cx)
                .unwrap()
                .id;
            (home, empty, ids)
        })
    });
    let playing = settled_player(cx, &state);
    assert_eq!(
        playing.queue.iter().map(|item| item.id).collect::<Vec<_>>(),
        ids
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert_eq!(state.active_worklist_id(), Some(empty));
            assert!(state.tracks_page().rows.is_empty());
            state.play_next(cx);
        })
    });
    let next = settled_player(cx, &state);
    assert_eq!(next.track_id, Some(ids[1]));
    assert_eq!(next.status, rv_audio::PlayerStatus::Playing);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.toggle_play_pause(cx);
            state.select_worklist(home, cx);
            state.set_search_text("Alpha", cx);
        })
    });
    let paused = settled_player(cx, &state);
    assert_eq!(paused.queue, next.queue);
    assert_eq!(paused.track_id, Some(ids[1]));
    assert_eq!(paused.status, rv_audio::PlayerStatus::Paused);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_worklist(empty, cx);
            state.reorder_worklist_tracks(home, vec![ids[1], ids[0]], cx);
        })
    });
    let reordered = settled_player(cx, &state);
    assert_eq!(
        reordered
            .queue
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        [ids[1], ids[0]]
    );
    assert_eq!(reordered.status, rv_audio::PlayerStatus::Paused);
    cx.update(|cx| state.update(cx, |state, cx| state.clear_worklist_now(empty, cx)));
    assert_eq!(settled_player(cx, &state).queue, reordered.queue);
}

#[gpui_kit::test]
fn playback_queue_paginates_beyond_one_thousand_tracks(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let rows = (1..=1005)
                .map(|i| sample_track(i, &format!("Track {i:04}")))
                .collect::<Vec<_>>();
            let report = state.app().repo().upsert_tracks(&rows).unwrap();
            let ids = rows
                .iter()
                .map(|row| report.track_ids_by_key[&row.track_key])
                .collect::<Vec<_>>();
            state.add_tracks_to_worklist_now(state.active_worklist_id().unwrap(), ids.clone(), cx);
            state.play_track(ids[999], cx);
            ids
        })
    });
    assert_eq!(settled_player(cx, &state).queue.len(), 1005);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.play_next(cx);
            assert_eq!(state.player_snapshot().track_id, Some(ids[1000]));
            state.play_previous(cx);
            assert_eq!(state.player_snapshot().track_id, Some(ids[999]));
        })
    });
    assert_eq!(
        settled_player(cx, &state)
            .queue
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        ids
    );
}

#[gpui_kit::test]
fn playback_commands_install_and_navigate_queues_in_fifo_order(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let ids = ["Alpha", "Bravo", "Charlie"]
                .into_iter()
                .enumerate()
                .map(|(index, name)| {
                    let path = dir.path().join(format!("{name}.wav"));
                    let row = sample_wav(&path, index as i64 + 1, name, 60_000);
                    let key = row.track_key.clone();
                    state
                        .app()
                        .repo()
                        .upsert_tracks(&[row])
                        .unwrap()
                        .track_ids_by_key[&key]
                })
                .collect::<Vec<_>>();
            state
                .app()
                .repo()
                .add_tracks_to_worklist(state.active_worklist_id().unwrap(), &ids)
                .unwrap();
            state.reload_library(cx);
            ids
        })
    });
    let queue_ids = |player: &rv_audio::PlayerStateSnapshot| {
        player.queue.iter().map(|item| item.id).collect::<Vec<_>>()
    };
    let (gate, mut filtered) = CompletionGate::new();
    let resume = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_sort(SortField::Title, SortDir::Asc, cx);
            let resume = state.gate_player_for_test(cx);
            state.select_tracks(vec![ids[1]], cx);
            state.play_track(ids[0], cx);
            state.stop_playback(cx);
            assert_eq!(queue_ids(state.player_snapshot()), ids);
            state.play_next(cx);
            assert_eq!(state.player_snapshot().track_id, Some(ids[0]));
            assert_eq!(state.player_snapshot().title, "Alpha");
            state.toggle_play_pause(cx);
            assert_eq!(
                state.player_snapshot().status,
                rv_audio::PlayerStatus::Paused
            );
            state.enable_async_track_reloads_for_test();
            state.gate_track_reload_for_test(gate);
            state.set_search_text("Charlie", cx);
            assert!(state.tracks_loading());
            assert_eq!(
                state
                    .tracks_page()
                    .rows
                    .iter()
                    .map(|row| row.id)
                    .collect::<Vec<_>>(),
                ids,
            );
            assert_eq!(queue_ids(state.player_snapshot()), ids);
            resume
        })
    });
    filtered.assert_ready(cx);
    resume.send(()).unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).player_worker_idle_for_test())
    });
    cx.update(|cx| {
        let state = state.read(cx);
        let player = state.app().audio_player().state();
        assert_eq!(player.track_id, Some(ids[0]));
        assert_eq!(player.status, rv_audio::PlayerStatus::Paused);
        assert_eq!(queue_ids(&player), ids);
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.play_track(ids[1], cx);
            state.toggle_play_pause(cx);
            assert_eq!(queue_ids(state.player_snapshot()), ids);
        })
    });
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).player_worker_idle_for_test())
    });
    cx.update(|cx| {
        let player = state.read(cx).app().audio_player().state();
        assert_eq!(player.track_id, Some(ids[1]));
        assert_eq!(player.status, rv_audio::PlayerStatus::Paused);
        assert_eq!(queue_ids(&player), ids);
    });
    filtered.release(cx);
    cx.update(|cx| assert_eq!(queue_ids(state.read(cx).player_snapshot()), ids));
    cx.update(|cx| state.update(cx, WorkbenchState::clear_filters));
    wait_until(cx, |cx| cx.update(|cx| !state.read(cx).tracks_loading()));
    let (resume, paused) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let resume = state.gate_player_for_test(cx);
            state.set_playback_mode(PlaybackMode::RepeatAll, cx);
            state.stop_playback(cx);
            state.play_previous(cx);
            assert_eq!(state.player_snapshot().track_id, Some(ids[2]));
            assert_eq!(state.player_snapshot().title, "Charlie");
            state.toggle_play_pause(cx);
            assert_eq!(
                state.player_snapshot().status,
                rv_audio::PlayerStatus::Paused
            );
            (resume, state.signal_after_player_commands_for_test(cx))
        })
    });
    resume.send(()).unwrap();
    paused.recv_timeout(Duration::from_secs(5)).unwrap();
    cx.update(|cx| {
        let backend = state.read(cx).app().audio_player().state();
        assert_eq!(backend.track_id, Some(ids[2]));
        assert_eq!(backend.status, rv_audio::PlayerStatus::Paused);
        assert_eq!(queue_ids(&backend), ids);
    });

    let (gate, mut filtered) = CompletionGate::new();
    let order = vec![ids[0], ids[2], ids[1]];
    let resume = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let resume = state.gate_player_for_test(cx);
            state.play_queue(order.clone(), cx);
            assert_eq!(queue_ids(state.player_snapshot()), order);
            assert_eq!(state.player_snapshot().track_id, Some(ids[0]));
            state.play_next(cx);
            assert_eq!(state.player_snapshot().track_id, Some(ids[2]));
            state.play_next(cx);
            assert_eq!(state.player_snapshot().track_id, Some(ids[1]));
            state.toggle_play_pause(cx);
            assert_eq!(
                state.player_snapshot().status,
                rv_audio::PlayerStatus::Paused
            );
            state.gate_track_reload_for_test(gate);
            state.set_search_text("Alpha", cx);
            assert_eq!(queue_ids(state.player_snapshot()), order);
            let backend = state.app().audio_player().state();
            assert_eq!(backend.track_id, Some(ids[2]));
            assert_eq!(backend.status, rv_audio::PlayerStatus::Paused);
            resume
        })
    });
    filtered.assert_ready(cx);
    resume.send(()).unwrap();
    let after_next = settled_player(cx, &state);
    assert_eq!(after_next.track_id, Some(ids[1]));
    assert_eq!(after_next.status, rv_audio::PlayerStatus::Paused);
    assert_eq!(queue_ids(&after_next), order);

    let resume = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let resume = state.gate_player_for_test(cx);
            state.play_previous(cx);
            assert_eq!(state.player_snapshot().track_id, Some(ids[2]));
            state.play_previous(cx);
            assert_eq!(state.player_snapshot().track_id, Some(ids[0]));
            state.toggle_play_pause(cx);
            resume
        })
    });
    filtered.release(cx);
    resume.send(()).unwrap();
    let after_previous = settled_player(cx, &state);
    assert_eq!(after_previous.track_id, Some(ids[0]));
    assert_eq!(after_previous.status, rv_audio::PlayerStatus::Paused);
    assert_eq!(queue_ids(&after_previous), order);
}

#[gpui_kit::test]
fn previous_rewinds_before_stepping_back_and_manual_restarts_allow_a_queued_seek(
    cx: &mut TestAppContext,
) {
    use std::future::Future;
    use std::task::{Context, Wake, Waker};

    struct CapturePublication {
        receiver: tokio::sync::watch::Receiver<rv_audio::PlayerStateSnapshot>,
        observed: std::sync::mpsc::SyncSender<rv_audio::PlayerStateSnapshot>,
    }

    impl Wake for CapturePublication {
        fn wake(self: Arc<Self>) {
            // Watch wakes on the publishing thread, before the next audio tick.
            let _ = self.observed.try_send(self.receiver.borrow().clone());
        }
    }

    let Boot { state, .. } = boot(cx);
    let (app, [_, bravo, charlie]) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let app = state.app().clone();
            let ids = ["Alpha", "Bravo", "Charlie"].map(|name| {
                let index = state.tracks_page().rows.len() as i64 + 1;
                let row = sample_wav(
                    &app.data_dir().join(format!("{name}.wav")),
                    index,
                    name,
                    60_000,
                );
                seed_one_track(state, cx, row)
            });
            state.play_track(ids[2], cx);
            (app, ids)
        })
    });
    let player = settled_player(cx, &state);
    assert_eq!(player.track_id, Some(charlie));
    app.audio_player().set_current_time_for_test(12.0);
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).player_snapshot().current_time == 12.0)
    });

    let (resume, next) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let resume = state.gate_player_for_test(cx);
            state.play_previous(cx);
            assert_eq!(state.player_snapshot().track_id, Some(charlie));
            assert_eq!(state.player_snapshot().current_time, 0.0);
            let next = state.gate_player_for_test(cx);
            state.play_previous(cx);
            assert_eq!(state.player_snapshot().track_id, Some(bravo));
            state.toggle_play_pause(cx);
            (resume, next)
        })
    });
    app.audio_player().set_current_time_for_test(12.0);
    let mut updates = app.audio_player().subscribe();
    let (observed, rewound) = std::sync::mpsc::sync_channel(1);
    let waker = Waker::from(Arc::new(CapturePublication {
        receiver: updates.clone(),
        observed,
    }));
    let mut changed = std::pin::pin!(updates.changed());
    assert!(
        changed
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_pending()
    );
    resume.send(()).unwrap();
    let player = rewound.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(player.track_id, Some(charlie));
    assert_eq!(player.current_time, 0.0);
    next.send(()).unwrap();
    let player = settled_player(cx, &state);
    assert_eq!(player.track_id, Some(bravo));
    assert_eq!(player.status, rv_audio::PlayerStatus::Paused);

    for rewind in [true, false] {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.play_track(charlie, cx);
            });
        });
        assert_eq!(settled_player(cx, &state).track_id, Some(charlie));
        app.audio_player().set_current_time_for_test(12.0);
        wait_until(cx, |cx| {
            cx.update(|cx| state.read(cx).player_snapshot().current_time == 12.0)
        });
        let resume = cx.update(|cx| {
            state.update(cx, |state, cx| {
                let resume = state.gate_player_for_test(cx);
                if rewind {
                    state.play_previous(cx);
                } else {
                    state.play_track(charlie, cx);
                }
                assert_eq!(state.player_snapshot().track_id, Some(charlie));
                assert_eq!(state.player_snapshot().current_time, 0.0);
                state.toggle_play_pause(cx);
                // Pause before the queued seek so output ticks cannot move its settled position.
                state.seek(6.0, cx);
                resume
            })
        });
        resume.send(()).unwrap();
        let player = settled_player(cx, &state);
        assert_eq!(player.track_id, Some(charlie));
        assert_eq!(player.status, rv_audio::PlayerStatus::Paused);
        assert_eq!(player.current_time, 6.0, "manual rewind: {rewind}");
    }
}

#[gpui_kit::test]
fn repeat_one_restart_invalidates_an_in_progress_scrub(cx: &mut TestAppContext) {
    use gpui_kit::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, point};
    let Boot { window, state, .. } = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repeat.wav");
    write_wav(&path, 60_000);
    let (app, track) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut row = sample_track(1, "Repeat");
            row.path = path.to_string_lossy().into_owned();
            row.container = "wav".into();
            row.codec = "pcm_s16le".into();
            row.duration_ms = 60_000;
            let track = seed_one_track(state, cx, row);
            state.set_playback_mode(PlaybackMode::RepeatOne, cx);
            state.play_track(track, cx);
            state.seek(30.0, cx);
            (state.app().clone(), track)
        })
    });
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let state = state.read(cx);
            state.player_worker_idle_for_test() && state.player_snapshot().current_time >= 29.9
        })
    });
    let resume = cx.update(|cx| state.update(cx, WorkbenchState::gate_player_for_test));
    let (position, revision) = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let seek = window
                .within("player-seek")
                .find("slider-bar-container")
                .bounds();
            let position = point(seek.left() + seek.size.width * 0.75, seek.center().y);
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
            (position, state.read(cx).playback_revision())
        })
        .unwrap();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("player-elapsed").label(), Some("0:45"));
    })
    .unwrap();
    assert!(app.audio_player().play_next(true));
    app.audio_player().set_current_time_for_test(0.25);
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).playback_revision() != revision)
    });
    cx.update_window(window, |_, window, cx| {
        assert!(!state.read(cx).player_worker_idle_for_test());
        window.render_frame(cx);
        assert_eq!(window.find("player-elapsed").label(), Some("0:00"));
        assert!(state.read(cx).player_snapshot().current_time < 1.0);
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        assert!(state.read(cx).player_snapshot().current_time < 1.0);
    })
    .unwrap();
    resume.send(()).unwrap();
    cx.update(|cx| state.update(cx, WorkbenchState::toggle_play_pause));
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).player_worker_idle_for_test())
    });
    cx.update(|cx| {
        let player = state.read(cx).player_snapshot();
        assert_eq!(player.track_id, Some(track));
        assert_eq!(player.status, rv_audio::PlayerStatus::Paused);
        assert!(player.current_time < 1.0);
    });
    cx.update_window(window, |_, window, cx| {
        window
            .within("player-seek")
            .click("slider-bar-container", cx);
    })
    .unwrap();
    let time = cx.update(|cx| state.read(cx).player_snapshot().current_time);
    assert!(
        (time - 30.0).abs() < 0.15,
        "first scrub after repeat gave {time}"
    );

    cx.update(|cx| state.update(cx, WorkbenchState::toggle_play_pause));
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let state = state.read(cx);
            state.player_worker_idle_for_test()
                && state.player_snapshot().status == rv_audio::PlayerStatus::Playing
        })
    });
    let (resume, handled) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let resume = state.gate_player_for_test(cx);
            state.seek(45.0, cx);
            assert_eq!(state.player_snapshot().current_time, 45.0);
            (resume, state.signal_after_player_commands_for_test(cx))
        })
    });
    assert!(app.audio_player().play_next(true));
    app.audio_player().set_current_time_for_test(0.25);
    resume.send(()).unwrap();
    // The worker must discard the released seek even before GPUI processes the restart.
    handled.recv_timeout(Duration::from_secs(5)).unwrap();
    let player = app.audio_player().state();
    assert_eq!(player.track_id, Some(track));
    assert_eq!(player.status, rv_audio::PlayerStatus::Playing);
    assert!(
        player.current_time < 1.0,
        "queued seek applied at {}",
        player.current_time
    );
}

#[gpui_kit::test]
fn repeat_one_between_seek_validation_and_audio_dispatch_rejects_stale_seek(
    cx: &mut TestAppContext,
) {
    let Boot { state, .. } = boot(cx);
    let (app, track) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let app = state.app().clone();
            let row = sample_wav(&app.data_dir().join("repeat-race.wav"), 1, "Repeat", 60_000);
            let track = seed_one_track(state, cx, row);
            state.set_playback_mode(PlaybackMode::RepeatOne, cx);
            state.play_track(track, cx);
            (app, track)
        })
    });
    assert_eq!(settled_player(cx, &state).track_id, Some(track));
    // Repeat One restart frozen at 0 s. The restart resumes playback and the headless drain
    // runs faster than real time, so any delay before `pause` used to move the snapshot
    // (0.256 s on CI). The pin holds until the next seek, so a stale seek still shows.
    let restart_frozen = |player: &rv_audio::AudioPlayer| {
        assert!(player.play_next(true));
        player.set_current_time_for_test(0.0);
        player.pause();
        let restarted = player.state();
        assert_eq!(restarted.status, rv_audio::PlayerStatus::Paused);
        assert_eq!(restarted.current_time, 0.0);
        restarted
    };
    let generation = app.audio_player().playback_generation();
    let revision = cx.update(|cx| state.read(cx).playback_revision());
    let (ready, prepared) = std::sync::mpsc::channel();
    let (resume, held) = std::sync::mpsc::channel();
    let handled = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.before_seek_for_test = Some(Box::new(move || {
                ready.send(()).unwrap();
                held.recv_timeout(Duration::from_secs(5)).unwrap();
            }));
            state.seek(45.0, cx);
            state.signal_after_player_commands_for_test(cx)
        })
    });
    prepared.recv_timeout(Duration::from_secs(5)).unwrap();
    let restarted = restart_frozen(app.audio_player());
    assert_ne!(app.audio_player().playback_generation(), generation);
    assert_eq!(restarted.track_id, Some(track));
    resume.send(()).unwrap();
    handled.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(app.audio_player().state(), restarted);
    assert_eq!(settled_player(cx, &state), restarted);
    cx.update(|cx| assert_ne!(state.read(cx).playback_revision(), revision));

    // Equal positions hide a repeat from the UI's rewind heuristic.
    let (resume, handled) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let resume = state.gate_player_for_test(cx);
            state.seek(30.0, cx);
            (resume, state.signal_after_player_commands_for_test(cx))
        })
    });
    let generation = app.audio_player().playback_generation();
    let restarted = restart_frozen(app.audio_player());
    assert_ne!(app.audio_player().playback_generation(), generation);
    resume.send(()).unwrap();
    handled.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(app.audio_player().state(), restarted);
    assert_eq!(settled_player(cx, &state), restarted);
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
fn playback_position_ticks_do_not_notify_workbench_state(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let (app, track_id) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let app = state.app().clone();
            let audio = app.data_dir().join("tick-isolation.wav");
            let track = sample_wav(&audio, 1, "Tick Test", 60_000);
            let id = seed_one_track(state, cx, track);
            state.set_playback_mode(PlaybackMode::RepeatOne, cx);
            state.play_track(id, cx);
            (app, id)
        })
    });
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let snapshot = state.read(cx);
            snapshot.player_worker_idle_for_test()
                && snapshot.player_snapshot().track_id == Some(track_id)
                && snapshot.player_snapshot().status == rv_audio::PlayerStatus::Playing
        })
    });
    render(cx, window);

    let state_notifies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let tick_notifies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let _subs = cx.update(|cx| {
        let tick_entity = state.read(cx).playback_tick().clone();
        let state_counter = state_notifies.clone();
        let tick_counter = tick_notifies.clone();
        vec![
            cx.observe(&state, move |_, _| {
                state_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
            cx.observe(&tick_entity, move |_, _| {
                tick_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
        ]
    });

    state_notifies.store(0, std::sync::atomic::Ordering::SeqCst);
    tick_notifies.store(0, std::sync::atomic::Ordering::SeqCst);
    app.audio_player().set_current_time_for_test(5.0);
    cx.update(|cx| {
        state.update(cx, |state, cx| state.refresh_player_for_test(cx));
    });
    cx.run_until_parked();
    assert_eq!(
        state_notifies.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "pure playback position ticks must not notify WorkbenchState"
    );
    assert!(
        tick_notifies.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "pure playback position ticks must notify PlaybackTick"
    );
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("player-elapsed").label(), Some("0:05"));
    })
    .unwrap();

    cx.update(|cx| state.update(cx, WorkbenchState::toggle_play_pause));
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).player_worker_idle_for_test())
    });
    assert!(
        state_notifies.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "structural playback state changes must notify WorkbenchState"
    );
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

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            for offset in 0..270 {
                let id = 10_000 + offset;
                let _ = state.resolve_cover_image(id, Some("missing"), cx);
            }
        });
    });
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let snapshot = state.read(cx);
            snapshot.cover_cache_len_for_test() == 256
                && snapshot
                    .cached_cover_image(10_269, Some("missing"))
                    .is_some()
        })
    });
    cx.update(|cx| {
        assert!(state.read(cx).cover_cache_len_for_test() <= 256);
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
    assert!(parsed.find_element("project-tabs-bar").is_some());
    assert!(parsed.find_element("unified-footer").is_some());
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
            let tab = seed_properties_tab(state, vec![ids[1]], cx);
            seed_dock_tab(state, DockZoneId::Bottom, TRANSCODE_PLUGIN, cx);
            let mut workspace = state.workspace().clone();
            workspace.tabs.get_mut(&tab).unwrap().state["draft"] = serde_json::json!({
                "trackId": ids[1], "fields": {"TITLE": "Restored draft"}
            });
            state.apply_synced_workspace(workspace, "peer-window", cx);
            tab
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
fn restored_inactive_properties_draft_requires_close_confirmation_and_quit_guard(
    cx: &mut TestAppContext,
) {
    let (dir, tokio) = test_runtime(cx);
    let app = Arc::new(AppService::open(AppServiceConfig::in_memory_for_testing(&dir)).unwrap());
    let track_id = app
        .repo()
        .upsert_tracks(&[sample_track(1, "Original title")])
        .unwrap()
        .track_ids_by_key["track-1"];
    let mut workspace = WorkspaceState::default();
    for (id, plugin, state) in [
        (
            "restored-draft",
            PROPERTIES_PLUGIN,
            serde_json::json!({
                "trackIds": [track_id],
                "draft": {"trackId": track_id, "fields": {"TITLE": "Pending edit"}}
            }),
        ),
        ("active-tab", TRANSCODE_PLUGIN, serde_json::Value::Null),
    ] {
        workspace
            .docks
            .place(id.into(), DockZoneId::Bottom, active_group_placement())
            .unwrap();
        workspace.tabs.insert(
            id.into(),
            TabRecord {
                id: id.into(),
                plugin: plugin.into(),
                title: None,
                state,
            },
        );
    }
    app.set_settings(SettingsPatch {
        workspace: Some(Some(workspace)),
        ..SettingsPatch::default()
    })
    .unwrap();

    let (window, state) = cx.update(|cx| {
        gpui_kit::init(cx);
        let state = cx.new(|cx| WorkbenchState::new(app, tokio, cx));
        let window = crate::app::GpuiShellRuntime::open_main(state.clone(), true, cx);
        (window, state)
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("transcode-pane-active-tab").visible());
        assert!(
            window
                .try_find("track-properties-pane-restored-draft")
                .is_none()
        );
        window.hover("dock-tab-restored-draft", cx);
        window.click("dock-tab-close-restored-draft", cx);
        window.render_frame(cx);
        assert!(
            window
                .try_find("dirty-tab-close-dialog")
                .is_some_and(|dialog| dialog.visible()),
            "closing an inactive restored draft should prompt for confirmation"
        );
        window.click("dirty-tab-close-cancel", cx);

        state.update(cx, |state, cx| {
            state.request_close_other_dock_tabs("active-tab", cx)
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
            state.activate_dock_tab("restored-draft", cx)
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
fn closing_dirty_properties_dock_tab_requires_confirmation(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    let tab_id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_properties_tab(state, vec![ids[0]], cx);
            let id = state
                .active_tab(DockZoneId::Bottom)
                .map(|tab| tab.id.clone())
                .unwrap();
            set_test_draft(state, &id, true, cx);
            id
        })
    });
    let original_focus = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let original_focus = window.focused(cx);
            window.click(format!("dock-tab-close-{tab_id}"), cx);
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
        window.click(format!("dock-tab-close-{tab_id}"), cx);
        window.render_frame(cx);
        window.press("escape", cx);
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("dirty-tab-close-dialog").is_none());
        assert_eq!(window.focused(cx), original_focus);
        window.click(format!("dock-tab-close-{tab_id}"), cx);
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
fn closing_other_dock_tabs_confirms_exact_dirty_targets(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut dirty_tabs = Vec::new();
            for track_id in &ids[..2] {
                seed_properties_tab(state, vec![*track_id], cx);
                let id = state
                    .active_tab(DockZoneId::Bottom)
                    .map(|tab| tab.id.clone())
                    .unwrap();
                set_test_draft(state, &id, true, cx);
                dirty_tabs.push(id);
            }
            seed_dock_tab(state, DockZoneId::Bottom, CHAT_PLUGIN, cx);
            let keep = state
                .active_tab(DockZoneId::Bottom)
                .map(|tab| tab.id.clone())
                .unwrap();
            state.request_close_other_dock_tabs(&keep, cx);
            assert!(state.modal_open());
            state.respond_tab_close(false, cx);
            assert!(
                dirty_tabs
                    .iter()
                    .all(|id| state.workspace().tabs.contains_key(id))
            );
            assert!(state.quit_guard_state(cx).properties_dirty);
            state.request_close_other_dock_tabs(&keep, cx);
            seed_dock_tab(state, DockZoneId::Bottom, CHAT_PLUGIN, cx);
            let added_later = state
                .active_tab(DockZoneId::Bottom)
                .map(|tab| tab.id.clone())
                .unwrap();
            state.respond_tab_close(true, cx);
            assert!(
                dirty_tabs
                    .iter()
                    .all(|id| !state.workspace().tabs.contains_key(id))
            );
            assert!(state.workspace().tabs.contains_key(&keep));
            assert!(state.workspace().tabs.contains_key(&added_later));
            assert!(!state.quit_guard_state(cx).properties_dirty);
            assert!(!state.app().quit_guard().is_active());
            state.request_close_dock_tab(added_later.clone(), cx);
            assert!(!state.workspace().tabs.contains_key(&added_later));
            assert!(!state.modal_open());
        })
    });
}

#[gpui_kit::test]
fn right_dock_clamps_proportionally_on_1280px_viewport_without_squeezing_library(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot_with(
        cx,
        BootOptions {
            start_bridges: true,
            size: size(px(1280.), px(800.)),
        },
    );
    let _ = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            state.set_dock_width(DockZoneId::Right, 680.0, cx);
        });
    });
    render(cx, window);

    cx.update_window(window, |_, window, cx| {
        let right = window.find("dock-right-panel").bounds();
        let center = window.find("center-column").bounds();
        let widths = state.read(cx).dock_layout_slice().read(cx).dock_track_widths(false);
        assert!(
            right.size.width <= px(540.) && widths.right <= 538,
            "right dock at 1280px must clamp <=42% (~537px), got bounds={right:?}, resolved={widths:?}"
        );
        assert!(
            center.size.width >= px(740.),
            "center library column at 1280px must keep >=740px breathing room, got {center:?}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn footer_shows_localized_selection_count_badge_only_when_multiple_selected(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot_with(
        cx,
        BootOptions {
            start_bridges: true,
            size: size(px(1280.), px(780.)),
        },
    );
    let ids = seed_tracks(&state, cx);
    render(cx, window);

    cx.update_window(window, |_, window, _| {
        assert!(
            window.try_find("footer-selection-count").is_none(),
            "selection count pill must be hidden with 0 tracks selected"
        );
    })
    .unwrap();

    cx.update(|cx| {
        state.update(cx, |state, cx| state.select_tracks(vec![ids[0]], cx));
    });
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(
            window.try_find("footer-selection-count").is_none(),
            "selection count pill must stay hidden when only 1 track is selected"
        );
    })
    .unwrap();

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_tracks(vec![ids[0], ids[1]], cx)
        });
    });
    for (locale, expected) in [
        (Locale::EnUs, "2 selected"),
        (Locale::ZhHans, "已选 2 首"),
        (Locale::Ar, "2 محدد"),
    ] {
        cx.update(|cx| state.update(cx, |state, cx| state.set_locale(locale, cx)));
        render(cx, window);
        cx.update_window(window, |_, window, _| {
            let badge = window.find("footer-selection-count");
            assert_eq!(badge.label(), Some(expected));
            let footer_right = window.find("footer-right").bounds();
            let b = badge.bounds();
            assert!(
                b.left() >= footer_right.left() - px(1.)
                    && b.right() <= footer_right.right() + px(1.)
                    && b.bottom() <= footer_right.bottom() + px(1.),
                "selection count badge {b:?} escaped footer-right {footer_right:?}"
            );
            let vol = window.find("player-volume-percent").bounds();
            assert!(
                b.top() >= vol.bottom() - px(1.) || b.right() <= vol.left() + px(1.),
                "selection badge {b:?} overlapped volume readout {vol:?}"
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn playlist_tab_ax_label_and_buttons_expose_press_accessibility(cx: &mut TestAppContext) {
    use gpui_kit::{Context, Element as _, IntoElement, Render, RenderOnce as _, canvas};
    use std::sync::{Arc, Mutex};

    let Boot { window, state, .. } = boot(cx);
    let second_id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state
                .create_worklist_now(Some("Vinyl Rips".into()), None, cx)
                .expect("worklist")
                .id
        })
    });
    render(cx, window);

    cx.update_window(window, |_, window, cx| {
        let tab = window.find(format!("worklist-tab-{second_id}"));
        assert_eq!(
            tab.label(),
            Some("Vinyl Rips"),
            "playlist tab AX label must be the playlist name rather than drop hint copy"
        );
        window.click("command-center-trigger", cx);
        assert!(
            state.read(cx).command_center_open(),
            "clicking command-center-trigger must open Command Center"
        );
        state.update(cx, |state, cx| {
            state.close_command_center(cx);
            state.set_search_text("no-such-track-xyz", cx);
        });
        window.render_frame(cx);
        window.click("empty-clear-search", cx);
        assert!(state.read(cx).search_text().unwrap_or_default().is_empty());
        state.update(cx, |state, cx| state.set_search_text("abc", cx));
        window.render_frame(cx);
        window.click("titlebar-search-clear", cx);
        assert!(state.read(cx).search_text().unwrap_or_default().is_empty());
    })
    .unwrap();

    // Also probe `accesskit::Action::Click` inside a real draw prepaint pass.
    type Captured = Arc<Mutex<Option<(bool, bool, bool)>>>;
    struct ButtonA11yProbe {
        captured: Captured,
        theme: rv_ui_kit::theme::MonoTheme,
    }
    impl Render for ButtonA11yProbe {
        fn render(&mut self, _: &mut gpui_kit::Window, _: &mut Context<Self>) -> impl IntoElement {
            let captured = self.captured.clone();
            let theme = self.theme;
            canvas(
                move |_, window, cx| {
                    fn supports_click(
                        el: gpui_kit::base::Button,
                        window: &mut gpui_kit::Window,
                        cx: &mut gpui_kit::App,
                    ) -> bool {
                        let elem = el.render(window, cx).into_element();
                        let role = elem.a11y_role().unwrap_or(gpui_kit::Role::Button);
                        let mut node = gpui_kit::accesskit::Node::new(role);
                        elem.write_a11y_info(&mut node);
                        role == gpui_kit::Role::Button
                            && node.supports_action(gpui_kit::accesskit::Action::Click)
                    }
                    let labeled_btn =
                        rv_ui_kit::components::MonoButton::new("probe-btn", "Clear search")
                            .on_press(|_, _| {})
                            .build_base(&theme);
                    let labeled = supports_click(labeled_btn, window, cx);
                    let icon = supports_click(
                        rv_ui_kit::components::MonoButton::icon_only(
                            "probe-icon",
                            gpui_kit::assets::IconName::X,
                            "Clear",
                        )
                        .variant(rv_ui_kit::components::MonoButtonVariant::Ghost)
                        .size(rv_ui_kit::components::MonoButtonSize::Xs)
                        .on_press(|_, _| {})
                        .build_base(&theme),
                        window,
                        cx,
                    );
                    let shell = supports_click(
                        rv_ui_kit::components::MonoButton::new("probe-shell", "Search")
                            .custom_content()
                            .on_press(|_, _| {})
                            .build_base(&theme),
                        window,
                        cx,
                    );
                    *captured.lock().unwrap() = Some((labeled, icon, shell));
                },
                |_, _, _, _| {},
            )
        }
    }

    let captured: Captured = Arc::new(Mutex::new(None));
    let theme = cx.update(|cx| state.read(cx).mono_theme());
    let (_, probe_cx) = cx.add_window_view({
        let captured = captured.clone();
        move |_, _| ButtonA11yProbe { captured, theme }
    });
    probe_cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        captured.lock().unwrap().take(),
        Some((true, true, true)),
        "headless MonoButton (labelled, icon-only and custom content with on_press) must expose Role::Button and Action::Click"
    );
}

#[gpui_kit::test]
fn titlebar_omits_app_name_and_anchors_three_flex_groups(cx: &mut TestAppContext) {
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
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
        });
    });

    for (width, left_open, right_open) in [
        (1280., false, true),
        (1280., true, true),
        (1280., true, false),
        (1010., false, true),
        (1010., true, false),
    ] {
        cx.simulate_window_resize(window, size(px(width), px(800.)));
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.note_viewport(width as f64, 800.);
                state.set_dock_open(DockZoneId::Left, left_open, cx);
                state.set_dock_open(DockZoneId::Right, right_open, cx);
            });
        });
        render(cx, window);

        cx.update_window(window, |_, window, _| {
            assert!(
                window.try_find("titlebar-app-name").is_none(),
                "titlebar app name must never render (width={width}, left={left_open}, right={right_open})"
            );
            let titlebar = window.find("top-titlebar").bounds();
            let leading = window.find("titlebar-leading").bounds();
            let center = window.find("titlebar-center").bounds();
            let trailing = window.find("titlebar-trailing").bounds();
            let left_btn = window.find("titlebar-dock-left").bounds();
            let bottom_btn = window.find("titlebar-dock-bottom").bounds();
            let right_btn = window.find("titlebar-dock-right").bounds();
            let trigger = window.find("command-trigger").bounds();

            // The titlebar always owns the physical traffic-light clearance.
            assert!(
                left_btn.left() >= leading.left() && left_btn.right() <= leading.right(),
                "left toggle {left_btn:?} must stay inside titlebar-leading {leading:?}"
            );
            if rv_core::current_platform() == SupportedPlatform::Darwin {
                assert!(
                    left_btn.left() >= px(rv_core::MAC_TRAFFIC_LIGHTS_INSET_PX as f32),
                    "left toggle {left_btn:?} must clear macOS traffic lights"
                );
            } else {
                let leading_gap = (leading.left() - titlebar.left()).as_f32();
                assert!(
                    (leading_gap - rv_core::SPACE_10).abs() <= 2.0,
                    "titlebar-leading {leading:?} must stay pinned to titlebar start {titlebar:?} (gap={leading_gap})"
                );
            }

            // Center group spans the middle with search trigger strictly between group 1 and group 3.
            assert!(
                leading.right() <= center.left() + px(10.)
                    && center.right() <= trailing.left() + px(10.),
                "groups must stay ordered: leading={leading:?}, center={center:?}, trailing={trailing:?}"
            );
            assert!(
                leading.right() <= trigger.left() && trigger.right() <= trailing.left(),
                "command trigger {trigger:?} must sit between leading {leading:?} and trailing {trailing:?}"
            );

            // Group 3 (bottom + right dock toggles) stays pinned to the trailing edge even when left dock opens.
            assert!(
                bottom_btn.left() >= trailing.left() && right_btn.right() <= trailing.right(),
                "bottom/right toggles must stay inside titlebar-trailing {trailing:?}"
            );
            let trailing_gap = (titlebar.right() - trailing.right()).as_f32();
            assert!(
                (trailing_gap - rv_core::SPACE_10).abs() <= 2.0,
                "titlebar-trailing {trailing:?} drifted away from titlebar right edge {titlebar:?} (gap={trailing_gap}, width={width}, left={left_open}, right={right_open})"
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
            let audio = app.data_dir().join("cover-preview-test.bin");
            std::fs::write(&audio, b"fake").unwrap();
            let mut track = sample_track(71, "Cover Preview");
            track.path = audio.to_string_lossy().into_owned();
            track.has_cover = true;
            track.cover_hash = Some(hash.clone());
            let id = seed_one_track(state, cx, track);
            cache_cover(&app, id, &audio, &png, &hash);
            let mut row = state
                .tracks_page()
                .rows
                .iter()
                .find(|row| row.id == id)
                .cloned()
                .unwrap();
            row.has_cover = true;
            row.cover_hash = Some(hash.clone());
            state.set_playback_preview(
                rv_audio::PlayerStateSnapshot {
                    status: rv_audio::PlayerStatus::Paused,
                    track_id: Some(id),
                    title: "Cover Preview".into(),
                    has_cover: true,
                    cover_hash: Some(hash.clone()),
                    duration: 90.0,
                    ..Default::default()
                },
                Some(row),
                cx,
            );
            id
        })
    });
    let cover_id = format!("cover-{id}-44");
    wait_until(cx, |cx| {
        cx.update(|cx| {
            state
                .read(cx)
                .cached_cover_image(id, Some(hash.as_str()))
                .is_some()
        })
    });
    render(cx, main);

    // Triggering the CoverArt control via keyboard/button semantics opens the cover viewer.
    cx.update_window(main, |_, window, cx| {
        let cover = window.find(cover_id.clone());
        assert_eq!(cover.role(), Some(gpui_kit::Role::Button));
        assert!(cover.disabled().is_none());
        window.click(cover_id.clone(), cx);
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
fn playback_position_ticks_coalesce_high_frequency_substeps_while_updating_clock_boundaries(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| state.update(cx, |state, _| state.freeze_position_timer_for_test()));
    wait_until(cx, |cx| cx.update(|cx| !state.read(cx).tracks_loading()));
    cx.run_until_parked();

    let (app, track_id) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let app = state.app().clone();
            let audio = app.data_dir().join("coalesce-tick-test.wav");
            let track = sample_wav(&audio, 1, "Coalesced", 120_000);
            let id = seed_one_track(state, cx, track);
            state.set_playback_mode(PlaybackMode::RepeatOne, cx);
            state.play_track(id, cx);
            (app, id)
        })
    });
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let snapshot = state.read(cx);
            snapshot.player_worker_idle_for_test()
                && snapshot.player_snapshot().track_id == Some(track_id)
                && snapshot.player_snapshot().status == rv_audio::PlayerStatus::Playing
        })
    });
    render(cx, window);

    // Pin the published baseline to exactly 0. The real-time clock may have moved the playhead a
    // few hundredths of a second before the hold, which is too small to read as a Repeat One
    // loop, so the last published position would be that offset (on a slow runner 0.26 is then
    // < 0.25 s away and never ticks). Jumping ahead and back is a loop, which republishes 0.
    app.audio_player().set_current_time_for_test(5.0);
    cx.update(|cx| state.update(cx, |state, cx| state.refresh_player_for_test(cx)));

    // Freeze the clock while delayed metadata and structural notifications settle.
    app.audio_player().set_current_time_for_test(0.0);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                let previous = state.player_snapshot().clone();
                state.refresh_player_for_test(cx);
                state.player_snapshot() == &previous
            })
        })
    });

    let tick_notifies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let _sub = cx.update(|cx| {
        let tick = state.read(cx).playback_tick().clone();
        let counter = tick_notifies.clone();
        cx.observe(&tick, move |_, _| {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
    });

    // Simulate 50Hz audio position updates inside the first 200ms without crossing 0.25s or second 1.
    tick_notifies.store(0, std::sync::atomic::Ordering::SeqCst);
    for step in 1..=10 {
        app.audio_player()
            .set_current_time_for_test(f64::from(step) * 0.02);
        cx.update(|cx| state.update(cx, |state, cx| state.refresh_player_for_test(cx)));
    }
    cx.run_until_parked();
    assert_eq!(
        tick_notifies.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "high-frequency sub-250ms updates within the same second must be coalesced"
    );

    // Crossing the 250ms cadence emits one slider update tick.
    app.audio_player().set_current_time_for_test(0.26);
    cx.update(|cx| state.update(cx, |state, cx| state.refresh_player_for_test(cx)));
    cx.run_until_parked();
    assert_eq!(tick_notifies.load(std::sync::atomic::Ordering::SeqCst), 1);

    // Advancing slightly across a whole-second boundary (0.98 -> 1.01) still notifies immediately.
    app.audio_player().set_current_time_for_test(0.98);
    cx.update(|cx| state.update(cx, |state, cx| state.refresh_player_for_test(cx)));
    let before_boundary = tick_notifies.load(std::sync::atomic::Ordering::SeqCst);
    app.audio_player().set_current_time_for_test(1.01);
    cx.update(|cx| state.update(cx, |state, cx| state.refresh_player_for_test(cx)));
    cx.run_until_parked();
    assert_eq!(
        tick_notifies.load(std::sync::atomic::Ordering::SeqCst),
        before_boundary + 1
    );
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("player-elapsed").label(), Some("0:01"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn mute_tooltip_dismisses_on_toggle_slider_drag_and_window_blur(cx: &mut TestAppContext) {
    fn has_mute_tooltip(window: &gpui_kit::Window, cx: &gpui_kit::App) -> bool {
        let scale = window.scale_factor();
        let mute = window.find("player-mute").bounds().scale(scale);
        let popover = gpui_kit::Background::from(cx.theme().tokens.popover);
        window.painted_quads().iter().any(|quad| {
            quad.background == popover
                && quad.bounds.origin.y < mute.origin.y
                && (mute.origin.y - quad.bounds.origin.y).0 <= 160.0 * scale
                && (quad.bounds.center().x - mute.center().x).0.abs() <= 220.0 * scale
        })
    }

    let Boot { window, state, .. } = boot(cx);
    render(cx, window);

    // Helper: hover player-mute long enough for tooltip overlay to open.
    let hover_mute_until_shown = |cx: &mut TestAppContext, stage: &str| {
        cx.update_window(window, |_, window, cx| {
            window.hover("player-mute", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(750));
        cx.run_until_parked();
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            let popovers: Vec<_> = window
                .painted_quads()
                .iter()
                .filter(|quad| quad.background == gpui_kit::Background::from(cx.theme().tokens.popover))
                .map(|quad| quad.bounds)
                .collect();
            assert!(
                has_mute_tooltip(window, cx),
                "[{stage}] expected Mute tooltip popup after hovering player-mute; mute={:?} popovers={popovers:?}",
                window.find("player-mute").bounds(),
            );
        })
        .unwrap();
    };

    // 1. Clicking / keyboard-toggling mute must dismiss the mute tooltip immediately.
    cx.update_window(window, |_, window, cx| {
        for _ in 0..40 {
            if window.find("player-mute").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find("player-mute").focused(), Some(true));
    })
    .unwrap();
    hover_mute_until_shown(cx, "step1");
    cx.update_window(window, |_, window, cx| {
        window.press("space", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(
            state.read(cx).player_snapshot().muted,
            "keyboard press on focused mute must toggle mute"
        );
        assert!(
            !has_mute_tooltip(window, cx),
            "mute tooltip must dismiss cleanly after mute toggle instead of sticking open"
        );
    })
    .unwrap();

    // Moving away resets hover suppression so a subsequent hover shows Unmute cleanly.
    cx.update_window(window, |_, window, cx| {
        window.hover("top-titlebar", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();

    // 2. Adjusting the adjacent volume slider must immediately dismiss any visible mute tooltip.
    hover_mute_until_shown(cx, "step2");
    cx.update_window(window, |_, window, cx| {
        let vol = window.find("player-volume").bounds();
        let from = gpui_kit::point(vol.left() + vol.size.width * 0.7, vol.center().y);
        let to = gpui_kit::point(vol.left() + vol.size.width * 0.3, vol.center().y);
        window.drag(from, to, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(
            !has_mute_tooltip(window, cx),
            "interacting with volume slider must dismiss mute tooltip immediately"
        );
    })
    .unwrap();

    cx.update_window(window, |_, window, cx| {
        window.hover("top-titlebar", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();

    // 3. Blurring an active main window must dismiss any visible mute tooltip.
    cx.update_window(window, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    hover_mute_until_shown(cx, "step3");
    gpui_kit::VisualTestContext::from_window(window, cx).deactivate_window();
    cx.run_until_parked();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(
            !has_mute_tooltip(window, cx),
            "window deactivation must dismiss any visible mute tooltip"
        );
    })
    .unwrap();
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
    cx.update_window(window, |_, window, cx| {
        window.click("track-table-view", cx);
        window.press("cmd-a", cx);
        window.render_frame(cx);
        assert_eq!(state.read(cx).selected_track_ids().len(), 620);
        assert_eq!(
            window.find("footer-selection-count").label(),
            Some("620 selected")
        );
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
fn track_table_uses_single_pass_tags_free_query_while_properties_still_loads_full_tags(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot_with(
        cx,
        BootOptions {
            start_bridges: true,
            size: size(px(1280.), px(780.)),
        },
    );
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let tracks = (1..=650)
                .map(|index| {
                    let mut track = sample_track(index, &format!("Table Wire {index:03}"));
                    track.comment = Some(format!("liner-note-{index}"));
                    track
                        .tags
                        .insert("COMPOSER".into(), vec![format!("Composer {index}")]);
                    track
                        .tags
                        .insert("CUSTOM_TAG".into(), vec![format!("custom-{index}")]);
                    track
                })
                .collect::<Vec<_>>();
            let report = state.app().repo().upsert_tracks(&tracks).expect("upsert");
            let ids = tracks
                .iter()
                .filter_map(|track| report.track_ids_by_key.get(&track.track_key).copied())
                .collect::<Vec<_>>();
            let worklist = state.active_worklist_id().expect("worklist");
            state
                .app()
                .repo()
                .add_tracks_to_worklist(worklist, &ids)
                .expect("add tracks");
            state.app().reset_telemetry();
            state.enable_async_track_reloads_for_test();
            state.reload_tracks(cx);
            ids
        })
    });
    wait_until(cx, |cx| cx.update(|cx| !state.read(cx).tracks_loading()));
    render(cx, window);

    cx.update(|cx| {
        let snapshot = state.read(cx);
        assert_eq!(snapshot.tracks_page().total, 650);
        assert_eq!(snapshot.tracks_page().rows.len(), 650);
        let telem = snapshot.app().telemetry_snapshot();
        assert_eq!(
            telem
                .operation("db.query_tracks")
                .map(|op| op.call_count)
                .unwrap_or(0),
            1,
            "TrackTableView reload must load >500 tracks via single-pass query_tracks_table"
        );
        assert!(
            telem.operation("db.get_tracks").is_none(),
            "TrackTableView reload must skip tags_json / get_tracks loads"
        );
    });

    // Opening TrackProperties on a track past row 500 still loads full tags & comment via get_tracks.
    let target_id = ids[610];
    let tab_id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_properties_tab(state, vec![target_id], cx);
            state
                .active_tab(DockZoneId::Bottom)
                .map(|tab| tab.id.clone())
                .expect("track properties tab id")
        })
    });
    wait_until(cx, |cx| {
        render(cx, window);
        cx.update_window(window, |_, window, _| {
            window
                .try_find(gpui_kit::SharedString::from(format!(
                    "track-field-{tab_id}-COMPOSER"
                )))
                .is_some_and(|el| el.value() == Some("Composer 611"))
        })
        .unwrap()
    });
    cx.update_window(window, |_, window, cx| {
        assert_eq!(
            window
                .find(gpui_kit::SharedString::from(format!(
                    "track-field-{tab_id}-COMMENT"
                )))
                .value(),
            Some("liner-note-611")
        );
        let full = state
            .read(cx)
            .app()
            .get_tracks(&rv_core::TrackIdsParams {
                ids: vec![target_id],
            })
            .unwrap();
        assert_eq!(full[0].tags["CUSTOM_TAG"], ["custom-611"]);
    })
    .unwrap();
}

#[gpui_kit::test]
fn dock_resize_drag_60_steps_emits_zero_workbench_notifies_and_skips_root_renders(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{
        MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    let Boot {
        window,
        view,
        state,
    } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Left, true, cx);
            state.set_dock_width(DockZoneId::Left, 240.0, cx);
            seed_dock_tab(state, DockZoneId::Right, TRANSCODE_PLUGIN, cx);
            state.set_dock_width(DockZoneId::Right, 320.0, cx);
        });
    });
    cx.update_window(window, |_, window, cx| {
        window.activate_window();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    })
    .unwrap();

    let state_notifies = Arc::new(AtomicUsize::new(0));
    let layout_notifies = Arc::new(AtomicUsize::new(0));
    let _subs = cx.update(|cx| {
        let dock_layout = state.read(cx).dock_layout_slice().clone();
        let sc = state_notifies.clone();
        let lc = layout_notifies.clone();
        vec![
            cx.observe(&state, move |_, _| {
                sc.fetch_add(1, Ordering::SeqCst);
            }),
            cx.observe(&dock_layout, move |_, _| {
                lc.fetch_add(1, Ordering::SeqCst);
            }),
        ]
    });

    let (root_before, right_before, footer_before, handle_pos, start_width) = cx
        .update_window(window, |_, window, cx| {
            let root = view.read(cx).render_count_for_test;
            let right = view
                .read(cx)
                .dock_for_test(DockZoneId::Right)
                .read(cx)
                .render_count_for_test;
            let footer = view
                .read(cx)
                .footer_for_test()
                .read(cx)
                .render_count_for_test();
            let handle = window.find("left-dock-resize-handle").bounds().center();
            let width = window.find("dock-left-panel").bounds().size.width;
            (root, right, footer, handle, width)
        })
        .unwrap();

    state_notifies.store(0, Ordering::SeqCst);
    layout_notifies.store(0, Ordering::SeqCst);

    let (root_after_down, footer_after_down) = cx
        .update_window(window, |_, window, cx| {
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    position: handle_pos,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.draw(cx).clear(cx);
            (
                view.read(cx).render_count_for_test,
                view.read(cx)
                    .footer_for_test()
                    .read(cx)
                    .render_count_for_test(),
            )
        })
        .unwrap();
    assert!(root_after_down - root_before <= 1);
    let _ = footer_before;

    for step in 1..=60 {
        cx.update_window(window, |_, window, cx| {
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(handle_pos.x + px(step as f32), handle_pos.y),
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }),
                cx,
            );
            window.draw(cx).clear(cx);
        })
        .unwrap();
    }

    assert_eq!(
        state_notifies.load(Ordering::SeqCst),
        0,
        "60-step dock drag must emit 0 WorkbenchState notifies"
    );
    assert!(
        layout_notifies.load(Ordering::SeqCst) >= 60,
        "DockLayoutSlice must receive per-step drag updates"
    );

    let (
        root_after,
        right_after,
        footer_after,
        dragged_width,
        live_size,
        committed_size,
        saved_size,
    ) = cx
        .update_window(window, |_, window, cx| {
            let root = view.read(cx).render_count_for_test;
            let right = view
                .read(cx)
                .dock_for_test(DockZoneId::Right)
                .read(cx)
                .render_count_for_test;
            let footer = view
                .read(cx)
                .footer_for_test()
                .read(cx)
                .render_count_for_test();
            let dragged = window.find("dock-left-panel").bounds().size.width;
            let s = state.read(cx);
            let live = s.dock_layout_slice().read(cx).dock_size(DockZoneId::Left);
            let committed = s.workspace().docks.left.size;
            let saved = s.app().get_settings().unwrap().workspace.docks.left.size;
            (root, right, footer, dragged, live, committed, saved)
        })
        .unwrap();

    assert_eq!(
        root_after - root_after_down,
        0,
        "AppRootView::render must stay at 0 across 60 dock drag MouseMove steps"
    );
    assert_eq!(
        footer_after - footer_after_down,
        0,
        "UnifiedFooter::render must stay at 0 across 60 dock drag MouseMove steps"
    );
    let _ = right_after - right_before;
    assert_eq!(dragged_width, start_width + px(60.));
    assert_eq!(live_size, 300);
    assert_eq!(committed_size, 240);
    assert_eq!(saved_size, 240);

    // Drag release commits the final size once and persists to settings.
    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                position: point(handle_pos.x + px(60.), handle_pos.y),
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.draw(cx).clear(cx);
    })
    .unwrap();

    cx.update(|cx| {
        let s = state.read(cx);
        assert!(!s.dock_layout_slice().read(cx).docks_resizing());
        assert_eq!(s.workspace().docks.left.size, 300);
        assert_eq!(
            s.app().get_settings().unwrap().workspace.docks.left.size,
            300
        );
    });
}

#[gpui_kit::test]
fn narrow_window_shows_right_zone_as_drawer_for_any_plugin(cx: &mut TestAppContext) {
    use gpui_kit::EntityInputHandler;

    let zone = DockZoneId::Right;
    let Boot {
        window,
        view,
        state,
    } = boot_with(
        cx,
        BootOptions {
            start_bridges: false,
            size: size(px(900.), px(700.)),
        },
    );
    let (first_group, first_tab) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let default_tab = state.active_tab(zone).unwrap().id.clone();
            state.close_dock_tab(&default_tab, cx);
            let first = state.open_plugin_tab(
                TRANSCODE_PLUGIN,
                zone,
                None,
                serde_json::json!({"destDir": "に"}),
                cx,
            );
            let second = seed_dock_tab(state, zone, TRANSCODE_PLUGIN, cx);
            let first_group = state.workspace().docks.locate(&first).unwrap().group_id;
            state.move_tab(
                second,
                zone,
                Placement::Split {
                    group_id: first_group.clone(),
                    edge: rv_core::DropEdge::Right,
                    new_group_id: "drawer-end".into(),
                    new_split_id: "drawer-split".into(),
                },
                cx,
            );
            state.set_dock_width(zone, 600., cx);
            (format!("dock-group-{first_group}"), first)
        })
    });

    for (locale, delta) in [(Locale::EnUs, px(24.)), (Locale::Ar, px(-24.))] {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_locale(locale, cx);
                state.set_dock_open(zone, true, cx);
            })
        });
        let pane = cx
            .update_window(window, |_, window, cx| {
                window.activate_window();
                window.render_frame(cx);
                assert!(
                    window.try_find("right-drawer").is_some(),
                    "transcode should open the right drawer"
                );
                let drawer = window.within("right-drawer");
                let first = drawer.find(first_group.clone());
                let end = drawer.find("dock-group-drawer-end");
                assert!(first.visible() && end.visible());
                assert_eq!(first.bounds().top(), end.bounds().top());
                assert_eq!(
                    first.bounds().left() < end.bounds().left(),
                    locale == Locale::EnUs
                );
                let handle = drawer.find("dock-split-drawer-split-0").bounds().center();
                assert!(
                    window
                        .within("dock-group-drawer-end")
                        .find("right-drawer-close")
                        .visible()
                );
                window.drag(handle, gpui_kit::point(handle.x + delta, handle.y), cx);
                assert!(
                    window.find(first_group.clone()).bounds().size.width
                        > first.bounds().size.width
                );

                let pane = view
                    .read(cx)
                    .mounted_view_for_test(&first_tab)
                    .expect("mounted transcode tab");
                let field_id = format!("transcode-output-dir-{first_tab}");
                let field = window.find(field_id.clone());
                if !field.visible() {
                    let pane_id = format!("transcode-pane-{first_tab}");
                    let y = window.find(pane_id.clone()).bounds().center().y
                        - field.bounds().center().y;
                    window.scroll(
                        pane_id,
                        gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), y)),
                        cx,
                    );
                }
                window.click(field_id, cx);
                let input = view
                    .read(cx)
                    .focused_input(window, cx)
                    .expect("focused destination input");
                input.update(cx, |input, cx| {
                    input.replace_and_mark_text_in_range(Some(0..1), "に", Some(0..1), window, cx);
                });
                window.render_frame(cx);
                assert_eq!(
                    input.update(cx, |input, cx| input.marked_text_range(window, cx)),
                    Some(0..1)
                );
                window.press("escape", cx);
                assert!(
                    window.try_find("right-drawer").is_some(),
                    "Escape should unmark the input first"
                );
                assert!(
                    input
                        .update(cx, |input, cx| input.marked_text_range(window, cx))
                        .is_none()
                );

                window.press("escape", cx);
                assert!(!state.read(cx).workspace().docks.right.open);
                assert!(window.try_find("right-drawer").is_none());
                pane
            })
            .unwrap();
        cx.update(|cx| {
            assert!(view.read(cx).mounted_view_for_test(&first_tab).is_none());
        });
        drop(pane);
    }
}

#[gpui_kit::test]
fn narrow_right_drawer_drag_60_steps_keeps_root_and_stage_renders_at_zero(cx: &mut TestAppContext) {
    use gpui_kit::{
        MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    let Boot {
        window,
        view,
        state,
    } = boot_with(
        cx,
        BootOptions {
            start_bridges: false,
            size: size(px(860.), px(700.)),
        },
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            state.set_dock_width(DockZoneId::Right, 340.0, cx);
        });
    });
    cx.update_window(window, |_, window, cx| {
        window.activate_window();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    })
    .unwrap();

    let state_notifies = Arc::new(AtomicUsize::new(0));
    let _sub = cx.update(|cx| {
        let sc = state_notifies.clone();
        cx.observe(&state, move |_, _| {
            sc.fetch_add(1, Ordering::SeqCst);
        })
    });

    let (root_before, stage_before, handle_pos, start_width) = cx
        .update_window(window, |_, window, cx| {
            assert!(window.try_find("right-drawer").is_some());
            let root = view.read(cx).render_count_for_test;
            let stage = view.read(cx).stage_render_count_for_test(cx);
            let handle = window.find("right-dock-resize-handle").bounds().center();
            let width = window.find("dock-right-panel").bounds().size.width;
            (root, stage, handle, width)
        })
        .unwrap();

    state_notifies.store(0, Ordering::SeqCst);
    let (root_after_down, stage_after_down, footer_after_down, table_after_down) = cx
        .update_window(window, |_, window, cx| {
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    position: handle_pos,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.draw(cx).clear(cx);
            (
                view.read(cx).render_count_for_test,
                view.read(cx).stage_render_count_for_test(cx),
                view.read(cx)
                    .footer_for_test()
                    .read(cx)
                    .render_count_for_test(),
                view.read(cx)
                    .table_for_test(cx)
                    .read(cx)
                    .render_count_for_test,
            )
        })
        .unwrap();
    assert!(root_after_down - root_before <= 1);
    assert!(stage_after_down - stage_before <= 1);

    for step in 1..=60 {
        cx.update_window(window, |_, window, cx| {
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(handle_pos.x - px(step as f32), handle_pos.y),
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }),
                cx,
            );
            window.draw(cx).clear(cx);
        })
        .unwrap();
    }

    assert_eq!(state_notifies.load(Ordering::SeqCst), 0);
    let (root_after, stage_after, footer_after, table_after, dragged_width) = cx
        .update_window(window, |_, window, cx| {
            (
                view.read(cx).render_count_for_test,
                view.read(cx).stage_render_count_for_test(cx),
                view.read(cx)
                    .footer_for_test()
                    .read(cx)
                    .render_count_for_test(),
                view.read(cx)
                    .table_for_test(cx)
                    .read(cx)
                    .render_count_for_test,
                window.find("dock-right-panel").bounds().size.width,
            )
        })
        .unwrap();
    assert_eq!(root_after - root_after_down, 0);
    assert_eq!(stage_after - stage_after_down, 0);
    assert_eq!(footer_after - footer_after_down, 0);
    assert_eq!(table_after - table_after_down, 0);
    assert_eq!(dragged_width, start_width + px(60.));

    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                position: point(handle_pos.x - px(60.), handle_pos.y),
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.draw(cx).clear(cx);
    })
    .unwrap();
    assert_eq!(
        cx.update(|cx| state.read(cx).workspace().docks.right.size),
        400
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
                        .is_some_and(|color| rgba_matches(color, 0x08090c, expected_native_alpha))
                }),
                "native viewer backdrop must match TS rgb(0x08090c) @ {expected_native_alpha}; got {full_viewport_quads:?}"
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
                        .is_some_and(|color| rgba_matches(color, 0x08090c, 0.78))
            }),
            "in-window fallback viewer must use non-vibrancy TS scrim rgb(0x08090c) @ 0.78"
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
            state.play_track(track_id, cx);
        });
    });
    wait_until(cx, |cx| {
        cx.update(|cx| state.read(cx).player_worker_idle_for_test())
    });

    let cover_id = format!("cover-{track_id}-44");
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let cover = window.find(cover_id.clone());
        assert_ne!(cover.disabled(), Some(true));
        let accent = rv_ui_kit::theme::MonoTheme::resolve(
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

        window.click(cover_id.clone(), cx);
        assert!(state.read(cx).image_viewer().open);
        assert_ne!(
            window.find(cover_id.clone()).focused(),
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

#[gpui_kit::test]
fn worklist_tabs_have_no_action_button_right_click_menu_and_unbounded_max_width(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    let long_name = "Ambient Electronic Late Night Master Collection";
    let (short_id, long_id) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let short = state
                .create_worklist_now(Some("A".into()), None, cx)
                .unwrap();
            let long = state
                .create_worklist_now(Some(long_name.into()), None, cx)
                .unwrap();
            (short.id, long.id)
        })
    });
    render(cx, window);

    cx.update_window(window, |_, window, cx| {
        assert!(
            window.try_find("worklist-actions-trigger").is_none(),
            "worklist tabs must not render inline action buttons"
        );
        let short_bounds = window.find(format!("worklist-tab-{short_id}")).bounds();
        assert!(
            short_bounds.size.width >= px(96.),
            "short worklist tab must keep 96px min width: {short_bounds:?}"
        );
        let long_bounds = window.find(format!("worklist-tab-{long_id}")).bounds();
        assert!(
            long_bounds.size.width > px(176.),
            "long worklist tab must expand dynamically without a 176px max_w cap: {long_bounds:?}"
        );
        let name_snap = window.find(format!("worklist-name-{long_id}"));
        assert_eq!(name_snap.label(), Some(long_name));
        assert!(name_snap.visible());
        assert!(
            name_snap.bounds().size.width > px(176.),
            "long worklist label must expand without clamping: {:?}",
            name_snap.bounds()
        );

        let bar = window.find("project-tabs-bar").bounds();
        for text in gpui_kit::base::test_support::texts(window)
            .iter()
            .filter(|text| {
                let bounds = text.bounds();
                text.visible()
                    && bounds.top() >= bar.top()
                    && bounds.bottom() <= bar.bottom()
                    && bounds.left() >= bar.left()
                    && bounds.right() <= bar.right()
            })
        {
            assert!(
                state
                    .read(cx)
                    .worklists()
                    .iter()
                    .any(|list| list.name == text.text()),
                "only worklist labels belong on the bar, found {}",
                text.text()
            );
        }
        window.right_click(format!("worklist-tab-{long_id}"), cx);
        assert!(window.find("popup-menu").visible());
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
                    base_url: Some("http://127.0.0.1:9/v1".into()),
                    default_model: "gpt-4o-mini".into(),
                    visible_models: None,
                    options: None,
                    enabled: Some(true),
                    is_default: Some(true),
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
            seed_dock_tab(state, DockZoneId::Right, CHAT_PLUGIN, cx);
            seed_dock_tab(state, DockZoneId::Bottom, TRANSCODE_PLUGIN, cx);
            id
        })
    });
    render(cx, window);
    wait_for_element(cx, window, "chat-composer-input".into());
    (window, view, state, track)
}

#[gpui_kit::test]
fn slash_skills_settings_dismisses_popover_and_first_escape_closes(cx: &mut TestAppContext) {
    let (handle, _, _, _) = boot_overlay_chat(cx);
    cx.update_window(handle, |_, window, cx| {
        window.click("chat-composer-input", cx);
        window.input("/", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("chat-skill-popover").visible());
        window.click("chat-open-skills-settings", cx);
        assert!(window.find("settings-dialog").visible());
        assert!(window.try_find("chat-skill-popover").is_none());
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
    let [right_add, right_overflow, bottom_popout] = cx.read(|cx| {
        let snapshot = state.read(cx);
        [
            (DockZoneId::Right, "add"),
            (DockZoneId::Right, "overflow"),
            (DockZoneId::Bottom, "popout"),
        ]
        .map(|(zone, suffix)| dock_control_id(snapshot, zone, suffix))
    });
    for (trigger, overlay) in [
        ("chat-composer-input", "chat-skill-popover"),
        ("chat-plus-trigger", "chat-plus-menu"),
        ("chat-header-history", "chat-history-menu"),
        ("chat-model-effort-trigger", "chat-model-effort-popover"),
        (row.as_str(), "track-context-menu"),
        (right_add.as_str(), "popup-menu"),
        (right_overflow.as_str(), "popup-menu"),
        (bottom_popout.as_str(), "popup-menu"),
    ] {
        cx.update_window(handle, |_, window, cx| {
            if overlay == "track-context-menu" {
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
                state.open_settings(crate::state::SettingsTab::General, cx)
            });
            window.render_frame(cx);
            assert!(window.find("settings-dialog").visible());
            if overlay != "popup-menu" {
                assert!(
                    window.try_find(overlay).is_none(),
                    "{trigger}: {overlay} leaked over Settings"
                );
            }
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
                window.find("settings-tab-general").focused(),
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
    for outside in ["track-table-region", "top-titlebar"] {
        cx.update_window(handle, |_, window, cx| {
            window.click("chat-composer-input", cx);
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
            window.click("chat-composer-input", cx);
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
            state.open_settings(crate::state::SettingsTab::General, cx)
        });
        window.render_frame(cx);
        window.click("settings-locale-trigger", cx);
        assert!(window.find("settings-dialog").visible());
        assert!(
            window
                .elements()
                .iter()
                .any(|el| el.visible() && format!("{:?}", el.path()).contains("select-popup"))
        );
        window.press("escape", cx);
        assert!(
            !window
                .elements()
                .iter()
                .any(|el| el.visible() && format!("{:?}", el.path()).contains("select-popup"))
        );
        assert!(window.find("settings-dialog").visible());
        window.press("escape", cx);
        assert!(window.try_find("settings-dialog").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn worklist_strip_wheel_and_pan_keep_tab_reorder_and_background_menu(cx: &mut TestAppContext) {
    use gpui_kit::{
        MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta,
        point,
    };
    let Boot { window, state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Right, false, cx);
            (0..12)
                .map(|i| {
                    state
                        .create_worklist_now(Some(format!("Worklist {i:02}")), None, cx)
                        .unwrap()
                        .id
                })
                .collect::<Vec<_>>()
        })
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let first = format!("worklist-tab-{}", ids[0]);
        let before = window.find(first.clone()).bounds();
        window.scroll(
            "worklist-tabs",
            ScrollDelta::Pixels(point(px(0.), px(-80.))),
            cx,
        );
        let scrolled = window.find(first.clone()).bounds();
        assert!(scrolled.left() < before.left());
        let strip = window.find("worklist-tabs").bounds();
        let from = strip.center();
        let to = from - point(px(30.), px(0.));
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position: from,
                button: MouseButton::Middle,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: to,
                pressed_button: Some(MouseButton::Middle),
                ..Default::default()
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                position: to,
                button: MouseButton::Middle,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert!(window.find(first.clone()).bounds().left() < scrolled.left());
        assert!(!cx.has_active_drag());
        window.scroll(
            "worklist-tabs",
            ScrollDelta::Pixels(point(px(0.), px(10_000.))),
            cx,
        );
        window.drag_to(first, format!("worklist-tab-{}", ids[1]), cx);
        let order = state
            .read(cx)
            .worklists()
            .iter()
            .map(|list| list.id)
            .collect::<Vec<_>>();
        assert!(
            order.iter().position(|id| *id == ids[0]).unwrap()
                > order.iter().position(|id| *id == ids[1]).unwrap()
        );
        // A tall gap above the chips still belongs to the strip background.
        window.click_with_options(
            "worklist-tabs",
            gpui_kit::test::ClickOptions::new()
                .with_button(MouseButton::Right)
                .with_offset(point(px(8.), px(1.))),
            cx,
        );
        assert!(window.find("worklist-actions").visible());
    })
    .unwrap();
}
