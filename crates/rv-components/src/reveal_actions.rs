//! [`RevealActions`]: a hover/focus action bar with the Claude-style reveal cadence.
//!
//! The bar stays hidden until a `100 ms` hover dwell, appears instantly for keyboard focus or
//! an active copied state, and fades out over `60 ms`. Reduced motion reveals it instantly.

use gpui_kit::base::{LogicalStyledExt as _, StyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, FocusHandle, IntoElement, ParentElement, RenderOnce,
    StyleRefinement, Styled, Window, div,
};
use rv_ui_kit::motion;

/// Sample the reveal opacity shared by render and the motion test.
fn reveal_alpha(
    id: &ElementId,
    hovered: bool,
    immediate: bool,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    motion::sample_hover_reveal(id.clone(), hovered, immediate, window, cx)
}

/// A row of actions that reveals on hover after a dwell and hides again on leave.
#[derive(IntoElement)]
pub struct RevealActions {
    id: ElementId,
    hovered: bool,
    immediate: bool,
    focus: Option<FocusHandle>,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl_debug_non_exhaustive!(RevealActions, id, hovered, immediate);

impl RevealActions {
    /// `hovered` tracks the pointer over the owning row or message.
    pub fn new(id: impl Into<ElementId>, hovered: bool) -> Self {
        Self {
            id: id.into(),
            hovered,
            immediate: false,
            focus: None,
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }

    builder_setters! {
        /// Overrides the pointer-hover state after construction.
        hovered: bool;
        /// Reveals instantly for keyboard focus or an active copied state.
        immediate: bool;
        /// Tracks a focus handle so keyboard focus reveals the bar without the hover dwell.
        opt_ref_clone track_focus -> focus: FocusHandle;
    }
}

impl_styled!(RevealActions);
impl_parent_element!(RevealActions);

impl RenderOnce for RevealActions {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            hovered,
            immediate,
            focus,
            style,
            children,
        } = self;
        let alpha = reveal_alpha(&id, hovered, immediate, window, cx);
        div()
            .id(id)
            .test_support()
            .when_some(focus, |element, handle| element.track_focus(&handle))
            .flex_row_dir(cx)
            .opacity(alpha)
            .refine_style(&style)
            .children(children)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, div, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::Duration;

    struct RevealProbe {
        hovered: Rc<Cell<bool>>,
        immediate: Rc<Cell<bool>>,
        samples: Rc<RefCell<Vec<f32>>>,
    }

    impl Render for RevealProbe {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let id: ElementId = "probe-reveal".into();
            let alpha = reveal_alpha(&id, self.hovered.get(), self.immediate.get(), window, cx);
            self.samples.borrow_mut().push(alpha);
            div().size_full()
        }
    }

    struct Probe {
        window: gpui_kit::WindowHandle<RevealProbe>,
        samples: Rc<RefCell<Vec<f32>>>,
    }

    impl Probe {
        fn open(cx: &mut TestAppContext) -> Self {
            cx.update(|cx| {
                rv_ui_kit::theme::init(cx);
                apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
                    ThemePreference::Dark,
                    Locale::EnUs,
                    true,
                    UiFontSize::Default,
                    cx,
                );
            });
            let samples = Rc::new(RefCell::new(Vec::new()));
            let window = cx.open_window(size(px(320.), px(160.)), {
                let samples = samples.clone();
                move |_, _| RevealProbe {
                    hovered: Rc::new(Cell::new(false)),
                    immediate: Rc::new(Cell::new(false)),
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
                .expect("reveal probe sampled at least once")
        }

        fn render(&self, cx: &mut TestAppContext) -> f32 {
            self.window
                .update(cx, |_, window, _| window.refresh())
                .expect("reveal probe window is open");
            cx.run_until_parked();
            self.last()
        }

        fn advance(&self, cx: &mut TestAppContext, millis: u64) -> f32 {
            cx.executor().advance_clock(Duration::from_millis(millis));
            self.render(cx)
        }
    }

    #[gpui_kit::test]
    fn reveal_delays_then_shows_and_fades_out(cx: &mut TestAppContext) {
        let probe = Probe::open(cx);
        assert_eq!(probe.last(), 0.0);

        probe
            .window
            .update(cx, |probe, _, _| probe.hovered.set(true))
            .expect("set hovered");
        assert_eq!(probe.render(cx), 0.0);
        assert_eq!(probe.advance(cx, 50), 0.0, "still inside the 100 ms dwell");
        let rising = probe.advance(cx, 100);
        assert!(rising > 0.0, "expected the reveal to start, got {rising}");
        assert_eq!(probe.advance(cx, 200), 1.0);

        probe
            .window
            .update(cx, |probe, _, _| probe.hovered.set(false))
            .expect("clear hovered");
        probe.render(cx);
        let fading = probe.advance(cx, 30);
        assert!(
            0.0 < fading && fading < 1.0,
            "expected a 60 ms fade, got {fading}"
        );
        assert_eq!(probe.advance(cx, 30), 0.0);
    }

    #[gpui_kit::test]
    fn immediate_reveals_without_the_dwell(cx: &mut TestAppContext) {
        let probe = Probe::open(cx);
        probe.render(cx);
        probe
            .window
            .update(cx, |probe, _, _| probe.immediate.set(true))
            .expect("set immediate");
        assert_eq!(probe.render(cx), 1.0);
    }

    #[gpui_kit::test]
    fn reduce_motion_settles_instantly(cx: &mut TestAppContext) {
        let probe = Probe::open(cx);
        probe.render(cx);
        cx.update(|cx| cx.set_reduce_motion(true));
        probe
            .window
            .update(cx, |probe, _, _| probe.hovered.set(true))
            .expect("set hovered");
        assert_eq!(probe.render(cx), 1.0);
        probe
            .window
            .update(cx, |probe, _, _| probe.hovered.set(false))
            .expect("clear hovered");
        assert_eq!(probe.render(cx), 0.0);
    }

    struct Actions;

    impl Render for Actions {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let focus = window
                .use_keyed_state("reveal-focus", cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone();
            div().size_full().child(
                RevealActions::new("actions", true)
                    .immediate(true)
                    .track_focus(&focus)
                    .child(div().id("action-child").test_support().child("copy")),
            )
        }
    }

    #[gpui_kit::test]
    fn renders_children_and_tracks_focus(cx: &mut TestAppContext) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
            cx.set_reduce_motion(true);
        });
        let window = cx.open_window(size(px(320.), px(160.)), |_, _| Actions);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("actions").visible());
            assert!(window.find("action-child").visible());
        })
        .unwrap();
    }
}
