use gpui_kit::base::test_support::sized_image_source;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, AppContext, ImageSource, ScrollDelta, SharedString, TestAppContext, point, px,
    size,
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
    let (tool_win, _) = open_pane::<CoverViewerView>(cx, &boot.state, &tab_id);
    (format!("cover-viewer-{tab_id}"), tool_win)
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
            state.launch_default_entry(LIVE_ENTRY, None, cx)
        });
        window.render_frame(cx);
    })
    .expect("workbench");
    cx.run_until_parked();
    assert_eq!(viewer_count(&boot, cx), 1);
    assert_eq!(active_follow_viewer(&boot, cx), viewer);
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
    let boot = boot(cx);
    let ids = seed(&boot, cx);
    let (viewer, tool_win) = open_selection(&boot, &ids, cx);
    wait_visible(tool_win, &format!("{viewer}-tile-{}", ids[0]), cx);
    cx.update_window(tool_win, |_, window, cx| {
        window.render_frame(cx);
        let tile = format!("{viewer}-tile-{}", ids[0]);
        let image = format!("{viewer}-image");
        window.click(tile.clone(), cx);
        window.render_frame(cx);
        let fitted = window.find(image.clone()).bounds();
        window.scroll(image.clone(), ScrollDelta::Lines(point(0., 2.)), cx);
        window.render_frame(cx);
        let zoomed = window.find(image.clone()).bounds();
        assert!(zoomed.size.width > fitted.size.width);
        assert!((zoomed.center().x - fitted.center().x).as_f32().abs() < 1.);
        window.double_click(image.clone(), cx);
        window.render_frame(cx);
        let reset = window.find(image.clone()).bounds();
        assert_eq!(reset.size, fitted.size);
        let start = reset.center();
        window.drag(start, start + point(px(12.), px(8.)), cx);
        window.render_frame(cx);
        assert!(window.find(image.clone()).bounds().left() > reset.left());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find(image).is_none());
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
        assert!(window.find(first).bounds().left() > window.find(second).bounds().left());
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
    assert_eq!(viewer_count(&boot, cx), 1);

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
    assert_eq!(viewer_count(&boot, cx), 0);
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
