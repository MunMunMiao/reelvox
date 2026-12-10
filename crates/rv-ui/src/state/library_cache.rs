//! Cached row-index and selection-set views for [`WorkbenchState`].

use super::*;

impl WorkbenchState {
    pub fn tracks_revision(&self) -> u64 {
        self.tracks_revision
    }

    pub fn track_row_ids(&self) -> &Arc<[i64]> {
        &self.track_row_ids
    }

    pub fn track_index_by_id(&self, track_id: i64) -> Option<usize> {
        self.track_row_index.get(&track_id).copied()
    }

    pub fn track_by_id(&self, track_id: i64) -> Option<&TrackRow> {
        self.track_index_by_id(track_id)
            .and_then(|idx| self.tracks_page.rows.get(idx))
    }

    pub fn selection_revision(&self) -> u64 {
        self.selection_revision
    }

    pub fn selected_track_id_set(&self) -> &Arc<I64Set> {
        &self.selected_track_id_set
    }

    /// Installs a page whose id list and index were built off the GPUI thread. The page it
    /// replaces (up to 100k rows) is dropped on the background executor.
    pub(super) fn install_tracks_page(&mut self, prepared: PreparedPage, cx: &mut Context<Self>) {
        let PreparedPage { page, ids, index } = prepared;
        let titles: HashMap<i64, String> = page
            .rows
            .iter()
            .filter_map(|row| {
                row.title
                    .as_deref()
                    .filter(|title| !title.trim().is_empty())
                    .map(|title| (row.id, title.to_owned()))
            })
            .collect();
        if *self.plugin_services.track_titles.read(cx) != titles {
            self.plugin_services.track_titles.update(cx, |existing, _| {
                *existing = titles;
            });
        }
        let previous = std::mem::replace(&mut self.tracks_page, page);
        self.track_row_ids = ids;
        self.track_row_index = index;
        self.tracks_revision = self.tracks_revision.wrapping_add(1);
        if previous.rows.len() > 1_000 {
            cx.background_spawn(async move { drop(previous) }).detach();
        }
    }

    pub(super) fn clear_tracks_page_state(&mut self, cx: &mut Context<Self>) {
        if !self.plugin_services.track_titles.read(cx).is_empty() {
            self.plugin_services
                .track_titles
                .update(cx, |titles, _| titles.clear());
        }
        self.install_tracks_page(
            PreparedPage::new(LibraryPage {
                rows: Vec::new(),
                total: 0,
            }),
            cx,
        );
    }

    /// Replaces the selection wholesale: one set build, sized to the new selection.
    pub(super) fn replace_selection(&mut self, ids: Vec<i64>) {
        if ids.is_empty() && self.selected_track_ids.is_empty() {
            return;
        }
        self.selection_revision = self.selection_revision.wrapping_add(1);
        let mut set = i64_set_with_capacity(ids.len());
        set.extend(ids.iter().copied());
        self.selected_track_ids = Arc::from(ids);
        self.selected_track_id_set = Arc::new(set);
    }

    /// Toggles one id. The set is updated in place (copy-on-write only while a view still holds
    /// the previous snapshot) and the ordered list is rebuilt in a single pass.
    pub(super) fn toggle_selected_id(&mut self, track_id: i64) {
        self.selection_revision = self.selection_revision.wrapping_add(1);
        let set = Arc::make_mut(&mut self.selected_track_id_set);
        if set.remove(&track_id) {
            self.selected_track_ids = self
                .selected_track_ids
                .iter()
                .copied()
                .filter(|id| *id != track_id)
                .collect();
        } else {
            set.insert(track_id);
            let mut ids = Vec::with_capacity(self.selected_track_ids.len() + 1);
            ids.extend_from_slice(&self.selected_track_ids);
            ids.push(track_id);
            self.selected_track_ids = Arc::from(ids);
        }
    }
}
