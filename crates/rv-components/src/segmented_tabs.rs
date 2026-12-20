//! Compact segmented tabs with `SlidingIndicator`, Frame-1 roving `tab_stop`,
//! [`TabsActivationMode`], and `TypeaheadBuffer`.

use super::control_size::ControlSize;
pub use super::tabs::TabsActivationMode;
use super::tabs::{
    TabOrientation, handle_tab_list_key_down, roving_tab_index, sync_tab_focus_handles,
};
use gpui_kit::base::{
    A11yDisabledExt as _, ElementExt as _, LogicalStyledExt, StyledExt as _, TestSupportExt,
    TestTextExt,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ElementId, FocusHandle, FontWeight, IntoElement, ParentElement, RenderOnce, Role,
    SharedString, StyleRefinement, Styled, Window, accesskit, div, px,
};
use rv_core::ElevationLevel;
use rv_ui_kit::icon::Icon;
use rv_ui_kit::interaction::{SlidingIndicator, TypeaheadBuffer};
use rv_ui_kit::theme::MonoTheme;
use rv_ui_kit::theme::metrics;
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
    focus_handle: Option<FocusHandle>,
}

impl_debug_non_exhaustive!(MonoSegmentedTab, id);

impl MonoSegmentedTab {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            id: None,
            label: label.into(),
            aria_label: None,
            icon: None,
            disabled: false,
            focus_handle: None,
        }
    }

    builder_setters! {
        opt_into id: ElementId;
        opt_into aria_label: SharedString;
        opt_into icon: Icon;
        disabled: bool;
        opt focus_handle: FocusHandle;
    }
}

macro_rules! impl_tab_from {
    ($($ty:ty),*) => {$(
        impl From<$ty> for MonoSegmentedTab {
            fn from(label: $ty) -> Self { Self::new(label) }
        }
    )*};
}
impl_tab_from!(&'static str, String, SharedString);

/// Compact segmented control with gliding `SlidingIndicator`, `TabsActivationMode`,
/// `TypeaheadBuffer`, and Frame-1 roving keyboard navigation.
#[derive(IntoElement)]
pub struct MonoSegmentedTabs {
    id: ElementId,
    aria_label: Option<SharedString>,
    tabs: Vec<MonoSegmentedTab>,
    selected_index: Option<usize>,
    activation_mode: TabsActivationMode,
    size: ControlSize,
    fill_width: bool,
    theme: MonoTheme,
    style: StyleRefinement,
    on_select: Option<SelectCallback>,
}

impl_debug_non_exhaustive!(MonoSegmentedTabs, id);

impl MonoSegmentedTabs {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            aria_label: None,
            tabs: Vec::new(),
            selected_index: None,
            activation_mode: TabsActivationMode::Automatic,
            size: ControlSize::Default,
            fill_width: false,
            theme,
            style: StyleRefinement::default(),
            on_select: None,
        }
    }

    builder_setters! {
        opt_into_as accessibility_label -> aria_label: SharedString;
        opt selected_index: usize;
        activation_mode: TabsActivationMode;
        size: ControlSize;
        /// Stretches the bar to 100% of its parent and distributes equal widths across every tab
        /// with ellipsis truncation as an overflow safety belt.
        fill_width: bool;
        push_into tab -> tabs: MonoSegmentedTab;
        into_vec tabs: MonoSegmentedTab;
        opt_rc on_select: (usize, &mut Window, &mut App);
    }
}

impl_styled!(MonoSegmentedTabs);

impl RenderOnce for MonoSegmentedTabs {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (height, font_size) = self.size.segmented_metrics();
        let rem_size = window.rem_size();
        let segment_h = height.to_pixels(rem_size)
            - metrics::SPACE_2.to_pixels(rem_size) * 2.
            - SEGMENT_BORDER * 2.;
        let theme = self.theme;
        let fill_width = self.fill_width;
        let track_bg = if theme.is_dark {
            theme.surface_field
        } else {
            theme.bg_subtle
        };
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
            "segmented-tab-focuses",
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
            SlidingIndicator::use_cache((self.id.clone(), "segmented-indicator"), window, cx);
        let sample = SlidingIndicator::sample(
            (self.id.clone(), "segmented-indicator"),
            &cache,
            selected_enabled,
            count,
            window,
            cx,
        );
        let paint_static = sample.use_static;

        let mut inner = div()
            .relative()
            .h_full()
            .flex()
            .flex_row_dir(cx)
            .items_center()
            .when(fill_width, |this| this.w_full())
            .gap(metrics::SPACE_2)
            .on_prepaint(SlidingIndicator::container_prepaint(
                Rc::clone(&cache),
                count,
                window,
                cx,
            ))
            .when_some(sample.bounds, |this, b| {
                this.child(
                    div()
                        .id((self.id.clone(), "indicator"))
                        .test_support()
                        .absolute()
                        .left(b.origin.x)
                        .top(b.origin.y)
                        .w(b.size.width)
                        .h(b.size.height)
                        .rounded(metrics::RADIUS_SM)
                        .border_1()
                        .border_color(theme.tab_active_border)
                        .bg(theme.tab_active_bg)
                        .shadow(rv_ui_kit::elevation::elevation_shadows(
                            ElevationLevel::Card,
                            &theme,
                        )),
                )
            });

        for (ix, tab) in self.tabs.into_iter().enumerate() {
            let selected = self.selected_index == Some(ix);
            let on_select = self.on_select.clone();
            let label = tab.aria_label.unwrap_or_else(|| tab.label.clone());
            let is_disabled = tab.disabled;
            let show_static_pill = selected && paint_static;

            let mut item = div()
                .id(tab
                    .id
                    .unwrap_or_else(|| (self.id.clone(), ix.to_string()).into()))
                .test_support()
                .track_focus(&handles[ix])
                .tab_stop(!is_disabled && roving_ix == Some(ix))
                .role(Role::Tab)
                .aria_label(label)
                .aria_selected(selected)
                .flex()
                .flex_row_dir(cx)
                .items_center()
                .justify_center()
                .gap_1()
                .when(fill_width, |this| this.w_full().px(metrics::SPACE_4))
                .when(!fill_width, |this| {
                    let px_pad = if matches!(self.size, ControlSize::Compact) {
                        metrics::SPACE_6
                    } else {
                        metrics::SPACE_8
                    };
                    this.px(px_pad)
                })
                .h(segment_h)
                .rounded(metrics::RADIUS_SM)
                .border_1()
                .border_color(if show_static_pill {
                    theme.tab_active_border
                } else {
                    gpui_kit::transparent_black()
                })
                .text_size(font_size)
                .font_weight(FontWeight::MEDIUM)
                .text_color(if selected { theme.fg } else { theme.fg_2 })
                .bg(if show_static_pill {
                    theme.tab_active_bg
                } else {
                    gpui_kit::transparent_black()
                })
                .when(show_static_pill, |this| {
                    this.shadow(rv_ui_kit::elevation::elevation_shadows(
                        ElevationLevel::Card,
                        &theme,
                    ))
                })
                .when(!is_disabled && !selected, |this| {
                    this.hover(move |style| style.bg(theme.tab_hover_bg).text_color(theme.fg))
                })
                .when(!is_disabled, |this| {
                    let handle = handles[ix].clone();
                    this.cursor_pointer().on_click(move |_, window, cx| {
                        handle.focus(window, cx);
                        if let Some(handler) = &on_select {
                            handler(ix, window, cx);
                        }
                    })
                })
                .when(is_disabled, |this| this.cursor_default().opacity(0.5))
                .focus_visible(move |style| style.border_color(theme.focus));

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
            inner = inner.child(
                div()
                    .when(fill_width, |this| this.flex_1().min_w(px(0.)))
                    .when(!fill_width, |this| this.flex_shrink_0())
                    .on_prepaint(SlidingIndicator::item_prepaint(Rc::clone(&cache), ix))
                    .child(item.a11y_disabled(is_disabled)),
            );
        }

        let typeahead =
            window.use_keyed_state((self.id.clone(), "segmented-typeahead"), cx, |_, _| {
                TypeaheadBuffer::new()
            });
        let activation_mode = self.activation_mode;
        let on_select = self.on_select;
        let bar = div()
            .id((self.id.clone(), "tabs"))
            .test_support()
            .role(Role::TabList)
            .aria_orientation(accesskit::Orientation::Horizontal)
            .when_some(self.aria_label.clone(), |this, label| {
                this.aria_label(label)
            })
            .flex()
            .items_center()
            .when(fill_width, |this| this.w_full())
            .bg(track_bg)
            .border_1()
            .border_color(if theme.is_dark {
                theme.card_border
            } else {
                theme.border
            })
            .rounded(metrics::RADIUS_MD)
            .h(height)
            .p(metrics::SPACE_2)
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

        let rtl = gpui_kit::base::LayoutDirection::global(cx).is_rtl();
        div()
            .id(self.id)
            .test_support()
            .min_w_0()
            .when(fill_width, |this| this.w_full())
            .when(!fill_width, |this| {
                this.flex_shrink_0()
                    .when(rtl, |el| el.self_end())
                    .when(!rtl, |el| el.self_start())
            })
            .when_some(self.aria_label, |this, label| this.aria_label(label))
            .refine_style(&self.style)
            .child(bar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, Role, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;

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
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(400.), px(200.))),
            |_, cx| cx.new(|_| SegmentedTabsHarness { selected: 0, theme }),
        );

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
            assert_eq!(
                window.find("seg-tabs").bounds().size.height,
                metrics::BUTTON_H_SM.to_pixels(window.rem_size())
            );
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
                    .size(ControlSize::Compact)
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
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Light, false);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(320.), px(120.))),
            |_, cx| cx.new(|_| FillWidthHarness { selected: 0, theme }),
        );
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

    #[gpui_kit::test]
    fn segmented_tabs_sliding_indicator_typeahead_and_activation_mode(cx: &mut TestAppContext) {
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
        struct MotionTabsHarness {
            selected: usize,
            mode: TabsActivationMode,
            theme: MonoTheme,
        }
        impl Render for MotionTabsHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let view = cx.entity();
                div().w(px(360.)).p_2().child(
                    MonoSegmentedTabs::new("slide-seg", self.theme)
                        .selected_index(self.selected)
                        .activation_mode(self.mode)
                        .tab(MonoSegmentedTab::new("Alpha").id("slide-a"))
                        .tab(MonoSegmentedTab::new("Beta").id("slide-b"))
                        .tab(MonoSegmentedTab::new("Gamma").id("slide-c"))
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
            |_, cx| {
                cx.new(|_| MotionTabsHarness {
                    selected: 0,
                    mode: TabsActivationMode::Manual,
                    theme,
                })
            },
        );

        // Frame 1 static fallback -> Frame 2+ SlidingIndicator snaps & travels -> Typeahead + Manual mode.
        cx.update_window(window, |_, window, cx| {
            let _ = window.simulate_next_frame(cx);
            window.render_frame(cx);
            let ind_a = window
                .find((ElementId::from("slide-seg"), "indicator"))
                .bounds();
            let tab_a = window.find("slide-a").bounds();
            assert!((ind_a.origin.x - tab_a.origin.x).abs() <= px(1.));

            // Focus tab 0, press right in Manual mode -> moves focus only, selection stays 0.
            window.click("slide-a", cx);
            window.press("right", cx);
            window.render_frame(cx);
            assert_eq!(window.find("slide-b").focused(), Some(true));
            assert_eq!(entity.read(cx).selected, 0);

            // Typeahead 'g' moves focus to Gamma in Manual mode without selecting yet; Space selects it.
            window.input("g", cx);
            window.render_frame(cx);
            assert_eq!(window.find("slide-c").focused(), Some(true));
            assert_eq!(entity.read(cx).selected, 0);
            window.press("space", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).selected, 2);
            assert!(window.simulate_next_frame(cx) > 0);
        })
        .unwrap();

        cx.executor()
            .advance_clock(std::time::Duration::from_millis(80));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let ind_mid = window
                .find((ElementId::from("slide-seg"), "indicator"))
                .bounds();
            let tab_a = window.find("slide-a").bounds();
            let tab_c = window.find("slide-c").bounds();
            assert!(ind_mid.origin.x > tab_a.origin.x && ind_mid.origin.x < tab_c.origin.x);
        })
        .unwrap();

        cx.executor()
            .advance_clock(std::time::Duration::from_millis(400));
        cx.update_window(window, |_, window, cx| {
            let _ = window.simulate_next_frame(cx);
            window.render_frame(cx);
            let ind_end = window
                .find((ElementId::from("slide-seg"), "indicator"))
                .bounds();
            let tab_c = window.find("slide-c").bounds();
            assert!((ind_end.origin.x - tab_c.origin.x).abs() <= px(1.));
        })
        .unwrap();
    }
}
