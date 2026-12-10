use std::collections::{BTreeMap, HashMap};

use gpui_kit::{Pixels, px};
use rv_core::{
    ColumnAlign, ColumnId, clamp_column_width, normalize_visible_columns,
    resolve_auto_column_widths,
};

pub(super) const AUTO_SIZE_FIT_SLACK_PX: f32 = 16.;
pub(super) const DEFAULT_RESIZE_STEP_PX: f32 = 10.;
pub(super) const DROP_INDICATOR_WIDTH_PX: f32 = 2.;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ColumnResize {
    pub(super) col: ColumnId,
    pub(super) start_x: Pixels,
    pub(super) start_width: f32,
    pub(super) current_width: f32,
    pub(super) neighbor_col: Option<ColumnId>,
    pub(super) neighbor_start_width: f32,
    pub(super) auto_size: bool,
}

#[derive(Debug, Clone)]
pub(super) struct ColumnDrag {
    pub(super) target_index: Option<usize>,
}

pub(super) fn index_column_width(total: i64) -> f32 {
    if total >= 1000 { 48.0 } else { 38.0 }
}

pub(super) fn column_id_from_str(key: &str) -> Option<ColumnId> {
    ColumnId::ALL.into_iter().find(|col| col.as_str() == key)
}

pub(super) fn visible_columns_from_settings(cols: &[ColumnId]) -> Vec<ColumnId> {
    normalize_visible_columns(cols)
}

pub(super) fn clamp_col_width(col: ColumnId, width: f32) -> f32 {
    clamp_column_width(col, width.round() as i64) as f32
}

pub(super) fn compute_table_widths(
    visible_cols: &[ColumnId],
    stored_widths: &BTreeMap<String, i64>,
    stored_weights: &BTreeMap<String, i64>,
    auto_size: bool,
    available_width: f32,
    index_width: f32,
) -> Vec<(ColumnId, f32)> {
    let body_available = (available_width - index_width - AUTO_SIZE_FIT_SLACK_PX).max(0.0);

    let mut weights_map: HashMap<ColumnId, f64> = HashMap::new();
    for (key, weight) in stored_weights {
        if let Some(col) = column_id_from_str(key)
            && *weight > 0
        {
            weights_map.insert(col, *weight as f64);
        }
    }

    resolve_auto_column_widths(
        visible_cols,
        auto_size,
        body_available as f64,
        &weights_map,
        stored_widths,
    )
    .into_iter()
    .map(|(col, w)| (col, w as f32))
    .collect()
}

pub(super) fn weights_from_widths(widths: &[(ColumnId, f32)]) -> BTreeMap<String, i64> {
    widths
        .iter()
        .map(|(col, w)| (col.as_str().to_owned(), (w.round() as i64).max(1)))
        .collect()
}

pub(super) fn total_table_width(index_width: f32, widths: &[(ColumnId, f32)]) -> Pixels {
    let sum: f32 = index_width + widths.iter().map(|(_, w)| *w).sum::<f32>();
    px(sum)
}

/// `ColumnAlign::Left` paints on the right in RTL. Center stays centered.
pub(super) fn visual_align_name(align: ColumnAlign, rtl: bool) -> &'static str {
    match align {
        ColumnAlign::Center => "center",
        ColumnAlign::Left if rtl => "right",
        ColumnAlign::Left => "left",
        ColumnAlign::Right if rtl => "left",
        ColumnAlign::Right => "right",
    }
}
