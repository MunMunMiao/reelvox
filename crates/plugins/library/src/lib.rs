#![forbid(unsafe_code)]
//! Built-in worklist tabs and track library plugin (`"library"`).

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyView, App, AppContext, Context, Entity, IntoElement, ParentElement, Render, SharedString,
    Styled, Subscription, Window, div, px, size,
};
use rv_core::TabRecord;
use rv_i18n::t;
use rv_plugin_api::settings::SettingsPage;
use rv_plugin_api::{
    EntryManifest, Invocation, LaunchPlan, LauncherContribution, PluginCategory, PluginEntry,
    PluginHost, PluginModule, ReopenAction, SelectionScope, SettingsPageContribution,
    SettingsSearchContribution, SurfaceKind, encode_state,
};
use serde::{Deserialize, Serialize};

mod settings_page;
mod state;
mod table;
mod worklist_overflow;
mod worklist_tabs;

#[cfg(test)]
mod tests;

pub use settings_page::ColumnPresetsSettingsView;
pub use state::LibraryState;
pub use table::TrackTableView;
pub use table::formatting::format_tracks_tsv_localized;
pub use worklist_tabs::{TrackDragPayload, WorklistTabDragPayload, WorklistTabsBar};

use worklist_tabs::{ClearWorklistDialog, WorklistActionsMenu, WorklistColumnSettingsDialog};

/// Module & primary entry identifier for the built-in track library plugin.
pub const ID: &str = "library";
/// Deterministic singleton `run_id` for the main library canvas block.
pub const RUN_ID: &str = "main";
/// Settings page identifier for `播放列表 → 列预设`.
pub const SETTINGS_PAGE_PRESETS: &str = "presets";

const MIN_WIDTH_PX: f32 = 360.;
const MIN_HEIGHT_PX: f32 = 220.;
const DEFAULT_SPAN: (u16, u16) = (32, 28);
const TABS_BAR_HEIGHT_PX: f32 = rv_core::TABS_BAR_HEIGHT as f32;

const SETTINGS_PAGES: [SettingsPageContribution; 1] = [SettingsPageContribution {
    id: SETTINGS_PAGE_PRESETS,
    label_key: "settings.nav.columnPresets",
    icon: IconName::Columns3,
}];

/// Persisted tab state for `"library"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LibraryTabState {
    pub active_worklist_id: Option<i64>,
}

/// Test hooks and type re-exports for integration tests.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use crate::{
        ColumnPresetsSettingsView, ID, LibraryPluginView, LibraryState, LibraryTabState, RUN_ID,
        SETTINGS_PAGE_PRESETS, TrackDragPayload, TrackTableView, WorklistTabDragPayload,
        WorklistTabsBar, format_tracks_tsv_localized,
    };
}

/// Create the built-in library plugin module (`播放列表`).
pub fn module() -> Rc<dyn PluginModule> {
    Rc::new(LibraryPluginModule {
        entries: vec![Rc::new(LibraryEntry::new())],
    })
}

struct LibraryPluginModule {
    entries: Vec<Rc<dyn PluginEntry>>,
}

impl PluginModule for LibraryPluginModule {
    fn id(&self) -> &'static str {
        ID
    }

    fn name_key(&self) -> &'static str {
        "library.name"
    }

    fn entries(&self) -> &[Rc<dyn PluginEntry>] {
        &self.entries
    }

    fn settings_pages(&self) -> &[SettingsPageContribution] {
        &SETTINGS_PAGES
    }

    fn settings_page(
        &self,
        page_id: &str,
        host: PluginHost,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyView> {
        if page_id != SETTINGS_PAGE_PRESETS {
            return None;
        }
        let view = cx.new(|cx| ColumnPresetsSettingsView::new(host, window, cx));
        let focus = cx.focus_handle();
        Some(cx.new(|cx| SettingsPage::new(view, focus, cx)).into())
    }

    fn settings_search_entries(
        &self,
        host: &PluginHost,
        _views: &[(&'static str, AnyView)],
        cx: &App,
    ) -> Vec<SettingsSearchContribution> {
        let locale = host.services().locale(cx);
        let subtitle = Some(t(locale, "library.name").to_owned());
        host.services()
            .app(cx)
            .list_column_presets_blocking()
            .unwrap_or_default()
            .into_iter()
            .map(|preset| SettingsSearchContribution {
                page_id: SETTINGS_PAGE_PRESETS,
                item_id: preset.id.to_string(),
                title: preset.name,
                subtitle: subtitle.clone(),
                keywords: vec![
                    "column".to_owned(),
                    "preset".to_owned(),
                    "columns".to_owned(),
                    "列预设".to_owned(),
                ],
            })
            .collect()
    }
}

struct LibraryEntry(EntryManifest);

impl LibraryEntry {
    fn new() -> Self {
        Self(EntryManifest {
            id: ID,
            module_id: ID,
            name_key: "library.name",
            icon: IconName::Music,
            category: PluginCategory::View,
            selection: SelectionScope::Any,
            launcher: Some(LauncherContribution {
                run_id: RUN_ID,
                command_label_key: "library.open",
                keywords: &["library", "worklists", "tracks", "playlist"],
            }),
            surface: SurfaceKind::CanvasBlock {
                default_span: DEFAULT_SPAN,
            },
            min_size: size(px(MIN_WIDTH_PX), px(MIN_HEIGHT_PX)),
            menu_items: Vec::new(),
            commands: Vec::new(),
        })
    }
}

impl PluginEntry for LibraryEntry {
    fn manifest(&self) -> &EntryManifest {
        &self.0
    }

    fn create_view(
        &self,
        tab_id: SharedString,
        host: PluginHost,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        cx.new(|cx| LibraryPluginView::new(tab_id, host, window, cx))
            .into()
    }

    fn plan_default(&self, host: &PluginHost, cx: &mut App) -> Option<LaunchPlan> {
        Some(LaunchPlan {
            run_id: RUN_ID.to_owned(),
            state: encode_state(&LibraryTabState {
                active_worklist_id: host.services().active_worklist_id(cx),
            }),
            title: None,
        })
    }

    fn on_reopen(
        &self,
        _existing: &TabRecord,
        _command_id: Option<&str>,
        _invocation: Option<&Invocation>,
        _plan: &LaunchPlan,
        _host: &PluginHost,
        _cx: &mut App,
    ) -> ReopenAction {
        ReopenAction::Focus
    }
}

/// Unified `"library"` canvas block view stacking `WorklistTabsBar` above `TrackTableView`.
pub struct LibraryPluginView {
    host: PluginHost,
    state: Entity<LibraryState>,
    tabs_bar: Entity<WorklistTabsBar>,
    table_view: Entity<TrackTableView>,
    render_count_for_test: usize,
    _state_sub: Subscription,
}

impl std::fmt::Debug for LibraryPluginView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibraryPluginView")
            .field("render_count_for_test", &self.render_count_for_test)
            .finish_non_exhaustive()
    }
}

impl LibraryPluginView {
    pub fn new(
        tab_id: SharedString,
        host: PluginHost,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = cx.new(|cx| LibraryState::new(tab_id.clone(), host.clone(), cx));
        let tabs_bar = cx.new(|cx| WorklistTabsBar::new(state.clone(), host.clone(), cx));
        let table_view = cx.new(|cx| TrackTableView::new(tab_id, state.clone(), host.clone(), cx));
        // Only observe `state` for worklist menus/dialogs/alerts so local table resizes never
        // trigger parent view renders (Decision #6).
        let state_sub = cx.observe(&state, |_, _, cx| {
            cx.notify();
        });
        Self {
            host,
            state,
            tabs_bar,
            table_view,
            render_count_for_test: 0,
            _state_sub: state_sub,
        }
    }

    pub fn state(&self) -> &Entity<LibraryState> {
        &self.state
    }

    pub fn tabs_bar(&self) -> &Entity<WorklistTabsBar> {
        &self.tabs_bar
    }

    pub fn table_view(&self) -> &Entity<TrackTableView> {
        &self.table_view
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn render_count_for_test(&self) -> usize {
        self.render_count_for_test
    }
}

impl Render for LibraryPluginView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_count_for_test = self.render_count_for_test.saturating_add(1);
        let theme = self.host.services().theme(cx);

        let mut root = div()
            .id("library-plugin-root")
            .test_support()
            .size_full()
            .min_h(px(0.))
            .min_w(px(0.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.bg)
            .child(
                div()
                    .id("library-tabs-slot")
                    .flex_shrink_0()
                    .w_full()
                    .h(px(TABS_BAR_HEIGHT_PX))
                    .child(self.tabs_bar.clone()),
            )
            .child(
                div()
                    .id("library-scope")
                    .flex_1()
                    .min_h(px(0.))
                    .min_w(px(0.))
                    .w_full()
                    .overflow_hidden()
                    .child(self.table_view.clone()),
            );

        if let Some(menu) = WorklistActionsMenu::render(&self.state, &self.host, window, cx) {
            root = root.child(menu);
        }
        if let Some(dialog) = ClearWorklistDialog::render(&self.state, &self.host, cx) {
            root = root.child(dialog);
        }
        if let Some(dialog) = WorklistColumnSettingsDialog::render(&self.state, &self.host, cx) {
            root = root.child(dialog);
        }

        root
    }
}
