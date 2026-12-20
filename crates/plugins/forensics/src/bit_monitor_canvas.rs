//! Bit-Monitor (24-bit MSB to LSB, expanding to 32-bit for 32-bit PCM) and Average Spectral Envelope canvases using `PlotCanvas`.

use gpui_kit::{AnyElement, App, IntoElement as _, Pixels, SharedString};
use rv_components::{PlotCanvas, PlotPainter, PlotPoint, PlotRect, PlotTextAlign};
use rv_core::{ForensicsVerdict, MeterPaletteChoice, TrackForensicsReport};
use rv_plugin_api::PluginHost;
use rv_ui_kit::theme::{MeterPalette, MonoTheme, metrics};

const DEFAULT_BIT_COUNT: usize = 24;
const MAX_BIT_COUNT: usize = 32;
const BIT_GRID_LEFT: f32 = 28.0;
const BIT_GRID_RIGHT: f32 = 10.0;
const BIT_GRID_TOP: f32 = 10.0;
const BIT_GRID_BOTTOM: f32 = 20.0;

const SPEC_GRID_LEFT: f32 = 36.0;
const SPEC_GRID_RIGHT: f32 = 10.0;
const SPEC_GRID_TOP: f32 = 10.0;
const SPEC_GRID_BOTTOM: f32 = 20.0;
const SPEC_MIN_DB: f32 = -120.0;
const SPEC_MAX_DB: f32 = 0.0;
const SPEC_MIN_HZ: f64 = 20.0;

#[derive(Clone)]
struct BitMonitorPaintData {
    activity_permille: [u16; MAX_BIT_COUNT],
    display_bits: usize,
    container_bits: usize,
    effective_bits: usize,
    theme: MonoTheme,
    palette: MeterPalette,
}

#[derive(Clone)]
struct SpectrumCurvePaintData {
    curve_db: Vec<f32>,
    sample_rate: u32,
    effective_bandwidth_hz: u32,
    suspect_cutoff: bool,
    theme: MonoTheme,
    palette: MeterPalette,
}

/// Visible MSB to LSB bit column count (`24` for 16/24-bit PCM; `32` for 32-bit containers).
pub(crate) fn bit_monitor_display_bits(container_bit_depth: Option<u8>) -> usize {
    if container_bit_depth.is_some_and(|bits| usize::from(bits) > DEFAULT_BIT_COUNT) {
        MAX_BIT_COUNT
    } else {
        DEFAULT_BIT_COUNT
    }
}

/// Computes the 0.0..=1.0 normalized height for a single Bit-Monitor bar (`permille` in `0..=1000`).
pub(crate) fn bit_bar_ratio(permille: u16) -> f32 {
    (f32::from(permille.min(1_000)) / 1_000.0).clamp(0.0, 1.0)
}

/// Upper frequency bound (`20 Hz .. min(nyquist, 48 kHz)`) matching `rv_dsp::forensics`.
pub(crate) fn spectrum_max_hz(sample_rate: u32) -> f64 {
    (f64::from(sample_rate) * 0.5).clamp(40.0, 48_000.0)
}

/// Maps a frequency (`20 Hz .. max_hz`) onto normalized logarithmic X `[0.0, 1.0]`.
pub(crate) fn spectrum_freq_to_norm(freq_hz: f64, max_hz: f64) -> f32 {
    let top = max_hz.max(SPEC_MIN_HZ + 1.0);
    if !freq_hz.is_finite() || freq_hz <= SPEC_MIN_HZ {
        return 0.0;
    }
    if freq_hz >= top {
        return 1.0;
    }
    let ratio = (freq_hz / SPEC_MIN_HZ).ln() / (top / SPEC_MIN_HZ).ln();
    (ratio as f32).clamp(0.0, 1.0)
}

/// Horizontal canvas coordinate for a log-spaced `spectrum_curve_db` sample index.
pub(crate) fn spectrum_curve_x(plot: PlotRect, idx: usize, len: usize) -> f32 {
    if len <= 1 {
        return plot.x;
    }
    plot.x + (idx as f32 / (len - 1) as f32) * plot.w
}

/// Horizontal canvas coordinate for `hz` at `sample_rate`, aligned with `spectrum_curve_db`.
pub(crate) fn spectrum_hz_x(plot: PlotRect, hz: f64, sample_rate: u32) -> f32 {
    plot.x + spectrum_freq_to_norm(hz, spectrum_max_hz(sample_rate)) * plot.w
}

fn darkroom_forensics_palette(theme: MonoTheme) -> MeterPalette {
    let mut palette = theme.meter_palette(MeterPaletteChoice::DarkScope);
    palette.bg = theme.brand_tile_bg;
    palette.series[0] = theme.accent;
    palette.series[1] = theme.viewer_fg.opacity(0.85);
    palette
}

pub(crate) fn render_bit_monitor_canvas(
    report: &TrackForensicsReport,
    host: &PluginHost,
    theme: MonoTheme,
    rem_size: Pixels,
    cx: &App,
) -> AnyElement {
    let palette = darkroom_forensics_palette(theme);
    let display_bits = bit_monitor_display_bits(report.container_bit_depth);
    let container_bits = usize::from(
        report
            .container_bit_depth
            .unwrap_or(DEFAULT_BIT_COUNT as u8),
    )
    .min(display_bits);
    let effective_bits = usize::from(
        report.effective_bit_depth.unwrap_or(
            report
                .container_bit_depth
                .unwrap_or(DEFAULT_BIT_COUNT as u8),
        ),
    )
    .min(container_bits);

    let data = BitMonitorPaintData {
        activity_permille: report.bit_activity_permille,
        display_bits,
        container_bits,
        effective_bits,
        theme,
        palette,
    };

    PlotCanvas::new("forensics-bit-monitor-canvas", move |painter| {
        paint_bit_monitor(painter, &data, rem_size);
    })
    .bg(palette.bg)
    .a11y_label(SharedString::from(
        host.t("forensics.drawer.bitMonitorLabel", cx),
    ))
    .into_any_element()
}

pub(crate) fn render_spectrum_curve_canvas(
    report: &TrackForensicsReport,
    host: &PluginHost,
    theme: MonoTheme,
    rem_size: Pixels,
    cx: &App,
) -> AnyElement {
    let palette = darkroom_forensics_palette(theme);
    let suspect_cutoff = matches!(
        report.verdict,
        ForensicsVerdict::SuspectLossyTranscode | ForensicsVerdict::SuspectUpsampledHiRes
    );
    let data = SpectrumCurvePaintData {
        curve_db: report.spectrum_curve_db.clone(),
        sample_rate: report.sample_rate.max(44_100),
        effective_bandwidth_hz: report.effective_bandwidth_hz,
        suspect_cutoff,
        theme,
        palette,
    };

    PlotCanvas::new("forensics-spectrum-curve", move |painter| {
        paint_spectrum_curve(painter, &data, rem_size);
    })
    .bg(palette.bg)
    .a11y_label(SharedString::from(
        host.t("forensics.drawer.spectrumCurveLabel", cx),
    ))
    .into_any_element()
}

fn paint_bit_monitor(painter: &mut PlotPainter<'_>, data: &BitMonitorPaintData, rem_size: Pixels) {
    let (width, height) = painter.size();
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let plot = PlotRect {
        x: BIT_GRID_LEFT,
        y: BIT_GRID_TOP,
        w: (width - BIT_GRID_LEFT - BIT_GRID_RIGHT).max(1.0),
        h: (height - BIT_GRID_TOP - BIT_GRID_BOTTOM).max(1.0),
    };
    let font = metrics::FONT_SIZE_2XS.to_pixels(rem_size);

    for pct in [0, 50, 100] {
        let y = plot.bottom() - (pct as f32 / 100.0) * plot.h;
        painter.stroke_line(
            PlotPoint { x: plot.x, y },
            PlotPoint { x: plot.right(), y },
            1.0,
            data.palette.grid,
        );
        painter.draw_text(
            PlotPoint {
                x: plot.x - 4.0,
                y: y - 5.0,
            },
            &format!("{pct}%"),
            font,
            data.palette.label,
            PlotTextAlign::Right,
        );
    }

    let bit_count = data.display_bits.clamp(DEFAULT_BIT_COUNT, MAX_BIT_COUNT);
    let slot_w = plot.w / bit_count as f32;
    let bar_w = (slot_w - 2.0).max(2.0);
    for idx in 0..bit_count {
        let x = plot.x + idx as f32 * slot_w + (slot_w - bar_w) * 0.5;
        let ratio = bit_bar_ratio(data.activity_permille[idx]);
        let in_container = idx < data.container_bits;
        let is_padded_lsb = in_container && idx >= data.effective_bits && ratio < 0.02;

        let track_rect = PlotRect {
            x,
            y: plot.y,
            w: bar_w,
            h: plot.h,
        };
        if in_container {
            painter.fill_rect(track_rect, data.palette.grid.alpha(0.35));
        }

        if ratio > 0.005 {
            let bar_h = (ratio * plot.h).max(2.0);
            let bar_rect = PlotRect {
                x,
                y: plot.bottom() - bar_h,
                w: bar_w,
                h: bar_h,
            };
            let color = if in_container {
                if idx < 16 {
                    data.palette.series[0]
                } else {
                    data.theme.accent
                }
            } else {
                data.theme.fg_3
            };
            painter.fill_rect(bar_rect, color);
        } else if is_padded_lsb {
            let marker = PlotRect {
                x,
                y: plot.bottom() - 4.0,
                w: bar_w,
                h: 4.0,
            };
            painter.fill_rect(marker, data.theme.warn.alpha(0.75));
        }

        let bit_num = idx + 1;
        let show_tick = if bit_count == DEFAULT_BIT_COUNT {
            matches!(bit_num, 1 | 8 | 16 | 20 | 24)
        } else {
            matches!(bit_num, 1 | 8 | 16 | 24 | 32)
        };
        if show_tick {
            let align = if bit_num == 1 {
                PlotTextAlign::Left
            } else if bit_num == bit_count {
                PlotTextAlign::Right
            } else {
                PlotTextAlign::Center
            };
            painter.draw_text(
                PlotPoint {
                    x: x + bar_w * 0.5,
                    y: plot.bottom() + 4.0,
                },
                &bit_num.to_string(),
                font,
                data.palette.label,
                align,
            );
        }
    }
}

fn paint_spectrum_curve(
    painter: &mut PlotPainter<'_>,
    data: &SpectrumCurvePaintData,
    rem_size: Pixels,
) {
    let (width, height) = painter.size();
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let plot = PlotRect {
        x: SPEC_GRID_LEFT,
        y: SPEC_GRID_TOP,
        w: (width - SPEC_GRID_LEFT - SPEC_GRID_RIGHT).max(1.0),
        h: (height - SPEC_GRID_TOP - SPEC_GRID_BOTTOM).max(1.0),
    };
    let font = metrics::FONT_SIZE_2XS.to_pixels(rem_size);
    let max_hz = spectrum_max_hz(data.sample_rate);

    for db in [-120.0_f32, -90.0, -60.0, -30.0, 0.0] {
        let norm_y = ((db - SPEC_MIN_DB) / (SPEC_MAX_DB - SPEC_MIN_DB)).clamp(0.0, 1.0);
        let y = plot.bottom() - norm_y * plot.h;
        painter.stroke_line(
            PlotPoint { x: plot.x, y },
            PlotPoint { x: plot.right(), y },
            1.0,
            if db == 0.0 {
                data.palette.axis
            } else {
                data.palette.grid
            },
        );
        painter.draw_text(
            PlotPoint {
                x: plot.x - 4.0,
                y: y - 5.0,
            },
            &format!("{db:.0}"),
            font,
            data.palette.label,
            PlotTextAlign::Right,
        );
    }

    for &hz in &[20.0_f64, 100.0, 1_000.0, 10_000.0, 20_000.0, 44_100.0] {
        if hz > max_hz * 1.02 {
            continue;
        }
        let norm = spectrum_freq_to_norm(hz, max_hz);
        let x = spectrum_hz_x(plot, hz, data.sample_rate);
        painter.stroke_line(
            PlotPoint { x, y: plot.y },
            PlotPoint {
                x,
                y: plot.bottom(),
            },
            1.0,
            data.palette.grid,
        );
        let label = if hz >= 1_000.0 {
            format!("{:.0}k", hz / 1_000.0)
        } else {
            format!("{hz:.0}")
        };
        let align = if norm <= 0.03 {
            PlotTextAlign::Left
        } else if norm >= 0.96 {
            PlotTextAlign::Right
        } else {
            PlotTextAlign::Center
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

    if data.curve_db.len() >= 2 {
        let len = data.curve_db.len();
        let mut points = Vec::with_capacity(len);
        for (idx, &raw_db) in data.curve_db.iter().enumerate() {
            let db = if raw_db.is_finite() {
                raw_db.clamp(SPEC_MIN_DB, SPEC_MAX_DB)
            } else {
                SPEC_MIN_DB
            };
            let x = spectrum_curve_x(plot, idx, len);
            let norm_y = (db - SPEC_MIN_DB) / (SPEC_MAX_DB - SPEC_MIN_DB);
            let y = plot.bottom() - norm_y * plot.h;
            points.push(PlotPoint { x, y });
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
        painter.fill_polygon(&poly, data.palette.series[0].alpha(0.18));
        painter.stroke_polyline(&points, 1.75, data.palette.series[0]);
    }

    if data.effective_bandwidth_hz > 0 {
        let bw_x = spectrum_hz_x(
            plot,
            f64::from(data.effective_bandwidth_hz),
            data.sample_rate,
        );
        let marker_color = if data.suspect_cutoff {
            data.theme.err
        } else {
            data.theme.cue
        };
        painter.stroke_dashed_line(
            PlotPoint { x: bw_x, y: plot.y },
            PlotPoint {
                x: bw_x,
                y: plot.bottom(),
            },
            1.5,
            4.0,
            3.0,
            marker_color,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_bar_ratio_and_spectrum_freq_projection_clamp_cleanly() {
        assert_eq!(bit_monitor_display_bits(None), 24);
        assert_eq!(bit_monitor_display_bits(Some(16)), 24);
        assert_eq!(bit_monitor_display_bits(Some(24)), 24);
        assert_eq!(bit_monitor_display_bits(Some(32)), 32);

        assert!((bit_bar_ratio(0) - 0.0).abs() < 1e-6);
        assert!((bit_bar_ratio(500) - 0.5).abs() < 1e-6);
        assert!((bit_bar_ratio(1_500) - 1.0).abs() < 1e-6);

        assert!((spectrum_freq_to_norm(20.0, 22_050.0) - 0.0).abs() < 1e-6);
        assert!((spectrum_freq_to_norm(22_050.0, 22_050.0) - 1.0).abs() < 1e-6);
        let mid = spectrum_freq_to_norm(1_000.0, 22_050.0);
        assert!(mid > 0.45 && mid < 0.65, "mid={mid}");
    }

    #[test]
    fn spectrum_hires_192khz_x_axis_and_cutoff_marker_align_with_curve() {
        let plot = PlotRect {
            x: SPEC_GRID_LEFT,
            y: SPEC_GRID_TOP,
            w: 600.0,
            h: 180.0,
        };
        let max_hz = spectrum_max_hz(192_000);
        assert!((max_hz - 48_000.0).abs() < 1e-6);
        assert!((spectrum_max_hz(44_100) - 22_050.0).abs() < 1e-6);

        // Matches `rv_dsp::forensics::summarize_spectrum`: 64 log-spaced points from 20 Hz to f_max.
        let len = 64_usize;
        let ratio = max_hz / SPEC_MIN_HZ;
        for idx in 0..len {
            let bin_hz = SPEC_MIN_HZ * ratio.powf(idx as f64 / (len - 1) as f64);
            let curve_x = spectrum_curve_x(plot, idx, len);
            let freq_x = spectrum_hz_x(plot, bin_hz, 192_000);
            assert!(
                (curve_x - freq_x).abs() < 0.01,
                "192 kHz bin {idx} ({bin_hz:.2} Hz): curve_x={curve_x} != freq_x={freq_x}"
            );
        }

        // Verify the effective_bandwidth_hz cutoff marker aligns with the curve's 20 kHz position.
        let bw_norm = f64::ln(20_000.0 / SPEC_MIN_HZ) / f64::ln(48_000.0 / SPEC_MIN_HZ);
        let expected_20k_x = plot.x + (bw_norm as f32) * plot.w;
        let marker_20k_x = spectrum_hz_x(plot, 20_000.0, 192_000);
        assert!(
            (marker_20k_x - expected_20k_x).abs() < 0.01,
            "marker_20k_x={marker_20k_x} != expected_20k_x={expected_20k_x}"
        );
        assert!(
            (spectrum_hz_x(plot, 48_000.0, 192_000) - spectrum_curve_x(plot, len - 1, len)).abs()
                < 0.01
        );
    }
}
