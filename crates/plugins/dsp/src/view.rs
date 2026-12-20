//! Main `DspStudioView` entity shared by `dsp.studio` (CanvasBlock) and `dsp.window` (ToolWindow).

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

#[cfg(any(test, feature = "test-support"))]
use gpui_kit::App;
use gpui_kit::{
    AppContext as _, Context, Entity, FocusHandle, KeyDownEvent, SharedString, Subscription, Window,
};
use rv_app::{AudioTap, AudioTapLease, AudioTapSnapshot, TapPoint};
use rv_audio::analysis::SpectrumAnalyzer;
use rv_components::{InputEvent, InputState, PlotPoint, PlotRect, SliderEvent, SliderState};
#[cfg(any(test, feature = "test-support"))]
use rv_core::DspWorkspaceSettings;
use rv_core::{
    CompressorPreset, CrossfeedPreset, DspProcessorConfig, EqCurvePreset, LoudnessNormMode,
    MAX_PEQ_BANDS,
};
use rv_plugin_api::realtime::StartupPump;
use rv_plugin_api::{HostEvent, PluginHost, TabVisibility};

use crate::model::DspSharedModel;
use crate::rta_peq_canvas::{
    RTA_DISPLAY_BINS, RTA_FFT_SIZE, aggregate_rta_bins, hit_test_band, norm_to_freq,
    plot_point_to_freq_gain, rta_config, update_rta_analyzer,
};

mod render;

/// Legacy section enum retained for public re-export compatibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DspSectionTab {
    #[default]
    Peq,
    SpatialIr,
    Mastering,
}

/// Live DSP view entity rendered inside `dsp.studio` (canvas block) and `dsp.window` (tool window).
///
/// Both surfaces observe the same [`Entity<DspSharedModel>`] so edits synchronize on the same frame.
pub struct DspStudioView {
    pub(crate) tab_id: SharedString,
    pub(crate) host: PluginHost,
    pub(crate) model: Entity<DspSharedModel>,
    pub(crate) is_tool_window: bool,
    dragging_band: Option<usize>,
    tap: AudioTap,
    visible: bool,
    lease: Option<AudioTapLease>,
    pre_snap: AudioTapSnapshot,
    post_snap: AudioTapSnapshot,
    pre_rta: SpectrumAnalyzer,
    post_rta: SpectrumAnalyzer,
    pre_lanes: Vec<Vec<f32>>,
    post_lanes: Vec<Vec<f32>>,
    pre_bins: Vec<f32>,
    post_bins: Vec<f32>,
    last_tick: Instant,
    startup_pump: StartupPump,
    plot_size: Rc<Cell<(f32, f32)>>,
    node_focuses: Vec<FocusHandle>,
    pane_focus: FocusHandle,
    preset_input: Entity<InputState>,
    last_preset_dialog_seq: u64,
    text_editing_active: bool,
    preamp_slider: Entity<SliderState>,
    band_freq_slider: Entity<SliderState>,
    band_gain_slider: Entity<SliderState>,
    band_q_slider: Entity<SliderState>,
    ir_mix_slider: Entity<SliderState>,
    ir_trim_slider: Entity<SliderState>,
    cf_cutoff_slider: Entity<SliderState>,
    cf_feed_slider: Entity<SliderState>,
    loudness_lufs_slider: Entity<SliderState>,
    loudness_fallback_slider: Entity<SliderState>,
    limiter_gain_slider: Entity<SliderState>,
    limiter_ceiling_slider: Entity<SliderState>,
    comp_threshold_slider: Entity<SliderState>,
    comp_ratio_slider: Entity<SliderState>,
    comp_attack_slider: Entity<SliderState>,
    comp_release_slider: Entity<SliderState>,
    comp_makeup_slider: Entity<SliderState>,
    stereo_balance_slider: Entity<SliderState>,
    stereo_width_slider: Entity<SliderState>,
    pitch_tempo_slider: Entity<SliderState>,
    pitch_semitones_slider: Entity<SliderState>,
    pitch_cents_slider: Entity<SliderState>,
    slider_syncing: bool,
    _subs: Vec<Subscription>,
}

rv_core::impl_debug_non_exhaustive!(DspStudioView, tab_id, is_tool_window, visible);

impl DspStudioView {
    pub(crate) fn new(
        tab_id: SharedString,
        host: PluginHost,
        is_tool_window: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let app = host.services().app(cx);
        let model = DspSharedModel::obtain(Arc::clone(&app), &host, cx);

        let tap = app.transport().audio_tap();
        let visible =
            is_tool_window || host.services().tab_visibility(&tab_id, cx) == TabVisibility::Visible;
        let lease = visible.then(|| tap.subscribe());
        let startup_pump = if visible {
            StartupPump::for_player(host.services().player(cx).status)
        } else {
            StartupPump::new()
        };

        let placeholder = host.t("dsp.preset.namePlaceholder", cx).to_owned();
        let preset_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));

        let preamp_slider = cx.new(|_| SliderState::new().min(-24.0).max(12.0).step(0.1));
        let band_freq_slider = cx.new(|_| SliderState::new().min(0.0).max(1000.0).step(1.0));
        let band_gain_slider = cx.new(|_| SliderState::new().min(-18.0).max(18.0).step(0.1));
        let band_q_slider = cx.new(|_| SliderState::new().min(0.1).max(20.0).step(0.05));
        let ir_mix_slider = cx.new(|_| SliderState::new().min(0.0).max(100.0).step(1.0));
        let ir_trim_slider = cx.new(|_| SliderState::new().min(-24.0).max(12.0).step(0.5));
        let cf_cutoff_slider = cx.new(|_| SliderState::new().min(300.0).max(2000.0).step(10.0));
        let cf_feed_slider = cx.new(|_| SliderState::new().min(10.0).max(150.0).step(5.0));
        let loudness_lufs_slider = cx.new(|_| SliderState::new().min(-240.0).max(-110.0).step(5.0));
        let loudness_fallback_slider = cx.new(|_| SliderState::new().min(-12.0).max(6.0).step(0.5));
        let limiter_gain_slider = cx.new(|_| SliderState::new().min(-24.0).max(24.0).step(0.5));
        let limiter_ceiling_slider = cx.new(|_| SliderState::new().min(-6.0).max(-0.1).step(0.1));
        let comp_threshold_slider = cx.new(|_| SliderState::new().min(-60.0).max(0.0).step(0.5));
        let comp_ratio_slider = cx.new(|_| SliderState::new().min(1.0).max(20.0).step(0.2));
        let comp_attack_slider = cx.new(|_| SliderState::new().min(0.5).max(200.0).step(0.5));
        let comp_release_slider = cx.new(|_| SliderState::new().min(10.0).max(1000.0).step(10.0));
        let comp_makeup_slider = cx.new(|_| SliderState::new().min(0.0).max(24.0).step(0.5));
        let stereo_balance_slider = cx.new(|_| SliderState::new().min(-100.0).max(100.0).step(1.0));
        let stereo_width_slider = cx.new(|_| SliderState::new().min(0.0).max(150.0).step(5.0));
        let pitch_tempo_slider = cx.new(|_| SliderState::new().min(50.0).max(200.0).step(1.0));
        let pitch_semitones_slider = cx.new(|_| SliderState::new().min(-12.0).max(12.0).step(1.0));
        let pitch_cents_slider = cx.new(|_| SliderState::new().min(-50.0).max(50.0).step(1.0));

        let events = host.services().events(cx);
        let subs = vec![
            cx.observe(&model, |_, _, cx| cx.notify()),
            cx.subscribe(&events, |this: &mut Self, _, event, cx| {
                this.on_host_event(event, cx);
            }),
            cx.subscribe(&preset_input, |this, input, event: &InputEvent, cx| {
                this.on_preset_input_event(&input, event, cx);
            }),
            cx.on_release(|this: &mut Self, cx| {
                if this.text_editing_active {
                    this.host.services().note_text_editing(false, cx);
                }
            }),
            subscribe_slider(&preamp_slider, window, cx, |this, val, release, cx| {
                this.model.update(cx, |m, cx| {
                    m.mutate_selected_processor(release, cx, |proc| match proc {
                        DspProcessorConfig::ParametricEq(peq) => {
                            peq.preamp_db = val.clamp(-24.0, 12.0);
                        }
                        DspProcessorConfig::GraphicEq(geq) => {
                            geq.preamp_db = val.clamp(-24.0, 12.0);
                        }
                        _ => {}
                    });
                });
            }),
            subscribe_slider(&band_freq_slider, window, cx, |this, val, release, cx| {
                let freq = (norm_to_freq(val as f32 / 1000.0) * 10.0).round() / 10.0;
                this.model.update(cx, |m, cx| {
                    let idx = m.selected_band;
                    m.mutate_selected_processor(release, cx, |proc| {
                        if let DspProcessorConfig::ParametricEq(peq) = proc
                            && let Some(b) = peq.bands.get_mut(idx)
                        {
                            b.freq_hz = freq;
                            peq.curve = EqCurvePreset::Custom;
                        }
                    });
                });
            }),
            subscribe_slider(&band_gain_slider, window, cx, |this, val, release, cx| {
                this.model.update(cx, |m, cx| {
                    let idx = m.selected_band;
                    m.mutate_selected_processor(release, cx, |proc| {
                        if let DspProcessorConfig::ParametricEq(peq) = proc
                            && let Some(b) = peq.bands.get_mut(idx)
                        {
                            b.gain_db = val.clamp(-18.0, 18.0);
                            peq.curve = EqCurvePreset::Custom;
                        }
                    });
                });
            }),
            subscribe_slider(&band_q_slider, window, cx, |this, val, release, cx| {
                this.model.update(cx, |m, cx| {
                    let idx = m.selected_band;
                    m.mutate_selected_processor(release, cx, |proc| {
                        if let DspProcessorConfig::ParametricEq(peq) = proc
                            && let Some(b) = peq.bands.get_mut(idx)
                        {
                            b.q = val.clamp(0.1, 20.0);
                            peq.curve = EqCurvePreset::Custom;
                        }
                    });
                });
            }),
            subscribe_slider(&ir_mix_slider, window, cx, |this, val, release, cx| {
                this.model.update(cx, |m, cx| {
                    m.mutate_selected_processor(release, cx, |proc| {
                        if let DspProcessorConfig::FirConvolver(ir) = proc {
                            ir.mix_percent = val.round().clamp(0.0, 100.0) as u8;
                        }
                    });
                });
            }),
            subscribe_slider(&ir_trim_slider, window, cx, |this, val, release, cx| {
                this.model.update(cx, |m, cx| {
                    m.mutate_selected_processor(release, cx, |proc| {
                        if let DspProcessorConfig::FirConvolver(ir) = proc {
                            ir.gain_trim_db = val.clamp(-24.0, 12.0);
                        }
                    });
                });
            }),
            subscribe_slider(&cf_cutoff_slider, window, cx, |this, val, release, cx| {
                let cutoff = val.round().clamp(300.0, 2000.0) as u16;
                this.model.update(cx, |m, cx| {
                    m.mutate_selected_processor(release, cx, |proc| {
                        if let DspProcessorConfig::Crossfeed(cf) = proc {
                            cf.cutoff_hz = cutoff;
                            cf.preset = CrossfeedPreset::Custom {
                                cutoff_hz: cf.cutoff_hz,
                                feed_tenths_db: cf.feed_tenths_db,
                            };
                        }
                    });
                });
            }),
            subscribe_slider(&cf_feed_slider, window, cx, |this, val, release, cx| {
                let feed = val.round().clamp(10.0, 150.0) as u8;
                this.model.update(cx, |m, cx| {
                    m.mutate_selected_processor(release, cx, |proc| {
                        if let DspProcessorConfig::Crossfeed(cf) = proc {
                            cf.feed_tenths_db = feed;
                            cf.preset = CrossfeedPreset::Custom {
                                cutoff_hz: cf.cutoff_hz,
                                feed_tenths_db: cf.feed_tenths_db,
                            };
                        }
                    });
                });
            }),
            subscribe_slider(
                &loudness_lufs_slider,
                window,
                cx,
                |this, val, release, cx| {
                    let tenths = val.round().clamp(-240.0, -110.0) as i16;
                    this.model.update(cx, |m, cx| {
                        m.mutate_selected_processor(release, cx, |proc| {
                            if let DspProcessorConfig::Loudness(ld) = proc {
                                ld.target_lufs_tenths = tenths;
                                if matches!(ld.mode, LoudnessNormMode::EbuR128Target { .. }) {
                                    ld.mode = LoudnessNormMode::EbuR128Target {
                                        target_lufs_tenths: tenths,
                                    };
                                }
                            }
                        });
                    });
                },
            ),
            subscribe_slider(
                &loudness_fallback_slider,
                window,
                cx,
                |this, val, release, cx| {
                    this.model.update(cx, |m, cx| {
                        m.mutate_selected_processor(release, cx, |proc| {
                            if let DspProcessorConfig::Loudness(ld) = proc {
                                ld.fallback_gain_db = val.clamp(-12.0, 6.0);
                            }
                        });
                    });
                },
            ),
            subscribe_slider(
                &limiter_gain_slider,
                window,
                cx,
                |this, val, release, cx| {
                    this.model.update(cx, |m, cx| {
                        m.mutate_selected_processor(release, cx, |proc| {
                            if let DspProcessorConfig::GainLimiter(lim) = proc {
                                lim.input_gain_db = val.clamp(-24.0, 24.0);
                            }
                        });
                    });
                },
            ),
            subscribe_slider(
                &limiter_ceiling_slider,
                window,
                cx,
                |this, val, release, cx| {
                    this.model.update(cx, |m, cx| {
                        m.mutate_selected_processor(release, cx, |proc| {
                            if let DspProcessorConfig::GainLimiter(lim) = proc {
                                lim.ceiling_dbtp = (val.clamp(-6.0, -0.1) * 10.0).round() / 10.0;
                            }
                        });
                    });
                },
            ),
            subscribe_slider(
                &comp_threshold_slider,
                window,
                cx,
                |this, val, release, cx| {
                    this.model.update(cx, |m, cx| {
                        m.mutate_selected_processor(release, cx, |proc| {
                            if let DspProcessorConfig::DynamicCompressor(c) = proc {
                                c.threshold_db = val.clamp(-60.0, 0.0);
                                c.preset = CompressorPreset::Custom;
                            }
                        });
                    });
                },
            ),
            subscribe_slider(&comp_ratio_slider, window, cx, |this, val, release, cx| {
                this.model.update(cx, |m, cx| {
                    m.mutate_selected_processor(release, cx, |proc| {
                        if let DspProcessorConfig::DynamicCompressor(c) = proc {
                            c.ratio = (val.clamp(1.0, 20.0) * 10.0).round() / 10.0;
                            c.preset = CompressorPreset::Custom;
                        }
                    });
                });
            }),
            subscribe_slider(&comp_attack_slider, window, cx, |this, val, release, cx| {
                this.model.update(cx, |m, cx| {
                    m.mutate_selected_processor(release, cx, |proc| {
                        if let DspProcessorConfig::DynamicCompressor(c) = proc {
                            c.attack_ms = val.clamp(0.5, 200.0);
                            c.preset = CompressorPreset::Custom;
                        }
                    });
                });
            }),
            subscribe_slider(
                &comp_release_slider,
                window,
                cx,
                |this, val, release, cx| {
                    this.model.update(cx, |m, cx| {
                        m.mutate_selected_processor(release, cx, |proc| {
                            if let DspProcessorConfig::DynamicCompressor(c) = proc {
                                c.release_ms = val.clamp(10.0, 1000.0);
                                c.preset = CompressorPreset::Custom;
                            }
                        });
                    });
                },
            ),
            subscribe_slider(&comp_makeup_slider, window, cx, |this, val, release, cx| {
                this.model.update(cx, |m, cx| {
                    m.mutate_selected_processor(release, cx, |proc| {
                        if let DspProcessorConfig::DynamicCompressor(c) = proc {
                            c.makeup_gain_db = val.clamp(0.0, 24.0);
                            c.preset = CompressorPreset::Custom;
                        }
                    });
                });
            }),
            subscribe_slider(
                &stereo_balance_slider,
                window,
                cx,
                |this, val, release, cx| {
                    this.model.update(cx, |m, cx| {
                        m.mutate_selected_processor(release, cx, |proc| {
                            if let DspProcessorConfig::StereoMatrix(sm) = proc {
                                sm.balance_percent = val.round().clamp(-100.0, 100.0) as i8;
                            }
                        });
                    });
                },
            ),
            subscribe_slider(
                &stereo_width_slider,
                window,
                cx,
                |this, val, release, cx| {
                    this.model.update(cx, |m, cx| {
                        m.mutate_selected_processor(release, cx, |proc| {
                            if let DspProcessorConfig::StereoMatrix(sm) = proc {
                                sm.width_percent = val.round().clamp(0.0, 150.0) as u16;
                            }
                        });
                    });
                },
            ),
            subscribe_slider(&pitch_tempo_slider, window, cx, |this, val, release, cx| {
                this.model.update(cx, |m, cx| {
                    m.mutate_selected_processor(release, cx, |proc| {
                        if let DspProcessorConfig::PitchTempo(pt) = proc {
                            pt.speed_factor = (val.round().clamp(50.0, 200.0)) / 100.0;
                        }
                    });
                });
            }),
            subscribe_slider(
                &pitch_semitones_slider,
                window,
                cx,
                |this, val, release, cx| {
                    this.model.update(cx, |m, cx| {
                        m.mutate_selected_processor(release, cx, |proc| {
                            if let DspProcessorConfig::PitchTempo(pt) = proc {
                                pt.pitch_semitones = val.round().clamp(-12.0, 12.0) as i8;
                            }
                        });
                    });
                },
            ),
            subscribe_slider(&pitch_cents_slider, window, cx, |this, val, release, cx| {
                this.model.update(cx, |m, cx| {
                    m.mutate_selected_processor(release, cx, |proc| {
                        if let DspProcessorConfig::PitchTempo(pt) = proc {
                            pt.fine_cents = val.round().clamp(-50.0, 50.0) as i8;
                        }
                    });
                });
            }),
        ];

        let node_focuses = (0..MAX_PEQ_BANDS).map(|_| cx.focus_handle()).collect();
        let mut view = Self {
            tab_id,
            host,
            model,
            is_tool_window,
            dragging_band: None,
            tap,
            visible,
            lease,
            pre_snap: AudioTapSnapshot::default(),
            post_snap: AudioTapSnapshot::default(),
            pre_rta: SpectrumAnalyzer::new(RTA_FFT_SIZE),
            post_rta: SpectrumAnalyzer::new(RTA_FFT_SIZE),
            pre_lanes: Vec::new(),
            post_lanes: Vec::new(),
            pre_bins: vec![0.0; RTA_DISPLAY_BINS],
            post_bins: vec![0.0; RTA_DISPLAY_BINS],
            last_tick: Instant::now(),
            startup_pump,
            plot_size: Rc::new(Cell::new((0.0, 0.0))),
            node_focuses,
            pane_focus: cx.focus_handle(),
            preset_input,
            last_preset_dialog_seq: 0,
            text_editing_active: false,
            preamp_slider,
            band_freq_slider,
            band_gain_slider,
            band_q_slider,
            ir_mix_slider,
            ir_trim_slider,
            cf_cutoff_slider,
            cf_feed_slider,
            loudness_lufs_slider,
            loudness_fallback_slider,
            limiter_gain_slider,
            limiter_ceiling_slider,
            comp_threshold_slider,
            comp_ratio_slider,
            comp_attack_slider,
            comp_release_slider,
            comp_makeup_slider,
            stereo_balance_slider,
            stereo_width_slider,
            pitch_tempo_slider,
            pitch_semitones_slider,
            pitch_cents_slider,
            slider_syncing: false,
            _subs: subs,
        };
        view.apply_selected_node_from_tab_state(cx);
        view.sync_controls(window, cx);
        view
    }

    fn apply_selected_node_from_tab_state(&mut self, cx: &mut Context<Self>) {
        let target_node_id = self.host.services().tab(&self.tab_id, cx).and_then(|tab| {
            tab.state
                .get("selectedNodeId")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned)
        });
        if let Some(node_id) = target_node_id {
            self.model.update(cx, |m, cx| {
                m.select_node_if_exists(&node_id, cx);
            });
        }
    }

    /// Returns the shared [`Entity<DspSharedModel>`] driving this view.
    pub fn shared_model(&self) -> &Entity<DspSharedModel> {
        &self.model
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn workspace_snapshot(&self, cx: &App) -> DspWorkspaceSettings {
        self.model.read(cx).workspace_snapshot()
    }

    fn on_preset_input_event(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Focus => {
                if !self.text_editing_active {
                    self.text_editing_active = true;
                    self.host.services().note_text_editing(true, cx);
                }
            }
            InputEvent::Blur => {
                if self.text_editing_active {
                    self.text_editing_active = false;
                    self.host.services().note_text_editing(false, cx);
                }
            }
            InputEvent::PressEnter { .. } => {
                let name = input.read(cx).value().to_string();
                self.model.update(cx, |state, cx| {
                    state.submit_preset_dialog(&name, cx);
                });
            }
            InputEvent::Change => {}
        }
    }

    fn on_host_event(&mut self, event: &HostEvent, cx: &mut Context<Self>) {
        match event {
            HostEvent::TabVisibilityChanged { tab_id, visibility }
                if !self.is_tool_window && tab_id == &self.tab_id =>
            {
                self.visible = *visibility == TabVisibility::Visible;
                self.lease = self.visible.then(|| self.tap.subscribe());
                self.startup_pump = if self.visible {
                    self.last_tick = Instant::now();
                    StartupPump::for_player(self.host.services().player(cx).status)
                } else {
                    StartupPump::new()
                };
                cx.notify();
            }
            HostEvent::TabStateChanged { tab_id } if tab_id == &self.tab_id => {
                self.apply_selected_node_from_tab_state(cx);
            }
            HostEvent::TabClosed { tab_id } if tab_id == &self.tab_id => {
                self.visible = false;
                self.lease = None;
                self.startup_pump = StartupPump::new();
            }
            HostEvent::PlayerChanged(player) if self.visible => {
                self.last_tick = Instant::now();
                self.startup_pump = StartupPump::for_player(player.status);
                cx.notify();
            }
            _ => {}
        }
    }

    fn step_rta(&mut self) -> bool {
        if !self.visible {
            return false;
        }
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.last_tick)
            .as_secs_f32()
            .clamp(0.0, 0.25);
        self.last_tick = now;

        self.tap
            .read_snapshot(TapPoint::PreDsp, RTA_FFT_SIZE, &mut self.pre_snap);
        self.tap
            .read_snapshot(TapPoint::PreFader, RTA_FFT_SIZE, &mut self.post_snap);
        let cfg = rta_config();
        let active = self.post_snap.is_signal_active();

        update_rta_analyzer(
            &mut self.pre_rta,
            &self.pre_snap,
            &mut self.pre_lanes,
            dt,
            &cfg,
        );
        update_rta_analyzer(
            &mut self.post_rta,
            &self.post_snap,
            &mut self.post_lanes,
            dt,
            &cfg,
        );

        self.pre_bins = self
            .pre_rta
            .series()
            .first()
            .map(|s| aggregate_rta_bins(&s.levels, RTA_DISPLAY_BINS))
            .unwrap_or_else(|| vec![0.0; RTA_DISPLAY_BINS]);
        self.post_bins = self
            .post_rta
            .series()
            .first()
            .map(|s| aggregate_rta_bins(&s.levels, RTA_DISPLAY_BINS))
            .unwrap_or_else(|| vec![0.0; RTA_DISPLAY_BINS]);

        let moving = !self.pre_rta.is_settled(active, cfg.peak_mode)
            || !self.post_rta.is_settled(active, cfg.peak_mode);
        self.startup_pump.step(active) || moving
    }

    pub(crate) fn select_band(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.model.update(cx, |state, cx| {
            state.selected_band = idx;
            state.clamp_selected_band();
            cx.notify();
        });
    }

    pub(crate) fn begin_band_drag(&mut self, idx: usize, _plot: PlotRect, cx: &mut Context<Self>) {
        self.dragging_band = Some(idx);
        self.model.update(cx, |state, cx| {
            state.selected_band = idx;
            state.dragging_peq = true;
            cx.notify();
        });
    }

    pub(crate) fn on_canvas_mouse_down(
        &mut self,
        point: PlotPoint,
        plot: PlotRect,
        cx: &mut Context<Self>,
    ) {
        let hit = if let Some(DspProcessorConfig::ParametricEq(peq)) =
            self.model.read(cx).selected_node().map(|n| &n.processor)
        {
            hit_test_band(point, plot, &peq.bands)
        } else {
            None
        };
        if let Some(idx) = hit {
            self.begin_band_drag(idx, plot, cx);
        }
    }

    pub(crate) fn on_canvas_mouse_move(
        &mut self,
        point: PlotPoint,
        plot: PlotRect,
        cx: &mut Context<Self>,
    ) {
        let Some(idx) = self.dragging_band else {
            return;
        };
        let (freq, gain) = plot_point_to_freq_gain(point, plot);
        self.model.update(cx, |state, cx| {
            state.mutate_selected_processor(false, cx, |proc| {
                if let DspProcessorConfig::ParametricEq(peq) = proc
                    && let Some(band) = peq.bands.get_mut(idx)
                {
                    band.freq_hz = (freq * 10.0).round() / 10.0;
                    band.gain_db = gain;
                    peq.curve = EqCurvePreset::Custom;
                }
            });
        });
    }

    pub(crate) fn on_canvas_mouse_up(&mut self, cx: &mut Context<Self>) {
        if self.dragging_band.take().is_some() {
            self.model.update(cx, |state, cx| {
                state.dragging_peq = false;
                state.persist_workspace(true, cx);
            });
        }
    }

    pub(crate) fn on_canvas_scroll(&mut self, delta_y: f32, shift: bool, cx: &mut Context<Self>) {
        if delta_y.abs() < 1e-4 {
            return;
        }
        let step = if shift { 0.05 } else { 0.15 };
        let dir = if delta_y > 0.0 { 1.0 } else { -1.0 };
        self.model.update(cx, |state, cx| {
            let idx = state.selected_band;
            state.mutate_selected_processor(true, cx, |proc| {
                if let DspProcessorConfig::ParametricEq(peq) = proc
                    && let Some(band) = peq.bands.get_mut(idx)
                {
                    band.q = (band.q + dir * step).clamp(0.1, 20.0);
                    peq.curve = EqCurvePreset::Custom;
                }
            });
        });
    }

    pub(crate) fn on_band_node_key(
        &mut self,
        idx: usize,
        ev: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        let key = ev.keystroke.key.as_str();
        self.model.update(cx, |state, cx| {
            state.selected_band = idx;
            state.mutate_selected_processor(true, cx, |proc| {
                if let DspProcessorConfig::ParametricEq(peq) = proc
                    && let Some(band) = peq.bands.get_mut(idx)
                {
                    match key {
                        "up" => {
                            band.gain_db = (band.gain_db + 0.5).clamp(-18.0, 18.0);
                            peq.curve = EqCurvePreset::Custom;
                        }
                        "down" => {
                            band.gain_db = (band.gain_db - 0.5).clamp(-18.0, 18.0);
                            peq.curve = EqCurvePreset::Custom;
                        }
                        "left" => {
                            band.freq_hz = (band.freq_hz * 0.96).clamp(20.0, 20_000.0);
                            peq.curve = EqCurvePreset::Custom;
                        }
                        "right" => {
                            band.freq_hz = (band.freq_hz * 1.04).clamp(20.0, 20_000.0);
                            peq.curve = EqCurvePreset::Custom;
                        }
                        _ => {}
                    }
                }
            });
        });
    }

    pub(crate) fn browse_ir_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(seeded) = self.model.read(cx).ir_picker_seed.clone() {
            let path_str = seeded.to_string_lossy().into_owned();
            self.model.update(cx, |state, cx| {
                state.mutate_selected_processor(true, cx, |proc| {
                    if let DspProcessorConfig::FirConvolver(ir) = proc {
                        ir.ir_path = Some(path_str);
                    }
                });
            });
            return;
        }
        if !self.host.services().native_dialogs_enabled(cx) {
            return;
        }
        let model = self.model.clone();
        cx.spawn_in(window, async move |_, cx| {
            let handle = rfd::AsyncFileDialog::new()
                .add_filter("Impulse Response", &["wav", "flac"])
                .pick_file()
                .await;
            if let Some(file) = handle {
                let path_str = file.path().to_string_lossy().into_owned();
                let _ = cx.update(|_, cx| {
                    model.update(cx, |state, cx| {
                        state.mutate_selected_processor(true, cx, |proc| {
                            if let DspProcessorConfig::FirConvolver(ir) = proc {
                                ir.ir_path = Some(path_str);
                            }
                        });
                    });
                });
            }
        })
        .detach();
    }
}

fn subscribe_slider(
    slider: &Entity<SliderState>,
    window: &mut Window,
    cx: &mut Context<DspStudioView>,
    handler: impl Fn(&mut DspStudioView, f64, bool, &mut Context<DspStudioView>) + 'static,
) -> Subscription {
    cx.subscribe_in(
        slider,
        window,
        move |this, _, event: &SliderEvent, _, cx| {
            if this.slider_syncing {
                return;
            }
            match event {
                SliderEvent::Change(val) => handler(this, f64::from(val.end()), false, cx),
                SliderEvent::Release(val) => handler(this, f64::from(val.end()), true, cx),
            }
        },
    )
}
