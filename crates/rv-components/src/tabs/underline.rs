//! [`UnderlineTabs`] / [`UnderlineTab`]: 4th-level detail view horizontal underline tabs
//! with `SlidingIndicator` (`2px` vermilion bar), [`TabsActivationMode`], `TypeaheadBuffer`,
//! and deterministic Frame-1 roving `tab_stop`.

use std::rc::Rc;

use gpui_kit::base::{
    A11yDisabledExt as _, ElementExt as _, LogicalStyledExt as _, StyledExt as _,
    TestSupportExt as _, TestTextExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ElementId, FocusHandle, FontWeight, IntoElement, Pixels, RenderOnce, Role, SharedString,
    StyleRefinement, Styled, Window, accesskit, div, px,
};

use super::TabsActivationMode;
use super::{TabOrientation, handle_tab_list_key_down, roving_tab_index, sync_tab_focus_handles};
use rv_ui_kit::elevation::FOCUS_VISIBLE_RING_PX;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::interaction::{SlidingIndicator, TypeaheadBuffer};
use rv_ui_kit::theme::{MonoTheme, metrics};

const INDICATOR_H: Pixels = px(2.);

type UnderlineSelectCallback = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// One horizontal tab inside [`UnderlineTabs`].
pub struct UnderlineTab {
    id: ElementId,
    label: SharedString,
    aria_label: Option<SharedString>,
    icon: Option<IconName>,
    disabled: bool,
    focus_handle: Option<FocusHandle>,
}

impl_debug_non_exhaustive!(UnderlineTab, id, label);

impl UnderlineTab {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            aria_label: None,
            icon: None,
            disabled: false,
            focus_handle: None,
        }
    }

    builder_setters! {
        opt_into aria_label: SharedString;
        opt icon: IconName;
        disabled: bool;
        opt focus_handle: FocusHandle;
    }
}

/// Horizontal underline tab bar (`Role::TabList` / `Role::Tab`) for 4th-level detail views
/// (`Overview / Models`, `Connection / Tools & Permissions`, etc.).
#[derive(IntoElement)]
pub struct UnderlineTabs {
    id: ElementId,
    aria_label: Option<SharedString>,
    tabs: Vec<UnderlineTab>,
    selected_index: Option<usize>,
    activation_mode: TabsActivationMode,
    theme: MonoTheme,
    style: StyleRefinement,
    on_select: Option<UnderlineSelectCallback>,
}

impl_debug_non_exhaustive!(UnderlineTabs, id);

impl UnderlineTabs {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            aria_label: None,
            tabs: Vec::new(),
            selected_index: None,
            activation_mode: TabsActivationMode::Manual,
            theme,
            style: StyleRefinement::default(),
            on_select: None,
        }
    }

    builder_setters! {
        opt_into_as accessibility_label -> aria_label: SharedString;
        opt selected_index: usize;
        activation_mode: TabsActivationMode;
        opt_rc on_select: (usize, &mut Window, &mut App);
    }

    pub fn tab(mut self, tab: UnderlineTab) -> Self {
        self.tabs.push(tab);
        self
    }

    pub fn tabs(mut self, tabs: impl IntoIterator<Item = UnderlineTab>) -> Self {
        self.tabs.extend(tabs);
        self
    }
}

impl_styled!(UnderlineTabs);

impl RenderOnce for UnderlineTabs {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let count = self.tabs.len();
        let disabled: Vec<bool> = self.tabs.iter().map(|t| t.disabled).collect();
        let labels: Vec<SharedString> = self
            .tabs
            .iter()
            .map(|t| {
                if !t.label.is_empty() {
                    t.label.clone()
                } else {
                    t.aria_label.clone().unwrap_or_default()
                }
            })
            .collect();
        let overrides: Vec<Option<FocusHandle>> =
            self.tabs.iter().map(|t| t.focus_handle.clone()).collect();
        let handles = sync_tab_focus_handles(
            self.id.clone(),
            "underline-tab-focuses",
            count,
            &overrides,
            window,
            cx,
        );
        let roving_ix = roving_tab_index(&handles, self.selected_index, &disabled, window);
        let selected_enabled = self
            .selected_index
            .filter(|&ix| ix < count && !disabled[ix]);

        let cache =
            SlidingIndicator::use_cache((self.id.clone(), "underline-indicator"), window, cx);
        let sample = SlidingIndicator::sample(
            (self.id.clone(), "underline-indicator"),
            &cache,
            selected_enabled,
            count,
            window,
            cx,
        );
        let paint_static = sample.use_static;

        let mut inner = div()
            .relative()
            .w_full()
            .flex()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_16)
            .on_prepaint(SlidingIndicator::container_prepaint(
                Rc::clone(&cache),
                count,
                window,
                cx,
            ));

        for (ix, tab) in self.tabs.into_iter().enumerate() {
            let selected = self.selected_index == Some(ix);
            let is_disabled = tab.disabled;
            let on_select = self.on_select.clone();
            let aria = tab.aria_label.unwrap_or_else(|| tab.label.clone());

            let mut item = div()
                .id(tab.id)
                .test_support()
                .track_focus(&handles[ix])
                .tab_stop(!is_disabled && roving_ix == Some(ix))
                .role(Role::Tab)
                .aria_label(aria)
                .aria_selected(selected)
                .relative()
                .h(metrics::CONTROL_H_LG)
                .px(metrics::SPACE_4)
                .flex()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_6)
                .rounded(metrics::RADIUS_XS)
                .text_size(metrics::FONT_SIZE_SM)
                .font_weight(FontWeight::MEDIUM)
                .text_color(if is_disabled {
                    theme.fg_3
                } else if selected {
                    theme.fg
                } else {
                    theme.fg_2
                })
                .when(!is_disabled && !selected, move |el| {
                    el.hover(move |s| s.text_color(theme.fg))
                })
                .when(!is_disabled, |el| {
                    let handle = handles[ix].clone();
                    el.cursor_pointer().on_click(move |_, window, cx| {
                        handle.focus(window, cx);
                        if let Some(handler) = &on_select {
                            handler(ix, window, cx);
                        }
                    })
                })
                .when(is_disabled, |el| el.cursor_default().opacity(0.5))
                .border(FOCUS_VISIBLE_RING_PX)
                .border_color(gpui_kit::transparent_black())
                .focus_visible(move |s| s.border_color(theme.focus));

            if let Some(icon) = tab.icon {
                item = item.child(Icon::new(icon).small().text_color(if selected {
                    theme.fg
                } else {
                    theme.fg_3
                }));
            }

            item = item.child(tab.label.clone().test_text(tab.label));

            if selected && paint_static {
                item = item.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(-1.))
                        .h(INDICATOR_H)
                        .bg(theme.accent),
                );
            }

            inner = inner.child(
                div()
                    .flex_shrink_0()
                    .on_prepaint(SlidingIndicator::item_prepaint(Rc::clone(&cache), ix))
                    .child(item.a11y_disabled(is_disabled)),
            );
        }

        if let Some(b) = sample.bounds {
            inner = inner.child(
                div()
                    .id((self.id.clone(), "indicator"))
                    .test_support()
                    .absolute()
                    .left(b.origin.x)
                    .bottom(px(-1.))
                    .w(b.size.width)
                    .h(INDICATOR_H)
                    .bg(theme.accent),
            );
        }

        let typeahead =
            window.use_keyed_state((self.id.clone(), "underline-typeahead"), cx, |_, _| {
                TypeaheadBuffer::new()
            });
        let activation_mode = self.activation_mode;
        let on_select = self.on_select;
        let bar = div()
            .id((self.id.clone(), "underline-tabs"))
            .test_support()
            .role(Role::TabList)
            .aria_orientation(accesskit::Orientation::Horizontal)
            .when_some(self.aria_label.clone(), |el, label| el.aria_label(label))
            .w_full()
            .border_b_1()
            .border_color(theme.border)
            .on_key_down(move |event, window, cx| {
                handle_tab_list_key_down(
                    event,
                    TabOrientation::Horizontal,
                    activation_mode,
                    &handles,
                    &disabled,
                    &labels,
                    Some(&typeahead),
                    on_select.as_ref(),
                    None,
                    window,
                    cx,
                );
            })
            .child(inner);

        div()
            .id(self.id)
            .test_support()
            .w_full()
            .when_some(self.aria_label, |el, label| el.aria_label(label))
            .refine_style(&self.style)
            .child(bar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Context, Render, Role, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;

    struct UnderlineHarness {
        selected: usize,
        theme: MonoTheme,
    }

    impl Render for UnderlineHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = cx.entity();
            div().size_full().p_4().child(
                UnderlineTabs::new("detail-tabs", self.theme)
                    .accessibility_label("Provider details")
                    .selected_index(self.selected)
                    .tab(UnderlineTab::new("u-overview", "概览"))
                    .tab(UnderlineTab::new("u-models", "模型列表"))
                    .on_select(move |ix, _, cx| {
                        view.update(cx, |this, cx| {
                            this.selected = ix;
                            cx.notify();
                        });
                    }),
            )
        }
    }

    #[gpui_kit::test]
    fn underline_tabs_paint_vermilion_indicator_and_navigate_with_arrows(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::ZhHans,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(360.), px(120.))),
            |_, cx| cx.new(|_| UnderlineHarness { selected: 0, theme }),
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window
                    .within("detail-tabs")
                    .find_all_by_role(Role::Tab)
                    .len(),
                2
            );
            assert_eq!(window.find("u-overview").selected(), Some(true));
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|q| q.background.as_solid() == Some(theme.accent)),
                "active UnderlineTab must paint its 2px vermilion indicator"
            );

            window.click("u-models", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).selected, 1);
            assert_eq!(window.find("u-models").selected(), Some(true));

            window.press("left", cx);
            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).selected, 0);
        })
        .expect("verify UnderlineTabs");
    }

    #[gpui_kit::test]
    fn underline_tabs_support_automatic_mode_typeahead_and_sliding_indicator(
        cx: &mut TestAppContext,
    ) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(false);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        struct AutoHarness {
            selected: usize,
            theme: MonoTheme,
        }
        impl Render for AutoHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let view = cx.entity();
                div().size_full().p_4().child(
                    UnderlineTabs::new("auto-underline", self.theme)
                        .activation_mode(TabsActivationMode::Automatic)
                        .selected_index(self.selected)
                        .tab(UnderlineTab::new("u-a", "Alpha"))
                        .tab(UnderlineTab::new("u-b", "Beta"))
                        .tab(UnderlineTab::new("u-c", "Gamma"))
                        .on_select(move |ix, _, cx| {
                            view.update(cx, |this, cx| {
                                this.selected = ix;
                                cx.notify();
                            });
                        }),
                )
            }
        }
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(360.), px(120.))),
            |_, cx| cx.new(|_| AutoHarness { selected: 0, theme }),
        );

        cx.update_window(window, |_, window, cx| {
            let _ = window.simulate_next_frame(cx);
            window.render_frame(cx);
            window.click("u-a", cx);
            window.press("right", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).selected, 1);

            window.input("g", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).selected, 2);
            assert_eq!(window.find("u-c").focused(), Some(true));
        })
        .unwrap();

        cx.executor()
            .advance_clock(std::time::Duration::from_millis(80));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let ind = window
                .find((ElementId::from("auto-underline"), "indicator"))
                .bounds();
            let b_b = window.find("u-b").bounds();
            let b_c = window.find("u-c").bounds();
            assert!(ind.origin.x > b_b.origin.x && ind.origin.x < b_c.origin.x);
        })
        .unwrap();
    }
}
