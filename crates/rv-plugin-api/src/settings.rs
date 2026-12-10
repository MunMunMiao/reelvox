//! Shared settings-page chrome and the adapter for interactive plugin views.

use gpui_kit::assets::IconName;
use gpui_kit::base::{LayoutDirection, LogicalStyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::component::input::InputState;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AnyView, App, ClickEvent, Context, Entity, FocusHandle, FontWeight, IntoElement,
    ParentElement, Render, Role, SharedString, Styled, Subscription, Window, div, px,
};
use rv_ui_kit::components::badges::{AlertBanner, AlertTone};
use rv_ui_kit::components::empty_state::{EmptyDensity, EmptyState};
use rv_ui_kit::components::{MonoButton, MonoButtonSize};
use rv_ui_kit::components::{MonoSegmentedTab, MonoSegmentedTabs};
use rv_ui_kit::theme::MonoTheme;
use rv_ui_kit::theme::metrics;

/// Rows with a leading icon tile (28 px tile + 15 px above and below).
const ICON_ROW_MIN_H: gpui_kit::Rems = gpui_kit::rems(58. / rv_core::REM_BASE_PX);

/// Identity and copy for a master-list row.
#[derive(Debug)]
pub struct EntityRow {
    /// Element id.
    pub id: SharedString,
    /// Primary line.
    pub title: SharedString,
    /// Secondary line.
    pub subtitle: SharedString,
    /// Whether this row is the current selection.
    pub selected: bool,
    /// Optional leading icon tile for skills and connectors.
    pub icon: Option<IconName>,
}

pub fn segmented_tabs_control<T: Copy + PartialEq + 'static, const N: usize>(
    (id, label): (&'static str, String),
    options: [(&'static str, String, T); N],
    selected: T,
    theme: &MonoTheme,
    select: impl Fn(T, &mut App) + 'static,
) -> AnyElement {
    segmented_tabs_with_icons(
        (id, label),
        options.map(|(id, label, value)| (id, label, value, None)),
        selected,
        theme,
        select,
    )
}

pub fn segmented_tabs_with_icons<T: Copy + PartialEq + 'static, const N: usize>(
    (id, label): (&'static str, String),
    options: [(&'static str, String, T, Option<IconName>); N],
    selected: T,
    theme: &MonoTheme,
    select: impl Fn(T, &mut App) + 'static,
) -> AnyElement {
    let selected_index = options
        .iter()
        .position(|(_, _, value, _)| *value == selected);
    MonoSegmentedTabs::new(id, *theme)
        .accessibility_label(label)
        .size(MonoButtonSize::Md)
        .when_some(selected_index, |tabs, index| tabs.selected_index(index))
        .tabs(options.iter().map(|(id, label, _, icon)| {
            let tab = MonoSegmentedTab::new(label.clone()).id(*id);
            match icon {
                Some(icon) => tab.icon(*icon),
                None => tab,
            }
        }))
        .on_select(move |index, _, cx| select(options[index].2, cx))
        .into_any_element()
}

/// Master-list row: title, meta, badges, and a trailing control.
pub fn settings_entity_row(
    row: EntityRow,
    theme: &MonoTheme,
    cx: &App,
    badges: impl IntoElement,
    trailing: impl IntoElement,
    on_select: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let EntityRow {
        id,
        title,
        subtitle,
        selected,
        icon,
    } = row;
    let select_id = format!("{id}-select");
    let rtl = gpui_kit::base::LayoutDirection::global(cx).is_rtl();
    div()
        .id(id)
        .w_full()
        .flex_shrink_0()
        .flex_row_dir(cx)
        .items_center()
        .gap_2()
        .px_3()
        .py(metrics::SPACE_10)
        .bg(if selected {
            theme.bg_sel
        } else {
            gpui_kit::transparent_black()
        })
        .border_b(px(1.))
        .border_color(theme.border)
        .aria_label(title.clone())
        .when(!selected, |row| row.hover(|style| style.bg(theme.bg_hover)))
        .when_some(icon, |row, icon| {
            row.px_4().min_h(ICON_ROW_MIN_H).child(
                div()
                    .size(metrics::CONTROL_H_MD)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme.bg_subtle)
                    .rounded(metrics::RADIUS_SM)
                    .child(
                        Icon::new(icon)
                            .size(metrics::ICON_SIZE_LG)
                            .text_color(theme.fg_2),
                    ),
            )
        })
        .child(
            MonoButton::bare(select_id)
                .focus_ring()
                .build_base(theme)
                .accessibility_label(title.clone())
                .flex_1()
                .min_w(px(0.))
                .overflow_hidden()
                .rounded(metrics::RADIUS_SM)
                .px_1()
                .py_0p5()
                .flex()
                .flex_col()
                .when(rtl, |this| this.items_end().text_right())
                .when(!rtl, |this| this.items_start())
                .gap_1()
                .on_click(on_select)
                .child(
                    div()
                        .w_full()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(metrics::FONT_SIZE_MD)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg)
                        .child(title.clone().test_text(title)),
                )
                .when(!subtitle.is_empty(), |this| {
                    this.child(
                        div()
                            .w_full()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .text_size(metrics::FONT_SIZE_SM)
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(theme.fg_3)
                            .child(subtitle),
                    )
                })
                .child(
                    div()
                        .w_full()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .flex_row_dir(cx)
                        .child(badges),
                ),
        )
        .child(div().flex_shrink_0().child(trailing))
        .test_support()
}

pub fn settings_empty_state(
    id: impl Into<SharedString>,
    icon: IconName,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    density: EmptyDensity,
    theme: MonoTheme,
) -> AnyElement {
    let state = EmptyState::new(id, icon, title, description, theme).density(density);
    match density {
        EmptyDensity::Compact => div()
            .w_full()
            .flex_shrink_0()
            .child(state)
            .into_any_element(),
        EmptyDensity::Panel => div()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .w_full()
            .child(state)
            .into_any_element(),
    }
}

pub fn settings_loading_row(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let label = label.into();
    div()
        .id(id.into())
        .test_support()
        .role(Role::Status)
        .aria_label(label.clone())
        .flex_row_dir(cx)
        .items_center()
        .gap_2()
        .p_3()
        .text_size(metrics::FONT_SIZE_SM)
        .text_color(theme.fg_2)
        .child(Spinner::new().xsmall())
        .child(label.clone().test_text(label))
        .into_any_element()
}

pub fn retry_banner(
    id: &'static str,
    title: String,
    body: String,
    retry_label: String,
    theme: &MonoTheme,
    cx: &App,
    retry: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AlertBanner {
    AlertBanner::new(id, AlertTone::Err, title, body, *theme).action(
        MonoButton::new(format!("{id}-retry"), retry_label)
            .size(MonoButtonSize::Xs)
            .build(theme, cx)
            .on_click(retry),
    )
}

pub fn entity_id_suffix(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

pub fn settings_list_intro(
    id: &'static str,
    description: String,
    add_label: String,
    theme: &MonoTheme,
    cx: &App,
    on_add: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let rtl = LayoutDirection::global(cx).is_rtl();
    div()
        .w_full()
        .min_w(px(0.))
        .px_4()
        .pt_4()
        .pb_2()
        .flex()
        .flex_col()
        .when(rtl, |this| this.items_end())
        .when(!rtl, |this| this.items_start())
        .gap_2()
        .flex_shrink_0()
        .child(
            div()
                .id(format!("{id}-description"))
                .test_support()
                .w_full()
                .min_w(px(0.))
                .text_start(cx)
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg_2)
                .aria_label(description.clone())
                .test_text(description.clone())
                .child(description),
        )
        .child(
            MonoButton::new(format!("{id}-primary-add"), add_label)
                .build(theme, cx)
                .flex_shrink_0()
                .on_click(on_add),
        )
}

/// Optional contributions from the active page to the dialog around it.
#[derive(Default)]
pub struct SettingsPageChrome {
    pub breadcrumb: Option<String>,
    pub actions: Option<AnyElement>,
    pub modal: Option<AnyElement>,
}

impl std::fmt::Debug for SettingsPageChrome {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SettingsPageChrome")
            .finish_non_exhaustive()
    }
}

/// The dialog interactions a page can implement in addition to rendering its body.
pub trait SettingsPageView: Render + Sized {
    fn chrome(&mut self, narrow: bool, cx: &mut Context<Self>) -> SettingsPageChrome;

    fn modal_open(&self) -> bool {
        false
    }

    /// Reveal a search result, or reset to the page's main view when `item` is absent.
    fn navigate(&mut self, item: Option<&str>, window: &mut Window, cx: &mut Context<Self>);

    fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>>;

    fn cancel_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool;
}

trait PageControls {
    fn chrome(&self, narrow: bool, cx: &mut App) -> SettingsPageChrome;
    fn modal_open(&self, cx: &App) -> bool;
    fn navigate(&self, item: Option<&str>, window: &mut Window, cx: &mut App);
    fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>>;
    fn cancel_confirmation(&self, window: &mut Window, cx: &mut App) -> bool;
}

impl<V: SettingsPageView> PageControls for Entity<V> {
    fn chrome(&self, narrow: bool, cx: &mut App) -> SettingsPageChrome {
        self.update(cx, |view, cx| view.chrome(narrow, cx))
    }

    fn modal_open(&self, cx: &App) -> bool {
        self.read(cx).modal_open()
    }

    fn navigate(&self, item: Option<&str>, window: &mut Window, cx: &mut App) {
        self.update(cx, |view, cx| view.navigate(item, window, cx));
    }

    fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        self.read(cx).focused_input(window, cx)
    }

    fn cancel_confirmation(&self, window: &mut Window, cx: &mut App) -> bool {
        self.update(cx, |view, cx| view.cancel_confirmation(window, cx))
    }
}

/// Adapts a typed settings entity to the plugin's `AnyView` factory contract.
pub struct SettingsPage {
    body: AnyView,
    controls: Box<dyn PageControls>,
    tab_focus: FocusHandle,
    _body_updates: Subscription,
}

impl std::fmt::Debug for SettingsPage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SettingsPage")
            .finish_non_exhaustive()
    }
}

impl SettingsPage {
    pub fn new<V: SettingsPageView>(
        body: Entity<V>,
        tab_focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let body_updates = cx.observe(&body, |_, _, cx| cx.notify());
        Self {
            body: body.clone().into(),
            controls: Box::new(body),
            tab_focus,
            _body_updates: body_updates,
        }
    }

    pub fn body(&self) -> AnyView {
        self.body.clone()
    }

    pub fn tab_focus(&self) -> &FocusHandle {
        &self.tab_focus
    }

    pub fn chrome(&mut self, narrow: bool, cx: &mut App) -> SettingsPageChrome {
        self.controls.chrome(narrow, cx)
    }

    pub fn modal_open(&self, cx: &App) -> bool {
        self.controls.modal_open(cx)
    }

    pub fn navigate(&mut self, item: Option<&str>, window: &mut Window, cx: &mut App) {
        self.controls.navigate(item, window, cx);
    }

    pub fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        self.controls.focused_input(window, cx)
    }

    pub fn cancel_confirmation(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.controls.cancel_confirmation(window, cx)
    }
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.body()
    }
}
