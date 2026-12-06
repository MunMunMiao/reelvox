//! Responsive layout solver and pure `PlotPainter` renderer for the spectrogram canvas.
//!
//! Everything here is geometry and paint: no GPUI entity state, no async. Textures are
//! prebuilt `RenderImage`s, so scrolling, zooming, panning and A/B wiping never re-rasterize.

use std::sync::Arc;

use gpui_kit::{App, RenderImage};
use rv_audio::{DecodeCancelToken, SpectrogramData, SpectrogramTimeAlign};
use rv_core::{SpectrogramPaletteChoice, TrackRow};
use rv_plugin_api::PluginHost;
use rv_ui_kit::components::{PlotPainter, PlotPoint, PlotRect, PlotTextAlign};
use rv_ui_kit::theme::{SpectrogramOverlayPalette, metrics};

use crate::colormap::rgba_to_render_image;
use crate::state::{CompareLayout, SpectrogramConfig, ViewportState, resolve_compare_pair};

/// Below this canvas width the dB colorbar is hidden and the tick sets thin out.
pub(crate) const NARROW_COLORBAR_HIDE_W: f32 = 240.0;
/// Below this width the header drops its inline specification summary.
pub(crate) const COMPACT_HEADER_W: f32 = 360.0;
/// Side-by-side comparison falls back to stacked rows below this plot width.
pub(crate) const SIDE_BY_SIDE_MIN_W: f32 = 480.0;

const AXIS_LEFT_WIDE: f32 = 40.0;
const AXIS_LEFT_NARROW: f32 = 26.0;
const COLORBAR_W: f32 = 12.0;
const COLORBAR_GAP: f32 = 10.0;
const RIGHT_PAD: f32 = 6.0;
const X_AXIS_H: f32 = 16.0;
const HEADER_H: f32 = 14.0;
const ROW_GAP: f32 = 10.0;
const MIN_PLOT_H: f32 = 18.0;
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

fn label_for(track: &RenderTrackInfo, lane: usize, lanes: usize) -> String {
    if lanes <= 1 {
        return track.title.clone();
    }
    let lane_label = track.lane_labels.get(lane).copied().unwrap_or("");
    if lane_label.is_empty() {
        track.title.clone()
    } else {
        format!("{} · {}", track.title, lane_label)
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "one layout row needs every slot field explicit at the call site"
)]
fn push_slot(
    slots: &mut Vec<PlotSlotLayout>,
    track: &RenderTrackInfo,
    track_index: usize,
    lane_index: usize,
    rect: PlotRect,
    header_y: f32,
    label: String,
    specs: String,
    show_x_axis: bool,
    show_colorbar: bool,
) {
    slots.push(PlotSlotLayout {
        track_index,
        lane_index,
        rect,
        header_y,
        label,
        specs,
        show_x_axis,
        show_colorbar,
        nyquist_hz: track.nyquist_hz,
        duration_sec: track.duration_sec,
    });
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
        let track = &tracks[0];
        push_slot(
            &mut slots,
            track,
            0,
            0,
            PlotRect {
                x: plot_x,
                y: 0.0,
                w: plot_w,
                h: (canvas_h - X_AXIS_H).max(MIN_PLOT_H),
            },
            0.0,
            String::new(),
            String::new(),
            true,
            colorbar,
        );
        let (a, b) = resolve_compare_pair(config, tracks.len());
        if let (Some(track_a), Some(track_b)) = (tracks.get(a), tracks.get(b)) {
            slots[0].nyquist_hz = track_a.nyquist_hz.min(track_b.nyquist_hz);
        }
        return slots;
    }

    if !compare {
        let track = &tracks[0];
        let lanes = track.lane_count.max(1);
        let row_h = ((canvas_h - ROW_GAP * (lanes as f32 - 1.0)) / lanes as f32).max(MIN_PLOT_H);
        for lane in 0..lanes {
            let row_y = lane as f32 * (row_h + ROW_GAP);
            let headed = lanes > 1;
            let header_h = if headed { HEADER_H } else { 0.0 };
            let show_x_axis = lane + 1 == lanes;
            let x_axis_h = if show_x_axis { X_AXIS_H } else { 0.0 };
            push_slot(
                &mut slots,
                track,
                0,
                lane,
                PlotRect {
                    x: plot_x,
                    y: row_y + header_h,
                    w: plot_w,
                    h: (row_h - header_h - x_axis_h).max(4.0),
                },
                if headed { row_y } else { 0.0 },
                if headed {
                    track
                        .lane_labels
                        .get(lane)
                        .copied()
                        .unwrap_or("")
                        .to_owned()
                } else {
                    String::new()
                },
                String::new(),
                show_x_axis,
                colorbar && lane == 0,
            );
        }
        return slots;
    }

    match config.compare_layout {
        CompareLayout::SideBySide if canvas_w >= SIDE_BY_SIDE_MIN_W => {
            let cols = 2usize;
            let rows = tracks.len().div_ceil(cols);
            let row_h = ((canvas_h - ROW_GAP * (rows as f32 - 1.0)) / rows as f32).max(MIN_PLOT_H);
            let col_w = ((plot_w - ROW_GAP) / cols as f32).max(8.0);
            for (index, track) in tracks.iter().enumerate() {
                let row = index / cols;
                let col = index % cols;
                let cell_x = plot_x + col as f32 * (col_w + ROW_GAP);
                let cell_y = row as f32 * (row_h + ROW_GAP);
                let lanes = track.lane_count.max(1);
                let lane_h = (row_h / lanes as f32).max(MIN_PLOT_H);
                for lane in 0..lanes {
                    let lane_y = cell_y + lane as f32 * lane_h;
                    let last_lane = lane + 1 == lanes;
                    let show_x_axis = last_lane && row + 1 == rows;
                    let x_axis_h = if show_x_axis { X_AXIS_H } else { 0.0 };
                    push_slot(
                        &mut slots,
                        track,
                        index,
                        lane,
                        PlotRect {
                            x: cell_x,
                            y: lane_y + HEADER_H,
                            w: col_w,
                            h: (lane_h - HEADER_H - x_axis_h).max(4.0),
                        },
                        lane_y,
                        label_for(track, lane, lanes),
                        if lane == 0 {
                            track.specs.clone()
                        } else {
                            String::new()
                        },
                        show_x_axis,
                        colorbar && index == 0,
                    );
                }
            }
        }
        _ => {
            let total_rows: usize = tracks.iter().map(|track| track.lane_count.max(1)).sum();
            let row_h = ((canvas_h - ROW_GAP * (total_rows as f32 - 1.0)) / total_rows as f32)
                .max(MIN_PLOT_H);
            let mut row_index = 0usize;
            for (index, track) in tracks.iter().enumerate() {
                let lanes = track.lane_count.max(1);
                for lane in 0..lanes {
                    let row_y = row_index as f32 * (row_h + ROW_GAP);
                    let show_x_axis = row_index + 1 == total_rows;
                    let x_axis_h = if show_x_axis { X_AXIS_H } else { 0.0 };
                    push_slot(
                        &mut slots,
                        track,
                        index,
                        lane,
                        PlotRect {
                            x: plot_x,
                            y: row_y + HEADER_H,
                            w: plot_w,
                            h: (row_h - HEADER_H - x_axis_h).max(4.0),
                        },
                        row_y,
                        label_for(track, lane, lanes),
                        if lane == 0 {
                            track.specs.clone()
                        } else {
                            String::new()
                        },
                        show_x_axis,
                        colorbar && row_index == 0,
                    );
                    row_index += 1;
                }
            }
        }
    }
    slots
}

/// Paints one complete spectrogram frame.
pub(crate) fn paint_spectrogram(painter: &mut PlotPainter<'_>, input: &RenderFrameInput<'_>) {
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

    for slot in &slots {
        let Some(track) = input.tracks.get(slot.track_index) else {
            continue;
        };
        paint_header(painter, input, slot);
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
            if let Some(texture) = input.tracks.get(track_a).and_then(|t| t.textures.first()) {
                painter.draw_image(left_clip, image_rect, Arc::clone(texture));
                painted = true;
            }
            if let Some(texture) = input.tracks.get(track_b).and_then(|t| t.textures.first()) {
                painter.draw_image(right_clip, image_rect, Arc::clone(texture));
                painted = true;
            }
        } else if diff {
            if let Some(texture) = input.diff_texture {
                painter.draw_image(slot.rect, image_rect, Arc::clone(texture));
                painted = true;
            }
        } else if let Some(texture) = track.textures.get(slot.lane_index) {
            painter.draw_image(slot.rect, image_rect, Arc::clone(texture));
            painted = true;
        }

        draw_grid(painter, input, slot);
        draw_frequency_guides(painter, input, slot, max_hz);
        painter.stroke_rect(slot.rect, 1.0, input.overlay.plot_border);
        draw_axes(painter, input, slot);
        if slot.show_colorbar {
            draw_colorbar(painter, input, canvas_w, canvas_h);
        }
        draw_crosshair(painter, input, slot);
        draw_playhead(painter, input, slot);
        if !painted && let Some(status) = track.status.as_deref() {
            painter.draw_text(
                PlotPoint {
                    x: slot.rect.x + slot.rect.w * 0.5,
                    y: slot.rect.y + slot.rect.h * 0.5,
                },
                status,
                metrics::FONT_SIZE_2XS,
                input.overlay.axis_label,
                PlotTextAlign::Center,
            );
        }
        if wipe {
            draw_wipe_overlay(painter, input, slot, split_x_of(input, slot));
        }
    }
}

fn split_x_of(input: &RenderFrameInput<'_>, slot: &PlotSlotLayout) -> f32 {
    (slot.rect.x + input.wipe_pos * slot.rect.w).clamp(slot.rect.x, slot.rect.right())
}

fn paint_header(
    painter: &mut PlotPainter<'_>,
    input: &RenderFrameInput<'_>,
    slot: &PlotSlotLayout,
) {
    if slot.header_y <= 0.0 || slot.label.is_empty() {
        return;
    }
    let y = slot.header_y + 1.0;
    painter.draw_text(
        PlotPoint { x: slot.rect.x, y },
        &slot.label,
        metrics::FONT_SIZE_2XS,
        input.overlay.axis_label,
        PlotTextAlign::Left,
    );
    if !slot.specs.is_empty() && slot.rect.w >= COMPACT_HEADER_W {
        painter.draw_text(
            PlotPoint {
                x: slot.rect.right(),
                y,
            },
            &slot.specs,
            metrics::FONT_SIZE_2XS,
            input.overlay.axis_label,
            PlotTextAlign::Right,
        );
    }
}

fn draw_grid(painter: &mut PlotPainter<'_>, input: &RenderFrameInput<'_>, slot: &PlotSlotLayout) {
    if !input.config.show_grid {
        return;
    }
    for fraction in [0.25, 0.5, 0.75] {
        let x = slot.rect.x + fraction * slot.rect.w;
        painter.stroke_line(
            PlotPoint { x, y: slot.rect.y },
            PlotPoint {
                x,
                y: slot.rect.bottom(),
            },
            1.0,
            input.overlay.grid,
        );
        let y = slot.rect.bottom() - fraction * slot.rect.h;
        painter.stroke_line(
            PlotPoint { x: slot.rect.x, y },
            PlotPoint {
                x: slot.rect.right(),
                y,
            },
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

fn draw_axes(painter: &mut PlotPainter<'_>, input: &RenderFrameInput<'_>, slot: &PlotSlotLayout) {
    let narrow = slot.rect.w < NARROW_COLORBAR_HIDE_W;
    let fractions: &[f32] = if narrow {
        &[0.0, 0.5, 1.0]
    } else {
        &[0.0, 0.25, 0.5, 0.75, 1.0]
    };
    for fraction in fractions {
        let (_, y_frac) = input.viewport.screen_to_norm(0.5, *fraction);
        let hz =
            SpectrogramData::y_frac_to_hz(y_frac, input.max_hz.max(1.0), input.config.freq_scale);
        painter.draw_text(
            PlotPoint {
                x: slot.rect.x - 4.0,
                y: slot.rect.bottom() - fraction * slot.rect.h - 5.0,
            },
            &format_hz_axis(hz),
            metrics::FONT_SIZE_2XS,
            input.overlay.axis_label,
            PlotTextAlign::Right,
        );
    }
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
    for fraction in fractions {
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
        painter.draw_text(
            PlotPoint {
                x: slot.rect.x + fraction * slot.rect.w,
                y: slot.rect.bottom() + 2.0,
            },
            &label,
            metrics::FONT_SIZE_2XS,
            input.overlay.axis_label,
            align,
        );
    }
}

fn draw_colorbar(
    painter: &mut PlotPainter<'_>,
    input: &RenderFrameInput<'_>,
    canvas_w: f32,
    canvas_h: f32,
) {
    let Some(texture) = input.colorbar else {
        return;
    };
    let bar = PlotRect {
        x: canvas_w - RIGHT_PAD - COLORBAR_W,
        y: 0.0,
        w: COLORBAR_W,
        h: (canvas_h - X_AXIS_H).max(MIN_PLOT_H),
    };
    painter.draw_image(bar, bar, Arc::clone(texture));
    painter.stroke_rect(bar, 1.0, input.overlay.plot_border);
    let diff = matches!(input.config.compare_layout, CompareLayout::Diff);
    let labels: [(f32, String); 3] = if diff {
        [
            (1.0, "+60".to_owned()),
            (0.5, "0".to_owned()),
            (0.0, "-60".to_owned()),
        ]
    } else {
        [
            (1.0, format!("{}", input.config.ceiling_db)),
            (0.0, format!("{}", input.config.floor_db)),
            (0.5, String::new()),
        ]
    };
    for (fraction, text) in labels {
        if text.is_empty() {
            continue;
        }
        painter.draw_text(
            PlotPoint {
                x: bar.x - 2.0,
                y: bar.bottom() - fraction * bar.h - 5.0,
            },
            &text,
            metrics::FONT_SIZE_2XS,
            input.overlay.axis_label,
            PlotTextAlign::Right,
        );
    }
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
    painter.stroke_dashed_line(
        PlotPoint { x, y: slot.rect.y },
        PlotPoint {
            x,
            y: slot.rect.bottom(),
        },
        1.0,
        CROSSHAIR_DASH,
        CROSSHAIR_DASH,
        input.overlay.crosshair,
    );
    painter.stroke_dashed_line(
        PlotPoint { x: slot.rect.x, y },
        PlotPoint {
            x: slot.rect.right(),
            y,
        },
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
            metrics::FONT_SIZE_2XS,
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

/// One decoded (or decoding) track inside the tab.
pub(crate) struct TrackSlot {
    pub(crate) track_id: i64,
    pub(crate) title: String,
    pub(crate) row: Option<TrackRow>,
    pub(crate) progress: f32,
    pub(crate) cancel: DecodeCancelToken,
    pub(crate) data: Option<Arc<SpectrogramData>>,
    pub(crate) error: Option<String>,
    pub(crate) textures: Vec<Arc<RenderImage>>,
}

impl TrackSlot {
    pub(crate) fn new(track_id: i64, title: String) -> Self {
        Self {
            track_id,
            title,
            row: None,
            progress: 0.0,
            cancel: DecodeCancelToken::new(),
            data: None,
            error: None,
            textures: Vec::new(),
        }
    }

    pub(crate) fn display_title(&self, host: &PluginHost, cx: &App) -> String {
        if let Some(title) = self
            .row
            .as_ref()
            .and_then(|row| row.title.as_deref())
            .filter(|title| !title.is_empty())
        {
            return title.to_owned();
        }
        if let Some(name) = self
            .row
            .as_ref()
            .and_then(|row| std::path::Path::new(&row.path).file_stem())
            .and_then(|name| name.to_str())
        {
            return name.to_owned();
        }
        if !self.title.is_empty() {
            return self.title.clone();
        }
        host.t("spectrogram.untitled", cx)
    }

    pub(crate) fn specs(&self, show_diagnostics: bool, host: &PluginHost, cx: &App) -> String {
        let Some(row) = &self.row else {
            return String::new();
        };
        let mut parts = Vec::new();
        let mut codec = if row.codec.is_empty() {
            row.container.to_uppercase()
        } else {
            row.codec.to_uppercase()
        };
        if let (Some(depth), Some(rate)) = (row.bit_depth, row.sample_rate) {
            codec = format!("{codec} {depth}/{}", format_khz(rate));
        } else if let Some(rate) = row.sample_rate {
            codec = format!("{codec} {}", format_khz(rate));
        }
        if !codec.is_empty() {
            parts.push(codec);
        }
        if let Some(bitrate) = row.bitrate.filter(|value| *value > 0) {
            parts.push(format!("{}k", bitrate / 1000));
        }
        if show_diagnostics && let Some(data) = &self.data {
            if let Some(cutoff) = data.stats().measured_cutoff_hz {
                parts.push(host.t_args(
                    "spectrogram.header.cutoff",
                    &[("khz", &format!("{:.1}", cutoff / 1000.0))],
                    cx,
                ));
            }
            let clips = data.stats().clipped_samples;
            if clips > 0 {
                parts.push(host.t_args(
                    "spectrogram.header.clips",
                    &[("count", &clips.to_string())],
                    cx,
                ));
            }
        }
        let duration = self
            .data
            .as_ref()
            .map_or(row.duration_ms as f64 / 1000.0, |data| {
                data.stats().duration_secs
            });
        if duration > 0.0 {
            parts.push(format_clock(duration));
        }
        parts.join(" · ")
    }
}

fn format_khz(rate: i64) -> String {
    let khz = rate.max(0) as f64 / 1000.0;
    if (khz.fract()).abs() < 0.05 {
        format!("{khz:.0}")
    } else {
        format!("{khz:.1}")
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
}
