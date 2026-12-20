use std::cell::RefCell;
use std::future::{pending, ready};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use gpui_kit::{
    App, AppContext, Entity, Pixels, RenderImage, SharedString, Size, TestAppContext, Window,
};
use rv_app::{AppService, PlayerStatus};
use rv_components::ToastTone;
use rv_core::{Locale, TabRecord, WorklistSummary};
use rv_ui_kit::theme::MonoTheme;
use serde_json::Value;
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::oneshot;
use tokio::task::AbortHandle;

use super::{
    TrackedTaskOptions, spawn_atomic_write, spawn_blocking, spawn_blocking_with_app, spawn_task,
    spawn_task_with_app, spawn_tracked_blocking, spawn_tracked_task,
};
use crate::{
    CoverLoad, DEFAULT_KEEP_ALIVE_HEARTBEAT, DEFAULT_KEEP_ALIVE_TTL, HostEvent, HostEventBus,
    HostServices, Invocation, KeepAliveId, KeepAliveKind, MenuContext, NowPlaying, PlayerSnapshot,
    PluginHost, ResolvedTrackMenuItem, TabVisibility,
};

const TAB: &str = "tab-1";
const TASK: u64 = 15;
const LEASE: KeepAliveId = KeepAliveId(23);

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Register(Option<KeepAliveId>),
    Unregister(u64),
    Acquire(KeepAliveKind, Duration),
    Complete(bool),
    Release(KeepAliveId),
}

struct Registration {
    abort: AbortHandle,
    cancel: Option<Box<dyn FnOnce() + Send>>,
}

struct TestHost {
    runtime: Runtime,
    events: Entity<HostEventBus>,
    calls: RefCell<Vec<Call>>,
    registration: RefCell<Option<Registration>>,
}

impl TestHost {
    fn new(cx: &mut TestAppContext) -> Rc<Self> {
        Rc::new(Self {
            runtime: Builder::new_current_thread().enable_time().build().unwrap(),
            events: cx.update(|cx| cx.new(|_| HostEventBus)),
            calls: RefCell::default(),
            registration: RefCell::default(),
        })
    }

    fn scoped(self: &Rc<Self>) -> PluginHost {
        PluginHost::new(self.clone(), Some(TAB.into()))
    }

    fn flush(&self, cx: &mut TestAppContext) {
        let abort = self.registration.borrow().as_ref().unwrap().abort.clone();
        self.runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !abort.is_finished() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        });
        cx.run_until_parked();
    }
}

macro_rules! unused_services {
    ($(fn $name:ident(&self $(, $arg:ident: $ty:ty)* $(,)?) $(-> $ret:ty)?;)*) => {
        $(fn $name(&self $(, $arg: $ty)*) $(-> $ret)? {
            unreachable!("unused test host service: {}", stringify!($name))
        })*
    };
}

impl HostServices for TestHost {
    fn tokio(&self, _: &App) -> Handle {
        self.runtime.handle().clone()
    }

    fn events(&self, _: &App) -> Entity<HostEventBus> {
        self.events.clone()
    }

    fn acquire_keep_alive(
        &self,
        tab_id: &str,
        kind: KeepAliveKind,
        ttl: Duration,
        _: &mut App,
    ) -> KeepAliveId {
        assert_eq!(tab_id, TAB);
        self.calls.borrow_mut().push(Call::Acquire(kind, ttl));
        LEASE
    }

    fn release_keep_alive(&self, id: KeepAliveId, _: &mut App) {
        self.calls.borrow_mut().push(Call::Release(id));
    }

    fn register_tab_task(
        &self,
        tab_id: &str,
        abort: AbortHandle,
        cancel: Option<Box<dyn FnOnce() + Send>>,
        keep_alive: Option<KeepAliveId>,
        _: &mut App,
    ) -> u64 {
        assert_eq!(tab_id, TAB);
        assert!(
            self.registration
                .replace(Some(Registration { abort, cancel }))
                .is_none()
        );
        self.calls.borrow_mut().push(Call::Register(keep_alive));
        TASK
    }

    fn unregister_tab_task(&self, task_id: u64, _: &mut App) {
        self.calls.borrow_mut().push(Call::Unregister(task_id));
        assert!(self.registration.take().is_some());
    }

    unused_services! {
        fn app(&self, _cx: &App) -> Arc<AppService>;
        fn locale(&self, _cx: &App) -> Locale;
        fn theme(&self, _cx: &App) -> MonoTheme;
        fn is_rtl(&self, _cx: &App) -> bool;
        fn note_text_editing(&self, _active: bool, _cx: &mut App);
        fn pane_size(&self, _tab_id: &str, _window: &Window, _cx: &App) -> Size<Pixels>;
        fn cover_thumbnail(&self, _track_id: i64, _cover_hash: Option<&str>, _cx: &mut App) -> Option<Arc<RenderImage>>;
        fn cover_full(&self, _track_id: i64, _cover_hash: Option<&str>, _cx: &mut App) -> CoverLoad;
        fn open_cover_lightbox(&self, _track_id: i64, _title: String, _subtitle: Option<String>, _window: &mut Window, _cx: &mut App);
        fn notify_plugin_settings_changed(&self, _plugin: &'static str, _cx: &mut App);
        fn tab(&self, _tab_id: &str, _cx: &App) -> Option<TabRecord>;
        fn set_tab_state(&self, _tab_id: &str, _state: Value, _cx: &mut App);
        fn set_tab_state_quiet(&self, _tab_id: &str, _state: Value, _cx: &mut App);
        fn set_tab_state_and_title(&self, _tab_id: &str, _state: Value, _title: Option<String>, _cx: &mut App);
        fn set_tab_title(&self, _tab_id: &str, _title: Option<String>, _cx: &mut App);
        fn drafts_changed(&self, _cx: &mut App);
        fn has_running_tab(&self, _entry_id: &str, _run_id: &str, _cx: &App) -> bool;
        fn rebind_tab_run_id(&self, _tab_id: &str, _new_run_id: String, _cx: &mut App) -> bool;
        fn launch_default(&self, _entry_id: &'static str, _cx: &mut App);
        fn close_tab(&self, _tab_id: &str, _cx: &mut App);
        fn player(&self, _cx: &App) -> PlayerSnapshot;
        fn tab_visibility(&self, _tab_id: &str, _cx: &App) -> TabVisibility;
        fn renew_keep_alive(&self, _id: KeepAliveId, _ttl: Duration, _cx: &mut App) -> bool;
        fn worklists(&self, _cx: &App) -> Vec<WorklistSummary>;
        fn active_worklist_id(&self, _cx: &App) -> Option<i64>;
        fn selected_track_ids(&self, _cx: &App) -> Arc<[i64]>;
        fn active_track_id(&self, _cx: &App) -> Option<i64>;
        fn cached_track_title(&self, _track_id: i64, _cx: &App) -> Option<String>;
        fn locate_track(&self, _track_id: i64, _worklist_id: Option<i64>, _cx: &mut App);
        fn import_paths_to_worklist(&self, _paths: Vec<String>, _worklist_id: Option<i64>, _cx: &mut App);
        fn reload_library(&self, _cx: &mut App);
        fn last_edit_batch_id(&self, _cx: &App) -> Option<i64>;
        fn set_last_edit_batch_id(&self, _id: Option<i64>, _cx: &mut App);
        fn reload_after_write(&self, _cx: &mut App);
        fn modal_open(&self, _cx: &App) -> bool;
        fn open_settings_page(&self, _plugin: &'static str, _page: &'static str, _cx: &mut App);
        fn bump_ai_catalog(&self, _cx: &mut App);
        fn native_dialogs_enabled(&self, _cx: &App) -> bool;
        fn seek_or_play_track(&self, _track_id: i64, _seconds: f64, _cx: &mut App);
        fn run_plugin_command(&self, _plugin: &'static str, _command: &'static str, _invocation: Invocation, _cx: &mut App);
        fn push_toast(&self, _message: String, _tone: ToastTone, _cx: &mut App);
        fn track_menu_items(&self, _ctx: &MenuContext, _cx: &App) -> Vec<ResolvedTrackMenuItem>;
        fn set_selection(&self, _worklist_id: Option<i64>, _selected_ids: Arc<[i64]>, _active_id: Option<i64>, _cx: &mut App);
        fn search_query(&self, _cx: &App) -> Option<SharedString>;
    }
}

#[gpui_kit::test]
fn all_spawn_helpers_register_immediately_and_unregister_on_completion(cx: &mut TestAppContext) {
    let services = TestHost::new(cx);
    let host = services.scoped();
    let view = cx.update(|cx| cx.new(|_| 0));
    for helper in 0..4 {
        services.calls.borrow_mut().clear();
        view.update(cx, |_, cx| match helper {
            0 => spawn_task(&host, cx, ready(1), |value, result, _| *value += result),
            1 => spawn_blocking(&host, cx, || 1, |value, result, _| *value += result),
            2 => spawn_task_with_app(&host, cx, ready(1), |view, result, cx| {
                view.update(cx, |value, _| *value += result.unwrap())
                    .unwrap();
            }),
            _ => spawn_blocking_with_app(
                &host,
                cx,
                || 1,
                |view, result, cx| {
                    view.update(cx, |value, _| *value += result.unwrap())
                        .unwrap();
                },
            ),
        });
        assert_eq!(*services.calls.borrow(), [Call::Register(None)]);
        assert!(
            services
                .registration
                .borrow()
                .as_ref()
                .unwrap()
                .cancel
                .is_none()
        );
        services.flush(cx);
        assert_eq!(
            *services.calls.borrow(),
            [Call::Register(None), Call::Unregister(TASK)]
        );
        assert_eq!(cx.update(|cx| *view.read(cx)), helper + 1);
    }

    let host = PluginHost::new(services.clone(), None);
    services.calls.borrow_mut().clear();
    let (sent, received) = oneshot::channel();
    view.update(cx, |_, cx| {
        spawn_task(
            &host,
            cx,
            async move {
                sent.send(()).unwrap();
                1
            },
            |value, result, _| *value += result,
        )
    });
    services.runtime.block_on(received).unwrap();
    cx.run_until_parked();
    assert!(services.calls.borrow().is_empty());
    assert_eq!(cx.update(|cx| *view.read(cx)), 5);
}

struct Warnings(Arc<AtomicUsize>);

impl tracing::Subscriber for Warnings {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() == tracing::Level::WARN
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}

    fn event(&self, _: &tracing::Event<'_>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[gpui_kit::test]
fn cancelled_task_unregisters_without_a_warning(cx: &mut TestAppContext) {
    let services = TestHost::new(cx);
    let host = services.scoped();
    let warnings = Arc::new(AtomicUsize::new(0));
    let _tracing = tracing::subscriber::set_default(Warnings(warnings.clone()));
    let view = cx.update(|cx| cx.new(|_| ()));
    view.update(cx, |_, cx| {
        spawn_task(&host, cx, pending::<()>(), |_, (), _| unreachable!());
    });
    services
        .registration
        .borrow()
        .as_ref()
        .unwrap()
        .abort
        .abort();
    services.flush(cx);
    assert_eq!(
        *services.calls.borrow(),
        [Call::Register(None), Call::Unregister(TASK)]
    );
    assert_eq!(warnings.load(Ordering::Relaxed), 0);
}

#[gpui_kit::test]
fn tracked_tasks_pass_cancellation_and_lease_and_deliver_after_view_drop(cx: &mut TestAppContext) {
    for blocking in [false, true] {
        let services = TestHost::new(cx);
        let host = services.scoped();
        let view = cx.update(|cx| cx.new(|_| ()));
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let options = TrackedTaskOptions {
            cancel: Some(Box::new(move || flag.store(true, Ordering::Relaxed))),
            keep_alive: Some(LEASE),
        };
        let completed = Rc::new(RefCell::new(None));
        let receipt = completed.clone();
        view.update(cx, |_, cx| {
            let then = move |view: gpui_kit::WeakEntity<()>,
                             result: Result<bool, tokio::task::JoinError>,
                             _: &mut App| {
                assert!(view.upgrade().is_none());
                receipt.replace(Some(result.is_ok_and(|value| value)));
            };
            if blocking {
                spawn_tracked_blocking(&host, cx, options, || true, then);
            } else {
                spawn_tracked_task(&host, cx, options, pending::<bool>(), then);
            }
        });
        assert_eq!(*services.calls.borrow(), [Call::Register(Some(LEASE))]);
        let mut registration = services.registration.borrow_mut();
        let task = registration.as_mut().unwrap();
        task.cancel.take().unwrap()();
        if !blocking {
            task.abort.abort();
        }
        drop(registration);
        assert!(cancelled.load(Ordering::Relaxed));
        drop(view);
        services.flush(cx);
        assert_eq!(
            *services.calls.borrow(),
            [Call::Register(Some(LEASE)), Call::Unregister(TASK)]
        );
        assert_eq!(*completed.borrow(), Some(blocking));
    }
}

#[gpui_kit::test]
fn atomic_write_commits_with_or_without_tab_and_releases_after_completion(cx: &mut TestAppContext) {
    for close_tab in [false, true] {
        let services = TestHost::new(cx);
        let host = services.scoped();
        let (finish, ready_to_finish) = oneshot::channel();
        let (wrote, written) = oneshot::channel();
        let receipt = services.clone();
        let lease = cx.update(|cx| {
            spawn_atomic_write(
                &host,
                TAB.into(),
                cx,
                async move {
                    ready_to_finish.await.unwrap();
                    wrote.send(()).unwrap();
                    42
                },
                move |host, result, tab_alive, _| {
                    assert_eq!(host.tab_id().map(SharedString::as_ref), Some(TAB));
                    assert_eq!(result.unwrap(), 42);
                    receipt.calls.borrow_mut().push(Call::Complete(tab_alive));
                },
            )
        });
        assert_eq!(lease, LEASE);
        assert_eq!(
            *services.calls.borrow(),
            [Call::Acquire(
                KeepAliveKind::AtomicWrite,
                DEFAULT_KEEP_ALIVE_TTL
            )]
        );
        services.events.update(cx, |_, cx| {
            cx.emit(HostEvent::TabClosed {
                tab_id: if close_tab { TAB } else { "other-tab" }.into(),
            });
        });
        assert!(services.registration.borrow().is_none());
        finish.send(()).unwrap();
        services.runtime.block_on(written).unwrap();
        cx.run_until_parked();
        assert_eq!(
            *services.calls.borrow(),
            [
                Call::Acquire(KeepAliveKind::AtomicWrite, DEFAULT_KEEP_ALIVE_TTL),
                Call::Complete(!close_tab),
                Call::Release(LEASE),
            ]
        );
    }
}

#[test]
fn player_snapshot_defaults_to_committed_idle_and_exposes_track_id() {
    let idle = PlayerSnapshot::default();
    assert_eq!(idle.status, PlayerStatus::Idle);
    assert!(idle.committed);
    assert_eq!(idle.track_id(), None);
    let playing = PlayerSnapshot {
        status: PlayerStatus::Playing,
        track: Some(NowPlaying {
            track_id: 42,
            title: "Song".into(),
            artist: None,
            has_cover: false,
            cover_hash: None,
        }),
        ..idle.clone()
    };
    assert_eq!(playing.track_id(), Some(42));
    assert_eq!(playing, playing.clone());
    assert_ne!(playing, idle);
    assert_eq!(DEFAULT_KEEP_ALIVE_TTL, 3 * DEFAULT_KEEP_ALIVE_HEARTBEAT);
}
