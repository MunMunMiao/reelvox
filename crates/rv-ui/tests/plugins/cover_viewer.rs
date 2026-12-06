use gpui_kit::base::test_support::sized_image_source;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AppContext, ImageSource, ScrollDelta, SharedString, TestAppContext, point, px, size,
};
use rv_audio::{PlayerStateSnapshot, PlayerStatus};
use rv_core::{BackendEvent, CoverEdit, DockZoneId, SetCoverInput};
use rv_i18n::Locale;
use rv_ui::test_support::{
    Boot, BootOptions, boot, boot_with, dock_control_id, import, sample_track, seed_one_track,
    track_ids, until, write_wav,
};
use rv_ui::ui_tree_audit::{assert_no_unexpected_text_overlap, assert_within_viewport};

const PLUGIN: &str = "cover-viewer";
const VIEW: &str = "ctx-cover-viewer-view";

fn seed(boot: &Boot, cx: &mut TestAppContext) -> [i64; 3] {
    cx.update_window(boot.window, |_, window, cx| {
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
    .expect("workbench")
}

fn open_selection(boot: &Boot, ids: &[i64], cx: &mut TestAppContext) {
    cx.update_window(boot.window, |_, window, cx| {
        boot.state
            .update(cx, |state, cx| state.select_tracks(ids.to_vec(), cx));
        window.render_frame(cx);
        window.right_click(format!("track-row-{}", ids[0]), cx);
        window.click(VIEW, cx);
    })
    .expect("workbench");
}

fn open_follow(boot: &Boot, cx: &mut TestAppContext) {
    cx.update_window(boot.window, |_, window, cx| {
        boot.state.update(cx, |state, cx| {
            state.set_dock_open(DockZoneId::Right, true, cx)
        });
        window.render_frame(cx);
        window.click(
            dock_control_id(boot.state.read(cx), DockZoneId::Right, "add"),
            cx,
        );
        window.click("dock-menu-cover-viewer", cx);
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

fn active_viewer(boot: &Boot, cx: &mut TestAppContext) -> String {
    cx.read(|cx| {
        let tab = boot
            .state
            .read(cx)
            .active_tab(DockZoneId::Right)
            .expect("active viewer");
        assert_eq!(tab.plugin, PLUGIN);
        format!("cover-viewer-{}", tab.id)
    })
}

fn viewer_count(boot: &Boot, cx: &mut TestAppContext) -> usize {
    cx.read(|cx| {
        boot.state
            .read(cx)
            .workspace()
            .tabs
            .values()
            .filter(|tab| tab.plugin == PLUGIN)
            .count()
    })
}

fn wait_visible(boot: &Boot, id: &str, cx: &mut TestAppContext) {
    let id = SharedString::from(id.to_owned());
    until(cx, |cx| {
        cx.update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find(id.clone())
                .is_some_and(|element| element.visible())
        })
        .expect("workbench")
    });
}

#[gpui_kit::test]
fn row_menu_view_cover_opens_viewer_for_selection(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let [wide, tall, bare] = seed(&boot, cx);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("track-row-{bare}"), cx);
        assert_eq!(window.find(VIEW).disabled(), Some(true));
        window.press("escape", cx);
    })
    .expect("workbench");
    open_selection(&boot, &[wide], cx);
    let viewer = active_viewer(&boot, cx);
    play(&boot, tall, cx);
    wait_visible(&boot, &format!("{viewer}-image"), cx);
    cx.update_window(boot.window, |_, window, cx| {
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
    .expect("workbench");
}

#[gpui_kit::test]
fn multi_selection_opens_gallery_and_dedupes_by_set(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let [wide, tall, bare] = seed(&boot, cx);
    open_selection(&boot, &[wide, tall, bare], cx);
    let viewer = active_viewer(&boot, cx);
    wait_visible(&boot, &format!("{viewer}-tile-{wide}"), cx);
    cx.update_window(boot.window, |_, window, cx| {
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
    .expect("workbench");
    open_selection(&boot, &[tall, bare, wide], cx);
    assert_eq!(viewer_count(&boot, cx), 1);
    assert_eq!(active_viewer(&boot, cx), viewer);
}

#[gpui_kit::test]
fn follow_viewer_updates_on_track_change(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let [wide, tall, _] = seed(&boot, cx);
    open_follow(&boot, cx);
    let viewer = active_viewer(&boot, cx);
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
    cx.update_window(boot.window, |_, window, cx| {
        window.click(
            dock_control_id(boot.state.read(cx), DockZoneId::Right, "add"),
            cx,
        );
        window.click("dock-menu-chat", cx);
    })
    .expect("workbench");
    open_follow(&boot, cx);
    assert_eq!(viewer_count(&boot, cx), 1);
    assert_eq!(active_viewer(&boot, cx), viewer);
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
    let image = format!("{}-image", active_viewer(&boot, cx));
    play(&boot, id, cx);
    wait_visible(&boot, &image, cx);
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
    let viewer = active_viewer(&boot, cx);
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
    open_selection(&boot, &ids, cx);
    let viewer = active_viewer(&boot, cx);
    wait_visible(&boot, &format!("{viewer}-tile-{}", ids[0]), cx);
    cx.update_window(boot.window, |_, window, cx| {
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
        boot.state.update(cx, |state, cx| {
            state.set_locale(Locale::Ar, cx);
            state.set_dock_width(DockZoneId::Right, 240., cx);
            state.set_dock_open(DockZoneId::Right, false, cx);
        });
    });
    open_selection(&boot, &ids, cx);
    let viewer = active_viewer(&boot, cx);
    wait_visible(&boot, &format!("{viewer}-tile-{}", ids[0]), cx);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        let [first, second, third] = ids.map(|id| format!("{viewer}-tile-{id}"));
        assert_no_unexpected_text_overlap(window, Some(&viewer));
        assert_within_viewport(window, &[&viewer, &first, &second, &third]);
        assert!(window.find(viewer.clone()).bounds().size.width < px(320.));
        assert!(window.find(first).bounds().left() > window.find(second).bounds().left());
    })
    .expect("workbench");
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
    let viewer = active_viewer(&boot, cx);
    let image_id = format!("{viewer}-image");
    play(&boot, wide_id, cx);
    wait_visible(&boot, &image_id, cx);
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
    wait_visible(&boot, &format!("{viewer}-placeholder"), cx);

    let late_image = make_image(100, 40, cx);
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.seed_cover_image(late_id, Some("late-hash"), late_image, cx);
        });
    });
    wait_visible(&boot, &image_id, cx);
}
