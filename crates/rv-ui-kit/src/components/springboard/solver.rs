//! Pure, deterministic spatial solver wrapping `rv_core` canvas helpers.
//!
//! Every public function converts to [`rv_core::CanvasItem`], delegates to the shared
//! zero-overlap solver, converts back, and re-validates the hard invariant (no overlaps,
//! every item inside the grid) before returning.

use std::collections::BTreeMap;

use rv_core::{
    CanvasItem, CanvasResizeMode, CanvasSizePx, GRID_COLS, GRID_GAP_PX, GRID_ROWS,
    GROUP_HEADER_HEIGHT_PX, GridRect, MAX_SCROLL_GRID_COLS, MAX_SCROLL_GRID_ROWS, ResizeDir,
    StageTrackLayout, TabRecord, auto_place_block, compute_min_stage_pixels, extract_from_group,
    merge_into_item, solve_grid_dodge_nearest, solve_grid_resize, solve_stage_tracks_bounded,
    stage_cell_metrics,
};

use super::model::{ConstraintsResolver, SpringboardItem};

fn bounds_for_mode(scaling_mode: CanvasResizeMode) -> (u16, u16) {
    match scaling_mode {
        CanvasResizeMode::FollowNoOverflow => (GRID_COLS, GRID_ROWS),
        CanvasResizeMode::FixedScroll => (MAX_SCROLL_GRID_COLS, MAX_SCROLL_GRID_ROWS),
    }
}

fn tab_records(items: &[SpringboardItem]) -> BTreeMap<String, TabRecord> {
    let mut tabs = BTreeMap::new();
    for item in items {
        for tab_id in item.tab_ids() {
            // `plugin` carries the tab id so the constraint closures receive it unchanged.
            tabs.entry(tab_id.clone()).or_insert_with(|| TabRecord {
                id: tab_id.clone(),
                plugin: tab_id.clone(),
                run_id: tab_id.clone(),
                title: None,
                state: Default::default(),
            });
        }
    }
    tabs
}

fn canvas_items(items: &[SpringboardItem]) -> Vec<CanvasItem> {
    items.iter().cloned().map(CanvasItem::from).collect()
}

fn spring_items(items: Vec<CanvasItem>) -> Vec<SpringboardItem> {
    items.into_iter().map(SpringboardItem::from).collect()
}

/// The zero-overlap + in-bounds hard invariant.
pub(crate) fn validate(items: &[SpringboardItem], scaling_mode: CanvasResizeMode) -> bool {
    let (max_cols, max_rows) = bounds_for_mode(scaling_mode);
    for (index, item) in items.iter().enumerate() {
        let rect = item.rect();
        if !rect.fits_in(max_cols, max_rows) {
            return false;
        }
        if items
            .iter()
            .skip(index + 1)
            .any(|other| rect.overlaps(other.rect()))
        {
            return false;
        }
    }
    true
}

/// Exact per-track pixel layout, honoring per-tab comfort ceilings.
pub fn solve_tracks(
    items: &[SpringboardItem],
    scaling_mode: CanvasResizeMode,
    stage_px: CanvasSizePx,
    constraints: &ConstraintsResolver,
) -> StageTrackLayout {
    if items.is_empty() {
        return StageTrackLayout::uniform(stage_px);
    }
    solve_stage_tracks_bounded(
        &canvas_items(items),
        &tab_records(items),
        scaling_mode,
        stage_px,
        |tab_id, span| constraints(tab_id, span).into(),
    )
}

/// Minimum stage pixels required by `items`.
pub fn compute_min_stage(
    items: &[SpringboardItem],
    scaling_mode: CanvasResizeMode,
    constraints: &ConstraintsResolver,
) -> CanvasSizePx {
    compute_min_stage_pixels(
        &canvas_items(items),
        &tab_records(items),
        scaling_mode,
        |tab_id, span| {
            let bounds = constraints(tab_id, span);
            (bounds.min_w, bounds.min_h)
        },
    )
}

/// Dodge the active item to `desired_rect`, falling back to the nearest feasible cell.
pub fn solve_dodge_nearest(
    rest_items: &[SpringboardItem],
    active_id: &str,
    desired_rect: GridRect,
    scaling_mode: CanvasResizeMode,
    stage_px: CanvasSizePx,
    constraints: &ConstraintsResolver,
) -> Option<Vec<SpringboardItem>> {
    let solved = solve_grid_dodge_nearest(
        &canvas_items(rest_items),
        &tab_records(rest_items),
        active_id,
        desired_rect,
        scaling_mode,
        stage_px,
        |tab_id, span| {
            let bounds = constraints(tab_id, span);
            (bounds.min_w, bounds.min_h)
        },
    )?;
    let items = spring_items(solved);
    validate(&items, scaling_mode).then_some(items)
}

/// Resize `active_id` by `delta_cells` along `dir`.
pub fn solve_resize(
    rest_items: &[SpringboardItem],
    active_id: &str,
    dir: ResizeDir,
    delta_cells: (i32, i32),
    scaling_mode: CanvasResizeMode,
    stage_px: CanvasSizePx,
    constraints: &ConstraintsResolver,
) -> Option<Vec<SpringboardItem>> {
    let solved = solve_grid_resize(
        &canvas_items(rest_items),
        &tab_records(rest_items),
        active_id,
        dir,
        delta_cells,
        scaling_mode,
        stage_px,
        |tab_id, span| {
            let bounds = constraints(tab_id, span);
            (bounds.min_w, bounds.min_h)
        },
    )?;
    let items = spring_items(solved);
    validate(&items, scaling_mode).then_some(items)
}

/// Merge `source_tab_ids` into `target_id`, expanding/dodging the target as needed.
pub fn merge_items(
    rest_items: &[SpringboardItem],
    source_tab_ids: &[String],
    target_id: &str,
    scaling_mode: CanvasResizeMode,
    stage_px: CanvasSizePx,
    constraints: &ConstraintsResolver,
) -> Option<Vec<SpringboardItem>> {
    let solved = merge_into_item(
        &canvas_items(rest_items),
        &tab_records(rest_items),
        source_tab_ids,
        target_id,
        scaling_mode,
        stage_px,
        |tab_id, span| {
            let bounds = constraints(tab_id, span);
            (bounds.min_w, bounds.min_h)
        },
    )?;
    let items = spring_items(solved);
    validate(&items, scaling_mode).then_some(items)
}

/// Auto-place a new standalone tile, carving space when the grid is full.
pub fn auto_place(
    items: &[SpringboardItem],
    new_item_id: &str,
    tab_id: &str,
    preferred_span: (u16, u16),
    scaling_mode: CanvasResizeMode,
    stage_px: CanvasSizePx,
    constraints: &ConstraintsResolver,
) -> Option<Vec<SpringboardItem>> {
    let solved = auto_place_block(
        &canvas_items(items),
        &tab_records(items),
        new_item_id.to_owned(),
        tab_id.to_owned(),
        preferred_span,
        scaling_mode,
        stage_px,
        |constraint_id, span| {
            let bounds = constraints(constraint_id, span);
            (bounds.min_w, bounds.min_h)
        },
    )?;
    let items = spring_items(solved);
    validate(&items, scaling_mode).then_some(items)
}

fn remove_tab_from_group(
    items: &[SpringboardItem],
    group_id: &str,
    tab_id: &str,
) -> Option<Vec<SpringboardItem>> {
    let mut found = false;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if item.id() != group_id {
            out.push(item.clone());
            continue;
        }
        let SpringboardItem::Group {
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
        let remaining: Vec<String> = tab_ids
            .iter()
            .filter(|candidate| candidate.as_str() != tab_id)
            .cloned()
            .collect();
        match remaining.len() {
            0 => {}
            1 => out.push(SpringboardItem::Tile {
                id: id.clone(),
                tab_id: remaining[0].clone(),
                rect: *rect,
            }),
            _ => {
                let next_active = if remaining.iter().any(|tab| tab == active_tab_id) {
                    active_tab_id.clone()
                } else {
                    remaining[0].clone()
                };
                out.push(SpringboardItem::Group {
                    id: id.clone(),
                    tab_ids: remaining,
                    active_tab_id: next_active,
                    rect: *rect,
                });
            }
        }
    }
    found.then_some(out)
}

fn item_min_px(
    item: &SpringboardItem,
    span: (u16, u16),
    constraints: &ConstraintsResolver,
) -> (i32, i32) {
    match item {
        SpringboardItem::Tile { tab_id, .. } => {
            let bounds = constraints(tab_id, span);
            (bounds.min_w, bounds.min_h)
        }
        SpringboardItem::Group { tab_ids, .. } => {
            let mut min_w = 0;
            let mut min_h = 0;
            for tab_id in tab_ids {
                let bounds = constraints(tab_id, span);
                min_w = min_w.max(bounds.min_w);
                min_h = min_h.max(bounds.min_h);
            }
            (min_w, min_h.saturating_add(GROUP_HEADER_HEIGHT_PX))
        }
    }
}

fn min_cells(min_px: i32, cell_px: f32) -> u16 {
    if min_px <= 0 {
        return 1;
    }
    let gap = GRID_GAP_PX as f32;
    let cells = ((min_px as f32 + gap) / (cell_px.max(1.0) + gap) - 1e-4).ceil();
    cells.clamp(1.0, f32::from(u16::MAX)) as u16
}

fn item_fits_min_span(
    item: &SpringboardItem,
    rect: GridRect,
    stage_px: CanvasSizePx,
    constraints: &ConstraintsResolver,
) -> bool {
    let (cell_w, cell_h) = stage_cell_metrics(stage_px);
    let (min_w, min_h) = item_min_px(item, rect.span(), constraints);
    rect.col_span >= min_cells(min_w, cell_w) && rect.row_span >= min_cells(min_h, cell_h)
}

fn layout_fits_items(
    items: &[SpringboardItem],
    scaling_mode: CanvasResizeMode,
    stage_px: CanvasSizePx,
    constraints: &ConstraintsResolver,
) -> bool {
    if !validate(items, scaling_mode) {
        return false;
    }
    match scaling_mode {
        CanvasResizeMode::FollowNoOverflow => {
            let min_stage = compute_min_stage(items, scaling_mode, constraints);
            min_stage.width <= stage_px.width && min_stage.height <= stage_px.height
        }
        CanvasResizeMode::FixedScroll => items
            .iter()
            .all(|item| item_fits_min_span(item, item.rect(), stage_px, constraints)),
    }
}

fn desired_rect_for_span(
    desired_pos: (i32, i32),
    span_w: u16,
    span_h: u16,
    max_cols: u16,
    max_rows: u16,
) -> GridRect {
    let w = span_w.clamp(1, max_cols);
    let h = span_h.clamp(1, max_rows);
    GridRect::new(
        (desired_pos.0 - i32::from(w) / 2).clamp(0, i32::from(max_cols - w)) as u16,
        (desired_pos.1 - i32::from(h) / 2).clamp(0, i32::from(max_rows - h)) as u16,
        w,
        h,
    )
}

fn outside_distance_sq(point: (i32, i32), rect: GridRect) -> i64 {
    let min_x = i32::from(rect.col);
    let max_x = i32::from(rect.right().saturating_sub(1));
    let min_y = i32::from(rect.row);
    let max_y = i32::from(rect.bottom().saturating_sub(1));
    let dx = if point.0 < min_x {
        i64::from(min_x - point.0)
    } else if point.0 > max_x {
        i64::from(point.0 - max_x)
    } else {
        0
    };
    let dy = if point.1 < min_y {
        i64::from(min_y - point.1)
    } else if point.1 > max_y {
        i64::from(point.1 - max_y)
    } else {
        0
    };
    dx * dx * 100 + dy * dy * 115
}

fn center_distance_sq(point: (i32, i32), rect: GridRect) -> i64 {
    let dx = i64::from(point.0) * 2 - (i64::from(rect.col) * 2 + i64::from(rect.col_span));
    let dy = i64::from(point.1) * 2 - (i64::from(rect.row) * 2 + i64::from(rect.row_span));
    dx * dx * 100 + dy * dy * 115
}

/// Finds the largest valid free placement up to `max_span` without moving any existing item.
///
/// Uses the exact critical horizontal bands defined by obstacle edges, so runtime scales with
/// item count rather than grid resolution (covering both `48x32` and `FixedScroll`).
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the spatial solver inputs without introducing a single-use parameter wrapper"
)]
fn place_in_best_free_region(
    base: &[SpringboardItem],
    new_item_id: &str,
    tab_id: &str,
    max_span: (u16, u16),
    desired_pos: (i32, i32),
    require_containing_pointer: bool,
    scaling_mode: CanvasResizeMode,
    stage_px: CanvasSizePx,
    constraints: &ConstraintsResolver,
) -> Option<Vec<SpringboardItem>> {
    let (max_cols, max_rows) = bounds_for_mode(scaling_mode);
    let ptr = (
        desired_pos
            .0
            .clamp(0, i32::from(max_cols.saturating_sub(1))),
        desired_pos
            .1
            .clamp(0, i32::from(max_rows.saturating_sub(1))),
    );
    let mut y_edges: Vec<u16> = Vec::with_capacity(base.len() * 2 + 2);
    y_edges.push(0);
    y_edges.push(max_rows);
    for item in base {
        let rect = item.rect();
        y_edges.push(rect.row.min(max_rows));
        y_edges.push(rect.bottom().min(max_rows));
    }
    y_edges.sort_unstable();
    y_edges.dedup();

    let provisional = SpringboardItem::Tile {
        id: new_item_id.to_owned(),
        tab_id: tab_id.to_owned(),
        rect: GridRect::new(0, 0, 1, 1),
    };
    let mut blocked: Vec<(u16, u16)> = Vec::with_capacity(base.len());
    let mut candidates: Vec<((i64, std::cmp::Reverse<u32>, i64, u16, u16), GridRect)> = Vec::new();

    for (top_idx, &top) in y_edges.iter().enumerate() {
        for &bottom in &y_edges[top_idx + 1..] {
            if bottom <= top {
                continue;
            }
            if require_containing_pointer && !(i32::from(top) <= ptr.1 && ptr.1 < i32::from(bottom))
            {
                continue;
            }
            blocked.clear();
            for item in base {
                let rect = item.rect();
                if rect.row < bottom && rect.bottom() > top {
                    blocked.push((rect.col.min(max_cols), rect.right().min(max_cols)));
                }
            }
            blocked.sort_unstable();

            let mut free_start: u16 = 0;
            let mut intervals: Vec<(u16, u16)> = Vec::with_capacity(blocked.len() + 1);
            for &(seg_start, seg_end) in &blocked {
                if seg_start > free_start {
                    intervals.push((free_start, seg_start));
                }
                free_start = free_start.max(seg_end);
            }
            if free_start < max_cols {
                intervals.push((free_start, max_cols));
            }

            let avail_h = bottom - top;
            for (left, right) in intervals {
                if require_containing_pointer
                    && !(i32::from(left) <= ptr.0 && ptr.0 < i32::from(right))
                {
                    continue;
                }
                let avail_w = right - left;
                let w = max_span.0.min(avail_w);
                let h = max_span.1.min(avail_h);
                if w == 0 || h == 0 {
                    continue;
                }
                let col =
                    (ptr.0 - i32::from(w) / 2).clamp(i32::from(left), i32::from(right - w)) as u16;
                let row =
                    (ptr.1 - i32::from(h) / 2).clamp(i32::from(top), i32::from(bottom - h)) as u16;
                let cand = GridRect::new(col, row, w, h);
                if !item_fits_min_span(&provisional, cand, stage_px, constraints) {
                    continue;
                }
                let outside = outside_distance_sq(ptr, cand);
                if require_containing_pointer && outside > 0 {
                    continue;
                }
                let area = u32::from(w) * u32::from(h);
                let center = center_distance_sq(ptr, cand);
                candidates.push(((outside, std::cmp::Reverse(area), center, row, col), cand));
            }
        }
    }

    candidates.sort_unstable_by_key(|(key, _)| *key);
    candidates.dedup_by_key(|(_, rect)| *rect);

    for (_, rect) in candidates {
        let mut solved = base.to_vec();
        solved.push(SpringboardItem::Tile {
            id: new_item_id.to_owned(),
            tab_id: tab_id.to_owned(),
            rect,
        });
        if layout_fits_items(&solved, scaling_mode, stage_px, constraints) {
            return Some(solved);
        }
    }
    None
}

fn dodge_to(
    probe: Vec<SpringboardItem>,
    active_id: &str,
    desired: GridRect,
    scaling_mode: CanvasResizeMode,
    stage_px: CanvasSizePx,
    constraints: &ConstraintsResolver,
) -> Option<Vec<SpringboardItem>> {
    solve_dodge_nearest(
        &probe,
        active_id,
        desired,
        scaling_mode,
        stage_px,
        constraints,
    )
}

/// Splits the source item along its longer axis and places or dodges the torn-off tile into
/// the freed half, shrinking from `max_span` to the freed half when needed.
#[expect(
    clippy::too_many_arguments,
    reason = "shares the spatial solver parameters with tear_off_standalone"
)]
fn split_source(
    base: &[SpringboardItem],
    source_id: &str,
    new_item_id: &str,
    tab_id: &str,
    max_span: (u16, u16),
    desired_pos: (i32, i32),
    scaling_mode: CanvasResizeMode,
    stage_px: CanvasSizePx,
    constraints: &ConstraintsResolver,
) -> Option<Vec<SpringboardItem>> {
    let (max_cols, max_rows) = bounds_for_mode(scaling_mode);
    let source = base.iter().find(|item| item.id() == source_id)?;
    let src = source.rect();
    let mut variants: Vec<(GridRect, GridRect)> = Vec::with_capacity(2);
    if src.row_span >= src.col_span {
        let half = src.row_span / 2;
        let remainder = src.row_span - half;
        if half >= 1 && remainder >= 1 {
            let top = GridRect::new(src.col, src.row, src.col_span, half);
            let bottom = GridRect::new(
                src.col,
                src.row.saturating_add(half),
                src.col_span,
                remainder,
            );
            variants.push((top, bottom));
            variants.push((bottom, top));
        }
    } else {
        let half = src.col_span / 2;
        let remainder = src.col_span - half;
        if half >= 1 && remainder >= 1 {
            let left = GridRect::new(src.col, src.row, half, src.row_span);
            let right = GridRect::new(
                src.col.saturating_add(half),
                src.row,
                remainder,
                src.row_span,
            );
            variants.push((left, right));
            variants.push((right, left));
        }
    }

    let full_desired =
        desired_rect_for_span(desired_pos, max_span.0, max_span.1, max_cols, max_rows);
    let mut best: Option<(i64, Vec<SpringboardItem>)> = None;
    for (survivor_rect, freed_rect) in variants {
        if survivor_rect == src {
            continue;
        }
        let mut split: Vec<SpringboardItem> = base.to_vec();
        let Some(survivor) = split.iter_mut().find(|item| item.id() == source_id) else {
            continue;
        };
        *survivor.rect_mut() = survivor_rect;
        if !item_fits_min_span(survivor, survivor_rect, stage_px, constraints) {
            continue;
        }

        let mut attempt_spans = vec![max_span];
        let fitted = (
            max_span.0.min(freed_rect.col_span),
            max_span.1.min(freed_rect.row_span),
        );
        if fitted != max_span {
            attempt_spans.push(fitted);
        }

        for (cand_w, cand_h) in attempt_spans {
            let new_item = SpringboardItem::Tile {
                id: new_item_id.to_owned(),
                tab_id: tab_id.to_owned(),
                rect: GridRect::new(freed_rect.col, freed_rect.row, cand_w, cand_h),
            };
            if !item_fits_min_span(&new_item, new_item.rect(), stage_px, constraints) {
                continue;
            }
            let target = if (cand_w, cand_h) == max_span {
                full_desired
            } else {
                desired_rect_for_span(desired_pos, cand_w, cand_h, max_cols, max_rows)
            };
            let mut probe = split.clone();
            probe.push(new_item);
            let solved = dodge_to(
                probe.clone(),
                new_item_id,
                target,
                scaling_mode,
                stage_px,
                constraints,
            )
            .or_else(|| {
                layout_fits_items(&probe, scaling_mode, stage_px, constraints).then_some(probe)
            });
            let Some(solved) = solved else {
                continue;
            };
            let Some(placed) = solved.iter().find(|item| item.id() == new_item_id) else {
                continue;
            };
            let distance = center_distance_sq(desired_pos, placed.rect());
            if best
                .as_ref()
                .is_none_or(|(best_dist, _)| distance < *best_dist)
            {
                best = Some((distance, solved));
            }
            break;
        }
    }
    best.map(|(_, items)| items)
}

/// Tears `tab_id` out of `group_id` into a standalone tile near `desired_pos`.
///
/// Strategy:
/// 1. Fit into a free region containing `desired_pos` (at `default_span`, or shrunk down to
///    `min_size` when the hole is narrower/shorter) with zero neighbour disturbance.
/// 2. Dodge neighbours at full `default_span` when dragging over occupied tiles.
/// 3. Fit into the nearest free region anywhere on the grid (handles slight overshoot onto a
///    thin non-mergeable bar) before carving existing items.
/// 4. Split the source group along its longer axis (fitting `default_span` or the freed half).
/// 5. Fall back to the global largest-slack carve from [`extract_from_group`], dodging with the
///    carved tile's *actual* span rather than discarding it against an oversized `default_span`.
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the exported tear-off contract; wrapping the spatial parameters in a struct would obscure the pointer math"
)]
pub fn tear_off_standalone(
    rest_items: &[SpringboardItem],
    group_id: &str,
    tab_id: &str,
    new_item_id: &str,
    default_span: (u16, u16),
    desired_pos: (i32, i32),
    scaling_mode: CanvasResizeMode,
    stage_px: CanvasSizePx,
    constraints: &ConstraintsResolver,
) -> Option<Vec<SpringboardItem>> {
    let (max_cols, max_rows) = bounds_for_mode(scaling_mode);
    let base = remove_tab_from_group(rest_items, group_id, tab_id)?;
    let (cell_w, cell_h) = stage_cell_metrics(stage_px);
    let provisional = SpringboardItem::Tile {
        id: new_item_id.to_owned(),
        tab_id: tab_id.to_owned(),
        rect: GridRect::new(0, 0, 1, 1),
    };
    let (min_w, min_h) = item_min_px(&provisional, (1, 1), constraints);
    let span_w = default_span
        .0
        .clamp(1, max_cols)
        .max(min_cells(min_w, cell_w))
        .min(max_cols);
    let span_h = default_span
        .1
        .clamp(1, max_rows)
        .max(min_cells(min_h, cell_h))
        .min(max_rows);

    if let Some(solved) = place_in_best_free_region(
        &base,
        new_item_id,
        tab_id,
        (span_w, span_h),
        desired_pos,
        true,
        scaling_mode,
        stage_px,
        constraints,
    ) {
        return Some(solved);
    }

    let desired = desired_rect_for_span(desired_pos, span_w, span_h, max_cols, max_rows);
    let mut probe = base.clone();
    probe.push(SpringboardItem::Tile {
        id: new_item_id.to_owned(),
        tab_id: tab_id.to_owned(),
        rect: desired,
    });
    if let Some(solved) = dodge_to(
        probe,
        new_item_id,
        desired,
        scaling_mode,
        stage_px,
        constraints,
    ) {
        return Some(solved);
    }

    if let Some(solved) = place_in_best_free_region(
        &base,
        new_item_id,
        tab_id,
        (span_w, span_h),
        desired_pos,
        false,
        scaling_mode,
        stage_px,
        constraints,
    ) {
        return Some(solved);
    }

    if let Some(solved) = split_source(
        &base,
        group_id,
        new_item_id,
        tab_id,
        (span_w, span_h),
        desired_pos,
        scaling_mode,
        stage_px,
        constraints,
    ) {
        return Some(solved);
    }

    let extracted = extract_from_group(
        &canvas_items(rest_items),
        &tab_records(rest_items),
        group_id,
        tab_id,
        new_item_id.to_owned(),
        (span_w, span_h),
        scaling_mode,
        stage_px,
        |tab_id, span| {
            let bounds = constraints(tab_id, span);
            (bounds.min_w, bounds.min_h)
        },
    )?;
    let extracted_items = spring_items(extracted);
    let placed_span = extracted_items
        .iter()
        .find(|item| item.id() == new_item_id)
        .map_or((span_w, span_h), |item| item.rect().span());
    let fitted_desired = desired_rect_for_span(
        desired_pos,
        placed_span.0,
        placed_span.1,
        max_cols,
        max_rows,
    );
    dodge_to(
        extracted_items.clone(),
        new_item_id,
        fitted_desired,
        scaling_mode,
        stage_px,
        constraints,
    )
    .or_else(|| validate(&extracted_items, scaling_mode).then_some(extracted_items))
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use rv_core::{LayoutPresetId, build_preset_workspace};

    use super::*;
    use crate::components::springboard::model::TileConstraints;

    fn constraints() -> ConstraintsResolver {
        Rc::new(|tab_id: &str, _span| match tab_id {
            "tab-library-main" | "library" => TileConstraints {
                min_w: 400,
                min_h: 600,
                preferred_max_h: None,
            },
            "tab-player-live" | "player" => TileConstraints {
                min_w: 320,
                min_h: 56,
                preferred_max_h: Some(96),
            },
            "tab-lyrics-live" | "lyrics.live" | "lyrics" => TileConstraints {
                min_w: 300,
                min_h: 200,
                preferred_max_h: None,
            },
            "tab-chat-new" | "chat" => TileConstraints {
                min_w: 300,
                min_h: 200,
                preferred_max_h: None,
            },
            _ => TileConstraints {
                min_w: 200,
                min_h: 120,
                preferred_max_h: None,
            },
        })
    }

    fn classic_items() -> Vec<SpringboardItem> {
        build_preset_workspace(LayoutPresetId::ClassicWorkbench)
            .items
            .into_iter()
            .map(SpringboardItem::from)
            .collect()
    }

    fn stage() -> CanvasSizePx {
        CanvasSizePx {
            width: 1600,
            height: 1080,
        }
    }

    #[test]
    fn classic_workbench_tear_off_splits_the_packed_group_without_overlaps() {
        let items = classic_items();
        let solved = tear_off_standalone(
            &items,
            "preset-classic-right",
            "tab-chat-new",
            "torn-chat",
            (16, 14),
            (8, 8),
            CanvasResizeMode::FollowNoOverflow,
            stage(),
            &constraints(),
        )
        .expect("a packed classic workbench can carve room for a torn-off tab");

        assert!(validate(&solved, CanvasResizeMode::FollowNoOverflow));
        let source = solved
            .iter()
            .find(|item| item.id() == "preset-classic-right")
            .expect("the source item still exists");
        assert!(
            !source.contains_tab("tab-chat-new"),
            "the torn-off tab must leave its source group"
        );
        let torn = solved
            .iter()
            .find(|item| item.id() == "torn-chat")
            .expect("the torn-off tile is placed");
        assert_eq!(torn.tab_ids(), ["tab-chat-new".to_owned()]);
    }

    #[test]
    fn every_operation_keeps_the_zero_overlap_invariant() {
        let items = classic_items();
        let constraints = constraints();

        let dodge = solve_dodge_nearest(
            &items,
            "preset-classic-player",
            GridRect::new(0, 10, 48, 4),
            CanvasResizeMode::FollowNoOverflow,
            stage(),
            &constraints,
        )
        .expect("a wide player bar finds a nearest valid row");
        assert!(validate(&dodge, CanvasResizeMode::FollowNoOverflow));

        let resized = solve_resize(
            &items,
            "preset-classic-library",
            ResizeDir::E,
            (-4, 0),
            CanvasResizeMode::FollowNoOverflow,
            stage(),
            &constraints,
        )
        .expect("resizing the library left pushes the group instead of overlapping");
        assert!(validate(&resized, CanvasResizeMode::FollowNoOverflow));

        let merged = merge_items(
            &items,
            &["tab-library-main".to_owned()],
            "preset-classic-right",
            CanvasResizeMode::FollowNoOverflow,
            stage(),
            &constraints,
        )
        .expect("merging the library tab into the right group is feasible");
        assert!(validate(&merged, CanvasResizeMode::FollowNoOverflow));

        let placed = auto_place(
            &items,
            "new-block",
            "tab-chat-new",
            (8, 6),
            CanvasResizeMode::FollowNoOverflow,
            stage(),
            &constraints,
        )
        .expect("auto-place carves room on a packed grid");
        assert!(validate(&placed, CanvasResizeMode::FollowNoOverflow));
    }

    #[test]
    fn tear_off_fits_into_narrower_or_shorter_free_region_without_disturbing_neighbors() {
        let items = vec![
            SpringboardItem::Tile {
                id: "spectrum".into(),
                tab_id: "spectrum".into(),
                rect: GridRect::new(0, 0, 23, 9),
            },
            SpringboardItem::Tile {
                id: "oscilloscope".into(),
                tab_id: "oscilloscope".into(),
                rect: GridRect::new(0, 9, 23, 7),
            },
            SpringboardItem::Tile {
                id: "peak".into(),
                tab_id: "peak".into(),
                rect: GridRect::new(23, 0, 7, 16),
            },
            SpringboardItem::Tile {
                id: "library".into(),
                tab_id: "library".into(),
                rect: GridRect::new(0, 16, 30, 13),
            },
            SpringboardItem::Tile {
                id: "player".into(),
                tab_id: "player".into(),
                rect: GridRect::new(0, 29, 48, 3),
            },
            SpringboardItem::Group {
                id: "right-group".into(),
                tab_ids: vec!["lyrics".into(), "chat".into(), "spectrogram".into()],
                active_tab_id: "lyrics".into(),
                rect: GridRect::new(30, 0, 18, 10),
            },
        ];
        let constraints: ConstraintsResolver = Rc::new(|tab_id: &str, _span| match tab_id {
            "library" => TileConstraints {
                min_w: 360,
                min_h: 220,
                preferred_max_h: None,
            },
            "player" => TileConstraints {
                min_w: 320,
                min_h: 56,
                preferred_max_h: Some(96),
            },
            "spectrum" => TileConstraints {
                min_w: 180,
                min_h: 96,
                preferred_max_h: None,
            },
            "oscilloscope" => TileConstraints {
                min_w: 160,
                min_h: 96,
                preferred_max_h: None,
            },
            "peak" => TileConstraints {
                min_w: 120,
                min_h: 96,
                preferred_max_h: None,
            },
            "lyrics" => TileConstraints {
                min_w: 200,
                min_h: 160,
                preferred_max_h: None,
            },
            "chat" => TileConstraints {
                min_w: 220,
                min_h: 220,
                preferred_max_h: None,
            },
            "spectrogram" => TileConstraints {
                min_w: 220,
                min_h: 140,
                preferred_max_h: None,
            },
            _ => TileConstraints {
                min_w: 160,
                min_h: 120,
                preferred_max_h: None,
            },
        });
        let stage = CanvasSizePx {
            width: 1280,
            height: 800,
        };

        for (tab_id, default_span, expected_span) in [
            ("spectrogram", (20, 16), (18, 16)),
            ("lyrics", (16, 20), (16, 19)),
            ("chat", (16, 28), (16, 19)),
        ] {
            let solved = tear_off_standalone(
                &items,
                "right-group",
                tab_id,
                "torn",
                default_span,
                (39, 19),
                CanvasResizeMode::FollowNoOverflow,
                stage,
                &constraints,
            )
            .unwrap_or_else(|| panic!("{tab_id} must tear off into the 18x19 free region"));
            assert!(validate(&solved, CanvasResizeMode::FollowNoOverflow));
            let torn = solved
                .iter()
                .find(|item| item.id() == "torn")
                .expect("torn tile present");
            assert_eq!(torn.rect().span(), expected_span, "{tab_id} fitted span");
            assert!(
                torn.rect().col >= 30
                    && torn.rect().right() <= 48
                    && torn.rect().row >= 10
                    && torn.rect().bottom() <= 29,
                "{tab_id} should land inside the empty 18x19 hole, got {:?}",
                torn.rect()
            );
            for orig in &items {
                let updated = solved
                    .iter()
                    .find(|item| item.id() == orig.id())
                    .expect("original item stays present");
                assert_eq!(
                    updated.rect(),
                    orig.rect(),
                    "{tab_id} tear-off must not disturb {} when free space fits it",
                    orig.id()
                );
            }
        }
    }

    #[test]
    fn tear_off_carves_packed_group_and_slack_neighbor_when_default_span_is_wider() {
        // Packed ClassicWorkbench where the right group is 16x28 and spectrogram wants 20x16.
        let mut packed = classic_items();
        if let Some(SpringboardItem::Group { tab_ids, .. }) = packed
            .iter_mut()
            .find(|item| item.id() == "preset-classic-right")
        {
            tab_ids.push("spectrogram".into());
        }
        let solved = tear_off_standalone(
            &packed,
            "preset-classic-right",
            "spectrogram",
            "torn-spec",
            (20, 16),
            (40, 20),
            CanvasResizeMode::FollowNoOverflow,
            stage(),
            &constraints(),
        )
        .expect("packed 16x28 group must carve room for a 20x16 default_span tab");
        assert!(validate(&solved, CanvasResizeMode::FollowNoOverflow));
        assert!(solved.iter().any(|item| item.id() == "torn-spec"));

        // Packed layout where the source group is already at min size (cannot split),
        // so extract_from_group must carve slack from the wide neighbor without discarding
        // the shrunk extracted span.
        let tight_group = vec![
            SpringboardItem::Tile {
                id: "library".into(),
                tab_id: "library".into(),
                rect: GridRect::new(0, 0, 30, 32),
            },
            SpringboardItem::Tile {
                id: "bottom-right".into(),
                tab_id: "other".into(),
                rect: GridRect::new(30, 10, 18, 22),
            },
            SpringboardItem::Group {
                id: "tight".into(),
                tab_ids: vec!["lyrics".into(), "spectrogram".into()],
                active_tab_id: "lyrics".into(),
                rect: GridRect::new(30, 0, 18, 10),
            },
        ];
        let solved = tear_off_standalone(
            &tight_group,
            "tight",
            "spectrogram",
            "torn-spec",
            (20, 16),
            (20, 20),
            CanvasResizeMode::FollowNoOverflow,
            stage(),
            &constraints(),
        )
        .expect("extract_from_group fallback must preserve the shrunk span");
        assert!(validate(&solved, CanvasResizeMode::FollowNoOverflow));
        assert!(solved.iter().any(|item| item.id() == "torn-spec"));
    }
}
