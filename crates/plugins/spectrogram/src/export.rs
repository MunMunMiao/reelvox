//! WYSIWYG Spek-style PNG export.
//!
//! Reuses [`crate::colormap`] for the heatmap pixels, then composites a header with the
//! objective specs, crisp axes, cutoff/Nyquist guides, a dB colour ramp and A/B wipe chrome on
//! top. Text is rasterised with `cosmic-text`, which discovers OS fonts on macOS, Linux and
//! Windows, so CJK, Arabic and Cyrillic titles render identically everywhere. No GPUI context
//! and no raw colour literals are involved: every colour comes from `ThemeTokens` overlay
//! tokens (guardrail Rule 9).

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cosmic_text::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping, SwashCache};
use image::{Rgba, RgbaImage};
use rv_audio::{SpectrogramData, SpectrogramFreqScale, SpectrogramTimeAlign};
use rv_core::{ColorThemeId, RgbaColor, SpectrogramOverlayTokens, ThemeTokens};

use crate::colormap::{TextureParams, render_diff_rgba, render_track_rgba};
use crate::state::{
    CompareLayout, SpectrogramConfig, ViewportState, common_duration_sec, common_max_hz,
    effective_channel_mode, resolve_compare_pair,
};

/// Base export width; every diagram is composed at this resolution.
const IMG_WIDTH: u32 = 1600;
/// Height of a single-plot export (`single`, wipe and difference).
const SINGLE_HEIGHT: u32 = 900;
/// Even a huge multi-track export stays within this bound.
const MAX_IMG_HEIGHT: u32 = 4096;
/// Left gutter for frequency labels.
const MARGIN_LEFT: u32 = 96;
/// Right gutter for the dB colour ramp.
const MARGIN_RIGHT: u32 = 104;
/// Bottom gutter for time labels.
const MARGIN_BOTTOM: u32 = 64;
/// Header top padding.
const TOP_PAD: u32 = 20;
/// Header line advance.
const LINE_H: u32 = 26;
/// Minimum plot height below the header.
const MIN_PLOT_H: u32 = 480;
/// Minimum height of one stacked lane.
const LANE_MIN_H: u32 = 180;
/// Minimum height of one side-by-side cell.
const CELL_MIN_H: u32 = 220;
/// Gap between the two side-by-side columns.
const COLUMN_GAP: u32 = 24;
/// dB colour-ramp width.
const COLORBAR_W: u32 = 16;
/// Header title font size.
const TITLE_SIZE: f32 = 26.0;
/// Track spec line font size.
const SPEC_SIZE: f32 = 15.0;
/// Axis tick font size.
const AXIS_SIZE: f32 = 14.0;
/// Dashed guide dash length in pixels.
const DASH: u32 = 8;

/// One track's export metadata and decoded data.
#[derive(Debug, Clone)]
pub(crate) struct ExportTrackMeta {
    pub(crate) title: String,
    pub(crate) specs_line: String,
    pub(crate) data: Arc<SpectrogramData>,
}

/// Makes a safe, bounded default file name from a track's title or base name.
///
/// All path separators, Windows-reserved characters and control characters become `_`, and
/// trailing dots/spaces (which Windows silently strips) are removed.
pub(crate) fn sanitize_export_filename(base: &str) -> String {
    let mut cleaned = String::with_capacity(base.len());
    for ch in base.chars() {
        let illegal =
            ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|');
        cleaned.push(if illegal { '_' } else { ch });
    }
    let mut stem: String = cleaned
        .trim_end_matches(['.', ' '])
        .chars()
        .take(80)
        .collect();
    while stem.ends_with(['.', ' ']) {
        stem.pop();
    }
    if stem.is_empty() {
        stem.push_str("spectrogram");
    }
    format!("{stem}_spectrogram.png")
}

/// Composites the export image for the current viewport.
///
/// When the viewport is zoomed, exactly the visible slice is baked in and the header records
/// `[time · frequency]`, so the PNG matches what the pane shows (WYSIWYG).
pub(crate) fn render_export_png_image(
    tracks: &[ExportTrackMeta],
    config: &SpectrogramConfig,
    viewport: &ViewportState,
    wipe_pos: f32,
    color_theme: ColorThemeId,
    light_theme: bool,
    header_title: &str,
) -> RgbaImage {
    let config = config.sanitized();
    let theme = if light_theme {
        ThemeTokens::light(color_theme)
    } else {
        ThemeTokens::dark(color_theme)
    };
    let track_count = tracks.len();
    let multi = track_count >= 2;
    let layout = if multi {
        config.compare_layout
    } else {
        CompareLayout::Stack
    };
    let is_diff = multi && matches!(layout, CompareLayout::Diff);
    let light_plot = config.is_light_plot(!light_theme, is_diff);
    let overlay = theme.spectrogram_overlay(light_plot);

    let datas: Vec<&SpectrogramData> = tracks.iter().map(|track| track.data.as_ref()).collect();
    let max_hz = common_max_hz(&datas, config.cap_24khz);
    let total = common_duration_sec(&datas);
    let mode = effective_channel_mode(&config, track_count);
    let lane_counts: Vec<usize> = datas
        .iter()
        .map(|data| data.lane_count(mode).max(1))
        .collect();
    let total_lanes = lane_counts.iter().sum::<usize>().max(1);

    let header_h = TOP_PAD + (1 + track_count.min(4)) as u32 * LINE_H + 12;
    let rows = match layout {
        CompareLayout::Stack if multi => total_lanes,
        CompareLayout::SideBySide if multi => track_count.div_ceil(2),
        _ => 1,
    };
    let row_min = match layout {
        CompareLayout::Stack if multi => LANE_MIN_H,
        CompareLayout::SideBySide if multi => CELL_MIN_H,
        _ => MIN_PLOT_H,
    };
    let height = if multi && !matches!(layout, CompareLayout::Wipe | CompareLayout::Diff) {
        (header_h + rows as u32 * row_min + MARGIN_BOTTOM).clamp(SINGLE_HEIGHT, MAX_IMG_HEIGHT)
    } else {
        SINGLE_HEIGHT.max(header_h + MARGIN_BOTTOM + MIN_PLOT_H)
    };
    let plot_top = header_h;
    let plot_h = height.saturating_sub(header_h + MARGIN_BOTTOM).max(1);
    let plot_w = IMG_WIDTH - MARGIN_LEFT - MARGIN_RIGHT;

    let mut canvas = RgbaImage::from_pixel(IMG_WIDTH, height, Rgba(rgba8(overlay.bg)));
    let mut text = TextRenderer::new();

    let normalized_percent = multi && config.time_align == SpectrogramTimeAlign::Normalized;
    let mut title = header_title.to_owned();
    if viewport.is_zoomed() {
        let (f0, f1) = viewport.visible_freq_norm();
        let hz0 = SpectrogramData::y_frac_to_hz(f0, max_hz, config.freq_scale);
        let hz1 = SpectrogramData::y_frac_to_hz(f1, max_hz, config.freq_scale);
        if normalized_percent {
            let (t0, t1) = viewport.visible_time_norm();
            title.push_str(&format!(
                "  [{}–{} · {:.1}–{:.1} kHz]",
                percent_label(t0),
                percent_label(t1),
                hz0 / 1000.0,
                hz1 / 1000.0
            ));
        } else {
            let (t0, t1) = viewport.visible_time_range(total);
            title.push_str(&format!(
                "  [{}–{} · {:.1}–{:.1} kHz]",
                mmss(t0),
                mmss(t1),
                hz0 / 1000.0,
                hz1 / 1000.0
            ));
        }
    }
    text.draw(
        &mut canvas,
        &title,
        MARGIN_LEFT as i32,
        TOP_PAD as i32,
        TITLE_SIZE,
        overlay.axis_label,
        plot_w,
    );
    for (index, track) in tracks.iter().take(4).enumerate() {
        let line = if track.specs_line.is_empty() {
            track.title.clone()
        } else {
            format!("{}  ·  {}", track.title, track.specs_line)
        };
        let y = TOP_PAD + LINE_H * (index as u32 + 1);
        text.draw(
            &mut canvas,
            &line,
            MARGIN_LEFT as i32,
            y as i32,
            SPEC_SIZE,
            theme.fg_2,
            plot_w,
        );
    }

    let t_range = viewport.visible_time_norm();
    let f_range = viewport.visible_freq_norm();
    let mut plot_rects = Vec::new();
    let full_plot = PixelRect {
        x: MARGIN_LEFT,
        y: plot_top,
        w: plot_w,
        h: plot_h,
    };

    if datas.is_empty() {
        plot_rects.push(full_plot);
    } else {
        match layout {
            CompareLayout::Stack if multi => {
                let lane_h = (plot_h / total_lanes as u32).max(1);
                let mut cursor_y = plot_top;
                for (index, data) in datas.iter().enumerate() {
                    for lane in 0..lane_counts[index] {
                        let rect = PixelRect {
                            x: MARGIN_LEFT,
                            y: cursor_y,
                            w: plot_w,
                            h: lane_h,
                        };
                        let params = texture_params(rect, max_hz, total, config, light_theme);
                        let rgba = render_track_rgba(data, mode, lane, &params, t_range, f_range);
                        blit(&mut canvas, &rgba, rect.x, rect.y);
                        plot_rects.push(rect);
                        cursor_y += lane_h;
                    }
                }
            }
            CompareLayout::SideBySide if multi => {
                let cell_w = (plot_w - COLUMN_GAP) / 2;
                let cell_h = (plot_h / rows as u32).max(1);
                for (index, data) in datas.iter().enumerate() {
                    let column = index % 2;
                    let row = index / 2;
                    let cell_x = MARGIN_LEFT + column as u32 * (cell_w + COLUMN_GAP);
                    let cell_y = plot_top + row as u32 * cell_h;
                    let lanes = lane_counts[index];
                    let lane_h = (cell_h / lanes as u32).max(1);
                    for lane in 0..lanes {
                        let rect = PixelRect {
                            x: cell_x,
                            y: cell_y + lane as u32 * lane_h,
                            w: cell_w,
                            h: lane_h,
                        };
                        let params = texture_params(rect, max_hz, total, config, light_theme);
                        let rgba = render_track_rgba(data, mode, lane, &params, t_range, f_range);
                        blit(&mut canvas, &rgba, rect.x, rect.y);
                        plot_rects.push(rect);
                    }
                }
            }
            CompareLayout::Wipe if multi => {
                let (a_index, b_index) = resolve_compare_pair(&config, track_count);
                let params = texture_params(full_plot, max_hz, total, config, light_theme);
                let track_a = render_track_rgba(datas[a_index], mode, 0, &params, t_range, f_range);
                let track_b = render_track_rgba(datas[b_index], mode, 0, &params, t_range, f_range);
                let split = image_split(full_plot, wipe_pos);
                for y in 0..full_plot.h {
                    for x in 0..full_plot.w {
                        let pixel = if x <= split {
                            *track_a.get_pixel(x, y)
                        } else {
                            *track_b.get_pixel(x, y)
                        };
                        canvas.put_pixel(full_plot.x + x, full_plot.y + y, pixel);
                    }
                }
                plot_rects.push(full_plot);
            }
            CompareLayout::Diff if multi => {
                let (a_index, b_index) = resolve_compare_pair(&config, track_count);
                let params = texture_params(full_plot, max_hz, total, config, light_theme);
                let rgba = render_diff_rgba(
                    datas[a_index],
                    datas[b_index],
                    mode,
                    &params,
                    t_range,
                    f_range,
                );
                blit(&mut canvas, &rgba, full_plot.x, full_plot.y);
                plot_rects.push(full_plot);
            }
            _ => {
                let params = texture_params(full_plot, max_hz, total, config, light_theme);
                let rgba = render_track_rgba(datas[0], mode, 0, &params, t_range, f_range);
                blit(&mut canvas, &rgba, full_plot.x, full_plot.y);
                plot_rects.push(full_plot);
            }
        }
    }

    let (f0, f1) = f_range;
    let mixed_nyquist = mixed_nyquist(datas.as_slice());
    for rect in &plot_rects {
        draw_border(&mut canvas, *rect, overlay.plot_border);
        if config.show_grid {
            draw_grid(&mut canvas, *rect, overlay.grid);
        }
        draw_frequency_axis(
            &mut canvas,
            &mut text,
            *rect,
            f0,
            f1,
            max_hz,
            config.freq_scale,
            overlay.axis_label,
        );
        draw_time_axis(
            &mut canvas,
            &mut text,
            *rect,
            t_range.0,
            t_range.1,
            total,
            normalized_percent,
            overlay.axis_label,
        );
        if config.show_cutoff_guides {
            for cutoff in [16_000.0f32, 20_000.0] {
                if let Some(y) = guide_y(*rect, cutoff, f0, f1, max_hz, config.freq_scale) {
                    dashed_hline(
                        &mut canvas,
                        rect.x + 1,
                        rect.right() - 1,
                        y,
                        overlay.cutoff_guide,
                    );
                }
            }
        }
        if let Some(y) = mixed_nyquist
            .and_then(|nyquist| guide_y(*rect, nyquist, f0, f1, max_hz, config.freq_scale))
        {
            dashed_hline(
                &mut canvas,
                rect.x + 1,
                rect.right() - 1,
                y,
                overlay.nyquist_guide,
            );
        }
    }

    draw_colorbar(
        &mut canvas,
        &mut text,
        plot_top,
        plot_h,
        &config,
        is_diff,
        light_plot,
        overlay.axis_label,
    );
    if multi && matches!(layout, CompareLayout::Wipe) {
        draw_wipe_chrome(&mut canvas, &mut text, full_plot, wipe_pos, &overlay);
    }

    canvas
}

/// Encodes an RGBA image as PNG bytes.
pub(crate) fn encode_png_bytes(image: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut cursor = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image.clone())
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|error| format!("failed to encode PNG: {error}"))?;
    Ok(cursor.into_inner())
}

/// Writes PNG bytes atomically: same-directory temp file, then rename over the target.
pub(crate) fn write_png_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("spectrogram.png");
    let token = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp = parent.join(format!(
        ".{file_name}.{}.{token}.{nanos}.tmp",
        std::process::id()
    ));

    std::fs::write(&temp, bytes).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        format!("failed to write PNG temp file: {error}")
    })?;
    std::fs::rename(&temp, path).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        format!("failed to finalize PNG: {error}")
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PixelRect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

impl PixelRect {
    fn right(self) -> u32 {
        self.x + self.w
    }

    fn bottom(self) -> u32 {
        self.y + self.h
    }
}

fn texture_params(
    rect: PixelRect,
    max_hz: f32,
    total: f64,
    config: SpectrogramConfig,
    light_theme: bool,
) -> TextureParams {
    TextureParams {
        width: rect.w,
        height: rect.h,
        max_hz,
        total_duration_sec: (total > 0.0).then_some(total),
        expected_track_duration_sec: None,
        config,
        light_theme,
    }
}

fn image_split(rect: PixelRect, wipe_pos: f32) -> u32 {
    let frac = if wipe_pos.is_finite() {
        wipe_pos.clamp(0.0, 1.0)
    } else {
        0.5
    };
    (frac * rect.w.saturating_sub(1) as f32).round() as u32
}

fn mixed_nyquist(datas: &[&SpectrogramData]) -> Option<f32> {
    if datas.len() < 2 {
        return None;
    }
    let mut min = f32::INFINITY;
    let mut max = 0.0f32;
    for data in datas {
        let nyquist = data.nyquist_hz();
        if nyquist.is_finite() {
            min = min.min(nyquist);
            max = max.max(nyquist);
        }
    }
    (max - min > 1.0 && min.is_finite()).then_some(min)
}

fn guide_y(
    rect: PixelRect,
    hz: f32,
    f0: f32,
    f1: f32,
    max_hz: f32,
    scale: SpectrogramFreqScale,
) -> Option<u32> {
    if rect.h == 0 || !hz.is_finite() || hz <= 0.0 || hz > max_hz {
        return None;
    }
    if !f0.is_finite() || !f1.is_finite() {
        return None;
    }
    let span = f1 - f0;
    if span <= 1.0e-6 {
        return None;
    }
    let frac = SpectrogramData::hz_to_y_frac(hz, max_hz, scale);
    if !(f0..=f1).contains(&frac) {
        return None;
    }
    let norm = ((frac - f0) / span).clamp(0.0, 1.0);
    let max_y = rect.bottom().saturating_sub(1);
    let y = rect.y as f32 + (1.0 - norm) * rect.h.saturating_sub(1) as f32;
    let y = y.round().clamp(rect.y as f32, max_y as f32) as u32;
    Some(y)
}

fn draw_border(canvas: &mut RgbaImage, rect: PixelRect, color: RgbaColor) {
    let rgba = rgba8(color);
    let bottom = rect.bottom().saturating_sub(1);
    let right = rect.right().saturating_sub(1);
    for x in rect.x..=right {
        blend_at(canvas, x as i32, rect.y as i32, rgba);
        blend_at(canvas, x as i32, bottom as i32, rgba);
    }
    for y in rect.y..=bottom {
        blend_at(canvas, rect.x as i32, y as i32, rgba);
        blend_at(canvas, right as i32, y as i32, rgba);
    }
}

fn draw_grid(canvas: &mut RgbaImage, rect: PixelRect, color: RgbaColor) {
    let rgba = rgba8(color);
    for step in 1..6u32 {
        let x = rect.x + rect.w * step / 6;
        for y in rect.y + 1..rect.bottom() - 1 {
            blend_at(canvas, x as i32, y as i32, rgba);
        }
    }
    for step in 1..5u32 {
        let y = rect.y + rect.h * step / 5;
        for x in rect.x + 1..rect.right() - 1 {
            blend_at(canvas, x as i32, y as i32, rgba);
        }
    }
}

fn draw_time_axis(
    canvas: &mut RgbaImage,
    text: &mut TextRenderer,
    rect: PixelRect,
    t0: f32,
    t1: f32,
    total: f64,
    normalized_percent: bool,
    color: RgbaColor,
) {
    let span = (t1 - t0).max(1.0e-6);
    for step in 0..=6u32 {
        let fraction = t0 + span * step as f32 / 6.0;
        let x = rect.x + rect.w * step / 6;
        let label = if normalized_percent {
            percent_label(fraction)
        } else {
            let seconds = f64::from(fraction) * total;
            mmss(seconds)
        };
        text.draw(
            canvas,
            &label,
            x.saturating_sub(18) as i32,
            rect.bottom() as i32 + 6,
            AXIS_SIZE,
            color,
            48,
        );
    }
}

fn draw_frequency_axis(
    canvas: &mut RgbaImage,
    text: &mut TextRenderer,
    rect: PixelRect,
    f0: f32,
    f1: f32,
    max_hz: f32,
    scale: SpectrogramFreqScale,
    color: RgbaColor,
) {
    let span = (f1 - f0).max(1.0e-6);
    for step in 0..=4u32 {
        let fraction = f0 + span * step as f32 / 4.0;
        let hz = SpectrogramData::y_frac_to_hz(fraction, max_hz, scale);
        let y = rect.y as f32 + (1.0 - (fraction - f0) / span) * rect.h as f32;
        text.draw(
            canvas,
            &freq_label(hz),
            4,
            y.round() as i32 - 8,
            AXIS_SIZE,
            color,
            MARGIN_LEFT - 12,
        );
    }
}

fn draw_colorbar(
    canvas: &mut RgbaImage,
    text: &mut TextRenderer,
    top: u32,
    height: u32,
    config: &SpectrogramConfig,
    is_diff: bool,
    light_plot: bool,
    label_color: RgbaColor,
) {
    let x = IMG_WIDTH - MARGIN_RIGHT + 24;
    let rows = height.max(2);
    let floor = config.floor_db as f32;
    let ceiling = config.ceiling_db as f32;
    for row in 0..rows {
        // Row 0 is the top of the bar.
        let t = 1.0 - row as f32 / (rows.saturating_sub(1).max(1)) as f32;
        let [r, g, b] = if is_diff {
            rv_core::spectrogram_diff_rgb(t)
        } else {
            rv_core::spectrogram_palette_rgb(config.palette, t, light_plot)
        };
        for dx in 0..COLORBAR_W {
            blend_at(canvas, (x + dx) as i32, (top + row) as i32, [r, g, b, 255]);
        }
    }
    let labels: [(String, u32); 3] = if is_diff {
        [
            ("+60".to_owned(), top),
            ("0".to_owned(), top + height / 2),
            ("−60".to_owned(), top + height - 1),
        ]
    } else {
        [
            (format!("{ceiling:.0}"), top),
            (format!("{:.0}", (floor + ceiling) / 2.0), top + height / 2),
            (format!("{floor:.0}"), top + height - 1),
        ]
    };
    for (label, y) in &labels {
        text.draw(
            canvas,
            label,
            (x + COLORBAR_W + 6) as i32,
            *y as i32 - 8,
            AXIS_SIZE,
            label_color,
            MARGIN_RIGHT - COLORBAR_W - 10,
        );
    }
}

fn draw_wipe_chrome(
    canvas: &mut RgbaImage,
    text: &mut TextRenderer,
    rect: PixelRect,
    wipe_pos: f32,
    overlay: &SpectrogramOverlayTokens,
) {
    let split = rect.x + image_split(rect, wipe_pos);
    let line = rgba8(overlay.wipe_line);
    for y in rect.y + 1..rect.bottom() - 1 {
        blend_at(canvas, split as i32, y as i32, line);
    }
    let handle_h = 36;
    let handle_y = rect.y + rect.h / 2 - handle_h / 2;
    fill_rect(
        canvas,
        PixelRect {
            x: split.saturating_sub(3),
            y: handle_y,
            w: 6,
            h: handle_h,
        },
        overlay.wipe_handle_bg,
    );
    draw_badge(canvas, text, rect.x + 8, rect.y + 8, "A", overlay);
    draw_badge(canvas, text, rect.right() - 34, rect.y + 8, "B", overlay);
}

fn draw_badge(
    canvas: &mut RgbaImage,
    text: &mut TextRenderer,
    x: u32,
    y: u32,
    label: &str,
    overlay: &SpectrogramOverlayTokens,
) {
    fill_rect(canvas, PixelRect { x, y, w: 26, h: 22 }, overlay.badge_bg);
    text.draw(
        canvas,
        label,
        (x + 6) as i32,
        (y + 2) as i32,
        SPEC_SIZE,
        overlay.badge_fg,
        22,
    );
}

fn dashed_hline(canvas: &mut RgbaImage, x0: u32, x1: u32, y: u32, color: RgbaColor) {
    let rgba = rgba8(color);
    let mut x = x0;
    while x < x1 {
        for offset in 0..DASH {
            if x + offset >= x1 {
                break;
            }
            blend_at(canvas, (x + offset) as i32, y as i32, rgba);
        }
        x += DASH * 2;
    }
}

fn fill_rect(canvas: &mut RgbaImage, rect: PixelRect, color: RgbaColor) {
    let rgba = rgba8(color);
    for y in rect.y..rect.bottom() {
        for x in rect.x..rect.right() {
            blend_at(canvas, x as i32, y as i32, rgba);
        }
    }
}

fn blit(canvas: &mut RgbaImage, source: &RgbaImage, x0: u32, y0: u32) {
    for (x, y, pixel) in source.enumerate_pixels() {
        canvas.put_pixel(x0 + x, y0 + y, *pixel);
    }
}

fn rgba8(color: RgbaColor) -> [u8; 4] {
    let alpha = (color.a.clamp(0.0, 1.0) * 255.0).round() as u8;
    [color.r, color.g, color.b, alpha]
}

fn blend_at(canvas: &mut RgbaImage, x: i32, y: i32, rgba: [u8; 4]) {
    if x < 0 || y < 0 {
        return;
    }
    let (x, y) = (x as u32, y as u32);
    if x >= canvas.width() || y >= canvas.height() {
        return;
    }
    let alpha = u32::from(rgba[3]);
    if alpha == 0 {
        return;
    }
    if alpha == 255 {
        canvas.put_pixel(x, y, Rgba(rgba));
        return;
    }
    let destination = *canvas.get_pixel(x, y);
    let inverse = 255 - alpha;
    let mix = |source: u8, base: u8| {
        ((u32::from(source) * alpha + u32::from(base) * inverse) / 255) as u8
    };
    canvas.put_pixel(
        x,
        y,
        Rgba([
            mix(rgba[0], destination[0]),
            mix(rgba[1], destination[1]),
            mix(rgba[2], destination[2]),
            255,
        ]),
    );
}

fn mmss(seconds: f64) -> String {
    let total = if seconds.is_finite() && seconds > 0.0 {
        seconds
    } else {
        0.0
    };
    let whole = total as u64;
    format!("{}:{:02}", whole / 60, whole % 60)
}

fn percent_label(fraction: f32) -> String {
    let pct = if fraction.is_finite() {
        (fraction.clamp(0.0, 1.0) * 100.0).round() as u32
    } else {
        0
    };
    format!("{pct}%")
}

fn freq_label(hz: f32) -> String {
    if !hz.is_finite() || hz <= 0.0 {
        "0".to_owned()
    } else if hz >= 1000.0 {
        format!("{:.0}k", hz / 1000.0)
    } else {
        format!("{hz:.0}")
    }
}

fn cosmic_color(color: RgbaColor) -> cosmic_text::Color {
    let alpha = (color.a.clamp(0.0, 1.0) * 255.0).round() as u8;
    cosmic_text::Color(u32::from_be_bytes([alpha, color.r, color.g, color.b]))
}

/// Lazily built `cosmic-text` pipeline for anti-aliased Unicode/CJK/RTL text.
struct TextRenderer {
    font_system: FontSystem,
    cache: SwashCache,
}

impl TextRenderer {
    fn new() -> Self {
        Self {
            font_system: FontSystem::new(),
            cache: SwashCache::new(),
        }
    }

    fn draw(
        &mut self,
        canvas: &mut RgbaImage,
        content: &str,
        x: i32,
        y: i32,
        size: f32,
        color: RgbaColor,
        max_width: u32,
    ) {
        if content.is_empty() || max_width == 0 {
            return;
        }
        let attrs = Attrs::new().family(Family::SansSerif);
        let metrics = Metrics::new(size.max(1.0), (size * 1.3).max(1.0));
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        buffer.set_size(Some(max_width as f32), None);
        buffer.set_text(content, &attrs, Shaping::Advanced, None);

        let base = cosmic_color(color);
        let width = canvas.width() as i32;
        let height = canvas.height() as i32;
        buffer.draw(
            &mut self.font_system,
            &mut self.cache,
            base,
            |glyph_x, glyph_y, glyph_w, glyph_h, pixel| {
                let [r, g, b, a] = pixel.as_rgba();
                if a == 0 {
                    return;
                }
                let start_x = x + glyph_x;
                let start_y = y + glyph_y;
                for offset_y in 0..glyph_h.max(1) as i32 {
                    for offset_x in 0..glyph_w.max(1) as i32 {
                        let px = start_x + offset_x;
                        let py = start_y + offset_y;
                        if px < 0 || py < 0 || px >= width || py >= height {
                            continue;
                        }
                        blend_at(canvas, px, py, [r, g, b, a]);
                    }
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_audio::{WindowKind, compute_spectrogram_from_pcm};

    fn tone_track(seconds: f64) -> Arc<SpectrogramData> {
        let sample_rate = 44_100u32;
        let frames = (f64::from(sample_rate) * seconds) as usize;
        let mut samples = vec![0.0f32; frames];
        for (index, sample) in samples.iter_mut().enumerate() {
            let time = index as f32 / sample_rate as f32;
            *sample = (std::f32::consts::TAU * 1_000.0 * time).sin() * 0.35
                + (std::f32::consts::TAU * 12_000.0 * time).sin() * 0.1;
        }
        Arc::new(compute_spectrogram_from_pcm(
            &samples,
            sample_rate,
            1,
            2048,
            WindowKind::Hann,
            512,
        ))
    }

    #[test]
    fn export_png_sanitizes_filename_renders_cjk_and_respects_zoomed_viewport() {
        assert_eq!(
            sanitize_export_filename("a/b:c*?.flac"),
            "a_b_c__.flac_spectrogram.png"
        );
        assert_eq!(
            sanitize_export_filename("   "),
            "spectrogram_spectrogram.png"
        );
        let long = "x".repeat(200);
        assert!(sanitize_export_filename(&long).chars().count() <= 80 + 16);

        let tracks = vec![ExportTrackMeta {
            title: "夜曲 · 频谱对比".to_owned(),
            specs_line: "FLAC 24/48 · 1624k · ~23.8 kHz".to_owned(),
            data: tone_track(1.0),
        }];
        let config = SpectrogramConfig::default();
        let viewport = ViewportState::default();
        let image = render_export_png_image(
            &tracks,
            &config,
            &viewport,
            0.5,
            ColorThemeId::StudioStone,
            false,
            "夜曲 · 频谱对比",
        );
        assert_eq!((image.width(), image.height()), (1600, 900));

        let mut distinct = std::collections::HashSet::new();
        for y in (110..800).step_by(23) {
            for x in (100..1400).step_by(29) {
                let pixel = image.get_pixel(x, y);
                distinct.insert([pixel[0], pixel[1], pixel[2], pixel[3]]);
            }
        }
        assert!(
            distinct.len() > 8,
            "the exported heatmap must not be one flat colour"
        );

        let blank = render_export_png_image(
            &tracks,
            &config,
            &viewport,
            0.5,
            ColorThemeId::StudioStone,
            false,
            "",
        );
        let mut header_diff = 0usize;
        for y in 0..60 {
            for x in MARGIN_LEFT..1500 {
                if image.get_pixel(x, y) != blank.get_pixel(x, y) {
                    header_diff += 1;
                }
            }
        }
        assert!(
            header_diff > 200,
            "the CJK header title must paint pixels, diff={header_diff}"
        );

        let mut zoomed = ViewportState::default();
        zoomed.zoom_time_at(0.5, 4.0);
        zoomed.zoom_freq_at(0.5, 2.0);
        assert!(zoomed.is_zoomed());
        let zoom_image = render_export_png_image(
            &tracks,
            &config,
            &zoomed,
            0.5,
            ColorThemeId::StudioStone,
            false,
            "夜曲 · 频谱对比",
        );
        assert_ne!(
            zoom_image.as_raw(),
            image.as_raw(),
            "a zoomed viewport must change the exported heatmap and axes"
        );

        let bytes = encode_png_bytes(&image).expect("encode PNG");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let decoded = image::load_from_memory(&bytes).expect("decode PNG");
        assert_eq!((decoded.width(), decoded.height()), (1600, 900));

        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("out.png");
        write_png_atomic(&path, &bytes).expect("atomic write");
        assert_eq!(std::fs::read(&path).expect("read back"), bytes);
    }

    #[test]
    fn guide_y_normalizes_within_zoomed_frequency_window() {
        let rect = PixelRect {
            x: 100,
            y: 200,
            w: 1000,
            h: 301,
        };
        let max_hz = 24_000.0;

        // Unzoomed linear 16 kHz = 2/3 up -> 1/3 down from rect.y (200 + 100 = 300).
        assert_eq!(
            guide_y(
                rect,
                16_000.0,
                0.0,
                1.0,
                max_hz,
                SpectrogramFreqScale::Linear
            ),
            Some(300)
        );
        // Vertically zoomed into top half (0.5..=1.0, i.e. 12..=24 kHz):
        // 16 kHz is 1/3 up from bottom of zoomed window -> 2/3 down from rect.y (200 + 200 = 400).
        assert_eq!(
            guide_y(
                rect,
                16_000.0,
                0.5,
                1.0,
                max_hz,
                SpectrogramFreqScale::Linear
            ),
            Some(400)
        );
        // 20 kHz is 2/3 up from bottom of zoomed window -> 1/3 down from rect.y (200 + 100 = 300).
        assert_eq!(
            guide_y(
                rect,
                20_000.0,
                0.5,
                1.0,
                max_hz,
                SpectrogramFreqScale::Linear
            ),
            Some(300)
        );
        // Out-of-window frequencies return None.
        assert_eq!(
            guide_y(
                rect,
                16_000.0,
                0.0,
                0.5,
                max_hz,
                SpectrogramFreqScale::Linear
            ),
            None
        );

        // Log and Mel scales normalize identically into any sub-window.
        for scale in [SpectrogramFreqScale::Log, SpectrogramFreqScale::Mel] {
            let frac = SpectrogramData::hz_to_y_frac(16_000.0, max_hz, scale);
            let f0 = (frac - 0.1).max(0.0);
            let f1 = (frac + 0.1).min(1.0);
            let expected_norm = (frac - f0) / (f1 - f0);
            let expected_y = (rect.y as f32 + (1.0 - expected_norm) * 300.0).round() as u32;
            assert_eq!(
                guide_y(rect, 16_000.0, f0, f1, max_hz, scale),
                Some(expected_y)
            );
        }

        // Degenerate rects or frequency spans never panic.
        let zero_h = PixelRect { h: 0, ..rect };
        assert_eq!(
            guide_y(
                zero_h,
                16_000.0,
                0.0,
                1.0,
                max_hz,
                SpectrogramFreqScale::Linear
            ),
            None
        );
        assert_eq!(
            guide_y(
                rect,
                16_000.0,
                0.5,
                0.5,
                max_hz,
                SpectrogramFreqScale::Linear
            ),
            None
        );
        assert_eq!(
            guide_y(
                rect,
                16_000.0,
                0.8,
                0.2,
                max_hz,
                SpectrogramFreqScale::Linear
            ),
            None
        );
    }

    #[test]
    fn export_zoomed_cutoff_guide_lands_on_normalized_row() {
        let sample_rate = 48_000u32;
        let frames = sample_rate as usize;
        let samples = vec![0.0f32; frames];
        let data = Arc::new(compute_spectrogram_from_pcm(
            &samples,
            sample_rate,
            1,
            2048,
            WindowKind::Hann,
            128,
        ));
        let tracks = vec![ExportTrackMeta {
            title: "Zoom guide".to_owned(),
            specs_line: String::new(),
            data,
        }];
        let viewport = ViewportState {
            freq_zoom: 2.0,
            freq_pan: 0.5,
            ..ViewportState::default()
        };
        let with_guides = SpectrogramConfig {
            show_grid: false,
            show_cutoff_guides: true,
            ..SpectrogramConfig::default()
        };
        let without_guides = SpectrogramConfig {
            show_cutoff_guides: false,
            ..with_guides
        };
        let a = render_export_png_image(
            &tracks,
            &with_guides,
            &viewport,
            0.5,
            ColorThemeId::StudioStone,
            false,
            "Zoom",
        );
        let b = render_export_png_image(
            &tracks,
            &without_guides,
            &viewport,
            0.5,
            ColorThemeId::StudioStone,
            false,
            "Zoom",
        );

        let header_h = TOP_PAD + 2 * LINE_H + 12;
        let plot_h = a.height().saturating_sub(header_h + MARGIN_BOTTOM).max(1);
        let rect = PixelRect {
            x: MARGIN_LEFT,
            y: header_h,
            w: IMG_WIDTH - MARGIN_LEFT - MARGIN_RIGHT,
            h: plot_h,
        };
        let y_16k = guide_y(
            rect,
            16_000.0,
            0.5,
            1.0,
            24_000.0,
            SpectrogramFreqScale::Linear,
        )
        .expect("16 kHz guide in top half");
        let y_20k = guide_y(
            rect,
            20_000.0,
            0.5,
            1.0,
            24_000.0,
            SpectrogramFreqScale::Linear,
        )
        .expect("20 kHz guide in top half");

        let diff_rows: Vec<u32> = (rect.y..rect.bottom())
            .filter(|&y| {
                (rect.x + 1..rect.right() - 1).any(|x| a.get_pixel(x, y) != b.get_pixel(x, y))
            })
            .collect();
        assert_eq!(
            diff_rows,
            vec![y_20k, y_16k],
            "cutoff guides must paint strictly at the normalized 20 kHz and 16 kHz rows"
        );
    }

    #[test]
    fn export_png_respects_active_color_theme() {
        let tracks = vec![ExportTrackMeta {
            title: "Theme test".to_owned(),
            specs_line: String::new(),
            data: tone_track(0.5),
        }];
        let config = SpectrogramConfig::default();
        let viewport = ViewportState::default();
        let stone = render_export_png_image(
            &tracks,
            &config,
            &viewport,
            0.5,
            ColorThemeId::StudioStone,
            false,
            "Theme test",
        );
        let fjord = render_export_png_image(
            &tracks,
            &config,
            &viewport,
            0.5,
            ColorThemeId::NordicFjord,
            false,
            "Theme test",
        );
        let expected_stone = rgba8(ThemeTokens::dark(ColorThemeId::StudioStone).bg);
        let expected_fjord = rgba8(ThemeTokens::dark(ColorThemeId::NordicFjord).bg);
        assert_eq!(stone.get_pixel(0, 0).0, expected_stone);
        assert_eq!(fjord.get_pixel(0, 0).0, expected_fjord);
        assert_ne!(stone.get_pixel(0, 0), fjord.get_pixel(0, 0));
    }
}
