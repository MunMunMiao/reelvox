//! Pure track-table sort transitions, column width clamping/auto-sizing, and TSV formatting.

use crate::columns::{column_meta, compute_auto_sized_column_widths};
use crate::ids::{ColumnId, SortDir, SortField};
use crate::library::{SortSpec, TrackRow};
use std::collections::{BTreeMap, HashMap};

/// Maximum number of secondary `then_by` sort keys supported by the table & repository.
pub const MAX_SECONDARY_SORTS: usize = 3;

/// Maximum manual column width in logical pixels.
pub const MAX_COLUMN_WIDTH: i64 = 2000;

const MIN_AUTO_TABLE_WIDTH: f64 = 320.0;

/// Plain header click cycling (`Asc -> Desc -> WorklistPosition`), discarding secondary keys.
pub fn plain_sort_replacing_secondary(
    current: Option<SortSpec>,
    field: SortField,
) -> Option<SortSpec> {
    match current {
        Some(spec) if spec.field == field && spec.dir == SortDir::Asc => Some(SortSpec {
            field,
            dir: SortDir::Desc,
        }),
        Some(spec) if spec.field == field && spec.dir == SortDir::Desc => Some(SortSpec {
            field: SortField::WorklistPosition,
            dir: SortDir::Asc,
        }),
        _ => Some(SortSpec {
            field,
            dir: SortDir::Asc,
        }),
    }
}

/// Shift+click multi-column sort transition, keeping at most [`MAX_SECONDARY_SORTS`] secondary keys.
pub fn shift_secondary_sort(
    primary: Option<SortSpec>,
    secondary: &[SortSpec],
    field: SortField,
) -> (Option<SortSpec>, Vec<SortSpec>) {
    let manual = matches!(
        primary,
        None | Some(SortSpec {
            field: SortField::WorklistPosition,
            ..
        })
    );
    if manual {
        let mut next_secondary = secondary.to_vec();
        next_secondary.retain(|spec| spec.field != field);
        return (
            Some(SortSpec {
                field,
                dir: SortDir::Asc,
            }),
            next_secondary,
        );
    }

    if let Some(mut primary_spec) = primary
        && primary_spec.field == field
    {
        primary_spec.dir = flip_dir(primary_spec.dir);
        return (Some(primary_spec), secondary.to_vec());
    }

    let mut next_secondary = secondary.to_vec();
    if let Some(existing) = next_secondary.iter_mut().find(|spec| spec.field == field) {
        if existing.dir == SortDir::Asc {
            existing.dir = SortDir::Desc;
        } else {
            next_secondary.retain(|spec| spec.field != field);
        }
    } else {
        while next_secondary.len() >= MAX_SECONDARY_SORTS {
            next_secondary.remove(0);
        }
        next_secondary.push(SortSpec {
            field,
            dir: SortDir::Asc,
        });
    }
    (primary, next_secondary)
}

const fn flip_dir(dir: SortDir) -> SortDir {
    match dir {
        SortDir::Asc => SortDir::Desc,
        SortDir::Desc => SortDir::Asc,
    }
}

/// Clamps a column width to `[column_meta(column).min_width, MAX_COLUMN_WIDTH]`.
pub fn clamp_column_width(column: ColumnId, width: i64) -> i64 {
    let min_width = i64::from(column_meta(column).min_width);
    width.clamp(min_width, MAX_COLUMN_WIDTH)
}

/// Resolves column widths in either auto-weighted or manual mode.
pub fn resolve_auto_column_widths(
    columns: &[ColumnId],
    auto: bool,
    available_width: f64,
    weights: &HashMap<ColumnId, f64>,
    manual: &BTreeMap<String, i64>,
) -> Vec<(ColumnId, i64)> {
    if auto {
        let container_width = if available_width.is_finite() {
            available_width.max(MIN_AUTO_TABLE_WIDTH)
        } else {
            MIN_AUTO_TABLE_WIDTH
        };
        let sized = compute_auto_sized_column_widths(columns, container_width, weights);
        return columns
            .iter()
            .copied()
            .map(|column| {
                let fallback = column_meta(column).default_width;
                let width = sized.get(&column).copied().unwrap_or(fallback);
                (column, i64::from(width))
            })
            .collect();
    }

    columns
        .iter()
        .copied()
        .map(|column| {
            let fallback = i64::from(column_meta(column).default_width);
            let width = manual.get(column.as_str()).copied().unwrap_or(fallback);
            (column, clamp_column_width(column, width))
        })
        .collect()
}

/// Formats `rows` as tab-separated values across `columns` using a caller-provided cell formatter.
pub fn format_tracks_tsv_with<F>(
    rows: &[TrackRow],
    columns: &[ColumnId],
    mut format_cell: F,
) -> String
where
    F: FnMut(&TrackRow, ColumnId) -> String,
{
    let mut out = String::new();
    for (row_idx, row) in rows.iter().enumerate() {
        if row_idx > 0 {
            out.push('\n');
        }
        for (col_idx, &column) in columns.iter().enumerate() {
            if col_idx > 0 {
                out.push('\t');
            }
            let cell = format_cell(row, column);
            for ch in cell.chars() {
                if matches!(ch, '\t' | '\n' | '\r') {
                    out.push(' ');
                } else {
                    out.push(ch);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_row(id: i64, title: Option<&str>) -> TrackRow {
        TrackRow {
            id,
            title: title.map(str::to_owned),
            artist: Some("Artist".to_owned()),
            album: Some("Album".to_owned()),
            album_artist: None,
            codec: "flac".to_owned(),
            container: "flac".to_owned(),
            duration_ms: 125_000,
            bitrate: Some(900),
            sample_rate: Some(96_000),
            bit_depth: Some(24),
            channels: Some(2),
            genre: None,
            has_cover: true,
            cover_hash: None,
            missing: false,
            scan_error: false,
            year: Some(2024),
            track_no: Some(1),
            track_total: None,
            disc_no: None,
            disc_total: None,
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size_bytes: 1536,
            mtime: 0,
            added_at: "2026-12-08T10:00:00Z".to_owned(),
            writable: true,
            path: "/music/track.flac".to_owned(),
        }
    }

    #[test]
    fn sort_transitions_and_width_clamping_match_table_rules() {
        let asc = plain_sort_replacing_secondary(None, SortField::Title);
        assert_eq!(
            asc,
            Some(SortSpec {
                field: SortField::Title,
                dir: SortDir::Asc
            })
        );
        let desc = plain_sort_replacing_secondary(asc, SortField::Title);
        assert_eq!(
            desc,
            Some(SortSpec {
                field: SortField::Title,
                dir: SortDir::Desc
            })
        );
        let reset = plain_sort_replacing_secondary(desc, SortField::Title);
        assert_eq!(
            reset,
            Some(SortSpec {
                field: SortField::WorklistPosition,
                dir: SortDir::Asc
            })
        );

        let (primary, secondary) = shift_secondary_sort(asc, &[], SortField::Artist);
        assert_eq!(primary, asc);
        assert_eq!(
            secondary,
            vec![SortSpec {
                field: SortField::Artist,
                dir: SortDir::Asc
            }]
        );

        assert_eq!(clamp_column_width(ColumnId::Cover, 0), 36);
        assert_eq!(clamp_column_width(ColumnId::Title, 4000), 2000);

        let widths = resolve_auto_column_widths(
            &[ColumnId::Title, ColumnId::Artist],
            true,
            800.0,
            &HashMap::new(),
            &BTreeMap::new(),
        );
        assert_eq!(widths.iter().map(|(_, w)| *w).sum::<i64>(), 800);
    }

    #[test]
    fn shift_secondary_sort_flips_removes_and_caps_at_max_secondary_sorts() {
        let mut primary = None;
        let mut secondary = Vec::new();
        for field in [
            SortField::Title,
            SortField::Artist,
            SortField::Album,
            SortField::Year,
            SortField::Path,
        ] {
            (primary, secondary) = shift_secondary_sort(primary, &secondary, field);
        }
        assert_eq!(
            primary,
            Some(SortSpec {
                field: SortField::Title,
                dir: SortDir::Asc
            })
        );
        assert_eq!(
            secondary,
            vec![
                SortSpec {
                    field: SortField::Album,
                    dir: SortDir::Asc
                },
                SortSpec {
                    field: SortField::Year,
                    dir: SortDir::Asc
                },
                SortSpec {
                    field: SortField::Path,
                    dir: SortDir::Asc
                },
            ]
        );

        // Shift-clicking primary flips its direction.
        (primary, secondary) = shift_secondary_sort(primary, &secondary, SortField::Title);
        assert_eq!(primary.map(|s| s.dir), Some(SortDir::Desc));
        assert_eq!(secondary.len(), MAX_SECONDARY_SORTS);

        // Shift-clicking a secondary key cycles Asc -> Desc -> removed.
        (primary, secondary) = shift_secondary_sort(primary, &secondary, SortField::Year);
        assert_eq!(secondary[1].dir, SortDir::Desc);
        (_, secondary) = shift_secondary_sort(primary, &secondary, SortField::Year);
        assert_eq!(secondary.len(), 2);
        assert!(secondary.iter().all(|s| s.field != SortField::Year));
    }

    #[test]
    fn resolve_auto_column_widths_supports_manual_mode_and_defaults() {
        let mut manual = BTreeMap::new();
        manual.insert("cover".to_owned(), 10);
        let widths = resolve_auto_column_widths(
            &[ColumnId::Cover, ColumnId::Format],
            false,
            800.0,
            &HashMap::new(),
            &manual,
        );
        assert_eq!(widths, vec![(ColumnId::Cover, 36), (ColumnId::Format, 82)]);
    }

    #[test]
    fn format_tracks_tsv_with_escapes_delimiters_and_joins_rows() {
        let rows = [
            sample_row(1, Some("Menu\tOne\r\nLine")),
            sample_row(2, None),
        ];
        let tsv =
            format_tracks_tsv_with(
                &rows,
                &[ColumnId::Title, ColumnId::Path],
                |row, col| match col {
                    ColumnId::Title => row.title.clone().unwrap_or_else(|| "Untitled".to_owned()),
                    ColumnId::Path => row.path.clone(),
                    _ => String::new(),
                },
            );
        assert_eq!(
            tsv,
            "Menu One  Line\t/music/track.flac\nUntitled\t/music/track.flac"
        );
        assert_eq!(
            format_tracks_tsv_with(&[], &[ColumnId::Title], |_, _| String::new()),
            ""
        );
    }
}
