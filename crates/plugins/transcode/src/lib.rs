#![forbid(unsafe_code)]
//! Built-in audio transcode plugin: compact canvas queue monitor (`transcode.queue`),
//! standalone task dispatch window (`transcode.dispatch`), and 4-level preset settings page.

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{AnyView, App, AppContext, Pixels, SharedString, Window, px, size};
use rv_components::ToastTone;
use rv_core::{
    TabRecord, TrackIdsParams, TrackRow, TranscodeConflictPolicy, TranscodePresetId,
    TranscodeTargetFormat,
};
use rv_plugin_api::settings::SettingsPage;
use rv_plugin_api::{
    CommandContribution, EntryManifest, Invocation, LaunchPlan, LauncherContribution,
    MenuContribution, MenuGroup, MenuItemAction, NativeMenuSlot, PluginCategory, PluginEntry,
    PluginHost, PluginModule, ReopenAction, SelectionScope, SettingsPageContribution,
    SettingsSearchContribution, Shortcut, SubmenuItem, SurfaceKind, encode_state,
};

mod dispatch_view;
mod queue_view;
mod settings_page;
mod state;

#[cfg(test)]
mod tests;

pub use dispatch_view::TranscodeDispatchView;
pub use queue_view::TranscodeQueueView;
pub use settings_page::TranscodePresetsSettingsView;
pub use state::TranscodeDispatchState;

/// Test hooks and view re-exports for shared integration tests.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use crate::dispatch_view::TranscodeDispatchView;
    pub use crate::queue_view::TranscodeQueueView;
    pub use crate::settings_page::TranscodePresetsSettingsView;
    pub use crate::state::TranscodeDispatchState;
    pub use crate::{DISPATCH_ENTRY, QUEUE_ENTRY, SETTINGS_PAGE_PRESETS, TRANSCODE_PLUGIN};
}

/// Module identifier for the transcode plugin.
pub const TRANSCODE_PLUGIN: &str = "transcode";
/// Entry identifier for the form-free canvas queue monitor block.
pub const QUEUE_ENTRY: &str = "transcode.queue";
/// Entry identifier for the standalone task dispatch tool window.
pub const DISPATCH_ENTRY: &str = "transcode.dispatch";
/// Settings page identifier for `批量转码 → 转码预设`.
pub const SETTINGS_PAGE_PRESETS: &str = "presets";

const QUEUE_RUN_ID: &str = "queue";
const DISPATCH_RUN_ID: &str = "dispatch";

const QUEUE_MIN_WIDTH: Pixels = px(220.);
const QUEUE_MIN_HEIGHT: Pixels = px(140.);
const DISPATCH_DEFAULT_WIDTH: Pixels = px(520.);
const DISPATCH_DEFAULT_HEIGHT: Pixels = px(440.);
const DISPATCH_MIN_WIDTH: Pixels = px(420.);
const DISPATCH_MIN_HEIGHT: Pixels = px(360.);

const SETTINGS_PAGES: [SettingsPageContribution; 1] = [SettingsPageContribution {
    id: SETTINGS_PAGE_PRESETS,
    label_key: "settings.nav.transcodePresets",
    icon: IconName::Disc3,
}];

struct TranscodePluginModule {
    entries: Vec<Rc<dyn PluginEntry>>,
}

impl PluginModule for TranscodePluginModule {
    fn id(&self) -> &'static str {
        TRANSCODE_PLUGIN
    }

    fn name_key(&self) -> &'static str {
        "transcode.name"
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
        let view = cx.new(|cx| TranscodePresetsSettingsView::new(host, window, cx));
        let focus = cx.focus_handle();
        Some(cx.new(|cx| SettingsPage::new(view, focus, cx)).into())
    }

    fn settings_search_entries(
        &self,
        host: &PluginHost,
        _views: &[(&'static str, AnyView)],
        cx: &App,
    ) -> Vec<SettingsSearchContribution> {
        let subtitle = Some(host.t("transcode.name", cx));
        host.services()
            .app(cx)
            .transcode_presets()
            .unwrap_or_default()
            .into_iter()
            .map(|preset| SettingsSearchContribution {
                page_id: SETTINGS_PAGE_PRESETS,
                item_id: preset.id,
                title: preset.name,
                subtitle: subtitle.clone(),
                keywords: vec![
                    preset.format.upper_token().to_lowercase(),
                    "transcode".to_owned(),
                    "preset".to_owned(),
                    "转码".to_owned(),
                ],
            })
            .collect()
    }
}

#[derive(Debug)]
struct QueueEntry(EntryManifest);

#[derive(Debug)]
struct DispatchEntry(EntryManifest);

/// Create the built-in transcode plugin module (`"transcode"`), exporting
/// `"transcode.queue"` (`CanvasBlock`), `"transcode.dispatch"` (`ToolWindow`),
/// and the `"presets"` 4-level Settings page (`批量转码 → 转码预设`).
pub fn module() -> Rc<dyn PluginModule> {
    Rc::new(TranscodePluginModule {
        entries: vec![Rc::new(QueueEntry::new()), Rc::new(DispatchEntry::new())],
    })
}

impl QueueEntry {
    fn new() -> Self {
        Self(EntryManifest {
            id: QUEUE_ENTRY,
            module_id: TRANSCODE_PLUGIN,
            name_key: "transcode.queue.name",
            icon: IconName::RefreshCw,
            category: PluginCategory::Tool,
            selection: SelectionScope::Any,
            launcher: Some(LauncherContribution {
                run_id: QUEUE_RUN_ID,
                command_label_key: "transcode.queue.open",
                keywords: &["ffmpeg", "convert", "transcode", "queue"],
            }),
            surface: SurfaceKind::CanvasBlock {
                default_span: (16, 12),
            },
            min_size: size(QUEUE_MIN_WIDTH, QUEUE_MIN_HEIGHT),
            menu_items: Vec::new(),
            commands: Vec::new(),
        })
    }
}

impl PluginEntry for QueueEntry {
    fn manifest(&self) -> &EntryManifest {
        &self.0
    }

    fn create_view(
        &self,
        tab_id: SharedString,
        host: PluginHost,
        _window: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        cx.new(|cx| TranscodeQueueView::new(tab_id, host, cx))
            .into()
    }
}

impl DispatchEntry {
    fn new() -> Self {
        Self(EntryManifest {
            id: DISPATCH_ENTRY,
            module_id: TRANSCODE_PLUGIN,
            name_key: "transcode.dispatch.name",
            icon: IconName::RefreshCw,
            category: PluginCategory::Tool,
            selection: SelectionScope::SingleOrMulti,
            launcher: None,
            surface: SurfaceKind::ToolWindow {
                default_size: size(DISPATCH_DEFAULT_WIDTH, DISPATCH_DEFAULT_HEIGHT),
            },
            min_size: size(DISPATCH_MIN_WIDTH, DISPATCH_MIN_HEIGHT),
            menu_items: vec![MenuContribution {
                id: "transcode-as",
                group: MenuGroup::Process,
                order: 10,
                label_key: |_| "transcode.menu.transcode",
                enabled: |ctx| !ctx.track_ids.is_empty(),
                action: MenuItemAction::Submenu(|ctx, host, cx| {
                    let app = host.services().app(cx);
                    let has_pcm = selection_has_pcm_track(&app, &ctx.track_ids);
                    let requires_ffmpeg = host.t("transcode.presets.requiresFfmpeg", cx);
                    let dsf_requires_dsd = host.t("transcode.presets.dsfRequiresDsd", cx);
                    let mut items: Vec<SubmenuItem> = app
                        .context_menu_transcode_presets()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|preset| {
                            let available = app.is_transcode_preset_available(&preset);
                            let dsf_blocked =
                                preset.format == TranscodeTargetFormat::Dsf && has_pcm;
                            let id = SharedString::from(preset.id);
                            if !available {
                                SubmenuItem {
                                    label: SharedString::from(format!(
                                        "{} ({requires_ffmpeg})",
                                        preset.name
                                    )),
                                    arg: None,
                                    id,
                                    command: "",
                                }
                            } else if dsf_blocked {
                                SubmenuItem {
                                    label: SharedString::from(format!(
                                        "{} ({dsf_requires_dsd})",
                                        preset.name
                                    )),
                                    arg: None,
                                    id,
                                    command: "",
                                }
                            } else {
                                SubmenuItem {
                                    label: SharedString::from(preset.name),
                                    arg: Some(id.clone()),
                                    id,
                                    command: "enqueue-preset",
                                }
                            }
                        })
                        .collect();
                    items.push(SubmenuItem {
                        id: "other-preset".into(),
                        label: host.t("transcode.menu.otherPreset", cx).into(),
                        command: "add",
                        arg: None,
                    });
                    items.push(SubmenuItem {
                        id: "manage-presets".into(),
                        label: host.t("transcode.menu.managePresets", cx).into(),
                        command: "open-presets",
                        arg: None,
                    });
                    items
                }),
            }],
            commands: vec![
                CommandContribution {
                    id: "add",
                    label_key: "transcode.dispatch.name",
                    keywords: &["ffmpeg", "convert", "transcode"],
                    shortcuts: &[Shortcut {
                        mac: "cmd-t",
                        other: "ctrl-t",
                    }],
                    native_menu: Some(NativeMenuSlot::Edit),
                    selection: SelectionScope::SingleOrMulti,
                    hidden: false,
                },
                CommandContribution {
                    id: "enqueue-preset",
                    label_key: "transcode.dispatch.name",
                    keywords: &[],
                    shortcuts: &[],
                    native_menu: None,
                    selection: SelectionScope::SingleOrMulti,
                    hidden: true,
                },
                CommandContribution {
                    id: "open-presets",
                    label_key: "transcode.menu.managePresets",
                    keywords: &[],
                    shortcuts: &[],
                    native_menu: None,
                    selection: SelectionScope::Any,
                    hidden: true,
                },
            ],
        })
    }
}

pub(crate) fn track_is_dsd(row: &TrackRow) -> bool {
    let container = row.container.to_ascii_lowercase();
    let codec = row.codec.to_ascii_lowercase();
    matches!(
        container.as_str(),
        "dsf" | "dsdiff" | "dff" | "sacd-iso" | "sacd" | "iso"
    ) || codec.contains("dsd")
        || codec.contains("dst")
}

fn selection_has_pcm_track(app: &rv_app::AppService, track_ids: &[i64]) -> bool {
    if track_ids.is_empty() {
        return false;
    }
    let Ok(tracks) = app.get_tracks(&TrackIdsParams {
        ids: track_ids.to_vec(),
    }) else {
        return false;
    };
    !tracks.is_empty() && tracks.iter().any(|detail| !track_is_dsd(&detail.row))
}

pub(crate) fn dedup_positive_ids(ids: &[i64]) -> Vec<i64> {
    let mut seen = HashSet::new();
    ids.iter()
        .copied()
        .filter(|&id| id > 0 && seen.insert(id))
        .collect()
}

fn parse_preset(arg: Option<&str>) -> Option<TranscodePresetId> {
    let arg = arg?;
    TranscodePresetId::ALL
        .into_iter()
        .find(|id| id.as_str() == arg)
}

impl PluginEntry for DispatchEntry {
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
        cx.new(|cx| TranscodeDispatchView::new(tab_id, host, window, cx))
            .into()
    }

    fn plan_command(
        &self,
        command_id: &str,
        invocation: Invocation,
        host: &PluginHost,
        cx: &mut App,
    ) -> Option<LaunchPlan> {
        match command_id {
            "open-presets" => {
                host.services()
                    .open_settings_page(TRANSCODE_PLUGIN, SETTINGS_PAGE_PRESETS, cx);
                None
            }
            "enqueue-preset" => {
                let track_ids = dedup_positive_ids(&invocation.track_ids);
                let preset_id = invocation.arg.as_deref()?;
                if track_ids.is_empty() || preset_id.is_empty() {
                    return None;
                }
                let count = track_ids.len();
                let services = host.services();
                let app = services.app(cx);
                let conflict = app
                    .transcode_presets()
                    .ok()
                    .and_then(|list| list.into_iter().find(|p| p.id == preset_id))
                    .map(|p| p.conflict_policy)
                    .unwrap_or(TranscodeConflictPolicy::AppendNumber);
                match app.transcode_enqueue_preset(
                    preset_id,
                    track_ids,
                    invocation.worklist_id.filter(|&id| id > 0),
                    None,
                    conflict,
                ) {
                    Ok(_) => {
                        let key = if count == 1 {
                            "transcode.dispatch.enqueuedToastOne"
                        } else {
                            "transcode.dispatch.enqueuedToast"
                        };
                        services.push_toast(
                            host.t_args(key, &[("count", &count.to_string())], cx),
                            ToastTone::Ok,
                            cx,
                        );
                    }
                    Err(err) => {
                        services.push_toast(err.message, ToastTone::Err, cx);
                    }
                }
                None
            }
            "add" => {
                let track_ids = dedup_positive_ids(&invocation.track_ids);
                if track_ids.is_empty() {
                    return None;
                }
                let builtin = parse_preset(invocation.arg.as_deref());
                let preset_config_id = if builtin.is_none() {
                    invocation
                        .arg
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                } else {
                    None
                };
                let state = encode_state(&TranscodeDispatchState {
                    preset_id: builtin.unwrap_or_default(),
                    preset_config_id,
                    conflict_policy: TranscodeConflictPolicy::AppendNumber,
                    dest_dir: String::new(),
                    target_track_ids: track_ids,
                    worklist_id: invocation.worklist_id.filter(|&id| id > 0),
                    ..Default::default()
                });
                Some(LaunchPlan {
                    run_id: DISPATCH_RUN_ID.to_owned(),
                    state,
                    title: None,
                })
            }
            _ => None,
        }
    }

    fn on_reopen(
        &self,
        existing: &TabRecord,
        command_id: Option<&str>,
        invocation: Option<&Invocation>,
        _plan: &LaunchPlan,
        host: &PluginHost,
        cx: &mut App,
    ) -> ReopenAction {
        if command_id != Some("add") {
            return ReopenAction::Focus;
        }
        let Some(invocation) = invocation else {
            return ReopenAction::Stay;
        };
        let track_ids = dedup_positive_ids(&invocation.track_ids);
        if track_ids.is_empty() {
            return ReopenAction::Stay;
        }
        let mut tab = TranscodeDispatchState::from_record(existing, host, cx);
        tab.target_track_ids = track_ids;
        tab.worklist_id = invocation.worklist_id.filter(|&id| id > 0);
        if let Some(preset) = parse_preset(invocation.arg.as_deref()) {
            tab.preset_id = preset;
            tab.preset_config_id = None;
        } else if let Some(cfg_id) = invocation.arg.as_deref().filter(|s| !s.is_empty()) {
            tab.preset_config_id = Some(cfg_id.to_owned());
        }
        let state = encode_state(&tab);
        if state != existing.state {
            host.services().set_tab_state(&existing.id, state, cx);
        }
        ReopenAction::Focus
    }
}
