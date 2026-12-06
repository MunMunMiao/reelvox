//! Library query, search, filter, sort, and column state.

use super::*;

impl WorkbenchState {
    pub fn query(&self) -> &LibraryQuery {
        &self.query
    }

    pub fn set_query(&mut self, query: LibraryQuery, cx: &mut Context<Self>) {
        self.query = query;
        self.reload_tracks(cx);
    }

    pub fn tracks_page(&self) -> &LibraryPage {
        &self.tracks_page
    }

    pub fn tracks_error(&self) -> Option<&str> {
        self.tracks_error.as_deref()
    }

    pub fn tracks_loading(&self) -> bool {
        self.tracks_loading
    }

    pub fn view_counts(&self) -> ViewCounts {
        self.view_counts
    }

    pub fn overview(&self) -> &Overview {
        &self.overview
    }

    pub fn library_roots(&self) -> &[LibraryRootRow] {
        &self.library_roots
    }

    pub fn search_text(&self) -> Option<&str> {
        self.query.text.as_deref()
    }

    pub fn search_uses_fts(&self) -> bool {
        self.query
            .text
            .as_ref()
            .is_some_and(|text| text.chars().count() >= FTS_MIN_CHARS)
    }

    pub fn set_search_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            if self.query.text.take().is_some() {
                self.reload_tracks(cx);
            } else {
                cx.notify();
            }
            return;
        }
        let next = Some(trimmed.to_owned());
        if self.query.text == next {
            cx.notify();
            return;
        }
        self.query.text = next;
        self.reload_tracks(cx);
    }

    pub fn set_view(&mut self, view: LibraryView, cx: &mut Context<Self>) {
        self.query.view = Some(view);
        self.reload_tracks(cx);
    }

    pub fn set_format_filter(&mut self, format: Option<String>, cx: &mut Context<Self>) {
        self.filters_mut().format = format
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty());
        self.reload_tracks(cx);
    }

    pub fn set_has_cover_filter(&mut self, has_cover: Option<bool>, cx: &mut Context<Self>) {
        self.filters_mut().has_cover = has_cover;
        self.reload_tracks(cx);
    }

    pub fn set_year_range_filter(
        &mut self,
        min_year: Option<i64>,
        max_year: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let filters = self.filters_mut();
        filters.min_year = min_year;
        filters.max_year = max_year;
        self.reload_tracks(cx);
    }

    pub fn set_attention_filter(
        &mut self,
        reasons: Option<Vec<AttentionReason>>,
        cx: &mut Context<Self>,
    ) {
        self.filters_mut().attention = reasons.filter(|reasons| !reasons.is_empty());
        self.reload_tracks(cx);
    }

    pub fn toggle_attention_reason(&mut self, reason: AttentionReason, cx: &mut Context<Self>) {
        let mut reasons = self
            .query
            .filters
            .as_ref()
            .and_then(|filters| filters.attention.clone())
            .unwrap_or_default();
        if let Some(index) = reasons.iter().position(|item| *item == reason) {
            reasons.remove(index);
        } else {
            reasons.push(reason);
        }
        self.set_attention_filter(Some(reasons), cx);
    }

    pub fn set_sort(&mut self, field: SortField, dir: SortDir, cx: &mut Context<Self>) {
        self.query.sort = Some(SortSpec { field, dir });
        self.reload_tracks(cx);
    }

    pub fn toggle_sort_field(&mut self, field: SortField, cx: &mut Context<Self>) {
        let (field, dir) = if field == SortField::WorklistPosition {
            (SortField::WorklistPosition, SortDir::Asc)
        } else if self.query.sort
            == Some(SortSpec {
                field,
                dir: SortDir::Asc,
            })
        {
            (field, SortDir::Desc)
        } else if self.query.sort
            == Some(SortSpec {
                field,
                dir: SortDir::Desc,
            })
        {
            (SortField::WorklistPosition, SortDir::Asc)
        } else {
            (field, SortDir::Asc)
        };
        self.set_sort(field, dir, cx);
    }

    pub fn clear_filters(&mut self, cx: &mut Context<Self>) {
        self.query.text = None;
        self.query.filters = None;
        if self.command_center_mode == CommandCenterMode::Search {
            self.command_center_query.clear();
        }
        self.reload_tracks(cx);
    }

    fn filters_mut(&mut self) -> &mut LibraryFilters {
        self.query
            .filters
            .get_or_insert_with(LibraryFilters::default)
    }

    pub fn visible_columns(&self) -> &[ColumnId] {
        &self.settings.library.columns
    }

    pub fn toggle_column(&mut self, column: ColumnId, cx: &mut Context<Self>) {
        let mut columns = self.settings.library.columns.clone();
        if let Some(index) = columns.iter().position(|item| *item == column) {
            if columns.len() <= 1 {
                self.push_toast(
                    self.t("library.columns.keepOne").to_owned(),
                    ToastTone::Warn,
                    cx,
                );
                return;
            }
            columns.remove(index);
        } else {
            columns.push(column);
        }
        self.set_visible_columns(columns, cx);
    }

    pub fn set_visible_columns(&mut self, columns: Vec<ColumnId>, cx: &mut Context<Self>) {
        let columns = rv_core::normalize_visible_columns(&columns);
        let mut library = self.settings.library.clone();
        library.columns = columns;
        self.write_patch(
            SettingsPatch {
                library: Some(Some(library)),
                ..SettingsPatch::default()
            },
            cx,
        );
    }

    pub fn reset_columns(&mut self, cx: &mut Context<Self>) {
        let library = rv_core::AppSettings::default().library;
        self.write_patch(
            SettingsPatch {
                library: Some(Some(library)),
                ..SettingsPatch::default()
            },
            cx,
        );
    }

    pub fn column_widths(&self) -> &std::collections::BTreeMap<String, i64> {
        &self.settings.library.column_widths
    }

    pub fn set_column_width(&mut self, column: ColumnId, width: i64, cx: &mut Context<Self>) {
        let min_width = i64::from(rv_core::column_meta(column).min_width);
        let mut library = self.settings.library.clone();
        library
            .column_widths
            .insert(column.as_str().to_owned(), width.max(min_width));
        self.write_patch(
            SettingsPatch {
                library: Some(Some(library)),
                ..SettingsPatch::default()
            },
            cx,
        );
    }

    pub fn auto_size_columns(&self) -> bool {
        self.settings.library.auto_size_columns
    }

    pub fn set_auto_size_columns(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let mut library = self.settings.library.clone();
        library.auto_size_columns = enabled;
        if enabled {
            let widths = self.computed_auto_widths();
            for (column, width) in widths {
                library
                    .column_widths
                    .insert(column.as_str().to_owned(), i64::from(width));
            }
        }
        self.write_patch(
            SettingsPatch {
                library: Some(Some(library)),
                ..SettingsPatch::default()
            },
            cx,
        );
    }

    pub fn column_weights(&self) -> &BTreeMap<String, i64> {
        &self.settings.library.column_weights
    }

    pub fn set_column_weight(&mut self, column: ColumnId, weight: i64, cx: &mut Context<Self>) {
        let mut weights = self.settings.library.column_weights.clone();
        weights.insert(column.as_str().to_owned(), weight);
        self.set_column_weights(weights, cx);
    }

    pub fn set_column_weights(
        &mut self,
        weights: std::collections::BTreeMap<String, i64>,
        cx: &mut Context<Self>,
    ) {
        let mut library = self.settings.library.clone();
        library.column_weights = weights;
        self.write_patch(
            SettingsPatch {
                library: Some(Some(library)),
                ..SettingsPatch::default()
            },
            cx,
        );
    }

    fn computed_auto_widths(&self) -> HashMap<ColumnId, u32> {
        let mut weights = HashMap::new();
        for (key, weight) in &self.settings.library.column_weights {
            if let Some(column) = ColumnId::ALL
                .into_iter()
                .find(|column| column.as_str() == key)
            {
                weights.insert(column, *weight as f64);
            }
        }
        rv_core::compute_auto_sized_column_widths(
            &self.settings.library.columns,
            self.viewport.0,
            &weights,
        )
    }
}
