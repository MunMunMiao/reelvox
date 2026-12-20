//! Playback Control tab: disconnect guard, 4-mode seamless transitions (`RadioListCard`),
//! and two independent cache management cards (playback audio cache + cover cache). Zero volume slider.

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, IntoElement, SharedString, Subscription, Window, div, px,
};
use rv_audio::CoverCacheStatus;
use rv_components::badges::{BadgeVariant, StatusBadge};
use rv_components::{
    ControlSize, FieldRow, MonoButton, MonoButtonVariant, MonoProgress, MonoProgressSize,
    MonoSwitch, RadioListCard, RadioListOption, SectionHeader, SettingsCard, SliderEvent,
    SliderState, ToastTone, TrackSlider,
};
use rv_core::{AutomixStyle, CacheStatus, Locale, PlaybackSettings, SeamlessMode, SettingsPatch};
use rv_plugin_api::settings::{retry_banner, segmented_tabs_control};
use rv_ui_kit::format::{format_bytes, format_bytes_u64};
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

use crate::state::WorkbenchState;

use super::chrome::Probe;
use super::{SettingsDialogView, settings_bottom_spacer, settings_inset_x};

const DURATION_SLIDER_W: gpui_kit::Pixels = px(196.);
const DURATION_READOUT_W: gpui_kit::Rems = gpui_kit::rems(42. / rv_core::REM_BASE_PX);
const DEFAULT_CROSSFADE_SECS: f32 = 4.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SeamlessChoice {
    Off,
    Gapless,
    Crossfade,
    Automix,
}

const AUDIO_CACHE_PRESETS: [(&str, &str, Option<i64>); 5] = [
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

pub(super) struct PlaybackControlPane {
    pub crossfade_slider: Entity<SliderState>,
    pub crossfade_draft: Option<f32>,
    pub cache: Probe<CacheStatus>,
    pub cover: Probe<CoverCacheStatus>,
    pub clearing_cache: bool,
    pub clearing_cover: bool,
    pub seen_limits: Option<(Option<i64>, Option<i64>)>,
}

impl PlaybackControlPane {
    pub(super) fn new(
        crossfade_secs: f32,
        _state: &Entity<WorkbenchState>,
        cx: &mut Context<SettingsDialogView>,
    ) -> Self {
        let clamped = crossfade_secs.clamp(1.0, 12.0);
        let crossfade_slider = cx.new(|_cx| {
            SliderState::new()
                .min(1.0)
                .max(12.0)
                .step(0.5)
                .default_value(clamped)
        });
        Self {
            crossfade_slider,
            crossfade_draft: None,
            cache: Probe::Idle,
            cover: Probe::Idle,
            clearing_cache: false,
            clearing_cover: false,
            seen_limits: None,
        }
    }

    pub(super) fn subscriptions(&self, cx: &mut Context<SettingsDialogView>) -> Vec<Subscription> {
        let sub = cx.subscribe(
            &self.crossfade_slider,
            |this, _slider, event: &SliderEvent, cx| {
                match event {
                    SliderEvent::Change(value) => {
                        let secs = value.end().clamp(1.0, 12.0);
                        this.playback_control.crossfade_draft = Some(secs);
                    }
                    SliderEvent::Release(value) => {
                        let secs = value.end().clamp(1.0, 12.0);
                        this.playback_control.crossfade_draft = None;
                        let mut next = this.state.read(cx).settings().playback.clone();
                        let keep_album = match next.seamless.mode {
                            SeamlessMode::Crossfade {
                                keep_album_gapless, ..
                            } => keep_album_gapless,
                            _ => true,
                        };
                        next.seamless.mode = SeamlessMode::Crossfade {
                            duration_secs: secs,
                            keep_album_gapless: keep_album,
                        };
                        patch_playback(&this.state, next, cx);
                    }
                }
                cx.notify();
            },
        );
        vec![sub]
    }

    pub(super) fn reset_session(&mut self) {
        self.seen_limits = None;
        self.crossfade_draft = None;
        if !matches!(self.cache, Probe::Loading) {
            self.cache = Probe::Idle;
            self.cover = Probe::Idle;
        }
    }
}

pub(super) fn patch_playback(
    state: &Entity<WorkbenchState>,
    playback: PlaybackSettings,
    cx: &mut App,
) {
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

pub(super) fn refresh_caches(view: &mut SettingsDialogView, cx: &mut Context<SettingsDialogView>) {
    if matches!(view.playback_control.cache, Probe::Loading) {
        return;
    }
    let pb = &view.state.read(cx).settings().playback;
    view.playback_control.seen_limits = Some((pb.cache_limit_bytes, pb.cover_cache_limit_bytes));
    view.playback_control.cache = Probe::Loading;
    view.playback_control.cover = Probe::Loading;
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
            view.playback_control.cache = cache.into();
            view.playback_control.cover = cover.into();
            cx.notify();
        },
    );
}

pub(super) fn render_rows(
    view: &mut SettingsDialogView,
    dialog_width: f32,
    window: &mut Window,
    cx: &mut Context<SettingsDialogView>,
) -> Vec<AnyElement> {
    let playback = view.state.read(cx).settings().playback.clone();
    let limits = (playback.cache_limit_bytes, playback.cover_cache_limit_bytes);
    if view.playback_control.seen_limits != Some(limits)
        && !view.state.read(cx).has_pending_playback_settings()
    {
        refresh_caches(view, cx);
    }
    if let SeamlessMode::Crossfade { duration_secs, .. } = playback.seamless.mode
        && view.playback_control.crossfade_draft.is_none()
    {
        let target = duration_secs.clamp(1.0, 12.0);
        let current = view
            .playback_control
            .crossfade_slider
            .read(cx)
            .value()
            .end();
        if (current - target).abs() > 0.01 {
            view.playback_control
                .crossfade_slider
                .update(cx, |slider, cx| {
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
    let mut rows = Vec::new();

    let inset_x = settings_inset_x(dialog_width);
    view.reveal_row(&view.scroll, "playback", rows.len());
    rows.push(
        SectionHeader::new(
            "settings-playback-control-header",
            text("settings.nav.playbackControl"),
            theme,
        )
        .highlighted(mark("playback"))
        .into_any_element(),
    );

    let disconnect_state = state.clone();
    let disconnect_row = FieldRow::new(
        "pause-on-disconnect",
        text("settings.playback.pauseOnDisconnect"),
        theme,
    )
    .highlighted(mark("pause-on-disconnect"))
    .control(
        MonoSwitch::new("settings-pause-on-disconnect", theme)
            .checked(playback.pause_on_device_disconnect)
            .accessibility_label(text("settings.playback.pauseOnDisconnect"))
            .on_click(move |checked, _window, cx| {
                let mut next = disconnect_state.read(cx).settings().playback.clone();
                next.pause_on_device_disconnect = *checked;
                patch_playback(&disconnect_state, next, cx);
            }),
    );

    view.reveal_row(&view.scroll, "pause-on-disconnect", rows.len());
    rows.push(
        SettingsCard::new("settings-playback-control-card", theme)
            .inset_x(inset_x)
            .field_row(disconnect_row)
            .into_any_element(),
    );

    view.reveal_row(&view.scroll, "seamless", rows.len());
    rows.push(
        SectionHeader::new(
            "settings-seamless-section",
            text("settings.seamless.title"),
            theme,
        )
        .highlighted(mark("seamless"))
        .into_any_element(),
    );

    let active_choice = match playback.seamless.mode {
        SeamlessMode::Off => SeamlessChoice::Off,
        SeamlessMode::Gapless => SeamlessChoice::Gapless,
        SeamlessMode::Crossfade { .. } => SeamlessChoice::Crossfade,
        SeamlessMode::Automix { .. } => SeamlessChoice::Automix,
    };
    let seamless_options = vec![
        RadioListOption::new(
            "settings-seamless-off",
            text("settings.seamless.off"),
            SeamlessChoice::Off,
            active_choice == SeamlessChoice::Off,
        ),
        RadioListOption::new(
            "settings-seamless-gapless",
            text("settings.seamless.gapless"),
            SeamlessChoice::Gapless,
            active_choice == SeamlessChoice::Gapless,
        ),
        RadioListOption::new(
            "settings-seamless-crossfade",
            text("settings.seamless.crossfade"),
            SeamlessChoice::Crossfade,
            active_choice == SeamlessChoice::Crossfade,
        ),
        RadioListOption::new(
            "settings-seamless-automix",
            text("settings.seamless.automix"),
            SeamlessChoice::Automix,
            active_choice == SeamlessChoice::Automix,
        ),
    ];

    let seamless_state = state.clone();
    let mut seamless_card = RadioListCard::new(
        "settings-seamless-card",
        "settings-seamless-mode-options",
        text("settings.seamless.title"),
        seamless_options,
        theme,
    )
    .inset_x(inset_x)
    .on_select(move |choice, _, cx| {
        let mut next = seamless_state.read(cx).settings().playback.clone();
        next.seamless.mode = match choice {
            SeamlessChoice::Off => SeamlessMode::Off,
            SeamlessChoice::Gapless => SeamlessMode::Gapless,
            SeamlessChoice::Crossfade => match next.seamless.mode {
                SeamlessMode::Crossfade { .. } => next.seamless.mode,
                _ => SeamlessMode::Crossfade {
                    duration_secs: DEFAULT_CROSSFADE_SECS,
                    keep_album_gapless: true,
                },
            },
            SeamlessChoice::Automix => match next.seamless.mode {
                SeamlessMode::Automix { .. } => next.seamless.mode,
                _ => SeamlessMode::Automix {
                    style: AutomixStyle::Basic,
                },
            },
        };
        patch_playback(&seamless_state, next, cx);
    });

    if let SeamlessMode::Crossfade {
        duration_secs,
        keep_album_gapless,
    } = playback.seamless.mode
    {
        let secs = view
            .playback_control
            .crossfade_draft
            .unwrap_or(duration_secs)
            .clamp(1.0, 12.0);
        let duration_label = format!("{secs:.1} s");
        let slider = view.playback_control.crossfade_slider.clone();
        seamless_card = seamless_card.footer_row(
            FieldRow::new(
                "seamless-duration",
                text("settings.seamless.duration"),
                theme,
            )
            .control(
                div()
                    .id("settings-seamless-duration-slider")
                    .w(DURATION_SLIDER_W)
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(
                        TrackSlider::new(
                            "settings-seamless-duration-track",
                            &slider,
                            duration_label.clone(),
                            theme,
                        )
                        .always_show_thumb(true)
                        .flex_1(),
                    )
                    .child(
                        div()
                            .id("settings-seamless-duration-value")
                            .min_w(DURATION_READOUT_W)
                            .flex_shrink_0()
                            .text_end(cx)
                            .font_features(tabular_font_features())
                            .text_size(metrics::FONT_SIZE_SM)
                            .text_color(theme.fg)
                            .aria_label(SharedString::from(duration_label.clone()))
                            .child(duration_label.clone().test_text(duration_label))
                            .test_support(),
                    )
                    .test_support(),
            ),
        );

        let keep_album_state = state.clone();
        seamless_card = seamless_card.footer_row(
            FieldRow::new(
                "seamless-keep-album-gapless",
                text("settings.seamless.keepAlbumGapless"),
                theme,
            )
            .control(
                MonoSwitch::new("settings-seamless-keep-album-gapless", theme)
                    .checked(keep_album_gapless)
                    .accessibility_label(text("settings.seamless.keepAlbumGapless"))
                    .on_click(move |checked, _window, cx| {
                        let mut next = keep_album_state.read(cx).settings().playback.clone();
                        let cur_secs = match next.seamless.mode {
                            SeamlessMode::Crossfade { duration_secs, .. } => duration_secs,
                            _ => DEFAULT_CROSSFADE_SECS,
                        };
                        next.seamless.mode = SeamlessMode::Crossfade {
                            duration_secs: cur_secs,
                            keep_album_gapless: *checked,
                        };
                        patch_playback(&keep_album_state, next, cx);
                    }),
            ),
        );
    }

    if let SeamlessMode::Automix { style } = playback.seamless.mode {
        let automix_state = state.clone();
        let automix_control = segmented_tabs_control(
            (
                "settings-automix-style-options",
                text("settings.seamless.automix"),
            ),
            [
                (
                    "settings-automix-basic",
                    automix_style_label(locale, AutomixStyle::Basic),
                    AutomixStyle::Basic,
                ),
                (
                    "settings-automix-multiband",
                    automix_style_label(locale, AutomixStyle::Multiband),
                    AutomixStyle::Multiband,
                ),
                (
                    "settings-automix-filter-sweep",
                    automix_style_label(locale, AutomixStyle::FilterSweep),
                    AutomixStyle::FilterSweep,
                ),
            ],
            style,
            &theme,
            move |next_style, cx| {
                let mut next = automix_state.read(cx).settings().playback.clone();
                next.seamless.mode = SeamlessMode::Automix { style: next_style };
                patch_playback(&automix_state, next, cx);
            },
        );
        seamless_card = seamless_card.footer_row(
            FieldRow::new(
                "seamless-automix-style",
                text("settings.seamless.automix"),
                theme,
            )
            .control(automix_control),
        );
    }

    let trim_state = state;
    seamless_card = seamless_card
        .footer_row(
            FieldRow::new(
                "seamless-trim-silence",
                text("settings.seamless.trimSilence"),
                theme,
            )
            .control(
                MonoSwitch::new("settings-seamless-trim-silence", theme)
                    .checked(playback.seamless.trim_edge_silence)
                    .accessibility_label(text("settings.seamless.trimSilence"))
                    .on_click(move |checked, _window, cx| {
                        let mut next = trim_state.read(cx).settings().playback.clone();
                        next.seamless.trim_edge_silence = *checked;
                        patch_playback(&trim_state, next, cx);
                    }),
            ),
        )
        .footer_open(true);

    rows.push(seamless_card.into_any_element());

    view.reveal_row(&view.scroll, "cache", rows.len());
    rows.push(
        SectionHeader::new(
            "settings-audio-cache-header",
            text("settings.playback.cache"),
            theme,
        )
        .highlighted(mark("cache"))
        .into_any_element(),
    );
    rows.push(render_audio_cache_card(
        view,
        &playback,
        inset_x,
        mark("cache"),
        &theme,
        cx,
    ));

    rows.push(
        SectionHeader::new(
            "settings-cover-cache-header",
            text("settings.cache.coverTitle"),
            theme,
        )
        .into_any_element(),
    );
    rows.push(render_cover_cache_card(view, inset_x, &theme, cx));
    rows.push(settings_bottom_spacer());

    rows
}

fn automix_style_label(locale: Locale, style: AutomixStyle) -> String {
    let key = match style {
        AutomixStyle::Basic => "settings.playback.automix.basic",
        AutomixStyle::Multiband => "settings.playback.automix.multiband",
        AutomixStyle::FilterSweep => "settings.playback.automix.filterSweep",
    };
    rv_i18n::t(locale, key).to_owned()
}

fn render_audio_cache_card(
    view: &SettingsDialogView,
    playback: &PlaybackSettings,
    inset_x: gpui_kit::Rems,
    highlighted: bool,
    theme: &MonoTheme,
    cx: &mut Context<SettingsDialogView>,
) -> AnyElement {
    let state = view.state.clone();
    let locale = state.read(cx).locale();
    let text = |key: &str| rv_i18n::t(locale, key).to_owned();
    let loading = rv_i18n::t(locale, "settings.playback.cacheLoading");
    let clearing = view.playback_control.clearing_cache;

    let status_el = match &view.playback_control.cache {
        Probe::Ready(cache) => audio_cache_status_row(theme, &state, cx, *cache).into_any_element(),
        Probe::Failed(detail) => retry_banner(
            "settings-cache-error",
            text("settings.playback.cacheError"),
            format!("{}\n{detail}", text("settings.playback.cacheError.body")),
            text("settings.retry"),
            theme,
            cx,
            cx.listener(|view, _event, _window, cx| {
                refresh_caches(view, cx);
                cx.notify();
            }),
        )
        .into_any_element(),
        Probe::Idle | Probe::Loading => {
            cache_notice("settings-cache-status", loading, theme).into_any_element()
        }
    };

    let limit_choices = cache_limit_picker(
        "settings-cache-limit-options",
        "settings-cache-limit-custom",
        AUDIO_CACHE_PRESETS,
        playback.cache_limit_bytes,
        &state,
        theme,
        cx,
        |pb, bytes| pb.cache_limit_bytes = bytes,
    );

    let limit_row = FieldRow::new(
        "cache-limit",
        text("settings.playback.cacheLimitOption.label"),
        *theme,
    )
    .control(limit_choices);

    let clear_btn = clear_cache_button(
        "settings-clear-cache",
        text("settings.playback.clearCache"),
        clearing,
        false,
        state,
        theme,
        cx,
    );

    SettingsCard::new("settings-audio-cache-card", *theme)
        .inset_x(inset_x)
        .highlighted(highlighted)
        .field_row(limit_row)
        .item(
            div()
                .w_full()
                .px(metrics::SPACE_16)
                .py(metrics::SPACE_12)
                .flex_row_dir(cx)
                .items_center()
                .justify_between()
                .gap(metrics::SPACE_12)
                .child(div().flex_1().min_w(px(0.)).child(status_el))
                .child(clear_btn),
        )
        .into_any_element()
}

fn render_cover_cache_card(
    view: &SettingsDialogView,
    inset_x: gpui_kit::Rems,
    theme: &MonoTheme,
    cx: &mut Context<SettingsDialogView>,
) -> AnyElement {
    let state = view.state.clone();
    let locale = state.read(cx).locale();
    let text = |key: &str| rv_i18n::t(locale, key).to_owned();
    let loading = rv_i18n::t(locale, "settings.playback.cacheLoading");
    let clearing = view.playback_control.clearing_cover;

    let status_el = match &view.playback_control.cover {
        Probe::Ready(cover) => cover_cache_status_row(theme, &state, cx, *cover).into_any_element(),
        Probe::Failed(detail) => retry_banner(
            "settings-cover-cache-error",
            text("settings.playback.cacheError"),
            format!("{}\n{detail}", text("settings.playback.cacheError.body")),
            text("settings.retry"),
            theme,
            cx,
            cx.listener(|view, _event, _window, cx| {
                refresh_caches(view, cx);
                cx.notify();
            }),
        )
        .into_any_element(),
        Probe::Idle | Probe::Loading => {
            cache_notice("settings-cover-cache-status", loading, theme).into_any_element()
        }
    };

    let clear_btn = clear_cache_button(
        "settings-clear-cover-cache",
        text("settings.cache.clearCover"),
        clearing,
        true,
        state,
        theme,
        cx,
    );

    SettingsCard::new("settings-cover-cache-card", *theme)
        .inset_x(inset_x)
        .item(
            div()
                .w_full()
                .px(metrics::SPACE_16)
                .py(metrics::SPACE_12)
                .flex_row_dir(cx)
                .items_center()
                .justify_between()
                .gap(metrics::SPACE_12)
                .child(div().flex_1().min_w(px(0.)).child(status_el))
                .child(clear_btn),
        )
        .into_any_element()
}

fn cache_limit_picker(
    tabs_id: &'static str,
    custom_badge_id: &'static str,
    presets: [(&'static str, &'static str, Option<i64>); 5],
    current_limit: Option<i64>,
    state: &Entity<WorkbenchState>,
    theme: &MonoTheme,
    cx: &App,
    apply: fn(&mut PlaybackSettings, Option<i64>),
) -> AnyElement {
    let locale = state.read(cx).locale();
    let text = |key: &str| rv_i18n::t(locale, key).to_owned();
    let custom =
        current_limit.filter(|bytes| !presets.iter().any(|(_, _, preset)| *preset == Some(*bytes)));
    let cache_state = state.clone();
    let mut chips = vec![segmented_tabs_control(
        (tabs_id, text("settings.playback.cacheLimitOption.label")),
        presets.map(|(id, key, bytes)| (id, text(key), bytes)),
        current_limit,
        theme,
        move |bytes, cx| {
            let mut next = cache_state.read(cx).settings().playback.clone();
            apply(&mut next, bytes);
            patch_playback(&cache_state, next, cx);
        },
    )];
    if let Some(bytes) = custom {
        let label = state.read(cx).t_args(
            "settings.playback.cacheLimitOption.custom",
            &[("size", &format_bytes(bytes))],
        );
        chips.push(
            StatusBadge::new(custom_badge_id, label, BadgeVariant::Cue, *theme).into_any_element(),
        );
    }
    div()
        .flex_row_dir(cx)
        .items_center()
        .flex_wrap()
        .gap(metrics::SPACE_4)
        .children(chips)
        .into_any_element()
}

fn clear_cache_button(
    id: &'static str,
    label: String,
    disabled: bool,
    is_cover: bool,
    state: Entity<WorkbenchState>,
    theme: &MonoTheme,
    cx: &mut Context<SettingsDialogView>,
) -> impl IntoElement + use<> {
    MonoButton::new(id, label)
        .variant(MonoButtonVariant::Secondary)
        .size(ControlSize::Default)
        .build(theme, cx)
        .disabled(disabled)
        .on_click(cx.listener(move |this, _event, _window, cx| {
            let flag = if is_cover {
                &mut this.playback_control.clearing_cover
            } else {
                &mut this.playback_control.clearing_cache
            };
            if *flag {
                return;
            }
            *flag = true;
            let app = state.read(cx).app().clone();
            let state = state.clone();
            this.spawn_service(
                cx,
                async move {
                    tokio::task::spawn_blocking(move || {
                        if is_cover {
                            app.cover_cache_clear_blocking().map_err(|e| e.to_string())
                        } else {
                            app.playback_cache_clear()
                                .map(|_| ())
                                .map_err(|e| e.to_string())
                        }
                    })
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()))
                },
                move |this, result, cx| {
                    if is_cover {
                        this.playback_control.clearing_cover = false;
                    } else {
                        this.playback_control.clearing_cache = false;
                    }
                    match result {
                        Ok(()) => {
                            this.playback_control.seen_limits = None;
                            let key = if is_cover {
                                "settings.playback.coverCacheCleared"
                            } else {
                                "settings.playback.cleared"
                            };
                            let message = state.read(cx).t(key);
                            state.update(cx, |s, cx| s.push_toast(message, ToastTone::Ok, cx));
                        }
                        Err(error) => {
                            state.update(cx, |s, cx| s.push_toast(error, ToastTone::Err, cx));
                        }
                    }
                    cx.notify();
                },
            );
            cx.notify();
        }))
}

fn cache_notice(
    id: &'static str,
    message: impl Into<SharedString>,
    theme: &MonoTheme,
) -> impl IntoElement {
    let message = message.into();
    div()
        .id(id)
        .font_features(tabular_font_features())
        .text_size(metrics::FONT_SIZE_SM)
        .text_color(theme.fg_2)
        .aria_label(message.clone())
        .child(message.clone().test_text(message))
        .test_support()
}

fn audio_cache_status_row(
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
    let workbench = state.read(cx);
    let size_label = format_bytes(bytes);
    let files_label = files.to_string();
    let limit_label = format_bytes(limit);
    let limit_text = if limit > 0 {
        workbench.t_args(
            "settings.playback.cacheLimit",
            &[("size", limit_label.as_str())],
        )
    } else {
        workbench.t("settings.playback.cacheNoLimit")
    };
    let size_text = workbench.t_args(
        "settings.playback.cacheBytes",
        &[("size", size_label.as_str())],
    );
    let files_text = workbench.t_args(
        "settings.playback.cacheFiles",
        &[("count", files_label.as_str())],
    );
    let usage_label = workbench.t("settings.playback.cacheUsageBar");
    let summary = format!("{size_text}; {files_text}; {limit_text}");
    let line = |text: String, size, color| {
        div()
            .text_size(size)
            .text_color(color)
            .child(text.clone().test_text(text))
    };
    div()
        .id("settings-cache-status")
        .font_features(tabular_font_features())
        .flex()
        .flex_col()
        .gap(metrics::SPACE_4)
        .aria_label(summary)
        .child(line(size_text, metrics::FONT_SIZE_SM, theme.fg))
        .child(line(files_text, metrics::FONT_SIZE_XS, theme.fg_2))
        .child(line(limit_text, metrics::FONT_SIZE_XS, theme.fg_2))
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

fn cover_cache_status_row(
    theme: &MonoTheme,
    state: &Entity<WorkbenchState>,
    cx: &App,
    cover: CoverCacheStatus,
) -> impl IntoElement {
    let workbench = state.read(cx);
    let locale = workbench.locale();
    let summary = rv_i18n::t_args(
        locale,
        "settings.playback.coverCacheSummary",
        &[
            ("size", &format_bytes_u64(cover.bytes)),
            ("count", &cover.entries.to_string()),
        ],
    );
    div()
        .id("settings-cover-cache-status")
        .font_features(tabular_font_features())
        .aria_label(SharedString::from(summary.clone()))
        .text_size(metrics::FONT_SIZE_SM)
        .text_color(theme.fg)
        .child(summary.clone().test_text(summary))
        .test_support()
}
