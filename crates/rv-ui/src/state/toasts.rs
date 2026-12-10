//! Transient toasts, their lifecycle pump, and retry-toast timers.

use super::*;
use gpui_kit::base::{ToastOptions, ToastTransitionStatus};

/// Auto-hide dwell after a toast has finished entering.
const TOAST_AUTO_DISMISS: Duration = Duration::from_secs(4);

/// Lifecycle pump cadence: fast enough that the enter transition settles within one
/// `dur_base` window, cheap because it runs only while a toast is mounted.
const TOAST_TICK: Duration = rv_ui_kit::motion::dur_snap();

pub(super) enum RetryToastTimer {
    Paused(Duration),
    Running { deadline: Instant, _task: Task<()> },
}

impl WorkbenchState {
    pub fn push_toast(&mut self, message: String, tone: ToastTone, cx: &mut Context<Self>) {
        self.push_toast_with_action(message, tone, None, cx);
    }

    pub(super) fn push_toast_with_action(
        &mut self,
        message: String,
        tone: ToastTone,
        action: Option<(String, ImportRetry)>,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.wrapping_add(1);
        let actionable = action.is_some();
        let now = cx.background_executor().now();
        let _ = self.toasts.push(
            id,
            Toast {
                id,
                message,
                tone,
                action,
            },
            // Retry toasts pause under the scan gate instead of auto-hiding.
            ToastOptions {
                timeout: (!actionable).then_some(TOAST_AUTO_DISMISS),
            },
            now,
        );
        if actionable {
            self.retry_toast_timers
                .insert(id, RetryToastTimer::Paused(TOAST_AUTO_DISMISS));
        }
        self.start_toast_pump(cx);
        cx.notify();
    }

    /// Advances the toast lifecycle clock while any toast is mounted.
    fn start_toast_pump(&mut self, cx: &mut Context<Self>) {
        if self.toast_pump_active {
            return;
        }
        self.toast_pump_active = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TOAST_TICK).await;
                let running = this.update(cx, |state, cx| {
                    let now = cx.background_executor().now();
                    let advance = state.toasts.advance(now, false);
                    if advance.changed {
                        cx.notify();
                    }
                    !state.toasts.is_empty()
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
            let _ = this.update(cx, |state, _| state.toast_pump_active = false);
        })
        .detach();
    }

    pub(super) fn sync_retry_toast_timers(&mut self, cx: &mut Context<Self>) {
        let allowed = !self.import_dialog.scanning && self.allows_modal(Modal::Import);
        let now = cx.background_executor().now();
        for (&id, timer) in &mut self.retry_toast_timers {
            match (allowed, &*timer) {
                (false, RetryToastTimer::Running { deadline, .. }) => {
                    *timer = RetryToastTimer::Paused(deadline.saturating_duration_since(now));
                }
                (true, RetryToastTimer::Paused(remaining)) => {
                    *timer = RetryToastTimer::Running {
                        deadline: now + *remaining,
                        _task: Self::toast_expiry(id, *remaining, cx),
                    };
                }
                _ => {}
            }
        }
    }

    fn toast_expiry(id: u64, duration: Duration, cx: &mut Context<Self>) -> Task<()> {
        let timer = cx.background_executor().timer(duration);
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |state, cx| state.dismiss_toast(id, cx));
        })
    }

    pub fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        self.retry_toast_timers.remove(&id);
        let now = cx.background_executor().now();
        if !self.toasts.dismiss(&id, now) {
            return;
        }
        if cx.reduce_motion() {
            // Settle the exit transition synchronously so static snapshots never see a
            // fading toast.
            self.toasts
                .advance(now + rv_ui_kit::motion::dur_snap(), false);
        }
        cx.notify();
    }

    /// Whether any toast is currently mounted.
    pub fn has_toasts(&self) -> bool {
        !self.toasts.is_empty()
    }

    /// Mounted toasts in display order.
    pub fn toasts(&self) -> Vec<&Toast> {
        self.toasts.iter().map(|(_, toast, _)| toast).collect()
    }

    /// Mounted toasts with their lifecycle phase, for the window overlay.
    pub(crate) fn toast_entries(
        &self,
    ) -> impl Iterator<Item = (&Toast, ToastTransitionStatus)> + '_ {
        self.toasts.iter().map(|(_, toast, status)| (toast, status))
    }

    #[cfg(test)]
    pub(crate) fn push_retry_toast_for_test(
        &mut self,
        message: String,
        cx: &mut Context<Self>,
    ) -> u64 {
        let id = self.next_toast_id;
        self.push_toast_with_action(
            message,
            ToastTone::Err,
            Some((
                "Retry".to_owned(),
                ImportRetry {
                    paths: Vec::new(),
                    worklist_id: 0,
                    mode: ImportDialogMode::Files,
                    full: false,
                },
            )),
            cx,
        );
        id
    }

    #[cfg(test)]
    pub(crate) fn set_import_scanning_for_test(&mut self, scanning: bool, cx: &mut Context<Self>) {
        self.import_dialog.scanning = scanning;
        self.sync_retry_toast_timers(cx);
        cx.notify();
    }
}
