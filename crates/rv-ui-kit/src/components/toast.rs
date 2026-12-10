//! Toast stack at the bottom end of each window.

use crate::components::{MonoButton, MonoButtonSize, MonoButtonVariant};
use crate::theme::{MonoTheme, metrics, tabular_font_features};
use gpui_kit::assets::IconName;
use gpui_kit::base::{
    LayoutDirection, LogicalStyledExt, TestSupportExt, TestTextExt, ToastStack as BaseToastStack,
    ToastStackState,
};
use gpui_kit::component::Disableable;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Div, IntoElement, ParentElement, RenderOnce, SharedString, Stateful, Window, accesskit,
    div, px,
};
use rv_core::ElevationLevel;
use std::fmt;
use std::rc::Rc;

pub use gpui_kit::base::{ToastMotion, ToastTransitionStatus};

/// Toast stack width: wide enough for a short sentence, narrow enough to stay a toast.
const TOAST_MAX_W: gpui_kit::Pixels = px(360.);

/// Toast row minimum width inside the fixed stack width.
const TOAST_MIN_W: gpui_kit::Pixels = px(220.);

/// Motion for the stack: `dur_base` enter/reflow, `dur_snap` exit, Sonner layout.
pub fn toast_motion() -> ToastMotion {
    ToastMotion {
        duration: crate::motion::dur_base(),
        exit_duration: crate::motion::dur_snap(),
        collapsed_visible: 3,
        ..ToastMotion::sonner()
    }
}

/// Toast severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastTone {
    Ok,
    Warn,
    Err,
    Info,
}

/// One toast in stack order.
#[derive(Debug)]
pub struct ToastItem {
    pub id: u64,
    pub message: SharedString,
    pub tone: ToastTone,
    pub action: Option<ToastAction>,
    pub status: ToastTransitionStatus,
}

/// Optional action displayed beside a toast's message.
pub struct ToastAction {
    pub label: SharedString,
    pub disabled: bool,
    pub on_press: Rc<dyn Fn(&mut Window, &mut App)>,
}

impl fmt::Debug for ToastAction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ToastAction")
            .field("label", &self.label)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

type DismissHandler = Rc<dyn Fn(u64, &mut Window, &mut App)>;

/// Displays the last three toasts in the supplied order.
#[derive(IntoElement)]
pub struct ToastStack {
    items: Vec<ToastItem>,
    close_label: SharedString,
    theme: MonoTheme,
    on_dismiss: DismissHandler,
}

impl fmt::Debug for ToastStack {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ToastStack")
            .field("count", &self.items.len())
            .finish_non_exhaustive()
    }
}

impl ToastStack {
    pub fn new(
        items: Vec<ToastItem>,
        close_label: SharedString,
        theme: MonoTheme,
        on_dismiss: impl Fn(u64, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            items,
            close_label,
            theme,
            on_dismiss: Rc::new(on_dismiss),
        }
    }
}

impl RenderOnce for ToastStack {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            items,
            close_label,
            theme,
            on_dismiss,
        } = self;
        let anchor = if LayoutDirection::global(cx).is_rtl() {
            gpui_kit::Anchor::BottomLeft
        } else {
            gpui_kit::Anchor::BottomRight
        };
        let stack_state = window
            .use_keyed_state("rv-toast-stack-state", cx, |_, _| {
                ToastStackState::default()
            })
            .read(cx)
            .clone();
        let stack_focus = window
            .use_keyed_state("rv-toast-stack-focus", cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let mut stack = BaseToastStack::new("toast-overlay", stack_state)
            .focus_handle(stack_focus)
            .motion(toast_motion())
            .placement(anchor)
            .w(TOAST_MAX_W)
            .absolute()
            .bottom_4()
            .inset_e(metrics::SPACE_16, cx);
        for toast in items.into_iter().rev().take(3).rev() {
            let id = toast.id;
            let row_id = SharedString::from(format!("toast-{id}"));
            let tone = match toast.tone {
                ToastTone::Ok => theme.ok,
                ToastTone::Warn => theme.warn,
                ToastTone::Err => theme.err,
                ToastTone::Info => theme.fg_2,
            };
            // Fades an `Ending` toast out over `dur_snap`; `ReducedMotion::Finish`
            // settles it immediately when the app asks for reduced motion.
            let opacity = crate::motion::sample_bool(
                (row_id.clone(), "ending"),
                toast.status != ToastTransitionStatus::Ending,
                crate::motion::transition_snap(),
                window,
                cx,
            );
            let dismiss = Rc::clone(&on_dismiss);
            let row = div()
                .id(row_id.clone())
                .role(gpui_kit::Role::Status)
                .occlude()
                .flex_row_dir(cx)
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .min_w(TOAST_MIN_W)
                .max_w(TOAST_MAX_W)
                .rounded(metrics::RADIUS_XL)
                .bg(theme.bg_elev)
                .border_1()
                .border_color(theme.border_strong)
                .shadow(crate::elevation::elevation_shadows(
                    ElevationLevel::Popover,
                    &theme,
                ))
                .opacity(opacity)
                .text_color(theme.fg)
                .text_size(metrics::FONT_SIZE_SM)
                .font_features(tabular_font_features())
                .aria_label(toast.message.clone())
                .map(polite_live_region)
                .test_text(toast.message.clone())
                .child(
                    div()
                        .size(metrics::ICON_SIZE_2XS)
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(tone),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_start(cx)
                        .child(toast.message),
                )
                .when_some(toast.action, |this, action| {
                    this.child(
                        MonoButton::new(
                            SharedString::from(format!("toast-action-{id}")),
                            action.label,
                        )
                        .size(MonoButtonSize::Xs)
                        .build(&theme, cx)
                        .disabled(action.disabled)
                        .on_click(move |_, window, cx| (action.on_press)(window, cx)),
                    )
                })
                .child(
                    MonoButton::icon_only(
                        SharedString::from(format!("toast-dismiss-{id}")),
                        IconName::X,
                        close_label.clone(),
                    )
                    .variant(MonoButtonVariant::Ghost)
                    .size(MonoButtonSize::Xs)
                    .build(&theme, cx)
                    .on_click(move |_, window, cx| dismiss(id, window, cx)),
                )
                .test_support();
            stack = stack.item(row_id, row);
        }
        gpui_kit::deferred(stack).with_priority(20)
    }
}

fn polite_live_region(element: Stateful<Div>) -> Stateful<Div> {
    let annotate = |node: &mut accesskit::Node| node.set_live(accesskit::Live::Polite);
    #[cfg(any(test, feature = "test-support"))]
    {
        use gpui_kit::Element;
        // GPUI Kit's headless snapshots read write_a11y_info and omit synthetic properties.
        let mut node =
            accesskit::Node::new(element.a11y_role().expect("toast row has a status role"));
        element.write_a11y_info(&mut node);
        annotate(&mut node);
        accesskit_probe::record(
            Element::id(&element).expect("toast row has a stable ID"),
            node,
        );
    }
    element.a11y_synthetic_children(move |builder| annotate(builder.parent_node()))
}

#[cfg(any(test, feature = "test-support"))]
pub mod accesskit_probe {
    use gpui_kit::{ElementId, accesskit};
    use std::cell::RefCell;

    thread_local! {
        static LAST_TOAST: RefCell<Option<(ElementId, accesskit::Node)>> = const { RefCell::new(None) };
    }

    pub fn record(id: ElementId, node: accesskit::Node) {
        LAST_TOAST.replace(Some((id, node)));
    }

    pub fn take() -> Option<(ElementId, accesskit::Node)> {
        LAST_TOAST.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use std::cell::Cell;

    struct ToastHarness {
        actions: Rc<Cell<u32>>,
        dismissed: Rc<Cell<Option<u64>>>,
        status: Rc<Cell<ToastTransitionStatus>>,
    }

    impl Render for ToastHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let status = self.status.get();
            let items = (1..=4)
                .map(|id| ToastItem {
                    id,
                    message: format!("Message {id}").into(),
                    tone: ToastTone::Info,
                    status,
                    action: (id == 4).then(|| {
                        let actions = Rc::clone(&self.actions);
                        ToastAction {
                            label: "Retry".into(),
                            disabled: true,
                            on_press: Rc::new(move |_, _| actions.set(actions.get() + 1)),
                        }
                    }),
                })
                .collect();
            let dismissed = Rc::clone(&self.dismissed);
            let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
            div().relative().size_full().child(ToastStack::new(
                items,
                "Close".into(),
                theme,
                move |id, _, _| dismissed.set(Some(id)),
            ))
        }
    }

    fn open_harness(
        cx: &mut TestAppContext,
        locale: Locale,
        reduce_motion: bool,
    ) -> (
        Rc<Cell<u32>>,
        Rc<Cell<Option<u64>>>,
        Rc<Cell<ToastTransitionStatus>>,
        gpui_kit::AnyWindowHandle,
    ) {
        let actions = Rc::new(Cell::new(0));
        let dismissed = Rc::new(Cell::new(None));
        let status = Rc::new(Cell::new(ToastTransitionStatus::Present));
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(reduce_motion);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                locale,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) = crate::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|_| ToastHarness {
                actions: Rc::clone(&actions),
                dismissed: Rc::clone(&dismissed),
                status: Rc::clone(&status),
            })
        });
        (actions, dismissed, status, window)
    }

    #[gpui_kit::test]
    fn toast_stack_shows_last_three_and_respects_disabled_action(cx: &mut TestAppContext) {
        let (actions, dismissed, _, window) = open_harness(cx, Locale::EnUs, true);

        cx.update_window(window, |_, window, cx| {
            // Two frames: the stack measures row heights in prepaint and reflows.
            window.render_frame(cx);
            window.render_frame(cx);
            assert!(window.try_find("toast-1").is_none());
            for id in ["toast-2", "toast-3", "toast-4"] {
                assert!(window.find(id).visible());
            }
            assert_eq!(window.find("toast-action-4").disabled(), Some(true));
            window.click("toast-action-4", cx);
            assert_eq!(actions.get(), 0);
            window.click("toast-dismiss-4", cx);
            assert_eq!(dismissed.get(), Some(4));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn toast_stack_anchors_sonner_layout_and_fades_ending_toasts(cx: &mut TestAppContext) {
        let (_, _, status, window) = open_harness(cx, Locale::EnUs, false);

        // Measure row heights, then let the enter springs settle.
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.executor().advance_clock(crate::motion::dur_base() * 5);
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let overlay = window.find("toast-overlay").bounds();
            let viewport = window.viewport_size();
            // LTR: bottom-end anchor keeps the stack 16 px off the trailing edge.
            assert!(overlay.right() <= viewport.width - px(16.) + px(1.));
            assert!(overlay.right() >= viewport.width - px(16.) - px(1.));

            // Collapsed Sonner stack: layers are vertically offset by `collapsed_peek`.
            let newest = window.find("toast-4").bounds();
            let older = window.find("toast-3").bounds();
            assert_eq!(newest.origin.y - older.origin.y, px(14.));
        })
        .unwrap();

        // Flip the lifecycle phase; the row stays mounted while it fades out.
        status.set(ToastTransitionStatus::Ending);
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.update_window(window, |_, window, _| {
            assert!(window.find("toast-4").visible());
        })
        .unwrap();
        cx.executor().advance_clock(crate::motion::dur_snap() / 2);
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.update_window(window, |_, window, _| {
            assert!(window.find("toast-4").visible());
        })
        .unwrap();
        cx.executor().advance_clock(crate::motion::dur_snap());
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.update_window(window, |_, window, _| {
            assert!(!window.find("toast-4").visible());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn toast_stack_mirrors_to_the_leading_edge_in_rtl(cx: &mut TestAppContext) {
        let (_, _, _, window) = open_harness(cx, Locale::Ar, true);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let overlay = window.find("toast-overlay").bounds();
            // RTL: bottom-start anchor flips the same physical offset to the left.
            assert!((overlay.left() - px(16.)).abs() <= px(1.));
        })
        .unwrap();
    }
}
