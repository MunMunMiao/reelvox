use crate::state::WorkbenchState;
use crate::test_support::{Boot, boot, boot_state, window_options};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    App, AppContext, Entity, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    PlatformInput, Point, ScrollDelta, TestAppContext, Window, point, px, size,
};
use rv_core::{DockNode, DockZoneId, DropEdge, Locale, Placement, SplitAxis};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const ZONE: DockZoneId = DockZoneId::Bottom;

#[test]
fn drop_zone_edges_and_center() {
    use super::drop_zone::{DropZone, drop_zone};
    use rv_ui_kit::theme::metrics::SPACE_32;

    let bounds = gpui_kit::Bounds::new(Point::default(), gpui_kit::size(px(400.), px(300.)));
    for (x, y, rtl, expected) in [
        (10., 150., false, DropZone::Edge(DropEdge::Left)),
        (200., 150., false, DropZone::Center),
        (390., 150., false, DropZone::Edge(DropEdge::Right)),
        (10., 150., true, DropZone::Edge(DropEdge::Right)),
        (200., 10., false, DropZone::Edge(DropEdge::Top)),
        (200., 290., false, DropZone::Edge(DropEdge::Bottom)),
    ] {
        assert_eq!(drop_zone(bounds, point(px(x), px(y)), rtl), expected);
    }
    for (side, band) in [(px(100.), SPACE_32), (px(800.), SPACE_32 * 4)] {
        let bounds = gpui_kit::Bounds::new(Point::default(), gpui_kit::size(side, side));
        let center = side * 0.5;
        assert_eq!(
            drop_zone(bounds, point(band - px(1.), center), false),
            DropZone::Edge(DropEdge::Left)
        );
        assert_eq!(
            drop_zone(bounds, point(center, band - px(1.)), false),
            DropZone::Edge(DropEdge::Top)
        );
        assert_eq!(
            drop_zone(bounds, point(band, band), false),
            DropZone::Center
        );
    }
}

#[test]
fn split_handle_sizes_respects_minimums() {
    use super::split_handle::split_handle_sizes;
    assert_eq!(
        split_handle_sizes(&[200., 200., 200.], 0, 150., &[100., 100., 100.]),
        [300., 100., 200.]
    );
    let mins = [100., 100.];
    assert_eq!(split_handle_sizes(&[300., 50.], 0, 5., &mins), [300., 50.]);
    assert_eq!(split_handle_sizes(&[300., 50.], 0, -5., &mins), [295., 55.]);
    assert_eq!(split_handle_sizes(&[40., 50.], 0, -5., &mins), [35., 55.]);
    assert_eq!(split_handle_sizes(&[40., 50.], 0, 5., &mins), [45., 45.]);
}

fn tabs(
    state: &Entity<WorkbenchState>,
    zone: DockZoneId,
    cx: &mut App,
) -> (String, String, String) {
    state.update(cx, |state, cx| {
        let first = state.open_plugin_tab("transcode", zone, None, serde_json::Value::Null, cx);
        let group = state.workspace().docks.locate(&first).unwrap().group_id;
        let second = state.open_plugin_tab("transcode", zone, None, serde_json::Value::Null, cx);
        (group, first, second)
    })
}

fn split_fixture(state: &Entity<WorkbenchState>, cx: &mut App) -> (String, String, String) {
    let (group, first, second) = tabs(state, ZONE, cx);
    state.update(cx, |state, cx| {
        state.move_tab(
            second.clone(),
            ZONE,
            Placement::Split {
                group_id: group.clone(),
                edge: DropEdge::Right,
                new_group_id: "test-right".into(),
                new_split_id: "test-split".into(),
            },
            cx,
        );
    });
    (group, first, second)
}

fn start_drag(window: &mut Window, at: Point<Pixels>, cx: &mut App) {
    window.simulate_mouse_move(at, cx);
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            position: at,
            button: MouseButton::Left,
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
    window.draw(cx).clear(cx);
}

fn move_drag(window: &mut Window, at: Point<Pixels>, cx: &mut App) {
    window.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position: at,
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        }),
        cx,
    );
    window.draw(cx).clear(cx);
}

fn end_drag(window: &mut Window, at: Point<Pixels>, cx: &mut App) {
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            position: at,
            button: MouseButton::Left,
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
    window.render_frame(cx);
}

#[gpui_kit::test]
fn tab_menu_split_right_creates_group_to_the_right(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let (group, first, second) = cx.update(|cx| tabs(&state, ZONE, cx));
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("dock-tab-{second}"), cx);
        window.click("dock-menu-split-right", cx);
        let docks = &state.read(cx).workspace().docks;
        let location = docks.locate(&second).unwrap();
        assert_ne!(location.group_id, group);
        assert_eq!(docks.group_tabs(&group).unwrap(), [first]);
        assert_eq!(docks.group_tabs(&location.group_id).unwrap(), [second]);
        assert!(matches!(
            docks.bottom.root,
            Some(DockNode::Split {
                axis: SplitAxis::Horizontal,
                ..
            })
        ));
        let left = window.find(format!("dock-group-{group}-tabs")).bounds();
        let right = window
            .find(format!("dock-group-{}-tabs", location.group_id))
            .bounds();
        assert!(left.right() <= right.left());
    })
    .unwrap();
}

#[gpui_kit::test]
fn split_items_disabled_when_group_has_one_tab(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let (_, first, second) = cx.update(|cx| tabs(&state, ZONE, cx));
    cx.update(|cx| state.update(cx, |state, cx| state.close_dock_tab(&first, cx)));
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("dock-tab-{second}"), cx);
        for edge in ["right", "down", "left", "up"] {
            assert_eq!(
                window.find(format!("dock-menu-split-{edge}")).disabled(),
                Some(true)
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn dragging_tab_to_group_edge_splits_and_shows_preview(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let (group, _, _) = cx.update(|cx| tabs(&state, ZONE, cx));
    let source = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_plugin_tab(
                "transcode",
                DockZoneId::Left,
                None,
                serde_json::Value::Null,
                cx,
            )
        })
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let from = window.find(format!("dock-tab-{source}")).bounds().center();
        let group_bounds = window.find(format!("dock-group-{group}")).bounds();
        let to = point(group_bounds.right() - px(8.), group_bounds.center().y);
        start_drag(window, from, cx);
        move_drag(window, point(from.x + px(10.), from.y), cx);
        move_drag(window, to, cx);
        let preview = window.find(format!("dock-group-{group}-drop-preview"));
        assert!(preview.visible());
        assert!(preview.bounds().left() >= group_bounds.center().x);
        assert_eq!(state.read(cx).zone_of_tab(&source), Some(DockZoneId::Left));
        assert!(cx.stop_active_drag(window));
        end_drag(window, to, cx);
        start_drag(window, from, cx);
        move_drag(window, point(from.x + px(10.), from.y), cx);
        assert!(cx.has_active_drag());
        assert!(
            window
                .try_find(format!("dock-group-{group}-drop-preview"))
                .is_none()
        );
        move_drag(window, to, cx);
        end_drag(window, to, cx);
        let docks = &state.read(cx).workspace().docks;
        let location = docks.locate(&source).unwrap();
        assert_eq!(location.zone, ZONE);
        assert_ne!(location.group_id, group);
        assert!(!docks.left.open);
        assert!(
            window
                .try_find(format!("dock-group-{group}-drop-preview"))
                .is_none()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn place_into_own_edge_is_noop_in_ui(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let (group, first, second) = cx.update(|cx| tabs(&state, ZONE, cx));
    cx.update(|cx| state.update(cx, |state, cx| state.close_dock_tab(&first, cx)));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let before = state.read(cx).workspace().clone();
        let from = window.find(format!("dock-tab-{second}")).bounds().center();
        let bounds = window.find(format!("dock-group-{group}")).bounds();
        window.drag(from, point(bounds.right() - px(8.), bounds.center().y), cx);
        window.render_frame(cx);
        assert_eq!(*state.read(cx).workspace(), before);
        assert!(window.find(format!("dock-group-{group}-tabs")).visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn closing_last_tab_collapses_group_then_closes_zone(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let (group, first, second) = cx.update(|cx| split_fixture(&state, cx));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("dock-group-test-right-tabs").visible());
        window.click(format!("dock-tab-close-{second}"), cx);
        assert!(window.try_find("dock-group-test-right").is_none());
        assert!(window.try_find("dock-split-test-split-0").is_none());
        assert!(window.find(format!("dock-group-{group}-tabs")).visible());
        assert!(matches!(&state.read(cx).workspace().docks.bottom.root, Some(DockNode::Group { id, .. }) if id == &group));
        window.click(format!("dock-tab-close-{first}"), cx);
        assert!(window.try_find("dock-bottom-panel").is_none());
        assert!(!state.read(cx).workspace().docks.bottom.open);
    }).unwrap();
}

#[gpui_kit::test]
fn dock_back_after_origin_group_closed_creates_group(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let (group, first, second) = cx.update(|cx| tabs(&state, ZONE, cx));
    let popout = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_popout_tab(second.clone(), cx);
            state.close_dock_tab(&first, cx);
            assert!(!state.workspace().docks.bottom.open);
            state.workspace().popouts.keys().next().unwrap().clone()
        })
    });
    let popout_window =
        cx.update(|cx| crate::app::open_popout_window(state.clone(), popout, cx).unwrap());
    cx.update_window(popout_window, |_, window, cx| {
        window.click("popout-dock-back", cx);
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let docks = &state.read(cx).workspace().docks;
        let location = docks.locate(&second).unwrap();
        assert_ne!(location.group_id, group);
        assert_eq!((location.zone, location.index), (ZONE, 0));
        assert!(docks.bottom.open);
        assert!(
            window
                .find(format!("dock-group-{}-tabs", location.group_id))
                .visible()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn rtl_split_left_places_group_on_visual_left(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let (group, _, second) = cx.update(|cx| {
        state.update(cx, |state, cx| state.set_locale(Locale::Ar, cx));
        tabs(&state, ZONE, cx)
    });
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("dock-tab-{second}"), cx);
        window.click("dock-menu-split-left", cx);
        let location = state.read(cx).workspace().docks.locate(&second).unwrap();
        let left = window
            .find(format!("dock-group-{}", location.group_id))
            .bounds();
        let right = window.find(format!("dock-group-{group}")).bounds();
        assert!(left.right() <= right.left(), "{left:?} vs {right:?}");
    })
    .unwrap();
}

#[gpui_kit::test]
fn add_close_right_and_move_menu_target_the_opening_group(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let (group, first, second) = cx.update(|cx| split_fixture(&state, cx));
    cx.update_window(window, |_, window, cx| {
        assert_eq!(
            state
                .read(cx)
                .workspace()
                .docks
                .bottom
                .active_group_id
                .as_deref(),
            Some("test-right")
        );
        window.click(format!("dock-group-{group}-add"), cx);
        window.click("dock-menu-chat", cx);
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        let group_tabs = state.read(cx).workspace().docks.group_tabs(&group).unwrap();
        assert_eq!(group_tabs.len(), 2);
        let added = group_tabs[1].clone();
        assert_eq!(state.read(cx).workspace().tabs[&added].plugin, "chat");

        let chip = format!("dock-tab-{first}");
        window.right_click(chip.clone(), cx);
        window.click("dock-menu-close-right", cx);
        assert!(!state.read(cx).workspace().tabs.contains_key(&added));
        assert!(state.read(cx).workspace().tabs.contains_key(&second));

        window.right_click(chip, cx);
        window.hover("dock-menu-move-to", cx);
        assert!(window.find("dock-menu-move-left").visible());
        window.hover("dock-menu-popout", cx);
        assert!(window.try_find("dock-menu-move-left").is_none());
        window.click("dock-menu-move-to", cx);
        assert!(window.try_find("dock-menu-move-bottom").is_none());
        window.click("dock-menu-move-left", cx);
        let docks = &state.read(cx).workspace().docks;
        assert_eq!(docks.locate(&first).unwrap().zone, DockZoneId::Left);
        assert_eq!(docks.locate(&second).unwrap().group_id, "test-right");
        assert!(docks.group_tabs(&group).is_none());
        assert!(matches!(docks.bottom.root, Some(DockNode::Group { .. })));
    })
    .unwrap();
}

#[gpui_kit::test]
fn moving_an_active_tab_selects_its_neighbour_in_the_source_group(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot(cx);
    cx.update(|cx| {
        let (left_group, left_tab, right_tab) = split_fixture(&state, cx);
        state.update(cx, |state, cx| {
            let moved = state.open_plugin_tab("transcode", ZONE, None, serde_json::Value::Null, cx);
            let last = state.open_plugin_tab("transcode", ZONE, None, serde_json::Value::Null, cx);
            state.activate_dock_tab(&moved, cx);
            state.move_tab(
                moved,
                DockZoneId::Left,
                crate::state::active_group_placement(),
                cx,
            );
            assert_eq!(
                state.workspace().docks.group_tabs("test-right").unwrap(),
                [right_tab, last.clone()]
            );
            assert_eq!(state.active_tab_in_group("test-right").unwrap().id, last);
            assert_eq!(state.active_tab_in_group(&left_group).unwrap().id, left_tab);
        });
    });
}

#[gpui_kit::test]
fn split_dock_layout_headers_are_uniform_without_drag_spacers(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let (top, bottom) = cx.update(|cx| {
        let zone = DockZoneId::Left;
        let (top, _, tab) = tabs(&state, zone, cx);
        state.update(cx, |state, cx| {
            state.split_tab(&tab, DropEdge::Bottom, cx);
            (top, state.workspace().docks.locate(&tab).unwrap().group_id)
        })
    });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window
                .find(format!("dock-group-{top}-header"))
                .bounds()
                .size
                .height,
            px(34.)
        );
        assert_eq!(
            window
                .find(format!("dock-group-{bottom}-header"))
                .bounds()
                .size
                .height,
            px(34.)
        );
        assert!(
            window
                .try_find(format!("dock-group-{top}-drag-spacer"))
                .is_none()
        );
        assert!(
            window
                .try_find(format!("dock-group-{bottom}-drag-spacer"))
                .is_none()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn bottom_popout_keeps_nested_groups_and_resizes_with_keys(cx: &mut TestAppContext) {
    let Boot {
        window: main,
        state,
        ..
    } = boot(cx);
    let (group, lower_group, popout, second, third) = cx.update(|cx| {
        let (group, _, second) = split_fixture(&state, cx);
        state.update(cx, |state, cx| {
            let third = state.open_plugin_tab("transcode", ZONE, None, serde_json::Value::Null, cx);
            state.split_tab(&third, DropEdge::Bottom, cx);
            let lower_group = state.workspace().docks.locate(&third).unwrap().group_id;
            state.popout_bottom_dock(cx);
            let popout = state
                .workspace()
                .bottom_dock_popped_out_window_id
                .clone()
                .unwrap();
            (group, lower_group, popout, second, third)
        })
    });
    let popup = cx.update(|cx| crate::app::open_popout_window(state.clone(), popout, cx).unwrap());
    cx.update_window(popup, |_, window, cx| {
        window.render_frame(cx);
        let left = format!("dock-group-{group}");
        let upper = window.find("dock-group-test-right").bounds();
        let lower = window.find(format!("dock-group-{lower_group}")).bounds();
        assert!(upper.bottom() <= lower.top());
        assert_eq!(upper.left(), lower.left());
        let host = state.read(cx).plugin_host(None);
        for (tab, group) in [(second, "test-right"), (third, lower_group.as_str())] {
            let expected = window
                .find(format!("dock-group-{group}-body"))
                .bounds()
                .size;
            let measured = host.services().pane_size(&tab, window, cx);
            assert!(
                (measured.width - expected.width).as_f32().abs() <= 1.,
                "{measured:?} vs {expected:?}"
            );
            assert!(
                (measured.height - expected.height).as_f32().abs() <= 1.,
                "{measured:?} vs {expected:?}"
            );
        }

        let width = window.find(left.clone()).bounds().size.width;
        window.click("dock-split-test-split-0", cx);
        window.press("right", cx);
        assert!(
            (window.find(left.clone()).bounds().size.width - width - px(12.))
                .as_f32()
                .abs()
                <= 1.
        );
        window.press("shift-right", cx);
        assert!(
            (window.find(left.clone()).bounds().size.width - width - px(52.))
                .as_f32()
                .abs()
                <= 1.
        );
        window.press("home", cx);
        assert_eq!(
            window.find(left).bounds().size.width,
            px(rv_core::NARROW_DOCK_WIDTH_MIN as f32)
        );
        window.click("popout-dock-back", cx);
    })
    .unwrap();
    cx.update_window(main, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(format!("dock-group-{group}-tabs")).visible());
        assert!(window.find("dock-group-test-right-tabs").visible());
        assert!(
            window
                .find(format!("dock-group-{lower_group}-tabs"))
                .visible()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn cmd_w_closes_tab_only_inside_a_group(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let (_, _, tab) = cx.update(|cx| tabs(&state, ZONE, cx));
    cx.update_window(window, |_, window, cx| {
        window.activate_window();
        window.render_frame(cx);
        let chip = format!("dock-tab-{tab}");
        for _ in 0..64 {
            if window.find(chip.clone()).focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find(chip).focused(), Some(true));
        window.press("cmd-w", cx);
        assert!(!state.read(cx).workspace().tabs.contains_key(&tab));
        assert!(!state.read(cx).quit_confirmed());
        assert!(cx.windows().contains(&window.window_handle()));
        window.click("track-table-view", cx);
        window.press("cmd-w", cx);
        assert!(
            state.read(cx).quit_confirmed(),
            "library focus must dispatch CloseWindow"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn default_right_dock_split_divider_drags_in_both_directions(cx: &mut TestAppContext) {
    let Boot {
        window,
        state,
        view,
    } = boot(cx);
    let group = cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert_eq!(state.workspace().docks.right.size, 360);
            let viewer = state.open_plugin_tab(
                "cover-viewer",
                DockZoneId::Right,
                None,
                serde_json::Value::Null,
                cx,
            );
            let group_id = state.workspace().docks.locate(&viewer).unwrap().group_id;
            state.move_tab(
                viewer,
                DockZoneId::Right,
                Placement::Split {
                    group_id: group_id.clone(),
                    edge: DropEdge::Right,
                    new_group_id: "cover-group".into(),
                    new_split_id: "chat-cover".into(),
                },
                cx,
            );
            group_id
        })
    });
    cx.update_window(window, |_, window, cx| {
        window.activate_window();
        window.render_frame(cx);
        let group = format!("dock-group-{group}");
        let handle = window.find("dock-split-chat-cover-0").bounds().center();
        let width = window.find(group.clone()).bounds().size.width;
        start_drag(window, handle, cx);
        let root_renders = view.read(cx).render_count_for_test;
        let left = point(handle.x - px(20.), handle.y);
        move_drag(window, left, cx);
        assert!(
            window.find(group.clone()).bounds().size.width < width,
            "divider should move left"
        );
        let right = point(handle.x + px(20.), handle.y);
        move_drag(window, right, cx);
        assert!(
            window.find(group).bounds().size.width > width,
            "divider should move right"
        );
        assert_eq!(view.read(cx).render_count_for_test, root_renders);
        end_drag(window, right, cx);
        assert_eq!(state.read(cx).workspace().docks.right.size, 360);
    })
    .unwrap();
}

#[gpui_kit::test]
fn split_drag_60_steps_emits_zero_workbench_notifies_and_skips_root_renders(
    cx: &mut TestAppContext,
) {
    let Boot {
        window,
        view,
        state,
    } = boot(cx);
    let (group, _, _) = cx.update(|cx| split_fixture(&state, cx));
    let state_notifies = Arc::new(AtomicUsize::new(0));
    let layout_notifies = Arc::new(AtomicUsize::new(0));
    let _subscriptions = cx.update(|cx| {
        let layout = state.read(cx).dock_layout_slice().clone();
        let sc = state_notifies.clone();
        let lc = layout_notifies.clone();
        [
            cx.observe(&state, move |_, _| {
                sc.fetch_add(1, Ordering::SeqCst);
            }),
            cx.observe(&layout, move |_, _| {
                lc.fetch_add(1, Ordering::SeqCst);
            }),
        ]
    });
    let render_counts = |cx: &App| {
        let view = view.read(cx);
        (
            view.render_count_for_test,
            view.footer_for_test().read(cx).render_count_for_test(),
        )
    };
    let (handle, width, before) = cx
        .update_window(window, |_, window, cx| {
            window.activate_window();
            window.render_frame(cx);
            let handle = window.find("dock-split-test-split-0").bounds().center();
            let width = window
                .find(format!("dock-group-{group}"))
                .bounds()
                .size
                .width;
            start_drag(window, handle, cx);
            (handle, width, render_counts(cx))
        })
        .unwrap();
    state_notifies.store(0, Ordering::SeqCst);
    layout_notifies.store(0, Ordering::SeqCst);
    for step in 1..=60 {
        cx.update_window(window, |_, window, cx| {
            move_drag(window, point(handle.x + px(step as f32), handle.y), cx);
        })
        .unwrap();
    }
    assert_eq!(state_notifies.load(Ordering::SeqCst), 0);
    assert!(layout_notifies.load(Ordering::SeqCst) >= 60);
    cx.update_window(window, |_, window, cx| {
        assert_eq!(render_counts(cx), before);
        let live_width = window.find(format!("dock-group-{group}")).bounds().size.width;
        assert!((live_width - width - px(60.)).as_f32().abs() <= 1., "{width} → {live_width}");
        assert!(matches!(&state.read(cx).workspace().docks.bottom.root, Some(DockNode::Split { weights, .. }) if weights == &[1, 1]));
        end_drag(window, point(handle.x + px(60.), handle.y), cx);
        let state = state.read(cx);
        let root = &state.workspace().docks.bottom.root;
        assert!(matches!(root, Some(DockNode::Split { weights, .. }) if weights[0] > weights[1]));
        assert_eq!(&state.app().get_settings().unwrap().workspace.docks.bottom.root, root);
    }).unwrap();
}

#[gpui_kit::test]
fn dock_tab_pointer_click_avoids_focus_and_layout_shift_while_tab_focuses(cx: &mut TestAppContext) {
    use super::DockZoneView;

    let state = boot_state(cx, false, |_| {});
    let (window, tabs) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Left, true, cx);
            state.set_dock_width(DockZoneId::Left, 480.0, cx);
            state.open_plugin_tab(
                "transcode",
                DockZoneId::Left,
                None,
                serde_json::Value::Null,
                cx,
            );
            state.open_plugin_tab(
                "transcode",
                DockZoneId::Left,
                None,
                serde_json::Value::Null,
                cx,
            );
        });
        let tabs = state.read(cx).root_tab_ids(DockZoneId::Left).to_vec();
        let (window, _) =
            gpui_kit::open_window(window_options(size(px(640.), px(420.))), cx, |_, cx| {
                cx.new(|cx| DockZoneView::new(state.clone(), DockZoneId::Left, false, cx))
            })
            .expect("dock window");
        (window, tabs)
    });
    assert_eq!(tabs.len(), 2);
    let first = format!("dock-tab-{}", tabs[0]);
    let second = format!("dock-tab-{}", tabs[1]);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let before_first = window.find(first.clone()).bounds();
        window.click(first.clone(), cx);
        window.render_frame(cx);
        assert_eq!(
            state
                .read(cx)
                .active_tab(DockZoneId::Left)
                .map(|tab| tab.id.as_str()),
            Some(tabs[0].as_str())
        );
        assert_ne!(window.find(first.clone()).focused(), Some(true));
        assert_eq!(window.find(first.clone()).bounds(), before_first);

        window.press("tab", cx);
        window.render_frame(cx);
        assert_eq!(window.find(first.clone()).focused(), Some(true));
        assert_eq!(window.find(first).bounds(), before_first);
        assert!(window.find(second).visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn empty_bottom_dock_scrolls_and_keeps_launchers_accessible(cx: &mut TestAppContext) {
    use super::DockZoneView;
    use crate::ui_tree_audit::assert_no_unexpected_text_overlap;

    let launchers = [
        "empty-new-cover-viewer",
        "empty-new-lyrics",
        "empty-new-peak-meter",
        "empty-new-spectrum",
        "empty-new-oscilloscope",
        "empty-new-spectrogram",
        "empty-new-chat",
        "empty-new-transcode",
    ];
    for height in [460., 240., 148.] {
        let state = boot_state(cx, false, |_| {});
        state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Bottom, true, cx);
            state.set_bottom_height(height, cx);
        });
        let (window, _) = cx.update(|cx| {
            gpui_kit::open_window(window_options(size(px(640.), px(600.))), cx, |_, cx| {
                cx.new(|cx| DockZoneView::new(state.clone(), DockZoneId::Bottom, false, cx))
            })
            .expect("bottom dock window")
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_no_unexpected_text_overlap(window, Some("dock-bottom-empty"));
            let viewport = window.find("dock-bottom-empty").bounds();
            let contained = |bounds: gpui_kit::Bounds<Pixels>| {
                bounds.origin.x >= viewport.origin.x
                    && bounds.origin.y >= viewport.origin.y
                    && bounds.origin.x + bounds.size.width
                        <= viewport.origin.x + viewport.size.width
                    && bounds.origin.y + bounds.size.height
                        <= viewport.origin.y + viewport.size.height
            };
            let mut ordered = launchers
                .iter()
                .map(|id| (*id, window.find(*id).bounds()))
                .collect::<Vec<_>>();
            ordered.sort_by(|left, right| {
                left.1
                    .origin
                    .y
                    .as_f32()
                    .partial_cmp(&right.1.origin.y.as_f32())
                    .expect("finite launcher bounds")
            });
            // At scroll offset zero the topmost launcher must be fully visible; a
            // vertically centred scrolling column would clip it above the pane.
            assert!(
                contained(ordered[0].1),
                "top launcher {} clipped in a {height}px dock",
                ordered[0].0
            );
            if height >= 460. {
                // A tall empty dock fits and centres every launcher without scrolling.
                for (id, bounds) in &ordered {
                    assert!(contained(*bounds), "{id} clipped in a tall dock");
                }
            } else {
                let (last_id, last_bounds) = *ordered.last().expect("launchers");
                assert!(
                    !contained(last_bounds),
                    "a short dock must overflow instead of squashing {last_id}"
                );
                window.scroll(
                    "dock-bottom-empty",
                    ScrollDelta::Pixels(point(px(0.), px(-10_000.))),
                    cx,
                );
                window.render_frame(cx);
                let last_after = window.find(last_id).bounds();
                assert!(
                    contained(last_after),
                    "{last_id} unreachable after scrolling a {height}px dock"
                );
                assert_no_unexpected_text_overlap(window, Some("dock-bottom-empty"));
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn dock_strip_empty_right_click_opens_new_tab_plugin_menu(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Left, true, cx)
        })
    });
    // DismissEvent subscribers flush after the input update, like native PopupMenu hosts.
    for target in ["dock-left-header", "dock-left-tabs"] {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.right_click(target, cx);
            let entries = crate::plugins::PluginRegistry::global(cx).new_tab_entries();
            assert_eq!(entries.len(), 8);
            for (plugin, _) in entries {
                assert!(window.find(format!("dock-menu-{plugin}")).visible());
            }
            assert!(window.try_find("dock-menu-properties").is_none());
            assert_eq!(window.find("popup-menu").focused(), Some(true));
            window.press("escape", cx);
        })
        .unwrap();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("dock-menu-chat").is_none());
        })
        .unwrap();
    }
    cx.update_window(window, |_, window, cx| {
        window.right_click("dock-left-tabs", cx);
        window.click("dock-menu-chat", cx);
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("dock-menu-chat").is_none());
        let chat = state
            .read(cx)
            .active_tab(DockZoneId::Left)
            .unwrap()
            .id
            .clone();
        let group = state
            .read(cx)
            .workspace()
            .docks
            .locate(&chat)
            .unwrap()
            .group_id;
        assert_eq!(state.read(cx).workspace().tabs[&chat].plugin, "chat");
        let strip = window.find(format!("dock-group-{group}-tabs")).bounds();
        let at = point(strip.right() - px(4.), strip.center().y);
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position: at,
                button: MouseButton::Right,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        window.click("dock-menu-transcode", cx);
    })
    .unwrap();
    cx.update_window(window, |_, _, cx| {
        let group = state
            .read(cx)
            .workspace()
            .docks
            .left
            .active_group_id
            .clone()
            .unwrap();
        let current = state.read(cx).active_tab_in_group(&group).unwrap();
        assert_eq!(current.plugin, "transcode");
        assert_eq!(
            state
                .read(cx)
                .workspace()
                .docks
                .group_tabs(&group)
                .unwrap()
                .len(),
            2
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn dock_tab_right_click_includes_open_panel_submenu(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let (group, first, _) = cx.update(|cx| tabs(&state, ZONE, cx));
    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("dock-tab-{first}"), cx);
        window.click("dock-menu-open-panel", cx);
        for (plugin, _) in crate::plugins::PluginRegistry::global(cx).new_tab_entries() {
            assert!(window.find(format!("dock-menu-{plugin}")).visible());
        }
        window.press("escape", cx);
        assert!(window.try_find("dock-menu-chat").is_none());
        assert!(window.find("dock-menu-close").visible());
        window.click("dock-menu-open-panel", cx);
        window.click("dock-menu-chat", cx);
        assert!(window.try_find("dock-menu-close").is_none());
    })
    .unwrap();
    cx.update_window(window, |_, _, cx| {
        let current = state.read(cx).active_tab_in_group(&group).unwrap();
        assert_eq!(current.plugin, "chat");
        assert_eq!(state.read(cx).zone_of_tab(&current.id), Some(ZONE));
    })
    .unwrap();
}

#[gpui_kit::test]
fn dock_tab_overlay_close_preserves_short_dirty_titles_and_width(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let ids = crate::test_support::seed_tracks(&state, cx);
    for locale in [Locale::EnUs, Locale::Ar] {
        let tab = cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_locale(locale, cx);
                let tab = state.open_plugin_tab(
                    "properties",
                    ZONE,
                    Some("AI".into()),
                    serde_json::json!({"trackIds": [ids[0]]}),
                    cx,
                );
                let mut value = state.workspace().tabs[&tab].state.clone();
                value["draft"] =
                    serde_json::json!({"trackId": ids[0], "fields": {"TITLE": "Unsaved"}});
                state.update_tab_state(&tab, value, cx);
                tab
            })
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.hover("top-titlebar", cx);
            let chip = format!("dock-tab-{tab}");
            let bounds = window.find(chip.clone()).bounds();
            let dot = window.find(format!("dock-tab-dirty-{tab}")).bounds();
            assert!(state.read(cx).tab_dirty(&tab, cx));
            assert_eq!(dot.size, size(px(6.), px(6.)));
            assert!(dot.left() >= bounds.left() && dot.right() <= bounds.right());
            assert!(
                gpui_kit::base::test_support::texts(window)
                    .iter()
                    .any(|text| text.visible() && text.text() == "AI")
            );
            window.hover(chip.clone(), cx);
            assert_eq!(
                window.find(chip.clone()).bounds().size.width,
                bounds.size.width
            );
            window.click(format!("dock-tab-close-{tab}"), cx);
            assert!(window.find("dirty-tab-close-dialog").visible());
            window.click("dirty-tab-close-confirm", cx);
            assert!(window.try_find(chip).is_none());
        })
        .unwrap();
    }
}
