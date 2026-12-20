//! Interactive `20 Hz – 20 kHz` PEQ response curve & live Pre/Post-DSP RTA canvas.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::LogicalStyledExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Entity, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, ParentElement as _, Pixels, SharedString, Styled as _, div, px,
};
use rv_app::AudioTapSnapshot;
use rv_audio::analysis::{
    ChannelMode, FalloffSpeed, FreqScale, SpectrumAnalyzer, SpectrumConfig, SpectrumPeakMode,
    SpectrumSlope, WindowKind, extract_channel_frames,
};
use rv_components::{
    InteractiveSurface, PlotCanvas, PlotPainter, PlotPoint, PlotRect, PlotTextAlign,
};
use rv_core::{PeqBandConfig, PeqChannelTarget, PeqFilterKind};
use rv_dsp::evaluate_peq_response_db;
use rv_plugin_api::PluginHost;
use rv_ui_kit::theme::{MeterPalette, MonoTheme, metrics};

use crate::view::DspStudioView;

pub(crate) const MIN_FREQ_HZ: f64 = 20.0;
pub(crate) const MAX_FREQ_HZ: f64 = 20_000.0;
pub(crate) const MIN_GAIN_DB: f64 = -18.0;
pub(crate) const MAX_GAIN_DB: f64 = 18.0;
pub(crate) const RTA_DISPLAY_BINS: usize = 64;
pub(crate) const RTA_FFT_SIZE: usize = 2048;
const RTA_BANDS: u16 = 64;
const RESPONSE_SAMPLE_COUNT: usize = 160;
const GRID_LEFT: f32 = 34.0;
const GRID_RIGHT: f32 = 10.0;
const GRID_TOP: f32 = 10.0;
const GRID_BOTTOM: f32 = 20.0;
const BAND_NODE_SIZE: Pixels = px(16.);
const BAND_NODE_HALF: f32 = 8.0;
const HIT_RADIUS_PX: f32 = 16.0;
const CURVE_STROKE_PX: f32 = 2.0;
const RTA_STROKE_PX: f32 = 1.25;
const LOG_HZ_TICKS: [f64; 10] = [
    20.0, 50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0, 20_000.0,
];
const GAIN_DB_TICKS: [f64; 5] = [-18.0, -9.0, 0.0, 9.0, 18.0];

/// Maps a frequency (`20 Hz – 20 kHz`) onto normalized logarithmic X `[0.0, 1.0]`.
pub(crate) fn freq_to_norm(freq_hz: f64) -> f32 {
    if !freq_hz.is_finite() || freq_hz <= MIN_FREQ_HZ {
        return 0.0;
    }
    if freq_hz >= MAX_FREQ_HZ {
        return 1.0;
    }
    let ratio = (freq_hz / MIN_FREQ_HZ).ln() / (MAX_FREQ_HZ / MIN_FREQ_HZ).ln();
    (ratio as f32).clamp(0.0, 1.0)
}

/// Maps normalized logarithmic X `[0.0, 1.0]` back to `20 Hz – 20 kHz`.
pub(crate) fn norm_to_freq(norm: f32) -> f64 {
    let clamped = if norm.is_finite() {
        f64::from(norm.clamp(0.0, 1.0))
    } else {
        0.0
    };
    MIN_FREQ_HZ * (MAX_FREQ_HZ / MIN_FREQ_HZ).powf(clamped)
}

/// Maps gain (`-18 .. +18 dB`) to normalized vertical offset `[0.0, 1.0]` (0 = bottom, 1 = top).
pub(crate) fn gain_to_norm(gain_db: f64) -> f32 {
    if !gain_db.is_finite() {
        return 0.5;
    }
    let clamped = gain_db.clamp(MIN_GAIN_DB, MAX_GAIN_DB);
    ((clamped - MIN_GAIN_DB) / (MAX_GAIN_DB - MIN_GAIN_DB)) as f32
}

/// Maps normalized vertical offset `[0.0, 1.0]` (0 = bottom, 1 = top) back to `-18 .. +18 dB`.
pub(crate) fn norm_to_gain(norm: f32) -> f64 {
    let clamped = if norm.is_finite() {
        f64::from(norm.clamp(0.0, 1.0))
    } else {
        0.5
    };
    MIN_GAIN_DB + clamped * (MAX_GAIN_DB - MIN_GAIN_DB)
}

/// Plot region inside the canvas after reserving left/bottom axis gutters.
pub(crate) fn plot_rect(width: f32, height: f32) -> PlotRect {
    PlotRect {
        x: GRID_LEFT,
        y: GRID_TOP,
        w: (width - GRID_LEFT - GRID_RIGHT).max(1.0),
        h: (height - GRID_TOP - GRID_BOTTOM).max(1.0),
    }
}

/// Projects a [`PeqBandConfig`] onto its canvas-local [`PlotPoint`].
pub(crate) fn band_to_plot_point(band: &PeqBandConfig, plot: PlotRect) -> PlotPoint {
    let x = plot.x + freq_to_norm(band.freq_hz) * plot.w;
    let y_db = match band.kind {
        PeqFilterKind::Peaking | PeqFilterKind::LowShelf | PeqFilterKind::HighShelf => band.gain_db,
        _ => 0.0,
    };
    let y = plot.bottom() - gain_to_norm(y_db) * plot.h;
    PlotPoint { x, y }
}

/// Inverse-projects a canvas-local [`PlotPoint`] to `(freq_hz, gain_db)` clamped to plot bounds.
pub(crate) fn plot_point_to_freq_gain(point: PlotPoint, plot: PlotRect) -> (f64, f64) {
    let norm_x = ((point.x - plot.x) / plot.w.max(1.0)).clamp(0.0, 1.0);
    let norm_y = ((plot.bottom() - point.y) / plot.h.max(1.0)).clamp(0.0, 1.0);
    let freq = norm_to_freq(norm_x);
    let gain = (norm_to_gain(norm_y) * 10.0).round() / 10.0;
    (freq, gain)
}

/// Aggregates arbitrary spectrum analyzer band levels into `target_bins` smoothed bins (`0.0..=1.0`).
pub(crate) fn aggregate_rta_bins(levels: &[f32], target_bins: usize) -> Vec<f32> {
    if target_bins == 0 || levels.is_empty() {
        return vec![0.0; target_bins];
    }
    let src_len = levels.len();
    let mut out = Vec::with_capacity(target_bins);
    for bin in 0..target_bins {
        let start = bin * src_len / target_bins;
        let end = ((bin + 1) * src_len / target_bins)
            .max(start + 1)
            .min(src_len);
        let peak = levels[start..end]
            .iter()
            .copied()
            .filter(|v| v.is_finite())
            .fold(0.0_f32, f32::max);
        out.push(peak.clamp(0.0, 1.0));
    }
    out
}

pub(crate) struct RtaPeqPaintData {
    pub pre_rta: Vec<f32>,
    pub post_rta: Vec<f32>,
    pub response_lr: Vec<(f64, f64)>,
    pub bands: Vec<PeqBandConfig>,
    pub selected_band: Option<usize>,
    pub bypassed: bool,
    pub peq_enabled: bool,
    pub theme: MonoTheme,
    pub palette: MeterPalette,
}

pub(crate) fn compute_response_samples(
    bands: &[PeqBandConfig],
    sample_rate: f64,
) -> Vec<(f64, f64)> {
    let mut freqs = Vec::with_capacity(RESPONSE_SAMPLE_COUNT);
    for i in 0..RESPONSE_SAMPLE_COUNT {
        let norm = i as f32 / (RESPONSE_SAMPLE_COUNT - 1) as f32;
        freqs.push(norm_to_freq(norm));
    }
    evaluate_peq_response_db(bands, sample_rate.max(44_100.0), &freqs)
}

pub(crate) fn hit_test_band(
    point: PlotPoint,
    plot: PlotRect,
    bands: &[PeqBandConfig],
) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (idx, band) in bands.iter().enumerate() {
        let node = band_to_plot_point(band, plot);
        let dist = (point.x - node.x).hypot(point.y - node.y);
        if dist <= HIT_RADIUS_PX && best.is_none_or(|(_, prev)| dist < prev) {
            best = Some((idx, dist));
        }
    }
    best.map(|(idx, _)| idx)
}

pub(crate) fn render_rta_peq_canvas(
    view: Entity<DspStudioView>,
    host: &PluginHost,
    paint_data: RtaPeqPaintData,
    plot_size: Rc<Cell<(f32, f32)>>,
    node_focuses: &[FocusHandle],
    rem_size: Pixels,
    cx: &App,
) -> AnyElement {
    let theme = paint_data.theme;
    let canvas_bg = paint_data.palette.bg;
    let a11y_label = host.t("dsp.canvas.label", cx);
    let bands = paint_data.bands.clone();
    let selected_band = paint_data.selected_band;
    let bypassed = paint_data.bypassed;

    let size_for_paint = Rc::clone(&plot_size);
    let down_view = view.clone();
    let move_view = view.clone();
    let up_view = view.clone();
    let scroll_view = view.clone();

    let plot_canvas = PlotCanvas::new("dsp-rta-peq-canvas", move |painter| {
        size_for_paint.set(painter.size());
        paint_canvas(painter, &paint_data, rem_size);
    })
    .bg(canvas_bg)
    .a11y_label(SharedString::from(a11y_label))
    .on_mouse_down(move |ev, window, cx| {
        let _ = window;
        let plot = plot_rect(ev.size.0, ev.size.1);
        down_view.update(cx, |this, cx| {
            this.on_canvas_mouse_down(ev.point, plot, cx);
        });
    })
    .on_mouse_move(move |ev, _, cx| {
        let plot = plot_rect(ev.size.0, ev.size.1);
        move_view.update(cx, |this, cx| {
            this.on_canvas_mouse_move(ev.point, plot, cx);
        });
    })
    .on_mouse_up(move |_, _, cx| {
        up_view.update(cx, |this, cx| {
            this.on_canvas_mouse_up(cx);
        });
    })
    .on_scroll(move |ev, _, cx| {
        scroll_view.update(cx, |this, cx| {
            this.on_canvas_scroll(ev.delta_y, ev.shift, cx);
        });
    });

    let (w, h) = plot_size.get();
    let mut node_elements = Vec::new();
    if w > 0.0 && h > 0.0 {
        let plot = plot_rect(w, h);
        for (idx, band) in bands.iter().enumerate() {
            let Some(focus) = node_focuses.get(idx) else {
                continue;
            };
            let pos = band_to_plot_point(band, plot);
            let freq_text = format_freq_short(band.freq_hz);
            let gain_text = format!("{:+.1} dB", band.gain_db);
            let q_text = format!("{:.2}", band.q);
            let index_str = (idx + 1).to_string();
            let node_label = host.t_args(
                "dsp.canvas.bandNodeLabel",
                &[
                    ("index", index_str.as_str()),
                    ("freq", freq_text.as_str()),
                    ("gain", gain_text.as_str()),
                    ("q", q_text.as_str()),
                ],
                cx,
            );
            let is_selected = selected_band == Some(idx);
            let node_view_down = view.clone();
            let node_view_key = view.clone();
            let node_focus = focus.clone();
            let node_drag_focus = focus.clone();
            let node =
                InteractiveSurface::new(SharedString::from(format!("dsp-band-node-{idx}")), theme)
                    .accessibility_label(node_label)
                    .on_press(move |window, cx| {
                        node_focus.focus(window, cx);
                        node_view_down.update(cx, |this, cx| {
                            this.select_band(idx, cx);
                        });
                    })
                    .track_focus(focus)
                    .selected(is_selected)
                    .absolute()
                    .left(px(pos.x - BAND_NODE_HALF))
                    .top(px(pos.y - BAND_NODE_HALF))
                    .size(BAND_NODE_SIZE)
                    .rounded_full()
                    .on_mouse_down(MouseButton::Left, {
                        let node_view = view.clone();
                        move |ev, window, cx| {
                            node_drag_focus.focus(window, cx);
                            cx.stop_propagation();
                            let _ = ev;
                            node_view.update(cx, |this, cx| {
                                this.begin_band_drag(idx, plot, cx);
                            });
                        }
                    })
                    .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                        node_view_key.update(cx, |this, cx| {
                            this.on_band_node_key(idx, ev, cx);
                        });
                    });
            node_elements.push(node.into_any_element());
        }
    }

    let pre_legend = host.t("dsp.canvas.preRta", cx);
    let post_legend = host.t("dsp.canvas.postRta", cx);
    let bypass_hint = host.t("dsp.canvas.bypassedHint", cx);

    div()
        .relative()
        .size_full()
        .min_h(px(0.))
        .min_w(px(0.))
        .overflow_hidden()
        .child(plot_canvas)
        .children(node_elements)
        .child(
            div()
                .absolute()
                .top(metrics::SPACE_6)
                .inset_e(metrics::SPACE_12, cx)
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_8)
                .text_size(metrics::FONT_SIZE_2XS)
                .text_color(theme.fg_3)
                .child(pre_legend)
                .child("·")
                .child(post_legend),
        )
        .when(bypassed, |this| {
            this.child(
                div()
                    .absolute()
                    .bottom(metrics::SPACE_24)
                    .inset_s(metrics::SPACE_32, cx)
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_2)
                    .child(bypass_hint),
            )
        })
        .into_any_element()
}

fn paint_canvas(painter: &mut PlotPainter<'_>, data: &RtaPeqPaintData, rem_size: Pixels) {
    let (width, height) = painter.size();
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let plot = plot_rect(width, height);
    let font = metrics::FONT_SIZE_2XS.to_pixels(rem_size);
    paint_grid(painter, plot, data, font);
    paint_rta_overlay(painter, plot, &data.pre_rta, data.palette.series[2], 0.14);
    paint_rta_overlay(painter, plot, &data.post_rta, data.palette.series[0], 0.20);
    if data.peq_enabled && !data.bypassed {
        paint_peq_curves(painter, plot, data);
    } else {
        let zero_y = plot.bottom() - gain_to_norm(0.0) * plot.h;
        painter.stroke_line(
            PlotPoint {
                x: plot.x,
                y: zero_y,
            },
            PlotPoint {
                x: plot.right(),
                y: zero_y,
            },
            1.5,
            data.theme.fg_3,
        );
    }
    paint_band_markers(painter, plot, data);
}

fn paint_grid(painter: &mut PlotPainter<'_>, plot: PlotRect, data: &RtaPeqPaintData, font: Pixels) {
    for &db in &GAIN_DB_TICKS {
        let y = plot.bottom() - gain_to_norm(db) * plot.h;
        let color = if db.abs() < 0.01 {
            data.palette.axis
        } else {
            data.palette.grid
        };
        painter.stroke_line(
            PlotPoint { x: plot.x, y },
            PlotPoint { x: plot.right(), y },
            1.0,
            color,
        );
        painter.draw_text(
            PlotPoint {
                x: plot.x - 4.0,
                y: y - 5.0,
            },
            &format!("{db:+.0}"),
            font,
            data.palette.label,
            PlotTextAlign::Right,
        );
    }
    for &hz in &LOG_HZ_TICKS {
        let norm = freq_to_norm(hz);
        let x = plot.x + norm * plot.w;
        painter.stroke_line(
            PlotPoint { x, y: plot.y },
            PlotPoint {
                x,
                y: plot.bottom(),
            },
            1.0,
            data.palette.grid,
        );
        let align = if norm <= 0.02 {
            PlotTextAlign::Left
        } else if norm >= 0.98 {
            PlotTextAlign::Right
        } else {
            PlotTextAlign::Center
        };
        let label = if hz >= 1_000.0 {
            format!("{:.0}k", hz / 1_000.0)
        } else {
            format!("{hz:.0}")
        };
        painter.draw_text(
            PlotPoint {
                x,
                y: plot.bottom() + 4.0,
            },
            &label,
            font,
            data.palette.label,
            align,
        );
    }
}

fn paint_rta_overlay(
    painter: &mut PlotPainter<'_>,
    plot: PlotRect,
    bins: &[f32],
    color: gpui_kit::Hsla,
    fill_alpha: f32,
) {
    if bins.len() < 2 {
        return;
    }
    let step = plot.w / (bins.len() - 1) as f32;
    let mut points = Vec::with_capacity(bins.len());
    for (i, &level) in bins.iter().enumerate() {
        points.push(PlotPoint {
            x: plot.x + i as f32 * step,
            y: plot.bottom() - level.clamp(0.0, 1.0) * plot.h,
        });
    }
    let mut poly = Vec::with_capacity(points.len() + 2);
    poly.push(PlotPoint {
        x: plot.x,
        y: plot.bottom(),
    });
    poly.extend_from_slice(&points);
    poly.push(PlotPoint {
        x: plot.right(),
        y: plot.bottom(),
    });
    painter.fill_polygon(&poly, color.alpha(fill_alpha));
    painter.stroke_polyline(&points, RTA_STROKE_PX, color.alpha(0.65));
}

fn paint_peq_curves(painter: &mut PlotPainter<'_>, plot: PlotRect, data: &RtaPeqPaintData) {
    if data.response_lr.len() < 2 {
        return;
    }
    let has_split = data
        .bands
        .iter()
        .any(|b| b.enabled && b.channel != PeqChannelTarget::StereoLinked);
    let count = data.response_lr.len();
    let mut left_pts = Vec::with_capacity(count);
    let mut right_pts = Vec::with_capacity(count);
    for (i, &(l_db, r_db)) in data.response_lr.iter().enumerate() {
        let x = plot.x + (i as f32 / (count - 1) as f32) * plot.w;
        left_pts.push(PlotPoint {
            x,
            y: plot.bottom() - gain_to_norm(l_db) * plot.h,
        });
        if has_split {
            right_pts.push(PlotPoint {
                x,
                y: plot.bottom() - gain_to_norm(r_db) * plot.h,
            });
        }
    }
    painter.stroke_polyline(&left_pts, CURVE_STROKE_PX, data.theme.accent);
    if has_split {
        painter.stroke_polyline(&right_pts, CURVE_STROKE_PX, data.theme.cue);
    }
}

fn paint_band_markers(painter: &mut PlotPainter<'_>, plot: PlotRect, data: &RtaPeqPaintData) {
    for (idx, band) in data.bands.iter().enumerate() {
        let center = band_to_plot_point(band, plot);
        let selected = data.selected_band == Some(idx);
        let color = if !band.enabled {
            data.theme.fg_3
        } else if selected {
            data.theme.accent
        } else {
            data.theme.fg
        };
        let radius = if selected { 6.0 } else { 4.5 };
        painter.stroke_circle(center, radius, if selected { 2.2 } else { 1.5 }, color);
    }
}

pub(crate) fn format_freq_short(freq_hz: f64) -> String {
    if freq_hz >= 1_000.0 {
        format!("{:.2} kHz", freq_hz / 1_000.0)
    } else {
        format!("{freq_hz:.0} Hz")
    }
}

pub(crate) fn rta_config() -> SpectrumConfig {
    SpectrumConfig {
        bands: usize::from(RTA_BANDS),
        fft_size: RTA_FFT_SIZE,
        window: WindowKind::BlackmanHarris,
        scale: FreqScale::Log,
        floor_db: -90.0,
        slope: SpectrumSlope::Pink3,
        smoothing: FalloffSpeed::Medium,
        peak_mode: SpectrumPeakMode::Off,
    }
}

pub(crate) fn update_rta_analyzer(
    analyzer: &mut SpectrumAnalyzer,
    snap: &AudioTapSnapshot,
    lanes: &mut Vec<Vec<f32>>,
    dt: f32,
    cfg: &SpectrumConfig,
) {
    let active = snap.is_signal_active();
    let sr = snap.sample_rate.max(48_000);
    if active && !snap.samples.is_empty() && snap.channels > 0 {
        extract_channel_frames(&snap.samples, snap.channels, ChannelMode::MonoMix, lanes);
        analyzer.update(lanes, sr, true, dt, *cfg);
    } else {
        analyzer.update(&[], sr, false, dt, *cfg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_frequency_and_gain_projections_roundtrip_accurately() {
        let plot = plot_rect(640.0, 320.0);
        assert!((freq_to_norm(20.0) - 0.0).abs() < 1e-6);
        assert!((freq_to_norm(20_000.0) - 1.0).abs() < 1e-6);
        assert!((freq_to_norm(1_000.0) - 0.5663).abs() < 1e-3);

        for freq in [20.0, 63.0, 250.0, 1_000.0, 4_500.0, 16_000.0, 20_000.0] {
            let norm = freq_to_norm(freq);
            let recovered = norm_to_freq(norm);
            assert!(
                (recovered - freq).abs() / freq < 1e-4,
                "freq {freq} roundtrip -> {recovered}"
            );
        }

        let band = PeqBandConfig {
            enabled: true,
            kind: PeqFilterKind::Peaking,
            freq_hz: 1_250.0,
            gain_db: 6.5,
            q: 1.4,
            channel: PeqChannelTarget::StereoLinked,
        };
        let point = band_to_plot_point(&band, plot);
        let (f, g) = plot_point_to_freq_gain(point, plot);
        assert!((f - 1_250.0).abs() < 2.0, "freq {f}");
        assert!((g - 6.5).abs() <= 0.1, "gain {g}");
    }

    #[test]
    fn rta_bin_aggregation_preserves_peaks_and_handles_edge_sizes() {
        let raw = vec![0.1, 0.85, 0.2, 0.3, 0.0, 0.5, 0.9, 0.4];
        let agg = aggregate_rta_bins(&raw, 4);
        assert_eq!(agg.len(), 4);
        assert!((agg[0] - 0.85).abs() < 1e-6);
        assert!((agg[1] - 0.3).abs() < 1e-6);
        assert!((agg[2] - 0.5).abs() < 1e-6);
        assert!((agg[3] - 0.9).abs() < 1e-6);

        let empty = aggregate_rta_bins(&[], 16);
        assert_eq!(empty.len(), 16);
        assert!(empty.iter().all(|&v| v == 0.0));
    }
}
