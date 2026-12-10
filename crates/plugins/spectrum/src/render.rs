//! Pure drawing helpers for the spectrum canvas.
//!
//! Frequency always runs low-left to high-right, including under RTL layouts: an audio
//! engineering convention the host does not mirror. Bars, curves and LED bricks all scale
//! their geometry from the live plot size, so a 128-band pane stays legible when narrow.

use gpui_kit::Pixels;
use rv_audio::analysis::{FreqScale, SpectrumAnalyzer, SpectrumPeakMode};
use rv_ui_kit::components::{PlotPainter, PlotPoint, PlotRect, PlotTextAlign};
use rv_ui_kit::theme::{MeterPalette, metrics};

use crate::state::SpectrumDisplayMode;

/// Left gutter reserved for dB labels when the grid is on.
const GRID_LEFT: f32 = 34.0;
/// Right inset that keeps the highest band label inside the canvas.
const GRID_RIGHT: f32 = 8.0;
/// Top inset above the 0 dB line.
const GRID_TOP: f32 = 8.0;
/// Bottom gutter reserved for Hz labels.
const GRID_BOTTOM: f32 = 18.0;
/// Curve stroke width.
const CURVE_STROKE: f32 = 1.5;
/// Height of one segmented LED brick.
const LED_HEIGHT: f32 = 3.0;
/// Gap between segmented LED bricks.
const LED_GAP: f32 = 2.0;
/// Cap on LED rows so a very tall pane does not emit tens of thousands of quads per frame.
const LED_MAX_ROWS: usize = 48;
/// Peak cap bar height.
const PEAK_CAP_HEIGHT: f32 = 2.0;
/// Hover crosshair dash length.
const CROSSHAIR_DASH: f32 = 3.0;
/// Label spacing target for Hz ticks.
const HZ_LABEL_SPACING: f32 = 56.0;
/// Label spacing target for dB ticks.
const DB_LABEL_SPACING: f32 = 24.0;
/// Round log-frequency checkpoints.
const LOG_HZ_TICKS: [f32; 10] = [
    20.0, 50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0, 20_000.0,
];

/// Everything paint needs, captured once per frame so the canvas closure stays pure.
pub(crate) struct PaintData {
    pub series: Vec<(Vec<f32>, Vec<f32>)>,
    pub display_mode: SpectrumDisplayMode,
    pub bands: usize,
    pub freq_scale: FreqScale,
    pub range_db: i32,
    pub show_grid: bool,
    pub peak_mode: SpectrumPeakMode,
    pub palette: MeterPalette,
    pub hover: Option<PlotPoint>,
    #[cfg(any(test, feature = "test-support"))]
    pub active: bool,
    pub sample_rate: u32,
}

/// Plot area inside the canvas after reserving the axis gutters.
pub(crate) fn plot_rect(width: f32, height: f32, show_grid: bool) -> PlotRect {
    let (left, right, top, bottom) = if show_grid {
        (GRID_LEFT, GRID_RIGHT, GRID_TOP, GRID_BOTTOM)
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };
    PlotRect {
        x: left,
        y: top,
        w: (width - left - right).max(1.0),
        h: (height - top - bottom).max(1.0),
    }
}

/// Bar width and gap for `bands` across `plot_w`.
///
/// The gap collapses to zero below 4 px per band so 128 bands keep a visible sliver in a
/// narrow bottom dock instead of disappearing into rounding.
pub(crate) fn compute_band_geometry(plot_w: f32, bands: usize) -> (f32, f32) {
    let slot = (plot_w / bands.max(1) as f32).max(0.0);
    if slot < 4.0 {
        return (slot.max(0.5), 0.0);
    }
    let gap = (slot * 0.18).clamp(1.0, 3.0);
    ((slot - gap).max(1.0), gap)
}

fn label_font(rem_size: Pixels) -> Pixels {
    metrics::FONT_SIZE_2XS.to_pixels(rem_size)
}

pub(crate) fn paint(painter: &mut PlotPainter<'_>, data: &PaintData, rem_size: Pixels) {
    let (width, height) = painter.size();
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let plot = plot_rect(width, height, data.show_grid);
    if data.show_grid {
        draw_grid(painter, plot, data, rem_size);
    }
    match data.display_mode {
        SpectrumDisplayMode::Bars => draw_bars(painter, plot, data),
        SpectrumDisplayMode::Curve => draw_curves(painter, plot, data),
        SpectrumDisplayMode::SegmentedLed => draw_segmented(painter, plot, data),
    }
    draw_peak_caps(painter, plot, data);
    draw_crosshair(painter, plot, data);
}

fn draw_bars(painter: &mut PlotPainter<'_>, plot: PlotRect, data: &PaintData) {
    let bands = data.bands.max(1);
    let (bar_w, gap) = compute_band_geometry(plot.w, bands);
    let single = data.series.len() <= 1;
    for (lane, (levels, _)) in data.series.iter().enumerate() {
        for (band, level) in levels.iter().take(bands).enumerate() {
            let level = level.clamp(0.0, 1.0);
            let bar_h = level * plot.h;
            if bar_h < 0.5 {
                continue;
            }
            let rect = PlotRect {
                x: plot.x + band as f32 * (bar_w + gap),
                y: plot.y + plot.h - bar_h,
                w: bar_w,
                h: bar_h,
            };
            if single {
                let top = if level >= 0.88 {
                    data.palette.level_warn
                } else {
                    data.palette.level_mid
                };
                painter.fill_vertical_gradient(rect, data.palette.level_low, top);
            } else {
                let color = data.palette.series[lane % 6];
                painter.fill_vertical_gradient(rect, color.alpha(0.28), color.alpha(0.85));
            }
        }
    }
}

fn draw_curves(painter: &mut PlotPainter<'_>, plot: PlotRect, data: &PaintData) {
    let bands = data.bands.max(1);
    let step = plot.w / bands as f32;
    let single = data.series.len() <= 1;
    for (lane, (levels, _)) in data.series.iter().enumerate() {
        let color = if single {
            data.palette.series[0]
        } else {
            data.palette.series[lane % 6].alpha(0.8)
        };
        let mut points = Vec::with_capacity(bands);
        for (band, level) in levels.iter().take(bands).enumerate() {
            points.push(PlotPoint {
                x: plot.x + (band as f32 + 0.5) * step,
                y: plot.y + plot.h - level.clamp(0.0, 1.0) * plot.h,
            });
        }
        if points.len() < 2 {
            continue;
        }
        let mut area = Vec::with_capacity(points.len() + 2);
        area.push(PlotPoint {
            x: plot.x,
            y: plot.bottom(),
        });
        area.extend(points.iter().copied());
        area.push(PlotPoint {
            x: plot.right(),
            y: plot.bottom(),
        });
        painter.fill_polygon(&area, color.alpha(if single { 0.18 } else { 0.10 }));
        painter.stroke_polyline(&points, CURVE_STROKE, color);
    }
}

fn draw_segmented(painter: &mut PlotPainter<'_>, plot: PlotRect, data: &PaintData) {
    let bands = data.bands.max(1);
    let (bar_w, gap) = compute_band_geometry(plot.w, bands);
    let rows =
        (((plot.h + LED_GAP) / (LED_HEIGHT + LED_GAP)).floor() as usize).clamp(2, LED_MAX_ROWS);
    let stride = plot.h / rows as f32;
    let brick_height = (stride - LED_GAP).max(1.0);
    let single = data.series.len() <= 1;
    for (lane, (levels, _)) in data.series.iter().enumerate() {
        let base = if single {
            data.palette.level_low
        } else {
            data.palette.series[lane % 6]
        };
        for (band, level) in levels.iter().take(bands).enumerate() {
            let lit = (level.clamp(0.0, 1.0) * rows as f32).round() as usize;
            for row in 0..lit.min(rows) {
                let fraction = (row + 1) as f32 / rows as f32;
                let color = if fraction >= 0.88 {
                    data.palette.level_warn
                } else if fraction >= 0.55 {
                    data.palette.level_mid
                } else {
                    base
                };
                let color = if single { color } else { color.opacity(0.8) };
                painter.fill_rect(
                    PlotRect {
                        x: plot.x + band as f32 * (bar_w + gap),
                        y: plot.bottom() - row as f32 * stride - brick_height,
                        w: bar_w,
                        h: brick_height,
                    },
                    color,
                );
            }
        }
    }
}

fn draw_peak_caps(painter: &mut PlotPainter<'_>, plot: PlotRect, data: &PaintData) {
    if data.peak_mode == SpectrumPeakMode::Off {
        return;
    }
    let bands = data.bands.max(1);
    let step = plot.w / bands as f32;
    let cap_w = (step * 0.8).max(1.0);
    let single = data.series.len() <= 1;
    for (lane, (_, caps)) in data.series.iter().enumerate() {
        let color = if single {
            data.palette.peak_cap
        } else {
            data.palette.series[lane % 6].alpha(0.9)
        };
        for (band, cap) in caps.iter().take(bands).enumerate() {
            let cap = cap.clamp(0.0, 1.0);
            if cap < 0.01 {
                continue;
            }
            let x = plot.x + band as f32 * step + (step - cap_w) * 0.5;
            let y = (plot.y + plot.h - cap * plot.h - PEAK_CAP_HEIGHT).max(plot.y);
            painter.fill_rect(
                PlotRect {
                    x,
                    y,
                    w: cap_w,
                    h: PEAK_CAP_HEIGHT,
                },
                color,
            );
        }
    }
}

fn draw_crosshair(painter: &mut PlotPainter<'_>, plot: PlotRect, data: &PaintData) {
    let Some(point) = data.hover else {
        return;
    };
    if point.x < plot.x || point.x > plot.right() || point.y < plot.y || point.y > plot.bottom() {
        return;
    }
    let color = data.palette.label.opacity(0.7);
    painter.stroke_dashed_line(
        PlotPoint {
            x: point.x,
            y: plot.y,
        },
        PlotPoint {
            x: point.x,
            y: plot.bottom(),
        },
        1.0,
        CROSSHAIR_DASH,
        CROSSHAIR_DASH,
        color,
    );
    painter.stroke_dashed_line(
        PlotPoint {
            x: plot.x,
            y: point.y,
        },
        PlotPoint {
            x: plot.right(),
            y: point.y,
        },
        1.0,
        CROSSHAIR_DASH,
        CROSSHAIR_DASH,
        color,
    );
}

fn draw_grid(painter: &mut PlotPainter<'_>, plot: PlotRect, data: &PaintData, rem_size: Pixels) {
    for db in db_ticks(data.range_db, plot.h) {
        let norm = (db + data.range_db) as f32 / data.range_db as f32;
        let y = plot.bottom() - norm * plot.h;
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
            &db.to_string(),
            label_font(rem_size),
            data.palette.label,
            PlotTextAlign::Right,
        );
    }

    let hz = hz_ticks(data);
    let max_labels = ((plot.w / HZ_LABEL_SPACING).floor() as usize).clamp(2, hz.len().max(2));
    for index in sampled_indices(hz.len(), max_labels) {
        let frequency = hz[index];
        let norm = SpectrumAnalyzer::freq_to_norm(frequency, data.sample_rate, data.freq_scale);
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
        painter.draw_text(
            PlotPoint {
                x,
                y: plot.bottom() + 4.0,
            },
            &format_hz(frequency),
            label_font(rem_size),
            data.palette.label,
            align,
        );
    }

    painter.stroke_line(
        PlotPoint {
            x: plot.x,
            y: plot.bottom(),
        },
        PlotPoint {
            x: plot.right(),
            y: plot.bottom(),
        },
        1.0,
        data.palette.axis,
    );
}

fn db_ticks(range_db: i32, plot_h: f32) -> Vec<i32> {
    let step = match range_db {
        60 | 72 => 12,
        90 => 18,
        _ => 24,
    };
    let mut ticks: Vec<i32> = (0..=range_db).step_by(step as usize).map(|v| -v).collect();
    if ticks.last().copied() != Some(-range_db) {
        ticks.push(-range_db);
    }
    let max_labels = ((plot_h / DB_LABEL_SPACING).floor() as usize).clamp(2, 7);
    if ticks.len() <= max_labels {
        return ticks;
    }
    sampled_indices(ticks.len(), max_labels)
        .into_iter()
        .map(|index| ticks[index])
        .collect()
}

fn hz_ticks(data: &PaintData) -> Vec<f32> {
    let nyquist = data.sample_rate as f32 / 2.0;
    match data.freq_scale {
        FreqScale::Log => LOG_HZ_TICKS
            .iter()
            .copied()
            .filter(|hz| *hz <= 20_000.0f32.min(nyquist))
            .collect(),
        FreqScale::Linear => {
            let mut ticks = vec![0.0, nyquist * 0.25, nyquist * 0.5, nyquist * 0.75, nyquist];
            ticks.dedup_by(|a, b| (*a - *b).abs() < 1.0);
            ticks
        }
    }
}

/// Evenly spaced indices over `0..len`, always including both ends.
fn sampled_indices(len: usize, max: usize) -> Vec<usize> {
    if len == 0 {
        return Vec::new();
    }
    let count = max.clamp(1, len);
    if count == 1 {
        return vec![len / 2];
    }
    (0..count).map(|i| i * (len - 1) / (count - 1)).collect()
}

fn format_hz(hz: f32) -> String {
    if hz >= 1_000.0 {
        format!("{:.0}k", hz / 1_000.0)
    } else {
        format!("{hz:.0}")
    }
}

#[cfg(any(test, feature = "test-support"))]
pub(super) fn is_idle(data: &PaintData) -> bool {
    !data.active
        && data.series.iter().all(|(levels, caps)| {
            levels.iter().all(|value| *value <= 0.002)
                && (data.peak_mode != SpectrumPeakMode::Infinite
                    || caps.iter().all(|value| *value <= 0.002))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn band_geometry_collapses_the_gap_when_bands_are_dense() {
        let (bar, gap) = compute_band_geometry(200.0, 128);
        assert_eq!(gap, 0.0);
        assert!(bar > 0.0);
        assert!((bar * 128.0 - 200.0).abs() < 0.01);

        let (bar, gap) = compute_band_geometry(640.0, 64);
        assert!(gap >= 1.0);
        assert!(bar >= 1.0);
        assert!((bar + gap - 10.0).abs() < 0.01);
    }

    #[test]
    fn sampled_indices_include_both_ends_without_duplicates() {
        assert_eq!(sampled_indices(10, 4), vec![0, 3, 6, 9]);
        assert_eq!(sampled_indices(3, 5), vec![0, 1, 2]);
        assert_eq!(sampled_indices(0, 4), Vec::<usize>::new());
    }

    #[test]
    fn db_ticks_span_the_full_range() {
        assert_eq!(db_ticks(90, 400.0), vec![0, -18, -36, -54, -72, -90]);
        let dense = db_ticks(120, 60.0);
        assert_eq!(dense.first().copied(), Some(0));
        assert_eq!(dense.last().copied(), Some(-120));
    }
}
