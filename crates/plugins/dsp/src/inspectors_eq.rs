//! Compact parameter inspectors for EQ, Convolver, Resampler, and Crossfeed processors (`#01..#05`).

use std::path::Path;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Rems,
    SharedString, Styled as _, div, rems,
};
use rv_components::{
    ControlSize, FieldRow, MonoButton, MonoButtonVariant, MonoDropdownSelect, MonoSegmentedTab,
    MonoSegmentedTabs, MonoSwitch, SelectOption, SliderState, SurfaceCard, TrackSlider,
};
use rv_core::{
    ConvolverConfig, CrossfeedDspConfig, CrossfeedPreset, DspProcessorConfig, EqCurvePreset,
    GraphicEqBandCount, GraphicEqConfig, MAX_PEQ_BANDS, ParametricEqConfig, PeqBandConfig,
    PeqChannelTarget, PeqFilterKind, ResamplerAlgorithm, ResamplerDspConfig, ResamplerPhaseMode,
    ResamplerRateTarget,
};
use rv_plugin_api::PluginHost;
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::geq_convolver_viz::{render_convolver_envelope_canvas, render_vertical_geq_faders};
use crate::model::DspSharedModel;
use crate::rta_peq_canvas::format_freq_short;
use crate::view::DspStudioView;

const PEQ_CANVAS_H: Rems = rems(184. / rv_core::REM_BASE_PX);
const SLIDER_W: Rems = rems(164. / rv_core::REM_BASE_PX);

const FIXED_RESAMPLER_RATES_HZ: [u32; 10] = [
    44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000, 705_600, 768_000,
];

pub(crate) struct EqSliders<'a> {
    pub preamp: &'a Entity<SliderState>,
    pub band_freq: &'a Entity<SliderState>,
    pub band_gain: &'a Entity<SliderState>,
    pub band_q: &'a Entity<SliderState>,
    pub ir_mix: &'a Entity<SliderState>,
    pub ir_trim: &'a Entity<SliderState>,
    pub crossfeed_cutoff: &'a Entity<SliderState>,
    pub crossfeed_feed: &'a Entity<SliderState>,
}

fn eq_curve_key(curve: EqCurvePreset) -> &'static str {
    match curve {
        EqCurvePreset::Flat => "dsp.curve.flat",
        EqCurvePreset::Classical => "dsp.curve.classical",
        EqCurvePreset::VocalNearfield => "dsp.curve.vocalNearfield",
        EqCurvePreset::JazzAcoustic => "dsp.curve.jazzAcoustic",
        EqCurvePreset::RockDynamic => "dsp.curve.rockDynamic",
        EqCurvePreset::BassBoost => "dsp.curve.bassBoost",
        EqCurvePreset::TrebleSmooth => "dsp.curve.trebleSmooth",
        EqCurvePreset::StudioMonitor => "dsp.curve.studioMonitor",
        EqCurvePreset::Custom => "dsp.curve.custom",
    }
}

fn filter_kind_key(kind: PeqFilterKind) -> &'static str {
    match kind {
        PeqFilterKind::Peaking => "dsp.peq.kind.peaking",
        PeqFilterKind::LowShelf => "dsp.peq.kind.lowShelf",
        PeqFilterKind::HighShelf => "dsp.peq.kind.highShelf",
        PeqFilterKind::LowPass => "dsp.peq.kind.lowPass",
        PeqFilterKind::HighPass => "dsp.peq.kind.highPass",
        PeqFilterKind::Notch => "dsp.peq.kind.notch",
        PeqFilterKind::BandPass => "dsp.peq.kind.bandPass",
        PeqFilterKind::AllPass => "dsp.peq.kind.allPass",
    }
}

fn channel_key(channel: PeqChannelTarget) -> &'static str {
    match channel {
        PeqChannelTarget::StereoLinked => "dsp.peq.channel.stereo",
        PeqChannelTarget::LeftOnly => "dsp.peq.channel.left",
        PeqChannelTarget::RightOnly => "dsp.peq.channel.right",
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "PEQ inspector binds shared model, interactive RTA/PEQ canvas, and band sliders"
)]
pub(crate) fn render_parametric_eq_inspector(
    view: Entity<DspStudioView>,
    model: Entity<DspSharedModel>,
    host: &PluginHost,
    cfg: &ParametricEqConfig,
    selected_band: usize,
    canvas: AnyElement,
    sliders: &EqSliders<'_>,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let curve_options: Vec<SelectOption<EqCurvePreset>> = EqCurvePreset::BUILTIN
        .iter()
        .copied()
        .map(|preset| {
            SelectOption::new(
                format!("dsp-peq-curve-{preset:?}"),
                host.t(eq_curve_key(preset), cx).to_owned(),
                preset,
                cfg.curve == preset,
            )
        })
        .collect();
    let m_curve = model.clone();
    let curve_picker = MonoDropdownSelect::new(
        "dsp-peq-curve-select",
        host.t(eq_curve_key(cfg.curve), cx),
        curve_options,
        theme,
    )
    .size(ControlSize::Compact)
    .align_end()
    .on_select(move |preset, _, cx| {
        m_curve.update(cx, |state, cx| {
            state.mutate_selected_processor(true, cx, |proc| {
                if let DspProcessorConfig::ParametricEq(peq) = proc {
                    peq.curve = preset;
                    peq.bands = preset.to_peq_bands();
                }
            });
        });
    });

    let preamp_label = format!(
        "{} ({:+.1} dB)",
        host.t("dsp.peq.preamp", cx),
        cfg.preamp_db
    );
    let m_auto = model.clone();
    let auto_preamp = cfg.auto_preamp;

    let mut chips = Vec::with_capacity(cfg.bands.len() + 1);
    for (idx, band) in cfg.bands.iter().enumerate() {
        let is_sel = selected_band == idx;
        let v_chip = view.clone();
        let chip_label = format!("#{} {}", idx + 1, format_freq_short(band.freq_hz));
        chips.push(
            MonoButton::new(
                SharedString::from(format!("dsp-peq-band-chip-{idx}")),
                chip_label,
            )
            .variant(if is_sel {
                MonoButtonVariant::Primary
            } else {
                MonoButtonVariant::Secondary
            })
            .size(ControlSize::Compact)
            .on_press(move |_, cx| {
                v_chip.update(cx, |this, cx| this.select_band(idx, cx));
            })
            .build(&theme, cx)
            .into_any_element(),
        );
    }
    if cfg.bands.len() < MAX_PEQ_BANDS {
        let m_add = model.clone();
        chips.push(
            MonoButton::new("dsp-peq-add-band", host.t("dsp.peq.addBand", cx))
                .variant(MonoButtonVariant::Ghost)
                .size(ControlSize::Compact)
                .on_press(move |_, cx| {
                    m_add.update(cx, |state, cx| {
                        let mut new_idx = 0;
                        state.mutate_selected_processor(true, cx, |proc| {
                            if let DspProcessorConfig::ParametricEq(peq) = proc
                                && peq.bands.len() < MAX_PEQ_BANDS
                            {
                                peq.bands.push(PeqBandConfig::default());
                                peq.curve = EqCurvePreset::Custom;
                                new_idx = peq.bands.len() - 1;
                            }
                        });
                        state.selected_band = new_idx;
                        cx.notify();
                    });
                })
                .build(&theme, cx)
                .into_any_element(),
        );
    }

    let band_editor = cfg.bands.get(selected_band).map(|band| {
        let idx_str = (selected_band + 1).to_string();
        let header_title = host.t_args("dsp.peq.selectedBand", &[("index", &idx_str)], cx);
        let enable_label = host.t_args("dsp.peq.bandEnable", &[("index", &idx_str)], cx);
        let remove_label = host.t_args("dsp.peq.bandRemove", &[("index", &idx_str)], cx);

        let all_kinds = [
            PeqFilterKind::Peaking,
            PeqFilterKind::LowShelf,
            PeqFilterKind::HighShelf,
            PeqFilterKind::LowPass,
            PeqFilterKind::HighPass,
            PeqFilterKind::Notch,
            PeqFilterKind::BandPass,
            PeqFilterKind::AllPass,
        ];
        let kind_opts: Vec<SelectOption<PeqFilterKind>> = all_kinds
            .into_iter()
            .map(|k| {
                SelectOption::new(
                    format!("dsp-peq-kind-{k:?}"),
                    host.t(filter_kind_key(k), cx).to_owned(),
                    k,
                    band.kind == k,
                )
            })
            .collect();
        let m_kind = model.clone();
        let kind_picker = MonoDropdownSelect::new(
            "dsp-peq-kind-select",
            host.t(filter_kind_key(band.kind), cx),
            kind_opts,
            theme,
        )
        .size(ControlSize::Compact)
        .align_end()
        .on_select(move |next_kind, _, cx| {
            m_kind.update(cx, |state, cx| {
                let idx = state.selected_band;
                state.mutate_selected_processor(true, cx, |proc| {
                    if let DspProcessorConfig::ParametricEq(peq) = proc
                        && let Some(b) = peq.bands.get_mut(idx)
                    {
                        b.kind = next_kind;
                        peq.curve = EqCurvePreset::Custom;
                    }
                });
            });
        });

        let all_channels = [
            PeqChannelTarget::StereoLinked,
            PeqChannelTarget::LeftOnly,
            PeqChannelTarget::RightOnly,
        ];
        let chan_opts: Vec<SelectOption<PeqChannelTarget>> = all_channels
            .into_iter()
            .map(|c| {
                SelectOption::new(
                    format!("dsp-peq-chan-{c:?}"),
                    host.t(channel_key(c), cx).to_owned(),
                    c,
                    band.channel == c,
                )
            })
            .collect();
        let m_chan = model.clone();
        let chan_picker = MonoDropdownSelect::new(
            "dsp-peq-channel-select",
            host.t(channel_key(band.channel), cx),
            chan_opts,
            theme,
        )
        .size(ControlSize::Compact)
        .align_end()
        .on_select(move |next_ch, _, cx| {
            m_chan.update(cx, |state, cx| {
                let idx = state.selected_band;
                state.mutate_selected_processor(true, cx, |proc| {
                    if let DspProcessorConfig::ParametricEq(peq) = proc
                        && let Some(b) = peq.bands.get_mut(idx)
                    {
                        b.channel = next_ch;
                        peq.curve = EqCurvePreset::Custom;
                    }
                });
            });
        });

        let m_band_en = model.clone();
        let m_band_rm = model;
        let can_remove = cfg.bands.len() > 1;
        let freq_text = format!(
            "{} ({})",
            host.t("dsp.peq.freq", cx),
            format_freq_short(band.freq_hz)
        );
        let gain_text = format!("{} ({:+.1} dB)", host.t("dsp.peq.gain", cx), band.gain_db);
        let q_text = format!("{} ({:.2})", host.t("dsp.peq.q", cx), band.q);

        SurfaceCard::subtle(theme)
            .id("dsp-peq-band-editor")
            .w_full()
            .p(metrics::SPACE_8)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_6)
            .child(
                div()
                    .w_full()
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_between()
                    .gap(metrics::SPACE_6)
                    .child(
                        div()
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg)
                            .child(SharedString::from(header_title)),
                    )
                    .child(
                        div()
                            .flex_row_dir(cx)
                            .items_center()
                            .gap(metrics::SPACE_6)
                            .child(
                                MonoSwitch::new("dsp-peq-band-enable", theme)
                                    .checked(band.enabled)
                                    .accessibility_label(enable_label)
                                    .on_change(move |enabled, _, cx| {
                                        m_band_en.update(cx, |state, cx| {
                                            let idx = state.selected_band;
                                            state.mutate_selected_processor(true, cx, |proc| {
                                                if let DspProcessorConfig::ParametricEq(peq) = proc
                                                    && let Some(b) = peq.bands.get_mut(idx)
                                                {
                                                    b.enabled = *enabled;
                                                    peq.curve = EqCurvePreset::Custom;
                                                }
                                            });
                                        });
                                    }),
                            )
                            .child(
                                MonoButton::icon_only(
                                    "dsp-peq-band-remove",
                                    IconName::Trash,
                                    remove_label,
                                )
                                .variant(MonoButtonVariant::DangerGhost)
                                .size(ControlSize::Compact)
                                .on_press(move |_, cx| {
                                    m_band_rm.update(cx, |state, cx| {
                                        let idx = state.selected_band;
                                        state.mutate_selected_processor(true, cx, |proc| {
                                            if let DspProcessorConfig::ParametricEq(peq) = proc
                                                && peq.bands.len() > 1
                                                && idx < peq.bands.len()
                                            {
                                                peq.bands.remove(idx);
                                                peq.curve = EqCurvePreset::Custom;
                                            }
                                        });
                                    });
                                })
                                .build(&theme, cx)
                                .disabled(!can_remove),
                            ),
                    ),
            )
            .child(
                FieldRow::new("dsp-peq-kind-row", host.t("dsp.peq.filterKind", cx), theme)
                    .flush()
                    .control(kind_picker),
            )
            .child(
                FieldRow::new("dsp-peq-channel-row", host.t("dsp.peq.channel", cx), theme)
                    .flush()
                    .control(chan_picker),
            )
            .child(
                FieldRow::new("dsp-peq-freq-row", freq_text.clone(), theme)
                    .flush()
                    .control(
                        TrackSlider::new(
                            "dsp-band-freq-slider",
                            sliders.band_freq,
                            freq_text,
                            theme,
                        )
                        .width(SLIDER_W.to_pixels(metrics::app_rem_size(cx))),
                    ),
            )
            .child(
                FieldRow::new("dsp-peq-gain-row", gain_text.clone(), theme)
                    .flush()
                    .control(
                        TrackSlider::new(
                            "dsp-band-gain-slider",
                            sliders.band_gain,
                            gain_text,
                            theme,
                        )
                        .width(SLIDER_W.to_pixels(metrics::app_rem_size(cx))),
                    ),
            )
            .child(
                FieldRow::new("dsp-peq-q-row", q_text.clone(), theme)
                    .flush()
                    .divider(false)
                    .control(
                        TrackSlider::new("dsp-band-q-slider", sliders.band_q, q_text, theme)
                            .width(SLIDER_W.to_pixels(metrics::app_rem_size(cx))),
                    ),
            )
    });

    div()
        .id("dsp-inspector-parametric-eq")
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            FieldRow::new("dsp-peq-curve-row", host.t("dsp.curve.label", cx), theme)
                .flush()
                .divider(false)
                .control(curve_picker),
        )
        .child(
            SurfaceCard::code(theme)
                .id("dsp-rta-peq-card")
                .bg(theme.brand_tile_bg)
                .w_full()
                .h(PEQ_CANVAS_H)
                .overflow_hidden()
                .child(canvas),
        )
        .child(
            FieldRow::new(
                "dsp-peq-auto-preamp-row",
                host.t("dsp.peq.autoPreamp", cx),
                theme,
            )
            .flush()
            .control(
                MonoSwitch::new("dsp-peq-auto-preamp", theme)
                    .checked(auto_preamp)
                    .accessibility_label(host.t("dsp.peq.autoPreamp", cx))
                    .on_change(move |enabled, _, cx| {
                        m_auto.update(cx, |state, cx| {
                            state.mutate_selected_processor(true, cx, |proc| {
                                if let DspProcessorConfig::ParametricEq(peq) = proc {
                                    peq.auto_preamp = *enabled;
                                }
                            });
                        });
                    }),
            ),
        )
        .child(
            FieldRow::new("dsp-peq-preamp-row", preamp_label.clone(), theme)
                .flush()
                .divider(false)
                .control(
                    TrackSlider::new("dsp-preamp-slider", sliders.preamp, preamp_label, theme)
                        .disabled(auto_preamp)
                        .width(SLIDER_W.to_pixels(metrics::app_rem_size(cx))),
                ),
        )
        .child(
            div()
                .w_full()
                .flex_row_dir(cx)
                .flex_wrap()
                .items_center()
                .gap(metrics::SPACE_4)
                .children(chips),
        )
        .when_some(band_editor, |this, card| this.child(card))
        .into_any_element()
}

pub(crate) fn render_graphic_eq_inspector(
    model: Entity<DspSharedModel>,
    host: &PluginHost,
    cfg: &GraphicEqConfig,
    sliders: &EqSliders<'_>,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let tab_index = match cfg.band_count {
        GraphicEqBandCount::Bands10 => 0,
        GraphicEqBandCount::Bands31 => 1,
    };
    let m_tabs = model.clone();
    let band_tabs = MonoSegmentedTabs::new("dsp-geq-band-count-tabs", theme)
        .size(ControlSize::Compact)
        .selected_index(tab_index)
        .tab(MonoSegmentedTab::new(host.t("dsp.geq.bands10", cx)).id("dsp-geq-tab-10"))
        .tab(MonoSegmentedTab::new(host.t("dsp.geq.bands31", cx)).id("dsp-geq-tab-31"))
        .on_select(move |ix, _, cx| {
            let next = if ix == 0 {
                GraphicEqBandCount::Bands10
            } else {
                GraphicEqBandCount::Bands31
            };
            m_tabs.update(cx, |state, cx| {
                state.mutate_selected_processor(true, cx, |proc| {
                    if let DspProcessorConfig::GraphicEq(geq) = proc {
                        geq.band_count = next;
                        if geq.gains_31_db.len() != 31 {
                            geq.gains_31_db = geq.curve.gains_31_db();
                        }
                    }
                });
            });
        });

    let curve_options: Vec<SelectOption<EqCurvePreset>> = EqCurvePreset::BUILTIN
        .iter()
        .copied()
        .map(|preset| {
            SelectOption::new(
                format!("dsp-geq-curve-{preset:?}"),
                host.t(eq_curve_key(preset), cx).to_owned(),
                preset,
                cfg.curve == preset,
            )
        })
        .collect();
    let m_curve = model.clone();
    let curve_picker = MonoDropdownSelect::new(
        "dsp-geq-curve-select",
        host.t(eq_curve_key(cfg.curve), cx),
        curve_options,
        theme,
    )
    .size(ControlSize::Compact)
    .align_end()
    .on_select(move |preset, _, cx| {
        m_curve.update(cx, |state, cx| {
            state.mutate_selected_processor(true, cx, |proc| {
                if let DspProcessorConfig::GraphicEq(geq) = proc {
                    geq.curve = preset;
                    geq.gains_10_db = preset.gains_10_db();
                    geq.gains_31_db = preset.gains_31_db();
                }
            });
        });
    });

    let m_zero = model.clone();
    let zero_btn = MonoButton::new("dsp-geq-zero", host.t("dsp.geq.zero", cx))
        .variant(MonoButtonVariant::Ghost)
        .size(ControlSize::Compact)
        .on_press(move |_, cx| {
            m_zero.update(cx, |state, cx| {
                state.mutate_selected_processor(true, cx, |proc| {
                    if let DspProcessorConfig::GraphicEq(geq) = proc {
                        geq.curve = EqCurvePreset::Flat;
                        geq.preamp_db = 0.0;
                        geq.gains_10_db = [0.0; 10];
                        geq.gains_31_db = vec![0.0; 31];
                    }
                });
            });
        })
        .build(&theme, cx);

    let preamp_label = format!(
        "{} ({:+.1} dB)",
        host.t("dsp.peq.preamp", cx),
        cfg.preamp_db
    );
    let vertical_faders = render_vertical_geq_faders(model, cfg, theme);

    div()
        .id("dsp-inspector-graphic-eq")
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .w_full()
                .flex_row_dir(cx)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(metrics::SPACE_6)
                .child(band_tabs)
                .child(
                    div()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_6)
                        .child(curve_picker)
                        .child(zero_btn),
                ),
        )
        .child(
            FieldRow::new("dsp-geq-preamp-row", preamp_label.clone(), theme)
                .flush()
                .divider(false)
                .control(
                    TrackSlider::new("dsp-preamp-slider", sliders.preamp, preamp_label, theme)
                        .width(SLIDER_W.to_pixels(metrics::app_rem_size(cx))),
                ),
        )
        .child(vertical_faders)
        .into_any_element()
}

pub(crate) fn render_fir_convolver_inspector(
    view: Entity<DspStudioView>,
    model: Entity<DspSharedModel>,
    host: &PluginHost,
    cfg: &ConvolverConfig,
    sliders: &EqSliders<'_>,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let ir_name = cfg
        .ir_path
        .as_deref()
        .and_then(|p| Path::new(p).file_name())
        .and_then(|n| n.to_str())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| host.t("dsp.ir.none", cx).to_owned());

    let v_browse = view;
    let m_clear = model.clone();
    let m_norm = model;
    let has_ir = cfg.ir_path.is_some();

    let mix_label = format!("{} ({}%)", host.t("dsp.ir.mix", cx), cfg.mix_percent);
    let trim_label = format!(
        "{} ({:+.1} dB)",
        host.t("dsp.ir.trim", cx),
        cfg.gain_trim_db
    );

    div()
        .id("dsp-inspector-fir-convolver")
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            FieldRow::new("dsp-ir-file-row", host.t("dsp.ir.file", cx), theme)
                .flush()
                .divider(false)
                .control(
                    div()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_6)
                        .child(
                            div()
                                .id("dsp-ir-filename")
                                .test_support()
                                .max_w(SLIDER_W)
                                .truncate()
                                .text_size(metrics::FONT_SIZE_XS)
                                .text_color(if has_ir { theme.fg } else { theme.fg_3 })
                                .child(ir_name),
                        )
                        .child(
                            MonoButton::new("dsp-ir-browse", host.t("dsp.ir.browse", cx))
                                .icon(IconName::FolderOpen)
                                .variant(MonoButtonVariant::Secondary)
                                .size(ControlSize::Compact)
                                .on_press(move |window, cx| {
                                    v_browse.update(cx, |this, cx| this.browse_ir_file(window, cx));
                                })
                                .build(&theme, cx),
                        )
                        .when(has_ir, |this| {
                            this.child(
                                MonoButton::new("dsp-ir-clear", host.t("dsp.ir.clear", cx))
                                    .variant(MonoButtonVariant::Ghost)
                                    .size(ControlSize::Compact)
                                    .on_press(move |_, cx| {
                                        m_clear.update(cx, |state, cx| {
                                            state.mutate_selected_processor(true, cx, |proc| {
                                                if let DspProcessorConfig::FirConvolver(ir) = proc {
                                                    ir.ir_path = None;
                                                }
                                            });
                                        });
                                    })
                                    .build(&theme, cx),
                            )
                        }),
                ),
        )
        .child(render_convolver_envelope_canvas(host, cfg, theme, cx))
        .child(
            FieldRow::new("dsp-ir-mix-row", mix_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new("dsp-ir-mix-slider", sliders.ir_mix, mix_label, theme)
                        .width(SLIDER_W.to_pixels(metrics::app_rem_size(cx))),
                ),
        )
        .child(
            FieldRow::new("dsp-ir-trim-row", trim_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new("dsp-ir-trim-slider", sliders.ir_trim, trim_label, theme)
                        .width(SLIDER_W.to_pixels(metrics::app_rem_size(cx))),
                ),
        )
        .child(
            FieldRow::new("dsp-ir-norm-row", host.t("dsp.ir.autoNorm", cx), theme)
                .flush()
                .divider(false)
                .control(
                    MonoSwitch::new("dsp-ir-auto-norm", theme)
                        .checked(cfg.auto_normalize)
                        .accessibility_label(host.t("dsp.ir.autoNorm", cx))
                        .on_change(move |enabled, _, cx| {
                            m_norm.update(cx, |state, cx| {
                                state.mutate_selected_processor(true, cx, |proc| {
                                    if let DspProcessorConfig::FirConvolver(ir) = proc {
                                        ir.auto_normalize = *enabled;
                                    }
                                });
                            });
                        }),
                ),
        )
        .into_any_element()
}

pub(crate) fn render_resampler_inspector(
    model: Entity<DspSharedModel>,
    host: &PluginHost,
    cfg: &ResamplerDspConfig,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let (max_hz, source_hz) = {
        let snap = model.read(cx);
        (
            snap.effective_max_sample_rate_hz(),
            snap.source_sample_rate_hz(),
        )
    };
    let allow_2x = max_hz.is_none_or(|limit| limit >= source_hz.saturating_mul(2));
    let allow_4x = max_hz.is_none_or(|limit| limit >= source_hz.saturating_mul(4));

    let format_khz = |sample_rate_hz: u32| {
        let khz = f64::from(sample_rate_hz) / 1_000.0;
        if (khz - khz.round()).abs() < 1e-4 {
            format!("{} kHz", khz.round() as u32)
        } else {
            format!("{khz:.1} kHz")
        }
    };

    let selected_mode_ix = match cfg.target {
        ResamplerRateTarget::Integer2x => 0,
        ResamplerRateTarget::Integer4x => 1,
        ResamplerRateTarget::MaxHardwareInteger => 2,
        ResamplerRateTarget::Fixed { .. } => 3,
    };
    let fixed_short = host
        .t_args("dsp.resampler.target.fixed", &[("rate", "")], cx)
        .trim()
        .to_owned();
    let default_fixed_hz = match cfg.target {
        ResamplerRateTarget::Fixed { sample_rate_hz } => sample_rate_hz,
        _ => max_hz.map_or(96_000, |limit| 96_000_u32.min(limit).max(44_100)),
    };

    let m_target = model.clone();
    let rate_mode_tabs = MonoSegmentedTabs::new("dsp-resampler-target-tabs", theme)
        .size(ControlSize::Compact)
        .fill_width(true)
        .accessibility_label(host.t("dsp.resampler.target", cx))
        .selected_index(selected_mode_ix)
        .tab(
            MonoSegmentedTab::new("2×")
                .id("dsp-resampler-mode-2x")
                .aria_label(host.t("dsp.resampler.target.x2", cx))
                .disabled(!allow_2x),
        )
        .tab(
            MonoSegmentedTab::new("4×")
                .id("dsp-resampler-mode-4x")
                .aria_label(host.t("dsp.resampler.target.x4", cx))
                .disabled(!allow_4x),
        )
        .tab(
            MonoSegmentedTab::new(host.t("dsp.resampler.target.maxHw", cx))
                .id("dsp-resampler-mode-max"),
        )
        .tab(MonoSegmentedTab::new(fixed_short).id("dsp-resampler-mode-fixed"))
        .on_select(move |ix, _, cx| {
            let next_target = match ix {
                0 if allow_2x => ResamplerRateTarget::Integer2x,
                1 if allow_4x => ResamplerRateTarget::Integer4x,
                2 => ResamplerRateTarget::MaxHardwareInteger,
                3 => ResamplerRateTarget::Fixed {
                    sample_rate_hz: default_fixed_hz,
                },
                _ => return,
            };
            m_target.update(cx, |state, cx| {
                state.mutate_selected_processor(true, cx, |proc| {
                    if let DspProcessorConfig::Resampler(rs) = proc {
                        rs.target = next_target;
                    }
                });
            });
        });

    let fixed_rate_row = if let ResamplerRateTarget::Fixed { sample_rate_hz } = cfg.target {
        let rate_opts: Vec<SelectOption<u32>> = FIXED_RESAMPLER_RATES_HZ
            .into_iter()
            .filter(|&hz| {
                hz == sample_rate_hz || hz <= 48_000 || max_hz.is_none_or(|limit| hz <= limit)
            })
            .enumerate()
            .map(|(idx, hz)| {
                SelectOption::new(
                    format!("dsp-resampler-fixed-{idx}"),
                    format_khz(hz),
                    hz,
                    hz == sample_rate_hz,
                )
            })
            .collect();
        let m_fixed = model.clone();
        let picker = MonoDropdownSelect::new(
            "dsp-resampler-fixed-select",
            format_khz(sample_rate_hz),
            rate_opts,
            theme,
        )
        .size(ControlSize::Compact)
        .align_end()
        .on_select(move |hz, _, cx| {
            m_fixed.update(cx, |state, cx| {
                state.mutate_selected_processor(true, cx, |proc| {
                    if let DspProcessorConfig::Resampler(rs) = proc {
                        rs.target = ResamplerRateTarget::Fixed { sample_rate_hz: hz };
                    }
                });
            });
        });
        let rate_label = format_khz(sample_rate_hz);
        Some(
            FieldRow::new(
                "dsp-resampler-fixed-row",
                host.t_args("dsp.resampler.target.fixed", &[("rate", &rate_label)], cx),
                theme,
            )
            .flush()
            .control(picker),
        )
    } else {
        None
    };

    let algo_key = |a: ResamplerAlgorithm| match a {
        ResamplerAlgorithm::FftExact => "dsp.resampler.algo.fftExact",
        ResamplerAlgorithm::Sinc512Vhq => "dsp.resampler.algo.sinc512",
        ResamplerAlgorithm::Sinc256Hq => "dsp.resampler.algo.sinc256",
        ResamplerAlgorithm::Sinc96Fast => "dsp.resampler.algo.sinc96",
        ResamplerAlgorithm::NosZoh => "dsp.resampler.algo.nosZoh",
    };
    let algo_opts: Vec<SelectOption<ResamplerAlgorithm>> = ResamplerAlgorithm::ALL
        .into_iter()
        .map(|a| {
            SelectOption::new(
                format!("dsp-resampler-algo-{a:?}"),
                host.t(algo_key(a), cx).to_owned(),
                a,
                cfg.algorithm == a,
            )
        })
        .collect();
    let m_algo = model.clone();
    let algo_picker = MonoDropdownSelect::new(
        "dsp-resampler-algo-select",
        host.t(algo_key(cfg.algorithm), cx),
        algo_opts,
        theme,
    )
    .size(ControlSize::Compact)
    .align_end()
    .on_select(move |next_algo, _, cx| {
        m_algo.update(cx, |state, cx| {
            state.mutate_selected_processor(true, cx, |proc| {
                if let DspProcessorConfig::Resampler(rs) = proc {
                    rs.algorithm = next_algo;
                }
            });
        });
    });

    let all_phases = [
        ResamplerPhaseMode::LinearPhase,
        ResamplerPhaseMode::MinimumPhase,
        ResamplerPhaseMode::GentleRollOff,
    ];
    let phase_ix = all_phases.iter().position(|&p| p == cfg.phase).unwrap_or(0);
    let m_phase = model;
    let phase_tabs = MonoSegmentedTabs::new("dsp-resampler-phase-tabs", theme)
        .size(ControlSize::Compact)
        .fill_width(true)
        .accessibility_label(host.t("dsp.resampler.phase", cx))
        .selected_index(phase_ix)
        .tab(
            MonoSegmentedTab::new(host.t("dsp.resampler.phase.linear", cx))
                .id("dsp-resampler-phase-linear"),
        )
        .tab(
            MonoSegmentedTab::new(host.t("dsp.resampler.phase.minimum", cx))
                .id("dsp-resampler-phase-minimum"),
        )
        .tab(
            MonoSegmentedTab::new(host.t("dsp.resampler.phase.gentle", cx))
                .id("dsp-resampler-phase-gentle"),
        )
        .on_select(move |ix, _, cx| {
            let Some(&next_phase) = all_phases.get(ix) else {
                return;
            };
            m_phase.update(cx, |state, cx| {
                state.mutate_selected_processor(true, cx, |proc| {
                    if let DspProcessorConfig::Resampler(rs) = proc {
                        rs.phase = next_phase;
                    }
                });
            });
        });

    div()
        .id("dsp-inspector-resampler")
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .id("dsp-resampler-target-row")
                .test_support()
                .w_full()
                .flex()
                .flex_col()
                .gap(metrics::SPACE_4)
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(theme.fg_2)
                        .child(SharedString::from(host.t("dsp.resampler.target", cx))),
                )
                .child(rate_mode_tabs),
        )
        .when_some(fixed_rate_row, |this, row| this.child(row))
        .child(
            FieldRow::new(
                "dsp-resampler-algo-row",
                host.t("dsp.resampler.algorithm", cx),
                theme,
            )
            .flush()
            .control(algo_picker),
        )
        .child(
            div()
                .id("dsp-resampler-phase-row")
                .test_support()
                .w_full()
                .flex()
                .flex_col()
                .gap(metrics::SPACE_4)
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(theme.fg_2)
                        .child(SharedString::from(host.t("dsp.resampler.phase", cx))),
                )
                .child(phase_tabs),
        )
        .into_any_element()
}

pub(crate) fn render_crossfeed_inspector(
    model: Entity<DspSharedModel>,
    host: &PluginHost,
    cfg: &CrossfeedDspConfig,
    sliders: &EqSliders<'_>,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let selected_ix = match cfg.preset {
        CrossfeedPreset::DefaultBs2b | CrossfeedPreset::Off => 0,
        CrossfeedPreset::ChuMoy => 1,
        CrossfeedPreset::JanMeier => 2,
        CrossfeedPreset::Custom { .. } => 3,
    };
    let m_preset = model;
    let preset_tabs = MonoSegmentedTabs::new("dsp-crossfeed-preset-tabs", theme)
        .size(ControlSize::Compact)
        .fill_width(true)
        .accessibility_label(host.t("dsp.crossfeed.preset", cx))
        .selected_index(selected_ix)
        .tab(MonoSegmentedTab::new(host.t("dsp.crossfeed.bs2b", cx)).id("dsp-cf-bs2b"))
        .tab(MonoSegmentedTab::new(host.t("dsp.crossfeed.chuMoy", cx)).id("dsp-cf-chumoy"))
        .tab(MonoSegmentedTab::new(host.t("dsp.crossfeed.janMeier", cx)).id("dsp-cf-janmeier"))
        .tab(MonoSegmentedTab::new(host.t("dsp.crossfeed.custom", cx)).id("dsp-cf-custom"))
        .on_select(move |ix, _, cx| {
            m_preset.update(cx, |state, cx| {
                state.mutate_selected_processor(true, cx, |proc| {
                    if let DspProcessorConfig::Crossfeed(cf) = proc {
                        match ix {
                            0 => {
                                cf.preset = CrossfeedPreset::DefaultBs2b;
                                cf.cutoff_hz = 700;
                                cf.feed_tenths_db = 45;
                            }
                            1 => {
                                cf.preset = CrossfeedPreset::ChuMoy;
                                cf.cutoff_hz = 700;
                                cf.feed_tenths_db = 60;
                            }
                            2 => {
                                cf.preset = CrossfeedPreset::JanMeier;
                                cf.cutoff_hz = 650;
                                cf.feed_tenths_db = 95;
                            }
                            _ => {
                                cf.preset = CrossfeedPreset::Custom {
                                    cutoff_hz: cf.cutoff_hz,
                                    feed_tenths_db: cf.feed_tenths_db,
                                };
                            }
                        }
                    }
                });
            });
        });

    let cutoff_label = format!(
        "{} ({} Hz)",
        host.t("dsp.crossfeed.cutoff", cx),
        cfg.cutoff_hz
    );
    let feed_label = format!(
        "{} ({:.1} dB)",
        host.t("dsp.crossfeed.feed", cx),
        f64::from(cfg.feed_tenths_db) / 10.0
    );

    div()
        .id("dsp-inspector-crossfeed")
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .id("dsp-cf-preset-row")
                .test_support()
                .w_full()
                .flex()
                .flex_col()
                .gap(metrics::SPACE_4)
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(theme.fg_2)
                        .child(SharedString::from(host.t("dsp.crossfeed.preset", cx))),
                )
                .child(preset_tabs),
        )
        .child(
            FieldRow::new("dsp-cf-cutoff-row", cutoff_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new(
                        "dsp-crossfeed-cutoff-slider",
                        sliders.crossfeed_cutoff,
                        cutoff_label,
                        theme,
                    )
                    .width(SLIDER_W.to_pixels(metrics::app_rem_size(cx))),
                ),
        )
        .child(
            FieldRow::new("dsp-cf-feed-row", feed_label.clone(), theme)
                .flush()
                .divider(false)
                .control(
                    TrackSlider::new(
                        "dsp-crossfeed-feed-slider",
                        sliders.crossfeed_feed,
                        feed_label,
                        theme,
                    )
                    .width(SLIDER_W.to_pixels(metrics::app_rem_size(cx))),
                ),
        )
        .into_any_element()
}
