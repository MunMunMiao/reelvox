//! Headless CDK overlay system: stacking registry, hit-blocking backdrops, scroll
//! strategies, positioning strategies, and outside-click dispatchers.
//!
//! This module contains zero dependencies on styled Layer-2 components or themes;
//! background overlays coordinate with modal layers strictly through generic
//! [`DismissHandler`] callbacks and [`OverlayRegistry`].

pub mod backdrop;
pub mod outside_click;
pub mod position;
pub mod scroll;
pub mod stack;

pub use backdrop::{BackdropDismissPredicate, OverlayBackdrop, OverlayBackdropMode};
pub use outside_click::{
    OutsideClickHandler, OutsideClickIgnorePredicate, OverlayOutsideClickDispatcher,
    TriggerBoundsFn,
};
pub use position::{
    ConnectedPositionStrategy, GlobalPositionStrategy, PointPositionStrategy,
    ResolvedFloatingGeometry, clamp_bounds_to_boundary, resolve_floating_geometry,
    resolve_overlay_boundary, viewport_boundary,
};
pub use scroll::{
    ScrollDismissPredicate, ScrollRepositionHandler, ScrollStrategy, ScrollWheelInterceptor,
    attach_scroll_strategy,
};
pub use stack::{
    ActiveModalToken, ActivePopupToken, BackgroundOverlayGate, BackgroundOverlayToken,
    DismissHandler, ExtendBeyondWindow, ModalScopeElement, OverlayEntry, OverlayId, OverlayKind,
    OverlayMotion, OverlayRegistry, OverlayScopeElement, OverlayStack, OverlayToken,
    beyond_window_area, has_active_modal, has_active_popup,
};

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement, Render,
        ScrollDelta, StatefulInteractiveElement as _, Styled, TestSupportExt, Window, deferred,
        div, hsla, point, px, size,
    };

    use super::*;
    use crate::test_support::open_test_window;

    struct OverlaySystemHarness {
        modal_open: bool,
        popup_open: bool,
        bg_clicks: Rc<Cell<usize>>,
        bg_hovers: Rc<Cell<usize>>,
        bg_scrolls: Rc<Cell<usize>>,
        popup_clicks: Rc<Cell<usize>>,
        popup_dismissed_by_modal: Rc<Cell<usize>>,
        _popup_dismisser: Option<BackgroundOverlayToken>,
    }

    impl Render for OverlaySystemHarness {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let bg_clicks = Rc::clone(&self.bg_clicks);
            let bg_hovers = Rc::clone(&self.bg_hovers);
            let bg_scrolls = Rc::clone(&self.bg_scrolls);
            let popup_clicks = Rc::clone(&self.popup_clicks);

            if self.popup_open && self._popup_dismisser.is_none() {
                let dismissed = Rc::clone(&self.popup_dismissed_by_modal);
                let view = cx.entity();
                self._popup_dismisser = Some(OverlayRegistry::register_background_dismisser(
                    window,
                    Rc::new(move |_, cx| {
                        dismissed.set(dismissed.get() + 1);
                        view.update(cx, |this, cx| {
                            this.popup_open = false;
                            this._popup_dismisser = None;
                            cx.notify();
                        });
                    }),
                    cx,
                ));
            }

            let bg_btn = div()
                .id("overlay-e2e-bg-btn")
                .mt(px(24.))
                .ml(px(24.))
                .w(px(160.))
                .h(px(40.))
                .on_hover(move |hovered, _, _| {
                    if *hovered {
                        bg_hovers.set(bg_hovers.get() + 1);
                    }
                })
                .on_click(move |_, _, _| bg_clicks.set(bg_clicks.get() + 1))
                .test_support();

            let bg_scroll = div()
                .id("overlay-e2e-bg-scroll")
                .size_full()
                .on_scroll(move |_, _, _| bg_scrolls.set(bg_scrolls.get() + 1))
                .child(bg_btn)
                .test_support();

            let mut root = div().id("overlay-e2e-root").size_full().child(bg_scroll);

            if self.popup_open {
                let popup = div()
                    .id("overlay-e2e-popup")
                    .absolute()
                    .top(px(80.))
                    .left(px(80.))
                    .w(px(120.))
                    .h(px(48.))
                    .on_click(move |_, _, _| popup_clicks.set(popup_clicks.get() + 1))
                    .test_support();
                let gated = BackgroundOverlayGate::new(false, popup.into_any_element());
                root = root.child(deferred(gated).with_priority(10));
            }

            if self.modal_open {
                let view = cx.entity();
                let backdrop = OverlayBackdrop::new()
                    .id("overlay-e2e-backdrop")
                    .mode(OverlayBackdropMode::DarkScrim(hsla(0., 0., 0., 0.32)))
                    .scroll_strategy(ScrollStrategy::Block)
                    .dismiss_on_press(true)
                    .on_dismiss(move |_, cx| {
                        view.update(cx, |this, cx| {
                            this.modal_open = false;
                            cx.notify();
                        });
                    });
                let card = div()
                    .id("overlay-e2e-modal-card")
                    .test_support()
                    .w(px(180.))
                    .h(px(100.));
                let positioned = GlobalPositionStrategy::centered()
                    .width(px(180.))
                    .height(px(100.))
                    .position_element("overlay-e2e-modal-pos", card, window);

                let modal_id: OverlayId = 9001;
                let modal_token = OverlayRegistry::push_overlay(
                    window,
                    modal_id,
                    OverlayKind::Modal,
                    None,
                    Some(0),
                    Some(true),
                    None,
                    cx,
                );
                let modal_shell = div()
                    .absolute()
                    .inset_0()
                    .on_any_mouse_down(move |_, _, _| {
                        let _ = &modal_token;
                    })
                    .child(backdrop)
                    .child(positioned);
                root = root.child(
                    deferred(ModalScopeElement::with_overlay(
                        modal_id,
                        true,
                        modal_shell.into_any_element(),
                    ))
                    .with_priority(20),
                );
            }

            root
        }
    }

    #[gpui_kit::test]
    async fn overlay_modal_gates_background_popup_and_occludes_workspace(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let bg_clicks = Rc::new(Cell::new(0));
        let bg_hovers = Rc::new(Cell::new(0));
        let bg_scrolls = Rc::new(Cell::new(0));
        let popup_clicks = Rc::new(Cell::new(0));
        let popup_dismissed_by_modal = Rc::new(Cell::new(0));

        let (handle, view) = open_test_window(cx, Some(size(px(480.), px(320.))), {
            let bg_clicks = Rc::clone(&bg_clicks);
            let bg_hovers = Rc::clone(&bg_hovers);
            let bg_scrolls = Rc::clone(&bg_scrolls);
            let popup_clicks = Rc::clone(&popup_clicks);
            let popup_dismissed_by_modal = Rc::clone(&popup_dismissed_by_modal);
            move |_, cx| {
                cx.new(|_| OverlaySystemHarness {
                    modal_open: false,
                    popup_open: true,
                    bg_clicks,
                    bg_hovers,
                    bg_scrolls,
                    popup_clicks,
                    popup_dismissed_by_modal,
                    _popup_dismisser: None,
                })
            }
        });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(!has_active_modal(window, cx));
            window.click("overlay-e2e-popup", cx);
        })
        .unwrap();
        assert_eq!(popup_clicks.get(), 1);

        // Opening modal + calling dismiss_background_overlays gates background popup and invokes generic Dismisser.
        view.update(cx, |this, cx| {
            this.modal_open = true;
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            OverlayRegistry::dismiss_background_overlays(window, cx);
            window.render_frame(cx);
            assert!(has_active_modal(window, cx));

            window.hover("overlay-e2e-bg-btn", cx);
            window.scroll(
                "overlay-e2e-bg-scroll",
                ScrollDelta::Lines(point(0.0, -4.0)),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(bg_hovers.get(), 0);
            assert_eq!(bg_scrolls.get(), 0);

            // Clicking outside modal card dismisses modal via backdrop AND swallows click.
            window.click("overlay-e2e-bg-btn", cx);
            window.render_frame(cx);
        })
        .unwrap();

        assert_eq!(popup_dismissed_by_modal.get(), 1);
        assert_eq!(bg_clicks.get(), 0);

        cx.update_window(handle, |_, window, cx| {
            assert!(!has_active_modal(window, cx));
            window.click("overlay-e2e-bg-btn", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(bg_clicks.get(), 1);
    }
}
