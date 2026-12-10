//! Heatmap rasterisation: dB grids to RGBA images and GPUI GPU textures.
//!
//! A separable `(col_for_x, bin_for_y)` index map and `16,001`-entry `0.01 dB` LUTs feed both
//! the live GPU texture (`build_track_textures` / `build_diff_texture`, writing BGRA directly for
//! Metal/WGPU with zero second-pass channel swap) and the WYSIWYG PNG exporter (RGBA).
//! Rendering is pure: no GPUI context, no filesystem, no audio decoding.

use std::sync::{Arc, OnceLock};

use gpui_kit::RenderImage;
use image::RgbaImage;
use rv_audio::{
    SpectrogramChannelMode, SpectrogramData, SpectrogramFreqScale, SpectrogramTimeAlign,
};
use rv_core::{SpectrogramPaletteChoice, spectrogram_diff_rgb, spectrogram_palette_rgb};

use crate::state::SpectrogramConfig;

const DB_MIN_I16: i32 = -16_000;
const DB_LUT_LEN: usize = 16_001;
const DIFF_LUT_LEN: usize = 12_001;

/// Geometry, scale, and palette configuration key for incremental lane buffer reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LaneRasterKey {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) max_hz_bits: u32,
    pub(crate) total_duration_bits: u64,
    pub(crate) expected_duration_bits: u64,
    pub(crate) palette: SpectrogramPaletteChoice,
    pub(crate) floor_db: i32,
    pub(crate) ceiling_db: i32,
    pub(crate) freq_scale: SpectrogramFreqScale,
    pub(crate) channel_mode: SpectrogramChannelMode,
    pub(crate) time_align: SpectrogramTimeAlign,
    pub(crate) light_theme: bool,
    pub(crate) freq_bins: usize,
    pub(crate) sample_rate: u32,
    pub(crate) grid_count: usize,
}

impl LaneRasterKey {
    fn from_params(
        data: &SpectrogramData,
        mode: SpectrogramChannelMode,
        params: &TextureParams,
        width: u32,
        height: u32,
    ) -> Self {
        Self {
            width,
            height,
            max_hz_bits: norm_f32_bits(params.max_hz),
            total_duration_bits: opt_f64_bits(params.total_duration_sec),
            expected_duration_bits: opt_f64_bits(params.expected_track_duration_sec),
            palette: params.config.palette,
            floor_db: params.config.floor_db,
            ceiling_db: params.config.ceiling_db,
            freq_scale: params.config.freq_scale,
            channel_mode: mode,
            time_align: params.config.time_align,
            light_theme: params.light_theme,
            freq_bins: data.freq_bins(),
            sample_rate: data.stats().sample_rate,
            grid_count: data.physical_grids().len(),
        }
    }
}

/// Reusable per-lane BGRA pixel buffer and incremental X-strip state.
#[derive(Debug, Clone)]
pub(crate) struct LaneBuffer {
    pub(crate) bgra: Vec<u8>,
    pub(crate) painted_cols: usize,
    pub(crate) painted_px_end: u32,
    pub(crate) painted_total_frames: u64,
    pub(crate) prev_col_for_x: Vec<Option<usize>>,
    pub(crate) key: LaneRasterKey,
}

fn norm_f32_bits(value: f32) -> u32 {
    if value == 0.0 {
        0.0_f32.to_bits()
    } else {
        value.to_bits()
    }
}

fn opt_f64_bits(value: Option<f64>) -> u64 {
    match value {
        Some(v) if v.is_finite() => {
            if v == 0.0 {
                0.0_f64.to_bits()
            } else {
                v.to_bits()
            }
        }
        _ => u64::MAX,
    }
}

/// One texture's geometry and colour mapping.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TextureParams {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Shared vertical-axis ceiling in Hz.
    pub(crate) max_hz: f32,
    /// Shared horizontal-axis length in seconds, for `Seconds` or comparison alignment.
    pub(crate) total_duration_sec: Option<f64>,
    /// Full expected track duration when rasterising a partial progressive snapshot so both
    /// `Seconds` and `Normalized` sweep left-to-right without stretching partial audio.
    pub(crate) expected_track_duration_sec: Option<f64>,
    pub(crate) config: SpectrogramConfig,
    /// Whether the host theme is light (only affects the `Mono` palette).
    pub(crate) light_theme: bool,
}

fn linear_power_lut() -> &'static [f32; DB_LUT_LEN] {
    static LUT: OnceLock<Box<[f32; DB_LUT_LEN]>> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = Vec::with_capacity(DB_LUT_LEN);
        for idx in 0..DB_LUT_LEN {
            let db = f64::from(idx as i32 + DB_MIN_I16) * 0.01;
            table.push(10.0f64.powf(db / 10.0) as f32);
        }
        table
            .into_boxed_slice()
            .try_into()
            .expect("16001 linear-power LUT entries")
    })
}

#[inline]
fn db_lut_index(quantized: i16) -> usize {
    (i32::from(quantized).clamp(DB_MIN_I16, 0) - DB_MIN_I16) as usize
}

#[inline]
fn to_pixel(rgb: [u8; 3], bgra: bool) -> [u8; 4] {
    if bgra {
        [rgb[2], rgb[1], rgb[0], 255]
    } else {
        [rgb[0], rgb[1], rgb[2], 255]
    }
}

fn build_palette_lut(params: &TextureParams, bgra: bool) -> (Vec<[u8; 4]>, [u8; 4]) {
    let floor = params.config.floor_db as f32;
    let ceiling = params.config.ceiling_db as f32;
    let span = (ceiling - floor).max(1.0);
    let inv_span = 1.0 / span;
    let palette = params.config.palette;
    let light = params.light_theme;
    let floor_px = to_pixel(spectrogram_palette_rgb(palette, 0.0, light), bgra);
    let mut lut = Vec::with_capacity(DB_LUT_LEN);
    for idx in 0..DB_LUT_LEN {
        let db = (idx as i32 + DB_MIN_I16) as f32 * 0.01;
        let norm = ((db - floor) * inv_span).clamp(0.0, 1.0);
        lut.push(to_pixel(
            spectrogram_palette_rgb(palette, norm, light),
            bgra,
        ));
    }
    (lut, floor_px)
}

fn build_diff_lut(bgra: bool) -> Vec<[u8; 4]> {
    let mut lut = Vec::with_capacity(DIFF_LUT_LEN);
    for idx in 0..DIFF_LUT_LEN {
        let delta = (idx as i32 - 6_000) as f32 * 0.01;
        let norm = ((delta + 60.0) / 120.0).clamp(0.0, 1.0);
        lut.push(to_pixel(spectrogram_diff_rgb(norm), bgra));
    }
    lut
}

fn compute_col_for_x(
    data: &SpectrogramData,
    width: u32,
    params: &TextureParams,
    t_range: (f32, f32),
) -> Vec<Option<usize>> {
    let columns = data.columns();
    let mut out = vec![None; width as usize];
    if columns == 0 || data.freq_bins() == 0 {
        return out;
    }
    let denom_x = width.saturating_sub(1).max(1) as f32;
    let duration = data.stats().duration_secs.max(0.0);
    let max_col = (columns - 1) as f64;
    let cols_f64 = columns as f64;

    match params.config.time_align {
        SpectrogramTimeAlign::Seconds => {
            let total = resolve_total(data, params);
            for (px, slot) in out.iter_mut().enumerate() {
                let t_norm = lerp(t_range.0, t_range.1, px as f32 / denom_x);
                let time_sec = f64::from(t_norm) * total;
                if !time_sec.is_finite() || time_sec < 0.0 || time_sec > duration {
                    continue;
                }
                let frac = if duration > 0.0 {
                    time_sec / duration
                } else {
                    0.0
                };
                *slot = Some((frac * cols_f64).floor().clamp(0.0, max_col) as usize);
            }
        }
        SpectrogramTimeAlign::Normalized => {
            let partial_expected = params
                .expected_track_duration_sec
                .filter(|value| value.is_finite() && *value > duration);
            if let Some(expected) = partial_expected {
                for (px, slot) in out.iter_mut().enumerate() {
                    let t_norm = lerp(t_range.0, t_range.1, px as f32 / denom_x);
                    let time_sec = f64::from(t_norm) * expected;
                    if !time_sec.is_finite() || time_sec < 0.0 || time_sec > duration {
                        continue;
                    }
                    let frac = if duration > 0.0 {
                        time_sec / duration
                    } else {
                        0.0
                    };
                    *slot = Some((frac * cols_f64).floor().clamp(0.0, max_col) as usize);
                }
            } else {
                let total = resolve_total(data, params);
                for (px, slot) in out.iter_mut().enumerate() {
                    let t_norm = lerp(t_range.0, t_range.1, px as f32 / denom_x);
                    let time_sec = f64::from(t_norm) * total;
                    let frac = if total > 0.0 {
                        if !time_sec.is_finite() || time_sec < 0.0 || time_sec > total {
                            continue;
                        }
                        time_sec / total
                    } else {
                        if !time_sec.is_finite() || time_sec < 0.0 || time_sec > duration {
                            continue;
                        }
                        if duration > 0.0 {
                            time_sec / duration
                        } else {
                            0.0
                        }
                    };
                    *slot = Some((frac * cols_f64).floor().clamp(0.0, max_col) as usize);
                }
            }
        }
    }
    out
}

fn compute_bin_for_y(
    data: &SpectrogramData,
    height: u32,
    params: &TextureParams,
    f_range: (f32, f32),
) -> Vec<Option<usize>> {
    let freq_bins = data.freq_bins();
    let mut out = vec![None; height as usize];
    if data.columns() == 0 || freq_bins == 0 {
        return out;
    }
    let nyquist = data.nyquist_hz();
    let max_bin = (freq_bins - 1) as f32;
    let denom_y = height.saturating_sub(1).max(1) as f32;
    for (py, slot) in out.iter_mut().enumerate() {
        let y_frac = lerp(f_range.1, f_range.0, py as f32 / denom_y);
        let hz = SpectrogramData::y_frac_to_hz(y_frac, params.max_hz, params.config.freq_scale);
        if !hz.is_finite() || hz < 0.0 || hz > nyquist {
            continue;
        }
        let bin = if nyquist > 0.0 {
            ((hz / nyquist) * max_bin).round()
        } else {
            0.0
        };
        *slot = Some(bin.clamp(0.0, max_bin) as usize);
    }
    out
}

enum LaneSource<'a> {
    Single(&'a [i16]),
    Combined(&'a [Vec<i16>]),
    ConstantFloorDb,
    None,
}

fn lane_source<'a>(
    data: &'a SpectrogramData,
    mode: SpectrogramChannelMode,
    lane: usize,
) -> LaneSource<'a> {
    let grids = data.physical_grids();
    match mode {
        SpectrogramChannelMode::Combined => match grids {
            [] => LaneSource::None,
            [only] => LaneSource::Single(only),
            many => LaneSource::Combined(many),
        },
        SpectrogramChannelMode::SplitChannels => grids
            .get(lane)
            .map_or(LaneSource::None, |g| LaneSource::Single(g)),
        SpectrogramChannelMode::Left => grids
            .first()
            .map_or(LaneSource::None, |g| LaneSource::Single(g)),
        SpectrogramChannelMode::Right => grids
            .get(1)
            .or_else(|| grids.first())
            .map_or(LaneSource::None, |g| LaneSource::Single(g)),
        SpectrogramChannelMode::Mid => data
            .mid_grid()
            .or_else(|| grids.first().map(Vec::as_slice))
            .map_or(LaneSource::None, LaneSource::Single),
        SpectrogramChannelMode::Side => data
            .side_grid()
            .map_or(LaneSource::ConstantFloorDb, LaneSource::Single),
    }
}

#[inline]
fn write_row_solid(row: &mut [u8], pixel: [u8; 4]) {
    row.as_chunks_mut::<4>().0.fill(pixel);
}

struct RasterGrid<'a> {
    freq_bins: usize,
    width: u32,
    height: u32,
    col_for_x: &'a [Option<usize>],
    bin_for_y: &'a [Option<usize>],
    lut: &'a [[u8; 4]],
    floor_px: [u8; 4],
}

fn rasterize_lane_range(
    source: LaneSource<'_>,
    grid_map: &RasterGrid<'_>,
    buf: &mut [u8],
    x_start: u32,
    x_end: u32,
) {
    let width = grid_map.width as usize;
    let freq_bins = grid_map.freq_bins;
    let x0 = (x_start as usize).min(width);
    let x1 = (x_end as usize).min(width);
    if x0 >= x1 {
        return;
    }
    let col_slice = &grid_map.col_for_x[x0..x1];
    let byte_x0 = x0 * 4;
    let byte_x1 = x1 * 4;
    let bin_for_y = grid_map.bin_for_y;
    let lut = grid_map.lut;
    let floor_px = grid_map.floor_px;
    let stride = width * 4;

    match source {
        LaneSource::None => {
            for row in buf.chunks_exact_mut(stride) {
                write_row_solid(&mut row[byte_x0..byte_x1], floor_px);
            }
        }
        LaneSource::ConstantFloorDb => {
            let db_floor_px = lut[0];
            for (py, row) in buf.chunks_exact_mut(stride).enumerate() {
                let dst_slice = &mut row[byte_x0..byte_x1];
                if bin_for_y[py].is_none() {
                    write_row_solid(dst_slice, floor_px);
                    continue;
                }
                for (col_opt, dst) in col_slice.iter().zip(dst_slice.as_chunks_mut::<4>().0) {
                    *dst = if col_opt.is_some() {
                        db_floor_px
                    } else {
                        floor_px
                    };
                }
            }
        }
        LaneSource::Single(grid) => {
            for (py, row) in buf.chunks_exact_mut(stride).enumerate() {
                let dst_slice = &mut row[byte_x0..byte_x1];
                let Some(bin) = bin_for_y[py] else {
                    write_row_solid(dst_slice, floor_px);
                    continue;
                };
                for (col_opt, dst) in col_slice.iter().zip(dst_slice.as_chunks_mut::<4>().0) {
                    *dst = match *col_opt {
                        Some(col) => lut[db_lut_index(grid[col * freq_bins + bin])],
                        None => floor_px,
                    };
                }
            }
        }
        LaneSource::Combined(grids) => {
            let power_lut = linear_power_lut();
            let inv_n = 1.0f32 / grids.len() as f32;
            for (py, row) in buf.chunks_exact_mut(stride).enumerate() {
                let dst_slice = &mut row[byte_x0..byte_x1];
                let Some(bin) = bin_for_y[py] else {
                    write_row_solid(dst_slice, floor_px);
                    continue;
                };
                for (col_opt, dst) in col_slice.iter().zip(dst_slice.as_chunks_mut::<4>().0) {
                    *dst = match *col_opt {
                        Some(col) => {
                            let offset = col * freq_bins + bin;
                            let mut power = 0.0f32;
                            for grid in grids {
                                power += power_lut[db_lut_index(grid[offset])];
                            }
                            let mean = power * inv_n;
                            let db_centi = if mean > 1.0e-16 {
                                (1000.0 * mean.log10()).round() as i32
                            } else {
                                DB_MIN_I16
                            };
                            lut[(db_centi.clamp(DB_MIN_I16, 0) - DB_MIN_I16) as usize]
                        }
                        None => floor_px,
                    };
                }
            }
        }
    }
}

fn rasterize_lane_pixels(source: LaneSource<'_>, grid_map: &RasterGrid<'_>) -> RgbaImage {
    let width = grid_map.width;
    let height = grid_map.height;
    let stride = (width as usize) * 4;
    let mut buf = vec![0u8; stride * (height as usize)];
    rasterize_lane_range(source, grid_map, &mut buf, 0, width);
    RgbaImage::from_raw(width, height, buf).expect("rasterizer buffer matches width * height * 4")
}

#[inline]
fn sample_clamped_db(
    source: &LaneSource<'_>,
    col_opt: Option<usize>,
    bin_opt: Option<usize>,
    freq_bins: usize,
    floor: f32,
    ceiling: f32,
    power_lut: &[f32; DB_LUT_LEN],
) -> f32 {
    let (Some(col), Some(bin)) = (col_opt, bin_opt) else {
        return floor;
    };
    let offset = col * freq_bins + bin;
    let db = match source {
        LaneSource::None => return floor,
        LaneSource::ConstantFloorDb => -160.0,
        LaneSource::Single(grid) => f32::from(grid[offset]) * 0.01,
        LaneSource::Combined(grids) => {
            let mut power = 0.0f32;
            for grid in *grids {
                power += power_lut[db_lut_index(grid[offset])];
            }
            let mean = power / grids.len() as f32;
            if mean > 1.0e-16 {
                10.0 * mean.log10()
            } else {
                -160.0
            }
        }
    };
    db.clamp(floor, ceiling)
}

fn rasterize_diff_pixels(
    track_a: &SpectrogramData,
    track_b: &SpectrogramData,
    mode: SpectrogramChannelMode,
    params: &TextureParams,
    t_range: (f32, f32),
    f_range: (f32, f32),
    bgra: bool,
) -> RgbaImage {
    let width = params.width.max(1);
    let height = params.height.max(1);
    let cols_a = compute_col_for_x(track_a, width, params, t_range);
    let bins_a = compute_bin_for_y(track_a, height, params, f_range);
    let cols_b = compute_col_for_x(track_b, width, params, t_range);
    let bins_b = compute_bin_for_y(track_b, height, params, f_range);
    let src_a = lane_source(track_a, mode, 0);
    let src_b = lane_source(track_b, mode, 0);
    let bins_len_a = track_a.freq_bins();
    let bins_len_b = track_b.freq_bins();
    let floor = params.config.floor_db as f32;
    let ceiling = params.config.ceiling_db as f32;
    let power_lut = linear_power_lut();
    let diff_lut = build_diff_lut(bgra);
    let stride = (width as usize) * 4;
    let mut buf = vec![0u8; stride * (height as usize)];

    for (py, row) in buf.chunks_exact_mut(stride).enumerate() {
        let bin_a = bins_a[py];
        let bin_b = bins_b[py];
        if bin_a.is_none() && bin_b.is_none() {
            write_row_solid(row, diff_lut[6_000]);
            continue;
        }
        for (px, dst) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let db_a = sample_clamped_db(
                &src_a, cols_a[px], bin_a, bins_len_a, floor, ceiling, power_lut,
            );
            let db_b = sample_clamped_db(
                &src_b, cols_b[px], bin_b, bins_len_b, floor, ceiling, power_lut,
            );
            let delta = (db_a - db_b).clamp(-60.0, 60.0);
            let idx = ((delta + 60.0) * 100.0).round() as usize;
            *dst = diff_lut[idx.min(DIFF_LUT_LEN - 1)];
        }
    }

    RgbaImage::from_raw(width, height, buf)
        .expect("diff rasterizer buffer matches width * height * 4")
}

/// Renders one lane of `data` over a `(time, frequency)` sub-range of the full track.
///
/// `t_range` and `f_range` are fractions of the whole track; `f_range.0` is the bottom
/// (low frequency) edge. Output row `0` is the top edge (`f_range.1`).
pub(crate) fn render_track_rgba(
    data: &SpectrogramData,
    mode: SpectrogramChannelMode,
    lane: usize,
    params: &TextureParams,
    t_range: (f32, f32),
    f_range: (f32, f32),
) -> RgbaImage {
    let width = params.width.max(1);
    let height = params.height.max(1);
    let col_for_x = compute_col_for_x(data, width, params, t_range);
    let bin_for_y = compute_bin_for_y(data, height, params, f_range);
    let (lut, floor_px) = build_palette_lut(params, false);
    let source = lane_source(data, mode, lane);
    let grid_map = RasterGrid {
        freq_bins: data.freq_bins(),
        width,
        height,
        col_for_x: &col_for_x,
        bin_for_y: &bin_for_y,
        lut: &lut,
        floor_px,
    };
    rasterize_lane_pixels(source, &grid_map)
}

/// Renders the diverging `A − B` difference map over a `(time, frequency)` sub-range.
///
/// Both sides are clamped to `[floor_db, ceiling_db]` *before* subtracting, and missing
/// regions (above the lower Nyquist, or past the shorter duration) count as `floor_db`, so a
/// 24-bit dither floor minus digital zero never tints the silent background.
pub(crate) fn render_diff_rgba(
    track_a: &SpectrogramData,
    track_b: &SpectrogramData,
    mode: SpectrogramChannelMode,
    params: &TextureParams,
    t_range: (f32, f32),
    f_range: (f32, f32),
) -> RgbaImage {
    rasterize_diff_pixels(track_a, track_b, mode, params, t_range, f_range, false)
}

/// Converts true-RGBA pixels to the BGRA texture format GPUI's Metal/WGPU renderer expects.
pub(crate) fn rgba_to_render_image(mut rgba: RgbaImage) -> Arc<RenderImage> {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.as_mut_slice().swap(0, 2);
    }
    Arc::new(RenderImage::new([image::Frame::new(rgba)]))
}

fn incremental_x_start(
    buf: &LaneBuffer,
    data: &SpectrogramData,
    params: &TextureParams,
    key: &LaneRasterKey,
    col_for_x: &[Option<usize>],
    new_px_end: u32,
    force_full: bool,
) -> Option<u32> {
    let expected_len = (key.width as usize) * (key.height as usize) * 4;
    if force_full
        || params.expected_track_duration_sec.is_none()
        || buf.key != *key
        || buf.bgra.len() != expected_len
        || buf.painted_cols < 8
        || data.columns() < buf.painted_cols
        || data.stats().total_frames < buf.painted_total_frames
        || new_px_end < buf.painted_px_end
        || buf.painted_px_end < 4
        || buf.prev_col_for_x.len() != col_for_x.len()
    {
        return None;
    }

    // Detect 2:1 online `merge_columns` (which doubles hop and overwrites earlier grid columns).
    let fft_frames = u64::try_from(data.fft_size()).unwrap_or(0);
    let prev_span = u128::from(buf.painted_total_frames.saturating_sub(fft_frames).max(1));
    let cur_span = u128::from(data.stats().total_frames.saturating_sub(fft_frames));
    let prev_cols = (buf.painted_cols.saturating_sub(1).max(1)) as u128;
    let cur_cols = (data.columns().saturating_sub(1).max(1)) as u128;
    if cur_span * prev_cols * 2 > prev_span * cur_cols * 3 {
        return None;
    }

    let safe_end = (buf.painted_px_end.saturating_sub(2) as usize).min(col_for_x.len());
    let first_diff = col_for_x[..safe_end]
        .iter()
        .zip(&buf.prev_col_for_x[..safe_end])
        .position(|(a, b)| a != b);
    let start = first_diff.unwrap_or(safe_end).min(safe_end) as u32;
    Some(start.min(new_px_end))
}

/// Incrementally updates per-lane BGRA pixel buffers and returns fresh GPU `RenderImage`s.
pub(crate) fn update_track_textures_incremental(
    data: &SpectrogramData,
    mode: SpectrogramChannelMode,
    params: &TextureParams,
    force_full: bool,
    lane_buffers: &mut Vec<LaneBuffer>,
) -> Vec<Arc<RenderImage>> {
    let width = params.width.max(1);
    let height = params.height.max(1);
    let col_for_x = compute_col_for_x(data, width, params, (0.0, 1.0));
    let bin_for_y = compute_bin_for_y(data, height, params, (0.0, 1.0));
    let (lut, floor_px) = build_palette_lut(params, true);
    let lanes = data.lane_count(mode).max(1);
    let key = LaneRasterKey::from_params(data, mode, params, width, height);
    let new_px_end = col_for_x
        .iter()
        .rposition(Option::is_some)
        .map_or(0, |idx| idx + 1) as u32;
    let grid_map = RasterGrid {
        freq_bins: data.freq_bins(),
        width,
        height,
        col_for_x: &col_for_x,
        bin_for_y: &bin_for_y,
        lut: &lut,
        floor_px,
    };
    let expected_len = (width as usize) * (height as usize) * 4;
    lane_buffers.truncate(lanes);

    (0..lanes)
        .map(|lane| {
            let source = lane_source(data, mode, lane);
            if lane >= lane_buffers.len() {
                let mut bgra = vec![0u8; expected_len];
                rasterize_lane_range(source, &grid_map, &mut bgra, 0, width);
                lane_buffers.push(LaneBuffer {
                    bgra,
                    painted_cols: data.columns(),
                    painted_px_end: new_px_end,
                    painted_total_frames: data.stats().total_frames,
                    prev_col_for_x: col_for_x.clone(),
                    key,
                });
            } else {
                let buf = &mut lane_buffers[lane];
                match incremental_x_start(
                    buf, data, params, &key, &col_for_x, new_px_end, force_full,
                ) {
                    Some(x_start) => {
                        rasterize_lane_range(source, &grid_map, &mut buf.bgra, x_start, new_px_end);
                    }
                    None => {
                        buf.bgra.resize(expected_len, 0);
                        rasterize_lane_range(source, &grid_map, &mut buf.bgra, 0, width);
                    }
                }
                buf.painted_cols = data.columns();
                buf.painted_px_end = new_px_end;
                buf.painted_total_frames = data.stats().total_frames;
                buf.prev_col_for_x.clone_from(&col_for_x);
                buf.key = key;
            }
            let image = RgbaImage::from_raw(width, height, lane_buffers[lane].bgra.clone())
                .expect("rasterizer buffer matches width * height * 4");
            Arc::new(RenderImage::new([image::Frame::new(image)]))
        })
        .collect()
}

/// Full-track textures, one per lane drawn by `mode` (built directly in BGRA order).
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "kept as stateless helper alongside incremental rasterizer and used in colormap tests"
    )
)]
pub(crate) fn build_track_textures(
    data: &SpectrogramData,
    mode: SpectrogramChannelMode,
    params: &TextureParams,
) -> Vec<Arc<RenderImage>> {
    let mut temp = Vec::new();
    update_track_textures_incremental(data, mode, params, true, &mut temp)
}

/// Full-track `A − B` difference texture (built directly in BGRA order).
pub(crate) fn build_diff_texture(
    track_a: &SpectrogramData,
    track_b: &SpectrogramData,
    mode: SpectrogramChannelMode,
    params: &TextureParams,
) -> Arc<RenderImage> {
    let bgra = rasterize_diff_pixels(track_a, track_b, mode, params, (0.0, 1.0), (0.0, 1.0), true);
    Arc::new(RenderImage::new([image::Frame::new(bgra)]))
}

fn resolve_total(data: &SpectrogramData, params: &TextureParams) -> f64 {
    params
        .total_duration_sec
        .filter(|value| value.is_finite() && *value > 0.0)
        .or_else(|| {
            params
                .expected_track_duration_sec
                .filter(|value| value.is_finite() && *value > 0.0)
        })
        .unwrap_or_else(|| data.stats().duration_secs.max(0.0))
}

fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    use rv_audio::{
        SpectrogramFreqScale, SpectrogramTimeAlign, WindowKind, compute_spectrogram_from_pcm,
    };
    use rv_core::SpectrogramPaletteChoice;

    fn tone_data(sample_rate: u32, tones: &[(f32, f32)], noise: f32) -> SpectrogramData {
        let frames = sample_rate as usize;
        let mut samples = vec![0.0f32; frames];
        let mut seed = 0x1234_5678u32;
        for (index, sample) in samples.iter_mut().enumerate() {
            let time = index as f64 / f64::from(sample_rate);
            let mut value = 0.0_f64;
            for (hz, amplitude) in tones {
                value +=
                    (std::f64::consts::TAU * f64::from(*hz) * time).sin() * f64::from(*amplitude);
            }
            if noise > 0.0 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let unit = seed as f64 / f64::from(u32::MAX);
                value += (unit * 2.0 - 1.0) * f64::from(noise);
            }
            *sample = value as f32;
        }
        compute_spectrogram_from_pcm(&samples, sample_rate, 1, 2048, WindowKind::Hann, 256)
    }

    #[test]
    fn diff_texture_clamps_subfloor_and_highlights_extra_ultrasonics() {
        // A: 96 kHz, a 30 kHz tone on a -138 dB dither floor. B: 44.1 kHz digital silence,
        // whose Nyquist (22.05 kHz) cannot carry the tone at all.
        let track_a = tone_data(96_000, &[(30_000.0, 0.316)], 1.2e-7);
        let track_b = tone_data(44_100, &[], 0.0);
        let params = TextureParams {
            width: 64,
            height: 128,
            max_hz: 48_000.0,
            total_duration_sec: Some(1.0),
            expected_track_duration_sec: None,
            config: SpectrogramConfig::default(),
            light_theme: false,
        };
        let image = render_diff_rgba(
            &track_a,
            &track_b,
            SpectrogramChannelMode::Combined,
            &params,
            (0.0, 1.0),
            (0.0, 1.0),
        );

        let y_30k = ((1.0_f32 - 30_000.0 / 48_000.0) * 127.0).round() as u32;
        let ultrasonic = image.get_pixel(32, y_30k);
        assert!(
            ultrasonic[2] > ultrasonic[0] + 20,
            "30 kHz A-only energy must read as a cool A>B delta, got {ultrasonic:?}"
        );

        let y_2k = ((1.0_f32 - 2_000.0 / 48_000.0) * 127.0).round() as u32;
        let sub_floor = image.get_pixel(32, y_2k);
        assert!(
            (i32::from(sub_floor[0]) - i32::from(sub_floor[1])).abs() <= 8
                && (i32::from(sub_floor[1]) - i32::from(sub_floor[2])).abs() <= 12,
            "sub-floor silence must clamp to a neutral 0 dB delta, got {sub_floor:?}"
        );
    }

    #[test]
    fn mono_palette_inverts_between_light_and_dark_themes() {
        let data = tone_data(44_100, &[(1_000.0, 0.3)], 0.0);
        let config = SpectrogramConfig {
            palette: SpectrogramPaletteChoice::Mono,
            ..SpectrogramConfig::default()
        };
        let light_params = TextureParams {
            width: 32,
            height: 256,
            max_hz: 24_000.0,
            total_duration_sec: Some(1.0),
            expected_track_duration_sec: None,
            config,
            light_theme: true,
        };
        let dark_params = TextureParams {
            light_theme: false,
            ..light_params
        };
        let light = render_track_rgba(
            &data,
            SpectrogramChannelMode::Combined,
            0,
            &light_params,
            (0.0, 1.0),
            (0.0, 1.0),
        );
        let dark = render_track_rgba(
            &data,
            SpectrogramChannelMode::Combined,
            0,
            &dark_params,
            (0.0, 1.0),
            (0.0, 1.0),
        );

        // 1 kHz tone: light theme paints it dark ink, dark theme paints it bright.
        let y_tone = ((1.0_f32 - 1_000.0 / 24_000.0) * 255.0).round() as u32;
        assert!(
            light.get_pixel(16, y_tone)[0] < dark.get_pixel(16, y_tone)[0],
            "a strong tone must invert between Mono light and dark"
        );
        // 20 kHz silence: light theme leaves paper, dark theme leaves black.
        let y_silent = ((1.0_f32 - 20_000.0 / 24_000.0) * 255.0).round() as u32;
        assert!(
            light.get_pixel(16, y_silent)[0] > dark.get_pixel(16, y_silent)[0],
            "the silent floor must invert between Mono light and dark"
        );
    }

    fn stereo_tone_data(sample_rate: u32) -> SpectrogramData {
        let frames = sample_rate as usize;
        let mut samples = vec![0.0f32; frames * 2];
        let mut seed = 0x9E37_79B9u32;
        for frame in 0..frames {
            let time = frame as f64 / f64::from(sample_rate);
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed as f64 / f64::from(u32::MAX) * 2.0 - 1.0) * 1.0e-3;
            let left = (std::f64::consts::TAU * 1_000.0 * time).sin() * 0.4
                + (std::f64::consts::TAU * 6_500.0 * time).sin() * 0.15
                + noise;
            let right = (std::f64::consts::TAU * 2_500.0 * time).sin() * 0.35
                + (std::f64::consts::TAU * 11_000.0 * time).sin() * 0.12
                - noise;
            samples[frame * 2] = left as f32;
            samples[frame * 2 + 1] = right as f32;
        }
        compute_spectrogram_from_pcm(&samples, sample_rate, 2, 2048, WindowKind::Hann, 128)
    }

    fn reference_track_rgba(
        data: &SpectrogramData,
        mode: SpectrogramChannelMode,
        lane: usize,
        params: &TextureParams,
    ) -> RgbaImage {
        let width = params.width.max(1);
        let height = params.height.max(1);
        let mut image = RgbaImage::new(width, height);
        let denom_x = width.saturating_sub(1).max(1) as f32;
        let denom_y = height.saturating_sub(1).max(1) as f32;
        let floor = params.config.floor_db as f32;
        let ceiling = params.config.ceiling_db as f32;
        let span = (ceiling - floor).max(1.0);
        let total = params
            .total_duration_sec
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or_else(|| data.stats().duration_secs.max(0.0));

        for py in 0..height {
            let y_frac = 1.0 - py as f32 / denom_y;
            let hz = SpectrogramData::y_frac_to_hz(y_frac, params.max_hz, params.config.freq_scale);
            for px in 0..width {
                let t_norm = px as f32 / denom_x;
                let time_sec = f64::from(t_norm) * total;
                let norm = match data.sample_db(
                    mode,
                    lane,
                    time_sec,
                    hz,
                    Some(total),
                    params.config.time_align,
                ) {
                    Some(db) => ((db - floor) / span).clamp(0.0, 1.0),
                    None => 0.0,
                };
                let [r, g, b] =
                    spectrogram_palette_rgb(params.config.palette, norm, params.light_theme);
                image.put_pixel(px, py, Rgba([r, g, b, 255]));
            }
        }
        image
    }

    #[test]
    fn lut_rasterizer_matches_sample_db_across_modes_scales_and_palettes() {
        let stereo = stereo_tone_data(44_100);
        let modes = [
            SpectrogramChannelMode::Combined,
            SpectrogramChannelMode::SplitChannels,
            SpectrogramChannelMode::Left,
            SpectrogramChannelMode::Right,
            SpectrogramChannelMode::Mid,
            SpectrogramChannelMode::Side,
        ];
        let scales = [
            SpectrogramFreqScale::Linear,
            SpectrogramFreqScale::Log,
            SpectrogramFreqScale::Mel,
        ];
        let palettes = [
            (SpectrogramPaletteChoice::Spek, false),
            (SpectrogramPaletteChoice::Mono, false),
            (SpectrogramPaletteChoice::Mono, true),
        ];

        for (palette, light_theme) in palettes {
            for freq_scale in scales {
                for mode in modes {
                    let config = SpectrogramConfig {
                        palette,
                        freq_scale,
                        channel_mode: mode,
                        ..SpectrogramConfig::default()
                    };
                    let params = TextureParams {
                        width: 128,
                        height: 96,
                        max_hz: 24_000.0,
                        total_duration_sec: Some(1.0),
                        expected_track_duration_sec: None,
                        config,
                        light_theme,
                    };
                    let lanes = stereo.lane_count(mode);
                    let textures = build_track_textures(&stereo, mode, &params);
                    assert_eq!(textures.len(), lanes);
                    for (lane, render_img) in textures.iter().enumerate() {
                        let actual =
                            render_track_rgba(&stereo, mode, lane, &params, (0.0, 1.0), (0.0, 1.0));
                        let expected = reference_track_rgba(&stereo, mode, lane, &params);
                        for py in 0..params.height {
                            for px in 0..params.width {
                                let a = actual.get_pixel(px, py);
                                let e = expected.get_pixel(px, py);
                                for ch in 0..3 {
                                    assert!(
                                        (i16::from(a[ch]) - i16::from(e[ch])).abs() <= 1,
                                        "mismatch at ({px},{py}) ch={ch} mode={mode:?} scale={freq_scale:?} palette={palette:?} light={light_theme}: actual={a:?} expected={e:?}"
                                    );
                                }
                                assert_eq!(a[3], 255);
                            }
                        }
                        // Confirm RenderImage carries BGRA directly matching actual RGBA.
                        let bgra = render_img.as_bytes(0).expect("render image bytes");
                        for py in 0..params.height {
                            for px in 0..params.width {
                                let idx = ((py * params.width + px) * 4) as usize;
                                let rgba = actual.get_pixel(px, py);
                                assert_eq!(
                                    &bgra[idx..idx + 4],
                                    &[rgba[2], rgba[1], rgba[0], 255],
                                    "BGRA mismatch at ({px},{py})"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn partial_track_sweeps_left_to_right_in_both_seconds_and_normalized_modes() {
        let partial = tone_data(44_100, &[(1_000.0, 0.35)], 0.0);
        let floor_rgb = spectrogram_palette_rgb(SpectrogramPaletteChoice::Spek, 0.0, false);
        let y_tone = ((1.0_f32 - 1_000.0 / 22_050.0) * 95.0).round() as u32;

        for align in [
            SpectrogramTimeAlign::Seconds,
            SpectrogramTimeAlign::Normalized,
        ] {
            let config = SpectrogramConfig {
                palette: SpectrogramPaletteChoice::Spek,
                time_align: align,
                ..SpectrogramConfig::default()
            };
            let params = TextureParams {
                width: 128,
                height: 96,
                max_hz: 22_050.0,
                total_duration_sec: Some(4.0),
                expected_track_duration_sec: Some(4.0),
                config,
                light_theme: false,
            };
            let image = render_track_rgba(
                &partial,
                SpectrogramChannelMode::Combined,
                0,
                &params,
                (0.0, 1.0),
                (0.0, 1.0),
            );
            let left_px = image.get_pixel(params.width / 8, y_tone);
            let floor_sum =
                u16::from(floor_rgb[0]) + u16::from(floor_rgb[1]) + u16::from(floor_rgb[2]);
            let left_sum = u16::from(left_px[0]) + u16::from(left_px[1]) + u16::from(left_px[2]);
            assert!(
                left_sum > floor_sum + 100,
                "{align:?}: expected bright 1 kHz tone in decoded left quarter, got {left_px:?}"
            );
            for py in 0..params.height {
                for px in (params.width / 4 + 2)..params.width {
                    let pixel = image.get_pixel(px, py);
                    assert_eq!(
                        pixel.0,
                        [floor_rgb[0], floor_rgb[1], floor_rgb[2], 255],
                        "{align:?}: undecoded column ({px},{py}) must stay at floor colour"
                    );
                }
            }
        }
    }

    #[test]
    fn diff_lut_matches_sample_db_reference_across_scales_and_modes() {
        let track_a = stereo_tone_data(48_000);
        let track_b = tone_data(44_100, &[(1_000.0, 0.2)], 1.0e-4);
        for freq_scale in [
            SpectrogramFreqScale::Linear,
            SpectrogramFreqScale::Log,
            SpectrogramFreqScale::Mel,
        ] {
            for mode in [
                SpectrogramChannelMode::Combined,
                SpectrogramChannelMode::Left,
            ] {
                let params = TextureParams {
                    width: 64,
                    height: 64,
                    max_hz: 24_000.0,
                    total_duration_sec: Some(1.0),
                    expected_track_duration_sec: None,
                    config: SpectrogramConfig {
                        freq_scale,
                        channel_mode: mode,
                        ..SpectrogramConfig::default()
                    },
                    light_theme: false,
                };
                let actual =
                    render_diff_rgba(&track_a, &track_b, mode, &params, (0.0, 1.0), (0.0, 1.0));
                let bgra_tex = build_diff_texture(&track_a, &track_b, mode, &params);
                let bgra = bgra_tex.as_bytes(0).expect("diff render image bytes");
                let denom_x = (params.width - 1) as f32;
                let denom_y = (params.height - 1) as f32;
                let floor = params.config.floor_db as f32;
                let ceiling = params.config.ceiling_db as f32;
                for py in 0..params.height {
                    let hz = SpectrogramData::y_frac_to_hz(
                        1.0 - py as f32 / denom_y,
                        params.max_hz,
                        freq_scale,
                    );
                    for px in 0..params.width {
                        let time_sec = f64::from(px as f32 / denom_x);
                        let da = track_a
                            .sample_db(mode, 0, time_sec, hz, Some(1.0), params.config.time_align)
                            .unwrap_or(floor)
                            .clamp(floor, ceiling);
                        let db = track_b
                            .sample_db(mode, 0, time_sec, hz, Some(1.0), params.config.time_align)
                            .unwrap_or(floor)
                            .clamp(floor, ceiling);
                        let delta_norm =
                            (((da - db).clamp(-60.0, 60.0) + 60.0) / 120.0).clamp(0.0, 1.0);
                        let [er, eg, eb] = spectrogram_diff_rgb(delta_norm);
                        let a = actual.get_pixel(px, py);
                        assert!((i16::from(a[0]) - i16::from(er)).abs() <= 1);
                        assert!((i16::from(a[1]) - i16::from(eg)).abs() <= 1);
                        assert!((i16::from(a[2]) - i16::from(eb)).abs() <= 1);
                        let idx = ((py * params.width + px) * 4) as usize;
                        assert_eq!(&bgra[idx..idx + 4], &[a[2], a[1], a[0], 255]);
                    }
                }
            }
        }
    }

    #[test]
    fn incremental_x_strip_matches_full_rasterization_across_batches_and_merges() {
        use rv_audio::{
            DecodeCancelToken, ProgressiveSpectrogramBuilder, SpectrogramRequest,
            compute_spectrogram_streaming,
        };

        let dir = tempfile::tempdir().expect("tempdir");
        let wav_path = dir.path().join("incremental.wav");
        let sr = 44_100u32;
        let seconds = 2.0f64;
        let frames = (f64::from(sr) * seconds) as u32;
        let data_len = frames * 2;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&sr.to_le_bytes());
        bytes.extend_from_slice(&(sr * 2).to_le_bytes());
        bytes.extend_from_slice(&2_u16.to_le_bytes());
        bytes.extend_from_slice(&16_u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for frame in 0..frames {
            let t = frame as f32 / sr as f32;
            let s = (0.35 * (std::f32::consts::TAU * 1_200.0 * t).sin() * 32_767.0) as i16;
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(&wav_path, bytes).expect("write wav");

        // Test both normal progressive stream (no merge) and low max_columns (triggers 2:1 merges).
        for max_columns in [1536usize, 64usize] {
            let request = SpectrogramRequest {
                file_path: wav_path.clone(),
                ffmpeg_path: None,
                source_sample_rate: None,
                source_channels: None,
                start_ms: None,
                duration_ms: None,
                expected_duration_ms: Some(seconds * 1000.0),
                fft_size: 1024,
                window: WindowKind::Hann,
                max_columns,
            };
            let cancel = DecodeCancelToken::new();
            let mut builder = ProgressiveSpectrogramBuilder::new();
            let mut lane_buffers = Vec::new();
            let params = TextureParams {
                width: 160,
                height: 64,
                max_hz: 22_050.0,
                total_duration_sec: Some(seconds),
                expected_track_duration_sec: Some(seconds),
                config: SpectrogramConfig::default(),
                light_theme: false,
            };
            let mut snapshots_checked = 0usize;
            let final_data = compute_spectrogram_streaming(
                &request,
                &cancel,
                &mut |_| {},
                &mut |batch| {
                    builder.apply_batch(batch).expect("valid batch");
                    if let Some(snap) = builder.snapshot() {
                        let inc = update_track_textures_incremental(
                            &snap,
                            SpectrogramChannelMode::Combined,
                            &params,
                            false,
                            &mut lane_buffers,
                        );
                        let full =
                            build_track_textures(&snap, SpectrogramChannelMode::Combined, &params);
                        assert_eq!(
                            inc[0].as_bytes(0),
                            full[0].as_bytes(0),
                            "max_columns={max_columns} snapshot #{snapshots_checked} drifted"
                        );
                        snapshots_checked += 1;
                    }
                },
                None,
            )
            .expect("streaming decode");
            assert!(snapshots_checked >= 2);

            let final_params = TextureParams {
                expected_track_duration_sec: None,
                ..params
            };
            let inc_final = update_track_textures_incremental(
                &final_data,
                SpectrogramChannelMode::Combined,
                &final_params,
                true,
                &mut lane_buffers,
            );
            let full_final =
                build_track_textures(&final_data, SpectrogramChannelMode::Combined, &final_params);
            assert_eq!(inc_final[0].as_bytes(0), full_final[0].as_bytes(0));
        }
    }
}
