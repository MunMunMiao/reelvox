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
            .click("menu-worklist-insert-right", cx);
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
            state.close_canvas_tabs_by_id(&["tab-library-main".to_owned()], cx);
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
            "ctx-plugin-properties-view",
            "ctx-plugin-properties-edit",
            "ctx-plugin-transcode.dispatch-add",
        ] {
            assert!(menu.find(expected).visible(), "missing {expected}");
        }
        assert!(
            menu.find_by_label(rv_i18n::t(
                rv_core::Locale::EnUs,
                "transcode.menu.transcodeAs"
            ))
            .visible(),
            "missing transcode-as submenu"
        );
        assert_eq!(
            menu.find("ctx-plugin-cover-viewer.track-view").disabled(),
            Some(true)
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

        // 2. Double-clicking an editable cell does NOT open inline edit; F2 still opens it.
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
                .find(format!("track-inline-title-{}", ids[0]))
                .visible(),
            "F2 must still start inline edit"
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(
            window
                .try_find(format!("track-inline-title-{}", ids[0]))
                .is_none()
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
                    base_url: Some("http://127.0.0.1:9/v1".into()),
                    default_model: "gpt-4o-mini".into(),
                    visible_models: None,
                    options: None,
                    enabled: Some(true),
                    is_default: Some(true),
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
    wait_for_element(cx, window, "lyrics-edit-toggle".into());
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
fn library_block_settings_popover_manages_width_mode_and_columns_across_locales(
    cx: &mut gpui_kit::TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    let _ids = seed_tracks(&state, cx);
    render(cx, window);

    // 1. Gear trigger sits at the trailing end of WorklistTabsBar and toggles cleanly.
    cx.update_window(window, |_, window, cx| {
        assert!(window.find("library-config-btn").visible());
        assert!(window.try_find("library-config-popover").is_none());

        window.click("library-config-btn", cx);
        window.render_frame(cx);
        assert!(window.find("library-config-popover").visible());

        // Second click on the gear closes cleanly with zero reopen flicker.
        window.click("library-config-btn", cx);
        window.render_frame(cx);
        assert!(window.try_find("library-config-popover").is_none());

        // Reopen for configuration session.
        window.click("library-config-btn", cx);
        window.render_frame(cx);
        assert!(window.find("library-config-popover").visible());

        // 2. Switching between Auto-fit and Fixed column width updates live and keeps popover open.
        window.click("library-config-width-fixed", cx);
        window.render_frame(cx);
        assert!(window.find("library-config-popover").visible());
        assert!(
            !state
                .read(cx)
                .app()
                .get_settings()
                .unwrap()
                .library
                .auto_size_columns
                || window.find("library-config-width-fixed").selected() == Some(true),
            "fixed width segment must select immediately"
        );
    })
    .unwrap();
    until(cx, |cx| {
        !cx.read(|cx| {
            state
                .read(cx)
                .app()
                .get_settings()
                .unwrap()
                .library
                .auto_size_columns
        })
    });

    // 3. Multi-toggling columns stays open and updates visible table headers in real time.
    cx.update_window(window, |_, window, cx| {
        window.click("library-config-col-genre", cx);
        window.click("library-config-col-year", cx);
        window.click("library-config-col-album", cx);
        window.render_frame(cx);
        assert!(
            window.find("library-config-popover").visible(),
            "toggling multiple columns must never close the block settings popover"
        );
        assert!(window.find("col-header-genre").visible());
        assert!(window.find("col-header-year").visible());
        assert!(window.try_find("col-header-album").is_none());
    })
    .unwrap();
    until(cx, |cx| {
        let cols = cx.read(|cx| state.read(cx).app().get_settings().unwrap().library.columns);
        cols.contains(&rv_core::ColumnId::Genre)
            && cols.contains(&rv_core::ColumnId::Year)
            && !cols.contains(&rv_core::ColumnId::Album)
    });

    // 4. Unchecking down to 1 visible column disables the last remaining checkbox.
    cx.update_window(window, |_, window, cx| {
        for key in ["cover", "artist", "format", "duration", "genre", "year"] {
            window.click(format!("library-config-col-{key}"), cx);
        }
        window.render_frame(cx);
        assert!(window.find("library-config-popover").visible());
        assert_eq!(
            window.find("library-config-col-title").disabled(),
            Some(true),
            "last remaining visible column must be disabled"
        );
        window.click("library-config-col-title", cx);
        window.render_frame(cx);
        assert!(window.find("col-header-title").visible());

        // 5. Reset restores default 6 columns + auto-size mode while keeping popover open.
        window.click("library-config-reset", cx);
        window.render_frame(cx);
        assert!(window.find("library-config-popover").visible());
    })
    .unwrap();
    until(cx, |cx| {
        let lib = cx.read(|cx| state.read(cx).app().get_settings().unwrap().library);
        lib.auto_size_columns && lib.columns == rv_core::CORE_COLUMN_IDS.to_vec()
    });

    // 6. Clean layout audit across LTR (en-US, zh-Hans) and RTL (ar) with popover open.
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
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("library-config-popover").visible());
            assert_within_viewport(window, &["library-config-btn", "library-config-popover"]);
            assert_no_unexpected_text_overlap(window, Some("library-config-popover"));
        })
        .unwrap();
    }
}
