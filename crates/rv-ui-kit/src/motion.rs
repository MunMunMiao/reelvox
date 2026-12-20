//! GPUI projections of the [`rv_core`] motion primitives.
//!
//! Every duration, easing curve, and spring in the application resolves here so components
//! share one CDS-calibrated timing scale and one reduce-motion policy.

use std::f32::consts::TAU;
use std::time::Duration;

use gpui_kit::base::{
    Easing, Presence, PresenceSample, ReducedMotion, Spring, Transition, TransitionId, spring,
    transition,
};
use gpui_kit::{Animation, App, Bounds, ElementId, Pixels, Window, point, size};
use rv_core::{
    BezierSpec, DELAY_HOVER_REVEAL_MS, DELAY_LOADING_REVEAL_MS, DELAY_SCROLLBAR_HIDE_MS,
    DELAY_SPRINGBOARD_MERGE_DWELL_MS, DELAY_SPRINGBOARD_REFLOW_MS, DELAY_STEP_HOLD_MS,
    DELAY_SUBMENU_GRACE_MS, DELAY_TOOLTIP_SKIP_MS, DELAY_TOOLTIP_WARMUP_MS,
    DELAY_TYPEAHEAD_RESET_MS, DURATION_BASE_MS, DURATION_CLIPBOARD_FEEDBACK_MS,
    DURATION_ERROR_SHAKE_MS, DURATION_EXIT_MS, DURATION_FAST_MS, DURATION_INDETERMINATE_MS,
    DURATION_MICRO_MS, DURATION_MODAL_EXIT_MS, DURATION_PULSE_MS, DURATION_REEL_SPIN_MS,
    DURATION_SHEET_MS, DURATION_SHIMMER_MS, DURATION_SNAP_MS, DURATION_SPINNER_MS, EASE_CRISP,
    EASE_EXIT, EASE_OUT, EASE_OVERSHOOT, EASE_SHIMMER, EASE_SNAP, EASE_STANDARD,
    INTERVAL_SPRINGBOARD_TICK_MS, INTERVAL_STEP_HOLD_MS, SPRING_INDICATOR, SPRING_MICRO_POP,
    SPRING_PANEL, SPRING_SNAP, SpringSpec,
};

/// Whether motion should animate at all for the current application preference.
pub fn should_animate(cx: &App) -> bool {
    !cx.reduce_motion()
}

/// Press feedback and hover tint changes (`60 ms`).
pub const fn dur_fast() -> Duration {
    Duration::from_millis(DURATION_FAST_MS)
}

/// Asymmetric exit for popovers, tooltips, disclosures, and armed confirmations (`100 ms`).
pub const fn dur_exit() -> Duration {
    Duration::from_millis(DURATION_EXIT_MS)
}

/// Snapping affordances: switches, chips, tiny reveals, tooltip switch glide (`120 ms`).
pub const fn dur_snap() -> Duration {
    Duration::from_millis(DURATION_SNAP_MS)
}

/// Asymmetric non-blocking modal dialog exit (`140 ms`).
pub const fn dur_modal_exit() -> Duration {
    Duration::from_millis(DURATION_MODAL_EXIT_MS)
}

/// Micro-popover enter and modal backdrop fade (`160 ms`).
pub const fn dur_micro() -> Duration {
    Duration::from_millis(DURATION_MICRO_MS)
}

/// Default enter for modal cards, toasts, and collapsible reveals (`200 ms`).
pub const fn dur_base() -> Duration {
    Duration::from_millis(DURATION_BASE_MS)
}

/// Full sheets and drawers (`300 ms`).
pub const fn dur_sheet() -> Duration {
    Duration::from_millis(DURATION_SHEET_MS)
}

/// `SafePolygon` fallback timer when pointer stalls inside diagonal submenu corridor (`40 ms`).
pub const fn dur_submenu_grace() -> Duration {
    Duration::from_millis(DELAY_SUBMENU_GRACE_MS)
}

/// Opt-in anti-flicker spinner reveal delay on `MonoButton::loading_delay` (`250 ms`).
pub const fn dur_loading_delay() -> Duration {
    Duration::from_millis(DELAY_LOADING_REVEAL_MS)
}

/// Initial hover dwell before opening a tooltip from idle (`500 ms`).
pub const fn dur_tooltip_warmup() -> Duration {
    Duration::from_millis(DELAY_TOOLTIP_WARMUP_MS)
}

/// Consecutive tooltip switch grace window (`300 ms`).
pub const fn dur_tooltip_skip() -> Duration {
    Duration::from_millis(DELAY_TOOLTIP_SKIP_MS)
}

/// `TypeaheadBuffer` inactivity reset window (`500 ms`).
pub const fn dur_typeahead_reset() -> Duration {
    Duration::from_millis(DELAY_TYPEAHEAD_RESET_MS)
}

/// One-shot damped validation error shake duration (`320 ms`).
pub const fn dur_error_shake() -> Duration {
    Duration::from_millis(DURATION_ERROR_SHAKE_MS)
}

/// `HoldSpinSession` initial press hold before continuous repeat (`400 ms`).
pub const fn dur_step_hold_delay() -> Duration {
    Duration::from_millis(DELAY_STEP_HOLD_MS)
}

/// `HoldSpinSession` continuous repeat interval (`60 ms`).
pub const fn dur_step_hold_interval() -> Duration {
    Duration::from_millis(INTERVAL_STEP_HOLD_MS)
}

/// Overlay scrollbar idle hold before fading out (`800 ms`).
pub const fn dur_scrollbar_idle() -> Duration {
    Duration::from_millis(DELAY_SCROLLBAR_HIDE_MS)
}

/// Hover dwell before a reveal action set appears.
pub const fn delay_hover_reveal() -> Duration {
    Duration::from_millis(DELAY_HOVER_REVEAL_MS)
}

/// One indeterminate progress sweep.
pub const fn dur_indeterminate() -> Duration {
    Duration::from_millis(DURATION_INDETERMINATE_MS)
}

/// One skeleton shimmer pass.
pub const fn dur_shimmer() -> Duration {
    Duration::from_millis(DURATION_SHIMMER_MS)
}

/// One status pulse cycle.
pub const fn dur_pulse() -> Duration {
    Duration::from_millis(DURATION_PULSE_MS)
}

/// One full reel emblem rotation.
pub const fn dur_reel_spin() -> Duration {
    Duration::from_millis(DURATION_REEL_SPIN_MS)
}

/// Dwell a pointer must hold inside a Springboard merge core before a drag merges.
pub const fn dur_springboard_merge_dwell() -> Duration {
    Duration::from_millis(DELAY_SPRINGBOARD_MERGE_DWELL_MS)
}

/// Stability window before a displaced-neighbour Springboard reflow commits.
pub const fn dur_springboard_reflow_debounce() -> Duration {
    Duration::from_millis(DELAY_SPRINGBOARD_REFLOW_MS)
}

/// One Springboard intent-ticker interval.
pub const fn dur_springboard_tick() -> Duration {
    Duration::from_millis(INTERVAL_SPRINGBOARD_TICK_MS)
}

/// Dynamic ping-pong cycle duration for an overflowing `MarqueeText` label.
pub fn dur_marquee_cycle(cycle_secs: f32) -> Duration {
    if cycle_secs.is_finite() && cycle_secs > 0.0 {
        Duration::from_secs_f32(cycle_secs)
    } else {
        Duration::ZERO
    }
}

/// Inline green `Check` cooldown after copying to the OS clipboard (`1.2 s`).
pub const fn dur_clipboard_feedback() -> Duration {
    Duration::from_millis(DURATION_CLIPBOARD_FEEDBACK_MS)
}

/// Hover-intent delay before opening a cascading child submenu (`100 ms`).
pub const fn dur_menu_hover_intent() -> Duration {
    Duration::from_millis(DELAY_HOVER_REVEAL_MS)
}

/// Full rotation period of a vector loading spinner (`850 ms`).
pub const fn dur_spinner() -> Duration {
    Duration::from_millis(DURATION_SPINNER_MS)
}

fn easing(spec: BezierSpec) -> Easing {
    Easing::CubicBezier {
        x1: spec.x1,
        y1: spec.y1,
        x2: spec.x2,
        y2: spec.y2,
    }
}

/// Exponential snap-out curve for popovers, cards, and active states.
pub fn ease_crisp() -> Easing {
    easing(EASE_CRISP)
}

/// Accelerating ease-in curve for exiting overlays.
pub fn ease_exit() -> Easing {
    easing(EASE_EXIT)
}

/// Decelerating ease for elements arriving on screen.
pub fn ease_out() -> Easing {
    easing(EASE_OUT)
}

/// Fast-start snap with a short settle, for small state changes.
pub fn ease_snap() -> Easing {
    easing(EASE_SNAP)
}

/// Playful overshoot for confirmations and toggles.
pub fn ease_overshoot() -> Easing {
    easing(EASE_OVERSHOOT)
}

/// Symmetric standard ease for moving elements between two resting positions.
pub fn ease_standard() -> Easing {
    easing(EASE_STANDARD)
}

/// Linear-ish sweep timing for shimmer gradients.
pub fn ease_shimmer() -> Easing {
    easing(EASE_SHIMMER)
}

fn finish(transition: Transition) -> Transition {
    transition.reduced_motion(ReducedMotion::Finish)
}

/// Fast fade used for hover tints and press feedback.
pub fn transition_fast() -> Transition {
    finish(Transition::new(dur_fast()).easing(ease_out()))
}

/// Micro-popover enter and modal backdrop transition (`160 ms`, `EASE_CRISP`).
pub fn transition_micro() -> Transition {
    finish(Transition::new(dur_micro()).easing(ease_crisp()))
}

/// Asymmetric exit transition for popovers, tooltips, and disclosures (`100 ms`, `EASE_EXIT`).
pub fn transition_exit() -> Transition {
    finish(Transition::new(dur_exit()).easing(ease_exit()))
}

/// Asymmetric non-blocking exit transition for modal dialogs (`140 ms`, `EASE_EXIT`).
pub fn transition_modal_exit() -> Transition {
    finish(Transition::new(dur_modal_exit()).easing(ease_exit()))
}

/// Snapping transition for switches, chips, and tiny reveals.
pub fn transition_snap() -> Transition {
    finish(Transition::new(dur_snap()).easing(ease_snap()))
}

/// Default enter/exit for popovers, tooltips, and row reveals.
pub fn transition_base() -> Transition {
    finish(Transition::new(dur_base()).easing(ease_out()))
}

/// Full sheet and dialog transition.
pub fn transition_sheet() -> Transition {
    finish(Transition::new(dur_sheet()).easing(ease_out()))
}

fn spring_from(spec: SpringSpec) -> Spring {
    let omega0 = (spec.stiffness / spec.mass).sqrt();
    let response = Duration::from_secs_f32(TAU / omega0);
    let damping_ratio = spec.damping / (2.0 * (spec.stiffness * spec.mass).sqrt());
    let base = Spring::new(response);
    base.try_with_damping(damping_ratio).unwrap_or(base)
}

/// Critically damped zero-overshoot spring for bounded tracks (`240 ms`, `0..1` scale).
pub fn spring_indicator() -> Spring {
    spring_from(SPRING_INDICATOR)
}

/// Critically damped indicator spring tuned for pixel-space cursors (`epsilon = 0.25 px`).
pub fn spring_indicator_px() -> Spring {
    spring_from(SPRING_INDICATOR).with_epsilon(0.25)
}

/// Restrained single-pop spring (`220 ms`, `+0.20` bounce) strictly for unbounded glyph scales.
pub fn spring_micro_pop() -> Spring {
    spring_from(SPRING_MICRO_POP)
}

/// Stiff, quick spring for legacy snap surfaces.
pub fn spring_snap() -> Spring {
    spring_from(SPRING_SNAP)
}

/// Softer spring for panel and drawer travel.
pub fn spring_panel() -> Spring {
    spring_from(SPRING_PANEL)
}

/// Sample a spring over `Bounds<Pixels>` by advancing its four pixel channels in lockstep.
///
/// Honors `cx.reduce_motion()` and `policy.with_travel(false)` synchronously with zero pending frames.
pub fn sample_spring_bounds(
    id: impl Into<TransitionId>,
    target: Bounds<Pixels>,
    policy: Spring,
    window: &mut Window,
    cx: &mut App,
) -> Bounds<Pixels> {
    let base_id: ElementId = id.into().into();
    let x = spring((base_id.clone(), "x"), target.origin.x, policy, window, cx);
    let y = spring((base_id.clone(), "y"), target.origin.y, policy, window, cx);
    let width = spring(
        (base_id.clone(), "w"),
        target.size.width,
        policy,
        window,
        cx,
    );
    let height = spring((base_id, "h"), target.size.height, policy, window, cx);
    Bounds::new(point(x, y), size(width, height))
}

/// Interpolate a `0.0`/`1.0` target for a boolean state.
pub fn sample_bool(
    id: impl Into<TransitionId>,
    active: bool,
    policy: Transition,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    transition(id, if active { 1.0 } else { 0.0 }, policy, window, cx)
}

/// Sample a spring travelling toward `target`.
pub fn sample_spring(
    id: impl Into<TransitionId>,
    target: f32,
    policy: Spring,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    spring(id, target, policy, window, cx)
}

/// Sample a presence transition, using `enter` while present and `exit` while leaving.
///
/// Reduced motion settles the sample immediately, even mid-flight.
pub fn sample_presence(
    id: impl Into<TransitionId>,
    present: bool,
    enter: Transition,
    exit: Transition,
    window: &mut Window,
    cx: &mut App,
) -> PresenceSample {
    Presence::new(id, present)
        .transition(if present { enter } else { exit })
        .sample(window, cx)
}

/// A one-shot enter animation using a `rv_core` cubic-bezier spec.
pub fn enter_animation(duration: Duration, spec: BezierSpec) -> Animation {
    match Easing::cubic_bezier(spec.x1, spec.y1, spec.x2, spec.y2) {
        Ok(curve) => Animation::new(duration).with_easing(move |t| curve.sample(t)),
        Err(_) => Animation::new(duration),
    }
}

/// Reveal a hover/focus action set: a `100 ms` dwell then `120 ms` snap in, a `60 ms`
/// fade out, or an instant reveal when `immediate` (keyboard focus, copied state).
pub fn sample_hover_reveal(
    id: impl Into<TransitionId>,
    hovered: bool,
    immediate: bool,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let transition = if immediate {
        Transition::new(Duration::ZERO)
    } else if hovered {
        transition_snap().delay(delay_hover_reveal())
    } else {
        transition_fast().easing(ease_snap())
    };
    sample_bool(id, hovered || immediate, transition, window, cx)
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use gpui_kit::base::PresencePhase;
    use gpui_kit::{AppContext as _, Empty, IntoElement, Render, TestAppContext, px, size};

    use super::*;

    struct ProbeView {
        eval: Box<dyn FnMut(&mut Window, &mut App) -> f32>,
        samples: Rc<RefCell<Vec<f32>>>,
    }

    impl Render for ProbeView {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut gpui_kit::Context<Self>,
        ) -> impl IntoElement {
            let value = (self.eval)(window, cx);
            self.samples.borrow_mut().push(value);
            Empty
        }
    }

    struct Probe {
        window: gpui_kit::WindowHandle<ProbeView>,
        samples: Rc<RefCell<Vec<f32>>>,
    }

    impl Probe {
        fn open(
            cx: &mut TestAppContext,
            eval: impl FnMut(&mut Window, &mut App) -> f32 + 'static,
        ) -> Self {
            let samples = Rc::new(RefCell::new(Vec::new()));
            let window = cx.open_window(size(px(100.), px(100.)), {
                let samples = samples.clone();
                move |_, _| ProbeView {
                    eval: Box::new(eval),
                    samples,
                }
            });
            cx.run_until_parked();
            Self { window, samples }
        }

        fn last(&self) -> f32 {
            *self
                .samples
                .borrow()
                .last()
                .expect("probe sampled at least once")
        }

        fn render(&self, cx: &mut TestAppContext) -> f32 {
            self.window
                .update(cx, |_, window, _| window.refresh())
                .expect("probe window is open");
            cx.run_until_parked();
            self.last()
        }

        fn advance(&self, cx: &mut TestAppContext, millis: u64) -> f32 {
            cx.executor().advance_clock(Duration::from_millis(millis));
            self.render(cx)
        }
    }

    #[gpui_kit::test]
    fn sample_bool_interpolates_and_settles(cx: &mut TestAppContext) {
        let active = Rc::new(Cell::new(false));
        let probe = Probe::open(cx, {
            let active = active.clone();
            move |window, cx| {
                sample_bool(
                    ("probe", "bool"),
                    active.get(),
                    transition_base(),
                    window,
                    cx,
                )
            }
        });
        assert_eq!(probe.last(), 0.0);

        active.set(true);
        assert_eq!(probe.render(cx), 0.0);
        let mid = probe.advance(cx, 100);
        assert!(0.0 < mid && mid < 1.0, "expected interpolation, got {mid}");
        assert_eq!(probe.advance(cx, 100), 1.0);
    }

    #[gpui_kit::test]
    fn sample_bool_honors_reduce_motion(cx: &mut TestAppContext) {
        let active = Rc::new(Cell::new(false));
        let probe = Probe::open(cx, {
            let active = active.clone();
            move |window, cx| {
                sample_bool(
                    ("probe", "bool"),
                    active.get(),
                    transition_base(),
                    window,
                    cx,
                )
            }
        });
        probe.render(cx);

        cx.update(|cx| cx.set_reduce_motion(true));
        active.set(true);
        assert_eq!(probe.render(cx), 1.0);
    }

    #[gpui_kit::test]
    fn sample_spring_approaches_its_target(cx: &mut TestAppContext) {
        let target = Rc::new(Cell::new(0.0));
        let probe = Probe::open(cx, {
            let target = target.clone();
            move |window, cx| {
                sample_spring(
                    ("probe", "spring"),
                    target.get(),
                    spring_panel(),
                    window,
                    cx,
                )
            }
        });
        assert_eq!(probe.last(), 0.0);

        target.set(1.0);
        probe.render(cx);
        let early = probe.advance(cx, 50);
        let late = probe.advance(cx, 50);
        assert!(
            0.0 < early && early < late && late < 1.0,
            "expected a monotonic approach, got {early} then {late}"
        );
        assert_eq!(probe.advance(cx, 2_000), 1.0);
    }

    struct PresenceProbeView {
        eval: Box<dyn FnMut(&mut Window, &mut App) -> PresenceSample>,
        samples: Rc<RefCell<Vec<PresenceSample>>>,
    }

    impl Render for PresenceProbeView {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut gpui_kit::Context<Self>,
        ) -> impl IntoElement {
            let sample = (self.eval)(window, cx);
            self.samples.borrow_mut().push(sample);
            Empty
        }
    }

    struct PresenceProbe {
        window: gpui_kit::WindowHandle<PresenceProbeView>,
        samples: Rc<RefCell<Vec<PresenceSample>>>,
    }

    impl PresenceProbe {
        fn open(
            cx: &mut TestAppContext,
            eval: impl FnMut(&mut Window, &mut App) -> PresenceSample + 'static,
        ) -> Self {
            let samples = Rc::new(RefCell::new(Vec::new()));
            let window = cx.open_window(size(px(100.), px(100.)), {
                let samples = samples.clone();
                move |_, _| PresenceProbeView {
                    eval: Box::new(eval),
                    samples,
                }
            });
            cx.run_until_parked();
            Self { window, samples }
        }

        fn last(&self) -> PresenceSample {
            *self
                .samples
                .borrow()
                .last()
                .expect("presence probe sampled at least once")
        }

        fn render(&self, cx: &mut TestAppContext) -> PresenceSample {
            self.window
                .update(cx, |_, window, _| window.refresh())
                .expect("presence probe window is open");
            cx.run_until_parked();
            self.last()
        }

        fn advance(&self, cx: &mut TestAppContext, millis: u64) -> PresenceSample {
            cx.executor().advance_clock(Duration::from_millis(millis));
            self.render(cx)
        }
    }

    fn presence_probe(cx: &mut TestAppContext, present: Rc<Cell<bool>>) -> PresenceProbe {
        PresenceProbe::open(cx, move |window, cx| {
            sample_presence(
                ("probe", "presence"),
                present.get(),
                transition_base(),
                transition_snap(),
                window,
                cx,
            )
        })
    }

    #[gpui_kit::test]
    fn sample_presence_uses_the_enter_then_exit_transitions(cx: &mut TestAppContext) {
        let present = Rc::new(Cell::new(true));
        let probe = presence_probe(cx, present.clone());

        let entering = probe.last();
        assert_eq!(entering.phase, PresencePhase::Entering);
        assert_eq!(entering.progress, 0.0);

        // Enter is 200 ms; after 120 ms it is still animating in.
        let mid = probe.advance(cx, 120);
        assert_eq!(mid.phase, PresencePhase::Entering);
        assert!(0.0 < mid.progress && mid.progress < 1.0);

        assert_eq!(probe.advance(cx, 80).phase, PresencePhase::Present);

        present.set(false);
        let exiting = probe.render(cx);
        assert_eq!(exiting.phase, PresencePhase::Exiting);
        assert_eq!(exiting.progress, 1.0);

        // Exit uses the 120 ms snap transition.
        let absent = probe.advance(cx, 120);
        assert_eq!(absent.phase, PresencePhase::Absent);
        assert!(!absent.should_render());
    }

    #[gpui_kit::test]
    fn sample_presence_settles_when_reduce_motion_toggles_mid_flight(cx: &mut TestAppContext) {
        let present = Rc::new(Cell::new(true));
        let probe = presence_probe(cx, present.clone());
        probe.advance(cx, 40);

        cx.update(|cx| cx.set_reduce_motion(true));
        let settled = probe.render(cx);
        assert_eq!(settled.phase, PresencePhase::Present);
        assert_eq!(settled.progress, 1.0);

        present.set(false);
        let absent = probe.render(cx);
        assert_eq!(absent.phase, PresencePhase::Absent);
        assert!(!absent.should_render());
    }

    fn hover_probe(
        cx: &mut TestAppContext,
        hovered: Rc<Cell<bool>>,
        immediate: Rc<Cell<bool>>,
    ) -> Probe {
        Probe::open(cx, move |window, cx| {
            sample_hover_reveal(
                ("probe", "hover"),
                hovered.get(),
                immediate.get(),
                window,
                cx,
            )
        })
    }

    #[gpui_kit::test]
    fn sample_hover_reveal_delays_then_reveals_and_fades_out(cx: &mut TestAppContext) {
        let hovered = Rc::new(Cell::new(false));
        let immediate = Rc::new(Cell::new(false));
        let probe = hover_probe(cx, hovered.clone(), immediate.clone());
        assert_eq!(probe.last(), 0.0);

        hovered.set(true);
        assert_eq!(probe.render(cx), 0.0);
        // Still inside the 100 ms dwell.
        assert_eq!(probe.advance(cx, 50), 0.0);
        // Past the dwell it starts rising.
        let rising = probe.advance(cx, 100);
        assert!(rising > 0.0, "expected the reveal to start, got {rising}");
        assert_eq!(probe.advance(cx, 200), 1.0);

        // Unhover fades out within the 60 ms fast transition.
        hovered.set(false);
        probe.render(cx);
        let fading = probe.advance(cx, 30);
        assert!(
            0.0 < fading && fading < 1.0,
            "expected a fade, got {fading}"
        );
        assert_eq!(probe.advance(cx, 30), 0.0);
    }

    #[gpui_kit::test]
    fn sample_hover_reveal_is_instant_when_immediate(cx: &mut TestAppContext) {
        let hovered = Rc::new(Cell::new(false));
        let immediate = Rc::new(Cell::new(false));
        let probe = hover_probe(cx, hovered, immediate.clone());
        probe.render(cx);

        immediate.set(true);
        assert_eq!(probe.render(cx), 1.0);

        // Leaving `immediate` fades instead of snapping.
        immediate.set(false);
        assert_eq!(probe.render(cx), 1.0);
        assert_eq!(probe.advance(cx, 60), 0.0);
    }

    #[gpui_kit::test]
    fn sample_hover_reveal_is_instant_under_reduce_motion(cx: &mut TestAppContext) {
        let hovered = Rc::new(Cell::new(false));
        let immediate = Rc::new(Cell::new(false));
        let probe = hover_probe(cx, hovered.clone(), immediate);
        probe.render(cx);

        cx.update(|cx| cx.set_reduce_motion(true));
        hovered.set(true);
        assert_eq!(probe.render(cx), 1.0);
        hovered.set(false);
        assert_eq!(probe.render(cx), 0.0);
    }

    #[gpui_kit::test]
    fn spring_indicator_px_settles_quickly_without_overshoot_and_honors_reduce_motion(
        cx: &mut TestAppContext,
    ) {
        let target = Rc::new(Cell::new(0.0_f32));
        let probe = Probe::open(cx, {
            let target = Rc::clone(&target);
            move |window, cx| {
                sample_spring(
                    ("probe", "indicator-px"),
                    target.get(),
                    spring_indicator_px(),
                    window,
                    cx,
                )
            }
        });
        assert_eq!(probe.last(), 0.0);

        // Jump 120 px (typical tab cursor width/offset travel).
        target.set(120.0);
        probe.render(cx);
        let at_80 = probe.advance(cx, 80);
        assert!(
            0.0 < at_80 && at_80 < 120.0,
            "expected forward travel at 80 ms, got {at_80}"
        );
        let at_160 = probe.advance(cx, 80);
        assert!(
            at_80 < at_160 && at_160 <= 120.0,
            "critically damped indicator must never overshoot 120.0, got {at_160}"
        );
        let settled = probe.advance(cx, 260);
        assert_eq!(settled, 120.0, "expected 0.25px spring to settle by 420ms");
        let any_window: gpui_kit::AnyWindowHandle = probe.window.into();
        cx.update_window(any_window, |_, window, cx| {
            let _ = window.simulate_next_frame(cx);
            window.refresh();
            window.draw(cx).clear(cx);
            assert_eq!(
                window.simulate_next_frame(cx),
                0,
                "settled spring_indicator_px must request zero pending frames"
            );
        })
        .unwrap();

        // Reduced motion snaps synchronously with zero pending frames.
        cx.update(|cx| cx.set_reduce_motion(true));
        target.set(24.0);
        assert_eq!(probe.render(cx), 24.0);
        assert_eq!(
            cx.update_window(any_window, |_, window, cx| window.simulate_next_frame(cx))
                .unwrap(),
            0
        );
    }

    #[gpui_kit::test]
    fn sample_spring_bounds_interpolates_snaps_on_no_travel_and_honors_reduce_motion(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::px;

        struct BoundsView {
            target: Rc<Cell<Bounds<Pixels>>>,
            travel: Rc<Cell<bool>>,
            sampled: Rc<Cell<Option<Bounds<Pixels>>>>,
        }

        impl Render for BoundsView {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui_kit::Context<Self>,
            ) -> impl IntoElement {
                let b = sample_spring_bounds(
                    ("probe", "bounds"),
                    self.target.get(),
                    spring_indicator_px().with_travel(self.travel.get()),
                    window,
                    cx,
                );
                self.sampled.set(Some(b));
                Empty
            }
        }

        let target = Rc::new(Cell::new(Bounds::new(
            point(px(10.), px(4.)),
            size(px(60.), px(28.)),
        )));
        let travel = Rc::new(Cell::new(true));
        let sampled = Rc::new(Cell::new(None));
        let window = cx.open_window(size(px(300.), px(100.)), {
            let target = Rc::clone(&target);
            let travel = Rc::clone(&travel);
            let sampled = Rc::clone(&sampled);
            move |_, _| BoundsView {
                target,
                travel,
                sampled,
            }
        });
        let any_window: gpui_kit::AnyWindowHandle = window.into();
        cx.run_until_parked();
        assert_eq!(sampled.get(), Some(target.get()));

        // Move horizontally and resize width smoothly.
        let next_rect = Bounds::new(point(px(80.), px(4.)), size(px(90.), px(28.)));
        target.set(next_rect);
        cx.update_window(any_window, |_, w, _| w.refresh()).unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(80));
        cx.update_window(any_window, |_, w, _| w.refresh()).unwrap();
        cx.run_until_parked();
        let mid = sampled.get().unwrap();
        assert!(mid.origin.x > px(10.) && mid.origin.x < px(80.), "{mid:?}");
        assert!(
            mid.size.width > px(60.) && mid.size.width < px(90.),
            "{mid:?}"
        );
        assert_eq!(mid.origin.y, px(4.));
        assert_eq!(mid.size.height, px(28.));

        // Snapping via `with_travel(false)` adopts target immediately with 0 pending frames.
        let snapped_rect = Bounds::new(point(px(160.), px(4.)), size(px(48.), px(28.)));
        target.set(snapped_rect);
        travel.set(false);
        cx.update_window(any_window, |_, w, cx| {
            let _ = w.simulate_next_frame(cx);
            w.refresh();
            w.draw(cx).clear(cx);
            assert_eq!(sampled.get(), Some(snapped_rect));
            assert_eq!(w.simulate_next_frame(cx), 0);
        })
        .unwrap();

        // Reduced motion also settles synchronously.
        travel.set(true);
        cx.update(|cx| cx.set_reduce_motion(true));
        let rm_rect = Bounds::new(point(px(20.), px(4.)), size(px(72.), px(28.)));
        target.set(rm_rect);
        cx.update_window(any_window, |_, w, cx| {
            let _ = w.simulate_next_frame(cx);
            w.refresh();
            w.draw(cx).clear(cx);
            assert_eq!(sampled.get(), Some(rm_rect));
            assert_eq!(w.simulate_next_frame(cx), 0);
        })
        .unwrap();
    }
}
