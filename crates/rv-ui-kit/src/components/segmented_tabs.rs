//! Compact segmented tabs built on `gpui_kit::base::{Tabs, Tab}`.

use super::button::MonoButtonSize;
use crate::theme::MonoTheme;
use crate::theme::metrics;
use gpui_kit::base::{LogicalStyledExt, StyledExt as _, Tab, Tabs, TestSupportExt, TestTextExt};
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ElementId, FontWeight, IntoElement, ParentElement, RenderOnce, SharedString,
    StyleRefinement, Styled, Window, div, px,
};
use std::rc::Rc;

/// A segment fills the bar minus the bar's `SPACE_2` padding and 1 px border on both sides.
const SEGMENT_INSET: gpui_kit::Pixels = px(2. * (rv_core::SPACE_2 + 1.));

type SelectCallback = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// One segment item inside [`MonoSegmentedTabs`].
pub struct MonoSegmentedTab {
    id: Option<ElementId>,
    label: SharedString,
    aria_label: Option<SharedString>,
    icon: Option<Icon>,
    disabled: bool,
}

impl std::fmt::Debug for MonoSegmentedTab {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MonoSegmentedTab")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl MonoSegmentedTab {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            id: None,
            label: label.into(),
            aria_label: None,
            icon: None,
            disabled: false,
        }
    }

    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl From<&'static str> for MonoSegmentedTab {
    fn from(label: &'static str) -> Self {
        Self::new(label)
    }
}

impl From<String> for MonoSegmentedTab {
    fn from(label: String) -> Self {
        Self::new(label)
    }
}

impl From<SharedString> for MonoSegmentedTab {
    fn from(label: SharedString) -> Self {
        Self::new(label)
    }
}

/// Compact segmented control with Base Tabs' roving keyboard navigation.
#[derive(IntoElement)]
pub struct MonoSegmentedTabs {
    id: ElementId,
    aria_label: Option<SharedString>,
    tabs: Vec<MonoSegmentedTab>,
    selected_index: Option<usize>,
    size: MonoButtonSize,
    theme: MonoTheme,
    style: StyleRefinement,
    on_select: Option<SelectCallback>,
}

impl std::fmt::Debug for MonoSegmentedTabs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MonoSegmentedTabs")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl MonoSegmentedTabs {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            aria_label: None,
            tabs: Vec::new(),
            selected_index: None,
            size: MonoButtonSize::Sm,
            theme,
            style: StyleRefinement::default(),
            on_select: None,
        }
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    pub fn selected_index(mut self, index: usize) -> Self {
        self.selected_index = Some(index);
        self
    }

    pub fn size(mut self, size: MonoButtonSize) -> Self {
        self.size = size;
        self
    }

    pub fn tab(mut self, tab: impl Into<MonoSegmentedTab>) -> Self {
        self.tabs.push(tab.into());
        self
    }

    pub fn tabs(mut self, tabs: impl IntoIterator<Item = impl Into<MonoSegmentedTab>>) -> Self {
        self.tabs.extend(tabs.into_iter().map(Into::into));
        self
    }

    pub fn on_select(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

impl Styled for MonoSegmentedTabs {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for MonoSegmentedTabs {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (height, font_size) = self.size.segmented_metrics();
        let theme = self.theme;
        let mut bar = Tabs::new((self.id.clone(), "tabs"))
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_2)
            .bg(if theme.is_dark {
                theme.bg
            } else {
                theme.bg_chrome
            })
            .border_1()
            .border_color(theme.border)
            .rounded(px(theme.radius_md))
            .h(height)
            .p(metrics::SPACE_2);

        for (ix, tab) in self.tabs.into_iter().enumerate() {
            let selected = self.selected_index == Some(ix);
            let on_select = self.on_select.clone();
            let label = tab.aria_label.unwrap_or_else(|| tab.label.clone());
            let mut item = Tab::new(
                tab.id
                    .unwrap_or_else(|| (self.id.clone(), ix.to_string()).into()),
            )
            .accessibility_label(label)
            .selected(selected)
            .disabled(tab.disabled)
            .flex_row_dir(cx)
            .gap_1()
            .flex_shrink_0()
            .h(height - SEGMENT_INSET)
            .px(metrics::SPACE_8)
            .rounded(px(theme.radius_sm))
            .border_1()
            .border_color(if selected {
                theme.tab_active_border
            } else {
                gpui_kit::transparent_black()
            })
            .text_size(font_size)
            .font_weight(FontWeight::MEDIUM)
            .text_color(if selected { theme.fg } else { theme.fg_2 })
            .bg(if selected {
                theme.tab_active_bg
            } else {
                gpui_kit::transparent_black()
            })
            .when(!tab.disabled && !selected, |this| {
                this.hover(move |style| style.bg(theme.tab_hover_bg).text_color(theme.fg))
            })
            .when(!tab.disabled, |this| this.cursor_pointer())
            .when(tab.disabled, |this| this.cursor_default().opacity(0.5))
            .focus_visible(move |style| style.border_color(theme.focus))
            .when_some(on_select, |this, handler| {
                this.on_click(move |_, window, cx| handler(ix, window, cx))
            });
            if let Some(icon) = tab.icon {
                item = item.child(icon.size(metrics::ICON_SIZE_XS));
            }
            if !tab.label.is_empty() {
                item = item.child(tab.label.clone().test_text(tab.label));
            }
            bar = bar.child(item);
        }

        div()
            .id(self.id)
            .test_support()
            .min_w_0()
            .flex_shrink_0()
            .when_some(self.aria_label, |this, label| this.aria_label(label))
            .refine_style(&self.style)
            .child(bar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, Role, TestAppContext, size};
    use rv_core::{Locale, ThemePreference};

    struct SegmentedTabsHarness {
        selected: usize,
        theme: MonoTheme,
    }

    impl Render for SegmentedTabsHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = cx.entity();
            div()
                .size_full()
                .p_4()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    MonoSegmentedTabs::new("seg-tabs", self.theme)
                        .accessibility_label("View mode")
                        .selected_index(self.selected)
                        .tab(MonoSegmentedTab::new("Raw").id("seg-raw"))
                        .tab(MonoSegmentedTab::new("Rendered").id("seg-rendered"))
                        .tab(
                            MonoSegmentedTab::new("Disabled")
                                .id("seg-disabled")
                                .disabled(true),
                        )
                        .on_select(move |ix, _, cx| {
                            view.update(cx, |this, cx| {
                                this.selected = ix;
                                cx.notify();
                            });
                        }),
                )
                .child(div().id("seg-sibling").test_support().child("Badge"))
        }
    }

    #[gpui_kit::test]
    fn segmented_tabs_support_click_keyboard_and_shrink_layout(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ThemePreference::Dark, true);
        let (window, entity) = cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(ThemePreference::Dark, Locale::EnUs, true, cx);
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds::new(
                        gpui_kit::Point::default(),
                        size(px(400.), px(200.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| SegmentedTabsHarness { selected: 0, theme }),
            )
            .expect("open segmented tabs window")
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let group = window.find("seg-tabs");
            let sibling = window.find("seg-sibling");
            assert_eq!(group.label(), Some("View mode"));
            assert!(group.bounds().size.width > px(80.));
            assert!(
                group.bounds().right() + px(40.) <= sibling.bounds().left(),
                "segmented tabs {:?} should shrink-wrap rather than stretching to sibling {:?}",
                group.bounds(),
                sibling.bounds()
            );
            let roles = window.within("seg-tabs").find_all_by_role(Role::Tab);
            assert_eq!(roles.len(), 3);
            assert_eq!(roles[0].selected(), Some(true));
            assert_eq!(roles[1].selected(), Some(false));
            assert!(texts(window).iter().any(|t| t.text() == "Raw"));
            assert!(texts(window).iter().any(|t| t.text() == "Rendered"));

            window.click("seg-rendered", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).selected, 1);
            let roles = window.within("seg-tabs").find_all_by_role(Role::Tab);
            assert_eq!(roles[1].selected(), Some(true));

            // Left arrow moves focus back to Tab 0 (skipping disabled Tab 2), Enter selects it.
            window.press("left", cx);
            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).selected, 0);
            assert_eq!(window.find("seg-tabs").bounds().size.height, px(28.));
            assert_eq!(
                window.within("seg-tabs").find_all_by_role(Role::Tab)[2].disabled(),
                Some(true)
            );
            window.press("end", cx);
            window.press("space", cx);
            assert_eq!(entity.read(cx).selected, 1);
            window.press("home", cx);
            window.press("enter", cx);
            assert_eq!(entity.read(cx).selected, 0);
            window.press("right", cx);
            window.press("space", cx);
            assert_eq!(entity.read(cx).selected, 1);
        })
        .unwrap();
    }
}
