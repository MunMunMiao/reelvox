//! Playback tab: order, volume, transcode fallback, and both caches.

use crate::state::WorkbenchState;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::component::Disableable;
use gpui_kit::component::slider::SliderState;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Entity, IntoElement, Window, div, px};
use rv_audio::CoverCacheStatus;
use rv_core::{CacheStatus, PlaybackMode, PlaybackSettings, SettingsPatch};
use rv_ui_kit::components::MonoSwitch;
use rv_ui_kit::components::badges::{BadgeVariant, StatusBadge};
use rv_ui_kit::components::{FieldRow, MonoButton, Panel, SectionHeader, ToastTone, TrackSlider};
use rv_ui_kit::components::{MonoProgress, MonoProgressSize};
use rv_ui_kit::theme::metrics;
use rv_ui_kit::theme::{MonoTheme, tabular_font_features};

use super::SettingsDialogView;
use super::chrome::Probe;
use rv_plugin_api::settings::{retry_banner, segmented_tabs_control};
use rv_ui_kit::format::{format_bytes, format_bytes_u64};

/// Width of the default-volume slider.
const VOLUME_SLIDER_W: gpui_kit::Pixels = px(196.);
const VOLUME_READOUT_W: gpui_kit::Rems = gpui_kit::rems(36. / rv_core::REM_BASE_PX);

/// Playback controls owned by the dialog.
pub(super) struct PlaybackPane {
    /// 0–100 slider. Settings store 0–1.
    pub volume: Entity<SliderState>,
    /// Live volume while the thumb is down, before it is committed to settings.
    pub volume_draft: Option<f64>,
    /// Last playback-cache snapshot.
    pub cache: Probe<CacheStatus>,
    /// Last cover-cache snapshot.
    pub cover: Probe<CoverCacheStatus>,
    /// True while the playback cache is being cleared.
    pub clearing_cache: bool,
    /// True while the cover cache is being cleared.
    pub clearing_cover: bool,
    /// Limit last applied to [`Self::cache`], so a preset change reloads status.
    pub seen_limit: Option<Option<i64>>,
}

impl PlaybackPane {
    pub(super) fn new(volume: f32, cx: &mut Context<SettingsDialogView>) -> Self {
        let volume = cx.new(|_cx| {
            SliderState::new()
                .min(0.0)
                .max(100.0)
                .step(5.0)
                .default_value(volume)
        });
        Self {
            volume,
            volume_draft: None,
            cache: Probe::Idle,
            cover: Probe::Idle,
            clearing_cache: false,
            clearing_cover: false,
            seen_limit: None,
        }
    }
}

fn mode_key(mode: PlaybackMode) -> &'static str {
    match mode {
        PlaybackMode::Sequential => "player.mode.sequential",
        PlaybackMode::RepeatAll => "player.mode.repeatAll",
        PlaybackMode::RepeatOne => "player.mode.repeatOne",
        PlaybackMode::Random => "player.mode.random",
        PlaybackMode::Shuffle => "player.mode.shuffle",
    }
}

fn mode_id(mode: PlaybackMode) -> &'static str {
    match mode {
        PlaybackMode::Sequential => "settings-playback-mode-sequential",
        PlaybackMode::RepeatAll => "settings-playback-mode-repeat-all",
        PlaybackMode::RepeatOne => "settings-playback-mode-repeat-one",
        PlaybackMode::Random => "settings-playback-mode-random",
        PlaybackMode::Shuffle => "settings-playback-mode-shuffle",
    }
}

const CACHE_PRESETS: [(&str, &str, Option<i64>); 5] = [
    (
        "settings-cache-limit-512mb",
        "settings.playback.cacheLimitOption.512mb",
        Some(512 * 1024 * 1024),
    ),
    (
        "settings-cache-limit-1gb",
        "settings.playback.cacheLimitOption.1gb",
        Some(1024 * 1024 * 1024),
    ),
    (
        "settings-cache-limit-2gb",
        "settings.playback.cacheLimitOption.2gb",
        Some(2 * 1024 * 1024 * 1024),
    ),
    (
        "settings-cache-limit-5gb",
        "settings.playback.cacheLimitOption.5gb",
        Some(5 * 1024 * 1024 * 1024),
    ),
    (
        "settings-cache-limit-unlimited",
        "settings.playback.cacheLimitOption.unlimited",
        None,
    ),
];

fn patch_playback(state: &Entity<WorkbenchState>, playback: PlaybackSettings, cx: &mut App) {
    state.update(cx, |state, cx| {
        state.patch_settings(
            SettingsPatch {
                playback: Some(Some(playback)),
                ..SettingsPatch::default()
            },
            cx,
        );
    });
}

fn refresh(view: &mut SettingsDialogView, cx: &mut Context<SettingsDialogView>) {
    if matches!(view.playback.cache, Probe::Loading) {
        return;
    }
    view.playback.seen_limit = Some(view.state.read(cx).settings().playback.cache_limit_bytes);
    view.playback.cache = Probe::Loading;
    view.playback.cover = Probe::Loading;
    let app = view.state.read(cx).app().clone();
    view.spawn_service(
        cx,
        async move {
            tokio::task::spawn_blocking(move || {
                (
                    app.playback_cache_status()
                        .map_err(|error| error.to_string()),
                    app.cover_cache_status_blocking()
                        .map_err(|error| error.to_string()),
                )
            })
            .await
            .unwrap_or_else(|error| (Err(error.to_string()), Err(error.to_string())))
        },
        |view, (cache, cover), cx| {
            view.playback.cache = cache.into();
            view.playback.cover = cover.into();
            cx.notify();
        },
    );
}

/// Rows for the Playback tab.
pub(super) fn render_rows(
    view: &mut SettingsDialogView,
    window: &mut Window,
    cx: &mut Context<SettingsDialogView>,
) -> Vec<AnyElement> {
    let playback = view.state.read(cx).settings().playback;
    if view.playback.seen_limit != Some(playback.cache_limit_bytes)
        && !view.state.read(cx).has_pending_playback_settings()
    {
        refresh(view, cx);
    }
    if view.playback.volume_draft.is_none() {
        let target = (playback.volume.clamp(0.0, 1.0) * 100.0) as f32;
        let current = view.playback.volume.read(cx).value().end();
        if (current - target).abs() > 0.01 {
            view.playback.volume.update(cx, |slider, cx| {
                slider.set_value(target, window, cx);
            });
        }
    }
    let state = view.state.clone();
    let theme = state.read(cx).mono_theme();
    let locale = state.read(cx).locale();
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
    let highlighted = view.highlighted_item.clone();
    let mark = |id: &str| highlighted.as_deref() == Some(id);
    let live_volume = view.playback.volume_draft.unwrap_or(playback.volume);
    let percent = ((live_volume.clamp(0.0, 1.0) * 100.0).round() as i64).to_string();
    let volume_label = state.read(cx).t_args(
        "settings.playback.volumeValue",
        &[("percent", percent.as_str())],
    );
    let mut rows = Vec::new();

    view.reveal_row(&view.scroll, "playback", rows.len());
    rows.push(
        SectionHeader::new(
            "settings-playback-audio",
            text("settings.playback.audioGroup"),
            theme,
        )
        .into_any_element(),
    );
    view.reveal_row(&view.scroll, "playback-mode", rows.len());
    let mode_state = state.clone();
    let modes = segmented_tabs_control(
        (
            "settings-playback-mode-options",
            text("settings.playback.mode"),
        ),
        [
            PlaybackMode::Sequential,
            PlaybackMode::RepeatAll,
            PlaybackMode::RepeatOne,
            PlaybackMode::Random,
            PlaybackMode::Shuffle,
        ]
        .map(|mode| (mode_id(mode), text(mode_key(mode)), mode)),
        playback.mode,
        &theme,
        move |mode, cx| mode_state.update(cx, |state, cx| state.set_playback_mode(mode, cx)),
    );
    rows.push(
        FieldRow::new("playback-mode", text("settings.playback.mode"), theme)
            .hint(Some(text("settings.playback.modeHint").into()))
            .highlighted(mark("playback-mode"))
            .control(modes)
            .into_any_element(),
    );

    let volume = view.playback.volume.clone();
    view.reveal_row(&view.scroll, "volume", rows.len());
    rows.push(
        FieldRow::new("volume", text("settings.playback.volume"), theme)
            .hint(Some(text("settings.playback.volumeHint").into()))
            .highlighted(mark("volume"))
            .control(
                div()
                    .id("settings-volume-slider")
                    .w(VOLUME_SLIDER_W)
                    .flex_row_dir(cx)
                    .items_center()
                    .gap_2()
                    .child(
                        TrackSlider::new(
                            "settings-volume-track",
                            &volume,
                            volume_label.clone(),
                            theme,
                        )
                        .always_show_thumb(true)
                        .flex_1(),
                    )
                    .child(
                        div()
                            .id("settings-volume-value")
                            .min_w(VOLUME_READOUT_W)
                            .flex_shrink_0()
                            .text_end(cx)
                            .font_features(tabular_font_features())
                            .text_size(metrics::FONT_SIZE_SM)
                            .text_color(theme.fg)
                            .aria_label(volume_label.clone())
                            .child(volume_label.clone())
                            .test_support(),
                    )
                    .test_support(),
            )
            .into_any_element(),
    );
    let transcode_state = state.clone();
    view.reveal_row(&view.scroll, "transcode", rows.len());
    rows.push(
        FieldRow::new("transcode", text("settings.playback.transcode"), theme)
            .hint(Some(text("settings.playback.transcodeHint").into()))
            .highlighted(mark("transcode"))
            .control(
                MonoSwitch::new("settings-transcode-fallback", theme)
                    .checked(playback.transcode_fallback)
                    .accessibility_label(text("settings.playback.transcode"))
                    .on_click(move |checked, _window, cx| {
                        let checked = *checked;
                        transcode_state.update(cx, |state, cx| {
                            let mut playback = state.settings().playback;
                            playback.transcode_fallback = checked;
                            state.patch_settings(
                                SettingsPatch {
                                    playback: Some(Some(playback)),
                                    ..SettingsPatch::default()
                                },
                                cx,
                            );
                        });
                    }),
            )
            .into_any_element(),
    );

    rows.push(
        SectionHeader::new(
            "settings-cache-section",
            text("settings.playback.cache"),
            theme,
        )
        .into_any_element(),
    );
    let custom = playback.cache_limit_bytes.filter(|bytes| {
        !CACHE_PRESETS
            .iter()
            .any(|(_, _, preset)| *preset == Some(*bytes))
    });
    view.reveal_row(&view.scroll, "cache", rows.len());
    let cache_choices = div()
        .flex_row_dir(cx)
        .items_center()
        .flex_wrap()
        .gap_1()
        .children({
            let cache_state = state.clone();
            let mut chips = vec![segmented_tabs_control(
                (
                    "settings-cache-limit-options",
                    text("settings.playback.cacheLimitOption.label"),
                ),
                CACHE_PRESETS.map(|(id, key, bytes)| (id, text(key), bytes)),
                playback.cache_limit_bytes,
                &theme,
                move |bytes, cx| {
                    let mut next = cache_state.read(cx).settings().playback;
                    next.cache_limit_bytes = bytes;
                    patch_playback(&cache_state, next, cx);
                },
            )];
            if let Some(bytes) = custom {
                let label = state.read(cx).t_args(
                    "settings.playback.cacheLimitOption.custom",
                    &[("size", &format_bytes(bytes))],
                );
                chips.push(
                    StatusBadge::new(
                        "settings-cache-limit-custom",
                        label,
                        BadgeVariant::Cue,
                        theme,
                    )
                    .into_any_element(),
                );
            }
            chips
        });
    rows.push(
        FieldRow::new(
            "cache",
            text("settings.playback.cacheLimitOption.label"),
            theme,
        )
        .hint(Some(text("settings.playback.cacheLimitOption.hint").into()))
        .highlighted(mark("cache"))
        .control(cache_choices)
        .into_any_element(),
    );

    rows.push(cache_status_rows(view, &theme, cx).into_any_element());
    let clear_state = state.clone();
    let cover_state = state.clone();
    let clearing_cache = view.playback.clearing_cache;
    let clearing_cover = view.playback.clearing_cover;
    rows.push(
        div()
            .px(metrics::SPACE_24)
            .py(metrics::SPACE_12)
            .flex_row_dir(cx)
            .flex_wrap()
            .gap_2()
            .child(
                MonoButton::new("settings-clear-cache", text("settings.playback.clearCache"))
                    .build(&theme, cx)
                    .disabled(clearing_cache)
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        if this.playback.clearing_cache {
                            return;
                        }
                        this.playback.clearing_cache = true;
                        let app = clear_state.read(cx).app().clone();
                        let clear_state = clear_state.clone();
                        this.spawn_service(
                            cx,
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    app.playback_cache_clear()
                                        .map_err(|error| error.to_string())
                                })
                                .await
                                .unwrap_or_else(|error| Err(error.to_string()))
                            },
                            move |this, result, cx| {
                                this.playback.clearing_cache = false;
                                match result {
                                    Ok(_) => {
                                        this.playback.seen_limit = None;
                                        let message =
                                            clear_state.read(cx).t("settings.playback.cleared");
                                        clear_state.update(cx, |state, cx| {
                                            state.push_toast(message, ToastTone::Ok, cx);
                                        });
                                    }
                                    Err(error) => {
                                        clear_state.update(cx, |state, cx| {
                                            state.push_toast(error, ToastTone::Err, cx);
                                        });
                                    }
                                }
                                cx.notify();
                            },
                        );
                        cx.notify();
                    })),
            )
            .child(
                MonoButton::new(
                    "settings-clear-cover-cache",
                    cover_cache_clear_label(locale),
                )
                .build(&theme, cx)
                .disabled(clearing_cover)
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    if this.playback.clearing_cover {
                        return;
                    }
                    this.playback.clearing_cover = true;
                    let app = cover_state.read(cx).app().clone();
                    let cover_state = cover_state.clone();
                    this.spawn_service(
                        cx,
                        async move {
                            tokio::task::spawn_blocking(move || {
                                app.cover_cache_clear_blocking()
                                    .map_err(|error| error.to_string())
                            })
                            .await
                            .unwrap_or_else(|error| Err(error.to_string()))
                        },
                        move |this, result, cx| {
                            this.playback.clearing_cover = false;
                            match result {
                                Ok(()) => {
                                    this.playback.seen_limit = None;
                                    let message =
                                        cover_cache_cleared(cover_state.read(cx).locale());
                                    cover_state.update(cx, |state, cx| {
                                        state.push_toast(message.to_owned(), ToastTone::Ok, cx);
                                    });
                                }
                                Err(error) => {
                                    cover_state.update(cx, |state, cx| {
                                        state.push_toast(error, ToastTone::Err, cx);
                                    });
                                }
                            }
                            cx.notify();
                        },
                    );
                    cx.notify();
                })),
            )
            .into_any_element(),
    );
    rows
}

fn cache_status_rows(
    view: &SettingsDialogView,
    theme: &MonoTheme,
    cx: &mut Context<SettingsDialogView>,
) -> impl IntoElement {
    let locale = view.state.read(cx).locale();
    let loading = rv_i18n::t(locale, "settings.playback.cacheLoading");
    let error = |id, detail: &str| {
        retry_banner(
            id,
            rv_i18n::t(locale, "settings.playback.cacheError").to_owned(),
            format!(
                "{}\n{detail}",
                rv_i18n::t(locale, "settings.playback.cacheError.body")
            ),
            rv_i18n::t(locale, "settings.retry").to_owned(),
            theme,
            cx,
            cx.listener(|view, _event, _window, cx| {
                refresh(view, cx);
                cx.notify();
            }),
        )
    };
    let status = match &view.playback.cache {
        Probe::Ready(cache) => cache_status_row(theme, &view.state, cx, *cache).into_any_element(),
        Probe::Failed(detail) => error("settings-cache-error", detail).into_any_element(),
        Probe::Idle | Probe::Loading => {
            cache_notice("settings-cache-status", loading, theme).into_any_element()
        }
    };
    let cover = match &view.playback.cover {
        Probe::Ready(cover) => cache_notice(
            "settings-cover-cache-status",
            cover_summary(locale, *cover),
            theme,
        )
        .into_any_element(),
        Probe::Failed(detail) => error("settings-cover-cache-error", detail).into_any_element(),
        Probe::Idle | Probe::Loading => {
            cache_notice("settings-cover-cache-status", loading, theme).into_any_element()
        }
    };
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .px(metrics::SPACE_24)
        .py(metrics::SPACE_12)
        .child(Panel::new(*theme).child(status).child(cover))
}

fn cache_notice(
    id: &'static str,
    message: impl Into<gpui_kit::SharedString>,
    theme: &MonoTheme,
) -> impl IntoElement {
    let message = message.into();
    div()
        .id(id)
        .font_features(tabular_font_features())
        .text_size(metrics::FONT_SIZE_SM)
        .text_color(theme.fg_2)
        .aria_label(message.clone())
        .child(message)
        .test_support()
}

fn cache_status_row(
    theme: &MonoTheme,
    state: &Entity<WorkbenchState>,
    cx: &App,
    cache: CacheStatus,
) -> impl IntoElement {
    let CacheStatus {
        bytes,
        files,
        limit_bytes: limit,
        ..
    } = cache;
    let ratio = if limit > 0 {
        (bytes as f64 / limit as f64).clamp(0.0, 1.0) as f32
    } else {
        1.0
    };
    let size_label = format_bytes(bytes);
    let files_label = files.to_string();
    let limit_label = format_bytes(limit);
    let limit_text = if limit > 0 {
        state.read(cx).t_args(
            "settings.playback.cacheLimit",
            &[("size", limit_label.as_str())],
        )
    } else {
        state.read(cx).t("settings.playback.cacheNoLimit")
    };
    let size_text = state.read(cx).t_args(
        "settings.playback.cacheBytes",
        &[("size", size_label.as_str())],
    );
    let files_text = state.read(cx).t_args(
        "settings.playback.cacheFiles",
        &[("count", files_label.as_str())],
    );
    let usage_label = state.read(cx).t("settings.playback.cacheUsageBar");
    let summary = format!("{size_text}; {files_text}; {limit_text}");
    div()
        .id("settings-cache-status")
        .font_features(tabular_font_features())
        .flex()
        .flex_col()
        .gap_1()
        .aria_label(summary)
        .child(
            div()
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg)
                .child(size_text.clone().test_text(size_text)),
        )
        .child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(files_text.clone().test_text(files_text)),
        )
        .child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(limit_text.clone().test_text(limit_text)),
        )
        .child(
            MonoProgress::new("settings-cache-usage", *theme)
                .size(MonoProgressSize::Xs)
                .value(ratio * 100.0)
                .color(theme.accent)
                .accessibility_label(usage_label)
                .w_full(),
        )
        .test_support()
}

fn cover_cache_clear_label(locale: rv_core::Locale) -> &'static str {
    rv_i18n::t(locale, "settings.playback.coverCacheClear")
}

fn cover_summary(locale: rv_core::Locale, cover: CoverCacheStatus) -> String {
    rv_i18n::t_args(
        locale,
        "settings.playback.coverCacheSummary",
        &[
            ("size", &format_bytes_u64(cover.bytes)),
            ("count", &cover.entries.to_string()),
        ],
    )
}

fn cover_cache_cleared(locale: rv_core::Locale) -> &'static str {
    rv_i18n::t(locale, "settings.playback.coverCacheCleared")
}
