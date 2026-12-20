//! Settings dialog tests. They use an in-memory app service and `AesGcmCipher`.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::Styled;
use gpui_kit::base::{LayoutDirection, LogicalStyledExt as _};
use gpui_kit::test::{ElementSnapshot, TestAppContextExt, TestQueryExt, TestWindowExt};
use gpui_kit::{
    AppContext, ElementId, Entity, Focusable, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, PlatformInput, Render, Role, ScrollDelta, TestAppContext, div,
    point, px, size,
};
use rv_app::{AppService, AppServiceConfig, DesktopShellHooks, HeadlessDesktopShellHooks};
use rv_core::{
    AppCapabilities, AutomixStyle, ColorThemeId, CustomProxyProtocol, DecoderEnginePreference,
    DitherMode, DsdDecoderPreference, DsdTransportMode, FrontendLogLevel, Locale,
    MaxHardwareBitDepth, MeterPaletteChoice, MultichannelOutputPolicy, NetworkProxySettings,
    OutputAccessMode, SUPPORTED_LOCALES, SacdAreaPreference, SeamlessMode, SettingsKey,
    SettingsPatch, SupportedPlatform, ThemePreference, UiFontSize,
};
use rv_i18n::{color_theme_label, open_directory_label, t};

use super::SettingsDialogView;
use super::chrome::Probe;
use super::search_index::filter_settings_search_entries;
use crate::state::{SettingsTab, WorkbenchState};
use crate::test_support::{UI_WAIT, boot_state};
use rv_components::ToastTone;
use rv_ui_kit::theme::{self, ActiveShellTheme as _};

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
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        div()
            .size_full()
            .child(
                rv_components::MonoButton::new("behind-settings", "Workbench")
                    .build(&rv_ui_kit::theme::ShellTheme::global(cx).theme, cx),
            )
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
        let viewport = window.find("settings-content-scroll").bounds();
        for _ in 0..40 {
            if window.try_find(target.clone()).is_some_and(|element| {
                let bounds = element.bounds();
                element.visible()
                    && bounds.top() >= viewport.top()
                    && bounds.bottom() <= viewport.bottom()
            }) {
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
    open_tab(cx, &boot, SettingsTab::PlaybackControl);
    reveal_settings_target(cx, &boot, "settings-clear-cover-cache");
    cx.update_window(boot.window, |_, window, cx| {
        assert!(window.find("settings-audio-cache-card").visible());
        assert!(window.find("settings-cover-cache-card").visible());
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
fn appearance_tab_theme_locale_rtl_and_no_restore_session_option(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::Appearance);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        // Session restoration is always implicit: no "restore session" switch exists anywhere.
        assert!(window.try_find("settings-restore-workspace").is_none());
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
                assert!(
                    window.try_find("settings-rtl-notice").is_none(),
                    "RTL info banner must not be shown in Appearance settings"
                );
                assert_eq!(LayoutDirection::global(cx), LayoutDirection::Rtl);
            })
            .unwrap();
        }
    }
    click(cx, &boot, "settings-locale-trigger");
    click(cx, &boot, "settings-locale-en-US");
}

#[gpui_kit::test]
async fn playback_control_seamless_four_modes_and_two_independent_cache_cards(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::PlaybackControl);
    cx.update_window(boot.window, |_, window, _| {
        // No volume slider, playback order/shuffle row, or transcode fallback on PlaybackControl.
        assert!(window.try_find("settings-volume-value").is_none());
        assert!(window.try_find("settings-transcode-fallback").is_none());
        assert!(window.try_find("settings-cache-section").is_none());
        assert!(window.try_find("settings-playback-mode-options").is_none());
        assert!(
            window
                .try_find("settings-playback-mode-shuffle-no-repeat")
                .is_none()
        );
        let seamless_radios = window
            .within("settings-seamless-mode-options")
            .find_all_by_role(Role::RadioButton);
        assert_eq!(seamless_radios.len(), 4);
        assert_eq!(
            window.find("settings-pause-on-disconnect").checked(),
            Some(true)
        );
    })
    .unwrap();

    // Exercise 4-mode Seamless playback (`RadioListCard`): Off, Gapless, Crossfade (+ slider + keep_album_gapless), Automix.
    click(cx, &boot, "settings-seamless-off");
    cx.update(|cx| {
        assert_eq!(
            boot.state.read(cx).settings().playback.seamless.mode,
            SeamlessMode::Off
        );
    });
    click(cx, &boot, "settings-seamless-crossfade");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.find("settings-seamless-duration-slider").visible());
        assert_eq!(
            window
                .find("settings-seamless-keep-album-gapless")
                .checked(),
            Some(true)
        );
    })
    .unwrap();
    let position = cx
        .update_window(boot.window, |_, window, cx| {
            let track = window.find("slider-bar-container").bounds();
            let position = point(track.origin.x + track.size.width * 0.5, track.center().y);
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
    with_settings(cx, &boot, |view, _, _| {
        assert!(view.playback_control.crossfade_draft.is_some());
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
        assert!(view.playback_control.crossfade_draft.is_none());
        assert!(matches!(
            view.state.read(cx).settings().playback.seamless.mode,
            SeamlessMode::Crossfade { duration_secs, keep_album_gapless: true } if duration_secs >= 6.0
        ));
    });
    click(cx, &boot, "settings-seamless-automix");
    click(cx, &boot, "settings-automix-multiband");
    click(cx, &boot, "settings-seamless-trim-silence");
    wait_for_player_idle(cx, &boot.state);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let saved = boot.state.read(cx).app().get_settings().unwrap().playback;
        saved.seamless.mode
            == SeamlessMode::Automix {
                style: AutomixStyle::Multiband,
            }
            && saved.seamless.trim_edge_silence
    })
    .await;

    // Two independent Panel blocks for Playback Audio Cache and Cover Cache.
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let pb = &boot.dialog.read(cx).playback_control;
        matches!(pb.cache, Probe::Ready(_)) && matches!(pb.cover, Probe::Ready(_))
    })
    .await;
    reveal_settings_target(cx, &boot, "settings-audio-cache-card");
    let cache = label_of(cx, boot.window, "settings-cache-status");
    assert!(cache.contains("Size:"), "{cache}");
    assert!(cache.contains("Files:"), "{cache}");
    reveal_settings_target(cx, &boot, "settings-cache-limit-1gb");
    click(cx, &boot, "settings-cache-limit-1gb");
    reveal_settings_target(cx, &boot, "settings-cover-cache-card");
    cx.update_window(boot.window, |_, window, _| {
        assert!(
            window
                .try_find("settings-cover-cache-limit-options")
                .is_none(),
            "Cover cache card must not show a size limit selector"
        );
        assert!(
            window
                .try_find("settings-cover-cache-limit-custom")
                .is_none()
        );
        assert!(
            window.try_find("settings-cover-cache-usage").is_none(),
            "Cover cache card must not show a cap/progress bar"
        );
    })
    .unwrap();
    cx.update(|cx| {
        let pb = &boot.state.read(cx).settings().playback;
        assert_eq!(pb.cache_limit_bytes, Some(1024 * 1024 * 1024));
    });

    reveal_settings_target(cx, &boot, "settings-clear-cache");
    click(cx, &boot, "settings-clear-cache");
    reveal_settings_target(cx, &boot, "settings-clear-cover-cache");
    click(cx, &boot, "settings-clear-cover-cache");
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let pb = &boot.dialog.read(cx).playback_control;
        !pb.clearing_cache && !pb.clearing_cover
    })
    .await;
    cx.update(|cx| {
        let state = boot.state.read(cx);
        for expected in [
            state.t("settings.playback.cleared"),
            state.t("settings.playback.coverCacheCleared"),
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
    open_tab(cx, &boot, SettingsTab::PlaybackControl);
    reveal_settings_target(cx, &boot, "settings-cache-limit-unlimited");
    click(cx, &boot, "settings-cache-limit-unlimited");
    wait_for_player_idle(cx, &boot.state);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let pb = &boot.dialog.read(cx).playback_control;
        pb.seen_limits.is_some_and(|(audio, _)| audio.is_none())
            && matches!(&pb.cache, Probe::Ready(cache) if cache.limit_bytes == 0)
    })
    .await;
    cx.executor().advance_clock(Duration::from_millis(250));
    reveal_settings_target(cx, &boot, "settings-cache-usage");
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
            let mut playback = state.settings().playback.clone();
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
        let pb = &boot.dialog.read(cx).playback_control;
        pb.seen_limits.is_some_and(|(audio, _)| audio == Some(0))
            && matches!(&pb.cache, Probe::Ready(cache) if cache.limit_bytes == 0)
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
    reveal_settings_target(cx, &boot, "about-export-diagnostics-choose");
    let choose = label_of(cx, boot.window, "about-export-diagnostics-choose");
    assert_eq!(choose, t(Locale::EnUs, "library.transcode.chooseFolder"));
    reveal_settings_target(cx, &boot, "about-reveal-logs-dir");
    assert_eq!(
        label_of(cx, boot.window, "about-reveal-data-dir"),
        open_directory_label(Locale::EnUs)
    );
    assert_eq!(
        label_of(cx, boot.window, "about-reveal-logs-dir"),
        open_directory_label(Locale::EnUs)
    );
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
        assert!(window.try_find("about-shortcuts-card").is_some());
        assert!(window.try_find("about-licence-ffmpeg-status").is_some());
        let privacy_copy = t(Locale::EnUs, "settings.about.diagnostics.privacy");
        let all_texts: Vec<String> = gpui_kit::base::test_support::texts(window)
            .into_iter()
            .map(|item| item.text().to_owned())
            .collect();
        assert!(
            !all_texts.iter().any(|txt| txt.contains(privacy_copy)),
            "About page must not show the removed recessed privacy paragraph"
        );
    })
    .unwrap();
    let app_info = cx.update(|cx| boot.state.read(cx).app().app_info());
    let app_version = app_info.app_version.clone();
    let expected_platform = app_info.platform_display();
    reveal_settings_target(cx, &boot, "about-app-version");
    cx.update_window(boot.window, |_, window, _| {
        let version = |id: &str| painted_text(window, &format!("{id}-value")).join("");
        assert_eq!(version("about-app-version"), app_version);
        assert!(!version("about-rust-version").is_empty());
        assert!(version("about-gpui-kit-version").contains("1.0.0"));
        assert!(version("about-rig-version").contains("0.47.2"));
        assert!(!version("about-taglib-version").is_empty());
        assert!(!version("about-sqlite-version").is_empty());
        assert_eq!(version("about-platform"), expected_platform);
        assert_eq!(
            painted_text(window, "about-rust-version-label").join(""),
            "Rust"
        );
    })
    .unwrap();
    reveal_settings_target(cx, &boot, "about-log-stats");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.find("about-log-stats").visible());
        assert!(!painted_text(window, "about-log-files").is_empty());
        assert!(!painted_text(window, "about-log-size").is_empty());
        assert!(!painted_text(window, "about-log-retention").is_empty());
    })
    .unwrap();
    // Platform-pruned MonoKbd shortcuts: macOS shows Hide / Hide Others / Minimize; Win32/Linux prune them.
    with_settings(cx, &boot, |view, _, cx| {
        view.about.test_platform = Some(SupportedPlatform::Darwin);
        cx.notify();
    });
    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("about-shortcut-hide").is_some());
        assert!(window.try_find("about-shortcut-hide-others").is_some());
        assert!(window.try_find("about-shortcut-minimize").is_some());
        assert!(window.try_find("about-shortcut-play-pause").is_some());
    })
    .unwrap();
    for non_mac in [SupportedPlatform::Win32, SupportedPlatform::Linux] {
        with_settings(cx, &boot, |view, _, cx| {
            view.about.test_platform = Some(non_mac);
            cx.notify();
        });
        render(cx, boot.window);
        cx.update_window(boot.window, |_, window, _| {
            assert!(window.try_find("about-shortcut-hide").is_none());
            assert!(window.try_find("about-shortcut-hide-others").is_none());
            assert!(window.try_find("about-shortcut-minimize").is_none());
            assert!(window.try_find("about-shortcut-play-pause").is_some());
        })
        .unwrap();
    }
    with_settings(cx, &boot, |view, _, cx| {
        view.about.test_platform = None;
        cx.notify();
    });
    let toasts_before_copy = cx.update(|cx| boot.state.read(cx).toasts().len());
    let expected_dirs = cx.update(|cx| {
        let app = boot.state.read(cx).app();
        [
            ("about-data-dir", app.data_dir().display().to_string()),
            ("about-logs-dir", app.logs_dir().display().to_string()),
        ]
    });
    for (id, expected_path) in expected_dirs {
        reveal_settings_target(cx, &boot, &format!("{id}-copy"));
        click(cx, &boot, &format!("{id}-copy"));
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(expected_path.as_str())
        );
    }
    assert_eq!(
        cx.update(|cx| boot.state.read(cx).toasts().len()),
        toasts_before_copy,
        "MonoClipboard copy buttons must not emit toasts"
    );
    reveal_settings_target(cx, &boot, "about-log-level-debug");
    click(cx, &boot, "about-log-level-debug");
    cx.update(|cx| {
        assert_eq!(
            boot.state.read(cx).settings().diagnostics.log_level,
            rv_core::LogLevel::Debug
        );
        assert!(boot.state.read(cx).app().logs_status().unwrap().file_count >= 2);
    });
    click(cx, &boot, "about-log-level-info");
    reveal_settings_target(cx, &boot, "about-export-diagnostics");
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
    open_tab(cx, &boot, SettingsTab::PlaybackControl);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        matches!(boot.dialog.read(cx).playback_control.cache, Probe::Ready(_))
    })
    .await;
    reveal_settings_target(cx, &boot, "settings-cache-status");
    let cache = label_of(cx, boot.window, "settings-cache-status");
    assert!(cache.contains("Size:"), "{cache}");
    reveal_settings_target(cx, &boot, "settings-clear-cache");
    click(cx, &boot, "settings-clear-cache");
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-clear-cache").disabled(), Some(true));
    })
    .unwrap();
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        !boot.dialog.read(cx).playback_control.clearing_cache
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
    reveal_settings_target(cx, &boot, "about-export-diagnostics");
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
    reveal_settings_target(cx, &boot, "about-export-diagnostics");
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
    reveal_settings_target(cx, &boot, "about-export-diagnostics");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("diagnostics-export-status").is_none());
        assert_eq!(window.find("about-export-diagnostics").disabled(), None);
    })
    .unwrap();

    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.set_locale(Locale::Ar, cx));
        boot.state.update(cx, |state, cx| {
            state.open_settings(SettingsTab::Appearance, cx)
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
    open_tab(cx, &boot, SettingsTab::Appearance);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("settings-locale-trigger").bounds().size.height,
            px(28.)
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
async fn settings_keyboard_search_focus_trap_breadcrumb_and_license_disclosure(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    click(cx, &boot, "behind-settings");
    open_tab(cx, &boot, SettingsTab::Appearance);
    cx.update_window(boot.window, |_, window, cx| {
        let settings: ElementSnapshot = window.find("settings-dialog");
        assert_eq!(settings.role(), Some(Role::Dialog));
        assert_eq!(
            window.find("settings-dialog-layout").description(),
            Some(t(Locale::EnUs, "settings.description"))
        );
        assert_eq!(settings.bounds().size, size(px(1040.), px(700.)));
        // 3-level breadcrumb on root page: Settings > System Settings > Appearance & Language
        assert!(window.find("settings-breadcrumb-root").visible());
        assert!(window.find("settings-breadcrumb-group").visible());
        assert!(window.find("settings-breadcrumb-section").visible());
        assert!(window.try_find("settings-breadcrumb-item").is_none());

        let panel = window.find("settings-content-scroll");
        assert_eq!(panel.role(), Some(Role::TabPanel));
        assert_eq!(
            panel.label(),
            window.find("settings-tab-appearance").label()
        );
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
        assert_eq!(
            window.find("settings-tab-playback-control").focused(),
            Some(true)
        );
        assert_eq!(
            boot.state.read(cx).settings_tab(),
            SettingsTab::PlaybackControl
        );
        window.press("down", cx);
        assert_eq!(window.find("settings-tab-decoding").focused(), Some(true));
        assert_eq!(boot.state.read(cx).settings_tab(), SettingsTab::Decoding);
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
        assert_eq!(window.find("settings-tab-decoding").focused(), Some(true));
        window.press("home", cx);
        assert_eq!(boot.state.read(cx).settings_tab(), SettingsTab::Appearance);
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
    type_into(cx, boot.window, "settings-search-input", "seamless");
    cx.update_window(boot.window, |_, window, _| {
        for id in [
            "settings-search-result-playback",
            "settings-search-result-seamless",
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
    with_settings(cx, &boot, |view, _, _| assert_eq!(view.search_cursor, 1));
    press(cx, &boot, "enter");
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(
            window.find("settings-tab-playback-control").selected(),
            Some(true)
        );
        assert_eq!(
            window.find("settings-tab-playback-control").focused(),
            Some(true)
        );
        // 4-level breadcrumb appears for highlighted leaf item, and clicking section crumb returns to 3-level!
        assert!(window.find("settings-breadcrumb-item").visible());
    })
    .unwrap();
    with_settings(cx, &boot, |view, _, _| {
        assert_eq!(view.highlighted_item.as_deref(), Some("seamless"))
    });
    click(cx, &boot, "settings-breadcrumb-section");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("settings-breadcrumb-item").is_none());
    })
    .unwrap();
    // Level 1 and Level 2 ancestors are also clickable: on Level 4 they return to Level 3.
    with_settings(cx, &boot, |view, _, cx| {
        view.highlighted_item = Some("seamless".into());
        cx.notify();
    });
    render(cx, boot.window);
    click(cx, &boot, "settings-breadcrumb-group");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("settings-breadcrumb-item").is_none());
    })
    .unwrap();
    with_settings(cx, &boot, |view, _, cx| {
        view.highlighted_item = Some("seamless".into());
        cx.notify();
    });
    render(cx, boot.window);
    click(cx, &boot, "settings-breadcrumb-root");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("settings-breadcrumb-item").is_none());
    })
    .unwrap();
    // On Level 3, clicking root crumb returns to Appearance.
    click(cx, &boot, "settings-breadcrumb-root");
    cx.update(|cx| {
        assert_eq!(boot.state.read(cx).settings_tab(), SettingsTab::Appearance);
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

    open_tab(cx, &boot, SettingsTab::PlaybackControl);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let pb = &boot.dialog.read(cx).playback_control;
        matches!(pb.cache, Probe::Failed(_)) && matches!(pb.cover, Probe::Failed(_))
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
        !boot.dialog.read(cx).playback_control.clearing_cover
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
        matches!(boot.dialog.read(cx).playback_control.cover, Probe::Ready(_))
    })
    .await;
    assert!(label_of(cx, boot.window, "settings-cover-cache-status").contains("Entrées : 0"));
    scroll_to_bottom(cx, &boot, "settings-content-scroll");
    click(cx, &boot, "settings-clear-cover-cache");
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        !boot.dialog.read(cx).playback_control.clearing_cover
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
    reveal_settings_target(cx, &boot, "about-data-dir-copy");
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
    reveal_settings_target(cx, &boot, "about-reveal-logs-dir");
    click(cx, &boot, "about-reveal-logs-dir");
    assert_eq!(boot.hooks.log().revealed_paths.last(), Some(&logs_dir));
    reveal_settings_target(cx, &boot, "about-info-error-retry");
    click(cx, &boot, "about-info-error-retry");
    reveal_settings_target(cx, &boot, "about-logs-error-retry");
    click(cx, &boot, "about-logs-error-retry");
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let about = &boot.dialog.read(cx).about;
        matches!(about.info, Probe::Ready(_)) && matches!(about.logs, Probe::Ready(_))
    })
    .await;
    reveal_settings_target(cx, &boot, "about-app-version");
    cx.update_window(boot.window, |_, window, _| {
        assert!(!painted_text(window, "about-app-version-value").is_empty());
    })
    .unwrap();
    reveal_settings_target(cx, &boot, "about-log-size");
    cx.update_window(boot.window, |_, window, _| {
        assert!(!painted_text(window, "about-log-size").is_empty());
    })
    .unwrap();

    let (release, gate) = futures::channel::oneshot::channel();
    with_settings(cx, &boot, |view, _, _| view.about.export_gate = Some(gate));
    reveal_settings_target(cx, &boot, "about-export-diagnostics");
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
    reveal_settings_target(cx, &boot, "about-export-diagnostics");
    click(cx, &boot, "about-export-diagnostics");
    with_settings(cx, &boot, |view, _, cx| {
        view.about.open_licence = Some("taglib");
        assert!(view.about.exporting);
        cx.notify();
    });
    open_tab(cx, &boot, SettingsTab::Appearance);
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
    reveal_settings_target(cx, &boot, "about-export-diagnostics");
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
async fn decoding_tab_all_four_format_groups_default_auto_and_persist(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::Decoding);
    for locale in SUPPORTED_LOCALES {
        let copy = t(locale, "settings.playback.decoderAutoFallback");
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

    cx.update_window(boot.window, |_, window, cx| {
        let prefs = boot.state.read(cx).settings().playback.decoder_preferences;
        assert_eq!(prefs.lossless_pcm, DecoderEnginePreference::Auto);
        assert_eq!(prefs.uncompressed_pcm, DecoderEnginePreference::Auto);
        assert_eq!(prefs.dsd_audio, DsdDecoderPreference::Auto);
        assert_eq!(prefs.lossy_audio, DecoderEnginePreference::Auto);
        assert!(window.find("settings-decoder-lossless").visible());
        assert!(window.find("settings-decoder-uncompressed").visible());
        assert!(window.find("settings-decoder-dsd-select").visible());
        assert!(window.find("settings-sacd-area-card").visible());
        assert_eq!(
            window
                .within("settings-sacd-area-card")
                .find_all_by_role(Role::RadioButton)
                .len(),
            3
        );
        assert!(window.find("settings-decoder-lossy").visible());
        assert!(
            window.try_find("settings-mqa-mode").is_none(),
            "MQA passthrough belongs in OutputDevice Card 3, not Decoding"
        );
        assert!(
            window
                .within("settings-decoding-engines-card")
                .find("settings-decoder-auto-fallback")
                .visible(),
            "decoder-auto-fallback must live inside the decoder engines card"
        );
    })
    .unwrap();

    reveal_settings_target(cx, &boot, "settings-sacd-area-option-prefer-multichannel");
    click(cx, &boot, "settings-sacd-area-option-prefer-multichannel");
    reveal_settings_target(cx, &boot, "settings-decoder-auto-hdcd");
    click(cx, &boot, "settings-decoder-auto-hdcd");
    reveal_settings_target(cx, &boot, "settings-decoder-auto-deemphasis");
    click(cx, &boot, "settings-decoder-auto-deemphasis");

    wait_for_player_idle(cx, &boot.state);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let s = boot.state.read(cx).app().get_settings().unwrap();
        s.library.sacd_area_preference == SacdAreaPreference::PreferMultichannel
            && !s.playback.decoder_preferences.auto_hdcd_expand
            && !s.playback.decoder_preferences.auto_cd_deemphasis
    })
    .await;
}

#[gpui_kit::test]
async fn output_devices_tab_reconnects_persists_and_prunes_by_capabilities(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::OutputDevice);

    let usb_dac = rv_core::AudioOutputDeviceInfo {
        id: "usb-dac-1".into(),
        name: "Studio USB DAC".into(),
        is_system_default: false,
        default_sample_rate: Some(96_000),
        default_channels: Some(2),
        default_sample_format: Some("S24".into()),
        supported_exclusive_rates: vec![44_100, 48_000, 96_000],
        supported_bit_depths: vec![16, 24],
        max_channels: Some(2),
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        supports_hardware_volume: true,
        busy_by_sound_server: false,
    };
    let studio_monitors = rv_core::AudioOutputDeviceInfo {
        id: "monitor-out".into(),
        name: "Studio Monitors".into(),
        is_system_default: false,
        default_sample_rate: Some(48_000),
        default_channels: Some(2),
        default_sample_format: Some("F32".into()),
        supported_exclusive_rates: vec![44_100, 48_000],
        supported_bit_depths: vec![16, 24, 32],
        max_channels: Some(2),
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        supports_hardware_volume: false,
        busy_by_sound_server: false,
    };
    let alsa_surround_dac = rv_core::AudioOutputDeviceInfo {
        id: "hw:CARD=DAC,DEV=0".into(),
        name: "ALSA 5.1 Direct DAC".into(),
        is_system_default: false,
        default_sample_rate: Some(96_000),
        default_channels: Some(6),
        default_sample_format: Some("S24".into()),
        supported_exclusive_rates: vec![44_100, 48_000, 96_000],
        supported_bit_depths: vec![16, 24],
        max_channels: Some(6),
        supports_exclusive: true,
        supports_dop: true,
        supports_native_dsd: false,
        supports_hardware_volume: true,
        busy_by_sound_server: false,
    };

    // Zero DSP controls on OutputDevice page; 3 cards cleanly split; MQA disabled in Shared mode.
    cx.update_window(boot.window, |_, window, _| {
        assert!(
            window
                .try_find("settings-resampler-phase-minimum")
                .is_none()
        );
        assert!(window.find("settings-output-device-select").visible());
        assert!(window.find("settings-output-device-refresh").visible());
        assert!(window.try_find("settings-output-driver-card").is_some());
        assert!(
            window
                .try_find("settings-output-limits-volume-card")
                .is_some()
        );
        assert!(window.try_find("settings-output-dsd-quant-card").is_some());
        assert_eq!(window.find("settings-mqa-mode").disabled(), Some(true));
    })
    .unwrap();

    with_settings(cx, &boot, |view, _, cx| {
        view.output_devices.test_output_devices = Some(Vec::new());
        view.output_devices.reload_devices(&view.state, cx);
        cx.notify();
    });
    cx.update(|cx| {
        let mut next = boot.state.read(cx).settings().playback.clone();
        next.output_device_id = Some(usb_dac.id.clone());
        boot.state.update(cx, |state, cx| {
            state.patch_settings(
                SettingsPatch {
                    playback: Some(Some(next)),
                    ..SettingsPatch::default()
                },
                cx,
            );
        });
    });
    wait_for_player_idle(cx, &boot.state);
    reveal_settings_target(cx, &boot, "settings-output-device-refresh");
    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, _| {
        assert!(
            window
                .find("settings-output-device-disconnected-badge")
                .visible()
        );
    })
    .unwrap();

    with_settings(cx, &boot, |view, _, _| {
        view.output_devices.test_output_devices = Some(vec![
            usb_dac.clone(),
            studio_monitors.clone(),
            alsa_surround_dac.clone(),
        ]);
    });
    click(cx, &boot, "settings-output-device-refresh");
    click(cx, &boot, "settings-output-device-select");
    cx.update_window(boot.window, |_, window, _| {
        let hw_badge = window.find("settings-output-device-option-2-badge");
        assert!(hw_badge.visible());
        assert_eq!(hw_badge.label(), Some("hw:"));
    })
    .unwrap();
    click(cx, &boot, "settings-output-device-option-1");

    // 2-channel Studio Monitors (!supports_hardware_volume): hardware volume & multichannel passthrough disabled.
    reveal_settings_target(cx, &boot, "settings-volume-mode-select");
    click(cx, &boot, "settings-volume-mode-select");
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(
            window.find("settings-volume-mode-hardware").disabled(),
            Some(true)
        );
    })
    .unwrap();
    press(cx, &boot, "escape");

    reveal_settings_target(cx, &boot, "settings-multichannel-policy-select");
    click(cx, &boot, "settings-multichannel-policy-select");
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(
            window
                .find("settings-multichannel-policy-option-passthrough")
                .disabled(),
            Some(true)
        );
    })
    .unwrap();
    press(cx, &boot, "escape");

    // Switch to 6-channel ALSA hw: DAC to test passthrough, bit-depth segmented tabs, bit-perfect, and MQA.
    reveal_settings_target(cx, &boot, "settings-output-device-select");
    click(cx, &boot, "settings-output-device-select");
    click(cx, &boot, "settings-output-device-option-2");

    reveal_settings_target(cx, &boot, "settings-max-bit-depth-24");
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(
            window
                .within("settings-max-bit-depth-options")
                .find_all_by_role(Role::Tab)
                .len(),
            4
        );
    })
    .unwrap();
    click(cx, &boot, "settings-max-bit-depth-24");

    reveal_settings_target(cx, &boot, "settings-dither-shibata");
    click(cx, &boot, "settings-dither-shibata");
    reveal_settings_target(cx, &boot, "settings-output-access-bit-perfect");
    click(cx, &boot, "settings-output-access-bit-perfect");

    // Bit-perfect disables Software64Bit in volume-mode select and enables MQA passthrough.
    reveal_settings_target(cx, &boot, "settings-volume-mode-select");
    click(cx, &boot, "settings-volume-mode-select");
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(
            window.find("settings-volume-mode-software").disabled(),
            Some(true)
        );
    })
    .unwrap();
    press(cx, &boot, "escape");

    reveal_settings_target(cx, &boot, "settings-dsd-transport-dop");
    click(cx, &boot, "settings-dsd-transport-dop");
    // MQA defaults to `true` and unlocks in Bit-Perfect mode; verify toggle false -> true works.
    reveal_settings_target(cx, &boot, "settings-mqa-mode");
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(window.find("settings-mqa-mode").disabled(), None);
        assert_eq!(window.find("settings-mqa-mode").checked(), Some(true));
    })
    .unwrap();
    click(cx, &boot, "settings-mqa-mode");
    cx.update(|cx| {
        assert!(!boot.state.read(cx).settings().playback.mqa_passthrough);
    });
    click(cx, &boot, "settings-mqa-mode");
    reveal_settings_target(cx, &boot, "settings-dac-delay-select");
    click(cx, &boot, "settings-dac-delay-select");
    click(cx, &boot, "settings-dac-delay-option-250");
    reveal_settings_target(cx, &boot, "settings-multichannel-policy-select");
    click(cx, &boot, "settings-multichannel-policy-select");
    click(cx, &boot, "settings-multichannel-policy-option-passthrough");

    wait_for_player_idle(cx, &boot.state);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        let saved = boot.state.read(cx).app().get_settings().unwrap().playback;
        saved.output_device_id.as_deref() == Some("hw:CARD=DAC,DEV=0")
            && saved.output_access_mode == OutputAccessMode::ExclusiveBitPerfect
            && saved.max_hardware_bit_depth == MaxHardwareBitDepth::Bit24
            && saved.dsd_transport_mode == DsdTransportMode::DopOnly
            && saved.mqa_passthrough
            && saved.dac_rate_switch_delay_ms == 250
            && saved.multichannel_policy == MultichannelOutputPolicy::MultichannelPassthrough
            && saved.dither_mode == DitherMode::Shibata
    })
    .await;

    // AppCapabilities pruning & MQA search routing.
    let mut mac_caps = AppCapabilities::mock_darwin();
    mac_caps.audio_output.supports_wasapi_transport_choice = false;
    assert!(
        filter_settings_search_entries("mqa", Locale::EnUs, &mac_caps, &[])
            .iter()
            .any(|e| e.id == "mqa-passthrough" && e.section == SettingsTab::OutputDevice),
        "MQA search hit must route to SettingsTab::OutputDevice"
    );
    assert!(
        filter_settings_search_entries("wasapi", Locale::EnUs, &mac_caps, &[]).is_empty(),
        "Darwin search index must prune WASAPI-only entry"
    );
    let mut win_caps = AppCapabilities::mock_win32();
    win_caps.audio_output.supports_wasapi_transport_choice = true;
    assert!(
        filter_settings_search_entries("wasapi", Locale::EnUs, &win_caps, &[])
            .iter()
            .any(|e| e.id == "wasapi-transport"),
        "Win32 search index must expose WASAPI transport entry"
    );
}

#[gpui_kit::test]
async fn proxy_tab_three_modes_custom_fields_and_no_legacy_scope_card(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::Proxy);
    cx.update_window(boot.window, |_, window, cx| {
        // Default mode is System; no "出厂默认" badge and no "全局代理自动适用范围" card.
        assert_eq!(
            boot.state.read(cx).settings().proxy,
            NetworkProxySettings::System
        );
        assert!(window.find("settings-proxy-mode-options").visible());
        assert!(window.find("settings-proxy-system-status").visible());
        assert!(window.try_find("settings-proxy-direct-status").is_none());
        assert!(window.try_find("settings-proxy-host").is_none());
        let all_texts: Vec<String> = gpui_kit::base::test_support::texts(window)
            .into_iter()
            .map(|t| t.text().to_owned())
            .collect();
        for forbidden in ["出厂默认", "全局代理自动适用范围", "Factory default"] {
            assert!(
                !all_texts.iter().any(|s| s.contains(forbidden)),
                "Proxy page must not contain {forbidden:?}"
            );
        }
    })
    .unwrap();

    click(cx, &boot, "settings-proxy-mode-direct");
    cx.run_until_parked();
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.find("settings-proxy-direct-status").visible());
        assert!(window.try_find("settings-proxy-system-status").is_none());
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(
            boot.state.read(cx).app().get_settings().unwrap().proxy,
            NetworkProxySettings::Direct
        );
    });

    click(cx, &boot, "settings-proxy-mode-custom");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("settings-proxy-system-status").is_none());
        assert!(window.try_find("settings-proxy-direct-status").is_none());
        assert!(window.try_find("settings-proxy-auth-card").is_some());
        assert!(window.try_find("settings-proxy-bypass-card").is_some());
        assert!(window.try_find("settings-proxy-save").is_some());
    })
    .unwrap();
    click(cx, &boot, "settings-proxy-protocol-socks5");
    type_into(cx, boot.window, "settings-proxy-host", "127.0.0.1");
    press(cx, &boot, "enter");
    cx.run_until_parked();
    cx.update(
        |cx| match boot.state.read(cx).app().get_settings().unwrap().proxy {
            NetworkProxySettings::Custom(cfg) => {
                assert_eq!(cfg.protocol, CustomProxyProtocol::Socks5);
                assert!(cfg.host.contains("127.0.0.1"));
            }
            other => panic!("expected Custom proxy, got {other:?}"),
        },
    );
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
                SettingsTab::Appearance,
                SettingsTab::PlaybackControl,
                SettingsTab::Decoding,
                SettingsTab::OutputDevice,
                SettingsTab::Proxy,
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
                        px(196.)
                    );
                    assert_eq!(window.find("settings-header").bounds().size.height, px(44.));
                    let control = match tab {
                        SettingsTab::Appearance => "settings-locale-trigger",
                        SettingsTab::PlaybackControl => "settings-seamless-card",
                        SettingsTab::Decoding => "settings-decoder-lossless",
                        SettingsTab::OutputDevice => "settings-output-device-select",
                        _ => "settings-proxy-mode-options",
                    };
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
    let caps = AppCapabilities::mock_darwin();
    assert!(filter_settings_search_entries("   ", Locale::EnUs, &caps, &[]).is_empty());
    let theme = filter_settings_search_entries("theme", Locale::EnUs, &caps, &[]);
    assert!(theme.iter().any(|entry| entry.id == "theme"));
    let arabic = filter_settings_search_entries("العربية", Locale::EnUs, &caps, &[]);
    assert!(arabic.iter().any(|entry| entry.id == "language"));
    let localized = filter_settings_search_entries(
        &t(Locale::ZhHans, "settings.seamless.title").to_lowercase(),
        Locale::ZhHans,
        &caps,
        &[],
    );
    assert!(localized.iter().any(|entry| entry.item_id == "seamless"));
}

#[gpui_kit::test]
fn semantic_surfaces_paint_once_and_only_errors_announce_alerts(cx: &mut TestAppContext) {
    use gpui_kit::prelude::*;
    use gpui_kit::{Context, IntoElement, Window};
    use rv_components::{AlertBanner, AlertTone, BadgeVariant, StatusBadge};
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
            rv_components::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                preference,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, preference, false);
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
fn appearance_tab_switches_all_four_archival_themes_and_persists(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::Appearance);
    cx.update_window(boot.window, |_, window, _| {
        let radios = window
            .within("settings-color-theme-grid")
            .find_all_by_role(Role::RadioButton);
        assert_eq!(radios.len(), ColorThemeId::ALL.len());
        assert_eq!(radios.len(), 4);
        assert!(window.find("settings-color-theme-default-badge").visible());
        assert_eq!(
            window.find("settings-color-theme-archival-stone").checked(),
            Some(true)
        );
    })
    .unwrap();

    for id in ColorThemeId::ALL
        .into_iter()
        .skip(1)
        .chain(std::iter::once(ColorThemeId::ArchivalStone))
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
                cx.shell_theme().accent_fill,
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

    reveal_settings_target(cx, &boot, "settings-color-theme-prussian-titanium");
    click(cx, &boot, "settings-color-theme-prussian-titanium");
    cx.run_until_parked();
    let reset = cx.update(|cx| {
        let app = boot.state.read(cx).app().clone();
        app.reset_settings(&rv_core::SettingsResetParams {
            keys: SettingsKey::ALL.to_vec(),
        })
        .unwrap()
    });
    assert_eq!(reset.settings.color_theme, ColorThemeId::ArchivalStone);
}

#[gpui_kit::test]
fn appearance_tab_switches_all_four_ui_font_sizes_and_persists(cx: &mut TestAppContext) {
    let caps = AppCapabilities::mock_darwin();
    let hits = filter_settings_search_entries("font-size", Locale::EnUs, &caps, &[]);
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
            filter_settings_search_entries(label, Locale::EnUs, &caps, &[])
                .iter()
                .any(|entry| entry.id == "font-size"),
            "option label {label:?} must find font-size"
        );
    }
    let zh = t(Locale::ZhHans, "settings.appearance.fontSize");
    assert!(
        filter_settings_search_entries(zh, Locale::ZhHans, &caps, &[])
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
            assert_eq!(cx.shell_theme().font_size, px(size.rem_size_px()));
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

    click(cx, &boot, "settings-font-size-default");
    cx.run_until_parked();
    render(cx, boot.window);
    cx.update(|cx| {
        let state = boot.state.read(cx);
        assert_eq!(state.ui_font_size(), UiFontSize::Default);
        assert_eq!(
            cx.shell_theme().font_size,
            px(UiFontSize::Default.rem_size_px())
        );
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
        color_theme: Some(Some(ColorThemeId::WalnutBrass)),
        theme: Some(Some(ThemePreference::System)),
        ..SettingsPatch::default()
    })
    .unwrap();

    let state = cx.update(|cx| {
        rv_components::init(cx);
        cx.set_reduce_motion(true);
        cx.new(|cx| WorkbenchState::new_with_library_loading(Arc::clone(&app), runtime, true, cx))
    });
    cx.update(|cx| {
        let snap = state.read(cx);
        let expected_light =
            theme::MonoTheme::resolve(ColorThemeId::WalnutBrass, ThemePreference::System, false);
        assert_eq!(snap.color_theme(), ColorThemeId::WalnutBrass);
        assert_eq!(snap.mono_theme(), expected_light);
        assert!(!snap.is_dark());
        assert!(!cx.shell_theme().is_dark);
        assert!(theme::hsla_near(
            cx.shell_theme().accent_fill,
            expected_light.accent_fill
        ));
    });

    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_system_dark(true, cx));
        let snap = state.read(cx);
        let expected_dark =
            theme::MonoTheme::resolve(ColorThemeId::WalnutBrass, ThemePreference::System, true);
        assert_eq!(snap.color_theme(), ColorThemeId::WalnutBrass);
        assert_eq!(snap.mono_theme(), expected_dark);
        assert!(snap.is_dark());
        assert!(cx.shell_theme().is_dark);
    });

    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_system_dark(false, cx));
        let snap = state.read(cx);
        assert_eq!(snap.color_theme(), ColorThemeId::WalnutBrass);
        assert!(!snap.is_dark());
        assert!(!cx.shell_theme().is_dark);
    });
}

#[gpui_kit::test]
fn appearance_tab_search_and_rtl_narrow_layout_containment(cx: &mut TestAppContext) {
    use crate::ui_tree_audit::{
        assert_no_unexpected_text_overlap, assert_subtree_contained, assert_visible_not_clipped,
    };

    let boot = boot(cx);
    open_tab(cx, &boot, SettingsTab::About);

    type_into(cx, boot.window, "settings-search-input", "Walnut");
    press(cx, &boot, "enter");
    cx.update(|cx| {
        assert_eq!(boot.state.read(cx).settings_tab(), SettingsTab::Appearance);
    });
    with_settings(cx, &boot, |view, _, _| {
        assert_eq!(
            view.highlighted_item.as_deref(),
            Some("color-theme-walnut-brass")
        );
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("settings-color-theme-walnut-brass").visible());
        let theme = boot.state.read(cx).mono_theme();
        let header_bounds = window
            .find("settings-appearance-themes")
            .bounds()
            .scale(window.scale_factor());
        let quads = painted_quads(window);
        assert!(
            quads.iter().any(|quad| {
                quad.bounds == header_bounds && quad.background == theme.accent_soft.into()
            }),
            "matched theme section header must paint accent_soft fill"
        );
    })
    .unwrap();

    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.set_locale(Locale::ZhHans, cx));
    });
    render(cx, boot.window);
    let zh_prussian = color_theme_label(Locale::ZhHans, ColorThemeId::PrussianTitanium);
    type_into(cx, boot.window, "settings-search-input", zh_prussian);
    press(cx, &boot, "enter");
    cx.update(|cx| {
        assert_eq!(boot.state.read(cx).settings_tab(), SettingsTab::Appearance);
    });
    with_settings(cx, &boot, |view, _, _| {
        assert_eq!(
            view.highlighted_item.as_deref(),
            Some("color-theme-prussian-titanium")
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
                let stone = window.find("settings-color-theme-archival-stone").bounds();
                let gelatin = window.find("settings-color-theme-silver-gelatin").bounds();
                if expect_two_cols {
                    assert!(
                        (stone.origin.y - gelatin.origin.y).abs() <= px(1.),
                        "{locale:?} @ {w}x{h}: first two cards should share row: {stone:?} vs {gelatin:?}"
                    );
                    if locale == Locale::Ar {
                        assert!(
                            stone.origin.x > gelatin.origin.x,
                            "RTL 2-col must mirror first card right of second: {stone:?} vs {gelatin:?}"
                        );
                    } else {
                        assert!(
                            stone.origin.x < gelatin.origin.x,
                            "LTR 2-col must place first card left of second: {stone:?} vs {gelatin:?}"
                        );
                    }
                } else {
                    assert!(
                        gelatin.origin.y > stone.bottom() - px(1.)
                            && (stone.origin.x - gelatin.origin.x).abs() <= px(1.),
                        "{locale:?} @ {w}x{h}: narrow width must collapse to 1 column: {stone:?} vs {gelatin:?}"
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
            state.set_editing_layout(true, cx);
            let chat_tab = state.add_canvas_block("chat", cx).expect("chat block");
            let peak_tab = state
                .add_canvas_block("peak-meter", cx)
                .expect("peak-meter block");
            state.set_editing_layout(false, cx);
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
        (ColorThemeId::ArchivalStone, ThemePreference::Light),
        (ColorThemeId::ArchivalStone, ThemePreference::Dark),
        (ColorThemeId::SilverGelatin, ThemePreference::Light),
        (ColorThemeId::PrussianTitanium, ThemePreference::Dark),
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

            let quads = painted_quads(window);
            let expected_bg: gpui_kit::Background = theme.bg.into();
            let scale = window.scale_factor();
            for id in [
                "library-plugin-root".to_owned(),
                chat_block_id.clone(),
                peak_block_id.clone(),
                format!("chat-tab-pane-{chat_tab}"),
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
            // `chat-header` (`PaneHeader`) is transparent over `chat-tab-pane-*` (`theme.bg`)
            // and must not paint an off-tone interior fill quad (border strips clipped outside
            // the header center are ignored).
            let header_bounds = window.find("chat-header").bounds().scale(scale);
            let header_center = header_bounds.center();
            let off_tone_header_quads: Vec<_> = quads
                .iter()
                .filter(|quad| {
                    quad.bounds == header_bounds
                        && quad.content_mask.bounds.contains(&header_center)
                        && quad
                            .background
                            .as_solid()
                            .is_none_or(|color| color.a > 0.0 && color != theme.bg)
                })
                .map(|quad| quad.background)
                .collect();
            assert!(
                off_tone_header_quads.is_empty(),
                "chat-header painted an off-tone background in {color_theme:?}/{pref:?}: {off_tone_header_quads:?}"
            );
        })
        .unwrap();
    }
}

fn assert_visible_settings_heights(
    window: &gpui_kit::Window,
    context: &str,
    counts: &mut (usize, usize, usize, usize),
) {
    let tolerance = 1.0_f32;
    let all_snapshots = gpui_kit::base::test_support::snapshots(window);
    for el in &all_snapshots {
        if !el.visible() {
            continue;
        }
        let h = el.bounds().size.height.as_f32();
        let path_desc = el
            .path()
            .last()
            .map_or_else(|| "<unnamed>".to_owned(), |id| format!("{id:?}"));
        match el.role() {
            Some(Role::TextInput) => {
                // `gpui-base 1.0` `InputBase::semantic_owner` keeps the native `Role::TextInput`
                // on the inner `Name("input-state")` editor node while downgrading the outer
                // `InputBase` frame (`[..., frame_id, View(editor), Name("input-state")]`) to
                // presentational in raw `snapshots(window)`. Resolve the owning `InputBase` frame
                // to verify the outer `MonoInput` height and non-collapsed width.
                let target = if el
                    .path()
                    .last()
                    .is_some_and(|id| *id == gpui_kit::ElementId::Name("input-state".into()))
                {
                    let frame_path = &el.path()[..el.path().len().saturating_sub(2)];
                    let Some(frame) = all_snapshots.iter().find(|s| s.path() == frame_path) else {
                        continue;
                    };
                    if !frame.visible() {
                        continue;
                    }
                    frame
                } else {
                    el
                };
                let frame_desc = target
                    .path()
                    .last()
                    .map_or_else(|| "<unnamed>".to_owned(), |id| format!("{id:?}"));
                let frame_h = target.bounds().size.height.as_f32();
                let w = target.bounds().size.width.as_f32();
                assert!(
                    (frame_h - 28.0).abs() <= tolerance,
                    "{context}: TextInput {frame_desc} expected 28px±1px, got {frame_h}"
                );
                assert!(
                    w >= 80.0,
                    "{context}: TextInput {frame_desc} collapsed horizontally: expected width >= 80px, got {w}"
                );
                counts.0 += 1;
            }
            Some(Role::ComboBox) => {
                assert!(
                    (h - 28.0).abs() <= tolerance,
                    "{context}: ComboBox {path_desc} expected 28px±1px, got {h}"
                );
                counts.1 += 1;
            }
            Some(Role::Switch) => {
                assert!(
                    (h - 22.0).abs() <= tolerance,
                    "{context}: Switch {path_desc} expected 22px±1px, got {h}"
                );
                counts.2 += 1;
            }
            _ => {}
        }
    }
    for seg_id in [
        "settings-proxy-mode-options",
        "settings-output-access-options",
        "transcode-preset-bitrate-mode",
        "transcode-preset-output-policy",
        "transcode-preset-conflict-policy",
    ] {
        if let Some(seg) = window.try_find(seg_id)
            && seg.visible()
        {
            let h = seg.bounds().size.height.as_f32();
            assert!(
                (h - 28.0).abs() <= tolerance,
                "{context}: segmented control {seg_id} expected 28px±1px, got {h}"
            );
            counts.3 += 1;
        }
    }
}

#[gpui_kit::test]
fn all_settings_pages_enforce_uniform_control_heights(cx: &mut TestAppContext) {
    const ALL_SETTINGS_TABS: [SettingsTab; 12] = [
        SettingsTab::Appearance,
        SettingsTab::PlaybackControl,
        SettingsTab::Decoding,
        SettingsTab::OutputDevice,
        SettingsTab::Proxy,
        SettingsTab::About,
        SettingsTab::Plugin {
            plugin: "library",
            page: "presets",
        },
        SettingsTab::Plugin {
            plugin: "lyrics",
            page: "general",
        },
        SettingsTab::Plugin {
            plugin: "transcode",
            page: "presets",
        },
        SettingsTab::Plugin {
            plugin: "chat",
            page: "providers",
        },
        SettingsTab::Plugin {
            plugin: "chat",
            page: "skills",
        },
        SettingsTab::Plugin {
            plugin: "chat",
            page: "mcp",
        },
    ];

    let boot = boot(cx);
    let mut counts = (0usize, 0usize, 0usize, 0usize);

    for tab in ALL_SETTINGS_TABS {
        let label = format!("{tab:?}");
        open_tab(cx, &boot, tab);
        cx.update_window(boot.window, |_, window, _| {
            assert_visible_settings_heights(window, &label, &mut counts);
        })
        .unwrap();

        if tab == SettingsTab::Proxy {
            click(cx, &boot, "settings-proxy-mode-custom");
            cx.update_window(boot.window, |_, window, _| {
                assert_visible_settings_heights(window, "Proxy::Custom", &mut counts);
            })
            .unwrap();
            click(cx, &boot, "settings-proxy-mode-system");
        } else if matches!(
            tab,
            SettingsTab::Plugin {
                plugin: "library",
                page: "presets"
            }
        ) {
            cx.update_window(boot.window, |_, window, cx| {
                let preset_row_id = gpui_kit::base::test_support::snapshots(window)
                    .into_iter()
                    .filter(|el| el.visible())
                    .find_map(|el| {
                        el.path()
                            .last()
                            .filter(|id| format!("{id:?}").contains("library-preset-row-"))
                            .cloned()
                    });
                if let Some(row_id) = preset_row_id {
                    window.click(row_id, cx);
                    window.render_frame(cx);
                    assert_visible_settings_heights(window, "LibraryPreset::Detail", &mut counts);
                }
            })
            .unwrap();
        } else if matches!(
            tab,
            SettingsTab::Plugin {
                plugin: "transcode",
                page: "presets"
            }
        ) {
            let mut has_naming_tab = false;
            cx.update_window(boot.window, |_, window, cx| {
                let preset_row_id = gpui_kit::base::test_support::snapshots(window)
                    .into_iter()
                    .filter(|el| el.visible())
                    .find_map(|el| {
                        el.path()
                            .last()
                            .filter(|id| format!("{id:?}").contains("transcode-preset-row-"))
                            .cloned()
                    });
                if let Some(row_id) = preset_row_id {
                    window.click(row_id, cx);
                    window.render_frame(cx);
                    assert_visible_settings_heights(
                        window,
                        "TranscodePreset::Encoding",
                        &mut counts,
                    );
                    has_naming_tab = window.try_find("transcode-preset-tab-naming").is_some();
                }
            })
            .unwrap();
            if has_naming_tab {
                click(cx, &boot, "transcode-preset-tab-naming");
                cx.update_window(boot.window, |_, window, _| {
                    assert_visible_settings_heights(window, "TranscodePreset::Naming", &mut counts);
                })
                .unwrap();
            }
        }
    }

    assert!(
        counts.0 > 0 && counts.1 > 0 && counts.2 > 0 && counts.3 > 0,
        "expected non-zero inspected TextInput/ComboBox/Switch/Segmented counts across all Settings tabs, got {counts:?}"
    );

    struct WelcomeHost {
        view: gpui_kit::Entity<crate::welcome::WelcomeWalkthroughView>,
    }

    impl gpui_kit::Render for WelcomeHost {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            _: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            self.view.clone()
        }
    }

    let state_for_welcome = boot.state.clone();
    let welcome_win = cx.open_window(size(px(1280.), px(820.)), move |_, cx| {
        let view = cx.new(|cx| crate::welcome::WelcomeWalkthroughView::new(state_for_welcome, cx));
        WelcomeHost { view }
    });
    cx.update_window(welcome_win.into(), |_, window, cx| {
        window.render_frame(cx);
        let tabs = window.find("welcome-mode-tabs");
        assert!(tabs.visible(), "welcome-mode-tabs should be visible");
        let h = tabs.bounds().size.height.as_f32();
        assert!(
            (h - 28.0).abs() <= 1.0,
            "welcome-mode-tabs expected 28px±1px height, got {h}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn sacd_radio_selection_keeps_constant_bounds_and_zero_shift(cx: &mut TestAppContext) {
    use std::time::Duration;

    let boot = boot(cx);
    cx.update(|cx| cx.set_reduce_motion(false));
    open_tab(cx, &boot, SettingsTab::Decoding);
    // Settle the Settings modal entrance before recording initial SACD radio bounds.
    cx.executor().advance_clock(Duration::from_millis(300));
    render(cx, boot.window);

    let tracked_ids = [
        "settings-sacd-area-option-prefer-stereo",
        "settings-sacd-area-option-prefer-multichannel",
        "settings-sacd-area-option-import-both",
        "settings-sacd-area-card",
        "settings-decoding-mastering-card",
    ];
    let initial_bounds: Vec<_> = cx
        .update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            let bounds: Vec<_> = tracked_ids
                .iter()
                .map(|id| {
                    let el = window.find(*id);
                    assert!(el.visible(), "{id} should be visible on Decoding tab");
                    el.bounds()
                })
                .collect();
            assert_eq!(
                bounds[0].size.height, bounds[1].size.height,
                "SACD radio options must share identical height regardless of selection"
            );
            assert_eq!(
                bounds[1].size.height, bounds[2].size.height,
                "SACD radio options must share identical height regardless of selection"
            );
            bounds
        })
        .unwrap();

    click(cx, &boot, "settings-sacd-area-option-prefer-multichannel");
    for frame in 0..10 {
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            for (ix, id) in tracked_ids.iter().enumerate() {
                let current = window.find(*id).bounds();
                assert_eq!(
                    current, initial_bounds[ix],
                    "frame {frame}: {id} shifted during SACD selection transition (expected {:?}, got {current:?})",
                    initial_bounds[ix]
                );
            }
        })
        .unwrap();
    }
}
