//! Pure-GPUI navigation and tab-strip primitives:
//!
//! - [`NavTabs`] / [`NavTab`]: unified vertical settings & navigation menu (`28px` row height,
//!   `8px` horizontal padding, `14×14px` `1:1` vector icon in `fg_3` at rest / `fg` when active,
//!   `8px` icon-text gap, `12.5px` medium single-line label, `2.5×14px` inline-start vermilion
//!   bar when active, supporting hierarchical group headers and up to 4 indent levels).
//! - [`UnderlineTabs`] / [`UnderlineTab`]: 4th-level detail view horizontal underline tabs with
//!   `2px` bottom vermilion active bar.
//! - [`tab_strip`] / [`strip_tab`] / [`strip_tab_with_folder`]: drag-reorderable horizontal tab
//!   strip **without** any trailing `+` button, rendering a `12px` folder icon only when a tab
//!   is marked as a watched folder (`is_watched_folder == true`).

use std::rc::Rc;

use gpui_kit::base::{
    ElementExt as _, LogicalStyledExt as _, ObservedElement, TestSupportExt, TestTextExt,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Div, ElementId, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Modifiers,
    ParentElement, Pixels, RenderOnce, Role, SharedString, Stateful, Styled, Window, accesskit,
    div, px,
};

use super::MonoButton;
use rv_ui_kit::cdk::a11y::{KeyManagerOutcome, ListItemMeta, ListKeyManager};
use rv_ui_kit::cdk::bidi::Direction;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::interaction::{SlidingIndicator, TypeaheadBuffer, TypeaheadOutcome};
use rv_ui_kit::theme::{MonoTheme, metrics};

mod horizontal;
mod underline;

pub use horizontal::{HorizontalTabStrip, HorizontalTabStripState};
pub use underline::{UnderlineTab, UnderlineTabs};

type SelectHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;
/// The rendered tab-list element (wrapped by `test_support` in test builds).
pub type TabListElement = ObservedElement<Stateful<Div>>;
type ListRefinement = Box<dyn FnOnce(TabListElement) -> TabListElement>;

const MAX_NAV_DEPTH: u8 = 3;
const NAV_INDICATOR_W: Pixels = px(2.5);
const NAV_INDICATOR_INSET: Pixels = px(4.0);

/// Keyboard arrow-navigation activation policy for tab lists (`Role::TabList`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TabsActivationMode {
    /// Moving focus with arrow / `Home` / `End` / typeahead immediately activates the tab.
    #[default]
    Automatic,
    /// Arrow / `Home` / `End` / typeahead moves focus only; `Enter` or `Space` activates.
    Manual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabOrientation {
    Horizontal,
    Vertical,
}

/// Deterministic Frame-1 roving tab-stop index: focused enabled > selected enabled > first enabled.
pub fn strip_tab_roving_stop(
    focuses: &[FocusHandle],
    selected: Option<usize>,
    window: &Window,
) -> Option<usize> {
    let disabled = vec![false; focuses.len()];
    roving_tab_index(focuses, selected, &disabled, window)
}

pub(crate) fn roving_tab_index(
    focuses: &[FocusHandle],
    selected: Option<usize>,
    disabled: &[bool],
    window: &Window,
) -> Option<usize> {
    if let Some(ix) = focuses.iter().enumerate().position(|(ix, handle)| {
        !disabled.get(ix).copied().unwrap_or(false) && handle.is_focused(window)
    }) {
        return Some(ix);
    }
    if let Some(ix) = selected
        && ix < focuses.len()
        && !disabled.get(ix).copied().unwrap_or(false)
    {
        return Some(ix);
    }
    disabled.iter().position(|d| !*d)
}

pub(crate) fn sync_tab_focus_handles(
    id: ElementId,
    salt: &'static str,
    count: usize,
    overrides: &[Option<FocusHandle>],
    window: &mut Window,
    cx: &mut App,
) -> Vec<FocusHandle> {
    let keyed = window.use_keyed_state((id, salt), cx, |_, _| Vec::<FocusHandle>::new());
    keyed.update(cx, |handles, cx| {
        while handles.len() < count {
            handles.push(cx.focus_handle());
        }
        handles.truncate(count);
        handles
            .iter()
            .enumerate()
            .map(|(ix, handle)| {
                overrides
                    .get(ix)
                    .and_then(Clone::clone)
                    .unwrap_or_else(|| handle.clone())
            })
            .collect()
    })
}

pub(crate) fn has_only_shift_or_none(modifiers: Modifiers) -> bool {
    !modifiers.control && !modifiers.alt && !modifiers.platform && !modifiers.function
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared keyboard, typeahead, and roving-focus helper across all tab primitives"
)]
pub(crate) fn handle_tab_list_key_down(
    event: &KeyDownEvent,
    orientation: TabOrientation,
    activation: TabsActivationMode,
    focuses: &[FocusHandle],
    disabled: &[bool],
    labels: &[SharedString],
    typeahead: Option<&gpui_kit::Entity<TypeaheadBuffer>>,
    on_select: Option<&SelectHandler>,
    after_focus: Option<&dyn Fn(usize, &mut Window, &mut App)>,
    window: &mut Window,
    cx: &mut App,
) {
    if focuses.is_empty() || focuses.len() != disabled.len() {
        return;
    }
    let Some(current) = focuses.iter().position(|handle| handle.is_focused(window)) else {
        return;
    };

    if let Some(buffer) = typeahead
        && has_only_shift_or_none(event.keystroke.modifiers)
    {
        let outcome = buffer.update(cx, |buf, cx| {
            buf.handle_key_in_window(
                &event.keystroke,
                Some(current),
                labels
                    .iter()
                    .enumerate()
                    .map(|(ix, label)| (!disabled[ix]).then_some(label.as_ref())),
                window,
                cx,
            )
        });
        match outcome {
            TypeaheadOutcome::Match(next) => {
                focuses[next].focus(window, cx);
                if let Some(cb) = after_focus {
                    cb(next, window, cx);
                }
                if activation == TabsActivationMode::Automatic
                    && let Some(on_select) = on_select
                {
                    on_select(next, window, cx);
                }
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            TypeaheadOutcome::NoMatch => {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            TypeaheadOutcome::NotHandled => {}
        }
    }

    if event.keystroke.modifiers.modified() {
        return;
    }

    let direction = Direction::global(cx);
    let key = event.keystroke.key.as_str();
    match key {
        "enter" | "space" => {
            if let Some(buffer) = typeahead {
                buffer.update(cx, |buf, _| buf.reset());
            }
            if !disabled[current]
                && let Some(on_select) = on_select
            {
                on_select(current, window, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        _ => {}
    }

    struct TabKeyMeta(bool);
    impl ListItemMeta for TabKeyMeta {
        fn is_disabled(&self) -> bool {
            self.0
        }
    }
    let metas: Vec<TabKeyMeta> = disabled.iter().copied().map(TabKeyMeta).collect();
    let mut km = ListKeyManager::new()
        .with_wrap(true)
        .with_home_and_end(true)
        .with_typeahead(false);
    match orientation {
        TabOrientation::Vertical => {
            km.set_vertical_orientation();
        }
        TabOrientation::Horizontal => {
            km.set_horizontal_orientation(direction);
        }
    }
    km.update_active_item(Some(current));
    let next = match km.on_keydown_in_window(&event.keystroke, &metas, window, cx) {
        KeyManagerOutcome::Activated(ix) => Some(ix),
        _ => return,
    };

    if let Some(buffer) = typeahead {
        buffer.update(cx, |buf, _| buf.reset());
    }
    let Some(next) = next else {
        return;
    };
    focuses[next].focus(window, cx);
    if let Some(cb) = after_focus {
        cb(next, window, cx);
    }
    if activation == TabsActivationMode::Automatic
        && let Some(on_select) = on_select
    {
        on_select(next, window, cx);
    }
    window.prevent_default();
    cx.stop_propagation();
}

/// One tab of a [`NavTabs`] vertical navigation list (supports hierarchy `depth` `0..=3`).
pub struct NavTab {
    id: SharedString,
    label: SharedString,
    icon: Option<IconName>,
    depth: u8,
    disabled: bool,
    trailing: Option<AnyElement>,
    focus: FocusHandle,
}

impl_debug_non_exhaustive!(NavTab, id, label, depth, disabled);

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
            depth: 0,
            disabled: false,
            trailing: None,
            focus: focus.clone(),
        }
    }

    builder_setters! {
        opt icon: IconName;
        disabled: bool;
        opt_el trailing;
    }

    /// Sets the hierarchy indentation level (`0..=3` for up to 4 navigation levels).
    pub fn depth(mut self, depth: u8) -> Self {
        self.depth = depth.min(MAX_NAV_DEPTH);
        self
    }
}

enum NavEntry {
    Group { label: SharedString, depth: u8 },
    Tab(NavTab),
}

/// Unified vertical navigation tab list with group headings and up to 4 hierarchy levels.
#[derive(IntoElement)]
pub struct NavTabs {
    id: ElementId,
    label: SharedString,
    entries: Vec<NavEntry>,
    selected: Option<usize>,
    activation_mode: TabsActivationMode,
    on_select: Option<SelectHandler>,
    refine_list: Option<ListRefinement>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(NavTabs, id);

impl NavTabs {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            entries: Vec::new(),
            selected: None,
            activation_mode: TabsActivationMode::Automatic,
            on_select: None,
            refine_list: None,
            theme,
        }
    }

    builder_setters! {
        /// Index of the selected tab, counting tabs only (headings excluded).
        opt_as selected_index -> selected: usize;
        activation_mode: TabsActivationMode;
        /// Called with the tab index on click, Enter/Space, and arrow-key navigation.
        opt_rc on_select: (usize, &mut Window, &mut App);
    }

    /// Non-interactive heading before the following tabs.
    pub fn group(self, label: impl Into<SharedString>) -> Self {
        self.group_at_depth(0, label)
    }

    /// Non-interactive heading at hierarchy `depth` (`0..=3`).
    pub fn group_at_depth(mut self, depth: u8, label: impl Into<SharedString>) -> Self {
        self.entries.push(NavEntry::Group {
            label: label.into(),
            depth: depth.min(MAX_NAV_DEPTH),
        });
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

    /// Final adjustments to the `Role::TabList` element.
    pub fn refine_list(
        mut self,
        refine: impl FnOnce(TabListElement) -> TabListElement + 'static,
    ) -> Self {
        self.refine_list = Some(Box::new(refine));
        self
    }

    fn group_label(
        label: SharedString,
        depth: u8,
        is_first: bool,
        theme: &MonoTheme,
        cx: &App,
    ) -> AnyElement {
        let indent = metrics::SPACE_8 + metrics::SPACE_12 * f32::from(depth);
        div()
            .ps(indent, cx)
            .pe(metrics::SPACE_8, cx)
            .pt(if is_first {
                metrics::SPACE_2
            } else {
                metrics::SPACE_8
            })
            .pb(metrics::SPACE_2)
            .text_size(metrics::FONT_SIZE_XS)
            .line_height(metrics::LINE_HEIGHT_XS)
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.fg_3)
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(label.clone().test_text(label))
            .into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "renders one NavTab row with roving focus, selection callback, and sliding indicator cache"
    )]
    fn tab_element(
        tab: NavTab,
        index: usize,
        active: bool,
        roving_stop: bool,
        paint_static_indicator: bool,
        on_select: Option<SelectHandler>,
        cache: std::rc::Rc<std::cell::RefCell<rv_ui_kit::interaction::IndicatorLayoutCache>>,
        theme: &MonoTheme,
        cx: &App,
    ) -> AnyElement {
        let theme = *theme;
        let focus_color = theme.focus;
        let start_pad = metrics::SPACE_12 + metrics::SPACE_12 * f32::from(tab.depth);
        let disabled = tab.disabled;
        let icon_color = if disabled || !active {
            theme.fg_3
        } else {
            theme.fg
        };

        let row = MonoButton::bare(tab.id.clone())
            .build_base(&theme)
            .track_focus(&tab.focus)
            .tab_stop(!disabled && roving_stop)
            .disabled(disabled)
            .role(Role::Tab)
            .accessibility_id(tab.id)
            .relative()
            .w_full()
            .h(metrics::NAV_ROW_H)
            .ps(start_pad, cx)
            .pe(metrics::SPACE_8, cx)
            .justify_start()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_8)
            .rounded(metrics::RADIUS_SM)
            .border_1()
            .border_color(if active && paint_static_indicator {
                theme.card_border
            } else {
                gpui_kit::transparent_black()
            })
            .focus_visible(move |style| style.border_color(focus_color))
            .bg(if active && paint_static_indicator {
                theme.tab_active_bg
            } else {
                gpui_kit::transparent_black()
            })
            .text_color(if disabled {
                theme.fg_3
            } else if active {
                theme.fg
            } else {
                theme.fg_2
            })
            .when(!disabled && !active, |this| {
                this.hover(move |style| style.bg(theme.tab_hover_bg).text_color(theme.fg))
            })
            .when(disabled, |this| this.cursor_default().opacity(0.5))
            .text_size(metrics::NAV_FONT_SIZE)
            .font_weight(if active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .accessibility_label(tab.label.clone())
            .aria_selected(active)
            .when_some(on_select, |this, on_select| {
                this.on_click(move |_, window, cx| {
                    if !disabled {
                        on_select(index, window, cx);
                    }
                })
            })
            .when(active && paint_static_indicator, |this| {
                this.child(
                    div()
                        .absolute()
                        .inset_s(NAV_INDICATOR_INSET, cx)
                        .w(NAV_INDICATOR_W)
                        .h(metrics::NAV_INDICATOR_H)
                        .rounded_full()
                        .bg(theme.accent),
                )
            })
            .when_some(tab.icon, |this, icon| {
                this.child(Icon::new(icon).small().text_color(icon_color))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_start(cx)
                    .child(tab.label.clone().test_text(tab.label)),
            )
            .when_some(tab.trailing, |this, trail| {
                this.child(div().flex_shrink_0().child(trail))
            });

        div()
            .w_full()
            .on_prepaint(SlidingIndicator::item_prepaint(cache, index))
            .child(row)
            .into_any_element()
    }
}

impl RenderOnce for NavTabs {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let rtl = Direction::global(cx).is_rtl();
        let mut focus = Vec::new();
        let mut disabled = Vec::new();
        let mut labels = Vec::new();
        for entry in &self.entries {
            if let NavEntry::Tab(tab) = entry {
                focus.push(tab.focus.clone());
                disabled.push(tab.disabled);
                labels.push(tab.label.clone());
            }
        }
        let count = focus.len();
        let roving_ix = roving_tab_index(&focus, self.selected, &disabled, window);
        let selected_enabled = self.selected.filter(|&ix| ix < count && !disabled[ix]);

        let cache = SlidingIndicator::use_cache((self.id.clone(), "nav-indicator"), window, cx);
        let sample = SlidingIndicator::sample(
            (self.id.clone(), "nav-indicator"),
            &cache,
            selected_enabled,
            count,
            window,
            cx,
        );
        let paint_static = sample.use_static;

        let mut index = 0;
        let mut children = Vec::with_capacity(self.entries.len());
        for (entry_ix, entry) in self.entries.into_iter().enumerate() {
            children.push(match entry {
                NavEntry::Group { label, depth } => {
                    Self::group_label(label, depth, entry_ix == 0, &theme, cx)
                }
                NavEntry::Tab(tab) => {
                    let active = self.selected == Some(index);
                    let is_roving = roving_ix == Some(index);
                    let element = Self::tab_element(
                        tab,
                        index,
                        active,
                        is_roving,
                        paint_static,
                        self.on_select.clone(),
                        std::rc::Rc::clone(&cache),
                        &theme,
                        cx,
                    );
                    index += 1;
                    element
                }
            });
        }

        let typeahead = window.use_keyed_state((self.id.clone(), "nav-typeahead"), cx, |_, _| {
            TypeaheadBuffer::new()
        });
        let activation_mode = self.activation_mode;
        let on_select = self.on_select;
        let indicator_h = metrics::NAV_INDICATOR_H.to_pixels(window.rem_size());
        let indicator_id = self.id.clone();

        // Scroll-invariant container inside `overflow_y_scroll()` keeps relative item bounds exact.
        let inner = div()
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_2)
            .on_prepaint(SlidingIndicator::container_prepaint(
                cache, count, window, cx,
            ))
            .when_some(sample.bounds, |this, b| {
                this.child(
                    div()
                        .id((indicator_id.clone(), "nav-indicator-bg"))
                        .test_support()
                        .absolute()
                        .left(b.origin.x)
                        .top(b.origin.y)
                        .w(b.size.width)
                        .h(b.size.height)
                        .rounded(metrics::RADIUS_SM)
                        .border_1()
                        .border_color(theme.card_border)
                        .bg(theme.tab_active_bg),
                )
            })
            .children(children)
            .when_some(sample.bounds, |this, b| {
                this.child(
                    div()
                        .id((indicator_id, "nav-indicator-bar"))
                        .test_support()
                        .absolute()
                        .top(b.origin.y + (b.size.height - indicator_h) * 0.5)
                        .when(!rtl, |el| el.left(b.origin.x + NAV_INDICATOR_INSET))
                        .when(rtl, |el| {
                            el.left(
                                b.origin.x + b.size.width - NAV_INDICATOR_INSET - NAV_INDICATOR_W,
                            )
                        })
                        .w(NAV_INDICATOR_W)
                        .h(metrics::NAV_INDICATOR_H)
                        .rounded_full()
                        .bg(theme.accent),
                )
            });

        let list = div()
            .id(self.id)
            .test_support()
            .role(Role::TabList)
            .aria_orientation(accesskit::Orientation::Vertical)
            .aria_label(self.label)
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .on_key_down(move |event, window, cx| {
                handle_tab_list_key_down(
                    event,
                    TabOrientation::Vertical,
                    activation_mode,
                    &focus,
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
        match self.refine_list {
            Some(refine) => refine(list),
            None => list,
        }
    }
}

/// `Role::TabList` row hosting [`strip_tab`] chips (no trailing `+` button).
pub fn tab_strip(id: impl Into<ElementId>, label: Option<SharedString>) -> TabListElement {
    div()
        .id(id)
        .test_support()
        .role(Role::TabList)
        .when_some(label, |this, label| this.aria_label(label))
}

/// Shared chrome for a horizontal tab viewport (no trailing `+` button).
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
    const OVERLAY_FADE_W: gpui_kit::Rems = gpui_kit::rems(10.0 / rv_core::REM_BASE_PX);
    let rtl = Direction::global(cx).is_rtl();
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

/// One chip of a [`tab_strip`] without a watched-folder icon.
pub fn strip_tab(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    focus: Option<&FocusHandle>,
    theme: &MonoTheme,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    strip_tab_with_folder(id, label, selected, false, focus, theme, cx)
}

/// One chip of a [`tab_strip`] rendering a `12px` (`ICON_SIZE_XS`) leading [`IconName::Folder`]
/// **only** when `is_watched_folder` is `true` (custom playlists render zero leading icon).
pub fn strip_tab_with_folder(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    is_watched_folder: bool,
    focus: Option<&FocusHandle>,
    theme: &MonoTheme,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    let theme = *theme;
    let icon_color = if selected { theme.fg } else { theme.fg_3 };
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
                .focus_visible(move |style| style.border_color(theme.focus))
                .when(!selected, |this| {
                    this.hover(move |style| style.bg(theme.tab_hover_bg).text_color(theme.fg))
                })
        })
        .when(is_watched_folder, |this| {
            this.child(
                div()
                    .id("watched-folder-icon")
                    .test_support()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .child(Icon::new(IconName::Folder).xsmall().text_color(icon_color)),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, Context, Render, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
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
                            .tab(NavTab::new("nav-b", "Beta", &self.focus[1]).depth(1))
                            .group("Extensions")
                            .tab(NavTab::new("nav-c", "Gamma", &self.focus[2]).depth(2))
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
                        .child(strip_tab_with_folder(
                            "strip-a",
                            "Watched Music",
                            true,
                            true,
                            Some(&self.strip_focus),
                            &self.theme,
                            cx,
                        ))
                        .child(strip_tab(
                            "strip-b",
                            "Custom List",
                            false,
                            None,
                            &self.theme,
                            cx,
                        )),
                )
        }
    }

    fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Rc<RefCell<Vec<usize>>>) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let selections = Rc::new(RefCell::new(Vec::new()));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(320.), px(240.))),
            |_, cx| {
                cx.new(|cx| NavHarness {
                    selected: 0,
                    focus: std::array::from_fn(|_| cx.focus_handle()),
                    strip_focus: cx.focus_handle(),
                    selections: Rc::clone(&selections),
                    theme,
                })
            },
        );
        (window, selections)
    }

    #[gpui_kit::test]
    fn nav_tabs_select_with_arrows_home_end_and_paint_28px_rows_with_vermilion_bar(
        cx: &mut TestAppContext,
    ) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let (window, selections) = open(cx);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("nav").role(), Some(Role::TabList));
            assert_eq!(window.find("nav").label(), Some("Sections"));
            assert_eq!(window.within("nav").find_all_by_role(Role::Tab).len(), 3);
            assert_eq!(window.find("nav-a").bounds().size.height, px(28.));
            assert_eq!(window.find("nav-a").selected(), Some(true));
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|q| q.background.as_solid() == Some(theme.accent)),
                "active NavTab must paint its 2.5x14px vermilion bar"
            );
            assert_eq!(window.find("nav-b").selected(), Some(false));
            assert_eq!(window.find("nav-c").label(), Some("Gamma"));
            assert!(texts(window).iter().any(|t| t.text() == "Extensions"));
            window.press("tab", cx);
            assert_eq!(window.find("nav-a").focused(), Some(true));
        })
        .expect("verify initial NavTabs");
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
                assert_eq!(window.find(expect).focused(), Some(true));
                assert_eq!(window.find(expect).selected(), Some(true));
            })
            .expect("navigate NavTabs");
        }
        assert_eq!(*selections.borrow(), [1, 2, 0, 2, 0, 2]);
    }

    #[gpui_kit::test]
    fn strip_tabs_render_folder_icon_only_when_watched_folder_is_true(cx: &mut TestAppContext) {
        let (window, _) = open(cx);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("strip").role(), Some(Role::TabList));
            let watched = window.find("strip-a");
            assert_eq!(watched.role(), Some(Role::Tab));
            assert_eq!(watched.selected(), Some(true));
            assert_eq!(
                window
                    .within("strip-a")
                    .find("watched-folder-icon")
                    .bounds()
                    .size
                    .width,
                px(12.)
            );

            let custom = window.find("strip-b");
            assert_ne!(custom.role(), Some(Role::Tab));
            assert!(
                window
                    .within("strip-b")
                    .try_find("watched-folder-icon")
                    .is_none(),
                "custom playlist tab must not render a folder icon"
            );
        })
        .expect("verify strip_tab watched-folder icon");
    }

    #[gpui_kit::test]
    fn nav_tabs_skip_disabled_items_support_typeahead_and_glide_indicator(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let selections = Rc::new(RefCell::new(Vec::new()));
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
        struct NavDisabledHarness {
            selected: usize,
            focus: [FocusHandle; 3],
            selections: Rc<RefCell<Vec<usize>>>,
            theme: MonoTheme,
        }
        impl Render for NavDisabledHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let view = cx.entity();
                let selections = Rc::clone(&self.selections);
                div().w(px(240.)).h(px(160.)).flex().child(
                    NavTabs::new("nav-slide", "Sections", self.theme)
                        .tab(NavTab::new("ns-a", "Audio", &self.focus[0]))
                        .tab(NavTab::new("ns-b", "Broken", &self.focus[1]).disabled(true))
                        .tab(NavTab::new("ns-c", "Output", &self.focus[2]))
                        .selected_index(self.selected)
                        .on_select(move |ix, _, cx| {
                            selections.borrow_mut().push(ix);
                            view.update(cx, |v, cx| {
                                v.selected = ix;
                                cx.notify();
                            });
                        }),
                )
            }
        }
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(280.), px(200.))),
            |_, cx| {
                cx.new(|cx| NavDisabledHarness {
                    selected: 0,
                    focus: std::array::from_fn(|_| cx.focus_handle()),
                    selections: Rc::clone(&selections),
                    theme,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            let _ = window.simulate_next_frame(cx);
            window.render_frame(cx);
            window.press("tab", cx);
            assert_eq!(window.find("ns-a").focused(), Some(true));
            window.press("down", cx);
            window.render_frame(cx);
            assert_eq!(
                entity.read(cx).selected,
                2,
                "down arrow must skip disabled item"
            );
            assert_eq!(window.find("ns-c").focused(), Some(true));

            // Typeahead 'a' skips back to Audio.
            window.input("a", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).selected, 0);
            // Typeahead 'b' only matches disabled row -> ignored.
            window.input("b", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).selected, 0);
        })
        .unwrap();

        cx.update_window(window, |_, window, cx| {
            window.press("down", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).selected, 2);
        })
        .unwrap();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(80));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let bar = window
                .find((ElementId::from("nav-slide"), "nav-indicator-bar"))
                .bounds();
            let row_a = window.find("ns-a").bounds();
            let row_c = window.find("ns-c").bounds();
            assert!(bar.origin.y > row_a.origin.y && bar.origin.y < row_c.origin.y);
        })
        .unwrap();
    }
}
