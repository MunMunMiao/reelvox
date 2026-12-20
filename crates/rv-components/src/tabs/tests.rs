use super::super::{MonoButton, strip_tab, strip_tab_overlay_close, tab_strip_bar};
use super::*;
use gpui_kit::test::{TestQueryExt, TestWindowExt};
use gpui_kit::{
    Context, FocusHandle, InputEvent, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Render, Role, ScrollDelta, TestAppContext, point, size,
};
use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
use rv_ui_kit::theme::apply_theme_to_gpui;
use std::cell::Cell;

struct StripHarness {
    selected: bool,
    overlay: bool,
    overflow_count: usize,
    focus: FocusHandle,
    state: HorizontalTabStripState,
    closed: Rc<Cell<usize>>,
    middle_clicked: Rc<Cell<usize>>,
    dragged: Rc<Cell<usize>>,
    background_clicked: Rc<Cell<usize>>,
    root_left_clicked: Rc<Cell<usize>>,
}

#[derive(Clone)]
struct TabDrag;

impl Render for TabDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui_kit::Empty
    }
}

impl Render for StripHarness {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let group: SharedString = "test-tab-group".into();
        let closed = self.closed.clone();
        let middle_clicked = self.middle_clicked.clone();
        let dragged = self.dragged.clone();
        let background_clicked = self.background_clicked.clone();
        let root_left_clicked = self.root_left_clicked.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                root_left_clicked.set(root_left_clicked.get() + 1);
            })
            .child(
                tab_strip_bar("bar", &theme, cx).child(
                    HorizontalTabStrip::new(
                        "horizontal",
                        Some("Tabs".into()),
                        self.state.clone(),
                        theme,
                    )
                    .on_background_right_click(move |_, _, _| {
                        background_clicked.set(background_clicked.get() + 1)
                    })
                    .child(
                        strip_tab(
                            "short-tab",
                            "AI",
                            self.selected,
                            Some(&self.focus),
                            &theme,
                            cx,
                        )
                        .group(group.clone())
                        .flex_shrink_0()
                        .px_2()
                        .child("AI")
                        .on_mouse_up(MouseButton::Middle, move |_, _, _| {
                            middle_clicked.set(middle_clicked.get() + 1);
                        })
                        .on_drag(TabDrag, move |payload, _, _, cx| {
                            dragged.set(dragged.get() + 1);
                            cx.new(|_| payload.clone())
                        })
                        .when(self.overlay, |this| {
                            this.child(strip_tab_overlay_close(
                                group,
                                self.selected,
                                self.focus.contains_focused(window, cx),
                                &theme,
                                cx,
                                MonoButton::new("dock-tab-close-test", "x")
                                    .build_base(&theme)
                                    .on_click(move |_, _, _| closed.set(closed.get() + 1)),
                            ))
                        }),
                    )
                    .children((0..self.overflow_count).map(|i| {
                        strip_tab(
                            SharedString::from(format!("overflow-{i}")),
                            "Tab",
                            false,
                            Some(&self.focus),
                            &theme,
                            cx,
                        )
                        .flex_shrink_0()
                        .w(px(100.))
                        .child("Tab")
                    })),
                ),
            )
    }
}

fn open(cx: &mut TestAppContext, locale: Locale) -> gpui_kit::WindowHandle<StripHarness> {
    open_with_overflow(cx, locale, 8)
}

fn open_with_overflow(
    cx: &mut TestAppContext,
    locale: Locale,
    overflow_count: usize,
) -> gpui_kit::WindowHandle<StripHarness> {
    cx.update(|cx| {
        rv_ui_kit::theme::init(cx);
        apply_theme_to_gpui(
            ColorThemeId::ArchivalStone,
            ThemePreference::Dark,
            locale,
            true,
            UiFontSize::Default,
            cx,
        );
    });
    let window = cx.open_window(size(px(300.), px(80.)), |_, cx| StripHarness {
        selected: false,
        overlay: false,
        overflow_count,
        focus: cx.focus_handle(),
        state: HorizontalTabStripState::new(),
        closed: Rc::new(Cell::new(0)),
        middle_clicked: Rc::new(Cell::new(0)),
        dragged: Rc::new(Cell::new(0)),
        background_clicked: Rc::new(Cell::new(0)),
        root_left_clicked: Rc::new(Cell::new(0)),
    });
    cx.run_until_parked();
    window
}

#[gpui_kit::test]
fn strip_tab_keeps_constant_size_and_overlay_close_adds_zero_width(cx: &mut TestAppContext) {
    for locale in [Locale::EnUs, Locale::Ar] {
        let window = open(cx, locale);
        let closed = window.update(cx, |view, _, _| view.closed.clone()).unwrap();
        let rest = cx
            .update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find("bar").bounds().size.height, px(34.));
                window.find("short-tab").bounds().size
            })
            .unwrap();
        for (selected, overlay) in [(true, false), (true, true), (false, true)] {
            window
                .update(cx, |view, _, cx| {
                    view.selected = selected;
                    view.overlay = overlay;
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find("short-tab").bounds().size, rest);
                if overlay {
                    let before = closed.get();
                    window.click("dock-tab-close-test", cx);
                    assert_eq!(closed.get(), before + 1);
                }
            })
            .unwrap();
        }
    }
}

#[gpui_kit::test]
fn horizontal_tab_strip_scrolls_on_vertical_wheel_without_scrollbar(cx: &mut TestAppContext) {
    for locale in [Locale::EnUs, Locale::Ar] {
        let window = open(cx, locale);
        let state = window.update(cx, |view, _, _| view.state.clone()).unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("horizontal").role(), Some(Role::TabList));
            assert!(window.find_all_by_role(Role::ScrollBar).is_empty());
            assert!(state.scroll_handle().max_offset().x > px(1.));
            let rtl = locale == Locale::Ar;
            let max = state.scroll_handle().max_offset().x;
            let start = if rtl { -max } else { px(0.) };
            assert_eq!(state.scroll_handle().offset().x, start);
            assert_eq!(state.edge_visible(true, rtl), rtl);
            assert_eq!(state.edge_visible(false, rtl), !rtl);
            window.scroll(
                "horizontal",
                ScrollDelta::Pixels(point(px(-2.), px(-60.))),
                cx,
            );
            let next = start + if rtl { px(60.) } else { px(-60.) };
            assert_eq!(state.scroll_handle().offset().x, next);
            assert!(state.edge_visible(true, rtl));
            assert!(state.edge_visible(false, rtl));
            window.scroll(
                "horizontal",
                ScrollDelta::Pixels(point(px(-30.), px(0.))),
                cx,
            );
            assert_eq!(state.scroll_handle().offset().x, next - px(30.));
            window.scroll(
                "horizontal",
                ScrollDelta::Pixels(point(px(0.), px(-10000.))),
                cx,
            );
            assert_eq!(
                state.scroll_handle().offset().x,
                if rtl { px(0.) } else { -max }
            );
            assert_eq!(state.edge_visible(true, rtl), !rtl);
            assert_eq!(state.edge_visible(false, rtl), rtl);
            assert!(window.find_all_by_role(Role::ScrollBar).is_empty());
        })
        .unwrap();
    }
}

fn drag_pointer(
    window: &mut Window,
    from: gpui_kit::Point<gpui_kit::Pixels>,
    to: gpui_kit::Point<gpui_kit::Pixels>,
    button: MouseButton,
    modifiers: Modifiers,
    cx: &mut App,
) {
    window.dispatch_event(
        MouseMoveEvent {
            position: from,
            modifiers,
            ..Default::default()
        }
        .to_platform_input(),
        cx,
    );
    window.dispatch_event(
        MouseDownEvent {
            position: from,
            button,
            modifiers,
            ..Default::default()
        }
        .to_platform_input(),
        cx,
    );
    window.dispatch_event(
        MouseMoveEvent {
            position: to,
            pressed_button: Some(button),
            modifiers,
        }
        .to_platform_input(),
        cx,
    );
    window.dispatch_event(
        MouseUpEvent {
            position: to,
            button,
            modifiers,
            ..Default::default()
        }
        .to_platform_input(),
        cx,
    );
    window.render_frame(cx);
}

#[gpui_kit::test]
fn horizontal_tab_strip_pan_preserves_tab_drags_and_background_menu(cx: &mut TestAppContext) {
    for locale in [Locale::EnUs, Locale::Ar] {
        let window = open(cx, locale);
        let (state, dragged, background_clicked) = window
            .update(cx, |view, _, _| {
                (
                    view.state.clone(),
                    view.dragged.clone(),
                    view.background_clicked.clone(),
                )
            })
            .unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            let rtl = locale == Locale::Ar;
            let max = state.scroll_handle().max_offset().x;
            let start = if rtl { -max } else { px(0.) };
            let delta = if rtl { px(20.) } else { px(-20.) };
            for (button, shift, gap) in [
                (MouseButton::Middle, false, false),
                (MouseButton::Left, true, false),
                (MouseButton::Left, false, true),
            ] {
                state.scroll_handle().set_offset(point(start, px(0.)));
                window.render_frame(cx);
                let tab = window.find("short-tab").bounds();
                let from = if gap {
                    point(
                        if rtl {
                            tab.left() - px(2.)
                        } else {
                            tab.right() + px(2.)
                        },
                        tab.center().y,
                    )
                } else {
                    tab.center()
                };
                drag_pointer(
                    window,
                    from,
                    from + point(delta, px(0.)),
                    button,
                    Modifiers {
                        shift,
                        ..Default::default()
                    },
                    cx,
                );
                assert_eq!(
                    state.scroll_handle().offset().x,
                    start + delta,
                    "{button:?}, shift={shift}, gap={gap}, rtl={rtl}"
                );
                assert_eq!(dragged.get(), 0, "panning must not initiate a tab drag");
            }
            state.scroll_handle().set_offset(point(start, px(0.)));
            window.render_frame(cx);
            let from = window.find("short-tab").bounds().center();
            drag_pointer(
                window,
                from,
                from + point(delta, px(0.)),
                MouseButton::Left,
                Modifiers::default(),
                cx,
            );
            assert_eq!(
                dragged.get(),
                1,
                "unmodified tab drag reaches its payload handler"
            );
            assert_eq!(state.scroll_handle().offset().x, start);
            let tab = window.find("short-tab").bounds();
            let gap = point(
                if rtl {
                    tab.left() - px(2.)
                } else {
                    tab.right() + px(2.)
                },
                tab.center().y,
            );
            drag_pointer(
                window,
                gap,
                gap,
                MouseButton::Right,
                Modifiers::default(),
                cx,
            );
            assert_eq!(background_clicked.get(), 1);
            drag_pointer(
                window,
                tab.center(),
                tab.center(),
                MouseButton::Right,
                Modifiers::default(),
                cx,
            );
            assert_eq!(
                background_clicked.get(),
                1,
                "tab context menus remain caller-owned"
            );
            let viewport = state.scroll_handle().bounds();
            state.scroll_handle().set_offset(point(-max / 2., px(0.)));
            state.edge_auto_scroll(viewport.left(), viewport, rtl);
            assert_eq!(state.scroll_handle().offset().x, -max / 2. + px(12.));
            state.edge_auto_scroll(viewport.right(), viewport, rtl);
            assert_eq!(state.scroll_handle().offset().x, -max / 2.);
            state.edge_auto_scroll(viewport.center().x, viewport, rtl);
            assert_eq!(state.scroll_handle().offset().x, -max / 2.);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn non_overflowing_rtl_strip_aligns_tabs_flush_right_and_keeps_empty_background_clickable(
    cx: &mut TestAppContext,
) {
    let window = open_with_overflow(cx, Locale::Ar, 1);
    let (state, background_clicked) = window
        .update(cx, |view, _, _| {
            (view.state.clone(), view.background_clicked.clone())
        })
        .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let strip = window.find("horizontal").bounds();
        let first = window.find("short-tab").bounds();
        let second = window.find("overflow-0").bounds();
        assert!(
            (first.right() - strip.right()).abs() <= px(1.),
            "leading RTL tab must sit flush against the right edge: first={first:?}, strip={strip:?}"
        );
        assert!(
            second.right() < first.left(),
            "subsequent RTL tabs flow left from the leading tab: first={first:?}, second={second:?}"
        );
        assert!(
            state.scroll_handle().max_offset().x <= px(0.5),
            "non-overflowing RTL strip must not have phantom horizontal scroll"
        );
        let empty_left = point(strip.left() + px(8.), strip.center().y);
        assert!(empty_left.x < second.left());
        drag_pointer(
            window,
            empty_left,
            empty_left,
            MouseButton::Right,
            Modifiers::default(),
            cx,
        );
        assert_eq!(
            background_clicked.get(),
            1,
            "right-clicking empty trailing RTL space must trigger background menu"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn plain_left_click_on_blank_tab_strip_bubbles_without_panning(cx: &mut TestAppContext) {
    let window = open_with_overflow(cx, Locale::EnUs, 0);
    let root_left_clicked = window
        .update(cx, |view, _, _| view.root_left_clicked.clone())
        .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let strip = window.find("horizontal").bounds();
        let first = window.find("short-tab").bounds();
        let blank = point((first.right() + strip.right()) * 0.5, strip.center().y);
        drag_pointer(
            window,
            blank,
            blank,
            MouseButton::Left,
            Modifiers::default(),
            cx,
        );
        assert_eq!(
            root_left_clicked.get(),
            1,
            "plain left-click on blank tab strip must bubble to parent overlays/dismiss handlers"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn horizontal_tab_strip_middle_click_reaches_child_tab_and_reorder_hysteresis_prevents_chatter(
    cx: &mut TestAppContext,
) {
    let window = open(cx, Locale::EnUs);
    let (state, middle_clicked) = window
        .update(cx, |view, _, _| {
            (view.state.clone(), view.middle_clicked.clone())
        })
        .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let tab = window.find("short-tab").bounds();
        drag_pointer(
            window,
            tab.center(),
            tab.center(),
            MouseButton::Middle,
            Modifiers::default(),
            cx,
        );
        assert_eq!(
            middle_clicked.get(),
            1,
            "stationary middle-click on child tab must reach tab close handler"
        );
        assert_eq!(state.scroll_handle().offset().x, px(0.));

        // Middle-drag >=3px pans and suppresses middle-up close.
        drag_pointer(
            window,
            tab.center(),
            tab.center() - point(px(16.), px(0.)),
            MouseButton::Middle,
            Modifiers::default(),
            cx,
        );
        assert_eq!(middle_clicked.get(), 1);
        assert_eq!(state.scroll_handle().offset().x, px(-16.));

        // Line-based wheel scrolling applies 2.25x gain.
        state.scroll_handle().set_offset(point(px(0.), px(0.)));
        window.render_frame(cx);
        let expected_step = window.line_height() * 2.25;
        window.scroll("horizontal", ScrollDelta::Lines(point(0., -1.)), cx);
        assert!(
            (state.scroll_handle().offset().x + expected_step).abs() <= px(0.5),
            "line scroll must scale by 2.25x, got {:?}",
            state.scroll_handle().offset().x
        );

        // Ensure visible reveals rightmost overflow tab.
        state.ensure_visible(8);
        window.render_frame(cx);
        assert!(state.scroll_handle().offset().x < px(-100.));

        // Midpoint + hysteresis prevents border oscillation when reordering tab 0 past tab 1.
        state.scroll_handle().set_offset(point(px(0.), px(0.)));
        window.render_frame(cx);
        let b1 = state.scroll_handle().bounds_for_item(1).unwrap();
        let hyst = (b1.size.width * 0.18).min(px(12.));
        assert_eq!(
            state.drag_reorder_target(b1.center().x, 0, 0, 9, false),
            Some(0),
            "crossing midpoint inside hysteresis deadzone must hold slot 0"
        );
        assert_eq!(
            state.drag_reorder_target(b1.center().x + hyst + px(1.), 0, 0, 9, false),
            Some(1),
            "crossing midpoint + hysteresis advances to slot 1"
        );
        assert_eq!(
            state.drag_reorder_target(b1.center().x, 0, 1, 9, false),
            Some(1),
            "jittering back into deadzone preserves slot 1"
        );
        assert_eq!(
            state.drag_reorder_target(b1.center().x - hyst - px(1.), 0, 1, 9, false),
            Some(0),
            "retreating past midpoint - hysteresis returns to slot 0"
        );
    })
    .unwrap();
}
