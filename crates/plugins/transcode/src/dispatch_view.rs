//! Compact task-creation tool window (`transcode.dispatch`).
//!
//! Picks any available [`rv_core::TranscodePresetConfig`], optional output folder override
//! via native OS folder picker (never a hand-typed path input), and conflict policy, then
//! enqueues into [`rv_app::AppService::transcode_enqueue`] and closes itself.

use std::fmt;
use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, RadioGroup, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, FocusHandle, FontWeight, IntoElement, ParentElement, Render, ScrollHandle,
    SharedString, Styled, Subscription, Window, div, px,
};
use rv_app::EnqueueTranscodeInput;
use rv_components::{
    AlertBanner, AlertTone, BadgeVariant, ControlSize, FieldRow, MonoButton, MonoButtonVariant,
    MonoSegmentedTab, MonoSegmentedTabs, PaneFooter, PaneHeader, PaneHeaderDensity, ScrollArea,
    SelectableCard, StatusBadge, SurfaceCard, ToastTone,
};
use rv_core::{
    TrackDetail, TrackIdsParams, TranscodeBitrateMode, TranscodeConflictPolicy,
    TranscodePresetConfig, TranscodePresetId, TranscodeTargetFormat,
};
use rv_plugin_api::pane::observed_text;
use rv_plugin_api::tasks::spawn_blocking;
use rv_plugin_api::{HostEvent, PluginHost};
use rv_ui_kit::theme::{metrics, mono_font_family, tabular_font_features};

use crate::state::TranscodeDispatchState;
use crate::{SETTINGS_PAGE_PRESETS, TRANSCODE_PLUGIN, dedup_positive_ids};

/// Task-dispatch window view for `"transcode.dispatch"`.
pub struct TranscodeDispatchView {
    host: PluginHost,
    tab_id: SharedString,
    focus: FocusHandle,
    scroll: ScrollHandle,
    dest_text: String,
    available_presets: Vec<TranscodePresetConfig>,
    tracks: Vec<TrackDetail>,
    loaded_ids: Option<Vec<i64>>,
    load_gen: u64,
    error_message: Option<String>,
    _host_sub: Subscription,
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

fn conflict_policy_index(policy: TranscodeConflictPolicy) -> usize {
    match policy {
        TranscodeConflictPolicy::AppendNumber => 0,
        TranscodeConflictPolicy::SkipExisting => 1,
        TranscodeConflictPolicy::Overwrite => 2,
    }
}

fn conflict_policy_from_index(index: usize) -> TranscodeConflictPolicy {
    match index {
        1 => TranscodeConflictPolicy::SkipExisting,
        2 => TranscodeConflictPolicy::Overwrite,
        _ => TranscodeConflictPolicy::AppendNumber,
    }
}

fn builtin_id_matches_config(builtin: TranscodePresetId, cfg: &TranscodePresetConfig) -> bool {
    use rv_core::TranscodeTargetFormat as F;
    matches!(
        (builtin, cfg.format),
        (TranscodePresetId::Flac, F::Flac)
            | (TranscodePresetId::Wav, F::WavRf64)
            | (TranscodePresetId::Aiff, F::Aiff)
            | (TranscodePresetId::W64, F::Wave64)
            | (TranscodePresetId::Dsf, F::Dsf)
            | (TranscodePresetId::WavPack, F::WavPack)
            | (TranscodePresetId::Alac, F::Alac)
            | (TranscodePresetId::Aac256, F::Aac)
            | (TranscodePresetId::Opus160, F::Opus)
            | (TranscodePresetId::Mp3Cbr320, F::Mp3)
    )
}

impl TranscodeDispatchView {
    pub fn new(
        tab_id: SharedString,
        host: PluginHost,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let available_presets = Self::load_available_presets(&host, cx);
        let dest_text = host
            .services()
            .tab(&tab_id, cx)
            .as_ref()
            .map(|record| TranscodeDispatchState::from_record(record, &host, cx))
            .map(|tab| tab.dest_dir)
            .unwrap_or_default();
        let events = host.services().events(cx);
        let host_sub = cx.subscribe(&events, |this: &mut Self, _, event, cx| match event {
            HostEvent::LibraryChanged { .. } => {
                this.loaded_ids = None;
                this.load_gen = this.load_gen.wrapping_add(1);
                cx.notify();
            }
            HostEvent::PluginSettingsChanged { plugin } if *plugin == TRANSCODE_PLUGIN => {
                this.available_presets = Self::load_available_presets(&this.host, cx);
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
        Self {
            host,
            tab_id,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            dest_text,
            available_presets,
            tracks: Vec::new(),
            loaded_ids: None,
            load_gen: 0,
            error_message: None,
            _host_sub: host_sub,
        }
    }

    fn load_available_presets(host: &PluginHost, cx: &App) -> Vec<TranscodePresetConfig> {
        let app = host.services().app(cx);
        app.transcode_presets()
            .unwrap_or_else(|_| TranscodePresetConfig::builtin_defaults())
            .into_iter()
            .filter(|preset| app.is_transcode_preset_available(preset))
            .collect()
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

    fn selected_preset<'a>(
        &'a self,
        tab: &TranscodeDispatchState,
    ) -> Option<&'a TranscodePresetConfig> {
        if let Some(cfg_id) = tab.preset_config_id.as_deref()
            && let Some(found) = self.available_presets.iter().find(|p| p.id == cfg_id)
        {
            return Some(found);
        }
        self.available_presets
            .iter()
            .find(|p| builtin_id_matches_config(tab.preset_id, p))
            .or_else(|| self.available_presets.first())
    }

    /// Update the destination folder override path stored on this dispatch window.
    pub fn set_dest(&mut self, value: String, cx: &mut Context<Self>) {
        if self.dest_text == value {
            return;
        }
        self.dest_text = value.clone();
        self.write_tab(cx, |tab| tab.dest_dir = value);
        cx.notify();
    }

    /// Select a built-in preset identifier on this dispatch window.
    pub fn set_preset(&self, preset: TranscodePresetId, cx: &mut Context<Self>) {
        let matching_cfg = self
            .available_presets
            .iter()
            .find(|p| builtin_id_matches_config(preset, p))
            .map(|p| p.id.clone());
        self.write_tab(cx, |tab| {
            tab.preset_id = preset;
            tab.preset_config_id = matching_cfg;
        });
    }

    /// Select a user-configured [`TranscodePresetConfig`] by ID.
    pub fn set_preset_config_id(&self, preset_id: String, cx: &mut Context<Self>) {
        let conflict = self
            .available_presets
            .iter()
            .find(|p| p.id == preset_id)
            .map(|p| p.conflict_policy);
        self.write_tab(cx, |tab| {
            tab.preset_config_id = Some(preset_id);
            if let Some(policy) = conflict {
                tab.conflict_policy = policy;
            }
        });
    }

    pub fn set_conflict_policy(&self, policy: TranscodeConflictPolicy, cx: &mut Context<Self>) {
        self.write_tab(cx, |tab| tab.conflict_policy = policy);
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

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        if !self.host.services().native_dialogs_enabled(cx) {
            return;
        }
        spawn_blocking(
            &self.host,
            cx,
            || rfd::FileDialog::new().pick_folder(),
            |this, path, cx| {
                if let Some(path) = path {
                    this.set_dest(path.to_string_lossy().into_owned(), cx);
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
        let tab = self.tab(cx);
        let track_ids = dedup_positive_ids(&tab.target_track_ids);
        if track_ids.is_empty() {
            return;
        }
        let Some(selected) = self.selected_preset(&tab).cloned() else {
            return;
        };
        let dest = rv_core::js_trim(&self.dest_text).to_owned();
        let dest_dir = (!dest.is_empty()).then(|| PathBuf::from(&dest));
        let count = track_ids.len();
        let input = EnqueueTranscodeInput::from_preset(
            selected,
            track_ids,
            tab.worklist_id.filter(|&id| id > 0),
            dest_dir,
            Some(tab.conflict_policy),
        );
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

fn format_preset_config_summary(
    preset: &TranscodePresetConfig,
    host: &PluginHost,
    cx: &App,
) -> String {
    let fmt = preset.format.upper_token();
    if preset.format.is_lossy() {
        match preset.bitrate_mode {
            TranscodeBitrateMode::Vbr => {
                format!("{fmt} · VBR V{}", preset.vbr_quality)
            }
            TranscodeBitrateMode::Cbr => {
                format!("{fmt} · {} kbps", preset.bitrate_kbps)
            }
        }
    } else {
        host.t_args("transcode.presetLossless", &[("codec", fmt)], cx)
    }
}

impl Render for TranscodeDispatchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.tab(cx);
        self.ensure_tracks(&tab.target_track_ids, cx);
        if tab.dest_dir != self.dest_text {
            self.dest_text = tab.dest_dir.clone();
        }

        let tab_id = self.tab_id.clone();
        let services = self.host.services();
        let theme = services.theme(cx);
        let width = services.pane_size(&tab_id, window, cx).width.as_f32();
        let ids = tab.target_track_ids.clone();
        let selected_id = self.selected_preset(&tab).map(|p| p.id.clone());
        let cue = self.tracks.iter().any(|track| track.row.cue_path.is_some());
        let has_pcm = !self.tracks.is_empty()
            && self
                .tracks
                .iter()
                .any(|track| !crate::track_is_dsd(&track.row));

        let mut body = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .pb(metrics::SPACE_16);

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
                    .font_weight(FontWeight::MEDIUM)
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

        let cols: u16 = if width >= 480. { 2 } else { 1 };
        let mut presets_group = RadioGroup::new(SharedString::from(format!(
            "transcode-dispatch-presets-{tab_id}"
        )))
        .aria_label(self.host.t("transcode.dispatch.presetLabel", cx))
        .grid()
        .grid_cols(cols)
        .gap(metrics::SPACE_8);

        for (index, preset) in self.available_presets.iter().enumerate() {
            let selected = selected_id.as_deref() == Some(preset.id.as_str());
            let dsf_blocked = preset.format == TranscodeTargetFormat::Dsf && has_pcm;
            let specs = if dsf_blocked {
                self.host.t("transcode.presets.dsfRequiresDsd", cx)
            } else {
                format_preset_config_summary(preset, &self.host, cx)
            };
            let kind = if !preset.format.is_lossy() {
                self.host.t("transcode.presetKindLossless", cx)
            } else if preset.bitrate_mode == TranscodeBitrateMode::Vbr {
                self.host.t("transcode.presetKindVbr", cx)
            } else {
                self.host.t("transcode.presetKindCbr", cx)
            };
            let cfg_id = preset.id.clone();
            let fmt_slug = preset.format.as_str();
            let pane = cx.entity();
            let aria_summary = format!("{} {specs}", preset.name);

            presets_group = presets_group.child(
                SelectableCard::new(
                    SharedString::from(format!("transcode-dispatch-preset-{tab_id}-{fmt_slug}")),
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
                .disabled(dsf_blocked)
                .set_position(index + 1, self.available_presets.len())
                .accessibility_label(SharedString::from(aria_summary))
                .flex_row_dir(cx)
                .items_center()
                .justify_between()
                .gap(metrics::SPACE_8)
                .p(metrics::SPACE_10)
                .cursor_pointer()
                .on_change(move |_, _, cx| {
                    let next_id = cfg_id.clone();
                    pane.update(cx, |this, cx| this.set_preset_config_id(next_id, cx));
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
                                .text_size(metrics::FONT_SIZE_SM)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.fg)
                                .truncate()
                                .child(observed_text(preset.name.clone())),
                        )
                        .child(
                            div()
                                .text_size(metrics::FONT_SIZE_2XS)
                                .text_color(theme.fg_2)
                                .font_family(mono_font_family(cx))
                                .truncate()
                                .child(observed_text(specs)),
                        ),
                )
                .child(StatusBadge::new(
                    SharedString::from(format!("transcode-dispatch-kind-{tab_id}-{}", preset.id)),
                    kind,
                    if !preset.format.is_lossy() {
                        BadgeVariant::Ok
                    } else {
                        BadgeVariant::Neutral
                    },
                    theme,
                )),
            );
        }

        let dest_summary = if self.dest_text.trim().is_empty() {
            self.host.t("transcode.dispatch.outputSameAsSource", cx)
        } else {
            self.host.t_args(
                "transcode.dispatch.outputCustomDir",
                &[("path", self.dest_text.as_str())],
                cx,
            )
        };
        let choose_pane = cx.entity();
        let clear_pane = cx.entity();
        let folder_controls = div()
            .flex_row_dir(cx)
            .flex_wrap()
            .items_center()
            .gap(metrics::SPACE_8)
            .child(
                MonoButton::new(
                    SharedString::from(format!("transcode-dispatch-choose-{tab_id}")),
                    self.host.t("transcode.dispatch.chooseFolder", cx),
                )
                .variant(MonoButtonVariant::Secondary)
                .size(ControlSize::Compact)
                .icon(IconName::FolderOpen)
                .build(&theme, cx)
                .on_click(move |_, _, cx| {
                    choose_pane.update(cx, |this, cx| this.choose_folder(cx));
                }),
            )
            .when(!self.dest_text.is_empty(), |row| {
                row.child(
                    MonoButton::new(
                        SharedString::from(format!("transcode-dispatch-clear-folder-{tab_id}")),
                        self.host.t("transcode.dispatch.useDefaultFolder", cx),
                    )
                    .variant(MonoButtonVariant::Ghost)
                    .size(ControlSize::Compact)
                    .build(&theme, cx)
                    .on_click(move |_, _, cx| {
                        clear_pane.update(cx, |this, cx| this.set_dest(String::new(), cx));
                    }),
                )
            });

        let conflict_pane = cx.entity();
        let conflict_tabs = MonoSegmentedTabs::new(
            SharedString::from(format!("transcode-dispatch-conflict-{tab_id}")),
            theme,
        )
        .size(ControlSize::Compact)
        .selected_index(conflict_policy_index(tab.conflict_policy))
        .tabs(vec![
            MonoSegmentedTab::new(self.host.t("transcode.presets.conflict.appendNumber", cx)),
            MonoSegmentedTab::new(self.host.t("transcode.presets.conflict.skipExisting", cx)),
            MonoSegmentedTab::new(self.host.t("transcode.presets.conflict.overwrite", cx)),
        ])
        .on_select(move |ix, _, cx| {
            conflict_pane.update(cx, |this, cx| {
                this.set_conflict_policy(conflict_policy_from_index(ix), cx);
            });
        });

        body = body.child(presets_group).child(
            SurfaceCard::subtle(theme)
                .id(SharedString::from(format!(
                    "transcode-dispatch-options-{tab_id}"
                )))
                .p(metrics::SPACE_12)
                .flex()
                .flex_col()
                .gap(metrics::SPACE_12)
                .child(
                    FieldRow::new(
                        format!("transcode-dispatch-dest-row-{tab_id}"),
                        self.host.t("transcode.dispatch.destinationLabel", cx),
                        theme,
                    )
                    .hint(Some(dest_summary.into()))
                    .control(folder_controls),
                )
                .child(
                    FieldRow::new(
                        format!("transcode-dispatch-conflict-row-{tab_id}"),
                        self.host.t("transcode.dispatch.conflictPolicy", cx),
                        theme,
                    )
                    .control(conflict_tabs),
                ),
        );

        let selected_dsf_blocked = self
            .selected_preset(&tab)
            .is_some_and(|p| p.format == TranscodeTargetFormat::Dsf && has_pcm);
        let host_manage = self.host.clone();
        let footer = PaneFooter::new(
            SharedString::from(format!("transcode-dispatch-footer-{tab_id}")),
            theme,
        )
        .leading(
            MonoButton::new(
                SharedString::from(format!("transcode-dispatch-manage-{tab_id}")),
                self.host.t("transcode.menu.managePresets", cx),
            )
            .variant(MonoButtonVariant::Ghost)
            .size(ControlSize::Compact)
            .icon(IconName::SlidersHorizontal)
            .build(&theme, cx)
            .on_click(move |_, _, cx| {
                host_manage.services().open_settings_page(
                    TRANSCODE_PLUGIN,
                    SETTINGS_PAGE_PRESETS,
                    cx,
                );
            }),
        )
        .trailing(
            MonoButton::new(
                SharedString::from(format!("transcode-dispatch-cancel-{tab_id}")),
                self.host.t("transcode.dispatch.cancel", cx),
            )
            .variant(MonoButtonVariant::Secondary)
            .size(ControlSize::Default)
            .build(&theme, cx)
            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
        )
        .trailing(
            MonoButton::new(
                SharedString::from(format!("transcode-dispatch-start-{tab_id}")),
                self.host.t("transcode.dispatch.start", cx),
            )
            .variant(MonoButtonVariant::Primary)
            .size(ControlSize::Default)
            .build(&theme, cx)
            .disabled(ids.is_empty() || self.available_presets.is_empty() || selected_dsf_blocked)
            .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
        );

        let header = PaneHeader::new(
            SharedString::from(format!("transcode-dispatch-header-{tab_id}")),
            theme,
        )
        .density(PaneHeaderDensity::Standard)
        .icon(IconName::RefreshCw)
        .title(self.host.t("transcode.dispatch.title", cx));

        div()
            .id(SharedString::from(format!(
                "transcode-dispatch-pane-{tab_id}"
            )))
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .min_h(px(0.))
            .min_w(px(0.))
            .bg(theme.bg)
            .flex()
            .flex_col()
            .child(header)
            .child(
                ScrollArea::new(
                    SharedString::from(format!("transcode-dispatch-scroll-{tab_id}")),
                    self.scroll.clone(),
                )
                .p(metrics::SPACE_12)
                .child(body),
            )
            .child(footer)
    }
}
