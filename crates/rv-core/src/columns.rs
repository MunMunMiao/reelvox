//! Flat track-table columns. Width math matches `src/lib/library-columns.ts`.

use crate::ids::{ColumnId, ColumnWidthMode, SortField};
use crate::{is_ecmascript_whitespace, js_round};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Persisted column preset configured in `偏好设置 > 播放列表 > 列预设` (`Page 05 · 02`).
///
/// Only stores ordered visible columns and `Adaptive | Fixed` width mode (no per-column width inputs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnPreset {
    pub id: i64,
    pub name: String,
    pub is_default: bool,
    pub columns: Vec<ColumnId>,
    #[serde(default)]
    pub width_mode: ColumnWidthMode,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateColumnPresetParams {
    pub name: String,
    pub columns: Vec<ColumnId>,
    #[serde(default)]
    pub width_mode: ColumnWidthMode,
    #[serde(default)]
    pub set_as_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateColumnPresetParams {
    pub id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<Vec<ColumnId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_mode: Option<ColumnWidthMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_default: Option<bool>,
}

/// Per-playlist column configuration whose lifecycle is tied (`ON DELETE CASCADE`) to `worklist_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorklistColumnOverride {
    pub worklist_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_id: Option<i64>,
    pub columns: Vec<ColumnId>,
    #[serde(default)]
    pub width_mode: ColumnWidthMode,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetWorklistColumnsParams {
    pub worklist_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_id: Option<i64>,
    pub columns: Vec<ColumnId>,
    #[serde(default)]
    pub width_mode: ColumnWidthMode,
}

pub const CORE_COLUMN_IDS: [ColumnId; 6] = [
    ColumnId::Cover,
    ColumnId::Title,
    ColumnId::Artist,
    ColumnId::Album,
    ColumnId::Format,
    ColumnId::Duration,
];

pub const ALL_COLUMN_IDS: [ColumnId; 16] = ColumnId::ALL;

pub const OPTIONAL_COLUMN_IDS: [ColumnId; 10] = [
    ColumnId::Genre,
    ColumnId::Year,
    ColumnId::TrackNo,
    ColumnId::DiscNo,
    ColumnId::AlbumArtist,
    ColumnId::SampleSpec,
    ColumnId::Bitrate,
    ColumnId::Size,
    ColumnId::Path,
    ColumnId::AddedAt,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColumnAlign {
    Left,
    Right,
    Center,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColumnMeta {
    pub min_width: u32,
    pub default_width: u32,
    pub default_weight: u32,
    pub align: ColumnAlign,
    pub sortable: bool,
    pub sort_field: Option<SortField>,
}

const fn meta(
    min_width: u32,
    default_width: u32,
    default_weight: u32,
    align: ColumnAlign,
    sortable: bool,
    sort_field: Option<SortField>,
) -> ColumnMeta {
    ColumnMeta {
        min_width,
        default_width,
        default_weight,
        align,
        sortable,
        sort_field,
    }
}

const COVER: ColumnMeta = meta(36, 42, 5, ColumnAlign::Center, false, None);
const TITLE: ColumnMeta = meta(
    100,
    240,
    28,
    ColumnAlign::Left,
    true,
    Some(SortField::Title),
);
const ARTIST: ColumnMeta = meta(
    80,
    170,
    20,
    ColumnAlign::Left,
    true,
    Some(SortField::Artist),
);
const ALBUM: ColumnMeta = meta(80, 170, 20, ColumnAlign::Left, true, Some(SortField::Album));
const FORMAT: ColumnMeta = meta(64, 82, 10, ColumnAlign::Left, true, Some(SortField::Format));
const DURATION: ColumnMeta = meta(
    56,
    68,
    8,
    ColumnAlign::Right,
    true,
    Some(SortField::Duration),
);
const GENRE: ColumnMeta = meta(68, 110, 12, ColumnAlign::Left, false, None);
const YEAR: ColumnMeta = meta(52, 60, 7, ColumnAlign::Right, true, Some(SortField::Year));
const TRACK_NO: ColumnMeta = meta(
    48,
    54,
    6,
    ColumnAlign::Right,
    true,
    Some(SortField::TrackNo),
);
const DISC_NO: ColumnMeta = meta(48, 54, 6, ColumnAlign::Right, true, Some(SortField::DiscNo));
const ALBUM_ARTIST: ColumnMeta = meta(
    80,
    150,
    17,
    ColumnAlign::Left,
    true,
    Some(SortField::AlbumArtist),
);
const SAMPLE_SPEC: ColumnMeta = meta(88, 128, 14, ColumnAlign::Left, false, None);
const BITRATE: ColumnMeta = meta(60, 76, 8, ColumnAlign::Right, false, None);
const SIZE: ColumnMeta = meta(64, 84, 9, ColumnAlign::Right, false, None);
const PATH: ColumnMeta = meta(120, 260, 24, ColumnAlign::Left, true, Some(SortField::Path));
const ADDED_AT: ColumnMeta = meta(
    84,
    96,
    10,
    ColumnAlign::Left,
    true,
    Some(SortField::AddedAt),
);

pub fn column_meta(column: ColumnId) -> &'static ColumnMeta {
    match column {
        ColumnId::Cover => &COVER,
        ColumnId::Title => &TITLE,
        ColumnId::Artist => &ARTIST,
        ColumnId::Album => &ALBUM,
        ColumnId::Format => &FORMAT,
        ColumnId::Duration => &DURATION,
        ColumnId::Genre => &GENRE,
        ColumnId::Year => &YEAR,
        ColumnId::TrackNo => &TRACK_NO,
        ColumnId::DiscNo => &DISC_NO,
        ColumnId::AlbumArtist => &ALBUM_ARTIST,
        ColumnId::SampleSpec => &SAMPLE_SPEC,
        ColumnId::Bitrate => &BITRATE,
        ColumnId::Size => &SIZE,
        ColumnId::Path => &PATH,
        ColumnId::AddedAt => &ADDED_AT,
    }
}

pub fn all_column_ids() -> Vec<ColumnId> {
    CORE_COLUMN_IDS
        .into_iter()
        .chain(OPTIONAL_COLUMN_IDS)
        .collect()
}

pub fn normalize_visible_columns(columns: &[ColumnId]) -> Vec<ColumnId> {
    let valid: HashSet<ColumnId> = ColumnId::ALL.into_iter().collect();
    let mut seen = HashSet::new();
    let mut ordered = Vec::new();
    for col in columns {
        if valid.contains(col) && seen.insert(*col) {
            ordered.push(*col);
        }
    }
    if ordered.is_empty() {
        CORE_COLUMN_IDS.to_vec()
    } else {
        ordered
    }
}

fn muldiv_floor(width: f64, weight: f64, total: f64) -> f64 {
    let product = width * weight;
    if product.is_finite() {
        (product / total).floor()
    } else {
        (width * (weight / total)).floor()
    }
}

fn effective_weight(weights: &HashMap<ColumnId, f64>, col: ColumnId) -> f64 {
    if let Some(weight) = weights.get(&col).copied()
        && weight.is_finite()
        && weight > 0.0
    {
        return js_round(weight);
    }
    f64::from(column_meta(col).default_weight)
}

pub fn compute_auto_sized_column_widths(
    columns: &[ColumnId],
    container_width: f64,
    weights: &HashMap<ColumnId, f64>,
) -> HashMap<ColumnId, u32> {
    let mut seen = HashSet::new();
    let unique: Vec<ColumnId> = columns
        .iter()
        .copied()
        .filter(|column| seen.insert(*column))
        .collect();
    let mut result = HashMap::new();
    if unique.is_empty() {
        return result;
    }
    let target_total = container_width.floor().clamp(0.0, f64::MAX);
    let min_sum: f64 = columns
        .iter()
        .map(|col| f64::from(column_meta(*col).min_width))
        .sum();
    if target_total.is_nan() || target_total <= min_sum {
        for col in &unique {
            result.insert(*col, column_meta(*col).min_width);
        }
        return result;
    }

    let mut remaining: Vec<ColumnId> = unique.clone();
    let mut remaining_width = target_total;
    for _pass in 0..unique.len() {
        let total: f64 = remaining
            .iter()
            .map(|&col| effective_weight(weights, col))
            .sum();
        let scale = if total.is_infinite() {
            remaining
                .iter()
                .map(|&col| effective_weight(weights, col))
                .fold(1.0, f64::max)
        } else {
            1.0
        };
        let weight = |col| effective_weight(weights, col) / scale;
        let total_weight = if scale == 1.0 {
            total.max(1.0)
        } else {
            remaining.iter().copied().map(weight).sum()
        };

        let mut locked_any = false;
        let snapshot = remaining.clone();
        for col in snapshot {
            let proportional = muldiv_floor(remaining_width, weight(col), total_weight);
            if proportional <= f64::from(column_meta(col).min_width) {
                result.insert(col, column_meta(col).min_width);
                remaining_width -= f64::from(column_meta(col).min_width);
                remaining.retain(|item| *item != col);
                locked_any = true;
            }
        }
        if !locked_any {
            let mut running_weight = 0.0;
            let mut distributed = 0.0;
            let unlocked = remaining.clone();
            for (index, col) in unlocked.iter().copied().enumerate() {
                if index + 1 == unlocked.len() {
                    let width =
                        f64::from(column_meta(col).min_width).max(remaining_width - distributed);
                    result.insert(col, width as u32);
                } else {
                    let prev_cumulative =
                        muldiv_floor(remaining_width, running_weight, total_weight);
                    running_weight += weight(col);
                    let next_cumulative =
                        muldiv_floor(remaining_width, running_weight, total_weight);
                    let width = f64::from(column_meta(col).min_width)
                        .max(next_cumulative - prev_cumulative);
                    result.insert(col, width as u32);
                    distributed += width;
                }
            }
            break;
        }
    }
    result
}

/// Column auto-fit width from a caller-supplied text measurer.
///
/// The header is measured at 11px / weight 500 and up to 500 non-empty cells
/// at 12px / weight 400. `max_width` defaults to 520 when it is missing or
/// non-finite.
pub fn measure_column_auto_fit_width<F>(
    header: &str,
    values: &[&str],
    max_width: Option<f32>,
    mut measure_text: F,
) -> f32
where
    F: FnMut(&str, f32, u16) -> f32,
{
    let effective_max = max_width
        .filter(|width| width.is_finite())
        .unwrap_or(520.0)
        .max(0.0);
    let header_width = measure_text(header, 11.0, 500);
    let mut widest = (if header_width.is_finite() {
        header_width.max(0.0)
    } else {
        0.0
    }) + 18.0;
    for value in values.iter().take(500) {
        if value.is_empty() {
            continue;
        }
        let width = measure_text(value, 12.0, 400);
        if width.is_finite() && width > widest {
            widest = width;
        }
    }
    let padded = widest.ceil() + 26.0;
    padded.min(effective_max)
}

fn estimate_text_width_fallback(text: &str) -> f64 {
    let mut width = 0.0;
    for ch in text.chars() {
        let code = ch as u32;
        width += if code > 0x2e80 { 12.0 } else { 7.2 };
    }
    width
}

pub fn measure_column_auto_fit_width_fallback(
    values: &[impl AsRef<str>],
    header_label: &str,
    min_width: u32,
    max_width: u32,
) -> u32 {
    let mut widest = estimate_text_width_fallback(header_label) + 18.0;
    let sample_limit = values.len().min(500);
    for value in values.iter().take(sample_limit) {
        let value = value.as_ref();
        if !value.is_empty() {
            let width = estimate_text_width_fallback(value);
            if width > widest {
                widest = width;
            }
        }
    }
    let padded = widest.ceil() as u32 + 26;
    padded.clamp(min_width, min_width.max(max_width))
}

pub fn compute_selection_sort_ids<T>(
    ordered_items: &[T],
    get_id: impl Fn(&T) -> i64,
    selected_ids: &HashSet<i64>,
    mut comparator: impl FnMut(&T, &T) -> std::cmp::Ordering,
) -> Vec<i64> {
    let mut slot_indices = Vec::new();
    let mut selected_indexes = Vec::new();
    let mut result = Vec::with_capacity(ordered_items.len());
    for (index, item) in ordered_items.iter().enumerate() {
        let id = get_id(item);
        result.push(id);
        if selected_ids.contains(&id) {
            slot_indices.push(index);
            selected_indexes.push(index);
        }
    }
    if selected_indexes.len() < 2 {
        return result;
    }
    let mut sorted = selected_indexes;
    sorted.sort_by(|&a, &b| comparator(&ordered_items[a], &ordered_items[b]));
    for (slot, sorted_index) in slot_indices.into_iter().zip(sorted) {
        result[slot] = get_id(&ordered_items[sorted_index]);
    }
    result
}

#[cfg(test)]
mod sizing_boundary_tests {
    use super::*;

    #[test]
    fn column_weights_round_like_javascript_at_half_boundaries() {
        let just_below_half = 0.5_f64.next_down();

        let widths = compute_auto_sized_column_widths(
            &[ColumnId::Title, ColumnId::Artist],
            1000.0,
            &HashMap::from([(ColumnId::Title, just_below_half), (ColumnId::Artist, 2.0)]),
        );
        let minimum = column_meta(ColumnId::Title).min_width;
        assert_eq!(widths[&ColumnId::Title], minimum);
        assert_eq!(widths[&ColumnId::Artist], 1000 - minimum);
    }

    #[test]
    fn large_column_inputs_divide_by_proportion_and_saturate_at_u32_max() {
        let columns = [ColumnId::Title, ColumnId::Artist];
        for weight in [1e30, f64::MAX] {
            let weights = HashMap::from([(ColumnId::Title, weight), (ColumnId::Artist, weight)]);
            let balanced = compute_auto_sized_column_widths(&columns, 1000.0, &weights);
            assert_eq!(balanced[&ColumnId::Title], 500);
            assert_eq!(balanced[&ColumnId::Artist], 500);
            let oversized = compute_auto_sized_column_widths(&columns, 1e20, &weights);
            assert_eq!(oversized[&ColumnId::Title], u32::MAX);
            assert_eq!(oversized[&ColumnId::Artist], u32::MAX);
        }
    }
}

pub fn find_next_type_find_index(
    labels: &[impl AsRef<str>],
    query: &str,
    focused_index: i64,
    all_same_char: bool,
) -> i64 {
    let len = labels.len() as i64;
    let trimmed = query
        .trim_start_matches(is_ecmascript_whitespace)
        .to_lowercase();
    if len == 0 || trimmed.is_empty() {
        return -1;
    }
    let texts: Vec<String> = labels
        .iter()
        .map(|label| {
            label
                .as_ref()
                .trim_start_matches(is_ecmascript_whitespace)
                .to_lowercase()
        })
        .collect();
    let raw_lower: Vec<String> = labels
        .iter()
        .map(|label| label.as_ref().to_lowercase())
        .collect();

    if all_same_char {
        let first_unit = trimmed.encode_utf16().next();
        let start = if focused_index >= 0 && focused_index < len {
            (focused_index + 1) % len
        } else {
            0
        };
        for offset in 0..len {
            let idx = (start + offset) % len;
            if texts[idx as usize].encode_utf16().next() == first_unit {
                return idx;
            }
        }
        return -1;
    }

    let start = if focused_index >= 0 && focused_index < len {
        focused_index
    } else {
        0
    };
    for offset in 0..len {
        let idx = (start + offset) % len;
        if texts[idx as usize].starts_with(&trimmed) {
            return idx;
        }
    }
    for offset in 0..len {
        let idx = (start + offset) % len;
        if raw_lower[idx as usize].contains(&trimmed) {
            return idx;
        }
    }
    -1
}

#[cfg(test)]
mod parity_tests {
    use super::*;

    #[test]
    fn duplicate_columns_count_toward_the_minimum_width_before_distribution() {
        let widths = compute_auto_sized_column_widths(
            &[ColumnId::Cover, ColumnId::Title, ColumnId::Title],
            230.0,
            &HashMap::new(),
        );
        assert_eq!(
            widths,
            HashMap::from([(ColumnId::Cover, 36), (ColumnId::Title, 100)])
        );
    }

    #[test]
    fn type_find_cycles_on_the_first_utf16_unit_and_trims_bom() {
        assert_eq!(
            find_next_type_find_index(&["\u{feff}😄"], "😀😀", -1, true),
            0
        );
        assert_eq!(
            find_next_type_find_index(&["\u{0085}abc", "abc"], "abc", -1, false),
            1
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_order_and_dedupes() {
        let custom = [
            ColumnId::Duration,
            ColumnId::Title,
            ColumnId::Artist,
            ColumnId::Title,
            ColumnId::Bitrate,
        ];
        assert_eq!(
            normalize_visible_columns(&custom),
            vec![
                ColumnId::Duration,
                ColumnId::Title,
                ColumnId::Artist,
                ColumnId::Bitrate
            ]
        );
        assert_eq!(normalize_visible_columns(&[]), CORE_COLUMN_IDS.to_vec());
    }

    #[test]
    fn muldiv_widths_honor_min_and_exact_sum() {
        let columns = [
            ColumnId::Cover,
            ColumnId::Title,
            ColumnId::Artist,
            ColumnId::Duration,
        ];
        let widths = compute_auto_sized_column_widths(&columns, 800.0, &HashMap::new());
        let sum: u32 = widths.values().copied().sum();
        assert_eq!(sum, 800);
        for col in columns {
            assert!(widths[&col] >= column_meta(col).min_width);
        }
        let mut custom = HashMap::new();
        custom.insert(ColumnId::Title, 60.0);
        custom.insert(ColumnId::Artist, 20.0);
        let custom_widths = compute_auto_sized_column_widths(&columns, 1000.0, &custom);
        assert!(custom_widths[&ColumnId::Title] > custom_widths[&ColumnId::Artist]);
        assert_eq!(custom_widths.values().copied().sum::<u32>(), 1000);
        for width in [100.0, f64::NAN, f64::NEG_INFINITY] {
            let cramped = compute_auto_sized_column_widths(&columns, width, &HashMap::new());
            for col in columns {
                assert_eq!(cramped[&col], column_meta(col).min_width);
            }
        }
    }

    #[test]
    fn duplicate_columns_keep_exact_sum_and_min_width() {
        let duplicated = [ColumnId::Title, ColumnId::Artist, ColumnId::Title];
        let unique = [ColumnId::Title, ColumnId::Artist];
        let normal = compute_auto_sized_column_widths(&duplicated, 400.0, &HashMap::new());
        let expected = compute_auto_sized_column_widths(&unique, 400.0, &HashMap::new());
        assert_eq!(normal, expected);
        assert_eq!(normal.values().copied().sum::<u32>(), 400);
        assert!(normal[&ColumnId::Title] >= column_meta(ColumnId::Title).min_width);
        assert!(normal[&ColumnId::Artist] >= column_meta(ColumnId::Artist).min_width);

        let first_occurrence = [ColumnId::Artist, ColumnId::Title, ColumnId::Artist];
        let artist_first =
            compute_auto_sized_column_widths(&first_occurrence, 500.0, &HashMap::new());
        let ordered = compute_auto_sized_column_widths(
            &[ColumnId::Artist, ColumnId::Title],
            500.0,
            &HashMap::new(),
        );
        let reversed = compute_auto_sized_column_widths(
            &[ColumnId::Title, ColumnId::Artist],
            500.0,
            &HashMap::new(),
        );
        assert_eq!(artist_first, ordered);
        assert_ne!(artist_first, reversed);
        assert_eq!(artist_first.values().copied().sum::<u32>(), 500);

        let cramped = compute_auto_sized_column_widths(&duplicated, 120.0, &HashMap::new());
        assert_eq!(cramped.len(), 2);
        assert_eq!(
            cramped[&ColumnId::Title],
            column_meta(ColumnId::Title).min_width
        );
        assert_eq!(
            cramped[&ColumnId::Artist],
            column_meta(ColumnId::Artist).min_width
        );
    }

    #[test]
    fn measure_column_auto_fit_width_matches_font_sample_and_cap() {
        let mut calls = Vec::new();
        let width = measure_column_auto_fit_width(
            "Title",
            &["", "Cell", "Wider"],
            Some(520.0),
            |text, size, weight| {
                calls.push((text.to_owned(), size, weight));
                match text {
                    "Title" => 40.2,
                    "Cell" => 30.0,
                    "Wider" => 80.4,
                    other => panic!("unexpected {other}"),
                }
            },
        );
        assert_eq!(
            calls,
            vec![
                ("Title".to_owned(), 11.0, 500),
                ("Cell".to_owned(), 12.0, 400),
                ("Wider".to_owned(), 12.0, 400),
            ]
        );
        assert_eq!(width, 80.4_f32.ceil() + 26.0);

        let mut cell_calls = 0usize;
        let capped =
            measure_column_auto_fit_width("H", &["bad", "ok"], None, |text, size, weight| {
                if text == "H" {
                    assert_eq!((size, weight), (11.0, 500));
                    f32::NAN
                } else {
                    cell_calls += 1;
                    assert_eq!((size, weight), (12.0, 400));
                    if text == "bad" { f32::INFINITY } else { 10.0 }
                }
            });
        assert_eq!(cell_calls, 2);
        assert_eq!(capped, (18.0_f32).ceil() + 26.0);

        let many: Vec<&str> = std::iter::repeat_n("row", 600).collect();
        let mut sampled = 0usize;
        let default_cap = measure_column_auto_fit_width("Header", &many, None, |text, _, _| {
            if text != "Header" {
                sampled += 1;
            }
            2_000.0
        });
        assert_eq!(sampled, 500);
        assert_eq!(default_cap, 520.0);

        let explicit =
            measure_column_auto_fit_width("Header", &["long"], Some(80.0), |_, _, _| 400.0);
        assert_eq!(explicit, 80.0);
        let non_finite_max =
            measure_column_auto_fit_width("Header", &["long"], Some(f32::NAN), |_, _, _| 2_000.0);
        assert_eq!(non_finite_max, 520.0);
    }

    #[test]
    fn auto_fit_stays_inside_min_and_max() {
        let short_width = measure_column_auto_fit_width_fallback(&["A", "B"], "Title", 100, 520);
        assert!(short_width >= 100);
        let long_string = "X".repeat(200);
        let capped = measure_column_auto_fit_width_fallback(&[&long_string], "Title", 100, 420);
        assert_eq!(capped, 420);
    }

    #[test]
    fn selection_sort_only_reorders_selected_slots() {
        let rows = [
            (10, "Delta"),
            (20, "Zulu"),
            (30, "Beta"),
            (40, "Alpha"),
            (50, "Echo"),
        ];
        let selected = HashSet::from([20, 40]);
        let sorted = compute_selection_sort_ids(&rows, |row| row.0, &selected, |a, b| a.1.cmp(b.1));
        assert_eq!(sorted, vec![10, 40, 30, 20, 50]);
        let unchanged = compute_selection_sort_ids(
            &rows,
            |row| row.0,
            &HashSet::from([20]),
            |a, b| a.1.cmp(b.1),
        );
        assert_eq!(unchanged, vec![10, 20, 30, 40, 50]);
    }

    #[test]
    fn type_find_prefix_and_cycle() {
        let labels = [
            "Afterglow",
            "Blue in Green",
            "So What",
            "Spain",
            "Stella by Starlight",
        ];
        assert_eq!(find_next_type_find_index(&labels, "sp", 0, false), 3);
        assert_eq!(find_next_type_find_index(&labels, "ss", 2, true), 3);
        assert_eq!(find_next_type_find_index(&labels, "sss", 3, true), 4);
        assert_eq!(find_next_type_find_index(&labels, "ssss", 4, true), 2);
        assert_eq!(find_next_type_find_index(&labels, "", 0, false), -1);
        assert_eq!(find_next_type_find_index(&labels, "zzz", 0, false), -1);
    }
}
