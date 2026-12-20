//! Heatmap rasterisation: dB grids to RGBA images and GPUI GPU textures.
//!
//! A separable `(col_for_x, bin_for_y)` index map and `16,001`-entry `0.01 dB` LUTs feed both
//! the live GPU texture (`build_track_textures` / `build_diff_texture`, writing BGRA directly for
//! Metal/WGPU with zero second-pass channel swap) and the WYSIWYG PNG exporter (RGBA).
//! Rendering is pure: no GPUI context, no filesystem, no audio decoding.

use std::sync::{Arc, Mutex, OnceLock};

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
const STEREO_DELTA_LEN: usize = 4_501;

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

fn stereo_delta_lut() -> &'static [i16; STEREO_DELTA_LEN] {
    static LUT: OnceLock<Box<[i16; STEREO_DELTA_LEN]>> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = Vec::with_capacity(STEREO_DELTA_LEN);
        for diff in 0..STEREO_DELTA_LEN {
            let ratio = (1.0 + 10.0f64.powf(-(diff as f64) / 1000.0)) * 0.5;
            table.push((1000.0 * ratio.log10()).round() as i16);
        }
        table
            .into_boxed_slice()
            .try_into()
            .expect("4501 stereo power-average LUT entries")
    })
}

#[inline]
fn stereo_combined_centi(a: i16, b: i16, delta_lut: &[i16; STEREO_DELTA_LEN]) -> i32 {
    let a = i32::from(a).clamp(DB_MIN_I16, 0);
    let b = i32::from(b).clamp(DB_MIN_I16, 0);
    let hi = a.max(b);
    let diff = ((a - b).unsigned_abs() as usize).min(STEREO_DELTA_LEN - 1);
    (hi + i32::from(delta_lut[diff])).clamp(DB_MIN_I16, 0)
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

#[derive(Clone, Copy, PartialEq, Eq)]
struct PaletteLutKey {
    palette: SpectrogramPaletteChoice,
    floor_db: i32,
    ceiling_db: i32,
    light_theme: bool,
    bgra: bool,
}

type PaletteLutEntry = (PaletteLutKey, Arc<[[u8; 4]; DB_LUT_LEN]>, [u8; 4]);

fn cached_palette_lut(params: &TextureParams, bgra: bool) -> (Arc<[[u8; 4]; DB_LUT_LEN]>, [u8; 4]) {
    static CACHE: OnceLock<Mutex<Vec<PaletteLutEntry>>> = OnceLock::new();
    let key = PaletteLutKey {
        palette: params.config.palette,
        floor_db: params.config.floor_db,
        ceiling_db: params.config.ceiling_db,
        light_theme: params.light_theme,
        bgra,
    };
    let mutex = CACHE.get_or_init(|| Mutex::new(Vec::with_capacity(8)));
    if let Ok(cache) = mutex.lock()
        && let Some((_, lut, floor_px)) = cache.iter().find(|(k, _, _)| *k == key)
    {
        return (Arc::clone(lut), *floor_px);
    }
    let floor = params.config.floor_db as f32;
    let ceiling = params.config.ceiling_db as f32;
    let span = (ceiling - floor).max(1.0);
    let inv_span = 1.0 / span;
    let floor_px = to_pixel(
        spectrogram_palette_rgb(key.palette, 0.0, key.light_theme),
        bgra,
    );
    let mut lut = Vec::with_capacity(DB_LUT_LEN);
    for idx in 0..DB_LUT_LEN {
        let db = (idx as i32 + DB_MIN_I16) as f32 * 0.01;
        let norm = ((db - floor) * inv_span).clamp(0.0, 1.0);
        lut.push(to_pixel(
            spectrogram_palette_rgb(key.palette, norm, key.light_theme),
            bgra,
        ));
    }
    let boxed: Box<[[u8; 4]; DB_LUT_LEN]> = lut
        .into_boxed_slice()
        .try_into()
        .expect("16001 palette LUT entries");
    let arc: Arc<[[u8; 4]; DB_LUT_LEN]> = Arc::from(boxed);
    if let Ok(mut cache) = mutex.lock()
        && !cache.iter().any(|(k, _, _)| *k == key)
    {
        if cache.len() >= 8 {
            cache.remove(0);
        }
        cache.push((key, Arc::clone(&arc), floor_px));
    }
    (arc, floor_px)
}

fn diff_lut_table(bgra: bool) -> &'static [[u8; 4]; DIFF_LUT_LEN] {
    fn build(bgra: bool) -> Box<[[u8; 4]; DIFF_LUT_LEN]> {
        let mut lut = Vec::with_capacity(DIFF_LUT_LEN);
        for idx in 0..DIFF_LUT_LEN {
            let delta = (idx as i32 - 6_000) as f32 * 0.01;
            let norm = ((delta + 60.0) / 120.0).clamp(0.0, 1.0);
            lut.push(to_pixel(spectrogram_diff_rgb(norm), bgra));
        }
        lut.into_boxed_slice()
            .try_into()
            .expect("12001 diff LUT entries")
    }
    static BGRA_LUT: OnceLock<Box<[[u8; 4]; DIFF_LUT_LEN]>> = OnceLock::new();
    static RGBA_LUT: OnceLock<Box<[[u8; 4]; DIFF_LUT_LEN]>> = OnceLock::new();
    if bgra {
        BGRA_LUT.get_or_init(|| build(true))
    } else {
        RGBA_LUT.get_or_init(|| build(false))
    }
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
    let (scale_sec, bound_sec) = match params.config.time_align {
        SpectrogramTimeAlign::Seconds => (resolve_total(data, params), duration),
        SpectrogramTimeAlign::Normalized => {
            if let Some(expected) = params
                .expected_track_duration_sec
                .filter(|v| v.is_finite() && *v > duration)
            {
                (expected, duration)
            } else {
                let total = resolve_total(data, params);
                (total, if total > 0.0 { total } else { duration })
            }
        }
    };
    for (px, slot) in out.iter_mut().enumerate() {
        let time_sec = f64::from(lerp(t_range.0, t_range.1, px as f32 / denom_x)) * scale_sec;
        if !time_sec.is_finite() || time_sec < 0.0 || time_sec > bound_sec {
            continue;
        }
        let frac = if bound_sec > 0.0 {
            time_sec / bound_sec
        } else {
            0.0
        };
        *slot = Some((frac * cols_f64).floor().clamp(0.0, max_col) as usize);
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

fn build_col_offsets(col_slice: &[Option<usize>], freq_bins: usize) -> (Vec<usize>, bool) {
    let mut offsets = Vec::with_capacity(col_slice.len());
    let mut all_some = true;
    for &col_opt in col_slice {
        match col_opt {
            Some(col) => offsets.push(col * freq_bins),
            None => {
                all_some = false;
                offsets.push(usize::MAX);
            }
        }
    }
    (offsets, all_some)
}

#[inline]
fn rasterize_rows_dedup(
    buf: &mut [u8],
    stride: usize,
    byte_x0: usize,
    byte_x1: usize,
    bin_for_y: &[Option<usize>],
    floor_px: [u8; 4],
    mut fill_bin_row: impl FnMut(usize, &mut [[u8; 4]]),
) {
    let mut prev_bin: Option<Option<usize>> = None;
    for (py, &bin_opt) in bin_for_y.iter().enumerate() {
        let row_start = py * stride;
        if prev_bin == Some(bin_opt) {
            let prev_start = (py - 1) * stride;
            buf.copy_within(
                prev_start + byte_x0..prev_start + byte_x1,
                row_start + byte_x0,
            );
            continue;
        }
        prev_bin = Some(bin_opt);
        let dst_slice = &mut buf[row_start + byte_x0..row_start + byte_x1];
        let Some(bin) = bin_opt else {
            write_row_solid(dst_slice, floor_px);
            continue;
        };
        fill_bin_row(bin, dst_slice.as_chunks_mut::<4>().0);
    }
}

#[inline]
fn multi_channel_centi(
    grids: &[Vec<i16>],
    offset: usize,
    power_lut: &[f32; DB_LUT_LEN],
    inv_n: f32,
) -> i32 {
    let mut power = 0.0f32;
    for grid in grids {
        power += power_lut[db_lut_index(grid[offset])];
    }
    let mean = power * inv_n;
    if mean > 1.0e-16 {
        (1000.0 * mean.log10()).round() as i32
    } else {
        DB_MIN_I16
    }
}

#[inline]
fn map_col_offsets<T: Copy>(
    col_offsets: &[usize],
    all_some: bool,
    dst: &mut [T],
    fallback: T,
    mut f: impl FnMut(usize) -> T,
) {
    if all_some {
        for (&base, slot) in col_offsets.iter().zip(dst) {
            *slot = f(base);
        }
    } else {
        for (&base, slot) in col_offsets.iter().zip(dst) {
            *slot = if base != usize::MAX {
                f(base)
            } else {
                fallback
            };
        }
    }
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
    let (x0, x1) = ((x_start as usize).min(width), (x_end as usize).min(width));
    if x0 >= x1 {
        return;
    }
    let col_slice = &grid_map.col_for_x[x0..x1];
    let (byte_x0, byte_x1, stride) = (x0 * 4, x1 * 4, width * 4);
    let (bin_for_y, lut, floor_px) = (grid_map.bin_for_y, grid_map.lut, grid_map.floor_px);

    if matches!(source, LaneSource::None) {
        for row in buf.chunks_exact_mut(stride) {
            write_row_solid(&mut row[byte_x0..byte_x1], floor_px);
        }
        return;
    }
    let (col_offsets, all_some) = build_col_offsets(col_slice, freq_bins);
    macro_rules! run_rows {
        ($pixel:expr) => {
            rasterize_rows_dedup(
                buf,
                stride,
                byte_x0,
                byte_x1,
                bin_for_y,
                floor_px,
                |bin, dst_px| {
                    map_col_offsets(&col_offsets, all_some, dst_px, floor_px, |base| {
                        ($pixel)(base, bin)
                    });
                },
            )
        };
    }
    match source {
        LaneSource::None => unreachable!(),
        LaneSource::ConstantFloorDb => {
            let db_floor_px = lut[0];
            run_rows!(|_, _| db_floor_px);
        }
        LaneSource::Single(grid) => {
            run_rows!(|base, bin| lut[db_lut_index(grid[base + bin])]);
        }
        LaneSource::Combined(grids) if grids.len() == 2 => {
            let (g0, g1, delta_lut) =
                (grids[0].as_slice(), grids[1].as_slice(), stereo_delta_lut());
            run_rows!(|base, bin| {
                let off = base + bin;
                lut[(stereo_combined_centi(g0[off], g1[off], delta_lut) - DB_MIN_I16) as usize]
            });
        }
        LaneSource::Combined(grids) => {
            let (power_lut, inv_n) = (linear_power_lut(), 1.0f32 / grids.len() as f32);
            run_rows!(|base, bin| {
                let db_centi = multi_channel_centi(grids, base + bin, power_lut, inv_n);
                lut[(db_centi.clamp(DB_MIN_I16, 0) - DB_MIN_I16) as usize]
            });
        }
    }
}

fn rasterize_lane_pixels(source: LaneSource<'_>, grid_map: &RasterGrid<'_>) -> RgbaImage {
    let (width, height) = (grid_map.width, grid_map.height);
    let mut buf = vec![0u8; (width as usize) * 4 * (height as usize)];
    rasterize_lane_range(source, grid_map, &mut buf, 0, width);
    RgbaImage::from_raw(width, height, buf).expect("rasterizer buffer matches width * height * 4")
}

fn fill_row_clamped_centi(
    source: &LaneSource<'_>,
    col_offsets: &[usize],
    all_some: bool,
    bin_opt: Option<usize>,
    floor_centi: i32,
    ceiling_centi: i32,
    delta_lut: &[i16; STEREO_DELTA_LEN],
    out: &mut [i32],
) {
    let Some(bin) = bin_opt else {
        out.fill(floor_centi);
        return;
    };
    match source {
        LaneSource::None => out.fill(floor_centi),
        LaneSource::ConstantFloorDb => {
            let clamped = DB_MIN_I16.clamp(floor_centi, ceiling_centi);
            map_col_offsets(col_offsets, all_some, out, floor_centi, |_| clamped);
        }
        LaneSource::Single(grid) => {
            map_col_offsets(col_offsets, all_some, out, floor_centi, |base| {
                i32::from(grid[base + bin]).clamp(floor_centi, ceiling_centi)
            });
        }
        LaneSource::Combined(grids) if grids.len() == 2 => {
            let (g0, g1) = (grids[0].as_slice(), grids[1].as_slice());
            map_col_offsets(col_offsets, all_some, out, floor_centi, |base| {
                let off = base + bin;
                stereo_combined_centi(g0[off], g1[off], delta_lut).clamp(floor_centi, ceiling_centi)
            });
        }
        LaneSource::Combined(grids) => {
            let (power_lut, inv_n) = (linear_power_lut(), 1.0f32 / grids.len() as f32);
            map_col_offsets(col_offsets, all_some, out, floor_centi, |base| {
                multi_channel_centi(grids, base + bin, power_lut, inv_n)
                    .clamp(floor_centi, ceiling_centi)
            });
        }
    }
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
    let (col_offsets_a, all_some_a) = build_col_offsets(&cols_a, bins_len_a);
    let (col_offsets_b, all_some_b) = build_col_offsets(&cols_b, bins_len_b);
    let floor_centi = params.config.floor_db.saturating_mul(100);
    let ceiling_centi = params
        .config
        .ceiling_db
        .saturating_mul(100)
        .max(floor_centi);
    let delta_lut = stereo_delta_lut();
    let diff_lut = diff_lut_table(bgra);
    let width_usize = width as usize;
    let stride = width_usize * 4;
    let mut buf = vec![0u8; stride * (height as usize)];
    let mut row_a = vec![floor_centi; width_usize];
    let mut row_b = vec![floor_centi; width_usize];
    let mut prev_pair: Option<(Option<usize>, Option<usize>)> = None;
    let mut cached_bin_a: Option<Option<usize>> = None;
    let mut cached_bin_b: Option<Option<usize>> = None;

    for py in 0..height as usize {
        let bin_a = bins_a[py];
        let bin_b = bins_b[py];
        let row_start = py * stride;
        if prev_pair == Some((bin_a, bin_b)) {
            let prev_start = (py - 1) * stride;
            buf.copy_within(prev_start..prev_start + stride, row_start);
            continue;
        }
        prev_pair = Some((bin_a, bin_b));
        let row = &mut buf[row_start..row_start + stride];
        if bin_a.is_none() && bin_b.is_none() {
            write_row_solid(row, diff_lut[6_000]);
            continue;
        }
        if cached_bin_a != Some(bin_a) {
            fill_row_clamped_centi(
                &src_a,
                &col_offsets_a,
                all_some_a,
                bin_a,
                floor_centi,
                ceiling_centi,
                delta_lut,
                &mut row_a,
            );
            cached_bin_a = Some(bin_a);
        }
        if cached_bin_b != Some(bin_b) {
            fill_row_clamped_centi(
                &src_b,
                &col_offsets_b,
                all_some_b,
                bin_b,
                floor_centi,
                ceiling_centi,
                delta_lut,
                &mut row_b,
            );
            cached_bin_b = Some(bin_b);
        }
        for ((&db_a, &db_b), dst) in row_a.iter().zip(&row_b).zip(row.as_chunks_mut::<4>().0) {
            let idx = ((db_a - db_b).clamp(-6_000, 6_000) + 6_000) as usize;
            *dst = diff_lut[idx];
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
    let (lut, floor_px) = cached_palette_lut(params, false);
    let source = lane_source(data, mode, lane);
    let grid_map = RasterGrid {
        freq_bins: data.freq_bins(),
        width,
        height,
        col_for_x: &col_for_x,
        bin_for_y: &bin_for_y,
        lut: lut.as_slice(),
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
    let (lut, floor_px) = cached_palette_lut(params, true);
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
        lut: lut.as_slice(),
        floor_px,
    };
    let expected_len = (width as usize) * (height as usize) * 4;
    if params.expected_track_duration_sec.is_none() {
        lane_buffers.clear();
        return (0..lanes)
            .map(|lane| {
                let image = rasterize_lane_pixels(lane_source(data, mode, lane), &grid_map);
                Arc::new(RenderImage::new([image::Frame::new(image)]))
            })
            .collect();
    }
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
    update_track_textures_incremental(data, mode, params, true, &mut Vec::new())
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
                ffprobe_path: None,
                source_sample_rate: None,
                source_channels: None,
                start_ms: None,
                duration_ms: None,
                expected_duration_ms: Some(seconds * 1000.0),
                fft_size: 1024,
                window: WindowKind::Hann,
                max_columns,
                subtrack: None,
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

    #[test]
    fn stereo_combined_centi_matches_exact_f64_power_average() {
        let delta_lut = stereo_delta_lut();
        let samples = [
            -16_000i16, -15_999, -15_800, -12_345, -9_000, -6_000, -4_500, -3_000, -1_234, -301,
            -100, -1, 0,
        ];
        for &a in &samples {
            for &b in &samples {
                let got = stereo_combined_centi(a, b, delta_lut);
                let pa = 10.0f64.powf(f64::from(a) / 1000.0);
                let pb = 10.0f64.powf(f64::from(b) / 1000.0);
                let mean = 0.5 * (pa + pb);
                let expected = if mean > 1.0e-16 {
                    (1000.0 * mean.log10()).round() as i32
                } else {
                    DB_MIN_I16
                }
                .clamp(DB_MIN_I16, 0);
                assert!(
                    (got - expected).abs() <= 1,
                    "stereo_combined_centi({a}, {b})={got}, expected={expected}"
                );
            }
        }
    }

    #[test]
    #[ignore = "benchmark: spectrogram colormap rasterization"]
    fn bench_spectrogram_colormap_rasterization() {
        use std::time::Instant;
        let frames = 44_100 * 30;
        let mut pcm = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 * 0.015;
            pcm.push(t.sin() * 0.4 + (t * 7.3).sin() * 0.1);
            pcm.push((t * 1.5).cos() * 0.4 + (t * 5.1).cos() * 0.1);
        }
        let data_a = compute_spectrogram_from_pcm(&pcm, 44_100, 2, 2048, WindowKind::Hann, 1024);
        let data_b = compute_spectrogram_from_pcm(&pcm, 44_100, 2, 2048, WindowKind::Hann, 1024);
        let params_640 = TextureParams {
            width: 640,
            height: 320,
            max_hz: 22_050.0,
            total_duration_sec: Some(30.0),
            expected_track_duration_sec: None,
            config: SpectrogramConfig::default(),
            light_theme: false,
        };
        let params_1280 = TextureParams {
            width: 1280,
            height: 640,
            ..params_640
        };

        let t0 = Instant::now();
        for _ in 0..50 {
            let tex = build_track_textures(&data_a, SpectrogramChannelMode::Combined, &params_640);
            std::hint::black_box(tex);
        }
        let combined_640_us = t0.elapsed().as_micros();

        let t0 = Instant::now();
        for _ in 0..20 {
            let tex = build_track_textures(&data_a, SpectrogramChannelMode::Combined, &params_1280);
            std::hint::black_box(tex);
        }
        let combined_1280_us = t0.elapsed().as_micros();

        let t0 = Instant::now();
        for _ in 0..50 {
            let tex =
                build_track_textures(&data_a, SpectrogramChannelMode::SplitChannels, &params_640);
            std::hint::black_box(tex);
        }
        let split_640_us = t0.elapsed().as_micros();

        let t0 = Instant::now();
        for _ in 0..20 {
            let tex = build_diff_texture(
                &data_a,
                &data_b,
                SpectrogramChannelMode::Combined,
                &params_640,
            );
            std::hint::black_box(tex);
        }
        let diff_640_us = t0.elapsed().as_micros();

        let params_1280_log = TextureParams {
            config: SpectrogramConfig {
                freq_scale: SpectrogramFreqScale::Log,
                ..SpectrogramConfig::default()
            },
            ..params_1280
        };
        let t0 = Instant::now();
        for _ in 0..20 {
            let tex =
                build_track_textures(&data_a, SpectrogramChannelMode::Combined, &params_1280_log);
            std::hint::black_box(tex);
        }
        let log_1280_us = t0.elapsed().as_micros();

        println!(
            "\n=== SPECTROGRAM COLORMAP BENCHMARK ===\n\
             combined_640x320_50x_us={combined_640_us} ({:.1} us/frame)\n\
             combined_1280x640_20x_us={combined_1280_us} ({:.1} us/frame)\n\
             combined_log_1280x640_20x_us={log_1280_us} ({:.1} us/frame)\n\
             split_640x320_50x_us={split_640_us} ({:.1} us/frame)\n\
             diff_640x320_20x_us={diff_640_us} ({:.1} us/frame)",
            combined_640_us as f64 / 50.0,
            combined_1280_us as f64 / 20.0,
            log_1280_us as f64 / 20.0,
            split_640_us as f64 / 50.0,
            diff_640_us as f64 / 20.0,
        );
    }
}
