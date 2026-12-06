//! Toast stack at the bottom end of each window.

use crate::components::{MonoButton, MonoButtonSize, MonoButtonVariant};
use crate::theme::{MonoTheme, metrics, tabular_font_features};
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::component::Disableable;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Div, IntoElement, ParentElement, RenderOnce, SharedString, Stateful, Window, accesskit,
    div, px,
};
use std::fmt;
use std::rc::Rc;

/// Toast width range: wide enough for a short sentence, narrow enough to stay a toast.
const TOAST_MIN_W: gpui_kit::Pixels = px(220.);
const TOAST_MAX_W: gpui_kit::Pixels = px(360.);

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
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            items,
            close_label,
            theme,
            on_dismiss,
        } = self;
        gpui_kit::deferred(
            div()
                .id("toast-overlay")
                .absolute()
                .bottom_4()
                .inset_e(metrics::SPACE_16, cx)
                .flex()
                .flex_col()
                .gap_2()
                .test_support()
                .children(items.into_iter().rev().take(3).rev().map(|toast| {
                    let tone = match toast.tone {
                        ToastTone::Ok => theme.ok,
                        ToastTone::Warn => theme.warn,
                        ToastTone::Err => theme.err,
                        ToastTone::Info => theme.fg_2,
                    };
                    let id = toast.id;
                    let dismiss = Rc::clone(&on_dismiss);
                    div()
                        .id(SharedString::from(format!("toast-{id}")))
                        .role(gpui_kit::Role::Status)
                        .occlude()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .min_w(TOAST_MIN_W)
                        .max_w(TOAST_MAX_W)
                        .rounded(px(theme.radius_lg))
                        .bg(theme.bg_elev)
                        .border_1()
                        .border_color(theme.border_strong)
                        .shadow(crate::theme::mono_popover_shadow(&theme))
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
                        .test_support()
                })),
        )
        .with_priority(20)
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
    use rv_core::{Locale, ThemePreference};
    use std::cell::Cell;

    #[gpui_kit::test]
    fn toast_stack_shows_last_three_and_respects_disabled_action(cx: &mut TestAppContext) {
        struct ToastHarness {
            actions: Rc<Cell<u32>>,
            dismissed: Rc<Cell<Option<u64>>>,
        }

        impl Render for ToastHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let items = (1..=4)
                    .map(|id| ToastItem {
                        id,
                        message: format!("Message {id}").into(),
                        tone: ToastTone::Info,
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
                let theme = MonoTheme::resolve(ThemePreference::Dark, true);
                div().relative().size_full().child(ToastStack::new(
                    items,
                    "Close".into(),
                    theme,
                    move |id, _, _| dismissed.set(Some(id)),
                ))
            }
        }

        let actions = Rc::new(Cell::new(0));
        let dismissed = Rc::new(Cell::new(None));
        let (window, _) = cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(ThemePreference::Dark, Locale::EnUs, true, cx);
            gpui_kit::open_window(Default::default(), cx, |_, cx| {
                cx.new(|_| ToastHarness {
                    actions: Rc::clone(&actions),
                    dismissed: Rc::clone(&dismissed),
                })
            })
            .expect("open toast window")
        });

        cx.update_window(window, |_, window, cx| {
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
}
