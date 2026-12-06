//! Canvas painting for the oscilloscope: overlay, split lanes and the X-Y vectorscope.
//!
//! The time axis always runs left to right, even in right-to-left locales, because the
//! oscilloscope follows the international engineering convention (oldest sample on the left).

use std::rc::Rc;

use gpui_kit::{Hsla, SharedString};
use rv_audio::analysis::OscilloscopeFrame;
use rv_ui_kit::components::{PlotPainter, PlotPoint, PlotRect, PlotTextAlign};
use rv_ui_kit::theme::{MeterPalette, metrics};

use crate::state::ScopeViewMode;

/// Label inset from the plot edge.
const LABEL_INSET: f32 = 4.0;
/// Baseline offset for a label drawn at the top of an area.
const LABEL_BASELINE: f32 = 2.0;
/// Approximate single-line height of a 2XS label.
const LABEL_LINE_HEIGHT: f32 = 12.0;
/// Hairline grid stroke.
const HAIRLINE: f32 = 1.0;
/// Faded trail stroke.
const TRAIL_STROKE: f32 = 1.0;
/// Vertical room needed before `+1 / 0 / -1` labels appear.
const AMPLITUDE_LABEL_MIN_H: f32 = 56.0;
/// Horizontal room needed before time labels appear.
const TIME_LABEL_MIN_W: f32 = 150.0;
/// Time grid divisions across the plot.
const TIME_DIVISIONS: u32 = 4;
/// Per-lane height needed before a split channel label appears.
const SPLIT_LABEL_MIN_H: f32 = 36.0;
/// Per-lane width needed before a split channel label appears.
const SPLIT_LABEL_MIN_W: f32 = 56.0;
/// Padding between the X-Y circle and its box.
const XY_PAD: f32 = 8.0;
/// Height reserved at the bottom of the X-Y plot for the correlation bar.
const XY_CORRELATION_STRIP: f32 = 26.0;
/// Below this height the X-Y correlation bar is omitted.
const XY_MIN_H: f32 = 64.0;
/// Radius needed before the M/S/L/R labels appear.
const XY_LABEL_MIN_RADIUS: f32 = 40.0;
/// Bar width needed before the `-1 / 0 / +1` labels appear.
const XY_BAR_LABEL_MIN_W: f32 = 120.0;
/// Bar offset below the dedicated label lane.
const XY_BAR_TOP: f32 = 14.0;
/// Correlation track height.
const XY_BAR_HEIGHT: f32 = 8.0;
/// Diagonal axis length as a fraction of the radius (`1 / sqrt(2)`).
const DIAGONAL: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// Dash and gap of the L/R diagonal guide lines.
const DASH: f32 = 4.0;

/// Everything the paint pass needs, captured by value so the closure is `'static`.
pub(crate) struct ScopeData {
    pub(crate) trails: Rc<[OscilloscopeFrame]>,
    pub(crate) labels: Vec<&'static str>,
    pub(crate) view_mode: ScopeViewMode,
    pub(crate) gain: f32,
    pub(crate) line_width: f32,
    pub(crate) show_grid: bool,
    pub(crate) active: bool,
    pub(crate) correlation: f32,
    pub(crate) time_window_ms: u32,
    pub(crate) idle: SharedString,
}

/// Paint one frame of the configured scope mode.
pub(crate) fn paint(painter: &mut PlotPainter<'_>, data: &ScopeData, palette: &MeterPalette) {
    let (width, height) = painter.size();
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    match data.view_mode {
        ScopeViewMode::Overlay => overlay(painter, data, palette),
        ScopeViewMode::Split => split(painter, data, palette),
        ScopeViewMode::XyVector => xy(painter, data, palette),
    }
    if !data.active {
        painter.draw_text(
            PlotPoint {
                x: width * 0.5,
                y: height * 0.5,
            },
            data.idle.as_ref(),
            metrics::FONT_SIZE_XS,
            palette.label,
            PlotTextAlign::Center,
        );
    }
}

fn point(x: f32, y: f32) -> PlotPoint {
    PlotPoint { x, y }
}

fn series(palette: &MeterPalette, lane: usize) -> Hsla {
    palette.series[lane % palette.series.len()]
}

fn trail_alpha(index: usize, count: usize) -> f32 {
    if count <= 1 {
        return 0.0;
    }
    0.10 + 0.30 * (index as f32 + 1.0) / count as f32
}

/// Paint all channels on one shared time axis.
fn overlay(painter: &mut PlotPainter<'_>, data: &ScopeData, palette: &MeterPalette) {
    let (width, height) = painter.size();
    if data.show_grid {
        overlay_grid_lines(painter, palette, width, height);
    }
    let count = data.trails.len();
    for (index, frame) in data.trails.iter().enumerate() {
        let latest = index + 1 == count;
        let alpha = if latest {
            1.0
        } else {
            trail_alpha(index, count)
        };
        let stroke = if latest {
            data.line_width
        } else {
            TRAIL_STROKE
        };
        for (lane, block) in frame.channels.iter().enumerate() {
            draw_lane(
                painter,
                block,
                0.0,
                width,
                0.0,
                height,
                data.gain,
                stroke,
                series(palette, lane).opacity(alpha),
            );
        }
    }
    if data.show_grid {
        overlay_labels(painter, data, palette, width, height);
    }
}

fn overlay_grid_lines(
    painter: &mut PlotPainter<'_>,
    palette: &MeterPalette,
    width: f32,
    height: f32,
) {
    let middle = height * 0.5;
    painter.stroke_line(
        point(0.0, middle),
        point(width, middle),
        HAIRLINE,
        palette.axis,
    );
    for fraction in [0.25_f32, 0.75] {
        let y = height * fraction;
        painter.stroke_line(point(0.0, y), point(width, y), HAIRLINE, palette.grid);
    }
    for step in 0..=TIME_DIVISIONS {
        let x = width * step as f32 / TIME_DIVISIONS as f32;
        painter.stroke_line(point(x, 0.0), point(x, height), HAIRLINE, palette.grid);
    }
}

fn overlay_labels(
    painter: &mut PlotPainter<'_>,
    data: &ScopeData,
    palette: &MeterPalette,
    width: f32,
    height: f32,
) {
    let middle = height * 0.5;
    if height >= AMPLITUDE_LABEL_MIN_H {
        painter.draw_text(
            point(LABEL_INSET, LABEL_BASELINE),
            "+1",
            metrics::FONT_SIZE_2XS,
            palette.label,
            PlotTextAlign::Left,
        );
        painter.draw_text(
            point(LABEL_INSET, middle - LABEL_LINE_HEIGHT * 0.5),
            "0",
            metrics::FONT_SIZE_2XS,
            palette.label,
            PlotTextAlign::Left,
        );
        painter.draw_text(
            point(LABEL_INSET, height - LABEL_LINE_HEIGHT),
            "-1",
            metrics::FONT_SIZE_2XS,
            palette.label,
            PlotTextAlign::Left,
        );
    }
    if width >= TIME_LABEL_MIN_W {
        let window_ms = data.time_window_ms as f32;
        for step in 0..=TIME_DIVISIONS {
            let fraction = step as f32 / TIME_DIVISIONS as f32;
            let label = format!("{:.0}ms", window_ms * fraction);
            let x = width * fraction;
            let (x, align) = if step == 0 {
                (x + LABEL_INSET, PlotTextAlign::Left)
            } else if step == TIME_DIVISIONS {
                (x - LABEL_INSET, PlotTextAlign::Right)
            } else {
                (x, PlotTextAlign::Center)
            };
            painter.draw_text(
                point(x, height - LABEL_LINE_HEIGHT),
                &label,
                metrics::FONT_SIZE_2XS,
                palette.label,
                align,
            );
        }
    }
}

/// Paint one lane per channel, each in its own horizontal band.
fn split(painter: &mut PlotPainter<'_>, data: &ScopeData, palette: &MeterPalette) {
    let (width, height) = painter.size();
    let lane_count = data
        .trails
        .last()
        .map_or(data.labels.len(), |frame| frame.channels.len())
        .max(1);
    let lane_height = height / lane_count as f32;
    if lane_height <= 0.0 {
        return;
    }
    let count = data.trails.len();
    for lane in 0..lane_count {
        let top = lane as f32 * lane_height;
        let bottom = top + lane_height;
        let middle = top + lane_height * 0.5;
        painter.stroke_line(
            point(0.0, middle),
            point(width, middle),
            HAIRLINE,
            palette.grid,
        );
        for (index, frame) in data.trails.iter().enumerate() {
            let Some(block) = frame.channels.get(lane) else {
                continue;
            };
            let latest = index + 1 == count;
            let alpha = if latest {
                1.0
            } else {
                trail_alpha(index, count)
            };
            let stroke = if latest {
                data.line_width
            } else {
                TRAIL_STROKE
            };
            draw_lane(
                painter,
                block,
                0.0,
                width,
                top,
                bottom,
                data.gain,
                stroke,
                series(palette, lane).opacity(alpha),
            );
        }
    }
    if data.show_grid && lane_height >= SPLIT_LABEL_MIN_H && width >= SPLIT_LABEL_MIN_W {
        for (lane, label) in data.labels.iter().enumerate().take(lane_count) {
            if label.is_empty() {
                continue;
            }
            painter.draw_text(
                point(LABEL_INSET, lane as f32 * lane_height + LABEL_BASELINE),
                label,
                metrics::FONT_SIZE_2XS,
                palette.label,
                PlotTextAlign::Left,
            );
        }
    }
}

/// Paint the 45°-rotated Mid/Side Lissajous plot plus the stereo correlation bar.
fn xy(painter: &mut PlotPainter<'_>, data: &ScopeData, palette: &MeterPalette) {
    let (width, height) = painter.size();
    let strip = if height >= XY_MIN_H {
        XY_CORRELATION_STRIP
    } else {
        0.0
    };
    let plot_height = (height - strip).max(1.0);
    let radius = (width.min(plot_height) * 0.5 - XY_PAD).max(1.0);
    let center = point(width * 0.5, plot_height * 0.5);
    if data.show_grid {
        xy_grid(painter, palette, center, radius);
    }
    let count = data.trails.len();
    for (index, frame) in data.trails.iter().enumerate() {
        let (Some(left), Some(right)) = (frame.channels.first(), frame.channels.get(1)) else {
            continue;
        };
        let latest = index + 1 == count;
        let alpha = if latest {
            1.0
        } else {
            trail_alpha(index, count)
        };
        let stroke = if latest {
            data.line_width
        } else {
            TRAIL_STROKE
        };
        let points: Vec<PlotPoint> = left
            .iter()
            .zip(right)
            .map(|(left, right)| xy_point(center, radius, *left, *right, data.gain))
            .collect();
        painter.stroke_polyline(&points, stroke, series(palette, 0).opacity(alpha));
    }
    if strip > 0.0 {
        correlation_bar(painter, data, palette, width, height);
    }
}

fn xy_point(center: PlotPoint, radius: f32, left: f32, right: f32, gain: f32) -> PlotPoint {
    let left = if left.is_finite() { left } else { 0.0 };
    let right = if right.is_finite() { right } else { 0.0 };
    // Rotated 45°: Mid runs vertically, Side horizontally, L is upper-left, R upper-right.
    let mut dx = (right - left) * 0.5 * gain * radius;
    let mut dy = -(left + right) * 0.5 * gain * radius;
    let magnitude = dx.hypot(dy);
    if magnitude > radius && magnitude > 0.0 {
        let scale = radius / magnitude;
        dx *= scale;
        dy *= scale;
    }
    point(center.x + dx, center.y + dy)
}

fn xy_grid(painter: &mut PlotPainter<'_>, palette: &MeterPalette, center: PlotPoint, radius: f32) {
    painter.stroke_circle(center, radius, HAIRLINE, palette.grid);
    painter.stroke_circle(center, radius * 0.5, HAIRLINE, palette.grid);
    painter.stroke_line(
        point(center.x - radius, center.y),
        point(center.x + radius, center.y),
        HAIRLINE,
        palette.axis,
    );
    painter.stroke_line(
        point(center.x, center.y - radius),
        point(center.x, center.y + radius),
        HAIRLINE,
        palette.axis,
    );
    let diagonal = radius * DIAGONAL;
    painter.stroke_dashed_line(
        center,
        point(center.x - diagonal, center.y - diagonal),
        HAIRLINE,
        DASH,
        DASH,
        palette.grid,
    );
    painter.stroke_dashed_line(
        center,
        point(center.x + diagonal, center.y - diagonal),
        HAIRLINE,
        DASH,
        DASH,
        palette.grid,
    );
    if radius >= XY_LABEL_MIN_RADIUS {
        let label = metrics::FONT_SIZE_2XS;
        painter.draw_text(
            point(center.x + LABEL_INSET, center.y - radius + LABEL_BASELINE),
            "M",
            label,
            palette.label,
            PlotTextAlign::Left,
        );
        painter.draw_text(
            point(center.x + radius - LABEL_INSET, center.y + LABEL_BASELINE),
            "S",
            label,
            palette.label,
            PlotTextAlign::Right,
        );
        painter.draw_text(
            point(center.x - diagonal + LABEL_INSET, center.y - diagonal),
            "L",
            label,
            palette.label,
            PlotTextAlign::Left,
        );
        painter.draw_text(
            point(center.x + diagonal - LABEL_INSET, center.y - diagonal),
            "R",
            label,
            palette.label,
            PlotTextAlign::Right,
        );
    }
}

fn correlation_geometry(width: f32, height: f32) -> (f32, PlotRect) {
    let top = height - XY_CORRELATION_STRIP;
    (
        top,
        PlotRect {
            x: XY_PAD,
            y: top + XY_BAR_TOP,
            w: width - XY_PAD * 2.0,
            h: XY_BAR_HEIGHT,
        },
    )
}

fn correlation_bar(
    painter: &mut PlotPainter<'_>,
    data: &ScopeData,
    palette: &MeterPalette,
    width: f32,
    height: f32,
) {
    let (top, track) = correlation_geometry(width, height);
    if track.w <= 0.0 {
        return;
    }
    painter.fill_rect(track, palette.track);
    let correlation = if data.correlation.is_finite() {
        data.correlation.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let middle = track.x + track.w * 0.5;
    let marker = track.x + (correlation + 1.0) * 0.5 * track.w;
    let color = correlation_color(correlation, palette);
    let (left, right) = if marker >= middle {
        (middle, marker)
    } else {
        (marker, middle)
    };
    painter.fill_rect(
        PlotRect {
            x: left,
            y: track.y,
            w: (right - left).max(0.0),
            h: track.h,
        },
        color.opacity(0.8),
    );
    painter.stroke_line(
        point(middle, track.y),
        point(middle, track.y + track.h),
        HAIRLINE,
        palette.axis,
    );
    if width >= XY_BAR_LABEL_MIN_W {
        let font = metrics::FONT_SIZE_2XS;
        painter.draw_text(
            point(track.x, top),
            "-1",
            font,
            palette.label,
            PlotTextAlign::Left,
        );
        painter.draw_text(
            point(middle, top),
            "0",
            font,
            palette.label,
            PlotTextAlign::Center,
        );
        painter.draw_text(
            point(track.right(), top),
            "+1",
            font,
            palette.label,
            PlotTextAlign::Right,
        );
    }
}

fn correlation_color(correlation: f32, palette: &MeterPalette) -> Hsla {
    if correlation < 0.0 {
        palette.level_clip
    } else if correlation < 0.3 {
        palette.level_warn
    } else {
        palette.level_low
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "one lane's geometry reads clearer inline than in a throwaway struct"
)]
fn draw_lane(
    painter: &mut PlotPainter<'_>,
    lane: &[f32],
    left: f32,
    width: f32,
    top: f32,
    bottom: f32,
    gain: f32,
    stroke: f32,
    color: Hsla,
) {
    if lane.len() < 2 || width <= 0.0 || bottom <= top {
        return;
    }
    let middle = (top + bottom) * 0.5;
    let half = (bottom - top) * 0.5;
    let last = (lane.len() - 1) as f32;
    let mut points = Vec::with_capacity(lane.len());
    for (index, sample) in lane.iter().enumerate() {
        let sample = if sample.is_finite() { *sample } else { 0.0 };
        let x = left + index as f32 / last * width;
        let y = (middle - sample * gain * half).clamp(top, bottom);
        points.push(point(x, y));
    }
    painter.stroke_polyline(&points, stroke, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn correlation_labels_and_track_fit_separate_lanes() {
        for height in [XY_MIN_H, 128.0, 256.0] {
            let (label_top, track) = correlation_geometry(240.0, height);
            let label_bottom = label_top + LABEL_LINE_HEIGHT;
            assert!(label_bottom <= track.y);
            assert!(track.y + track.h <= height);
        }
    }
}
