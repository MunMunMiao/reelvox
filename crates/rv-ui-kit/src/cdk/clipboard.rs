//! Headless OS clipboard controller: [`CdkClipboard`], [`PendingCopy`], and timed copied-state reset.

use std::time::Duration;

use gpui_kit::{App, ClipboardItem, Context, EntityId, SharedString, Task};

use crate::motion;

/// Represents a single clipboard copy payload before or after committing to the OS clipboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingCopy {
    text: SharedString,
    copied: bool,
    destroyed: bool,
}

impl PendingCopy {
    /// Creates a pending copy operation for `text` without writing to the clipboard yet.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            copied: false,
            destroyed: false,
        }
    }

    /// Text payload that will be (or was) copied.
    pub fn text(&self) -> &SharedString {
        &self.text
    }

    /// Returns `true` once [`Self::copy`] succeeded.
    pub const fn is_copied(&self) -> bool {
        self.copied
    }

    /// Returns `true` after [`Self::destroy`] has been called.
    pub const fn is_destroyed(&self) -> bool {
        self.destroyed
    }

    /// Commits the payload to GPUI's OS clipboard. Returns `false` if already destroyed.
    pub fn copy(&mut self, cx: &mut App) -> bool {
        if self.destroyed {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(self.text.to_string()));
        self.copied = true;
        true
    }

    /// Marks this pending copy cancelled/destroyed so subsequent [`Self::copy`] calls become no-ops.
    pub fn destroy(&mut self) {
        self.destroyed = true;
    }
}

/// Stateful headless clipboard helper managing `cx.write_to_clipboard` and a timed
/// copied-state cooldown (`crate::motion::dur_clipboard_feedback()`, `1.2s` by default).
pub struct CdkClipboard {
    copied: bool,
    last_copied: Option<SharedString>,
    cooldown: Duration,
    reset_task: Option<Task<()>>,
}

impl std::fmt::Debug for CdkClipboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkClipboard")
            .field("copied", &self.copied)
            .field("last_copied", &self.last_copied)
            .field("cooldown", &self.cooldown)
            .finish_non_exhaustive()
    }
}

impl Default for CdkClipboard {
    fn default() -> Self {
        Self::new()
    }
}

impl CdkClipboard {
    /// Creates a new clipboard state using [`motion::dur_clipboard_feedback`].
    pub const fn new() -> Self {
        Self {
            copied: false,
            last_copied: None,
            cooldown: motion::dur_clipboard_feedback(),
            reset_task: None,
        }
    }

    /// Overrides the timed copied-state cooldown duration.
    pub const fn with_cooldown(mut self, cooldown: Duration) -> Self {
        self.cooldown = cooldown;
        self
    }

    /// Returns the configured copied-state cooldown duration.
    pub const fn cooldown(&self) -> Duration {
        self.cooldown
    }

    /// Default application clipboard feedback duration (`crate::motion::dur_clipboard_feedback()`).
    pub const fn cooldown_duration() -> Duration {
        motion::dur_clipboard_feedback()
    }

    /// Returns `true` while the copied feedback cooldown is active.
    pub const fn is_copied(&self) -> bool {
        self.copied
    }

    /// Returns the most recently copied value, if any.
    pub fn last_copied(&self) -> Option<&SharedString> {
        self.last_copied.as_ref()
    }

    /// Creates a [`PendingCopy`] without writing to the clipboard yet.
    pub fn begin_copy(text: impl Into<SharedString>) -> PendingCopy {
        PendingCopy::new(text)
    }

    /// Immediately writes `text` to the OS clipboard and returns the completed [`PendingCopy`].
    pub fn copy_text(text: impl Into<SharedString>, cx: &mut App) -> PendingCopy {
        let mut pending = PendingCopy::new(text);
        pending.copy(cx);
        pending
    }

    /// Reads the current plain-text value from the OS clipboard, if present.
    pub fn read_text(cx: &App) -> Option<String> {
        cx.read_from_clipboard().and_then(|item| item.text())
    }

    /// Writes `value` to the OS clipboard and enters the timed copied state unless already in cooldown.
    ///
    /// Returns `true` when the clipboard write occurred, or `false` if ignored during an active cooldown.
    pub fn copy_with_reset(
        &mut self,
        value: impl Into<SharedString>,
        parent_view: Option<EntityId>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.copied {
            return false;
        }
        self.force_copy_with_reset(value, parent_view, cx)
    }

    /// Writes `value` to the OS clipboard and restarts the timed copied-state reset timer,
    /// even if a previous cooldown was still active.
    pub fn force_copy_with_reset(
        &mut self,
        value: impl Into<SharedString>,
        parent_view: Option<EntityId>,
        cx: &mut Context<Self>,
    ) -> bool {
        let value = value.into();
        cx.write_to_clipboard(ClipboardItem::new_string(value.to_string()));
        self.copied = true;
        self.last_copied = Some(value);
        let cooldown = self.cooldown;
        self.reset_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(cooldown).await;
            let _ = weak.update(cx, |state, cx| {
                state.copied = false;
                state.reset_task = None;
                cx.notify();
            });
            if let Some(view_id) = parent_view {
                cx.update(|app| app.notify(view_id));
            }
        }));
        cx.notify();
        true
    }

    /// Immediately clears the copied state and cancels any pending reset timer.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.copied = false;
        self.reset_task = None;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{AppContext as _, TestAppContext};

    #[gpui_kit::test]
    fn pending_copy_and_immediate_clipboard_write_work(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut destroyed = CdkClipboard::begin_copy("ignored");
            destroyed.destroy();
            assert!(destroyed.is_destroyed());
            assert!(!destroyed.copy(cx));
            assert!(!destroyed.is_copied());

            let pending = CdkClipboard::copy_text("hello reelvox", cx);
            assert!(pending.is_copied());
            assert_eq!(pending.text().as_ref(), "hello reelvox");
            assert_eq!(
                CdkClipboard::read_text(cx).as_deref(),
                Some("hello reelvox")
            );
        });
    }

    #[gpui_kit::test]
    fn cdk_clipboard_manages_cooldown_and_timed_reset(cx: &mut TestAppContext) {
        let state = cx.new(|_| CdkClipboard::new());
        assert_eq!(
            state.read_with(cx, |s, _| s.cooldown()),
            motion::dur_clipboard_feedback()
        );

        let copied_first = state.update(cx, |s, cx| s.copy_with_reset("first", None, cx));
        assert!(copied_first);
        assert!(state.read_with(cx, |s, _| s.is_copied()));
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("first")
        );

        // Suppressed while cooldown is active.
        let suppressed = state.update(cx, |s, cx| s.copy_with_reset("second", None, cx));
        assert!(!suppressed);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("first")
        );

        // Halfway through 1.2s cooldown, still copied.
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
        assert!(state.read_with(cx, |s, _| s.is_copied()));

        // Past 1.2s cooldown, copied state resets automatically.
        cx.executor().advance_clock(Duration::from_millis(650));
        cx.run_until_parked();
        assert!(!state.read_with(cx, |s, _| s.is_copied()));

        // Now copying again succeeds, and reset() clears immediately.
        assert!(state.update(cx, |s, cx| s.copy_with_reset("third", None, cx)));
        assert!(state.read_with(cx, |s, _| s.is_copied()));
        state.update(cx, |s, cx| s.reset(cx));
        assert!(!state.read_with(cx, |s, _| s.is_copied()));
    }
}
