//! Standalone task-creation tool window (`transcode.dispatch`).
//!
//! Configures format preset and destination folder for the invoked tracks, then
//! enqueues into [`rv_app::AppService::transcode_enqueue`] and closes itself.

use std::fmt;
use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable, LogicalStyledExt, RadioGroup, TestSupportExt};
use gpui_kit::component::Icon;
use gpui_kit::component::input::InputState;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, FocusHandle, IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, Window, div, px,
};
use rv_app::EnqueueTranscodeInput;
use rv_core::{TrackDetail, TrackIdsParams, TranscodePreset, TranscodePresetId};
use rv_plugin_api::pane::{
    fresh_input, observed_text, pane_shell, sync_input, sync_input_placeholder, watch_input,
};
use rv_plugin_api::tasks::spawn_blocking;
use rv_plugin_api::{HostEvent, PluginHost};
use rv_ui_kit::components::badges::{AlertBanner, AlertTone, BadgeVariant, StatusBadge};
use rv_ui_kit::components::{
    MonoButton, MonoButtonSize, MonoButtonVariant, MonoInput, MonoInputSize, SelectableCard,
    SurfaceCard, ToastTone,
};
use rv_ui_kit::format::format_compact_audio_spec;
use rv_ui_kit::theme::{metrics, mono_font_family, tabular_font_features};

use crate::dedup_positive_ids;
use crate::state::TranscodeDispatchState;

/// Task-dispatch window view for `"transcode.dispatch"`.
pub struct TranscodeDispatchView {
    host: PluginHost,
    tab_id: SharedString,
    focus: FocusHandle,
    dest_input: Entity<InputState>,
    dest_placeholder: String,
    dest_text: String,
    presets: Vec<TranscodePreset>,
    tracks: Vec<TrackDetail>,
    loaded_ids: Option<Vec<i64>>,
    load_gen: u64,
    error_message: Option<String>,
    _subs: [Subscription; 2],
}

impl fmt::Debug for TranscodeDispatchView {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TranscodeDispatchView")
            .field("tab_id", &self.tab_id)
            .field("track_count", &self.tracks.len())
            .finish_non_exhaustive()
    }
}

impl TranscodeDispatchView {
    pub fn new(
        tab_id: SharedString,
        host: PluginHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let services = host.services();
        let presets = services.app(cx).transcode_presets_list();
        let dest_text = services
            .tab(&tab_id, cx)
            .as_ref()
            .map(|record| TranscodeDispatchState::from_record(record, &host, cx))
            .map(|tab| tab.dest_dir)
            .unwrap_or_default();
        let placeholder = host.t("transcode.dispatch.destinationPlaceholder", cx);
        let events = services.events(cx);
        let dest_input = cx.new(|cx| fresh_input(placeholder.clone(), window, cx));
        let host_sub = cx.subscribe(&events, |this: &mut Self, _, event, cx| match event {
            HostEvent::LibraryChanged { .. } => {
                this.loaded_ids = None;
                this.load_gen = this.load_gen.wrapping_add(1);
                cx.notify();
            }
            HostEvent::TabStateChanged { tab_id } if tab_id == &this.tab_id => {
                this.error_message = None;
                let dest = this.tab(cx).dest_dir;
                if this.dest_text != dest {
                    this.dest_text = dest;
                }
                cx.notify();
            }
            _ => {}
        });
        let input_sub = watch_input(&dest_input, &host, cx, |this, cx| {
            let value = this.dest_input.read(cx).value().to_string();
            this.set_dest(value, cx);
        });
        Self {
            host,
            tab_id,
            focus: cx.focus_handle(),
            dest_input,
            dest_placeholder: placeholder,
            dest_text,
            presets,
            tracks: Vec::new(),
            loaded_ids: None,
            load_gen: 0,
            error_message: None,
            _subs: [host_sub, input_sub],
        }
    }

    fn tab(&self, cx: &mut App) -> TranscodeDispatchState {
        self.host
            .services()
            .tab(&self.tab_id, cx)
            .as_ref()
            .map(|record| TranscodeDispatchState::from_record(record, &self.host, cx))
            .unwrap_or_default()
    }

    fn write_tab(&self, cx: &mut Context<Self>, edit: impl FnOnce(&mut TranscodeDispatchState)) {
        let mut tab = self.tab(cx);
        edit(&mut tab);
        self.host.set_state(&tab, cx);
    }

    /// Update the destination folder path stored on this dispatch window.
    pub fn set_dest(&mut self, value: String, cx: &mut Context<Self>) {
        if self.dest_text == value {
            return;
        }
        self.dest_text = value.clone();
        self.write_tab(cx, |tab| tab.dest_dir = value);
        cx.notify();
    }

    /// Select the target encoding preset on this dispatch window.
    pub fn set_preset(&self, preset: TranscodePresetId, cx: &mut Context<Self>) {
        self.write_tab(cx, |tab| tab.preset_id = preset);
    }

    fn remove_target(&self, track_id: i64, cx: &mut Context<Self>) {
        self.write_tab(cx, |tab| {
            tab.target_track_ids.retain(|id| *id != track_id);
        });
    }

    fn ensure_tracks(&mut self, ids: &[i64], cx: &mut Context<Self>) {
        if self.loaded_ids.as_deref() == Some(ids) {
            return;
        }
        self.loaded_ids = Some(ids.to_vec());
        self.load_gen = self.load_gen.wrapping_add(1);
        if ids.is_empty() {
            self.tracks.clear();
            return;
        }
        let generation = self.load_gen;
        let app = self.host.services().app(cx);
        let ids = ids.to_vec();
        spawn_blocking(
            &self.host,
            cx,
            move || app.get_tracks(&TrackIdsParams { ids }),
            move |this, result, cx| {
                if this.load_gen != generation {
                    return;
                }
                this.tracks = result.unwrap_or_default();
                cx.notify();
            },
        );
    }

    /// Load track rows synchronously for deterministic tests and playground fixtures.
    #[cfg(feature = "test-support")]
    pub fn load_tracks_sync(&mut self, cx: &mut Context<Self>) {
        let ids = self.tab(cx).target_track_ids;
        let app = self.host.services().app(cx);
        self.loaded_ids = Some(ids.clone());
        self.tracks = if ids.is_empty() {
            Vec::new()
        } else {
            app.get_tracks(&TrackIdsParams { ids }).unwrap_or_default()
        };
        cx.notify();
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.host.services().native_dialogs_enabled(cx) {
            self.dest_input
                .update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        spawn_blocking(
            &self.host,
            cx,
            || rfd::FileDialog::new().pick_folder(),
            |this, path, cx| {
                if let Some(path) = path {
                    this.set_dest(path.to_string_lossy().to_string(), cx);
                }
            },
        );
    }

    fn cancel(&self, cx: &mut App) {
        if let Some(tab_id) = self.host.tab_id() {
            self.host.services().close_tab(tab_id, cx);
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.presets.is_empty() {
            return;
        }
        let tab = self.tab(cx);
        let track_ids = dedup_positive_ids(&tab.target_track_ids);
        if track_ids.is_empty() {
            return;
        }
        let dest = rv_core::js_trim(&self.dest_text).to_owned();
        let dest_dir = (!dest.is_empty()).then(|| PathBuf::from(&dest));
        let count = track_ids.len();
        let input = EnqueueTranscodeInput {
            preset_id: tab.preset_id,
            dest_dir,
            worklist_id: tab.worklist_id.filter(|&id| id > 0),
            track_ids,
        };
        let services = self.host.services();
        match services.app(cx).transcode_enqueue(input) {
            Ok(_) => {
                self.error_message = None;
                let count_str = count.to_string();
                let key = if count == 1 {
                    "transcode.dispatch.enqueuedToastOne"
                } else {
                    "transcode.dispatch.enqueuedToast"
                };
                services.push_toast(
                    self.host.t_args(key, &[("count", &count_str)], cx),
                    ToastTone::Ok,
                    cx,
                );
                if let Some(tab_id) = self.host.tab_id() {
                    services.close_tab(tab_id, cx);
                }
            }
            Err(err) => {
                let message = err.message;
                self.error_message = Some(message.clone());
                services.push_toast(message, ToastTone::Err, cx);
                cx.notify();
            }
        }
    }
}

impl Render for TranscodeDispatchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.tab(cx);
        self.ensure_tracks(&tab.target_track_ids, cx);
        if self.dest_input.read(cx).value().as_ref() != tab.dest_dir
            && tab.dest_dir != self.dest_text
        {
            self.dest_text = tab.dest_dir.clone();
        }
        sync_input(&self.dest_input, &self.dest_text, window, cx);
        sync_input_placeholder(
            &self.dest_input,
            &mut self.dest_placeholder,
            self.host.t("transcode.dispatch.destinationPlaceholder", cx),
            window,
            cx,
        );

        let tab_id = self.tab_id.clone();
        let services = self.host.services();
        let theme = services.theme(cx);
        let width = services.pane_size(&tab_id, window, cx).width.as_f32();
        let preset_id = tab.preset_id;
        let ids = tab.target_track_ids;
        let cue = self.tracks.iter().any(|track| track.row.cue_path.is_some());

        let mut body = div().flex().flex_col().gap_2().pb(metrics::SPACE_16);
        body = body.child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(self.host.t("transcode.dispatch.subtitle", cx)),
        );

        if let Some(error) = &self.error_message {
            body = body.child(
                AlertBanner::new(
                    SharedString::from(format!("transcode-dispatch-error-{tab_id}")),
                    AlertTone::Err,
                    self.host.t("transcode.error", cx),
                    error.clone(),
                    theme,
                )
                .compact(),
            );
        }

        if ids.is_empty() {
            body = body.child(
                AlertBanner::new(
                    SharedString::from(format!("transcode-dispatch-summary-{tab_id}")),
                    AlertTone::Warn,
                    self.host.t("transcode.dispatch.noTracks", cx),
                    "",
                    theme,
                )
                .compact(),
            );
        } else {
            let summary_key = if ids.len() == 1 {
                "transcode.dispatch.trackSummaryOne"
            } else {
                "transcode.dispatch.trackSummary"
            };
            let summary = self
                .host
                .t_args(summary_key, &[("count", &ids.len().to_string())], cx);
            body = body.child(
                SurfaceCard::subtle(theme)
                    .id(SharedString::from(format!(
                        "transcode-dispatch-summary-{tab_id}"
                    )))
                    .px(metrics::SPACE_10)
                    .py(metrics::SPACE_8)
                    .text_size(metrics::FONT_SIZE_SM)
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .font_features(tabular_font_features())
                    .child(observed_text(summary)),
            );
        }

        if cue {
            body = body.child(
                AlertBanner::new(
                    SharedString::from(format!("transcode-dispatch-cue-{tab_id}")),
                    AlertTone::Cue,
                    self.host.t("transcode.dispatch.cueNotice", cx),
                    "",
                    theme,
                )
                .compact(),
            );
        }

        for track in &self.tracks {
            let spec = format_compact_audio_spec(
                &track.row.container,
                &track.row.codec,
                track.row.bit_depth,
                track.row.sample_rate,
                track.row.bitrate,
                track.row.cue_path.is_some(),
            )
            .unwrap_or_else(|| track.row.codec.clone());
            let spec = if services.is_rtl(cx) {
                format!("{} ← {spec}", preset_id.as_str())
            } else {
                format!("{spec} → {}", preset_id.as_str())
            };
            let title = track
                .row
                .title
                .clone()
                .unwrap_or_else(|| self.host.t("transcode.untitled", cx));
            let id = track.row.id;
            let pane = cx.entity();
            let remove_label = self.host.t("transcode.removeTarget", cx);
            body = body.child(
                div()
                    .id(SharedString::from(format!(
                        "transcode-dispatch-target-{tab_id}-{id}"
                    )))
                    .test_support()
                    .aria_label(SharedString::from(format!("{title} {spec}")))
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2()
                    .py(metrics::SPACE_6)
                    .rounded(metrics::RADIUS_MD)
                    .hover(|s| s.bg(theme.bg_hover))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_SM)
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(theme.fg)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .text_color(theme.fg_2)
                                    .font_family(mono_font_family(cx))
                                    .font_features(tabular_font_features())
                                    .child(observed_text(spec)),
                            ),
                    )
                    .child(
                        MonoButton::icon_only(
                            SharedString::from(format!("transcode-dispatch-remove-{tab_id}-{id}")),
                            IconName::X,
                            remove_label.clone(),
                        )
                        .variant(MonoButtonVariant::Ghost)
                        .size(MonoButtonSize::Xs)
                        .build(&theme, cx)
                        .accessibility_label(remove_label)
                        .on_click(move |_, _, cx| {
                            pane.update(cx, |this, cx| this.remove_target(id, cx));
                        }),
                    ),
            );
        }

        body = body.child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(theme.fg_2)
                .child(self.host.t("transcode.dispatch.presetLabel", cx)),
        );
        if self.presets.is_empty() {
            body = body.child(self.host.t("transcode.noPresets", cx));
        }

        let cols = preset_grid_cols(width);
        let mut presets = RadioGroup::new(SharedString::from(format!(
            "transcode-dispatch-presets-{tab_id}"
        )))
        .aria_label(self.host.t("transcode.dispatch.presetLabel", cx))
        .grid()
        .grid_cols(cols)
        .gap_2();

        for (index, preset) in self.presets.iter().enumerate() {
            let selected = preset.id == preset_id;
            let specs = format_preset_specs(preset, &self.host, cx);
            let kind = if preset.lossless {
                self.host.t("transcode.presetKindLossless", cx)
            } else if preset.variable_bitrate {
                self.host.t("transcode.presetKindVbr", cx)
            } else {
                self.host.t("transcode.presetKindCbr", cx)
            };
            let id = preset.id;
            let pane = cx.entity();
            presets = presets.child(
                SelectableCard::new(
                    SharedString::from(format!(
                        "transcode-dispatch-preset-{tab_id}-{}",
                        preset.id.as_str()
                    )),
                    theme,
                )
                .col_start(if services.is_rtl(cx) {
                    (usize::from(cols) - index % usize::from(cols)) as i16
                } else {
                    (index % usize::from(cols)) as i16 + 1
                })
                .row_start((index / usize::from(cols)) as i16 + 1)
                .text_start(cx)
                .checked(selected)
                .set_position(index + 1, self.presets.len())
                .accessibility_label(SharedString::from(format!(
                    "{} {specs}",
                    preset.id.as_str()
                )))
                .flex_row_dir(cx)
                .items_center()
                .justify_between()
                .gap_2()
                .p(metrics::SPACE_10)
                .cursor_pointer()
                .on_change(move |_, _, cx| {
                    pane.update(cx, |this, cx| this.set_preset(id, cx));
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .child(
                            div()
                                .text_size(metrics::FONT_SIZE_MD)
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(theme.fg)
                                .child(preset.id.as_str().to_owned()),
                        )
                        .child(
                            div()
                                .text_size(metrics::FONT_SIZE_XS)
                                .text_color(theme.fg_2)
                                .child(specs),
                        ),
                )
                .child(
                    div()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_6)
                        .flex_shrink_0()
                        .child(StatusBadge::new(
                            SharedString::from(format!(
                                "transcode-dispatch-kind-{tab_id}-{}",
                                preset.id.as_str()
                            )),
                            kind,
                            if preset.lossless {
                                BadgeVariant::Ok
                            } else {
                                BadgeVariant::Neutral
                            },
                            theme,
                        ))
                        .when(selected, |row| {
                            row.child(
                                Icon::new(IconName::Check)
                                    .size(metrics::ICON_SIZE_SM)
                                    .text_color(theme.fg),
                            )
                        }),
                ),
            );
        }

        let choose_pane = cx.entity();
        let clear_dir = cx.entity();
        let dest_label = self.host.t("transcode.dispatch.destinationLabel", cx);
        body = body
            .child(presets)
            .child(
                div()
                    .text_size(metrics::FONT_SIZE_XS)
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(theme.fg_2)
                    .child(dest_label.clone()),
            )
            .child(
                MonoInput::new(&self.dest_input, theme)
                    .size(MonoInputSize::Md)
                    .id(SharedString::from(format!(
                        "transcode-dispatch-output-dir-{tab_id}"
                    )))
                    .aria_label(SharedString::from(dest_label)),
            )
            .child(
                div()
                    .text_size(metrics::FONT_SIZE_2XS)
                    .text_color(theme.fg_3)
                    .child(self.host.t("transcode.outputHint", cx)),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .gap_1()
                    .child(
                        MonoButton::new(
                            SharedString::from(format!("transcode-dispatch-choose-{tab_id}")),
                            self.host.t("transcode.dispatch.chooseFolder", cx),
                        )
                        .size(MonoButtonSize::Xs)
                        .build(&theme, cx)
                        .icon(Icon::new(IconName::FolderOpen))
                        .on_click(move |_, window, cx| {
                            choose_pane.update(cx, |this, cx| this.choose_folder(window, cx));
                        }),
                    )
                    .when(!self.dest_text.is_empty(), |this| {
                        this.child(
                            MonoButton::new(
                                SharedString::from(format!(
                                    "transcode-dispatch-clear-folder-{tab_id}"
                                )),
                                self.host.t("transcode.dispatch.useDefaultFolder", cx),
                            )
                            .variant(MonoButtonVariant::Ghost)
                            .size(MonoButtonSize::Xs)
                            .build(&theme, cx)
                            .on_click(move |_, _, cx| {
                                clear_dir.update(cx, |this, cx| this.set_dest(String::new(), cx));
                            }),
                        )
                    }),
            );

        let footer = div()
            .flex_shrink_0()
            .flex_row_dir(cx)
            .items_center()
            .justify_end()
            .gap_2()
            .px(metrics::SPACE_12)
            .py(metrics::SPACE_8)
            .bg(theme.bg)
            .border_t(px(1.))
            .border_color(theme.border)
            .child(
                MonoButton::new(
                    SharedString::from(format!("transcode-dispatch-cancel-{tab_id}")),
                    self.host.t("transcode.dispatch.cancel", cx),
                )
                .variant(MonoButtonVariant::Secondary)
                .size(MonoButtonSize::Sm)
                .build(&theme, cx)
                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            )
            .child(
                MonoButton::new(
                    SharedString::from(format!("transcode-dispatch-start-{tab_id}")),
                    self.host.t("transcode.dispatch.start", cx),
                )
                .variant(MonoButtonVariant::Primary)
                .size(MonoButtonSize::Sm)
                .build(&theme, cx)
                .disabled(ids.is_empty() || self.presets.is_empty())
                .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
            );

        pane_shell(
            SharedString::from(format!("transcode-dispatch-scroll-{tab_id}")),
            theme,
            div()
                .flex_row_dir(cx)
                .items_center()
                .gap_1()
                .child(Icon::new(IconName::RefreshCw).size(metrics::ICON_SIZE_SM))
                .child(self.host.t("transcode.dispatch.title", cx)),
            div(),
            body,
            cx,
        )
        .id(SharedString::from(format!(
            "transcode-dispatch-pane-{tab_id}"
        )))
        .test_support()
        .track_focus(&self.focus)
        .child(footer)
    }
}

fn format_preset_specs(preset: &TranscodePreset, host: &PluginHost, cx: &App) -> String {
    let codec = preset.codec.to_uppercase();
    if preset.lossless {
        host.t_args("transcode.presetLossless", &[("codec", &codec)], cx)
    } else if preset.variable_bitrate && preset.bitrate_kbps.is_none() {
        host.t_args("transcode.presetVbr", &[("codec", &codec)], cx)
    } else if preset.variable_bitrate {
        host.t_args(
            "transcode.presetBitrateVbr",
            &[
                ("codec", &codec),
                (
                    "bitrate",
                    &preset.bitrate_kbps.unwrap_or_default().to_string(),
                ),
            ],
            cx,
        )
    } else {
        host.t_args(
            "transcode.presetBitrate",
            &[
                ("codec", &codec),
                (
                    "bitrate",
                    &preset.bitrate_kbps.unwrap_or_default().to_string(),
                ),
            ],
            cx,
        )
    }
}

fn preset_grid_cols(width: f32) -> u16 {
    match width {
        width if width >= 540. => 3,
        width if width >= 320. => 2,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_grid_uses_compact_breakpoints() {
        for (width, columns) in [(319., 1), (320., 2), (539., 2), (540., 3)] {
            assert_eq!(preset_grid_cols(width), columns);
        }
    }
}
