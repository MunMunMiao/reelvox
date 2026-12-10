use crate::{
    CanvasItem, CanvasResizeMode, CanvasSizePx, GRID_COLS, GRID_GAP_PX, GRID_ROWS,
    GROUP_HEADER_HEIGHT_PX, GridRect, H_CHROME_PX, MAX_SCROLL_GRID_COLS, MAX_SCROLL_GRID_ROWS,
    MIN_STAGE_HEIGHT, MIN_STAGE_WIDTH, ResizeDir, STAGE_PADDING_PX, TabRecord, V_CHROME_PX,
};
use std::collections::BTreeMap;

const MIN_CELL_PX: i32 = 4;
const MAX_DODGE_PASSES: usize = 16;
const MAX_DODGE_ATTEMPTS: usize = 12;
const BAND_EPSILON: f64 = 1e-6;
/// Bounded radius of the local `(col, row)` neighborhood explored by [`solve_grid_dodge_nearest`].
const NEAREST_DODGE_RADIUS: i32 = 6;
/// Coarse grid stride guaranteeing full coverage for wide tiles in [`CanvasResizeMode::FollowNoOverflow`].
const NEAREST_DODGE_STRIDE: i32 = 4;
/// Maximum number of nearest-first candidates evaluated before giving up.
const MAX_NEAREST_CANDIDATES: usize = 96;

pub(crate) const fn bounds_for_mode(resize_mode: CanvasResizeMode) -> (u16, u16) {
    match resize_mode {
        CanvasResizeMode::FollowNoOverflow => (GRID_COLS, GRID_ROWS),
        CanvasResizeMode::FixedScroll => (MAX_SCROLL_GRID_COLS, MAX_SCROLL_GRID_ROWS),
    }
}

fn stage_cell_metrics_f64(stage_px: CanvasSizePx) -> (f64, f64) {
    let cell_w = (f64::from(stage_px.width - H_CHROME_PX) / f64::from(GRID_COLS))
        .max(f64::from(MIN_CELL_PX));
    let cell_h = (f64::from(stage_px.height - V_CHROME_PX) / f64::from(GRID_ROWS))
        .max(f64::from(MIN_CELL_PX));
    (cell_w, cell_h)
}

pub fn stage_cell_metrics(stage_px: CanvasSizePx) -> (f32, f32) {
    let (cell_w, cell_h) = stage_cell_metrics_f64(stage_px);
    (cell_w as f32, cell_h as f32)
}

pub fn rect_pixel_bounds(rect: GridRect, stage_px: CanvasSizePx) -> (f32, f32, f32, f32) {
    let (cell_w, cell_h) = stage_cell_metrics_f64(stage_px);
    let gap = f64::from(GRID_GAP_PX);
    let pad = f64::from(STAGE_PADDING_PX);
    let x = pad + f64::from(rect.col) * (cell_w + gap);
    let y = pad + f64::from(rect.row) * (cell_h + gap);
    let w = f64::from(rect.col_span) * cell_w + f64::from(rect.col_span.saturating_sub(1)) * gap;
    let h = f64::from(rect.row_span) * cell_h + f64::from(rect.row_span.saturating_sub(1)) * gap;
    (x as f32, y as f32, w as f32, h as f32)
}

fn min_cells_for_px(min_px: i32, cell_px: f64) -> u16 {
    if min_px <= 0 {
        return 1;
    }
    let gap = f64::from(GRID_GAP_PX);
    // Subtract 1e-9 in f64 so exact cell multiples (even up to 96 cols) do not round up from float drift.
    let cells = ((f64::from(min_px) + gap) / (cell_px + gap) - 1e-9).ceil();
    (cells.clamp(1.0, f64::from(u16::MAX))) as u16
}

fn item_min_size_px<F>(
    item: &CanvasItem,
    tabs: &BTreeMap<String, TabRecord>,
    span: (u16, u16),
    min_size_fn: &F,
) -> (i32, i32)
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    match item {
        CanvasItem::Block { tab_id, .. } => tabs
            .get(tab_id)
            .map(|tab| min_size_fn(&tab.plugin, span))
            .unwrap_or((0, 0)),
        CanvasItem::Group { tab_ids, .. } => {
            let mut max_w = 0;
            let mut max_h = 0;
            let mut any = false;
            for tab_id in tab_ids {
                if let Some(tab) = tabs.get(tab_id) {
                    let (w, h) = min_size_fn(&tab.plugin, span);
                    max_w = max_w.max(w);
                    max_h = max_h.max(h);
                    any = true;
                }
            }
            if any {
                (max_w, max_h.saturating_add(GROUP_HEADER_HEIGHT_PX))
            } else {
                (0, GROUP_HEADER_HEIGHT_PX)
            }
        }
    }
}

fn min_span_for_item<F>(
    item: &CanvasItem,
    tabs: &BTreeMap<String, TabRecord>,
    span: (u16, u16),
    stage_px: CanvasSizePx,
    min_size_fn: &F,
) -> (u16, u16)
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    let (cell_w, cell_h) = stage_cell_metrics_f64(stage_px);
    let (min_w, min_h) = item_min_size_px(item, tabs, span, min_size_fn);
    (
        min_cells_for_px(min_w, cell_w),
        min_cells_for_px(min_h, cell_h),
    )
}

/// Exact per-track pixel geometry for a canvas stage.
///
/// When the stage is large enough for uniform cells to satisfy every item's minimum
/// pixel size, tracks are strictly uniform (identical to [`rect_pixel_bounds`]). When
/// shrunk below that threshold in [`CanvasResizeMode::FollowNoOverflow`], tight items
/// hold at their exact minimum pixel floor while elastic siblings absorb the remaining
/// shrinkage down to [`compute_min_stage_pixels`].
#[derive(Debug, Clone, PartialEq)]
pub struct StageTrackLayout {
    stage_px: CanvasSizePx,
    col_prefix: Vec<f64>,
    row_prefix: Vec<f64>,
}

impl StageTrackLayout {
    /// Uniform grid track layout matching [`rect_pixel_bounds`].
    pub fn uniform(stage_px: CanvasSizePx) -> Self {
        Self {
            stage_px,
            col_prefix: Vec::new(),
            row_prefix: Vec::new(),
        }
    }

    /// Resolves pixel `(x, y, width, height)` for `rect` inside this stage layout.
    pub fn rect_pixel_bounds(&self, rect: GridRect) -> (f32, f32, f32, f32) {
        let right = usize::from(rect.right());
        let bottom = usize::from(rect.bottom());
        if self.col_prefix.len() > right && self.row_prefix.len() > bottom {
            let pad = f64::from(STAGE_PADDING_PX);
            let gap = f64::from(GRID_GAP_PX);
            let x0 = pad + self.col_prefix[usize::from(rect.col)] + f64::from(rect.col) * gap;
            let x1 = pad + self.col_prefix[right] + f64::from(rect.right().saturating_sub(1)) * gap;
            let y0 = pad + self.row_prefix[usize::from(rect.row)] + f64::from(rect.row) * gap;
            let y1 =
                pad + self.row_prefix[bottom] + f64::from(rect.bottom().saturating_sub(1)) * gap;
            return (x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32);
        }
        rect_pixel_bounds(rect, self.stage_px)
    }

    /// Returns the `id` of another item whose inner 50% core contains `pointer_px`.
    pub fn hit_test_merge_target(
        &self,
        items: &[CanvasItem],
        active_id: &str,
        pointer_px: (f32, f32),
    ) -> Option<String> {
        let (px, py) = pointer_px;
        for item in items {
            if item.id() == active_id {
                continue;
            }
            let (x, y, w, h) = self.rect_pixel_bounds(item.rect());
            let core_x0 = x + w * 0.25;
            let core_x1 = x + w * 0.75;
            let core_y0 = y + h * 0.25;
            let core_y1 = y + h * 0.75;
            if px >= core_x0 && px <= core_x1 && py >= core_y0 && py <= core_y1 {
                return Some(item.id().to_owned());
            }
        }
        None
    }

    /// Maps a stage-relative pixel coordinate to its `(col, row)` index.
    pub fn cell_at_point(&self, pointer_px: (f32, f32)) -> (i32, i32) {
        let (px, py) = pointer_px;
        let col = if self.col_prefix.len() > 1 {
            axis_index_at_px(&self.col_prefix, px)
        } else {
            let (cell_w, _) = stage_cell_metrics_f64(self.stage_px);
            let step = (cell_w + f64::from(GRID_GAP_PX)).max(1.0);
            ((f64::from(px) - f64::from(STAGE_PADDING_PX)) / step).floor() as i32
        };
        let row = if self.row_prefix.len() > 1 {
            axis_index_at_px(&self.row_prefix, py)
        } else {
            let (_, cell_h) = stage_cell_metrics_f64(self.stage_px);
            let step = (cell_h + f64::from(GRID_GAP_PX)).max(1.0);
            ((f64::from(py) - f64::from(STAGE_PADDING_PX)) / step).floor() as i32
        };
        (col, row)
    }
}

fn axis_index_at_px(prefix: &[f64], coord_px: f32) -> i32 {
    let n = prefix.len().saturating_sub(1);
    if n == 0 {
        return 0;
    }
    let pad = f64::from(STAGE_PADDING_PX);
    let gap = f64::from(GRID_GAP_PX);
    let target = f64::from(coord_px);
    if target < pad {
        return -1;
    }
    for k in 0..n {
        let end_px = pad + prefix[k + 1] + (k as f64) * gap + gap * 0.5;
        if target < end_px {
            return k as i32;
        }
    }
    n as i32
}

fn axis_min_cells_i64(n: usize, constraints: &[(usize, usize, i64)]) -> i64 {
    let mut p = vec![0i64; n + 1];
    for end in 1..=n {
        let mut best = p[end - 1] + i64::from(MIN_CELL_PX);
        for &(start, c_end, req) in constraints {
            if c_end == end {
                best = best.max(p[start] + req);
            }
        }
        p[end] = best;
    }
    p[n]
}

fn forward_axis_dp(n: usize, base_cell: f64, constraints: &[(usize, usize, f64)]) -> Vec<f64> {
    let mut p = vec![0.0f64; n + 1];
    for end in 1..=n {
        let mut best = p[end - 1] + base_cell;
        for &(start, c_end, req) in constraints {
            if c_end == end {
                best = best.max(p[start] + req);
            }
        }
        p[end] = best;
    }
    p
}

fn backward_axis_dp(
    n: usize,
    base_cell: f64,
    total: f64,
    constraints: &[(usize, usize, f64)],
) -> Vec<f64> {
    let mut q = vec![total; n + 1];
    for start in (0..n).rev() {
        let mut best = q[start + 1] - base_cell;
        for &(c_start, end, req) in constraints {
            if c_start == start {
                best = best.min(q[end] - req);
            }
        }
        q[start] = best;
    }
    q
}

fn solve_axis_prefix(n: usize, avail: f64, constraints: &[(usize, usize, f64)]) -> Vec<f64> {
    let min_cell = f64::from(MIN_CELL_PX);
    let p_min = forward_axis_dp(n, min_cell, constraints);
    let target = avail.max(p_min[n]);
    let uniform = (target / n as f64).max(min_cell);
    let p_uniform = forward_axis_dp(n, uniform, constraints);
    if p_uniform[n] <= target + 1e-6 {
        return (0..=n).map(|k| k as f64 * uniform).collect();
    }

    let mut lo = min_cell;
    let mut hi = uniform;
    for _ in 0..52 {
        let mid = 0.5 * (lo + hi);
        if forward_axis_dp(n, mid, constraints)[n] <= target {
            lo = mid;
        } else {
            hi = mid;
        }
    }

    let p = forward_axis_dp(n, lo, constraints);
    let q = backward_axis_dp(n, lo, target, constraints);
    let mut prefix = vec![0.0f64; n + 1];
    prefix[n] = target;
    for k in 1..n {
        prefix[k] = 0.5 * (p[k] + q[k]);
    }
    prefix
}

/// Per-item pixel size policy consumed by [`solve_stage_tracks_bounded`].
///
/// `preferred_max_h` is a comfort ceiling: the item never *requires* it, but when every
/// item in a horizontal band shares one, the band is capped and its surplus height is
/// donated to elastic (uncapped) bands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemSizeBounds {
    pub min_w: i32,
    pub min_h: i32,
    pub preferred_max_h: Option<i32>,
}

fn item_size_bounds<F>(
    item: &CanvasItem,
    tabs: &BTreeMap<String, TabRecord>,
    span: (u16, u16),
    bounds_fn: &F,
) -> ItemSizeBounds
where
    F: Fn(&str, (u16, u16)) -> ItemSizeBounds,
{
    match item {
        CanvasItem::Block { tab_id, .. } => tabs.get(tab_id).map_or(
            ItemSizeBounds {
                min_w: 0,
                min_h: 0,
                preferred_max_h: None,
            },
            |tab| bounds_fn(&tab.plugin, span),
        ),
        CanvasItem::Group { tab_ids, .. } => {
            let mut max_w = 0;
            let mut max_h = 0;
            let mut max_cap: Option<i32> = None;
            let mut any = false;
            let mut all_capped = true;
            for tab_id in tab_ids {
                let Some(tab) = tabs.get(tab_id) else {
                    all_capped = false;
                    continue;
                };
                let bounds = bounds_fn(&tab.plugin, span);
                max_w = max_w.max(bounds.min_w);
                max_h = max_h.max(bounds.min_h);
                any = true;
                match bounds.preferred_max_h {
                    Some(cap) => {
                        max_cap = Some(max_cap.map_or(cap, |current: i32| current.max(cap)));
                    }
                    None => all_capped = false,
                }
            }
            if any {
                ItemSizeBounds {
                    min_w: max_w,
                    min_h: max_h.saturating_add(GROUP_HEADER_HEIGHT_PX),
                    preferred_max_h: if all_capped {
                        max_cap.map(|cap| cap.saturating_add(GROUP_HEADER_HEIGHT_PX))
                    } else {
                        None
                    },
                }
            } else {
                ItemSizeBounds {
                    min_w: 0,
                    min_h: GROUP_HEADER_HEIGHT_PX,
                    preferred_max_h: None,
                }
            }
        }
    }
}

/// Computes exact per-track pixel coordinates for `items` inside `stage_px`.
pub fn solve_stage_tracks<F>(
    items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    resize_mode: CanvasResizeMode,
    stage_px: CanvasSizePx,
    min_size_fn: F,
) -> StageTrackLayout
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    solve_stage_tracks_bounded(items, tabs, resize_mode, stage_px, |plugin, span| {
        let (min_w, min_h) = min_size_fn(plugin, span);
        ItemSizeBounds {
            min_w,
            min_h,
            preferred_max_h: None,
        }
    })
}

/// Computes exact per-track pixel coordinates, honoring each item's comfort height ceiling.
///
/// The horizontal axis is identical to `solve_axis_prefix`. On the vertical axis the
/// grid is partitioned into contiguous bands at rows no item crosses; when at least one
/// band is fully comfort-capped and at least one band is elastic, capped bands give up
/// their surplus height and elastic bands absorb it proportionally by row count.
pub fn solve_stage_tracks_bounded<F>(
    items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    resize_mode: CanvasResizeMode,
    stage_px: CanvasSizePx,
    bounds_fn: F,
) -> StageTrackLayout
where
    F: Fn(&str, (u16, u16)) -> ItemSizeBounds,
{
    if items.is_empty() || resize_mode == CanvasResizeMode::FixedScroll {
        return StageTrackLayout::uniform(stage_px);
    }

    let cols = usize::from(GRID_COLS);
    let rows = usize::from(GRID_ROWS);
    let mut x_constraints = Vec::with_capacity(items.len());
    let mut y_constraints = Vec::with_capacity(items.len());
    let mut band_items = Vec::with_capacity(items.len());
    for item in items {
        let rect = item.rect();
        if !rect.fits_in(GRID_COLS, GRID_ROWS) {
            continue;
        }
        let col_span = i64::from(rect.col_span.max(1));
        let row_span = i64::from(rect.row_span.max(1));
        let bounds = item_size_bounds(item, tabs, rect.span(), &bounds_fn);
        let req_w = (i64::from(bounds.min_w) - (col_span - 1) * i64::from(GRID_GAP_PX))
            .max(i64::from(MIN_CELL_PX) * col_span) as f64;
        let req_h = (i64::from(bounds.min_h) - (row_span - 1) * i64::from(GRID_GAP_PX))
            .max(i64::from(MIN_CELL_PX) * row_span) as f64;
        x_constraints.push((usize::from(rect.col), usize::from(rect.right()), req_w));
        y_constraints.push((usize::from(rect.row), usize::from(rect.bottom()), req_h));
        band_items.push((
            usize::from(rect.row),
            usize::from(rect.bottom()),
            bounds.preferred_max_h,
        ));
    }

    let avail_w = f64::from(stage_px.width - H_CHROME_PX);
    let avail_h = f64::from(stage_px.height - V_CHROME_PX);
    StageTrackLayout {
        stage_px,
        col_prefix: solve_axis_prefix(cols, avail_w, &x_constraints),
        row_prefix: solve_row_prefix_bounded(rows, avail_h, &band_items, &y_constraints),
    }
}

/// Contiguous row bands `[start, end)` cut at every row no item strictly crosses.
fn row_bands(items: &[(usize, usize, Option<i32>)], rows: usize) -> Vec<(usize, usize)> {
    let mut bands = Vec::new();
    let mut start = 0;
    for boundary in 1..rows {
        let crossed = items
            .iter()
            .any(|(row, bottom, _)| *row < boundary && boundary < *bottom);
        if !crossed {
            bands.push((start, boundary));
            start = boundary;
        }
    }
    bands.push((start, rows));
    bands
}

fn band_min_cells(band: (usize, usize), constraints: &[(usize, usize, f64)]) -> f64 {
    let (start, end) = band;
    let shifted: Vec<(usize, usize, f64)> = constraints
        .iter()
        .filter(|(s, e, _)| *s >= start && *e <= end)
        .map(|(s, e, req)| (s - start, e - start, *req))
        .collect();
    forward_axis_dp(end - start, f64::from(MIN_CELL_PX), &shifted)[end - start]
}

struct RowBand {
    start: usize,
    end: usize,
    capped: bool,
    cap_cells: f64,
    base_h: f64,
}

fn solve_row_prefix_bounded(
    rows: usize,
    avail: f64,
    items: &[(usize, usize, Option<i32>)],
    constraints: &[(usize, usize, f64)],
) -> Vec<f64> {
    let base = solve_axis_prefix(rows, avail, constraints);
    let bands = row_bands(items, rows);
    if bands.len() < 2 {
        return base;
    }

    let gap = f64::from(GRID_GAP_PX);
    let mut row_bands: Vec<RowBand> = Vec::with_capacity(bands.len());
    let mut has_capped = false;
    let mut has_elastic = false;
    for band in bands {
        let (start, end) = band;
        let caps: Vec<Option<i32>> = items
            .iter()
            .filter(|(row, bottom, _)| *row >= start && *bottom <= end)
            .map(|(_, _, cap)| *cap)
            .collect();
        // A band is capped only when it holds at least one item and every item in it
        // declares a comfort ceiling; an empty band is elastic.
        let capped = !caps.is_empty() && caps.iter().all(Option::is_some);
        let band_rows = end - start;
        let internal_gaps = band_rows.saturating_sub(1) as f64 * gap;
        let cap_cells = if capped {
            has_capped = true;
            let min_cells = band_min_cells(band, constraints);
            let cap_total = caps
                .iter()
                .filter_map(|cap| *cap)
                .map(f64::from)
                .fold(f64::NEG_INFINITY, f64::max)
                .max(min_cells + internal_gaps);
            (cap_total - internal_gaps).max(min_cells)
        } else {
            has_elastic = true;
            f64::INFINITY
        };
        row_bands.push(RowBand {
            start,
            end,
            capped,
            cap_cells,
            base_h: base[end] - base[start],
        });
    }

    if !has_capped || !has_elastic {
        return base;
    }

    let mut surplus = 0.0f64;
    for band in &mut row_bands {
        if band.capped && band.base_h > band.cap_cells + BAND_EPSILON {
            surplus += band.base_h - band.cap_cells;
            band.base_h = band.cap_cells;
        }
    }
    if surplus <= BAND_EPSILON {
        return base;
    }

    let elastic_rows: usize = row_bands
        .iter()
        .filter(|band| !band.capped)
        .map(|band| band.end - band.start)
        .sum();
    if elastic_rows == 0 {
        return base;
    }
    for band in &mut row_bands {
        if !band.capped {
            let share = (band.end - band.start) as f64 / elastic_rows as f64;
            band.base_h += surplus * share;
        }
    }

    let mut prefix = vec![0.0f64; rows + 1];
    for band in &row_bands {
        let band_rows = band.end - band.start;
        let shifted: Vec<(usize, usize, f64)> = constraints
            .iter()
            .filter(|(s, e, _)| *s >= band.start && *e <= band.end)
            .map(|(s, e, req)| (s - band.start, e - band.start, *req))
            .collect();
        let sub = solve_axis_prefix(band_rows, band.base_h, &shifted);
        let offset = prefix[band.start];
        for (index, value) in sub.iter().enumerate() {
            prefix[band.start + index] = offset + value;
        }
    }

    let min_total = forward_axis_dp(rows, f64::from(MIN_CELL_PX), constraints)[rows];
    let target = avail.max(min_total);
    if (prefix[rows] - target).abs() > BAND_EPSILON {
        return base;
    }
    prefix
}

/// Computes the exact minimum stage pixel dimensions required to host `items` without overflow.
///
/// Uses an exact 1D DAG longest path across the `48` column and `32` row grid boundaries so a
/// thin strip (such as a `4`-row bottom player bar) holds its own pixel floor without inflating
/// unrelated rows or columns proportionally.
pub fn compute_min_stage_pixels<F>(
    items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    resize_mode: CanvasResizeMode,
    min_size_fn: F,
) -> CanvasSizePx
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    if items.is_empty() || resize_mode == CanvasResizeMode::FixedScroll {
        return CanvasSizePx {
            width: MIN_STAGE_WIDTH,
            height: MIN_STAGE_HEIGHT,
        };
    }

    let mut x_constraints = Vec::with_capacity(items.len());
    let mut y_constraints = Vec::with_capacity(items.len());
    for item in items {
        let rect = item.rect();
        if !rect.fits_in(GRID_COLS, GRID_ROWS) {
            continue;
        }
        let col_span = i64::from(rect.col_span.max(1));
        let row_span = i64::from(rect.row_span.max(1));
        let (min_w, min_h) = item_min_size_px(item, tabs, rect.span(), &min_size_fn);
        let req_w = (i64::from(min_w) - (col_span - 1) * i64::from(GRID_GAP_PX))
            .max(i64::from(MIN_CELL_PX) * col_span);
        let req_h = (i64::from(min_h) - (row_span - 1) * i64::from(GRID_GAP_PX))
            .max(i64::from(MIN_CELL_PX) * row_span);
        x_constraints.push((usize::from(rect.col), usize::from(rect.right()), req_w));
        y_constraints.push((usize::from(rect.row), usize::from(rect.bottom()), req_h));
    }

    let min_cells_w = axis_min_cells_i64(usize::from(GRID_COLS), &x_constraints);
    let min_cells_h = axis_min_cells_i64(usize::from(GRID_ROWS), &y_constraints);

    CanvasSizePx {
        width: (min_cells_w as i32)
            .saturating_add(H_CHROME_PX)
            .max(MIN_STAGE_WIDTH),
        height: (min_cells_h as i32)
            .saturating_add(V_CHROME_PX)
            .max(MIN_STAGE_HEIGHT),
    }
}

fn layout_fits<F>(
    items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: &F,
) -> bool
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    let (max_cols, max_rows) = bounds_for_mode(resize_mode);
    for (i, a) in items.iter().enumerate() {
        let rect = a.rect();
        if !rect.fits_in(max_cols, max_rows) {
            return false;
        }
        if resize_mode == CanvasResizeMode::FixedScroll {
            let (min_c, min_r) =
                min_span_for_item(a, tabs, rect.span(), live_stage_px, min_size_fn);
            if rect.col_span < min_c || rect.row_span < min_r {
                return false;
            }
        }
        for b in items.iter().skip(i + 1) {
            if rect.overlaps(b.rect()) {
                return false;
            }
        }
    }
    if resize_mode == CanvasResizeMode::FollowNoOverflow {
        let min_stage = compute_min_stage_pixels(items, tabs, resize_mode, min_size_fn);
        return min_stage.width <= live_stage_px.width && min_stage.height <= live_stage_px.height;
    }
    true
}

fn has_no_overlaps_and_in_bounds(items: &[CanvasItem], max_cols: u16, max_rows: u16) -> bool {
    for (i, a) in items.iter().enumerate() {
        if !a.rect().fits_in(max_cols, max_rows) {
            return false;
        }
        for b in items.iter().skip(i + 1) {
            if a.rect().overlaps(b.rect()) {
                return false;
            }
        }
    }
    true
}

fn pick_dodge_candidate(
    work: &[CanvasItem],
    rest_rects: &[GridRect],
    moving_idx: usize,
    active_idx: usize,
    obstacle_rect: GridRect,
    max_cols: u16,
    max_rows: u16,
    blocked: &[(usize, GridRect)],
) -> Option<GridRect> {
    let b_rect = work[moving_idx].rect();
    let rest_b = rest_rects[moving_idx];
    let rest_a = rest_rects[active_idx];
    let active_rect = work[active_idx].rect();

    let mut candidates: Vec<(GridRect, u8)> = Vec::with_capacity(6);
    if obstacle_rect.bottom().saturating_add(b_rect.row_span) <= max_rows {
        candidates.push((
            GridRect::new(
                b_rect.col,
                obstacle_rect.bottom(),
                b_rect.col_span,
                b_rect.row_span,
            ),
            0,
        ));
    }
    if obstacle_rect.right().saturating_add(b_rect.col_span) <= max_cols {
        candidates.push((
            GridRect::new(
                obstacle_rect.right(),
                b_rect.row,
                b_rect.col_span,
                b_rect.row_span,
            ),
            1,
        ));
    }
    if let Some(row) = obstacle_rect.row.checked_sub(b_rect.row_span) {
        candidates.push((
            GridRect::new(b_rect.col, row, b_rect.col_span, b_rect.row_span),
            2,
        ));
    }
    if let Some(col) = obstacle_rect.col.checked_sub(b_rect.col_span) {
        candidates.push((
            GridRect::new(col, b_rect.row, b_rect.col_span, b_rect.row_span),
            3,
        ));
    }
    let swap_tl = GridRect::new(rest_a.col, rest_a.row, b_rect.col_span, b_rect.row_span);
    if swap_tl.fits_in(max_cols, max_rows) {
        candidates.push((swap_tl, 4));
    }
    if let (Some(col), Some(row)) = (
        rest_a.right().checked_sub(b_rect.col_span),
        rest_a.bottom().checked_sub(b_rect.row_span),
    ) {
        let swap_br = GridRect::new(col, row, b_rect.col_span, b_rect.row_span);
        if swap_br.fits_in(max_cols, max_rows) {
            candidates.push((swap_br, 5));
        }
    }

    let mut best: Option<((usize, u8), GridRect)> = None;
    for (cand, tie_rank) in candidates {
        if !cand.fits_in(max_cols, max_rows)
            || cand.overlaps(active_rect)
            || cand.overlaps(obstacle_rect)
            || blocked
                .iter()
                .any(|(idx, r)| *idx == moving_idx && *r == cand)
        {
            continue;
        }
        let l1 =
            usize::from(cand.col.abs_diff(rest_b.col)) + usize::from(cand.row.abs_diff(rest_b.row));
        let secondary = work
            .iter()
            .enumerate()
            .filter(|(k, other)| {
                *k != moving_idx && *k != active_idx && cand.overlaps(other.rect())
            })
            .count();
        let score = (
            l1.saturating_add(64usize.saturating_mul(secondary)),
            tie_rank,
        );
        if best
            .as_ref()
            .is_none_or(|(best_score, _)| score < *best_score)
        {
            best = Some((score, cand));
        }
    }
    best.map(|(_, rect)| rect)
}

fn dodge_attempt(
    rest_items: &[CanvasItem],
    rest_rects: &[GridRect],
    active_idx: usize,
    candidate_rect: GridRect,
    max_cols: u16,
    max_rows: u16,
    blocked: &[(usize, GridRect)],
) -> Result<Vec<CanvasItem>, Option<(usize, GridRect)>> {
    let mut work = rest_items.to_vec();
    *work[active_idx].rect_mut() = candidate_rect;
    let mut wave_depth = vec![u32::MAX; work.len()];
    wave_depth[active_idx] = 0;
    let mut first_displaced: Option<(usize, GridRect)> = None;

    for _pass in 0..MAX_DODGE_PASSES {
        let mut changed = false;

        for i in 0..work.len() {
            if i == active_idx || !work[i].rect().overlaps(candidate_rect) {
                continue;
            }
            let Some(next) = pick_dodge_candidate(
                &work,
                rest_rects,
                i,
                active_idx,
                candidate_rect,
                max_cols,
                max_rows,
                blocked,
            ) else {
                return Err(first_displaced);
            };
            if first_displaced.is_none() {
                first_displaced = Some((i, next));
            }
            *work[i].rect_mut() = next;
            wave_depth[i] = 1;
            changed = true;
        }

        let mut pair_overlap = None;
        for i in 0..work.len() {
            if i == active_idx {
                continue;
            }
            for j in (i + 1)..work.len() {
                if j == active_idx {
                    continue;
                }
                if work[i].rect().overlaps(work[j].rect()) {
                    pair_overlap = Some((i, j));
                    break;
                }
            }
            if pair_overlap.is_some() {
                break;
            }
        }

        if let Some((i, j)) = pair_overlap {
            let (primary_mover, primary_obs, fallback_mover, fallback_obs) =
                if wave_depth[i] < wave_depth[j] {
                    (j, i, i, j)
                } else if wave_depth[j] < wave_depth[i] {
                    (i, j, j, i)
                } else {
                    (j, i, i, j)
                };

            if let Some(next) = pick_dodge_candidate(
                &work,
                rest_rects,
                primary_mover,
                active_idx,
                work[primary_obs].rect(),
                max_cols,
                max_rows,
                blocked,
            ) {
                if first_displaced.is_none() {
                    first_displaced = Some((primary_mover, next));
                }
                *work[primary_mover].rect_mut() = next;
                wave_depth[primary_mover] = wave_depth[primary_obs].saturating_add(1);
                changed = true;
            } else if let Some(next) = pick_dodge_candidate(
                &work,
                rest_rects,
                fallback_mover,
                active_idx,
                work[fallback_obs].rect(),
                max_cols,
                max_rows,
                blocked,
            ) {
                if first_displaced.is_none() {
                    first_displaced = Some((fallback_mover, next));
                }
                *work[fallback_mover].rect_mut() = next;
                wave_depth[fallback_mover] = wave_depth[fallback_obs].saturating_add(1);
                changed = true;
            } else {
                return Err(first_displaced);
            }
        }

        if !changed {
            break;
        }
    }

    if has_no_overlaps_and_in_bounds(&work, max_cols, max_rows) {
        Ok(work)
    } else {
        Err(first_displaced)
    }
}

/// Solves a drag move with zero-gravity `rest_rect` auto-dodge and wall-swap fallback.
pub fn solve_grid_dodge<F>(
    rest_items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    active_id: &str,
    candidate_rect: GridRect,
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: F,
) -> Option<Vec<CanvasItem>>
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    solve_grid_dodge_ref(
        rest_items,
        tabs,
        active_id,
        candidate_rect,
        resize_mode,
        live_stage_px,
        &min_size_fn,
    )
}

fn solve_grid_dodge_ref<F>(
    rest_items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    active_id: &str,
    candidate_rect: GridRect,
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: &F,
) -> Option<Vec<CanvasItem>>
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    let active_idx = rest_items.iter().position(|item| item.id() == active_id)?;
    let (max_cols, max_rows) = bounds_for_mode(resize_mode);
    if !candidate_rect.fits_in(max_cols, max_rows) {
        return None;
    }

    let rest_rects: Vec<GridRect> = rest_items.iter().map(CanvasItem::rect).collect();
    let mut blocked: Vec<(usize, GridRect)> = Vec::new();

    for _attempt in 0..MAX_DODGE_ATTEMPTS {
        match dodge_attempt(
            rest_items,
            &rest_rects,
            active_idx,
            candidate_rect,
            max_cols,
            max_rows,
            &blocked,
        ) {
            Ok(work) if layout_fits(&work, tabs, resize_mode, live_stage_px, min_size_fn) => {
                return Some(work);
            }
            Ok(_) => return None,
            Err(Some(dead_end)) if !blocked.contains(&dead_end) => {
                blocked.push(dead_end);
            }
            Err(_) => return None,
        }
    }

    None
}

/// Solves a drag move at the nearest feasible grid position when the exact drop point is
/// infeasible (for example a wide player bar dropped across tall full-height blocks).
///
/// Tries `desired_rect` first, then a deterministic, bounded candidate set ordered by a
/// row-weighted squared distance (rows cost 1.15x columns) so the resolved layout stays
/// visually close to the pointer without ever overlapping or leaving the grid.
pub fn solve_grid_dodge_nearest<F>(
    rest_items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    active_id: &str,
    desired_rect: GridRect,
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: F,
) -> Option<Vec<CanvasItem>>
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    let (max_cols, max_rows) = bounds_for_mode(resize_mode);
    let span_w = desired_rect.col_span.clamp(1, max_cols);
    let span_h = desired_rect.row_span.clamp(1, max_rows);
    let desired = GridRect::new(
        desired_rect.col.min(max_cols - span_w),
        desired_rect.row.min(max_rows - span_h),
        span_w,
        span_h,
    );

    if let Some(solved) = solve_grid_dodge_ref(
        rest_items,
        tabs,
        active_id,
        desired,
        resize_mode,
        live_stage_px,
        &min_size_fn,
    ) {
        return Some(solved);
    }

    let max_col = i32::from(max_cols - span_w);
    let max_row = i32::from(max_rows - span_h);
    let desired_col = i32::from(desired.col);
    let desired_row = i32::from(desired.row);
    let w = i32::from(span_w);
    let h = i32::from(span_h);

    let mut raw: Vec<(i32, i32)> = Vec::new();
    // Grid edges.
    for col in [0, max_col] {
        for row in [0, max_row] {
            raw.push((col, row));
        }
    }
    // Seams aligned with existing item edges, plus the desired coordinate on the other axis.
    for item in rest_items {
        let rect = item.rect();
        let cols = [
            i32::from(rect.col),
            i32::from(rect.right()),
            i32::from(rect.col) - w,
            i32::from(rect.right()) - w,
        ];
        let rows = [
            i32::from(rect.row),
            i32::from(rect.bottom()),
            i32::from(rect.row) - h,
            i32::from(rect.bottom()) - h,
        ];
        for col in cols {
            raw.push((col, desired_row));
            for row in rows {
                raw.push((col, row));
            }
        }
        for row in rows {
            raw.push((desired_col, row));
        }
    }
    // Bounded local neighborhood around the desired position.
    for delta_col in -NEAREST_DODGE_RADIUS..=NEAREST_DODGE_RADIUS {
        for delta_row in -NEAREST_DODGE_RADIUS..=NEAREST_DODGE_RADIUS {
            raw.push((desired_col + delta_col, desired_row + delta_row));
        }
    }
    // Coarse sweep so a wide tile always finds the full-grid edges in FollowNoOverflow.
    if resize_mode == CanvasResizeMode::FollowNoOverflow {
        let mut col = 0;
        while col <= max_col {
            let mut row = 0;
            while row <= max_row {
                raw.push((col, row));
                row += NEAREST_DODGE_STRIDE;
            }
            col += NEAREST_DODGE_STRIDE;
        }
    }

    let mut clamped: Vec<(u16, u16)> = raw
        .into_iter()
        .map(|(col, row)| (col.clamp(0, max_col) as u16, row.clamp(0, max_row) as u16))
        .collect();
    clamped.sort_unstable();
    clamped.dedup();

    let mut scored: Vec<(i64, u16, u16)> = clamped
        .into_iter()
        .map(|(col, row)| {
            let delta_col = i64::from(col) - i64::from(desired.col);
            let delta_row = i64::from(row) - i64::from(desired.row);
            let weighted_col = delta_col * 100;
            let weighted_row = delta_row * 115;
            (
                weighted_col * weighted_col + weighted_row * weighted_row,
                row,
                col,
            )
        })
        .collect();
    scored.sort_unstable();

    for (_, row, col) in scored.into_iter().take(MAX_NEAREST_CANDIDATES) {
        let candidate = GridRect::new(col, row, span_w, span_h);
        if let Some(solved) = solve_grid_dodge_ref(
            rest_items,
            tabs,
            active_id,
            candidate,
            resize_mode,
            live_stage_px,
            &min_size_fn,
        ) && has_no_overlaps_and_in_bounds(&solved, max_cols, max_rows)
        {
            return Some(solved);
        }
    }
    None
}

#[derive(Clone, Copy)]
enum AxisPush {
    East,
    West,
    South,
    North,
}

fn build_resize_candidate<F>(
    active_item: &CanvasItem,
    tabs: &BTreeMap<String, TabRecord>,
    dir: ResizeDir,
    delta_cells: (i32, i32),
    max_cols: u16,
    max_rows: u16,
    live_stage_px: CanvasSizePx,
    min_size_fn: &F,
) -> Option<GridRect>
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    let rest = active_item.rect();
    if rest.col_span == 0 || rest.row_span == 0 {
        return None;
    }
    let has_w = matches!(dir, ResizeDir::W | ResizeDir::Nw | ResizeDir::Sw);
    let has_e = matches!(dir, ResizeDir::E | ResizeDir::Ne | ResizeDir::Se);
    let has_n = matches!(dir, ResizeDir::N | ResizeDir::Nw | ResizeDir::Ne);
    let has_s = matches!(dir, ResizeDir::S | ResizeDir::Sw | ResizeDir::Se);

    let (mut col, mut col_span) = if has_e {
        let raw_right = i32::from(rest.right())
            .saturating_add(delta_cells.0)
            .clamp(i32::from(rest.col) + 1, i32::from(max_cols)) as u16;
        (rest.col, raw_right - rest.col)
    } else if has_w {
        let fixed_right = rest.right();
        let next_col = i32::from(rest.col)
            .saturating_add(delta_cells.0)
            .clamp(0, i32::from(fixed_right) - 1) as u16;
        (next_col, fixed_right - next_col)
    } else {
        (rest.col, rest.col_span)
    };

    let (mut row, mut row_span) = if has_s {
        let raw_bottom = i32::from(rest.bottom())
            .saturating_add(delta_cells.1)
            .clamp(i32::from(rest.row) + 1, i32::from(max_rows)) as u16;
        (rest.row, raw_bottom - rest.row)
    } else if has_n {
        let fixed_bottom = rest.bottom();
        let next_row = i32::from(rest.row)
            .saturating_add(delta_cells.1)
            .clamp(0, i32::from(fixed_bottom) - 1) as u16;
        (next_row, fixed_bottom - next_row)
    } else {
        (rest.row, rest.row_span)
    };

    let (min_c, min_r) = min_span_for_item(
        active_item,
        tabs,
        (col_span, row_span),
        live_stage_px,
        min_size_fn,
    );
    if col_span < min_c {
        if has_e {
            col_span = min_c.min(max_cols.saturating_sub(col));
        } else if has_w {
            col = rest.right().saturating_sub(min_c);
            col_span = rest.right() - col;
        }
    }
    if row_span < min_r {
        if has_s {
            row_span = min_r.min(max_rows.saturating_sub(row));
        } else if has_n {
            row = rest.bottom().saturating_sub(min_r);
            row_span = rest.bottom() - row;
        }
    }

    let cand = GridRect::new(col, row, col_span, row_span);
    if !cand.fits_in(max_cols, max_rows) {
        return None;
    }
    let (final_min_c, final_min_r) =
        min_span_for_item(active_item, tabs, cand.span(), live_stage_px, min_size_fn);
    if cand.col_span < final_min_c || cand.row_span < final_min_r {
        return None;
    }
    Some(cand)
}

fn push_axis_rect(rect: GridRect, axis: AxisPush, limit: u16, span: u16) -> Option<GridRect> {
    match axis {
        AxisPush::East => Some(GridRect::new(limit, rect.row, span, rect.row_span)),
        AxisPush::West => limit
            .checked_sub(span)
            .map(|col| GridRect::new(col, rect.row, span, rect.row_span)),
        AxisPush::South => Some(GridRect::new(rect.col, limit, rect.col_span, span)),
        AxisPush::North => limit
            .checked_sub(span)
            .map(|row| GridRect::new(rect.col, row, rect.col_span, span)),
    }
}

fn needs_push(rect: GridRect, axis: AxisPush, limit: u16) -> bool {
    match axis {
        AxisPush::East => rect.col < limit,
        AxisPush::West => rect.right() > limit,
        AxisPush::South => rect.row < limit,
        AxisPush::North => rect.bottom() > limit,
    }
}

fn next_push_limit(cand: GridRect, axis: AxisPush) -> u16 {
    match axis {
        AxisPush::East => cand.right(),
        AxisPush::West => cand.col,
        AxisPush::South => cand.bottom(),
        AxisPush::North => cand.row,
    }
}

struct ResizeContext<'a, F> {
    tabs: &'a BTreeMap<String, TabRecord>,
    active_idx: usize,
    max_cols: u16,
    max_rows: u16,
    live_stage_px: CanvasSizePx,
    min_size_fn: &'a F,
}

fn resolve_push_along_axis<F>(
    ctx: &ResizeContext<'_, F>,
    work: &mut Vec<CanvasItem>,
    item_idx: usize,
    axis: AxisPush,
    limit: u16,
    depth: usize,
) -> bool
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    if depth > work.len() {
        return false;
    }
    let r = work[item_idx].rect();
    if !needs_push(r, axis, limit) {
        return true;
    }

    let orig_span = match axis {
        AxisPush::East | AxisPush::West => r.col_span,
        AxisPush::South | AxisPush::North => r.row_span,
    };
    let max_span_bound = match axis {
        AxisPush::East | AxisPush::West => ctx.max_cols,
        AxisPush::South | AxisPush::North => ctx.max_rows,
    };

    // Try translating outward first (orig_span), then compressing down in descending order
    // so neighbors shed the minimum cells needed after hitting a wall or neighbor chain.
    for span in std::iter::once(orig_span).chain((1..orig_span.min(max_span_bound)).rev()) {
        let Some(cand) = push_axis_rect(r, axis, limit, span) else {
            continue;
        };
        if !cand.fits_in(ctx.max_cols, ctx.max_rows) {
            continue;
        }
        let (min_c, min_r) = min_span_for_item(
            &work[item_idx],
            ctx.tabs,
            cand.span(),
            ctx.live_stage_px,
            ctx.min_size_fn,
        );
        if cand.col_span < min_c || cand.row_span < min_r {
            continue;
        }
        let saved = work.clone();
        *work[item_idx].rect_mut() = cand;
        let next_limit = next_push_limit(cand, axis);
        let colliding: Vec<usize> = (0..work.len())
            .filter(|&k| k != item_idx && k != ctx.active_idx && work[k].rect().overlaps(cand))
            .collect();
        let ok = colliding
            .into_iter()
            .all(|k| resolve_push_along_axis(ctx, work, k, axis, next_limit, depth + 1));
        if ok {
            return true;
        }
        *work = saved;
    }

    false
}

fn belongs_to_axis(rest_a: GridRect, rest_k: GridRect, axis: AxisPush) -> bool {
    match axis {
        AxisPush::East => rest_k.col >= rest_a.right(),
        AxisPush::West => rest_k.right() <= rest_a.col,
        AxisPush::South => rest_k.row >= rest_a.bottom(),
        AxisPush::North => rest_k.bottom() <= rest_a.row,
    }
}

fn try_resize_axes<F>(
    rest_items: &[CanvasItem],
    active_idx: usize,
    candidate_rect: GridRect,
    axes: &[AxisPush],
    tabs: &BTreeMap<String, TabRecord>,
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: &F,
) -> Option<Vec<CanvasItem>>
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    let (max_cols, max_rows) = bounds_for_mode(resize_mode);
    let ctx = ResizeContext {
        tabs,
        active_idx,
        max_cols,
        max_rows,
        live_stage_px,
        min_size_fn,
    };
    let rest_a = rest_items[active_idx].rect();
    let mut work = rest_items.to_vec();
    *work[active_idx].rect_mut() = candidate_rect;

    for (axis_idx, &axis) in axes.iter().enumerate() {
        let is_last_axis = axis_idx + 1 == axes.len();
        let limit = match axis {
            AxisPush::East => candidate_rect.right(),
            AxisPush::West => candidate_rect.col,
            AxisPush::South => candidate_rect.bottom(),
            AxisPush::North => candidate_rect.row,
        };
        let overlapping: Vec<usize> = (0..work.len())
            .filter(|&k| {
                k != active_idx
                    && work[k].rect().overlaps(candidate_rect)
                    && (is_last_axis || belongs_to_axis(rest_a, rest_items[k].rect(), axis))
            })
            .collect();
        for k in overlapping {
            if !work[k].rect().overlaps(candidate_rect) {
                continue;
            }
            let saved = work.clone();
            if !resolve_push_along_axis(&ctx, &mut work, k, axis, limit, 0) {
                if !is_last_axis {
                    // Leave diagonal corner item for the second resize axis to resolve.
                    work = saved;
                } else {
                    return None;
                }
            }
        }
    }

    if layout_fits(&work, tabs, resize_mode, live_stage_px, min_size_fn) {
        Some(work)
    } else {
        None
    }
}

/// Solves an 8-way resize by translating colliding neighbors outward first, then compressing down
/// to their span-aware minimums before hard-stopping cleanly.
pub fn solve_grid_resize<F>(
    rest_items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    active_id: &str,
    dir: ResizeDir,
    delta_cells: (i32, i32),
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: F,
) -> Option<Vec<CanvasItem>>
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    let active_idx = rest_items.iter().position(|item| item.id() == active_id)?;
    let (max_cols, max_rows) = bounds_for_mode(resize_mode);
    let candidate_rect = build_resize_candidate(
        &rest_items[active_idx],
        tabs,
        dir,
        delta_cells,
        max_cols,
        max_rows,
        live_stage_px,
        &min_size_fn,
    )?;

    let primary_axes: Vec<AxisPush> = match dir {
        ResizeDir::E => vec![AxisPush::East],
        ResizeDir::W => vec![AxisPush::West],
        ResizeDir::S => vec![AxisPush::South],
        ResizeDir::N => vec![AxisPush::North],
        ResizeDir::Se => vec![AxisPush::East, AxisPush::South],
        ResizeDir::Sw => vec![AxisPush::West, AxisPush::South],
        ResizeDir::Ne => vec![AxisPush::East, AxisPush::North],
        ResizeDir::Nw => vec![AxisPush::West, AxisPush::North],
    };

    if let Some(solved) = try_resize_axes(
        rest_items,
        active_idx,
        candidate_rect,
        &primary_axes,
        tabs,
        resize_mode,
        live_stage_px,
        &min_size_fn,
    ) {
        return Some(solved);
    }

    if primary_axes.len() == 2 {
        let alt_axes = [primary_axes[1], primary_axes[0]];
        if let Some(solved) = try_resize_axes(
            rest_items,
            active_idx,
            candidate_rect,
            &alt_axes,
            tabs,
            resize_mode,
            live_stage_px,
            &min_size_fn,
        ) {
            return Some(solved);
        }
    }

    None
}

/// Tests whether `pointer_px` falls inside the inner 50% core (25% inset on each edge)
/// of any stationary item other than `active_id`.
pub fn hit_test_merge_target(
    items: &[CanvasItem],
    active_id: &str,
    pointer_px: (f32, f32),
    stage_px: CanvasSizePx,
) -> Option<String> {
    if !pointer_px.0.is_finite() || !pointer_px.1.is_finite() {
        return None;
    }
    for item in items {
        if item.id() == active_id {
            continue;
        }
        let (x, y, w, h) = rect_pixel_bounds(item.rect(), stage_px);
        let core_left = x + 0.25 * w;
        let core_right = x + 0.75 * w;
        let core_top = y + 0.25 * h;
        let core_bottom = y + 0.75 * h;
        if pointer_px.0 >= core_left
            && pointer_px.0 <= core_right
            && pointer_px.1 >= core_top
            && pointer_px.1 <= core_bottom
        {
            return Some(item.id().to_owned());
        }
    }
    None
}

fn remove_tabs_from_group(
    id: &str,
    tab_ids: &[String],
    active_tab_id: &str,
    rect: GridRect,
    remove_ids: &[String],
) -> Option<CanvasItem> {
    let remaining: Vec<String> = tab_ids
        .iter()
        .filter(|tab_id| !remove_ids.contains(tab_id))
        .cloned()
        .collect();
    match remaining.len() {
        0 => None,
        1 => Some(CanvasItem::Block {
            id: id.to_owned(),
            tab_id: remaining[0].clone(),
            rect,
        }),
        _ => {
            let next_active = if remaining.iter().any(|tab| tab == active_tab_id) {
                active_tab_id.to_owned()
            } else {
                remaining[0].clone()
            };
            Some(CanvasItem::Group {
                id: id.to_owned(),
                tab_ids: remaining,
                active_tab_id: next_active,
                rect,
            })
        }
    }
}

/// Merges `source_tab_ids` into `target_item_id`, expanding the target and dodging neighbors if
/// the resulting `Group` header / member minimum size exceeds the target's current span.
pub fn merge_into_item<F>(
    rest_items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    source_tab_ids: &[String],
    target_item_id: &str,
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: F,
) -> Option<Vec<CanvasItem>>
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    if source_tab_ids.is_empty() || source_tab_ids.iter().any(String::is_empty) {
        return None;
    }
    let target_item = rest_items.iter().find(|item| item.id() == target_item_id)?;
    if source_tab_ids
        .iter()
        .any(|tab_id| target_item.contains_tab(tab_id))
    {
        return None;
    }

    let (max_cols, max_rows) = bounds_for_mode(resize_mode);
    let mut updated_items: Vec<CanvasItem> = Vec::with_capacity(rest_items.len());

    for item in rest_items {
        if item.id() == target_item_id {
            let mut combined = item.tab_ids().to_vec();
            for tab_id in source_tab_ids {
                if !combined.contains(tab_id) {
                    combined.push(tab_id.clone());
                }
            }
            if combined.len() < 2 {
                return None;
            }
            updated_items.push(CanvasItem::Group {
                id: item.id().to_owned(),
                tab_ids: combined,
                active_tab_id: source_tab_ids[0].clone(),
                rect: item.rect(),
            });
            continue;
        }

        match item {
            CanvasItem::Block { id, tab_id, rect } => {
                if !source_tab_ids.contains(tab_id) {
                    updated_items.push(CanvasItem::Block {
                        id: id.clone(),
                        tab_id: tab_id.clone(),
                        rect: *rect,
                    });
                }
            }
            CanvasItem::Group {
                id,
                tab_ids,
                active_tab_id,
                rect,
            } => {
                if let Some(updated) =
                    remove_tabs_from_group(id, tab_ids, active_tab_id, *rect, source_tab_ids)
                {
                    updated_items.push(updated);
                }
            }
        }
    }

    let target_idx = updated_items
        .iter()
        .position(|item| item.id() == target_item_id)?;
    let orig_rect = updated_items[target_idx].rect();
    let (mut min_c, mut min_r) = min_span_for_item(
        &updated_items[target_idx],
        tabs,
        orig_rect.span(),
        live_stage_px,
        &min_size_fn,
    );
    let mut req_c = orig_rect.col_span.max(min_c);
    let mut req_r = orig_rect.row_span.max(min_r);
    // Re-evaluate once if adaptive `min_size_fn` changes with the expanded span.
    (min_c, min_r) = min_span_for_item(
        &updated_items[target_idx],
        tabs,
        (req_c, req_r),
        live_stage_px,
        &min_size_fn,
    );
    req_c = req_c.max(min_c);
    req_r = req_r.max(min_r);

    if req_c > max_cols || req_r > max_rows {
        return None;
    }

    let expanded_rect = GridRect::new(
        orig_rect.col.min(max_cols - req_c),
        orig_rect.row.min(max_rows - req_r),
        req_c,
        req_r,
    );

    if expanded_rect == orig_rect {
        return layout_fits(
            &updated_items,
            tabs,
            resize_mode,
            live_stage_px,
            &min_size_fn,
        )
        .then_some(updated_items);
    }

    solve_grid_dodge_ref(
        &updated_items,
        tabs,
        target_item_id,
        expanded_rect,
        resize_mode,
        live_stage_px,
        &min_size_fn,
    )
}

/// Extracts `tab_id` from `group_id` into a new standalone `Block` (unwrapping a 2-tab `Group`
/// back into a headerless `Block` for the survivor).
#[expect(
    clippy::too_many_arguments,
    reason = "public canvas solver signature keeps explicit parameters matching the rv-core spec"
)]
pub fn extract_from_group<F>(
    items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    group_id: &str,
    tab_id: &str,
    new_item_id: String,
    default_span: (u16, u16),
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: F,
) -> Option<Vec<CanvasItem>>
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    if new_item_id.is_empty() || items.iter().any(|item| item.id() == new_item_id) {
        return None;
    }

    let mut found = false;
    let mut base_items = Vec::with_capacity(items.len());
    for item in items {
        if item.id() != group_id {
            base_items.push(item.clone());
            continue;
        }
        let CanvasItem::Group {
            id,
            tab_ids,
            active_tab_id,
            rect,
        } = item
        else {
            return None;
        };
        if !tab_ids.iter().any(|candidate| candidate == tab_id) {
            return None;
        }
        found = true;
        let remove = [tab_id.to_owned()];
        if let Some(updated) = remove_tabs_from_group(id, tab_ids, active_tab_id, *rect, &remove) {
            base_items.push(updated);
        }
    }

    if !found {
        return None;
    }

    auto_place_block(
        &base_items,
        tabs,
        new_item_id,
        tab_id.to_owned(),
        default_span,
        resize_mode,
        live_stage_px,
        min_size_fn,
    )
}

fn find_free_rect(
    items: &[CanvasItem],
    max_cols: u16,
    max_rows: u16,
    span_w: u16,
    span_h: u16,
) -> Option<GridRect> {
    if span_w == 0 || span_h == 0 || span_w > max_cols || span_h > max_rows {
        return None;
    }
    for row in 0..=(max_rows - span_h) {
        for col in 0..=(max_cols - span_w) {
            let cand = GridRect::new(col, row, span_w, span_h);
            if items.iter().all(|item| !item.rect().overlaps(cand)) {
                return Some(cand);
            }
        }
    }
    None
}

struct PlacementContext<'a, F> {
    tabs: &'a BTreeMap<String, TabRecord>,
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: &'a F,
}

fn place_in_free_region<F>(
    ctx: &PlacementContext<'_, F>,
    items: &[CanvasItem],
    new_item: &CanvasItem,
    start_w: u16,
    start_h: u16,
) -> Option<Vec<CanvasItem>>
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    let (max_cols, max_rows) = bounds_for_mode(ctx.resize_mode);
    for w in (1..=start_w).rev() {
        for h in (1..=start_h).rev() {
            let (mc, mr) = min_span_for_item(
                new_item,
                ctx.tabs,
                (w, h),
                ctx.live_stage_px,
                ctx.min_size_fn,
            );
            if w < mc || h < mr {
                continue;
            }
            if let Some(rect) = find_free_rect(items, max_cols, max_rows, w, h) {
                let mut next = items.to_vec();
                let mut placed = new_item.clone();
                *placed.rect_mut() = rect;
                next.push(placed);
                if layout_fits(
                    &next,
                    ctx.tabs,
                    ctx.resize_mode,
                    ctx.live_stage_px,
                    ctx.min_size_fn,
                ) {
                    return Some(next);
                }
            }
        }
    }
    None
}

fn try_carve_placement<F>(
    ctx: &PlacementContext<'_, F>,
    items: &[CanvasItem],
    host_idx: usize,
    shrunk_host_rect: GridRect,
    preferred_rect: GridRect,
    span_wh: (u16, u16),
    new_item: &CanvasItem,
) -> Option<Vec<CanvasItem>>
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    let (max_cols, max_rows) = bounds_for_mode(ctx.resize_mode);
    let mut base = items.to_vec();
    *base[host_idx].rect_mut() = shrunk_host_rect;

    let rect = if preferred_rect.fits_in(max_cols, max_rows)
        && base
            .iter()
            .all(|existing| !existing.rect().overlaps(preferred_rect))
    {
        preferred_rect
    } else {
        find_free_rect(&base, max_cols, max_rows, span_wh.0, span_wh.1)?
    };

    let mut placed = new_item.clone();
    *placed.rect_mut() = rect;
    base.push(placed);
    layout_fits(
        &base,
        ctx.tabs,
        ctx.resize_mode,
        ctx.live_stage_px,
        ctx.min_size_fn,
    )
    .then_some(base)
}

/// Places `new_item` (preserving `Block` or `Group` payload) into the first valid free region,
/// or carves space from the item with the largest slack when the grid cannot fit it directly.
fn place_or_carve_item<F>(
    ctx: &PlacementContext<'_, F>,
    items: &[CanvasItem],
    new_item: &CanvasItem,
    preferred_span: (u16, u16),
) -> Option<Vec<CanvasItem>>
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    if new_item.id().is_empty() || items.iter().any(|item| item.id() == new_item.id()) {
        return None;
    }

    let (max_cols, max_rows) = bounds_for_mode(ctx.resize_mode);
    let clamped_pref = (
        preferred_span.0.clamp(1, max_cols),
        preferred_span.1.clamp(1, max_rows),
    );
    let (init_min_c, init_min_r) = min_span_for_item(
        new_item,
        ctx.tabs,
        clamped_pref,
        ctx.live_stage_px,
        ctx.min_size_fn,
    );
    let start_w = clamped_pref.0.max(init_min_c).min(max_cols);
    let start_h = clamped_pref.1.max(init_min_r).min(max_rows);

    if let Some(placed) = place_in_free_region(ctx, items, new_item, start_w, start_h) {
        return Some(placed);
    }

    // Phase 2: carve space from existing items ordered by descending cell slack.
    let mut ranked_items: Vec<(usize, u32, u16, u16)> = items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            let rect = item.rect();
            let (min_c, min_r) = min_span_for_item(
                item,
                ctx.tabs,
                rect.span(),
                ctx.live_stage_px,
                ctx.min_size_fn,
            );
            let area = u32::from(rect.col_span) * u32::from(rect.row_span);
            let min_area = u32::from(min_c) * u32::from(min_r);
            (idx, area.saturating_sub(min_area), min_c, min_r)
        })
        .filter(|(_, slack, _, _)| *slack > 0)
        .collect();
    ranked_items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    for (idx, _, host_min_c, host_min_r) in ranked_items {
        let host_rect = items[idx].rect();
        let max_carve_w = host_rect.col_span.saturating_sub(host_min_c);
        let max_carve_h = host_rect.row_span.saturating_sub(host_min_r);

        for w in (1..=start_w).rev() {
            for h in (1..=start_h).rev() {
                let (mc, mr) = min_span_for_item(
                    new_item,
                    ctx.tabs,
                    (w, h),
                    ctx.live_stage_px,
                    ctx.min_size_fn,
                );
                if w < mc || h < mr {
                    continue;
                }

                // Try carving from host's right edge.
                if max_carve_w >= 1 {
                    let shrink_w = w.min(max_carve_w);
                    let shrunk = GridRect::new(
                        host_rect.col,
                        host_rect.row,
                        host_rect.col_span - shrink_w,
                        host_rect.row_span,
                    );
                    let preferred =
                        GridRect::new(host_rect.right() - shrink_w, host_rect.row, w, h);
                    if let Some(next) =
                        try_carve_placement(ctx, items, idx, shrunk, preferred, (w, h), new_item)
                    {
                        return Some(next);
                    }
                }

                // Try carving from host's bottom edge.
                if max_carve_h >= 1 {
                    let shrink_h = h.min(max_carve_h);
                    let shrunk = GridRect::new(
                        host_rect.col,
                        host_rect.row,
                        host_rect.col_span,
                        host_rect.row_span - shrink_h,
                    );
                    let preferred =
                        GridRect::new(host_rect.col, host_rect.bottom() - shrink_h, w, h);
                    if let Some(next) =
                        try_carve_placement(ctx, items, idx, shrunk, preferred, (w, h), new_item)
                    {
                        return Some(next);
                    }
                }
            }
        }
    }

    None
}

/// Auto-places a new `Block` onto the first free grid region, or carves space from the item
/// with the largest slack when the stage is full.
pub fn auto_place_block<F>(
    items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    new_item_id: String,
    tab_id: String,
    preferred_span: (u16, u16),
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: F,
) -> Option<Vec<CanvasItem>>
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    if new_item_id.is_empty() || tab_id.is_empty() {
        return None;
    }
    let ctx = PlacementContext {
        tabs,
        resize_mode,
        live_stage_px,
        min_size_fn: &min_size_fn,
    };
    let new_item = CanvasItem::Block {
        id: new_item_id,
        tab_id,
        rect: GridRect::new(0, 0, preferred_span.0.max(1), preferred_span.1.max(1)),
    };
    place_or_carve_item(&ctx, items, &new_item, preferred_span)
}

/// Compacts items placed across the larger `FixedScroll` space back into the `24 x 16`
/// `FollowNoOverflow` grid with zero overlap.
pub fn compact_to_follow_grid<F>(
    items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    live_stage_px: CanvasSizePx,
    min_size_fn: F,
) -> Option<Vec<CanvasItem>>
where
    F: Fn(&str, (u16, u16)) -> (i32, i32),
{
    if items.is_empty() {
        return Some(Vec::new());
    }

    if layout_fits(
        items,
        tabs,
        CanvasResizeMode::FollowNoOverflow,
        live_stage_px,
        &min_size_fn,
    ) {
        return Some(items.to_vec());
    }

    let max_right = items
        .iter()
        .map(|item| item.rect().right())
        .max()
        .unwrap_or(GRID_COLS)
        .max(GRID_COLS);
    let max_bottom = items
        .iter()
        .map(|item| item.rect().bottom())
        .max()
        .unwrap_or(GRID_ROWS)
        .max(GRID_ROWS);

    let scale_x = f64::from(GRID_COLS) / f64::from(max_right);
    let scale_y = f64::from(GRID_ROWS) / f64::from(max_bottom);

    let mut mapped: Vec<(usize, CanvasItem, GridRect)> = items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            let r = item.rect();
            let raw_col = (f64::from(r.col) * scale_x).floor() as u16;
            let raw_row = (f64::from(r.row) * scale_y).floor() as u16;
            let raw_right = (f64::from(r.right()) * scale_x)
                .round()
                .max(f64::from(raw_col) + 1.0) as u16;
            let raw_bottom = (f64::from(r.bottom()) * scale_y)
                .round()
                .max(f64::from(raw_row) + 1.0) as u16;
            let mut span_w = raw_right.saturating_sub(raw_col).clamp(1, GRID_COLS);
            let mut span_h = raw_bottom.saturating_sub(raw_row).clamp(1, GRID_ROWS);
            let (min_c, min_r) =
                min_span_for_item(item, tabs, (span_w, span_h), live_stage_px, &min_size_fn);
            if min_c > GRID_COLS || min_r > GRID_ROWS {
                return (idx, item.clone(), r);
            }
            span_w = span_w.max(min_c).min(GRID_COLS);
            span_h = span_h.max(min_r).min(GRID_ROWS);
            let col = raw_col.min(GRID_COLS - span_w);
            let row = raw_row.min(GRID_ROWS - span_h);
            let cand_rect = GridRect::new(col, row, span_w, span_h);
            let mut updated = item.clone();
            *updated.rect_mut() = cand_rect;
            (idx, updated, cand_rect)
        })
        .collect();

    // Check if proportional mapping already produces a clean layout.
    let direct: Vec<CanvasItem> = mapped.iter().map(|(_, item, _)| item.clone()).collect();
    if layout_fits(
        &direct,
        tabs,
        CanvasResizeMode::FollowNoOverflow,
        live_stage_px,
        &min_size_fn,
    ) {
        return Some(direct);
    }

    let placement_ctx = PlacementContext {
        tabs,
        resize_mode: CanvasResizeMode::FollowNoOverflow,
        live_stage_px,
        min_size_fn: &min_size_fn,
    };

    // Otherwise settle sequentially: keep each scaled rect if free, or dodge/carve while preserving Groups.
    let mut settled: Vec<(usize, CanvasItem)> = Vec::with_capacity(mapped.len());
    for (idx, mut item, desired) in mapped.drain(..) {
        let current_items: Vec<CanvasItem> = settled.iter().map(|(_, it)| it.clone()).collect();
        if desired.fits_in(GRID_COLS, GRID_ROWS)
            && current_items
                .iter()
                .all(|existing| !existing.rect().overlaps(desired))
        {
            *item.rect_mut() = desired;
            settled.push((idx, item));
            continue;
        }

        // Try dodging existing settled items in FollowNoOverflow.
        let mut with_candidate = current_items.clone();
        *item.rect_mut() = desired;
        with_candidate.push(item.clone());
        if let Some(dodged) = solve_grid_dodge_ref(
            &with_candidate,
            tabs,
            item.id(),
            desired,
            CanvasResizeMode::FollowNoOverflow,
            live_stage_px,
            &min_size_fn,
        ) && let Some(placed_last) = dodged.last().cloned()
        {
            for (slot, next_item) in settled.iter_mut().zip(dodged.iter()) {
                slot.1 = next_item.clone();
            }
            settled.push((idx, placed_last));
            continue;
        }

        // Fall back to shared free-region placement or slack carving preserving `item` (`Block` or `Group`).
        let placed = place_or_carve_item(&placement_ctx, &current_items, &item, desired.span())?;
        let placed_last = placed.last()?.clone();
        for (slot, next_item) in settled.iter_mut().zip(placed.iter()) {
            slot.1 = next_item.clone();
        }
        settled.push((idx, placed_last));
    }

    settled.sort_by_key(|(idx, _)| *idx);
    let result: Vec<CanvasItem> = settled.into_iter().map(|(_, item)| item).collect();
    layout_fits(
        &result,
        tabs,
        CanvasResizeMode::FollowNoOverflow,
        live_stage_px,
        &min_size_fn,
    )
    .then_some(result)
}
