use super::DockGroupView;
use crate::plugins::PluginRegistry;
use crate::state::{SettingsTab, WorkbenchState, active_group_placement};
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, Placement as PopoverPlacement};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::{Icon, kbd::Kbd};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, DismissEvent, Entity, FocusHandle, Focusable, KeyDownEvent, Keystroke,
    ParentElement, Pixels, Point, ScrollHandle, Subscription, Window, point, px,
};
use rv_core::{DockZoneId, DropEdge, SupportedPlatform, TabRecord, current_platform};
use rv_ui_kit::components::{
    AnchoredPopover, ContextPopup, MonoMenuRow, PopoverAlign, mono_menu_separator,
    mono_menu_surface, move_menu_focus,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

const MOVE_MENU_MIN_W: Pixels = px(200.);

#[derive(Debug)]
enum ContextTarget {
    Tab(Point<Pixels>),
    Plugins(Point<Pixels>, Entity<PopupMenu>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Submenu {
    Move,
    OpenPanel,
}

#[derive(Debug)]
pub(super) struct TabContextMenu {
    target: Option<ContextTarget>,
    focus: FocusHandle,
    move_focus: FocusHandle,
    open_panel_focus: FocusHandle,
    submenu_focus: FocusHandle,
    submenu_scroll: ScrollHandle,
    submenu: Option<Submenu>,
    dismiss: Option<Subscription>,
}

impl TabContextMenu {
    pub(super) fn new(cx: &App) -> Self {
        Self {
            target: None,
            focus: cx.focus_handle(),
            move_focus: cx.focus_handle(),
            open_panel_focus: cx.focus_handle(),
            submenu_focus: cx.focus_handle(),
            submenu_scroll: ScrollHandle::new(),
            submenu: None,
            dismiss: None,
        }
    }
}

impl DockGroupView {
    pub(super) fn show_tab_context(
        &mut self,
        tab_id: String,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !self.is_popout && self.state.read(cx).dialog_open() {
            return;
        }
        self.context.target = Some(ContextTarget::Tab(at));
        self.context.submenu = None;
        self.state.update(cx, |state, cx| {
            state.set_context_tab(Some(tab_id), Some(self.zone), cx)
        });
        cx.notify();
    }

    fn dismiss_tab_context(&mut self, cx: &mut Context<Self>) {
        self.context.target = None;
        self.context.submenu = None;
        self.state
            .update(cx, |state, cx| state.set_context_tab(None, None, cx));
        cx.notify();
    }

    fn context_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let rtl = self.state.read(cx).is_rtl();
        let (forward, back) = if rtl {
            ("left", "right")
        } else {
            ("right", "left")
        };
        let in_submenu = self.context.submenu_focus.contains_focused(window, cx);
        if in_submenu && (key == back || key == "escape") {
            self.close_submenu(window, cx);
        } else if key == "escape" {
            self.dismiss_tab_context(cx);
        } else if key == forward && self.context.move_focus.is_focused(window) {
            self.open_submenu(Submenu::Move, window, cx);
        } else if key == forward && self.context.open_panel_focus.is_focused(window) {
            self.open_submenu(Submenu::OpenPanel, window, cx);
        } else {
            let scope = if in_submenu {
                &self.context.submenu_focus
            } else {
                &self.context.focus
            };
            move_menu_focus(scope, event, window, cx);
            return;
        }
        cx.stop_propagation();
    }

    fn open_submenu(&mut self, submenu: Submenu, window: &mut Window, cx: &mut Context<Self>) {
        self.context.submenu = Some(submenu);
        self.context.submenu_focus.focus(window, cx);
        cx.notify();
    }

    fn close_submenu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.context.submenu.take();
        if self.context.submenu_focus.contains_focused(window, cx) {
            match previous {
                Some(Submenu::OpenPanel) => self.context.open_panel_focus.focus(window, cx),
                _ => self.context.move_focus.focus(window, cx),
            }
        }
        cx.notify();
    }

    pub(super) fn show_add_context(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_popout && self.state.read(cx).dialog_open() {
            return;
        }
        window.prevent_default();
        self.dismiss_tab_context(cx);
        let origin = window.focused(cx);
        let popup = PopupMenu::build(window, cx, |menu, _, cx| {
            super::add_menu(menu, self.zone, self.id.as_deref(), self.state.clone(), cx)
                .when_some(origin, |menu, origin| menu.action_context(origin))
        });
        self.context.dismiss = Some(cx.subscribe(&popup, |this, _, _: &DismissEvent, cx| {
            this.dismiss_tab_context(cx);
        }));
        popup.focus_handle(cx).focus(window, cx);
        self.context.target = Some(ContextTarget::Plugins(at, popup));
        cx.notify();
    }

    pub(super) fn context_menu(
        &mut self,
        tabs: &[TabRecord],
        theme: &MonoTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ContextPopup {
        let snapshot = self.state.read(cx);
        let allowed = self.is_popout || !snapshot.dialog_open();
        if allowed && let Some(ContextTarget::Plugins(at, popup)) = &self.context.target {
            let menu = cx.entity();
            return ContextPopup::popup_menu(
                self.element_id("context-menu"),
                *at,
                popup.clone(),
                *theme,
            )
            .on_close(move |_, cx| menu.update(cx, |this, cx| this.dismiss_tab_context(cx)));
        }
        let tab = match self.context.target {
            Some(ContextTarget::Tab(at)) if allowed => Some(at),
            _ => None,
        }
        .zip(snapshot.context_tab_id())
        .and_then(|(at, id)| tabs.iter().find(|tab| tab.id == id).map(|tab| (at, tab)));
        let Some(((at, tab), group_id)) = tab.zip(self.id.clone()) else {
            self.context.target = None;
            self.context.submenu = None;
            return ContextPopup::new(self.element_id("context-menu"), Point::default(), *theme)
                .open(false);
        };
        let theme = *theme;
        let at = point(at.x.max(metrics::SPACE_8), at.y.max(metrics::SPACE_8));
        let rtl = snapshot.is_rtl();
        let tab_id = tab.id.clone();
        let settings = PluginRegistry::global(cx)
            .get(&tab.plugin)
            .and_then(|plugin| {
                let manifest = plugin.manifest();
                Some(SettingsTab::Plugin {
                    plugin: manifest.id,
                    page: manifest.settings_pages.first()?.id,
                })
            });
        let can_close_right = !snapshot.tabs_to_right(&group_id, &tab_id).is_empty();
        let max_height = (window.viewport_size().height - metrics::SPACE_16).max(px(0.));
        // The anchored host rounds its offset to whole logical pixels.
        let fit_padding = metrics::SPACE_8 + metrics::SPACE_1 * 0.5;
        let menu = cx.entity();
        let close_move_on_hover = {
            let menu = menu.clone();
            move |hovered: &bool, window: &mut Window, cx: &mut App| {
                if *hovered && menu.read(cx).context.submenu.is_some() {
                    menu.update(cx, |this, cx| this.close_submenu(window, cx));
                }
            }
        };
        let host = ContextPopup::new(self.element_id("context-menu"), at, theme)
            .surface(false)
            .role(None)
            .margin(px(0.))
            .pe(fit_padding, cx)
            .pb(metrics::SPACE_8)
            .focus_handle(self.context.focus.clone())
            .close_on_escape(false)
            .on_key_down({
                let menu = menu.clone();
                move |event, window, cx| {
                    menu.update(cx, |this, cx| this.context_key(event, window, cx))
                }
            })
            .on_close({
                let menu = menu.clone();
                move |window, cx| {
                    menu.update(cx, |this, cx| {
                        if this.context.submenu.is_none()
                            || this.state.read(cx).dialog_open()
                            || !this
                                .context
                                .submenu_scroll
                                .bounds()
                                .contains(&window.mouse_position())
                        {
                            this.dismiss_tab_context(cx);
                        }
                    })
                }
            });
        let mut popup = mono_menu_surface("popup-menu", &theme)
            .min_w(MOVE_MENU_MIN_W)
            .max_h(max_height)
            .overflow_y_scroll();
        let close_shortcut = if current_platform() == SupportedPlatform::Darwin {
            "cmd-w"
        } else {
            "ctrl-w"
        };
        let close = self
            .command_row(
                "dock-menu-close",
                "shell.dock.closeTab",
                IconName::X,
                true,
                true,
                theme,
                menu.clone(),
                {
                    let tab_id = tab_id.clone();
                    move |state, cx| state.request_close_dock_tab(tab_id.clone(), cx)
                },
                cx,
            )
            .on_hover(close_move_on_hover.clone());
        popup = popup
            .child(
                close.when_some(Keystroke::parse(close_shortcut).ok(), |row, key| {
                    row.trailing(Kbd::new(key).appearance(false).text_color(theme.fg_3))
                }),
            )
            .child(
                self.command_row(
                    "dock-menu-close-others",
                    "shell.dock.closeOtherTabs",
                    IconName::X,
                    tabs.len() > 1,
                    true,
                    theme,
                    menu.clone(),
                    {
                        let tab_id = tab_id.clone();
                        move |state, cx| state.request_close_other_dock_tabs(&tab_id, cx)
                    },
                    cx,
                )
                .on_hover(close_move_on_hover.clone()),
            )
            .child(
                self.command_row(
                    "dock-menu-close-right",
                    "shell.dock.closeRight",
                    IconName::X,
                    can_close_right,
                    true,
                    theme,
                    menu.clone(),
                    {
                        let tab_id = tab_id.clone();
                        move |state, cx| state.close_tabs_to_right(&group_id, &tab_id, cx)
                    },
                    cx,
                )
                .on_hover(close_move_on_hover.clone()),
            )
            .child(mono_menu_separator(&theme));

        for (id, label, edge, icon) in [
            (
                "dock-menu-split-right",
                "shell.dock.splitRight",
                DropEdge::Right,
                IconName::ArrowRight,
            ),
            (
                "dock-menu-split-down",
                "shell.dock.splitDown",
                DropEdge::Bottom,
                IconName::ArrowDown,
            ),
            (
                "dock-menu-split-left",
                "shell.dock.splitLeft",
                DropEdge::Left,
                IconName::ArrowLeft,
            ),
            (
                "dock-menu-split-up",
                "shell.dock.splitUp",
                DropEdge::Top,
                IconName::ArrowUp,
            ),
        ] {
            let tab_id = tab_id.clone();
            let edge = super::mirror_edge(edge, rtl);
            popup = popup.child(
                self.command_row(
                    id,
                    label,
                    icon,
                    tabs.len() > 1,
                    false,
                    theme,
                    menu.clone(),
                    move |state, cx| {
                        state.split_tab(&tab_id, edge, cx);
                    },
                    cx,
                )
                .on_hover(close_move_on_hover.clone()),
            );
        }
        popup = popup
            .child(mono_menu_separator(&theme))
            .child(self.move_menu(&tab_id, theme, rtl, menu.clone(), cx))
            .child(self.open_panel_menu(theme, rtl, menu.clone(), cx))
            .child(
                self.command_row(
                    "dock-menu-popout",
                    "shell.dock.popoutTab",
                    IconName::ArrowUpRight,
                    true,
                    false,
                    theme,
                    menu.clone(),
                    move |state, cx| {
                        state.open_popout_tab(tab_id.clone(), cx);
                    },
                    cx,
                )
                .on_hover(close_move_on_hover.clone()),
            );

        host.child(popup.when_some(settings, |popup, tab| {
            popup.child(mono_menu_separator(&theme)).child(
                self.command_row(
                    "dock-menu-plugin-settings",
                    "shell.dock.pluginSettings",
                    IconName::Settings,
                    true,
                    false,
                    theme,
                    menu,
                    move |state, cx| state.open_settings(tab, cx),
                    cx,
                )
                .on_hover(close_move_on_hover),
            )
        }))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "each dock context row supplies its label, icon and action"
    )]
    fn command_row(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        label: &str,
        icon: IconName,
        enabled: bool,
        destructive: bool,
        theme: MonoTheme,
        menu: gpui_kit::Entity<Self>,
        action: impl Fn(&mut WorkbenchState, &mut Context<WorkbenchState>) + 'static,
        cx: &App,
    ) -> MonoMenuRow {
        MonoMenuRow::new(id, self.state.read(cx).t(label), theme)
            .icon(Some(icon))
            .disabled(!enabled)
            .destructive(destructive)
            .tab_stop(enabled)
            .on_click({
                let menu = menu.clone();
                move |_, _, cx| {
                    menu.update(cx, |this, cx| {
                        this.dismiss_tab_context(cx);
                        this.state.update(cx, |state, cx| action(state, cx));
                        if this.state.read(cx).modal_open() {
                            cx.defer(crate::app::focus_main_window);
                        }
                    });
                }
            })
    }

    fn move_menu(
        &self,
        tab_id: &str,
        theme: MonoTheme,
        rtl: bool,
        menu: gpui_kit::Entity<Self>,
        cx: &App,
    ) -> AnchoredPopover {
        let state = self.state.read(cx);
        let show = self.context.submenu == Some(Submenu::Move);
        let trigger = MonoMenuRow::new("dock-menu-move-to", state.t("shell.dock.moveTo"), theme)
            .icon(IconName::ArrowUpRight)
            .focus_handle(&self.context.move_focus)
            .aria_expanded(show)
            .trailing(
                Icon::new(if rtl {
                    IconName::ChevronLeft
                } else {
                    IconName::ChevronRight
                })
                .size(metrics::ICON_SIZE_SM)
                .text_color(theme.fg_3),
            )
            .on_hover({
                let menu = menu.clone();
                move |hovered, _, cx| {
                    if *hovered {
                        menu.update(cx, |this, cx| {
                            this.context.submenu = Some(Submenu::Move);
                            cx.notify();
                        });
                    }
                }
            })
            .on_click({
                let menu = menu.clone();
                move |_, window, cx| {
                    menu.update(cx, |this, cx| this.open_submenu(Submenu::Move, window, cx))
                }
            });
        let rows = [
            (
                "dock-menu-move-left",
                DockZoneId::Left,
                "shell.dock.moveToLeft",
                IconName::PanelLeft,
            ),
            (
                "dock-menu-move-right",
                DockZoneId::Right,
                "shell.dock.moveToRight",
                IconName::PanelRight,
            ),
            (
                "dock-menu-move-bottom",
                DockZoneId::Bottom,
                "shell.dock.moveToBottom",
                IconName::PanelBottom,
            ),
        ]
        .into_iter()
        .filter(|(_, zone, _, _)| *zone != self.zone)
        .map(|(id, zone, label, icon)| {
            let tab_id = tab_id.to_owned();
            self.command_row(
                id,
                label,
                icon,
                true,
                false,
                theme,
                menu.clone(),
                move |state, cx| {
                    state.move_tab(tab_id.clone(), zone, active_group_placement(), cx);
                },
                cx,
            )
        });
        AnchoredPopover::new("dock-move-to-menu", theme)
            .open(show)
            .placement(if rtl {
                PopoverPlacement::Left
            } else {
                PopoverPlacement::Right
            })
            .align(PopoverAlign::Start)
            .offset(metrics::SPACE_4)
            .surface(false)
            .role(None)
            .scrollable(false)
            .auto_focus(false)
            .close_on_escape(false)
            .close_on_outside_press(false)
            .trigger(trigger)
            .child(
                mono_menu_surface("dock-move-to-items", &theme)
                    .min_w(MOVE_MENU_MIN_W)
                    .track_focus(&self.context.submenu_focus)
                    .track_scroll(&self.context.submenu_scroll)
                    .overflow_y_scroll()
                    .children(rows),
            )
    }

    fn open_panel_menu(
        &self,
        theme: MonoTheme,
        rtl: bool,
        menu: Entity<Self>,
        cx: &App,
    ) -> AnchoredPopover {
        let show = self.context.submenu == Some(Submenu::OpenPanel);
        let trigger = MonoMenuRow::new(
            "dock-menu-open-panel",
            self.state.read(cx).t("shell.dock.openTab"),
            theme,
        )
        .icon(IconName::Plus)
        .focus_handle(&self.context.open_panel_focus)
        .aria_expanded(show)
        .trailing(
            Icon::new(if rtl {
                IconName::ChevronLeft
            } else {
                IconName::ChevronRight
            })
            .size(metrics::ICON_SIZE_SM)
            .text_color(theme.fg_3),
        )
        .on_hover({
            let menu = menu.clone();
            move |hovered, _, cx| {
                if *hovered {
                    menu.update(cx, |this, cx| {
                        this.context.submenu = Some(Submenu::OpenPanel);
                        cx.notify();
                    });
                }
            }
        })
        .on_click({
            let menu = menu.clone();
            move |_, window, cx| {
                menu.update(cx, |this, cx| {
                    this.open_submenu(Submenu::OpenPanel, window, cx)
                })
            }
        });
        let registry = PluginRegistry::global(cx);
        let mut category = None;
        let mut items = mono_menu_surface("dock-open-panel-items", &theme)
            .min_w(MOVE_MENU_MIN_W)
            .track_focus(&self.context.submenu_focus)
            .track_scroll(&self.context.submenu_scroll)
            .overflow_y_scroll();
        for (plugin, command) in registry.new_tab_entries() {
            let Some(entry) = registry.get(plugin) else {
                continue;
            };
            let manifest = entry.manifest();
            if category.is_some_and(|previous| previous != manifest.category) {
                items = items.child(mono_menu_separator(&theme));
            }
            category = Some(manifest.category);
            let group_id = self.id.clone();
            items = items.child(self.command_row(
                format!("dock-menu-{plugin}"),
                manifest.name_key,
                manifest.icon,
                true,
                false,
                theme,
                menu.clone(),
                move |state, cx| {
                    state.run_plugin_command(
                        plugin,
                        command,
                        state.selection_invocation(),
                        group_id.clone(),
                        cx,
                    );
                },
                cx,
            ));
        }
        AnchoredPopover::new("dock-open-panel-menu", theme)
            .open(show)
            .placement(if rtl {
                PopoverPlacement::Left
            } else {
                PopoverPlacement::Right
            })
            .align(PopoverAlign::Start)
            .offset(metrics::SPACE_4)
            .surface(false)
            .role(None)
            .scrollable(false)
            .auto_focus(false)
            .close_on_escape(false)
            .close_on_outside_press(false)
            .trigger(trigger)
            .child(items)
    }
}
