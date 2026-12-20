use std::f32::consts::FRAC_PI_2;
use std::rc::Rc;

use gpui_kit::base::{
    Collapsible as BaseCollapsible, LogicalStyledExt as _, TestSupportExt as _, TestTextExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, FocusHandle, FontWeight, IntoElement, MouseButton, ParentElement,
    Pixels, Rems, RenderOnce, Role, SharedString, Styled, Transformation, Window, div, px, radians,
    rems,
};

use super::super::button::{MonoButton, MonoButtonVariant};
use super::super::surface_card::SurfaceCard;
use rv_ui_kit::cdk::accordion::AccordionState;
use rv_ui_kit::cdk::bidi::Direction;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, metrics};

const HAIRLINE_PX: Pixels = px(1.);
const FOCUS_INSET_Y_PX: Pixels = px(2.);
const COLLAPSIBLE_HEADER_H: Rems = rems(38.0 / rv_core::REM_BASE_PX);

type ToggleCallback = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type LazyRowsBuilder = Box<dyn FnOnce(&mut Window, &mut App) -> Vec<AnyElement>>;

/// Bordered collapsible group card with focusable `MonoButton::bare` header trigger,
/// trailing batch controls (`stop_propagation`), rotating chevron, and smooth `MotionReveal`
/// body reveal (`200 ms` enter / `120 ms` exit).
#[derive(IntoElement)]
pub struct CollapsibleCard {
    id: ElementId,
    header_id: ElementId,
    title: SharedString,
    summary: Option<SharedString>,
    open: bool,
    disabled: bool,
    padded_rows: bool,
    focus_handle: Option<FocusHandle>,
    on_toggle: Option<ToggleCallback>,
    header_trailing: Vec<AnyElement>,
    rows: Vec<AnyElement>,
    lazy_rows: Option<LazyRowsBuilder>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(CollapsibleCard, id, title, open, disabled);

impl CollapsibleCard {
    pub fn new(
        id: impl Into<ElementId>,
        header_id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        open: bool,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            header_id: header_id.into(),
            title: title.into(),
            summary: None,
            open,
            disabled: false,
            padded_rows: true,
            focus_handle: None,
            on_toggle: None,
            header_trailing: Vec::new(),
            rows: Vec::new(),
            lazy_rows: None,
            theme,
        }
    }

    builder_setters! {
        opt_into summary: SharedString;
        disabled: bool;
        padded_rows: bool;
        opt_ref_clone track_focus -> focus_handle: FocusHandle;
        opt_rc on_toggle: (bool, &mut Window, &mut App);
    }

    pub fn header_trailing(mut self, el: impl IntoElement) -> Self {
        self.header_trailing.push(el.into_any_element());
        self
    }

    pub fn row(mut self, row: impl IntoElement) -> Self {
        self.rows.push(row.into_any_element());
        self
    }

    pub fn rows(mut self, rows: impl IntoIterator<Item = AnyElement>) -> Self {
        self.rows.extend(rows);
        self
    }

    /// Lazily constructs body rows only while the card is visible (`open` or animating out).
    pub fn lazy_rows(
        mut self,
        builder: impl FnOnce(&mut Window, &mut App) -> Vec<AnyElement> + 'static,
    ) -> Self {
        self.lazy_rows = Some(Box::new(builder));
        self
    }
}

impl RenderOnce for CollapsibleCard {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let open = self.open;
        let disabled = self.disabled;
        let rtl = Direction::global(cx).is_rtl();
        let acc_state = window.use_keyed_state((self.id.clone(), "cdk-accordion"), cx, |_, _| {
            AccordionState::new(format!("{:?}", self.id), true)
        });
        acc_state.update(cx, |s, _| {
            s.register_item("item", disabled);
            s.set_expanded("item", open);
        });
        let chevron_icon = if rtl {
            IconName::ChevronLeft
        } else {
            IconName::ChevronRight
        };
        let rotation = motion::sample_bool(
            (self.id.clone(), "chevron"),
            open,
            motion::transition_snap(),
            window,
            cx,
        );
        let chevron_angle = rotation * if rtl { -FRAC_PI_2 } else { FRAC_PI_2 };

        let presence = motion::sample_presence(
            (self.id.clone(), "presence"),
            open,
            motion::transition_base(),
            motion::transition_snap(),
            window,
            cx,
        );
        let animate_body = motion::should_animate(cx);
        let show_body = if animate_body {
            presence.should_render()
        } else {
            open
        };

        let mut rows = std::mem::take(&mut self.rows);
        if show_body && let Some(lazy) = self.lazy_rows.take() {
            rows.extend(lazy(window, cx));
        }
        let has_rows = !rows.is_empty();

        let title = self.title;
        let focus = self.focus_handle.unwrap_or_else(|| {
            window
                .use_keyed_state((self.id.clone(), "trigger-focus"), cx, |_, cx| {
                    cx.focus_handle()
                })
                .read(cx)
                .clone()
        });

        let mut trigger = MonoButton::bare(self.header_id)
            .variant(MonoButtonVariant::Subtle)
            .focus_ring()
            .build_base(&theme)
            .track_focus(&focus)
            .disabled(disabled)
            .flex_1()
            .min_w_0()
            .min_h(COLLAPSIBLE_HEADER_H)
            .px(metrics::SPACE_4)
            .flex_row_dir(cx)
            .items_center()
            .justify_flex_start()
            .gap(metrics::SPACE_8)
            .aria_expanded(open)
            .accessibility_label(title.clone())
            .child(
                Icon::new(chevron_icon)
                    .small()
                    .text_color(theme.fg_3)
                    .transform(Transformation::rotate(radians(chevron_angle))),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(metrics::FONT_SIZE_SM)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if disabled { theme.fg_3 } else { theme.fg })
                    .child(title.clone().test_text(title)),
            )
            .when_some(self.summary, |row, sum| {
                row.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(theme.fg_3)
                        .child(sum.clone().test_text(sum)),
                )
            });

        if !disabled && let Some(on_toggle) = self.on_toggle {
            trigger = trigger.on_click(move |_, window, cx| {
                cx.stop_propagation();
                let next = acc_state.update(cx, |s, _| s.toggle("item"));
                on_toggle(next, window, cx);
            });
        }

        let header = div()
            .w_full()
            .px(metrics::SPACE_8)
            .py(FOCUS_INSET_Y_PX)
            .bg(theme.surface_card_subtle)
            .when(show_body && has_rows, |bar| {
                bar.border_b(HAIRLINE_PX).border_color(theme.divider_subtle)
            })
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_8)
            .child(trigger)
            .when(!self.header_trailing.is_empty(), |bar| {
                bar.child(
                    div()
                        .flex_shrink_0()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_6)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .children(self.header_trailing),
                )
            });

        let mut collapsible = BaseCollapsible::new()
            .open(open)
            .w_full()
            .flex()
            .flex_col()
            .child(header);

        if show_body && has_rows {
            let count = rows.len();
            let list_id = (self.id.clone(), "list");
            let mut body = div()
                .id(list_id)
                .test_support()
                .w_full()
                .flex()
                .flex_col()
                .role(Role::List);
            if animate_body {
                body = body.opacity(presence.progress);
            }
            for (ix, row) in rows.into_iter().enumerate() {
                body = body.child(
                    div()
                        .w_full()
                        .when(self.padded_rows, |wrap| {
                            wrap.px(metrics::SPACE_12).py(metrics::SPACE_8)
                        })
                        .when(ix + 1 < count, |wrap| {
                            wrap.border_b(HAIRLINE_PX)
                                .border_color(theme.divider_subtle)
                        })
                        .child(row),
                );
            }
            collapsible = collapsible.content(body);
            if animate_body {
                collapsible = collapsible.reveal((self.id.clone(), "reveal"), presence.progress);
            }
        }

        SurfaceCard::stage(theme)
            .id(self.id)
            .rounded(metrics::RADIUS_CARD)
            .w_full()
            .overflow_hidden()
            .when(disabled, |card| card.opacity(0.65))
            .flex()
            .flex_col()
            .child(collapsible)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::Cell;
    use std::time::Duration;

    struct CollapsibleHarness {
        theme: MonoTheme,
        open: Rc<Cell<bool>>,
        disabled: bool,
        lazy_builds: Rc<Cell<usize>>,
    }

    impl Render for CollapsibleHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let open_cell = Rc::clone(&self.open);
            let lazy_builds = Rc::clone(&self.lazy_builds);
            div().size_full().p(metrics::SPACE_12).child(
                CollapsibleCard::new(
                    "cc-1",
                    "cc-1-hdr",
                    "Read-only tools",
                    self.open.get(),
                    self.theme,
                )
                .disabled(self.disabled)
                .summary("3 tools")
                .on_toggle(move |next, _, _| open_cell.set(next))
                .lazy_rows(move |_, _| {
                    lazy_builds.set(lazy_builds.get() + 1);
                    vec![
                        div()
                            .id("cc-r1")
                            .test_support()
                            .h(px(28.))
                            .child("lookup")
                            .into_any_element(),
                    ]
                }),
            )
        }
    }

    #[gpui_kit::test]
    fn collapsible_card_keyboard_enter_space_lazy_and_presence_reveal(cx: &mut TestAppContext) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(false);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Light, false);
        let open = Rc::new(Cell::new(false));
        let lazy_builds = Rc::new(Cell::new(0));
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(420.), px(260.))),
            |_, cx| {
                cx.new(|_| CollapsibleHarness {
                    theme,
                    open: Rc::clone(&open),
                    disabled: false,
                    lazy_builds: Rc::clone(&lazy_builds),
                })
            },
        );

        // Closed at start: lazy_rows is not built.
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let hdr = window.find("cc-1-hdr");
            assert_eq!(hdr.role(), Some(Role::Button));
            assert_eq!(hdr.expanded(), Some(false));
            assert!(window.try_find("cc-r1").is_none());
        })
        .unwrap();
        assert_eq!(lazy_builds.get(), 0);

        // Tab to trigger and press Enter -> toggles open.
        cx.update_window(window, |_, window, cx| {
            window.press("tab", cx);
            assert_eq!(window.find("cc-1-hdr").focused(), Some(true));
            window.press("enter", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert!(open.get());
        assert!(lazy_builds.get() > 0);

        // Mid-enter reveal (`200ms` total): partially open at 100ms.
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("cc-r1").is_some());
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(120));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("cc-1-hdr").expanded(), Some(true));
            assert!(window.find("cc-r1").visible());
            // Space toggles closed again.
            window.press("space", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert!(!open.get());

        // Still mounted during 120ms exit, then unmounts when Absent.
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("cc-r1").is_some());
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(140));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("cc-r1").is_none());
        })
        .unwrap();

        // Disabled suppresses toggle.
        cx.update(|cx| {
            entity.update(cx, |h, cx| {
                h.disabled = true;
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("cc-1-hdr").disabled(), Some(true));
        })
        .unwrap();
    }
}
