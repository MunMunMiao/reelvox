//! Compact segmented tabs built on `gpui_kit::base::{Tabs, Tab}`.

use super::button::MonoButtonSize;
use crate::motion;
use crate::theme::MonoTheme;
use crate::theme::metrics;
use gpui_kit::base::{LogicalStyledExt, StyledExt as _, Tab, Tabs, TestSupportExt, TestTextExt};
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, BoxShadow, ElementId, FontWeight, IntoElement, ParentElement, RenderOnce, SharedString,
    StyleRefinement, Styled, Window, div, px,
};
use rv_core::ElevationLevel;
use std::rc::Rc;

/// Hairline border on each side of the segmented bar. Padding comes from `SPACE_2`.
const SEGMENT_BORDER: gpui_kit::Pixels = px(1.);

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
    fill_width: bool,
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
            fill_width: false,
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

    /// Stretches the bar to 100% of its parent and distributes equal widths across every tab
    /// with ellipsis truncation as an overflow safety belt.
    pub fn fill_width(mut self, fill_width: bool) -> Self {
        self.fill_width = fill_width;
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
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (height, font_size) = self.size.segmented_metrics();
        let rem_size = window.rem_size();
        let segment_h = height.to_pixels(rem_size)
            - metrics::SPACE_2.to_pixels(rem_size) * 2.
            - SEGMENT_BORDER * 2.;
        let theme = self.theme;
        let fill_width = self.fill_width;
        let mut bar = Tabs::new((self.id.clone(), "tabs"))
            .flex_row_dir(cx)
            .items_center()
            .when(fill_width, |this| this.w_full())
            .gap(metrics::SPACE_2)
            .bg(theme.bg_chrome)
            .border_1()
            .border_color(theme.border)
            .rounded(metrics::RADIUS_MD)
            .h(height)
            .p(metrics::SPACE_2);

        for (ix, tab) in self.tabs.into_iter().enumerate() {
            let selected = self.selected_index == Some(ix);
            let elevation = motion::sample_bool(
                (
                    self.id.clone(),
                    SharedString::from(format!("elevation-{ix}")),
                ),
                selected,
                motion::transition_snap(),
                window,
                cx,
            );
            let shadows: Vec<BoxShadow> =
                crate::elevation::elevation_shadows(ElevationLevel::Card, &theme)
                    .into_iter()
                    .map(|mut shadow| {
                        shadow.color = shadow.color.opacity(shadow.color.a * elevation);
                        shadow
                    })
                    .collect();
            let focus_ring = crate::elevation::focus_ring_shadows(&theme, theme.bg_chrome);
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
            .items_center()
            .justify_center()
            .gap_1()
            .when(fill_width, |this| {
                this.flex_1().min_w(px(0.)).px(metrics::SPACE_4)
            })
            .when(!fill_width, |this| {
                let px_pad = if matches!(self.size, MonoButtonSize::Xs) {
                    metrics::SPACE_6
                } else {
                    metrics::SPACE_8
                };
                this.flex_shrink_0().px(px_pad)
            })
            .h(segment_h)
            .rounded(metrics::RADIUS_SM)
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
                theme.tab_active_bg.opacity(elevation)
            } else {
                gpui_kit::transparent_black()
            })
            .shadow(shadows)
            .when(!tab.disabled && !selected, |this| {
                this.hover(move |style| style.bg(theme.tab_hover_bg).text_color(theme.fg))
            })
            .when(!tab.disabled, |this| this.cursor_pointer())
            .when(tab.disabled, |this| this.cursor_default().opacity(0.5))
            .focus_visible(move |style| style.border_color(theme.focus).shadow(focus_ring.clone()))
            .when_some(on_select, |this, handler| {
                this.on_click(move |_, window, cx| handler(ix, window, cx))
            });
            if let Some(icon) = tab.icon {
                item = item.child(icon.size(metrics::ICON_SIZE_XS));
            }
            if !tab.label.is_empty() {
                if fill_width {
                    item = item.child(
                        div()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(tab.label.clone().test_text(tab.label)),
                    );
                } else {
                    item = item.child(tab.label.clone().test_text(tab.label));
                }
            }
            bar = bar.child(item);
        }

        div()
            .id(self.id)
            .test_support()
            .min_w_0()
            .when(fill_width, |this| this.w_full())
            .when(!fill_width, |this| this.flex_shrink_0())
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
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};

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
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, entity) =
            crate::test_support::open_test_window(cx, Some(size(px(400.), px(200.))), |_, cx| {
                cx.new(|_| SegmentedTabsHarness { selected: 0, theme })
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

    struct FillWidthHarness {
        selected: usize,
        theme: MonoTheme,
    }

    impl Render for FillWidthHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = cx.entity();
            div().w(px(280.)).p_2().child(
                MonoSegmentedTabs::new("fill-seg", self.theme)
                    .size(MonoButtonSize::Xs)
                    .fill_width(true)
                    .selected_index(self.selected)
                    .tab(MonoSegmentedTab::new("Auto-fit").id("fill-seg-0"))
                    .tab(MonoSegmentedTab::new("Fixed width").id("fill-seg-1"))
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
    fn fill_width_segmented_tabs_stretch_equally_without_overflow(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Light, false);
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, entity) =
            crate::test_support::open_test_window(cx, Some(size(px(320.), px(120.))), |_, cx| {
                cx.new(|_| FillWidthHarness { selected: 0, theme })
            });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let bar = window.find("fill-seg").bounds();
            let t0 = window.find("fill-seg-0").bounds();
            let t1 = window.find("fill-seg-1").bounds();
            assert!(
                (bar.size.width - px(264.)).abs() <= px(2.),
                "fill_width bar should span inner container width, got {:?}",
                bar.size.width
            );
            assert!(
                (t0.size.width - t1.size.width).abs() <= px(2.),
                "equal-width tabs expected: {:?} vs {:?}",
                t0.size.width,
                t1.size.width
            );
            assert!(t1.right() <= bar.right() + px(1.));
            window.click("fill-seg-1", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).selected, 1);
        })
        .unwrap();
    }
}
