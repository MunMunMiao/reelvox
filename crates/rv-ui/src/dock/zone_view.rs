//! One dock zone and the weighted split tree it contains.

use super::group_view::{DockGroupView, GroupChrome};
use super::popout_window_view::POPOUT_TITLEBAR_HEIGHT;
use super::split_handle::{HANDLE_THICKNESS, SplitGeometry, SplitResizeHandle};
use crate::layout::{DOCK_RESIZE_HANDLE_THICKNESS, PanelResizeHandle, ResizeEdge};
use crate::plugins::PluginRegistry;
use crate::state::{DockLayoutSlice, WorkbenchState};
use gpui_kit::base::{LogicalStyledExt, TestSupportExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, IntoElement, Pixels, Render, SharedString, Size, Subscription,
    Window, div, px, size,
};
use rv_core::{DockNode, DockZoneId, SplitAxis};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

#[derive(Debug)]
pub(crate) struct DockZoneView {
    state: Entity<WorkbenchState>,
    dock_layout: Entity<DockLayoutSlice>,
    zone: DockZoneId,
    is_popout: bool,
    resize: Entity<PanelResizeHandle>,
    groups: HashMap<String, Entity<DockGroupView>>,
    empty: Option<Entity<DockGroupView>>,
    _dock_layout_watch: Subscription,
    #[cfg(test)]
    pub(crate) render_count_for_test: usize,
}

impl DockZoneView {
    pub(crate) fn pane_size(
        layout: &DockLayoutSlice,
        tab_id: &str,
        window: &Window,
    ) -> Size<Pixels> {
        let viewport = window.viewport_size();
        let content_height = viewport.height - px(crate::menu::IN_WINDOW_MENU_HEIGHT);
        let popout_height = content_height - px(POPOUT_TITLEBAR_HEIGHT);
        let docks = &layout.dock_zones;
        let Some(location) = docks.locate(tab_id) else {
            return if layout.tab_is_popped_out(tab_id) {
                size(viewport.width, popout_height.max(px(0.)))
            } else {
                viewport
            };
        };
        let zone = location.zone;
        let in_drawer = zone == DockZoneId::Right && layout.right_drawer_open();
        let popout = zone == DockZoneId::Bottom && layout.bottom_popped_out();
        let widths = layout.dock_track_widths(in_drawer);
        let resize = DOCK_RESIZE_HANDLE_THICKNESS + px(1.);
        let stage_height =
            content_height - px(rv_core::TOP_BAR_HEIGHT as f32) - px(rv_core::FOOTER_HEIGHT as f32);
        let zone_size = match zone {
            DockZoneId::Left => size(px(widths.left as f32) - resize, stage_height),
            DockZoneId::Right => size(px(widths.right as f32) - resize, stage_height),
            DockZoneId::Bottom if popout => size(viewport.width, popout_height - px(1.)),
            DockZoneId::Bottom => size(
                viewport.width - px((widths.left + widths.right) as f32),
                px(layout.bottom_dock_height()) - resize,
            ),
        };
        let rtl = layout.is_rtl();
        let chrome = zone_chrome(popout, in_drawer);
        docks
            .zone(zone)
            .root
            .as_ref()
            .and_then(|root| {
                group_pane_size(root, &location.group_id, zone_size, chrome, rtl, layout)
            })
            .unwrap_or(viewport)
    }

    pub(crate) fn new(
        state: Entity<WorkbenchState>,
        zone: DockZoneId,
        is_popout: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let edge = match zone {
            DockZoneId::Left => ResizeEdge::Left,
            DockZoneId::Right => ResizeEdge::Right,
            DockZoneId::Bottom => ResizeEdge::Top,
        };
        let dock_layout = state.read(cx).dock_layout_slice().clone();
        let _dock_layout_watch = cx.observe(&dock_layout, |this, layout, cx| {
            if layout
                .read(cx)
                .split_drag_zone()
                .is_none_or(|zone| zone == this.zone)
            {
                cx.notify();
            }
        });
        let resize = cx.new(|cx| PanelResizeHandle::new(state.clone(), edge, cx));
        Self {
            state,
            dock_layout,
            zone,
            is_popout,
            resize,
            groups: HashMap::new(),
            empty: None,
            _dock_layout_watch,
            #[cfg(test)]
            render_count_for_test: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn group_for_test(&self, group: &str) -> Entity<DockGroupView> {
        self.groups.get(group).expect("mounted dock group").clone()
    }

    fn render_node(
        &mut self,
        node: &DockNode,
        chrome: GroupChrome,
        rtl: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Size<Pixels>) {
        match node {
            DockNode::Group { id, tab_ids, .. } => {
                let group = self.groups.entry(id.clone()).or_insert_with(|| {
                    cx.new(|cx| {
                        DockGroupView::new(
                            self.state.clone(),
                            self.zone,
                            self.is_popout,
                            Some(id.clone()),
                            chrome,
                            window,
                            cx,
                        )
                    })
                });
                group.update(cx, |group, cx| group.set_chrome(chrome, cx));
                let snapshot = self.state.read(cx);
                let registry = PluginRegistry::global(cx);
                let min = tab_ids
                    .iter()
                    .filter_map(|id| snapshot.workspace().tabs.get(id))
                    .filter_map(|tab| registry.get(&tab.plugin))
                    .map(|plugin| plugin.manifest().min_size)
                    .fold(Size::default(), |min: Size<Pixels>, size| Size {
                        width: min.width.max(size.width),
                        height: min.height.max(size.height),
                    });
                (group.clone().into_any_element(), min)
            }
            DockNode::Split {
                id,
                axis,
                children,
                weights,
            } => {
                let horizontal = *axis == SplitAxis::Horizontal;
                let last = children.len() - 1;
                let rendered = children
                    .iter()
                    .enumerate()
                    .map(|(index, child)| {
                        let child_chrome = chrome.split_child(horizontal, rtl, index, last);
                        self.render_node(child, child_chrome, rtl, window, cx)
                    })
                    .collect::<Vec<_>>();
                let mut minimums = Vec::with_capacity(children.len());
                let mut across = px(0.);
                for (_, min) in &rendered {
                    let (along, cross) = if horizontal {
                        (min.width, min.height)
                    } else {
                        (min.height, min.width)
                    };
                    minimums.push(along.as_f32());
                    across = across.max(cross);
                }
                let along = px(minimums.iter().sum::<f32>()) + HANDLE_THICKNESS * last;
                let min = if horizontal {
                    size(along, across)
                } else {
                    size(across, along)
                };
                let geometry = SplitGeometry {
                    id: Rc::from(id.as_str()),
                    axis: *axis,
                    minimums: minimums.into(),
                    sizes: Rc::new(RefCell::new(Vec::new())),
                };
                let preview = self
                    .dock_layout
                    .read(cx)
                    .split_sizes(id)
                    .filter(|sizes| sizes.len() == children.len());
                let mut tree = div()
                    .flex()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .when(horizontal, |tree| tree.flex_row_dir(cx))
                    .when(!horizontal, |tree| tree.flex_col());
                for (index, (element, _)) in rendered.into_iter().enumerate() {
                    let fraction = preview.map_or(weights[index] as f32, |sizes| {
                        sizes[index].max(f32::EPSILON)
                    });
                    tree = tree.child(
                        div()
                            .flex()
                            .min_w_0()
                            .min_h_0()
                            .flex_basis(px(0.))
                            .flex_grow(fraction)
                            .child(element),
                    );
                    if index < last {
                        tree = tree.child(SplitResizeHandle {
                            state: self.state.clone(),
                            zone: self.zone,
                            index,
                            geometry: geometry.clone(),
                        });
                    }
                }
                let tree = tree.on_children_prepainted(move |bounds, _, _| {
                    *geometry.sizes.borrow_mut() = bounds
                        .iter()
                        .step_by(2)
                        .map(|bounds| {
                            if horizontal {
                                bounds.size.width.as_f32()
                            } else {
                                bounds.size.height.as_f32()
                            }
                        })
                        .collect();
                });
                (tree.into_any_element(), min)
            }
        }
    }
}

impl Render for DockZoneView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.render_count_for_test = self.render_count_for_test.saturating_add(1);
        }
        let layout = self.dock_layout.read(cx);
        let zone = self.zone;
        let is_bottom = zone == DockZoneId::Bottom;
        let popped = is_bottom && layout.bottom_popped_out() && !self.is_popout;
        if (!layout.dock_open(zone) && !self.is_popout) || popped {
            self.groups.clear();
            self.empty = None;
            return div().id(zone_id(zone, "closed")).into_any_element();
        }
        let in_drawer = zone == DockZoneId::Right && layout.right_drawer_open();
        let widths = layout.dock_track_widths(in_drawer);
        let side_width = if zone == DockZoneId::Left {
            widths.left
        } else {
            widths.right
        };
        let bottom_height = layout.bottom_dock_height();
        let rtl = layout.is_rtl();
        let snapshot = self.state.read(cx);
        let docks = &snapshot.workspace().docks;
        let theme = snapshot.mono_theme();
        let tree = docks.zone(zone).root.clone();
        let groups = docks.groups(zone);
        self.groups.retain(|id, _| {
            groups
                .iter()
                .any(|group| matches!(group, DockNode::Group { id: current, .. } if current == id))
        });

        let chrome = zone_chrome(self.is_popout, in_drawer);
        let body = if let Some(tree) = tree {
            self.empty = None;
            self.render_node(&tree, chrome, rtl, window, cx).0
        } else {
            let group = self.empty.get_or_insert_with(|| {
                cx.new(|cx| {
                    DockGroupView::new(
                        self.state.clone(),
                        zone,
                        self.is_popout,
                        None,
                        chrome,
                        window,
                        cx,
                    )
                })
            });
            group.update(cx, |group, cx| group.set_chrome(chrome, cx));
            group.clone().into_any_element()
        };
        div()
            .id(zone_id(zone, "panel"))
            .test_support()
            .relative()
            .flex()
            .bg(theme.bg_panel)
            .when(self.is_popout, |this| this.flex_1().size_full())
            .when(!self.is_popout && is_bottom, |this| {
                this.h(px(bottom_height)).w_full()
            })
            .when(!self.is_popout && !is_bottom, |this| {
                this.w(px(side_width as f32)).h_full().flex_shrink_0()
            })
            .when(is_bottom, |this| {
                this.flex_col().border_t(px(1.)).border_color(theme.border)
            })
            .when(!is_bottom, |this| this.flex_row_dir(cx))
            .when(zone == DockZoneId::Left, |this| {
                this.border_e(px(1.), cx).border_color(theme.border)
            })
            .when(zone == DockZoneId::Right, |this| {
                this.border_s(px(1.), cx).border_color(theme.border)
            })
            .when(!self.is_popout && zone != DockZoneId::Left, |this| {
                this.child(self.resize.clone())
            })
            .child(div().flex().flex_1().min_w_0().min_h_0().child(body))
            .when(!self.is_popout && zone == DockZoneId::Left, |this| {
                this.child(self.resize.clone())
            })
            .into_any_element()
    }
}

fn zone_chrome(popout: bool, in_drawer: bool) -> GroupChrome {
    GroupChrome {
        traffic: false,
        drag_spacer: false,
        drawer_close: !popout && in_drawer,
    }
}

fn group_pane_size(
    node: &DockNode,
    group: &str,
    available: Size<Pixels>,
    chrome: GroupChrome,
    rtl: bool,
    layout: &DockLayoutSlice,
) -> Option<Size<Pixels>> {
    match node {
        DockNode::Group { id, .. } => (id == group).then(|| {
            size(
                available.width.max(px(0.)),
                (available.height - chrome.header_height()).max(px(0.)),
            )
        }),
        DockNode::Split {
            id,
            axis,
            children,
            weights,
        } => {
            let last = children.len() - 1;
            let horizontal = *axis == SplitAxis::Horizontal;
            let preview = layout
                .split_sizes(id)
                .filter(|sizes| sizes.len() == children.len());
            let weight = |index: usize| {
                preview.map_or(weights[index] as f32, |sizes| {
                    sizes[index].max(f32::EPSILON)
                })
            };
            let total: f32 = (0..children.len()).map(weight).sum();
            let handles = HANDLE_THICKNESS * last;
            children.iter().enumerate().find_map(|(index, child)| {
                let fraction = weight(index) / total;
                let child_size = if horizontal {
                    size((available.width - handles) * fraction, available.height)
                } else {
                    size(available.width, (available.height - handles) * fraction)
                };
                let chrome = chrome.split_child(horizontal, rtl, index, last);
                group_pane_size(child, group, child_size, chrome, rtl, layout)
            })
        }
    }
}

pub(super) fn zone_id(zone: DockZoneId, suffix: &str) -> SharedString {
    let name = match zone {
        DockZoneId::Left => "left",
        DockZoneId::Right => "right",
        DockZoneId::Bottom => "bottom",
    };
    SharedString::from(format!("dock-{name}-{suffix}"))
}
