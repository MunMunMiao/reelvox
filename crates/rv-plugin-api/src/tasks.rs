//! Run plugin work on the application runtime and coordinate its tab lifetime.

use std::cell::Cell;
use std::fmt;
use std::future::Future;
use std::rc::Rc;

use gpui_kit::{App, Context, SharedString, WeakEntity};
use tokio::task::{JoinError, JoinHandle};

use crate::{DEFAULT_KEEP_ALIVE_TTL, HostEvent, KeepAliveId, KeepAliveKind, PluginHost};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub struct TrackedTaskOptions {
    /// Cooperative cancellation for work that may already be running on the blocking pool.
    pub cancel: Option<Box<dyn FnOnce() + Send>>,
    pub keep_alive: Option<KeepAliveId>,
}

impl fmt::Debug for TrackedTaskOptions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TrackedTaskOptions")
            .field("keep_alive", &self.keep_alive)
            .finish_non_exhaustive()
    }
}

pub fn spawn_task<V: 'static, T: Send + 'static>(
    host: &PluginHost,
    cx: &mut Context<V>,
    future: impl Future<Output = T> + Send + 'static,
    then: impl FnOnce(&mut V, T, &mut Context<V>) + 'static,
) {
    spawn_task_with_app(host, cx, future, deliver_to_view(then));
}

pub fn spawn_blocking<V: 'static, T: Send + 'static>(
    host: &PluginHost,
    cx: &mut Context<V>,
    work: impl FnOnce() -> T + Send + 'static,
    then: impl FnOnce(&mut V, T, &mut Context<V>) + 'static,
) {
    spawn_blocking_with_app(host, cx, work, deliver_to_view(then));
}

/// Deliver the worker's result even if the originating view has been released.
pub fn spawn_blocking_with_app<V: 'static, T: Send + 'static>(
    host: &PluginHost,
    cx: &mut Context<V>,
    work: impl FnOnce() -> T + Send + 'static,
    then: impl FnOnce(WeakEntity<V>, Result<T, JoinError>, &mut App) + 'static,
) {
    spawn_tracked_blocking(host, cx, TrackedTaskOptions::default(), work, then);
}

/// Deliver a future's result even if the originating view has been released.
pub fn spawn_task_with_app<V: 'static, T: Send + 'static>(
    host: &PluginHost,
    cx: &mut Context<V>,
    future: impl Future<Output = T> + Send + 'static,
    then: impl FnOnce(WeakEntity<V>, Result<T, JoinError>, &mut App) + 'static,
) {
    spawn_tracked_task(host, cx, TrackedTaskOptions::default(), future, then);
}

pub fn spawn_tracked_task<V: 'static, T: Send + 'static>(
    host: &PluginHost,
    cx: &mut Context<V>,
    options: TrackedTaskOptions,
    future: impl Future<Output = T> + Send + 'static,
    then: impl FnOnce(WeakEntity<V>, Result<T, JoinError>, &mut App) + 'static,
) {
    let task = host.services().tokio(cx).spawn(future);
    deliver_tracked(host, cx, task, options, then);
}

pub fn spawn_tracked_blocking<V: 'static, T: Send + 'static>(
    host: &PluginHost,
    cx: &mut Context<V>,
    options: TrackedTaskOptions,
    work: impl FnOnce() -> T + Send + 'static,
    then: impl FnOnce(WeakEntity<V>, Result<T, JoinError>, &mut App) + 'static,
) {
    let task = host.services().tokio(cx).spawn_blocking(work);
    deliver_tracked(host, cx, task, options, then);
}

fn deliver_tracked<V: 'static, T: Send + 'static>(
    host: &PluginHost,
    cx: &mut Context<V>,
    task: JoinHandle<T>,
    options: TrackedTaskOptions,
    then: impl FnOnce(WeakEntity<V>, Result<T, JoinError>, &mut App) + 'static,
) {
    let registration = host.tab_id().map(|tab_id| {
        let id = host.services().register_tab_task(
            tab_id,
            task.abort_handle(),
            options.cancel,
            options.keep_alive,
            cx,
        );
        (host.clone(), id)
    });
    cx.spawn(async move |view, cx| {
        let result = task.await;
        cx.update(|cx| {
            if let Some((host, id)) = registration {
                host.services().unregister_tab_task(id, cx);
            }
            then(view, result, cx);
        });
    })
    .detach();
}

fn deliver_to_view<V: 'static, T: Send + 'static>(
    then: impl FnOnce(&mut V, T, &mut Context<V>) + 'static,
) -> impl FnOnce(WeakEntity<V>, Result<T, JoinError>, &mut App) + 'static {
    move |view, result, cx| match result {
        Ok(value) => {
            let _ = view.update(cx, |view, cx| then(view, value, cx));
        }
        Err(error) if !error.is_cancelled() => {
            tracing::warn!(%error, "plugin task failed to finish")
        }
        Err(_) => {}
    }
}

/// Commits through tab close. Returns the lease so callers can renew it on progress.
///
/// Completion receives whether the tab is still open, then the helper releases the lease.
pub fn spawn_atomic_write<T: Send + 'static>(
    host: &PluginHost,
    tab_id: SharedString,
    cx: &mut App,
    future: impl Future<Output = T> + Send + 'static,
    complete: impl FnOnce(&PluginHost, Result<T, JoinError>, bool, &mut App) + 'static,
) -> KeepAliveId {
    let host = host.clone();
    let services = host.services();
    let lease = services.acquire_keep_alive(
        &tab_id,
        KeepAliveKind::AtomicWrite,
        DEFAULT_KEEP_ALIVE_TTL,
        cx,
    );
    let open = Rc::new(Cell::new(true));
    let events = services.events(cx);
    let retirement = cx.subscribe(&events, {
        let open = open.clone();
        move |_, event, _| {
            if matches!(event, HostEvent::TabClosed { tab_id: closed } if closed == &tab_id) {
                open.set(false);
            }
        }
    });
    let task = services.tokio(cx).spawn(future);
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            complete(&host, result, open.get(), cx);
            host.services().release_keep_alive(lease, cx);
        });
        drop(retirement);
    })
    .detach();
    lease
}
