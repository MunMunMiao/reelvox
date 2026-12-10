//! Applies tab runtime policy and publishes lifecycle effects on the GPUI thread.

use gpui_kit::{AnyView, App, Window, WindowId};
use rv_core::TabRecord;
#[cfg(any(test, feature = "test-support"))]
use rv_plugin_api::TabVisibility;
use rv_plugin_api::{HostEvent, KeepAliveId, KeepAliveKind};

use super::*;

impl WorkbenchState {
    pub(crate) fn ensure_tab_view(
        state: &Entity<Self>,
        tab: &TabRecord,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyView> {
        let window_id = window.window_handle().window_id();
        #[cfg(any(test, feature = "test-support"))]
        {
            let owners = &state.read(cx).tab_runtime.pane_windows_for_test;
            if owners.get(&tab.id).is_some_and(|owner| *owner != window_id)
                || owners
                    .iter()
                    .any(|(id, owner)| *owner == window_id && id != &tab.id)
            {
                return None;
            }
        }
        if let Some(view) = state.read(cx).tab_runtime.view(window_id, &tab.id) {
            return Some(view);
        }
        let entry = PluginRegistry::global(cx).entry(&tab.plugin)?.clone();
        let host = state.read(cx).plugin_host(Some(tab.id.clone().into()));
        state.update(cx, |state, _| {
            state.tab_runtime.drop_other_window_view(window_id, &tab.id);
        });
        // Plugin creation can call back into WorkbenchHost to register work or read state.
        let view = entry.create_view(tab.id.clone().into(), host, window, cx);
        state.update(cx, |state, _| {
            state
                .tab_runtime
                .insert_view(window_id, tab.id.clone(), view.clone(), Instant::now());
        });
        Some(view)
    }

    pub(crate) fn purge_window_views(&mut self, window: WindowId) {
        self.tab_runtime.purge_window_views(window);
    }

    pub(super) fn reconcile_tab_visibility(&mut self, now: Instant, cx: &mut Context<Self>) {
        let mut visible = HashSet::new();
        if !self.is_welcome_active() {
            visible.extend(self.workspace.items.iter().map(|item| item.active_tab_id()));
        }
        visible.extend(self.tool_windows.values().map(|tw| tw.tab.id.as_str()));
        let known = self
            .workspace
            .tabs
            .keys()
            .map(String::as_str)
            .chain(self.tool_windows.values().map(|tw| tw.tab.id.as_str()));
        for (tab_id, visibility) in self.tab_runtime.reconcile_visibility(known, &visible, now) {
            self.plugin_services.emit(
                HostEvent::TabVisibilityChanged {
                    tab_id: tab_id.into(),
                    visibility,
                },
                cx,
            );
        }
    }

    pub(crate) fn acquire_keep_alive(
        &mut self,
        tab: &str,
        kind: KeepAliveKind,
        ttl: Duration,
        cx: &mut Context<Self>,
    ) -> KeepAliveId {
        let id = self
            .tab_runtime
            .acquire_keep_alive(tab, kind, ttl, Instant::now());
        if kind != KeepAliveKind::BackgroundWork {
            self.sync_quit_guard(cx);
            cx.notify();
        }
        id
    }

    pub(crate) fn release_keep_alive(&mut self, id: KeepAliveId, cx: &mut Context<Self>) {
        if self
            .tab_runtime
            .release_keep_alive(id)
            .is_some_and(|lease| lease.kind != KeepAliveKind::BackgroundWork)
        {
            self.sync_quit_guard(cx);
            cx.notify();
        }
    }

    pub(crate) fn tab_has_critical_job(&self, tab: &str) -> bool {
        self.tab_runtime.has_critical_job(tab, Instant::now())
    }

    pub(super) fn start_tab_maintenance(cx: &mut Context<Self>) {
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            while let Some(interval) = this
                .upgrade()
                .map(|state| cx.update(|cx| state.read(cx).tab_runtime.policy.sweep_interval))
            {
                cx.background_executor().timer(interval).await;
                if this
                    .update(cx, |state, cx| state.sweep_tab_runtime(Instant::now(), cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn sweep_tab_runtime(&mut self, now: Instant, cx: &mut Context<Self>) {
        let registry = PluginRegistry::global(cx);
        let outcome = self.tab_runtime.sweep(now, |id| {
            self.workspace
                .tabs
                .get(id)
                .is_some_and(|tab| registry.has_unsaved_changes(tab, cx))
        });
        for task in outcome.cancelled {
            task.cancel();
        }
        if !outcome.expired.is_empty() {
            for (id, lease) in outcome.expired {
                tracing::warn!(tab_id = %lease.tab_id, ?id, kind = ?lease.kind, "tab keep-alive expired");
                self.plugin_services.emit(
                    HostEvent::TabKeepAliveExpired {
                        tab_id: lease.tab_id.into(),
                        id,
                    },
                    cx,
                );
            }
            self.sync_quit_guard(cx);
            cx.notify();
        }
        for tab_id in outcome.discarded {
            self.plugin_services.emit(
                HostEvent::TabDiscarded {
                    tab_id: tab_id.into(),
                },
                cx,
            );
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn pin_test_tab_window(&mut self, tab: String, window: WindowId) {
        self.tab_runtime.drop_other_window_view(window, &tab);
        self.tab_runtime.pane_windows_for_test.insert(tab, window);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn sweep_tab_runtime_for_test(&mut self, now: Instant, cx: &mut Context<Self>) {
        self.sweep_tab_runtime(now, cx);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn tab_visibility_for_test(&self, tab: &str) -> TabVisibility {
        self.tab_runtime.visibility(tab)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_tab_discard_policy_for_test(&mut self, policy: crate::canvas::TabDiscardPolicy) {
        self.tab_runtime.policy = policy;
    }
}
