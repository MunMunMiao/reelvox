//! Window-affine plugin views and per-tab work owned by the workbench.

#[cfg(any(test, feature = "test-support"))]
use std::{cell::RefCell, rc::Rc};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    time::{Duration, Instant},
};

#[cfg(any(test, feature = "test-support"))]
use gpui_kit::AnyWeakView;
use gpui_kit::{AnyView, WindowId};
use rv_plugin_api::{KeepAliveId, KeepAliveKind, TabVisibility};
use tokio::task::AbortHandle;

type WindowTab = (WindowId, String);

#[cfg(any(test, feature = "test-support"))]
pub(crate) type LiveViewIndex = Rc<RefCell<HashMap<WindowTab, AnyWeakView>>>;

#[derive(Debug, Clone, Copy)]
pub struct TabDiscardPolicy {
    pub idle_timeout: Duration,
    pub max_hidden_live_tabs: usize,
    pub sweep_interval: Duration,
}

impl Default for TabDiscardPolicy {
    fn default() -> Self {
        Self {
            idle_timeout: Duration::from_secs(300),
            max_hidden_live_tabs: 8,
            sweep_interval: Duration::from_secs(5),
        }
    }
}

#[derive(Debug)]
struct LiveTabView {
    view: AnyView,
    visibility: TabVisibility,
    hidden_since: Option<Instant>,
    last_active_seq: u64,
}

#[derive(Debug)]
pub(crate) struct KeepAliveLease {
    pub(crate) tab_id: String,
    pub(crate) kind: KeepAliveKind,
    expires_at: Instant,
}

pub(crate) struct RegisteredTask {
    tab_id: String,
    abort: AbortHandle,
    cancel: Option<Box<dyn FnOnce() + Send>>,
    keep_alive: Option<KeepAliveId>,
}

impl fmt::Debug for RegisteredTask {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RegisteredTask")
            .field("tab_id", &self.tab_id)
            .field("keep_alive", &self.keep_alive)
            .finish_non_exhaustive()
    }
}

impl RegisteredTask {
    pub(crate) fn cancel(self) {
        if let Some(cancel) = self.cancel {
            cancel();
        }
        self.abort.abort();
    }
}

#[derive(Debug, Default)]
pub(crate) struct SweepOutcome {
    pub(crate) expired: Vec<(KeepAliveId, KeepAliveLease)>,
    pub(crate) discarded: Vec<String>,
    pub(crate) cancelled: Vec<RegisteredTask>,
}

#[derive(Debug, Default)]
pub(crate) struct TabRuntime {
    views: HashMap<WindowTab, LiveTabView>,
    visibility_by_tab: HashMap<String, TabVisibility>,
    keep_alives: HashMap<KeepAliveId, KeepAliveLease>,
    tasks: HashMap<u64, RegisteredTask>,
    next_id: u64,
    active_seq: u64,
    pub(crate) policy: TabDiscardPolicy,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) live_views_for_test: LiveViewIndex,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) pane_windows_for_test: HashMap<String, WindowId>,
}

impl TabRuntime {
    pub(crate) fn view(&self, window: WindowId, tab: &str) -> Option<AnyView> {
        self.views
            .get(&(window, tab.to_owned()))
            .map(|live| live.view.clone())
    }

    pub(crate) fn drop_other_window_view(&mut self, window: WindowId, tab: &str) {
        self.retain_views(|(id, owner)| *id == window || owner != tab);
    }

    pub(crate) fn insert_view(
        &mut self,
        window: WindowId,
        tab: String,
        view: AnyView,
        now: Instant,
    ) {
        let visibility = self.visibility(&tab);
        self.active_seq = self.active_seq.wrapping_add(1);
        let key = (window, tab);
        #[cfg(any(test, feature = "test-support"))]
        self.live_views_for_test
            .borrow_mut()
            .insert(key.clone(), view.downgrade());
        self.views.insert(
            key,
            LiveTabView {
                view,
                visibility,
                hidden_since: (visibility == TabVisibility::Hidden).then_some(now),
                last_active_seq: self.active_seq,
            },
        );
    }

    pub(crate) fn purge_window_views(&mut self, window: WindowId) {
        #[cfg(any(test, feature = "test-support"))]
        self.pane_windows_for_test.retain(|_, id| *id != window);
        self.retain_views(|(id, _)| *id != window);
    }

    fn retain_views(&mut self, keep: impl Fn(&WindowTab) -> bool) {
        self.views.retain(|key, _| keep(key));
        #[cfg(any(test, feature = "test-support"))]
        self.live_views_for_test
            .borrow_mut()
            .retain(|key, _| keep(key));
    }

    pub(crate) fn visibility(&self, tab: &str) -> TabVisibility {
        self.visibility_by_tab
            .get(tab)
            .copied()
            .unwrap_or(TabVisibility::Hidden)
    }

    pub(crate) fn reconcile_visibility<'a>(
        &mut self,
        tabs: impl IntoIterator<Item = &'a str>,
        visible: &HashSet<&str>,
        now: Instant,
    ) -> Vec<(String, TabVisibility)> {
        let mut changes = Vec::new();
        for tab in tabs {
            let next = if visible.contains(tab) {
                TabVisibility::Visible
            } else {
                TabVisibility::Hidden
            };
            let previous = self.visibility_by_tab.get(tab).copied();
            if previous != Some(next) {
                self.visibility_by_tab.insert(tab.to_owned(), next);
                if previous.is_some() || next == TabVisibility::Visible {
                    changes.push((tab.to_owned(), next));
                }
            }
        }
        // Workspace records are unordered, so sequence assignment and events use tab order.
        changes.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
        for (tab, next) in &changes {
            if *next == TabVisibility::Visible {
                self.active_seq = self.active_seq.wrapping_add(1);
            }
            for ((_, id), live) in &mut self.views {
                if id == tab {
                    live.visibility = *next;
                    live.hidden_since = (*next == TabVisibility::Hidden).then_some(now);
                    if *next == TabVisibility::Visible {
                        live.last_active_seq = self.active_seq;
                    }
                }
            }
        }
        changes
    }

    fn next_id(&mut self) -> u64 {
        self.next_id = self.next_id.wrapping_add(1);
        self.next_id
    }

    pub(crate) fn acquire_keep_alive(
        &mut self,
        tab: &str,
        kind: KeepAliveKind,
        ttl: Duration,
        now: Instant,
    ) -> KeepAliveId {
        let id = KeepAliveId(self.next_id());
        self.keep_alives.insert(
            id,
            KeepAliveLease {
                tab_id: tab.to_owned(),
                kind,
                expires_at: now + ttl,
            },
        );
        id
    }

    pub(crate) fn renew_keep_alive(
        &mut self,
        id: KeepAliveId,
        ttl: Duration,
        now: Instant,
    ) -> bool {
        let Some(lease) = self
            .keep_alives
            .get_mut(&id)
            .filter(|lease| now < lease.expires_at)
        else {
            return false;
        };
        lease.expires_at = now + ttl;
        true
    }

    pub(crate) fn release_keep_alive(&mut self, id: KeepAliveId) -> Option<KeepAliveLease> {
        self.keep_alives.remove(&id)
    }

    pub(crate) fn register_task(
        &mut self,
        tab: &str,
        abort: AbortHandle,
        cancel: Option<Box<dyn FnOnce() + Send>>,
        keep_alive: Option<KeepAliveId>,
    ) -> u64 {
        let id = self.next_id();
        self.tasks.insert(
            id,
            RegisteredTask {
                tab_id: tab.to_owned(),
                abort,
                cancel,
                keep_alive,
            },
        );
        id
    }

    pub(crate) fn unregister_task(&mut self, id: u64) {
        self.tasks.remove(&id);
    }

    pub(crate) fn has_critical_job(&self, tab: &str, now: Instant) -> bool {
        self.keep_alives.values().any(|lease| {
            lease.kind == KeepAliveKind::CriticalJob
                && lease.tab_id == tab
                && now < lease.expires_at
        })
    }

    pub(crate) fn quit_guard_job_count(&self, now: Instant) -> usize {
        self.keep_alives
            .values()
            .filter(|lease| lease.kind != KeepAliveKind::BackgroundWork && now < lease.expires_at)
            .count()
    }

    pub(crate) fn retire_tab(&mut self, tab: &str) -> Vec<RegisteredTask> {
        self.keep_alives
            .retain(|_, lease| lease.tab_id != tab || lease.kind == KeepAliveKind::AtomicWrite);
        self.retain_views(|(_, id)| id != tab);
        self.visibility_by_tab.remove(tab);
        self.take_tasks(|task| task.tab_id == tab)
    }

    fn take_tasks(&mut self, remove: impl Fn(&RegisteredTask) -> bool) -> Vec<RegisteredTask> {
        self.tasks
            .extract_if(|_, task| remove(task))
            .map(|(_, task)| task)
            .collect()
    }

    pub(crate) fn sweep(&mut self, now: Instant, is_dirty: impl Fn(&str) -> bool) -> SweepOutcome {
        let mut expired: Vec<_> = self
            .keep_alives
            .extract_if(|_, lease| now >= lease.expires_at)
            .collect();
        expired.sort_unstable_by_key(|(id, _)| id.0);
        let stalled: HashSet<_> = expired
            .iter()
            .filter(|(_, lease)| lease.kind != KeepAliveKind::AtomicWrite)
            .map(|(id, _)| *id)
            .collect();
        let protected: HashSet<_> = self
            .keep_alives
            .values()
            .map(|lease| lease.tab_id.as_str())
            .collect();

        let mut eligible: Vec<_> = self
            .views
            .iter()
            .filter_map(|((_, tab), live)| {
                if live.visibility != TabVisibility::Hidden {
                    return None;
                }
                let since = live.hidden_since?;
                (!protected.contains(tab.as_str()) && !is_dirty(tab)).then_some((
                    since,
                    live.last_active_seq,
                    tab,
                ))
            })
            .collect();
        eligible.sort_unstable();
        let over_capacity = eligible
            .len()
            .saturating_sub(self.policy.max_hidden_live_tabs);
        let discarded: Vec<_> = eligible
            .into_iter()
            .enumerate()
            .take_while(|(index, (since, _, _))| {
                *index < over_capacity
                    || now.saturating_duration_since(*since) >= self.policy.idle_timeout
            })
            .map(|(_, (_, _, id))| id.clone())
            .collect();
        let discarded_tabs: HashSet<_> = discarded.iter().map(String::as_str).collect();
        if !discarded_tabs.is_empty() {
            self.retain_views(|(_, id)| !discarded_tabs.contains(id.as_str()));
        }
        let cancelled = self.take_tasks(|task| {
            task.keep_alive.is_some_and(|id| stalled.contains(&id))
                || discarded_tabs.contains(task.tab_id.as_str())
        });
        SweepOutcome {
            expired,
            discarded,
            cancelled,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        future::pending,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use gpui_kit::{App, AppContext, Context, IntoElement, Render, TestAppContext, Window, div};
    use rv_plugin_api::DEFAULT_KEEP_ALIVE_TTL;

    use super::*;

    struct Pane;

    impl Render for Pane {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    fn pane(cx: &mut App) -> AnyView {
        cx.new(|_| Pane).into()
    }

    #[gpui_kit::test]
    fn visibility_changes_start_and_reset_the_idle_deadline(cx: &mut TestAppContext) {
        let mut tabs = TabRuntime::default();
        let now = Instant::now();
        let window = WindowId::from(1);
        let timeout = tabs.policy.idle_timeout;
        let visible = HashSet::from(["a"]);
        assert_eq!(
            tabs.reconcile_visibility(["a"], &visible, now),
            [("a".into(), TabVisibility::Visible)],
        );
        cx.update(|cx| tabs.insert_view(window, "a".into(), pane(cx), now));
        let mounted = tabs.view(window, "a").unwrap().entity_id();
        assert!(tabs.sweep(now + timeout, |_| false).discarded.is_empty());

        let hidden_at = now + timeout;
        assert_eq!(
            tabs.reconcile_visibility(["a"], &HashSet::new(), hidden_at),
            [("a".into(), TabVisibility::Hidden)],
        );
        assert!(
            tabs.sweep(hidden_at + timeout - Duration::from_secs(1), |_| false)
                .discarded
                .is_empty()
        );
        let visible_at = hidden_at + timeout;
        tabs.reconcile_visibility(["a"], &visible, visible_at);
        assert_eq!(tabs.view(window, "a").unwrap().entity_id(), mounted);
        tabs.reconcile_visibility(["a"], &HashSet::new(), visible_at);
        assert!(tabs.sweep(visible_at, |_| false).discarded.is_empty());
        assert_eq!(tabs.sweep(visible_at + timeout, |_| false).discarded, ["a"]);
        assert_eq!(tabs.visibility("a"), TabVisibility::Hidden);
        assert!(
            !tabs
                .live_views_for_test
                .borrow()
                .contains_key(&(window, "a".into()))
        );
    }

    #[gpui_kit::test]
    fn lru_discards_only_eligible_hidden_views(cx: &mut TestAppContext) {
        let mut tabs = TabRuntime::default();
        let now = Instant::now();
        let window = WindowId::from(1);
        let ids: Vec<_> = (0..10).map(|index| format!("tab-{index}")).collect();
        tabs.reconcile_visibility(["visible"], &HashSet::from(["visible"]), now);
        cx.update(|cx| {
            for id in ids
                .iter()
                .map(String::as_str)
                .chain(["dirty", "leased", "visible"])
            {
                tabs.insert_view(window, id.to_owned(), pane(cx), now);
            }
        });
        let deadline = now + tabs.policy.idle_timeout;
        let lease = tabs.acquire_keep_alive(
            "leased",
            KeepAliveKind::BackgroundWork,
            Duration::from_secs(600),
            now,
        );
        let dirty = |tab: &str| tab == "dirty";
        assert_eq!(tabs.sweep(now, dirty).discarded, ["tab-0", "tab-1"]);
        assert_eq!(tabs.views.len(), 11);
        assert_eq!(tabs.sweep(deadline, dirty).discarded, &ids[2..]);
        assert_eq!(tabs.views.len(), 3);
        tabs.release_keep_alive(lease);
        assert_eq!(
            tabs.sweep(deadline, |_| false).discarded,
            ["dirty", "leased"]
        );
        assert!(tabs.view(window, "visible").is_some());
    }

    #[tokio::test]
    async fn renewed_lease_expires_at_new_deadline_and_cancels_its_own_tasks() {
        let now = Instant::now();
        let mut tabs = TabRuntime::default();
        let ttl = DEFAULT_KEEP_ALIVE_TTL;
        let critical = tabs.acquire_keep_alive("job", KeepAliveKind::CriticalJob, ttl, now);
        assert!(tabs.has_critical_job("job", now));
        assert_eq!(tabs.quit_guard_job_count(now), 1);
        let worker = tokio::spawn(pending::<()>());
        let other = tokio::spawn(pending::<()>());
        let cancelled = Arc::new(AtomicUsize::new(0));
        let calls = cancelled.clone();
        tabs.register_task(
            "job",
            worker.abort_handle(),
            Some(Box::new(move || {
                calls.fetch_add(1, Ordering::Relaxed);
            })),
            Some(critical),
        );
        let other_id = tabs.register_task("job", other.abort_handle(), None, None);
        assert!(tabs.renew_keep_alive(critical, ttl, now + ttl / 2));
        assert!(tabs.sweep(now + ttl, |_| false).expired.is_empty());

        let expiry = now + ttl + ttl / 2;
        assert!(!tabs.renew_keep_alive(critical, ttl, expiry));
        let outcome = tabs.sweep(expiry, |_| false);
        assert_eq!(outcome.expired.len(), 1);
        assert_eq!(outcome.expired[0].0, critical);
        assert_eq!(outcome.cancelled.len(), 1);
        for task in outcome.cancelled {
            task.cancel();
        }
        assert!(worker.await.unwrap_err().is_cancelled());
        assert_eq!(cancelled.load(Ordering::Relaxed), 1);
        assert!(!other.is_finished());
        tabs.unregister_task(other_id);
        other.abort();
        assert!(!tabs.has_critical_job("job", expiry));
        assert_eq!(tabs.quit_guard_job_count(expiry), 0);
    }

    #[gpui_kit::test]
    fn migration_and_purge_remove_old_window_entries_even_if_view_is_retained(
        cx: &mut TestAppContext,
    ) {
        let mut tabs = TabRuntime::default();
        let now = Instant::now();
        let main = WindowId::from(1);
        let popout = WindowId::from(2);
        let old = cx.update(|cx| {
            let old = pane(cx);
            tabs.insert_view(main, "moved".into(), old.clone(), now);
            tabs.insert_view(main, "other".into(), pane(cx), now);
            old
        });
        tabs.drop_other_window_view(popout, "moved");
        assert!(tabs.view(main, "moved").is_none());
        assert!(
            tabs.live_views_for_test
                .borrow()
                .get(&(main, "moved".into()))
                .is_none()
        );
        cx.update(|cx| tabs.insert_view(popout, "moved".into(), pane(cx), now));
        assert_ne!(
            tabs.view(popout, "moved").unwrap().entity_id(),
            old.entity_id()
        );
        tabs.purge_window_views(popout);
        assert!(tabs.view(popout, "moved").is_none());
        assert!(tabs.view(main, "other").is_some());
        assert_eq!(tabs.live_views_for_test.borrow().len(), 1);
    }

    #[tokio::test]
    async fn retirement_cancels_tasks_and_only_keeps_detached_atomic_writes() {
        let now = Instant::now();
        let mut tabs = TabRuntime::default();
        let ttl = DEFAULT_KEEP_ALIVE_TTL;
        tabs.reconcile_visibility(["tab"], &HashSet::from(["tab"]), now);
        let background = tabs.acquire_keep_alive("tab", KeepAliveKind::BackgroundWork, ttl, now);
        let critical = tabs.acquire_keep_alive("tab", KeepAliveKind::CriticalJob, ttl, now);
        let atomic_write = tabs.acquire_keep_alive("tab", KeepAliveKind::AtomicWrite, ttl, now);
        let worker = tokio::spawn(pending::<()>());
        tabs.register_task("tab", worker.abort_handle(), None, Some(background));
        for task in tabs.retire_tab("tab") {
            task.cancel();
        }
        assert!(worker.await.unwrap_err().is_cancelled());
        assert_eq!(tabs.visibility("tab"), TabVisibility::Hidden);
        assert!(!tabs.renew_keep_alive(background, ttl, now));
        assert!(!tabs.renew_keep_alive(critical, ttl, now));
        assert_eq!(tabs.quit_guard_job_count(now), 1);
        assert!(tabs.release_keep_alive(atomic_write).is_some());
        assert_eq!(tabs.quit_guard_job_count(now), 0);
    }
}
