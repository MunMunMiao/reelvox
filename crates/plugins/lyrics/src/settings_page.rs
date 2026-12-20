//! Application Settings → Lyrics page (`settings.nav.lyricsGeneral`).
//!
//! Renders 3 grouped cards (`RadioListCard` for read priority & save target, plus a
//! `SettingsCard` with `MonoDropdownSelect` for external `.lrc` encoding & timestamp precision)
//! inside a [`ScrollArea`].

use gpui_kit::TestSupportExt as _;
use gpui_kit::base::LogicalStyledExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyView, App, Context, Entity, FocusHandle, IntoElement, ParentElement, Render, ScrollHandle,
    Styled, Subscription, Window, div, px,
};
use rv_components::{
    ControlSize, FieldRow, InputState, MonoButton, MonoButtonVariant, MonoDropdownSelect,
    RadioListCard, RadioListOption, ScrollArea, SectionHeader, SelectOption, SettingsCard,
    ToastTone,
};
use rv_core::{
    LrcFileEncoding, LrcTimestampPrecision, LyricsReadSource, LyricsSaveTarget, LyricsSettings,
    RpcErrorPayload,
};
use rv_plugin_api::settings::{SettingsPage, SettingsPageChrome, SettingsPageView};
use rv_plugin_api::tasks::spawn_blocking;
use rv_plugin_api::{HostEvent, PluginHost, SettingsSearchContribution};
use rv_ui_kit::theme::metrics;

use crate::state::{LYRICS_PLUGIN, LyricsSettingsSync};

/// The manifest's settings-page id (`"general"`).
#[cfg_attr(
    not(any(test, feature = "test-support")),
    expect(
        unreachable_pub,
        reason = "Re-exported by the plugin's test-support module"
    )
)]
pub const LYRICS_SETTINGS_PAGE_ID: &str = "general";

/// The Lyrics settings page body.
#[cfg_attr(
    not(any(test, feature = "test-support")),
    expect(
        unreachable_pub,
        reason = "Re-exported by the plugin's test-support module"
    )
)]
pub struct LyricsSettingsPage {
    host: PluginHost,
    settings_sync: LyricsSettingsSync,
    scroll: ScrollHandle,
    _events: Subscription,
}

rv_core::impl_debug_non_exhaustive!(LyricsSettingsPage);

impl LyricsSettingsPage {
    pub(crate) fn new(host: PluginHost, _focus: FocusHandle, cx: &mut Context<Self>) -> Self {
        let events = host.services().events(cx);
        let subscription = cx.subscribe(&events, |page: &mut Self, _, event, cx| {
            if let HostEvent::PluginSettingsChanged { plugin } = event
                && *plugin == LYRICS_PLUGIN
            {
                page.load_settings(cx);
            }
        });
        let mut page = Self {
            host,
            settings_sync: LyricsSettingsSync::default(),
            scroll: ScrollHandle::new(),
            _events: subscription,
        };
        page.load_settings(cx);
        page
    }

    fn settings(&self) -> LyricsSettings {
        self.settings_sync.current()
    }

    fn load_settings(&mut self, cx: &mut Context<Self>) {
        let Some(generation) = self.settings_sync.begin_read() else {
            return;
        };
        let app = self.host.services().app(cx);
        spawn_blocking(
            &self.host,
            cx,
            move || app.get_lyrics_settings(),
            move |page, result, cx| page.finish_load(generation, result, cx),
        );
    }

    fn finish_load(
        &mut self,
        generation: u64,
        result: Result<LyricsSettings, RpcErrorPayload>,
        cx: &mut Context<Self>,
    ) {
        let Ok(loaded) = result else {
            return;
        };
        if self.settings_sync.finish_read(generation, loaded) {
            cx.notify();
        }
    }

    fn apply(&mut self, next: LyricsSettings, cx: &mut Context<Self>) {
        if next == self.settings() {
            return;
        }
        if let Some((generation, settings)) = self.settings_sync.enqueue_write(next) {
            self.flush_write(generation, settings, cx);
        }
        cx.notify();
    }

    fn flush_write(&mut self, generation: u64, settings: LyricsSettings, cx: &mut Context<Self>) {
        let app = self.host.services().app(cx);
        spawn_blocking(
            &self.host,
            cx,
            move || app.set_lyrics_settings(settings),
            move |page, result, cx| page.finish_write(generation, result, cx),
        );
    }

    fn finish_write(
        &mut self,
        generation: u64,
        result: Result<LyricsSettings, RpcErrorPayload>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(persisted) => {
                let outcome = self.settings_sync.finish_write_ok(generation, persisted);
                if outcome.broadcast {
                    self.host
                        .services()
                        .notify_plugin_settings_changed(LYRICS_PLUGIN, cx);
                }
                if let Some((next_gen, next_settings)) = outcome.next_write {
                    self.flush_write(next_gen, next_settings, cx);
                } else if outcome.changed {
                    cx.notify();
                }
            }
            Err(error) => {
                let outcome = self.settings_sync.finish_write_err(generation);
                if let Some((next_gen, next_settings)) = outcome.next_write {
                    self.flush_write(next_gen, next_settings, cx);
                    return;
                }
                if outcome.rolled_back {
                    let message = self.host.t_args(
                        "lyrics.error.saveFailed",
                        &[("reason", error.message.as_str())],
                        cx,
                    );
                    self.host.services().push_toast(message, ToastTone::Err, cx);
                    cx.notify();
                }
            }
        }
    }

    fn set_read_source(&mut self, value: LyricsReadSource, cx: &mut Context<Self>) {
        let mut next = self.settings();
        next.read_source = value;
        self.apply(next, cx);
    }

    fn set_save_target(&mut self, value: LyricsSaveTarget, cx: &mut Context<Self>) {
        let mut next = self.settings();
        next.save_target = value;
        self.apply(next, cx);
    }

    fn set_lrc_encoding(&mut self, value: LrcFileEncoding, cx: &mut Context<Self>) {
        let mut next = self.settings();
        next.lrc_encoding = value;
        self.apply(next, cx);
    }

    fn set_timestamp_precision(&mut self, value: LrcTimestampPrecision, cx: &mut Context<Self>) {
        let mut next = self.settings();
        next.timestamp_precision = value;
        self.apply(next, cx);
    }
}

impl Render for LyricsSettingsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.host.services().theme(cx);
        let settings = self.settings();

        let read_title = self.host.t("lyrics.settings.readSource", cx);
        let read_view = cx.weak_entity();
        let read_card = RadioListCard::new(
            "lyrics-settings-read-source",
            "lyrics-settings-read-source-group",
            read_title.clone(),
            read_radio_options(settings.read_source, &self.host, cx),
            theme,
        )
        .on_select(move |value, _, cx| {
            let _ = read_view.update(cx, |page, cx| page.set_read_source(value, cx));
        });

        let save_title = self.host.t("lyrics.settings.saveTarget", cx);
        let save_view = cx.weak_entity();
        let save_card = RadioListCard::new(
            "lyrics-settings-save-target",
            "lyrics-settings-save-target-group",
            save_title.clone(),
            save_radio_options(settings.save_target, &self.host, cx),
            theme,
        )
        .on_select(move |value, _, cx| {
            let _ = save_view.update(cx, |page, cx| page.set_save_target(value, cx));
        });

        let encoding_view = cx.weak_entity();
        let encoding_control = MonoDropdownSelect::new(
            "lyrics-settings-lrc-encoding",
            lrc_encoding_label(settings.lrc_encoding, &self.host, cx),
            encoding_options(settings.lrc_encoding, &self.host, cx),
            theme,
        )
        .size(ControlSize::Default)
        .align_end()
        .on_select(move |value, _, cx| {
            let _ = encoding_view.update(cx, |page, cx| page.set_lrc_encoding(value, cx));
        });

        let precision_view = cx.weak_entity();
        let precision_control = MonoDropdownSelect::new(
            "lyrics-settings-timestamp-precision",
            timestamp_precision_label(settings.timestamp_precision, &self.host, cx),
            precision_options(settings.timestamp_precision, &self.host, cx),
            theme,
        )
        .size(ControlSize::Default)
        .align_end()
        .on_select(move |value, _, cx| {
            let _ = precision_view.update(cx, |page, cx| page.set_timestamp_precision(value, cx));
        });

        let format_card = SettingsCard::new("lyrics-settings-format-card", theme)
            .field_row(
                FieldRow::new(
                    "lyrics-settings-lrc-encoding-row",
                    self.host.t("lyrics.settings.lrcEncoding", cx),
                    theme,
                )
                .control(encoding_control),
            )
            .field_row(
                FieldRow::new(
                    "lyrics-settings-timestamp-precision-row",
                    self.host.t("lyrics.settings.timestampPrecision", cx),
                    theme,
                )
                .control(precision_control),
            );

        let reset = MonoButton::new(
            "lyrics-settings-reset",
            self.host.t("lyrics.settings.reset", cx),
        )
        .variant(MonoButtonVariant::Secondary)
        .size(ControlSize::Default)
        .build(&theme, cx)
        .on_click(cx.listener(|page, _, _, cx| page.apply(LyricsSettings::default(), cx)));

        let sections = div()
            .w_full()
            .py(metrics::SPACE_12)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_4)
                    .child(SectionHeader::new(
                        "lyrics-settings-read-section",
                        read_title,
                        theme,
                    ))
                    .child(read_card),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_4)
                    .child(SectionHeader::new(
                        "lyrics-settings-save-section",
                        save_title,
                        theme,
                    ))
                    .child(save_card),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_4)
                    .child(SectionHeader::new(
                        "lyrics-settings-storage",
                        self.host.t("lyrics.settings.storageTitle", cx),
                        theme,
                    ))
                    .child(format_card),
            )
            .child(
                div()
                    .w_full()
                    .px(metrics::SPACE_24)
                    .pb(metrics::SPACE_12)
                    .flex_row_dir(cx)
                    .justify_end()
                    .child(reset),
            );

        div()
            .id("lyrics-settings-page")
            .test_support()
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(ScrollArea::new("lyrics-settings-scroll", self.scroll.clone()).child(sections))
    }
}

impl SettingsPageView for LyricsSettingsPage {
    fn chrome(&mut self, _narrow: bool, _cx: &mut Context<Self>) -> SettingsPageChrome {
        SettingsPageChrome::default()
    }

    fn navigate(&mut self, _item: Option<&str>, _window: &mut Window, _cx: &mut Context<Self>) {}

    fn focused_input(&self, _window: &Window, _cx: &App) -> Option<Entity<InputState>> {
        None
    }

    fn cancel_confirmation(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        false
    }
}

/// Wraps the typed page in the host's settings adapter.
pub(crate) fn create_settings_page(host: PluginHost, cx: &mut App) -> AnyView {
    let focus = cx.focus_handle();
    let body = cx.new(|cx| LyricsSettingsPage::new(host, focus.clone(), cx));
    cx.new(|cx| SettingsPage::new(body, focus, cx)).into()
}

/// Search entries for the settings dialog's jump list.
pub(crate) fn settings_search_entries(
    host: &PluginHost,
    cx: &App,
) -> Vec<SettingsSearchContribution> {
    vec![
        SettingsSearchContribution {
            page_id: LYRICS_SETTINGS_PAGE_ID,
            item_id: "lyrics-read-source".to_owned(),
            title: host.t("lyrics.settings.readSource", cx),
            subtitle: None,
            keywords: ["lyrics", "read", "source", "priority", "lrc", "tag"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        },
        SettingsSearchContribution {
            page_id: LYRICS_SETTINGS_PAGE_ID,
            item_id: "lyrics-save-target".to_owned(),
            title: host.t("lyrics.settings.saveTarget", cx),
            subtitle: None,
            keywords: ["lyrics", "save", "target", "lrc", "tag"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        },
        SettingsSearchContribution {
            page_id: LYRICS_SETTINGS_PAGE_ID,
            item_id: "lyrics-lrc-encoding".to_owned(),
            title: host.t("lyrics.settings.lrcEncoding", cx),
            subtitle: None,
            keywords: ["lyrics", "lrc", "encoding", "utf-8", "bom"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        },
        SettingsSearchContribution {
            page_id: LYRICS_SETTINGS_PAGE_ID,
            item_id: "lyrics-timestamp-precision".to_owned(),
            title: host.t("lyrics.settings.timestampPrecision", cx),
            subtitle: None,
            keywords: ["lyrics", "lrc", "timestamp", "precision", "milliseconds"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        },
    ]
}

fn read_source_label(value: LyricsReadSource, host: &PluginHost, cx: &App) -> String {
    let key = match value {
        LyricsReadSource::EmbeddedFirstThenLrc => "lyrics.settings.readEmbeddedFirst",
        LyricsReadSource::LrcFirstThenEmbedded => "lyrics.settings.readSidecarFirst",
        LyricsReadSource::EmbeddedOnly => "lyrics.settings.readEmbeddedOnly",
        LyricsReadSource::ExternalLrcOnly => "lyrics.settings.readSidecarOnly",
    };
    host.t(key, cx)
}

fn read_radio_options(
    current: LyricsReadSource,
    host: &PluginHost,
    cx: &App,
) -> Vec<RadioListOption<LyricsReadSource>> {
    [
        (
            "lyrics-settings-read-embedded-first",
            LyricsReadSource::EmbeddedFirstThenLrc,
        ),
        (
            "lyrics-settings-read-sidecar-first",
            LyricsReadSource::LrcFirstThenEmbedded,
        ),
        (
            "lyrics-settings-read-embedded-only",
            LyricsReadSource::EmbeddedOnly,
        ),
        (
            "lyrics-settings-read-sidecar-only",
            LyricsReadSource::ExternalLrcOnly,
        ),
    ]
    .into_iter()
    .map(|(id, value)| {
        RadioListOption::new(
            id,
            read_source_label(value, host, cx),
            value,
            value == current,
        )
    })
    .collect()
}

fn save_target_label(value: LyricsSaveTarget, host: &PluginHost, cx: &App) -> String {
    let key = match value {
        LyricsSaveTarget::EmbeddedOnly => "lyrics.settings.saveEmbeddedOnly",
        LyricsSaveTarget::ExternalLrcOnly => "lyrics.settings.saveSidecarOnly",
        LyricsSaveTarget::EmbeddedAndLrc => "lyrics.settings.saveBoth",
    };
    host.t(key, cx)
}

fn save_radio_options(
    current: LyricsSaveTarget,
    host: &PluginHost,
    cx: &App,
) -> Vec<RadioListOption<LyricsSaveTarget>> {
    [
        (
            "lyrics-settings-save-both",
            LyricsSaveTarget::EmbeddedAndLrc,
        ),
        (
            "lyrics-settings-save-embedded-only",
            LyricsSaveTarget::EmbeddedOnly,
        ),
        (
            "lyrics-settings-save-sidecar-only",
            LyricsSaveTarget::ExternalLrcOnly,
        ),
    ]
    .into_iter()
    .map(|(id, value)| {
        RadioListOption::new(
            id,
            save_target_label(value, host, cx),
            value,
            value == current,
        )
    })
    .collect()
}

fn lrc_encoding_label(value: LrcFileEncoding, host: &PluginHost, cx: &App) -> String {
    let key = match value {
        LrcFileEncoding::Utf8NoBom => "lyrics.settings.lrcEncodingNoBom",
        LrcFileEncoding::Utf8WithBom => "lyrics.settings.lrcEncodingBom",
    };
    host.t(key, cx)
}

fn encoding_options(
    current: LrcFileEncoding,
    host: &PluginHost,
    cx: &App,
) -> Vec<SelectOption<LrcFileEncoding>> {
    [
        (
            "lyrics-settings-encoding-no-bom",
            LrcFileEncoding::Utf8NoBom,
        ),
        ("lyrics-settings-encoding-bom", LrcFileEncoding::Utf8WithBom),
    ]
    .into_iter()
    .map(|(id, value)| {
        SelectOption::new(
            id,
            lrc_encoding_label(value, host, cx),
            value,
            value == current,
        )
    })
    .collect()
}

fn timestamp_precision_label(value: LrcTimestampPrecision, host: &PluginHost, cx: &App) -> String {
    let key = match value {
        LrcTimestampPrecision::TwoDigits => "lyrics.settings.precisionTwoDigits",
        LrcTimestampPrecision::ThreeDigits => "lyrics.settings.precisionThreeDigits",
    };
    host.t(key, cx)
}

fn precision_options(
    current: LrcTimestampPrecision,
    host: &PluginHost,
    cx: &App,
) -> Vec<SelectOption<LrcTimestampPrecision>> {
    [
        (
            "lyrics-settings-precision-two",
            LrcTimestampPrecision::TwoDigits,
        ),
        (
            "lyrics-settings-precision-three",
            LrcTimestampPrecision::ThreeDigits,
        ),
    ]
    .into_iter()
    .map(|(id, value)| {
        SelectOption::new(
            id,
            timestamp_precision_label(value, host, cx),
            value,
            value == current,
        )
    })
    .collect()
}
