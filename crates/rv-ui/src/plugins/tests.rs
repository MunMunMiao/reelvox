use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::base::test_support::texts;
use gpui_kit::prelude::*;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyView, AnyWindowHandle, App, AppContext, ElementId, Entity, MenuItem, Render, SharedString,
    Subscription, TestAppContext, Window, div, size,
};
use rv_audio::PlayerStatus;
use rv_core::{MenuAction, SettingsPatch, WorkspaceState};
use rv_plugin_api::{
    CommandContribution, EntryManifest, HostEvent, Invocation, LaunchPlan, LauncherContribution,
    MenuContribution, MenuGroup, MenuItemAction, PluginCategory, PluginEntry, PluginHost,
    PluginModule, SelectionScope, SettingsPageContribution, SubmenuItem, SurfaceKind, decode_state,
    encode_state,
};
use serde::{Deserialize, Serialize};

use super::{PluginRegistry, builtin_modules};
use crate::state::{SettingsTab, WorkbenchState};
use crate::test_support::{Boot, boot, edit_text, seed_one_track, seed_tracks, wait_for_element};
use crate::tests::{sample_wav, wait_until};
use rv_plugin_properties::PropertiesTabState;

struct ProbeSettingsView;

impl Render for ProbeSettingsView {
    fn render(
        &mut self,
        _: &mut Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        div()
            .id("probe-settings-body")
            .test_support()
            .child("Probe Settings")
    }
}

struct ProbeModule {
    entries: Vec<Rc<dyn PluginEntry>>,
    pages: Vec<SettingsPageContribution>,
}

impl std::fmt::Debug for ProbeModule {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProbeModule")
            .field("id", &self.id())
            .finish_non_exhaustive()
    }
}

impl ProbeModule {
    fn new(with_submenu: bool) -> (Rc<Self>, Rc<ProbeItemEntry>) {
        let live: Rc<dyn PluginEntry> = Rc::new(ProbeLiveEntry(EntryManifest {
            id: "probe.live",
            module_id: "probe",
            name_key: "shell.dock.newChat",
            icon: IconName::Play,
            category: PluginCategory::View,
            selection: SelectionScope::Any,
            launcher: Some(LauncherContribution {
                run_id: "live",
                command_label_key: "shell.dock.newChat",
                keywords: &["probe"],
            }),
            surface: SurfaceKind::CanvasBlock {
                default_span: (16, 16),
            },
            min_size: size(Default::default(), Default::default()),
            menu_items: vec![],
            commands: vec![],
        }));
        let mut menu_items = vec![
            MenuContribution {
                id: "look",
                group: MenuGroup::View,
                order: -10,
                label_key: |_| "properties.menu.view",
                enabled: |_| true,
                action: MenuItemAction::Command("look"),
            },
            MenuContribution {
                id: "fix",
                group: MenuGroup::Edit,
                order: 0,
                label_key: |_| "properties.menu.view",
                enabled: |ctx| ctx.track_ids.len() == 1,
                action: MenuItemAction::Command("ping"),
            },
        ];
        if with_submenu {
            menu_items.push(MenuContribution {
                id: "more",
                group: MenuGroup::View,
                order: 0,
                label_key: |_| "shell.dock.newChat",
                enabled: |_| true,
                action: MenuItemAction::Submenu(|_, host, cx| {
                    vec![SubmenuItem {
                        id: "option".into(),
                        label: host.t("shell.dock.newChat", cx).into(),
                        command: "ping",
                        arg: Some("option-value".into()),
                    }]
                }),
            });
        }
        let item = Rc::new(ProbeItemEntry {
            manifest: EntryManifest {
                id: "probe.item",
                module_id: "probe",
                name_key: "properties.menu.view",
                icon: IconName::Play,
                category: PluginCategory::Edit,
                selection: SelectionScope::SingleOnly,
                launcher: None,
                surface: SurfaceKind::CanvasBlock {
                    default_span: (8, 8),
                },
                min_size: size(Default::default(), Default::default()),
                menu_items,
                commands: ["ping", "look"]
                    .into_iter()
                    .map(|id| CommandContribution {
                        id,
                        label_key: "shell.dock.newChat",
                        keywords: if id == "ping" { &["ping"] } else { &[] },
                        shortcuts: &[],
                        native_menu: None,
                        selection: if id == "look" {
                            SelectionScope::SingleOnly
                        } else {
                            SelectionScope::Any
                        },
                        hidden: false,
                    })
                    .collect(),
            },
            calls: RefCell::default(),
        });
        let module = Rc::new(Self {
            entries: vec![live, item.clone()],
            pages: vec![SettingsPageContribution {
                id: "probe-settings",
                label_key: "shell.dock.pluginSettings",
                icon: IconName::Settings,
            }],
        });
        (module, item)
    }
}

impl PluginModule for ProbeModule {
    fn id(&self) -> &'static str {
        "probe"
    }

    fn name_key(&self) -> &'static str {
        "shell.dock.pluginSettings"
    }

    fn entries(&self) -> &[Rc<dyn PluginEntry>] {
        &self.entries
    }

    fn settings_pages(&self) -> &[SettingsPageContribution] {
        &self.pages
    }

    fn settings_page(
        &self,
        page_id: &str,
        _host: PluginHost,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyView> {
        (page_id == "probe-settings").then(|| cx.new(|_| ProbeSettingsView).into())
    }
}

#[derive(Debug)]
struct ProbeLiveEntry(EntryManifest);

#[derive(Debug)]
struct ProbeItemEntry {
    manifest: EntryManifest,
    calls: RefCell<Vec<(String, Invocation)>>,
}

#[derive(Default, Deserialize, Serialize)]
struct ProbeTabState {
    track_ids: Vec<i64>,
}

struct ProbeView {
    track_id: Option<i64>,
    _events: Subscription,
}

impl Render for ProbeView {
    fn render(
        &mut self,
        _: &mut Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        use gpui_kit::base::TestTextExt as _;
        let track = self
            .track_id
            .map_or_else(|| "—".into(), |id| id.to_string());
        gpui_kit::div()
            .id("probe-track")
            .test_support()
            .child(track.clone().test_text(track))
    }
}

impl PluginEntry for ProbeLiveEntry {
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
        let track_id = host.services().player(cx).track_id();
        let events = host.services().events(cx);
        cx.new(|cx| ProbeView {
            track_id,
            _events: cx.subscribe(&events, move |view: &mut ProbeView, _, event, cx| {
                if let HostEvent::PlayerChanged(player) = event {
                    view.track_id = player.track_id();
                    host.services()
                        .set_tab_title(&tab_id, Some("♪ probe".into()), cx);
                    cx.notify();
                }
            }),
        })
        .into()
    }
}

impl PluginEntry for ProbeItemEntry {
    fn manifest(&self) -> &EntryManifest {
        &self.manifest
    }

    fn create_view(
        &self,
        _tab_id: SharedString,
        host: PluginHost,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        let ProbeTabState { track_ids } = host.state(cx);
        let track_id = track_ids.first().copied();
        let events = host.services().events(cx);
        cx.new(|cx| ProbeView {
            track_id,
            _events: cx.subscribe(&events, move |_, _, _, _| {}),
        })
        .into()
    }

    fn plan_command(
        &self,
        command_id: &str,
        invocation: Invocation,
        _host: &PluginHost,
        _cx: &mut App,
    ) -> Option<LaunchPlan> {
        if command_id == "look" {
            let track_id = invocation.track_ids.first().copied()?;
            return Some(LaunchPlan {
                run_id: format!("look:{track_id}"),
                state: encode_state(&ProbeTabState {
                    track_ids: invocation.track_ids,
                }),
                title: None,
            });
        }
        self.calls
            .borrow_mut()
            .push((command_id.into(), invocation));
        None
    }
}

fn install_probe(cx: &mut TestAppContext) -> (Rc<ProbeModule>, Rc<ProbeItemEntry>) {
    let (module, item) = ProbeModule::new(false);
    cx.update(|cx| {
        let mut modules = builtin_modules();
        modules.push(module.clone());
        PluginRegistry::install(cx, modules);
    });
    (module, item)
}

#[gpui_kit::test]
fn row_menu_groups_plugin_items_by_group_and_order(cx: &mut TestAppContext) {
    let (probe, _) = install_probe(cx);
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    wait_for_element(cx, window, format!("track-row-{}", ids[0]));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("track-row-{}", ids[0]), cx);
        let menu = window.within("library-row-menu-surface");
        let order = [
            "ctx-row-play",
            "ctx-plugin-probe.item-look",
            "ctx-plugin-cover-viewer.track-view",
            "ctx-plugin-spectrogram.track-inspect",
            "ctx-plugin-lyrics.track-view",
            "ctx-plugin-probe.item-fix",
            "ctx-plugin-properties-edit",
            "ctx-plugin-lyrics.track-edit",
            "ctx-row-copy",
            "ctx-row-remove-worklist",
        ];
        for [first, second] in order.array_windows() {
            assert!(
                menu.find(*first).bounds().top() < menu.find(*second).bounds().top(),
                "{first} should appear above {second}"
            );
        }
        let inspect_top = menu.find("ctx-plugin-probe.item-look").bounds().top();
        let edit_top = menu.find("ctx-plugin-probe.item-fix").bounds().top();
        for inspect_id in [
            "ctx-plugin-properties-view",
            "ctx-plugin-forensics.inspector-audit",
        ] {
            let y = menu.find(inspect_id).bounds().top();
            assert!(
                inspect_top < y && y < edit_top,
                "{inspect_id} ({y:?}) should sit inside Inspect group ({inspect_top:?}..{edit_top:?})"
            );
        }
        let transcode_sub = menu
            .find_all_by_role(gpui_kit::Role::MenuItem)
            .into_iter()
            .find(|item| item.label().is_some_and(|l| l.contains("Transcode")))
            .expect("transcode submenu item");
        let transcode_label = transcode_sub.label().unwrap().to_owned();
        assert!(
            menu.find("ctx-row-play").bounds().top() < transcode_sub.bounds().top()
                && transcode_sub.bounds().top()
                    < menu.find("ctx-row-remove-worklist").bounds().top(),
            "transcode submenu should sit inside row menu plugin actions"
        );
        window.press("escape", cx);
        PluginRegistry::install(cx, vec![probe]);
        window.right_click(format!("track-row-{}", ids[0]), cx);
        assert!(
            window
                .within("library-row-menu-surface")
                .find_all_by_role(gpui_kit::Role::MenuItem)
                .into_iter()
                .all(|item| item.label() != Some(transcode_label.as_str()))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn single_only_item_omitted_for_multi_selection_and_kept_for_single_selection(
    cx: &mut TestAppContext,
) {
    let (_, probe) = install_probe(cx);
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    wait_for_element(cx, window, format!("track-row-{}", ids[0]));
    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, cx| state.select_tracks(ids[..2].to_vec(), cx));
        window.render_frame(cx);
        window.right_click(format!("track-row-{}", ids[0]), cx);
        // Review Focus #5: SingleOnly entries omitted completely on multi-select; SingleOrMulti kept.
        assert!(window.try_find("ctx-plugin-probe.item-fix").is_none());
        assert!(window.try_find("ctx-plugin-probe.item-look").is_none());
        assert!(window.try_find("ctx-plugin-lyrics.track-view").is_none());
        assert!(window.try_find("ctx-plugin-lyrics.track-edit").is_none());
        assert!(window.find("ctx-plugin-cover-viewer.track-view").visible());
        assert!(
            window
                .find("ctx-plugin-spectrogram.track-inspect")
                .visible()
        );
        assert!(
            window
                .find("ctx-plugin-forensics.inspector-audit")
                .visible()
        );
        assert!(window.find("ctx-plugin-properties-edit").visible());
        assert!(
            window
                .within("library-row-menu-surface")
                .find_all_by_role(gpui_kit::Role::MenuItem)
                .into_iter()
                .any(|item| item.label().is_some_and(|l| l.contains("Transcode")) && item.visible())
        );
        window.press("escape", cx);
        window.right_click(format!("track-row-{}", ids[2]), cx);
        assert!(window.find("ctx-plugin-probe.item-fix").visible());
        assert_ne!(
            window.find("ctx-plugin-probe.item-fix").disabled(),
            Some(true)
        );
        assert!(window.find("ctx-plugin-lyrics.track-view").visible());
        assert!(window.find("ctx-plugin-lyrics.track-edit").visible());
        window.click("ctx-plugin-probe.item-fix", cx);
    })
    .unwrap();
    let calls = probe.calls.borrow();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1.track_ids, [ids[2]]);
}

#[gpui_kit::test]
fn plugin_submenu_passes_arguments_through_the_row_menu(cx: &mut TestAppContext) {
    let (module, probe) = ProbeModule::new(true);
    cx.update(|cx| {
        let mut modules = builtin_modules();
        modules.push(module);
        PluginRegistry::install(cx, modules);
    });
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    wait_for_element(cx, window, format!("track-row-{}", ids[0]));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("track-row-{}", ids[0]), cx);
        let more_label = rv_i18n::t(rv_core::Locale::EnUs, "shell.dock.newChat");
        let more_pos = window
            .within("library-row-menu-surface")
            .find_by_label(more_label)
            .bounds()
            .center();
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                position: more_pos,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert!(window.find("ctx-plugin-sub-probe.item-option").visible());
        window.click("ctx-plugin-sub-probe.item-option", cx);
    })
    .unwrap();
    let calls = probe.calls.borrow();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "ping");
    assert_eq!(calls[0].1.track_ids, [ids[0]]);
    assert_eq!(calls[0].1.arg.as_deref(), Some("option-value"));
}

#[gpui_kit::test]
fn two_tier_module_shares_settings_page_across_entries(cx: &mut TestAppContext) {
    install_probe(cx);
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let _ = state.add_canvas_block("probe.live", cx);
            state.open_settings(
                SettingsTab::Plugin {
                    plugin: "probe",
                    page: "probe-settings",
                },
                cx,
            );
        });
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("settings-dialog").visible());
        assert_eq!(
            state.read(cx).settings_tab(),
            SettingsTab::Plugin {
                plugin: "probe",
                page: "probe-settings",
            }
        );
        let matching_tabs = window
            .within("settings-tabs")
            .find_all_by_role(gpui_kit::Role::Tab)
            .into_iter()
            .filter(|tab| tab.label() == Some("Plugin Settings…"))
            .collect::<Vec<_>>();
        assert_eq!(matching_tabs.len(), 1);
        assert!(window.find("probe-settings-body").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn add_menu_hides_running_launchers_and_shows_unmounted(cx: &mut TestAppContext) {
    install_probe(cx);
    let Boot { window, state, .. } = boot(cx);
    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, cx| state.open_block_palette(cx));
        window.render_frame(cx);
        assert!(
            window.try_find("palette-search-input").is_none(),
            "Add Block palette must not render a search input"
        );
        // ClassicWorkbench mounts library, player, lyrics.live, and chat, so they are excluded.
        assert!(window.try_find("palette-add-library").is_none());
        assert!(window.try_find("palette-add-player").is_none());
        assert!(window.try_find("palette-add-chat").is_none());
        assert!(window.try_find("palette-add-lyrics.live").is_none());
        assert!(window.find("palette-add-transcode.queue").visible());
        assert!(window.find("palette-add-cover-viewer.live").visible());
        assert!(window.find("palette-add-peak-meter").visible());
        assert!(window.find("palette-add-probe.live").visible());
        assert!(window.try_find("palette-add-probe.item").is_none());

        // Clicking an item mounts it on the canvas and closes the palette; reopening hides it.
        window.click("palette-add-probe.live", cx);
        window.render_frame(cx);
        assert!(state.read(cx).is_entry_mounted("probe.live"));
        state.update(cx, |state, cx| state.open_block_palette(cx));
        window.render_frame(cx);
        assert!(window.try_find("palette-add-probe.live").is_none());
    })
    .unwrap();
}

fn seed_playable_tracks(state: &Entity<WorkbenchState>, cx: &mut TestAppContext) -> [i64; 2] {
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            [(1, "Alpha"), (2, "Bravo")].map(|(index, title)| {
                let path = state.app().data_dir().join(format!("{title}.wav"));
                seed_one_track(state, cx, sample_wav(&path, index, title, 60_000))
            })
        })
    })
}

fn play_probe_track(
    window: AnyWindowHandle,
    state: &Entity<WorkbenchState>,
    track_id: i64,
    cx: &mut TestAppContext,
) {
    wait_for_element(cx, window, format!("track-row-{track_id}"));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("track-row-{track_id}"), cx);
        window.click("ctx-row-play", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.read(|cx| {
            let s = state.read(cx);
            let snap = s.plugin_player_snapshot();
            s.player_worker_idle_for_test()
                && snap.committed
                && snap.track_id() == Some(track_id)
                && snap.status == PlayerStatus::Playing
        })
    });
    cx.read(|cx| {
        let snap = state.read(cx).plugin_player_snapshot();
        assert_eq!(snap.track_id(), Some(track_id));
        assert_eq!(snap.status, PlayerStatus::Playing);
    });
}

fn add_tab_from_menu(
    window: AnyWindowHandle,
    state: &Entity<WorkbenchState>,
    plugin: &str,
    cx: &mut TestAppContext,
) {
    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, cx| state.open_block_palette(cx));
        window.render_frame(cx);
        window.click(format!("palette-add-{plugin}"), cx);
        state.update(cx, |state, cx| state.set_editing_layout(false, cx));
        window.render_frame(cx);
    })
    .unwrap();
}

fn assert_probe_track(window: AnyWindowHandle, track_id: i64, cx: &mut TestAppContext) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let expected = track_id.to_string();
        assert!(
            texts(window).iter().any(|text| text.visible()
                && text.path().contains(&ElementId::from("probe-track"))
                && text.text() == expected),
            "the probe should paint track {track_id}"
        );
    })
    .unwrap();
}

fn record_playing_ids(
    host: &PluginHost,
    cx: &mut App,
) -> (Rc<RefCell<Vec<Option<i64>>>>, Subscription) {
    let ids = Rc::new(RefCell::new(Vec::new()));
    let observed = Rc::clone(&ids);
    let sub = cx.subscribe(&host.services().events(cx), move |_, event, _| {
        if let HostEvent::PlayerChanged(player) = event
            && player.committed
        {
            observed.borrow_mut().push(player.track_id());
        }
    });
    (ids, sub)
}

#[gpui_kit::test]
fn plugin_tab_store_keeps_entries_until_their_tabs_close(cx: &mut TestAppContext) {
    use rv_plugin_api::tab_store::tab_store;

    let Boot { state, .. } = boot(cx);
    let (store, first, second) = cx.update(|cx| {
        let host = state.read(cx).plugin_host(None);
        let (first, second) = state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            let first = SharedString::from(
                state
                    .add_canvas_block("cover-viewer.live", cx)
                    .expect("cover-viewer.live"),
            );
            let second = SharedString::from(
                state
                    .run_plugin_command(
                        "cover-viewer.track",
                        "view",
                        Invocation {
                            track_ids: vec![1],
                            worklist_id: None,
                            arg: None,
                        },
                        None,
                        cx,
                    )
                    .expect("cover-viewer.track"),
            );
            (first, second)
        });
        let store = tab_store::<u8>(&host, cx);
        assert_eq!(store.entity_id(), tab_store::<u8>(&host, cx).entity_id());
        assert_ne!(
            store.entity_id(),
            tab_store::<String>(&host, cx).entity_id()
        );
        store.update(cx, |store, _| {
            store
                .entries
                .extend([(first.clone(), 1), (second.clone(), 2)])
        });
        state.update(cx, |state, cx| {
            state.close_canvas_tabs_by_id(&[first.to_string()], cx);
            state.set_editing_layout(false, cx);
        });
        (store, first, second)
    });
    cx.read(|cx| {
        assert!(!store.read(cx).entries.contains_key(&first));
        assert_eq!(store.read(cx).entries.get(&second), Some(&2));
    });
}

#[gpui_kit::test]
fn player_changed_reaches_plugin_views(cx: &mut TestAppContext) {
    install_probe(cx);
    let Boot { window, state, .. } = boot(cx);
    let [a, b] = seed_playable_tracks(&state, cx);
    play_probe_track(window, &state, a, cx);
    add_tab_from_menu(window, &state, "probe.live", cx);
    assert_probe_track(window, a, cx);

    play_probe_track(window, &state, b, cx);
    assert_probe_track(window, b, cx);
}

#[gpui_kit::test]
fn plugin_decides_single_follow_tab(cx: &mut TestAppContext) {
    install_probe(cx);
    let Boot { window, state, .. } = boot(cx);
    let [a, _] = seed_playable_tracks(&state, cx);
    add_tab_from_menu(window, &state, "probe.live", cx);
    let (host, first) = cx.read(|cx| {
        let host = state.read(cx).plugin_host(None);
        let first = SharedString::from(
            state
                .read(cx)
                .workspace()
                .find_tab_by_run_id("probe.live", "live")
                .unwrap()
                .id
                .clone(),
        );
        (host, first)
    });
    add_tab_from_menu(window, &state, "transcode.queue", cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.launch_default_entry("probe.live", None, cx);
        });
    });
    cx.run_until_parked();
    cx.read(|cx| {
        let tabs: Vec<_> = state
            .read(cx)
            .workspace()
            .tabs
            .values()
            .filter(|tab| tab.plugin == "probe.live")
            .collect();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].id, first.as_str());
    });

    play_probe_track(window, &state, a, cx);
    cx.read(|cx| {
        let tab = host.services().tab(&first, cx).unwrap();
        assert_eq!(tab.title.as_deref(), Some("♪ probe"));
    });
}

#[gpui_kit::test]
fn explicit_tab_ignores_player_changed(cx: &mut TestAppContext) {
    install_probe(cx);
    let Boot { window, state, .. } = boot(cx);
    let [a, b] = seed_playable_tracks(&state, cx);
    let host = cx.read(|cx| state.read(cx).plugin_host(None));
    let (playing_ids, _sub) = cx.update(|cx| record_playing_ids(&host, cx));
    let canvas_tabs_before = cx.read(|cx| state.read(cx).workspace().tabs.len());
    wait_for_element(cx, window, format!("track-row-{a}"));
    for _ in 0..2 {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.right_click(format!("track-row-{a}"), cx);
            window.click("ctx-plugin-probe.item-look", cx);
        })
        .unwrap();
    }
    let (wid, windows_len) = cx.read(|cx| {
        let s = state.read(cx);
        assert_eq!(s.workspace().tabs.len(), canvas_tabs_before);
        let windows: Vec<_> = s
            .tool_windows()
            .values()
            .filter(|rec| rec.entry_id == "probe.item")
            .collect();
        let tab = decode_state::<ProbeTabState>(&windows[0].tab.state);
        assert_eq!(tab.track_ids, [a]);
        (windows[0].window_id.clone(), windows.len())
    });
    assert_eq!(windows_len, 1);
    let tool_window = crate::app::open_tool_window_sync_for_test(
        cx,
        state.clone(),
        wid,
        size(gpui_kit::px(640.), gpui_kit::px(480.)),
    )
    .expect("probe.item standalone tool window");
    assert_probe_track(tool_window, a, cx);

    play_probe_track(window, &state, b, cx);
    assert_eq!(*playing_ids.borrow(), [Some(b)]);
    assert_probe_track(tool_window, a, cx);
    cx.read(|cx| {
        assert!(
            state
                .read(cx)
                .tool_windows()
                .values()
                .filter(|rec| rec.entry_id == "probe.item")
                .all(|rec| rec.tab.title.is_none())
        )
    });
}

#[gpui_kit::test]
fn player_track_is_none_after_stop_and_kept_while_paused(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let [a, _] = seed_playable_tracks(&state, cx);
    let host = cx.read(|cx| state.read(cx).plugin_host(None));
    let (playing_ids, _sub) = cx.update(|cx| record_playing_ids(&host, cx));
    cx.read(|cx| assert!(host.services().player(cx).track.is_none()));
    play_probe_track(window, &state, a, cx);
    assert!(!playing_ids.borrow().is_empty());
    assert!(playing_ids.borrow().iter().all(|id| *id == Some(a)));

    let before_seek = playing_ids.borrow().len();
    cx.read(|cx| state.read(cx).app().playback().seek(5.0));
    wait_until(cx, |cx| {
        cx.read(|cx| {
            let s = state.read(cx);
            let snap = s.plugin_player_snapshot();
            s.player_worker_idle_for_test() && snap.committed && snap.current_time >= 5.0
        }) && playing_ids.borrow().len() > before_seek
    });
    assert!(playing_ids.borrow().iter().all(|id| *id == Some(a)));

    let before_pause = playing_ids.borrow().len();
    cx.update(|cx| state.update(cx, WorkbenchState::toggle_play_pause));
    wait_until(cx, |cx| {
        cx.read(|cx| {
            let s = state.read(cx);
            let snap = s.plugin_player_snapshot();
            s.player_worker_idle_for_test() && snap.committed && snap.status == PlayerStatus::Paused
        }) && playing_ids.borrow().len() > before_pause
    });
    cx.read(|cx| {
        assert_eq!(
            state.read(cx).plugin_player_snapshot().status,
            PlayerStatus::Paused
        );
        let playing = host.services().player(cx).track.expect("paused track");
        assert_eq!(playing.track_id, a);
        assert_eq!(playing.title, "Alpha");
        assert_eq!(playing.artist.as_deref(), Some("Artist"));
        assert!(!playing.has_cover);
        assert_eq!(playing.cover_hash, None);
    });
    assert!(playing_ids.borrow().iter().all(|id| *id == Some(a)));

    let before_resume = playing_ids.borrow().len();
    cx.read(|cx| state.read(cx).app().playback().toggle_play_pause());
    wait_until(cx, |cx| {
        cx.read(|cx| {
            let s = state.read(cx);
            let snap = s.plugin_player_snapshot();
            s.player_worker_idle_for_test()
                && snap.committed
                && snap.status == PlayerStatus::Playing
        }) && playing_ids.borrow().len() > before_resume
    });
    assert!(playing_ids.borrow().iter().all(|id| *id == Some(a)));

    let before_stop = playing_ids.borrow().len();
    cx.update(|cx| state.update(cx, WorkbenchState::stop_playback));
    wait_until(cx, |cx| {
        cx.read(|cx| {
            let s = state.read(cx);
            let snap = s.plugin_player_snapshot();
            s.player_worker_idle_for_test() && snap.committed && snap.status == PlayerStatus::Idle
        }) && playing_ids.borrow().len() > before_stop
            && playing_ids.borrow().last() == Some(&None)
    });
    cx.read(|cx| {
        assert_eq!(
            state.read(cx).plugin_player_snapshot().status,
            PlayerStatus::Idle
        );
        assert!(host.services().player(cx).track.is_none());
    });
    let recorded = playing_ids.borrow();
    assert!(recorded.len() > before_stop);
    let (&last, prefix) = recorded.split_last().expect("recorded player events");
    assert_eq!(last, None);
    assert!(prefix.len() >= 4);
    assert!(prefix.iter().all(|id| *id == Some(a)));
}

#[gpui_kit::test]
fn seek_or_play_track_resumes_paused_current_track_and_loads_other_track_at_offset(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    let [a, b] = seed_playable_tracks(&state, cx);
    let host = cx.read(|cx| state.read(cx).plugin_host(None));
    play_probe_track(window, &state, a, cx);

    // Pause the current track, then audition it at an offset: it must resume, not restart.
    cx.update(|cx| state.update(cx, WorkbenchState::toggle_play_pause));
    wait_until(cx, |cx| {
        cx.read(|cx| {
            let s = state.read(cx);
            let snap = s.plugin_player_snapshot();
            s.player_worker_idle_for_test() && snap.committed && snap.status == PlayerStatus::Paused
        })
    });
    cx.read(|cx| {
        assert_eq!(
            state.read(cx).plugin_player_snapshot().status,
            PlayerStatus::Paused
        )
    });

    cx.update(|cx| host.services().seek_or_play_track(a, 12.0, cx));
    wait_until(cx, |cx| {
        cx.read(|cx| {
            let s = state.read(cx);
            let snap = s.plugin_player_snapshot();
            s.player_worker_idle_for_test()
                && snap.committed
                && snap.track_id() == Some(a)
                && snap.status == PlayerStatus::Playing
                && snap.current_time >= 12.0
        })
    });
    cx.read(|cx| {
        let snapshot = state.read(cx).plugin_player_snapshot();
        assert_eq!(snapshot.track_id(), Some(a));
        assert_eq!(snapshot.status, PlayerStatus::Playing);
        assert!(
            snapshot.current_time >= 12.0,
            "resumed at {} s",
            snapshot.current_time
        );
    });

    // Another track loads directly at the offset, without flashing from 0 s.
    cx.update(|cx| host.services().seek_or_play_track(b, 30.0, cx));
    wait_until(cx, |cx| {
        cx.read(|cx| {
            let s = state.read(cx);
            let snap = s.plugin_player_snapshot();
            s.player_worker_idle_for_test()
                && snap.committed
                && snap.track_id() == Some(b)
                && snap.status == PlayerStatus::Playing
                && snap.current_time >= 30.0
        })
    });
    cx.read(|cx| {
        let snapshot = state.read(cx).plugin_player_snapshot();
        assert_eq!(snapshot.track_id(), Some(b));
        assert_eq!(snapshot.status, PlayerStatus::Playing);
        assert!(
            snapshot.current_time >= 30.0,
            "loaded at {} s",
            snapshot.current_time
        );
    });
}

fn record_closed_tabs(
    host: &PluginHost,
    cx: &mut App,
) -> (Rc<RefCell<Vec<SharedString>>>, Subscription) {
    let closed = Rc::new(RefCell::new(Vec::new()));
    let observed = Rc::clone(&closed);
    let listener = host.clone();
    let sub = cx.subscribe(&host.services().events(cx), move |_, event, cx| {
        if let HostEvent::TabClosed { tab_id } = event {
            assert!(listener.services().tab(tab_id, cx).is_none());
            observed.borrow_mut().push(tab_id.clone());
        }
    });
    (closed, sub)
}

#[gpui_kit::test]
fn tab_closed_event_fires_once(cx: &mut TestAppContext) {
    install_probe(cx);
    let Boot { state, .. } = boot(cx);
    let host = cx.read(|cx| state.read(cx).plugin_host(None));
    let (closed, _sub) = cx.update(|cx| record_closed_tabs(&host, cx));
    let [keep, single, tool_tab] = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let keep = SharedString::from(
                state
                    .run_plugin_command(
                        "probe.item",
                        "look",
                        Invocation {
                            track_ids: vec![1],
                            worklist_id: None,
                            arg: None,
                        },
                        None,
                        cx,
                    )
                    .unwrap(),
            );
            let single = SharedString::from(
                state
                    .run_plugin_command(
                        "probe.item",
                        "look",
                        Invocation {
                            track_ids: vec![2],
                            worklist_id: None,
                            arg: None,
                        },
                        None,
                        cx,
                    )
                    .unwrap(),
            );
            let tool_tab = SharedString::from(
                state
                    .run_plugin_command(
                        "properties",
                        "edit",
                        Invocation {
                            track_ids: vec![1],
                            worklist_id: None,
                            arg: None,
                        },
                        None,
                        cx,
                    )
                    .unwrap(),
            );
            [keep, single, tool_tab]
        })
    });
    cx.update(|cx| {
        host.services().close_tab(&single, cx);
        host.services().close_tab(&single, cx);
        let wid = state.read(cx).tool_window_id_for_tab(&tool_tab).unwrap();
        state.update(cx, |state, cx| {
            state.finish_close_tool_window(&wid, cx);
            state.finish_close_tool_window(&wid, cx);
        });
    });
    assert_eq!(*closed.borrow(), [single, tool_tab]);
    cx.read(|cx| assert!(host.services().tab(&keep, cx).is_some()));
}

#[gpui_kit::test]
fn workspace_tab_close_for_synced_and_settings_removals(cx: &mut TestAppContext) {
    install_probe(cx);
    let Boot { state, .. } = boot(cx);
    let host = cx.read(|cx| state.read(cx).plugin_host(None));
    let [synced, patched, kept] = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut workspace = WorkspaceState::from_preset(rv_core::LayoutPresetId::Blank);
            let ids = [1_i64, 2, 3].map(|track_id| {
                let tab_id = format!("probe-item-{track_id}");
                workspace.tabs.insert(
                    tab_id.clone(),
                    rv_core::TabRecord {
                        id: tab_id.clone(),
                        plugin: "probe.item".into(),
                        run_id: format!("look:{track_id}"),
                        title: None,
                        state: serde_json::json!({ "track_ids": [track_id] }),
                    },
                );
                let col = u16::try_from((track_id - 1) * 8).unwrap();
                workspace.items.push(rv_core::CanvasItem::Block {
                    id: format!("probe-block-{track_id}"),
                    tab_id: tab_id.clone(),
                    rect: rv_core::GridRect::new(col, 0, 8, 8),
                });
                SharedString::from(tab_id)
            });
            workspace.normalize();
            state.apply_synced_workspace(workspace, "seed", cx);
            ids
        })
    });
    let (closed, _sub) = cx.update(|cx| record_closed_tabs(&host, cx));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut workspace = state.workspace().clone();
            workspace.tabs.remove(synced.as_str()).unwrap();
            workspace.normalize();
            state.apply_synced_workspace(workspace.clone(), "remote", cx);
            state.apply_synced_workspace(workspace, "remote", cx);
        });
    });
    assert_eq!(closed.borrow().as_slice(), std::slice::from_ref(&synced));
    cx.read(|cx| {
        assert!(host.services().tab(&kept, cx).is_some());
        assert!(host.services().tab(&patched, cx).is_some());
    });

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut workspace = state.workspace().clone();
            workspace.tabs.remove(patched.as_str()).unwrap();
            workspace.normalize();
            state.patch_settings(
                SettingsPatch {
                    workspace: Some(Some(workspace)),
                    ..SettingsPatch::default()
                },
                cx,
            );
        });
    });
    assert_eq!(*closed.borrow(), [synced, patched]);
    cx.read(|cx| assert!(host.services().tab(&kept, cx).is_some()));
}

#[gpui_kit::test]
fn workspace_tab_close_for_sanitized_unknown_plugin(cx: &mut TestAppContext) {
    install_probe(cx);
    let Boot { state, .. } = boot(cx);
    let host = cx.read(|cx| state.read(cx).plugin_host(None));
    let id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut workspace = WorkspaceState::from_preset(rv_core::LayoutPresetId::Blank);
            let tab_id = "probe-item-sanitize".to_owned();
            workspace.tabs.insert(
                tab_id.clone(),
                rv_core::TabRecord {
                    id: tab_id.clone(),
                    plugin: "probe.item".into(),
                    run_id: "look:1".into(),
                    title: None,
                    state: serde_json::json!({ "track_ids": [1_i64] }),
                },
            );
            workspace.items.push(rv_core::CanvasItem::Block {
                id: "probe-block-sanitize".into(),
                tab_id: tab_id.clone(),
                rect: rv_core::GridRect::new(0, 0, 8, 8),
            });
            workspace.normalize();
            state.apply_synced_workspace(workspace, "seed", cx);
            SharedString::from(tab_id)
        })
    });
    let (closed, _sub) = cx.update(|cx| record_closed_tabs(&host, cx));
    cx.update(|cx| {
        PluginRegistry::install(cx, builtin_modules());
        state.update(cx, |state, cx| {
            let workspace = state.workspace().clone();
            state.apply_synced_workspace(workspace.clone(), "remote", cx);
            state.apply_synced_workspace(workspace, "remote", cx);
            state.workspace().validate().unwrap();
        });
    });
    assert_eq!(*closed.borrow(), [id]);
}

#[gpui_kit::test]
fn rebind_tab_run_id_rejects_empty_and_collisions_and_preserves_view_identity(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    let chat_new = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            state.apply_layout_preset(rv_core::LayoutPresetId::Blank, cx);
            let tab = state.add_canvas_block("chat", cx).unwrap();
            state.set_editing_layout(false, cx);
            tab
        })
    });
    let session_42 = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state
                .run_plugin_command(
                    "chat",
                    "open-session",
                    Invocation {
                        track_ids: vec![],
                        worklist_id: None,
                        arg: Some("99".into()),
                    },
                    None,
                    cx,
                )
                .unwrap()
        })
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.rebind_tab_run_id(&session_42, "session:42".into(), cx);
        });
    });
    let _ = &session_42;
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
    let window_id = window.window_id();
    let mounted_before = cx.read(|cx| {
        state
            .read(cx)
            .tab_runtime
            .view(window_id, &chat_new)
            .expect("mounted blank chat view")
            .entity_id()
    });
    let host = cx.read(|cx| state.read(cx).plugin_host(None));
    let state_events = Rc::new(RefCell::new(Vec::new()));
    let observed = Rc::clone(&state_events);
    let _sub = cx.update(|cx| {
        cx.subscribe(&host.services().events(cx), move |_, event, _| {
            if let HostEvent::TabStateChanged { tab_id } = event {
                observed.borrow_mut().push(tab_id.to_string());
            }
        })
    });

    // Empty and colliding run_id rejected without mutating state.
    cx.update(|cx| {
        assert!(
            !host
                .services()
                .rebind_tab_run_id(&chat_new, String::new(), cx)
        );
        assert!(
            !host
                .services()
                .rebind_tab_run_id(&chat_new, "session:42".into(), cx)
        );
        let state = state.read(cx);
        assert!(state.workspace().validate().is_ok());
        assert!(state_events.borrow().is_empty());

        // Valid promotion preserves tab.id and mounted AnyView entity identity.
        assert!(
            host.services()
                .rebind_tab_run_id(&chat_new, "session:1".into(), cx)
        );
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
    cx.read(|cx| {
        let state = state.read(cx);
        assert!(state.workspace().validate().is_ok());
        assert_eq!(state.workspace().tabs[&chat_new].run_id, "session:1");
        assert!(host.services().has_running_tab("chat", "session:1", cx));
        assert_eq!(
            state
                .tab_runtime
                .view(window_id, &chat_new)
                .expect("view stays mounted without retirement")
                .entity_id(),
            mounted_before
        );
    });
    assert_eq!(*state_events.borrow(), vec![chat_new]);
}

#[gpui_kit::test]
fn open_plugin_tab_dedups_and_sanitizes_invalid_workspace_run_ids(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let first = state
                .run_plugin_command(
                    "properties",
                    "edit",
                    Invocation {
                        track_ids: vec![7],
                        worklist_id: None,
                        arg: None,
                    },
                    None,
                    cx,
                )
                .unwrap();
            assert_eq!(
                state
                    .run_plugin_command(
                        "properties",
                        "edit",
                        Invocation {
                            track_ids: vec![7],
                            worklist_id: None,
                            arg: None,
                        },
                        None,
                        cx,
                    )
                    .unwrap(),
                first
            );
            state.set_editing_layout(true, cx);
            let popped = state.add_canvas_block("lyrics.live", cx).unwrap();
            assert_eq!(state.add_canvas_block("lyrics.live", cx).unwrap(), popped);
            state.set_editing_layout(false, cx);
            let tool_lyrics = state.launch_default_entry("lyrics.live", None, cx).unwrap();
            assert_eq!(
                state.launch_default_entry("lyrics.live", None, cx).unwrap(),
                tool_lyrics
            );
            (first, popped)
        })
    });
    cx.read(|cx| {
        let state = state.read(cx);
        assert_eq!(
            state
                .tool_windows()
                .values()
                .filter(|rec| rec.entry_id == "properties" && rec.tab.run_id == "tracks:7")
                .count(),
            1
        );
        assert_eq!(
            state
                .workspace()
                .tabs
                .values()
                .filter(|tab| tab.plugin == "lyrics.live" && tab.run_id == "live")
                .count(),
            1
        );
        assert!(state.find_tab_record(&ids.0).is_some());
        assert!(state.workspace().tabs.contains_key(&ids.1));
    });

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut workspace = WorkspaceState::default();
            let mut blank = state.workspace().tabs[&ids.1].clone();
            blank.id = "bad-empty".into();
            blank.run_id.clear();
            let mut dup_a = state.workspace().tabs[&ids.1].clone();
            dup_a.id = "dup-a".into();
            let mut dup_b = dup_a.clone();
            dup_b.id = "dup-b".into();
            workspace.tabs.insert("bad-empty".into(), blank);
            workspace.tabs.insert("dup-a".into(), dup_a);
            workspace.tabs.insert("dup-b".into(), dup_b);

            let sanitized =
                crate::state::sanitize_workspace(workspace.clone(), PluginRegistry::global(cx));
            assert!(sanitized.validate().is_ok());
            assert!(!sanitized.tabs.contains_key("bad-empty"));
            assert!(!sanitized.tabs.contains_key("dup-b"));

            state.apply_synced_workspace(workspace, "remote", cx);
            assert!(!state.workspace().tabs.contains_key("bad-empty"));
            assert!(!state.workspace().tabs.contains_key("dup-b"));
            assert!(state.workspace().validate().is_ok());
        });
    });
}

#[gpui_kit::test]
fn selection_library_and_cover_events_expose_updated_state(cx: &mut TestAppContext) {
    #[derive(Debug, PartialEq, Eq)]
    enum Change {
        Selection(Vec<i64>),
        Library(u64),
        Covers(u64),
    }

    let Boot { state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    let [a, b] = [ids[0], ids[1]];
    let changes = Rc::new(RefCell::new(Vec::new()));
    let (revision, tick, _sub) = cx.update(|cx| {
        let snapshot = state.read(cx);
        let revision = snapshot.library_revision();
        let tick = snapshot.cover_tick().read(cx).0;
        let host = snapshot.plugin_host(None);
        let observed = Rc::clone(&changes);
        let state = state.clone();
        let sub = cx.subscribe(&host.services().events(cx), move |_, event, cx| {
            let state = state.read(cx);
            let change = match event {
                HostEvent::SelectionChanged => {
                    let selection = state.selection_slice().read(cx);
                    Change::Selection(selection.selected_track_ids().to_vec())
                }
                HostEvent::LibraryChanged { revision } => {
                    assert_eq!(*revision, state.library_revision());
                    Change::Library(*revision)
                }
                HostEvent::CoversChanged => Change::Covers(state.cover_tick().read(cx).0),
                _ => return,
            };
            observed.borrow_mut().push(change);
        });
        (revision, tick, sub)
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_tracks(vec![a], cx);
            state.select_tracks(vec![a], cx);
            state.reload_tracks(cx);
            state.reload_library(cx);
            let cover = image::Frame::new(image::RgbaImage::new(2, 2));
            let image = Arc::new(gpui_kit::RenderImage::new([cover]));
            state.seed_cover_image(a, None, image, cx);
            assert!(state.resolve_cover_image(b, None, cx).is_none());
        });
    });
    cx.run_until_parked();
    assert_eq!(
        *changes.borrow(),
        [
            Change::Selection(vec![a]),
            Change::Library(revision + 1),
            Change::Covers(tick + 1),
            Change::Covers(tick + 2),
        ]
    );
}

#[gpui_kit::test]
fn notify_plugin_settings_changed_broadcasts_plugin_event(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let host = cx.read(|cx| state.read(cx).plugin_host(None));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let observed = Rc::clone(&seen);
    let _sub = cx.update(|cx| {
        cx.subscribe(&host.services().events(cx), move |_, event, _| {
            if let HostEvent::PluginSettingsChanged { plugin } = event {
                observed.borrow_mut().push(*plugin);
            }
        })
    });
    cx.update(|cx| host.services().notify_plugin_settings_changed("lyrics", cx));
    assert_eq!(*seen.borrow(), vec!["lyrics"]);
}

#[gpui_kit::test]
fn command_center_runs_plugin_command(cx: &mut TestAppContext) {
    let (_, probe) = install_probe(cx);
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, cx| state.select_tracks(vec![ids[0]], cx));
        window.render_frame(cx);
        window.press(
            if cfg!(target_os = "macos") {
                "cmd-k"
            } else {
                "ctrl-k"
            },
            cx,
        );
        window.render_frame(cx);
        assert!(window.find("command-center-input").visible());
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| window.input("ping", cx))
        .unwrap();
    let worklist = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(state.read(cx).command_center_query(), "ping");
            assert!(window.find("command-item-0").visible());
            window.press("enter", cx);
            state.read(cx).active_worklist_id()
        })
        .unwrap();
    let calls = probe.calls.borrow();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "ping");
    assert_eq!(calls[0].1.track_ids, [ids[0]]);
    assert_eq!(calls[0].1.worklist_id, worklist);
    assert_eq!(calls[0].1.arg, None);
}

#[gpui_kit::test]
fn properties_opens_one_tab_per_file_and_one_per_set(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    let [a, b] = [ids[0], ids[1]];
    for track_ids in [vec![a], vec![a], vec![a, b], vec![b, a]] {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                let invocation = Invocation {
                    track_ids,
                    worklist_id: state.active_worklist_id(),
                    arg: None,
                };
                state.run_plugin_command("properties", "edit", invocation, None, cx);
            })
        });
    }
    cx.read(|cx| {
        let state = state.read(cx);
        let mut tabs: Vec<_> = state
            .tool_windows()
            .values()
            .filter_map(|rec| PropertiesTabState::from_record(&rec.tab))
            .map(|tab| tab.track_ids)
            .collect();
        tabs.sort();
        assert_eq!(tabs, [vec![a], vec![a, b]]);
        assert_eq!(state.tool_windows().len(), 2);
    });
}

#[gpui_kit::test]
fn dirty_plugin_tab_still_guards_close_and_quit(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let track = sample_wav(&state.app().data_dir().join("draft.wav"), 1, "Alpha", 1000);
            seed_one_track(state, cx, track)
        })
    });
    wait_for_element(cx, window, format!("track-row-{id}"));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("track-row-{id}"), cx);
        window.click("ctx-plugin-properties-edit", cx);
    })
    .unwrap();
    let (wid, tab) = cx.read(|cx| {
        let rec = state.read(cx).tool_windows().values().next().unwrap();
        (rec.window_id.clone(), rec.tab.id.clone())
    });
    let tool_task = cx.update(|cx| crate::app::open_tool_window(state.clone(), wid.clone(), cx));
    let tool_win = rv_ui_kit::test_support::resolve_test_task(cx, tool_task).unwrap();
    let title = format!("track-field-{tab}-TITLE");
    wait_for_element(cx, tool_win, title.clone());
    cx.update_window(tool_win, |_, window, cx| {
        assert_ne!(window.find(title.clone()).disabled(), Some(true));
        window.click(title, cx);
    })
    .unwrap();
    edit_text(cx, tool_win, " edited");
    cx.update_window(tool_win, |_, window, cx| {
        window.activate_window();
        assert!(state.read(cx).tab_dirty(&tab, cx));
    })
    .unwrap();
    cx.dispatch_action(tool_win, crate::actions::CloseWindow);
    crate::test_support::render(cx, tool_win);
    cx.update_window(tool_win, |_, window, cx| {
        assert!(window.find("tool-window-discard-dialog").visible());
        window.click("tool-window-discard-cancel", cx);
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, cx| assert!(!state.request_quit(cx)));
        window.render_frame(cx);
        assert!(window.find("quit-guard-card").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn removed_menu_actions_are_gone(cx: &mut TestAppContext) {
    assert_eq!(MenuAction::ALL.len(), 41);
    let Boot { window, state, .. } = boot(cx);
    let open_meter = cx.read(|cx| {
        let state = state.read(cx);
        let locale = state.locale();
        let copy = rv_i18n::menu_copy(locale);
        let menus = crate::menu::build_gpui_menus(state.menu_state(), cx);
        let edit = menus
            .iter()
            .find(|menu| menu.name.as_ref() == copy.edit)
            .unwrap();
        for (plugin, command, key) in [
            ("transcode.dispatch", "add", "transcode.dispatch.name"),
            ("properties", "edit", "properties.command.edit"),
        ] {
            assert!(
                edit.items.iter().any(|item| matches!(item,
                    MenuItem::Action { name, action, .. }
                        if name.as_ref() == rv_i18n::t(locale, key)
                        && action.as_any().downcast_ref::<crate::actions::RunPluginCommand>()
                            .is_some_and(|action| action.plugin == plugin && action.command == command)
                )),
                "missing menu action {plugin}/{command}"
            );
        }
        let view = menus
            .iter()
            .find(|menu| menu.name.as_ref() == copy.view)
            .unwrap();
        let plugins_title = rv_i18n::t(locale, "shell.dock.emptyHint");
        let plugins = view
            .items
            .iter()
            .find_map(|item| match item {
                MenuItem::Submenu(menu) if menu.name.as_ref() == plugins_title => Some(menu),
                _ => None,
            })
            .unwrap();
        let commands: Vec<_> = plugins
            .items
            .iter()
            .filter_map(|item| match item {
                MenuItem::Action { action, .. } => {
                    action.as_any().downcast_ref::<crate::actions::OpenPlugin>()
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            commands
                .iter()
                .map(|action| action.plugin.as_str())
                .collect::<Vec<_>>(),
            [
                "library",
                "player",
                "cover-viewer.live",
                "lyrics.live",
                "peak-meter",
                "spectrum",
                "oscilloscope",
                "spectrogram.live",
                "forensics.inspector",
                "chat",
                "transcode.queue",
                "dsp.studio",
            ]
        );
        commands
            .into_iter()
            .find(|action| action.plugin == "peak-meter")
            .expect("peak-meter menu action")
            .clone()
    });
    let ids = seed_tracks(&state, cx);
    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(Box::new(open_meter), cx);
    })
    .unwrap();
    cx.read(|cx| {
        let s = state.read(cx);
        assert!(!s.is_entry_mounted("peak-meter"));
        assert!(
            s.tool_windows()
                .values()
                .any(|tw| tw.entry_id == "peak-meter")
        );
    });
    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, cx| state.select_tracks(ids[..2].to_vec(), cx));
        window.press(
            if cfg!(target_os = "macos") {
                "cmd-e"
            } else {
                "ctrl-e"
            },
            cx,
        );
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        let transcode = crate::actions::RunPluginCommand {
            plugin: "transcode.dispatch".into(),
            command: "add".into(),
        };
        assert!(!window.bindings_for_action(&transcode).is_empty());
        window.press(
            if cfg!(target_os = "macos") {
                "cmd-t"
            } else {
                "ctrl-t"
            },
            cx,
        );
    })
    .unwrap();
    cx.read(|cx| {
        let state = state.read(cx);
        let props = state
            .tool_windows()
            .values()
            .find(|rec| rec.entry_id == "properties")
            .and_then(|rec| PropertiesTabState::from_record(&rec.tab))
            .unwrap();
        let transcode = state
            .tool_windows()
            .values()
            .find(|rec| rec.entry_id == "transcode.dispatch")
            .expect("transcode shortcut opens standalone dispatch tool window");
        assert_eq!(props.track_ids, ids[..2]);
        assert_eq!(
            transcode.tab.state["targetTrackIds"],
            serde_json::json!(ids[..2])
        );
    });
}
