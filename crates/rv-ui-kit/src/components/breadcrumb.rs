//! [`MonoBreadcrumb`]: a `Section > Item` trail with keyboard-reachable ancestors.
//!
//! `gpui_kit::component::breadcrumb::Breadcrumb` cannot express two required behaviours, so
//! this Layer-2 wrapper keeps the trail hand-built:
//!
//! - **Stable ids**: `Breadcrumb::render` overwrites every item id with its index, so tests
//!   and scripts could no longer address `settings-breadcrumb-root` by name.
//! - **Keyboard access**: `BreadcrumbItem` is a clickable `div` without a focus handle, so a
//!   clickable ancestor is unreachable with Tab. Here every clickable crumb is a focus-ringed
//!   headless [`MonoButton`] and only the current leaf is plain text.
//!
//! Separators are direction-aware chevrons (pointing toward the end edge), like gpui-kit's.

use super::MonoButton;
use crate::theme::MonoTheme;
use crate::theme::metrics;
use gpui_kit::assets::IconName;
use gpui_kit::base::{LayoutDirection, LogicalStyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement, RenderOnce, SharedString, Styled,
    Window, div, px,
};
use std::rc::Rc;

type CrumbClick = Rc<dyn Fn(&mut Window, &mut App)>;

/// One segment of a [`MonoBreadcrumb`]. A crumb with [`Crumb::on_click`] is a button;
/// the last crumb (the current location) usually has none.
pub struct Crumb {
    id: SharedString,
    label: SharedString,
    item_id: Option<SharedString>,
    on_click: Option<CrumbClick>,
}

impl std::fmt::Debug for Crumb {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Crumb")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Crumb {
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            item_id: None,
            on_click: None,
        }
    }

    /// Id of the inner text node (defaults to `breadcrumb-item`).
    pub fn item_id(mut self, item_id: impl Into<SharedString>) -> Self {
        self.item_id = Some(item_id.into());
        self
    }

    /// Make the crumb a button that navigates back to this level.
    pub fn on_click(mut self, on_click: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(on_click));
        self
    }
}

/// Breadcrumb trail. See the [module docs](self).
///
/// `gpui_kit 0.11.0`'s `Breadcrumb` rewrites item ids to their index and renders every
/// ancestor as a clickable `div` with no focus handle, so the trail could not keep stable
/// ids or reach ancestors with Tab; `MonoBreadcrumb` keeps both.
#[derive(Debug, IntoElement)]
pub struct MonoBreadcrumb {
    id: SharedString,
    label: SharedString,
    crumbs: Vec<Crumb>,
    rtl: bool,
    theme: MonoTheme,
}

impl MonoBreadcrumb {
    /// `label` names the whole trail for assistive technology.
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            crumbs: Vec::new(),
            rtl: false,
            theme,
        }
    }

    pub fn crumbs(mut self, crumbs: impl IntoIterator<Item = Crumb>) -> Self {
        self.crumbs.extend(crumbs);
        self
    }

    /// Force right-to-left separators even when the global layout direction is LTR
    /// (for a window whose content follows another locale).
    pub fn rtl(mut self, rtl: bool) -> Self {
        self.rtl = rtl;
        self
    }
}

impl RenderOnce for MonoBreadcrumb {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let separator = if self.rtl || LayoutDirection::global(cx).is_rtl() {
            IconName::ChevronLeft
        } else {
            IconName::ChevronRight
        };
        let mut children: Vec<AnyElement> = Vec::with_capacity(self.crumbs.len() * 2);
        for (index, crumb) in self.crumbs.into_iter().enumerate() {
            if index > 0 {
                children.push(
                    Icon::new(separator)
                        .size(metrics::ICON_SIZE_SM)
                        .text_color(theme.fg_3)
                        .into_any_element(),
                );
            }
            let item = div()
                .id(crumb
                    .item_id
                    .unwrap_or_else(|| SharedString::new_static("breadcrumb-item")))
                .test_support()
                .aria_label(crumb.label.clone())
                .child(crumb.label.clone().test_text(crumb.label.clone()));
            children.push(match crumb.on_click {
                Some(on_click) => {
                    let focus_ring = crate::elevation::focus_ring_shadows(&theme, theme.bg);
                    MonoButton::bare(crumb.id)
                        .focus_ring()
                        .build_base(&theme)
                        .accessibility_label(crumb.label)
                        .px_1p5()
                        .h(metrics::CONTROL_H_SM)
                        .flex()
                        .items_center()
                        .rounded(metrics::RADIUS_SM)
                        .text_size(metrics::FONT_SIZE_MD)
                        .text_color(theme.fg_2)
                        .hover(move |style| style.bg(theme.bg_hover).text_color(theme.fg))
                        .focus_visible(move |style| {
                            style.border_color(theme.focus).shadow(focus_ring)
                        })
                        .on_click(move |_, window, cx| on_click(window, cx))
                        .child(item)
                        .into_any_element()
                }
                None => div()
                    .id(crumb.id)
                    .test_support()
                    .aria_label(crumb.label)
                    .px_1p5()
                    .h(metrics::CONTROL_H_SM)
                    .flex()
                    .items_center()
                    .text_size(metrics::FONT_SIZE_MD)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.fg)
                    .child(item)
                    .into_any_element(),
            });
        }
        div()
            .id(self.id)
            .test_support()
            .aria_label(self.label)
            .flex_row_dir(cx)
            .items_center()
            .gap_1()
            .min_w(px(0.))
            .children(children)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, Context, Render, Role, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use std::cell::Cell;

    struct CrumbHarness {
        clicks: Rc<Cell<usize>>,
        theme: MonoTheme,
    }

    impl Render for CrumbHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks = Rc::clone(&self.clicks);
            div().size_full().p_4().child(
                MonoBreadcrumb::new("crumbs", "Location", self.theme).crumbs([
                    Crumb::new("crumb-root", "Settings")
                        .on_click(move |_, _| clicks.set(clicks.get() + 1)),
                    Crumb::new("crumb-leaf", "Skills").item_id("crumb-leaf-text"),
                ]),
            )
        }
    }

    fn open(cx: &mut TestAppContext, locale: Locale) -> (AnyWindowHandle, Rc<Cell<usize>>) {
        let clicks = Rc::new(Cell::new(0));
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Light, false);
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Light,
                locale,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) =
            crate::test_support::open_test_window(cx, Some(size(px(360.), px(120.))), |_, cx| {
                cx.new(|_| CrumbHarness {
                    clicks: Rc::clone(&clicks),
                    theme,
                })
            });
        (window, clicks)
    }

    #[gpui_kit::test]
    fn ancestors_are_keyboard_buttons_with_stable_ids_and_the_leaf_is_text(
        cx: &mut TestAppContext,
    ) {
        let (window, clicks) = open(cx, Locale::EnUs);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("crumbs").label(), Some("Location"));
            let root = window.find("crumb-root");
            assert_eq!(root.role(), Some(Role::Button));
            assert_eq!(root.label(), Some("Settings"));
            let leaf = window.find("crumb-leaf");
            assert_ne!(leaf.role(), Some(Role::Button));
            assert_eq!(window.find("crumb-leaf-text").label(), Some("Skills"));
            assert!(root.bounds().right() < leaf.bounds().left(), "LTR order");
            for text in ["Settings", "Skills"] {
                assert!(texts(window).iter().any(|t| t.text() == text), "{text}");
            }
            window.press("tab", cx);
            assert_eq!(window.find("crumb-root").focused(), Some(true));
            window.press("enter", cx);
            assert_eq!(clicks.get(), 1);
            window.click("crumb-root", cx);
            assert_eq!(clicks.get(), 2);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn trail_runs_right_to_left_in_rtl(cx: &mut TestAppContext) {
        let (window, _) = open(cx, Locale::Ar);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let root = window.find("crumb-root").bounds();
            let leaf = window.find("crumb-leaf").bounds();
            assert!(
                leaf.right() < root.left(),
                "RTL: the root starts on the right"
            );
        })
        .unwrap();
    }
}
