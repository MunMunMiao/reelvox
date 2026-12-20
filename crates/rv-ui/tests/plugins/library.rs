//! Integration tests for `rv-plugin-library` inside the modular canvas workbench.

use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AppContext, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, Point,
    Role, point, px,
};

fn click_point(
    window: &mut gpui_kit::Window,
    position: Point<gpui_kit::Pixels>,
    click_count: usize,
    cx: &mut gpui_kit::App,
) {
    window.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            ..Default::default()
        }),
        cx,
    );
    window.render_frame(cx);
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        }),
        cx,
    );
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count,
            ..Default::default()
        }),
        cx,
    );
    window.render_frame(cx);
}
use rv_core::{
    CreateProviderInput, LayoutPresetId, Locale, ProviderKind, SettingsPatch, WorkspaceState,
};
use rv_plugin_api::HostEvent;
use rv_plugin_library::test_support::{ID as LIBRARY_PLUGIN, RUN_ID as LIBRARY_RUN_ID};
use rv_ui::test_support::{
    Boot, boot, emit_host_event, render, seed_tracks, until, wait_for_element,
};
use rv_ui::ui_tree_audit::{assert_no_unexpected_text_overlap, assert_within_viewport};

#[gpui_kit::test]
fn library_singleton_canvas_block_syncs_worklists_selection_and_palette_lifecycle(
    cx: &mut gpui_kit::TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    render(cx, window);

    cx.update_window(window, |_, window, cx| {
        assert!(window.find("library-plugin-root").visible());
        assert!(window.find("worklist-tabs-bar").visible());
        assert!(window.find("library-track-table").visible());

        // Singleton "library" is already placed in ClassicWorkbench, so Add Block hides it.
        state.update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.try_find("palette-add-library").is_none());
        window.press("escape", cx);
        window.click("titlebar-finish-editing", cx);
    })
    .unwrap();

    // Selecting a row in library-track-table syncs WorkbenchState selection through HostServices.
    let first_row = format!("track-row-{}", ids[0]);
    wait_for_element(cx, window, first_row.clone());
    cx.update_window(window, |_, window, cx| {
        window.click(first_row, cx);
    })
    .unwrap();
    cx.read(|cx| {
        assert_eq!(state.read(cx).selected_track_ids(), [ids[0]]);
    });

    // Creating a new worklist via right-clicking the tab strip updates WorkbenchState::active_worklist_id().
    let initial_wl = cx.read(|cx| state.read(cx).active_worklist_id().unwrap());
    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find("worklist-create").is_none());
        assert!(
            window
                .try_find(format!("worklist-tab-actions-{initial_wl}"))
                .is_none()
        );
        window.right_click(format!("worklist-tab-{initial_wl}"), cx);
        window.render_frame(cx);
        window
            .within("worklist-actions-surface")
            .click("menu-worklist-new", cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.read(|cx| state.read(cx).active_worklist_id() != Some(initial_wl))
    });
    let created_wl = cx.read(|cx| state.read(cx).active_worklist_id().unwrap());
    cx.update_window(window, |_, window, cx| {
        assert!(window.find(format!("worklist-tab-{created_wl}")).visible());
        window.click(format!("worklist-tab-{initial_wl}"), cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.read(|cx| state.read(cx).active_worklist_id() == Some(initial_wl))
    });

    // Closing the library CanvasBlock restores "library" in Edit Mode Add Block; adding re-mounts it.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            state.close_canvas_tabs_by_id(&["tab-library-main".to_owned()], cx);
            state.set_editing_layout(false, cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find("library-plugin-root").is_none());
        state.update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.find("palette-add-library").visible());
        window.click("palette-add-library", cx);
        window.render_frame(cx);
        window.click("titlebar-finish-editing", cx);
    })
    .unwrap();
    cx.run_until_parked();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(window.find("library-plugin-root").visible());
        let tab = state
            .read(cx)
            .workspace()
            .tabs
            .values()
            .find(|t| t.plugin == LIBRARY_PLUGIN)
            .expect("re-placed library tab");
        assert_eq!(tab.run_id, LIBRARY_RUN_ID);
    })
    .unwrap();

    // Switching to PureListening leaves library unmounted cleanly while retaining command/preset integrity.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.apply_synced_workspace(
                WorkspaceState::from_preset(LayoutPresetId::PureListening),
                "test",
                cx,
            );
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("library-plugin-root").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn library_context_menu_lists_unified_plugin_contributions_and_opens_tool_windows(
    cx: &mut gpui_kit::TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    wait_for_element(cx, window, format!("track-row-{}", ids[0]));

    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{}", ids[0]), cx);
        window.render_frame(cx);
        let menu = window.within("library-row-context-menu");
        for expected in [
            "ctx-plugin-cover-viewer.track-view",
            "ctx-plugin-lyrics.track-view",
            "ctx-plugin-lyrics.track-edit",
            "ctx-plugin-spectrogram.track-inspect",
            "ctx-plugin-forensics.inspector-audit",
            "ctx-plugin-properties-view",
            "ctx-plugin-properties-edit",
        ] {
            assert!(menu.find(expected).visible(), "missing {expected}");
        }
        assert!(
            menu.try_find("ctx-plugin-transcode.dispatch-add").is_none(),
            "retired transcode.dispatch-add row item must not exist"
        );
        assert_eq!(
            menu.find("ctx-plugin-cover-viewer.track-view").disabled(),
            Some(true)
        );
        let menu_text = gpui_kit::base::test_support::texts(window)
            .into_iter()
            .filter(|node| {
                node.visible() && node.path().contains(&"library-row-context-menu".into())
            })
            .map(|node| node.text().to_owned())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            menu_text.contains(rv_i18n::t(rv_core::Locale::EnUs, "plugin.transcode.name"))
                || menu_text.contains("Transcode"),
            "missing Transcode cascading submenu in {menu_text:?}"
        );
        window.click("ctx-plugin-properties-edit", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.read(|cx| {
        assert!(
            state
                .read(cx)
                .tool_windows()
                .values()
                .any(|rec| rec.entry_id == "properties")
        );
    });
}

#[gpui_kit::test]
fn library_sort_and_rtl_layout_preserve_containment_and_no_overlap(
    cx: &mut gpui_kit::TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    let _ids = seed_tracks(&state, cx);
    let second_wl = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state
                .create_worklist_now(Some("Lossless Archive".into()), None, cx)
                .unwrap()
                .id
        })
    });
    wait_for_element(cx, window, "col-header-title".into());
    cx.update_window(window, |_, window, cx| {
        window.click("col-header-title", cx);
        window.render_frame(cx);
        assert!(window.find("col-sort-title").visible());
        assert!(
            window
                .try_find("track-table-sort-status")
                .is_some_and(|s| s.label().is_some())
        );
    })
    .unwrap();

    for locale in [Locale::EnUs, Locale::Ar] {
        let rtl = locale == Locale::Ar;
        cx.update(|cx| {
            state.update(cx, |state, cx| state.set_locale(locale, cx));
        });
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            assert_within_viewport(
                window,
                &[
                    "library-plugin-root",
                    "worklist-tabs-bar",
                    "library-track-table",
                ],
            );
            let first_wl = state
                .read(cx)
                .worklists()
                .first()
                .expect("first worklist")
                .id;
            assert!(window.try_find("worklist-create").is_none());
            let first_tab = window.find(format!("worklist-tab-{first_wl}")).bounds();
            let second_tab = window.find(format!("worklist-tab-{second_wl}")).bounds();
            assert!(if rtl {
                second_tab.center().x < first_tab.center().x
            } else {
                second_tab.center().x > first_tab.center().x
            });
            let _rows = window
                .within("library-track-table")
                .find_all_by_role(Role::Row);
            assert_no_unexpected_text_overlap(window, Some("library-plugin-root"));
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn library_list_hides_health_wraps_no_format_pill_disables_dblclick_edit_and_clears_selection_on_blank_clicks(
    cx: &mut gpui_kit::TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    assert!(ids.len() >= 2, "seed_tracks should create multiple rows");
    wait_for_element(cx, window, format!("track-row-{}", ids[0]));

    // 1. Health column is gone, legacy "health" in persisted columns is ignored, and Format has no pill wrapper.
    cx.update(|cx| {
        let mut legacy_lib = state.read(cx).settings().library.clone();
        let mut raw_cols = serde_json::json!(["cover", "title", "health", "format", "duration"]);
        legacy_lib = serde_json::from_value(serde_json::json!({
            "columns": raw_cols.take(),
            "columnWidths": legacy_lib.column_widths,
            "autoSizeColumns": legacy_lib.auto_size_columns,
            "columnWeights": legacy_lib.column_weights,
        }))
        .expect("deserialize legacy library settings with health column");
        state.update(cx, |s, cx| {
            s.patch_settings(
                SettingsPatch {
                    library: Some(Some(legacy_lib)),
                    ..SettingsPatch::default()
                },
                cx,
            );
        });
    });
    render(cx, window);

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("col-header-health").is_none());
        assert!(window.try_find(format!("health-{}", ids[0])).is_none());
        let format_cell = window.find(format!("format-{}", ids[0]));
        assert!(format_cell.visible());
        assert_eq!(
            format_cell.label(),
            None,
            "Format cell should render plain mono text instead of a StatusBadge pill"
        );

        // 2. UI v2 removed inline table cell editing: neither double-click nor F2 opens an inline editor.
        let title_cell = window
            .find(format!("cell-title-{}", ids[0]))
            .bounds()
            .center();
        click_point(window, title_cell, 2, cx);
        assert!(
            window
                .try_find(format!("track-inline-title-{}", ids[0]))
                .is_none(),
            "double-click must not enter inline cell edit"
        );
        assert_eq!(state.read(cx).selected_track_ids(), [ids[0]]);

        window.press("f2", cx);
        window.render_frame(cx);
        assert!(
            window
                .try_find(format!("track-inline-title-{}", ids[0]))
                .is_none(),
            "F2 must not mount retired inline cell editor in UI v2"
        );
    })
    .unwrap();

    // 3. Single and multi-select clear on blank table body and blank tabs bar.
    let last_id = *ids.last().unwrap();
    for selection in [vec![ids[0]], vec![ids[0], ids[1]]] {
        // Blank table body below last row
        cx.update(|cx| {
            state.update(cx, |s, cx| s.select_tracks(selection.clone(), cx));
        });
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            let body = window.find("library-table-body").bounds();
            let last_row = window.find(format!("track-row-{last_id}")).bounds();
            assert!(body.bottom() > last_row.bottom() + px(8.));
            let blank_body = point(body.center().x, last_row.bottom() + px(8.));
            click_point(window, blank_body, 1, cx);
        })
        .unwrap();
        cx.read(|cx| {
            assert!(
                state.read(cx).selected_track_ids().is_empty(),
                "clicking blank library-table-body must clear selection {selection:?}"
            );
        });

        // Blank worklist-tabs-bar area
        cx.update(|cx| {
            state.update(cx, |s, cx| s.select_tracks(selection.clone(), cx));
        });
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            let bar = window.find("worklist-tabs-bar").bounds();
            let active_wl = state.read(cx).active_worklist_id().unwrap();
            let tab = window.find(format!("worklist-tab-{active_wl}")).bounds();
            let blank_tab_strip = point((tab.right() + bar.right()) * 0.5, bar.center().y);
            click_point(window, blank_tab_strip, 1, cx);
        })
        .unwrap();
        cx.read(|cx| {
            assert!(
                state.read(cx).selected_track_ids().is_empty(),
                "clicking blank worklist-tabs-bar must clear selection {selection:?}"
            );
        });
    }

    // 4. Clicking Chat `+` menu trigger preserves track selection so "Add selected tracks" stays enabled,
    //    whereas clicking another analyzer pane (e.g. Lyrics) clears track selection.
    let (lyrics_tab_id, chat_tab_id) = cx.read(|cx| {
        let tabs = &state.read(cx).workspace().tabs;
        let lyrics = tabs
            .values()
            .find(|t| t.plugin == "lyrics.live")
            .expect("classic lyrics tab")
            .id
            .clone();
        let chat = tabs
            .values()
            .find(|t| t.plugin == "chat")
            .expect("classic chat tab")
            .id
            .clone();
        (lyrics, chat)
    });
    cx.update(|cx| {
        state.update(cx, |s, cx| {
            s.app()
                .providers_create(CreateProviderInput {
                    kind: ProviderKind::Openai,
                    name: "Test Provider".into(),
                    api_url: Some("http://127.0.0.1:9/v1".into()),
                    models_url: None,
                    openai_api_mode: None,
                    models: Some(vec![rv_core::ProviderModelEntry {
                        id: "gpt-4o-mini".into(),
                        display_name: None,
                        source: rv_core::ModelSource::Manual,
                        supported_reasoning_efforts: Vec::new(),
                        enabled: true,
                    }]),
                    options: None,
                    enabled: Some(true),
                    api_key: Some("fixture-key".into()),
                })
                .unwrap();
            s.activate_canvas_tab(&chat_tab_id, cx);
            s.select_tracks(vec![ids[0], ids[1]], cx);
        });
        emit_host_event(&state, HostEvent::AiCatalogChanged, cx);
    });
    cx.run_until_parked();
    render(cx, window);
    wait_for_element(cx, window, "chat-plus-trigger".into());
    cx.update_window(window, |_, window, cx| {
        window.click("chat-plus-trigger", cx);
        window.render_frame(cx);
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert_eq!(state.read(cx).selected_track_ids(), &[ids[0], ids[1]]);
        assert_ne!(window.find("chat-plus-tracks").disabled(), Some(true));
        window.press("escape", cx);
        window.render_frame(cx);
    })
    .unwrap();

    // Switching right group back to Lyrics and clicking inside its card clears selection.
    cx.update(|cx| {
        state.update(cx, |s, cx| {
            s.activate_canvas_tab(&lyrics_tab_id, cx);
        });
    });
    render(cx, window);
    wait_for_element(cx, window, "lyrics-overflow-menu".into());
    cx.update_window(window, |_, window, cx| {
        let lyrics_center = window
            .find("canvas-group-preset-classic-right")
            .bounds()
            .center();
        click_point(window, lyrics_center, 1, cx);
    })
    .unwrap();
    cx.read(|cx| {
        assert!(
            state.read(cx).selected_track_ids().is_empty(),
            "clicking inside Lyrics card must clear track selection"
        );
    });
}

#[gpui_kit::test]
fn library_column_picker_and_worklist_columns_menu_across_locales(
    cx: &mut gpui_kit::TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    let _ids = seed_tracks(&state, cx);
    render(cx, window);

    // 1. UI v2 permanently removes `library-config-btn` / `library-config-popover` from WorklistTabsBar
    //    and places `#` (`column-picker-trigger`) in `library-table-header` + `menu-worklist-columns` in tab context menu.
    let active_wl = cx.read(|cx| {
        state
            .read(cx)
            .active_worklist_id()
            .expect("active worklist")
    });
    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find("library-config-btn").is_none());
        assert!(window.try_find("library-config-popover").is_none());
        assert!(window.try_find("worklist-create").is_none());
        assert!(window.find("column-picker-trigger").visible());

        // Right-clicking the `#` header or clicking `column-picker-trigger` opens column picker menu.
        window.click("column-picker-trigger", cx);
        window.render_frame(cx);
    })
    .unwrap();

    // Close any open header popup via Escape, then verify worklist tab context menu `menu-worklist-columns`.
    cx.update_window(window, |_, window, cx| {
        window.press("escape", cx);
        window.render_frame(cx);
        window.right_click(format!("worklist-tab-{active_wl}"), cx);
        window.render_frame(cx);
        assert!(
            window
                .within("worklist-actions-surface")
                .find("menu-worklist-columns")
                .visible()
        );
        window.press("escape", cx);
        window.render_frame(cx);
    })
    .unwrap();

    // 2. Clean layout audit across LTR (`en-US`, `zh-Hans`) and RTL (`ar`).
    for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
        cx.update(|cx| {
            state.update(cx, |s, cx| {
                s.patch_settings(
                    SettingsPatch {
                        locale: Some(Some(locale)),
                        ..Default::default()
                    },
                    cx,
                );
            });
        });
        render(cx, window);
        cx.update_window(window, |_, window, _| {
            assert_within_viewport(
                window,
                &[
                    "library-plugin-root",
                    "worklist-tabs-bar",
                    "library-table-header",
                    "column-picker-trigger",
                ],
            );
            assert_no_unexpected_text_overlap(window, Some("library-plugin-root"));
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn covers_changed_during_library_scroll_does_not_churn_library_state(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::base::test_support::sized_image_source;
    use gpui_kit::{ImageSource, ScrollDelta, size};
    use rv_plugin_library::test_support::LibraryPluginView;
    use rv_ui::test_support::{open_pane, sample_track, seed_one_track};
    use std::cell::Cell;
    use std::rc::Rc;

    let Boot { window, state, .. } = boot(cx);
    let ids: Vec<i64> = cx
        .update_window(window, |_, window, cx| {
            let source = sized_image_source(64, 64);
            let ImageSource::Custom(load) = source(&"library-scroll-cover".into()) else {
                unreachable!("sized test image source");
            };
            let image = load(window, cx)
                .expect("sized image")
                .expect("render image");
            state.update(cx, |s, cx| {
                (1..=45)
                    .map(|idx| {
                        let mut track = sample_track(idx, &format!("ScrollTrack {idx:02}"));
                        track.has_cover = true;
                        track.cover_hash = Some("lib-scroll-hash".to_owned());
                        let id = seed_one_track(s, cx, track);
                        s.seed_cover_image(id, Some("lib-scroll-hash"), image.clone(), cx);
                        id
                    })
                    .collect()
            })
        })
        .expect("seed library tracks");

    let (pane_win, pane) = open_pane::<LibraryPluginView>(cx, &state, "tab-library-main");
    cx.simulate_window_resize(pane_win, size(px(1000.), px(420.)));
    wait_for_element(cx, pane_win, format!("track-row-{}", ids[0]));

    let lib_notifies = Rc::new(Cell::new(0usize));
    let table_notifies = Rc::new(Cell::new(0usize));
    let (_lib_sub, _table_sub) = cx.update(|cx| {
        let lib_state = pane.read(cx).state().clone();
        let table_view = pane.read(cx).table_view().clone();
        let lib_counter = Rc::clone(&lib_notifies);
        let table_counter = Rc::clone(&table_notifies);
        let lib_sub = cx.observe(&lib_state, move |_, _| {
            lib_counter.set(lib_counter.get() + 1);
        });
        let table_sub = cx.observe(&table_view, move |_, _| {
            table_counter.set(table_counter.get() + 1);
        });
        (lib_sub, table_sub)
    });

    // 1. Scroll through rows whose covers are already cached, let scroll effects flush, then
    //    burst `CoversChanged`: neither `LibraryState`, `LibraryPluginView`, nor `TrackTableView`
    //    should churn.
    cx.update_window(pane_win, |_, window, cx| {
        window.render_frame(cx);
        for _ in 0..4 {
            window.scroll(
                "library-table-body",
                ScrollDelta::Pixels(point(px(0.), px(-80.))),
                cx,
            );
            window.render_frame(cx);
        }
        window.draw(cx).clear(cx);
    })
    .expect("scroll library table");
    cx.run_until_parked();
    cx.update_window(pane_win, |_, window, cx| {
        window.render_frame(cx);
        window.draw(cx).clear(cx);
    })
    .expect("settle post-scroll frame");

    lib_notifies.set(0);
    table_notifies.set(0);
    let renders_before = cx.read(|cx| pane.read(cx).render_count_for_test());
    cx.update_window(pane_win, |_, window, cx| {
        for _ in 0..10 {
            emit_host_event(&state, HostEvent::CoversChanged, cx);
        }
        window.draw(cx).clear(cx);
    })
    .expect("burst CoversChanged on settled table");
    cx.run_until_parked();

    let renders_after = cx.read(|cx| pane.read(cx).render_count_for_test());
    assert_eq!(
        lib_notifies.get(),
        0,
        "HostEvent::CoversChanged must not notify LibraryState"
    );
    if gpui_kit::GPUI_FAST {
        assert_eq!(
            renders_after, renders_before,
            "HostEvent::CoversChanged must not re-render LibraryPluginView chrome"
        );
    }
    assert_eq!(
        table_notifies.get(),
        0,
        "HostEvent::CoversChanged must not notify TrackTableView when visible covers are settled"
    );

    // 2. Add a visible row with an uncached cover (`has_cover = true`, no seeded image) and verify
    //    `TrackTableView` DOES notify on `CoversChanged` while `LibraryState` still stays quiet.
    let uncached_id = cx.update(|cx| {
        state.update(cx, |s, cx| {
            let mut track = sample_track(100, "UncachedCover");
            track.has_cover = true;
            track.cover_hash = Some("uncached-scroll-hash".to_owned());
            seed_one_track(s, cx, track)
        })
    });
    until(cx, |cx| {
        cx.read(|cx| {
            pane.read(cx)
                .state()
                .read(cx)
                .tracks()
                .iter()
                .any(|row| row.id == uncached_id)
        })
    });
    cx.update_window(pane_win, |_, window, cx| {
        window.render_frame(cx);
        for _ in 0..16 {
            window.scroll(
                "library-table-body",
                ScrollDelta::Pixels(point(px(0.), px(-120.))),
                cx,
            );
            window.render_frame(cx);
        }
        assert!(
            window.find(format!("track-row-{uncached_id}")).visible(),
            "scrolling to bottom must bring the uncached-cover track into view"
        );
        window.draw(cx).clear(cx);
    })
    .expect("scroll to uncached cover");
    cx.run_until_parked();

    // Render once more after any background miss settles so `pending_covers` reflects the live
    // visible placeholder, then verify `CoversChanged` wakes `TrackTableView` but not `LibraryState`.
    cx.update_window(pane_win, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("render uncached placeholder");
    cx.run_until_parked();
    cx.update_window(pane_win, |_, window, cx| {
        window.render_frame(cx);
        window.draw(cx).clear(cx);
    })
    .expect("settle post-scroll frame");

    lib_notifies.set(0);
    table_notifies.set(0);
    cx.update_window(pane_win, |_, window, cx| {
        emit_host_event(&state, HostEvent::CoversChanged, cx);
        window.draw(cx).clear(cx);
    })
    .expect("emit CoversChanged for uncached cover");
    cx.run_until_parked();

    assert_eq!(
        lib_notifies.get(),
        0,
        "HostEvent::CoversChanged must still never notify LibraryState"
    );
    assert!(
        table_notifies.get() >= 1,
        "TrackTableView must notify on CoversChanged when a visible row is awaiting its thumbnail"
    );
}
