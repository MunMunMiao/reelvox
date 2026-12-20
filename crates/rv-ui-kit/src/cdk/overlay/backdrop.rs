//! Full-viewport pointer/hover/scroll shield for modal dialogs and popup/menu overlays.
//!
//! [`OverlayBackdrop`] replaces ad-hoc `deferred` dismiss scrims with one shared primitive that
//! mounts `.occlude()` (`HitboxBehavior::BlockMouse`), swallows Left/Right/Middle mouse press and
//! release events, respects `top_inset` and `dismiss_below_y`, and delegates scroll events to
//! [`ScrollStrategy`].

use std::rc::Rc;

use gpui_kit::base::GlobalState;
use gpui_kit::{
    App, ElementId, Empty, Hsla, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    Pixels, Refineable as _, RenderOnce, StyleRefinement, Styled, TestSupportExt, Window, div, px,
    transparent_black,
};

use super::scroll::{ScrollRepositionHandler, ScrollStrategy, ScrollWheelInterceptor};
use super::stack::DismissHandler;

/// Optional predicate checked before invoking the backdrop's dismiss callback.
pub type BackdropDismissPredicate = Rc<dyn Fn(&Window, &App) -> bool>;

/// Visual and hit-blocking mode for [`OverlayBackdrop`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum OverlayBackdropMode {
    /// Renders a translucent scrim color (`Hsla`) and blocks all pointer/hover/scroll behind it.
    DarkScrim(Hsla),
    /// Renders no visible tint (`transparent_black()`) while still mounting a full `.occlude()` shield.
    #[default]
    Transparent,
    /// Renders no backdrop element (callers pair with `OverlayOutsideClickDispatcher` instead).
    None,
}

impl OverlayBackdropMode {
    /// Returns `true` when this mode mounts an active `.occlude()` hit shield.
    pub const fn is_active(self) -> bool {
        !matches!(self, Self::None)
    }

    /// Returns the background fill color for active modes, or `None` for [`OverlayBackdropMode::None`].
    pub fn fill_color(self) -> Option<Hsla> {
        match self {
            Self::DarkScrim(color) => Some(color),
            Self::Transparent => Some(transparent_black()),
            Self::None => None,
        }
    }
}

/// Full-viewport GPUI hit shield mounted beneath modal or popup overlay content.
#[derive(IntoElement)]
pub struct OverlayBackdrop {
    id: ElementId,
    mode: OverlayBackdropMode,
    top_inset: Pixels,
    dismiss_below_y: Pixels,
    scroll_strategy: ScrollStrategy,
    dismiss_on_press: bool,
    dismiss_on_any_button: bool,
    suppress_text_selection: bool,
    can_dismiss: Option<BackdropDismissPredicate>,
    on_dismiss: Option<DismissHandler>,
    on_reposition: Option<ScrollRepositionHandler>,
    style: StyleRefinement,
}

impl std::fmt::Debug for OverlayBackdrop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OverlayBackdrop")
            .field("id", &self.id)
            .field("mode", &self.mode)
            .field("top_inset", &self.top_inset)
            .field("dismiss_below_y", &self.dismiss_below_y)
            .field("scroll_strategy", &self.scroll_strategy)
            .field("dismiss_on_press", &self.dismiss_on_press)
            .field("dismiss_on_any_button", &self.dismiss_on_any_button)
            .finish()
    }
}

impl Default for OverlayBackdrop {
    fn default() -> Self {
        Self::new()
    }
}

impl Styled for OverlayBackdrop {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl OverlayBackdrop {
    /// Creates an active [`OverlayBackdropMode::Transparent`] shield with [`ScrollStrategy::Block`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            id: ElementId::from("cdk-overlay-backdrop"),
            mode: OverlayBackdropMode::Transparent,
            top_inset: px(0.),
            dismiss_below_y: px(0.),
            scroll_strategy: ScrollStrategy::Block,
            dismiss_on_press: true,
            dismiss_on_any_button: true,
            suppress_text_selection: true,
            can_dismiss: None,
            on_dismiss: None,
            on_reposition: None,
            style: StyleRefinement::default(),
        }
    }

    /// Sets the element id used by GPUI test support and hit-testing.
    #[must_use]
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    /// Sets whether this backdrop mounts a dark scrim, transparent shield, or nothing.
    #[must_use]
    pub fn mode(mut self, mode: OverlayBackdropMode) -> Self {
        self.mode = mode;
        self
    }

    /// Starts the hit shield `top_inset` logical pixels below the top of the viewport.
    ///
    /// Regions above `top_inset` (such as a `CdkMenuBar` or custom CSD titlebar) stay unoccluded
    /// so sibling menu triggers or window chrome remain interactive while the workspace below is
    /// shielded.
    #[must_use]
    pub fn top_inset(mut self, top_inset: Pixels) -> Self {
        self.top_inset = top_inset;
        self
    }

    /// Ignores backdrop dismissal clicks whose `position.y < y` (for example window titlebar drags).
    #[must_use]
    pub fn dismiss_below_y(mut self, y: Pixels) -> Self {
        self.dismiss_below_y = y;
        self
    }

    /// Sets the [`ScrollStrategy`] applied when scroll events land on the shield.
    #[must_use]
    pub fn scroll_strategy(mut self, strategy: ScrollStrategy) -> Self {
        self.scroll_strategy = strategy;
        self
    }

    /// Controls whether pointer presses on the shield fire `on_dismiss`.
    ///
    /// Even when `false` (for example `AlertDialog`), active modes still mount `.occlude()` and
    /// swallow pointer/scroll events so nothing behind the overlay can fire or hover.
    #[must_use]
    pub fn dismiss_on_press(mut self, dismiss: bool) -> Self {
        self.dismiss_on_press = dismiss;
        self
    }

    /// Controls whether Right/Middle clicks also trigger `on_dismiss` (`true` for menus, `false`
    /// for Left-only dialogs). All mouse buttons are always swallowed while active.
    #[must_use]
    pub fn dismiss_on_any_button(mut self, any_button: bool) -> Self {
        self.dismiss_on_any_button = any_button;
        self
    }

    /// Controls whether pressing the backdrop clears/suppresses global text selection.
    #[must_use]
    pub fn suppress_text_selection(mut self, suppress: bool) -> Self {
        self.suppress_text_selection = suppress;
        self
    }

    /// Sets a dynamic predicate checked before calling `on_dismiss`.
    #[must_use]
    pub fn can_dismiss(mut self, predicate: impl Fn(&Window, &App) -> bool + 'static) -> Self {
        self.can_dismiss = Some(Rc::new(predicate));
        self
    }

    /// Sets a pre-built predicate checked before calling `on_dismiss`.
    #[must_use]
    pub fn can_dismiss_predicate(mut self, predicate: Option<BackdropDismissPredicate>) -> Self {
        self.can_dismiss = predicate;
        self
    }

    /// Registers the callback invoked when an eligible pointer press or `ScrollStrategy::Close`
    /// dismisses the overlay.
    #[must_use]
    pub fn on_dismiss(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(handler));
        self
    }

    /// Registers an optional pre-built [`DismissHandler`].
    #[must_use]
    pub fn on_dismiss_handler(mut self, handler: Option<DismissHandler>) -> Self {
        self.on_dismiss = handler;
        self
    }

    /// Sets the reposition hook used when `scroll_strategy` is [`ScrollStrategy::Reposition`].
    #[must_use]
    pub fn on_reposition_handler(mut self, handler: Option<ScrollRepositionHandler>) -> Self {
        self.on_reposition = handler;
        self
    }

    fn button_triggers_dismiss(button: MouseButton, any_button: bool) -> bool {
        if any_button {
            matches!(
                button,
                MouseButton::Left | MouseButton::Right | MouseButton::Middle
            )
        } else {
            button == MouseButton::Left
        }
    }
}

struct BackdropPressPolicy {
    dismiss_below_y: Pixels,
    dismiss_on_press: bool,
    dismiss_on_any_button: bool,
    suppress_text_selection: bool,
    can_dismiss: Option<BackdropDismissPredicate>,
    on_dismiss: Option<DismissHandler>,
}

impl BackdropPressPolicy {
    fn handle_mouse_down(&self, event: &MouseDownEvent, window: &mut Window, cx: &mut App) {
        if self.suppress_text_selection {
            GlobalState::suppress_text_selection(cx);
        }
        cx.stop_propagation();

        if !self.dismiss_on_press
            || event.position.y < self.dismiss_below_y
            || !OverlayBackdrop::button_triggers_dismiss(event.button, self.dismiss_on_any_button)
        {
            return;
        }

        let allowed = self
            .can_dismiss
            .as_ref()
            .is_none_or(|pred| pred(window, cx));
        if allowed && let Some(ref handler) = self.on_dismiss {
            handler(window, cx);
        }
    }
}

impl RenderOnce for OverlayBackdrop {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let Some(fill) = self.mode.fill_color() else {
            return Empty.into_any_element();
        };

        let viewport = window.viewport_size();
        let top_inset = self.top_inset.max(px(0.));
        let shield_height = (viewport.height - top_inset).max(px(0.));
        let can_dismiss = self.can_dismiss;
        let on_dismiss = self.on_dismiss;

        let scroll_close_handler: Option<DismissHandler> = match (&on_dismiss, &can_dismiss) {
            (Some(handler), Some(pred)) => {
                let handler = Rc::clone(handler);
                let pred = Rc::clone(pred);
                Some(Rc::new(move |window: &mut Window, cx: &mut App| {
                    if pred(window, cx) {
                        handler(window, cx);
                    }
                }))
            }
            (Some(handler), None) => Some(Rc::clone(handler)),
            (None, _) => None,
        };

        let press_policy = BackdropPressPolicy {
            dismiss_below_y: self.dismiss_below_y,
            dismiss_on_press: self.dismiss_on_press,
            dismiss_on_any_button: self.dismiss_on_any_button,
            suppress_text_selection: self.suppress_text_selection,
            can_dismiss,
            on_dismiss,
        };

        let mut shield = div()
            .id(self.id)
            .occlude()
            .absolute()
            .top(top_inset)
            .left_0()
            .w(viewport.width)
            .h(shield_height)
            .bg(fill)
            // Use a single bubble-phase catch-all handler so `stop_propagation()` never runs
            // ahead of a button-specific listener under reverse-order bubble dispatch.
            .on_any_mouse_down(move |event, window, cx| {
                press_policy.handle_mouse_down(event, window, cx);
            });
        shield.interactivity().on_any_mouse_up(|_, _, cx| {
            cx.stop_propagation();
        });

        shield = ScrollWheelInterceptor::new(self.scroll_strategy)
            .on_close_handler(scroll_close_handler)
            .on_reposition_handler(self.on_reposition)
            .attach(shield);

        shield.style().refine(&self.style);
        shield.test_support().into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext as _, Context, CursorStyle, IntoElement, ParentElement, Render, ScrollDelta,
        StatefulInteractiveElement as _, Styled, TestSupportExt, Window, deferred, div, hsla,
        point, px, size,
    };

    use super::*;
    use crate::test_support::open_test_window;

    struct BackdropHarness {
        mode: OverlayBackdropMode,
        top_inset: Pixels,
        dismiss_below_y: Pixels,
        scroll_strategy: ScrollStrategy,
        dismiss_on_press: bool,
        dismiss_on_any_button: bool,
        can_dismiss: bool,
        bg_clicks: Rc<Cell<usize>>,
        bg_hovers: Rc<Cell<usize>>,
        bg_scrolls: Rc<Cell<usize>>,
        top_bar_clicks: Rc<Cell<usize>>,
        dismiss_calls: Rc<Cell<usize>>,
    }

    impl Render for BackdropHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let bg_clicks = Rc::clone(&self.bg_clicks);
            let bg_hovers = Rc::clone(&self.bg_hovers);
            let bg_scrolls = Rc::clone(&self.bg_scrolls);
            let top_bar_clicks = Rc::clone(&self.top_bar_clicks);
            let dismiss_calls = Rc::clone(&self.dismiss_calls);
            let can_dismiss = self.can_dismiss;

            let bg_button = div()
                .id("bg-button")
                .w(px(200.))
                .h(px(60.))
                .cursor(CursorStyle::PointingHand)
                .on_hover(move |hovered, _, _| {
                    if *hovered {
                        bg_hovers.set(bg_hovers.get() + 1);
                    }
                })
                .on_click(move |_, _, _| {
                    bg_clicks.set(bg_clicks.get() + 1);
                })
                .test_support();

            let bg_scroll = div()
                .id("bg-scroll")
                .w_full()
                .flex_1()
                .on_scroll(move |_, _, _| {
                    bg_scrolls.set(bg_scrolls.get() + 1);
                })
                .child(bg_button)
                .test_support();

            let top_bar = div()
                .id("top-bar-trigger")
                .w_full()
                .h(px(30.))
                .on_click(move |_, _, _| {
                    top_bar_clicks.set(top_bar_clicks.get() + 1);
                })
                .test_support();

            let view = cx.entity();
            let backdrop = OverlayBackdrop::new()
                .id("test-backdrop")
                .mode(self.mode)
                .top_inset(self.top_inset)
                .dismiss_below_y(self.dismiss_below_y)
                .scroll_strategy(self.scroll_strategy)
                .dismiss_on_press(self.dismiss_on_press)
                .dismiss_on_any_button(self.dismiss_on_any_button)
                .can_dismiss(move |_, _| can_dismiss)
                .on_dismiss(move |_, cx| {
                    dismiss_calls.set(dismiss_calls.get() + 1);
                    view.update(cx, |this, cx| {
                        this.mode = OverlayBackdropMode::None;
                        cx.notify();
                    });
                });

            div()
                .id("backdrop-root")
                .size_full()
                .flex()
                .flex_col()
                .child(top_bar)
                .child(bg_scroll)
                .child(deferred(backdrop).with_priority(10))
        }
    }

    #[gpui_kit::test]
    async fn active_backdrop_occludes_background_clicks_hover_and_scroll(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let bg_clicks = Rc::new(Cell::new(0));
        let bg_hovers = Rc::new(Cell::new(0));
        let bg_scrolls = Rc::new(Cell::new(0));
        let top_bar_clicks = Rc::new(Cell::new(0));
        let dismiss_calls = Rc::new(Cell::new(0));

        let (handle, view) = open_test_window(cx, Some(size(px(400.), px(300.))), {
            let bg_clicks = Rc::clone(&bg_clicks);
            let bg_hovers = Rc::clone(&bg_hovers);
            let bg_scrolls = Rc::clone(&bg_scrolls);
            let top_bar_clicks = Rc::clone(&top_bar_clicks);
            let dismiss_calls = Rc::clone(&dismiss_calls);
            move |_, cx| {
                cx.new(|_| BackdropHarness {
                    mode: OverlayBackdropMode::DarkScrim(hsla(0., 0., 0., 0.32)),
                    top_inset: px(0.),
                    dismiss_below_y: px(0.),
                    scroll_strategy: ScrollStrategy::Block,
                    dismiss_on_press: false,
                    dismiss_on_any_button: true,
                    can_dismiss: true,
                    bg_clicks,
                    bg_hovers,
                    bg_scrolls,
                    top_bar_clicks,
                    dismiss_calls,
                })
            }
        });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            // Even with dismiss_on_press = false (AlertDialog behavior), hover/click/scroll behind shield are blocked.
            window.hover("bg-button", cx);
            window.click("bg-button", cx);
            window.right_click("bg-button", cx);
            window.scroll("bg-scroll", ScrollDelta::Lines(point(0.0, -3.0)), cx);
            window.render_frame(cx);
        })
        .unwrap();

        assert_eq!(bg_hovers.get(), 0);
        assert_eq!(bg_clicks.get(), 0);
        assert_eq!(bg_scrolls.get(), 0);
        assert_eq!(dismiss_calls.get(), 0);

        // Enable dismiss_on_press with Transparent mode + top_inset: region above top_inset stays clickable!
        view.update(cx, |this, cx| {
            this.mode = OverlayBackdropMode::Transparent;
            this.top_inset = px(30.);
            this.dismiss_on_press = true;
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("top-bar-trigger", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(top_bar_clicks.get(), 1);
        assert_eq!(dismiss_calls.get(), 0);

        // Clicking below top_inset hits the Transparent shield, fires dismiss, AND swallows the click!
        cx.update_window(handle, |_, window, cx| {
            window.click("bg-button", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(dismiss_calls.get(), 1);
        assert_eq!(bg_clicks.get(), 0);

        // Once dismissed (mode == None), the background button is clickable again.
        cx.update_window(handle, |_, window, cx| {
            window.click("bg-button", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(bg_clicks.get(), 1);
    }

    #[gpui_kit::test]
    async fn scroll_strategy_close_and_dismiss_below_y_and_button_filtering_work(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let bg_clicks = Rc::new(Cell::new(0));
        let bg_hovers = Rc::new(Cell::new(0));
        let bg_scrolls = Rc::new(Cell::new(0));
        let top_bar_clicks = Rc::new(Cell::new(0));
        let dismiss_calls = Rc::new(Cell::new(0));

        let (handle, view) = open_test_window(cx, Some(size(px(400.), px(300.))), {
            let bg_clicks = Rc::clone(&bg_clicks);
            let bg_hovers = Rc::clone(&bg_hovers);
            let bg_scrolls = Rc::clone(&bg_scrolls);
            let top_bar_clicks = Rc::clone(&top_bar_clicks);
            let dismiss_calls = Rc::clone(&dismiss_calls);
            move |_, cx| {
                cx.new(|_| BackdropHarness {
                    mode: OverlayBackdropMode::Transparent,
                    top_inset: px(0.),
                    dismiss_below_y: px(40.),
                    scroll_strategy: ScrollStrategy::Close,
                    dismiss_on_press: true,
                    dismiss_on_any_button: false,
                    can_dismiss: true,
                    bg_clicks,
                    bg_hovers,
                    bg_scrolls,
                    top_bar_clicks,
                    dismiss_calls,
                })
            }
        });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            // Clicks above dismiss_below_y (y = 15 < 40) do NOT dismiss or click through.
            window.click("top-bar-trigger", cx);
            // Right click when dismiss_on_any_button = false does NOT dismiss or click through.
            window.right_click("bg-button", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(dismiss_calls.get(), 0);
        assert_eq!(top_bar_clicks.get(), 0);
        assert_eq!(bg_clicks.get(), 0);

        // Scroll with ScrollStrategy::Close dismisses and blocks underlying scroll.
        cx.update_window(handle, |_, window, cx| {
            window.scroll("bg-scroll", ScrollDelta::Lines(point(0.0, -2.0)), cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(dismiss_calls.get(), 1);
        assert_eq!(bg_scrolls.get(), 0);

        // Re-open with can_dismiss = false: neither scroll nor left click dismisses, yet background stays blocked.
        view.update(cx, |this, cx| {
            this.mode = OverlayBackdropMode::Transparent;
            this.can_dismiss = false;
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("bg-button", cx);
            window.scroll("bg-scroll", ScrollDelta::Lines(point(0.0, -2.0)), cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(dismiss_calls.get(), 1);
        assert_eq!(bg_clicks.get(), 0);
        assert_eq!(bg_scrolls.get(), 0);
    }
}
