//! Settings dialog tests. They use an in-memory app service and `AesGcmCipher`.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::Styled;
use gpui_kit::base::{LayoutDirection, LogicalStyledExt as _};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::test::{ElementSnapshot, TestAppContextExt, TestQueryExt, TestWindowExt};
use gpui_kit::{
    AppContext, ElementId, Entity, Focusable, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, PlatformInput, Render, Role, ScrollDelta, TestAppContext, div,
    point, px, size,
};
use rv_app::{AppService, AppServiceConfig, DesktopShellHooks, HeadlessDesktopShellHooks};
use rv_core::{
    ColorThemeId, FrontendLogLevel, Locale, MeterPaletteChoice, PlaybackMode, SUPPORTED_LOCALES,
    SettingsKey, SettingsPatch, ThemePreference, UiFontSize,
};
use rv_i18n::t;

use super::SettingsDialogView;
use super::chrome::Probe;
use super::search_index::filter_settings_search_entries;
use crate::state::{SettingsTab, WorkbenchState};
use crate::test_support::{UI_WAIT, boot_state};
use rv_ui_kit::components::ToastTone;
use rv_ui_kit::theme;

struct Boot {
    window: gpui_kit::AnyWindowHandle,
    state: Entity<WorkbenchState>,
    hooks: Arc<HeadlessDesktopShellHooks>,
    dialog: Entity<SettingsDialogView>,
}

struct SettingsHost {
    dialog: Entity<SettingsDialogView>,
}

impl Render for SettingsHost {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        div()
            .size_full()
            .child(gpui_kit::base::Button::new("behind-settings").child("Workbench"))
            .child(self.dialog.clone())
    }
}

fn wait_for_player_idle(cx: &mut TestAppContext, state: &Entity<WorkbenchState>) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if cx.update(|cx| state.read(cx).player_worker_idle_for_test()) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "player worker did not flush playback settings"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn boot(cx: &mut TestAppContext) -> Boot {
    boot_with_config(cx, |_| {})
}

fn boot_with_config(
    cx: &mut TestAppContext,
    configure: impl FnOnce(&mut AppServiceConfig),
) -> Boot {
    let hooks = Arc::new(HeadlessDesktopShellHooks::default());
    let state = boot_state(cx, false, |config| {
        config.shell_hooks = Some(Arc::clone(&hooks) as Arc<dyn DesktopShellHooks>);
        configure(config);
    });
    cx.update(|cx| {
        cx.set_reduce_motion(true);
        state.update(cx, |state, _| state.note_viewport(1280., 820.));
    });
    let state_for_window = state.clone();
    let (window, host) = rv_ui_kit::test_support::open_test_window(
        cx,
        Some(size(px(1280.), px(820.))),
        move |window, cx| {
            let dialog = cx.new(|cx| SettingsDialogView::new(state_for_window, window, cx));
            cx.new(|_| SettingsHost { dialog })
        },
    );
    let dialog = cx.read(|cx| host.read(cx).dialog.clone());
    Boot {
        window,
        state,
        hooks,
        dialog,
    }
}

fn press(cx: &mut TestAppContext, boot: &Boot, key: &str) {
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.press(key, cx);
    })
    .unwrap();
    render(cx, boot.window);
}

fn render(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("render");
}

fn open_tab(cx: &mut TestAppContext, boot: &Boot, tab: SettingsTab) {
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.open_settings(tab, cx));
    });
    render(cx, boot.window);
}

fn reveal_settings_target(cx: &mut TestAppContext, boot: &Boot, id: &str) {
    let target = gpui_kit::SharedString::from(id.to_owned());
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.scroll(
            "settings-content-scroll",
            ScrollDelta::Pixels(point(px(0.), px(8_000.))),
            cx,
        );
        window.render_frame(cx);
        for _ in 0..40 {
            if window
                .try_find(target.clone())
                .is_some_and(|element| element.visible())
            {
                return;
            }
            window.scroll(
                "settings-content-scroll",
                ScrollDelta::Pixels(point(px(0.), px(-90.))),
                cx,
            );
            window.render_frame(cx);
        }
    })
    .unwrap();
}

fn click(cx: &mut TestAppContext, boot: &Boot, id: &str) {
    let window = boot.window;
    let id = gpui_kit::SharedString::from(id.to_owned());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    })
    .expect("click");
    render(cx, window);
}

fn scroll_to_bottom(cx: &mut TestAppContext, boot: &Boot, id: &str) {
    cx.update_window(boot.window, |_, window, cx| {
        window.scroll(
            id.to_owned(),
            ScrollDelta::Pixels(point(px(0.), px(-10_000.))),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();
}

fn label_of(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle, id: &str) -> String {
    let id = gpui_kit::SharedString::from(id.to_owned());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.find(id).label().unwrap_or_default().to_string()
    })
    .expect("label")
}

fn painted_text(window: &gpui_kit::Window, id: &str) -> Vec<String> {
    let id = ElementId::from(id.to_owned());
    gpui_kit::base::test_support::texts(window)
        .into_iter()
        .filter(|text| text.visible() && text.path().contains(&id))
        .map(|text| text.text().to_owned())
        .collect()
}

async fn wait_for_element(cx: &mut TestAppContext, boot: &Boot, id: &'static str) {
    cx.wait_for(boot.window, UI_WAIT, |window, _| {
        window.try_find(id).is_some()
    })
    .await;
}

fn painted_quads(window: &gpui_kit::Window) -> Vec<gpui_kit::Quad> {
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

fn assert_secondary_border(window: &gpui_kit::Window, id: &str, theme: theme::MonoTheme) {
    let bounds = window
        .find(id.to_owned())
        .bounds()
        .scale(window.scale_factor());
    let quads = painted_quads(window);
    let expected = gpui_kit::Rgba::from(theme.surface_button);
    assert!(
        quads.iter().any(|quad| {
            quad.bounds == bounds
                && quad.background.as_solid().is_some_and(|color| {
                    // Custom variants round-trip through Oklab before painting.
                    let actual = gpui_kit::Rgba::from(color);
                    [
                        (actual.r, expected.r),
                        (actual.g, expected.g),
                        (actual.b, expected.b),
                        (actual.a, expected.a),
                    ]
                    .into_iter()
                    .all(|(actual, expected)| (actual - expected).abs() < 0.0001)
                })
        }),
        "{id} must paint the Secondary fill"
    );
    assert!(
        quads.iter().any(|quad| {
            quad.bounds == bounds
                && quad.border_color == theme.border_strong
                && quad.border_widths == gpui_kit::Edges::all(px(1.).scale(window.scale_factor()))
        }),
        "{id} must paint the Secondary border in both themes"
    );
}

#[gpui_kit::test]
fn batch_b_playback_cache_buttons_share_secondary_borders(cx: &mut TestAppContext) {
    use crate::ui_tree_audit::assert_visible_not_clipped;
    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::Playback);
    cx.update_window(boot.window, |_, window, cx| {
        let ids = ["settings-clear-cache", "settings-clear-cover-cache"];
        assert_visible_not_clipped(window, &ids);
        let theme = boot.state.read(cx).mono_theme();
        for id in ids {
            assert_secondary_border(window, id, theme);
        }
        assert_eq!(
            window.find(ids[0]).bounds().size.height,
            window.find(ids[1]).bounds().size.height
        );
    })
    .unwrap();
}

#[gpui_kit::test]
async fn data_folder_search_reveals_the_offscreen_paths_section(cx: &mut TestAppContext) {
    let boot = boot(cx);
    resize_settings(cx, &boot, 1280., 380.);
    open_tab(cx, &boot, SettingsTab::About);
    wait_for_element(cx, &boot, "about-app-version").await;
    cx.update_window(boot.window, |_, window, cx| {
        window.scroll(
            "settings-content-scroll",
            gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-2000.))),
            cx,
        );
        assert!(!window.find("about-data-dir").visible());
    })
    .unwrap();
    type_into(cx, boot.window, "settings-search-input", "data folder");
    click(cx, &boot, "settings-search-result-data-folder");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.find("data-folder").visible());
        assert!(window.find("about-data-dir").visible());
    })
    .unwrap();
    with_settings(cx, &boot, |view, _, _| {
        assert_eq!(view.highlighted_item.as_deref(), Some("data-folder"))
    });
}

fn resize_settings(cx: &mut TestAppContext, boot: &Boot, width: f32, height: f32) {
    cx.update_window(boot.window, |_, window, cx| {
        window.resize(size(px(width), px(height)));
        window.bounds_changed(cx);
        boot.state.update(cx, |state, _| {
            state.note_viewport(f64::from(width), f64::from(height))
        });
        window.render_frame(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn general_tab_theme_locale_rtl_columns_and_roots(cx: &mut TestAppContext) {
    let boot = boot(cx);
    cx.update(|cx| {
        boot.state
            .read(cx)
            .app()
            .repo()
            .upsert_library_root("/tmp/rv-settings-root")
            .expect("root");
        boot.state.update(cx, |state, cx| state.reload_library(cx));
    });
    open_tab(cx, &boot, SettingsTab::Appearance);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        let tabs = window
            .within("settings-theme-options")
            .find_all_by_role(Role::Tab);
        let labels: Vec<Option<&str>> = tabs.iter().map(|tab| tab.label()).collect();
        assert_eq!(labels, vec![Some("System"), Some("Light"), Some("Dark")]);
    })
    .unwrap();
    for id in [
        "settings-theme-system",
        "settings-theme-light",
        "settings-theme-dark",
    ] {
        assert_ne!(label_of(cx, boot.window, id), "Appearance", "{id}");
    }
    click(cx, &boot, "settings-theme-light");
    click(cx, &boot, "settings-theme-dark");
    click(cx, &boot, "settings-theme-system");
    cx.update(|cx| {
        assert_eq!(
            boot.state.read(cx).settings().theme,
            ThemePreference::System
        );
    });
    open_tab(cx, &boot, SettingsTab::General);
    for locale in SUPPORTED_LOCALES {
        click(cx, &boot, "settings-locale-trigger");
        assert_eq!(
            label_of(
                cx,
                boot.window,
                &format!("settings-locale-{}", locale.code())
            ),
            locale.display_name()
        );
        click(cx, &boot, &format!("settings-locale-{}", locale.code()));
        assert_eq!(
            label_of(cx, boot.window, "settings-locale-trigger"),
            t(locale, "settings.general.language")
        );
        cx.update(|cx| assert_eq!(boot.state.read(cx).locale(), locale));
        cx.update_window(boot.window, |_, window, _| {
            assert!(window.try_find("settings-locale-en-US").is_none());
            assert_eq!(window.find("settings-locale-trigger").focused(), Some(true));
        })
        .unwrap();
        if locale == Locale::Ar {
            cx.update_window(boot.window, |_, window, cx| {
                window.render_frame(cx);
                let notice = window.find("settings-rtl-notice");
                let notice = notice.label().unwrap_or_default();
                assert_eq!(notice, "التخطيط من اليمين إلى اليسار (RTL) مفعّل");
                assert!(!notice.contains("LayoutDirection"));
                assert_eq!(LayoutDirection::global(cx), LayoutDirection::Rtl);
            })
            .unwrap();
        }
    }
    click(cx, &boot, "settings-locale-trigger");
    click(cx, &boot, "settings-locale-en-US");
    click(cx, &boot, "settings-restore-workspace");
    cx.update(|cx| {
        assert!(!boot.state.read(cx).settings().startup.restore_workspace);
    });
    click(cx, &boot, "settings-column-genre");
    cx.update(|cx| {
        assert!(
            boot.state
                .read(cx)
                .visible_columns()
                .contains(&rv_core::ColumnId::Genre)
        );
    });
    cx.update(|cx| assert!(boot.state.read(cx).auto_size_columns()));
    click(cx, &boot, "settings-auto-size-columns");
    cx.update(|cx| assert!(!boot.state.read(cx).auto_size_columns()));
    click(cx, &boot, "settings-auto-size-columns");
    cx.update(|cx| assert!(boot.state.read(cx).auto_size_columns()));
    click(cx, &boot, "settings-reset-columns");
    cx.update(|cx| {
        assert!(boot.state.read(cx).auto_size_columns());
        assert!(
            !boot
                .state
                .read(cx)
                .visible_columns()
                .contains(&rv_core::ColumnId::Genre)
        );
        assert_eq!(boot.state.read(cx).library_roots().len(), 1);
    });
    let remove = label_of(cx, boot.window, "settings-remove-root-0");
    assert_eq!(remove, "Remove /tmp/rv-settings-root");
    assert!(!remove.contains("library.rootRemove"));
    scroll_to_bottom(cx, &boot, "settings-content-scroll");
    click(cx, &boot, "settings-remove-root-0");
    cx.update(|cx| assert_eq!(boot.state.read(cx).library_roots().len(), 1));
    scroll_to_bottom(cx, &boot, "settings-content-scroll");
    click(cx, &boot, "settings-remove-root-cancel-0");
    cx.update(|cx| assert_eq!(boot.state.read(cx).library_roots().len(), 1));
    scroll_to_bottom(cx, &boot, "settings-content-scroll");
    click(cx, &boot, "settings-remove-root-0");
    assert_eq!(
        label_of(cx, boot.window, "settings-remove-root-confirm-0"),
        format!("{} /tmp/rv-settings-root", t(Locale::EnUs, "shell.confirm"))
    );
    scroll_to_bottom(cx, &boot, "settings-content-scroll");
    click(cx, &boot, "settings-remove-root-confirm-0");
    // The root is removed off the GPUI thread; its change reloads the roots.
    cx.run_until_parked();
    cx.update(|cx| assert!(boot.state.read(cx).library_roots().is_empty()));
}

#[gpui_kit::test]
async fn playback_tab_mode_volume_cache_and_clear(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::Playback);
    click(cx, &boot, "settings-playback-mode-shuffle");
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| state.set_volume(0.4, cx));
    });
    render(cx, boot.window);
    assert_eq!(label_of(cx, boot.window, "settings-volume-value"), "40%");
    cx.update_window(boot.window, |_, window, _| {
        let mode_tabs = window
            .within("settings-playback-mode-options")
            .find_all_by_role(Role::Tab);
        assert_eq!(mode_tabs[4].selected(), Some(true));
        assert_eq!(
            window.find("settings-transcode-fallback").checked(),
            Some(true)
        );
    })
    .unwrap();
    let position = cx
        .update_window(boot.window, |_, window, cx| {
            let track = window.find("slider-bar-container").bounds();
            let position = point(track.origin.x + track.size.width * 0.65, track.center().y);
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
            position
        })
        .unwrap();
    assert_eq!(label_of(cx, boot.window, "settings-volume-value"), "65%");
    assert_eq!(label_of(cx, boot.window, "settings-volume-value"), "65%");
    with_settings(cx, &boot, |view, _, cx| {
        assert_eq!(view.playback.volume_draft, Some(0.65));
        assert_eq!(view.state.read(cx).settings().playback.volume, 0.4);
    });
    cx.update_window(boot.window, |_, window, cx| {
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
    with_settings(cx, &boot, |view, _, cx| {
        assert!(view.playback.volume_draft.is_none());
        assert_eq!(view.state.read(cx).settings().playback.volume, 0.65);
    });
    click(cx, &boot, "settings-transcode-fallback");
    cx.update(|cx| assert!(!boot.state.read(cx).settings().playback.transcode_fallback));
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(
            window.find("settings-transcode-fallback").checked(),
            Some(false)
        )
    })
    .unwrap();
    wait_for_player_idle(cx, &boot.state);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let saved = boot.state.read(cx).app().get_settings().unwrap().playback;
        saved.mode == PlaybackMode::Shuffle
            && (saved.volume - 0.65).abs() < 0.01
            && !saved.transcode_fallback
    })
    .await;
    cx.update(|cx| {
        let saved = boot.state.read(cx).app().get_settings().unwrap().playback;
        assert_eq!(saved.mode, PlaybackMode::Shuffle);
        assert_eq!(saved.volume, 0.65);
        assert!(!saved.transcode_fallback);
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find_all("cache").len(), 1);
        assert!(window.try_find("settings-cache-section").is_some());
    })
    .unwrap();
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let playback = &boot.dialog.read(cx).playback;
        matches!(playback.cache, Probe::Ready(_)) && matches!(playback.cover, Probe::Ready(_))
    })
    .await;
    let cache = label_of(cx, boot.window, "settings-cache-status");
    assert!(cache.contains("Size:"), "{cache}");
    assert!(cache.contains("Files:"), "{cache}");
    assert!(
        !cache.contains("{size}") && !cache.contains("{count}"),
        "{cache}"
    );
    click(cx, &boot, "settings-cache-limit-1gb");
    cx.update(|cx| {
        assert_eq!(
            boot.state.read(cx).settings().playback.cache_limit_bytes,
            Some(1024 * 1024 * 1024)
        );
    });
    click(cx, &boot, "settings-cache-limit-unlimited");
    cx.update(|cx| {
        assert!(
            boot.state
                .read(cx)
                .settings()
                .playback
                .cache_limit_bytes
                .is_none()
        )
    });
    assert!(
        cx.update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find("settings-cache-status").is_some()
                && window.try_find("settings-cover-cache-status").is_some()
        })
        .unwrap()
    );
    click(cx, &boot, "settings-clear-cache");
    click(cx, &boot, "settings-clear-cover-cache");
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let playback = &boot.dialog.read(cx).playback;
        !playback.clearing_cache && !playback.clearing_cover
    })
    .await;
    cx.update(|cx| {
        let state = boot.state.read(cx);
        for expected in [
            state.t("settings.playback.cleared"),
            "Cover cache cleared.".to_owned(),
        ] {
            assert!(
                state
                    .toasts()
                    .iter()
                    .any(|toast| toast.tone == ToastTone::Ok && toast.message == expected)
            );
        }
    });
}

#[gpui_kit::test]
async fn unlimited_cache_fills_the_usage_bar_and_zero_remains_a_custom_limit(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::Playback);
    click(cx, &boot, "settings-cache-limit-unlimited");
    wait_for_player_idle(cx, &boot.state);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let playback = &boot.dialog.read(cx).playback;
        playback.seen_limit == Some(None)
            && matches!(&playback.cache, Probe::Ready(cache) if cache.limit_bytes == 0)
    })
    .await;
    // `Progress` transitions over `Theme::motion().duration_normal` (180 ms) on the test clock.
    cx.executor().advance_clock(Duration::from_millis(250));
    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, cx| {
        let saved = boot.state.read(cx).app().get_settings().unwrap().playback;
        assert_eq!(saved.cache_limit_bytes, None);
        let theme = boot.state.read(cx).mono_theme();
        let bar = window.find("settings-cache-usage");
        assert_eq!(bar.role(), Some(Role::ProgressIndicator));
        let bounds = bar.bounds();
        assert!(bounds.size.width > px(0.));
        let scale = window.scale_factor();
        let scaled = bounds.scale(scale);
        let fill_color = gpui_kit::Background::from(theme.accent);
        assert!(painted_quads(window).into_iter().any(|quad| {
            quad.background == fill_color
                && scaled.contains(&quad.bounds.origin)
                && quad.bounds.size.width == scaled.size.width
        }));
        assert!(
            window
                .find("settings-cache-status")
                .label()
                .unwrap()
                .contains(t(Locale::EnUs, "settings.playback.cacheNoLimit"))
        );
    })
    .unwrap();

    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let mut playback = state.settings().playback;
            playback.cache_limit_bytes = Some(0);
            state.patch_settings(
                SettingsPatch {
                    playback: Some(Some(playback)),
                    ..SettingsPatch::default()
                },
                cx,
            );
        })
    });
    wait_for_player_idle(cx, &boot.state);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let playback = &boot.dialog.read(cx).playback;
        playback.seen_limit == Some(Some(0))
            && matches!(&playback.cache, Probe::Ready(cache) if cache.limit_bytes == 0)
    })
    .await;
    cx.executor().advance_clock(Duration::from_millis(250));
    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, cx| {
        let custom = window.find("settings-cache-limit-custom");
        assert!(custom.visible());
        assert!(custom.label().is_some_and(|label| label.contains("0 B")));
        let theme = boot.state.read(cx).mono_theme();
        let bar = window.find("settings-cache-usage");
        assert_eq!(bar.role(), Some(Role::ProgressIndicator));
        let scale = window.scale_factor();
        let scaled = bar.bounds().scale(scale);
        let fill_color = gpui_kit::Background::from(theme.accent);
        assert!(painted_quads(window).into_iter().any(|quad| {
            quad.background == fill_color
                && scaled.contains(&quad.bounds.origin)
                && quad.bounds.size.width == scaled.size.width
        }));
    })
    .unwrap();
}

#[gpui_kit::test]
async fn about_tab_versions_reveal_logs_and_redacted_export(cx: &mut TestAppContext) {
    let boot = boot_with_config(cx, |config| {
        config.diagnostics_dir = Some(config.data_dir.join("diagnostics with spaces"));
    });
    cx.update(|cx| {
        boot.state
            .read(cx)
            .app()
            .log_frontend(&rv_core::FrontendLogEntry {
                level: FrontendLogLevel::Info,
                source: "settings-test".into(),
                message: "token sk-proj-secret1234567890".into(),
                detail: Some("Bearer top-secret-jwt".into()),
            })
            .expect("log");
        let dir = boot.state.read(cx).app().logs_dir();
        std::fs::write(dir.join("app-2099-01-01.jsonl"), "sk-proj-secret1234567890").unwrap();
        std::fs::write(dir.join("app-2099-01-02.jsonl"), "Bearer top-secret-jwt").unwrap();
    });
    cx.update(|cx| {
        boot.state
            .update(cx, |state, _| state.set_native_dialogs_enabled(true))
    });
    open_tab(cx, &boot, SettingsTab::About);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let about = &boot.dialog.read(cx).about;
        matches!(about.info, Probe::Ready(_)) && matches!(about.logs, Probe::Ready(_))
    })
    .await;
    let choose = label_of(cx, boot.window, "about-export-diagnostics-choose");
    assert_eq!(choose, t(Locale::EnUs, "library.transcode.chooseFolder"));
    assert_ne!(choose, label_of(cx, boot.window, "about-reveal-logs-dir"));
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("diagnostics-export-status").is_none());
    })
    .unwrap();
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find_all("log-level").len(), 1);
        assert!(window.try_find("settings-diagnostics-section").is_some());
        assert!(window.try_find("about-brand-header").is_some());
        assert_eq!(
            window.find("about-brand-mark").bounds().size,
            size(px(48.), px(48.))
        );
        assert!(window.try_find("versions").is_some());
        assert!(window.try_find("diagnostics").is_some());
    })
    .unwrap();
    let app_version = cx.update(|cx| boot.state.read(cx).app().app_info().app_version);
    cx.update_window(boot.window, |_, window, _| {
        let version = |id: &str| window.find(id.to_owned()).value().unwrap().to_owned();
        assert_eq!(version("about-app-version"), app_version);
        assert!(!version("about-rust-version").is_empty());
        assert!(version("about-gpui-kit-version").contains("0.13.0"));
        assert!(version("about-rig-version").contains("0.47.2"));
        assert!(!version("about-taglib-version").is_empty());
        assert!(!version("about-sqlite-version").is_empty());
        assert!(!version("about-platform").is_empty());
        assert_eq!(window.find("about-rust-version").label(), Some("Rust"));
    })
    .unwrap();
    for id in ["about-data-dir", "about-logs-dir"] {
        let path = label_of(cx, boot.window, id);
        click(cx, &boot, &format!("{id}-copy"));
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(path.as_str())
        );
    }
    scroll_to_bottom(cx, &boot, "settings-content-scroll");
    click(cx, &boot, "about-log-level-debug");
    cx.update(|cx| {
        assert_eq!(
            boot.state.read(cx).settings().diagnostics.log_level,
            rv_core::LogLevel::Debug
        );
        assert!(boot.state.read(cx).app().logs_status().unwrap().file_count >= 2);
    });
    click(cx, &boot, "about-log-level-info");
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.scroll(
            "settings-content-scroll",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(900.))),
            cx,
        );
    })
    .unwrap();
    render(cx, boot.window);
    click(cx, &boot, "about-export-diagnostics");
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        boot.dialog.read(cx).about.exported_path.is_some()
    })
    .await;
    let path = with_settings(cx, &boot, |view, _, _| {
        view.about.exported_path.clone().expect("export path")
    });
    let archive = std::fs::read(&path).unwrap();
    let entries = zip_entries(&archive);
    assert!(entries.contains_key("system-info.json"));
    assert!(entries.keys().any(|name| name.starts_with("logs/")));
    assert_eq!(
        entries["logs/app-2099-01-01.jsonl"],
        Some(b"[REDACTED_KEY]".as_slice())
    );
    assert_eq!(
        entries["logs/app-2099-01-02.jsonl"],
        Some(b"Bearer [REDACTED]".as_slice())
    );
    let expected = cx.update(|cx| {
        boot.state.read(cx).t_args(
            "settings.about.diagnostics.exportSuccess",
            &[
                ("file", path.to_str().unwrap()),
                ("count", &(entries.len() - 1).to_string()),
            ],
        )
    });
    assert_eq!(
        label_of(cx, boot.window, "diagnostics-export-status"),
        expected
    );
    cx.update(|cx| {
        assert!(
            boot.state
                .read(cx)
                .toasts()
                .iter()
                .any(|toast| toast.tone == ToastTone::Ok && toast.message == expected)
        );
    });
}

// Read the central directory of the small, single-disk ZIP fixture. Short
// redaction samples are stored verbatim by the exporter.
fn zip_entries(zip: &[u8]) -> std::collections::BTreeMap<&str, Option<&[u8]>> {
    let u16_at = |offset| u16::from_le_bytes(zip[offset..offset + 2].try_into().unwrap()) as usize;
    let u32_at = |offset| u32::from_le_bytes(zip[offset..offset + 4].try_into().unwrap()) as usize;
    let end = zip.len() - 22;
    assert_eq!(&zip[end..end + 4], b"PK\x05\x06");
    assert_eq!(u16_at(end + 4), 0);
    assert_eq!(u16_at(end + 6), 0);
    let count = u16_at(end + 10);
    let mut cursor = u32_at(end + 16);
    assert_eq!(cursor + u32_at(end + 12), end);
    let mut entries = std::collections::BTreeMap::new();
    for _ in 0..count {
        assert_eq!(&zip[cursor..cursor + 4], b"PK\x01\x02");
        let size = u32_at(cursor + 20);
        let name_len = u16_at(cursor + 28);
        let name = std::str::from_utf8(&zip[cursor + 46..cursor + 46 + name_len]).unwrap();
        let local = u32_at(cursor + 42);
        assert_eq!(&zip[local..local + 4], b"PK\x03\x04");
        assert_eq!(&zip[local + 30..local + 30 + name_len], name.as_bytes());
        let body = local + 30 + u16_at(local + 26) + u16_at(local + 28);
        let stored = (u16_at(cursor + 10) == 0).then_some(&zip[body..body + size]);
        assert!(entries.insert(name, stored).is_none());
        cursor += 46 + name_len + u16_at(cursor + 30) + u16_at(cursor + 32);
    }
    assert_eq!(cursor, end);
    entries
}

fn with_settings<R>(
    cx: &mut TestAppContext,
    boot: &Boot,
    update: impl FnOnce(
        &mut SettingsDialogView,
        &mut gpui_kit::Window,
        &mut gpui_kit::Context<SettingsDialogView>,
    ) -> R,
) -> R {
    let dialog = boot.dialog.clone();
    cx.update_window(boot.window, move |_, window, app| {
        dialog.update(app, |view, cx| update(view, window, cx))
    })
    .expect("window")
}

fn type_into(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle, id: &str, text: &str) {
    let id = gpui_kit::SharedString::from(id.to_owned());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
        window.input(text, cx);
    })
    .expect("type");
    render(cx, window);
}

#[gpui_kit::test]
async fn verifier_async_io_and_rtl_layout(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::Playback);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        matches!(boot.dialog.read(cx).playback.cache, Probe::Ready(_))
    })
    .await;
    let cache = label_of(cx, boot.window, "settings-cache-status");
    assert!(cache.contains("Size:"), "{cache}");
    click(cx, &boot, "settings-clear-cache");
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-clear-cache").disabled(), Some(true));
    })
    .unwrap();
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        !boot.dialog.read(cx).playback.clearing_cache
    })
    .await;
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_ne!(window.find("settings-clear-cache").disabled(), Some(true));
    })
    .unwrap();

    open_tab(cx, &boot, SettingsTab::About);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let about = &boot.dialog.read(cx).about;
        matches!(about.info, Probe::Ready(_)) && matches!(about.logs, Probe::Ready(_))
    })
    .await;
    let (release, gate) = futures::channel::oneshot::channel();
    with_settings(cx, &boot, |view, _, _| view.about.export_gate = Some(gate));
    click(cx, &boot, "about-export-diagnostics");
    assert_eq!(
        label_of(cx, boot.window, "diagnostics-export-status"),
        t(Locale::EnUs, "settings.about.diagnostics.exporting")
    );
    release.send(()).unwrap();
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        boot.dialog.read(cx).about.exported_path.is_some()
    })
    .await;
    let status = label_of(cx, boot.window, "diagnostics-export-status");
    assert!(status.contains(".zip"), "{status}");
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_ne!(
            window.find("about-export-diagnostics").disabled(),
            Some(true)
        );
    })
    .unwrap();
    let dir = cx.update(|cx| boot.state.read(cx).app().diagnostics_dir().to_path_buf());
    let (release, gate) = futures::channel::oneshot::channel();
    let (done_tx, mut done_rx) = futures::channel::oneshot::channel();
    with_settings(cx, &boot, |view, _, _| {
        view.about.export_gate = Some(gate);
        view.about.export_done = Some(done_tx);
    });
    click(cx, &boot, "about-export-diagnostics");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    click(cx, &boot, "settings-close");
    open_tab(cx, &boot, SettingsTab::About);
    release.send(()).unwrap();
    cx.wait_for(boot.window, UI_WAIT, |_, _| {
        done_rx.try_recv().unwrap() == Some(true)
    })
    .await;
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("diagnostics-export-status").is_none());
        assert_eq!(window.find("about-export-diagnostics").disabled(), None);
    })
    .unwrap();

    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.set_locale(Locale::Ar, cx));
        boot.state.update(cx, |state, cx| {
            state.open_settings(SettingsTab::General, cx)
        });
    });
    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(LayoutDirection::global(cx), LayoutDirection::Rtl);
        let mut probe = gpui_kit::div().flex_row_dir(cx);
        assert_eq!(
            probe.style().flex_direction,
            Some(gpui_kit::FlexDirection::RowReverse)
        );
        let sidebar = window.find("settings-sidebar").bounds();
        let content = window.find("settings-content-scroll").bounds();
        assert!(
            sidebar.origin.x > content.origin.x,
            "sidebar {sidebar:?} content {content:?}"
        );
        let close = window.find("settings-close").bounds();
        let crumb = window.find("settings-breadcrumb-root").bounds();
        assert!(
            close.origin.x < crumb.origin.x,
            "close {close:?} crumb {crumb:?}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn locale_select_commits_with_enter_and_escape_restores_focus(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::General);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("settings-locale-trigger").bounds().size.height,
            px(32.)
        );
    })
    .unwrap();
    click(cx, &boot, "settings-locale-trigger");
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        let bounds = window
            .find("settings-locale-trigger")
            .bounds()
            .scale(window.scale_factor());
        let theme = boot.state.read(cx).mono_theme();
        assert!(
            !painted_quads(window)
                .iter()
                .any(|quad| quad.bounds == bounds && quad.border_color == theme.focus),
            "pointer opening must not paint the keyboard focus border"
        );
    })
    .unwrap();
    press(cx, &boot, "down");
    cx.update(|cx| assert_eq!(boot.state.read(cx).locale(), Locale::EnUs));
    press(cx, &boot, "enter");
    cx.update(|cx| assert_eq!(boot.state.read(cx).locale(), Locale::ZhHans));
    click(cx, &boot, "settings-locale-trigger");
    press(cx, &boot, "down");
    press(cx, &boot, "escape");
    cx.update(|cx| assert_eq!(boot.state.read(cx).locale(), Locale::ZhHans));
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        let bounds = window
            .find("settings-locale-trigger")
            .bounds()
            .scale(window.scale_factor());
        let theme = boot.state.read(cx).mono_theme();
        assert!(
            painted_quads(window)
                .iter()
                .any(|quad| quad.bounds == bounds && quad.border_color == theme.focus),
            "keyboard closing must restore a visible trigger focus border"
        );

        assert_eq!(
            window.find("settings-locale-trigger").expanded(),
            Some(false)
        );
        assert_eq!(window.find("settings-locale-trigger").focused(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
async fn settings_keyboard_search_focus_trap_and_license_disclosure(cx: &mut TestAppContext) {
    let boot = boot(cx);
    click(cx, &boot, "behind-settings");
    open_tab(cx, &boot, SettingsTab::General);
    cx.update_window(boot.window, |_, window, cx| {
        let settings: ElementSnapshot = window.find("settings-dialog");
        assert_eq!(settings.role(), Some(Role::Dialog));
        assert_eq!(
            window.find("settings-dialog-layout").description(),
            Some(t(Locale::EnUs, "settings.description"))
        );
        assert_eq!(settings.bounds().size, size(px(1040.), px(700.)));
        let panel = window.find("settings-content-scroll");
        assert_eq!(panel.role(), Some(Role::TabPanel));
        assert_eq!(panel.label(), window.find("settings-tab-general").label());
        let dialog = boot.dialog.read(cx).focus.clone();
        assert!(
            gpui_kit::base::active_focus_trap(window, cx)
                .is_some_and(|trap| trap.contains(&dialog, window))
        );
        let start = window.focused(cx).unwrap();
        let mut ordered = vec![start.clone()];
        for _ in 0..64 {
            window.press("tab", cx);
            let next = window.focused(cx).unwrap();
            assert!(dialog.contains_focused(window, cx));
            if next == start {
                break;
            }
            assert!(
                !ordered.contains(&next),
                "Tab revisited an element before wrapping"
            );
            ordered.push(next);
        }
        assert_eq!(
            window.focused(cx).as_ref(),
            Some(&start),
            "Tab did not wrap"
        );
        assert!(ordered.len() > 2);
        let tabs = &boot.dialog.read(cx).tab_focus;
        assert_eq!(
            ordered.iter().filter(|focus| tabs.contains(focus)).count(),
            1
        );
        assert_eq!(window.find("settings-tabs").role(), Some(Role::TabList));
        assert_eq!(
            window
                .within("settings-tabs")
                .find_all_by_role(Role::Tab)
                .len(),
            super::TABS.len() + boot.dialog.read(cx).plugin_pages.len()
        );
        for expect in ordered[1..].iter().rev().chain(std::iter::once(&start)) {
            window.press("shift-tab", cx);
            assert_eq!(window.focused(cx).as_ref(), Some(expect));
        }
        window.press("down", cx);
        assert_eq!(window.find("settings-tab-appearance").focused(), Some(true));
        assert_eq!(boot.state.read(cx).settings_tab(), SettingsTab::Appearance);
        window.press("down", cx);
        assert_eq!(window.find("settings-tab-playback").focused(), Some(true));
        assert_eq!(boot.state.read(cx).settings_tab(), SettingsTab::Playback);
        window.press("tab", cx);
        assert!(
            !boot
                .dialog
                .read(cx)
                .tab_focus
                .iter()
                .any(|tab| tab.is_focused(window))
        );
        window.press("shift-tab", cx);
        assert_eq!(window.find("settings-tab-playback").focused(), Some(true));
        window.press("home", cx);
        assert_eq!(boot.state.read(cx).settings_tab(), SettingsTab::General);
    })
    .unwrap();
    type_into(
        cx,
        boot.window,
        "settings-search-input",
        "unmatched-settings-query",
    );
    cx.update_window(boot.window, |_, window, _| {
        assert!(
            window
                .find_by_label(t(Locale::EnUs, "settings.search.empty"))
                .visible()
        );
    })
    .unwrap();
    click(cx, &boot, "settings-search-clear");
    with_settings(cx, &boot, |view, window, cx| {
        assert!(view.search.read(cx).focus_handle(cx).is_focused(window));
        assert!(view.search_query.is_empty());
    });
    type_into(
        cx,
        boot.window,
        "settings-search-input",
        "unmatched-settings-query",
    );
    press(cx, &boot, "escape");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("settings-search-empty").is_none());
    })
    .unwrap();
    type_into(cx, boot.window, "settings-search-input", "playback");
    cx.update_window(boot.window, |_, window, _| {
        for id in [
            "settings-search-result-playback",
            "settings-search-result-playback-mode",
        ] {
            let action = window.find(id);
            assert_eq!(action.role(), Some(Role::Button));
            assert_eq!(action.selected(), None);
            assert_eq!(action.checked(), None);
        }
    })
    .unwrap();
    with_settings(cx, &boot, |view, _, _| assert_eq!(view.search_cursor, 0));
    press(cx, &boot, "down");
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(
            window
                .find("settings-search-result-playback-mode")
                .selected(),
            None
        );
    })
    .unwrap();
    with_settings(cx, &boot, |view, _, _| assert_eq!(view.search_cursor, 1));
    press(cx, &boot, "enter");
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(window.find("settings-tab-playback").selected(), Some(true));
        assert_eq!(window.find("settings-tab-playback").focused(), Some(true));
    })
    .unwrap();
    with_settings(cx, &boot, |view, _, _| {
        assert_eq!(view.highlighted_item.as_deref(), Some("playback-mode"))
    });
    type_into(cx, boot.window, "settings-search-input", "license");
    press(cx, &boot, "enter");
    wait_for_element(cx, &boot, "settings-licences").await;
    cx.update_window(boot.window, |_, window, cx| {
        assert!(window.find("settings-licences").visible());
        let app_license = window.find("about-licence-app");
        assert_eq!(app_license.label(), Some("Reelvox · MIT"));
        assert_eq!(app_license.role(), Some(Role::Button));
        assert_eq!(app_license.expanded(), Some(false));
        window.click("about-licence-app", cx);
        assert_eq!(window.find("about-licence-app").expanded(), Some(true));
        window.scroll(
            "settings-content-scroll",
            ScrollDelta::Pixels(point(px(0.), px(-160.))),
            cx,
        );
        assert!(window.find("about-licence-text-app").visible());
        assert_eq!(
            painted_text(window, "about-licence-text-app"),
            [include_str!("../../../../LICENSE")]
        );
        window.click("about-licence-app", cx);
        assert_eq!(window.find("about-licence-app").expanded(), Some(false));
        assert!(window.try_find("about-licence-text-app").is_none());

        let license = window.find("about-licence-taglib");
        assert_eq!(license.label(), Some("TagLib · MPL 1.1"));
        assert_eq!(license.role(), Some(Role::Button));
        assert_eq!(license.expanded(), Some(false));
        window.click("about-licence-taglib", cx);
        assert_eq!(window.find("about-licence-taglib").expanded(), Some(true));
        window.scroll(
            "settings-content-scroll",
            ScrollDelta::Pixels(point(px(0.), px(-160.))),
            cx,
        );
        assert!(window.find("about-licence-text-taglib").visible());
        assert_eq!(
            painted_text(window, "about-licence-text-taglib"),
            [include_str!("../../../../licenses/taglib/MPL-1.1.txt")]
        );
        window.press("space", cx);
        assert!(window.try_find("about-licence-text-taglib").is_none());
        window.press("escape", cx);
        assert!(window.try_find("settings-dialog").is_none());
        assert_eq!(window.find("behind-settings").focused(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
async fn cache_and_about_probes_show_loading_retry_and_export_status(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let locale = Locale::Fr;
    let (playback_dir, cover_dir, diagnostics_dir) = cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.set_locale(locale, cx));
        let app = boot.state.read(cx).app();
        (
            app.data_dir().join("cache/playback"),
            app.data_dir().join("cache/covers"),
            app.diagnostics_dir().to_path_buf(),
        )
    });
    for path in [&playback_dir, &cover_dir, &diagnostics_dir] {
        std::fs::remove_dir(path).unwrap();
        std::fs::write(path, "fixture file in place of directory").unwrap();
    }

    open_tab(cx, &boot, SettingsTab::Playback);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        matches!(boot.dialog.read(cx).playback.cache, Probe::Failed(_))
            && matches!(boot.dialog.read(cx).playback.cover, Probe::Failed(_))
    })
    .await;
    for id in ["settings-cache-error", "settings-cover-cache-error"] {
        assert_eq!(
            label_of(cx, boot.window, id),
            t(locale, "settings.playback.cacheError")
        );
        assert_eq!(
            label_of(cx, boot.window, &format!("{id}-retry")),
            t(locale, "settings.retry")
        );
    }
    assert_eq!(
        label_of(cx, boot.window, "settings-clear-cover-cache"),
        "Vider le cache des pochettes"
    );
    scroll_to_bottom(cx, &boot, "settings-content-scroll");
    click(cx, &boot, "settings-clear-cover-cache");
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        !boot.dialog.read(cx).playback.clearing_cover
    })
    .await;
    cx.update(|cx| {
        assert!(
            boot.state
                .read(cx)
                .toasts()
                .iter()
                .any(|toast| toast.tone == ToastTone::Err)
        )
    });
    for path in [&playback_dir, &cover_dir] {
        std::fs::remove_file(path).unwrap();
        std::fs::create_dir(path).unwrap();
    }
    click(cx, &boot, "settings-cover-cache-error-retry");
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        matches!(boot.dialog.read(cx).playback.cover, Probe::Ready(_))
    })
    .await;
    assert_eq!(
        label_of(cx, boot.window, "settings-cover-cache-status"),
        "0 B · Entrées : 0"
    );
    scroll_to_bottom(cx, &boot, "settings-content-scroll");
    click(cx, &boot, "settings-clear-cover-cache");
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        !boot.dialog.read(cx).playback.clearing_cover
    })
    .await;
    cx.update(|cx| {
        assert!(boot.state.read(cx).toasts().iter().any(
            |toast| toast.tone == ToastTone::Ok && toast.message == "Cache des pochettes vidé."
        ));
    });

    open_tab(cx, &boot, SettingsTab::About);
    assert_eq!(
        label_of(cx, boot.window, "about-info-loading"),
        t(locale, "settings.about.loading")
    );
    assert_eq!(
        label_of(cx, boot.window, "about-logs-loading"),
        t(locale, "settings.about.diagnostics.loading")
    );
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let about = &boot.dialog.read(cx).about;
        matches!(about.info, Probe::Ready(_)) && matches!(about.logs, Probe::Ready(_))
    })
    .await;
    with_settings(cx, &boot, |view, _, cx| {
        view.about.info = Probe::Failed("versions fixture".into());
        view.about.logs = Probe::Failed("logs fixture".into());
        cx.notify();
    });
    assert_eq!(
        label_of(cx, boot.window, "about-info-error"),
        t(locale, "settings.about.error.title")
    );
    assert_eq!(
        label_of(cx, boot.window, "about-logs-error"),
        t(locale, "settings.about.diagnostics.errorTitle")
    );
    let data_dir = cx.update(|cx| boot.state.read(cx).app().data_dir().to_owned());
    click(cx, &boot, "about-data-dir-copy");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        data_dir.to_str()
    );
    click(cx, &boot, "about-reveal-data-dir");
    assert_eq!(
        boot.hooks
            .log()
            .revealed_paths
            .last()
            .map(|path| path.as_path()),
        Some(data_dir.as_path())
    );
    let logs_dir = cx.update(|cx| boot.state.read(cx).app().logs_dir().to_owned());
    click(cx, &boot, "about-reveal-logs-dir");
    assert_eq!(boot.hooks.log().revealed_paths.last(), Some(&logs_dir));
    click(cx, &boot, "about-info-error-retry");
    click(cx, &boot, "about-logs-error-retry");
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let about = &boot.dialog.read(cx).about;
        matches!(about.info, Probe::Ready(_)) && matches!(about.logs, Probe::Ready(_))
    })
    .await;
    assert!(!label_of(cx, boot.window, "about-app-version").is_empty());
    assert!(!label_of(cx, boot.window, "about-log-size").is_empty());

    let (release, gate) = futures::channel::oneshot::channel();
    with_settings(cx, &boot, |view, _, _| view.about.export_gate = Some(gate));
    click(cx, &boot, "about-export-diagnostics");
    assert_eq!(
        label_of(cx, boot.window, "diagnostics-export-status"),
        t(locale, "settings.about.diagnostics.exporting")
    );
    release.send(()).unwrap();
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        matches!(boot.dialog.read(cx).about.export_status, Some(Err(_)))
    })
    .await;
    assert_eq!(
        label_of(cx, boot.window, "diagnostics-export-status"),
        t(locale, "settings.about.diagnostics.exportError")
    );
    with_settings(cx, &boot, |view, _, _| {
        assert!(matches!(view.about.export_status, Some(Err(_))));
    });

    let (release, gate) = futures::channel::oneshot::channel();
    let (stale_done, mut stale_finished) = futures::channel::oneshot::channel();
    with_settings(cx, &boot, |view, _, _| {
        view.about.export_gate = Some(gate);
        view.about.export_done = Some(stale_done);
    });
    click(cx, &boot, "about-export-diagnostics");
    with_settings(cx, &boot, |view, _, cx| {
        view.about.open_licence = Some("taglib");
        assert!(view.about.exporting);
        cx.notify();
    });
    open_tab(cx, &boot, SettingsTab::General);
    open_tab(cx, &boot, SettingsTab::About);
    with_settings(cx, &boot, |view, _, _| {
        assert!(view.about.export_status.is_none());
        assert!(view.about.open_licence.is_none());
    });
    let (release_current, current_gate) = futures::channel::oneshot::channel();
    let (current_done, mut current_finished) = futures::channel::oneshot::channel();
    with_settings(cx, &boot, |view, _, _| {
        view.about.export_gate = Some(current_gate);
        view.about.export_done = Some(current_done);
    });
    click(cx, &boot, "about-export-diagnostics");
    release.send(()).unwrap();
    cx.wait_for(boot.window, UI_WAIT, |_, _| {
        stale_finished.try_recv().unwrap() == Some(false)
    })
    .await;
    assert_eq!(current_finished.try_recv().unwrap(), None);
    with_settings(cx, &boot, |view, _, cx| {
        assert!(view.about.exporting);
        assert_eq!(
            view.about.export_status,
            Some(Ok(view
                .state
                .read(cx)
                .t("settings.about.diagnostics.exporting")))
        );
    });
    release_current.send(()).unwrap();
    cx.wait_for(boot.window, UI_WAIT, |_, _| {
        current_finished.try_recv().unwrap() == Some(false)
    })
    .await;
    with_settings(cx, &boot, |view, _, _| {
        assert!(!view.about.exporting);
        assert!(matches!(view.about.export_status, Some(Err(_))));
    });
}

#[gpui_kit::test]
fn playback_settings_uses_native_decoder_copy_without_webview_reference(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::Playback);
    for locale in SUPPORTED_LOCALES {
        let copy = t(locale, "settings.playback.transcode");
        for legacy in [
            "web",
            "网页视图",
            "Web 檢視",
            "網頁檢視",
            "웹 뷰",
            "веб",
            "الويب",
        ] {
            assert!(
                !copy.to_lowercase().contains(&legacy.to_lowercase()),
                "{locale:?}: {copy}"
            );
        }
    }
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("settings-playback-summary").is_none());
        assert!(window.find("settings-transcode-fallback").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn general_switches_align_consistently_with_uniform_control_chrome(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::General);

    cx.update_window(boot.window, |_, window, _| {
        let restore = window.find("settings-restore-workspace");
        let auto = window.find("settings-auto-size-columns");
        assert_eq!(restore.role(), Some(gpui_kit::Role::Switch));
        assert_eq!(auto.role(), Some(gpui_kit::Role::Switch));
        let rb = restore.bounds();
        let ab = auto.bounds();
        assert!(
            (rb.size.width - ab.size.width).abs() <= px(1.)
                && (rb.size.height - ab.size.height).abs() <= px(1.),
            "auto-size switch {ab:?} must use the exact same compact Switch geometry as restore {rb:?}"
        );
        assert!(
            (rb.right() - ab.right()).abs() <= px(1.),
            "auto-size switch {ab:?} must align right-edge with restore switch {rb:?}"
        );
        let row = window.find("settings-auto-size-columns-row");
        assert_eq!(row.role(), Some(gpui_kit::Role::Group));
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_surfaces_and_controls_fit_narrow_ltr_cjk_and_rtl(cx: &mut TestAppContext) {
    use crate::ui_tree_audit::{assert_subtree_contained, assert_visible_not_clipped};

    let boot = boot(cx);
    resize_settings(cx, &boot, 900., 820.);
    for preference in [ThemePreference::Dark, ThemePreference::Light] {
        for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
            cx.update(|cx| {
                boot.state.update(cx, |state, cx| {
                    state.set_theme(preference, cx);
                    state.set_locale(locale, cx);
                });
            });
            for tab in [
                SettingsTab::General,
                SettingsTab::Appearance,
                SettingsTab::Playback,
            ] {
                open_tab(cx, &boot, tab);
                cx.update_window(boot.window, |_, window, cx| {
                    window.render_frame(cx);
                    let theme = boot.state.read(cx).mono_theme();
                    for (id, fill) in [
                        ("settings-sidebar", theme.surface_sidebar),
                        ("settings-header", theme.bg),
                    ] {
                        let bounds = window.find(id).bounds().scale(window.scale_factor());
                        assert!(
                            painted_quads(window).iter().any(|quad| {
                                quad.bounds == bounds && quad.background == fill.into()
                            }),
                            "{id}: {preference:?}, {locale:?}"
                        );
                    }
                    assert_eq!(
                        window.find("settings-sidebar").bounds().size.width,
                        px(216.)
                    );
                    assert_eq!(window.find("settings-header").bounds().size.height, px(44.));
                    let control = match tab {
                        SettingsTab::General => "settings-locale-trigger",
                        SettingsTab::Appearance => "settings-theme-options",
                        _ => "settings-playback-mode-options",
                    };
                    assert_eq!(window.find(control).bounds().size.height, px(32.));
                    assert_visible_not_clipped(window, &[control, "settings-close"]);
                    assert_subtree_contained(window, "settings-dialog");
                })
                .unwrap();
            }
        }
    }
}

#[::core::prelude::v1::test]
fn search_index_filters_builtin_and_localized_rows() {
    assert!(filter_settings_search_entries("   ", Locale::EnUs, &[]).is_empty());
    let theme = filter_settings_search_entries("theme", Locale::EnUs, &[]);
    assert!(theme.iter().any(|entry| entry.id == "theme"));
    let arabic = filter_settings_search_entries("العربية", Locale::EnUs, &[]);
    assert!(arabic.iter().any(|entry| entry.id == "language"));
    let localized = filter_settings_search_entries(
        &t(Locale::ZhHans, "settings.playback.volume").to_lowercase(),
        Locale::ZhHans,
        &[],
    );
    assert!(localized.iter().any(|entry| entry.item_id == "volume"));
}

#[gpui_kit::test]
fn semantic_surfaces_paint_once_and_only_errors_announce_alerts(cx: &mut TestAppContext) {
    use gpui_kit::prelude::*;
    use gpui_kit::{Context, IntoElement, Window};
    use rv_ui_kit::components::{AlertBanner, AlertTone, BadgeVariant, StatusBadge};
    use rv_ui_kit::theme::{MonoTheme, apply_theme_to_gpui};
    struct Surfaces(MonoTheme);
    impl Render for Surfaces {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .p_4()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .bg(self.0.bg_chrome)
                .child(StatusBadge::new(
                    "badge",
                    "Warning",
                    BadgeVariant::Warn,
                    self.0,
                ))
                .child(StatusBadge::new(
                    "neutral",
                    "Metadata",
                    BadgeVariant::Neutral,
                    self.0,
                ))
                .child(AlertBanner::new(
                    "warning",
                    AlertTone::Warn,
                    "Warning",
                    "Body",
                    self.0,
                ))
                .child(AlertBanner::new(
                    "info",
                    AlertTone::Info,
                    "Info",
                    "Body",
                    self.0,
                ))
                .child(AlertBanner::new(
                    "error",
                    AlertTone::Err,
                    "Error",
                    "Body",
                    self.0,
                ))
        }
    }
    for preference in [ThemePreference::Light, ThemePreference::Dark] {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                preference,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, preference, false);
        let window = cx.open_window(size(px(420.), px(400.)), |_, _| Surfaces(theme));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            for id in ["badge", "warning"] {
                let point = window
                    .find(id)
                    .bounds()
                    .center()
                    .map(|p| p.scale(window.scale_factor()));
                let layers = painted_quads(window)
                    .iter()
                    .filter(|quad| {
                        quad.background.as_solid() == Some(theme.warn_bg)
                            && quad.bounds.contains(&point)
                            && quad.content_mask.bounds.contains(&point)
                    })
                    .count();
                assert_eq!(layers, 1, "{id} semantic fill must composite once");
            }
            let nodes = gpui_kit::base::test_support::snapshots(window);
            assert_eq!(
                nodes
                    .iter()
                    .filter(|node| node.role() == Some(Role::Alert))
                    .count(),
                1
            );
            assert_eq!(window.find("warning").role(), Some(Role::Status));
            assert_eq!(window.find("info").role(), Some(Role::Status));
            assert_eq!(window.find("error").role(), Some(Role::Alert));
            let neutral = window.find("neutral").bounds().scale(window.scale_factor());
            assert!(
                painted_quads(window)
                    .iter()
                    .any(|quad| quad.bounds == neutral && quad.border_color == theme.border)
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn appearance_tab_switches_all_ten_color_themes_and_persists(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::Appearance);
    cx.update_window(boot.window, |_, window, _| {
        let radios = window
            .within("settings-color-theme-grid")
            .find_all_by_role(Role::RadioButton);
        assert_eq!(radios.len(), ColorThemeId::ALL.len());
        assert!(window.find("settings-color-theme-default-badge").visible());
        assert_eq!(
            window.find("settings-color-theme-studio-stone").checked(),
            Some(true)
        );
    })
    .unwrap();

    for id in ColorThemeId::ALL
        .into_iter()
        .skip(1)
        .chain(std::iter::once(ColorThemeId::StudioStone))
    {
        let card_id = format!("settings-color-theme-{}", id.as_str());
        reveal_settings_target(cx, &boot, &card_id);
        click(cx, &boot, &card_id);
        cx.run_until_parked();
        cx.update(|cx| {
            let state = boot.state.read(cx);
            assert_eq!(state.color_theme(), id);
            assert_eq!(state.mono_theme().color_theme, id);
            assert!(theme::hsla_near(
                cx.theme().colors.primary,
                state.mono_theme().accent_fill
            ));
            assert_eq!(state.app().get_settings().unwrap().color_theme, id);
        });
        cx.update_window(boot.window, |_, window, _| {
            for candidate in ColorThemeId::ALL {
                let candidate_id = format!("settings-color-theme-{}", candidate.as_str());
                assert_eq!(
                    window.find(candidate_id).checked(),
                    Some(candidate == id),
                    "expected only {id} checked"
                );
            }
        })
        .unwrap();
    }

    reveal_settings_target(cx, &boot, "settings-color-theme-nordic-fjord");
    click(cx, &boot, "settings-color-theme-nordic-fjord");
    cx.run_until_parked();
    let reset = cx.update(|cx| {
        let app = boot.state.read(cx).app().clone();
        app.reset_settings(&rv_core::SettingsResetParams {
            keys: SettingsKey::ALL.to_vec(),
        })
        .unwrap()
    });
    assert_eq!(reset.settings.color_theme, ColorThemeId::StudioStone);
}

#[gpui_kit::test]
fn appearance_tab_switches_all_four_ui_font_sizes_and_persists(cx: &mut TestAppContext) {
    let hits = filter_settings_search_entries("font-size", Locale::EnUs, &[]);
    assert!(
        hits.iter()
            .any(|entry| entry.id == "font-size" && entry.item_id == "font-size"),
        "font-size must be a searchable appearance row: {hits:?}"
    );
    for label in [
        t(Locale::EnUs, "settings.appearance.fontSize.compact"),
        t(Locale::EnUs, "settings.appearance.fontSize.default"),
        t(Locale::EnUs, "settings.appearance.fontSize.large"),
        t(Locale::EnUs, "settings.appearance.fontSize.extraLarge"),
    ] {
        assert!(
            filter_settings_search_entries(label, Locale::EnUs, &[])
                .iter()
                .any(|entry| entry.id == "font-size"),
            "option label {label:?} must find font-size"
        );
    }
    let zh = t(Locale::ZhHans, "settings.appearance.fontSize");
    assert!(
        filter_settings_search_entries(zh, Locale::ZhHans, &[])
            .iter()
            .any(|entry| entry.id == "font-size")
    );

    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::Appearance);
    cx.update_window(boot.window, |_, window, _| {
        let tabs = window
            .within("settings-font-size-options")
            .find_all_by_role(Role::Tab);
        let labels: Vec<Option<&str>> = tabs.iter().map(|tab| tab.label()).collect();
        assert_eq!(
            labels,
            vec![
                Some("Compact"),
                Some("Default"),
                Some("Large"),
                Some("Extra large"),
            ]
        );
        assert_eq!(
            window.find("settings-font-size-default").selected(),
            Some(true)
        );
    })
    .unwrap();

    let mut compact_control = px(0.);
    let mut compact_row = px(0.);
    let mut extra_control = px(0.);
    let mut extra_row = px(0.);
    for size in UiFontSize::ALL {
        let id = format!("settings-font-size-{}", size.as_str());
        click(cx, &boot, &id);
        cx.run_until_parked();
        render(cx, boot.window);
        cx.update(|cx| {
            let state = boot.state.read(cx);
            assert_eq!(state.ui_font_size(), size);
            assert_eq!(cx.theme().font_size, px(size.rem_size_px()));
            assert_eq!(state.app().get_settings().unwrap().ui_font_size, size);
        });
        cx.update_window(boot.window, |_, window, _| {
            assert_eq!(window.rem_size(), px(size.rem_size_px()));
            assert_eq!(window.find(id.clone()).selected(), Some(true));
            let control = window
                .find("settings-font-size-options")
                .bounds()
                .size
                .height;
            let row = window.find("font-size").bounds().size.height;
            assert!(
                control > px(0.) && row > control,
                "{size:?} row {row:?} control {control:?}"
            );
            match size {
                UiFontSize::Compact => {
                    compact_control = control;
                    compact_row = row;
                }
                UiFontSize::ExtraLarge => {
                    extra_control = control;
                    extra_row = row;
                }
                UiFontSize::Default | UiFontSize::Large => {}
            }
        })
        .unwrap();
    }
    assert!(
        extra_control > compact_control,
        "Extra large control {extra_control:?} must grow past Compact {compact_control:?}"
    );
    assert!(
        extra_row > compact_row,
        "Extra large row {extra_row:?} must grow past Compact {compact_row:?}"
    );
    let compact_bar = theme::metrics::CONTROL_H_LG.to_pixels(px(UiFontSize::Compact.rem_size_px()));
    let extra_bar =
        theme::metrics::CONTROL_H_LG.to_pixels(px(UiFontSize::ExtraLarge.rem_size_px()));
    assert!(
        (compact_control - compact_bar).abs() < px(1.),
        "Compact segmented bar {compact_control:?} must track the 14px rem axis ({compact_bar:?})"
    );
    assert!(
        (extra_control - extra_bar).abs() < px(1.),
        "Extra large segmented bar {extra_control:?} must track the 20px rem axis ({extra_bar:?})"
    );

    click(cx, &boot, "settings-font-size-default");
    cx.run_until_parked();
    render(cx, boot.window);
    cx.update(|cx| {
        let state = boot.state.read(cx);
        assert_eq!(state.ui_font_size(), UiFontSize::Default);
        assert_eq!(cx.theme().font_size, px(UiFontSize::Default.rem_size_px()));
        assert_eq!(
            state.app().get_settings().unwrap().ui_font_size,
            UiFontSize::Default
        );
    });
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(window.rem_size(), px(UiFontSize::Default.rem_size_px()));
        assert_eq!(
            window.find("settings-font-size-default").selected(),
            Some(true)
        );
    })
    .unwrap();

    type_into(cx, boot.window, "settings-search-input", "font-size");
    click(cx, &boot, "settings-search-result-font-size");
    cx.update(|cx| {
        assert_eq!(boot.state.read(cx).settings_tab(), SettingsTab::Appearance);
    });
    with_settings(cx, &boot, |view, _, _| {
        assert_eq!(view.highlighted_item.as_deref(), Some("font-size"));
    });
}

#[gpui_kit::test]
fn cold_boot_applies_persisted_color_theme_and_system_dark_flip_preserves_it(
    cx: &mut TestAppContext,
) {
    let (dir, runtime) = crate::test_support::test_runtime(cx);
    let app = Arc::new(
        AppService::open(AppServiceConfig::in_memory_for_testing(&dir)).expect("app service"),
    );
    app.set_settings(SettingsPatch {
        color_theme: Some(Some(ColorThemeId::PhosphorJade)),
        theme: Some(Some(ThemePreference::System)),
        ..SettingsPatch::default()
    })
    .unwrap();

    let state = cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        cx.new(|cx| WorkbenchState::new_with_library_loading(Arc::clone(&app), runtime, true, cx))
    });
    cx.update(|cx| {
        let snap = state.read(cx);
        let expected_light =
            theme::MonoTheme::resolve(ColorThemeId::PhosphorJade, ThemePreference::System, false);
        assert_eq!(snap.color_theme(), ColorThemeId::PhosphorJade);
        assert_eq!(snap.mono_theme(), expected_light);
        assert!(!snap.is_dark());
        assert!(!cx.theme().is_dark());
        assert!(theme::hsla_near(
            cx.theme().colors.primary,
            expected_light.accent_fill
        ));
    });

    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_system_dark(true, cx));
        let snap = state.read(cx);
        let expected_dark =
            theme::MonoTheme::resolve(ColorThemeId::PhosphorJade, ThemePreference::System, true);
        assert_eq!(snap.color_theme(), ColorThemeId::PhosphorJade);
        assert_eq!(snap.mono_theme(), expected_dark);
        assert!(snap.is_dark());
        assert!(cx.theme().is_dark());
        assert!(theme::hsla_near(
            cx.theme().colors.primary,
            expected_dark.accent_fill
        ));
    });

    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_system_dark(false, cx));
        let snap = state.read(cx);
        assert_eq!(snap.color_theme(), ColorThemeId::PhosphorJade);
        assert!(!snap.is_dark());
        assert!(!cx.theme().is_dark());
    });
}

#[gpui_kit::test]
fn appearance_tab_search_and_rtl_narrow_layout_containment(cx: &mut TestAppContext) {
    use crate::ui_tree_audit::{
        assert_no_unexpected_text_overlap, assert_subtree_contained, assert_visible_not_clipped,
    };

    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::General);

    type_into(cx, boot.window, "settings-search-input", "Nordic");
    press(cx, &boot, "enter");
    cx.update(|cx| {
        assert_eq!(boot.state.read(cx).settings_tab(), SettingsTab::Appearance);
    });
    with_settings(cx, &boot, |view, _, _| {
        assert_eq!(
            view.highlighted_item.as_deref(),
            Some("color-theme-nordic-fjord")
        );
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("settings-color-theme-nordic-fjord").visible());
        let theme = boot.state.read(cx).mono_theme();
        let bounds = window
            .find("settings-color-theme-nordic-fjord")
            .bounds()
            .scale(window.scale_factor());
        let quads = painted_quads(window);
        assert!(
            quads
                .iter()
                .any(|quad| quad.bounds == bounds && quad.background == theme.accent_soft.into()),
            "matched card must paint accent_soft fill"
        );
        assert!(
            quads
                .iter()
                .any(|quad| quad.bounds == bounds && quad.border_color == theme.accent),
            "matched card must paint accent border"
        );
    })
    .unwrap();

    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.set_locale(Locale::ZhHans, cx));
    });
    render(cx, boot.window);
    type_into(cx, boot.window, "settings-search-input", "黑胶");
    press(cx, &boot, "enter");
    cx.update(|cx| {
        assert_eq!(boot.state.read(cx).settings_tab(), SettingsTab::Appearance);
    });
    with_settings(cx, &boot, |view, _, _| {
        assert_eq!(
            view.highlighted_item.as_deref(),
            Some("color-theme-vinyl-gold")
        );
    });

    for (w, h, expect_two_cols) in [(920., 640., true), (560., 640., false)] {
        resize_settings(cx, &boot, w, h);
        for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
            cx.update(|cx| {
                boot.state
                    .update(cx, |state, cx| state.set_locale(locale, cx));
            });
            open_tab(cx, &boot, SettingsTab::Appearance);
            cx.update_window(boot.window, |_, window, cx| {
                window.render_frame(cx);
                let stone = window.find("settings-color-theme-studio-stone").bounds();
                let slate = window.find("settings-color-theme-mineral-slate").bounds();
                if expect_two_cols {
                    assert!(
                        (stone.origin.y - slate.origin.y).abs() <= px(1.),
                        "{locale:?} @ {w}x{h}: first two cards should share row: {stone:?} vs {slate:?}"
                    );
                    if locale == Locale::Ar {
                        assert!(
                            stone.origin.x > slate.origin.x,
                            "RTL 2-col must mirror first card right of second: {stone:?} vs {slate:?}"
                        );
                    } else {
                        assert!(
                            stone.origin.x < slate.origin.x,
                            "LTR 2-col must place first card left of second: {stone:?} vs {slate:?}"
                        );
                    }
                } else {
                    assert!(
                        slate.origin.y > stone.bottom() - px(1.)
                            && (stone.origin.x - slate.origin.x).abs() <= px(1.),
                        "{locale:?} @ {w}x{h}: narrow width must collapse to 1 column: {stone:?} vs {slate:?}"
                    );
                }
                assert_visible_not_clipped(window, &["settings-theme-options", "settings-close"]);
                assert_subtree_contained(window, "settings-dialog");
                assert_no_unexpected_text_overlap(window, Some("settings-dialog"));
            })
            .unwrap();
        }
    }
}

#[gpui_kit::test]
fn all_stage_cards_and_default_analyzers_paint_unified_bg_surface(cx: &mut TestAppContext) {
    let crate::test_support::Boot { window, state, .. } = crate::test_support::boot(cx);
    let (chat_tab, peak_tab, chat_block_id, peak_block_id) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let chat_tab = state.add_canvas_block("chat", cx).expect("chat block");
            let peak_tab = state
                .add_canvas_block("peak-meter", cx)
                .expect("peak-meter block");
            let chat_item = state
                .workspace()
                .items
                .iter()
                .find(|item| item.contains_tab(&chat_tab))
                .expect("chat item")
                .clone();
            state.activate_canvas_tab(&chat_tab, cx);
            let peak_item_id = state
                .workspace()
                .items
                .iter()
                .find(|item| item.contains_tab(&peak_tab))
                .expect("peak item")
                .id()
                .to_owned();
            let chat_surface_id = match &chat_item {
                rv_core::CanvasItem::Block { id, .. } => format!("canvas-block-{id}"),
                rv_core::CanvasItem::Group { id, .. } => format!("canvas-group-{id}"),
            };
            (
                chat_tab,
                peak_tab,
                chat_surface_id,
                format!("canvas-block-{peak_item_id}"),
            )
        })
    });

    for (color_theme, pref) in [
        (ColorThemeId::StudioStone, ThemePreference::Light),
        (ColorThemeId::StudioStone, ThemePreference::Dark),
        (ColorThemeId::NordicFjord, ThemePreference::Light),
        (ColorThemeId::GraphiteCobalt, ThemePreference::Dark),
    ] {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_color_theme(color_theme, cx);
                state.set_theme(pref, cx);
            });
        });
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let theme = state.read(cx).mono_theme();
            assert_eq!(
                theme.meter_palette(MeterPaletteChoice::Monochrome).bg,
                theme.bg
            );
            assert_eq!(
                theme.meter_palette(MeterPaletteChoice::Classic).bg,
                theme.bg
            );
            if pref == ThemePreference::Light {
                assert_eq!(theme.bg, gpui_kit::rgb(0xff_ff_ff).into());
            }

            let quads = painted_quads(window);
            let expected_bg: gpui_kit::Background = theme.bg.into();
            let scale = window.scale_factor();
            for id in [
                "library-plugin-root".to_owned(),
                chat_block_id.clone(),
                peak_block_id.clone(),
                format!("chat-tab-pane-{chat_tab}"),
                "chat-header".to_owned(),
                format!("peak-meter-{peak_tab}"),
            ] {
                let bounds = window.find(id.clone()).bounds().scale(scale);
                assert!(
                    quads
                        .iter()
                        .any(|quad| quad.bounds == bounds && quad.background == expected_bg),
                    "{id} did not paint unified theme.bg in {color_theme:?}/{pref:?}"
                );
            }
        })
        .unwrap();
    }
}
