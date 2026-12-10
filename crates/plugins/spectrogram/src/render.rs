//! Responsive layout solver and pure `PlotPainter` renderer for the spectrogram canvas.
//!
//! Everything here is geometry and paint: no GPUI entity state, no async. Textures are
//! prebuilt `RenderImage`s, so scrolling, zooming, panning and A/B wiping never re-rasterize.

use std::sync::Arc;

use gpui_kit::{Pixels, RenderImage};
use rv_audio::{SpectrogramData, SpectrogramTimeAlign};
use rv_core::SpectrogramPaletteChoice;
use rv_ui_kit::components::{PlotPainter, PlotPoint, PlotRect, PlotTextAlign};
use rv_ui_kit::theme::{SpectrogramOverlayPalette, metrics};

use crate::colormap::rgba_to_render_image;
pub(crate) use crate::slot::TrackSlot;
use crate::state::{CompareLayout, SpectrogramConfig, ViewportState, resolve_compare_pair};

/// Below this canvas width the dB colorbar is hidden and the tick sets thin out.
pub(crate) const NARROW_COLORBAR_HIDE_W: f32 = 240.0;
/// Below this width the header drops its inline specification summary.
pub(crate) const COMPACT_HEADER_W: f32 = 360.0;
/// Side-by-side comparison falls back to stacked rows below this plot width.
pub(crate) const SIDE_BY_SIDE_MIN_W: f32 = 480.0;

const AXIS_LEFT_WIDE: f32 = 40.0;
const AXIS_LEFT_NARROW: f32 = 32.0;
const COLORBAR_W: f32 = 12.0;
const COLORBAR_GAP: f32 = 8.0;
const RIGHT_PAD: f32 = 6.0;
const TOP_PAD: f32 = 8.0;
const HEADED_TOP_PAD: f32 = 4.0;
const X_AXIS_H: f32 = 18.0;
const HEADER_H: f32 = 14.0;
const MIN_HEADER_H: f32 = 11.0;
const ROW_GAP: f32 = 10.0;
const MIN_ROW_GAP: f32 = 2.0;
const MIN_PLOT_H: f32 = 18.0;
const MIN_COMPACT_PLOT_H: f32 = 4.0;
const SIDE_BY_SIDE_GAP: f32 = 36.0;
const TEXT_LINE_H: f32 = 10.0;
const GUIDE_DASH: f32 = 4.0;
const CROSSHAIR_DASH: f32 = 3.0;
const CUTOFF_GUIDES_HZ: [f32; 2] = [16_000.0, 20_000.0];
const NYQUIST_EPS_HZ: f32 = 10.0;
const WIPE_HANDLE_W: f32 = 16.0;
const WIPE_HANDLE_H: f32 = 30.0;
const BADGE_W: f32 = 18.0;
const BADGE_H: f32 = 14.0;
const PLAYHEAD_MARKER: f32 = 6.0;
/// Colorbar texture columns; the strip is stretched to the bar height by the GPU.
pub(crate) const COLORBAR_TEX_W: u32 = 8;
/// Colorbar texture rows.
pub(crate) const COLORBAR_TEX_H: u32 = 128;

/// One ready track as the renderer sees it.
#[derive(Clone)]
pub(crate) struct RenderTrackInfo {
    pub track_id: i64,
    pub title: String,
    pub specs: String,
    pub lane_count: usize,
    pub lane_labels: Vec<&'static str>,
    pub nyquist_hz: f32,
    pub duration_sec: f64,
    pub textures: Vec<Arc<RenderImage>>,
    /// Smooth GPU-clipped horizontal reveal fraction (`0.0..=1.0`).
    pub reveal_frac: f32,
    /// Failure text painted inside the slot when no texture is available.
    pub status: Option<String>,
}

/// One plot rectangle plus the values needed to paint its chrome.
#[derive(Debug, Clone)]
pub(crate) struct PlotSlotLayout {
    pub track_index: usize,
    pub lane_index: usize,
    pub rect: PlotRect,
    pub header_y: f32,
    pub label: String,
    pub specs: String,
    pub show_x_axis: bool,
    pub show_colorbar: bool,
    pub nyquist_hz: f32,
    pub duration_sec: f64,
}

/// Borrowed paint input for one frame.
pub(crate) struct RenderFrameInput<'a> {
    pub tracks: &'a [RenderTrackInfo],
    pub config: &'a SpectrogramConfig,
    pub viewport: &'a ViewportState,
    pub wipe_pos: f32,
    pub overlay: &'a SpectrogramOverlayPalette,
    pub max_hz: f32,
    pub aligned_duration: f64,
    pub playing: Option<(i64, f64)>,
    /// Canonical `(time_norm, hz)` crosshair location in `0.0..=1.0` full-track space.
    pub hover: Option<(f32, f32)>,
    pub colorbar: Option<&'a Arc<RenderImage>>,
    pub diff_texture: Option<&'a Arc<RenderImage>>,
}

/// Owned frame captured by the `PlotCanvas` paint closure.
pub(crate) struct FrameData {
    pub tracks: Vec<RenderTrackInfo>,
    pub config: SpectrogramConfig,
    pub viewport: ViewportState,
    pub wipe_pos: f32,
    pub overlay: SpectrogramOverlayPalette,
    pub max_hz: f32,
    pub aligned_duration: f64,
    pub playing: Option<(i64, f64)>,
    /// Canonical `(time_norm, hz)` crosshair location in `0.0..=1.0` full-track space.
    pub hover: Option<(f32, f32)>,
    pub colorbar: Option<Arc<RenderImage>>,
    pub diff_texture: Option<Arc<RenderImage>>,
}

impl FrameData {
    pub(crate) fn input(&self) -> RenderFrameInput<'_> {
        RenderFrameInput {
            tracks: &self.tracks,
            config: &self.config,
            viewport: &self.viewport,
            wipe_pos: self.wipe_pos,
            overlay: &self.overlay,
            max_hz: self.max_hz,
            aligned_duration: self.aligned_duration,
            playing: self.playing,
            hover: self.hover,
            colorbar: self.colorbar.as_ref(),
            diff_texture: self.diff_texture.as_ref(),
        }
    }
}

/// Builds the vertical palette strip used as the dB colorbar.
pub(crate) fn build_colorbar_texture(
    palette: SpectrogramPaletteChoice,
    light_plot: bool,
    is_diff: bool,
) -> Arc<RenderImage> {
    let mut image = image::RgbaImage::new(COLORBAR_TEX_W, COLORBAR_TEX_H);
    for y in 0..COLORBAR_TEX_H {
        let norm = 1.0 - y as f32 / (COLORBAR_TEX_H - 1) as f32;
        let rgb = if is_diff {
            rv_core::spectrogram_diff_rgb(norm)
        } else {
            rv_core::spectrogram_palette_rgb(palette, norm, light_plot)
        };
        for x in 0..COLORBAR_TEX_W {
            image.put_pixel(x, y, image::Rgba([rgb[0], rgb[1], rgb[2], 255]));
        }
    }
    rgba_to_render_image(image)
}

fn header_meta(
    track: &RenderTrackInfo,
    lane: usize,
    lanes: usize,
    show_headers: bool,
    single_track: bool,
    include_specs: bool,
) -> (String, String) {
    if !show_headers {
        return (String::new(), String::new());
    }
    let label = if single_track {
        track
            .lane_labels
            .get(lane)
            .copied()
            .unwrap_or("")
            .to_owned()
    } else if lanes <= 1 {
        track.title.clone()
    } else {
        match track.lane_labels.get(lane).copied().unwrap_or("") {
            "" => track.title.clone(),
            lane_label => format!("{} · {}", track.title, lane_label),
        }
    };
    let specs = if include_specs && lane == 0 {
        track.specs.clone()
    } else {
        String::new()
    };
    (label, specs)
}

#[derive(Clone, Copy, Debug)]
struct RowMetrics {
    top_pad: f32,
    header_h: f32,
    row_gap: f32,
    plot_h: f32,
    x_axis_h: f32,
    show_x_axis: bool,
}

impl RowMetrics {
    fn slot_height(self, rect_y: f32, plot_h: f32, show_x_axis: bool, canvas_h: f32) -> f32 {
        let bottom_limit = canvas_h - if show_x_axis { self.x_axis_h } else { 0.0 };
        plot_h.min((bottom_limit - rect_y).max(1.0)).max(1.0)
    }
}

fn unheaded_gap(avail: f32, n: f32, gaps: f32) -> f32 {
    if gaps <= 0.0 {
        0.0
    } else if avail >= n * MIN_PLOT_H + gaps * ROW_GAP {
        ROW_GAP
    } else if avail >= n * MIN_COMPACT_PLOT_H + gaps * MIN_ROW_GAP {
        ((avail - n * MIN_COMPACT_PLOT_H) / gaps).clamp(MIN_ROW_GAP, ROW_GAP)
    } else {
        ((avail - n) / gaps).clamp(0.0, MIN_ROW_GAP)
    }
}

fn solve_vertical_rows(canvas_h: f32, rows: usize, want_headers: bool) -> RowMetrics {
    let rows = rows.max(1);
    let n = rows as f32;
    let gaps = (rows - 1) as f32;

    let (top_pad, header_h, row_gap, x_axis_h, show_x_axis) = if canvas_h < TOP_PAD + X_AXIS_H + n {
        let top_pad = TOP_PAD.min((canvas_h - n).max(0.0));
        let (x_axis_h, show_x_axis) = if (canvas_h - top_pad - n).max(0.0) >= X_AXIS_H {
            (X_AXIS_H, true)
        } else {
            (0.0, false)
        };
        let avail = (canvas_h - top_pad - x_axis_h).max(n);
        let row_gap = if gaps > 0.0 {
            ((avail - n) / gaps).clamp(0.0, ROW_GAP)
        } else {
            0.0
        };
        (top_pad, 0.0, row_gap, x_axis_h, show_x_axis)
    } else if want_headers
        && canvas_h - HEADED_TOP_PAD - X_AXIS_H >= n * (HEADER_H + MIN_PLOT_H) + gaps * ROW_GAP
    {
        (HEADED_TOP_PAD, HEADER_H, ROW_GAP, X_AXIS_H, true)
    } else if want_headers
        && canvas_h - HEADED_TOP_PAD - X_AXIS_H >= n * (HEADER_H + MIN_COMPACT_PLOT_H)
    {
        let avail = canvas_h - HEADED_TOP_PAD - X_AXIS_H;
        let row_gap = if gaps > 0.0 {
            ((avail - n * (HEADER_H + MIN_COMPACT_PLOT_H)) / gaps).clamp(0.0, ROW_GAP)
        } else {
            0.0
        };
        (HEADED_TOP_PAD, HEADER_H, row_gap, X_AXIS_H, true)
    } else if want_headers && canvas_h - HEADED_TOP_PAD - X_AXIS_H >= n * (MIN_HEADER_H + 1.0) {
        let avail = canvas_h - HEADED_TOP_PAD - X_AXIS_H;
        let row_gap = if gaps > 0.0 {
            ((avail - n * (MIN_HEADER_H + 2.0)) / gaps).clamp(0.0, MIN_ROW_GAP)
        } else {
            0.0
        };
        let header_h = ((avail - gaps * row_gap - n * 2.0) / n).clamp(MIN_HEADER_H, HEADER_H);
        (HEADED_TOP_PAD, header_h, row_gap, X_AXIS_H, true)
    } else {
        let avail = canvas_h - TOP_PAD - X_AXIS_H;
        (TOP_PAD, 0.0, unheaded_gap(avail, n, gaps), X_AXIS_H, true)
    };

    let avail = (canvas_h - top_pad - x_axis_h).max(n);
    let plot_h = ((avail - n * header_h - gaps * row_gap) / n).max(1.0);
    RowMetrics {
        top_pad,
        header_h,
        row_gap,
        plot_h,
        x_axis_h,
        show_x_axis,
    }
}

fn slot_of(
    track: &RenderTrackInfo,
    track_index: usize,
    lane_index: usize,
    rect: PlotRect,
) -> PlotSlotLayout {
    PlotSlotLayout {
        track_index,
        lane_index,
        rect,
        header_y: 0.0,
        label: String::new(),
        specs: String::new(),
        show_x_axis: false,
        show_colorbar: false,
        nyquist_hz: track.nyquist_hz,
        duration_sec: track.duration_sec,
    }
}

/// Solves the plot rectangles for the current canvas size and comparison mode.
pub(crate) fn compute_layout(
    canvas_w: f32,
    canvas_h: f32,
    tracks: &[RenderTrackInfo],
    config: &SpectrogramConfig,
) -> Vec<PlotSlotLayout> {
    if tracks.is_empty() || canvas_w <= 1.0 || canvas_h <= 1.0 {
        return Vec::new();
    }
    let narrow = canvas_w < NARROW_COLORBAR_HIDE_W;
    let colorbar = !narrow;
    let left = if narrow {
        AXIS_LEFT_NARROW
    } else {
        AXIS_LEFT_WIDE
    };
    let right = RIGHT_PAD
        + if colorbar {
            COLORBAR_W + COLORBAR_GAP
        } else {
            0.0
        };
    let plot_x = left;
    let plot_w = (canvas_w - left - right).max(8.0);
    let compare = tracks.len() >= 2;
    let mut slots = Vec::new();

    if compare
        && matches!(
            config.compare_layout,
            CompareLayout::Wipe | CompareLayout::Diff
        )
    {
        let m = solve_vertical_rows(canvas_h, 1, false);
        let rect = PlotRect {
            x: plot_x,
            y: m.top_pad,
            w: plot_w,
            h: m.slot_height(m.top_pad, m.plot_h, m.show_x_axis, canvas_h),
        };
        let mut slot = slot_of(&tracks[0], 0, 0, rect);
        slot.show_x_axis = m.show_x_axis;
        slot.show_colorbar = colorbar;
        let (a, b) = resolve_compare_pair(config, tracks.len());
        if let (Some(ta), Some(tb)) = (tracks.get(a), tracks.get(b)) {
            slot.nyquist_hz = ta.nyquist_hz.min(tb.nyquist_hz);
        }
        slots.push(slot);
        return slots;
    }

    if compare
        && config.compare_layout == CompareLayout::SideBySide
        && canvas_w >= SIDE_BY_SIDE_MIN_W
    {
        let cols = 2usize;
        let rows = tracks.len().div_ceil(cols);
        let max_lanes = tracks
            .iter()
            .map(|t| t.lane_count.max(1))
            .max()
            .unwrap_or(1);
        let m = solve_vertical_rows(canvas_h, rows * max_lanes, true);
        let show_headers = m.header_h > 0.0;
        let slot_stride = m.header_h + m.plot_h + m.row_gap;
        let cell_h =
            max_lanes as f32 * (m.header_h + m.plot_h) + (max_lanes - 1) as f32 * m.row_gap;
        let col_w = ((plot_w - SIDE_BY_SIDE_GAP) / cols as f32).max(8.0);
        for (index, track) in tracks.iter().enumerate() {
            let (row, col) = (index / cols, index % cols);
            let cell_x = plot_x + col as f32 * (col_w + SIDE_BY_SIDE_GAP);
            let cell_y = m.top_pad + row as f32 * (cell_h + m.row_gap);
            let lanes = track.lane_count.max(1);
            let lane_plot_h =
                ((cell_h - (lanes - 1) as f32 * m.row_gap) / lanes as f32 - m.header_h).max(1.0);
            for lane in 0..lanes {
                let lane_y = if lanes == max_lanes {
                    m.top_pad + (row * max_lanes + lane) as f32 * slot_stride
                } else {
                    cell_y + lane as f32 * (m.header_h + lane_plot_h + m.row_gap)
                };
                let rect_y = lane_y + m.header_h;
                let show_x_axis = m.show_x_axis && lane + 1 == lanes && row + 1 == rows;
                let h = m.slot_height(
                    rect_y,
                    if lanes == max_lanes {
                        m.plot_h
                    } else {
                        lane_plot_h
                    },
                    show_x_axis,
                    canvas_h,
                );
                let mut slot = slot_of(
                    track,
                    index,
                    lane,
                    PlotRect {
                        x: cell_x,
                        y: rect_y,
                        w: col_w,
                        h,
                    },
                );
                slot.header_y = if show_headers { lane_y } else { 0.0 };
                (slot.label, slot.specs) =
                    header_meta(track, lane, lanes, show_headers, false, true);
                slot.show_x_axis = show_x_axis;
                slot.show_colorbar = colorbar && index == 0 && lane == 0;
                slots.push(slot);
            }
        }
        return slots;
    }

    let total_rows: usize = tracks.iter().map(|t| t.lane_count.max(1)).sum();
    let want_headers = compare || total_rows > 1;
    let m = solve_vertical_rows(canvas_h, total_rows, want_headers);
    let show_headers = m.header_h > 0.0;
    let stride = m.header_h + m.plot_h + m.row_gap;
    let mut row_index = 0usize;
    for (index, track) in tracks.iter().enumerate() {
        let lanes = track.lane_count.max(1);
        for lane in 0..lanes {
            let row_y = m.top_pad + row_index as f32 * stride;
            let rect_y = row_y + m.header_h;
            let show_x_axis = m.show_x_axis && row_index + 1 == total_rows;
            let h = m.slot_height(rect_y, m.plot_h, show_x_axis, canvas_h);
            let mut slot = slot_of(
                track,
                index,
                lane,
                PlotRect {
                    x: plot_x,
                    y: rect_y,
                    w: plot_w,
                    h,
                },
            );
            slot.header_y = if show_headers { row_y } else { 0.0 };
            (slot.label, slot.specs) =
                header_meta(track, lane, lanes, show_headers, !compare, compare);
            slot.show_x_axis = show_x_axis;
            slot.show_colorbar = colorbar && row_index == 0;
            slots.push(slot);
            row_index += 1;
        }
    }
    slots
}

fn reveal_right_for_track(slot_rect: PlotRect, viewport: &ViewportState, reveal_frac: f32) -> f32 {
    let reveal_screen = if reveal_frac >= 0.9999 {
        1.0
    } else {
        viewport
            .norm_to_screen(reveal_frac.clamp(0.0, 1.0), 0.5)
            .0
            .clamp(0.0, 1.0)
    };
    slot_rect.x + reveal_screen * slot_rect.w
}

fn clip_rect_right(rect: PlotRect, max_right: f32) -> PlotRect {
    let right = rect.right().min(max_right);
    PlotRect {
        x: rect.x,
        y: rect.y,
        w: (right - rect.x).max(0.0),
        h: rect.h,
    }
}

fn label_font(rem_size: Pixels) -> Pixels {
    metrics::FONT_SIZE_2XS.to_pixels(rem_size)
}

/// Paints one complete spectrogram frame.
pub(crate) fn paint_spectrogram(
    painter: &mut PlotPainter<'_>,
    input: &RenderFrameInput<'_>,
    rem_size: Pixels,
) {
    let (canvas_w, canvas_h) = painter.size();
    if canvas_w <= 0.0 || canvas_h <= 0.0 || input.tracks.is_empty() {
        return;
    }
    painter.fill_rect(
        PlotRect {
            x: 0.0,
            y: 0.0,
            w: canvas_w,
            h: canvas_h,
        },
        input.overlay.bg,
    );
    let slots = compute_layout(canvas_w, canvas_h, input.tracks, input.config);
    let compare = input.tracks.len() >= 2;
    let wipe = compare && matches!(input.config.compare_layout, CompareLayout::Wipe);
    let diff = compare && matches!(input.config.compare_layout, CompareLayout::Diff);
    let (track_a, track_b) = resolve_compare_pair(input.config, input.tracks.len());
    let max_hz = input.max_hz.max(1.0);

    let mut last_y_label_bottom: Vec<(i32, f32)> = Vec::new();
    for slot in &slots {
        let Some(track) = input.tracks.get(slot.track_index) else {
            continue;
        };
        visit_header_labels(slot, |point, text, align| {
            draw_axis_label(painter, input, point, text, align, rem_size);
        });
        painter.fill_rect(slot.rect, input.overlay.bg);
        let image_rect = input.viewport.image_rect_for_plot(slot.rect);
        let mut painted = false;

        if wipe {
            let split_x =
                (slot.rect.x + input.wipe_pos * slot.rect.w).clamp(slot.rect.x, slot.rect.right());
            let left_clip = PlotRect {
                x: slot.rect.x,
                y: slot.rect.y,
                w: (split_x - slot.rect.x).max(0.0),
                h: slot.rect.h,
            };
            let right_clip = PlotRect {
                x: split_x,
                y: slot.rect.y,
                w: (slot.rect.right() - split_x).max(0.0),
                h: slot.rect.h,
            };
            if let Some(track_a_info) = input.tracks.get(track_a)
                && let Some(texture) = track_a_info.textures.first()
            {
                let max_right =
                    reveal_right_for_track(slot.rect, input.viewport, track_a_info.reveal_frac);
                let clip = clip_rect_right(left_clip, max_right);
                if clip.w > 0.0 {
                    painter.draw_image(clip, image_rect, Arc::clone(texture));
                }
                painted = true;
            }
            if let Some(track_b_info) = input.tracks.get(track_b)
                && let Some(texture) = track_b_info.textures.first()
            {
                let max_right =
                    reveal_right_for_track(slot.rect, input.viewport, track_b_info.reveal_frac);
                let clip = clip_rect_right(right_clip, max_right);
                if clip.w > 0.0 {
                    painter.draw_image(clip, image_rect, Arc::clone(texture));
                }
                painted = true;
            }
        } else if diff {
            if let Some(texture) = input.diff_texture {
                let reveal_a = input.tracks.get(track_a).map_or(1.0, |t| t.reveal_frac);
                let reveal_b = input.tracks.get(track_b).map_or(1.0, |t| t.reveal_frac);
                let max_right =
                    reveal_right_for_track(slot.rect, input.viewport, reveal_a.min(reveal_b));
                let clip = clip_rect_right(slot.rect, max_right);
                if clip.w > 0.0 {
                    painter.draw_image(clip, image_rect, Arc::clone(texture));
                }
                painted = true;
            }
        } else if let Some(texture) = track.textures.get(slot.lane_index) {
            let max_right = reveal_right_for_track(slot.rect, input.viewport, track.reveal_frac);
            let clip = clip_rect_right(slot.rect, max_right);
            if clip.w > 0.0 {
                painter.draw_image(clip, image_rect, Arc::clone(texture));
            }
            painted = true;
        }

        draw_grid(painter, input, slot);
        draw_frequency_guides(painter, input, slot, max_hz);
        painter.stroke_rect(slot.rect, 1.0, input.overlay.plot_border);
        let col_key = slot.rect.x.round() as i32;
        let prev_bottom = last_y_label_bottom
            .iter()
            .find(|&&(k, _)| k == col_key)
            .map(|&(_, y)| y);
        if let Some(next_bottom) = draw_axes(painter, input, slot, prev_bottom, rem_size) {
            last_y_label_bottom.retain(|&(k, _)| k != col_key);
            last_y_label_bottom.push((col_key, next_bottom));
        }
        if slot.show_colorbar {
            draw_colorbar(painter, input, &slots, canvas_w, canvas_h);
        }
        draw_crosshair(painter, input, slot);
        draw_playhead(painter, input, slot);
        if !painted && let Some(status) = track.status.as_deref() {
            let center = PlotPoint {
                x: slot.rect.x + slot.rect.w * 0.5,
                y: slot.rect.y + slot.rect.h * 0.5,
            };
            draw_axis_label(
                painter,
                input,
                center,
                status,
                PlotTextAlign::Center,
                rem_size,
            );
        }
        if wipe {
            let split_x =
                (slot.rect.x + input.wipe_pos * slot.rect.w).clamp(slot.rect.x, slot.rect.right());
            draw_wipe_overlay(painter, input, slot, split_x, rem_size);
        }
    }
}

fn visit_header_labels(
    slot: &PlotSlotLayout,
    mut emit: impl FnMut(PlotPoint, &str, PlotTextAlign),
) {
    if slot.label.is_empty() {
        return;
    }
    let y = slot.header_y + 1.0;
    emit(
        PlotPoint { x: slot.rect.x, y },
        &slot.label,
        PlotTextAlign::Left,
    );
    if !slot.specs.is_empty() && slot.rect.w >= COMPACT_HEADER_W {
        emit(
            PlotPoint {
                x: slot.rect.right(),
                y,
            },
            &slot.specs,
            PlotTextAlign::Right,
        );
    }
}

fn draw_axis_label(
    painter: &mut PlotPainter<'_>,
    input: &RenderFrameInput<'_>,
    point: PlotPoint,
    text: &str,
    align: PlotTextAlign,
    rem_size: Pixels,
) {
    painter.draw_text(
        point,
        text,
        label_font(rem_size),
        input.overlay.axis_label,
        align,
    );
}

fn draw_grid(painter: &mut PlotPainter<'_>, input: &RenderFrameInput<'_>, slot: &PlotSlotLayout) {
    if !input.config.show_grid {
        return;
    }
    let pt = |x, y| PlotPoint { x, y };
    for fraction in [0.25, 0.5, 0.75] {
        let x = slot.rect.x + fraction * slot.rect.w;
        painter.stroke_line(
            pt(x, slot.rect.y),
            pt(x, slot.rect.bottom()),
            1.0,
            input.overlay.grid,
        );
        let y = slot.rect.bottom() - fraction * slot.rect.h;
        painter.stroke_line(
            pt(slot.rect.x, y),
            pt(slot.rect.right(), y),
            1.0,
            input.overlay.grid,
        );
    }
}

fn draw_frequency_guides(
    painter: &mut PlotPainter<'_>,
    input: &RenderFrameInput<'_>,
    slot: &PlotSlotLayout,
    max_hz: f32,
) {
    if input.config.show_cutoff_guides {
        for hz in CUTOFF_GUIDES_HZ {
            draw_frequency_line(painter, input, slot, max_hz, hz, input.overlay.cutoff_guide);
        }
    }
    if slot.nyquist_hz > 0.0 && slot.nyquist_hz < max_hz - NYQUIST_EPS_HZ {
        draw_frequency_line(
            painter,
            input,
            slot,
            max_hz,
            slot.nyquist_hz,
            input.overlay.nyquist_guide,
        );
    }
}

fn draw_frequency_line(
    painter: &mut PlotPainter<'_>,
    input: &RenderFrameInput<'_>,
    slot: &PlotSlotLayout,
    max_hz: f32,
    hz: f32,
    color: gpui_kit::Hsla,
) {
    let y_frac = SpectrogramData::hz_to_y_frac(hz, max_hz, input.config.freq_scale);
    let (_, screen_y) = input.viewport.norm_to_screen(0.5, y_frac);
    if !(0.0..=1.0).contains(&screen_y) {
        return;
    }
    let y = slot.rect.bottom() - screen_y * slot.rect.h;
    painter.stroke_dashed_line(
        PlotPoint { x: slot.rect.x, y },
        PlotPoint {
            x: slot.rect.right(),
            y,
        },
        1.0,
        GUIDE_DASH,
        GUIDE_DASH,
        color,
    );
}

fn y_axis_fractions(slot_h: f32, narrow: bool) -> &'static [f32] {
    if slot_h < 12.0 {
        &[1.0]
    } else if slot_h < 24.0 {
        &[1.0, 0.0]
    } else if narrow || slot_h < 48.0 {
        &[1.0, 0.5, 0.0]
    } else {
        &[1.0, 0.75, 0.5, 0.25, 0.0]
    }
}

fn x_axis_fractions(slot_w: f32) -> &'static [f32] {
    if slot_w < 56.0 {
        &[0.0]
    } else if slot_w < 100.0 {
        &[0.0, 1.0]
    } else if slot_w < NARROW_COLORBAR_HIDE_W {
        &[0.0, 0.5, 1.0]
    } else {
        &[0.0, 0.25, 0.5, 0.75, 1.0]
    }
}

fn visit_y_axis_labels(
    slot: &PlotSlotLayout,
    input: &RenderFrameInput<'_>,
    prev_bottom_y: Option<f32>,
    mut emit: impl FnMut(PlotPoint, &str, PlotTextAlign),
) -> Option<f32> {
    let narrow = slot.rect.w < NARROW_COLORBAR_HIDE_W;
    let mut last_bottom = prev_bottom_y;
    for fraction in y_axis_fractions(slot.rect.h, narrow) {
        let y = slot.rect.bottom() - fraction * slot.rect.h - 5.0;
        if let Some(prev) = last_bottom
            && y < prev
        {
            continue;
        }
        let (_, y_frac) = input.viewport.screen_to_norm(0.5, *fraction);
        let hz =
            SpectrogramData::y_frac_to_hz(y_frac, input.max_hz.max(1.0), input.config.freq_scale);
        emit(
            PlotPoint {
                x: slot.rect.x - 4.0,
                y,
            },
            &format_hz_axis(hz),
            PlotTextAlign::Right,
        );
        last_bottom = Some(y + TEXT_LINE_H);
    }
    last_bottom
}

fn visit_x_axis_labels(
    slot: &PlotSlotLayout,
    input: &RenderFrameInput<'_>,
    mut emit: impl FnMut(PlotPoint, &str, PlotTextAlign),
) {
    let normalized_percent =
        input.tracks.len() >= 2 && input.config.time_align == SpectrogramTimeAlign::Normalized;
    let aligned = if input.aligned_duration > 0.0 {
        input.aligned_duration
    } else {
        slot.duration_sec
    };
    if !slot.show_x_axis || (!normalized_percent && aligned <= 0.0) {
        return;
    }
    for fraction in x_axis_fractions(slot.rect.w) {
        let (time_norm, _) = input.viewport.screen_to_norm(*fraction, 0.5);
        let time_norm = time_norm.clamp(0.0, 1.0);
        let label = if normalized_percent {
            format_percent(time_norm)
        } else {
            let seconds = f64::from(time_norm) * aligned;
            format_clock(seconds)
        };
        let align = if *fraction <= 0.01 {
            PlotTextAlign::Left
        } else if *fraction >= 0.99 {
            PlotTextAlign::Right
        } else {
            PlotTextAlign::Center
        };
        emit(
            PlotPoint {
                x: slot.rect.x + fraction * slot.rect.w,
                y: slot.rect.bottom() + 4.0,
            },
            &label,
            align,
        );
    }
}

fn draw_axes(
    painter: &mut PlotPainter<'_>,
    input: &RenderFrameInput<'_>,
    slot: &PlotSlotLayout,
    prev_y_bottom: Option<f32>,
    rem_size: Pixels,
) -> Option<f32> {
    let next_y_bottom = visit_y_axis_labels(slot, input, prev_y_bottom, |point, text, align| {
        draw_axis_label(painter, input, point, text, align, rem_size);
    });
    painter.stroke_line(
        PlotPoint {
            x: slot.rect.x,
            y: slot.rect.bottom(),
        },
        PlotPoint {
            x: slot.rect.right(),
            y: slot.rect.bottom(),
        },
        1.0,
        input.overlay.plot_border,
    );
    visit_x_axis_labels(slot, input, |point, text, align| {
        draw_axis_label(painter, input, point, text, align, rem_size);
    });
    next_y_bottom
}

fn colorbar_rect(slots: &[PlotSlotLayout], canvas_w: f32, canvas_h: f32) -> PlotRect {
    let bar_top = slots
        .iter()
        .map(|slot| slot.rect.y)
        .fold(f32::INFINITY, f32::min);
    let bar_bottom = slots
        .iter()
        .map(|slot| slot.rect.bottom())
        .fold(f32::NEG_INFINITY, f32::max);
    let (y, bottom) = if bar_top.is_finite() && bar_bottom.is_finite() {
        (bar_top, bar_bottom)
    } else {
        (TOP_PAD, (canvas_h - X_AXIS_H).max(TOP_PAD + 4.0))
    };
    let h = (bottom - y).max(1.0).min((canvas_h - y).max(1.0));
    PlotRect {
        x: canvas_w - RIGHT_PAD - COLORBAR_W,
        y,
        w: COLORBAR_W,
        h,
    }
}

fn draw_colorbar(
    painter: &mut PlotPainter<'_>,
    input: &RenderFrameInput<'_>,
    slots: &[PlotSlotLayout],
    canvas_w: f32,
    canvas_h: f32,
) {
    let Some(texture) = input.colorbar else {
        return;
    };
    let bar = colorbar_rect(slots, canvas_w, canvas_h);
    painter.draw_image(bar, bar, Arc::clone(texture));
    painter.stroke_rect(bar, 1.0, input.overlay.plot_border);
}

fn draw_playhead(
    painter: &mut PlotPainter<'_>,
    input: &RenderFrameInput<'_>,
    slot: &PlotSlotLayout,
) {
    let Some((track_id, seconds)) = input.playing else {
        return;
    };
    let Some(track) = input.tracks.get(slot.track_index) else {
        return;
    };
    if track.track_id != track_id {
        return;
    }
    let total = match input.config.time_align {
        SpectrogramTimeAlign::Normalized => track.duration_sec,
        SpectrogramTimeAlign::Seconds => input.aligned_duration,
    };
    if total <= 0.0 {
        return;
    }
    let time_norm = (seconds / total).clamp(0.0, 1.0) as f32;
    let (screen_x, _) = input.viewport.norm_to_screen(time_norm, 0.5);
    if !(0.0..=1.0).contains(&screen_x) {
        return;
    }
    let x = slot.rect.x + screen_x * slot.rect.w;
    painter.stroke_line(
        PlotPoint { x, y: slot.rect.y },
        PlotPoint {
            x,
            y: slot.rect.bottom(),
        },
        1.5,
        input.overlay.playhead,
    );
    painter.fill_polygon(
        &[
            PlotPoint { x, y: slot.rect.y },
            PlotPoint {
                x: x - PLAYHEAD_MARKER * 0.6,
                y: slot.rect.y + PLAYHEAD_MARKER,
            },
            PlotPoint {
                x: x + PLAYHEAD_MARKER * 0.6,
                y: slot.rect.y + PLAYHEAD_MARKER,
            },
        ],
        input.overlay.playhead,
    );
}

fn draw_crosshair(
    painter: &mut PlotPainter<'_>,
    input: &RenderFrameInput<'_>,
    slot: &PlotSlotLayout,
) {
    let Some((time_norm, hz)) = input.hover else {
        return;
    };
    if !time_norm.is_finite() {
        return;
    }
    let (screen_x, _) = input
        .viewport
        .norm_to_screen(time_norm.clamp(0.0, 1.0), 0.5);
    let y_frac = SpectrogramData::hz_to_y_frac(hz, input.max_hz.max(1.0), input.config.freq_scale);
    let (_, screen_y) = input.viewport.norm_to_screen(0.5, y_frac);
    if !(0.0..=1.0).contains(&screen_x) || !(0.0..=1.0).contains(&screen_y) {
        return;
    }
    let x = slot.rect.x + screen_x * slot.rect.w;
    let y = slot.rect.bottom() - screen_y * slot.rect.h;
    let pt = |x, y| PlotPoint { x, y };
    painter.stroke_dashed_line(
        pt(x, slot.rect.y),
        pt(x, slot.rect.bottom()),
        1.0,
        CROSSHAIR_DASH,
        CROSSHAIR_DASH,
        input.overlay.crosshair,
    );
    painter.stroke_dashed_line(
        pt(slot.rect.x, y),
        pt(slot.rect.right(), y),
        1.0,
        CROSSHAIR_DASH,
        CROSSHAIR_DASH,
        input.overlay.crosshair,
    );
}

fn draw_wipe_overlay(
    painter: &mut PlotPainter<'_>,
    input: &RenderFrameInput<'_>,
    slot: &PlotSlotLayout,
    split_x: f32,
    rem_size: Pixels,
) {
    painter.stroke_line(
        PlotPoint {
            x: split_x,
            y: slot.rect.y,
        },
        PlotPoint {
            x: split_x,
            y: slot.rect.bottom(),
        },
        1.0,
        input.overlay.wipe_line,
    );
    for (x, label) in [
        (slot.rect.x + 2.0, "A"),
        (slot.rect.right() - BADGE_W - 2.0, "B"),
    ] {
        painter.fill_rect(
            PlotRect {
                x,
                y: slot.rect.y + 2.0,
                w: BADGE_W,
                h: BADGE_H,
            },
            input.overlay.badge_bg,
        );
        painter.draw_text(
            PlotPoint {
                x: x + BADGE_W * 0.5,
                y: slot.rect.y + 3.0,
            },
            label,
            label_font(rem_size),
            input.overlay.badge_fg,
            PlotTextAlign::Center,
        );
    }
    let handle = PlotRect {
        x: split_x - WIPE_HANDLE_W * 0.5,
        y: slot.rect.y + slot.rect.h * 0.5 - WIPE_HANDLE_H * 0.5,
        w: WIPE_HANDLE_W,
        h: WIPE_HANDLE_H,
    };
    painter.fill_rect(handle, input.overlay.wipe_handle_bg);
    let center_y = handle.y + handle.h * 0.5;
    for (x, direction) in [
        (handle.x + handle.w * 0.3, -1.0),
        (handle.x + handle.w * 0.7, 1.0),
    ] {
        painter.stroke_polyline(
            &[
                PlotPoint {
                    x: x - direction * 2.0,
                    y: center_y - 3.0,
                },
                PlotPoint {
                    x: x + direction * 1.0,
                    y: center_y,
                },
                PlotPoint {
                    x: x - direction * 2.0,
                    y: center_y + 3.0,
                },
            ],
            1.0,
            input.overlay.wipe_handle_fg,
        );
    }
}

/// `m:ss` clock label shared by the canvas axes and the probe readout.
pub(crate) fn format_clock(seconds: f64) -> String {
    let seconds = if seconds.is_finite() {
        seconds.max(0.0)
    } else {
        0.0
    };
    let total = seconds.round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

/// Percentage label for multi-track `Normalized` time alignment (`0%`..=`100%`).
pub(crate) fn format_percent(fraction: f32) -> String {
    let pct = if fraction.is_finite() {
        (fraction.clamp(0.0, 1.0) * 100.0).round() as u32
    } else {
        0
    };
    format!("{pct}%")
}

fn format_hz_axis(hz: f32) -> String {
    if !hz.is_finite() || hz < 0.0 {
        return "0".to_owned();
    }
    if hz >= 1_000.0 {
        format!("{:.0}k", hz / 1_000.0)
    } else {
        format!("{hz:.0}")
    }
}

pub(crate) fn format_probe_hz(hz: f32) -> String {
    if !hz.is_finite() || hz < 0.0 {
        return "0 Hz".to_owned();
    }
    if hz >= 1_000.0 {
        format!("{:.2} kHz", hz / 1_000.0)
    } else {
        format!("{hz:.0} Hz")
    }
}

pub(crate) fn format_probe_db(db: Option<f32>) -> String {
    db.map_or_else(|| "—".to_owned(), |db| format!("{db:.1} dBFS"))
}

pub(crate) fn contains(rect: PlotRect, point: PlotPoint) -> bool {
    point.x >= rect.x && point.x <= rect.right() && point.y >= rect.y && point.y <= rect.bottom()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: i64, lanes: usize) -> RenderTrackInfo {
        RenderTrackInfo {
            track_id: id,
            title: format!("track {id}"),
            specs: String::new(),
            lane_count: lanes,
            lane_labels: vec!["L", "R"],
            nyquist_hz: 24_000.0,
            duration_sec: 10.0,
            textures: Vec::new(),
            reveal_frac: 1.0,
            status: None,
        }
    }

    #[test]
    fn layout_falls_back_to_stacked_rows_below_the_side_by_side_breakpoint() {
        let tracks = vec![track(1, 1), track(2, 1)];
        let config = SpectrogramConfig {
            compare_layout: CompareLayout::SideBySide,
            ..SpectrogramConfig::default()
        };
        let wide = compute_layout(800.0, 600.0, &tracks, &config);
        assert_eq!(wide.len(), 2);
        assert!(wide[0].rect.x < wide[1].rect.x);
        assert!((wide[1].rect.x - wide[0].rect.right() - SIDE_BY_SIDE_GAP).abs() <= 0.01);
        let narrow = compute_layout(400.0, 600.0, &tracks, &config);
        assert_eq!(narrow.len(), 2);
        assert_eq!(narrow[0].rect.x, narrow[1].rect.x);
        assert!(narrow[0].rect.bottom() < narrow[1].rect.y);
    }

    #[test]
    fn split_channels_stack_one_row_per_lane_and_only_the_last_draws_x_axis() {
        let lanes = compute_layout(600.0, 400.0, &[track(1, 2)], &SpectrogramConfig::default());
        assert_eq!(lanes.len(), 2);
        assert!(!lanes[0].show_x_axis);
        assert!(lanes[1].show_x_axis);
        assert!(lanes[0].rect.y > lanes[0].header_y);
        assert!(lanes[1].header_y >= lanes[0].rect.bottom());
        assert!(!lanes[0].label.is_empty());
    }

    #[test]
    fn wipe_and_diff_use_one_full_plot_and_hide_colorbar_when_narrow() {
        let tracks = vec![track(1, 1), track(2, 1)];
        let config = SpectrogramConfig {
            compare_layout: CompareLayout::Wipe,
            ..SpectrogramConfig::default()
        };
        let wide = compute_layout(800.0, 400.0, &tracks, &config);
        assert_eq!(wide.len(), 1);
        assert!(wide[0].show_colorbar);
        assert!((COLORBAR_GAP - 8.0).abs() <= 0.01);
        assert!((wide[0].rect.w - (800.0 - AXIS_LEFT_WIDE - 26.0)).abs() <= 0.01);
        let bar = colorbar_rect(&wide, 800.0, 400.0);
        assert!((bar.x - wide[0].rect.right() - 8.0).abs() <= 0.01);
        assert!((bar.w - COLORBAR_W).abs() <= 0.01);
        let narrow = compute_layout(220.0, 400.0, &tracks, &config);
        assert_eq!(narrow.len(), 1);
        assert!(!narrow[0].show_colorbar);
    }

    #[test]
    fn clock_labels_are_minutes_and_seconds() {
        assert_eq!(format_clock(0.0), "0:00");
        assert_eq!(format_clock(65.4), "1:05");
        assert_eq!(format_clock(-4.0), "0:00");
        assert_eq!(format_clock(f64::NAN), "0:00");
    }

    const TEST_CHAR_W: f32 = 7.0;
    const TEST_LINE_H: f32 = 10.0;

    #[derive(Debug, Clone)]
    struct LabelBox {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        #[expect(dead_code, reason = "printed in Debug failure diagnostics")]
        text: String,
    }

    impl LabelBox {
        fn from_draw(point: PlotPoint, text: &str, align: PlotTextAlign) -> Self {
            let w = text.chars().count() as f32 * TEST_CHAR_W;
            let x0 = match align {
                PlotTextAlign::Left => point.x,
                PlotTextAlign::Center => point.x - w * 0.5,
                PlotTextAlign::Right => point.x - w,
            };
            Self {
                x0,
                y0: point.y,
                x1: x0 + w,
                y1: point.y + TEST_LINE_H,
                text: text.to_owned(),
            }
        }

        fn overlaps(&self, other: &Self) -> bool {
            self.x0 < other.x1 && self.x1 > other.x0 && self.y0 < other.y1 && self.y1 > other.y0
        }
    }

    fn test_overlay() -> SpectrogramOverlayPalette {
        rv_ui_kit::theme::MonoTheme::resolve(
            rv_core::ColorThemeId::StudioStone,
            rv_core::ThemePreference::Dark,
            false,
        )
        .spectrogram_overlay(false)
    }

    fn assert_layout_and_labels_in_bounds(
        label: &str,
        canvas_w: f32,
        canvas_h: f32,
        tracks: &[RenderTrackInfo],
        config: &SpectrogramConfig,
        max_hz: f32,
        expect_row0_header: bool,
    ) {
        let slots = compute_layout(canvas_w, canvas_h, tracks, config);
        assert!(!slots.is_empty(), "{label}: slots empty");
        let overlay = test_overlay();
        let viewport = ViewportState::default();
        let aligned_duration = tracks
            .iter()
            .map(|t| t.duration_sec)
            .fold(0.0_f64, f64::max);
        let input = RenderFrameInput {
            tracks,
            config,
            viewport: &viewport,
            wipe_pos: 0.5,
            overlay: &overlay,
            max_hz,
            aligned_duration,
            playing: None,
            hover: None,
            colorbar: None,
            diff_texture: None,
        };

        let mut headers_row0 = Vec::new();
        let mut x_axis_boxes = Vec::new();
        let mut y_axis_boxes: Vec<(i32, LabelBox)> = Vec::new();
        let mut last_y_bottom: Vec<(i32, f32)> = Vec::new();
        for (idx, slot) in slots.iter().enumerate() {
            assert!(
                slot.rect.x >= 0.0 && slot.rect.right() <= canvas_w + 0.01,
                "{label} slot[{idx}] x out of 0..={canvas_w}: {:?}",
                slot.rect
            );
            assert!(
                slot.rect.y >= 0.0 && slot.rect.h >= 1.0,
                "{label} slot[{idx}] invalid y/h: {:?}",
                slot.rect
            );
            let reserved_bottom = if slot.show_x_axis { X_AXIS_H } else { 0.0 };
            assert!(
                slot.rect.bottom() + reserved_bottom <= canvas_h + 0.01,
                "{label} slot[{idx}] bottom {:.2} + x_axis {:.2} > canvas_h {:.2}",
                slot.rect.bottom(),
                reserved_bottom,
                canvas_h
            );

            visit_header_labels(slot, |pt, text, align| {
                let b = LabelBox::from_draw(pt, text, align);
                assert!(
                    b.x0 >= -0.01
                        && b.x1 <= canvas_w + 0.01
                        && b.y0 >= 0.0
                        && b.y1 <= canvas_h + 0.01,
                    "{label} slot[{idx}] header {b:?} out of {canvas_w}x{canvas_h}"
                );
                if idx == 0 {
                    headers_row0.push(b);
                }
            });
            let col_key = slot.rect.x.round() as i32;
            let prev_bottom = last_y_bottom
                .iter()
                .find(|(k, _)| *k == col_key)
                .map(|(_, y)| *y);
            let prev_slot_right_in_row = slots
                .iter()
                .filter(|other| {
                    other.rect.right() <= slot.rect.x
                        && other.rect.y < slot.rect.bottom()
                        && other.rect.bottom() > slot.rect.y
                })
                .map(|other| other.rect.right())
                .fold(0.0_f32, f32::max);
            let next_bottom = visit_y_axis_labels(slot, &input, prev_bottom, |pt, text, align| {
                let b = LabelBox::from_draw(pt, text, align);
                assert!(
                    b.x0 >= prev_slot_right_in_row
                        && b.x1 <= slot.rect.x
                        && b.y0 >= 0.0
                        && b.y1 <= canvas_h + 0.01,
                    "{label} slot[{idx}] y-axis {b:?} out of bounds (min_x={prev_slot_right_in_row}) for slot {:?} in {canvas_w}x{canvas_h}",
                    slot.rect
                );
                y_axis_boxes.push((col_key, b));
            });
            if let Some(next_bottom) = next_bottom {
                if let Some(entry) = last_y_bottom.iter_mut().find(|(k, _)| *k == col_key) {
                    entry.1 = next_bottom;
                } else {
                    last_y_bottom.push((col_key, next_bottom));
                }
            }
            visit_x_axis_labels(slot, &input, |pt, text, align| {
                let b = LabelBox::from_draw(pt, text, align);
                assert!(
                    b.x0 >= 0.0
                        && b.x1 <= canvas_w + 0.01
                        && b.y0 >= slot.rect.bottom()
                        && b.y1 <= canvas_h + 0.01,
                    "{label} slot[{idx}] x-axis {b:?} out of bounds for slot {:?} in {canvas_w}x{canvas_h}",
                    slot.rect
                );
                x_axis_boxes.push(b);
            });
        }
        for i in 0..y_axis_boxes.len() {
            for j in (i + 1)..y_axis_boxes.len() {
                if y_axis_boxes[i].0 == y_axis_boxes[j].0 {
                    assert!(
                        !y_axis_boxes[i].1.overlaps(&y_axis_boxes[j].1),
                        "{label}: overlapping y-axis labels {:?} and {:?}",
                        y_axis_boxes[i].1,
                        y_axis_boxes[j].1
                    );
                }
            }
        }
        for i in 0..x_axis_boxes.len() {
            for j in (i + 1)..x_axis_boxes.len() {
                assert!(
                    !x_axis_boxes[i].overlaps(&x_axis_boxes[j]),
                    "{label}: overlapping x-axis labels {:?} and {:?}",
                    x_axis_boxes[i],
                    x_axis_boxes[j]
                );
            }
        }

        if expect_row0_header {
            assert!(
                !headers_row0.is_empty(),
                "{label}: row 0 header must paint when headed"
            );
        }

        if slots.iter().any(|s| s.show_colorbar) {
            let bar = colorbar_rect(&slots, canvas_w, canvas_h);
            assert!(
                bar.y >= TOP_PAD - 0.01
                    && bar.bottom() <= canvas_h - X_AXIS_H + 0.01
                    && bar.x >= 0.0
                    && bar.right() <= canvas_w + 0.01,
                "{label} colorbar rect {bar:?} out of {canvas_w}x{canvas_h}"
            );
            let max_plot_right = slots
                .iter()
                .map(|s| s.rect.right())
                .fold(f32::NEG_INFINITY, f32::max);
            assert!(
                (bar.x - max_plot_right - COLORBAR_GAP).abs() <= 0.01,
                "{label} colorbar gap expected {COLORBAR_GAP}, got {}",
                bar.x - max_plot_right
            );
            assert!(
                (canvas_w - bar.right() - RIGHT_PAD).abs() <= 0.01,
                "{label} colorbar right pad expected {RIGHT_PAD}, got {}",
                canvas_w - bar.right()
            );
            assert!(
                (bar.w - COLORBAR_W).abs() <= 0.01,
                "{label} colorbar width expected {COLORBAR_W}, got {}",
                bar.w
            );
        }
    }

    #[test]
    fn single_wipe_and_diff_keep_all_labels_and_colorbar_within_bounds() {
        let one = vec![track(1, 1)];
        let two = vec![track(1, 1), track(2, 1)];
        let single_cfg = SpectrogramConfig {
            floor_db: -140,
            ..SpectrogramConfig::default()
        };
        assert_layout_and_labels_in_bounds(
            "single-wide",
            600.0,
            180.0,
            &one,
            &single_cfg,
            22_050.0,
            false,
        );
        assert_layout_and_labels_in_bounds(
            "single-narrow-192k",
            220.0,
            148.0,
            &one,
            &single_cfg,
            192_000.0,
            false,
        );
        for (name, layout) in [("wipe", CompareLayout::Wipe), ("diff", CompareLayout::Diff)] {
            let cfg = SpectrogramConfig {
                compare_layout: layout,
                floor_db: -120,
                ..SpectrogramConfig::default()
            };
            assert_layout_and_labels_in_bounds(name, 640.0, 220.0, &two, &cfg, 48_000.0, false);
        }
    }

    #[test]
    fn split_channels_stack_and_side_by_side_paint_row_zero_header_and_fit_tight_docks() {
        let split_cfg = SpectrogramConfig::default();
        assert_layout_and_labels_in_bounds(
            "split-channels",
            600.0,
            240.0,
            &[track(1, 2)],
            &split_cfg,
            24_000.0,
            true,
        );

        let side_cfg = SpectrogramConfig {
            compare_layout: CompareLayout::SideBySide,
            ..SpectrogramConfig::default()
        };
        assert_layout_and_labels_in_bounds(
            "side-by-side",
            720.0,
            260.0,
            &[track(1, 1), track(2, 1)],
            &side_cfg,
            48_000.0,
            true,
        );
        assert_layout_and_labels_in_bounds(
            "side-by-side-min-w-stereo",
            480.0,
            220.0,
            &[track(1, 2), track(2, 2)],
            &side_cfg,
            96_000.0,
            true,
        );

        let stack_cfg = SpectrogramConfig {
            compare_layout: CompareLayout::Stack,
            ..SpectrogramConfig::default()
        };
        // Stack up to 6 stereo tracks (12 rows) in 148 px dock height.
        for count in 2..=6 {
            let stereo_tracks: Vec<_> = (1..=count).map(|id| track(id, 2)).collect();
            assert_layout_and_labels_in_bounds(
                &format!("stack-{count}-stereo-148"),
                720.0,
                148.0,
                &stereo_tracks,
                &stack_cfg,
                48_000.0,
                count <= 4,
            );
        }
    }
}
