#![forbid(unsafe_code)]
//! Built-in transcode queue and library row menu contributions.

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{AnyView, App, AppContext, SharedString, Window};
use rv_core::{DockZoneId, TranscodePresetId};
use rv_plugin_api::{
    CommandContribution, DEFAULT_MIN_SIZE, Invocation, MenuContribution, MenuGroup, MenuItemAction,
    NativeMenuSlot, NewTab, Plugin, PluginCategory, PluginHost, PluginManifest, Shortcut,
    SubmenuItem, encode_state,
};
use rv_ui_kit::components::ToastTone;

mod state;
mod view;

#[cfg(feature = "test-support")]
pub use view::TranscodeView;
#[cfg(any(test, feature = "test-support"))]
pub use view::transcode_with_progress;

use state::TranscodeTabState;

const TRANSCODE_PLUGIN: &str = "transcode";

struct Transcode(PluginManifest);

/// Create the built-in transcode queue plugin.
pub fn plugin() -> Rc<dyn Plugin> {
    Rc::new(Transcode(PluginManifest {
        id: TRANSCODE_PLUGIN,
        name_key: "transcode.name",
        icon: IconName::RefreshCw,
        category: PluginCategory::Tool,
        new_tab_command: Some("open"),
        default_zone: DockZoneId::Right,
        min_size: DEFAULT_MIN_SIZE,
        menu_items: vec![
            MenuContribution {
                id: "add",
                group: MenuGroup::Process,
                order: 10,
                label_key: |_| "transcode.menu.add",
                enabled: |ctx| !ctx.track_ids.is_empty(),
                action: MenuItemAction::Command("add"),
            },
            MenuContribution {
                id: "transcode-as",
                group: MenuGroup::Process,
                order: 20,
                label_key: |_| "transcode.menu.transcodeAs",
                enabled: |ctx| !ctx.track_ids.is_empty(),
                action: MenuItemAction::Submenu(|_, _, _| {
                    TranscodePresetId::ALL
                        .into_iter()
                        .map(|preset| {
                            let id = SharedString::from(preset.as_str());
                            SubmenuItem {
                                label: id.clone(),
                                arg: Some(id.clone()),
                                id,
                                command: "add",
                            }
                        })
                        .collect()
                }),
            },
        ],
        commands: vec![CommandContribution {
            id: "open",
            label_key: "transcode.command.open",
            keywords: &["ffmpeg", "convert"],
            shortcuts: &[Shortcut {
                mac: "cmd-t",
                other: "ctrl-t",
            }],
            native_menu: Some(NativeMenuSlot::Edit),
            needs_selection: false,
        }],
        settings_pages: vec![],
    }))
}

impl Plugin for Transcode {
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
        cx.new(|cx| view::TranscodeView::new(tab_id, host, window, cx))
            .into()
    }

    fn run_command(
        &self,
        command_id: &str,
        invocation: Invocation,
        host: &PluginHost,
        cx: &mut App,
    ) {
        if !matches!(command_id, "open" | "add") {
            return;
        }
        let services = host.services();
        let Invocation {
            track_ids,
            worklist_id,
            arg,
        } = invocation;
        let preset = arg
            .as_deref()
            .filter(|_| command_id == "add")
            .and_then(|arg| {
                TranscodePresetId::ALL
                    .into_iter()
                    .find(|id| id.as_str() == arg)
            });
        let running = view::running_queue(host, cx);
        let adding_tracks = !track_ids.is_empty();
        if running.is_some() && command_id == "add" && adding_tracks {
            services.push_toast(host.t("transcode.running", cx), ToastTone::Warn, cx);
            return;
        }
        if let Some(record) = services.tabs_of(TRANSCODE_PLUGIN, cx).into_iter().next() {
            if running.is_none() {
                let mut tab = TranscodeTabState::from_record(&record, host, cx);
                // The queue belongs to a single worklist.
                if tab.target_track_ids.is_empty()
                    || tab.worklist_id.is_none()
                    || tab.worklist_id == worklist_id
                {
                    tab.worklist_id = worklist_id;
                    let mut seen: HashSet<_> = tab.target_track_ids.iter().copied().collect();
                    tab.target_track_ids
                        .extend(track_ids.into_iter().filter(|id| seen.insert(*id)));
                    if adding_tracks && let Some(preset) = preset {
                        tab.preset_id = preset;
                    }
                } else if command_id == "add" && adding_tracks {
                    services.push_toast(
                        host.t("transcode.queue.worklistConflict", cx),
                        ToastTone::Warn,
                        cx,
                    );
                    return;
                }
                let state = encode_state(&tab);
                if state != record.state {
                    services.set_tab_state(&record.id, state, cx);
                }
            }
            services.focus_tab(&record.id, cx);
        } else {
            let state = running.map_or_else(
                || {
                    encode_state(&TranscodeTabState {
                        preset_id: preset.filter(|_| adding_tracks).unwrap_or_default(),
                        worklist_id: worklist_id.filter(|_| !track_ids.is_empty()),
                        target_track_ids: track_ids,
                        ..TranscodeTabState::default()
                    })
                },
                |queue| encode_state(queue.as_ref()),
            );
            services.open_tab(
                TRANSCODE_PLUGIN,
                NewTab {
                    title: None,
                    state,
                    zone: None,
                },
                cx,
            );
        }
    }
}
