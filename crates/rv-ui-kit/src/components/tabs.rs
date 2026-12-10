//! Navigation tabs that `gpui_kit::base::{Tabs, Tab}` and
//! `gpui_kit::component::tab::TabBar` cannot express, wrapped once here so business
//! modules never set `Role::TabList` / `Role::Tab` themselves.
//!
//! - [`NavTabs`]: a vertical, grouped navigation list (the settings sidebar). Base `Tab`
//!   keeps its focus handle in private keyed state, so a dialog could not return focus to
//!   the active tab after Escape, a deletion or a sub-view, nor make it the dialog's initial
//!   focus. `NavTabs` takes one caller-owned [`FocusHandle`] per tab instead, and selection
//!   follows focus (Up/Down/Home/End move and select), matching the sidebar's contract.
//! - [`tab_strip`] / [`strip_tab`]: a horizontal strip of drag-reorderable chips (worklist
//!   tabs, dock tabs). `TabBar` rewrites every child id to its index and offers no
//!   drag-reorder, cross-zone drop, track drop or inline rename, so the strip stays a plain
//!   flex row while the chip's look, focus ring and tab semantics live here. Callers attach
//!   the drag/drop and keyboard behaviour to the returned element.
//!
//! Segmented sub-tabs, which Base `Tabs` does express, are [`super::MonoSegmentedTabs`].

use super::MonoButton;
use crate::theme::MonoTheme;
use crate::theme::metrics;
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, ObservedElement, TestSupportExt, TestTextExt};
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Div, ElementId, FocusHandle, FontWeight, IntoElement, ParentElement,
    RenderOnce, Role, SharedString, Stateful, Styled, Window, accesskit, div, px,
};
use std::rc::Rc;

mod horizontal;
pub use horizontal::{HorizontalTabStrip, HorizontalTabStripState};

type SelectHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;
/// The rendered tab-list element (wrapped by `test_support` in test builds).
pub type TabListElement = ObservedElement<Stateful<Div>>;
type ListRefinement = Box<dyn FnOnce(TabListElement) -> TabListElement>;

/// One tab of a [`NavTabs`] list.
#[derive(Debug)]
pub struct NavTab {
    id: SharedString,
    label: SharedString,
    icon: Option<IconName>,
    focus: FocusHandle,
}

impl NavTab {
    /// `id` is both the element id and the accesskit id a tab panel can be labelled by.
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        focus: &FocusHandle,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            focus: focus.clone(),
        }
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }
}

enum NavEntry {
    Group(SharedString),
    Tab(NavTab),
}

/// Vertical navigation tab list with group headings. See the [module docs](self).
///
/// `gpui_kit 0.13.0`'s Base `Tab` keeps its focus handle in private keyed state and uses manual
/// activation, so callers cannot restore focus to the active tab or hand it to a dialog as initial
/// focus; `NavTabs` takes one caller-owned [`FocusHandle`] per tab and moves selection with focus
/// instead.
#[derive(IntoElement)]
pub struct NavTabs {
    id: ElementId,
    label: SharedString,
    entries: Vec<NavEntry>,
    selected: Option<usize>,
    on_select: Option<SelectHandler>,
    refine_list: Option<ListRefinement>,
    theme: MonoTheme,
}

impl std::fmt::Debug for NavTabs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NavTabs")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl NavTabs {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            entries: Vec::new(),
            selected: None,
            on_select: None,
            refine_list: None,
            theme,
        }
    }

    /// Non-interactive heading before the following tabs.
    pub fn group(mut self, label: impl Into<SharedString>) -> Self {
        self.entries.push(NavEntry::Group(label.into()));
        self
    }

    pub fn tab(mut self, tab: NavTab) -> Self {
        self.entries.push(NavEntry::Tab(tab));
        self
    }

    pub fn tabs(mut self, tabs: impl IntoIterator<Item = NavTab>) -> Self {
        self.entries.extend(tabs.into_iter().map(NavEntry::Tab));
        self
    }

    /// Index of the selected tab, counting tabs only (headings excluded).
    pub fn selected_index(mut self, index: usize) -> Self {
        self.selected = Some(index);
        self
    }

    /// Called with the tab index on click, Enter/Space, and arrow-key navigation.
    pub fn on_select(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }

    /// Final adjustments to the `Role::TabList` element, such as accessibility annotations
    /// that need the rendered list node.
    pub fn refine_list(
        mut self,
        refine: impl FnOnce(TabListElement) -> TabListElement + 'static,
    ) -> Self {
        self.refine_list = Some(Box::new(refine));
        self
    }

    fn group_label(label: SharedString, theme: &MonoTheme) -> AnyElement {
        div()
            .px(metrics::SPACE_10)
            .pt_2()
            .pb_0p5()
            .text_size(metrics::FONT_SIZE_XS)
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.fg_3)
            .child(label.clone().test_text(label))
            .into_any_element()
    }

    fn tab_element(
        tab: NavTab,
        index: usize,
        active: bool,
        on_select: Option<SelectHandler>,
        theme: &MonoTheme,
        cx: &App,
    ) -> AnyElement {
        let theme = *theme;
        let focus_ring = crate::elevation::focus_ring_shadows(&theme, theme.bg_chrome);
        MonoButton::bare(tab.id.clone())
            .build_base(&theme)
            .track_focus(&tab.focus)
            .tab_stop(active)
            .role(Role::Tab)
            .accessibility_id(tab.id)
            .h(metrics::CONTROL_H_LG)
            .px(metrics::SPACE_10)
            .justify_start()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_10)
            .rounded(metrics::RADIUS_MD)
            .border_1()
            .border_color(if active {
                theme.tab_active_border
            } else {
                gpui_kit::transparent_black()
            })
            .focus_visible(move |style| style.border_color(theme.focus).shadow(focus_ring))
            .bg(if active {
                theme.tab_active_bg
            } else {
                gpui_kit::transparent_black()
            })
            .text_color(if active { theme.fg } else { theme.fg_2 })
            .when(!active, |this| {
                this.hover(move |style| style.bg(theme.tab_hover_bg).text_color(theme.fg))
            })
            .text_size(metrics::FONT_SIZE_MD)
            .font_weight(FontWeight::MEDIUM)
            .accessibility_label(tab.label.clone())
            .aria_selected(active)
            .when_some(on_select, |this, on_select| {
                this.on_click(move |_, window, cx| on_select(index, window, cx))
            })
            .when_some(tab.icon, |this, icon| {
                this.child(Icon::new(icon).size(metrics::ICON_SIZE_LG))
            })
            .child(
                div()
                    .flex_1()
                    .text_start(cx)
                    .child(tab.label.clone().test_text(tab.label)),
            )
            .into_any_element()
    }
}

impl RenderOnce for NavTabs {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let focus: Vec<FocusHandle> = self
            .entries
            .iter()
            .filter_map(|entry| match entry {
                NavEntry::Tab(tab) => Some(tab.focus.clone()),
                NavEntry::Group(_) => None,
            })
            .collect();
        let mut index = 0;
        let mut children = Vec::with_capacity(self.entries.len());
        for entry in self.entries {
            children.push(match entry {
                NavEntry::Group(label) => Self::group_label(label, &theme),
                NavEntry::Tab(tab) => {
                    let active = self.selected == Some(index);
                    let element =
                        Self::tab_element(tab, index, active, self.on_select.clone(), &theme, cx);
                    index += 1;
                    element
                }
            });
        }
        let on_select = self.on_select;
        let list = div()
            .id(self.id)
            .role(Role::TabList)
            .aria_orientation(accesskit::Orientation::Vertical)
            .aria_label(self.label)
            .flex_1()
            .flex()
            .flex_col()
            .gap_1()
            .overflow_y_scroll()
            .on_key_down(move |event, window, cx| {
                if event.keystroke.modifiers.modified() || focus.is_empty() {
                    return;
                }
                let Some(current) = focus.iter().position(|handle| handle.is_focused(window))
                else {
                    return;
                };
                let last = focus.len() - 1;
                let next = match event.keystroke.key.as_str() {
                    "up" => current.checked_sub(1).unwrap_or(last),
                    "down" => (current + 1) % focus.len(),
                    "home" => 0,
                    "end" => last,
                    _ => return,
                };
                if let Some(on_select) = &on_select {
                    on_select(next, window, cx);
                }
                focus[next].focus(window, cx);
                cx.stop_propagation();
            })
            .children(children)
            .test_support();
        match self.refine_list {
            Some(refine) => refine(list),
            None => list,
        }
    }
}

/// `Role::TabList` row hosting [`strip_tab`] chips. See the [module docs](self).
///
/// `gpui_kit 0.13.0`'s `TabBar` rewrites every child id to its index and offers no drag
/// reorder, cross-zone drop or inline rename, so the strip stays a plain flex row while the
/// chip chrome, focus ring and tab semantics live in [`strip_tab`].
pub fn tab_strip(id: impl Into<ElementId>, label: Option<SharedString>) -> TabListElement {
    div()
        .id(id)
        .test_support()
        .role(Role::TabList)
        .when_some(label, |this, label| this.aria_label(label))
}

/// Shared chrome for a horizontal tab viewport and adjacent trailing actions.
pub fn tab_strip_bar(
    id: impl Into<ElementId>,
    theme: &MonoTheme,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    div()
        .id(id)
        .test_support()
        .h(px(rv_core::TABS_BAR_HEIGHT as f32))
        .bg(theme.bg_chrome)
        .border_b(px(1.))
        .border_color(theme.border)
        .flex_row_dir(cx)
        .items_center()
}

/// A trailing close affordance that never contributes to the chip's flex width.
pub fn strip_tab_overlay_close(
    group: SharedString,
    selected: bool,
    focused: bool,
    theme: &MonoTheme,
    cx: &App,
    close_btn: gpui_kit::base::Button,
) -> AnyElement {
    const OVERLAY_FADE_W: gpui_kit::Rems = gpui_kit::rems(10. / rv_core::REM_BASE_PX);
    let rtl = gpui_kit::base::LayoutDirection::global(cx).is_rtl();
    let backdrop = if selected {
        theme.tab_active_bg
    } else if focused {
        theme.bg_chrome
    } else {
        theme.tab_hover_bg
    };
    let hover_backdrop = if selected {
        theme.tab_active_bg
    } else {
        theme.tab_hover_bg
    };
    let fade = move |color: gpui_kit::Hsla| {
        gpui_kit::linear_gradient(
            if rtl { 90. } else { 270. },
            gpui_kit::linear_color_stop(color, 0.),
            gpui_kit::linear_color_stop(color.opacity(0.), 1.),
        )
    };
    let hover = theme.surface_button_hover;
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .when(rtl, |this| this.left_0().flex_row_reverse())
        .when(!rtl, |this| this.right_0())
        .w(OVERLAY_FADE_W + metrics::CONTROL_H_XS)
        .flex()
        .items_center()
        .opacity(if focused { 1. } else { 0. })
        .group_hover(group.clone(), |style| style.opacity(1.))
        .child(
            div()
                .h_full()
                .w(OVERLAY_FADE_W)
                .flex_shrink_0()
                .bg(fade(backdrop))
                .group_hover(group.clone(), move |style| style.bg(fade(hover_backdrop))),
        )
        .child(
            div()
                .h_full()
                .w(metrics::CONTROL_H_XS)
                .flex_shrink_0()
                .flex()
                .items_center()
                .bg(backdrop)
                .group_hover(group, move |style| style.bg(hover_backdrop))
                .child(
                    close_btn
                        .w(metrics::CONTROL_H_XS)
                        .h(metrics::CONTROL_H_XS)
                        .hover(move |style| style.bg(hover)),
                ),
        )
        .into_any_element()
}

/// One chip of a [`tab_strip`]: tab height, selected/hover palette and type, plus — when it
/// has a `focus` handle — `Role::Tab`, `aria-selected`, keyboard focus and the focus ring.
/// A chip without a focus handle (for example while it hosts a rename field) is inert.
pub fn strip_tab(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    focus: Option<&FocusHandle>,
    theme: &MonoTheme,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    let theme = *theme;
    let focus_ring = crate::elevation::focus_ring_shadows(&theme, theme.bg_chrome);
    div()
        .id(id)
        .test_support()
        .relative()
        .overflow_hidden()
        .h(metrics::CONTROL_H_TAB)
        .flex_row_dir(cx)
        .items_center()
        .gap_1()
        .rounded(metrics::RADIUS_SM)
        .border_1()
        .border_color(if selected {
            theme.tab_active_border
        } else {
            gpui_kit::transparent_black()
        })
        .bg(if selected {
            theme.tab_active_bg
        } else {
            gpui_kit::transparent_black()
        })
        .text_color(if selected { theme.fg } else { theme.fg_2 })
        .text_size(metrics::FONT_SIZE_SM)
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .aria_label(label.into())
        .when_some(focus, |this, focus| {
            this.role(Role::Tab)
                .aria_selected(selected)
                .track_focus(focus)
                .focus_visible(move |style| style.border_color(theme.focus).shadow(focus_ring))
                .when(!selected, |this| {
                    this.hover(move |style| style.bg(theme.tab_hover_bg).text_color(theme.fg))
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, Context, Render, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use std::cell::RefCell;

    struct NavHarness {
        selected: usize,
        focus: [FocusHandle; 3],
        strip_focus: FocusHandle,
        selections: Rc<RefCell<Vec<usize>>>,
        theme: MonoTheme,
    }

    impl Render for NavHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = cx.entity();
            let selections = Rc::clone(&self.selections);
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    div().h(px(160.)).flex().child(
                        NavTabs::new("nav", "Sections", self.theme)
                            .group("Preferences")
                            .tab(
                                NavTab::new("nav-a", "Alpha", &self.focus[0])
                                    .icon(IconName::Settings),
                            )
                            .tab(NavTab::new("nav-b", "Beta", &self.focus[1]))
                            .group("Extensions")
                            .tab(NavTab::new("nav-c", "Gamma", &self.focus[2]))
                            .selected_index(self.selected)
                            .on_select(move |index, _, cx| {
                                selections.borrow_mut().push(index);
                                view.update(cx, |view, cx| {
                                    view.selected = index;
                                    cx.notify();
                                });
                            }),
                    ),
                )
                .child(
                    tab_strip("strip", Some("Open documents".into()))
                        .flex()
                        .child(strip_tab(
                            "strip-a",
                            "Doc A",
                            true,
                            Some(&self.strip_focus),
                            &self.theme,
                            cx,
                        ))
                        .child(strip_tab("strip-b", "Doc B", false, None, &self.theme, cx)),
                )
        }
    }

    fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Rc<RefCell<Vec<usize>>>) {
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        let selections = Rc::new(RefCell::new(Vec::new()));
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) =
            crate::test_support::open_test_window(cx, Some(size(px(320.), px(240.))), |_, cx| {
                cx.new(|cx| NavHarness {
                    selected: 0,
                    focus: std::array::from_fn(|_| cx.focus_handle()),
                    strip_focus: cx.focus_handle(),
                    selections: Rc::clone(&selections),
                    theme,
                })
            });
        (window, selections)
    }

    #[gpui_kit::test]
    fn nav_tabs_select_with_arrows_home_end_and_wrap_while_moving_focus(cx: &mut TestAppContext) {
        let (window, selections) = open(cx);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("nav").role(), Some(Role::TabList));
            assert_eq!(window.find("nav").label(), Some("Sections"));
            assert_eq!(window.within("nav").find_all_by_role(Role::Tab).len(), 3);
            assert_eq!(window.find("nav-a").selected(), Some(true));
            assert_eq!(window.find("nav-b").selected(), Some(false));
            assert_eq!(window.find("nav-c").label(), Some("Gamma"));
            assert!(texts(window).iter().any(|t| t.text() == "Extensions"));
            window.press("tab", cx);
            assert_eq!(
                window.find("nav-a").focused(),
                Some(true),
                "selected tab is the stop"
            );
        })
        .unwrap();
        for (key, expect) in [
            ("down", "nav-b"),
            ("down", "nav-c"),
            ("down", "nav-a"),
            ("up", "nav-c"),
            ("home", "nav-a"),
            ("end", "nav-c"),
        ] {
            cx.update_window(window, |_, window, cx| {
                window.press(key, cx);
                window.render_frame(cx);
                assert_eq!(
                    window.find(expect).focused(),
                    Some(true),
                    "{key} → {expect}"
                );
                assert_eq!(window.find(expect).selected(), Some(true), "{key} selects");
            })
            .unwrap();
        }
        assert_eq!(*selections.borrow(), [1, 2, 0, 2, 0, 2]);
        cx.update_window(window, |_, window, cx| {
            window.click("nav-b", cx);
            window.render_frame(cx);
            assert_eq!(window.find("nav-b").selected(), Some(true));
        })
        .unwrap();
        assert_eq!(selections.borrow().last(), Some(&1));
    }

    #[gpui_kit::test]
    fn strip_tabs_are_tabs_only_while_focusable(cx: &mut TestAppContext) {
        let (window, _) = open(cx);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("strip").role(), Some(Role::TabList));
            assert_eq!(window.find("strip").label(), Some("Open documents"));
            let live = window.find("strip-a");
            assert_eq!(live.role(), Some(Role::Tab));
            assert_eq!(live.selected(), Some(true));
            assert_eq!(live.label(), Some("Doc A"));
            assert_eq!(
                live.bounds().size.height,
                metrics::CONTROL_H_TAB.to_pixels(window.rem_size())
            );
            let inert = window.find("strip-b");
            assert_ne!(
                inert.role(),
                Some(Role::Tab),
                "a chip hosting an editor is not a tab"
            );
            assert_eq!(inert.label(), Some("Doc B"));
        })
        .unwrap();
    }
}
