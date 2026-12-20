//! Scroll-wheel strategies for overlay backdrops and floating surfaces.
//!
//! Mirrors Angular CDK's `ScrollStrategy` (`Block | Close | Reposition | Noop`)
//! and provides [`ScrollWheelInterceptor`] / [`attach_scroll_strategy`] helpers for
//! GPUI `InteractiveElement` scroll listeners.

use std::rc::Rc;

use gpui_kit::{App, InteractiveElement, ScrollEvent, Window};

use super::stack::DismissHandler;

/// Callback invoked when [`ScrollStrategy::Reposition`] observes a scroll event.
pub type ScrollRepositionHandler = Rc<dyn Fn(&ScrollEvent, &mut Window, &mut App)>;

/// Optional predicate gating whether [`ScrollStrategy::Close`] closes on scroll.
pub type ScrollDismissPredicate = Rc<dyn Fn(&ScrollEvent, &Window, &App) -> bool>;

/// How an active overlay responds to scroll-wheel / trackpad pan gestures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollStrategy {
    /// Swallows scroll events (`cx.stop_propagation()`) so background containers stay fixed.
    Block,
    /// Closes the overlay on scroll and swallows the scroll event.
    Close,
    /// Notifies a reposition callback while letting scrolling continue normally.
    Reposition,
    /// Leaves scroll events completely untouched.
    #[default]
    Noop,
}

impl ScrollStrategy {
    /// Returns `true` when this strategy stops scroll propagation (`Block` or `Close`).
    pub const fn stops_propagation(self) -> bool {
        matches!(self, Self::Block | Self::Close)
    }

    /// Returns `true` when this strategy blocks background scrolling.
    pub const fn blocks_scroll(self) -> bool {
        matches!(self, Self::Block | Self::Close)
    }

    /// Returns `true` when this strategy requests dismissal on scroll.
    pub const fn closes_on_scroll(self) -> bool {
        matches!(self, Self::Close)
    }
}

/// Configurable scroll-wheel interceptor attached to an overlay shield or container.
#[derive(Clone)]
pub struct ScrollWheelInterceptor {
    strategy: ScrollStrategy,
    on_close: Option<DismissHandler>,
    can_close: Option<ScrollDismissPredicate>,
    on_reposition: Option<ScrollRepositionHandler>,
}

impl std::fmt::Debug for ScrollWheelInterceptor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScrollWheelInterceptor")
            .field("strategy", &self.strategy)
            .field("has_on_close", &self.on_close.is_some())
            .field("has_can_close", &self.can_close.is_some())
            .field("has_on_reposition", &self.on_reposition.is_some())
            .finish()
    }
}

impl ScrollWheelInterceptor {
    /// Creates an interceptor configured for `strategy`.
    #[must_use]
    pub fn new(strategy: ScrollStrategy) -> Self {
        Self {
            strategy,
            on_close: None,
            can_close: None,
            on_reposition: None,
        }
    }

    /// Sets the close callback used by [`ScrollStrategy::Close`].
    #[must_use]
    pub fn on_close(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }

    /// Sets an optional pre-built [`DismissHandler`] used by [`ScrollStrategy::Close`].
    #[must_use]
    pub fn on_close_handler(mut self, handler: Option<DismissHandler>) -> Self {
        self.on_close = handler;
        self
    }

    /// Sets an optional predicate checked before [`ScrollStrategy::Close`] fires `on_close`.
    #[must_use]
    pub fn can_close(
        mut self,
        predicate: impl Fn(&ScrollEvent, &Window, &App) -> bool + 'static,
    ) -> Self {
        self.can_close = Some(Rc::new(predicate));
        self
    }

    /// Sets an optional pre-built predicate checked before [`ScrollStrategy::Close`] fires.
    #[must_use]
    pub fn can_close_predicate(mut self, predicate: Option<ScrollDismissPredicate>) -> Self {
        self.can_close = predicate;
        self
    }

    /// Sets the callback invoked by [`ScrollStrategy::Reposition`].
    #[must_use]
    pub fn on_reposition(
        mut self,
        handler: impl Fn(&ScrollEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_reposition = Some(Rc::new(handler));
        self
    }

    /// Sets an optional pre-built reposition callback used by [`ScrollStrategy::Reposition`].
    #[must_use]
    pub fn on_reposition_handler(mut self, handler: Option<ScrollRepositionHandler>) -> Self {
        self.on_reposition = handler;
        self
    }

    /// Returns the configured [`ScrollStrategy`].
    pub const fn strategy(&self) -> ScrollStrategy {
        self.strategy
    }

    /// Processes a single GPUI [`ScrollEvent`] according to the configured [`ScrollStrategy`].
    pub fn handle(&self, event: &ScrollEvent, window: &mut Window, cx: &mut App) {
        match self.strategy {
            ScrollStrategy::Block => {
                cx.stop_propagation();
            }
            ScrollStrategy::Close => {
                cx.stop_propagation();
                let allowed = self
                    .can_close
                    .as_ref()
                    .is_none_or(|pred| pred(event, window, cx));
                if allowed && let Some(ref on_close) = self.on_close {
                    on_close(window, cx);
                }
            }
            ScrollStrategy::Reposition => {
                if let Some(ref on_reposition) = self.on_reposition {
                    on_reposition(event, window, cx);
                }
            }
            ScrollStrategy::Noop => {}
        }
    }

    /// Attaches an `.on_scroll(...)` listener to `element` when the strategy is not [`ScrollStrategy::Noop`].
    pub fn attach<E: InteractiveElement>(self, element: E) -> E {
        if self.strategy == ScrollStrategy::Noop {
            return element;
        }
        element.on_scroll(move |event, window, cx| {
            self.handle(event, window, cx);
        })
    }
}

/// Attaches `strategy` to an interactive GPUI element's scroll listener.
///
/// `ScrollStrategy::Block` calls `cx.stop_propagation()`.
/// `ScrollStrategy::Close` calls `cx.stop_propagation()` and invokes `on_close`.
/// `ScrollStrategy::Reposition` calls `on_reposition` without stopping propagation.
/// `ScrollStrategy::Noop` leaves `element` unchanged.
pub fn attach_scroll_strategy<E: InteractiveElement>(
    element: E,
    strategy: ScrollStrategy,
    on_close: Option<DismissHandler>,
    on_reposition: Option<ScrollRepositionHandler>,
) -> E {
    ScrollWheelInterceptor::new(strategy)
        .on_close_handler(on_close)
        .on_reposition_handler(on_reposition)
        .attach(element)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext as _, Context, IntoElement, ParentElement, Render, ScrollDelta, Styled,
        TestSupportExt, Window, div, point, px, size,
    };

    use super::*;
    use crate::test_support::open_test_window;

    struct ScrollStrategyHarness {
        strategy: ScrollStrategy,
        can_close: bool,
        outer_scrolls: Rc<Cell<usize>>,
        close_calls: Rc<Cell<usize>>,
        reposition_calls: Rc<Cell<usize>>,
    }

    impl Render for ScrollStrategyHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let outer_scrolls = Rc::clone(&self.outer_scrolls);
            let close_calls = Rc::clone(&self.close_calls);
            let reposition_calls = Rc::clone(&self.reposition_calls);
            let can_close = self.can_close;

            let inner = div().id("scroll-inner").test_support().size_full();
            let inner = ScrollWheelInterceptor::new(self.strategy)
                .on_close(move |_, _| close_calls.set(close_calls.get() + 1))
                .can_close(move |_, _, _| can_close)
                .on_reposition(move |_, _, _| {
                    reposition_calls.set(reposition_calls.get() + 1);
                })
                .attach(inner);

            div()
                .id("scroll-outer")
                .test_support()
                .size_full()
                .on_scroll(move |_, _, _| outer_scrolls.set(outer_scrolls.get() + 1))
                .child(inner)
        }
    }

    #[gpui_kit::test]
    async fn scroll_strategy_controls_propagation_close_and_reposition(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let outer_scrolls = Rc::new(Cell::new(0));
        let close_calls = Rc::new(Cell::new(0));
        let reposition_calls = Rc::new(Cell::new(0));

        let (handle, view) = open_test_window(cx, Some(size(px(320.), px(200.))), {
            let outer_scrolls = Rc::clone(&outer_scrolls);
            let close_calls = Rc::clone(&close_calls);
            let reposition_calls = Rc::clone(&reposition_calls);
            move |_, cx| {
                cx.new(|_| ScrollStrategyHarness {
                    strategy: ScrollStrategy::Block,
                    can_close: true,
                    outer_scrolls,
                    close_calls,
                    reposition_calls,
                })
            }
        });

        // Block stops propagation to outer ancestor.
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.scroll("scroll-inner", ScrollDelta::Lines(point(0.0, -2.0)), cx);
        })
        .unwrap();
        assert_eq!(outer_scrolls.get(), 0);
        assert_eq!(close_calls.get(), 0);

        // Close stops propagation and fires on_close only when can_close allows.
        view.update(cx, |this, _| {
            this.strategy = ScrollStrategy::Close;
            this.can_close = false;
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.scroll("scroll-inner", ScrollDelta::Lines(point(0.0, -2.0)), cx);
        })
        .unwrap();
        assert_eq!(outer_scrolls.get(), 0);
        assert_eq!(close_calls.get(), 0);

        view.update(cx, |this, _| {
            this.can_close = true;
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.scroll("scroll-inner", ScrollDelta::Lines(point(0.0, -2.0)), cx);
        })
        .unwrap();
        assert_eq!(outer_scrolls.get(), 0);
        assert_eq!(close_calls.get(), 1);

        // Reposition triggers callback and lets scroll bubble to outer ancestor.
        view.update(cx, |this, _| {
            this.strategy = ScrollStrategy::Reposition;
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.scroll("scroll-inner", ScrollDelta::Lines(point(0.0, -2.0)), cx);
        })
        .unwrap();
        assert_eq!(reposition_calls.get(), 1);
        assert_eq!(outer_scrolls.get(), 1);

        // Noop bubbles untouched without invoking callbacks.
        view.update(cx, |this, _| {
            this.strategy = ScrollStrategy::Noop;
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.scroll("scroll-inner", ScrollDelta::Lines(point(0.0, -2.0)), cx);
        })
        .unwrap();
        assert_eq!(reposition_calls.get(), 1);
        assert_eq!(close_calls.get(), 1);
        assert_eq!(outer_scrolls.get(), 2);
    }
}
