use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{App, Entity, Modifiers, Task, Window};

use crate::motion;

/// Returns the numeric step multiplier for `modifiers`: `10.0` with Shift, `0.1` with Alt, `1.0`
/// otherwise.
pub const fn step_multiplier(modifiers: Modifiers) -> f32 {
    if modifiers.shift {
        10.0
    } else if modifiers.alt {
        0.1
    } else {
        1.0
    }
}

/// Cancellable keyed hold-to-spin timer for `StepperControl` and `MonoNumberInput` buttons.
///
/// Executes an immediate step on press, waits `400 ms` (`dur_step_hold_delay()`), and repeats
/// every `60 ms` (`dur_step_hold_interval()`) until stopped or `on_step` returns `false` (at bound).
#[derive(Default)]
pub struct HoldSpinSession {
    epoch: Rc<Cell<u64>>,
    task: Option<Task<()>>,
}

impl_debug_non_exhaustive!(HoldSpinSession);

impl HoldSpinSession {
    /// Returns `true` when a hold-repeat task is currently active.
    pub fn is_active(&self) -> bool {
        self.task.is_some()
    }

    /// Cancels any active hold-repeat task immediately.
    pub fn cancel(&mut self) {
        self.epoch.set(self.epoch.get().wrapping_add(1));
        self.task = None;
    }

    /// Cancels `session` via its entity handle.
    pub fn stop(session: &Entity<Self>, cx: &mut App) {
        session.update(cx, |this, _| this.cancel());
    }

    /// Executes an immediate step via `on_step`, then schedules `400 ms -> 60 ms` repeats while
    /// `on_step` returns `true`.
    pub fn start(
        session: &Entity<Self>,
        window: &mut Window,
        cx: &mut App,
        mut on_step: impl FnMut(&mut Window, &mut App) -> bool + 'static,
    ) {
        Self::stop(session, cx);
        if !on_step(window, cx) {
            return;
        }
        let my_epoch = session.update(cx, |this, _| {
            let next = this.epoch.get().wrapping_add(1);
            this.epoch.set(next);
            next
        });
        let weak = session.downgrade();
        let initial_delay = motion::dur_step_hold_delay();
        let repeat_interval = motion::dur_step_hold_interval();

        let task = window.spawn(cx, async move |async_cx| {
            async_cx.background_executor().timer(initial_delay).await;
            loop {
                let tick = async_cx.update(|window, cx| {
                    let still_active = weak
                        .upgrade()
                        .is_some_and(|entity| entity.read(cx).epoch.get() == my_epoch);
                    if !still_active {
                        return false;
                    }
                    let keep_going = on_step(window, cx);
                    if !keep_going && let Some(entity) = weak.upgrade() {
                        entity.update(cx, |this, _| {
                            if this.epoch.get() == my_epoch {
                                this.cancel();
                            }
                        });
                    }
                    keep_going
                });
                if !matches!(tick, Ok(true)) {
                    break;
                }
                async_cx.background_executor().timer(repeat_interval).await;
            }
        });

        session.update(cx, |this, _| {
            if this.epoch.get() == my_epoch {
                this.task = Some(task);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::prelude::*;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        Context, InputEvent as _, IntoElement, Render, TestAppContext, TestSupportExt as _, div,
        px, size,
    };

    use super::*;

    #[gpui_kit::test]
    fn hold_spin_session_steps_immediately_waits_400ms_repeats_60ms_and_stops_at_bound(
        cx: &mut TestAppContext,
    ) {
        struct SpinHarness {
            count: Rc<Cell<i32>>,
        }

        impl Render for SpinHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let session = window.use_keyed_state("spin", cx, |_, _| HoldSpinSession::default());
                let session_up = session.clone();
                let count = Rc::clone(&self.count);
                div()
                    .id("spin-btn")
                    .test_support()
                    .size(px(40.))
                    .on_mouse_down(gpui_kit::MouseButton::Left, move |_, window, cx| {
                        let count = Rc::clone(&count);
                        HoldSpinSession::start(&session, window, cx, move |_, _| {
                            let next = count.get() + 1;
                            count.set(next);
                            next < 4
                        });
                    })
                    .on_mouse_up(gpui_kit::MouseButton::Left, move |_, _, cx| {
                        HoldSpinSession::stop(&session_up, cx)
                    })
            }
        }

        let count = Rc::new(Cell::new(0));
        let (window, _) =
            crate::test_support::open_test_window(cx, Some(size(px(120.), px(80.))), {
                let count = Rc::clone(&count);
                move |_, cx| cx.new(|_| SpinHarness { count })
            });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let center = window.find("spin-btn").bounds().center();
            window.dispatch_event(
                gpui_kit::MouseDownEvent {
                    button: gpui_kit::MouseButton::Left,
                    position: center,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
        })
        .unwrap();
        assert_eq!(count.get(), 1, "immediate step fires on MouseDown");

        // Before 400 ms delay elapses, still at 1.
        cx.executor().advance_clock(Duration::from_millis(350));
        cx.run_until_parked();
        assert_eq!(count.get(), 1);

        // At 400 ms, second step fires; +60 ms third, +60 ms fourth (hits bound 4 and stops!).
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        assert_eq!(count.get(), 2);
        cx.executor().advance_clock(Duration::from_millis(60));
        cx.run_until_parked();
        assert_eq!(count.get(), 3);
        cx.executor().advance_clock(Duration::from_millis(60));
        cx.run_until_parked();
        assert_eq!(count.get(), 4);

        // Additional clock advances do not step past bound 4.
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        assert_eq!(count.get(), 4);
    }
}
