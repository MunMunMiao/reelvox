//! Tab strip, pane, and drop targets for one dock group.

mod context_menu;

use super::DockTabDragPayload;
use super::dock_tab_body::{BodyTab, DockTabBody};
use super::drop_zone::{DropZone, drop_zone, mirror_edge};
use super::zone_view::zone_id;
use crate::actions::CloseActiveTab;
use crate::plugins::{PluginRegistry, tab_icon};
use crate::state::{WorkbenchState, active_group_placement, localized_tab_title, split_placement};
use context_menu::TabContextMenu;
use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable, ElementExt, LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::component::Icon;
use gpui_kit::component::menu::{DropdownMenu, PopupMenu};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, Context, Entity, FocusHandle, IntoElement, MouseButton, ParentElement,
    Pixels, Render, SharedString, Styled, Subscription, Window, div, px, relative,
};
use rv_core::{DockZoneId, DropEdge, Placement, TabRecord};
use rv_ui_kit::components::{
    HorizontalTabStrip, HorizontalTabStripState, MonoButton, MonoButtonSize, MonoButtonVariant,
    MonoPopupMenuItem, strip_tab, strip_tab_overlay_close, tab_strip_bar,
};
use rv_ui_kit::theme::{MonoTheme, metrics};
use std::{cell::Cell, rc::Rc};

const TAB_MAX_W: Pixels = px(176.);
const TOOL_MENU_MIN_W: Pixels = px(180.);
const POPOUT_MENU_MIN_W: Pixels = px(220.);
const EMPTY_HINT_MAX_W: Pixels = px(260.);
const EMPTY_TOOL_BUTTON_H: Pixels = px(40.);
const GROUP_HEADER_HEIGHT: Pixels = px(34.);

struct DragGhost {
    label: SharedString,
    theme: rv_ui_kit::theme::MonoTheme,
    icon: IconName,
}

impl Render for DragGhost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .bg(theme.bg_elev)
            .border_1()
            .border_color(theme.border_strong)
            .rounded(px(theme.radius_sm))
            .shadow_md()
            .text_color(theme.fg)
            .text_size(metrics::FONT_SIZE_SM)
            .flex_row_dir(cx)
            .px_2()
            .py_1()
            .flex()
            .items_center()
            .gap_1()
            .child(self.icon)
            .child(self.label.clone())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GroupChrome {
    pub(super) traffic: bool,
    pub(super) drag_spacer: bool,
    pub(super) drawer_close: bool,
}

impl GroupChrome {
    pub(super) fn header_height(self) -> Pixels {
        GROUP_HEADER_HEIGHT
    }

    pub(super) fn split_child(
        self,
        horizontal: bool,
        rtl: bool,
        index: usize,
        last: usize,
    ) -> Self {
        let visual_left = if rtl { index == last } else { index == 0 };
        let at_top = horizontal || index == 0;
        Self {
            traffic: self.traffic && if horizontal { visual_left } else { at_top },
            drag_spacer: self.drag_spacer && at_top,
            drawer_close: self.drawer_close && if horizontal { index == last } else { at_top },
        }
    }
}

#[derive(Debug)]
pub(crate) struct DockGroupView {
    state: Entity<WorkbenchState>,
    zone: DockZoneId,
    id: Option<String>,
    is_popout: bool,
    chrome: GroupChrome,
    focus: FocusHandle,
    _focus_watch: Subscription,
    body: Option<Entity<DockTabBody>>,
    context: TabContextMenu,
    tabs_strip: HorizontalTabStripState,
    drop_preview: Option<DropZone>,
}

impl DockGroupView {
    pub(super) fn new(
        state: Entity<WorkbenchState>,
        zone: DockZoneId,
        is_popout: bool,
        id: Option<String>,
        chrome: GroupChrome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let _focus_watch = cx.on_focus_in(&focus, window, |group, _, cx| {
            if let Some(id) = &group.id {
                group
                    .state
                    .update(cx, |state, cx| state.focus_dock_group(group.zone, id, cx));
            }
        });
        let body = id.as_ref().map(|id| {
            cx.new(|cx| DockTabBody::new(state.clone(), BodyTab::Group(id.clone()), window, cx))
        });
        Self {
            state,
            zone,
            is_popout,
            id,
            chrome,
            focus,
            _focus_watch,
            body,
            context: TabContextMenu::new(cx),
            tabs_strip: HorizontalTabStripState::new(),
            drop_preview: None,
        }
    }

    pub(super) fn set_chrome(&mut self, chrome: GroupChrome, cx: &mut Context<Self>) {
        if self.chrome != chrome {
            self.chrome = chrome;
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn body_for_test(&self) -> Option<gpui_kit::WeakEntity<DockTabBody>> {
        self.body.as_ref().map(Entity::downgrade)
    }

    #[cfg(test)]
    pub(crate) fn show_tab_context_for_test(
        &mut self,
        tab_id: String,
        at: gpui_kit::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.show_tab_context(tab_id, at, cx);
    }

    fn element_id(&self, suffix: &str) -> SharedString {
        self.id.as_ref().map_or_else(
            || zone_id(self.zone, suffix),
            |id| format!("dock-group-{id}-{suffix}").into(),
        )
    }

    fn close_active_tab(&self, cx: &mut Context<Self>) {
        let Some(id) = &self.id else { return };
        self.state.update(cx, |state, cx| {
            if let Some(tab) = state.active_tab_in_group(id) {
                state.request_close_dock_tab(tab.id.clone(), cx);
            }
        });
        if self.state.read(cx).modal_open() {
            cx.defer(crate::app::focus_main_window);
        }
    }

    fn receive_drop(
        &mut self,
        payload: &DockTabDragPayload,
        drop: DropZone,
        cx: &mut Context<Self>,
    ) {
        if self.drop_preview.take().is_some() {
            cx.notify();
        }
        self.state.update(cx, |state, cx| {
            let docks = &state.workspace().docks;
            let Some(source) = docks.locate(&payload.tab_id) else {
                return;
            };
            if source.group_id != payload.from_group_id {
                return;
            }
            let Some(group_id) = &self.id else {
                state.move_tab(
                    payload.tab_id.clone(),
                    self.zone,
                    active_group_placement(),
                    cx,
                );
                return;
            };
            let from_here = source.group_id == *group_id;
            let placement = match drop {
                DropZone::Center if from_here => return,
                DropZone::Center => Placement::Into {
                    group_id: group_id.clone(),
                    index: None,
                },
                DropZone::Edge(edge) => split_placement(group_id.clone(), edge),
                DropZone::Strip { index } if from_here => {
                    let to = index - usize::from(source.index < index);
                    state.reorder_dock_tab(group_id, source.index, to, cx);
                    return;
                }
                DropZone::Strip { index } => Placement::Into {
                    group_id: group_id.clone(),
                    index: Some(index),
                },
            };
            state.move_tab(payload.tab_id.clone(), self.zone, placement, cx);
        });
    }

    fn body(
        &self,
        tab_count: usize,
        theme: &MonoTheme,
        rtl: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let slot = div()
            .id(self.element_id("body"))
            .test_support()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .on_prepaint({
                let bounds = bounds.clone();
                move |rect, _, _| bounds.set(rect)
            })
            .on_drag_move::<DockTabDragPayload>(cx.listener(
                move |this, event: &gpui_kit::DragMoveEvent<DockTabDragPayload>, _, cx| {
                    let point = event.event.position;
                    let source = &event.drag(cx).from_group_id;
                    let from_here = this.id.as_ref() == Some(source);
                    let preview = event
                        .bounds
                        .contains(&point)
                        .then(|| drop_zone(event.bounds, point, rtl))
                        .filter(|drop| match drop {
                            DropZone::Edge(_) => {
                                this.id.is_some() && !(from_here && tab_count == 1)
                            }
                            DropZone::Center => !from_here,
                            DropZone::Strip { .. } => false,
                        });
                    if this.drop_preview != preview {
                        this.drop_preview = preview;
                        cx.notify();
                    }
                },
            ))
            .on_drop(
                cx.listener(move |this, payload: &DockTabDragPayload, window, cx| {
                    let drop = drop_zone(bounds.get(), window.mouse_position(), rtl);
                    this.receive_drop(payload, drop, cx);
                }),
            );
        slot.when_some(self.body.clone(), |slot, body| slot.child(body))
            .when(self.body.is_none(), |slot| {
                slot.child(empty_dock(self.zone, theme, self.state.clone(), cx))
            })
            .when_some(self.drop_preview, |slot, drop| {
                let preview = div()
                    .id(self.element_id("drop-preview"))
                    .test_support()
                    .absolute()
                    .bg(theme.accent.opacity(0.22))
                    .border_1()
                    .border_color(theme.accent.opacity(0.55));
                let half = relative(0.5);
                slot.child(match drop {
                    DropZone::Center | DropZone::Strip { .. } => preview.inset_0(),
                    DropZone::Edge(edge) => match mirror_edge(edge, rtl) {
                        DropEdge::Left => preview.top_0().bottom_0().left_0().w(half),
                        DropEdge::Right => preview.top_0().bottom_0().right_0().w(half),
                        DropEdge::Top => preview.left_0().right_0().top_0().h(half),
                        DropEdge::Bottom => preview.left_0().right_0().bottom_0().h(half),
                    },
                })
            })
    }
}

impl Render for DockGroupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !cx.has_active_drag() {
            self.drop_preview = None;
        }
        let snapshot = self.state.read(cx);
        let theme = snapshot.mono_theme();
        let rtl = snapshot.is_rtl();
        let active = self
            .id
            .as_deref()
            .and_then(|id| snapshot.active_tab_in_group(id))
            .map(|tab| tab.id.clone());
        let tabs = self
            .id
            .as_deref()
            .and_then(|id| snapshot.workspace().docks.group_tabs(id))
            .unwrap_or_default()
            .iter()
            .filter_map(|id| snapshot.workspace().tabs.get(id).cloned())
            .collect::<Vec<_>>();
        let header = self.header(&tabs, active.as_deref(), &theme, window, cx);
        let body = self.body(tabs.len(), &theme, rtl, cx);
        let context = self.context_menu(&tabs, &theme, window, cx);
        let id = self.id.as_ref().map_or_else(
            || zone_id(self.zone, "empty-view"),
            |id| format!("dock-group-{id}").into(),
        );
        div()
            .id(id)
            .test_support()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .when(self.id.is_some(), |this| {
                this.key_context("DockGroup")
                    .track_focus(&self.focus)
                    .on_action(cx.listener(|this, _: &CloseActiveTab, _, cx| {
                        this.close_active_tab(cx);
                        cx.stop_propagation();
                    }))
            })
            .child(header)
            .child(body)
            .child(context)
    }
}

impl DockGroupView {
    fn header(
        &self,
        tabs: &[TabRecord],
        active: Option<&str>,
        theme: &rv_ui_kit::theme::MonoTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let state = self.state.clone();
        let zone = self.zone;
        let tab_count = tabs.len();
        let side_empty = matches!(zone, DockZoneId::Left | DockZoneId::Right) && tabs.is_empty();
        let panel = cx.entity();
        tab_strip_bar(self.element_id("header"), theme, cx)
            .flex_shrink_0()
            .min_w_0()
            .overflow_hidden()
            .justify_between()
            .gap_1()
            .px_1()
            .when(tabs.is_empty(), |this| {
                this.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, event: &gpui_kit::MouseDownEvent, window, cx| {
                        this.show_add_context(event.position, window, cx);
                        cx.stop_propagation();
                    }),
                )
            })
            .on_drag_move::<DockTabDragPayload>(cx.listener(
                |this, event: &gpui_kit::DragMoveEvent<DockTabDragPayload>, _, cx| {
                    let viewport = this.tabs_strip.scroll_handle().bounds();
                    if viewport.contains(&event.event.position) {
                        this.tabs_strip.edge_auto_scroll(
                            event.event.position.x,
                            viewport,
                            this.state.read(cx).is_rtl(),
                        );
                        cx.notify();
                    }
                },
            ))
            .on_drop(
                cx.listener(move |group, payload: &DockTabDragPayload, _, cx| {
                    group.receive_drop(payload, DropZone::Strip { index: tab_count }, cx);
                }),
            )
            .child(
                HorizontalTabStrip::new(
                    self.element_id("tabs"),
                    None,
                    self.tabs_strip.clone(),
                    *theme,
                )
                .on_background_right_click({
                    let panel = panel.clone();
                    move |event, window, cx| {
                        panel.update(cx, |this, cx| {
                            this.show_add_context(event.position, window, cx)
                        });
                        cx.stop_propagation();
                    }
                })
                .children(tabs.iter().map(|tab| {
                    tab_chip(
                        tab,
                        active,
                        self.id.as_deref().expect("tabs belong to a group"),
                        tabs.len() > 1,
                        theme,
                        state.clone(),
                        panel.clone(),
                        window,
                        cx,
                    )
                })),
            )
            .child(
                div()
                    .id(self.element_id("actions"))
                    .test_support()
                    .flex_shrink_0()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap_1()
                    .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        MonoButton::icon_only(
                            self.element_id("add"),
                            IconName::Plus,
                            self.state.read(cx).t("shell.dock.openTab"),
                        )
                        .variant(MonoButtonVariant::Ghost)
                        .size(MonoButtonSize::Xs)
                        .build(theme, cx)
                        .dropdown_menu({
                            let state = state.clone();
                            let group_id = self.id.clone();
                            move |menu, window, cx| {
                                rv_ui_kit::components::dismiss_popup_menu_on_modal(window, cx);
                                add_menu(menu, zone, group_id.as_deref(), state.clone(), cx)
                            }
                        }),
                    )
                    .child(
                        MonoButton::icon_only(
                            self.element_id("overflow"),
                            IconName::ChevronDown,
                            self.state.read(cx).t("shell.dock.allTabs"),
                        )
                        .variant(MonoButtonVariant::Ghost)
                        .size(MonoButtonSize::Xs)
                        .build(theme, cx)
                        .disabled(tabs.is_empty())
                        .dropdown_menu({
                            let state = state.clone();
                            let tabs = tabs.to_vec();
                            let active = active.map(str::to_owned);
                            move |menu, window, cx| {
                                rv_ui_kit::components::dismiss_popup_menu_on_modal(window, cx);
                                overflow_menu(menu, &tabs, active.as_deref(), state.clone(), cx)
                            }
                        }),
                    )
                    .when(!self.is_popout, |this| {
                        let button = MonoButton::icon_only(
                            self.element_id("popout"),
                            IconName::ArrowUpRight,
                            state.read(cx).t(if zone == DockZoneId::Bottom {
                                "shell.dock.openInNewWindow"
                            } else {
                                "shell.dock.popoutTab"
                            }),
                        )
                        .variant(MonoButtonVariant::Ghost)
                        .size(MonoButtonSize::Xs)
                        .build(theme, cx)
                        .disabled(side_empty);
                        this.child(if zone == DockZoneId::Bottom {
                            let state = state.clone();
                            let active = active.map(str::to_owned);
                            button
                                .dropdown_menu(move |menu, window, cx| {
                                    rv_ui_kit::components::dismiss_popup_menu_on_modal(window, cx);
                                    bottom_popout_menu(menu, active.clone(), state.clone(), cx)
                                })
                                .into_any_element()
                        } else {
                            let state = state.clone();
                            let active = active.map(str::to_owned);
                            button
                                .on_click(move |_, _, cx| {
                                    if let Some(tab_id) = &active {
                                        state.update(cx, |state, cx| {
                                            state.open_popout_tab(tab_id.clone(), cx)
                                        });
                                    }
                                })
                                .into_any_element()
                        })
                    })
                    .when(self.chrome.drawer_close, |this| {
                        let state = state.clone();
                        this.child(
                            MonoButton::icon_only(
                                "right-drawer-close",
                                IconName::X,
                                state.read(cx).t("shell.close"),
                            )
                            .variant(MonoButtonVariant::Ghost)
                            .size(MonoButtonSize::Xs)
                            .build(theme, cx)
                            .on_click(move |_, _, cx| {
                                state.update(cx, |state, cx| {
                                    state.set_dock_open(DockZoneId::Right, false, cx)
                                });
                            }),
                        )
                    }),
            )
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "render helper for one dock tab chip, fed by the group's render pass"
)]
fn tab_chip(
    tab: &TabRecord,
    active: Option<&str>,
    group_id: &str,
    scroll_multiple: bool,
    theme: &rv_ui_kit::theme::MonoTheme,
    state: Entity<WorkbenchState>,
    group_view: Entity<DockGroupView>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let id = tab.id.clone();
    let title = localized_tab_title(state.read(cx), tab, cx);
    let dirty = state.read(cx).tab_dirty(&id, cx);
    let selected = active == Some(id.as_str());
    let icon = tab_icon(tab, cx);

    let drag = DockTabDragPayload {
        tab_id: id.clone(),
        from_group_id: group_id.to_owned(),
    };
    let group = SharedString::from(format!("dock-tab-group-{id}"));
    let focus = window
        .use_keyed_state(
            SharedString::from(format!("dock-tab-focus-{id}")),
            cx,
            |_, cx| cx.focus_handle(),
        )
        .read(cx)
        .clone();
    let bounds = Rc::new(Cell::new(Bounds::default()));
    strip_tab(
        SharedString::from(format!("dock-tab-{id}")),
        title.clone(),
        selected,
        Some(&focus),
        theme,
        cx,
    )
    .group(group.clone())
    .tab_index(0)
    .on_prepaint({
        let bounds = bounds.clone();
        move |rect, _, _| bounds.set(rect)
    })
    .when(scroll_multiple, |this| this.flex_shrink_0())
    .max_w(TAB_MAX_W)
    .min_w(px(0.))
    .px(metrics::SPACE_8)
    .on_key_down({
        let group_view = group_view.clone();
        let bounds = bounds.clone();
        let focus = focus.clone();
        let id = id.clone();
        move |event, window, cx| {
            if focus.is_focused(window)
                && (event.keystroke.key == "menu"
                    || (event.keystroke.key == "f10" && event.keystroke.modifiers.shift))
            {
                group_view.update(cx, |group, cx| {
                    group.show_tab_context(id.clone(), bounds.get().bottom_left(), cx)
                });
                cx.stop_propagation();
            }
        }
    })
    .capture_any_mouse_down({
        let group_view = group_view.clone();
        let id = id.clone();
        move |event: &gpui_kit::MouseDownEvent, window, cx| {
            if event.button == MouseButton::Right {
                group_view.update(cx, |group, cx| {
                    group.show_tab_context(id.clone(), event.position, cx)
                });
                window.prevent_default();
                cx.stop_propagation();
            } else if event.button == MouseButton::Left {
                window.prevent_default();
            }
        }
    })
    .on_click({
        let state = state.clone();
        let id = id.clone();
        move |_event, _window, cx| {
            state.update(cx, |state, cx| state.activate_dock_tab(&id, cx));
            cx.stop_propagation();
        }
    })
    .on_drag(drag, {
        let theme = *theme;
        let title = title.clone();
        move |_payload, _offset, _window, cx| {
            cx.new(|_| DragGhost {
                label: title.clone().into(),
                theme,
                icon,
            })
        }
    })
    .on_drop({
        let drop_id = id.clone();
        let state = state.clone();
        move |payload: &DockTabDragPayload, window, cx| {
            let snapshot = state.read(cx);
            let Some(target) = snapshot.workspace().docks.locate(&drop_id) else {
                return;
            };
            let x = window.mouse_position().x;
            let mid = bounds.get().center().x;
            let after = if snapshot.is_rtl() { x < mid } else { x > mid };
            let index = target.index + usize::from(after);
            group_view.update(cx, |group, cx| {
                group.receive_drop(payload, DropZone::Strip { index }, cx)
            });
        }
    })
    .child(icon)
    .child(
        div()
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .test_text(title.clone())
            .child(title),
    )
    .when(dirty, |this| {
        this.child(
            div()
                .id(SharedString::from(format!("dock-tab-dirty-{id}")))
                .test_support()
                .flex_shrink_0()
                .size(metrics::ICON_SIZE_3XS)
                .rounded_full()
                .bg(theme.warn),
        )
    })
    .child({
        let close = MonoButton::icon_only(
            SharedString::from(format!("dock-tab-close-{id}")),
            IconName::X,
            state.read(cx).t("shell.dock.closeTab"),
        )
        .variant(MonoButtonVariant::Ghost)
        .size(MonoButtonSize::Xs)
        .build_base(theme)
        .on_click({
            let state = state.clone();
            let id = id.clone();
            move |_event, _window, cx| {
                cx.stop_propagation();
                state.update(cx, |state, cx| state.request_close_dock_tab(id.clone(), cx));
                if state.read(cx).modal_open() {
                    cx.defer(crate::app::focus_main_window);
                }
            }
        });
        strip_tab_overlay_close(
            group,
            selected,
            focus.contains_focused(window, cx),
            theme,
            cx,
            close,
        )
    })
    .into_any_element()
}

fn add_menu(
    menu: PopupMenu,
    zone: DockZoneId,
    group_id: Option<&str>,
    state: Entity<WorkbenchState>,
    cx: &App,
) -> PopupMenu {
    let theme = state.read(cx).mono_theme();
    let registry = PluginRegistry::global(cx);
    let mut menu = menu.min_w(TOOL_MENU_MIN_W);
    let mut category = None;
    for (plugin, command) in registry.new_tab_entries() {
        let Some(entry) = registry.get(plugin) else {
            continue;
        };
        let manifest = entry.manifest();
        if category.is_some_and(|previous| previous != manifest.category) {
            menu = menu.separator();
        }
        category = Some(manifest.category);
        let state = state.clone();
        let group_id = group_id.map(str::to_owned);
        menu = menu.item(
            MonoPopupMenuItem::new(
                format!("dock-menu-{plugin}"),
                state.read(cx).t(manifest.name_key),
                theme,
            )
            .icon(manifest.icon)
            .on_click(move |_, _, cx| {
                state.update(cx, |state, cx| {
                    if group_id.is_some() {
                        state.run_plugin_command(
                            plugin,
                            command,
                            state.selection_invocation(),
                            group_id.clone(),
                            cx,
                        );
                    } else {
                        state.run_plugin_command_in_dock(plugin, command, zone, cx);
                    }
                });
            }),
        );
    }
    menu
}

fn overflow_menu(
    menu: PopupMenu,
    tabs: &[TabRecord],
    active: Option<&str>,
    state: Entity<WorkbenchState>,
    cx: &App,
) -> PopupMenu {
    let theme = state.read(cx).mono_theme();
    tabs.iter()
        .fold(menu.min_w(TOOL_MENU_MIN_W).scrollable(true), |menu, tab| {
            let id = tab.id.clone();
            let title = localized_tab_title(state.read(cx), tab, cx);
            let active = active == Some(id.as_str());
            let state = state.clone();
            menu.item(
                MonoPopupMenuItem::new(
                    SharedString::from(format!("dock-overflow-{id}")),
                    title,
                    theme,
                )
                .icon(tab_icon(tab, cx))
                .checked(active)
                .on_click(move |_, _, cx| {
                    state.update(cx, |state, cx| state.activate_dock_tab(&id, cx));
                }),
            )
        })
}

fn empty_dock(
    zone: DockZoneId,
    theme: &rv_ui_kit::theme::MonoTheme,
    state: Entity<WorkbenchState>,
    cx: &App,
) -> impl IntoElement {
    div()
        .id(zone_id(zone, "empty"))
        .test_support()
        .size_full()
        .overflow_y_scroll()
        .p_4()
        .child(
            // The wrapper is at least the pane height, so a short list centres inside it.
            // Once the launchers outgrow the pane the wrapper grows with them and the
            // scroll container starts at the top instead of clipping the first button.
            div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .min_h(relative(1.0))
                .w_full()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(metrics::SPACE_4)
                        .w_full()
                        .max_w(EMPTY_HINT_MAX_W)
                        .child(
                            div()
                                .px(metrics::SPACE_12)
                                .pb(metrics::SPACE_4)
                                .text_size(metrics::FONT_SIZE_SM)
                                .text_color(theme.fg_3)
                                .text_start(cx)
                                .child(state.read(cx).t("shell.dock.emptyHint")),
                        )
                        .children(
                            PluginRegistry::global(cx)
                                .new_tab_entries()
                                .into_iter()
                                .filter_map(|(plugin, command)| {
                                    let manifest =
                                        PluginRegistry::global(cx).get(plugin)?.manifest();
                                    let state = state.clone();
                                    let label = state.read(cx).t(manifest.name_key);
                                    Some(
                                        MonoButton::new(
                                            format!("empty-new-{plugin}"),
                                            label.clone(),
                                        )
                                        .variant(MonoButtonVariant::Ghost)
                                        .size(MonoButtonSize::Md)
                                        .custom_content()
                                        .on_press(move |_, cx| {
                                            state.update(cx, |state, cx| {
                                                state.run_plugin_command_in_dock(
                                                    plugin, command, zone, cx,
                                                )
                                            });
                                        })
                                        .build_base(theme)
                                        .w_full()
                                        .h(EMPTY_TOOL_BUTTON_H)
                                        .px(metrics::SPACE_12)
                                        .rounded(px(theme.radius_md))
                                        .flex_row_dir(cx)
                                        .items_center()
                                        .justify_start()
                                        .gap(metrics::SPACE_10)
                                        .text_size(metrics::FONT_SIZE_MD)
                                        .font_weight(gpui_kit::FontWeight::NORMAL)
                                        .child(
                                            Icon::new(manifest.icon)
                                                .size(metrics::ICON_SIZE_LG)
                                                .flex_shrink_0(),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .text_start(cx)
                                                .test_text(label.clone())
                                                .child(label),
                                        ),
                                    )
                                }),
                        ),
                ),
        )
}

fn bottom_popout_menu(
    menu: PopupMenu,
    active: Option<String>,
    state: Entity<WorkbenchState>,
    cx: &App,
) -> PopupMenu {
    let theme = state.read(cx).mono_theme();
    let tab_label = state.read(cx).t("shell.dock.popoutTab");
    let dock_label = state.read(cx).t("shell.dock.popoutBottomDock");
    menu.min_w(POPOUT_MENU_MIN_W)
        .item(
            MonoPopupMenuItem::new("dock-menu-popout-tab", tab_label, theme)
                .icon(IconName::ArrowUpRight)
                .disabled(active.is_none())
                .on_click({
                    let state = state.clone();
                    move |_, _, cx| {
                        if let Some(id) = active.clone() {
                            state.update(cx, |state, cx| state.open_popout_tab(id, cx));
                        }
                    }
                }),
        )
        .separator()
        .item(
            MonoPopupMenuItem::new("dock-menu-popout-bottom", dock_label, theme)
                .icon(IconName::PanelBottom)
                .on_click(move |_, _, cx| state.update(cx, WorkbenchState::popout_bottom_dock)),
        )
}
