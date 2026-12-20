//! Level-4 detail view (`编码与音频处理 | 输出与命名规则`) for [`super::TranscodePresetsSettingsView`].

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, Pixels, SharedString, Styled, div, px,
};
use rv_components::{
    AlertBanner, AlertTone, BadgeVariant, ControlSize, DetailPageScaffold, FieldLabel, FieldRow,
    MonoButton, MonoButtonVariant, MonoCheckbox, MonoDropdownSelect, MonoInput, MonoSegmentedTab,
    MonoSegmentedTabs, MonoSwitch, SelectOption, SettingsCard, StatusBadge, SurfaceCard,
    UnderlineTab,
};
use rv_core::{
    DitherMode, TRANSCODE_QUICK_TEMPLATES, TranscodeBitrateMode, TranscodeConflictPolicy,
    TranscodeDspSelection, TranscodeEncoderChoice, TranscodeNamingContext,
    TranscodeOutputDirPolicy, TranscodePresetConfig, TranscodeTargetBitDepth,
    TranscodeTargetFormat, render_transcode_relative_path,
};
use rv_plugin_api::pane::observed_text;
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family};

use super::vars_popover::render_variables_popover;
use super::{
    TranscodePresetDetailTab, TranscodePresetsSettingsView, available_encoders_for_format,
    encoder_summary_label,
};

const FORMAT_MENU_MAX_W: Pixels = px(320.);
const FORMAT_MENU_MAX_H: Pixels = px(280.);
const NAME_INPUT_W: Pixels = px(240.);

fn format_display_name(format: TranscodeTargetFormat) -> &'static str {
    match format {
        TranscodeTargetFormat::Flac => "FLAC (.flac)",
        TranscodeTargetFormat::Alac => "Apple Lossless ALAC (.m4a)",
        TranscodeTargetFormat::WavPack => "WavPack (.wv)",
        TranscodeTargetFormat::WavRf64 => "WAV / RF64 (.wav)",
        TranscodeTargetFormat::Aiff => "AIFF (.aiff)",
        TranscodeTargetFormat::Wave64 => "Sony Wave64 (.w64)",
        TranscodeTargetFormat::Dsf => "1-bit DSD (.dsf)",
        TranscodeTargetFormat::Aac => "AAC (.m4a)",
        TranscodeTargetFormat::Opus => "Opus (.opus)",
        TranscodeTargetFormat::Mp3 => "MP3 (.mp3)",
    }
}

fn conflict_index(policy: TranscodeConflictPolicy) -> usize {
    match policy {
        TranscodeConflictPolicy::AppendNumber => 0,
        TranscodeConflictPolicy::SkipExisting => 1,
        TranscodeConflictPolicy::Overwrite => 2,
    }
}

fn conflict_from_index(index: usize) -> TranscodeConflictPolicy {
    match index {
        1 => TranscodeConflictPolicy::SkipExisting,
        2 => TranscodeConflictPolicy::Overwrite,
        _ => TranscodeConflictPolicy::AppendNumber,
    }
}

impl TranscodePresetsSettingsView {
    pub(super) fn render_detail(
        &self,
        preset: &TranscodePresetConfig,
        theme: MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let app = self.host.services().app(cx);
        let available = app.is_transcode_preset_available(preset);

        let content = match self.detail_tab {
            TranscodePresetDetailTab::EncodingAndAudio => {
                self.render_encoding_and_audio_tab(preset, theme, cx)
            }
            TranscodePresetDetailTab::OutputAndNaming => {
                self.render_output_and_naming_tab(preset, theme, cx)
            }
        };

        let view_back = cx.entity();
        let view_tabs = cx.entity();
        let mut scaffold = DetailPageScaffold::new(
            SharedString::from(format!("transcode-preset-detail-{}", preset.id)),
            "transcode-presets-back",
            self.host.t("transcode.presets.back", cx),
            preset.name.clone(),
            "transcode-preset-detail-scroll",
            self.detail_scroll.clone(),
            theme,
        )
        .icon(IconName::Disc3)
        .on_back(move |_, _, cx| {
            view_back.update(cx, |this, cx| this.exit_detail(cx));
        })
        .tabs(
            "transcode-preset-detail-tabs",
            vec![
                UnderlineTab::new(
                    "transcode-preset-tab-encoding",
                    self.host.t("transcode.tabs.encodingAndAudio", cx),
                ),
                UnderlineTab::new(
                    "transcode-preset-tab-naming",
                    self.host.t("transcode.tabs.outputAndNaming", cx),
                ),
            ],
            self.detail_tab.index(),
            move |ix, _, cx| {
                view_tabs.update(cx, |this, cx| {
                    this.detail_tab = TranscodePresetDetailTab::from_index(ix);
                    this.vars_open = false;
                    cx.notify();
                });
            },
        )
        .body_child(content);

        if !available {
            scaffold = scaffold.title_badge(StatusBadge::new(
                "transcode-preset-detail-ffmpeg-badge",
                self.host.t("transcode.presets.requiresFfmpeg", cx),
                BadgeVariant::Warn,
                theme,
            ));
        }

        scaffold.into_any_element()
    }

    fn render_encoding_and_audio_tab(
        &self,
        preset: &TranscodePresetConfig,
        theme: MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let app = self.host.services().app(cx);
        let caps = app.app_capabilities();
        let requires_ffmpeg = self.host.t("transcode.presets.requiresFfmpeg", cx);

        let name_label = self.host.t("transcode.presets.nameLabel", cx);
        let name_row = FieldRow::new("transcode-preset-name-row", name_label.clone(), theme)
            .control(
                MonoInput::new(&self.name_input, theme)
                    .id("transcode-preset-name-input")
                    .size(ControlSize::Default)
                    .aria_label(name_label)
                    .w(NAME_INPUT_W),
            );

        // Keep ALL formats visible; mark FFmpeg-unavailable formats disabled with a "需要 FFmpeg" badge.
        let format_options: Vec<SelectOption<TranscodeTargetFormat>> = TranscodeTargetFormat::ALL
            .into_iter()
            .map(|fmt| {
                let mut probe = preset.clone();
                probe.format = fmt;
                let fmt_available = app.is_transcode_preset_available(&probe);
                let mut opt = SelectOption::new(
                    format!("transcode-format-opt-{}", fmt.as_str()),
                    format_display_name(fmt),
                    fmt,
                    fmt == preset.format,
                )
                .disabled(!fmt_available);
                if !fmt_available {
                    opt = opt.badge(
                        format!("transcode-format-ffmpeg-badge-{}", fmt.as_str()),
                        requires_ffmpeg.clone(),
                        BadgeVariant::Warn,
                        false,
                    );
                }
                opt
            })
            .collect();

        let view_fmt = cx.entity();
        let format_picker = MonoDropdownSelect::new(
            "transcode-preset-format-select",
            format_display_name(preset.format),
            format_options,
            theme,
        )
        .max_menu_width(FORMAT_MENU_MAX_W)
        .max_menu_height(FORMAT_MENU_MAX_H)
        .on_select(move |next_format, _, cx| {
            view_fmt.update(cx, |this, cx| {
                let next_caps = this.host.services().app(cx).app_capabilities();
                let valid_encoders = available_encoders_for_format(next_format, &next_caps);
                this.mutate_selected(
                    |p| {
                        p.format = next_format;
                        if !valid_encoders.iter().any(|(e, _)| *e == p.encoder) {
                            p.encoder = valid_encoders
                                .first()
                                .map(|(e, _)| *e)
                                .unwrap_or(TranscodeEncoderChoice::Auto);
                        }
                        if !next_format.supports_pcm_processing() {
                            p.target_sample_rate_hz = None;
                            p.target_bit_depth = None;
                            p.dither_mode = DitherMode::Off;
                        } else if !next_format.supports_float32()
                            && p.target_bit_depth == Some(TranscodeTargetBitDepth::Float32)
                        {
                            p.target_bit_depth = None;
                        }
                    },
                    cx,
                );
            });
        });

        let format_row = FieldRow::new(
            "transcode-preset-format-row",
            self.host.t("transcode.presets.formatLabel", cx),
            theme,
        )
        .control(format_picker);

        // Per-format encoder selector: on Linux AAC, render disabled FFmpeg-only dropdown.
        let encoder_choices = available_encoders_for_format(preset.format, &caps);
        let encoder_single = encoder_choices.len() == 1;
        let current_enc_label = if encoder_single {
            self.host.t(encoder_choices[0].1, cx)
        } else {
            encoder_summary_label(preset.encoder, &caps, &self.host, cx)
        };
        let encoder_options: Vec<SelectOption<TranscodeEncoderChoice>> = encoder_choices
            .iter()
            .map(|&(enc, key)| {
                SelectOption::new(
                    format!("transcode-encoder-opt-{enc:?}").to_lowercase(),
                    self.host.t(key, cx),
                    enc,
                    enc == preset.encoder,
                )
            })
            .collect();
        let view_enc = cx.entity();
        let encoder_picker = MonoDropdownSelect::new(
            "transcode-preset-encoder-select",
            current_enc_label,
            encoder_options,
            theme,
        )
        .disabled(encoder_single)
        .on_select(move |next_enc, _, cx| {
            view_enc.update(cx, |this, cx| {
                this.mutate_selected(|p| p.encoder = next_enc, cx);
            });
        });
        let encoder_row = FieldRow::new(
            "transcode-preset-encoder-row",
            self.host.t("transcode.presets.encoderLabel", cx),
            theme,
        )
        .control(encoder_picker);

        let mut encoding_card = SettingsCard::new("transcode-preset-encoding-card", theme)
            .flush_margin()
            .field_row(name_row)
            .field_row(format_row)
            .field_row(encoder_row);

        if preset.format == TranscodeTargetFormat::Flac {
            let comp_options: Vec<SelectOption<u8>> = (0u8..=8)
                .map(|lvl| {
                    SelectOption::new(
                        format!("transcode-comp-opt-{lvl}"),
                        format!("Level {lvl}"),
                        lvl,
                        lvl == preset.compression_level,
                    )
                })
                .collect();
            let view_comp = cx.entity();
            let comp_picker = MonoDropdownSelect::new(
                "transcode-preset-compression-select",
                format!("Level {}", preset.compression_level),
                comp_options,
                theme,
            )
            .on_select(move |lvl, _, cx| {
                view_comp.update(cx, |this, cx| {
                    this.mutate_selected(|p| p.compression_level = lvl, cx);
                });
            });
            encoding_card = encoding_card.field_row(
                FieldRow::new(
                    "transcode-preset-compression-row",
                    self.host.t("transcode.presets.compressionLevel", cx),
                    theme,
                )
                .control(comp_picker),
            );
        }

        if preset.format.is_lossy() {
            let view_mode = cx.entity();
            let mode_tabs = MonoSegmentedTabs::new("transcode-preset-bitrate-mode", theme)
                .size(ControlSize::Default)
                .selected_index(usize::from(
                    preset.bitrate_mode == TranscodeBitrateMode::Cbr,
                ))
                .tabs(vec![
                    MonoSegmentedTab::new(self.host.t("transcode.presetKindVbr", cx)),
                    MonoSegmentedTab::new(self.host.t("transcode.presetKindCbr", cx)),
                ])
                .on_select(move |ix, _, cx| {
                    let next = if ix == 1 {
                        TranscodeBitrateMode::Cbr
                    } else {
                        TranscodeBitrateMode::Vbr
                    };
                    view_mode.update(cx, |this, cx| {
                        this.mutate_selected(|p| p.bitrate_mode = next, cx);
                    });
                });
            encoding_card = encoding_card.field_row(
                FieldRow::new(
                    "transcode-preset-bitrate-mode-row",
                    self.host.t("transcode.presets.bitrateMode", cx),
                    theme,
                )
                .control(mode_tabs),
            );

            if preset.bitrate_mode == TranscodeBitrateMode::Vbr {
                let vbr_options: Vec<SelectOption<u8>> = (0u8..=5)
                    .map(|q| {
                        SelectOption::new(
                            format!("transcode-vbr-opt-{q}"),
                            format!("V{q}"),
                            q,
                            q == preset.vbr_quality,
                        )
                    })
                    .collect();
                let view_vbr = cx.entity();
                let vbr_picker = MonoDropdownSelect::new(
                    "transcode-preset-vbr-select",
                    format!("V{}", preset.vbr_quality),
                    vbr_options,
                    theme,
                )
                .on_select(move |q, _, cx| {
                    view_vbr.update(cx, |this, cx| {
                        this.mutate_selected(|p| p.vbr_quality = q, cx);
                    });
                });
                encoding_card = encoding_card.field_row(
                    FieldRow::new(
                        "transcode-preset-vbr-row",
                        self.host.t("transcode.presets.vbrQuality", cx),
                        theme,
                    )
                    .control(vbr_picker),
                );
            } else {
                let rates: &[u16] = &[128, 160, 192, 256, 320];
                let cbr_options: Vec<SelectOption<u16>> = rates
                    .iter()
                    .copied()
                    .map(|kbps| {
                        SelectOption::new(
                            format!("transcode-cbr-opt-{kbps}"),
                            format!("{kbps} kbps"),
                            kbps,
                            kbps == preset.bitrate_kbps,
                        )
                    })
                    .collect();
                let view_cbr = cx.entity();
                let cbr_picker = MonoDropdownSelect::new(
                    "transcode-preset-cbr-select",
                    format!("{} kbps", preset.bitrate_kbps),
                    cbr_options,
                    theme,
                )
                .on_select(move |kbps, _, cx| {
                    view_cbr.update(cx, |this, cx| {
                        this.mutate_selected(|p| p.bitrate_kbps = kbps, cx);
                    });
                });
                encoding_card = encoding_card.field_row(
                    FieldRow::new(
                        "transcode-preset-cbr-row",
                        self.host.t("transcode.presets.bitrateKbps", cx),
                        theme,
                    )
                    .control(cbr_picker),
                );
            }
        }

        let mut col = div()
            .id("transcode-preset-encoding-panel")
            .test_support()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_16)
            .child(encoding_card);

        // PCM audio processing: max sample rate cap, bit depth & dither, DSP preset, context menu.
        let mut audio_card = SettingsCard::new("transcode-preset-audio-card", theme).flush_margin();
        if !preset.format.supports_pcm_processing() {
            col = col.child(
                AlertBanner::new(
                    "transcode-preset-dsp-dsf-notice",
                    AlertTone::Info,
                    self.host.t("transcode.presets.dspDsfUnsupported", cx),
                    "",
                    theme,
                )
                .compact(),
            );
        } else {
            let sr_choices: [(&str, String, Option<u32>); 7] = [
                (
                    "keep",
                    self.host
                        .t("transcode.dispatch.targetSampleRateOption.keepSource", cx),
                    None,
                ),
                (
                    "44100",
                    self.host
                        .t("transcode.dispatch.targetSampleRateOption.hz44100", cx),
                    Some(44_100),
                ),
                (
                    "48000",
                    self.host
                        .t("transcode.dispatch.targetSampleRateOption.hz48000", cx),
                    Some(48_000),
                ),
                (
                    "88200",
                    self.host
                        .t("transcode.dispatch.targetSampleRateOption.hz88200", cx),
                    Some(88_200),
                ),
                (
                    "96000",
                    self.host
                        .t("transcode.dispatch.targetSampleRateOption.hz96000", cx),
                    Some(96_000),
                ),
                (
                    "176400",
                    self.host
                        .t("transcode.dispatch.targetSampleRateOption.hz176400", cx),
                    Some(176_400),
                ),
                (
                    "192000",
                    self.host
                        .t("transcode.dispatch.targetSampleRateOption.hz192000", cx),
                    Some(192_000),
                ),
            ];
            let current_sr_label = sr_choices
                .iter()
                .find(|(_, _, val)| *val == preset.target_sample_rate_hz)
                .map(|(_, l, _)| l.clone())
                .unwrap_or_else(|| sr_choices[0].1.clone());
            let sr_options: Vec<SelectOption<Option<u32>>> = sr_choices
                .into_iter()
                .map(|(slug, label, val)| {
                    SelectOption::new(
                        format!("transcode-sr-opt-{slug}"),
                        label,
                        val,
                        val == preset.target_sample_rate_hz,
                    )
                })
                .collect();
            let view_sr = cx.entity();
            let sr_picker = MonoDropdownSelect::new(
                "transcode-preset-samplerate-select",
                current_sr_label,
                sr_options,
                theme,
            )
            .on_select(move |next_sr, _, cx| {
                view_sr.update(cx, |this, cx| {
                    this.mutate_selected(|p| p.target_sample_rate_hz = next_sr, cx);
                });
            });
            audio_card = audio_card.field_row(
                FieldRow::new(
                    "transcode-preset-samplerate-row",
                    self.host.t("transcode.presets.sampleRate", cx),
                    theme,
                )
                .control(sr_picker),
            );

            if !preset.format.is_lossy() {
                let mut depth_choices = vec![
                    (
                        "keep",
                        self.host
                            .t("transcode.dispatch.targetBitDepthOption.keepSource", cx),
                        None,
                    ),
                    (
                        "int16",
                        self.host
                            .t("transcode.dispatch.targetBitDepthOption.int16", cx),
                        Some(TranscodeTargetBitDepth::Int16),
                    ),
                    (
                        "int24",
                        self.host
                            .t("transcode.dispatch.targetBitDepthOption.int24", cx),
                        Some(TranscodeTargetBitDepth::Int24),
                    ),
                ];
                if preset.format.supports_float32() {
                    depth_choices.push((
                        "float32",
                        self.host
                            .t("transcode.dispatch.targetBitDepthOption.float32", cx),
                        Some(TranscodeTargetBitDepth::Float32),
                    ));
                }
                let current_depth_label = depth_choices
                    .iter()
                    .find(|(_, _, val)| *val == preset.target_bit_depth)
                    .map(|(_, l, _)| l.clone())
                    .unwrap_or_else(|| depth_choices[0].1.clone());
                let depth_options: Vec<SelectOption<Option<TranscodeTargetBitDepth>>> =
                    depth_choices
                        .into_iter()
                        .map(|(slug, label, val)| {
                            SelectOption::new(
                                format!("transcode-depth-opt-{slug}"),
                                label,
                                val,
                                val == preset.target_bit_depth,
                            )
                        })
                        .collect();
                let view_depth = cx.entity();
                let depth_picker = MonoDropdownSelect::new(
                    "transcode-preset-bitdepth-select",
                    current_depth_label,
                    depth_options,
                    theme,
                )
                .on_select(move |next_depth, _, cx| {
                    view_depth.update(cx, |this, cx| {
                        this.mutate_selected(|p| p.target_bit_depth = next_depth, cx);
                    });
                });
                audio_card = audio_card.field_row(
                    FieldRow::new(
                        "transcode-preset-bitdepth-row",
                        self.host.t("transcode.dispatch.targetBitDepth", cx),
                        theme,
                    )
                    .control(depth_picker),
                );

                let dither_choices = [
                    (
                        "off",
                        self.host.t("transcode.dispatch.ditherOption.off", cx),
                        DitherMode::Off,
                    ),
                    (
                        "tpdf",
                        self.host.t("transcode.dispatch.ditherOption.tpdf", cx),
                        DitherMode::Tpdf,
                    ),
                    (
                        "shibata",
                        self.host.t("transcode.dispatch.ditherOption.shibata", cx),
                        DitherMode::Shibata,
                    ),
                ];
                let current_dither = dither_choices
                    .iter()
                    .find(|(_, _, d)| *d == preset.dither_mode)
                    .map(|(_, l, _)| l.clone())
                    .unwrap_or_else(|| dither_choices[0].1.clone());
                let dither_opts: Vec<SelectOption<DitherMode>> = dither_choices
                    .into_iter()
                    .map(|(slug, label, mode)| {
                        SelectOption::new(
                            format!("transcode-dither-opt-{slug}"),
                            label,
                            mode,
                            mode == preset.dither_mode,
                        )
                    })
                    .collect();
                let view_dither = cx.entity();
                let dither_picker = MonoDropdownSelect::new(
                    "transcode-preset-dither-select",
                    current_dither,
                    dither_opts,
                    theme,
                )
                .on_select(move |next_dither, _, cx| {
                    view_dither.update(cx, |this, cx| {
                        this.mutate_selected(|p| p.dither_mode = next_dither, cx);
                    });
                });
                audio_card = audio_card.field_row(
                    FieldRow::new(
                        "transcode-preset-dither-row",
                        self.host.t("transcode.dispatch.ditherMode", cx),
                        theme,
                    )
                    .control(dither_picker),
                );
            }

            let disabled_label = self.host.t("transcode.dsp.disabled", cx);
            let mut dsp_options: Vec<SelectOption<usize>> = vec![SelectOption::new(
                "transcode-dsp-opt-disabled",
                disabled_label.clone(),
                0usize,
                preset.dsp_selection == TranscodeDspSelection::Disabled,
            )];
            for (idx, dsp_preset) in self.dsp_presets.iter().enumerate() {
                let sel = TranscodeDspSelection::Preset {
                    preset_id: dsp_preset.id.clone(),
                };
                dsp_options.push(SelectOption::new(
                    format!("transcode-dsp-opt-{}", dsp_preset.id),
                    dsp_preset.name.clone(),
                    idx + 1,
                    preset.dsp_selection == sel,
                ));
            }
            let current_dsp_label = match &preset.dsp_selection {
                TranscodeDspSelection::Disabled => disabled_label,
                TranscodeDspSelection::Preset { preset_id } => self
                    .dsp_presets
                    .iter()
                    .find(|p| &p.id == preset_id)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| preset_id.clone()),
            };
            let view_dsp = cx.entity();
            let dsp_ids: Vec<String> = self.dsp_presets.iter().map(|p| p.id.clone()).collect();
            let dsp_picker = MonoDropdownSelect::new(
                "transcode-preset-dsp-select",
                current_dsp_label,
                dsp_options,
                theme,
            )
            .on_select(move |choice_idx, _, cx| {
                let next_dsp = if choice_idx == 0 {
                    TranscodeDspSelection::Disabled
                } else if let Some(id) = dsp_ids.get(choice_idx - 1) {
                    TranscodeDspSelection::Preset {
                        preset_id: id.clone(),
                    }
                } else {
                    return;
                };
                view_dsp.update(cx, |this, cx| {
                    this.mutate_selected(|p| p.dsp_selection = next_dsp, cx);
                });
            });
            audio_card = audio_card.field_row(
                FieldRow::new(
                    "transcode-preset-dsp-row",
                    self.host.t("transcode.presets.dspSelection", cx),
                    theme,
                )
                .control(dsp_picker),
            );
        }

        let ctx_label = self.host.t("transcode.presets.showInContextMenu", cx);
        let view_ctx = cx.entity();
        let ctx_switch = MonoSwitch::new("transcode-preset-detail-ctx-switch", theme)
            .checked(preset.show_in_context_menu)
            .accessibility_label(ctx_label.clone())
            .on_change(move |&checked, _, cx| {
                view_ctx.update(cx, |this, cx| {
                    this.mutate_selected(|p| p.show_in_context_menu = checked, cx);
                });
            });
        audio_card = audio_card.field_row(
            FieldRow::new("transcode-preset-detail-ctx-row", ctx_label, theme).control(ctx_switch),
        );

        col.child(audio_card).into_any_element()
    }

    fn render_output_and_naming_tab(
        &self,
        preset: &TranscodePresetConfig,
        theme: MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_custom_dir = matches!(
            preset.output_dir,
            TranscodeOutputDirPolicy::CustomDir { .. }
        );
        let custom_dir_hint = match &preset.output_dir {
            TranscodeOutputDirPolicy::SameAsSource => None,
            TranscodeOutputDirPolicy::CustomDir { path } if !path.is_empty() => {
                Some(SharedString::from(path.clone()))
            }
            TranscodeOutputDirPolicy::CustomDir { .. } => None,
        };

        let view_out = cx.entity();
        let view_pick = cx.entity();
        let out_tabs = MonoSegmentedTabs::new("transcode-preset-output-policy", theme)
            .size(ControlSize::Default)
            .selected_index(usize::from(is_custom_dir))
            .tabs(vec![
                MonoSegmentedTab::new(self.host.t("transcode.presets.outputSameAsSource", cx)),
                MonoSegmentedTab::new(self.host.t("transcode.presets.outputCustom", cx)),
            ])
            .on_select(move |ix, _, cx| {
                if ix == 0 {
                    view_out.update(cx, |this, cx| {
                        this.mutate_selected(
                            |p| p.output_dir = TranscodeOutputDirPolicy::SameAsSource,
                            cx,
                        );
                    });
                } else {
                    view_out.update(cx, |this, cx| this.choose_custom_output_dir(cx));
                }
            });

        let out_controls = div()
            .flex_row_dir(cx)
            .flex_wrap()
            .items_center()
            .gap(metrics::SPACE_8)
            .child(out_tabs)
            .when(is_custom_dir, |row| {
                row.child(
                    MonoButton::new(
                        "transcode-preset-choose-dir-btn",
                        self.host.t("transcode.dispatch.chooseFolder", cx),
                    )
                    .variant(MonoButtonVariant::Secondary)
                    .size(ControlSize::Default)
                    .icon(IconName::FolderOpen)
                    .build(&theme, cx)
                    .on_click(move |_, _, cx| {
                        view_pick.update(cx, |this, cx| this.choose_custom_output_dir(cx));
                    }),
                )
            });

        let view_conflict = cx.entity();
        let conflict_tabs = MonoSegmentedTabs::new("transcode-preset-conflict-policy", theme)
            .size(ControlSize::Default)
            .selected_index(conflict_index(preset.conflict_policy))
            .tabs(vec![
                MonoSegmentedTab::new(self.host.t("transcode.presets.conflict.appendNumber", cx)),
                MonoSegmentedTab::new(self.host.t("transcode.presets.conflict.skipExisting", cx)),
                MonoSegmentedTab::new(self.host.t("transcode.presets.conflict.overwrite", cx)),
            ])
            .on_select(move |ix, _, cx| {
                let next = conflict_from_index(ix);
                view_conflict.update(cx, |this, cx| {
                    this.mutate_selected(|p| p.conflict_policy = next, cx);
                });
            });

        let quick_options: Vec<SelectOption<usize>> = TRANSCODE_QUICK_TEMPLATES
            .iter()
            .enumerate()
            .map(|(idx, &(slug, tpl))| {
                SelectOption::new(
                    format!("transcode-quick-tpl-{slug}"),
                    tpl,
                    idx,
                    preset.naming_template == tpl,
                )
            })
            .collect();
        let view_quick = cx.entity();
        let quick_picker = MonoDropdownSelect::new(
            "transcode-preset-quick-template",
            preset.naming_template.clone(),
            quick_options,
            theme,
        )
        .on_select(move |idx, _, cx| {
            if let Some(&(_, tpl)) = TRANSCODE_QUICK_TEMPLATES.get(idx) {
                view_quick.update(cx, |this, cx| {
                    this.synced_for = None;
                    this.mutate_selected(|p| p.naming_template = tpl.to_owned(), cx);
                });
            }
        });

        let vars_popover = render_variables_popover(self, theme, cx);

        let sample_ctx = TranscodeNamingContext::sample_preview(preset.format);
        let preview_path = render_transcode_relative_path(&preset.naming_template, &sample_ctx)
            .to_string_lossy()
            .into_owned();

        let copy_tags_label = self.host.t("transcode.presets.copyTags", cx);
        let view_tags = cx.entity();
        let tags_checkbox = MonoCheckbox::new("transcode-preset-copy-tags-switch")
            .small()
            .theme(theme)
            .checked(preset.copy_tags)
            .accessibility_label(copy_tags_label.clone())
            .on_change(move |&checked, _, cx| {
                view_tags.update(cx, |this, cx| {
                    this.mutate_selected(|p| p.copy_tags = checked, cx);
                });
            });

        let embed_cover_label = self.host.t("transcode.presets.embedCover", cx);
        let view_cover = cx.entity();
        let cover_checkbox = MonoCheckbox::new("transcode-preset-embed-cover-switch")
            .small()
            .theme(theme)
            .checked(preset.embed_cover)
            .accessibility_label(embed_cover_label.clone())
            .on_change(move |&checked, _, cx| {
                view_cover.update(cx, |this, cx| {
                    this.mutate_selected(|p| p.embed_cover = checked, cx);
                });
            });

        let tpl_label = self.host.t("transcode.presets.namingTemplate", cx);
        let template_block = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_8)
            .child(
                div()
                    .w_full()
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_between()
                    .gap(metrics::SPACE_8)
                    .child(FieldLabel::new(tpl_label.clone(), theme))
                    .child(vars_popover),
            )
            .child(
                MonoInput::new(&self.template_input, theme)
                    .id("transcode-preset-template-input")
                    .size(ControlSize::Default)
                    .aria_label(tpl_label),
            )
            .child(
                SurfaceCard::recessed(theme)
                    .id("transcode-preset-live-preview")
                    .p(metrics::SPACE_12)
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_4)
                    .child(
                        div()
                            .text_size(metrics::FONT_SIZE_2XS)
                            .text_color(theme.fg_3)
                            .child(observed_text(
                                self.host.t("transcode.presets.livePreview", cx),
                            )),
                    )
                    .child(
                        div()
                            .font_family(mono_font_family(cx))
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg)
                            .child(observed_text(preview_path)),
                    ),
            );

        let output_card = SettingsCard::new("transcode-preset-output-card", theme)
            .flush_margin()
            .field_row(
                FieldRow::new(
                    "transcode-preset-output-row",
                    self.host.t("transcode.presets.outputPolicy", cx),
                    theme,
                )
                .hint(custom_dir_hint)
                .control(out_controls),
            )
            .field_row(
                FieldRow::new(
                    "transcode-preset-quick-row",
                    self.host.t("transcode.presets.quickTemplate", cx),
                    theme,
                )
                .control(quick_picker),
            )
            .item(
                div()
                    .px(metrics::SPACE_16)
                    .py(metrics::SPACE_12)
                    .child(template_block),
            );

        let metadata_card = SettingsCard::new("transcode-preset-metadata-card", theme)
            .flush_margin()
            .field_row(
                FieldRow::new(
                    "transcode-preset-conflict-row",
                    self.host.t("transcode.dispatch.conflictPolicy", cx),
                    theme,
                )
                .control(conflict_tabs),
            )
            .field_row(
                FieldRow::new("transcode-preset-copy-tags-row", copy_tags_label, theme)
                    .control(tags_checkbox),
            )
            .field_row(
                FieldRow::new("transcode-preset-embed-cover-row", embed_cover_label, theme)
                    .control(cover_checkbox),
            );

        div()
            .id("transcode-preset-naming-panel")
            .test_support()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_16)
            .child(output_card)
            .child(metadata_card)
            .into_any_element()
    }
}
