//! Shared settings-page chrome and the adapter for interactive plugin views.

use gpui_kit::assets::IconName;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AnyView, App, Context, Entity, FocusHandle, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Window, div, px,
};
use rv_components::badges::{AlertBanner, AlertTone};
use rv_components::empty_state::{EmptyDensity, EmptyState};
use rv_components::{ControlSize, InputState, MonoButton, MonoSegmentedTab, MonoSegmentedTabs};
use rv_ui_kit::theme::MonoTheme;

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
        .size(ControlSize::Default)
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
            .size(ControlSize::Compact)
            .build(theme, cx)
            .on_click(retry),
    )
}

pub fn entity_id_suffix(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

pub type ExitDetailCallback = Box<dyn Fn(&mut Window, &mut App)>;

/// Optional contributions from the active page to the dialog around it.
#[derive(Default)]
pub struct SettingsPageChrome {
    /// 4th-level active item title (e.g. `"Anthropic 官方"`, `"chrome-devtools"`), projected into the dialog breadcrumb.
    pub breadcrumb: Option<String>,
    /// Callback invoked when the user clicks the 3rd-level collection crumb to exit a 4th-level detail view.
    pub on_exit_detail: Option<ExitDetailCallback>,
    pub actions: Option<AnyElement>,
    pub modal: Option<AnyElement>,
}

rv_core::impl_debug_non_exhaustive!(SettingsPageChrome);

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

rv_core::impl_debug_non_exhaustive!(SettingsPage);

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
