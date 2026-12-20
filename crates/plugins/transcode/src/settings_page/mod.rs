//! 4-level Settings page (`批量转码 → 转码预设`) for managing [`rv_core::TranscodePresetConfig`].

mod detail;
mod vars_popover;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable as _, IntoElement, ParentElement,
    Render, ScrollHandle, SharedString, Styled, Subscription, Window, div, px,
};
use rv_components::{
    BadgeVariant, CollectionCard, CollectionToolbar, ControlSize, EmptyDensity, EntityListRow,
    Icon, InputState, MonoButton, MonoButtonVariant, MonoInput, MonoSwitch, ScrollArea,
    StatusBadge, ToastTone,
};
use rv_core::{
    AppCapabilities, DspPreset, MediaCodecCapabilities, SettingsPatch, SupportedPlatform,
    TranscodeBitrateMode, TranscodeEncoderChoice, TranscodeOutputDirPolicy, TranscodePresetConfig,
    TranscodeTargetFormat,
};
use rv_plugin_api::pane::{fresh_input, sync_input, watch_input};
use rv_plugin_api::settings::{SettingsPageChrome, SettingsPageView, settings_empty_state};
use rv_plugin_api::tasks::spawn_blocking;
use rv_plugin_api::{HostEvent, PluginHost};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::TRANSCODE_PLUGIN;

const FILTER_INPUT_W: gpui_kit::Pixels = px(200.);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum TranscodePresetDetailTab {
    #[default]
    EncodingAndAudio,
    OutputAndNaming,
}

impl TranscodePresetDetailTab {
    pub(super) const fn index(self) -> usize {
        match self {
            Self::EncodingAndAudio => 0,
            Self::OutputAndNaming => 1,
        }
    }

    pub(super) const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::OutputAndNaming,
            _ => Self::EncodingAndAudio,
        }
    }
}

pub(super) fn format_has_ffmpeg_encoder(
    format: TranscodeTargetFormat,
    codecs: &MediaCodecCapabilities,
) -> bool {
    if !codecs.ffmpeg_present {
        return false;
    }
    let has = |enc: &str| codecs.ffmpeg_encoders.iter().any(|e| e == enc);
    match format {
        TranscodeTargetFormat::Flac => has("flac"),
        TranscodeTargetFormat::Alac => has("alac"),
        TranscodeTargetFormat::WavPack => has("wavpack"),
        TranscodeTargetFormat::WavRf64 => has("pcm_s16le") || has("pcm_s24le"),
        TranscodeTargetFormat::Aiff => has("pcm_s16be") || has("pcm_s24be"),
        TranscodeTargetFormat::Wave64 => has("pcm_s16le") || has("pcm_s24le"),
        TranscodeTargetFormat::Dsf => false,
        TranscodeTargetFormat::Aac => has("aac") || has("aac_at") || has("libfdk_aac"),
        TranscodeTargetFormat::Opus => has("libopus") || has("opus"),
        TranscodeTargetFormat::Mp3 => has("libmp3lame") || has("mp3_mf"),
    }
}

pub(super) fn available_encoders_for_format(
    format: TranscodeTargetFormat,
    caps: &AppCapabilities,
) -> Vec<(TranscodeEncoderChoice, &'static str)> {
    if format == TranscodeTargetFormat::Aac && caps.platform == SupportedPlatform::Linux {
        return vec![(
            TranscodeEncoderChoice::Ffmpeg,
            "transcode.presets.encoder.ffmpeg",
        )];
    }
    let mut choices = vec![(
        TranscodeEncoderChoice::Auto,
        "transcode.presets.encoder.auto",
    )];
    if format.has_pure_rust_encoder() {
        choices.push((
            TranscodeEncoderChoice::PureRust,
            "transcode.presets.encoder.pureRust",
        ));
    }
    if format == TranscodeTargetFormat::Aac && caps.media_codecs.platform_aac_encoder.is_some() {
        match caps.platform {
            SupportedPlatform::Darwin => choices.push((
                TranscodeEncoderChoice::PlatformNative,
                "transcode.presets.encoder.appleAudioToolbox",
            )),
            SupportedPlatform::Win32 => choices.push((
                TranscodeEncoderChoice::PlatformNative,
                "transcode.presets.encoder.mediaFoundation",
            )),
            SupportedPlatform::Linux => {}
        }
    }
    if format_has_ffmpeg_encoder(format, &caps.media_codecs) {
        choices.push((
            TranscodeEncoderChoice::Ffmpeg,
            "transcode.presets.encoder.ffmpeg",
        ));
    }
    choices
}

pub(super) fn encoder_summary_label(
    encoder: TranscodeEncoderChoice,
    caps: &AppCapabilities,
    host: &PluginHost,
    cx: &App,
) -> String {
    match encoder {
        TranscodeEncoderChoice::Auto => host.t("transcode.presets.encoder.auto", cx),
        TranscodeEncoderChoice::PureRust => host.t("transcode.presets.encoder.pureRust", cx),
        TranscodeEncoderChoice::PlatformNative => match caps.platform {
            SupportedPlatform::Darwin => host.t("transcode.presets.encoder.appleAudioToolbox", cx),
            SupportedPlatform::Win32 => host.t("transcode.presets.encoder.mediaFoundation", cx),
            SupportedPlatform::Linux => host.t("transcode.presets.encoder.auto", cx),
        },
        TranscodeEncoderChoice::Ffmpeg => host.t("transcode.presets.encoder.ffmpeg", cx),
    }
}

/// Interactive 4-level settings view for `批量转码 → 转码预设` (`("transcode", "presets")`).
pub struct TranscodePresetsSettingsView {
    pub(super) host: PluginHost,
    pub(super) presets: Vec<TranscodePresetConfig>,
    pub(super) dsp_presets: Vec<DspPreset>,
    pub(super) selected_preset_id: Option<String>,
    pub(super) detail_tab: TranscodePresetDetailTab,
    pub(super) vars_open: bool,
    pub(super) filter_input: Entity<InputState>,
    pub(super) filter_query: String,
    pub(super) name_input: Entity<InputState>,
    pub(super) template_input: Entity<InputState>,
    pub(super) synced_for: Option<(String, String, String)>,
    pub(super) syncing: bool,
    pub(super) focus: FocusHandle,
    pub(super) list_scroll: ScrollHandle,
    pub(super) detail_scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

rv_core::impl_debug_non_exhaustive!(TranscodePresetsSettingsView);

impl TranscodePresetsSettingsView {
    pub fn new(host: PluginHost, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = host.services().app(cx);
        let presets = app
            .transcode_presets()
            .unwrap_or_else(|_| TranscodePresetConfig::builtin_defaults());
        let dsp_presets = app.dsp_workspace_settings().presets;

        let filter_placeholder = host.t("transcode.presets.filterPlaceholder", cx);
        let name_placeholder = host.t("transcode.presets.nameLabel", cx);
        let template_placeholder = host.t("transcode.presets.namingTemplate", cx);
        let filter_input = cx.new(|cx| fresh_input(&filter_placeholder, window, cx));
        let name_input = cx.new(|cx| fresh_input(&name_placeholder, window, cx));
        let template_input = cx.new(|cx| fresh_input(&template_placeholder, window, cx));

        let events = host.services().events(cx);
        let mut subs = Vec::new();
        subs.push(cx.subscribe(&events, |this, _, event, cx| {
            if matches!(
                event,
                HostEvent::PluginSettingsChanged { .. } | HostEvent::LibraryChanged { .. }
            ) {
                this.reload_from_app(cx);
            }
        }));
        subs.push(watch_input(&filter_input, &host, cx, |this, cx| {
            let val = this.filter_input.read(cx).value().to_string();
            if this.filter_query != val {
                this.filter_query = val;
                cx.notify();
            }
        }));
        subs.push(watch_input(&name_input, &host, cx, |this, cx| {
            if this.syncing {
                return;
            }
            let val = this.name_input.read(cx).value().to_string();
            let trimmed = val.trim().to_owned();
            if !trimmed.is_empty() {
                this.mutate_selected(|preset| preset.name = trimmed, cx);
            }
        }));
        subs.push(watch_input(&template_input, &host, cx, |this, cx| {
            if this.syncing {
                return;
            }
            let val = this.template_input.read(cx).value().to_string();
            this.mutate_selected(|preset| preset.naming_template = val, cx);
        }));

        Self {
            host,
            presets,
            dsp_presets,
            selected_preset_id: None,
            detail_tab: TranscodePresetDetailTab::EncodingAndAudio,
            vars_open: false,
            filter_input,
            filter_query: String::new(),
            name_input,
            template_input,
            synced_for: None,
            syncing: false,
            focus: cx.focus_handle(),
            list_scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            _subs: subs,
        }
    }

    pub fn presets(&self) -> &[TranscodePresetConfig] {
        &self.presets
    }

    pub fn selected_preset(&self) -> Option<&TranscodePresetConfig> {
        let id = self.selected_preset_id.as_deref()?;
        self.presets.iter().find(|p| p.id == id)
    }

    fn reload_from_app(&mut self, cx: &mut Context<Self>) {
        let app = self.host.services().app(cx);
        if let Ok(next) = app.transcode_presets() {
            self.presets = next;
        }
        self.dsp_presets = app.dsp_workspace_settings().presets;
        if let Some(sel) = self.selected_preset_id.as_deref()
            && !self.presets.iter().any(|p| p.id == sel)
        {
            self.selected_preset_id = None;
        }
        cx.notify();
    }

    pub(super) fn persist_presets(&mut self, cx: &mut Context<Self>) {
        let next = self.presets.clone();
        let app = self.host.services().app(cx);
        if let Err(err) = app.set_settings(SettingsPatch {
            transcode_presets: Some(Some(next)),
            ..SettingsPatch::default()
        }) {
            self.host
                .services()
                .push_toast(err.message, ToastTone::Err, cx);
            return;
        }
        self.host
            .services()
            .notify_plugin_settings_changed(TRANSCODE_PLUGIN, cx);
        cx.notify();
    }

    pub(super) fn mutate_selected(
        &mut self,
        edit: impl FnOnce(&mut TranscodePresetConfig),
        cx: &mut Context<Self>,
    ) {
        let Some(sel_id) = self.selected_preset_id.clone() else {
            return;
        };
        let Some(target) = self.presets.iter_mut().find(|p| p.id == sel_id) else {
            return;
        };
        let before = target.clone();
        edit(target);
        if *target != before {
            self.persist_presets(cx);
        }
    }

    pub fn enter_detail(&mut self, preset_id: String, cx: &mut Context<Self>) {
        if self.presets.iter().any(|p| p.id == preset_id) {
            self.selected_preset_id = Some(preset_id);
            self.detail_tab = TranscodePresetDetailTab::EncodingAndAudio;
            self.vars_open = false;
            self.synced_for = None;
            cx.notify();
        }
    }

    pub fn exit_detail(&mut self, cx: &mut Context<Self>) {
        if self.selected_preset_id.take().is_some() {
            self.vars_open = false;
            self.synced_for = None;
            cx.notify();
        }
    }

    pub fn create_preset(&mut self, cx: &mut Context<Self>) {
        let mut idx = self.presets.len() + 1;
        let id = loop {
            let candidate = format!("custom-preset-{idx}");
            if !self.presets.iter().any(|p| p.id == candidate) {
                break candidate;
            }
            idx += 1;
        };
        let name = self.host.t_args(
            "transcode.presets.newDefaultName",
            &[("index", &idx.to_string())],
            cx,
        );
        let mut new_preset = TranscodePresetConfig::builtin_defaults()
            .into_iter()
            .next()
            .unwrap_or_else(|| TranscodePresetConfig {
                id: id.clone(),
                name: name.clone(),
                show_in_context_menu: true,
                format: TranscodeTargetFormat::Flac,
                encoder: TranscodeEncoderChoice::Auto,
                compression_level: 5,
                bitrate_mode: TranscodeBitrateMode::Vbr,
                bitrate_kbps: 256,
                vbr_quality: 0,
                target_sample_rate_hz: None,
                target_bit_depth: None,
                dither_mode: rv_core::DitherMode::Off,
                dsp_selection: rv_core::TranscodeDspSelection::Disabled,
                output_dir: TranscodeOutputDirPolicy::SameAsSource,
                naming_template: rv_core::DEFAULT_TRANSCODE_NAMING_TEMPLATE.to_owned(),
                conflict_policy: rv_core::TranscodeConflictPolicy::AppendNumber,
                copy_tags: true,
                embed_cover: true,
            });
        new_preset.id = id.clone();
        new_preset.name = name;
        self.presets.push(new_preset);
        self.selected_preset_id = Some(id);
        self.detail_tab = TranscodePresetDetailTab::EncodingAndAudio;
        self.vars_open = false;
        self.synced_for = None;
        self.persist_presets(cx);
    }

    pub fn delete_preset(&mut self, preset_id: &str, cx: &mut Context<Self>) {
        if self.presets.len() <= 1 {
            let msg = self.host.t("transcode.presets.cannotDeleteLast", cx);
            self.host.services().push_toast(msg, ToastTone::Warn, cx);
            return;
        }
        let prev_len = self.presets.len();
        self.presets.retain(|p| p.id != preset_id);
        if self.presets.len() != prev_len {
            if self.selected_preset_id.as_deref() == Some(preset_id) {
                self.selected_preset_id = None;
            }
            self.persist_presets(cx);
        }
    }

    pub fn toggle_context_menu(&mut self, preset_id: &str, enabled: bool, cx: &mut Context<Self>) {
        if let Some(p) = self.presets.iter_mut().find(|p| p.id == preset_id)
            && p.show_in_context_menu != enabled
        {
            p.show_in_context_menu = enabled;
            self.persist_presets(cx);
        }
    }

    pub(super) fn choose_custom_output_dir(&mut self, cx: &mut Context<Self>) {
        if !self.host.services().native_dialogs_enabled(cx) {
            return;
        }
        spawn_blocking(
            &self.host,
            cx,
            || rfd::FileDialog::new().pick_folder(),
            |this, path, cx| {
                if let Some(folder) = path {
                    let path_str = folder.to_string_lossy().into_owned();
                    this.mutate_selected(
                        |preset| {
                            preset.output_dir =
                                TranscodeOutputDirPolicy::CustomDir { path: path_str };
                        },
                        cx,
                    );
                }
            },
        );
    }

    fn render_master_list(&self, theme: MonoTheme, cx: &mut Context<Self>) -> AnyElement {
        let view_add = cx.entity();
        let filter_aria = self.host.t("transcode.presets.filterPlaceholder", cx);
        let filter_control = MonoInput::new(&self.filter_input, theme)
            .id("transcode-presets-filter-input")
            .size(ControlSize::Default)
            .prefix(Icon::new(IconName::Search).xsmall().text_color(theme.fg_3))
            .cleanable(true)
            .aria_label(filter_aria)
            .w(FILTER_INPUT_W);

        let toolbar = CollectionToolbar::new(
            "transcode-presets-toolbar",
            "transcode-presets-primary-add",
            self.host.t("transcode.presets.addPreset", cx),
            theme,
        )
        .on_add(move |_, _, cx| {
            view_add.update(cx, |this, cx| this.create_preset(cx));
        })
        .trailing(filter_control);

        let app = self.host.services().app(cx);
        let caps = app.app_capabilities();
        let query = self.filter_query.trim().to_lowercase();
        let filtered: Vec<&TranscodePresetConfig> = self
            .presets
            .iter()
            .filter(|preset| {
                if query.is_empty() {
                    return true;
                }
                preset.name.to_lowercase().contains(&query)
                    || preset.format.upper_token().to_lowercase().contains(&query)
                    || preset.naming_template.to_lowercase().contains(&query)
            })
            .collect();

        let body: AnyElement = if filtered.is_empty() {
            div()
                .px(metrics::SPACE_24)
                .child(settings_empty_state(
                    "transcode-presets-empty",
                    IconName::Disc3,
                    self.host.t("transcode.noPresets", cx),
                    "",
                    EmptyDensity::Compact,
                    theme,
                ))
                .into_any_element()
        } else {
            let can_delete = self.presets.len() > 1;
            let mut card = CollectionCard::new("transcode-presets-card", theme);
            for preset in filtered {
                let pid = preset.id.clone();
                let available = app.is_transcode_preset_available(preset);
                let enc_label = encoder_summary_label(preset.encoder, &caps, &self.host, cx);
                let fmt_token = preset.format.upper_token();
                let subtitle = if preset.format.is_lossy() {
                    match preset.bitrate_mode {
                        TranscodeBitrateMode::Vbr => {
                            format!("{fmt_token} · {enc_label} · VBR V{}", preset.vbr_quality)
                        }
                        TranscodeBitrateMode::Cbr => {
                            format!("{fmt_token} · {enc_label} · {} kbps", preset.bitrate_kbps)
                        }
                    }
                } else {
                    format!("{fmt_token} · {enc_label}")
                };

                let ctx_badge = if preset.show_in_context_menu {
                    StatusBadge::new(
                        SharedString::from(format!("transcode-preset-ctx-badge-{pid}")),
                        self.host.t("transcode.presets.contextMenuBadge", cx),
                        BadgeVariant::Ok,
                        theme,
                    )
                } else {
                    StatusBadge::new(
                        SharedString::from(format!("transcode-preset-ctx-badge-{pid}")),
                        self.host.t("transcode.presets.hiddenBadge", cx),
                        BadgeVariant::Neutral,
                        theme,
                    )
                };

                let view_switch = cx.entity();
                let pid_switch = pid.clone();
                let switch_label = self.host.t("transcode.presets.showInContextMenu", cx);
                let ctx_switch = MonoSwitch::new(
                    SharedString::from(format!("transcode-preset-ctx-switch-{pid}")),
                    theme,
                )
                .checked(preset.show_in_context_menu)
                .accessibility_label(switch_label)
                .on_change(move |&checked, _, cx| {
                    let id = pid_switch.clone();
                    view_switch.update(cx, |this, cx| this.toggle_context_menu(&id, checked, cx));
                });

                let view_del = cx.entity();
                let pid_del = pid.clone();
                let del_label = self.host.t("transcode.presets.deleteConfirm", cx);
                let delete_btn = MonoButton::icon_only(
                    SharedString::from(format!("transcode-preset-delete-{pid}")),
                    IconName::Trash,
                    del_label.clone(),
                )
                .variant(MonoButtonVariant::Ghost)
                .size(ControlSize::Compact)
                .build(&theme, cx)
                .disabled(!can_delete)
                .accessibility_label(del_label)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let id = pid_del.clone();
                    view_del.update(cx, |this, cx| this.delete_preset(&id, cx));
                });

                let view_select = cx.entity();
                let pid_select = pid.clone();
                let mut row = EntityListRow::new(
                    SharedString::from(format!("transcode-preset-row-{pid}")),
                    preset.name.clone(),
                    theme,
                )
                .icon(IconName::Disc3)
                .subtitle(subtitle)
                .trailing(ctx_badge)
                .trailing(ctx_switch)
                .trailing(delete_btn)
                .on_click(move |_, _, cx| {
                    let id = pid_select.clone();
                    view_select.update(cx, |this, cx| this.enter_detail(id, cx));
                });

                if !available {
                    row = row.title_badge(StatusBadge::new(
                        SharedString::from(format!("transcode-preset-ffmpeg-badge-{pid}")),
                        self.host.t("transcode.presets.requiresFfmpeg", cx),
                        BadgeVariant::Warn,
                        theme,
                    ));
                }

                card = card.row(row);
            }
            card.into_any_element()
        };

        div()
            .id("transcode-presets-master")
            .test_support()
            .size_full()
            .min_h(px(0.))
            .min_w(px(0.))
            .flex()
            .flex_col()
            .child(toolbar)
            .child(
                ScrollArea::new("transcode-presets-list-scroll", self.list_scroll.clone())
                    .scrollbar_id("transcode-presets-list-scrollbar")
                    .child(body),
            )
            .into_any_element()
    }
}

impl SettingsPageView for TranscodePresetsSettingsView {
    fn chrome(&mut self, _narrow: bool, cx: &mut Context<Self>) -> SettingsPageChrome {
        let Some(preset) = self.selected_preset() else {
            return SettingsPageChrome::default();
        };
        let entity = cx.entity();
        SettingsPageChrome {
            breadcrumb: Some(preset.name.clone()),
            on_exit_detail: Some(Box::new(move |_, cx| {
                entity.update(cx, |this, cx| this.exit_detail(cx));
            })),
            ..SettingsPageChrome::default()
        }
    }

    fn navigate(&mut self, item: Option<&str>, _window: &mut Window, cx: &mut Context<Self>) {
        match item {
            Some(id) if self.presets.iter().any(|p| p.id == id) => {
                self.enter_detail(id.to_owned(), cx);
            }
            _ => self.exit_detail(cx),
        }
    }

    fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        if self
            .filter_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(self.filter_input.clone());
        }
        if self.name_input.read(cx).focus_handle(cx).is_focused(window) {
            return Some(self.name_input.clone());
        }
        if self
            .template_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return Some(self.template_input.clone());
        }
        None
    }

    fn cancel_confirmation(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.selected_preset_id.is_some() {
            self.exit_detail(cx);
            true
        } else {
            false
        }
    }
}

impl Render for TranscodePresetsSettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.host.services().theme(cx);
        if let Some(preset) = self.selected_preset().cloned() {
            let needs_sync = self.synced_for.as_ref().is_none_or(|(id, name, tpl)| {
                id != &preset.id || name != &preset.name || tpl != &preset.naming_template
            });
            if needs_sync {
                self.syncing = true;
                sync_input(&self.name_input, &preset.name, window, cx);
                sync_input(&self.template_input, &preset.naming_template, window, cx);
                self.syncing = false;
                self.synced_for = Some((
                    preset.id.clone(),
                    preset.name.clone(),
                    preset.naming_template.clone(),
                ));
            }
            return div()
                .id("transcode-presets-settings-root")
                .test_support()
                .track_focus(&self.focus)
                .size_full()
                .bg(theme.bg)
                .child(self.render_detail(&preset, theme, cx));
        }

        div()
            .id("transcode-presets-settings-root")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .bg(theme.bg)
            .child(self.render_master_list(theme, cx))
    }
}
