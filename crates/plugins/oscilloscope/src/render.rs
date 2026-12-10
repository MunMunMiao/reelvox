//! Canvas painting for the oscilloscope: overlay, split lanes and the X-Y vectorscope.
//!
//! The time axis always runs left to right, even in right-to-left locales, because the
//! oscilloscope follows the international engineering convention (oldest sample on the left).

use std::rc::Rc;

use gpui_kit::{Hsla, Pixels};
use rv_audio::analysis::OscilloscopeFrame;
use rv_ui_kit::components::{PlotPainter, PlotPoint, PlotRect, PlotTextAlign};
use rv_ui_kit::theme::{MeterPalette, metrics};

use crate::state::ScopeViewMode;

/// Left gutter reserved for `+1 / 0 / -1` amplitude labels.
const GRID_LEFT: f32 = 24.0;
/// Right inset so the final time label never kisses the pane border.
const GRID_RIGHT: f32 = 10.0;
/// Top inset above the `+1` line.
const GRID_TOP: f32 = 8.0;
/// Bottom gutter reserved for time-axis labels.
const GRID_BOTTOM: f32 = 18.0;
/// Fallback canvas inset when an axis gutter is omitted on tiny panes.
const GRID_PAD: f32 = 6.0;
/// Gap between an axis line and its exterior tick label.
const AXIS_LABEL_GAP: f32 = 4.0;
/// Label inset inside the X-Y circle.
const LABEL_INSET: f32 = 4.0;
/// Baseline offset for a label drawn inside the X-Y circle.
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
/// Vertical room needed before reserving a bottom time-label gutter.
const TIME_LABEL_MIN_H: f32 = 64.0;
/// Minimum horizontal spacing per time division before dropping from 4 to 2 divisions.
const TIME_LABEL_SPACING: f32 = 44.0;
/// Default time grid divisions across a roomy overlay plot.
const TIME_DIVISIONS: u32 = 4;
/// Outer inset around split-lane traces.
const SPLIT_PAD: f32 = 6.0;
/// Left gutter for channel labels in split mode.
const SPLIT_LEFT_GUTTER: f32 = 20.0;
/// Per-lane height needed before a split channel label appears.
const SPLIT_LABEL_MIN_H: f32 = 20.0;
/// Total canvas width needed before a split channel gutter appears.
const SPLIT_LABEL_MIN_W: f32 = 80.0;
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
    pub(crate) correlation: f32,
    pub(crate) time_window_ms: u32,
    /// Active `1rem`, so canvas labels track the root font size.
    pub(crate) rem_size: Pixels,
}

fn label_font(rem_size: Pixels) -> Pixels {
    metrics::FONT_SIZE_2XS.to_pixels(rem_size)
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

struct OverlayLayout {
    plot: PlotRect,
    show_amplitude: bool,
    show_time: bool,
    time_divisions: u32,
}

fn overlay_layout(width: f32, height: f32, show_grid: bool) -> OverlayLayout {
    if !show_grid {
        return OverlayLayout {
            plot: PlotRect {
                x: 0.0,
                y: 0.0,
                w: width.max(1.0),
                h: height.max(1.0),
            },
            show_amplitude: false,
            show_time: false,
            time_divisions: TIME_DIVISIONS,
        };
    }
    let show_amplitude = height >= AMPLITUDE_LABEL_MIN_H && width >= GRID_LEFT + GRID_RIGHT + 20.0;
    let show_time = width >= TIME_LABEL_MIN_W && height >= TIME_LABEL_MIN_H;
    let left = if show_amplitude { GRID_LEFT } else { GRID_PAD };
    let right = GRID_RIGHT;
    let top = GRID_TOP;
    let bottom = if show_time { GRID_BOTTOM } else { GRID_PAD };
    let plot = PlotRect {
        x: left,
        y: top,
        w: (width - left - right).max(1.0),
        h: (height - top - bottom).max(1.0),
    };
    let time_divisions = if plot.w >= TIME_LABEL_SPACING * TIME_DIVISIONS as f32 {
        TIME_DIVISIONS
    } else {
        2
    };
    OverlayLayout {
        plot,
        show_amplitude,
        show_time,
        time_divisions,
    }
}

/// Paint all channels on one shared time axis.
fn overlay(painter: &mut PlotPainter<'_>, data: &ScopeData, palette: &MeterPalette) {
    let (width, height) = painter.size();
    let layout = overlay_layout(width, height, data.show_grid);
    let plot = layout.plot;
    if data.show_grid {
        overlay_grid_lines(painter, palette, plot, layout.time_divisions);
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
                plot.x,
                plot.w,
                plot.y,
                plot.bottom(),
                data.gain,
                stroke,
                series(palette, lane).opacity(alpha),
            );
        }
    }
    if data.show_grid {
        overlay_labels(painter, data, palette, &layout);
    }
}

fn overlay_grid_lines(
    painter: &mut PlotPainter<'_>,
    palette: &MeterPalette,
    plot: PlotRect,
    time_divisions: u32,
) {
    let middle = plot.y + plot.h * 0.5;
    for fraction in [0.0_f32, 0.25, 0.75] {
        let y = plot.y + plot.h * fraction;
        painter.stroke_line(
            point(plot.x, y),
            point(plot.right(), y),
            HAIRLINE,
            palette.grid,
        );
    }
    painter.stroke_line(
        point(plot.x, middle),
        point(plot.right(), middle),
        HAIRLINE,
        palette.axis,
    );
    painter.stroke_line(
        point(plot.x, plot.bottom()),
        point(plot.right(), plot.bottom()),
        HAIRLINE,
        palette.axis,
    );
    for step in 0..=time_divisions {
        let x = plot.x + plot.w * step as f32 / time_divisions as f32;
        painter.stroke_line(
            point(x, plot.y),
            point(x, plot.bottom()),
            HAIRLINE,
            palette.grid,
        );
    }
}

fn overlay_labels(
    painter: &mut PlotPainter<'_>,
    data: &ScopeData,
    palette: &MeterPalette,
    layout: &OverlayLayout,
) {
    let plot = layout.plot;
    let label_half = LABEL_LINE_HEIGHT * 0.5;
    if layout.show_amplitude {
        let x = plot.x - AXIS_LABEL_GAP;
        for (text, y) in [
            ("+1", plot.y - label_half),
            ("0", plot.y + plot.h * 0.5 - label_half),
            ("-1", plot.bottom() - label_half),
        ] {
            painter.draw_text(
                point(x, y),
                text,
                label_font(data.rem_size),
                palette.label,
                PlotTextAlign::Right,
            );
        }
    }
    if layout.show_time {
        let window_ms = data.time_window_ms as f32;
        let divisions = layout.time_divisions;
        let y = plot.bottom() + AXIS_LABEL_GAP;
        for step in 0..=divisions {
            let fraction = step as f32 / divisions as f32;
            let label = format!("{:.0}ms", window_ms * fraction);
            let x = plot.x + plot.w * fraction;
            let align = if step == 0 {
                PlotTextAlign::Left
            } else if step == divisions {
                PlotTextAlign::Right
            } else {
                PlotTextAlign::Center
            };
            painter.draw_text(
                point(x, y),
                &label,
                label_font(data.rem_size),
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
    let inner_height = (height - SPLIT_PAD * 2.0).max(1.0);
    let lane_height = inner_height / lane_count as f32;
    if lane_height <= 0.0 {
        return;
    }
    let show_labels =
        data.show_grid && lane_height >= SPLIT_LABEL_MIN_H && width >= SPLIT_LABEL_MIN_W;
    let left = if show_labels {
        SPLIT_LEFT_GUTTER
    } else {
        SPLIT_PAD
    };
    let plot_w = (width - left - SPLIT_PAD).max(1.0);
    let count = data.trails.len();
    for lane in 0..lane_count {
        let top = SPLIT_PAD + lane as f32 * lane_height;
        let bottom = top + lane_height;
        let middle = top + lane_height * 0.5;
        if lane > 0 && data.show_grid {
            painter.stroke_line(
                point(left, top),
                point(left + plot_w, top),
                HAIRLINE,
                palette.grid,
            );
        }
        painter.stroke_line(
            point(left, middle),
            point(left + plot_w, middle),
            HAIRLINE,
            palette.axis,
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
                left,
                plot_w,
                top,
                bottom,
                data.gain,
                stroke,
                series(palette, lane).opacity(alpha),
            );
        }
    }
    if show_labels {
        for (lane, label) in data.labels.iter().enumerate().take(lane_count) {
            if label.is_empty() {
                continue;
            }
            let middle = SPLIT_PAD + (lane as f32 + 0.5) * lane_height;
            painter.draw_text(
                point(left - AXIS_LABEL_GAP, middle - LABEL_LINE_HEIGHT * 0.5),
                label,
                label_font(data.rem_size),
                palette.label,
                PlotTextAlign::Right,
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
        xy_grid(painter, palette, center, radius, data.rem_size);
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

fn xy_grid(
    painter: &mut PlotPainter<'_>,
    palette: &MeterPalette,
    center: PlotPoint,
    radius: f32,
    rem_size: Pixels,
) {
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
        let label = label_font(rem_size);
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
        let font = label_font(data.rem_size);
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
    let points = lane_points(lane, left, width, top, bottom, gain);
    if !points.is_empty() {
        painter.stroke_polyline(&points, stroke, color);
    }
}

fn lane_points(
    lane: &[f32],
    left: f32,
    width: f32,
    top: f32,
    bottom: f32,
    gain: f32,
) -> Vec<PlotPoint> {
    if lane.len() < 2
        || !width.is_finite()
        || width <= 0.0
        || !top.is_finite()
        || !bottom.is_finite()
        || bottom <= top
    {
        return Vec::new();
    }
    let middle = (top + bottom) * 0.5;
    let half = (bottom - top) * 0.5;
    let max_verts = ((width * 1.5).ceil() as usize).max(64).min(lane.len());
    let last_sample = (lane.len() - 1) as f32;
    let mut points = Vec::with_capacity(max_verts);
    let push_point = |points: &mut Vec<PlotPoint>, frac: f32, sample: f32| {
        let sample = if sample.is_finite() { sample } else { 0.0 };
        let x = left + frac * width;
        let y = (middle - sample * gain * half).clamp(top, bottom);
        points.push(point(x, y));
    };
    if max_verts < lane.len() {
        let last_vert = (max_verts - 1) as f32;
        for step in 0..max_verts {
            let frac = step as f32 / last_vert;
            let index = (frac * last_sample).round() as usize;
            push_point(&mut points, frac, lane[index.min(lane.len() - 1)]);
        }
    } else {
        for (index, &sample) in lane.iter().enumerate() {
            push_point(&mut points, index as f32 / last_sample, sample);
        }
    }
    points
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

    #[test]
    fn overlay_axis_labels_stay_in_dedicated_gutters_without_overlap() {
        for (width, height) in [(180.0_f32, 96.0), (260.0, 110.0), (480.0, 240.0)] {
            let layout = overlay_layout(width, height, true);
            assert!(layout.show_amplitude);
            assert!(layout.show_time);
            let plot = layout.plot;
            // Right edge of "-1" sits left of plot.x; left edge of "0ms" starts at plot.x.
            let amp_right = plot.x - AXIS_LABEL_GAP;
            let time_left = plot.x;
            assert!(amp_right < time_left, "width={width} height={height}");
            // Top "+1" label stays inside the canvas, and bottom time labels stay above canvas bottom.
            assert!(plot.y - LABEL_LINE_HEIGHT * 0.5 >= 0.0);
            assert!(plot.bottom() + AXIS_LABEL_GAP + LABEL_LINE_HEIGHT <= height + 0.5);
            // Adjacent time labels maintain readable spacing.
            let step_px = plot.w / layout.time_divisions as f32;
            assert!(
                step_px >= TIME_LABEL_SPACING,
                "width={width} step={step_px}"
            );
        }
    }

    #[test]
    fn lane_points_handles_short_and_long_lanes_without_panicking() {
        let left = 24.0;
        let top = 8.0;
        let bottom = 108.0;
        let cases = [
            (2, 10.0, 2),
            (2, 480.0, 2),
            (27, 10.0, 27),
            (27, 120.0, 27),
            (27, 480.0, 27),
            (63, 10.0, 63),
            (63, 480.0, 63),
            (64, 10.0, 64),
            (64, 480.0, 64),
            (512, 10.0, 64),
            (512, 200.0, 300),
            (512, 480.0, 512),
        ];
        for (len, width, expected_verts) in cases {
            let lane: Vec<f32> = (0..len)
                .map(|i| (i as f32 / (len - 1) as f32) * 2.0 - 1.0)
                .collect();
            let points = lane_points(&lane, left, width, top, bottom, 1.0);
            assert_eq!(points.len(), expected_verts, "len={len} width={width}");
            for pt in &points {
                assert!(
                    pt.x >= left && pt.x <= left + width + 1e-4,
                    "x out of bounds: {:?}",
                    pt
                );
                assert!(pt.y >= top && pt.y <= bottom, "y out of bounds: {:?}", pt);
            }
        }
        assert!(lane_points(&[0.0], left, 100.0, top, bottom, 1.0).is_empty());
        assert!(lane_points(&[0.0, 0.5], left, 0.0, top, bottom, 1.0).is_empty());
        assert!(lane_points(&[0.0, 0.5], left, 100.0, top, top, 1.0).is_empty());
    }
}
