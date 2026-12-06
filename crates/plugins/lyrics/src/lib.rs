#![forbid(unsafe_code)]
//! Dual-mode synchronized lyrics viewer and LRC tap-to-sync editor plugin.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{AnyView, App, AppContext, Pixels, SharedString, Window, px, size};
use rv_core::{DockZoneId, TabRecord};
use rv_plugin_api::{
    CommandContribution, Invocation, MenuContribution, MenuGroup, MenuItemAction, NewTab, Plugin,
    PluginCategory, PluginHost, PluginManifest, SettingsPageContribution,
    SettingsSearchContribution, encode_state,
};

use crate::state::{LYRICS_PLUGIN, LyricsMode, LyricsTabState};

mod editor_raw;
mod editor_tap;
mod settings_page;
mod state;
mod view;
mod viewer;

pub use view::LyricsView;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use std::path::PathBuf;
    use std::sync::Mutex;

    pub use crate::settings_page::{LYRICS_SETTINGS_PAGE_ID, LyricsSettingsPage};
    pub use crate::state::{
        LYRICS_PLUGIN, LyricsAlign, LyricsConfig, LyricsFontSize, LyricsMode, LyricsTabState,
        SyncedEditorSubTab,
    };
    pub use crate::view::LyricsView;

    pub(crate) static IMPORT_FILE: Mutex<Option<PathBuf>> = Mutex::new(None);
    pub(crate) static EXPORT_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

    /// Point the next import at `path` instead of opening a native file dialog.
    pub fn seed_import_file_for_test(path: PathBuf) {
        *IMPORT_FILE
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(path);
    }

    /// Point the next export at `path` instead of opening a native save dialog.
    pub fn seed_export_path_for_test(path: PathBuf) {
        *EXPORT_PATH
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(path);
    }
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn take_import_file_for_test() -> Option<std::path::PathBuf> {
    test_support::IMPORT_FILE
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .take()
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn take_export_path_for_test() -> Option<std::path::PathBuf> {
    test_support::EXPORT_PATH
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .take()
}

/// Smallest readable dock pane for the lyrics workbench.
const LYRICS_MIN_W: Pixels = px(220.);
const LYRICS_MIN_H: Pixels = px(200.);

struct LyricsPlugin(PluginManifest);

/// Create the built-in lyrics viewer and editor plugin.
pub fn plugin() -> Rc<dyn Plugin> {
    Rc::new(LyricsPlugin(PluginManifest {
        id: LYRICS_PLUGIN,
        name_key: "lyrics.name",
        icon: IconName::Captions,
        category: PluginCategory::View,
        new_tab_command: Some("open"),
        default_zone: DockZoneId::Right,
        min_size: size(LYRICS_MIN_W, LYRICS_MIN_H),
        menu_items: vec![
            MenuContribution {
                id: "view",
                group: MenuGroup::View,
                order: 30,
                label_key: |_| "lyrics.menu.view",
                enabled: |context| context.track_ids.len() == 1,
                action: MenuItemAction::Command("view"),
            },
            MenuContribution {
                id: "edit",
                group: MenuGroup::Edit,
                order: 20,
                label_key: |_| "lyrics.menu.edit",
                enabled: |context| context.track_ids.len() == 1,
                action: MenuItemAction::Command("edit"),
            },
        ],
        commands: vec![
            CommandContribution {
                id: "open",
                label_key: "lyrics.command.open",
                keywords: &["lyrics", "lrc", "sync"],
                shortcuts: &[],
                native_menu: None,
                needs_selection: false,
            },
            CommandContribution {
                id: "view",
                label_key: "lyrics.command.open",
                keywords: &["lyrics", "view"],
                shortcuts: &[],
                native_menu: None,
                needs_selection: true,
            },
            CommandContribution {
                id: "edit",
                label_key: "lyrics.command.open",
                keywords: &["lyrics", "edit", "lrc"],
                shortcuts: &[],
                native_menu: None,
                needs_selection: true,
            },
        ],
        settings_pages: vec![SettingsPageContribution {
            id: settings_page::LYRICS_SETTINGS_PAGE_ID,
            label_key: "lyrics.settings.pageTitle",
            icon: IconName::Captions,
        }],
    }))
}

impl Plugin for LyricsPlugin {
    fn manifest(&self) -> &PluginManifest {
        &self.0
    }

    fn create_view(
        &self,
        tab_id: SharedString,
        host: PluginHost,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        cx.new(|cx| LyricsView::new(tab_id, host, window, cx))
            .into()
    }

    fn run_command(&self, command: &str, invocation: Invocation, host: &PluginHost, cx: &mut App) {
        let mode = match command {
            "open" => {
                if let Some(id) =
                    host.find_tab::<LyricsTabState>(LYRICS_PLUGIN, cx, |tab| tab.follow)
                {
                    host.services().focus_tab(&id, cx);
                    return;
                }
                open_tab(
                    host,
                    LyricsTabState {
                        follow: true,
                        track_id: None,
                        mode: LyricsMode::View,
                        ..LyricsTabState::default()
                    },
                    Some(host.t("lyrics.tab.following", cx)),
                    cx,
                );
                return;
            }
            "view" => LyricsMode::View,
            "edit" => LyricsMode::Edit,
            _ => return,
        };
        let [track_id] = invocation.track_ids.as_slice() else {
            return;
        };
        let track_id = *track_id;
        if track_id <= 0 {
            return;
        }
        if let Some(id) = host.find_tab::<LyricsTabState>(LYRICS_PLUGIN, cx, |tab| {
            !tab.follow && tab.track_id == Some(track_id) && tab.mode == mode
        }) {
            host.services().focus_tab(&id, cx);
            return;
        }
        let title = host.services().cached_track_title(track_id, cx);
        open_tab(
            host,
            LyricsTabState {
                follow: false,
                track_id: Some(track_id),
                mode,
                ..LyricsTabState::default()
            },
            title,
            cx,
        );
    }

    fn has_unsaved_changes(&self, tab: &TabRecord, cx: &App) -> bool {
        state::is_tab_dirty(&tab.id, cx)
    }

    fn reconcile_replaced_tab(
        &self,
        previous: Option<&TabRecord>,
        incoming: &mut TabRecord,
        cx: &mut App,
    ) -> bool {
        let subject_changed =
            previous.is_none_or(|previous| self.tab_subject_changed(previous, incoming));
        if subject_changed {
            state::clear_tab_dirty(&incoming.id, cx);
        }
        false
    }

    fn tab_subject_changed(&self, previous: &TabRecord, current: &TabRecord) -> bool {
        let previous = LyricsTabState::from_record(previous);
        let current = LyricsTabState::from_record(current);
        previous.follow != current.follow
            || previous.track_id != current.track_id
            || previous.mode != current.mode
    }

    fn settings_page(
        &self,
        page_id: &str,
        host: PluginHost,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyView> {
        (page_id == settings_page::LYRICS_SETTINGS_PAGE_ID)
            .then(|| settings_page::create_settings_page(host, cx))
    }

    fn settings_search_entries(
        &self,
        host: &PluginHost,
        _views: &[(&'static str, AnyView)],
        cx: &App,
    ) -> Vec<SettingsSearchContribution> {
        settings_page::settings_search_entries(host, cx)
    }
}

fn open_tab(host: &PluginHost, state: LyricsTabState, title: Option<String>, cx: &mut App) {
    host.services().open_tab(
        LYRICS_PLUGIN,
        NewTab {
            title,
            state: encode_state(&state),
            zone: None,
        },
        cx,
    );
}
