use gpui_kit::base::test_support::sized_image_source;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, AppContext, Entity, ImageSource, Modifiers, PinchEvent, PlatformInput,
    ScrollDelta, ScrollEvent, SharedString, TestAppContext, point, px, size,
};
use rv_audio::{PlayerStateSnapshot, PlayerStatus};
use rv_core::{BackendEvent, CanvasItem, CoverEdit, SetCoverInput, canonical_tracks_run_id};
use rv_i18n::Locale;
use rv_plugin_api::Invocation;
use rv_plugin_cover_viewer::test_support::CoverViewerView;
use rv_ui::actions::OpenPlugin;
use rv_ui::test_support::{
    Boot, BootOptions, boot, boot_with, import, open_pane, sample_track, seed_one_track, track_ids,
    until, wait_for_element, write_wav,
};
use rv_ui::ui_tree_audit::{assert_no_unexpected_text_overlap, assert_within_viewport};

const LIVE_ENTRY: &str = "cover-viewer.live";
const TRACK_ENTRY: &str = "cover-viewer.track";
const VIEW: &str = "ctx-plugin-cover-viewer.track-view";

fn seed(boot: &Boot, cx: &mut TestAppContext) -> [i64; 3] {
    let ids = cx
        .update_window(boot.window, |_, window, cx| {
            boot.state.update(cx, |state, cx| {
                let tracks = [
                    (1, "Alpha", Some((100, 40))),
                    (2, "Bravo", Some((40, 100))),
                    (3, "Charlie", None),
                ]
                .map(|(index, title, dimensions)| {
                    let mut track = sample_track(index, title);
                    track.has_cover = dimensions.is_some();
                    track.cover_hash = dimensions.map(|_| title.to_owned());
                    let id = seed_one_track(state, cx, track);
                    (id, title, dimensions)
                });
                tracks.map(|(id, title, dimensions)| {
                    if let Some((width, height)) = dimensions {
                        let source = sized_image_source(width, height);
                        let ImageSource::Custom(load) = source(&"fixture".into()) else {
                            unreachable!("sized test image source");
                        };
                        let image = load(window, cx)
                            .expect("sized image")
                            .expect("render image");
                        state.seed_cover_image(id, Some(title), image, cx);
                    }
                    id
                })
            })
        })
        .expect("workbench");
    wait_for_element(cx, boot.window, format!("track-row-{}", ids[0]));
    ids
}

fn open_selection(boot: &Boot, ids: &[i64], cx: &mut TestAppContext) -> (String, AnyWindowHandle) {
    let (viewer, tool_win, _) = open_selection_with_view(boot, ids, cx);
    (viewer, tool_win)
}

fn open_selection_with_view(
    boot: &Boot,
    ids: &[i64],
    cx: &mut TestAppContext,
) -> (String, AnyWindowHandle, Entity<CoverViewerView>) {
    wait_for_element(cx, boot.window, format!("track-row-{}", ids[0]));
    cx.update_window(boot.window, |_, window, cx| {
        boot.state
            .update(cx, |state, cx| state.select_tracks(ids.to_vec(), cx));
        window.render_frame(cx);
        window.right_click(format!("track-row-{}", ids[0]), cx);
        window.render_frame(cx);
        window.click(VIEW, cx);
    })
    .expect("workbench");
    cx.run_until_parked();
    let run_id = canonical_tracks_run_id(ids).expect("non-empty track ids");
    let tab_id = cx.read(|cx| {
        boot.state
            .read(cx)
            .tool_windows()
            .values()
            .find(|tw| tw.entry_id == TRACK_ENTRY && tw.tab.run_id == run_id)
            .expect("opened cover-viewer.track tool window")
            .tab
            .id
            .clone()
    });
    let (tool_win, view) = open_pane::<CoverViewerView>(cx, &boot.state, &tab_id);
    (format!("cover-viewer-{tab_id}"), tool_win, view)
}

fn open_follow(boot: &Boot, cx: &mut TestAppContext) {
    cx.update_window(boot.window, |_, window, cx| {
        if !boot.state.read(cx).is_editing_layout() {
            boot.state
                .update(cx, |state, cx| state.set_editing_layout(true, cx));
            window.render_frame(cx);
        }
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        window.click("palette-add-cover-viewer.live", cx);
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(false, cx));
        window.render_frame(cx);
    })
    .expect("workbench");
}

fn play(boot: &Boot, id: i64, cx: &mut TestAppContext) {
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let row = state.track_by_id(id).expect("fixture track").clone();
            state.set_playback_preview(
                PlayerStateSnapshot {
                    track_id: Some(id),
                    status: PlayerStatus::Playing,
                    title: row.title.clone().unwrap_or_default(),
                    has_cover: row.has_cover,
                    cover_hash: row.cover_hash.clone(),
                    ..Default::default()
                },
                Some(row),
                cx,
            );
        });
    });
}

fn is_cover_entry(plugin: &str) -> bool {
    plugin == LIVE_ENTRY || plugin == TRACK_ENTRY
}

fn active_follow_viewer(boot: &Boot, cx: &mut TestAppContext) -> String {
    cx.read(|cx| {
        let ws = boot.state.read(cx).workspace();
        let tab = ws
            .tabs
            .values()
            .find(|tab| tab.plugin == LIVE_ENTRY)
            .expect("live cover tab");
        let item = ws
            .items
            .iter()
            .find(|item| item.contains_tab(&tab.id))
            .expect("live cover item");
        assert_eq!(item.active_tab_id(), tab.id);
        format!("cover-viewer-{}", tab.id)
    })
}

fn viewer_count(boot: &Boot, cx: &mut TestAppContext) -> usize {
    cx.read(|cx| {
        let state = boot.state.read(cx);
        let canvas = state
            .workspace()
            .tabs
            .values()
            .filter(|tab| is_cover_entry(&tab.plugin))
            .count();
        let tools = state
            .tool_windows()
            .values()
            .filter(|tw| is_cover_entry(&tw.entry_id))
            .count();
        canvas + tools
    })
}

fn wait_visible(window: AnyWindowHandle, id: &str, cx: &mut TestAppContext) {
    let id = SharedString::from(id.to_owned());
    until(cx, |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find(id.clone())
                .is_some_and(|element| element.visible())
        })
        .expect("window")
    });
}

#[gpui_kit::test]
fn row_menu_view_cover_opens_viewer_for_selection(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let [wide, tall, bare] = seed(&boot, cx);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("track-row-{bare}"), cx);
        window.render_frame(cx);
        assert_eq!(window.find(VIEW).disabled(), Some(true));
        window.press("escape", cx);
    })
    .expect("workbench");
    let (viewer, tool_win) = open_selection(&boot, &[wide], cx);
    play(&boot, tall, cx);
    wait_visible(tool_win, &format!("{viewer}-image"), cx);
    cx.update_window(tool_win, |_, window, cx| {
        window.render_frame(cx);
        let bounds = window
            .within(viewer.clone())
            .find(format!("{viewer}-image"))
            .bounds();
        assert!(
            bounds.size.width > bounds.size.height,
            "the explicit tab must keep Alpha's wide cover"
        );
    })
    .expect("tool window");
}

#[gpui_kit::test]
fn multi_selection_opens_gallery_and_dedupes_by_set(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let [wide, tall, bare] = seed(&boot, cx);
    let (viewer, tool_win) = open_selection(&boot, &[wide, tall, bare], cx);
    wait_visible(tool_win, &format!("{viewer}-tile-{wide}"), cx);
    cx.update_window(tool_win, |_, window, cx| {
        window.render_frame(cx);
        for id in [wide, tall, bare] {
            assert!(
                window
                    .within(viewer.clone())
                    .find(format!("{viewer}-tile-{id}"))
                    .visible()
            );
        }
    })
    .expect("tool window");
    let (viewer2, _) = open_selection(&boot, &[tall, bare, wide], cx);
    assert_eq!(viewer_count(&boot, cx), 1);
    assert_eq!(viewer2, viewer);
}

#[gpui_kit::test]
fn follow_viewer_updates_on_track_change(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let [wide, tall, _] = seed(&boot, cx);
    open_follow(&boot, cx);
    let viewer = active_follow_viewer(&boot, cx);
    let live_tab = cx.read(|cx| {
        boot.state
            .read(cx)
            .workspace()
            .find_tab_by_run_id(LIVE_ENTRY, "live")
            .expect("live cover tab")
            .id
            .clone()
    });
    let mut events = cx.read(|cx| boot.state.read(cx).app().subscribe_events());
    for (id, landscape) in [(wide, true), (tall, false)] {
        play(&boot, id, cx);
        cx.update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            let image = format!("{viewer}-image");
            let bounds = window.find(image.clone()).bounds();
            assert_eq!(bounds.size.width > bounds.size.height, landscape);
            window.click(image, cx);
        })
        .expect("workbench");
    }
    while let Ok(event) = events.try_recv() {
        assert!(
            !matches!(event, BackendEvent::WorkspaceChanged(_)),
            "track changes at fit and clicks without pan must not publish workspace updates",
        );
    }
    let chat_tab = cx.read(|cx| {
        boot.state
            .read(cx)
            .workspace()
            .find_tab_by_run_id("chat", "new")
            .expect("boot chat tab")
            .id
            .clone()
    });
    cx.update_window(boot.window, |_, window, cx| {
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.try_find("palette-add-cover-viewer.live").is_none());
        window.press("escape", cx);
        boot.state.update(cx, |state, cx| {
            let mut ws = state.workspace().clone();
            ws.items.retain(|item| !item.contains_tab(&live_tab));
            for item in &mut ws.items {
                if let CanvasItem::Group {
                    tab_ids,
                    active_tab_id,
                    ..
                } = item
                    && tab_ids.contains(&chat_tab)
                {
                    tab_ids.push(live_tab.clone());
                    *active_tab_id = chat_tab.clone();
                }
            }
            state.apply_synced_workspace(ws, "test", cx);
            state.set_editing_layout(false, cx);
        });
        window.render_frame(cx);
        assert_eq!(
            boot.state
                .read(cx)
                .workspace()
                .items
                .iter()
                .find(|item| item.contains_tab(&chat_tab))
                .map(|item| item.active_tab_id()),
            Some(chat_tab.as_str())
        );
        boot.state.update(cx, |state, cx| {
            let tool_tab = state.launch_default_entry(LIVE_ENTRY, None, cx);
            assert!(tool_tab.is_some());
            state.set_editing_layout(true, cx);
            let focused = state.add_canvas_block(LIVE_ENTRY, cx);
            assert_eq!(focused.as_deref(), Some(live_tab.as_str()));
            state.set_editing_layout(false, cx);
        });
        window.render_frame(cx);
    })
    .expect("workbench");
    cx.run_until_parked();
    assert_eq!(
        cx.read(|cx| boot
            .state
            .read(cx)
            .workspace()
            .tabs
            .values()
            .filter(|t| is_cover_entry(&t.plugin))
            .count()),
        1
    );
    assert_eq!(viewer_count(&boot, cx), 2);
    let focused_tab = cx.read(|cx| {
        let ws = boot.state.read(cx).workspace();
        ws.items
            .iter()
            .find(|item| item.contains_tab(&live_tab))
            .map(|item| item.active_tab_id().to_owned())
    });
    assert_eq!(focused_tab.as_deref(), Some(live_tab.as_str()));
    assert_eq!(viewer, format!("cover-viewer-{live_tab}"));
}

#[gpui_kit::test]
fn follow_viewer_loads_edited_artwork_for_the_playing_track(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let track = dir.path().join("cover.wav");
    write_wav(&track);
    import(cx, &boot.state, vec![track.display().to_string()]);
    let id = track_ids(cx, &boot.state)[0];
    let (app, runtime) = cx.read(|cx| {
        let state = boot.state.read(cx);
        (state.app().clone(), state.tokio_handle().clone())
    });
    let replace_cover = |cx: &mut TestAppContext, name, width, height| {
        let path = dir.path().join(name);
        image::RgbaImage::from_pixel(width, height, image::Rgba([32, 128, 64, 255]))
            .save(&path)
            .unwrap();
        let result = runtime
            .block_on(app.set_cover(SetCoverInput {
                source: None,
                summary: String::new(),
                track_ids: vec![id],
                cover: CoverEdit::SetFile {
                    path: path.display().to_string(),
                },
            }))
            .unwrap();
        assert_eq!(result.updated_track_ids, [id]);
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.reload_after_write(cx))
        });
    };
    replace_cover(cx, "wide.png", 100, 40);
    until(cx, |cx| {
        cx.read(|cx| boot.state.read(cx).track_by_id(id).unwrap().has_cover)
    });
    open_follow(&boot, cx);
    let image = format!("{}-image", active_follow_viewer(&boot, cx));
    play(&boot, id, cx);
    wait_visible(boot.window, &image, cx);
    let artwork_size = |cx: &mut TestAppContext| {
        cx.update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find(image.clone())
                .map(|element| element.bounds().size)
        })
        .unwrap()
    };
    assert!(artwork_size(cx).is_some_and(|bounds| bounds.width > bounds.height));

    replace_cover(cx, "tall.png", 40, 100);
    until(cx, |cx| {
        artwork_size(cx).is_some_and(|bounds| bounds.height > bounds.width)
    });
}

#[gpui_kit::test]
fn follow_viewer_shows_placeholder_for_track_without_cover(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let [wide, _, bare] = seed(&boot, cx);
    open_follow(&boot, cx);
    let viewer = active_follow_viewer(&boot, cx);
    play(&boot, wide, cx);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(format!("{viewer}-image")).visible());
    })
    .expect("workbench");
    play(&boot, bare, cx);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(format!("{viewer}-image")).is_none());
        assert!(window.find(format!("{viewer}-placeholder")).visible());
    })
    .expect("workbench");
}

#[gpui_kit::test]
fn wheel_zoom_and_escape_back_to_gallery(cx: &mut TestAppContext) {
    use std::time::Duration;

    let boot = boot(cx);
    let ids = seed(&boot, cx);
    let (viewer, tool_win) = open_selection(&boot, &ids, cx);
    wait_visible(tool_win, &format!("{viewer}-tile-{}", ids[0]), cx);
    let tile = format!("{viewer}-tile-{}", ids[0]);
    let image = format!("{viewer}-image");
    let fitted = cx
        .update_window(tool_win, |_, window, cx| {
            window.render_frame(cx);
            window.click(tile.clone(), cx);
            window.render_frame(cx);
            let fitted = window.find(image.clone()).bounds();
            window.scroll(image.clone(), ScrollDelta::Lines(point(0., 2.)), cx);
            window.render_frame(cx);
            fitted
        })
        .expect("workbench");
    // Advance past discrete ZoomSmoother settle time.
    for _ in 0..8 {
        cx.executor().advance_clock(Duration::from_millis(45));
        cx.update_window(tool_win, |_, window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
        })
        .expect("settle scroll zoom");
    }
    cx.update_window(tool_win, |_, window, cx| {
        let zoomed = window.find(image.clone()).bounds();
        assert!(zoomed.size.width > fitted.size.width);
        assert!((zoomed.center().x - fitted.center().x).as_f32().abs() < 1.);
        window.double_click(image.clone(), cx);
        window.render_frame(cx);
    })
    .expect("workbench");
    for _ in 0..10 {
        cx.executor().advance_clock(Duration::from_millis(45));
        cx.update_window(tool_win, |_, window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
        })
        .expect("settle double-click reset");
    }
    cx.update_window(tool_win, |_, window, cx| {
        let reset = window.find(image.clone()).bounds();
        assert!(
            (reset.size.width - fitted.size.width).abs() < px(1.)
                && (reset.size.height - fitted.size.height).abs() < px(1.),
            "double-click reset must return to fitted size: reset={reset:?}, fitted={fitted:?}"
        );
        let start = reset.center();
        window.drag(start, start + point(px(12.), px(8.)), cx);
        window.render_frame(cx);
        assert!(window.find(image.clone()).bounds().left() > reset.left());
        window.press("escape", cx);
        window.render_frame(cx);
        let after_esc = window.find(image).bounds();
        assert!(
            (after_esc.left() - reset.left()).abs() < px(1.),
            "Escape resets panned split canvas back to fitted position"
        );
        assert!(window.find(tile).visible());
    })
    .expect("workbench");
}

#[gpui_kit::test]
fn gallery_layout_holds_in_rtl_and_narrow_pane(cx: &mut TestAppContext) {
    let boot = boot_with(
        cx,
        BootOptions {
            size: size(px(900.), px(640.)),
            ..Default::default()
        },
    );
    let ids = seed(&boot, cx);
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.set_locale(Locale::Ar, cx));
    });
    let (viewer, tool_win) = open_selection(&boot, &ids, cx);
    cx.simulate_window_resize(tool_win, size(px(280.), px(640.)));
    wait_visible(tool_win, &format!("{viewer}-tile-{}", ids[0]), cx);
    cx.update_window(tool_win, |_, window, cx| {
        window.render_frame(cx);
        let [first, second, third] = ids.map(|id| format!("{viewer}-tile-{id}"));
        assert_no_unexpected_text_overlap(window, Some(&viewer));
        assert_within_viewport(window, &[&viewer, &first, &second, &third]);
        assert!(window.find(viewer.clone()).bounds().size.width < px(320.));
        assert!(
            window.find(format!("{viewer}-stage")).bounds().left()
                > window
                    .find(format!("{viewer}-gallery-strip"))
                    .bounds()
                    .left(),
            "in RTL split layout the vertical gallery strip mirrors to the leading left edge"
        );
        assert!(
            window.find(first).bounds().top() < window.find(second).bounds().top(),
            "right-side vertical gallery strip stacks thumbnails vertically"
        );
    })
    .expect("tool window");
}

#[gpui_kit::test]
fn follow_viewer_recovers_missing_on_covers_changed_and_updates_same_track_hash(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    let make_image = |width: u32, height: u32, cx: &mut TestAppContext| {
        cx.update_window(boot.window, |_, window, cx| {
            let source = sized_image_source(width, height);
            let ImageSource::Custom(load) = source(&"fixture".into()) else {
                unreachable!("sized test image source");
            };
            load(window, cx)
                .expect("sized image")
                .expect("render image")
        })
        .expect("workbench")
    };

    // Case 1: same-track `cover_hash` change via `PlayerChanged` reloads without `LibraryChanged`.
    let [wide_id, _, _] = seed(&boot, cx);
    open_follow(&boot, cx);
    let viewer = active_follow_viewer(&boot, cx);
    let image_id = format!("{viewer}-image");
    play(&boot, wide_id, cx);
    wait_visible(boot.window, &image_id, cx);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        let bounds = window.find(image_id.clone()).bounds();
        assert!(bounds.size.width > bounds.size.height);
    })
    .expect("workbench");

    let tall_image = make_image(40, 100, cx);
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.seed_cover_image(wide_id, Some("hash-v2"), tall_image, cx);
            let mut row = state.track_by_id(wide_id).expect("track").clone();
            row.cover_hash = Some("hash-v2".to_owned());
            state.set_playback_preview(
                PlayerStateSnapshot {
                    track_id: Some(wide_id),
                    // Transition status so WorkbenchState emits HostEvent::PlayerChanged for the
                    // same `track_id` with the updated `cover_hash` (without `LibraryChanged`).
                    status: PlayerStatus::Paused,
                    title: row.title.clone().unwrap_or_default(),
                    has_cover: true,
                    cover_hash: Some("hash-v2".to_owned()),
                    ..Default::default()
                },
                Some(row),
                cx,
            );
        });
    });
    until(cx, |cx| {
        cx.update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find(image_id.clone())
                .is_some_and(|el| el.bounds().size.height > el.bounds().size.width)
        })
        .expect("workbench")
    });

    // Case 2: `CoverLoad::Missing` recovers when `HostEvent::CoversChanged` fires later.
    let late_id = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let mut track = sample_track(9, "LateCover");
            track.has_cover = true;
            track.cover_hash = Some("late-hash".to_owned());
            seed_one_track(state, cx, track)
        })
    });
    play(&boot, late_id, cx);
    // Initial full cover load fails (no file on disk) and settles on Missing -> placeholder.
    wait_visible(boot.window, &format!("{viewer}-placeholder"), cx);

    let late_image = make_image(100, 40, cx);
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.seed_cover_image(late_id, Some("late-hash"), late_image, cx);
        });
    });
    wait_visible(boot.window, &image_id, cx);
}

#[gpui_kit::test]
fn uncached_optimistic_playback_shows_cover_loading_without_empty_flash(cx: &mut TestAppContext) {
    use super::playback::seed_wav;
    use rv_ui::test_support::{painted_under, plugin_host};
    use std::time::Duration;

    let boot = boot(cx);
    let dir = tempfile::tempdir().unwrap();
    let track = seed_wav(&boot, cx, dir.path(), 1, "Alpha", false);
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_search_text("Exclude Alpha from the page", cx)
        });
    });
    cx.executor().advance_clock(Duration::from_secs(1));
    until(cx, |cx| {
        cx.read(|cx| boot.state.read(cx).track_by_id(track).is_none())
    });
    open_follow(&boot, cx);
    let viewer = active_follow_viewer(&boot, cx);
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_playback_preview(
                PlayerStateSnapshot {
                    track_id: Some(track),
                    status: PlayerStatus::Loading,
                    ..Default::default()
                },
                None,
                cx,
            );
        });
    });
    cx.update_window(boot.window, |_, window, cx| {
        let state = boot.state.read(cx);
        let snapshot = plugin_host(state, None).services().player(cx);
        assert_eq!(snapshot.status, PlayerStatus::Loading);
        assert!(!snapshot.committed);
        window.render_frame(cx);
        let painted = painted_under(window, &viewer);
        assert!(
            painted.contains(&boot.state.read(cx).t("coverViewer.loading")),
            "{painted}"
        );
        assert!(
            !painted.contains(&boot.state.read(cx).t("coverViewer.empty")),
            "{painted}"
        );
    })
    .expect("cover viewer");
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.play_or_toggle_track(track, Some(state.query().clone()), cx);
        });
    });
    until(cx, |cx| {
        cx.read(|cx| {
            let snapshot = plugin_host(boot.state.read(cx), None).services().player(cx);
            snapshot.committed && snapshot.status == PlayerStatus::Playing
        })
    });
}

#[gpui_kit::test]
fn live_cover_hides_from_add_menu_and_reappears_on_close(cx: &mut TestAppContext) {
    let boot = boot(cx);
    cx.update_window(boot.window, |_, window, cx| {
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.find("palette-add-cover-viewer.live").visible());
        window.click("palette-add-cover-viewer.live", cx);
        window.render_frame(cx);
    })
    .expect("workbench");
    cx.run_until_parked();

    let live_tab = cx.read(|cx| {
        boot.state
            .read(cx)
            .workspace()
            .find_tab_by_run_id(LIVE_ENTRY, "live")
            .expect("live cover tab")
            .id
            .clone()
    });
    assert_eq!(viewer_count(&boot, cx), 1);

    cx.update_window(boot.window, |_, window, cx| {
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.try_find("palette-add-cover-viewer.live").is_none());
        window.press("escape", cx);
    })
    .expect("workbench");
    cx.run_until_parked();

    // OpenPlugin opens a standalone ToolWindow without adding a canvas tab.
    cx.update_window(boot.window, |_, window, cx| {
        window.dispatch_action(
            Box::new(OpenPlugin {
                plugin: LIVE_ENTRY.to_owned(),
            }),
            cx,
        );
        window.render_frame(cx);
    })
    .expect("workbench");
    cx.run_until_parked();
    cx.read(|cx| {
        let s = boot.state.read(cx);
        assert_eq!(
            s.workspace()
                .tabs
                .values()
                .filter(|t| is_cover_entry(&t.plugin))
                .count(),
            1
        );
        assert!(
            s.tool_windows()
                .values()
                .any(|tw| tw.entry_id == LIVE_ENTRY)
        );
    });
    assert_eq!(viewer_count(&boot, cx), 2);

    cx.update_window(boot.window, |_, window, cx| {
        boot.state.update(cx, |state, cx| {
            state.close_canvas_tabs_by_id(std::slice::from_ref(&live_tab), cx);
        });
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.find("palette-add-cover-viewer.live").visible());
        window.press("escape", cx);
    })
    .expect("workbench");
    assert_eq!(
        cx.read(|cx| boot
            .state
            .read(cx)
            .workspace()
            .tabs
            .values()
            .filter(|t| is_cover_entry(&t.plugin))
            .count()),
        0
    );
}

#[gpui_kit::test]
fn track_cover_single_vs_multi_menu_ui_and_canonical_dedup(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let [wide, tall, bare] = seed(&boot, cx);

    // Single selection with cover: menu enabled, opens ToolWindow single-image view (no gallery).
    let (single_viewer, single_win) = open_selection(&boot, &[wide], cx);
    wait_visible(single_win, &format!("{single_viewer}-image"), cx);
    cx.update_window(single_win, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(format!("{single_viewer}-image")).visible());
        assert!(
            window
                .try_find(format!("{single_viewer}-tile-{wide}"))
                .is_none()
        );
    })
    .expect("tool window");
    cx.read(|cx| {
        let tw = boot
            .state
            .read(cx)
            .tool_windows()
            .values()
            .find(|tw| tw.entry_id == TRACK_ENTRY)
            .expect("single track cover tool window");
        assert_eq!(tw.tab.plugin, TRACK_ENTRY);
        assert_eq!(tw.tab.run_id, canonical_tracks_run_id(&[wide]).unwrap());
    });

    // Multi-selection including a coverless track: menu stays visible & enabled, opens gallery ToolWindow.
    cx.update_window(boot.window, |_, window, cx| {
        boot.state
            .update(cx, |state, cx| state.select_tracks(vec![bare, wide], cx));
        window.render_frame(cx);
        window.right_click(format!("track-row-{bare}"), cx);
        window.render_frame(cx);
        let item = window.find(VIEW);
        assert!(item.visible());
        assert_ne!(item.disabled(), Some(true));
        window.click(VIEW, cx);
    })
    .expect("workbench");
    cx.run_until_parked();
    let multi_run_id = canonical_tracks_run_id(&[bare, wide]).unwrap();
    let multi_tab_id = cx.read(|cx| {
        boot.state
            .read(cx)
            .tool_windows()
            .values()
            .find(|tw| tw.entry_id == TRACK_ENTRY && tw.tab.run_id == multi_run_id)
            .expect("multi track cover tool window")
            .tab
            .id
            .clone()
    });
    let mixed_viewer = format!("cover-viewer-{multi_tab_id}");
    assert_ne!(mixed_viewer, single_viewer);
    let (mixed_win, _) = open_pane::<CoverViewerView>(cx, &boot.state, &multi_tab_id);
    wait_visible(mixed_win, &format!("{mixed_viewer}-tile-{bare}"), cx);
    cx.update_window(mixed_win, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(format!("{mixed_viewer}-tile-{bare}")).visible());
        assert!(window.find(format!("{mixed_viewer}-tile-{wide}")).visible());
        assert!(window.try_find(format!("{mixed_viewer}-image")).is_none());
    })
    .expect("tool window");

    // Permuted/duplicate track IDs `[b, a, b]` vs `[a, b]` deduplicate to one canonical ToolWindow.
    let expected_run_id = canonical_tracks_run_id(&[wide, tall]).expect("canonical run_id");
    for ids in [vec![tall, wide, tall], vec![wide, tall]] {
        cx.update(|cx| {
            boot.state.update(cx, |state, cx| {
                state.run_plugin_command(
                    TRACK_ENTRY,
                    "view",
                    Invocation {
                        track_ids: ids,
                        worklist_id: None,
                        arg: None,
                    },
                    None,
                    cx,
                );
            });
        });
        cx.run_until_parked();
    }
    cx.read(|cx| {
        let state = boot.state.read(cx);
        let matches: Vec<_> = state
            .tool_windows()
            .values()
            .filter(|tw| tw.entry_id == TRACK_ENTRY && tw.tab.run_id == expected_run_id)
            .collect();
        assert_eq!(matches.len(), 1);
    });
}

#[gpui_kit::test]
fn gallery_scrolls_with_scrollbar_and_preserves_offset_across_expand_escape(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    let ids: Vec<i64> = cx
        .update_window(boot.window, |_, window, cx| {
            let source = sized_image_source(100, 100);
            let ImageSource::Custom(load) = source(&"gallery-fixture".into()) else {
                unreachable!("sized test image source");
            };
            let image = load(window, cx)
                .expect("sized image")
                .expect("render image");
            boot.state.update(cx, |state, cx| {
                (1..=30)
                    .map(|idx| {
                        let title = format!("Track {idx:02}");
                        let mut track = sample_track(idx, &title);
                        track.has_cover = true;
                        track.cover_hash = Some("shared-gallery-hash".to_owned());
                        let id = seed_one_track(state, cx, track);
                        state.seed_cover_image(id, Some("shared-gallery-hash"), image.clone(), cx);
                        id
                    })
                    .collect()
            })
        })
        .expect("seed 30 gallery tracks");

    let (viewer, tool_win, view) = open_selection_with_view(&boot, &ids, cx);
    cx.simulate_window_resize(tool_win, size(px(540.), px(300.)));
    let first_tile = format!("{viewer}-tile-{}", ids[0]);
    wait_visible(tool_win, &first_tile, cx);

    let gallery_id = format!("{viewer}-gallery");
    let scrolled_offset = cx
        .update_window(tool_win, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.find(gallery_id.clone()).visible(),
                "gallery uniform_list must be mounted and observable"
            );
            assert_eq!(view.read(cx).gallery_scroll_offset().y, px(0.));

            // Scroll down several steps so later rows come into view.
            for _ in 0..6 {
                window.scroll(
                    gallery_id.clone(),
                    ScrollDelta::Pixels(point(px(0.), px(-60.))),
                    cx,
                );
                window.render_frame(cx);
            }
            let offset = view.read(cx).gallery_scroll_offset().y;
            assert!(
                offset < px(-100.),
                "cover gallery must scroll vertically, got offset {offset:?}"
            );

            // Pick a visible tile from the scrolled vertical strip, select it, then press Escape.
            let mid_id = ids[3];
            let mid_tile = format!("{viewer}-tile-{mid_id}");
            assert!(
                window.find(mid_tile.clone()).visible(),
                "scrolled vertical gallery strip must reveal tile {mid_tile}"
            );
            window.click(mid_tile.clone(), cx);
            window.render_frame(cx);
            assert!(window.find(format!("{viewer}-image")).visible());
            assert!(window.find(mid_tile.clone()).visible());

            window.press("escape", cx);
            window.render_frame(cx);
            assert!(window.find(format!("{viewer}-image")).visible());
            assert!(
                window.find(mid_tile).visible(),
                "pressing Escape in split layout keeps the scrolled vertical gallery strip intact"
            );
            let restored = view.read(cx).gallery_scroll_offset().y;
            assert!(
                (restored - offset).abs() < px(1.),
                "gallery scroll offset must survive expand -> Escape: before={offset:?}, after={restored:?}"
            );
            offset
        })
        .expect("gallery tool window");
    assert!(scrolled_offset < px(-100.));
}

#[gpui_kit::test]
fn single_cover_pixel_scroll_zooms_smoothly_anchors_cursor_supports_pinch_and_yields_at_bounds(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    let large_id = cx
        .update_window(boot.window, |_, window, cx| {
            let source = sized_image_source(1000, 1000);
            let ImageSource::Custom(load) = source(&"large-cover".into()) else {
                unreachable!("sized test image source");
            };
            let image = load(window, cx)
                .expect("sized image")
                .expect("render image");
            boot.state.update(cx, |state, cx| {
                let mut track = sample_track(7, "LargeSquare");
                track.has_cover = true;
                track.cover_hash = Some("large-square-hash".to_owned());
                let id = seed_one_track(state, cx, track);
                state.seed_cover_image(id, Some("large-square-hash"), image, cx);
                id
            })
        })
        .expect("seed large cover");
    let (viewer, tool_win, view) = open_selection_with_view(&boot, &[large_id], cx);
    let image_id = format!("{viewer}-image");
    wait_visible(tool_win, &image_id, cx);

    cx.update_window(tool_win, |_, window, cx| {
        window.render_frame(cx);
        let stage_bounds = window.find(viewer.clone()).bounds();
        let off_center = point(
            stage_bounds.origin.x + stage_bounds.size.width * 0.25,
            stage_bounds.origin.y + stage_bounds.size.height * 0.25,
        );

        // 1. 20 tiny macOS trackpad pixel deltas (0.5px each = 10px total) zoom smoothly (~1.022x),
        //    never exploding to 800% (1.12^20), and stay centered while image fits inside viewport.
        for _ in 0..20 {
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: off_center,
                    delta: ScrollDelta::Pixels(point(px(0.), px(0.5))),
                    modifiers: Modifiers::default(),
                    ..Default::default()
                }),
                cx,
            );
        }
        window.render_frame(cx);
        let smooth = view.read(cx).zoom();
        let expected = rv_ui_kit::image_zoom::precise_pixel_zoom_factor(0.5, false).powi(20);
        assert!(
            (smooth - expected).abs() < 0.002,
            "20x0.5px trackpad scroll must zoom smoothly (~{expected:.4}), got {smooth:.4}"
        );
        assert_eq!(
            view.read(cx).pan(),
            (0.0, 0.0),
            "image still fits inside stage at {smooth:.3}x, so pan stays centered without dead voids"
        );

        // 2. Horizontal-dominant trackpad swipe must NOT trigger accidental zoom.
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: off_center,
                delta: ScrollDelta::Pixels(point(px(16.), px(1.5))),
                modifiers: Modifiers::default(),
                ..Default::default()
            }),
            cx,
        );
        assert!((view.read(cx).zoom() - smooth).abs() < 0.0001);

        // 3. Trackpad PinchEvent past viewport size zooms and anchors toward off-center cursor
        //    without exposing dead voids.
        for _ in 0..4 {
            window.dispatch_event(
                PlatformInput::Pinch(PinchEvent {
                    position: off_center,
                    delta: 0.25,
                    ..Default::default()
                }),
                cx,
            );
        }
        window.render_frame(cx);
        assert!(
            view.read(cx).zoom() > 2.2,
            "PinchEvent must zoom CoverViewerView past viewport bounds, got {}",
            view.read(cx).zoom()
        );
        let pan = view.read(cx).pan();
        assert!(
            pan.0 > 1.0 && pan.1 > 1.0,
            "off-center cursor-anchored pinch past viewport bounds must pan toward top-left cursor, got {pan:?}"
        );

        // 4. Keyboard shortcuts ('0', '+', '-') work when focused.
        window.click(image_id.clone(), cx);
        window.render_frame(cx);
        window.press("0", cx);
        window.render_frame(cx);
        assert!((view.read(cx).zoom() - 1.0).abs() < 0.001);
        window.press("=", cx);
        window.render_frame(cx);
        assert!((view.read(cx).zoom() - 1.25).abs() < 0.001);
        window.press("-", cx);
        window.render_frame(cx);
        assert!((view.read(cx).zoom() - 1.0).abs() < 0.001);

        // 5. Extreme drag pan is clamped so the artwork remains grabbable inside the viewport.
        let center = window.find(image_id.clone()).bounds().center();
        window.drag(center, center + point(px(5000.), px(5000.)), cx);
        window.render_frame(cx);
        let dragged_bounds = window.find(image_id).bounds();
        assert!(
            dragged_bounds.left() < stage_bounds.right() - px(20.),
            "clamped drag must keep cover inside viewport: dragged={dragged_bounds:?}, stage={stage_bounds:?}"
        );
        assert!(
            dragged_bounds.top() < stage_bounds.bottom() - px(20.),
            "clamped drag must keep cover inside viewport vertically: dragged={dragged_bounds:?}, stage={stage_bounds:?}"
        );
    })
    .expect("single cover tool window");
}

#[gpui_kit::test]
fn live_cover_debounces_wheel_persist_yields_at_bounds_and_ignores_settled_covers_changed(
    cx: &mut TestAppContext,
) {
    use rv_plugin_api::HostEvent;
    use rv_ui::test_support::emit_host_event;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;

    let boot = boot(cx);
    let [wide, _, _] = seed(&boot, cx);
    open_follow(&boot, cx);
    let live_tab = cx.read(|cx| {
        boot.state
            .read(cx)
            .workspace()
            .find_tab_by_run_id(LIVE_ENTRY, "live")
            .expect("live cover tab")
            .id
            .clone()
    });
    let viewer = format!("cover-viewer-{live_tab}");
    let image_id = format!("{viewer}-image");
    play(&boot, wide, cx);
    let (pane_win, view) = open_pane::<CoverViewerView>(cx, &boot.state, &live_tab);
    wait_visible(pane_win, &image_id, cx);

    let notifies = Rc::new(Cell::new(0usize));
    let tab_state_events = Rc::new(Cell::new(0usize));
    let (_sub, _bus_sub) = cx.update(|cx| {
        let counter = Rc::clone(&notifies);
        let sub = cx.observe(&view, move |_, _| counter.set(counter.get() + 1));
        let bus = rv_ui::test_support::plugin_host(boot.state.read(cx), None)
            .services()
            .events(cx);
        let tab_counter = Rc::clone(&tab_state_events);
        let target_tab = live_tab.clone();
        let bus_sub = cx.subscribe(&bus, move |_, event, _| {
            if matches!(event, HostEvent::TabStateChanged { tab_id } if tab_id.as_ref() == target_tab.as_str())
            {
                tab_counter.set(tab_counter.get() + 1);
            }
        });
        (sub, bus_sub)
    });

    // 1. Settled single artwork ignores unrelated `CoversChanged` bursts.
    cx.update_window(pane_win, |_, window, cx| {
        window.render_frame(cx);
        notifies.set(0);
        for _ in 0..8 {
            emit_host_event(&boot.state, HostEvent::CoversChanged, cx);
        }
        window.draw(cx).clear(cx);
    })
    .expect("live cover pane");
    assert_eq!(
        notifies.get(),
        0,
        "settled CoverViewerView must not re-notify on unrelated CoversChanged bursts"
    );

    // 2. Continuous trackpad wheel scroll debounces workspace tab-state writes (0 immediate emits),
    //    then flushes once after the debounce window with the settled zoom value.
    tab_state_events.set(0);
    cx.update_window(pane_win, |_, window, cx| {
        let center = window.find(viewer.clone()).bounds().center();
        for _ in 0..10 {
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: center,
                    delta: ScrollDelta::Pixels(point(px(0.), px(4.))),
                    modifiers: Modifiers::default(),
                    ..Default::default()
                }),
                cx,
            );
        }
        window.draw(cx).clear(cx);
    })
    .expect("live cover smooth wheel");
    let zoomed = view.read_with(cx, |v, _| v.zoom());
    assert!(
        zoomed > 1.08 && zoomed < 1.12,
        "40px smooth wheel must zoom gently (~1.09x), got {zoomed}"
    );
    assert_eq!(
        tab_state_events.get(),
        0,
        "continuous wheel scroll must debounce TabStateChanged/workspace writes rather than storm every tick"
    );
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    assert_eq!(
        tab_state_events.get(),
        1,
        "debounced wheel zoom must flush exactly one TabStateChanged after settling"
    );
    let persisted_zoom = cx.read(|cx| {
        boot.state
            .read(cx)
            .workspace()
            .tabs
            .get(&live_tab)
            .and_then(|tab| tab.state.get("zoom"))
            .and_then(|v| v.as_f64())
            .expect("persisted zoom in workspace tab state") as f32
    });
    assert!(
        (persisted_zoom - zoomed).abs() < 0.001,
        "debounced flush must persist settled zoom {zoomed}, got {persisted_zoom}"
    );

    // 3. Scrolling further out once clamped at MIN_ZOOM produces zero notifications or state writes.
    cx.update_window(pane_win, |_, window, cx| {
        let center = window.find(viewer.clone()).bounds().center();
        for _ in 0..30 {
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: center,
                    delta: ScrollDelta::Lines(point(0., -3.)),
                    modifiers: Modifiers::default(),
                    ..Default::default()
                }),
                cx,
            );
        }
        window.draw(cx).clear(cx);
    })
    .expect("zoom out to MIN_ZOOM");
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    assert!((view.read_with(cx, |v, _| v.zoom()) - rv_ui_kit::image_zoom::MIN_ZOOM).abs() < 0.001);

    notifies.set(0);
    tab_state_events.set(0);
    cx.update_window(pane_win, |_, window, cx| {
        let center = window.find(viewer.clone()).bounds().center();
        for _ in 0..5 {
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: center,
                    delta: ScrollDelta::Lines(point(0., -2.)),
                    modifiers: Modifiers::default(),
                    ..Default::default()
                }),
                cx,
            );
        }
        window.draw(cx).clear(cx);
    })
    .expect("scroll past MIN_ZOOM");
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    assert_eq!(
        notifies.get(),
        0,
        "clamped scroll past MIN_ZOOM must yield without notifying"
    );
    assert_eq!(
        tab_state_events.get(),
        0,
        "clamped scroll past MIN_ZOOM must not emit TabStateChanged or workspace writes"
    );
}
