use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    App, AppContext as _, Entity, Pixels, RenderImage, SharedString, Size, TestAppContext, Window,
    px, size,
};
use rv_app::AppService;
use rv_components::ToastTone;
use rv_core::{FieldAction, Locale, TabRecord, WorklistSummary, canonical_tracks_run_id};
use rv_plugin_api::{
    CoverLoad, HostEventBus, HostServices, Invocation, KeepAliveId, KeepAliveKind, MenuContext,
    NativeMenuSlot, PlayerSnapshot, PluginHost, ReopenAction, ResolvedTrackMenuItem,
    SelectionScope, SurfaceKind, TabVisibility, decode_state, encode_state,
};
use serde_json::Value;
use tokio::runtime::Handle;
use tokio::task::AbortHandle;
use uuid::Uuid;

use crate::PropertiesView;
use crate::legacy_compat::{compute_fields_delta, parse_image_dimensions, write_exported_cover};
use crate::state::{
    PROPERTIES_PLUGIN, PropertiesMode, PropertiesSubTab, PropertiesTabState, TrackDraftVersion,
};

macro_rules! unused_services {
    ($(fn $name:ident(&self $(, $arg:ident: $ty:ty)* $(,)?) $(-> $ret:ty)?;)*) => {
        $(fn $name(&self $(, $arg: $ty)*) $(-> $ret)? {
            unreachable!("unused test host service: {}", stringify!($name))
        })*
    };
}

struct FakeHost {
    tabs: RefCell<BTreeMap<String, TabRecord>>,
    track_titles: BTreeMap<i64, String>,
    active_worklist: Option<i64>,
    events: Entity<HostEventBus>,
    app: Option<Arc<AppService>>,
    tokio_handle: Option<Handle>,
    last_batch: RefCell<Option<i64>>,
    toasts: RefCell<Vec<(String, ToastTone)>>,
}

impl FakeHost {
    fn with_tabs(tabs: Vec<TabRecord>, cx: &mut TestAppContext) -> Rc<Self> {
        let map = tabs
            .into_iter()
            .map(|tab| (tab.id.clone(), tab))
            .collect::<BTreeMap<_, _>>();
        let events = cx.update(|cx| cx.new(|_| HostEventBus));
        Rc::new(Self {
            tabs: RefCell::new(map),
            track_titles: BTreeMap::from([(42, "Track 42".to_owned())]),
            active_worklist: Some(7),
            events,
            app: None,
            tokio_handle: None,
            last_batch: RefCell::new(None),
            toasts: RefCell::new(Vec::new()),
        })
    }

    fn with_app(
        app: Arc<AppService>,
        tokio_handle: Handle,
        tabs: Vec<TabRecord>,
        cx: &mut TestAppContext,
    ) -> Rc<Self> {
        let map = tabs
            .into_iter()
            .map(|tab| (tab.id.clone(), tab))
            .collect::<BTreeMap<_, _>>();
        let events = cx.update(|cx| cx.new(|_| HostEventBus));
        Rc::new(Self {
            tabs: RefCell::new(map),
            track_titles: BTreeMap::new(),
            active_worklist: Some(1),
            events,
            app: Some(app),
            tokio_handle: Some(tokio_handle),
            last_batch: RefCell::new(None),
            toasts: RefCell::new(Vec::new()),
        })
    }
}

impl HostServices for FakeHost {
    fn app(&self, _cx: &App) -> Arc<AppService> {
        self.app.clone().expect("FakeHost::with_app required")
    }

    fn tokio(&self, _cx: &App) -> Handle {
        self.tokio_handle
            .clone()
            .expect("FakeHost::with_app required")
    }

    fn theme(&self, _cx: &App) -> rv_ui_kit::theme::MonoTheme {
        rv_ui_kit::theme::MonoTheme::resolve(
            rv_core::ColorThemeId::ArchivalStone,
            rv_core::ThemePreference::Dark,
            true,
        )
    }

    fn is_rtl(&self, _cx: &App) -> bool {
        false
    }

    fn note_text_editing(&self, _active: bool, _cx: &mut App) {}

    fn pane_size(&self, _tab_id: &str, _window: &Window, _cx: &App) -> Size<Pixels> {
        size(px(680.), px(560.))
    }

    fn cover_thumbnail(
        &self,
        _track_id: i64,
        _cover_hash: Option<&str>,
        _cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        None
    }

    fn cover_full(&self, _track_id: i64, _cover_hash: Option<&str>, _cx: &mut App) -> CoverLoad {
        CoverLoad::Missing
    }

    fn locale(&self, _cx: &App) -> Locale {
        Locale::EnUs
    }

    fn events(&self, _cx: &App) -> Entity<HostEventBus> {
        self.events.clone()
    }

    fn tab(&self, tab_id: &str, _cx: &App) -> Option<TabRecord> {
        self.tabs.borrow().get(tab_id).cloned()
    }

    fn set_tab_state(&self, tab_id: &str, state: Value, _cx: &mut App) {
        if let Some(tab) = self.tabs.borrow_mut().get_mut(tab_id) {
            tab.state = state;
        }
    }

    fn set_tab_state_quiet(&self, tab_id: &str, state: Value, _cx: &mut App) {
        if let Some(tab) = self.tabs.borrow_mut().get_mut(tab_id) {
            tab.state = state;
        }
    }

    fn drafts_changed(&self, _cx: &mut App) {}

    fn tab_visibility(&self, _tab_id: &str, _cx: &App) -> TabVisibility {
        TabVisibility::Visible
    }

    fn acquire_keep_alive(
        &self,
        _tab_id: &str,
        _kind: KeepAliveKind,
        _ttl: Duration,
        _cx: &mut App,
    ) -> KeepAliveId {
        KeepAliveId(1)
    }

    fn renew_keep_alive(&self, _id: KeepAliveId, _ttl: Duration, _cx: &mut App) -> bool {
        true
    }

    fn release_keep_alive(&self, _id: KeepAliveId, _cx: &mut App) {}

    fn register_tab_task(
        &self,
        _tab_id: &str,
        _abort: AbortHandle,
        _cancel: Option<Box<dyn FnOnce() + Send>>,
        _keep_alive: Option<KeepAliveId>,
        _cx: &mut App,
    ) -> u64 {
        1
    }

    fn unregister_tab_task(&self, _task_id: u64, _cx: &mut App) {}

    fn last_edit_batch_id(&self, _cx: &App) -> Option<i64> {
        *self.last_batch.borrow()
    }

    fn set_last_edit_batch_id(&self, id: Option<i64>, _cx: &mut App) {
        *self.last_batch.borrow_mut() = id;
    }

    fn reload_after_write(&self, _cx: &mut App) {}

    fn push_toast(&self, message: String, tone: ToastTone, _cx: &mut App) {
        self.toasts.borrow_mut().push((message, tone));
    }

    fn active_worklist_id(&self, _cx: &App) -> Option<i64> {
        self.active_worklist
    }

    fn cached_track_title(&self, track_id: i64, _cx: &App) -> Option<String> {
        self.track_titles.get(&track_id).cloned()
    }

    unused_services! {
        fn open_cover_lightbox(&self, _track_id: i64, _title: String, _subtitle: Option<String>, _window: &mut Window, _cx: &mut App);
        fn notify_plugin_settings_changed(&self, _plugin: &'static str, _cx: &mut App);
        fn set_tab_state_and_title(&self, _tab_id: &str, _state: Value, _title: Option<String>, _cx: &mut App);
        fn set_tab_title(&self, _tab_id: &str, _title: Option<String>, _cx: &mut App);
        fn has_running_tab(&self, _entry_id: &str, _run_id: &str, _cx: &App) -> bool;
        fn rebind_tab_run_id(&self, _tab_id: &str, _new_run_id: String, _cx: &mut App) -> bool;
        fn launch_default(&self, _entry_id: &'static str, _cx: &mut App);
        fn close_tab(&self, _tab_id: &str, _cx: &mut App);
        fn worklists(&self, _cx: &App) -> Vec<WorklistSummary>;
        fn selected_track_ids(&self, _cx: &App) -> Arc<[i64]>;
        fn active_track_id(&self, _cx: &App) -> Option<i64>;
        fn locate_track(&self, _track_id: i64, _worklist_id: Option<i64>, _cx: &mut App);
        fn import_paths_to_worklist(&self, _paths: Vec<String>, _worklist_id: Option<i64>, _cx: &mut App);
        fn reload_library(&self, _cx: &mut App);
        fn modal_open(&self, _cx: &App) -> bool;
        fn open_settings_page(&self, _plugin: &'static str, _page: &'static str, _cx: &mut App);
        fn bump_ai_catalog(&self, _cx: &mut App);
        fn native_dialogs_enabled(&self, _cx: &App) -> bool;
        fn player(&self, _cx: &App) -> PlayerSnapshot;
        fn seek_or_play_track(&self, _track_id: i64, _seconds: f64, _cx: &mut App);
        fn run_plugin_command(&self, _plugin: &'static str, _command: &'static str, _invocation: Invocation, _cx: &mut App);
        fn track_menu_items(&self, _ctx: &MenuContext, _cx: &App) -> Vec<ResolvedTrackMenuItem>;
        fn set_selection(&self, _worklist_id: Option<i64>, _selected_ids: Arc<[i64]>, _active_id: Option<i64>, _cx: &mut App);
        fn search_query(&self, _cx: &App) -> Option<SharedString>;
    }
}

#[test]
fn module_exposes_single_or_multi_entry_without_launcher() {
    let module = crate::module();
    assert_eq!(module.id(), "properties");
    assert_eq!(module.name_key(), "properties.menu.view");
    assert!(module.settings_pages().is_empty());
    assert_eq!(module.entries().len(), 1);

    let manifest = module.entries()[0].manifest();
    assert_eq!(manifest.id, "properties");
    assert_eq!(manifest.module_id, "properties");
    assert_eq!(manifest.selection, SelectionScope::SingleOrMulti);
    assert!(manifest.launcher.is_none());
    assert_eq!(
        manifest.surface,
        SurfaceKind::ToolWindow {
            default_size: size(px(680.), px(560.)),
        }
    );
    assert_eq!(manifest.min_size, size(px(440.), px(380.)));
    assert_eq!(manifest.menu_items.len(), 2);
    assert_eq!(manifest.commands.len(), 2);

    let edit = &manifest.commands[0];
    assert_eq!(edit.id, "edit");
    assert_eq!(edit.selection, SelectionScope::SingleOrMulti);
    assert_eq!(edit.native_menu, Some(NativeMenuSlot::Edit));
    assert!(!edit.hidden);
    assert_eq!(edit.shortcuts.len(), 1);
    assert_eq!(edit.shortcuts[0].mac, "cmd-e");
    assert_eq!(edit.shortcuts[0].other, "ctrl-e");

    let view = &manifest.commands[1];
    assert_eq!(view.id, "view");
    assert_eq!(view.selection, SelectionScope::SingleOrMulti);
    assert_eq!(view.native_menu, None);
    assert!(!view.hidden);

    assert_eq!(
        canonical_tracks_run_id(&[9, 3, 9]),
        Some("tracks:3,9".into())
    );
}

#[gpui_kit::test]
fn plan_command_uses_canonical_run_id_and_subject_diff_uses_run_id(cx: &mut TestAppContext) {
    let services = FakeHost::with_tabs(Vec::new(), cx);
    let host = PluginHost::new(services, None);
    let module = crate::module();
    let entry = &module.entries()[0];

    cx.update(|cx| {
        assert_eq!(
            entry.plan_default(&host, cx),
            None,
            "properties has no no-arg launcher"
        );
        assert_eq!(
            entry.plan_command(
                "unknown",
                Invocation {
                    track_ids: vec![42],
                    worklist_id: None,
                    arg: None,
                },
                &host,
                cx,
            ),
            None
        );
        assert_eq!(
            entry.plan_command(
                "edit",
                Invocation {
                    track_ids: vec![0, -1],
                    worklist_id: None,
                    arg: None,
                },
                &host,
                cx,
            ),
            None
        );

        let single = entry
            .plan_command(
                "view",
                Invocation {
                    track_ids: vec![42],
                    worklist_id: None,
                    arg: None,
                },
                &host,
                cx,
            )
            .expect("single track view plan");
        assert_eq!(single.run_id, "tracks:42");
        assert_eq!(single.title.as_deref(), Some("Track 42"));
        let single_state: PropertiesTabState = decode_state(&single.state);
        assert_eq!(single_state.track_ids, vec![42]);
        assert_eq!(single_state.worklist_id, Some(7));
        assert_eq!(single_state.mode, PropertiesMode::View);

        let batch = entry
            .plan_command(
                "edit",
                Invocation {
                    track_ids: vec![9, -3, 3, 9],
                    worklist_id: Some(12),
                    arg: None,
                },
                &host,
                cx,
            )
            .expect("batch edit plan");
        assert_eq!(batch.run_id, "tracks:3,9");
        assert_eq!(batch.title, Some(host.t("properties.batch.title", cx)));
        let batch_state: PropertiesTabState = decode_state(&batch.state);
        assert_eq!(batch_state.track_ids, vec![9, 3]);
        assert_eq!(batch_state.worklist_id, Some(12));
        assert_eq!(batch_state.mode, PropertiesMode::Edit);
    });

    let tab_a = TabRecord {
        id: "t1".to_owned(),
        plugin: PROPERTIES_PLUGIN.to_owned(),
        run_id: "tracks:3,9".to_owned(),
        title: None,
        state: encode_state(&PropertiesTabState {
            track_ids: vec![9, 3],
            ..PropertiesTabState::default()
        }),
    };
    let tab_reordered = TabRecord {
        id: "t1".to_owned(),
        plugin: PROPERTIES_PLUGIN.to_owned(),
        run_id: "tracks:3,9".to_owned(),
        title: None,
        state: encode_state(&PropertiesTabState {
            track_ids: vec![3, 9],
            ..PropertiesTabState::default()
        }),
    };
    let tab_other = TabRecord {
        id: "t1".to_owned(),
        plugin: PROPERTIES_PLUGIN.to_owned(),
        run_id: "tracks:1,3,9".to_owned(),
        title: None,
        state: Value::Null,
    };
    assert!(!entry.tab_subject_changed(&tab_a, &tab_reordered));
    assert!(entry.tab_subject_changed(&tab_a, &tab_other));
}

#[gpui_kit::test]
fn on_reopen_switches_clean_mode_and_protects_dirty_or_saving_drafts(cx: &mut TestAppContext) {
    let single_clean = PropertiesTabState {
        track_ids: vec![42],
        worklist_id: Some(7),
        mode: PropertiesMode::Edit,
        ..PropertiesTabState::default()
    };
    let mut single_dirty = single_clean.clone();
    assert!(single_dirty.replace_draft_version(
        None,
        Some(TrackDraftVersion::edited(
            Uuid::new_v4(),
            BTreeMap::from([("TITLE".to_owned(), "Draft Title".to_owned())]),
        )),
    ));
    let batch_state = PropertiesTabState {
        track_ids: vec![9, 3],
        worklist_id: Some(7),
        mode: PropertiesMode::Edit,
        ..PropertiesTabState::default()
    };
    let services = FakeHost::with_tabs(
        vec![
            TabRecord {
                id: "single-clean".to_owned(),
                plugin: PROPERTIES_PLUGIN.to_owned(),
                run_id: "tracks:42".to_owned(),
                title: Some("Track 42".to_owned()),
                state: encode_state(&single_clean),
            },
            TabRecord {
                id: "single-dirty".to_owned(),
                plugin: PROPERTIES_PLUGIN.to_owned(),
                run_id: "tracks:42".to_owned(),
                title: Some("Track 42".to_owned()),
                state: encode_state(&single_dirty),
            },
            TabRecord {
                id: "single-saving".to_owned(),
                plugin: PROPERTIES_PLUGIN.to_owned(),
                run_id: "tracks:42".to_owned(),
                title: Some("Track 42".to_owned()),
                state: encode_state(&single_clean),
            },
            TabRecord {
                id: "batch".to_owned(),
                plugin: PROPERTIES_PLUGIN.to_owned(),
                run_id: "tracks:3,9".to_owned(),
                title: None,
                state: encode_state(&batch_state),
            },
        ],
        cx,
    );
    let module = crate::module();
    let entry = &module.entries()[0];
    let single_inv = Invocation {
        track_ids: vec![42],
        worklist_id: Some(7),
        arg: None,
    };
    let batch_inv = Invocation {
        track_ids: vec![3, 9],
        worklist_id: Some(7),
        arg: None,
    };

    cx.update(|cx| {
        let host = PluginHost::new(services.clone(), Some("single-clean".into()));
        let plan = entry
            .plan_command("view", single_inv.clone(), &host, cx)
            .expect("plan");

        // Clean single Edit -> View switches mode in place.
        let existing = services.tab("single-clean", cx).expect("single-clean");
        assert_eq!(
            entry.on_reopen(&existing, Some("view"), Some(&single_inv), &plan, &host, cx),
            ReopenAction::Focus
        );
        assert_eq!(
            decode_state::<PropertiesTabState>(&services.tab("single-clean", cx).unwrap().state)
                .mode,
            PropertiesMode::View
        );

        // Clean single View -> Edit switches mode in place.
        let existing = services.tab("single-clean", cx).expect("single-clean");
        assert_eq!(
            entry.on_reopen(&existing, Some("edit"), Some(&single_inv), &plan, &host, cx),
            ReopenAction::Focus
        );
        assert_eq!(
            decode_state::<PropertiesTabState>(&services.tab("single-clean", cx).unwrap().state)
                .mode,
            PropertiesMode::Edit
        );

        // Dirty single Edit -> View preserves Edit mode and draft text.
        let dirty_host = PluginHost::new(services.clone(), Some("single-dirty".into()));
        let existing = services.tab("single-dirty", cx).expect("single-dirty");
        assert_eq!(
            entry.on_reopen(
                &existing,
                Some("view"),
                Some(&single_inv),
                &plan,
                &dirty_host,
                cx,
            ),
            ReopenAction::Focus
        );
        let kept: PropertiesTabState =
            decode_state(&services.tab("single-dirty", cx).unwrap().state);
        assert_eq!(kept.mode, PropertiesMode::Edit);
        assert_eq!(kept, single_dirty);

        // In-flight single save protects Edit mode from View switch.
        let saving_host = PluginHost::new(services.clone(), Some("single-saving".into()));
        PropertiesView::insert_saving_draft_for_test(&saving_host, "single-saving", cx);
        let existing = services.tab("single-saving", cx).expect("single-saving");
        assert_eq!(
            entry.on_reopen(
                &existing,
                Some("view"),
                Some(&single_inv),
                &plan,
                &saving_host,
                cx,
            ),
            ReopenAction::Focus
        );
        assert_eq!(
            decode_state::<PropertiesTabState>(&services.tab("single-saving", cx).unwrap().state)
                .mode,
            PropertiesMode::Edit
        );

        // Dirty batch Edit -> View preserves Edit mode; clearing history allows switching.
        let batch_host = PluginHost::new(services.clone(), Some("batch".into()));
        let batch_plan = entry
            .plan_command("view", batch_inv.clone(), &batch_host, cx)
            .expect("batch plan");
        PropertiesView::insert_pending_draft_for_test(&batch_host, "batch", &[3, 9], cx);
        let existing = services.tab("batch", cx).expect("batch");
        assert_eq!(
            entry.on_reopen(
                &existing,
                Some("view"),
                Some(&batch_inv),
                &batch_plan,
                &batch_host,
                cx,
            ),
            ReopenAction::Focus
        );
        assert_eq!(
            decode_state::<PropertiesTabState>(&services.tab("batch", cx).unwrap().state).mode,
            PropertiesMode::Edit
        );

        // Reopening with a clean batch subject switches Edit -> View.
        services.set_tab_state(
            "batch",
            encode_state(&PropertiesTabState {
                track_ids: vec![10, 11],
                ..batch_state
            }),
            cx,
        );
        let existing = services.tab("batch", cx).expect("batch");
        assert_eq!(
            entry.on_reopen(
                &existing,
                Some("view"),
                Some(&batch_inv),
                &batch_plan,
                &batch_host,
                cx,
            ),
            ReopenAction::Focus
        );
        assert_eq!(
            decode_state::<PropertiesTabState>(&services.tab("batch", cx).unwrap().state).mode,
            PropertiesMode::View
        );
    });
}

fn write_png(path: &std::path::Path) {
    image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]))
        .save(path)
        .expect("png");
}

#[test]
fn write_exported_cover_overwrites_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("embedded.png");
    let destination = dir.path().join("cover.png");
    write_png(&source);
    write_exported_cover(&source, &destination).unwrap();
    assert_eq!(
        std::fs::read(&source).unwrap(),
        std::fs::read(&destination).unwrap()
    );
    std::fs::write(&destination, b"existing bytes").unwrap();
    write_exported_cover(&source, &destination).unwrap();
    assert_eq!(
        std::fs::read(&destination).unwrap(),
        std::fs::read(&source).unwrap()
    );
    assert!(write_exported_cover(&dir.path().join("missing"), &destination).is_err());
    assert_eq!(
        std::fs::read(&destination).unwrap(),
        std::fs::read(&source).unwrap()
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    let blocked = dir.path().join("directory");
    std::fs::create_dir(&blocked).unwrap();
    assert!(write_exported_cover(&source, &blocked).is_err());
    assert!(blocked.is_dir());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
}

#[test]
fn track_delta_keeps_cue_fields_limited() {
    let mut baseline_fields = BTreeMap::new();
    baseline_fields.insert("TITLE".into(), "Old".into());
    baseline_fields.insert("ARTIST".into(), "A".into());
    baseline_fields.insert("COMPOSER".into(), "C".into());
    let mut fields = baseline_fields.clone();
    fields.insert("TITLE".into(), "New".into());
    fields.insert("COMPOSER".into(), "Changed".into());
    fields.insert("COMMENT".into(), "".into());
    let delta = compute_fields_delta(
        &baseline_fields,
        &fields,
        &BTreeMap::new(),
        &BTreeMap::new(),
        true,
    );
    assert_eq!(
        delta.get("TITLE"),
        Some(&FieldAction::Set {
            values: vec!["New".into()]
        })
    );
    assert!(!delta.contains_key("COMPOSER"));
    assert!(!delta.contains_key("COMMENT"));

    let mut raw = BTreeMap::new();
    raw.insert("MOOD".into(), vec!["Bright".into()]);
    let delta = compute_fields_delta(
        &baseline_fields,
        &baseline_fields,
        &BTreeMap::new(),
        &raw,
        false,
    );
    assert_eq!(
        delta.get("MOOD"),
        Some(&FieldAction::Set {
            values: vec!["Bright".into()]
        })
    );
    let cleared = compute_fields_delta(
        &baseline_fields,
        &baseline_fields,
        &raw,
        &BTreeMap::new(),
        false,
    );
    assert_eq!(cleared.get("MOOD"), Some(&FieldAction::Clear));

    let artist = BTreeMap::from([("ARTIST".into(), vec!["Alice".into(), "Bob".into()])]);
    let changed = compute_fields_delta(
        &baseline_fields,
        &baseline_fields,
        &BTreeMap::new(),
        &artist,
        false,
    );
    assert_eq!(
        changed["ARTIST"],
        FieldAction::Set {
            values: artist["ARTIST"].clone()
        }
    );
    let cleared = compute_fields_delta(
        &baseline_fields,
        &baseline_fields,
        &artist,
        &BTreeMap::new(),
        false,
    );
    assert_eq!(cleared["ARTIST"], FieldAction::Clear);

    fields.insert("ARTIST".into(), "Alice; Bob".into());
    let common = compute_fields_delta(
        &baseline_fields,
        &fields,
        &BTreeMap::new(),
        &BTreeMap::new(),
        false,
    );
    assert_eq!(
        common["ARTIST"],
        FieldAction::Set {
            values: vec!["Alice; Bob".into()]
        }
    );
}

#[test]
fn track_delta_compares_raw_nul_joins_before_cleaning_and_preserves_common() {
    // Expected actions from the TS computeFieldsDelta, including omitted baseline keys.
    for (baseline, raw, expected) in [
        (None, None, None),
        (None, Some(vec![]), None),
        (None, Some(vec![""]), None),
        (Some(vec![]), Some(vec![""]), None),
        (Some(vec![""]), Some(vec![]), None),
        (Some(vec![]), None, Some(FieldAction::Clear)),
        (Some(vec![""]), None, Some(FieldAction::Clear)),
        (None, Some(vec!["", ""]), Some(FieldAction::Clear)),
        (None, Some(vec![" "]), Some(FieldAction::Clear)),
        (Some(vec!["Old"]), Some(vec![""]), Some(FieldAction::Clear)),
        (Some(vec!["Old"]), None, Some(FieldAction::Clear)),
        (Some(vec!["Old"]), Some(vec!["Old"]), None),
        (
            None,
            Some(vec![" Jazz ", ""]),
            Some(FieldAction::Set {
                values: vec!["Jazz".into()],
            }),
        ),
        (Some(vec!["a", "b"]), Some(vec!["a\0b"]), None),
    ] {
        for key in ["GENRE", "MOOD"] {
            let tags = |values: &Option<Vec<&str>>| -> BTreeMap<String, Vec<String>> {
                values
                    .as_ref()
                    .map(|values| {
                        BTreeMap::from([(key.into(), values.iter().map(|v| (*v).into()).collect())])
                    })
                    .unwrap_or_default()
            };
            for (common, common_action) in [
                ("", None),
                (
                    "Rock",
                    Some(FieldAction::Set {
                        values: vec!["Rock".into()],
                    }),
                ),
            ] {
                let baseline_fields = BTreeMap::new();
                let fields = BTreeMap::from([("GENRE".into(), common.into())]);
                let delta = compute_fields_delta(
                    &baseline_fields,
                    &fields,
                    &tags(&baseline),
                    &tags(&raw),
                    false,
                );
                if key == "GENRE" {
                    assert_eq!(
                        delta.get(key),
                        expected.as_ref().or(common_action.as_ref()),
                        "{baseline:?} -> {raw:?}; Common {common:?}"
                    );
                } else {
                    assert_eq!(delta.get(key), expected.as_ref(), "{baseline:?} -> {raw:?}");
                    assert_eq!(delta.get("GENRE"), common_action.as_ref());
                }
                let cue = compute_fields_delta(
                    &baseline_fields,
                    &fields,
                    &tags(&baseline),
                    &tags(&raw),
                    true,
                );
                assert_eq!(cue.get("GENRE"), common_action.as_ref());
                assert!(!cue.contains_key("MOOD"));
            }
        }
    }
}

#[test]
fn track_delta_trims_ecmascript_whitespace_but_keeps_nel() {
    let whitespace = "\t\n\x0b\x0c\r \u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";
    for ch in (0..=0x10ffff).filter_map(char::from_u32) {
        assert_eq!(
            rv_core::is_ecmascript_whitespace(ch),
            whitespace.contains(ch),
            "U+{:04X}",
            ch as u32
        );
    }
    for (value, expected) in [
        (format!("{whitespace}Rock{whitespace}"), "Rock"),
        ("\u{85}Rock\u{85}".into(), "\u{85}Rock\u{85}"),
    ] {
        for key in ["GENRE", "MOOD"] {
            let fields = BTreeMap::from([("GENRE".into(), value.clone())]);
            let raw = BTreeMap::from([(key.into(), vec![value.clone()])]);
            let delta =
                compute_fields_delta(&BTreeMap::new(), &fields, &BTreeMap::new(), &raw, false);
            assert_eq!(
                delta[key],
                FieldAction::Set {
                    values: vec![expected.into()]
                }
            );
        }
    }
}

#[test]
fn parse_image_dimensions_reads_png_and_jpeg_headers() {
    let dir = tempfile::tempdir().unwrap();
    let png_path = dir.path().join("cover.png");
    image::RgbaImage::from_pixel(64, 48, image::Rgba([12, 34, 56, 255]))
        .save(&png_path)
        .unwrap();
    let png_bytes = std::fs::read(&png_path).unwrap();
    assert_eq!(parse_image_dimensions(&png_bytes), Some((64, 48)));

    let jpg_path = dir.path().join("cover.jpg");
    image::RgbImage::from_pixel(80, 60, image::Rgb([12, 34, 56]))
        .save(&jpg_path)
        .unwrap();
    let jpg_bytes = std::fs::read(&jpg_path).unwrap();
    assert_eq!(parse_image_dimensions(&jpg_bytes), Some((80, 60)));

    assert_eq!(
        PropertiesSubTab::from_index(PropertiesSubTab::Metadata.index()),
        PropertiesSubTab::Metadata
    );
    assert_eq!(
        PropertiesSubTab::from_index(PropertiesSubTab::FileDetails.index()),
        PropertiesSubTab::FileDetails
    );
    assert_eq!(
        PropertiesSubTab::from_index(PropertiesSubTab::Cover.index()),
        PropertiesSubTab::Cover
    );
}

#[gpui_kit::test]
fn unified_3tab_inspector_multiselect_keep_inspect_modal_readonly_and_single_only_reveal(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    use rv_app::AppServiceConfig;
    use rv_core::{TrackDetail, TrackRow};

    let dir = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let handle = rt.handle().clone();
    let app =
        Arc::new(AppService::open(AppServiceConfig::in_memory_for_testing(dir.path())).unwrap());

    let make_track =
        |id: i64, path: &str, container: &str, title: &str, artist: &str| -> TrackDetail {
            TrackDetail {
                row: TrackRow {
                    id,
                    title: Some(title.to_owned()),
                    artist: Some(artist.to_owned()),
                    album: Some("Shared Album".to_owned()),
                    album_artist: None,
                    codec: container.to_owned(),
                    container: container.to_owned(),
                    duration_ms: 180_000,
                    bitrate: Some(900),
                    sample_rate: Some(44_100),
                    bit_depth: Some(16),
                    channels: Some(2),
                    genre: None,
                    has_cover: false,
                    cover_hash: None,
                    missing: false,
                    scan_error: false,
                    year: Some(2025),
                    track_no: Some(1),
                    track_total: None,
                    disc_no: Some(1),
                    disc_total: None,
                    cue_path: None,
                    cue_track_no: None,
                    cue_start_ms: None,
                    cue_end_ms: None,
                    size_bytes: 1024,
                    mtime: 1,
                    added_at: String::new(),
                    writable: container != "iso",
                    path: path.to_owned(),
                },
                track_key: format!("key-{id}"),
                artist_key: None,
                artist_id: None,
                album_key: None,
                album_id: None,
                comment: None,
                tags: BTreeMap::new(),
                scan_error_message: None,
                updated_at: String::new(),
            }
        };

    let f1 = dir.path().join("a.flac");
    let f2 = dir.path().join("b.flac");
    let f_iso = dir.path().join("sacd.iso");
    std::fs::write(&f1, b"flac-a").unwrap();
    std::fs::write(&f2, b"flac-b").unwrap();
    std::fs::write(&f_iso, b"iso-ro").unwrap();

    let t1 = 101_i64;
    let t2 = 102_i64;
    let t_iso = 103_i64;
    let detail_1 = make_track(
        t1,
        &f1.to_string_lossy(),
        "flac",
        "Song Alpha",
        "Shared Artist",
    );
    let detail_2 = make_track(
        t2,
        &f2.to_string_lossy(),
        "flac",
        "Song Beta",
        "Shared Artist",
    );
    let detail_iso = make_track(
        t_iso,
        &f_iso.to_string_lossy(),
        "iso",
        "SACD Track",
        "SACD Artist",
    );

    let multi_state = PropertiesTabState {
        track_ids: vec![t1, t2],
        worklist_id: Some(1),
        mode: PropertiesMode::Edit,
        ..Default::default()
    };
    let single_state = PropertiesTabState {
        track_ids: vec![t1],
        worklist_id: Some(1),
        mode: PropertiesMode::Edit,
        ..Default::default()
    };
    let ro_state = PropertiesTabState {
        track_ids: vec![t_iso],
        worklist_id: Some(1),
        mode: PropertiesMode::Edit,
        ..Default::default()
    };

    let tabs = vec![
        TabRecord {
            id: "p-multi".into(),
            plugin: PROPERTIES_PLUGIN.into(),
            run_id: "tracks:multi".into(),
            title: None,
            state: encode_state(&multi_state),
        },
        TabRecord {
            id: "p-single".into(),
            plugin: PROPERTIES_PLUGIN.into(),
            run_id: "tracks:single".into(),
            title: None,
            state: encode_state(&single_state),
        },
        TabRecord {
            id: "p-ro".into(),
            plugin: PROPERTIES_PLUGIN.into(),
            run_id: "tracks:ro".into(),
            title: None,
            state: encode_state(&ro_state),
        },
    ];

    cx.update(gpui_kit::init);
    let services = FakeHost::with_app(Arc::clone(&app), handle, tabs, cx);

    // 1. Multi-track unified inspector: mixed TITLE stays Keep when untouched; inspect modal opens;
    //    FileDetails tab hides Reveal button on multi-select.
    let multi_host = PluginHost::new(services.clone(), Some("p-multi".into()));
    let writer = Uuid::new_v4();
    let d1 = detail_1.clone();
    let d2 = detail_2.clone();
    let (win_multi, view_multi) = rv_ui_kit::test_support::open_test_window(
        cx,
        Some(size(px(680.), px(560.))),
        move |window, cx| {
            cx.new(|cx| {
                let mut v = PropertiesView::new(
                    multi_host.clone(),
                    "p-multi".into(),
                    multi_state.clone(),
                    writer,
                    window,
                    cx,
                );
                v.seed_loaded_tracks_for_test(vec![d1.clone(), d2.clone()], cx);
                v
            })
        },
    );
    cx.run_until_parked();

    cx.update_window(win_multi, |_, window, cx| {
        window.render_frame(cx);
        view_multi.update(cx, |v, cx| v.set_field("GENRE", "Jazz".into(), cx));
        window.render_frame(cx);
        let req = view_multi.read(cx).build_unified_request();
        assert_eq!(
            req.shared_fields.get("TITLE").unwrap_or(&FieldAction::Keep),
            &FieldAction::Keep,
            "untouched mixed field must preserve each track (Keep)"
        );
        assert_eq!(
            req.shared_fields.get("GENRE"),
            Some(&FieldAction::Set {
                values: vec!["Jazz".into()]
            })
        );

        // Open per-field inspect ModalDialog for TITLE (multi-track defaults to PerTrack tab,
        // and switches cleanly to SingleValue tab!)
        window.click("properties-inspect-field-p-multi-TITLE", cx);
        window.render_frame(cx);
        assert!(window.try_find("properties-field-inspect-modal").is_some());
        assert!(window.try_find("properties-inspect-tab-single").is_some());
        assert!(
            window
                .try_find("properties-inspect-tab-per-track")
                .is_some()
        );
        assert!(
            window
                .try_find(SharedString::from(format!("properties-inspect-track-{t1}")))
                .is_some()
        );
        assert!(
            window
                .try_find(SharedString::from(format!("properties-inspect-track-{t2}")))
                .is_some()
        );
        window.click("properties-inspect-tab-single", cx);
        window.render_frame(cx);
        assert!(window.try_find("properties-inspect-single-value").is_some());
        window.click("properties-inspect-cancel", cx);
        window.render_frame(cx);
        assert!(window.try_find("properties-field-inspect-modal").is_none());

        // Verify foobar2000 2-column table header & bottom footer actions exist.
        assert!(
            window
                .try_find("properties-table-col-name-p-multi")
                .is_some()
        );
        assert!(
            window
                .try_find("properties-table-col-value-p-multi")
                .is_some()
        );
        assert!(window.try_find("track-cancel-p-multi").is_some());
        assert!(window.try_find("track-ok-p-multi").is_some());

        // Switch to FileDetails tab: multi-select MUST NOT render Reveal in file manager button!
        window.click("properties-tab-file-p-multi", cx);
        window.render_frame(cx);
        assert!(window.try_find("track-reveal-p-multi").is_none());
    })
    .unwrap();

    // 2. Single-track inspector: double-click modal works on single track too, and FileDetails renders Reveal!
    let single_host = PluginHost::new(services.clone(), Some("p-single".into()));
    let d1_single = detail_1;
    let (win_single, view_single) = rv_ui_kit::test_support::open_test_window(
        cx,
        Some(size(px(680.), px(560.))),
        move |window, cx| {
            cx.new(|cx| {
                let mut v = PropertiesView::new(
                    single_host.clone(),
                    "p-single".into(),
                    single_state.clone(),
                    writer,
                    window,
                    cx,
                );
                v.seed_loaded_tracks_for_test(vec![d1_single.clone()], cx);
                v
            })
        },
    );
    cx.run_until_parked();
    cx.update_window(win_single, |_, window, cx| {
        window.render_frame(cx);
        view_single.update(cx, |v, cx| v.open_field_inspect_modal("TITLE", window, cx));
        window.render_frame(cx);
        assert!(window.try_find("properties-field-inspect-modal").is_some());
        assert!(window.try_find("properties-inspect-single-value").is_some());
        window.click("properties-inspect-tab-per-track", cx);
        window.render_frame(cx);
        assert!(
            window
                .try_find(SharedString::from(format!("properties-inspect-track-{t1}")))
                .is_some()
        );
        window.click("properties-inspect-cancel", cx);
        window.render_frame(cx);
        window.click("properties-tab-file-p-single", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("track-reveal-p-single").is_some(),
            "single-track FileDetails tab must render platform reveal button"
        );
    })
    .unwrap();

    // 3. Read-only virtual SACD .iso track: shows read-only badge and disables Save & Cover actions!
    let ro_host = PluginHost::new(services, Some("p-ro".into()));
    let (win_ro, _view_ro) = rv_ui_kit::test_support::open_test_window(
        cx,
        Some(size(px(680.), px(560.))),
        move |window, cx| {
            cx.new(|cx| {
                let mut v = PropertiesView::new(
                    ro_host.clone(),
                    "p-ro".into(),
                    ro_state.clone(),
                    writer,
                    window,
                    cx,
                );
                v.seed_loaded_tracks_for_test(vec![detail_iso.clone()], cx);
                v
            })
        },
    );
    cx.run_until_parked();
    cx.update_window(win_ro, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("properties-readonly-badge").is_some());
        assert_eq!(window.find("track-save-p-ro").disabled(), Some(true));
        window.click("properties-tab-cover-p-ro", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("properties-cover-replace-p-ro").disabled(),
            Some(true)
        );
        assert_eq!(
            window.find("properties-cover-clear-p-ro").disabled(),
            Some(true)
        );
    })
    .unwrap();
    drop(rt);
}

#[test]
fn save_shortcut_enforces_strict_platform_modifier() {
    use gpui_kit::Modifiers;
    use rv_core::SupportedPlatform;

    let cmd = Modifiers {
        platform: true,
        ..Modifiers::default()
    };
    let ctrl = Modifiers {
        control: true,
        ..Modifiers::default()
    };
    let both = Modifiers {
        platform: true,
        control: true,
        ..Modifiers::default()
    };

    assert!(crate::inspector::is_platform_save_shortcut(
        cmd,
        SupportedPlatform::Darwin
    ));
    assert!(!crate::inspector::is_platform_save_shortcut(
        ctrl,
        SupportedPlatform::Darwin
    ));
    assert!(!crate::inspector::is_platform_save_shortcut(
        both,
        SupportedPlatform::Darwin
    ));

    for platform in [SupportedPlatform::Win32, SupportedPlatform::Linux] {
        assert!(crate::inspector::is_platform_save_shortcut(ctrl, platform));
        assert!(!crate::inspector::is_platform_save_shortcut(cmd, platform));
        assert!(!crate::inspector::is_platform_save_shortcut(both, platform));
    }
}
