#![forbid(unsafe_code)]
//! Built-in cover art viewer plugin, split into a live playback follower and a
//! track/selection-bound cover viewer and gallery.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{AnyView, App, AppContext, Pixels, SharedString, Window, px, size};
use rv_core::{canonical_tracks_run_id, dedup_ids};
use rv_plugin_api::{
    CommandContribution, EntryManifest, Invocation, LaunchPlan, LauncherContribution,
    MenuContribution, MenuGroup, MenuItemAction, PluginCategory, PluginEntry, PluginHost,
    PluginModule, SelectionScope, SimplePluginModule, SurfaceKind, encode_state,
};
use serde::{Deserialize, Serialize};

mod gallery;
mod view;

pub use view::CoverViewerView;

/// Module identifier for the cover viewer plugin.
pub const ID: &str = "cover-viewer";
/// Entry identifier for the live playback-following cover viewer.
pub const LIVE_ID: &str = "cover-viewer.live";
/// Entry identifier for the track/selection-bound cover viewer and gallery.
pub const TRACK_ID: &str = "cover-viewer.track";
const LIVE_RUN_ID: &str = "live";
const LIVE_MIN_WIDTH: Pixels = px(160.);
const LIVE_MIN_HEIGHT: Pixels = px(160.);
const TRACK_DEFAULT_WIDTH: Pixels = px(540.);
const TRACK_DEFAULT_HEIGHT: Pixels = px(560.);
const TRACK_MIN_WIDTH: Pixels = px(320.);
const TRACK_MIN_HEIGHT: Pixels = px(320.);

/// Persisted tab state for `"cover-viewer.live"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LiveCoverState {
    pub zoom: f32,
    pub pan: (f32, f32),
}

impl Default for LiveCoverState {
    fn default() -> Self {
        Self {
            zoom: 1.,
            pan: (0., 0.),
        }
    }
}

/// Persisted tab state for `"cover-viewer.track"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrackCoverState {
    pub track_ids: Vec<i64>,
    pub zoom: f32,
    pub pan: (f32, f32),
}

impl Default for TrackCoverState {
    fn default() -> Self {
        Self {
            track_ids: Vec::new(),
            zoom: 1.,
            pan: (0., 0.),
        }
    }
}

/// Test hooks and type re-exports for `rv-ui` integration tests.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use crate::view::CoverViewerView;
    pub use crate::{ID, LIVE_ID, LiveCoverState, TRACK_ID, TrackCoverState};
}

/// Create the built-in cover viewer plugin module.
pub fn module() -> Rc<dyn PluginModule> {
    SimplePluginModule::new(
        ID,
        "coverViewer.name",
        vec![
            Rc::new(LiveCoverEntry::new()),
            Rc::new(TrackCoverEntry::new()),
        ],
    )
}

struct LiveCoverEntry(EntryManifest);

impl LiveCoverEntry {
    fn new() -> Self {
        Self(EntryManifest {
            id: LIVE_ID,
            module_id: ID,
            name_key: "coverViewer.live.name",
            icon: IconName::Image,
            category: PluginCategory::View,
            selection: SelectionScope::Any,
            launcher: Some(LauncherContribution {
                run_id: LIVE_RUN_ID,
                command_label_key: "coverViewer.command.open",
                keywords: &["cover", "artwork", "live"],
            }),
            surface: SurfaceKind::CanvasBlock {
                default_span: (14, 16),
            },
            min_size: size(LIVE_MIN_WIDTH, LIVE_MIN_HEIGHT),
            menu_items: Vec::new(),
            commands: Vec::new(),
        })
    }
}

impl PluginEntry for LiveCoverEntry {
    fn manifest(&self) -> &EntryManifest {
        &self.0
    }

    fn create_view(
        &self,
        tab_id: SharedString,
        host: PluginHost,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        cx.new(|cx| view::CoverViewerView::live(tab_id, host, cx))
            .into()
    }

    fn plan_default(&self, _host: &PluginHost, _cx: &mut App) -> Option<LaunchPlan> {
        Some(LaunchPlan {
            run_id: LIVE_RUN_ID.to_owned(),
            state: encode_state(&LiveCoverState::default()),
            title: None,
        })
    }
}

struct TrackCoverEntry(EntryManifest);

impl TrackCoverEntry {
    fn new() -> Self {
        Self(EntryManifest {
            id: TRACK_ID,
            module_id: ID,
            name_key: "coverViewer.track.name",
            icon: IconName::Image,
            category: PluginCategory::View,
            selection: SelectionScope::SingleOrMulti,
            launcher: None,
            surface: SurfaceKind::ToolWindow {
                default_size: size(TRACK_DEFAULT_WIDTH, TRACK_DEFAULT_HEIGHT),
            },
            min_size: size(TRACK_MIN_WIDTH, TRACK_MIN_HEIGHT),
            menu_items: vec![MenuContribution {
                id: "view",
                group: MenuGroup::View,
                order: 10,
                label_key: |_| "coverViewer.menu.view",
                enabled: |context| context.track_ids.len() > 1 || context.row_has_cover,
                action: MenuItemAction::Command("view"),
            }],
            commands: vec![CommandContribution {
                id: "view",
                label_key: "coverViewer.menu.view",
                keywords: &["cover", "artwork"],
                shortcuts: &[],
                native_menu: None,
                selection: SelectionScope::SingleOrMulti,
                hidden: false,
            }],
        })
    }
}

impl PluginEntry for TrackCoverEntry {
    fn manifest(&self) -> &EntryManifest {
        &self.0
    }

    fn create_view(
        &self,
        tab_id: SharedString,
        host: PluginHost,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        cx.new(|cx| view::CoverViewerView::track(tab_id, host, cx))
            .into()
    }

    fn plan_command(
        &self,
        command_id: &str,
        invocation: Invocation,
        host: &PluginHost,
        cx: &mut App,
    ) -> Option<LaunchPlan> {
        if command_id != "view" {
            return None;
        }
        plan_track_view(
            &invocation.track_ids,
            |id| host.services().cached_track_title(id, cx),
            |count| gallery_title(host, count, cx),
        )
    }
}

fn plan_track_view(
    raw_ids: &[i64],
    cached_title: impl FnOnce(i64) -> Option<String>,
    multi_title: impl FnOnce(usize) -> String,
) -> Option<LaunchPlan> {
    let positive_ids: Vec<i64> = raw_ids.iter().copied().filter(|&id| id > 0).collect();
    let track_ids = dedup_ids(&positive_ids);
    let run_id = canonical_tracks_run_id(&track_ids)?;
    let title = if let [id] = track_ids.as_slice() {
        cached_title(*id).filter(|title| !title.trim().is_empty())
    } else {
        Some(multi_title(track_ids.len()))
    };
    let state = TrackCoverState {
        track_ids,
        ..TrackCoverState::default()
    };
    Some(LaunchPlan {
        run_id,
        state: encode_state(&state),
        title,
    })
}

pub(crate) fn gallery_title(host: &PluginHost, count: usize, cx: &App) -> String {
    rv_i18n::t_args(
        host.services().locale(cx),
        "coverViewer.tab.count",
        &[("count", &count.to_string())],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_core::TabRecord;
    use rv_plugin_api::{MenuContext, decode_state};

    #[test]
    fn module_registers_live_and_track_entries_cleanly() {
        let plugin_module = module();
        assert_eq!(plugin_module.id(), "cover-viewer");
        assert_eq!(plugin_module.name_key(), "coverViewer.name");
        assert!(plugin_module.settings_pages().is_empty());
        assert_eq!(plugin_module.entries().len(), 2);

        let live = plugin_module.entries()[0].manifest();
        assert_eq!(live.id, "cover-viewer.live");
        assert_eq!(live.module_id, "cover-viewer");
        assert_eq!(live.name_key, "coverViewer.live.name");
        assert_eq!(live.selection, SelectionScope::Any);
        assert_eq!(
            live.surface,
            SurfaceKind::CanvasBlock {
                default_span: (14, 16),
            }
        );
        assert_eq!(live.min_size, size(px(160.), px(160.)));
        let launcher = live.launcher.expect("live entry has launcher");
        assert_eq!(launcher.run_id, "live");
        assert_eq!(launcher.command_label_key, "coverViewer.command.open");
        assert!(live.menu_items.is_empty());
        assert!(live.commands.is_empty());

        let track = plugin_module.entries()[1].manifest();
        assert_eq!(track.id, "cover-viewer.track");
        assert_eq!(track.module_id, "cover-viewer");
        assert_eq!(track.name_key, "coverViewer.track.name");
        assert_eq!(track.selection, SelectionScope::SingleOrMulti);
        assert_eq!(
            track.surface,
            SurfaceKind::ToolWindow {
                default_size: size(px(540.), px(560.)),
            }
        );
        assert_eq!(track.min_size, size(px(320.), px(320.)));
        assert!(track.launcher.is_none());
        assert_eq!(track.menu_items.len(), 1);
        assert_eq!(track.menu_items[0].id, "view");
        assert_eq!(track.commands.len(), 1);
        assert_eq!(track.commands[0].id, "view");
        assert_eq!(track.commands[0].selection, SelectionScope::SingleOrMulti);
        assert!(!track.commands[0].hidden);
    }

    #[test]
    fn states_round_trip_without_follow_field() {
        assert_eq!(LiveCoverState::default().zoom, 1.);
        let live = LiveCoverState {
            zoom: 1.5,
            pan: (-3., 6.),
        };
        let live_encoded = encode_state(&live);
        assert!(live_encoded.get("follow").is_none());
        assert_eq!(decode_state::<LiveCoverState>(&live_encoded), live);

        let track = TrackCoverState {
            track_ids: vec![7, 9],
            zoom: 2.2,
            pan: (4., -5.),
        };
        let track_encoded = encode_state(&track);
        assert!(track_encoded.get("follow").is_none());
        assert!(track_encoded.get("trackIds").is_some());
        let restored: TrackCoverState = decode_state(&track_encoded);
        assert_eq!(restored, track);
    }

    #[test]
    fn track_menu_checks_row_cover_only_for_single_selection() {
        let plugin_module = module();
        let enabled = plugin_module.entries()[1].manifest().menu_items[0].enabled;
        let single_no_cover = MenuContext {
            track_ids: vec![7],
            worklist_id: None,
            row_has_cover: false,
        };
        assert!(!enabled(&single_no_cover));

        let single_with_cover = MenuContext {
            track_ids: vec![7],
            worklist_id: None,
            row_has_cover: true,
        };
        assert!(enabled(&single_with_cover));

        let multi_mixed = MenuContext {
            track_ids: vec![7, 9],
            worklist_id: None,
            row_has_cover: false,
        };
        assert!(enabled(&multi_mixed));
    }

    #[test]
    fn track_plan_canonicalizes_permuted_and_duplicate_track_ids() {
        assert_eq!(plan_track_view(&[], |_| None, |n| format!("{n}")), None);
        assert_eq!(
            plan_track_view(&[0, -4], |_| None, |n| format!("{n}")),
            None
        );

        let single = plan_track_view(
            &[42],
            |id| Some(format!("Track {id}")),
            |count| format!("{count} tracks"),
        )
        .expect("single track plan");
        assert_eq!(single.run_id, "tracks:42");
        assert_eq!(single.title.as_deref(), Some("Track 42"));
        assert_eq!(
            decode_state::<TrackCoverState>(&single.state),
            TrackCoverState {
                track_ids: vec![42],
                ..TrackCoverState::default()
            }
        );

        let a = plan_track_view(&[9, 0, 3, 9, -2], |_| None, |n| format!("{n} tracks"))
            .expect("multi plan A");
        let b =
            plan_track_view(&[3, 9], |_| None, |n| format!("{n} tracks")).expect("multi plan B");
        assert_eq!(a.run_id, "tracks:3,9");
        assert_eq!(b.run_id, "tracks:3,9");
        assert_eq!(a.title.as_deref(), Some("2 tracks"));
    }

    #[test]
    fn tab_subject_changed_tracks_run_id_only() {
        let plugin_module = module();
        let entry = &plugin_module.entries()[0];
        let a = TabRecord {
            id: "t1".into(),
            plugin: LIVE_ID.into(),
            run_id: "live".into(),
            title: None,
            state: encode_state(&LiveCoverState::default()),
        };
        let zoomed = TabRecord {
            state: encode_state(&LiveCoverState {
                zoom: 2.0,
                pan: (10.0, 0.0),
            }),
            ..a.clone()
        };
        let other = TabRecord {
            run_id: "tracks:1".into(),
            ..a.clone()
        };
        assert!(!entry.tab_subject_changed(&a, &zoomed));
        assert!(entry.tab_subject_changed(&a, &other));
    }
}
