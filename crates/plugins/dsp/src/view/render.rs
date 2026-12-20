//! Render pass, RTA/PEQ canvas builder, and slider synchronization for [`DspStudioView`].

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use rv_components::{
    ControlSize, EmptyDensity, EmptyState, MonoButton, MonoButtonVariant, MonoSwitch, PaneHeader,
    PaneHeaderDensity, SliderState, SplitPane,
};
use rv_core::{DspProcessorConfig, MeterPaletteChoice, PeqBandConfig};
use rv_plugin_api::realtime::schedule_realtime_frame;
use rv_ui_kit::theme::{MeterPalette, MonoTheme, metrics};

use super::DspStudioView;
use crate::chain_list::{render_add_processor_button, render_chain_list};
use crate::inspectors_dynamics::{
    DynamicsSliders, render_dynamic_compressor_inspector, render_gain_limiter_inspector,
    render_loudness_inspector, render_pitch_tempo_inspector, render_stereo_matrix_inspector,
};
use crate::inspectors_eq::{
    EqSliders, render_crossfeed_inspector, render_fir_convolver_inspector,
    render_graphic_eq_inspector, render_parametric_eq_inspector, render_resampler_inspector,
};
use crate::model::processor_title_key;

const DSP_CHAIN_MIN_W: gpui_kit::Pixels = px(180.);
const DSP_CHAIN_MAX_W: gpui_kit::Pixels = px(280.);
const DSP_INSPECTOR_MIN_W: gpui_kit::Pixels = px(240.);
use crate::rta_peq_canvas::{
    RtaPeqPaintData, compute_response_samples, freq_to_norm, render_rta_peq_canvas,
};
use crate::toolbar::{render_preset_name_bar, render_toolbar};

impl DspStudioView {
    pub(super) fn sync_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.slider_syncing = true;
        let (dialog_seq, draft_seed, selected_proc, selected_band) = {
            let snap = self.model.read(cx);
            (
                snap.preset_dialog_seq,
                snap.preset_draft_seed.clone(),
                snap.selected_node().map(|n| n.processor.clone()),
                snap.selected_band,
            )
        };
        if dialog_seq != self.last_preset_dialog_seq {
            self.last_preset_dialog_seq = dialog_seq;
            self.preset_input
                .update(cx, |input, cx| input.set_value(draft_seed, window, cx));
        }

        if let Some(proc) = selected_proc {
            match proc {
                DspProcessorConfig::ParametricEq(peq) => {
                    set_slider_if_changed(&self.preamp_slider, peq.preamp_db as f32, window, cx);
                    if let Some(band) = peq.bands.get(selected_band).or_else(|| peq.bands.first()) {
                        let freq_norm = freq_to_norm(band.freq_hz) * 1000.0;
                        set_slider_if_changed(&self.band_freq_slider, freq_norm, window, cx);
                        set_slider_if_changed(
                            &self.band_gain_slider,
                            band.gain_db as f32,
                            window,
                            cx,
                        );
                        set_slider_if_changed(&self.band_q_slider, band.q as f32, window, cx);
                    }
                }
                DspProcessorConfig::GraphicEq(geq) => {
                    set_slider_if_changed(&self.preamp_slider, geq.preamp_db as f32, window, cx);
                }
                DspProcessorConfig::FirConvolver(ir) => {
                    set_slider_if_changed(
                        &self.ir_mix_slider,
                        f32::from(ir.mix_percent),
                        window,
                        cx,
                    );
                    set_slider_if_changed(&self.ir_trim_slider, ir.gain_trim_db as f32, window, cx);
                }
                DspProcessorConfig::Resampler(_) => {}
                DspProcessorConfig::Crossfeed(cf) => {
                    set_slider_if_changed(
                        &self.cf_cutoff_slider,
                        f32::from(cf.cutoff_hz),
                        window,
                        cx,
                    );
                    set_slider_if_changed(
                        &self.cf_feed_slider,
                        f32::from(cf.feed_tenths_db),
                        window,
                        cx,
                    );
                }
                DspProcessorConfig::Loudness(ld) => {
                    set_slider_if_changed(
                        &self.loudness_lufs_slider,
                        f32::from(ld.target_lufs_tenths),
                        window,
                        cx,
                    );
                    set_slider_if_changed(
                        &self.loudness_fallback_slider,
                        ld.fallback_gain_db as f32,
                        window,
                        cx,
                    );
                }
                DspProcessorConfig::GainLimiter(lim) => {
                    set_slider_if_changed(
                        &self.limiter_gain_slider,
                        lim.input_gain_db as f32,
                        window,
                        cx,
                    );
                    set_slider_if_changed(
                        &self.limiter_ceiling_slider,
                        lim.ceiling_dbtp as f32,
                        window,
                        cx,
                    );
                }
                DspProcessorConfig::DynamicCompressor(comp) => {
                    set_slider_if_changed(
                        &self.comp_threshold_slider,
                        comp.threshold_db as f32,
                        window,
                        cx,
                    );
                    set_slider_if_changed(&self.comp_ratio_slider, comp.ratio as f32, window, cx);
                    set_slider_if_changed(
                        &self.comp_attack_slider,
                        comp.attack_ms as f32,
                        window,
                        cx,
                    );
                    set_slider_if_changed(
                        &self.comp_release_slider,
                        comp.release_ms as f32,
                        window,
                        cx,
                    );
                    set_slider_if_changed(
                        &self.comp_makeup_slider,
                        comp.makeup_gain_db as f32,
                        window,
                        cx,
                    );
                }
                DspProcessorConfig::StereoMatrix(sm) => {
                    set_slider_if_changed(
                        &self.stereo_balance_slider,
                        f32::from(sm.balance_percent),
                        window,
                        cx,
                    );
                    set_slider_if_changed(
                        &self.stereo_width_slider,
                        f32::from(sm.width_percent),
                        window,
                        cx,
                    );
                }
                DspProcessorConfig::PitchTempo(pt) => {
                    set_slider_if_changed(
                        &self.pitch_tempo_slider,
                        (pt.speed_factor * 100.0) as f32,
                        window,
                        cx,
                    );
                    set_slider_if_changed(
                        &self.pitch_semitones_slider,
                        f32::from(pt.pitch_semitones),
                        window,
                        cx,
                    );
                    set_slider_if_changed(
                        &self.pitch_cents_slider,
                        f32::from(pt.fine_cents),
                        window,
                        cx,
                    );
                }
            }
        }
        self.slider_syncing = false;
    }

    fn build_peq_canvas(
        &self,
        bands: &[PeqBandConfig],
        selected_band: usize,
        node_enabled: bool,
        master_enabled: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.host.services().theme(cx);
        let palette = darkroom_peq_palette(theme);
        let sample_rate = f64::from(self.post_snap.sample_rate.max(48_000));
        let response_lr = compute_response_samples(bands, sample_rate);
        let paint_data = RtaPeqPaintData {
            pre_rta: self.pre_bins.clone(),
            post_rta: self.post_bins.clone(),
            response_lr,
            bands: bands.to_vec(),
            selected_band: (!bands.is_empty()).then_some(selected_band.min(bands.len() - 1)),
            bypassed: !master_enabled || !node_enabled,
            peq_enabled: node_enabled,
            theme,
            palette,
        };
        render_rta_peq_canvas(
            cx.entity(),
            &self.host,
            paint_data,
            Rc::clone(&self.plot_size),
            &self.node_focuses,
            window.rem_size(),
            cx,
        )
    }
}

impl Render for DspStudioView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let keep_animating = self.step_rta();
        schedule_realtime_frame(keep_animating, window);
        self.sync_controls(window, cx);

        let theme = self.host.services().theme(cx);
        let toolbar = render_toolbar(
            self.model.clone(),
            &self.host,
            self.is_tool_window,
            theme,
            cx,
        );
        let has_preset_dialog = self.model.read(cx).preset_dialog.is_some();
        let chain_column = render_chain_list(self.model.clone(), &self.host, theme, cx);

        let (chain_empty, master_enabled, selected_band, selected_node) = {
            let snap = self.model.read(cx);
            (
                snap.workspace.nodes.is_empty(),
                snap.workspace.enabled,
                snap.selected_band,
                snap.selected_node().cloned(),
            )
        };

        let right_inspector: AnyElement = if chain_empty {
            div()
                .id("dsp-inspector-empty")
                .test_support()
                .size_full()
                .min_w_0()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .p(metrics::SPACE_12)
                .child(
                    EmptyState::new(
                        "dsp-empty-chain",
                        IconName::SlidersHorizontal,
                        self.host.t("dsp.empty.chainTitle", cx),
                        self.host.t("dsp.empty.chainBody", cx),
                        theme,
                    )
                    .density(EmptyDensity::Panel)
                    .action(render_add_processor_button(
                        "dsp-empty-add-node",
                        self.model.clone(),
                        &self.host,
                        MonoButtonVariant::Primary,
                        false,
                        theme,
                        cx,
                    )),
                )
                .into_any_element()
        } else if let Some(node) = selected_node {
            let title = self.host.t(processor_title_key(node.kind()), cx).to_owned();
            let node_id = node.id.clone();
            let toggle_id = node_id.clone();
            let remove_id = node_id.clone();
            let m_toggle = self.model.clone();
            let m_remove = self.model.clone();

            let inspector_header = PaneHeader::new("dsp-inspector-header", theme)
                .density(PaneHeaderDensity::Compact)
                .title(title)
                .trailing(
                    MonoSwitch::new("dsp-inspector-node-enable", theme)
                        .checked(node.enabled)
                        .accessibility_label(self.host.t("dsp.chain.toggleNode", cx))
                        .on_change(move |_, _, cx| {
                            let id = toggle_id.clone();
                            m_toggle.update(cx, |state, cx| {
                                state.toggle_node_enabled(&id, cx);
                            });
                        }),
                )
                .trailing(
                    MonoButton::new(
                        "dsp-inspector-remove-node",
                        self.host.t("dsp.chain.deleteNode", cx),
                    )
                    .variant(MonoButtonVariant::DangerGhost)
                    .size(ControlSize::Compact)
                    .on_press(move |_, cx| {
                        let id = remove_id.clone();
                        m_remove.update(cx, |state, cx| {
                            state.remove_node(&id, cx);
                        });
                    })
                    .build(&theme, cx),
                );

            let eq_sliders = EqSliders {
                preamp: &self.preamp_slider,
                band_freq: &self.band_freq_slider,
                band_gain: &self.band_gain_slider,
                band_q: &self.band_q_slider,
                ir_mix: &self.ir_mix_slider,
                ir_trim: &self.ir_trim_slider,
                crossfeed_cutoff: &self.cf_cutoff_slider,
                crossfeed_feed: &self.cf_feed_slider,
            };
            let dyn_sliders = DynamicsSliders {
                loudness_lufs: &self.loudness_lufs_slider,
                loudness_fallback: &self.loudness_fallback_slider,
                limiter_gain: &self.limiter_gain_slider,
                limiter_ceiling: &self.limiter_ceiling_slider,
                comp_threshold: &self.comp_threshold_slider,
                comp_ratio: &self.comp_ratio_slider,
                comp_attack: &self.comp_attack_slider,
                comp_release: &self.comp_release_slider,
                comp_makeup: &self.comp_makeup_slider,
                stereo_balance: &self.stereo_balance_slider,
                stereo_width: &self.stereo_width_slider,
                pitch_tempo: &self.pitch_tempo_slider,
                pitch_semitones: &self.pitch_semitones_slider,
                pitch_cents: &self.pitch_cents_slider,
            };

            let body = match &node.processor {
                DspProcessorConfig::ParametricEq(cfg) => {
                    let canvas = self.build_peq_canvas(
                        &cfg.bands,
                        selected_band,
                        node.enabled,
                        master_enabled,
                        window,
                        cx,
                    );
                    render_parametric_eq_inspector(
                        cx.entity(),
                        self.model.clone(),
                        &self.host,
                        cfg,
                        selected_band,
                        canvas,
                        &eq_sliders,
                        theme,
                        cx,
                    )
                }
                DspProcessorConfig::GraphicEq(cfg) => render_graphic_eq_inspector(
                    self.model.clone(),
                    &self.host,
                    cfg,
                    &eq_sliders,
                    theme,
                    cx,
                ),
                DspProcessorConfig::FirConvolver(cfg) => render_fir_convolver_inspector(
                    cx.entity(),
                    self.model.clone(),
                    &self.host,
                    cfg,
                    &eq_sliders,
                    theme,
                    cx,
                ),
                DspProcessorConfig::Resampler(cfg) => {
                    render_resampler_inspector(self.model.clone(), &self.host, cfg, theme, cx)
                }
                DspProcessorConfig::Crossfeed(cfg) => render_crossfeed_inspector(
                    self.model.clone(),
                    &self.host,
                    cfg,
                    &eq_sliders,
                    theme,
                    cx,
                ),
                DspProcessorConfig::Loudness(cfg) => render_loudness_inspector(
                    self.model.clone(),
                    &self.host,
                    cfg,
                    &dyn_sliders,
                    theme,
                    cx,
                ),
                DspProcessorConfig::GainLimiter(cfg) => render_gain_limiter_inspector(
                    self.model.clone(),
                    &self.host,
                    &node_id,
                    cfg,
                    &dyn_sliders,
                    theme,
                    cx,
                ),
                DspProcessorConfig::DynamicCompressor(cfg) => render_dynamic_compressor_inspector(
                    self.model.clone(),
                    &self.host,
                    &node_id,
                    cfg,
                    &dyn_sliders,
                    theme,
                    cx,
                ),
                DspProcessorConfig::StereoMatrix(cfg) => render_stereo_matrix_inspector(
                    self.model.clone(),
                    &self.host,
                    cfg,
                    &dyn_sliders,
                    theme,
                    cx,
                ),
                DspProcessorConfig::PitchTempo(cfg) => render_pitch_tempo_inspector(
                    self.model.clone(),
                    &self.host,
                    cfg,
                    &dyn_sliders,
                    theme,
                    cx,
                ),
            };

            div()
                .size_full()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .child(inspector_header)
                .child(
                    div()
                        .id("dsp-inspector-scroll")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p(metrics::SPACE_12)
                        .child(body),
                )
                .into_any_element()
        } else {
            div()
                .id("dsp-select-node-prompt")
                .test_support()
                .size_full()
                .min_w_0()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .p(metrics::SPACE_12)
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg_3)
                .child(SharedString::from(
                    self.host.t("dsp.empty.selectNodePrompt", cx),
                ))
                .into_any_element()
        };

        div()
            .id(SharedString::from(format!(
                "dsp-studio-pane-{}",
                self.tab_id
            )))
            .test_support()
            .track_focus(&self.pane_focus)
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme.bg)
            .text_color(theme.fg)
            .child(toolbar)
            .when(has_preset_dialog, |this| {
                this.child(render_preset_name_bar(
                    self.model.clone(),
                    &self.preset_input,
                    &self.host,
                    theme,
                    cx,
                ))
            })
            .child(
                div().flex_1().min_h_0().min_w_0().w_full().child(
                    SplitPane::new("dsp-split", theme)
                        .default_ratio(0.32)
                        .min_primary(DSP_CHAIN_MIN_W)
                        .max_primary(DSP_CHAIN_MAX_W)
                        .min_secondary(DSP_INSPECTOR_MIN_W)
                        .primary(chain_column)
                        .secondary(right_inspector),
                ),
            )
    }
}

fn darkroom_peq_palette(theme: MonoTheme) -> MeterPalette {
    let mut palette = theme.meter_palette(MeterPaletteChoice::DarkScope);
    palette.bg = theme.brand_tile_bg;
    palette.series[0] = theme.accent;
    palette.series[1] = theme.viewer_fg.opacity(0.8);
    palette
}

fn set_slider_if_changed(
    slider: &Entity<SliderState>,
    target: f32,
    window: &mut Window,
    cx: &mut App,
) {
    if (slider.read(cx).value().end() - target).abs() > 0.05 {
        slider.update(cx, |s, cx| s.set_value(target, window, cx));
    }
}
