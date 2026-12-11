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
const NEAREST_DODGE_RADIUS: i32 = 6;
const NEAREST_DODGE_STRIDE: i32 = 4;
const MAX_NEAREST_CANDIDATES: usize = 96;
const STACK_AXIS_LEN: usize = 65;

pub(crate) const fn bounds_for_mode(resize_mode: CanvasResizeMode) -> (u16, u16) {
    match resize_mode {
        CanvasResizeMode::FollowNoOverflow => (GRID_COLS, GRID_ROWS),
        CanvasResizeMode::FixedScroll => (MAX_SCROLL_GRID_COLS, MAX_SCROLL_GRID_ROWS),
    }
}

fn stage_cell_metrics_f64(stage_px: CanvasSizePx) -> (f64, f64) {
    (
        (f64::from(stage_px.width - H_CHROME_PX) / f64::from(GRID_COLS))
            .max(f64::from(MIN_CELL_PX)),
        (f64::from(stage_px.height - V_CHROME_PX) / f64::from(GRID_ROWS))
            .max(f64::from(MIN_CELL_PX)),
    )
}

pub fn stage_cell_metrics(stage_px: CanvasSizePx) -> (f32, f32) {
    let (w, h) = stage_cell_metrics_f64(stage_px);
    (w as f32, h as f32)
}

pub fn rect_pixel_bounds(rect: GridRect, stage_px: CanvasSizePx) -> (f32, f32, f32, f32) {
    let (cw, ch) = stage_cell_metrics_f64(stage_px);
    let (gap, pad) = (f64::from(GRID_GAP_PX), f64::from(STAGE_PADDING_PX));
    let x = pad + f64::from(rect.col) * (cw + gap);
    let y = pad + f64::from(rect.row) * (ch + gap);
    let w = f64::from(rect.col_span) * cw + f64::from(rect.col_span.saturating_sub(1)) * gap;
    let h = f64::from(rect.row_span) * ch + f64::from(rect.row_span.saturating_sub(1)) * gap;
    (x as f32, y as f32, w as f32, h as f32)
}

fn min_cells_for_px(min_px: i32, cell_px: f64) -> u16 {
    if min_px <= 0 {
        return 1;
    }
    let gap = f64::from(GRID_GAP_PX);
    // Subtract 1e-9 in f64 so exact cell multiples do not round up from float drift.
    let cells = ((f64::from(min_px) + gap) / (cell_px + gap) - 1e-9).ceil();
    cells.clamp(1.0, f64::from(u16::MAX)) as u16
}

#[inline]
fn req_cells_i64(min_px: i32, span: u16) -> i64 {
    let span = i64::from(span.max(1));
    (i64::from(min_px) - (span - 1) * i64::from(GRID_GAP_PX)).max(i64::from(MIN_CELL_PX) * span)
}

/// Per-item pixel size policy consumed by [`solve_stage_tracks_bounded`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemSizeBounds {
    pub min_w: i32,
    pub min_h: i32,
    pub preferred_max_h: Option<i32>,
}

#[inline]
fn item_size_bounds<F: Fn(&str, (u16, u16)) -> ItemSizeBounds>(
    item: &CanvasItem,
    tabs: &BTreeMap<String, TabRecord>,
    span: (u16, u16),
    bounds_fn: &F,
) -> ItemSizeBounds {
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
            let (mut max_w, mut max_h, mut any, mut all_capped) = (0, 0, false, true);
            let mut max_cap: Option<i32> = None;
            for tab_id in tab_ids {
                let Some(tab) = tabs.get(tab_id) else {
                    all_capped = false;
                    continue;
                };
                let b = bounds_fn(&tab.plugin, span);
                max_w = max_w.max(b.min_w);
                max_h = max_h.max(b.min_h);
                any = true;
                match b.preferred_max_h {
                    Some(c) => max_cap = Some(max_cap.map_or(c, |cur| cur.max(c))),
                    None => all_capped = false,
                }
            }
            ItemSizeBounds {
                min_w: if any { max_w } else { 0 },
                min_h: if any {
                    max_h.saturating_add(GROUP_HEADER_HEIGHT_PX)
                } else {
                    GROUP_HEADER_HEIGHT_PX
                },
                preferred_max_h: (any && all_capped)
                    .then(|| max_cap.map(|c| c.saturating_add(GROUP_HEADER_HEIGHT_PX)))
                    .flatten(),
            }
        }
    }
}

#[inline]
fn item_min_size_px<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    item: &CanvasItem,
    tabs: &BTreeMap<String, TabRecord>,
    span: (u16, u16),
    min_size_fn: &F,
) -> (i32, i32) {
    let b = item_size_bounds(item, tabs, span, &|plugin, s| {
        let (min_w, min_h) = min_size_fn(plugin, s);
        ItemSizeBounds {
            min_w,
            min_h,
            preferred_max_h: None,
        }
    });
    (b.min_w, b.min_h)
}

fn min_span_for_item<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    item: &CanvasItem,
    tabs: &BTreeMap<String, TabRecord>,
    span: (u16, u16),
    stage_px: CanvasSizePx,
    min_size_fn: &F,
) -> (u16, u16) {
    let (cw, ch) = stage_cell_metrics_f64(stage_px);
    let (mw, mh) = item_min_size_px(item, tabs, span, min_size_fn);
    (min_cells_for_px(mw, cw), min_cells_for_px(mh, ch))
}

/// Exact per-track pixel geometry for a canvas stage.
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
        let (right, bottom) = (usize::from(rect.right()), usize::from(rect.bottom()));
        if self.col_prefix.len() > right && self.row_prefix.len() > bottom {
            let (pad, gap) = (f64::from(STAGE_PADDING_PX), f64::from(GRID_GAP_PX));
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
        if !px.is_finite() || !py.is_finite() {
            return None;
        }
        items.iter().find_map(|item| {
            if item.id() == active_id {
                return None;
            }
            let (x, y, w, h) = self.rect_pixel_bounds(item.rect());
            (px >= x + w * 0.25 && px <= x + w * 0.75 && py >= y + h * 0.25 && py <= y + h * 0.75)
                .then(|| item.id().to_owned())
        })
    }

    /// Maps a stage-relative pixel coordinate to its `(col, row)` index.
    pub fn cell_at_point(&self, pointer_px: (f32, f32)) -> (i32, i32) {
        let (cw, ch) = stage_cell_metrics_f64(self.stage_px);
        let resolve = |prefix: &[f64], coord: f32, cell: f64| {
            if prefix.len() > 1 {
                axis_index_at_px(prefix, coord)
            } else {
                let step = (cell + f64::from(GRID_GAP_PX)).max(1.0);
                ((f64::from(coord) - f64::from(STAGE_PADDING_PX)) / step).floor() as i32
            }
        };
        (
            resolve(&self.col_prefix, pointer_px.0, cw),
            resolve(&self.row_prefix, pointer_px.1, ch),
        )
    }
}

fn axis_index_at_px(prefix: &[f64], coord_px: f32) -> i32 {
    let n = prefix.len().saturating_sub(1);
    if n == 0 {
        return 0;
    }
    let (pad, gap, target) = (
        f64::from(STAGE_PADDING_PX),
        f64::from(GRID_GAP_PX),
        f64::from(coord_px),
    );
    if target < pad {
        return -1;
    }
    for k in 0..n {
        if target < pad + prefix[k + 1] + (k as f64) * gap + gap * 0.5 {
            return k as i32;
        }
    }
    n as i32
}

fn axis_min_cells_i64(n: usize, constraints: &mut [(usize, usize, i64)]) -> i64 {
    constraints.sort_unstable_by_key(|c| c.1);
    let mut stack = [0i64; STACK_AXIS_LEN];
    let mut heap = Vec::new();
    let p: &mut [i64] = if n < STACK_AXIS_LEN {
        &mut stack[..=n]
    } else {
        heap.resize(n + 1, 0);
        &mut heap
    };
    let mut ci = 0;
    for end in 1..=n {
        let mut best = p[end - 1] + i64::from(MIN_CELL_PX);
        while ci < constraints.len() && constraints[ci].1 < end {
            ci += 1;
        }
        while ci < constraints.len() && constraints[ci].1 == end {
            best = best.max(p[constraints[ci].0] + constraints[ci].2);
            ci += 1;
        }
        p[end] = best;
    }
    p[n]
}

fn forward_axis_dp_sorted(
    n: usize,
    base_cell: f64,
    by_end: &[(usize, usize, f64)],
    p: &mut [f64],
) -> f64 {
    p[0] = 0.0;
    let mut ci = 0;
    for end in 1..=n {
        let mut best = p[end - 1] + base_cell;
        while ci < by_end.len() && by_end[ci].1 < end {
            ci += 1;
        }
        while ci < by_end.len() && by_end[ci].1 == end {
            best = best.max(p[by_end[ci].0] + by_end[ci].2);
            ci += 1;
        }
        p[end] = best;
    }
    p[n]
}

fn forward_axis_dp_with_slope(
    n: usize,
    base_cell: f64,
    by_end: &[(usize, usize, f64)],
    p: &mut [f64],
    m: &mut [u16],
) -> (f64, u16) {
    p[0] = 0.0;
    m[0] = 0;
    let mut ci = 0;
    for end in 1..=n {
        let mut best = p[end - 1] + base_cell;
        let mut best_m = m[end - 1] + 1;
        while ci < by_end.len() && by_end[ci].1 < end {
            ci += 1;
        }
        while ci < by_end.len() && by_end[ci].1 == end {
            let cand = p[by_end[ci].0] + by_end[ci].2;
            let cand_m = m[by_end[ci].0];
            if cand > best || (cand == best && cand_m < best_m) {
                best = cand;
                best_m = cand_m;
            }
            ci += 1;
        }
        p[end] = best;
        m[end] = best_m;
    }
    (p[n], m[n])
}

fn backward_axis_dp_sorted(
    n: usize,
    base_cell: f64,
    total: f64,
    by_start: &[(usize, usize, f64)],
    q: &mut [f64],
) {
    q[n] = total;
    let mut ci = by_start.len();
    for start in (0..n).rev() {
        let mut best = q[start + 1] - base_cell;
        while ci > 0 && by_start[ci - 1].0 > start {
            ci -= 1;
        }
        while ci > 0 && by_start[ci - 1].0 == start {
            ci -= 1;
            best = best.min(q[by_start[ci].1] - by_start[ci].2);
        }
        q[start] = best;
    }
}

fn forward_axis_total(n: usize, base_cell: f64, constraints: &mut [(usize, usize, f64)]) -> f64 {
    constraints.sort_unstable_by_key(|c| c.1);
    let mut stack = [0.0f64; STACK_AXIS_LEN];
    let mut heap = Vec::new();
    let p: &mut [f64] = if n < STACK_AXIS_LEN {
        &mut stack[..=n]
    } else {
        heap.resize(n + 1, 0.0);
        &mut heap
    };
    forward_axis_dp_sorted(n, base_cell, constraints, p)
}

fn solve_axis_prefix_into(
    n: usize,
    avail: f64,
    constraints: &mut [(usize, usize, f64)],
    out: &mut [f64],
) -> f64 {
    constraints.sort_unstable_by_key(|c| c.1);
    let min_cell = f64::from(MIN_CELL_PX);
    let mut p_stack = [0.0f64; STACK_AXIS_LEN];
    let mut q_stack = [0.0f64; STACK_AXIS_LEN];
    let mut m_stack = [0u16; STACK_AXIS_LEN];
    let mut p_heap = Vec::new();
    let mut q_heap = Vec::new();
    let mut m_heap = Vec::new();
    let (p, q, m): (&mut [f64], &mut [f64], &mut [u16]) = if n < STACK_AXIS_LEN {
        (&mut p_stack[..=n], &mut q_stack[..=n], &mut m_stack[..=n])
    } else {
        p_heap.resize(n + 1, 0.0);
        q_heap.resize(n + 1, 0.0);
        m_heap.resize(n + 1, 0);
        (&mut p_heap, &mut q_heap, &mut m_heap)
    };

    let p_min_n = forward_axis_dp_sorted(n, min_cell, constraints, p);
    let target = avail.max(p_min_n);
    let uniform = (target / n as f64).max(min_cell);
    let (mut val, mut slope) = forward_axis_dp_with_slope(n, uniform, constraints, p, m);
    if val <= target + 1e-6 {
        for (k, slot) in out[..=n].iter_mut().enumerate() {
            *slot = k as f64 * uniform;
        }
        return p_min_n;
    }

    // `f(b)` is convex piecewise-linear (`max_k (k*b + C_k)`), so exact Newton steps from `uniform`
    // descend monotonically onto the root `f(b*) = target` in 2-4 evaluations without overshooting.
    let mut lo = min_cell;
    let mut hi = uniform;
    let mut b = uniform;
    let mut p_matches_lo = false;
    for _ in 0..8 {
        if val <= target {
            lo = lo.max(b);
            p_matches_lo = lo == b;
            break;
        }
        hi = hi.min(b);
        if slope == 0 {
            break;
        }
        let next_b = (b - (val - target) / f64::from(slope)).clamp(lo, hi);
        if b - next_b <= 1e-10 {
            if forward_axis_dp_sorted(n, next_b, constraints, p) <= target {
                lo = next_b;
                p_matches_lo = true;
            } else {
                hi = next_b;
            }
            break;
        }
        b = next_b;
        (val, slope) = forward_axis_dp_with_slope(n, b, constraints, p, m);
    }

    if !p_matches_lo && hi - lo > 1e-9 {
        for _ in 0..40 {
            if hi - lo <= 1e-9 {
                break;
            }
            let mid = 0.5 * (lo + hi);
            if forward_axis_dp_sorted(n, mid, constraints, p) <= target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        p_matches_lo = false;
    }

    if !p_matches_lo {
        forward_axis_dp_sorted(n, lo, constraints, p);
    }
    constraints.sort_unstable_by_key(|c| c.0);
    backward_axis_dp_sorted(n, lo, target, constraints, q);
    out[0] = 0.0;
    out[n] = target;
    for k in 1..n {
        out[k] = 0.5 * (p[k] + q[k]);
    }
    p_min_n
}

/// Computes exact per-track pixel coordinates for `items` inside `stage_px`.
pub fn solve_stage_tracks<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    resize_mode: CanvasResizeMode,
    stage_px: CanvasSizePx,
    min_size_fn: F,
) -> StageTrackLayout {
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
pub fn solve_stage_tracks_bounded<F: Fn(&str, (u16, u16)) -> ItemSizeBounds>(
    items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    resize_mode: CanvasResizeMode,
    stage_px: CanvasSizePx,
    bounds_fn: F,
) -> StageTrackLayout {
    if items.is_empty() || resize_mode == CanvasResizeMode::FixedScroll {
        return StageTrackLayout::uniform(stage_px);
    }

    const STACK_ITEMS: usize = 32;
    let (cols, rows) = (usize::from(GRID_COLS), usize::from(GRID_ROWS));
    let use_stack = items.len() <= STACK_ITEMS;
    let mut x_stack = [(0usize, 0usize, 0.0f64); STACK_ITEMS];
    let mut y_stack = [(0usize, 0usize, 0.0f64); STACK_ITEMS];
    let mut b_stack = [(0usize, 0usize, None::<i32>); STACK_ITEMS];
    let mut x_heap = Vec::new();
    let mut y_heap = Vec::new();
    let mut b_heap = Vec::new();
    if !use_stack {
        x_heap.reserve(items.len());
        y_heap.reserve(items.len());
        b_heap.reserve(items.len());
    }
    let mut count = 0usize;
    for item in items {
        let rect = item.rect();
        if !rect.fits_in(GRID_COLS, GRID_ROWS) {
            continue;
        }
        let b = item_size_bounds(item, tabs, rect.span(), &bounds_fn);
        let xc = (
            usize::from(rect.col),
            usize::from(rect.right()),
            req_cells_i64(b.min_w, rect.col_span) as f64,
        );
        let yc = (
            usize::from(rect.row),
            usize::from(rect.bottom()),
            req_cells_i64(b.min_h, rect.row_span) as f64,
        );
        let bi = (
            usize::from(rect.row),
            usize::from(rect.bottom()),
            b.preferred_max_h,
        );
        if use_stack {
            x_stack[count] = xc;
            y_stack[count] = yc;
            b_stack[count] = bi;
            count += 1;
        } else {
            x_heap.push(xc);
            y_heap.push(yc);
            b_heap.push(bi);
        }
    }
    let (xs, ys, bis) = if use_stack {
        (
            &mut x_stack[..count],
            &mut y_stack[..count],
            &b_stack[..count],
        )
    } else {
        (
            x_heap.as_mut_slice(),
            y_heap.as_mut_slice(),
            b_heap.as_slice(),
        )
    };

    let mut col_prefix = vec![0.0f64; cols + 1];
    solve_axis_prefix_into(
        cols,
        f64::from(stage_px.width - H_CHROME_PX),
        xs,
        &mut col_prefix,
    );
    let row_prefix =
        solve_row_prefix_bounded(rows, f64::from(stage_px.height - V_CHROME_PX), bis, ys);
    StageTrackLayout {
        stage_px,
        col_prefix,
        row_prefix,
    }
}

#[derive(Clone, Copy)]
struct RowBand {
    start: usize,
    end: usize,
    capped: bool,
    cap_cells: f64,
    base_h: f64,
}

#[inline]
fn fill_band_constraints<'a>(
    constraints: &[(usize, usize, f64)],
    start: usize,
    end: usize,
    stack: &'a mut [(usize, usize, f64)],
    heap: &'a mut Vec<(usize, usize, f64)>,
) -> &'a mut [(usize, usize, f64)] {
    if constraints.len() <= stack.len() {
        let mut sc = 0;
        for &(s, e, req) in constraints {
            if s >= start && e <= end {
                stack[sc] = (s - start, e - start, req);
                sc += 1;
            }
        }
        &mut stack[..sc]
    } else {
        heap.clear();
        heap.extend(
            constraints
                .iter()
                .filter(|&&(s, e, _)| s >= start && e <= end)
                .map(|&(s, e, req)| (s - start, e - start, req)),
        );
        heap.as_mut_slice()
    }
}

fn solve_row_prefix_bounded(
    rows: usize,
    avail: f64,
    items: &[(usize, usize, Option<i32>)],
    constraints: &mut [(usize, usize, f64)],
) -> Vec<f64> {
    let mut base = [0.0f64; STACK_AXIS_LEN];
    let min_total = solve_axis_prefix_into(rows, avail, constraints, &mut base);

    // Fast path: if no item declares a comfort ceiling, row bands cannot change anything.
    if !items.iter().any(|(_, _, cap)| cap.is_some()) {
        return base[..=rows].to_vec();
    }

    let mut cut_mask = 0u64;
    for &(row, bottom, _) in items {
        for b in (row + 1)..bottom {
            cut_mask |= 1u64 << b;
        }
    }
    let mut bands = [(0usize, 0usize); STACK_AXIS_LEN];
    let mut band_count = 0usize;
    let mut start = 0;
    for boundary in 1..rows {
        if (cut_mask & (1u64 << boundary)) == 0 {
            bands[band_count] = (start, boundary);
            band_count += 1;
            start = boundary;
        }
    }
    bands[band_count] = (start, rows);
    band_count += 1;
    if band_count < 2 {
        return base[..=rows].to_vec();
    }

    const STACK_ITEMS: usize = 32;
    let gap = f64::from(GRID_GAP_PX);
    let mut row_bands = [RowBand {
        start: 0,
        end: 0,
        capped: false,
        cap_cells: 0.0,
        base_h: 0.0,
    }; STACK_AXIS_LEN];
    let mut shifted_stack = [(0usize, 0usize, 0.0f64); STACK_ITEMS];
    let mut shifted_heap = Vec::new();
    let (mut has_capped, mut has_elastic) = (false, false);
    for (bi, &(start, end)) in bands[..band_count].iter().enumerate() {
        let (mut count, mut all_capped, mut max_cap) = (0usize, true, f64::NEG_INFINITY);
        for &(row, bottom, cap) in items {
            if row >= start && bottom <= end {
                count += 1;
                match cap {
                    Some(c) => max_cap = max_cap.max(f64::from(c)),
                    None => all_capped = false,
                }
            }
        }
        let capped = count > 0 && all_capped;
        let internal_gaps = (end - start).saturating_sub(1) as f64 * gap;
        let cap_cells = if capped {
            has_capped = true;
            let shifted = fill_band_constraints(
                constraints,
                start,
                end,
                &mut shifted_stack,
                &mut shifted_heap,
            );
            let min_cells = forward_axis_total(end - start, f64::from(MIN_CELL_PX), shifted);
            (max_cap.max(min_cells + internal_gaps) - internal_gaps).max(min_cells)
        } else {
            has_elastic = true;
            f64::INFINITY
        };
        row_bands[bi] = RowBand {
            start,
            end,
            capped,
            cap_cells,
            base_h: base[end] - base[start],
        };
    }
    if !has_capped || !has_elastic {
        return base[..=rows].to_vec();
    }

    let row_bands = &mut row_bands[..band_count];
    let mut surplus = 0.0f64;
    for band in row_bands.iter_mut() {
        if band.capped && band.base_h > band.cap_cells + BAND_EPSILON {
            surplus += band.base_h - band.cap_cells;
            band.base_h = band.cap_cells;
        }
    }
    if surplus <= BAND_EPSILON {
        return base[..=rows].to_vec();
    }

    let elastic_rows: usize = row_bands
        .iter()
        .filter(|b| !b.capped)
        .map(|b| b.end - b.start)
        .sum();
    if elastic_rows == 0 {
        return base[..=rows].to_vec();
    }
    for band in row_bands.iter_mut() {
        if !band.capped {
            band.base_h += surplus * ((band.end - band.start) as f64 / elastic_rows as f64);
        }
    }

    let mut prefix = [0.0f64; STACK_AXIS_LEN];
    let mut sub_buf = [0.0f64; STACK_AXIS_LEN];
    for band in row_bands.iter() {
        let band_rows = band.end - band.start;
        let shifted = fill_band_constraints(
            constraints,
            band.start,
            band.end,
            &mut shifted_stack,
            &mut shifted_heap,
        );
        solve_axis_prefix_into(band_rows, band.base_h, shifted, &mut sub_buf);
        let offset = prefix[band.start];
        for i in 0..=band_rows {
            prefix[band.start + i] = offset + sub_buf[i];
        }
    }

    let target = avail.max(min_total);
    if (prefix[rows] - target).abs() > BAND_EPSILON {
        return base[..=rows].to_vec();
    }
    prefix[..=rows].to_vec()
}

/// Computes the exact minimum stage pixel dimensions required to host `items` without overflow.
pub fn compute_min_stage_pixels<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    resize_mode: CanvasResizeMode,
    min_size_fn: F,
) -> CanvasSizePx {
    if items.is_empty() || resize_mode == CanvasResizeMode::FixedScroll {
        return CanvasSizePx {
            width: MIN_STAGE_WIDTH,
            height: MIN_STAGE_HEIGHT,
        };
    }

    const STACK_ITEMS: usize = 32;
    let mut x_stack = [(0usize, 0usize, 0i64); STACK_ITEMS];
    let mut y_stack = [(0usize, 0usize, 0i64); STACK_ITEMS];
    let mut x_heap = Vec::new();
    let mut y_heap = Vec::new();
    let use_stack = items.len() <= STACK_ITEMS;
    let mut count = 0usize;
    for item in items {
        let rect = item.rect();
        if !rect.fits_in(GRID_COLS, GRID_ROWS) {
            continue;
        }
        let (min_w, min_h) = item_min_size_px(item, tabs, rect.span(), &min_size_fn);
        let xc = (
            usize::from(rect.col),
            usize::from(rect.right()),
            req_cells_i64(min_w, rect.col_span),
        );
        let yc = (
            usize::from(rect.row),
            usize::from(rect.bottom()),
            req_cells_i64(min_h, rect.row_span),
        );
        if use_stack {
            x_stack[count] = xc;
            y_stack[count] = yc;
            count += 1;
        } else {
            x_heap.push(xc);
            y_heap.push(yc);
        }
    }
    let (xs, ys) = if use_stack {
        (&mut x_stack[..count], &mut y_stack[..count])
    } else {
        (x_heap.as_mut_slice(), y_heap.as_mut_slice())
    };
    CanvasSizePx {
        width: (axis_min_cells_i64(usize::from(GRID_COLS), xs) as i32)
            .saturating_add(H_CHROME_PX)
            .max(MIN_STAGE_WIDTH),
        height: (axis_min_cells_i64(usize::from(GRID_ROWS), ys) as i32)
            .saturating_add(V_CHROME_PX)
            .max(MIN_STAGE_HEIGHT),
    }
}

fn layout_fits<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: &F,
) -> bool {
    let (max_cols, max_rows) = bounds_for_mode(resize_mode);
    for (i, a) in items.iter().enumerate() {
        let rect = a.rect();
        if !rect.fits_in(max_cols, max_rows) {
            return false;
        }
        if resize_mode == CanvasResizeMode::FixedScroll {
            let (mc, mr) = min_span_for_item(a, tabs, rect.span(), live_stage_px, min_size_fn);
            if rect.col_span < mc || rect.row_span < mr {
                return false;
            }
        }
        if items.iter().skip(i + 1).any(|b| rect.overlaps(b.rect())) {
            return false;
        }
    }
    if resize_mode == CanvasResizeMode::FollowNoOverflow {
        let min_stage = compute_min_stage_pixels(items, tabs, resize_mode, min_size_fn);
        return min_stage.width <= live_stage_px.width && min_stage.height <= live_stage_px.height;
    }
    true
}

fn pick_dodge_candidate_rects(
    work: &[GridRect],
    rest_rects: &[GridRect],
    moving_idx: usize,
    active_idx: usize,
    obstacle_rect: GridRect,
    max_cols: u16,
    max_rows: u16,
    blocked: &[(usize, GridRect)],
) -> Option<GridRect> {
    let (b_rect, rest_b, rest_a, active_rect) = (
        work[moving_idx],
        rest_rects[moving_idx],
        rest_rects[active_idx],
        work[active_idx],
    );
    let (w, h) = (b_rect.col_span, b_rect.row_span);
    let candidates = [
        (obstacle_rect.bottom().saturating_add(h) <= max_rows)
            .then(|| GridRect::new(b_rect.col, obstacle_rect.bottom(), w, h)),
        (obstacle_rect.right().saturating_add(w) <= max_cols)
            .then(|| GridRect::new(obstacle_rect.right(), b_rect.row, w, h)),
        obstacle_rect
            .row
            .checked_sub(h)
            .map(|r| GridRect::new(b_rect.col, r, w, h)),
        obstacle_rect
            .col
            .checked_sub(w)
            .map(|c| GridRect::new(c, b_rect.row, w, h)),
        Some(GridRect::new(rest_a.col, rest_a.row, w, h)),
        rest_a
            .right()
            .checked_sub(w)
            .zip(rest_a.bottom().checked_sub(h))
            .map(|(c, r)| GridRect::new(c, r, w, h)),
    ];

    let mut best: Option<((usize, u8), GridRect)> = None;
    for (rank, opt) in candidates.into_iter().enumerate() {
        let Some(cand) = opt else { continue };
        if !cand.fits_in(max_cols, max_rows)
            || cand.overlaps(active_rect)
            || cand.overlaps(obstacle_rect)
            || blocked.iter().any(|&(i, r)| i == moving_idx && r == cand)
        {
            continue;
        }
        let l1 =
            usize::from(cand.col.abs_diff(rest_b.col)) + usize::from(cand.row.abs_diff(rest_b.row));
        let mut secondary = 0usize;
        for (k, &other) in work.iter().enumerate() {
            if k != moving_idx && k != active_idx && cand.overlaps(other) {
                secondary += 1;
            }
        }
        let score = (
            l1.saturating_add(64usize.saturating_mul(secondary)),
            rank as u8,
        );
        if best.as_ref().is_none_or(|(bs, _)| score < *bs) {
            best = Some((score, cand));
        }
    }
    best.map(|(_, rect)| rect)
}

fn dodge_attempt_rects(
    rest_rects: &[GridRect],
    active_idx: usize,
    candidate_rect: GridRect,
    max_cols: u16,
    max_rows: u16,
    blocked: &[(usize, GridRect)],
    work: &mut [GridRect],
    wave_depth: &mut [u32],
) -> Result<(), Option<(usize, GridRect)>> {
    work.copy_from_slice(rest_rects);
    work[active_idx] = candidate_rect;
    wave_depth.fill(u32::MAX);
    wave_depth[active_idx] = 0;
    let mut first_displaced = None;

    for _ in 0..MAX_DODGE_PASSES {
        let mut changed = false;
        for i in 0..work.len() {
            if i == active_idx || !work[i].overlaps(candidate_rect) {
                continue;
            }
            let next = pick_dodge_candidate_rects(
                work,
                rest_rects,
                i,
                active_idx,
                candidate_rect,
                max_cols,
                max_rows,
                blocked,
            )
            .ok_or(first_displaced)?;
            first_displaced.get_or_insert((i, next));
            work[i] = next;
            wave_depth[i] = 1;
            changed = true;
        }

        let pair_overlap = (0..work.len()).filter(|&i| i != active_idx).find_map(|i| {
            ((i + 1)..work.len())
                .find(|&j| j != active_idx && work[i].overlaps(work[j]))
                .map(|j| (i, j))
        });

        if let Some((i, j)) = pair_overlap {
            let pairs = if wave_depth[j] < wave_depth[i] {
                [(i, j), (j, i)]
            } else {
                [(j, i), (i, j)]
            };
            let mut moved = false;
            for (mover, obs) in pairs {
                if let Some(next) = pick_dodge_candidate_rects(
                    work, rest_rects, mover, active_idx, work[obs], max_cols, max_rows, blocked,
                ) {
                    first_displaced.get_or_insert((mover, next));
                    work[mover] = next;
                    wave_depth[mover] = wave_depth[obs].saturating_add(1);
                    changed = true;
                    moved = true;
                    break;
                }
            }
            if !moved {
                return Err(first_displaced);
            }
        }
        if !changed {
            break;
        }
    }

    let valid = work.iter().enumerate().all(|(i, a)| {
        a.fits_in(max_cols, max_rows) && work.iter().skip(i + 1).all(|b| !a.overlaps(*b))
    });
    if valid { Ok(()) } else { Err(first_displaced) }
}

struct DodgeSolver {
    active_idx: usize,
    max_cols: u16,
    max_rows: u16,
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    rest_rects: Vec<GridRect>,
    item_req_wh: Vec<(i64, i64)>,
    work: Vec<GridRect>,
    wave_depth: Vec<u32>,
    blocked: Vec<(usize, GridRect)>,
    x_buf: Vec<(usize, usize, i64)>,
    y_buf: Vec<(usize, usize, i64)>,
}

impl DodgeSolver {
    fn new<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
        rest_items: &[CanvasItem],
        tabs: &BTreeMap<String, TabRecord>,
        active_id: &str,
        active_span: (u16, u16),
        resize_mode: CanvasResizeMode,
        live_stage_px: CanvasSizePx,
        min_size_fn: &F,
    ) -> Option<Self> {
        let active_idx = rest_items.iter().position(|item| item.id() == active_id)?;
        let (max_cols, max_rows) = bounds_for_mode(resize_mode);
        let n = rest_items.len();
        let rest_rects: Vec<GridRect> = rest_items.iter().map(CanvasItem::rect).collect();
        let mut item_req_wh = Vec::new();
        for (i, item) in rest_items.iter().enumerate() {
            let span = if i == active_idx {
                active_span
            } else {
                rest_rects[i].span()
            };
            match resize_mode {
                CanvasResizeMode::FixedScroll => {
                    let (mc, mr) = min_span_for_item(item, tabs, span, live_stage_px, min_size_fn);
                    if span.0 < mc || span.1 < mr {
                        return None;
                    }
                }
                CanvasResizeMode::FollowNoOverflow => {
                    let (mw, mh) = item_min_size_px(item, tabs, span, min_size_fn);
                    item_req_wh.push((req_cells_i64(mw, span.0), req_cells_i64(mh, span.1)));
                }
            }
        }
        Some(Self {
            active_idx,
            max_cols,
            max_rows,
            resize_mode,
            live_stage_px,
            rest_rects,
            item_req_wh,
            work: vec![GridRect::new(0, 0, 0, 0); n],
            wave_depth: vec![u32::MAX; n],
            blocked: Vec::with_capacity(MAX_DODGE_ATTEMPTS),
            x_buf: Vec::with_capacity(n),
            y_buf: Vec::with_capacity(n),
        })
    }

    fn rects_fit_stage(&mut self) -> bool {
        if self.resize_mode != CanvasResizeMode::FollowNoOverflow {
            return true;
        }
        self.x_buf.clear();
        self.y_buf.clear();
        for (rect, &(rw, rh)) in self.work.iter().zip(&self.item_req_wh) {
            self.x_buf
                .push((usize::from(rect.col), usize::from(rect.right()), rw));
            self.y_buf
                .push((usize::from(rect.row), usize::from(rect.bottom()), rh));
        }
        let min_w = (axis_min_cells_i64(usize::from(GRID_COLS), &mut self.x_buf) as i32)
            .saturating_add(H_CHROME_PX)
            .max(MIN_STAGE_WIDTH);
        let min_h = (axis_min_cells_i64(usize::from(GRID_ROWS), &mut self.y_buf) as i32)
            .saturating_add(V_CHROME_PX)
            .max(MIN_STAGE_HEIGHT);
        min_w <= self.live_stage_px.width && min_h <= self.live_stage_px.height
    }

    fn try_candidate(&mut self, candidate_rect: GridRect) -> bool {
        if !candidate_rect.fits_in(self.max_cols, self.max_rows) {
            return false;
        }
        self.blocked.clear();
        for _ in 0..MAX_DODGE_ATTEMPTS {
            match dodge_attempt_rects(
                &self.rest_rects,
                self.active_idx,
                candidate_rect,
                self.max_cols,
                self.max_rows,
                &self.blocked,
                &mut self.work,
                &mut self.wave_depth,
            ) {
                Ok(()) => return self.rects_fit_stage(),
                Err(Some(dead_end)) if !self.blocked.contains(&dead_end) => {
                    self.blocked.push(dead_end);
                }
                Err(_) => return false,
            }
        }
        false
    }

    fn materialize(&self, rest_items: &[CanvasItem]) -> Vec<CanvasItem> {
        let mut out = rest_items.to_vec();
        for (item, &rect) in out.iter_mut().zip(&self.work) {
            *item.rect_mut() = rect;
        }
        out
    }
}

/// Solves a drag move with zero-gravity `rest_rect` auto-dodge and wall-swap fallback.
pub fn solve_grid_dodge<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    rest_items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    active_id: &str,
    candidate_rect: GridRect,
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: F,
) -> Option<Vec<CanvasItem>> {
    let mut solver = DodgeSolver::new(
        rest_items,
        tabs,
        active_id,
        candidate_rect.span(),
        resize_mode,
        live_stage_px,
        &min_size_fn,
    )?;
    solver
        .try_candidate(candidate_rect)
        .then(|| solver.materialize(rest_items))
}

/// Solves a drag move at the nearest feasible grid position when the exact drop point is infeasible.
pub fn solve_grid_dodge_nearest<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    rest_items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    active_id: &str,
    desired_rect: GridRect,
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: F,
) -> Option<Vec<CanvasItem>> {
    let (max_cols, max_rows) = bounds_for_mode(resize_mode);
    let (span_w, span_h) = (
        desired_rect.col_span.clamp(1, max_cols),
        desired_rect.row_span.clamp(1, max_rows),
    );
    let desired = GridRect::new(
        desired_rect.col.min(max_cols - span_w),
        desired_rect.row.min(max_rows - span_h),
        span_w,
        span_h,
    );

    let mut solver = DodgeSolver::new(
        rest_items,
        tabs,
        active_id,
        (span_w, span_h),
        resize_mode,
        live_stage_px,
        &min_size_fn,
    )?;
    if solver.try_candidate(desired) {
        return Some(solver.materialize(rest_items));
    }

    let (max_col, max_row) = (i32::from(max_cols - span_w), i32::from(max_rows - span_h));
    let (desired_col, desired_row) = (i32::from(desired.col), i32::from(desired.row));
    let (w, h) = (i32::from(span_w), i32::from(span_h));
    let score_cell = |col: u16, row: u16| -> (i64, u16, u16) {
        let wc = (i64::from(col) - i64::from(desired.col)) * 100;
        let wr = (i64::from(row) - i64::from(desired.row)) * 115;
        (wc * wc + wr * wr, row, col)
    };

    let mut scored: Vec<(i64, u16, u16)> = Vec::with_capacity(256);
    const GRID_BITSET_WORDS: usize = (GRID_COLS as usize * GRID_ROWS as usize).div_ceil(64);
    let use_bitset = resize_mode == CanvasResizeMode::FollowNoOverflow;
    let mut seen_bits = [0u64; GRID_BITSET_WORDS];
    let mut raw_pairs: Vec<(u16, u16)> = Vec::new();
    let mut push_raw = |rc: i32, rr: i32| {
        let (col, row) = (rc.clamp(0, max_col) as u16, rr.clamp(0, max_row) as u16);
        if use_bitset {
            let bit = usize::from(row) * usize::from(GRID_COLS) + usize::from(col);
            let mask = 1u64 << (bit & 63);
            if seen_bits[bit >> 6] & mask == 0 {
                seen_bits[bit >> 6] |= mask;
                scored.push(score_cell(col, row));
            }
        } else {
            raw_pairs.push((col, row));
        }
    };

    for col in [0, max_col] {
        for row in [0, max_row] {
            push_raw(col, row);
        }
    }
    for &rect in &solver.rest_rects {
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
            push_raw(col, desired_row);
            for row in rows {
                push_raw(col, row);
            }
        }
        for row in rows {
            push_raw(desired_col, row);
        }
    }
    for dc in -NEAREST_DODGE_RADIUS..=NEAREST_DODGE_RADIUS {
        for dr in -NEAREST_DODGE_RADIUS..=NEAREST_DODGE_RADIUS {
            push_raw(desired_col + dc, desired_row + dr);
        }
    }
    if use_bitset {
        for col in (0..=max_col).step_by(NEAREST_DODGE_STRIDE as usize) {
            for row in (0..=max_row).step_by(NEAREST_DODGE_STRIDE as usize) {
                push_raw(col, row);
            }
        }
    } else {
        raw_pairs.sort_unstable();
        raw_pairs.dedup();
        scored.extend(raw_pairs.into_iter().map(|(c, r)| score_cell(c, r)));
    }

    if scored.len() > MAX_NEAREST_CANDIDATES {
        scored.select_nth_unstable(MAX_NEAREST_CANDIDATES);
        scored.truncate(MAX_NEAREST_CANDIDATES);
    }
    scored.sort_unstable();

    for &(_, row, col) in &scored {
        if (col, row) != (desired.col, desired.row)
            && solver.try_candidate(GridRect::new(col, row, span_w, span_h))
        {
            return Some(solver.materialize(rest_items));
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

fn resize_axis_span(
    pos: u16,
    span: u16,
    delta: i32,
    max_bound: u16,
    grows_hi: bool,
    grows_lo: bool,
) -> (u16, u16) {
    let end = pos.saturating_add(span);
    if grows_hi {
        let next_end = i32::from(end)
            .saturating_add(delta)
            .clamp(i32::from(pos) + 1, i32::from(max_bound)) as u16;
        (pos, next_end - pos)
    } else if grows_lo {
        let next_pos = i32::from(pos)
            .saturating_add(delta)
            .clamp(0, i32::from(end) - 1) as u16;
        (next_pos, end - next_pos)
    } else {
        (pos, span)
    }
}

fn clamp_axis_min(
    pos: &mut u16,
    span: &mut u16,
    rest_end: u16,
    min_span: u16,
    max_bound: u16,
    grows_hi: bool,
    grows_lo: bool,
) {
    if *span < min_span {
        if grows_hi {
            *span = min_span.min(max_bound.saturating_sub(*pos));
        } else if grows_lo {
            *pos = rest_end.saturating_sub(min_span);
            *span = rest_end - *pos;
        }
    }
}

fn build_resize_candidate<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    active_item: &CanvasItem,
    tabs: &BTreeMap<String, TabRecord>,
    dir: ResizeDir,
    delta_cells: (i32, i32),
    max_cols: u16,
    max_rows: u16,
    live_stage_px: CanvasSizePx,
    min_size_fn: &F,
) -> Option<GridRect> {
    let rest = active_item.rect();
    if rest.col_span == 0 || rest.row_span == 0 {
        return None;
    }
    let has_w = matches!(dir, ResizeDir::W | ResizeDir::Nw | ResizeDir::Sw);
    let has_e = matches!(dir, ResizeDir::E | ResizeDir::Ne | ResizeDir::Se);
    let has_n = matches!(dir, ResizeDir::N | ResizeDir::Nw | ResizeDir::Ne);
    let has_s = matches!(dir, ResizeDir::S | ResizeDir::Sw | ResizeDir::Se);

    let (mut col, mut col_span) = resize_axis_span(
        rest.col,
        rest.col_span,
        delta_cells.0,
        max_cols,
        has_e,
        has_w,
    );
    let (mut row, mut row_span) = resize_axis_span(
        rest.row,
        rest.row_span,
        delta_cells.1,
        max_rows,
        has_s,
        has_n,
    );

    let (min_c, min_r) = min_span_for_item(
        active_item,
        tabs,
        (col_span, row_span),
        live_stage_px,
        min_size_fn,
    );
    clamp_axis_min(
        &mut col,
        &mut col_span,
        rest.right(),
        min_c,
        max_cols,
        has_e,
        has_w,
    );
    clamp_axis_min(
        &mut row,
        &mut row_span,
        rest.bottom(),
        min_r,
        max_rows,
        has_s,
        has_n,
    );

    let cand = GridRect::new(col, row, col_span, row_span);
    if !cand.fits_in(max_cols, max_rows) {
        return None;
    }
    let (fmc, fmr) = min_span_for_item(active_item, tabs, cand.span(), live_stage_px, min_size_fn);
    (cand.col_span >= fmc && cand.row_span >= fmr).then_some(cand)
}

fn push_axis_rect(rect: GridRect, axis: AxisPush, limit: u16, span: u16) -> Option<GridRect> {
    match axis {
        AxisPush::East => Some(GridRect::new(limit, rect.row, span, rect.row_span)),
        AxisPush::West => limit
            .checked_sub(span)
            .map(|c| GridRect::new(c, rect.row, span, rect.row_span)),
        AxisPush::South => Some(GridRect::new(rect.col, limit, rect.col_span, span)),
        AxisPush::North => limit
            .checked_sub(span)
            .map(|r| GridRect::new(rect.col, r, rect.col_span, span)),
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

fn resolve_push_along_axis<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    ctx: &ResizeContext<'_, F>,
    work: &mut Vec<CanvasItem>,
    item_idx: usize,
    axis: AxisPush,
    limit: u16,
    depth: usize,
) -> bool {
    if depth > work.len() {
        return false;
    }
    let r = work[item_idx].rect();
    if !needs_push(r, axis, limit) {
        return true;
    }
    let (orig_span, max_span_bound) = match axis {
        AxisPush::East | AxisPush::West => (r.col_span, ctx.max_cols),
        AxisPush::South | AxisPush::North => (r.row_span, ctx.max_rows),
    };
    for span in std::iter::once(orig_span).chain((1..orig_span.min(max_span_bound)).rev()) {
        let Some(cand) = push_axis_rect(r, axis, limit, span) else {
            continue;
        };
        if !cand.fits_in(ctx.max_cols, ctx.max_rows) {
            continue;
        }
        let (mc, mr) = min_span_for_item(
            &work[item_idx],
            ctx.tabs,
            cand.span(),
            ctx.live_stage_px,
            ctx.min_size_fn,
        );
        if cand.col_span < mc || cand.row_span < mr {
            continue;
        }
        let saved = work.clone();
        *work[item_idx].rect_mut() = cand;
        let next_limit = next_push_limit(cand, axis);
        let colliding: Vec<usize> = (0..work.len())
            .filter(|&k| k != item_idx && k != ctx.active_idx && work[k].rect().overlaps(cand))
            .collect();
        if colliding
            .into_iter()
            .all(|k| resolve_push_along_axis(ctx, work, k, axis, next_limit, depth + 1))
        {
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

fn try_resize_axes<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    rest_items: &[CanvasItem],
    active_idx: usize,
    candidate_rect: GridRect,
    axes: &[AxisPush],
    tabs: &BTreeMap<String, TabRecord>,
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: &F,
) -> Option<Vec<CanvasItem>> {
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
        let is_last = axis_idx + 1 == axes.len();
        let limit = next_push_limit(candidate_rect, axis);
        let overlapping: Vec<usize> = (0..work.len())
            .filter(|&k| {
                k != active_idx
                    && work[k].rect().overlaps(candidate_rect)
                    && (is_last || belongs_to_axis(rest_a, rest_items[k].rect(), axis))
            })
            .collect();
        for k in overlapping {
            if !work[k].rect().overlaps(candidate_rect) {
                continue;
            }
            let saved = work.clone();
            if !resolve_push_along_axis(&ctx, &mut work, k, axis, limit, 0) {
                if !is_last {
                    work = saved;
                } else {
                    return None;
                }
            }
        }
    }
    layout_fits(&work, tabs, resize_mode, live_stage_px, min_size_fn).then_some(work)
}

/// Solves an 8-way resize by translating colliding neighbors outward first, then compressing down.
pub fn solve_grid_resize<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    rest_items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    active_id: &str,
    dir: ResizeDir,
    delta_cells: (i32, i32),
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: F,
) -> Option<Vec<CanvasItem>> {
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

    let attempts: &[&[AxisPush]] = match dir {
        ResizeDir::E => &[&[AxisPush::East]],
        ResizeDir::W => &[&[AxisPush::West]],
        ResizeDir::S => &[&[AxisPush::South]],
        ResizeDir::N => &[&[AxisPush::North]],
        ResizeDir::Se => &[
            &[AxisPush::East, AxisPush::South],
            &[AxisPush::South, AxisPush::East],
        ],
        ResizeDir::Sw => &[
            &[AxisPush::West, AxisPush::South],
            &[AxisPush::South, AxisPush::West],
        ],
        ResizeDir::Ne => &[
            &[AxisPush::East, AxisPush::North],
            &[AxisPush::North, AxisPush::East],
        ],
        ResizeDir::Nw => &[
            &[AxisPush::West, AxisPush::North],
            &[AxisPush::North, AxisPush::West],
        ],
    };
    attempts.iter().find_map(|axes| {
        try_resize_axes(
            rest_items,
            active_idx,
            candidate_rect,
            axes,
            tabs,
            resize_mode,
            live_stage_px,
            &min_size_fn,
        )
    })
}

/// Tests whether `pointer_px` falls inside the inner 50% core of any stationary item other than `active_id`.
pub fn hit_test_merge_target(
    items: &[CanvasItem],
    active_id: &str,
    pointer_px: (f32, f32),
    stage_px: CanvasSizePx,
) -> Option<String> {
    StageTrackLayout::uniform(stage_px).hit_test_merge_target(items, active_id, pointer_px)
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
        .filter(|t| !remove_ids.contains(t))
        .cloned()
        .collect();
    match remaining.len() {
        0 => None,
        1 => Some(CanvasItem::Block {
            id: id.to_owned(),
            tab_id: remaining[0].clone(),
            rect,
        }),
        _ => Some(CanvasItem::Group {
            id: id.to_owned(),
            active_tab_id: if remaining.iter().any(|t| t == active_tab_id) {
                active_tab_id.to_owned()
            } else {
                remaining[0].clone()
            },
            tab_ids: remaining,
            rect,
        }),
    }
}

/// Merges `source_tab_ids` into `target_item_id`, expanding the target and dodging neighbors if needed.
pub fn merge_into_item<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    rest_items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    source_tab_ids: &[String],
    target_item_id: &str,
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: F,
) -> Option<Vec<CanvasItem>> {
    if source_tab_ids.is_empty() || source_tab_ids.iter().any(String::is_empty) {
        return None;
    }
    let target_item = rest_items.iter().find(|item| item.id() == target_item_id)?;
    if source_tab_ids.iter().any(|t| target_item.contains_tab(t)) {
        return None;
    }

    let (max_cols, max_rows) = bounds_for_mode(resize_mode);
    let mut updated_items = Vec::with_capacity(rest_items.len());
    for item in rest_items {
        if item.id() == target_item_id {
            let mut combined = item.tab_ids().to_vec();
            for t in source_tab_ids {
                if !combined.contains(t) {
                    combined.push(t.clone());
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
            CanvasItem::Block { tab_id, .. } if source_tab_ids.contains(tab_id) => {}
            CanvasItem::Block { .. } => updated_items.push(item.clone()),
            CanvasItem::Group {
                id,
                tab_ids,
                active_tab_id,
                rect,
            } => {
                if let Some(u) =
                    remove_tabs_from_group(id, tab_ids, active_tab_id, *rect, source_tab_ids)
                {
                    updated_items.push(u);
                }
            }
        }
    }

    let target_idx = updated_items
        .iter()
        .position(|i| i.id() == target_item_id)?;
    let orig_rect = updated_items[target_idx].rect();
    let (mut req_c, mut req_r) = orig_rect.span();
    for _ in 0..2 {
        let (mc, mr) = min_span_for_item(
            &updated_items[target_idx],
            tabs,
            (req_c, req_r),
            live_stage_px,
            &min_size_fn,
        );
        req_c = req_c.max(mc);
        req_r = req_r.max(mr);
    }
    if req_c > max_cols || req_r > max_rows {
        return None;
    }

    let expanded = GridRect::new(
        orig_rect.col.min(max_cols - req_c),
        orig_rect.row.min(max_rows - req_r),
        req_c,
        req_r,
    );
    if expanded == orig_rect {
        return layout_fits(
            &updated_items,
            tabs,
            resize_mode,
            live_stage_px,
            &min_size_fn,
        )
        .then_some(updated_items);
    }
    solve_grid_dodge(
        &updated_items,
        tabs,
        target_item_id,
        expanded,
        resize_mode,
        live_stage_px,
        &min_size_fn,
    )
}

/// Extracts `tab_id` from `group_id` into a new standalone `Block`.
#[expect(
    clippy::too_many_arguments,
    reason = "public canvas solver signature keeps explicit parameters matching the rv-core spec"
)]
pub fn extract_from_group<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    group_id: &str,
    tab_id: &str,
    new_item_id: String,
    default_span: (u16, u16),
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: F,
) -> Option<Vec<CanvasItem>> {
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
        if !tab_ids.iter().any(|c| c == tab_id) {
            return None;
        }
        found = true;
        if let Some(u) =
            remove_tabs_from_group(id, tab_ids, active_tab_id, *rect, &[tab_id.to_owned()])
        {
            base_items.push(u);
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

fn place_in_free_region<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    ctx: &PlacementContext<'_, F>,
    items: &[CanvasItem],
    new_item: &CanvasItem,
    start_w: u16,
    start_h: u16,
) -> Option<Vec<CanvasItem>> {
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

fn try_carve_placement<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    ctx: &PlacementContext<'_, F>,
    items: &[CanvasItem],
    host_idx: usize,
    shrunk_host_rect: GridRect,
    preferred_rect: GridRect,
    span_wh: (u16, u16),
    new_item: &CanvasItem,
) -> Option<Vec<CanvasItem>> {
    let (max_cols, max_rows) = bounds_for_mode(ctx.resize_mode);
    let mut base = items.to_vec();
    *base[host_idx].rect_mut() = shrunk_host_rect;
    let rect = if preferred_rect.fits_in(max_cols, max_rows)
        && base.iter().all(|e| !e.rect().overlaps(preferred_rect))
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

fn place_or_carve_item<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    ctx: &PlacementContext<'_, F>,
    items: &[CanvasItem],
    new_item: &CanvasItem,
    preferred_span: (u16, u16),
) -> Option<Vec<CanvasItem>> {
    if new_item.id().is_empty() || items.iter().any(|item| item.id() == new_item.id()) {
        return None;
    }
    let (max_cols, max_rows) = bounds_for_mode(ctx.resize_mode);
    let pref = (
        preferred_span.0.clamp(1, max_cols),
        preferred_span.1.clamp(1, max_rows),
    );
    let (mc, mr) = min_span_for_item(new_item, ctx.tabs, pref, ctx.live_stage_px, ctx.min_size_fn);
    let (start_w, start_h) = (pref.0.max(mc).min(max_cols), pref.1.max(mr).min(max_rows));

    if let Some(placed) = place_in_free_region(ctx, items, new_item, start_w, start_h) {
        return Some(placed);
    }

    let mut ranked: Vec<(usize, u32, u16, u16)> = items
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            let r = item.rect();
            let (mc, mr) =
                min_span_for_item(item, ctx.tabs, r.span(), ctx.live_stage_px, ctx.min_size_fn);
            let slack = (u32::from(r.col_span) * u32::from(r.row_span))
                .saturating_sub(u32::from(mc) * u32::from(mr));
            (slack > 0).then_some((idx, slack, mc, mr))
        })
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    for (idx, _, host_mc, host_mr) in ranked {
        let hr = items[idx].rect();
        let (max_cw, max_ch) = (
            hr.col_span.saturating_sub(host_mc),
            hr.row_span.saturating_sub(host_mr),
        );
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
                let carves = [
                    (max_cw >= 1).then(|| {
                        let sw = w.min(max_cw);
                        (
                            GridRect::new(hr.col, hr.row, hr.col_span - sw, hr.row_span),
                            GridRect::new(hr.right() - sw, hr.row, w, h),
                        )
                    }),
                    (max_ch >= 1).then(|| {
                        let sh = h.min(max_ch);
                        (
                            GridRect::new(hr.col, hr.row, hr.col_span, hr.row_span - sh),
                            GridRect::new(hr.col, hr.bottom() - sh, w, h),
                        )
                    }),
                ];
                for (shrunk, preferred) in carves.into_iter().flatten() {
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

/// Auto-places a new `Block` onto the first free grid region, or carves space from the item with largest slack.
pub fn auto_place_block<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    new_item_id: String,
    tab_id: String,
    preferred_span: (u16, u16),
    resize_mode: CanvasResizeMode,
    live_stage_px: CanvasSizePx,
    min_size_fn: F,
) -> Option<Vec<CanvasItem>> {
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

/// Compacts items placed across the larger `FixedScroll` space back into the `48 x 32` `FollowNoOverflow` grid.
pub fn compact_to_follow_grid<F: Fn(&str, (u16, u16)) -> (i32, i32)>(
    items: &[CanvasItem],
    tabs: &BTreeMap<String, TabRecord>,
    live_stage_px: CanvasSizePx,
    min_size_fn: F,
) -> Option<Vec<CanvasItem>> {
    if items.is_empty() {
        return Some(Vec::new());
    }
    let mode = CanvasResizeMode::FollowNoOverflow;
    if layout_fits(items, tabs, mode, live_stage_px, &min_size_fn) {
        return Some(items.to_vec());
    }

    let max_right = items
        .iter()
        .map(|i| i.rect().right())
        .max()
        .unwrap_or(GRID_COLS)
        .max(GRID_COLS);
    let max_bottom = items
        .iter()
        .map(|i| i.rect().bottom())
        .max()
        .unwrap_or(GRID_ROWS)
        .max(GRID_ROWS);
    let (sx, sy) = (
        f64::from(GRID_COLS) / f64::from(max_right),
        f64::from(GRID_ROWS) / f64::from(max_bottom),
    );

    let mut mapped: Vec<(usize, CanvasItem, GridRect)> = items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            let r = item.rect();
            let raw_col = (f64::from(r.col) * sx).floor() as u16;
            let raw_row = (f64::from(r.row) * sy).floor() as u16;
            let raw_right = (f64::from(r.right()) * sx)
                .round()
                .max(f64::from(raw_col) + 1.0) as u16;
            let raw_bottom = (f64::from(r.bottom()) * sy)
                .round()
                .max(f64::from(raw_row) + 1.0) as u16;
            let mut sw = raw_right.saturating_sub(raw_col).clamp(1, GRID_COLS);
            let mut sh = raw_bottom.saturating_sub(raw_row).clamp(1, GRID_ROWS);
            let (mc, mr) = min_span_for_item(item, tabs, (sw, sh), live_stage_px, &min_size_fn);
            if mc > GRID_COLS || mr > GRID_ROWS {
                return (idx, item.clone(), r);
            }
            sw = sw.max(mc).min(GRID_COLS);
            sh = sh.max(mr).min(GRID_ROWS);
            let cand = GridRect::new(
                raw_col.min(GRID_COLS - sw),
                raw_row.min(GRID_ROWS - sh),
                sw,
                sh,
            );
            let mut updated = item.clone();
            *updated.rect_mut() = cand;
            (idx, updated, cand)
        })
        .collect();

    let direct: Vec<CanvasItem> = mapped.iter().map(|(_, item, _)| item.clone()).collect();
    if layout_fits(&direct, tabs, mode, live_stage_px, &min_size_fn) {
        return Some(direct);
    }

    let placement_ctx = PlacementContext {
        tabs,
        resize_mode: mode,
        live_stage_px,
        min_size_fn: &min_size_fn,
    };
    let mut settled: Vec<(usize, CanvasItem)> = Vec::with_capacity(mapped.len());
    for (idx, mut item, desired) in mapped.drain(..) {
        let current: Vec<CanvasItem> = settled.iter().map(|(_, it)| it.clone()).collect();
        if desired.fits_in(GRID_COLS, GRID_ROWS)
            && current.iter().all(|e| !e.rect().overlaps(desired))
        {
            *item.rect_mut() = desired;
            settled.push((idx, item));
            continue;
        }
        let mut with_cand = current.clone();
        *item.rect_mut() = desired;
        with_cand.push(item.clone());
        let next = solve_grid_dodge(
            &with_cand,
            tabs,
            item.id(),
            desired,
            mode,
            live_stage_px,
            &min_size_fn,
        )
        .or_else(|| place_or_carve_item(&placement_ctx, &current, &item, desired.span()))?;
        let placed_last = next.last()?.clone();
        for (slot, next_item) in settled.iter_mut().zip(next.iter()) {
            slot.1 = next_item.clone();
        }
        settled.push((idx, placed_last));
    }

    settled.sort_by_key(|(idx, _)| *idx);
    let result: Vec<CanvasItem> = settled.into_iter().map(|(_, item)| item).collect();
    layout_fits(&result, tabs, mode, live_stage_px, &min_size_fn).then_some(result)
}

#[cfg(test)]
mod newton_parity_tests {
    use super::*;

    fn solve_axis_binary_ref(
        n: usize,
        avail: f64,
        constraints: &mut [(usize, usize, f64)],
        out: &mut [f64],
    ) -> f64 {
        constraints.sort_unstable_by_key(|c| c.1);
        let min_cell = f64::from(MIN_CELL_PX);
        let mut p = vec![0.0f64; n + 1];
        let mut q = vec![0.0f64; n + 1];
        let p_min_n = forward_axis_dp_sorted(n, min_cell, constraints, &mut p);
        let target = avail.max(p_min_n);
        let uniform = (target / n as f64).max(min_cell);
        if forward_axis_dp_sorted(n, uniform, constraints, &mut p) <= target + 1e-6 {
            for (k, slot) in out[..=n].iter_mut().enumerate() {
                *slot = k as f64 * uniform;
            }
            return p_min_n;
        }
        let (mut lo, mut hi) = (min_cell, uniform);
        for _ in 0..40 {
            if hi - lo <= 1e-9 {
                break;
            }
            let mid = 0.5 * (lo + hi);
            if forward_axis_dp_sorted(n, mid, constraints, &mut p) <= target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        forward_axis_dp_sorted(n, lo, constraints, &mut p);
        constraints.sort_unstable_by_key(|c| c.0);
        backward_axis_dp_sorted(n, lo, target, constraints, &mut q);
        out[0] = 0.0;
        out[n] = target;
        for k in 1..n {
            out[k] = 0.5 * (p[k] + q[k]);
        }
        p_min_n
    }

    #[test]
    fn newton_matches_binary_search_on_random_and_degenerate_inputs() {
        let mut seed: u64 = 0x1234_5678_9abc_def0;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let mut max_diff = 0.0f64;
        for case_idx in 0..5_000 {
            let n = match case_idx % 7 {
                0 => 1,
                1 => 2,
                2 => 4,
                3 => 12,
                4 => 32,
                5 => 48,
                _ => ((next() % 48) + 1) as usize,
            };
            let count = (next() % 24) as usize;
            let mut constraints = Vec::with_capacity(count);
            for _ in 0..count {
                let a = (next() as usize) % n;
                let b = a + 1 + ((next() as usize) % (n - a));
                let req = match next() % 6 {
                    0 => 0.0,
                    1 => ((next() % 50) as f64) * 1.0,
                    2 => ((next() % 1_000) as f64) * 0.37,
                    3 => 1e5 + ((next() % 10_000) as f64),
                    4 => ((b - a) as f64) * 4.0 + 1e-7,
                    _ => ((next() % 5_000) as f64) / 7.0,
                };
                constraints.push((a, b, req));
            }
            // Add degenerate all-fixed case
            if case_idx % 20 == 0 {
                constraints.clear();
                for i in 0..n {
                    constraints.push((i, i + 1, 20.0 + (i as f64) * 3.0));
                }
            }
            // Add staircase with >10 kinks
            if case_idx % 25 == 0 && n >= 16 {
                constraints.clear();
                for i in 0..16 {
                    constraints.push((i, i + 1, (i as f64 + 1.0) * 17.3));
                }
            }

            let avail = match case_idx % 9 {
                0 => -100.0,
                1 => 0.0,
                2 => 10.0,
                3 => 1e9,
                4 => f64::NAN,
                _ => ((next() % 4_000) as f64) * 0.5,
            };

            let mut c_new = constraints.clone();
            let mut c_ref = constraints.clone();
            let mut out_new = vec![0.0f64; n + 1];
            let mut out_ref = vec![0.0f64; n + 1];
            let min_new = solve_axis_prefix_into(n, avail, &mut c_new, &mut out_new);
            let min_ref = solve_axis_binary_ref(n, avail, &mut c_ref, &mut out_ref);
            assert_eq!(min_new, min_ref, "min mismatch on case {case_idx}");
            for k in 0..=n {
                assert!(
                    out_new[k].is_finite(),
                    "non-finite output on case {case_idx}, k={k}, avail={avail}"
                );
                let d = (out_new[k] - out_ref[k]).abs();
                if d > max_diff {
                    max_diff = d;
                }
                let tol = 1e-5 * out_ref[n].abs().max(1.0);
                assert!(
                    d <= tol,
                    "case {case_idx} (n={n}, avail={avail}) k={k}: new={} ref={} diff={d}",
                    out_new[k],
                    out_ref[k]
                );
            }
            // Verify every constraint is satisfied
            for &(s, e, req) in &constraints {
                let span = out_new[e] - out_new[s];
                assert!(
                    span + 1e-4 >= req,
                    "case {case_idx} violated constraint ({s},{e},{req}): got span={span}"
                );
            }
        }
        assert!(max_diff < 1e-2, "unexpectedly large max_diff={max_diff}");
    }
}
