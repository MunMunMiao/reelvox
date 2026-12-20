//! Compact parameter inspectors for Dynamics, Loudness, Stereo Matrix, and Pitch/Tempo (`#06..#10`).

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Rems, SharedString, Styled as _, div, rems,
};
use rv_components::{
    ControlSize, FieldRow, MonoButton, MonoButtonVariant, MonoSegmentedTab, MonoSegmentedTabs,
    MonoSwitch, PlotCanvas, PlotPoint, PlotRect, SliderState, SurfaceCard, TrackSlider,
};
use rv_core::{
    CompressorPreset, DspProcessorConfig, DynamicCompressorConfig, GainLimiterConfig,
    LoudnessDspConfig, LoudnessNormMode, PitchTempoConfig, StereoMatrixConfig,
};
use rv_dsp::preset_compressor_params;
use rv_plugin_api::PluginHost;
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family, tabular_font_features};

use crate::model::DspSharedModel;

const SLIDER_W: Rems = rems(164. / rv_core::REM_BASE_PX);
const METER_W: Rems = rems(140. / rv_core::REM_BASE_PX);
const METER_H: Rems = rems(18. / rv_core::REM_BASE_PX);
const MAX_GR_METER_DB: f64 = 24.0;

fn render_dark_gr_meter(
    id: &'static str,
    gr_db: f64,
    aria_label: String,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let frac = (gr_db / MAX_GR_METER_DB).clamp(0.0, 1.0) as f32;
    div()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_6)
        .child(
            SurfaceCard::code(theme)
                .bg(theme.brand_tile_bg)
                .w(METER_W)
                .h(METER_H)
                .overflow_hidden()
                .child(
                    PlotCanvas::new(id, move |painter| {
                        let (w, h) = painter.size();
                        if w <= 2.0 || h <= 2.0 {
                            return;
                        }
                        let pad = 3.0;
                        let track = PlotRect {
                            x: pad,
                            y: pad,
                            w: (w - pad * 2.0).max(1.0),
                            h: (h - pad * 2.0).max(1.0),
                        };
                        painter.fill_rect(track, theme.viewer_fg.opacity(0.10));
                        for step in 1..4 {
                            let tx = track.x + track.w * (step as f32 / 4.0);
                            painter.stroke_line(
                                PlotPoint { x: tx, y: track.y },
                                PlotPoint {
                                    x: tx,
                                    y: track.bottom(),
                                },
                                1.0,
                                theme.viewer_fg.opacity(0.16),
                            );
                        }
                        if frac > 0.005 {
                            let fill_w = (track.w * frac).max(2.0);
                            let fill_color = if gr_db >= 12.0 {
                                theme.err
                            } else if gr_db >= 6.0 {
                                theme.warn
                            } else {
                                theme.accent
                            };
                            painter.fill_rect(
                                PlotRect {
                                    x: track.right() - fill_w,
                                    y: track.y,
                                    w: fill_w,
                                    h: track.h,
                                },
                                fill_color,
                            );
                        }
                    })
                    .bg(theme.brand_tile_bg)
                    .a11y_label(SharedString::from(aria_label)),
                ),
        )
        .child(
            div()
                .font_family(mono_font_family(cx))
                .font_features(tabular_font_features())
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(format!("-{gr_db:.1} dB")),
        )
        .into_any_element()
}

pub(crate) struct DynamicsSliders<'a> {
    pub loudness_lufs: &'a Entity<SliderState>,
    pub loudness_fallback: &'a Entity<SliderState>,
    pub limiter_gain: &'a Entity<SliderState>,
    pub limiter_ceiling: &'a Entity<SliderState>,
    pub comp_threshold: &'a Entity<SliderState>,
    pub comp_ratio: &'a Entity<SliderState>,
    pub comp_attack: &'a Entity<SliderState>,
    pub comp_release: &'a Entity<SliderState>,
    pub comp_makeup: &'a Entity<SliderState>,
    pub stereo_balance: &'a Entity<SliderState>,
    pub stereo_width: &'a Entity<SliderState>,
    pub pitch_tempo: &'a Entity<SliderState>,
    pub pitch_semitones: &'a Entity<SliderState>,
    pub pitch_cents: &'a Entity<SliderState>,
}

pub(crate) fn render_loudness_inspector(
    model: Entity<DspSharedModel>,
    host: &PluginHost,
    cfg: &LoudnessDspConfig,
    sliders: &DynamicsSliders<'_>,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let selected_ix = match cfg.mode {
        LoudnessNormMode::Track | LoudnessNormMode::Off => 0,
        LoudnessNormMode::Album => 1,
        LoudnessNormMode::EbuR128Target { .. } => 2,
    };
    let is_ebu = selected_ix == 2;
    let m_mode = model.clone();
    let mode_tabs = MonoSegmentedTabs::new("dsp-loudness-mode-tabs", theme)
        .size(ControlSize::Compact)
        .fill_width(true)
        .accessibility_label(host.t("dsp.loudness.mode", cx))
        .selected_index(selected_ix)
        .tab(MonoSegmentedTab::new(host.t("dsp.loudness.track", cx)).id("dsp-loudness-track"))
        .tab(MonoSegmentedTab::new(host.t("dsp.loudness.album", cx)).id("dsp-loudness-album"))
        .tab(MonoSegmentedTab::new(host.t("dsp.loudness.ebuR128", cx)).id("dsp-loudness-r128"))
        .on_select(move |ix, _, cx| {
            m_mode.update(cx, |state, cx| {
                state.mutate_selected_processor(true, cx, |proc| {
                    if let DspProcessorConfig::Loudness(ld) = proc {
                        ld.mode = match ix {
                            0 => LoudnessNormMode::Track,
                            1 => LoudnessNormMode::Album,
                            _ => LoudnessNormMode::EbuR128Target {
                                target_lufs_tenths: ld.target_lufs_tenths.clamp(-240, -110),
                            },
                        };
                    }
                });
            });
        });

    let lufs_val = f64::from(cfg.target_lufs_tenths) / 10.0;
    let lufs_label = format!(
        "{} ({lufs_val:.1} LUFS)",
        host.t("dsp.loudness.targetLufs", cx)
    );
    let fallback_label = format!(
        "{} ({:+.1} dB)",
        host.t("dsp.loudness.fallbackGain", cx),
        cfg.fallback_gain_db
    );
    let m_clip = model;

    div()
        .id("dsp-inspector-loudness")
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .id("dsp-loudness-mode-row")
                .test_support()
                .w_full()
                .flex()
                .flex_col()
                .gap(metrics::SPACE_4)
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(theme.fg_2)
                        .child(SharedString::from(host.t("dsp.loudness.mode", cx))),
                )
                .child(mode_tabs),
        )
        .child(
            FieldRow::new("dsp-loudness-lufs-row", lufs_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new(
                        "dsp-loudness-lufs-slider",
                        sliders.loudness_lufs,
                        lufs_label,
                        theme,
                    )
                    .disabled(!is_ebu)
                    .width(SLIDER_W.to_pixels(metrics::app_rem_size(cx))),
                ),
        )
        .child(
            FieldRow::new("dsp-loudness-fallback-row", fallback_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new(
                        "dsp-loudness-fallback-slider",
                        sliders.loudness_fallback,
                        fallback_label,
                        theme,
                    )
                    .width(SLIDER_W.to_pixels(metrics::app_rem_size(cx))),
                ),
        )
        .child(
            FieldRow::new(
                "dsp-loudness-clip-row",
                host.t("dsp.loudness.preventClipping", cx),
                theme,
            )
            .flush()
            .divider(false)
            .control(
                MonoSwitch::new("dsp-loudness-prevent-clipping", theme)
                    .checked(cfg.prevent_clipping)
                    .accessibility_label(host.t("dsp.loudness.preventClipping", cx))
                    .on_change(move |enabled, _, cx| {
                        m_clip.update(cx, |state, cx| {
                            state.mutate_selected_processor(true, cx, |proc| {
                                if let DspProcessorConfig::Loudness(ld) = proc {
                                    ld.prevent_clipping = *enabled;
                                }
                            });
                        });
                    }),
            ),
        )
        .into_any_element()
}

pub(crate) fn render_gain_limiter_inspector(
    model: Entity<DspSharedModel>,
    host: &PluginHost,
    node_id: &str,
    cfg: &GainLimiterConfig,
    sliders: &DynamicsSliders<'_>,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let gr_db = model.read(cx).gain_reduction_db(node_id);
    let gain_label = format!(
        "{} ({:+.1} dB)",
        host.t("dsp.limiter.inputGain", cx),
        cfg.input_gain_db
    );
    let ceiling_label = format!(
        "{} ({:.1} dBTP)",
        host.t("dsp.limiter.ceiling", cx),
        cfg.ceiling_dbtp
    );
    let gr_title = host.t("dsp.limiter.gainReduction", cx);
    let m_os = model;

    div()
        .id("dsp-inspector-gain-limiter")
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            FieldRow::new("dsp-limiter-gain-row", gain_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new(
                        "dsp-limiter-gain-slider",
                        sliders.limiter_gain,
                        gain_label,
                        theme,
                    )
                    .width(SLIDER_W.to_pixels(metrics::app_rem_size(cx))),
                ),
        )
        .child(
            FieldRow::new("dsp-limiter-ceiling-row", ceiling_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new(
                        "dsp-limiter-ceiling-slider",
                        sliders.limiter_ceiling,
                        ceiling_label,
                        theme,
                    )
                    .width(SLIDER_W.to_pixels(metrics::app_rem_size(cx))),
                ),
        )
        .child(
            FieldRow::new(
                "dsp-limiter-os-row",
                host.t("dsp.limiter.oversample4x", cx),
                theme,
            )
            .flush()
            .control(
                MonoSwitch::new("dsp-limiter-oversample", theme)
                    .checked(cfg.oversample_4x)
                    .accessibility_label(host.t("dsp.limiter.oversample4x", cx))
                    .on_change(move |enabled, _, cx| {
                        m_os.update(cx, |state, cx| {
                            state.mutate_selected_processor(true, cx, |proc| {
                                if let DspProcessorConfig::GainLimiter(lim) = proc {
                                    lim.oversample_4x = *enabled;
                                }
                            });
                        });
                    }),
            ),
        )
        .child(
            FieldRow::new("dsp-limiter-gr-row", gr_title.clone(), theme)
                .flush()
                .divider(false)
                .control(render_dark_gr_meter(
                    "dsp-limiter-gr-meter",
                    gr_db,
                    gr_title,
                    theme,
                    cx,
                )),
        )
        .into_any_element()
}

pub(crate) fn render_dynamic_compressor_inspector(
    model: Entity<DspSharedModel>,
    host: &PluginHost,
    node_id: &str,
    cfg: &DynamicCompressorConfig,
    sliders: &DynamicsSliders<'_>,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let gr_db = model.read(cx).gain_reduction_db(node_id);

    let presets = [
        CompressorPreset::Custom,
        CompressorPreset::LateNight,
        CompressorPreset::SymphonicSmooth,
    ];
    let preset_ix = presets.iter().position(|&p| p == cfg.preset).unwrap_or(0);
    let m_preset = model;
    let preset_tabs = MonoSegmentedTabs::new("dsp-comp-preset-tabs", theme)
        .size(ControlSize::Compact)
        .fill_width(true)
        .accessibility_label(host.t("dsp.comp.preset", cx))
        .selected_index(preset_ix)
        .tab(MonoSegmentedTab::new(host.t("dsp.comp.custom", cx)).id("dsp-comp-preset-custom"))
        .tab(
            MonoSegmentedTab::new(host.t("dsp.comp.lateNight", cx))
                .id("dsp-comp-preset-late-night"),
        )
        .tab(
            MonoSegmentedTab::new(host.t("dsp.comp.symphonic", cx)).id("dsp-comp-preset-symphonic"),
        )
        .on_select(move |ix, _, cx| {
            let Some(&next_preset) = presets.get(ix) else {
                return;
            };
            m_preset.update(cx, |state, cx| {
                state.mutate_selected_processor(true, cx, |proc| {
                    if let DspProcessorConfig::DynamicCompressor(comp) = proc {
                        comp.preset = next_preset;
                        if next_preset != CompressorPreset::Custom {
                            let (th, ratio, att, rel, mk) = preset_compressor_params(next_preset);
                            comp.threshold_db = th;
                            comp.ratio = ratio;
                            comp.attack_ms = att;
                            comp.release_ms = rel;
                            comp.makeup_gain_db = mk;
                        }
                    }
                });
            });
        });

    let th_label = format!(
        "{} ({:.1} dB)",
        host.t("dsp.comp.threshold", cx),
        cfg.threshold_db
    );
    let ratio_label = format!("{} ({:.1}:1)", host.t("dsp.comp.ratio", cx), cfg.ratio);
    let attack_label = format!(
        "{} ({:.1} ms)",
        host.t("dsp.comp.attack", cx),
        cfg.attack_ms
    );
    let release_label = format!(
        "{} ({:.0} ms)",
        host.t("dsp.comp.release", cx),
        cfg.release_ms
    );
    let makeup_label = format!(
        "{} ({:+.1} dB)",
        host.t("dsp.comp.makeup", cx),
        cfg.makeup_gain_db
    );
    let gr_title = host.t("dsp.comp.gainReduction", cx);
    let rem_px = metrics::app_rem_size(cx);

    div()
        .id("dsp-inspector-dynamic-compressor")
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .id("dsp-comp-preset-row")
                .test_support()
                .w_full()
                .flex()
                .flex_col()
                .gap(metrics::SPACE_4)
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(theme.fg_2)
                        .child(SharedString::from(host.t("dsp.comp.preset", cx))),
                )
                .child(preset_tabs),
        )
        .child(
            FieldRow::new("dsp-comp-th-row", th_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new(
                        "dsp-comp-threshold-slider",
                        sliders.comp_threshold,
                        th_label,
                        theme,
                    )
                    .width(SLIDER_W.to_pixels(rem_px)),
                ),
        )
        .child(
            FieldRow::new("dsp-comp-ratio-row", ratio_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new(
                        "dsp-comp-ratio-slider",
                        sliders.comp_ratio,
                        ratio_label,
                        theme,
                    )
                    .width(SLIDER_W.to_pixels(rem_px)),
                ),
        )
        .child(
            FieldRow::new("dsp-comp-attack-row", attack_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new(
                        "dsp-comp-attack-slider",
                        sliders.comp_attack,
                        attack_label,
                        theme,
                    )
                    .width(SLIDER_W.to_pixels(rem_px)),
                ),
        )
        .child(
            FieldRow::new("dsp-comp-release-row", release_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new(
                        "dsp-comp-release-slider",
                        sliders.comp_release,
                        release_label,
                        theme,
                    )
                    .width(SLIDER_W.to_pixels(rem_px)),
                ),
        )
        .child(
            FieldRow::new("dsp-comp-makeup-row", makeup_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new(
                        "dsp-comp-makeup-slider",
                        sliders.comp_makeup,
                        makeup_label,
                        theme,
                    )
                    .width(SLIDER_W.to_pixels(rem_px)),
                ),
        )
        .child(
            FieldRow::new("dsp-comp-gr-row", gr_title.clone(), theme)
                .flush()
                .divider(false)
                .control(render_dark_gr_meter(
                    "dsp-compressor-gr-meter",
                    gr_db,
                    gr_title,
                    theme,
                    cx,
                )),
        )
        .into_any_element()
}

pub(crate) fn render_stereo_matrix_inspector(
    model: Entity<DspSharedModel>,
    host: &PluginHost,
    cfg: &StereoMatrixConfig,
    sliders: &DynamicsSliders<'_>,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let bal_label = format!(
        "{} ({:+}%)",
        host.t("dsp.stereo.balance", cx),
        cfg.balance_percent
    );
    let width_label = format!(
        "{} ({}%)",
        host.t("dsp.stereo.width", cx),
        cfg.width_percent
    );
    let rem_px = metrics::app_rem_size(cx);

    let m_bal_reset = model.clone();
    let bal_slider_reset = sliders.stereo_balance.clone();
    let m_swap = model.clone();
    let m_mono = model.clone();
    let m_inv_l = model.clone();
    let m_inv_r = model;

    div()
        .id("dsp-inspector-stereo-matrix")
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            FieldRow::new("dsp-stereo-bal-row", bal_label.clone(), theme)
                .flush()
                .control(
                    div()
                        .id("dsp-stereo-balance-reset-wrap")
                        .test_support()
                        .capture_any_mouse_down(move |ev, window, cx| {
                            if ev.button == MouseButton::Left && ev.click_count >= 2 {
                                cx.stop_propagation();
                                bal_slider_reset.update(cx, |s, cx| s.set_value(0.0, window, cx));
                                m_bal_reset.update(cx, |state, cx| {
                                    state.mutate_selected_processor(true, cx, |proc| {
                                        if let DspProcessorConfig::StereoMatrix(sm) = proc {
                                            sm.balance_percent = 0;
                                        }
                                    });
                                });
                            }
                        })
                        .child(
                            TrackSlider::new(
                                "dsp-stereo-balance-slider",
                                sliders.stereo_balance,
                                bal_label,
                                theme,
                            )
                            .width(SLIDER_W.to_pixels(rem_px)),
                        ),
                ),
        )
        .child(
            FieldRow::new("dsp-stereo-width-row", width_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new(
                        "dsp-stereo-width-slider",
                        sliders.stereo_width,
                        width_label,
                        theme,
                    )
                    .width(SLIDER_W.to_pixels(rem_px)),
                ),
        )
        .child(
            FieldRow::new(
                "dsp-stereo-swap-row",
                host.t("dsp.stereo.swapLr", cx),
                theme,
            )
            .flush()
            .control(
                MonoSwitch::new("dsp-stereo-swap-lr", theme)
                    .checked(cfg.swap_lr)
                    .accessibility_label(host.t("dsp.stereo.swapLr", cx))
                    .on_change(move |enabled, _, cx| {
                        m_swap.update(cx, |state, cx| {
                            state.mutate_selected_processor(true, cx, |proc| {
                                if let DspProcessorConfig::StereoMatrix(sm) = proc {
                                    sm.swap_lr = *enabled;
                                }
                            });
                        });
                    }),
            ),
        )
        .child(
            FieldRow::new(
                "dsp-stereo-mono-row",
                host.t("dsp.stereo.monoFold", cx),
                theme,
            )
            .flush()
            .control(
                MonoSwitch::new("dsp-stereo-mono-fold", theme)
                    .checked(cfg.mono_fold)
                    .accessibility_label(host.t("dsp.stereo.monoFold", cx))
                    .on_change(move |enabled, _, cx| {
                        m_mono.update(cx, |state, cx| {
                            state.mutate_selected_processor(true, cx, |proc| {
                                if let DspProcessorConfig::StereoMatrix(sm) = proc {
                                    sm.mono_fold = *enabled;
                                }
                            });
                        });
                    }),
            ),
        )
        .child(
            FieldRow::new(
                "dsp-stereo-inv-l-row",
                host.t("dsp.stereo.invertLeft", cx),
                theme,
            )
            .flush()
            .control(
                MonoSwitch::new("dsp-stereo-invert-left", theme)
                    .checked(cfg.invert_left)
                    .accessibility_label(host.t("dsp.stereo.invertLeft", cx))
                    .on_change(move |enabled, _, cx| {
                        m_inv_l.update(cx, |state, cx| {
                            state.mutate_selected_processor(true, cx, |proc| {
                                if let DspProcessorConfig::StereoMatrix(sm) = proc {
                                    sm.invert_left = *enabled;
                                }
                            });
                        });
                    }),
            ),
        )
        .child(
            FieldRow::new(
                "dsp-stereo-inv-r-row",
                host.t("dsp.stereo.invertRight", cx),
                theme,
            )
            .flush()
            .divider(false)
            .control(
                MonoSwitch::new("dsp-stereo-invert-right", theme)
                    .checked(cfg.invert_right)
                    .accessibility_label(host.t("dsp.stereo.invertRight", cx))
                    .on_change(move |enabled, _, cx| {
                        m_inv_r.update(cx, |state, cx| {
                            state.mutate_selected_processor(true, cx, |proc| {
                                if let DspProcessorConfig::StereoMatrix(sm) = proc {
                                    sm.invert_right = *enabled;
                                }
                            });
                        });
                    }),
            ),
        )
        .into_any_element()
}

pub(crate) fn render_pitch_tempo_inspector(
    model: Entity<DspSharedModel>,
    host: &PluginHost,
    cfg: &PitchTempoConfig,
    sliders: &DynamicsSliders<'_>,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let tempo_label = format!(
        "{} ({:.2}x)",
        host.t("dsp.pitch.tempo", cx),
        cfg.speed_factor
    );
    let st_label = format!(
        "{} ({:+})",
        host.t("dsp.pitch.semitones", cx),
        cfg.pitch_semitones
    );
    let cents_label = format!("{} ({:+})", host.t("dsp.pitch.cents", cx), cfg.fine_cents);
    let rem_px = metrics::app_rem_size(cx);

    let m_vinyl = model.clone();
    let m_reset = model;

    div()
        .id("dsp-inspector-pitch-tempo")
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            FieldRow::new("dsp-pitch-tempo-row", tempo_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new(
                        "dsp-pitch-tempo-slider",
                        sliders.pitch_tempo,
                        tempo_label,
                        theme,
                    )
                    .width(SLIDER_W.to_pixels(rem_px)),
                ),
        )
        .child(
            FieldRow::new("dsp-pitch-st-row", st_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new(
                        "dsp-pitch-semitones-slider",
                        sliders.pitch_semitones,
                        st_label,
                        theme,
                    )
                    .width(SLIDER_W.to_pixels(rem_px)),
                ),
        )
        .child(
            FieldRow::new("dsp-pitch-cents-row", cents_label.clone(), theme)
                .flush()
                .control(
                    TrackSlider::new(
                        "dsp-pitch-cents-slider",
                        sliders.pitch_cents,
                        cents_label,
                        theme,
                    )
                    .width(SLIDER_W.to_pixels(rem_px)),
                ),
        )
        .child(
            FieldRow::new(
                "dsp-pitch-vinyl-row",
                host.t("dsp.pitch.vinylLinked", cx),
                theme,
            )
            .flush()
            .divider(false)
            .control(
                MonoSwitch::new("dsp-pitch-vinyl-linked", theme)
                    .checked(cfg.vinyl_linked)
                    .accessibility_label(host.t("dsp.pitch.vinylLinked", cx))
                    .on_change(move |enabled, _, cx| {
                        m_vinyl.update(cx, |state, cx| {
                            state.mutate_selected_processor(true, cx, |proc| {
                                if let DspProcessorConfig::PitchTempo(pt) = proc {
                                    pt.vinyl_linked = *enabled;
                                }
                            });
                        });
                    }),
            ),
        )
        .child(
            div().w_full().flex_row_dir(cx).justify_end().child(
                MonoButton::new("dsp-pitch-tempo-reset", host.t("dsp.pitch.reset", cx))
                    .variant(MonoButtonVariant::Secondary)
                    .size(ControlSize::Compact)
                    .on_press(move |_, cx| {
                        m_reset.update(cx, |state, cx| {
                            state.mutate_selected_processor(true, cx, |proc| {
                                if let DspProcessorConfig::PitchTempo(pt) = proc {
                                    pt.speed_factor = 1.0;
                                    pt.pitch_semitones = 0;
                                    pt.fine_cents = 0;
                                }
                            });
                        });
                    })
                    .build(&theme, cx),
            ),
        )
        .into_any_element()
}
