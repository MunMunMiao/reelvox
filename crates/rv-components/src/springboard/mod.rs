//! `Springboard`: a domain-agnostic, iOS-style modular grid.
//!
//! `gpui-kit 0.13.0`'s `GridLayout` models a flat list of single-tile areas with a
//! bottom-right resize grip and fixed-height scrolling rows; its `Dock` is a binary split
//! tree. Neither can express **multi-tab groups**, an instant tab-bar merge, an 8-direction
//! resize with neighbour dodging, elastic comfort-capped tracks, or a single-tab tear-off
//! on a 100%-packed canvas. This module supplies all of it as one Layer-2 primitive:
//!
//! - [`model`] — opaque-id items, per-tab constraints, localized copy, host events.
//! - [`solver`] — pure zero-overlap spatial operations (dodge, nearest-valid fallback,
//!   resize, merge, auto-place, lazy-carve tear-off).
//! - [`intent`] — pure deterministic pointer + velocity + collision arbitration.
//! - `state` — [`SpringboardState`], the virtual-clock async drag/resize session owner.
//! - [`Springboard`] — the renderer: spring-animated tiles, translucent lifted preview,
//!   six-layer stacking, and the topmost merge HUD.
//!
//! `rv-ui` consumes it as a thin adapter: project its workspace items into
//! [`SpringboardItem`]s, mount plugin bodies by tab id, and forward [`SpringboardEvent`]s
//! back into its own state.

pub mod intent;
pub mod model;
pub mod solver;
mod state;
mod tile_chrome;
mod view;

pub use intent::{DragIntentState, HitZone, PointerKinematics, VisualRect};
pub use model::{
    ConstraintsResolver, SpringboardConfig, SpringboardCopy, SpringboardEvent, SpringboardItem,
    SpringboardRect, SpringboardTabMeta, TileConstraints,
};
pub use state::{MergeHud, SpringboardState};
pub use view::Springboard;

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::rc::Rc;

    use gpui_kit::base::TestSupportExt as _;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AnyView, AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, FocusHandle,
        InteractiveElement as _, IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
        ParentElement, PlatformInput, Point, Render, SharedString, Size, Styled, TestAppContext,
        Window, div, point, px, size,
    };
    use rv_core::{ColorThemeId, GridRect, Locale, ThemePreference, UiFontSize};

    use crate::{MonoButton, MonoButtonVariant};
    use rv_ui_kit::test_support::open_test_window;
    use rv_ui_kit::theme::{MonoTheme, apply_theme_to_gpui};

    use super::model::{
        ConstraintsResolver, SpringboardConfig, SpringboardCopy, SpringboardEvent, SpringboardItem,
        SpringboardTabMeta, TileConstraints,
    };
    use super::state::SpringboardState;
    use super::view::Springboard;

    const STAGE: Size<gpui_kit::Pixels> = size(px(1200.), px(800.));

    fn test_theme() -> MonoTheme {
        MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Light, false)
    }

    fn test_constraints() -> ConstraintsResolver {
        Rc::new(|_tab: &str, _span| TileConstraints {
            min_w: 80,
            min_h: 60,
            preferred_max_h: None,
        })
    }

    fn test_copy() -> SpringboardCopy {
        SpringboardCopy {
            block_drag: Rc::new(|name: &str| SharedString::from(format!("Drag {name}"))),
            block_remove: Rc::new(|name: &str| SharedString::from(format!("Remove {name}"))),
            group_tab_list: SharedString::from("Tabs"),
            group_close_tab: SharedString::from("Close tab"),
            group_ungroup: SharedString::from("Ungroup"),
        }
    }

    fn meta(id: &str, title: &str) -> (String, SpringboardTabMeta) {
        (
            id.to_owned(),
            SpringboardTabMeta {
                id: id.to_owned(),
                title: SharedString::from(title.to_owned()),
                default_span: (8, 6),
            },
        )
    }

    struct BodyView {
        theme: MonoTheme,
        clicks: Rc<Cell<usize>>,
        tab_id: String,
    }

    impl Render for BodyView {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.clicks.clone();
            let _ = cx;
            div()
                .id(SharedString::from(format!("tile-body-{}", self.tab_id)))
                .test_support()
                .size_full()
                .child(
                    MonoButton::new(
                        SharedString::from(format!("tile-body-button-{}", self.tab_id)),
                        "Ping",
                    )
                    .variant(MonoButtonVariant::Primary)
                    .on_press(move |_, _| clicks.set(clicks.get() + 1))
                    .build_base(&self.theme),
                )
        }
    }

    struct Harness {
        state: Entity<SpringboardState>,
        tabs: HashMap<String, SpringboardTabMeta>,
        mounted: HashMap<String, AnyView>,
        stage_focus: FocusHandle,
        theme: MonoTheme,
        events: Rc<RefCell<Vec<SpringboardEvent>>>,
    }

    impl Render for Harness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let items = self.state.read(cx).items().to_vec();
            let events = self.events.clone();
            let on_event: Rc<dyn Fn(SpringboardEvent, &mut Window, &mut App)> =
                Rc::new(move |event, _window, _cx| events.borrow_mut().push(event));
            div().size_full().child(
                Springboard::new(
                    self.state.clone(),
                    items,
                    self.tabs.clone(),
                    self.stage_focus.clone(),
                    test_copy(),
                    self.theme,
                    on_event,
                )
                .mounted_views(self.mounted.clone()),
            )
        }
    }

    struct Fixture {
        window: AnyWindowHandle,
        view: Entity<Harness>,
        state: Entity<SpringboardState>,
        clicks: Rc<Cell<usize>>,
    }

    fn boot(
        cx: &mut TestAppContext,
        config: SpringboardConfig,
        items: Vec<SpringboardItem>,
        tabs: Vec<(String, SpringboardTabMeta)>,
        with_body: bool,
    ) -> Fixture {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = test_theme();
        let clicks = Rc::new(Cell::new(0));
        let clicks_for_body = clicks.clone();
        let tab_map: HashMap<String, SpringboardTabMeta> = tabs.into_iter().collect();
        let tabs_for_state = tab_map.clone();
        let state_slot: Rc<RefCell<Option<Entity<SpringboardState>>>> = Rc::default();
        let slot = state_slot.clone();
        let items_for_state = items.clone();
        let (window, view) = open_test_window(cx, Some(STAGE), move |_window, cx| {
            let constraints = test_constraints();
            let state = cx.new(|_| SpringboardState::new(config, constraints.clone()));
            state.update(cx, |state, cx| {
                state.sync(items_for_state, tabs_for_state, config, constraints, cx);
                state.note_stage_bounds(
                    Bounds {
                        origin: Point::new(px(0.), px(0.)),
                        size: STAGE,
                    },
                    cx,
                );
            });
            *slot.borrow_mut() = Some(state.clone());

            let mut mounted = HashMap::new();
            if with_body {
                for tab_id in tab_map.keys() {
                    let clicks = clicks_for_body.clone();
                    let body_tab = tab_id.clone();
                    let body = cx.new(move |_| BodyView {
                        theme,
                        clicks,
                        tab_id: body_tab,
                    });
                    mounted.insert(tab_id.clone(), body.into());
                }
            }
            cx.new(|cx| Harness {
                state,
                tabs: tab_map.clone(),
                mounted,
                stage_focus: cx.focus_handle(),
                theme,
                events: Rc::new(RefCell::new(Vec::new())),
            })
        });
        let state = state_slot
            .borrow()
            .clone()
            .expect("harness built its state");
        Fixture {
            window,
            view,
            state,
            clicks,
        }
    }

    fn render(cx: &mut TestAppContext, window: AnyWindowHandle) {
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .expect("render springboard window");
        cx.run_until_parked();
    }

    fn click(cx: &mut TestAppContext, window: AnyWindowHandle, id: &str) {
        let id = gpui_kit::ElementId::Name(SharedString::from(id.to_owned()));
        cx.update_window(window, move |_, window, cx| {
            let position = window.find(id.clone()).bounds().center();
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    modifiers: Modifiers::default(),
                    ..Default::default()
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
        })
        .expect("dispatch harness click");
        cx.run_until_parked();
    }

    fn tile(id: &str, tab: &str, rect: GridRect) -> SpringboardItem {
        SpringboardItem::Tile {
            id: id.to_owned(),
            tab_id: tab.to_owned(),
            rect,
        }
    }

    fn with_state<R>(
        cx: &mut TestAppContext,
        state: &Entity<SpringboardState>,
        read: impl FnOnce(&SpringboardState) -> R,
    ) -> R {
        cx.update(|cx| read(state.read(cx)))
    }

    #[gpui_kit::test]
    fn edit_mode_has_zero_px_layout_shift_and_shields_body_clicks(cx: &mut TestAppContext) {
        let items = vec![
            tile("library", "library-tab", GridRect::new(0, 0, 24, 16)),
            SpringboardItem::Group {
                id: "right".to_owned(),
                tab_ids: vec!["lyrics-tab".to_owned(), "chat-tab".to_owned()],
                active_tab_id: "lyrics-tab".to_owned(),
                rect: GridRect::new(24, 0, 24, 16),
            },
        ];
        let fixture = boot(
            cx,
            SpringboardConfig::default(),
            items,
            vec![
                meta("library-tab", "Library"),
                meta("lyrics-tab", "Lyrics"),
                meta("chat-tab", "Chat"),
            ],
            true,
        );
        render(cx, fixture.window);

        let body_before = cx
            .update_window(fixture.window, |_, window, _| {
                (
                    window.find("tile-body-library-tab").bounds(),
                    window.find("canvas-tab-lyrics-tab").bounds(),
                )
            })
            .expect("measure normal mode");
        click(cx, fixture.window, "tile-body-button-library-tab");
        assert_eq!(
            fixture.clicks.get(),
            1,
            "Normal Mode bodies stay interactive"
        );

        fixture
            .state
            .update(cx, |state, cx| state.set_editing(true, cx));
        render(cx, fixture.window);

        let body_after = cx
            .update_window(fixture.window, |_, window, _| {
                (
                    window.find("tile-body-library-tab").bounds(),
                    window.find("canvas-tab-lyrics-tab").bounds(),
                )
            })
            .expect("measure edit mode");
        assert_eq!(
            body_before.0, body_after.0,
            "Edit Mode must not shift the Tile body by a single pixel"
        );
        assert_eq!(
            body_before.1.size.width, body_after.1.size.width,
            "Edit Mode must not widen Group tab chips"
        );

        click(cx, fixture.window, "tile-body-button-library-tab");
        assert_eq!(
            fixture.clicks.get(),
            1,
            "Edit Mode shields clicks inside tile bodies"
        );
        assert!(
            !with_state(cx, &fixture.state, |state| state.active_interaction()),
            "the shield click never leaks an active drag"
        );
    }

    #[gpui_kit::test]
    fn virtual_clock_dwell_merge_and_escape_cancel_cleanly(cx: &mut TestAppContext) {
        use std::time::Duration;

        let items = vec![
            tile("chat", "chat-tab", GridRect::new(0, 0, 16, 14)),
            tile("library", "library-tab", GridRect::new(16, 0, 32, 28)),
        ];
        let fixture = boot(
            cx,
            SpringboardConfig {
                editing: true,
                ..SpringboardConfig::default()
            },
            items.clone(),
            vec![meta("chat-tab", "Chat"), meta("library-tab", "Library")],
            false,
        );
        render(cx, fixture.window);

        let library = with_state(cx, &fixture.state, |state| {
            state
                .items()
                .iter()
                .find(|item| item.id() == "library")
                .cloned()
        })
        .expect("library item");
        let core = with_state(cx, &fixture.state, |state| {
            state.resting_visual_rect(&library)
        });
        let core_point = point(px(core.x + 30.0), px(core.y + 60.0));

        fixture.state.update(cx, |state, cx| {
            state.start_item_drag("chat", point(px(40.), px(40.)), cx);
        });
        cx.update(|cx| {
            SpringboardState::route_pointer_move(&fixture.state, core_point, cx);
        });
        cx.run_until_parked();

        let hud = with_state(cx, &fixture.state, |state| state.merge_hud())
            .expect("the merge HUD charges on the core");
        assert!(!hud.locked);
        assert!(hud.progress < 0.5);

        cx.executor().advance_clock(Duration::from_millis(160));
        cx.run_until_parked();
        render(cx, fixture.window);
        let hud =
            with_state(cx, &fixture.state, |state| state.merge_hud()).expect("still charging");
        assert!(hud.progress > 0.8 && !hud.locked, "charges without locking");
        cx.update_window(fixture.window, |_, window, _| {
            assert!(window.find("canvas-merge-ring-library").visible());
            assert!(
                window.try_find("canvas-merge-progress").is_none(),
                "merge dwell must not render a progress bar"
            );
            assert!(
                window.try_find("canvas-merge-hud").is_none(),
                "merge dwell must not render a floating HUD card"
            );
        })
        .expect("check ring-only dwell feedback");

        cx.executor().advance_clock(Duration::from_millis(40));
        cx.run_until_parked();
        render(cx, fixture.window);
        let hud = with_state(cx, &fixture.state, |state| state.merge_hud()).expect("locked");
        assert!(hud.locked, ">= 180 ms locks the merge");
        cx.update_window(fixture.window, |_, window, _| {
            assert!(window.find("canvas-merge-ring-library").visible());
            assert!(window.try_find("canvas-merge-progress").is_none());
            assert!(window.try_find("canvas-merge-hud").is_none());
        })
        .expect("check ring-only locked feedback");

        let focus = cx.update(|cx| fixture.view.read(cx).stage_focus.clone());
        cx.update_window(fixture.window, |_, window, cx| {
            focus.focus(window, cx);
            window.press("escape", cx);
        })
        .expect("press escape");
        cx.run_until_parked();

        let (active, hud_cleared, live_items) = with_state(cx, &fixture.state, |state| {
            (
                state.active_interaction(),
                state.merge_hud().is_none(),
                state.live_items().to_vec(),
            )
        });
        assert!(!active, "Escape cancels the drag");
        assert!(hud_cleared, "Escape clears the merge HUD");
        assert_eq!(
            live_items, items,
            "Escape leaves zero orphaned preview state"
        );
    }

    #[gpui_kit::test]
    fn rtl_drag_tracks_physical_pointer_and_hits_mirrored_target(cx: &mut TestAppContext) {
        let items = vec![
            tile("chat", "chat-tab", GridRect::new(0, 0, 12, 16)),
            tile("library", "library-tab", GridRect::new(24, 0, 24, 16)),
        ];
        let fixture = boot(
            cx,
            SpringboardConfig {
                editing: true,
                rtl: true,
                ..SpringboardConfig::default()
            },
            items,
            vec![meta("chat-tab", "Chat"), meta("library-tab", "Library")],
            false,
        );
        render(cx, fixture.window);

        let (chat_rect, lib_rect) = with_state(cx, &fixture.state, |state| {
            let chat = state
                .items()
                .iter()
                .find(|i| i.id() == "chat")
                .cloned()
                .expect("chat");
            let lib = state
                .items()
                .iter()
                .find(|i| i.id() == "library")
                .cloned()
                .expect("library");
            (
                state.resting_visual_rect(&chat),
                state.resting_visual_rect(&lib),
            )
        });
        assert!(
            chat_rect.x > lib_rect.x,
            "in RTL col 0 (`chat`) sits physically to the right of col 24 (`library`)"
        );

        let start = point(px(chat_rect.x + chat_rect.w * 0.5), px(chat_rect.y + 40.0));
        let target_core = point(px(lib_rect.x + lib_rect.w * 0.5), px(lib_rect.y + 60.0));
        fixture.state.update(cx, |state, cx| {
            state.start_item_drag("chat", start, cx);
        });
        cx.update(|cx| {
            SpringboardState::route_pointer_move(&fixture.state, target_core, cx);
        });
        cx.run_until_parked();

        let lifted = with_state(cx, &fixture.state, |state| state.lifted_rect()).expect("lifted");
        assert!(
            lifted.x < chat_rect.x,
            "moving mouse physically left moves the lifted card physically left in RTL"
        );
        let hud = with_state(cx, &fixture.state, |state| state.merge_hud())
            .expect("pointer on mirrored library core starts charging merge in RTL");
        assert_eq!(hud.target_id, "library");
    }

    #[gpui_kit::test]
    fn reduce_motion_snaps_springboard_bounds_immediately(cx: &mut TestAppContext) {
        let fixture = boot(
            cx,
            SpringboardConfig::default(),
            vec![tile("library", "library-tab", GridRect::new(0, 0, 8, 8))],
            vec![meta("library-tab", "Library")],
            false,
        );
        render(cx, fixture.window);
        cx.update(|cx| cx.set_reduce_motion(true));

        let moved = tile("library", "library-tab", GridRect::new(16, 16, 8, 8));
        fixture.state.update(cx, |state, cx| {
            state.sync_items(vec![moved.clone()], cx);
        });
        render(cx, fixture.window);

        let target = with_state(cx, &fixture.state, |state| {
            state.resting_visual_rect(&moved)
        });
        let bounds = cx
            .update_window(fixture.window, |_, window, _| {
                window.find("canvas-block-library").bounds()
            })
            .expect("measure reduced-motion bounds");
        assert!(
            (f32::from(bounds.origin.x) - target.x).abs() <= 1.0
                && (f32::from(bounds.origin.y) - target.y).abs() <= 1.0,
            "reduce motion snaps in one frame ({:?} vs {:?})",
            bounds.origin,
            (target.x, target.y)
        );
    }

    #[gpui_kit::test]
    fn sub_floor_viewport_overflows_gracefully_and_clears_when_widened(cx: &mut TestAppContext) {
        let constraints: ConstraintsResolver = Rc::new(|_tab: &str, _span| TileConstraints {
            min_w: 420,
            min_h: 280,
            preferred_max_h: None,
        });
        let items = vec![
            tile("left", "left-tab", GridRect::new(0, 0, 24, 32)),
            tile("right", "right-tab", GridRect::new(24, 0, 24, 32)),
        ];
        let state = cx.new(|_| SpringboardState::new(SpringboardConfig::default(), constraints));
        state.update(cx, |state, cx| {
            state.sync_items(items, cx);
            state.note_stage_bounds_quiet(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(1200.), px(700.)),
            });
        });
        assert!(
            !state.read_with(cx, |state, _| state.overflows_viewport()),
            "stage wider than min_stage_px must not overflow"
        );
        let epoch_before = state.read_with(cx, |state, _| state.viewport_epoch());

        let changed = state.update(cx, |state, _| {
            state.note_stage_bounds_quiet(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(500.), px(240.)),
            })
        });
        assert!(changed);
        let (overflows, live, min, epoch_after) = state.read_with(cx, |state, _| {
            (
                state.overflows_viewport(),
                state.live_stage_px(),
                state.min_stage_px(),
                state.viewport_epoch(),
            )
        });
        assert!(
            overflows,
            "sub-floor viewport must activate overflow scroll"
        );
        assert!(
            live.width >= min.width && live.height >= min.height,
            "live stage {live:?} must never crush below min_stage_px {min:?}"
        );
        assert!(epoch_after > epoch_before);

        state.update(cx, |state, _| {
            state.note_stage_bounds_quiet(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(1000.), px(600.)),
            });
        });
        assert!(
            !state.read_with(cx, |state, _| state.overflows_viewport()),
            "widening back above min_stage_px must clear overflow scroll"
        );
    }

    #[gpui_kit::test]
    fn tab_tear_off_into_narrower_empty_region_shows_drop_slot_and_commits_on_release(
        cx: &mut TestAppContext,
    ) {
        let items = vec![
            tile("spectrum", "spectrum-tab", GridRect::new(0, 0, 23, 9)),
            tile("oscilloscope", "osc-tab", GridRect::new(0, 9, 23, 7)),
            tile("peak", "peak-tab", GridRect::new(23, 0, 7, 16)),
            tile("library", "library-tab", GridRect::new(0, 16, 30, 13)),
            tile("player", "player-tab", GridRect::new(0, 29, 48, 3)),
            SpringboardItem::Group {
                id: "right".to_owned(),
                tab_ids: vec![
                    "lyrics-tab".to_owned(),
                    "chat-tab".to_owned(),
                    "spec-tab".to_owned(),
                ],
                active_tab_id: "lyrics-tab".to_owned(),
                rect: GridRect::new(30, 0, 18, 10),
            },
        ];
        let mut spec_meta = meta("spec-tab", "Spectrogram");
        spec_meta.1.default_span = (20, 16);
        let fixture = boot(
            cx,
            SpringboardConfig {
                editing: true,
                ..SpringboardConfig::default()
            },
            items,
            vec![
                meta("spectrum-tab", "Spectrum"),
                meta("osc-tab", "Oscilloscope"),
                meta("peak-tab", "Peak"),
                meta("library-tab", "Library"),
                meta("player-tab", "Player"),
                meta("lyrics-tab", "Lyrics"),
                meta("chat-tab", "Chat"),
                spec_meta,
            ],
            false,
        );
        render(cx, fixture.window);

        // Plain click on a tab chip in edit mode must never leak an active drag.
        click(cx, fixture.window, "canvas-tab-chat-tab");
        assert!(
            !with_state(cx, &fixture.state, |state| state.active_interaction()),
            "clicking a tab chip in edit mode without moving must not stick an active drag"
        );

        let group_rect = with_state(cx, &fixture.state, |state| {
            let group = state
                .items()
                .iter()
                .find(|item| item.id() == "right")
                .expect("right group");
            state.resting_visual_rect(group)
        });
        let start = point(px(group_rect.x + 80.0), px(group_rect.y + 12.0));
        // Drag straight down into the empty 18x19 region below the right group.
        let empty_drop = point(
            px(group_rect.x + group_rect.w * 0.5),
            px(group_rect.y + group_rect.h + 180.0),
        );

        let new_id = fixture
            .state
            .update(cx, |state, _| state.allocate_item_id());
        fixture.state.update(cx, |state, cx| {
            state.start_tab_tear_drag("right", "spec-tab", &new_id, (20, 16), start, cx);
        });
        cx.update(|cx| {
            SpringboardState::route_pointer_move(&fixture.state, empty_drop, cx);
        });
        cx.run_until_parked();
        render(cx, fixture.window);

        // Drop slot must appear in the empty right-hand hole and preview the fitted 18x16 tile.
        cx.update_window(fixture.window, |_, window, _| {
            assert!(
                window.try_find("canvas-drop-slot").is_some(),
                "a valid tear-off landing must paint the drop-slot outline"
            );
        })
        .expect("check drop slot");

        let committed = fixture
            .state
            .update(cx, |state, cx| state.finish_interaction(cx))
            .expect("releasing over the empty hole commits the torn-off tab");
        let SpringboardEvent::CommitItems(committed_items) = committed else {
            panic!("expected CommitItems, got {committed:?}");
        };
        let torn = committed_items
            .iter()
            .find(|item| item.id() == new_id)
            .expect("torn-off tile is present in committed items");
        assert_eq!(torn.tab_ids(), ["spec-tab".to_owned()]);
        assert_eq!(torn.rect().span(), (18, 16));
        assert!(
            torn.rect().col == 30 && torn.rect().row >= 10 && torn.rect().bottom() <= 29,
            "torn-off tile should land inside the empty 18x19 hole, got {:?}",
            torn.rect()
        );
    }

    #[gpui_kit::test]
    fn springboard_drag_continues_when_pointer_moves_outside_stage_bounds(cx: &mut TestAppContext) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = test_theme();
        let config = SpringboardConfig {
            editing: true,
            ..SpringboardConfig::default()
        };
        let items = vec![
            tile("chat", "chat-tab", GridRect::new(0, 0, 12, 16)),
            tile("library", "library-tab", GridRect::new(12, 0, 36, 16)),
        ];
        let tabs: HashMap<String, SpringboardTabMeta> =
            vec![meta("chat-tab", "Chat"), meta("library-tab", "Library")]
                .into_iter()
                .collect();
        let stage_size = size(px(400.), px(260.));

        struct SubStageHarness {
            state: Entity<SpringboardState>,
            tabs: HashMap<String, SpringboardTabMeta>,
            stage_focus: FocusHandle,
            theme: MonoTheme,
        }
        impl Render for SubStageHarness {
            fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let items = self.state.read(cx).items().to_vec();
                let on_event: Rc<dyn Fn(SpringboardEvent, &mut Window, &mut App)> =
                    Rc::new(|_, _, _| {});
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(div().w(px(400.)).h(px(260.)).child(Springboard::new(
                        self.state.clone(),
                        items,
                        self.tabs.clone(),
                        self.stage_focus.clone(),
                        test_copy(),
                        self.theme,
                        on_event,
                    )))
            }
        }

        let state_slot: Rc<RefCell<Option<Entity<SpringboardState>>>> = Rc::default();
        let slot = state_slot.clone();
        let (window, _) = open_test_window(cx, Some(size(px(700.), px(500.))), move |_, cx| {
            let constraints = test_constraints();
            let state = cx.new(|_| SpringboardState::new(config, constraints.clone()));
            state.update(cx, |state, cx| {
                state.sync(items, tabs.clone(), config, constraints, cx);
                state.note_stage_bounds(
                    Bounds {
                        origin: Point::new(px(0.), px(0.)),
                        size: stage_size,
                    },
                    cx,
                );
            });
            *slot.borrow_mut() = Some(state.clone());
            cx.new(|cx| SubStageHarness {
                state,
                tabs,
                stage_focus: cx.focus_handle(),
                theme,
            })
        });
        let state = state_slot.borrow().clone().expect("state");
        render(cx, window);

        let chat_rect = with_state(cx, &state, |s| s.resting_visual_rect(&s.items()[0]));
        let start = point(px(chat_rect.x + chat_rect.w * 0.5), px(chat_rect.y + 30.0));
        state.update(cx, |s, cx| {
            s.start_item_drag("chat", start, cx);
        });
        render(cx, window);
        assert!(with_state(cx, &state, |s| s.active_interaction()));

        cx.update_window(window, |_, window, cx| {
            let outside_pos = point(start.x + px(140.), px(420.));
            assert!(!window.find("canvas-stage").bounds().contains(&outside_pos));
            window.dispatch_event(
                PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                    position: outside_pos,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                }),
                cx,
            );
            window.render_frame(cx);
        })
        .expect("move outside stage");
        cx.run_until_parked();

        let lifted = with_state(cx, &state, |s| s.lifted_rect()).expect("lifted rect");
        assert!(
            lifted.x > chat_rect.x + 20.0,
            "drag outside stage bounds must keep updating lifted card x ({} vs {})",
            lifted.x,
            chat_rect.x
        );

        cx.update_window(window, |_, window, cx| {
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    position: point(start.x + px(140.), px(420.)),
                    button: MouseButton::Left,
                    click_count: 1,
                    modifiers: Modifiers::default(),
                }),
                cx,
            );
            window.render_frame(cx);
        })
        .expect("release outside stage");
        cx.run_until_parked();
        assert!(
            !with_state(cx, &state, |s| s.active_interaction()),
            "releasing outside stage bounds must finish interaction"
        );
    }
}
