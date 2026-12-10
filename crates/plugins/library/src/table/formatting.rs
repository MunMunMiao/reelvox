use std::collections::HashMap;

use rv_core::{ColumnId, Locale, TrackRow, format_tracks_tsv_with};
use rv_i18n::t;
use rv_ui_kit::format::{
    format_bytes, format_codec_label, format_duration, write_compact_audio_spec,
};

const EM_DASH: &str = "—";

fn blank(value: Option<&str>) -> bool {
    value.unwrap_or("").trim().is_empty()
}

fn text_or_dash(value: Option<&str>) -> String {
    match value {
        Some(text) if !text.is_empty() => text.to_owned(),
        _ => EM_DASH.to_owned(),
    }
}

fn added_at_slice(added_at: &str) -> &str {
    let trimmed = added_at.trim();
    if trimmed.is_empty() {
        return EM_DASH;
    }
    if let Some((idx, _)) = trimmed.char_indices().nth(10) {
        &trimmed[..idx]
    } else {
        trimmed
    }
}

#[derive(Debug, Clone)]
pub(super) struct CachedRowDisplay {
    pub(super) cover: String,
    pub(super) title: String,
    pub(super) artist: String,
    pub(super) album: String,
    pub(super) format: String,
    pub(super) duration: String,
    pub(super) genre: String,
    pub(super) year: String,
    pub(super) track_no: String,
    pub(super) disc_no: String,
    pub(super) album_artist: String,
    pub(super) sample_spec: String,
    pub(super) bitrate: String,
    pub(super) size: String,
    pub(super) path: String,
    pub(super) added_at: String,
}

impl CachedRowDisplay {
    pub(super) fn from_row(locale: Locale, row: &TrackRow) -> Self {
        let untitled = t(locale, "library.table.untitled");
        let title = row
            .title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map_or_else(|| untitled.to_owned(), str::to_owned);

        let artist = if blank(row.artist.as_deref()) {
            t(locale, "library.table.unknownArtist").to_owned()
        } else {
            row.artist.clone().unwrap_or_default()
        };

        let album = if blank(row.album.as_deref()) {
            t(locale, "library.table.unknownAlbum").to_owned()
        } else {
            row.album.clone().unwrap_or_default()
        };

        let codec_label = format_codec_label(&row.container, &row.codec, row.cue_path.is_some());
        let mut spec = String::new();
        let spec_present = write_compact_audio_spec(
            &mut spec,
            &codec_label,
            row.bit_depth,
            row.sample_rate,
            row.bitrate,
        );
        if !spec_present {
            spec = EM_DASH.to_owned();
        }

        Self {
            cover: String::new(),
            title,
            artist,
            album,
            format: codec_label,
            duration: format_duration(row.duration_ms),
            genre: text_or_dash(row.genre.as_deref()),
            year: row
                .year
                .map(|y| y.to_string())
                .unwrap_or_else(|| EM_DASH.to_owned()),
            track_no: row
                .track_no
                .map(|n| match row.track_total {
                    Some(total) if total > 0 => format!("{n}/{total}"),
                    _ => n.to_string(),
                })
                .unwrap_or_else(|| EM_DASH.to_owned()),
            disc_no: row
                .disc_no
                .map(|n| match row.disc_total {
                    Some(total) if total > 0 => format!("{n}/{total}"),
                    _ => n.to_string(),
                })
                .unwrap_or_else(|| EM_DASH.to_owned()),
            album_artist: text_or_dash(row.album_artist.as_deref()),
            sample_spec: spec,
            bitrate: row
                .bitrate
                .filter(|b| *b > 0)
                .map(|b| format!("{b}k"))
                .unwrap_or_else(|| EM_DASH.to_owned()),
            size: format_bytes(row.size_bytes),
            path: row.path.clone(),
            added_at: added_at_slice(&row.added_at).to_owned(),
        }
    }

    pub(super) fn get(&self, col: ColumnId) -> &str {
        match col {
            ColumnId::Cover => &self.cover,
            ColumnId::Title => &self.title,
            ColumnId::Artist => &self.artist,
            ColumnId::Album => &self.album,
            ColumnId::Format => &self.format,
            ColumnId::Duration => &self.duration,
            ColumnId::Genre => &self.genre,
            ColumnId::Year => &self.year,
            ColumnId::TrackNo => &self.track_no,
            ColumnId::DiscNo => &self.disc_no,
            ColumnId::AlbumArtist => &self.album_artist,
            ColumnId::SampleSpec => &self.sample_spec,
            ColumnId::Bitrate => &self.bitrate,
            ColumnId::Size => &self.size,
            ColumnId::Path => &self.path,
            ColumnId::AddedAt => &self.added_at,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct RowDisplayCache {
    revision: u64,
    locale: Option<Locale>,
    rows: HashMap<i64, CachedRowDisplay>,
}

impl RowDisplayCache {
    pub(super) fn ensure(&mut self, revision: u64, locale: Locale) {
        if self.revision != revision || self.locale != Some(locale) {
            self.revision = revision;
            self.locale = Some(locale);
            self.rows.clear();
        }
    }

    pub(super) fn get_or_build(&mut self, locale: Locale, row: &TrackRow) -> &CachedRowDisplay {
        self.rows
            .entry(row.id)
            .or_insert_with(|| CachedRowDisplay::from_row(locale, row))
    }
}

pub(crate) fn cell_text(locale: Locale, row: &TrackRow, col: ColumnId) -> String {
    CachedRowDisplay::from_row(locale, row).get(col).to_owned()
}

pub fn format_tracks_tsv_localized(
    locale: Locale,
    rows: &[TrackRow],
    visible_columns: &[ColumnId],
) -> String {
    format_tracks_tsv_with(rows, visible_columns, |row, col| {
        cell_text(locale, row, col)
    })
}
