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
use gpui_kit::{Animation, App, Window};
use rv_core::{
    BezierSpec, DELAY_HOVER_REVEAL_MS, DELAY_SPRINGBOARD_MERGE_DWELL_MS,
    DELAY_SPRINGBOARD_REFLOW_MS, DURATION_BASE_MS, DURATION_FAST_MS, DURATION_INDETERMINATE_MS,
    DURATION_PULSE_MS, DURATION_REEL_SPIN_MS, DURATION_SHEET_MS, DURATION_SHIMMER_MS,
    DURATION_SNAP_MS, EASE_OUT, EASE_OVERSHOOT, EASE_SHIMMER, EASE_SNAP, EASE_STANDARD,
    INTERVAL_SPRINGBOARD_TICK_MS, SPRING_PANEL, SPRING_SNAP, SpringSpec,
};

/// Whether motion should animate at all for the current application preference.
pub fn should_animate(cx: &App) -> bool {
    !cx.reduce_motion()
}

/// Press feedback and hover tint changes.
pub const fn dur_fast() -> Duration {
    Duration::from_millis(DURATION_FAST_MS)
}

/// Snapping affordances: switches, chips, tiny reveals.
pub const fn dur_snap() -> Duration {
    Duration::from_millis(DURATION_SNAP_MS)
}

/// Default enter/exit for popovers, tooltips, and row reveals.
pub const fn dur_base() -> Duration {
    Duration::from_millis(DURATION_BASE_MS)
}

/// Full sheets, dialogs, and disclosure expansion.
pub const fn dur_sheet() -> Duration {
    Duration::from_millis(DURATION_SHEET_MS)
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

fn easing(spec: BezierSpec) -> Easing {
    Easing::CubicBezier {
        x1: spec.x1,
        y1: spec.y1,
        x2: spec.x2,
        y2: spec.y2,
    }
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
    Spring::new(response)
        .try_with_damping(damping_ratio)
        .expect("rv_core spring constants have finite positive parameters")
}

/// Stiff, quick spring for switches and toggles.
pub fn spring_snap() -> Spring {
    spring_from(SPRING_SNAP)
}

/// Softer spring for panel and drawer travel.
pub fn spring_panel() -> Spring {
    spring_from(SPRING_PANEL)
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
    let curve = Easing::cubic_bezier(spec.x1, spec.y1, spec.x2, spec.y2)
        .expect("rv_core easing control points lie inside the valid range");
    Animation::new(duration).with_easing(move |t| curve.sample(t))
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
    use gpui_kit::{Empty, IntoElement, Render, TestAppContext, px, size};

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
}
