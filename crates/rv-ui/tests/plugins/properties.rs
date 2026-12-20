//! Headless properties menus, panes, and edit workflows.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::base::test_support::sized_image_source;
use gpui_kit::test::{ElementSnapshot, TestQueryExt, TestWindowExt};
use gpui_kit::{
    AppContext, Entity, ExternalPaths, FileDropEvent, ImageSource, Keystroke, PlatformInput, Role,
    SharedString, TestAppContext, Window, point, px, size,
};
use rv_app::AppService;
use rv_audio::{PlayerStateSnapshot, PlayerStatus};
use rv_core::{
    BackendEvent, CanvasItem, CanvasResizeMode, EditSource, FieldAction, GridRect, Locale,
    SyncWorkspaceParams, TabRecord, TrackIdsParams, UpdateTagsInput, canonical_tracks_run_id,
};
use rv_media::{
    GLOBAL_WRITE_GATE, probe_audio_file, resolve_ffmpeg_binary, resolve_ffprobe_binary,
};
use rv_plugin_api::{LaunchPlan, encode_state};
use rv_plugin_properties::{
    BatchView, FieldMode, PROPERTIES_PLUGIN, PropertiesTabState, RuleDraft, SingleSubTab,
    SingleView, compute_fields_delta, rule_error,
};
use rv_ui::WorkbenchState;
use rv_ui::test_support::{
    Boot, BootOptions, assert_mirrored_order, boot, boot_with, edit_text, import, open_pane,
    painted_under, render, require_media_tool, run_tool_command, sample_track, seed_one_track,
    seed_tracks, test_runtime, track_ids, until, wait_for_element, write_wav,
};
use rv_ui::ui_tree_audit::{assert_no_unexpected_text_overlap, assert_within_viewport};

fn boot_properties_plugin(cx: &mut TestAppContext) -> Boot {
    boot_with(
        cx,
        BootOptions {
            size: size(px(1280.), px(900.)),
            ..Default::default()
        },
    )
}

fn write_png(path: &std::path::Path) {
    image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]))
        .save(path)
        .expect("png");
}

fn tab_id_of(cx: &mut TestAppContext, state: &Entity<WorkbenchState>, kind: &str) -> String {
    cx.update(|cx| {
        let workbench = state.read(cx);
        workbench
            .tool_windows()
            .values()
            .map(|rec| &rec.tab)
            .chain(workbench.workspace().tabs.values())
            .find_map(|tab| {
                let matches = match kind {
                    "track" => PropertiesTabState::from_record(tab)
                        .is_some_and(|tab| tab.track_ids.len() == 1),
                    "multi" => PropertiesTabState::from_record(tab)
                        .is_some_and(|tab| tab.track_ids.len() > 1),
                    "transcode" => {
                        tab.plugin == "transcode.dispatch" || tab.plugin == "transcode.queue"
                    }
                    _ => false,
                };
                matches.then(|| tab.id.clone())
            })
            .expect("tab")
    })
}

fn properties_tab_for_ids(boot: &Boot, cx: &mut TestAppContext, ids: &[i64]) -> TabRecord {
    let run_id = canonical_tracks_run_id(ids).expect("properties run_id");
    cx.read(|cx| {
        let workbench = boot.state.read(cx);
        workbench
            .tool_windows()
            .values()
            .filter(|rec| rec.entry_id == PROPERTIES_PLUGIN)
            .map(|rec| &rec.tab)
            .chain(
                workbench
                    .workspace()
                    .tabs
                    .values()
                    .filter(|tab| tab.plugin == PROPERTIES_PLUGIN),
            )
            .find(|tab| tab.run_id == run_id)
            .cloned()
            .expect("properties tab for track ids")
    })
}

fn open_single_tool_window(
    state: &mut WorkbenchState,
    track_ids: Vec<i64>,
    sub_tab: SingleSubTab,
    cx: &mut gpui_kit::Context<WorkbenchState>,
) -> String {
    let run_id = canonical_tracks_run_id(&track_ids)
        .unwrap_or_else(|| format!("tracks:{}", uuid::Uuid::new_v4()));
    state.open_tool_window_for_tab(
        PROPERTIES_PLUGIN,
        LaunchPlan {
            run_id,
            title: Some("Track".into()),
            state: encode_state(&PropertiesTabState {
                track_ids,
                single_sub_tab: sub_tab,
                ..PropertiesTabState::default()
            }),
        },
        None,
        None,
        size(px(680.), px(560.)),
        cx,
    )
}

fn seed_workspace_properties_tab(
    boot: &Boot,
    cx: &mut TestAppContext,
    track_ids: Vec<i64>,
    tab_id: &str,
    other_tab_id: Option<&str>,
) -> String {
    let tab_id = tab_id.to_owned();
    let other = other_tab_id.map(str::to_owned);
    let run_id = canonical_tracks_run_id(&track_ids)
        .unwrap_or_else(|| format!("tracks:{}", uuid::Uuid::new_v4()));
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let mut workspace = state.workspace().clone();
            workspace.tabs.insert(
                tab_id.clone(),
                TabRecord {
                    id: tab_id.clone(),
                    plugin: PROPERTIES_PLUGIN.into(),
                    run_id,
                    title: None,
                    state: encode_state(&PropertiesTabState {
                        track_ids,
                        worklist_id: state.active_worklist_id(),
                        ..PropertiesTabState::default()
                    }),
                },
            );
            let mut tab_ids = vec![tab_id.clone()];
            if let Some(other_id) = other.as_ref() {
                workspace.tabs.insert(
                    other_id.clone(),
                    TabRecord {
                        id: other_id.clone(),
                        plugin: "transcode.queue".into(),
                        run_id: "queue".into(),
                        title: None,
                        state: serde_json::Value::Null,
                    },
                );
                tab_ids.push(other_id.clone());
            }
            workspace.items = vec![CanvasItem::Group {
                id: format!("prop-group-{tab_id}"),
                active_tab_id: tab_id.clone(),
                tab_ids,
                rect: GridRect::new(0, 0, 48, 32),
            }];
            state.apply_synced_workspace(workspace, "test-seed", cx);
        });
    });
    render(cx, boot.window);
    tab_id
}

fn edit_title_in(
    window: gpui_kit::AnyWindowHandle,
    cx: &mut TestAppContext,
    state: &Entity<WorkbenchState>,
    tab: &str,
    title: &str,
) {
    let field = format!("track-field-{tab}-TITLE");
    wait_for_element(cx, window, field.clone());
    cx.update_window(window, |_, window, cx| {
        window.click(field, cx);
        window.press(
            if cfg!(target_os = "macos") {
                "cmd-a"
            } else {
                "ctrl-a"
            },
            cx,
        );
    })
    .expect("focus and select the title field");
    edit_text(cx, window, title);
    until(cx, |cx| {
        cx.read(|cx| {
            state
                .read(cx)
                .find_tab_record_for_test(tab)
                .is_some_and(|rec| rec.state["draft"]["fields"]["TITLE"] == title)
        })
    });
}

#[gpui_kit::test]
fn track_blank_all_tags_keeps_common_dirty_and_save_enabled(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("blank.wav");
    write_wav(&wav);
    import(cx, &state, vec![wav.display().to_string()]);
    let id = track_ids(cx, &state)[0];
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![id], cx)
        })
    });
    let tab = tab_id_of(cx, &state, "track");
    let (window, pane) = open_pane::<SingleView>(cx, &state, &tab);
    wait_for_element(cx, window, format!("track-field-{tab}-GENRE"));
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            assert!(pane.add_custom_tag(
                "\u{feff}custom_blank\u{feff}".into(),
                "\u{feff}".into(),
                cx
            ));
            assert!(pane.add_custom_tag("MOOD".into(), "".into(), cx));
        })
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert_eq!(
            window.find(format!("track-save-{tab}")).disabled(),
            Some(true)
        );
        assert!(!state.read(cx).tab_dirty_for_test(&tab, cx));
        pane.update(cx, |pane, cx| {
            pane.set_field("GENRE", "\u{feff}Rock\u{feff}".into(), cx)
        });
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert_ne!(
            window.find(format!("track-save-{tab}")).disabled(),
            Some(true)
        );
        assert!(state.read(cx).tab_dirty_for_test(&tab, cx));
        pane.update(cx, |pane, cx| pane.save(cx));
    })
    .unwrap();
    until(cx, |cx| {
        cx.read(|cx| state.read(cx).last_edit_batch_id().is_some())
    });
    cx.read(|cx| {
        let track = state
            .read(cx)
            .app()
            .repo()
            .get_tracks(&[id])
            .unwrap()
            .remove(0);
        assert_eq!(track.tags["GENRE"], ["Rock"]);
        assert!(!track.tags.contains_key("MOOD"));
    });
}

#[gpui_kit::test]
fn track_properties_edit_apply_cover_and_undo(cx: &mut TestAppContext) {
    let Boot {
        window: root,
        state,
        ..
    } = boot_properties_plugin(cx);
    render(cx, root);
    let dir = tempfile::tempdir().expect("dir");
    let wav = dir.path().join("song.wav");
    let png = dir.path().join("cover.png");
    write_wav(&wav);
    write_png(&png);
    import(cx, &state, vec![wav.to_string_lossy().to_string()]);
    let ids = track_ids(cx, &state);
    assert_eq!(ids.len(), 1);
    let original_title = cx.update(|cx| state.read(cx).tracks_page().rows[0].title.clone());
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![ids[0]], cx)
        });
    });
    let tab = tab_id_of(cx, &state, "track");
    let (pane_window, pane) = open_pane::<SingleView>(cx, &state, &tab);
    render(cx, pane_window);
    until(cx, |cx| {
        cx.update_window(pane_window, |_, window, _cx| {
            window
                .try_find(gpui_kit::SharedString::from(format!(
                    "track-field-{tab}-TITLE"
                )))
                .is_some()
        })
        .unwrap_or(false)
    });
    cx.update_window(pane_window, |_, window, cx| {
        let toolbar: ElementSnapshot = window.find("dock-tool-toolbar");
        let scroll = gpui_kit::ElementId::from(format!("track-properties-scroll-{tab}"));
        assert!(toolbar.bounds().bottom() <= window.find((scroll, "content")).bounds().top());
        let date: ElementSnapshot = window.find(format!("track-field-{tab}-DATE"));
        assert!(date.visible());
        window.click(format!("track-field-{tab}-DATE"), cx);
    })
    .unwrap();
    edit_text(cx, pane_window, "-120");
    cx.update_window(pane_window, |_, window, cx| {
        assert!(window.try_find(format!("track-validation-{tab}")).is_none());
        assert_ne!(
            window.find(format!("track-save-{tab}")).disabled(),
            Some(true)
        );
        pane.update(cx, |pane, cx| {
            pane.set_field("DATE", "bad\0value".into(), cx)
        });
        window.render_frame(cx);
        assert!(window.find(format!("track-validation-{tab}")).visible());
        assert_eq!(
            window.find(format!("track-validation-{tab}")).label(),
            Some(state.read(cx).t("inspector.error.invalidArgument").as_str())
        );
        assert_eq!(
            window.find(format!("track-save-{tab}")).disabled(),
            Some(true)
        );
        pane.update(cx, |pane, cx| pane.save(cx));
        assert!(state.read(cx).last_edit_batch_id().is_none());
        window.click(format!("track-reset-{tab}"), cx);
        assert!(window.try_find(format!("track-validation-{tab}")).is_none());
    })
    .unwrap();
    cx.update_window(pane_window, |_, window, cx| {
        window.click(
            gpui_kit::SharedString::from(format!("properties-tab-file-{tab}")),
            cx,
        );
    })
    .unwrap();
    render(cx, pane_window);
    let container = cx
        .update_window(pane_window, |_, window, _cx| {
            window
                .find(gpui_kit::SharedString::from(format!(
                    "track-spec-container-{tab}"
                )))
                .label()
                .unwrap_or_default()
                .to_owned()
        })
        .unwrap();
    assert!(container.to_uppercase().contains("WAV") || container.to_uppercase().contains("WAVE"));
    cx.update_window(pane_window, |_, window, _cx| {
        assert_eq!(
            window
                .find(SharedString::from(format!("track-spec-sample-rate-{tab}")))
                .label(),
            Some("8.0 kHz")
        );
    })
    .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.set_field("TITLE", "Retitled".into(), cx);
            pane.set_field("ARTIST", "New Artist".into(), cx);
            pane.add_custom_tag("MOOD".into(), "Bright".into(), cx);
            pane.set_cover_text(png.to_string_lossy().to_string(), cx);
            pane.use_cover_path(cx);
        });
    });
    render(cx, pane_window);
    assert!(
        cx.update_window(pane_window, |_, window, _cx| {
            window.try_find("properties-dirty-badge").is_some()
        })
        .unwrap()
    );
    assert!(cx.update(|cx| state.read(cx).quit_guard_state(cx).properties_dirty));
    cx.update_window(pane_window, |_, window, cx| {
        window.click_at(
            SharedString::from(format!("track-properties-pane-{tab}")),
            point(px(24.), px(1000.)),
            cx,
        );
        window.press("secondary-s", cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.update(|cx| state.read(cx).last_edit_batch_id().is_some())
    });
    cx.update_window(pane_window, |_, window, cx| {
        window.click(
            gpui_kit::SharedString::from(format!("properties-tab-metadata-{tab}")),
            cx,
        );
    })
    .unwrap();
    render(cx, pane_window);
    let shown_title = cx
        .update_window(pane_window, |_, window, _cx| {
            window
                .find(gpui_kit::SharedString::from(format!(
                    "track-field-{tab}-TITLE"
                )))
                .value()
                .unwrap_or_default()
                .to_owned()
        })
        .unwrap();
    assert_eq!(shown_title, "Retitled");
    let saved = cx.update(|cx| {
        state
            .read(cx)
            .app()
            .get_tracks(&TrackIdsParams { ids: ids.clone() })
            .expect("tracks")
    });
    let saved = &saved[0];
    assert_eq!(saved.row.title.as_deref(), Some("Retitled"));
    assert_eq!(saved.row.artist.as_deref(), Some("New Artist"));
    assert_eq!(
        saved
            .tags
            .get("MOOD")
            .and_then(|values| values.first())
            .map(String::as_str),
        Some("Bright")
    );
    assert!(saved.row.has_cover);
    let bytes = std::fs::read(&wav).expect("read wav");
    assert!(file_contains_text(&bytes, "Retitled"));
    cx.update(|cx| pane.update(cx, |pane, cx| pane.set_field("TITLE", "Unsaved".into(), cx)));
    render(cx, pane_window);
    assert_eq!(field_value(cx, pane_window, &tab), "Unsaved");
    cx.update_window(pane_window, |_, window, cx| {
        window.click(
            gpui_kit::SharedString::from(format!("track-undo-{tab}")),
            cx,
        );
    })
    .unwrap();
    until(cx, |cx| {
        let tracks = cx.update(|cx| {
            state
                .read(cx)
                .app()
                .get_tracks(&TrackIdsParams { ids: ids.clone() })
                .expect("tracks")
        });
        tracks
            .first()
            .is_some_and(|track| track.row.title == original_title)
            && cx.update(|cx| state.read(cx).last_edit_batch_id().is_none())
    });
    let restored = cx.update(|cx| {
        state
            .read(cx)
            .app()
            .get_tracks(&TrackIdsParams { ids: ids.clone() })
            .expect("tracks")
    });
    assert_eq!(restored[0].row.title, original_title);
    assert!(!restored[0].row.has_cover);
    let restored_title = restored[0].row.title.as_deref().unwrap_or_default();
    until(cx, |cx| {
        field_value(cx, pane_window, &tab) == restored_title
    });
    assert!(!cx.update(|cx| state.read(cx).quit_guard_state(cx).properties_dirty));
}

#[gpui_kit::test]
fn track_all_tags_preserves_typed_separators_and_saves_all_values(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().expect("dir");
    let wav = dir.path().join("track.wav");
    write_wav(&wav);
    import(cx, &state, vec![wav.to_string_lossy().into_owned()]);
    let ids = track_ids(cx, &state);
    apply_track_fields(
        cx,
        &state,
        ids[0],
        BTreeMap::from([(
            "ARTIST".into(),
            FieldAction::Set {
                values: vec!["Alice".into()],
            },
        )]),
    );
    let tab = cx.update(|cx| {
        state.update(cx, |state, cx| {
            open_single_tool_window(state, vec![ids[0]], SingleSubTab::AllTags, cx)
        })
    });
    let (window, _) = open_pane::<SingleView>(cx, &state, &tab);
    let artist = SharedString::from(format!("track-field-{tab}-ARTIST"));
    wait_for_element(cx, window, artist.to_string());
    cx.update_window(window, |_, window, cx| {
        let add = SharedString::from(format!("track-add-tag-{tab}"));
        let key = SharedString::from(format!("track-new-key-{tab}"));
        let value = SharedString::from(format!("track-new-value-{tab}"));
        assert_eq!(window.find(artist.clone()).value(), Some("Alice"));
        assert_eq!(window.find(add.clone()).disabled(), Some(true));
        window.click(key.clone(), cx);
        window.input("ARTIST", cx);
        assert_ne!(window.find(add.clone()).disabled(), Some(true));
        window.click(value.clone(), cx);
        window.input("Keep my input", cx);
        window.click(add, cx);
        assert_eq!(window.find(key).value(), Some("ARTIST"));
        assert_eq!(window.find(value).value(), Some("Keep my input"));

        window.click(artist.clone(), cx);
        window.press("secondary-a", cx);
        assert_eq!(window.find(artist.clone()).focused(), Some(true));
    })
    .unwrap();
    edit_text(cx, window, "Alice;");
    cx.update_window(window, |_, window, _| {
        assert_eq!(window.find(artist.clone()).value(), Some("Alice;"));
    })
    .unwrap();
    edit_text(cx, window, " ");
    cx.update_window(window, |_, window, cx| {
        assert_eq!(window.find(artist.clone()).value(), Some("Alice; "));
        window.dispatch_keystroke(Keystroke::parse("backspace").unwrap(), cx);
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(artist.clone()).value(), Some("Alice;"));
    })
    .unwrap();
    edit_text(cx, window, " Bob");
    cx.update_window(window, |_, window, cx| {
        assert_eq!(window.find(artist.clone()).value(), Some("Alice; Bob"));
        window.press("secondary-s", cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.update(|cx| state.read(cx).last_edit_batch_id().is_some())
    });
    cx.update(|cx| {
        let tracks = state
            .read(cx)
            .app()
            .get_tracks(&TrackIdsParams { ids })
            .expect("tracks");
        assert_eq!(tracks[0].tags["ARTIST"], ["Alice", "Bob"]);
    });
    cx.update_window(window, |_, window, cx| {
        window.click(artist.clone(), cx);
        window.press("secondary-a", cx);
    })
    .unwrap();
    edit_text(cx, window, "Temporary");
    cx.update_window(window, |_, window, cx| window.press("secondary-a", cx))
        .unwrap();
    edit_text(cx, window, "Alice; Bob");
    cx.update_window(window, |_, window, _| {
        assert_eq!(
            window.find(format!("track-save-{tab}")).disabled(),
            Some(true),
            "reverting multivalues must clear dirty state"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn track_all_tags_saves_whitespace_cleanup_and_blank_deletion(cx: &mut TestAppContext) {
    for (key, original, replacement) in [
        ("MOOD", " ", None),
        ("MOOD", " ", Some("")),
        ("MOOD", " Bright ", Some("Bright")),
        ("TITLE", " Track ", Some("Track")),
        ("TITLE", " ", Some("")),
    ] {
        let Boot { state, .. } = boot_properties_plugin(cx);
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("track.wav");
        let flac = dir.path().join("track.flac");
        write_wav(&wav);
        let fixture =
            std::process::Command::new(require_media_tool("ffmpeg", resolve_ffmpeg_binary))
                .args(["-loglevel", "error", "-i"])
                .arg(wav)
                .args(["-metadata", &format!("{key}={original}")])
                .arg(&flac)
                .output()
                .unwrap();
        assert!(fixture.status.success(), "{:?}", fixture.stderr);
        import(cx, &state, vec![flac.display().to_string()]);
        let ids = track_ids(cx, &state);
        let baseline_tags = cx.read(|cx| {
            state
                .read(cx)
                .app()
                .get_tracks(&TrackIdsParams { ids: ids.clone() })
                .unwrap()[0]
                .tags
                .clone()
        });
        assert_eq!(baseline_tags[key], [original]);
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![ids[0]], cx)
            })
        });
        let tab = tab_id_of(cx, &state, "track");
        let (window, _) = open_pane::<SingleView>(cx, &state, &tab);
        let save = format!("track-save-{tab}");
        wait_for_element(cx, window, format!("track-field-{tab}-{key}"));
        cx.update_window(window, |_, window, cx| {
            assert_eq!(window.find(save.clone()).disabled(), Some(true));
            assert_eq!(
                window.find(format!("track-field-{tab}-{key}")).value(),
                Some(original)
            );
            if replacement.is_some() {
                window.click(format!("track-field-{tab}-{key}"), cx);
                window.press("secondary-a", cx);
                if replacement == Some("") {
                    window.dispatch_keystroke(Keystroke::parse("backspace").unwrap(), cx);
                }
            } else {
                window.click(format!("track-raw-delete-{tab}-{key}"), cx);
            }
        })
        .unwrap();
        render(cx, window);
        if let Some(text) = replacement {
            edit_text(cx, window, text);
        }
        let mut raw_tags = baseline_tags.clone();
        let expected = match replacement.filter(|value| !value.is_empty()) {
            Some(value) => FieldAction::Set {
                values: vec![value.into()],
            },
            None => FieldAction::Clear,
        };
        if let Some(value) = replacement {
            raw_tags.insert(
                key.into(),
                if value.is_empty() {
                    vec![]
                } else {
                    vec![value.into()]
                },
            );
        } else {
            raw_tags.remove(key);
        }
        assert_eq!(
            compute_fields_delta(
                &BTreeMap::new(),
                &BTreeMap::new(),
                &baseline_tags,
                &raw_tags,
                false
            )
            .get(key),
            Some(&expected)
        );
        cx.update_window(window, |_, window, cx| {
            if let Some(value) = replacement {
                assert_eq!(
                    window.find(format!("track-field-{tab}-{key}")).value(),
                    Some(value)
                );
            }
            assert!(state.read(cx).tab_dirty_for_test(&tab, cx));
            assert_ne!(
                window.find(save.clone()).disabled(),
                Some(true),
                "{key}: {original:?} -> {replacement:?}"
            );
            window.click(save, cx);
        })
        .unwrap();
        until(cx, |cx| {
            cx.read(|cx| state.read(cx).last_edit_batch_id().is_some())
        });
        let (detail, handle) = cx.read(|cx| {
            let state = state.read(cx);
            (
                state.app().get_tracks(&TrackIdsParams { ids }).unwrap(),
                state.tokio_handle().clone(),
            )
        });
        let ffprobe = require_media_tool("ffprobe", resolve_ffprobe_binary);
        let disk = handle
            .block_on(probe_audio_file(&flac, Some(&ffprobe)))
            .unwrap();
        match expected {
            FieldAction::Set { values } => {
                assert_eq!(detail[0].tags[key], values);
                assert_eq!(disk.tags[key], values[0]);
            }
            FieldAction::Clear => {
                assert!(!detail[0].tags.contains_key(key));
                assert!(!disk.tags.contains_key(key));
            }
            _ => unreachable!(),
        }
    }
}

#[gpui_kit::test]
fn track_properties_saves_raw_date_with_a_time_zone(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("track.wav");
    let flac = dir.path().join("track.flac");
    write_wav(&wav);
    let fixture = std::process::Command::new(require_media_tool("ffmpeg", resolve_ffmpeg_binary))
        .args(["-loglevel", "error", "-i"])
        .arg(wav)
        .args(["-metadata", "DATE=1998"])
        .arg(&flac)
        .output()
        .unwrap();
    assert!(
        fixture.status.success(),
        "{}",
        String::from_utf8_lossy(&fixture.stderr)
    );
    import(cx, &state, vec![flac.display().to_string()]);
    let ids = track_ids(cx, &state);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![ids[0]], cx)
        })
    });
    let tab = tab_id_of(cx, &state, "track");
    let (window, _) = open_pane::<SingleView>(cx, &state, &tab);
    let year = format!("track-field-{tab}-DATE");
    let save = format!("track-save-{tab}");
    let date = "2024-03-09T12:00:00Z";
    wait_for_element(cx, window, year.clone());
    cx.update_window(window, |_, window, cx| {
        assert_eq!(window.find(year.clone()).value(), Some("1998"));
        window.click(year.clone(), cx);
        window.press("secondary-a", cx);
    })
    .unwrap();
    edit_text(cx, window, date);
    cx.update_window(window, |_, window, cx| {
        assert_eq!(window.find(year.clone()).value(), Some(date));
        assert_ne!(window.find(save.clone()).disabled(), Some(true));
        assert!(window.try_find(format!("track-validation-{tab}")).is_none());
        window.click(format!("track-reset-{tab}"), cx);
        window.render_frame(cx);
        assert_eq!(window.find(year.clone()).value(), Some("1998"));
        window.click(year.clone(), cx);
        window.press("secondary-a", cx);
    })
    .unwrap();
    edit_text(cx, window, date);
    cx.update_window(window, |_, window, cx| {
        assert_eq!(window.find(year).value(), Some(date));
        assert_ne!(window.find(save.clone()).disabled(), Some(true));
        window.click(save, cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.read(|cx| state.read(cx).last_edit_batch_id().is_some())
    });
    let detail = cx.read(|cx| {
        state
            .read(cx)
            .app()
            .get_tracks(&TrackIdsParams { ids })
            .unwrap()
    });
    assert_eq!(detail[0].tags["DATE"], [date]);
}

#[gpui_kit::test]
fn track_common_saves_raw_numeric_and_date_strings(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("track.wav");
    let flac = dir.path().join("track.flac");
    write_wav(&wav);
    let fixture = std::process::Command::new(require_media_tool("ffmpeg", resolve_ffmpeg_binary))
        .args(["-loglevel", "error", "-i"])
        .arg(&wav)
        .arg(&flac)
        .output()
        .unwrap();
    assert!(
        fixture.status.success(),
        "{}",
        String::from_utf8_lossy(&fixture.stderr)
    );
    import(cx, &state, vec![flac.display().to_string()]);
    let ids = track_ids(cx, &state);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![ids[0]], cx)
        })
    });
    let tab = tab_id_of(cx, &state, "track");
    let (window, pane) = open_pane::<SingleView>(cx, &state, &tab);
    wait_for_element(cx, window, format!("track-field-{tab}-TRACKNUMBER"));
    let values = [
        ("TRACKNUMBER", "A1"),
        ("TRACKTOTAL", "all"),
        ("DISCNUMBER", "A"),
        ("DISCTOTAL", "all"),
        ("DATE", "sometime"),
        ("BPM", "fast"),
    ];
    cx.update_window(window, |_, window, cx| {
        for (key, value) in values {
            pane.update(cx, |pane, cx| pane.set_field(key, value.into(), cx));
            window.render_frame(cx);
            assert_ne!(
                window.find(format!("track-save-{tab}")).disabled(),
                Some(true),
                "{key}"
            );
            assert!(
                window.try_find(format!("track-validation-{tab}")).is_none(),
                "{key}"
            );
        }
        window.click(format!("track-save-{tab}"), cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.read(|cx| state.read(cx).last_edit_batch_id().is_some())
    });
    let (detail, handle) = cx.read(|cx| {
        let state = state.read(cx);
        (
            state.app().get_tracks(&TrackIdsParams { ids }).unwrap(),
            state.tokio_handle().clone(),
        )
    });
    for (key, value) in values {
        assert_eq!(detail[0].tags[key], [value], "{key}");
    }
    let ffprobe = require_media_tool("ffprobe", resolve_ffprobe_binary);
    let disk = handle
        .block_on(probe_audio_file(&flac, Some(&ffprobe)))
        .unwrap();
    for (key, value) in [
        ("TRACK", "A1"),
        ("DISC", "A"),
        ("DATE", "sometime"),
        ("BPM", "fast"),
    ] {
        assert_eq!(disk.tags[key], value, "{key}");
    }
}

#[gpui_kit::test]
fn track_all_tags_saves_raw_numeric_strings_without_editing_common(cx: &mut TestAppContext) {
    for existing_tags in [true, false] {
        let Boot { state, .. } = boot_properties_plugin(cx);
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("track.wav");
        let flac = dir.path().join("track.flac");
        write_wav(&wav);
        let mut fixture =
            std::process::Command::new(require_media_tool("ffmpeg", resolve_ffmpeg_binary));
        fixture.args(["-loglevel", "error", "-i"]).arg(wav);
        if existing_tags {
            fixture.args(["-metadata", "TRACKNUMBER=1", "-metadata", "BPM=120"]);
        }
        let fixture = fixture.arg(&flac).output().unwrap();
        assert!(
            fixture.status.success(),
            "{}",
            String::from_utf8_lossy(&fixture.stderr)
        );
        import(cx, &state, vec![flac.display().to_string()]);
        let ids = track_ids(cx, &state);
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![ids[0]], cx)
            })
        });
        let tab = tab_id_of(cx, &state, "track");
        let (window, _) = open_pane::<SingleView>(cx, &state, &tab);
        let save = format!("track-save-{tab}");
        wait_for_element(cx, window, format!("track-field-{tab}-TRACKNUMBER"));
        cx.update_window(window, |_, window, cx| {
            window.click(format!("track-field-{tab}-TRACKNUMBER"), cx);
            window.press("secondary-a", cx);
        })
        .unwrap();
        edit_text(cx, window, "A1");
        if existing_tags {
            cx.update_window(window, |_, window, cx| {
                window.click(format!("track-field-{tab}-BPM"), cx);
                window.press("secondary-a", cx);
            })
            .unwrap();
            edit_text(cx, window, "fast");
        } else {
            cx.update_window(window, |_, window, cx| {
                window.click(format!("track-new-key-{tab}"), cx);
                window.input("BPM", cx);
                window.click(format!("track-new-value-{tab}"), cx);
                window.input("fast", cx);
                window.click(format!("track-add-tag-{tab}"), cx);
            })
            .unwrap();
        }
        cx.update_window(window, |_, window, cx| {
            assert_ne!(window.find(save.clone()).disabled(), Some(true));
            assert!(window.try_find(format!("track-validation-{tab}")).is_none());
            assert_eq!(
                window
                    .find(format!("track-field-{tab}-TRACKNUMBER"))
                    .value(),
                Some("A1")
            );
            assert_eq!(
                window.find(format!("track-field-{tab}-BPM")).value(),
                Some("fast")
            );
            window.click(save, cx);
        })
        .unwrap();
        until(cx, |cx| {
            cx.read(|cx| state.read(cx).last_edit_batch_id().is_some())
        });
        let (detail, handle) = cx.read(|cx| {
            let state = state.read(cx);
            (
                state.app().get_tracks(&TrackIdsParams { ids }).unwrap(),
                state.tokio_handle().clone(),
            )
        });
        assert_eq!(detail[0].tags["TRACKNUMBER"], ["A1"]);
        assert_eq!(detail[0].tags["BPM"], ["fast"]);
        let ffprobe = require_media_tool("ffprobe", resolve_ffprobe_binary);
        let disk = handle
            .block_on(probe_audio_file(&flac, Some(&ffprobe)))
            .unwrap();
        assert_eq!(disk.tags["TRACK"], "A1");
        assert_eq!(disk.tags["BPM"], "fast");
    }
}

#[gpui_kit::test]
fn track_common_grid_follows_the_width_of_its_dock(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().expect("dir");
    let wav = dir.path().join("width.wav");
    write_wav(&wav);
    import(cx, &state, vec![wav.to_string_lossy().into_owned()]);
    let id = track_ids(cx, &state)[0];
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![id], cx)
        })
    });
    let tab = tab_id_of(cx, &state, "track");
    let (tool_win, _) = open_pane::<SingleView>(cx, &state, &tab);
    wait_for_element(cx, tool_win, format!("track-field-{tab}-TITLE"));

    let mut narrow_key_w = px(0.);
    let mut wide_key_w = px(0.);
    for width in [320., 480., 760.] {
        cx.simulate_window_resize(tool_win, size(px(width), px(900.)));
        cx.update_window(tool_win, |_, window, cx| {
            window.render_frame(cx);
            let field = |key| {
                window
                    .find(SharedString::from(format!("track-field-{tab}-{key}")))
                    .bounds()
            };
            let title_label = window
                .find(SharedString::from(format!(
                    "properties-field-label-{tab}-TITLE"
                )))
                .bounds();
            let title = field("TITLE");
            let artist = field("ARTIST");
            let album = field("ALBUM");
            // foobar2000 2-column key-value table: fields stack vertically with label on the
            // leading side and input filling the trailing column.
            assert_eq!(title.left(), artist.left());
            assert_eq!(artist.left(), album.left());
            assert!(artist.top() > title.top() && album.top() > artist.top());
            assert!(title.left() >= title_label.right());
            assert!(title.right() <= px(width));
            if width <= 320. {
                narrow_key_w = title_label.size.width;
            } else if width >= 760. {
                wide_key_w = title_label.size.width;
            }
        })
        .unwrap();
    }
    assert!(
        narrow_key_w < wide_key_w,
        "key column must compact at narrow dock width ({narrow_key_w:?} vs {wide_key_w:?})"
    );
    cx.update_window(tool_win, |_, window, cx| {
        state.update(cx, |state, cx| state.set_locale(Locale::Ar, cx));
        window.render_frame(cx);
        let label = window
            .find(format!("properties-field-label-{tab}-TITLE"))
            .bounds();
        let value = window.find(format!("track-field-{tab}-TITLE")).bounds();
        assert!(label.left() >= value.right());
    })
    .unwrap();
}

#[gpui_kit::test]
fn track_cover_drop_and_actions_respect_cue_and_read_only(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().expect("dir");
    let paths = ["cue.wav", "readonly.wav", "writable.wav"].map(|name| dir.path().join(name));
    for path in &paths {
        write_wav(path);
    }
    let paths =
        paths.map(|path| rv_media::support::canonicalize(path).expect("canonical track path"));
    let png = dir.path().join("stage.png");
    write_png(&png);
    import(
        cx,
        &state,
        paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
    );
    cx.update(|cx| {
        state
            .read(cx)
            .app()
            .db()
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE tracks SET cue_path = 'fixture.cue' WHERE path = ?1",
                    [paths[0].to_string_lossy().as_ref()],
                )?;
                conn.execute(
                "UPDATE tracks SET writable = 0, codec = '', bitrate = NULL, sample_rate = NULL,
                 bit_depth = NULL, channels = NULL WHERE path = ?1",
                [paths[1].to_string_lossy().as_ref()],
            )?;
                conn.execute("UPDATE tracks SET tags = '{\"ARTIST\":[\"Alice\"]}'", [])?;
                Ok(())
            })
            .expect("track fixtures");
        state.update(cx, |state, cx| state.reload_library(cx));
    });
    for (index, path) in paths.into_iter().enumerate() {
        let tab = cx.update(|cx| {
            state.update(cx, |state, cx| {
                let track_id = state
                    .tracks_page()
                    .rows
                    .iter()
                    .find(|track| track.path == path.to_string_lossy())
                    .expect("track")
                    .id;
                open_single_tool_window(state, vec![track_id], SingleSubTab::Common, cx)
            })
        });
        let (window, pane) = open_pane::<SingleView>(cx, &state, &tab);
        wait_for_element(cx, window, format!("properties-tab-cover-{tab}"));
        cx.update_window(window, |_, window, cx| {
            window.click(format!("properties-tab-cover-{tab}"), cx);
        })
        .unwrap();
        let drop_id = format!("track-cover-drop-{tab}");
        wait_for_element(cx, window, drop_id.clone());
        let pending_id = format!("track-cover-pending-{tab}");
        cx.update_window(window, |_, window, cx| {
            assert!(painted_under(window, &drop_id).contains("No cover"));
            let position =
                window.find(SharedString::from(drop_id)).bounds().origin + point(px(48.), px(48.));
            window.dispatch_event(
                PlatformInput::FileDrop(FileDropEvent::Entered {
                    position,
                    paths: ExternalPaths([png.clone()].into_iter().collect()),
                }),
                cx,
            );
            window.render_frame(cx);
            window.dispatch_event(
                PlatformInput::FileDrop(FileDropEvent::Submit { position }),
                cx,
            );
            window.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Ended), cx);
            window.render_frame(cx);
            assert_eq!(
                painted_under(window, &pending_id).contains("stage.png"),
                index == 2
            );
        })
        .unwrap();
        if index == 2 {
            continue;
        }

        cx.update(|cx| {
            pane.update(cx, |pane, cx| {
                pane.set_cover_text(png.to_string_lossy().into_owned(), cx);
                pane.use_cover_path(cx);
            })
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(!painted_under(window, &pending_id).contains("stage.png"));
            window.click(
                SharedString::from(format!("properties-tab-metadata-{tab}")),
                cx,
            );
            window.render_frame(cx);
            assert!(
                window
                    .try_find(SharedString::from(format!("track-field-{tab}-ARTIST")))
                    .is_some()
            );
            assert!(
                window
                    .try_find(SharedString::from(format!("track-raw-delete-{tab}-ARTIST")))
                    .is_none()
            );
            if index == 1 {
                window.click(SharedString::from(format!("properties-tab-file-{tab}")), cx);
                window.render_frame(cx);
                for spec in ["codec", "bitrate", "sample-rate", "bit-depth", "channels"] {
                    assert_eq!(
                        window
                            .find(SharedString::from(format!("track-spec-{spec}-{tab}")))
                            .label(),
                        Some("Unknown")
                    );
                }
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn embedded_cue_allows_parent_cover_editing_while_keeping_cue_tag_rules(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().expect("dir");
    let wav = dir.path().join("embedded.wav");
    write_wav(&wav);
    let wav = rv_media::support::canonicalize(wav).expect("canonical wav path");
    let png = dir.path().join("cover.png");
    write_png(&png);
    let wav_str = wav.to_string_lossy().into_owned();
    import(cx, &state, vec![wav_str.clone()]);

    cx.update(|cx| {
        state
            .read(cx)
            .app()
            .db()
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE tracks SET cue_path = ?1, cue_track_no = 1 WHERE path = ?1",
                    [wav_str.as_str()],
                )?;
                Ok(())
            })
            .expect("embedded cue fixture");
        state.update(cx, |state, cx| state.reload_library(cx));
    });

    let tab = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let track_id = state
                .tracks_page()
                .rows
                .iter()
                .find(|track| track.path == wav_str)
                .expect("embedded cue track")
                .id;
            open_single_tool_window(state, vec![track_id], SingleSubTab::Common, cx)
        })
    });
    let (window, pane) = open_pane::<SingleView>(cx, &state, &tab);
    wait_for_element(cx, window, format!("track-cue-{tab}"));

    cx.update_window(window, |_, window, cx| {
        assert!(window.find(format!("track-cue-{tab}")).visible());
        let composer = format!("track-field-{tab}-COMPOSER");
        window.click(composer.clone(), cx);
        window.input("Blocked", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find(composer.clone()).value(),
            Some(""),
            "embedded CUE blocks typing into non-CUE tag fields"
        );
        pane.update(cx, |pane, cx| {
            pane.set_field("COMPOSER", "Blocked".into(), cx)
        });
        window.render_frame(cx);
        assert_eq!(
            window.find(composer).value(),
            Some(""),
            "embedded CUE blocks editing non-CUE tag fields"
        );
        assert_eq!(
            window.find(format!("track-save-{tab}")).disabled(),
            Some(true)
        );
        window.click(format!("properties-tab-cover-{tab}"), cx);
        window.render_frame(cx);
        assert!(
            window
                .find(format!("properties-cover-replace-{tab}"))
                .visible()
        );
        assert_ne!(
            window
                .find(format!("properties-cover-replace-{tab}"))
                .disabled(),
            Some(true)
        );
    })
    .unwrap();

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.set_cover_text(png.to_string_lossy().into_owned(), cx);
            pane.use_cover_path(cx);
        });
    });
    render(cx, window);

    cx.update_window(window, |_, window, _| {
        assert!(painted_under(window, &format!("track-cover-pending-{tab}")).contains("cover.png"));
        assert_ne!(
            window.find(format!("track-save-{tab}")).disabled(),
            Some(true)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn unified_multi_track_foobar2000_edit_mixed_inspect_modal_cover_and_undo(cx: &mut TestAppContext) {
    let Boot {
        window: root,
        state,
        ..
    } = boot_properties_plugin(cx);
    render(cx, root);
    let dir = tempfile::tempdir().expect("dir");
    let first = dir.path().join("one.wav");
    let second = dir.path().join("two.wav");
    let png = dir.path().join("cover.png");
    write_wav(&first);
    write_wav(&second);
    write_png(&png);
    let cover_bytes = std::fs::read(&png).expect("png bytes");
    import(
        cx,
        &state,
        vec![
            first.to_string_lossy().to_string(),
            second.to_string_lossy().to_string(),
        ],
    );
    let ids = track_ids(cx, &state);
    assert_eq!(ids.len(), 2);
    let (app, handle) = cx.update(|cx| {
        let snapshot = state.read(cx);
        (snapshot.app().clone(), snapshot.tokio_handle().clone())
    });
    handle
        .block_on(app.update_tags(UpdateTagsInput {
            source: Some(EditSource::UiSingle),
            summary: "seed".into(),
            edits: vec![
                rv_core::TrackEditPlan {
                    track_id: ids[0],
                    fields: BTreeMap::from([
                        (
                            "TITLE".into(),
                            FieldAction::Set {
                                values: vec!["Alpha".into()],
                            },
                        ),
                        (
                            "ARTIST".into(),
                            FieldAction::Set {
                                values: vec!["Shared".into()],
                            },
                        ),
                    ]),
                    cover: Some(rv_core::CoverEdit::SetFile {
                        path: png.to_string_lossy().into_owned(),
                    }),
                },
                rv_core::TrackEditPlan {
                    track_id: ids[1],
                    fields: BTreeMap::from([
                        (
                            "TITLE".into(),
                            FieldAction::Set {
                                values: vec!["Beta".into()],
                            },
                        ),
                        (
                            "ARTIST".into(),
                            FieldAction::Set {
                                values: vec!["Shared".into()],
                            },
                        ),
                    ]),
                    cover: None,
                },
            ],
        }))
        .expect("seed tags");
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.reload_library(cx);
            state.select_tracks(ids.clone(), cx);
            run_tool_command(
                state,
                PROPERTIES_PLUGIN,
                "edit",
                state.selected_track_ids().to_vec(),
                cx,
            );
        });
    });
    let tab = tab_id_of(cx, &state, "multi");
    let (pane_window, pane) = open_pane::<BatchView>(cx, &state, &tab);
    render(cx, pane_window);
    until(cx, |cx| {
        render(cx, pane_window);
        cx.update_window(pane_window, |_, window, _cx| {
            window
                .try_find(SharedString::from(format!("track-field-{tab}-ARTIST")))
                .is_some_and(|snap| snap.value() == Some("Shared"))
        })
        .unwrap_or(false)
    });

    // 1. Uniform fields display their shared value; mixed fields display `<multiple values>` placeholder.
    let multiple_label = cx.read(|cx| state.read(cx).t("properties.unified.multipleValues"));
    let will_clear_label =
        cx.read(|cx| state.read(cx).t("properties.unified.willClearPlaceholder"));
    let title_input = SharedString::from(format!("track-field-{tab}-TITLE"));
    let artist_input = SharedString::from(format!("track-field-{tab}-ARTIST"));
    let clear_title = SharedString::from(format!("properties-field-clear-{tab}-TITLE"));
    let keep_title = SharedString::from(format!("properties-field-keep-{tab}-TITLE"));
    cx.update_window(pane_window, |_, window, cx| {
        assert!(window.find("properties-selection-count-badge").visible());
        assert_eq!(window.find(artist_input.clone()).value(), Some("Shared"));
        assert_eq!(window.find(title_input.clone()).value(), Some(""));
        assert_eq!(
            window.find(title_input.clone()).placeholder(),
            Some(multiple_label.as_str())
        );
        // Clear & revert on a mixed field via inline eraser / keep icon buttons.
        window.click(clear_title, cx);
        window.render_frame(cx);
        assert_eq!(
            window.find(title_input.clone()).placeholder(),
            Some(will_clear_label.as_str())
        );
        window.click(keep_title, cx);
        window.render_frame(cx);
        assert_eq!(
            window.find(title_input.clone()).placeholder(),
            Some(multiple_label.as_str())
        );
    })
    .unwrap();

    // 2. Per-field inspect modal lets user edit individual track titles without flattening the rest.
    cx.update_window(pane_window, |_, window, cx| {
        window.click(
            SharedString::from(format!("properties-inspect-field-{tab}-TITLE")),
            cx,
        );
        window.render_frame(cx);
        assert!(window.find("properties-field-inspect-modal").visible());
        assert_eq!(
            window
                .find(SharedString::from(format!(
                    "properties-inspect-track-{}",
                    ids[0]
                )))
                .value(),
            Some("Alpha")
        );
        assert_eq!(
            window
                .find(SharedString::from(format!(
                    "properties-inspect-track-{}",
                    ids[1]
                )))
                .value(),
            Some("Beta")
        );
        pane.update(cx, |pane, cx| {
            assert!(pane.set_inspect_modal_track_value(ids[0], "Alpha Master".into(), window, cx));
        });
        window.click("properties-inspect-apply", cx);
        window.render_frame(cx);
        assert!(window.try_find("properties-field-inspect-modal").is_none());
        assert!(
            window
                .find(SharedString::from(format!(
                    "properties-per-track-badge-{tab}-TITLE"
                )))
                .visible()
        );
    })
    .unwrap();

    // 3. Shared field edit (`ARTIST` -> `"Renamed"`) + Cover tab staging across all selected tracks.
    cx.update_window(pane_window, |_, window, cx| {
        pane.update(cx, |pane, cx| {
            pane.set_field("ARTIST", "Renamed".into(), cx);
            pane.set_cover_text(png.display().to_string(), cx);
            pane.use_cover_path(cx);
        });
        window.click(
            SharedString::from(format!("properties-tab-cover-{tab}")),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(
            window
                .find(SharedString::from(format!("properties-cover-mime-{tab}")))
                .label(),
            Some("image/png")
        );
        window.click(SharedString::from(format!("track-save-{tab}")), cx);
    })
    .unwrap();

    until(cx, |cx| {
        cx.update(|cx| state.read(cx).last_edit_batch_id().is_some())
    });
    let updated = cx.update(|cx| {
        state
            .read(cx)
            .app()
            .get_tracks(&TrackIdsParams { ids: ids.clone() })
            .expect("tracks")
    });
    assert_eq!(
        updated
            .iter()
            .map(|t| (t.row.title.as_deref(), t.row.artist.as_deref()))
            .collect::<Vec<_>>(),
        vec![
            (Some("Alpha Master"), Some("Renamed")),
            (Some("Beta"), Some("Renamed")),
        ]
    );
    for path in [&first, &second] {
        assert!(
            std::fs::read(path)
                .unwrap()
                .windows(cover_bytes.len())
                .any(|w| w == cover_bytes.as_slice())
        );
    }

    // 4. Undo restores both tracks' previous titles & artists atomically.
    wait_for_element(cx, pane_window, format!("track-undo-{tab}"));
    cx.update_window(pane_window, |_, window, cx| {
        window.click(SharedString::from(format!("track-undo-{tab}")), cx);
    })
    .unwrap();
    until(cx, |cx| {
        let tracks = cx.update(|cx| {
            state
                .read(cx)
                .app()
                .get_tracks(&TrackIdsParams { ids: ids.clone() })
                .expect("tracks")
        });
        tracks.len() == ids.len()
            && tracks
                .iter()
                .all(|track| track.row.artist.as_deref() == Some("Shared"))
    });
    let restored = cx.update(|cx| {
        state
            .read(cx)
            .app()
            .get_tracks(&TrackIdsParams { ids })
            .unwrap()
    });
    assert_eq!(
        restored
            .iter()
            .map(|t| (t.row.title.as_deref(), t.row.artist.as_deref()))
            .collect::<Vec<_>>(),
        vec![
            (Some("Alpha"), Some("Shared")),
            (Some("Beta"), Some("Shared")),
        ]
    );
}

#[gpui_kit::test]
fn multi_properties_keeps_pending_edit_across_library_changed(cx: &mut TestAppContext) {
    let Boot {
        window: root,
        state,
        ..
    } = boot_properties_plugin(cx);
    render(cx, root);
    let dir = tempfile::tempdir().expect("dir");
    let first = dir.path().join("one.wav");
    let second = dir.path().join("two.wav");
    write_wav(&first);
    write_wav(&second);
    import(
        cx,
        &state,
        vec![
            first.to_string_lossy().to_string(),
            second.to_string_lossy().to_string(),
        ],
    );
    let ids = track_ids(cx, &state);
    assert_eq!(ids.len(), 2);
    let (app, handle) = cx.update(|cx| {
        let snapshot = state.read(cx);
        (snapshot.app().clone(), snapshot.tokio_handle().clone())
    });
    handle
        .block_on(
            app.update_tags(UpdateTagsInput {
                source: Some(EditSource::UiBatch),
                summary: "seed".into(),
                edits: ids
                    .iter()
                    .map(|id| rv_core::TrackEditPlan {
                        track_id: *id,
                        fields: BTreeMap::from([
                            (
                                "TITLE".into(),
                                FieldAction::Set {
                                    values: vec!["Seed Title".into()],
                                },
                            ),
                            (
                                "ARTIST".into(),
                                FieldAction::Set {
                                    values: vec!["Shared".into()],
                                },
                            ),
                        ]),
                        cover: None,
                    })
                    .collect(),
            }),
        )
        .expect("seed");
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.reload_library(cx);
            state.select_tracks(ids.clone(), cx);
            run_tool_command(
                state,
                PROPERTIES_PLUGIN,
                "edit",
                state.selected_track_ids().to_vec(),
                cx,
            );
        });
    });
    let tab = tab_id_of(cx, &state, "multi");
    let (pane_window, pane) = open_pane::<BatchView>(cx, &state, &tab);
    render(cx, pane_window);
    until(cx, |cx| {
        render(cx, pane_window);
        cx.update_window(pane_window, |_, window, _cx| {
            window
                .try_find(gpui_kit::SharedString::from(format!(
                    "track-field-{tab}-TITLE"
                )))
                .is_some_and(|snap| snap.value() == Some("Seed Title"))
        })
        .unwrap_or(false)
    });
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.set_mode("ARTIST", FieldMode::Set, cx);
            pane.set_field_text("ARTIST", "Pending Draft".into(), cx);
        });
    });
    render(cx, pane_window);
    assert_eq!(
        cx.update_window(pane_window, |_, window, _cx| {
            window
                .find(gpui_kit::SharedString::from(format!(
                    "track-field-{tab}-ARTIST"
                )))
                .value()
                .unwrap_or_default()
                .to_owned()
        })
        .unwrap(),
        "Pending Draft"
    );
    assert!(cx.update(|cx| state.read(cx).quit_guard_state(cx).properties_dirty));
    assert!(cx.update(|cx| { state.read(cx).tab_dirty_for_test(&tab, cx) }));
    let revision = cx.update(|cx| state.read(cx).backend_event_revision());
    handle
        .block_on(
            app.update_tags(UpdateTagsInput {
                source: Some(EditSource::UiBatch),
                summary: "external".into(),
                edits: ids
                    .iter()
                    .map(|id| rv_core::TrackEditPlan {
                        track_id: *id,
                        fields: BTreeMap::from([(
                            "TITLE".into(),
                            FieldAction::Set {
                                values: vec!["External Title".into()],
                            },
                        )]),
                        cover: None,
                    })
                    .collect(),
            }),
        )
        .expect("external title");
    cx.update(|cx| {
        state.update(cx, |state, cx| state.reload_library(cx));
    });
    until(cx, |cx| {
        render(cx, pane_window);
        let revision_advanced = cx.update(|cx| state.read(cx).backend_event_revision() != revision);
        let title = cx
            .update_window(pane_window, |_, window, _cx| {
                window
                    .try_find(gpui_kit::SharedString::from(format!(
                        "track-field-{tab}-TITLE"
                    )))
                    .and_then(|snap| snap.value().map(str::to_owned))
            })
            .unwrap_or(None);
        revision_advanced && title.as_deref() == Some("External Title")
    });
    render(cx, pane_window);
    let artist = cx
        .update_window(pane_window, |_, window, _cx| {
            window
                .find(gpui_kit::SharedString::from(format!(
                    "track-field-{tab}-ARTIST"
                )))
                .value()
                .unwrap_or_default()
                .to_owned()
        })
        .unwrap();
    assert_eq!(artist, "Pending Draft");
    assert!(cx.update(|cx| state.read(cx).quit_guard_state(cx).properties_dirty));
    assert!(cx.update(|cx| { state.read(cx).tab_dirty_for_test(&tab, cx) }));
}

#[gpui_kit::test]
fn track_properties_save_records_the_edited_title(cx: &mut TestAppContext) {
    let Boot {
        window: root,
        state,
        ..
    } = boot_properties_plugin(cx);
    render(cx, root);
    let dir = tempfile::tempdir().expect("dir");
    let first = dir.path().join("song.wav");
    let second = dir.path().join("other.wav");
    write_wav(&first);
    write_wav(&second);
    import(
        cx,
        &state,
        vec![
            first.to_string_lossy().to_string(),
            second.to_string_lossy().to_string(),
        ],
    );
    let ids = track_ids(cx, &state);
    assert_eq!(ids.len(), 2);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![ids[0]], cx)
        });
    });
    let tab = tab_id_of(cx, &state, "track");
    let (pane_window, pane) = open_pane::<SingleView>(cx, &state, &tab);
    cx.update(|cx| state.update(cx, |state, cx| state.set_locale(Locale::Ja, cx)));
    wait_for_element(cx, pane_window, format!("track-field-{tab}-TITLE"));
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.set_field("TITLE", "Retitled".into(), cx)
        });
    });
    render(cx, pane_window);
    cx.update_window(pane_window, |_, window, cx| {
        window.click(
            gpui_kit::SharedString::from(format!("track-save-{tab}")),
            cx,
        );
    })
    .unwrap();
    until(cx, |cx| {
        cx.update(|cx| state.read(cx).last_edit_batch_id().is_some())
    });
    render(cx, pane_window);
    let shown = cx
        .update_window(pane_window, |_, window, _cx| {
            window
                .find(gpui_kit::SharedString::from(format!(
                    "track-field-{tab}-TITLE"
                )))
                .value()
                .unwrap_or_default()
                .to_owned()
        })
        .unwrap();
    assert_eq!(shown, "Retitled");

    let diff = cx.update(|cx| {
        let state = state.read(cx);
        let batch_id = state.last_edit_batch_id().expect("batch");
        state
            .app()
            .batch_diff(&rv_core::UndoBatchParams { batch_id })
            .expect("diff")
    });
    assert_eq!(diff.source, EditSource::UiSingle);
    assert!(diff.summary.is_empty());
    assert_eq!(diff.items.len(), 1);
    assert_eq!(diff.items[0].track_id, ids[0]);
    assert_eq!(diff.items[0].title.as_deref(), Some("Retitled"));
}

#[gpui_kit::test]
fn track_properties_save_shortcut_respects_window_modal_and_text_inputs(cx: &mut TestAppContext) {
    let Boot {
        window,
        state,
        view: _,
    } = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("shortcut.wav");
    write_wav(&wav);
    import(cx, &state, vec![wav.display().to_string()]);
    let id = track_ids(cx, &state)[0];
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![id], cx)
        })
    });
    let tab = tab_id_of(cx, &state, "track");
    let (tool_win, pane) = open_pane::<SingleView>(cx, &state, &tab);
    let title = format!("track-field-{tab}-TITLE");
    wait_for_element(cx, tool_win, title.clone());
    cx.update_window(tool_win, |_, window, cx| {
        window.activate_window();
        window.click(title.clone(), cx);
        window.press("secondary-a", cx);
    })
    .unwrap();
    edit_text(cx, tool_win, "Saved from tool window");
    cx.update(|cx| {
        assert!(state.read(cx).tab_dirty_for_test(&tab, cx));
    });
    let focus_main_table = |window: &mut Window, cx: &mut gpui_kit::App| {
        window.click(format!("cell-title-{id}"), cx);
        assert_eq!(window.find("library-track-table").focused(), Some(true));
    };
    let assert_shortcut_did_not_save = |cx: &mut TestAppContext| {
        until(cx, |cx| cx.read(|cx| !pane.read(cx).save_pending(cx)));
        cx.update(|cx| {
            let state = state.read(cx);
            assert_eq!(state.last_edit_batch_id(), None);
            let track = state.app().repo().get_tracks(&[id]).unwrap().remove(0);
            assert_ne!(track.row.title.as_deref(), Some("Saved from tool window"));
        });
    };
    // Secondary+S on main library window must not save the separate properties ToolWindow.
    cx.update_window(window, |_, window, cx| {
        focus_main_table(window, cx);
        window.press("secondary-s", cx);
    })
    .unwrap();
    assert_shortcut_did_not_save(cx);

    // Secondary+S while CommandCenter modal is open must not save.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_command_center(rv_ui::state::CommandCenterMode::Command, cx);
        });
    });
    render(cx, tool_win);
    cx.update_window(tool_win, |_, window, cx| {
        assert!(state.read(cx).modal_open());
        window.press("secondary-s", cx);
    })
    .unwrap();
    assert_shortcut_did_not_save(cx);
    cx.update(|cx| state.update(cx, WorkbenchState::close_command_center));
    wait_for_element(cx, tool_win, format!("track-save-{tab}"));
    cx.update_window(tool_win, |_, window, cx| {
        assert!(!state.read(cx).modal_open());
        window.click(format!("properties-tab-metadata-{tab}"), cx);
        assert_ne!(
            window.find(format!("track-save-{tab}")).disabled(),
            Some(true)
        );
        window.press("secondary-s", cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.update(|cx| state.read(cx).last_edit_batch_id().is_some())
    });
    cx.update(|cx| {
        let state = state.read(cx);
        let track = state.app().repo().get_tracks(&[id]).unwrap().remove(0);
        assert_eq!(track.row.title.as_deref(), Some("Saved from tool window"));
        assert!(!state.tab_dirty_for_test(&tab, cx));
    });

    cx.update_window(tool_win, |_, window, cx| {
        window.click(title.clone(), cx);
        window.press("secondary-a", cx);
    })
    .unwrap();
    edit_text(cx, tool_win, "Saved from focused input");
    cx.update_window(tool_win, |_, window, cx| {
        let input = format!("track-new-key-{tab}");
        window.click(input.clone(), cx);
        assert_eq!(window.find(input).focused(), Some(true));
        assert!(state.read(cx).text_editing());
        window.press("secondary-s", cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.update(|cx| {
            let details = state.read(cx).app().repo().get_tracks(&[id]).unwrap();
            details[0].row.title.as_deref() == Some("Saved from focused input")
        })
    });
}

#[gpui_kit::test]
fn save_shortcut_writes_only_the_focused_tool_window(cx: &mut TestAppContext) {
    let boot = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().unwrap();
    let (paths, ids) = import_editor_tracks(&boot, dir.path(), cx);
    let original = std::fs::read(&paths[1]).unwrap();
    open_properties_command(&boot, cx, &ids[..1], "edit");
    let first = properties_tab_for_ids(&boot, cx, &ids[..1]).id;
    let (first_win, first_pane) = open_pane::<SingleView>(cx, &boot.state, &first);
    open_properties_command(&boot, cx, &ids[1..], "edit");
    let second = properties_tab_for_ids(&boot, cx, &ids[1..]).id;
    let (second_win, second_pane) = open_pane::<SingleView>(cx, &boot.state, &second);
    edit_title_in(first_win, cx, &boot.state, &first, "First draft");
    edit_title_in(second_win, cx, &boot.state, &second, "Second draft");
    let save_pending =
        |pane: &Entity<SingleView>, cx: &gpui_kit::App| pane.read(cx).save_pending(cx);
    cx.update_window(boot.window, |_, window, cx| {
        window.click(format!("cell-title-{}", ids[0]), cx);
        assert_eq!(window.find("library-track-table").focused(), Some(true));
        window.press("secondary-s", cx);
        assert!(!save_pending(&first_pane, cx));
        assert!(!save_pending(&second_pane, cx));
    })
    .unwrap();
    cx.update_window(first_win, |_, window, cx| {
        window.activate_window();
        window.click(format!("track-field-{first}-TITLE"), cx);
        assert_eq!(
            window.find(format!("track-field-{first}-TITLE")).focused(),
            Some(true)
        );
        window.press("secondary-s", cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.read(|cx| {
            let state = boot.state.read(cx);
            state.last_edit_batch_id().is_some()
                && !save_pending(&first_pane, cx)
                && !save_pending(&second_pane, cx)
        })
    });
    assert!(file_contains_text(
        &std::fs::read(&paths[0]).unwrap(),
        "First draft"
    ));
    assert!(
        std::fs::read(&paths[1]).unwrap() == original,
        "the unfocused tool window must not write its draft"
    );
    assert!(cx.read(|cx| boot.state.read(cx).tab_dirty_for_test(&second, cx)));
}

fn import_editor_tracks(
    boot: &Boot,
    dir: &std::path::Path,
    cx: &mut TestAppContext,
) -> ([std::path::PathBuf; 2], [i64; 2]) {
    let paths = ["first.wav", "second.wav"].map(|name| {
        let path = dir.join(name);
        write_wav(&path);
        path
    });
    import(
        cx,
        &boot.state,
        paths
            .iter()
            .map(|path| path.display().to_string())
            .collect(),
    );
    let ids = cx.read(|cx| {
        let rows = &boot.state.read(cx).tracks_page().rows;
        paths.each_ref().map(|path| {
            let path = rv_media::support::canonicalize(path).expect("canonical fixture path");
            rows.iter()
                .find(|row| row.path == path.to_string_lossy())
                .expect("imported editor fixture")
                .id
        })
    });
    (paths, ids)
}

#[gpui_kit::test]
fn synced_workspace_same_tab_id_remounts_editor_for_the_new_track(cx: &mut TestAppContext) {
    let boot = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().unwrap();
    let (paths, ids) = import_editor_tracks(&boot, dir.path(), cx);
    let original = std::fs::read(&paths[1]).unwrap();
    let tab = seed_workspace_properties_tab(&boot, cx, ids[..1].to_vec(), "prop-synced-1", None);
    edit_title_in(
        boot.window,
        cx,
        &boot.state,
        &tab,
        "Draft from the old track",
    );
    let old = cx.read(|cx| {
        boot.view
            .read(cx)
            .mounted_view_for_test(&tab)
            .unwrap()
            .downcast::<SingleView>()
            .unwrap()
            .downgrade()
    });
    let title = cx.read(|cx| {
        boot.state
            .read(cx)
            .track_by_id(ids[1])
            .unwrap()
            .title
            .clone()
            .unwrap_or_default()
    });
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let mut workspace = state.workspace().clone();
            let record = workspace.tabs.get_mut(&tab).unwrap();
            record.run_id = format!("tracks:{}", ids[1]);
            record.state["trackIds"] = serde_json::json!([ids[1]]);
            state.apply_synced_workspace(workspace, "peer-window", cx);
        });
    });
    wait_for_element(cx, boot.window, format!("track-field-{tab}-TITLE"));
    assert!(old.upgrade().is_none(), "old editor still mounted");
    assert_eq!(
        title_in_editor(&boot, cx, &tab),
        title,
        "the replacement editor restored a draft from the old track"
    );
    assert!(
        !cx.read(|cx| boot.state.read(cx).tab_dirty_for_test(&tab, cx)),
        "the replacement tab inherited the old draft's dirty status"
    );
    assert!(cx.read(|cx| {
        boot.state
            .read(cx)
            .find_tab_record_for_test(&tab)
            .unwrap()
            .state["draft"]
            .is_null()
    }));
    cx.update_window(boot.window, |_, window, cx| {
        let save = format!("track-save-{tab}");
        assert_eq!(window.find(save.clone()).disabled(), Some(true));
        window.click(save, cx);
        let pane = boot.view.read(cx).mounted_view_for_test(&tab).unwrap();
        assert!(
            !pane
                .downcast::<SingleView>()
                .unwrap()
                .read(cx)
                .save_pending(cx)
        );
        assert!(boot.state.read(cx).last_edit_batch_id().is_none());
    })
    .unwrap();
    assert!(std::fs::read(&paths[1]).unwrap() == original);

    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let mut workspace = state.workspace().clone();
            let record = workspace.tabs.get_mut(&tab).unwrap();
            record.plugin = "cover-viewer.live".into();
            record.run_id = "live".into();
            record.state = serde_json::Value::Null;
            state.apply_synced_workspace(workspace, "peer-window", cx);
        });
    });
    wait_for_element(cx, boot.window, format!("cover-viewer-{tab}"));
    cx.update_window(boot.window, |_, window, _| {
        assert!(
            window
                .try_find(format!("track-field-{tab}-TITLE"))
                .is_none()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn synced_workspace_reordered_batch_keeps_mounted_editor_and_draft(cx: &mut TestAppContext) {
    let boot = boot_properties_plugin(cx);
    let ids = seed_tracks(&boot.state, cx);
    let tab = seed_workspace_properties_tab(
        &boot,
        cx,
        ids[..2].to_vec(),
        "prop-synced-batch",
        Some("prop-other"),
    );
    let field = format!("track-field-{tab}-TITLE");
    wait_for_element(cx, boot.window, field.clone());
    let mounted = cx.update(|cx| {
        let pane = boot.view.read(cx).mounted_view_for_test(&tab).unwrap();
        let pane = pane.downcast::<BatchView>().unwrap();
        pane.update(cx, |pane, cx| {
            pane.set_field_text("TITLE", "Batch draft".into(), cx);
        });
        assert!(boot.state.read(cx).tab_dirty_for_test(&tab, cx));
        pane.entity_id()
    });
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let mut workspace = state.workspace().clone();
            workspace.tabs.get_mut(&tab).unwrap().state["trackIds"] =
                serde_json::json!([ids[1], ids[0]]);
            state.apply_synced_workspace(workspace, "peer-window", cx);
        });
    });
    wait_for_element(cx, boot.window, field.clone());
    cx.update_window(boot.window, |_, window, cx| {
        let pane = boot.view.read(cx).mounted_view_for_test(&tab).unwrap();
        assert_eq!(
            pane.downcast::<BatchView>().unwrap().entity_id(),
            mounted,
            "reordering the same batch tracks remounted the editor"
        );
        assert_eq!(window.find(field.clone()).value(), Some("Batch draft"));
        assert!(boot.state.read(cx).tab_dirty_for_test(&tab, cx));
    })
    .unwrap();

    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.activate_canvas_tab("prop-other", cx));
    });
    render(cx, boot.window);
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.activate_canvas_tab(&tab, cx));
    });
    wait_for_element(cx, boot.window, field.clone());
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(window.find(field).value(), Some("Batch draft"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn retired_editor_write_keeps_the_replacement_tab_title(cx: &mut TestAppContext) {
    let boot = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().unwrap();
    let (paths, ids) = import_editor_tracks(&boot, dir.path(), cx);
    let tab = seed_workspace_properties_tab(&boot, cx, ids[..1].to_vec(), "prop-retired", None);
    edit_title_in(
        boot.window,
        cx,
        &boot.state,
        &tab,
        "Saving the original track",
    );
    cx.update_window(boot.window, |_, window, cx| {
        window.press("secondary-s", cx);
        let pane = boot.view.read(cx).mounted_view_for_test(&tab).unwrap();
        assert!(
            pane.downcast::<SingleView>()
                .unwrap()
                .read(cx)
                .save_pending(cx)
        );
        boot.state.update(cx, |state, cx| {
            let mut workspace = state.workspace().clone();
            let record = workspace.tabs.get_mut(&tab).unwrap();
            record.run_id = format!("tracks:{}", ids[1]);
            record.title = Some("Replacement track".into());
            record.state = encode_state(&PropertiesTabState {
                track_ids: vec![ids[1]],
                ..PropertiesTabState::default()
            });
            state.apply_synced_workspace(workspace, "peer-window", cx);
        });
    })
    .unwrap();
    until(cx, |cx| {
        cx.read(|cx| boot.state.read(cx).last_edit_batch_id().is_some())
    });
    assert!(file_contains_text(
        &std::fs::read(&paths[0]).unwrap(),
        "Saving the original track"
    ));
    cx.read(|cx| {
        assert_eq!(
            boot.state
                .read(cx)
                .find_tab_record_for_test(&tab)
                .expect("tab record")
                .title
                .as_deref(),
            Some("Replacement track")
        );
    });
}

#[gpui_kit::test]
fn track_properties_reloads_when_library_changed_is_overwritten(cx: &mut TestAppContext) {
    let Boot {
        window: root,
        state,
        ..
    } = boot_properties_plugin(cx);
    render(cx, root);
    let dir = tempfile::tempdir().expect("dir");
    let wav = dir.path().join("song.wav");
    write_wav(&wav);
    import(cx, &state, vec![wav.to_string_lossy().to_string()]);
    let ids = track_ids(cx, &state);
    assert_eq!(ids.len(), 1);
    let (app, handle) = cx.update(|cx| {
        let snapshot = state.read(cx);
        (snapshot.app().clone(), snapshot.tokio_handle().clone())
    });
    handle
        .block_on(app.update_tags(title_edit(&ids, "Shelf Title")))
        .expect("seed title");
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.reload_library(cx);
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![ids[0]], cx);
        });
    });
    let tab = tab_id_of(cx, &state, "track");
    let (pane_window, _pane) = open_pane::<SingleView>(cx, &state, &tab);
    render(cx, pane_window);
    until(cx, |cx| {
        render(cx, pane_window);
        field_value(cx, pane_window, &tab) == "Shelf Title"
    });
    let (before, workspace) = cx.update(|cx| {
        let snapshot = state.read(cx);
        (snapshot.library_revision(), snapshot.workspace().clone())
    });
    handle
        .block_on(app.update_tags(title_edit(&ids, "Renamed Title")))
        .expect("rename");
    app.sync_workspace(&SyncWorkspaceParams {
        workspace,
        sender_window_id: "peer-window".into(),
    })
    .expect("sync");
    cx.update(|cx| {
        // Settings writes no longer drain the event queue on the GPUI thread; drain it as the
        // bridge wake would.
        state.update(cx, |state, cx| state.reload_after_write(cx));
        let snapshot = state.read(cx);
        assert!(snapshot.library_revision() > before);
        assert!(
            !matches!(
                snapshot.last_backend_event(),
                Some(BackendEvent::LibraryChanged(_))
            ),
            "LibraryChanged was still the visible backend event: {:?}",
            snapshot.last_backend_event()
        );
    });
    until(cx, |cx| {
        render(cx, pane_window);
        field_value(cx, pane_window, &tab) == "Renamed Title"
    });
}

fn title_edit(ids: &[i64], title: &str) -> UpdateTagsInput {
    UpdateTagsInput {
        source: Some(EditSource::UiBatch),
        summary: title.into(),
        edits: ids
            .iter()
            .map(|id| rv_core::TrackEditPlan {
                track_id: *id,
                fields: BTreeMap::from([(
                    "TITLE".into(),
                    FieldAction::Set {
                        values: vec![title.into()],
                    },
                )]),
                cover: None,
            })
            .collect(),
    }
}

fn field_value(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle, tab: &str) -> String {
    cx.update_window(window, |_, window, _cx| {
        window
            .try_find(gpui_kit::SharedString::from(format!(
                "track-field-{tab}-TITLE"
            )))
            .and_then(|node| node.value().map(str::to_owned))
            .unwrap_or_default()
    })
    .unwrap_or_default()
}

fn file_contains_text(bytes: &[u8], text: &str) -> bool {
    if bytes
        .windows(text.len())
        .any(|window| window == text.as_bytes())
    {
        return true;
    }
    let utf16 = text
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect::<Vec<_>>();
    bytes
        .windows(utf16.len())
        .any(|window| window == utf16.as_slice())
}

fn apply_track_fields(
    cx: &mut TestAppContext,
    state: &Entity<WorkbenchState>,
    track_id: i64,
    fields: BTreeMap<String, FieldAction>,
) -> i64 {
    let (app, runtime) = cx.update(|cx| {
        let state = state.read(cx);
        (state.app().clone(), state.tokio_handle().clone())
    });
    let result = runtime
        .block_on(app.update_tags(UpdateTagsInput {
            source: Some(EditSource::UiSingle),
            summary: "Fixture metadata edit".into(),
            edits: vec![rv_core::TrackEditPlan {
                track_id,
                fields,
                cover: None,
            }],
        }))
        .expect("fixture metadata edit");
    assert_eq!(result.updated_track_ids, [track_id]);
    cx.update(|cx| state.update(cx, |state, cx| state.reload_library(cx)));
    result.batch_id
}

#[gpui_kit::test]
fn common_field_revert_preserves_raw_tags_and_save_receipt_survives_unmount(
    cx: &mut TestAppContext,
) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().unwrap();
    let wave = dir.path().join("fixture.wav");
    let audio = dir.path().join("revert.flac");
    write_wav(&wave);
    let result = std::process::Command::new(require_media_tool("ffmpeg", resolve_ffmpeg_binary))
        .args(["-loglevel", "error", "-i"])
        .arg(wave)
        .arg(&audio)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    import(cx, &state, vec![audio.display().to_string()]);
    let id = track_ids(cx, &state)[0];
    let original_date = vec!["2024-03-09".to_owned()];
    let original_artists = vec!["First artist".to_owned(), "Second artist".to_owned()];
    apply_track_fields(
        cx,
        &state,
        id,
        BTreeMap::from([
            (
                "DATE".into(),
                FieldAction::Set {
                    values: original_date.clone(),
                },
            ),
            (
                "ARTIST".into(),
                FieldAction::Set {
                    values: original_artists.clone(),
                },
            ),
        ]),
    );
    let projection = cx.update(|cx| {
        state
            .read(cx)
            .app()
            .repo()
            .get_tracks(&[id])
            .unwrap()
            .remove(0)
    });
    assert_eq!(projection.tags.get("DATE"), Some(&original_date));
    assert_eq!(projection.tags.get("ARTIST"), Some(&original_artists));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![id], cx)
        })
    });
    let tab = tab_id_of(cx, &state, "track");
    let (window, pane) = open_pane::<SingleView>(cx, &state, &tab);
    wait_for_element(cx, window, format!("track-field-{tab}-TITLE"));
    cx.update_window(window, |_, window, cx| {
        pane.update(cx, |pane, cx| {
            pane.set_field("DATE", "2020".into(), cx);
            pane.set_field("DATE", "2024-03-09".into(), cx);
            pane.set_field("ARTIST", "A scratch value".into(), cx);
            pane.set_field("ARTIST", "First artist; Second artist".into(), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            window.find(format!("track-save-{tab}")).disabled(),
            Some(true)
        );
        pane.update(cx, |pane, cx| {
            pane.set_field("TITLE", "Saved after unmount".into(), cx);
            pane.save(cx);
        });
        window.remove_window();
    })
    .unwrap();
    drop(pane);
    until(cx, |cx| {
        cx.update(|cx| state.read(cx).last_edit_batch_id().is_some())
    });
    cx.update(|cx| {
        let snapshot = state.read(cx);
        let track = snapshot.app().repo().get_tracks(&[id]).unwrap().remove(0);
        assert_eq!(track.tags.get("DATE"), Some(&original_date));
        assert_eq!(track.tags.get("ARTIST"), Some(&original_artists));
        assert_eq!(track.row.title.as_deref(), Some("Saved after unmount"));
        assert!(
            snapshot
                .toasts()
                .iter()
                .any(|toast| toast.message == snapshot.t("inspector.toast.saved"))
        );
        assert!(!snapshot.tab_dirty_for_test(&tab, cx));
        assert!(
            PropertiesTabState::from_record(
                &snapshot.find_tab_record_for_test(&tab).expect("tab record")
            )
            .unwrap()
            .draft
            .is_none()
        );
    });
}

#[gpui_kit::test]
fn batch_apply_preserves_new_fields_and_undo_owns_its_batch(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().unwrap();
    let paths = ["first.wav", "second.wav", "unrelated.wav"].map(|name| {
        let path = dir.path().join(name);
        write_wav(&path);
        rv_media::support::canonicalize(&path)
            .unwrap()
            .display()
            .to_string()
    });
    import(cx, &state, paths.to_vec());
    let ids = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let ids = paths.each_ref().map(|path| {
                state
                    .tracks_page()
                    .rows
                    .iter()
                    .find(|row| &row.path == path)
                    .unwrap()
                    .id
            });
            state.select_tracks(ids[..2].to_vec(), cx);
            run_tool_command(
                state,
                PROPERTIES_PLUGIN,
                "edit",
                state.selected_track_ids().to_vec(),
                cx,
            );
            ids
        })
    });
    let tab = tab_id_of(cx, &state, "multi");
    let (window, pane) = open_pane::<BatchView>(cx, &state, &tab);
    wait_for_element(cx, window, format!("track-field-{tab}-TITLE"));
    let apply = format!("track-save-{tab}");
    let ready = |cx: &mut TestAppContext| {
        until(cx, |cx| {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find(apply.clone()).disabled().is_none()
            })
            .unwrap()
        });
    };
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.set_field_text("TITLE", "First apply".into(), cx)
        })
    });
    ready(cx);
    cx.update_window(window, |_, window, cx| window.click(apply.clone(), cx))
        .unwrap();
    let undo = format!("track-undo-{tab}");
    wait_for_element(cx, window, undo.clone());
    until(cx, |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find(undo.clone()).disabled().is_none()
        })
        .unwrap()
    });
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.set_field_text("TITLE", "Second apply".into(), cx)
        })
    });
    ready(cx);
    cx.update_window(window, |_, window, cx| {
        pane.update(cx, |pane, cx| {
            pane.apply_edits(cx);
        });
        window.render_frame(cx);
        assert_eq!(window.find(undo.clone()).disabled(), Some(true));
    })
    .unwrap();
    until(cx, |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find(undo.clone()).disabled().is_none()
        })
        .unwrap()
    });
    cx.update_window(window, |_, window, cx| {
        pane.update(cx, |pane, cx| {
            pane.set_field_text("ARTIST", "Next draft".into(), cx);
        });
        window.render_frame(cx);
        let field = window.find(format!("track-field-{tab}-ARTIST"));
        assert_eq!(field.value(), Some("Next draft"));
        assert_eq!(
            pane.read(cx).request(cx).unwrap().fields.get("ARTIST"),
            Some(&FieldAction::Set {
                values: vec!["Next draft".into()]
            })
        );
        assert_eq!(
            state
                .read(cx)
                .app()
                .repo()
                .get_tracks(&ids[..2])
                .unwrap()
                .iter()
                .map(|track| track.row.title.as_deref())
                .collect::<Vec<_>>(),
            [Some("Second apply"), Some("Second apply")]
        );
    })
    .unwrap();
    let unrelated = apply_track_fields(
        cx,
        &state,
        ids[2],
        BTreeMap::from([(
            "TITLE".into(),
            FieldAction::Set {
                values: vec!["Unrelated batch".into()],
            },
        )]),
    );
    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, cx| {
            state.set_last_edit_batch_id(Some(unrelated), cx)
        });
        window.click(undo.clone(), cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(undo.clone()).is_none()
        })
        .unwrap()
    });
    cx.update(|cx| {
        let snapshot = state.read(cx);
        let detail = snapshot.app().repo().get_tracks(&ids).unwrap();
        assert_eq!(
            detail
                .iter()
                .map(|track| track.row.title.as_deref())
                .collect::<Vec<_>>(),
            [
                Some("First apply"),
                Some("First apply"),
                Some("Unrelated batch")
            ]
        );
        assert_eq!(snapshot.last_edit_batch_id(), Some(unrelated));
    });
}

#[gpui_kit::test]
fn properties_drafts_survive_window_recreate_and_discard_on_close(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("draft.wav");
    let second = dir.path().join("other.wav");
    let png = dir.path().join("staged.png");
    write_wav(&source);
    write_wav(&second);
    write_png(&png);
    let cover = std::fs::read(&png).unwrap();
    import(
        cx,
        &state,
        vec![source.display().to_string(), second.display().to_string()],
    );
    let ids = track_ids(cx, &state);
    let id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let path = rv_media::support::canonicalize(&source).unwrap();
            let id = state
                .tracks_page()
                .rows
                .iter()
                .find(|row| row.path == path.to_string_lossy())
                .unwrap()
                .id;
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![id], cx);
            state.select_tracks(ids.clone(), cx);
            run_tool_command(
                state,
                PROPERTIES_PLUGIN,
                "edit",
                state.selected_track_ids().to_vec(),
                cx,
            );
            id
        })
    });
    let track = tab_id_of(cx, &state, "track");
    let multi = tab_id_of(cx, &state, "multi");
    let mount_track = |cx: &mut TestAppContext| open_pane::<SingleView>(cx, &state, &track);
    let mount_multi = |cx: &mut TestAppContext| open_pane::<BatchView>(cx, &state, &multi);
    let unmount = |cx: &mut TestAppContext, window| {
        cx.update_window(window, |_, window, _| window.remove_window())
            .unwrap();
    };
    let (mut track_window, mut track_pane) = mount_track(cx);
    let (mut multi_window, mut multi_pane) = mount_multi(cx);
    let track_title = format!("track-field-{track}-TITLE");
    let mood = format!("track-field-{track}-MOOD");
    let key = format!("track-new-key-{track}");
    let value = format!("track-new-value-{track}");
    let pending = format!("track-cover-pending-{track}");
    wait_for_element(cx, track_window, track_title.clone());
    wait_for_element(cx, multi_window, format!("track-field-{multi}-TITLE"));
    cx.update_window(track_window, |_, window, cx| {
        track_pane.update(cx, |pane, cx| {
            pane.set_field("TITLE", "Held single title".into(), cx);
            assert!(pane.add_custom_tag("MOOD".into(), "Bright".into(), cx));
            pane.set_cover_text(png.display().to_string(), cx);
            pane.use_cover_path(cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    for (field, text) in [
        (&mood, "Bright; Focused"),
        (&key, "CUSTOM"),
        (&value, "Unadded value"),
    ] {
        cx.update_window(track_window, |_, window, cx| {
            window.click(field.clone(), cx);
            window.press("secondary-a", cx);
        })
        .unwrap();
        edit_text(cx, track_window, text);
    }
    cx.update_window(multi_window, |_, window, cx| {
        multi_pane.update(cx, |pane, cx| {
            pane.set_field_text("TITLE", "Held batch title".into(), cx);
            pane.set_mode("GENRE", FieldMode::Clear, cx);
            pane.set_cover_text(png.display().to_string(), cx);
            pane.use_cover_path(cx);
        });
        window.click(format!("properties-tab-cover-{multi}"), cx);
        window.render_frame(cx);
        assert_eq!(
            window
                .find(format!("properties-cover-mime-{multi}"))
                .label(),
            Some("image/png")
        );
    })
    .unwrap();
    std::fs::remove_file(&png).unwrap();

    // Closing the OS window view directly without dismissing the ToolWindow record
    // preserves the draft when the ToolWindow is remounted via reopen/command.
    unmount(cx, track_window);
    unmount(cx, multi_window);
    drop((track_pane, multi_pane));
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![id], cx);
            assert!(state.find_tab_record_for_test(&track).is_some());
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", ids.clone(), cx);
            assert!(state.find_tab_record_for_test(&multi).is_some());
        })
    });
    (track_window, track_pane) = mount_track(cx);
    (multi_window, multi_pane) = mount_multi(cx);
    wait_for_element(cx, track_window, mood.clone());
    cx.update_window(track_window, |_, window, cx| {
        assert_eq!(
            window.find(track_title.clone()).value(),
            Some("Held single title")
        );
        assert_eq!(window.find(mood.clone()).value(), Some("Bright; Focused"));
        assert_eq!(window.find(key.clone()).value(), Some("CUSTOM"));
        assert_eq!(window.find(value.clone()).value(), Some("Unadded value"));
        let snapshot = state.read(cx);
        assert_eq!(
            PropertiesTabState::from_record(&snapshot.find_tab_record_for_test(&track).unwrap())
                .unwrap()
                .track_ids,
            [id]
        );
        assert!(snapshot.tab_dirty_for_test(&track, cx));
        window.click(format!("properties-tab-cover-{track}"), cx);
        window.render_frame(cx);
        assert_eq!(
            window
                .find(format!("properties-cover-mime-{track}"))
                .label(),
            Some("image/png")
        );
        window.click(format!("properties-tab-metadata-{track}"), cx);
    })
    .unwrap();
    wait_for_element(cx, multi_window, format!("properties-cover-mime-{multi}"));
    cx.update_window(multi_window, |_, window, cx| {
        assert_eq!(
            window
                .find(format!("properties-tab-cover-{multi}"))
                .selected(),
            Some(true)
        );
        assert_eq!(
            window
                .find(format!("properties-cover-mime-{multi}"))
                .label(),
            Some("image/png")
        );
        window.click(format!("properties-tab-metadata-{multi}"), cx);
        window.render_frame(cx);
        assert_eq!(
            window.find(format!("track-field-{multi}-TITLE")).value(),
            Some("Held batch title")
        );
    })
    .unwrap();

    let detail = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            state
                .read(cx)
                .app()
                .repo()
                .get_tracks(&[id])
                .unwrap()
                .remove(0)
        })
    };
    cx.update(|cx| track_pane.update(cx, |pane, cx| pane.save(cx)));
    until(cx, |cx| detail(cx).row.has_cover);
    let saved = detail(cx);
    assert_eq!(saved.row.title.as_deref(), Some("Held single title"));
    assert_eq!(saved.tags["MOOD"], ["Bright", "Focused"]);
    assert!(
        std::fs::read(&source)
            .unwrap()
            .windows(cover.len())
            .any(|bytes| bytes == cover)
    );

    cx.update_window(track_window, |_, window, cx| {
        window.click(format!("properties-tab-cover-{track}"), cx)
    })
    .unwrap();
    let remove = format!("properties-cover-clear-{track}");
    wait_for_element(cx, track_window, remove.clone());
    cx.update_window(track_window, |_, window, cx| window.click(remove, cx))
        .unwrap();
    wait_for_element(cx, track_window, pending.clone());
    cx.update_window(track_window, |_, window, cx| {
        assert_eq!(
            painted_under(window, &pending),
            state.read(cx).t("inspector.cover.pendingRemove")
        );
    })
    .unwrap();
    cx.update(|cx| track_pane.update(cx, |pane, cx| pane.save(cx)));
    until(cx, |cx| !detail(cx).row.has_cover);

    let apply = format!("track-save-{multi}");
    until(cx, |cx| {
        cx.update_window(multi_window, |_, window, cx| {
            window.render_frame(cx);
            window.find(apply.clone()).disabled() != Some(true)
        })
        .unwrap()
    });
    cx.update_window(multi_window, |_, window, cx| window.click(apply, cx))
        .unwrap();
    wait_for_element(cx, multi_window, format!("track-undo-{multi}"));
    for path in [&source, &second] {
        assert!(
            std::fs::read(path)
                .unwrap()
                .windows(cover.len())
                .any(|bytes| bytes == cover)
        );
    }
    cx.update(|cx| {
        multi_pane.update(cx, |pane, cx| {
            pane.set_field_text("TITLE", "Discard on close".into(), cx)
        });
    });

    unmount(cx, multi_window);
    drop(multi_pane);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let wid = state.tool_window_id_for_tab(&multi).unwrap();
            assert!(!state.request_close_tool_window(&wid, false, cx));
            state.finish_close_tool_window(&wid, cx);
            assert!(state.find_tab_record_for_test(&multi).is_none());
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", ids, cx);
        })
    });
    let reopened_id = tab_id_of(cx, &state, "multi");
    let (reopened, multi_pane) = open_pane::<BatchView>(cx, &state, &reopened_id);
    wait_for_element(cx, reopened, format!("track-field-{reopened_id}-TITLE"));
    cx.update_window(reopened, |_, window, cx| {
        assert!(!multi_pane.read(cx).is_dirty());
        assert_eq!(
            window
                .find(format!("properties-tab-metadata-{reopened_id}"))
                .selected(),
            Some(true)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn inactive_batch_edit_stays_dirty_across_workspace_publish(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    let ids = seed_tracks(&state, cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", ids[..2].to_vec(), cx);
        });
    });
    let tab_id = tab_id_of(cx, &state, "multi");
    let (batch_win, pane) = open_pane::<BatchView>(cx, &state, &tab_id);
    wait_for_element(cx, batch_win, format!("track-field-{tab_id}-TITLE"));
    let mounted = cx.update(|cx| {
        let tab_state = state
            .read(cx)
            .find_tab_record_for_test(&tab_id)
            .unwrap()
            .state;
        pane.update(cx, |pane, cx| {
            pane.set_field_text("TITLE", "Session draft".into(), cx)
        });
        let mounted = pane.downgrade();
        assert!(state.read(cx).tab_dirty_for_test(&tab_id, cx));
        assert_eq!(
            state
                .read(cx)
                .find_tab_record_for_test(&tab_id)
                .unwrap()
                .state,
            tab_state
        );
        mounted
    });
    drop(pane);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![ids[2]], cx);
        });
    });
    let single_id = tab_id_of(cx, &state, "track");
    let (_single_win, _) = open_pane::<SingleView>(cx, &state, &single_id);
    cx.run_until_parked();
    assert!(
        mounted.upgrade().is_some(),
        "batch tool window retains its session"
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.sweep_tab_runtime_for_test(
                std::time::Instant::now() + std::time::Duration::from_secs(301),
                cx,
            );
        });
        assert!(
            mounted.upgrade().is_some(),
            "dirty tool window is exempt from discard"
        );
        assert_eq!(
            state
                .read(cx)
                .tool_windows()
                .values()
                .filter(|rec| rec.entry_id == PROPERTIES_PLUGIN)
                .count(),
            2
        );
        assert!(state.read(cx).tab_dirty_for_test(&tab_id, cx));
    });
    cx.dispatch_action(batch_win, rv_ui::actions::CloseWindow);
    render(cx, batch_win);
    cx.update_window(batch_win, |_, window, cx| {
        assert!(window.find("tool-window-discard-dialog").visible());
        window.click("tool-window-discard-confirm", cx);
        assert!(state.read(cx).find_tab_record_for_test(&tab_id).is_none());
        assert!(!state.read(cx).tab_dirty_for_test(&tab_id, cx));
    })
    .unwrap();
}

#[gpui_kit::test]
fn find_replace_rules_validate_javascript_group_and_quantifier_syntax(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    cx.update(|cx| {
        for (pattern, valid) in [
            (r"([\w])\1", true),
            (r"(?<name>\w)\k<name>", true),
            (r"\k<name>(?<name>\w)", true),
            (r"(?<=x)(?:y|z){2,3}?", true),
            (r"[a&&b][--a]", true),
            (r"(?<name>\w)\k<missing>", false),
            (r"(?-u:\b)", false),
            (r"(?i:k)", true),
            (r"(?s:.)", true),
            (r"[a--b]", false),
            (r"[\q]", true),
            (r"[\x6b]", true),
            (r"\u{73}", true),
            (r"[\w", false),
            (r"([\w]", false),
            (r"*a", false),
            (r"a++", false),
            (r"a{3,2}", false),
            (r"a\", false),
        ] {
            let draft = RuleDraft::Find {
                fields: vec!["TITLE".into()],
                pattern: pattern.into(),
                replacement: "#".into(),
                regex: true,
                case_sensitive: false,
            };
            let error = rule_error(&draft, state.read(cx).locale());
            assert_eq!(error.is_none(), valid, "{pattern}: {error:?}");
        }
    });
}

#[gpui_kit::test]
fn batch_find_replace_preserves_swaps_prefixes_dollars_and_single_undo(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().unwrap();
    let paths = ["first.wav", "second.wav"].map(|name| {
        let path = dir.path().join(name);
        write_wav(&path);
        path.display().to_string()
    });
    import(cx, &state, paths.into());
    let ids = track_ids(cx, &state);
    for (&id, title) in ids.iter().zip(["ab", "ba"]) {
        apply_track_fields(
            cx,
            &state,
            id,
            BTreeMap::from([(
                "TITLE".into(),
                FieldAction::Set {
                    values: vec![title.into()],
                },
            )]),
        );
    }
    let (app, handle, worklist_id) = cx.read(|cx| {
        let state = state.read(cx);
        (
            state.app().clone(),
            state.tokio_handle().clone(),
            state.active_worklist_id().unwrap(),
        )
    });
    handle.block_on(async {
        let request = rv_core::BatchEditRequest {
            worklist_id,
            track_ids: ids.clone(),
            fields: BTreeMap::new(),
            cover: None,
            summary: None,
            rules: vec![
                rv_core::BatchRule::AutoNumber {
                    start: 1,
                    pad_width: 2,
                    write_total: false,
                    reset_per_disc: false,
                },
                rv_core::BatchRule::FindReplace {
                    fields: vec!["TITLE".into(), "TRACKNUMBER".into()],
                    pattern: "(.)(.)".into(),
                    replacement: "$2$1".into(),
                    regex: true,
                    case_sensitive: true,
                },
                rv_core::BatchRule::TextCleanup {
                    fields: vec!["TITLE".into()],
                    trim: false,
                    collapse_spaces: false,
                    case_mode: rv_core::CaseMode::Upper,
                },
            ],
        };
        let preview = app.batch_preview(&request).await.unwrap();
        for (item, title) in preview.items.iter().zip(["BA", "AB"]) {
            assert_eq!(
                item.diffs
                    .iter()
                    .find(|diff| diff.key == "TITLE")
                    .unwrap()
                    .after,
                [title]
            );
        }
        for (item, number) in preview.items.iter().zip(["10", "20"]) {
            assert_eq!(
                item.diffs
                    .iter()
                    .find(|diff| diff.key == "TRACKNUMBER")
                    .unwrap()
                    .after,
                [number]
            );
        }
        let applied = app.batch_apply(&request).await.unwrap();
        assert_eq!(applied.updated_track_ids.len(), 2);
        let tracks = app
            .get_tracks(&TrackIdsParams { ids: ids.clone() })
            .unwrap();
        assert_eq!(
            tracks
                .iter()
                .map(|track| track.tags["TITLE"][0].as_str())
                .collect::<Vec<_>>(),
            ["BA", "AB"]
        );
        app.undo_batch(&rv_core::UndoBatchParams {
            batch_id: applied.batch_id,
        })
        .await
        .unwrap();
        let tracks = app
            .get_tracks(&TrackIdsParams { ids: ids.clone() })
            .unwrap();
        assert_eq!(
            tracks
                .iter()
                .map(|track| track.tags["TITLE"][0].as_str())
                .collect::<Vec<_>>(),
            ["ab", "ba"]
        );
        let annex_b = "u".repeat(73);
        for (pattern, input, replacement, expected) in [
            (r"([\w])\1", "aabbéé", "[$1]", "[a][b]éé"),
            (r"\u{73}", annex_b.as_str(), "#", "#"),
            (r"[\uD83D\uDE00]", "😀", "#", "##"),
            (r"[\uD83D\uDE00-\uDE01]", "😀", "#", "##"),
            (r"[^\uD83D\uDE00]", "aé😀\n", "#", "##😀#"),
            (r"[\141]", "a141", "#", "#141"),
            (r"[ß]", "ßẞ", "#", "#ẞ"),
            (r"𐐀", "𐐀𐐨", "#", "#𐐨"),
            (
                r".+",
                "A\rB\u{2028}C\u{2029}D",
                "#",
                "#\r#\u{2028}#\u{2029}#",
            ),
            (r"(?<=a)b", "ab", "$&-$$", "ab-$"),
            (r"x", "ab", "#", "ab"),
            (r"[\s\S]+", "ab", "", ""),
        ] {
            let mut request = request.clone();
            request.fields.insert(
                "TITLE".into(),
                FieldAction::Set {
                    values: vec![input.into()],
                },
            );
            request.rules = vec![rv_core::BatchRule::FindReplace {
                fields: vec!["TITLE".into()],
                pattern: pattern.into(),
                replacement: replacement.into(),
                regex: true,
                case_sensitive: false,
            }];
            let preview = app.batch_preview(&request).await.unwrap();
            for item in preview.items {
                let original = if item.track_id == ids[0] { "ab" } else { "ba" };
                let after = item
                    .diffs
                    .iter()
                    .find(|diff| diff.key == "TITLE")
                    .map(|diff| diff.after.clone())
                    .unwrap_or_else(|| vec![original.into()]);
                let expected = if expected.is_empty() {
                    vec![]
                } else {
                    vec![expected.to_owned()]
                };
                assert_eq!(after, expected, "{pattern} on {input:?}");
            }
            let applied = app.batch_apply(&request).await.unwrap();
            let tracks = app
                .get_tracks(&TrackIdsParams { ids: ids.clone() })
                .unwrap();
            for track in tracks {
                let after = track.tags.get("TITLE").cloned().unwrap_or_default();
                let expected = if expected.is_empty() {
                    vec![]
                } else {
                    vec![expected.to_owned()]
                };
                assert_eq!(after, expected, "apply {pattern} on {input:?}");
            }
            app.undo_batch(&rv_core::UndoBatchParams {
                batch_id: applied.batch_id,
            })
            .await
            .unwrap();
        }
    });
}

#[gpui_kit::test]
fn multi_properties_find_replace_digit_class_uses_ascii(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("ascii.wav");
    let second = dir.path().join("arabic.wav");
    write_wav(&first);
    write_wav(&second);
    import(
        cx,
        &state,
        vec![first.display().to_string(), second.display().to_string()],
    );
    let ids = track_ids(cx, &state);
    assert_eq!(ids.len(), 2);
    for (id, title) in ids.iter().copied().zip(["Take 2", "Take ٢"]) {
        apply_track_fields(
            cx,
            &state,
            id,
            BTreeMap::from([(
                "TITLE".into(),
                FieldAction::Set {
                    values: vec![title.into()],
                },
            )]),
        );
    }
    let (app, handle, worklist_id) = cx.read(|cx| {
        let state = state.read(cx);
        (
            state.app().clone(),
            state.tokio_handle().clone(),
            state.active_worklist_id().unwrap(),
        )
    });
    handle
        .block_on(app.batch_apply(&rv_core::BatchEditRequest {
            worklist_id,
            track_ids: ids.clone(),
            fields: BTreeMap::new(),
            cover: None,
            summary: None,
            rules: vec![rv_core::BatchRule::FindReplace {
                fields: vec!["TITLE".into()],
                pattern: r"[\d]+".into(),
                replacement: "#".into(),
                regex: true,
                case_sensitive: true,
            }],
        }))
        .expect("batch apply ascii digit class");
    cx.update(|cx| {
        let details = state.read(cx).app().repo().get_tracks(&ids).unwrap();
        assert_eq!(
            details
                .iter()
                .map(|track| track.row.title.as_deref())
                .collect::<Vec<_>>(),
            [Some("Take #"), Some("Take ٢")]
        );
    });
}

#[gpui_kit::test]
fn arabic_properties_plugin_mirrors_actions_forms_and_tabs(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().unwrap();
    let paths = ["first.wav", "second.wav"].map(|name| {
        let path = dir.path().join(name);
        write_wav(&path);
        path.display().to_string()
    });
    import(cx, &state, paths.into());
    let ids = track_ids(cx, &state);
    for &id in &ids {
        let batch = apply_track_fields(
            cx,
            &state,
            id,
            BTreeMap::from([
                (
                    "TITLE".into(),
                    FieldAction::Set {
                        values: vec!["Same title".into()],
                    },
                ),
                (
                    "ARTIST".into(),
                    FieldAction::Set {
                        values: vec!["Same artist".into()],
                    },
                ),
            ]),
        );
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_last_edit_batch_id(Some(batch), cx)
            })
        });
    }
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![ids[0]], cx)
        })
    });
    let tab = tab_id_of(cx, &state, "track");
    let (window, pane) = open_pane::<SingleView>(cx, &state, &tab);
    cx.simulate_window_resize(window, size(px(1280.), px(2200.)));
    wait_for_element(cx, window, format!("track-field-{tab}-TITLE"));
    let cover = dir.path().join("cover.png");
    write_png(&cover);
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            assert!(pane.add_custom_tag("MOOD".into(), "Calm".into(), cx));
            pane.set_cover_text(cover.display().to_string(), cx);
            pane.use_cover_path(cx);
        })
    });
    for locale in [Locale::EnUs, Locale::Ar] {
        let rtl = locale == Locale::Ar;
        cx.update_window(window, |_, window, cx| {
            state.update(cx, |state, cx| state.set_locale(locale, cx));
            window.render_frame(cx);
            window.click(format!("properties-tab-metadata-{tab}"), cx);
            window.render_frame(cx);
            assert_mirrored_order(
                window,
                rtl,
                &[
                    format!("track-undo-{tab}"),
                    format!("track-reset-{tab}"),
                    format!("track-save-{tab}"),
                ],
            );
            assert_mirrored_order(
                window,
                rtl,
                &[
                    format!("properties-tab-metadata-{tab}"),
                    format!("properties-tab-file-{tab}"),
                    format!("properties-tab-cover-{tab}"),
                ],
            );
            assert_mirrored_order(
                window,
                rtl,
                &[
                    format!("properties-table-col-name-{tab}"),
                    format!("properties-table-col-value-{tab}"),
                ],
            );
            assert_mirrored_order(
                window,
                rtl,
                &[
                    format!("properties-field-label-{tab}-TITLE"),
                    format!("track-field-{tab}-TITLE"),
                ],
            );
            assert_mirrored_order(
                window,
                rtl,
                &[
                    format!("track-new-key-{tab}"),
                    format!("track-new-value-{tab}"),
                    format!("track-add-tag-{tab}"),
                ],
            );
            window.click(format!("properties-tab-file-{tab}"), cx);
            window.render_frame(cx);
            assert_mirrored_order(
                window,
                rtl,
                &[
                    format!("track-copy-path-{tab}"),
                    format!("track-reveal-{tab}"),
                ],
            );
            assert_mirrored_order(
                window,
                rtl,
                &[
                    format!("properties-file-specs-col-k-{tab}"),
                    format!("properties-file-specs-col-v-{tab}"),
                ],
            );
            let container_b = window.find(format!("track-spec-container-{tab}")).bounds();
            let codec_b = window.find(format!("track-spec-codec-{tab}")).bounds();
            let sr_b = window.find(format!("track-spec-sample-rate-{tab}")).bounds();
            assert!(
                container_b.top() < codec_b.top() && codec_b.top() < sr_b.top(),
                "file specs KeyValueTable rows must stack vertically: {container_b:?} {codec_b:?} {sr_b:?}"
            );
            window.click(format!("properties-tab-cover-{tab}"), cx);
            window.render_frame(cx);
            assert_mirrored_order(
                window,
                rtl,
                &[
                    format!("properties-cover-replace-{tab}"),
                    format!("properties-cover-clear-{tab}"),
                    format!("properties-cover-keep-{tab}"),
                ],
            );
        })
        .unwrap();
    }

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.select_tracks(ids.clone(), cx);
            run_tool_command(
                state,
                PROPERTIES_PLUGIN,
                "edit",
                state.selected_track_ids().to_vec(),
                cx,
            );
        })
    });
    let tab = tab_id_of(cx, &state, "multi");
    let (window, pane) = open_pane::<BatchView>(cx, &state, &tab);
    cx.simulate_window_resize(window, size(px(1280.), px(2200.)));
    wait_for_element(cx, window, format!("track-field-{tab}-TITLE"));
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.set_field_text("TITLE", "Changed".into(), cx);
        })
    });
    for locale in [Locale::EnUs, Locale::Ar] {
        let rtl = locale == Locale::Ar;
        cx.update_window(window, |_, window, cx| {
            state.update(cx, |state, cx| state.set_locale(locale, cx));
            window.render_frame(cx);
            assert_mirrored_order(
                window,
                rtl,
                &[format!("track-reset-{tab}"), format!("track-save-{tab}")],
            );
            assert_mirrored_order(
                window,
                rtl,
                &[
                    format!("properties-tab-metadata-{tab}"),
                    format!("properties-tab-file-{tab}"),
                    format!("properties-tab-cover-{tab}"),
                ],
            );
            assert_mirrored_order(
                window,
                rtl,
                &[
                    format!("properties-field-label-{tab}-TITLE"),
                    format!("track-field-{tab}-TITLE"),
                    format!("properties-field-keep-{tab}-TITLE"),
                    format!("properties-inspect-field-{tab}-TITLE"),
                ],
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn track_properties_renders_localized_labels_and_hides_save_bar_on_specs_tab(
    cx: &mut TestAppContext,
) {
    let Boot { state, .. } = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().unwrap();
    let audio = dir.path().join("draft.wav");
    write_wav(&audio);
    import(cx, &state, vec![audio.display().to_string()]);
    let id = track_ids(cx, &state)[0];
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            run_tool_command(state, PROPERTIES_PLUGIN, "edit", vec![id], cx)
        })
    });
    let tab = tab_id_of(cx, &state, "track");
    let (window, pane) = open_pane::<SingleView>(cx, &state, &tab);
    wait_for_element(cx, window, format!("track-field-{tab}-TITLE"));
    for locale in rv_core::SUPPORTED_LOCALES {
        cx.update_window(window, |_, window, cx| {
            state.update(cx, |state, cx| state.set_locale(locale, cx));
            window.render_frame(cx);
            for key in [
                "inspector.field.title",
                "inspector.field.artist",
                "inspector.field.album",
                "properties.single.field.composer",
                "properties.unified.field.conductor",
                "properties.unified.field.comment",
            ] {
                let label = state.read(cx).t(key);
                assert_ne!(label, key);
                assert!(window.find_by_label(&label).visible());
                assert!(
                    gpui_kit::base::test_support::texts(window)
                        .iter()
                        .any(|text| text.text() == label)
                );
            }
        })
        .unwrap();
    }
    cx.update(|cx| state.update(cx, |state, cx| state.set_locale(Locale::EnUs, cx)));
    cx.update_window(window, |_, window, cx| {
        pane.update(cx, |pane, cx| {
            pane.set_field("ARTIST", "First; Second".into(), cx);
            pane.set_field("COMMENT", "Literal; comment".into(), cx);
        });
        window.render_frame(cx);
        assert_eq!(
            window.find(format!("track-field-{tab}-ARTIST")).value(),
            Some("First; Second")
        );
        window.click(format!("properties-tab-file-{tab}"), cx);
        window.render_frame(cx);
        assert!(window.try_find(format!("track-save-{tab}")).is_none());
        assert!(window.try_find(format!("track-reset-{tab}")).is_none());
        window.click(format!("properties-tab-metadata-{tab}"), cx);
        window.render_frame(cx);
        window.click(format!("track-save-{tab}"), cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.read(|cx| state.read(cx).last_edit_batch_id().is_some())
    });
    cx.read(|cx| {
        let tracks = state
            .read(cx)
            .app()
            .get_tracks(&TrackIdsParams { ids: vec![id] })
            .unwrap();
        assert_eq!(tracks[0].tags["ARTIST"], ["First", "Second"]);
        assert_eq!(tracks[0].tags["COMMENT"], ["Literal; comment"]);
    });
}

fn properties_tabs(boot: &Boot, cx: &mut TestAppContext) -> Vec<TabRecord> {
    cx.read(|cx| {
        boot.state
            .read(cx)
            .tool_windows()
            .values()
            .filter(|rec| rec.entry_id == PROPERTIES_PLUGIN)
            .map(|rec| rec.tab.clone())
            .collect()
    })
}

fn active_properties_tab(boot: &Boot, cx: &mut TestAppContext) -> TabRecord {
    cx.update(|cx| {
        let active_wid = rv_ui::app::active_tool_window_id(cx);
        let workbench = boot.state.read(cx);
        if let Some(wid) = active_wid
            && let Some(rec) = workbench.tool_window(&wid)
            && rec.entry_id == PROPERTIES_PLUGIN
        {
            return rec.tab.clone();
        }
        workbench
            .tool_windows()
            .values()
            .filter(|rec| rec.entry_id == PROPERTIES_PLUGIN)
            .map(|rec| rec.tab.clone())
            .next()
            .expect("properties tab")
    })
}

fn open_properties_command(
    boot: &Boot,
    cx: &mut TestAppContext,
    ids: &[i64],
    command: &'static str,
) {
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            run_tool_command(state, PROPERTIES_PLUGIN, command, ids.to_vec(), cx);
        });
    });
}

fn open_from_row_menu(boot: &Boot, cx: &mut TestAppContext, ids: &[i64], menu_id: &'static str) {
    wait_for_element(cx, boot.window, format!("track-row-{}", ids[0]));
    cx.update_window(boot.window, |_, window, cx| {
        boot.state
            .update(cx, |state, cx| state.select_tracks(ids.to_vec(), cx));
        window.render_frame(cx);
        window.right_click(format!("track-row-{}", ids[0]), cx);
        window.render_frame(cx);
        window.click(menu_id, cx);
    })
    .expect("track context menu");
}

#[gpui_kit::test]
fn single_editor_has_no_track_switcher(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let ids = seed_tracks(&boot.state, cx);
    open_from_row_menu(&boot, cx, &ids[..1], "ctx-plugin-properties-edit");
    let tab = active_properties_tab(&boot, cx).id;
    let (tool_win, _) = open_pane::<SingleView>(cx, &boot.state, &tab);
    wait_for_element(cx, tool_win, format!("track-field-{tab}-TITLE"));
    cx.update_window(tool_win, |_, window, _| {
        assert!(window.try_find(format!("track-switcher-{tab}")).is_none());
        assert!(window.try_find(format!("track-prev-{tab}")).is_none());
        assert!(window.try_find(format!("track-next-{tab}")).is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn row_menu_has_properties_and_edit_properties(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let ids = seed_tracks(&boot.state, cx);
    wait_for_element(cx, boot.window, format!("track-row-{}", ids[0]));
    cx.update_window(boot.window, |_, window, cx| {
        for selection in [&ids[..1], &ids[..2]] {
            boot.state
                .update(cx, |state, cx| state.select_tracks(selection.to_vec(), cx));
            window.render_frame(cx);
            window.right_click(format!("track-row-{}", ids[0]), cx);
            window.render_frame(cx);
            let menu = window.within("library-row-context-menu");
            let cover_view = menu.find("ctx-plugin-cover-viewer.track-view");
            let view = menu.find("ctx-plugin-properties-view");
            let edit = menu.find("ctx-plugin-properties-edit");
            assert!(menu.try_find("ctx-plugin-transcode.dispatch-add").is_none());
            let transcode = menu
                .elements()
                .into_iter()
                .find(|el| el.label().is_some_and(|l| l.contains("Transcode")))
                .expect("Transcode cascading submenu item");
            assert_ne!(view.disabled(), Some(true));
            assert_ne!(edit.disabled(), Some(true));
            assert_eq!(view.label(), Some("Properties"));
            assert_eq!(edit.label(), Some("Edit Properties…"));
            assert!(transcode.bounds().top() < cover_view.bounds().top());
            assert!(cover_view.bounds().top() < view.bounds().top());
            assert!(view.bounds().top() < edit.bounds().top());
            window.press("escape", cx);
            window.render_frame(cx);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn properties_opens_read_only_view(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let ids = seed_tracks(&boot.state, cx);
    open_properties_command(&boot, cx, &ids[..1], "view");
    let tab = active_properties_tab(&boot, cx).id;
    let (tool_win, _) = open_pane::<SingleView>(cx, &boot.state, &tab);
    let pane = format!("track-properties-pane-{tab}");
    wait_for_element(cx, tool_win, pane.clone());
    until(cx, |cx| {
        cx.update_window(tool_win, |_, window, _| {
            painted_under(window, &pane).contains("Alpha")
                || window
                    .try_find(format!("track-field-{tab}-TITLE"))
                    .is_some()
        })
        .unwrap()
    });
    cx.update_window(tool_win, |_, window, _| {
        let scope = window.within(pane.clone());
        assert!(scope.find_all_by_role(Role::TextInput).is_empty());
        assert!(scope.try_find(format!("track-save-{tab}")).is_none());
        assert!(scope.try_find(format!("track-reset-{tab}")).is_none());
        assert!(painted_under(window, &pane).contains("Alpha"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn single_properties_view_opens_cover_lightbox(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let track_id = cx
        .update_window(boot.window, |_, window, cx| {
            boot.state.update(cx, |state, cx| {
                let mut track = sample_track(1, "Illustrated track");
                track.has_cover = true;
                track.cover_hash = Some("album-art".into());
                let track_id = seed_one_track(state, cx, track);
                let ImageSource::Custom(load) = sized_image_source(48, 32)(&"fixture".into())
                else {
                    unreachable!("sized test image source");
                };
                let image = load(window, cx)
                    .expect("sized image")
                    .expect("render image");
                state.seed_cover_image(track_id, Some("album-art"), image, cx);
                track_id
            })
        })
        .unwrap();
    open_from_row_menu(&boot, cx, &[track_id], "ctx-plugin-properties-view");
    let tab = active_properties_tab(&boot, cx);
    assert_eq!(tab.state["mode"], "view");
    let (tool_win, _) = open_pane::<SingleView>(cx, &boot.state, &tab.id);
    let cover_tab = format!("properties-tab-cover-{}", tab.id);
    wait_for_element(cx, tool_win, cover_tab.clone());
    cx.update_window(tool_win, |_, window, cx| window.click(cover_tab, cx))
        .unwrap();
    let cover = format!("cover-{track_id}-240");
    wait_for_element(cx, tool_win, cover.clone());
    cx.update_window(tool_win, |_, window, cx| {
        assert!(
            window
                .within(format!("track-properties-pane-{}", tab.id))
                .find(cover.clone())
                .visible()
        );
        window.click(cover, cx);
    })
    .unwrap();
    cx.read(|cx| {
        let viewer = boot.state.read(cx).image_viewer();
        assert!(viewer.open);
        assert_eq!(viewer.title, "Illustrated track");
    });
}

#[gpui_kit::test]
fn single_properties_view_all_tags_renders_plain_text(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let track_id = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let mut track = sample_track(1, "Tagged track");
            track
                .tags
                .insert("MOOD".into(), vec!["Bright".into(), "Warm".into()]);
            seed_one_track(state, cx, track)
        })
    });
    open_from_row_menu(&boot, cx, &[track_id], "ctx-plugin-properties-view");
    let tab = active_properties_tab(&boot, cx);
    assert_eq!(tab.state["mode"], "view");
    let (tool_win, _) = open_pane::<SingleView>(cx, &boot.state, &tab.id);
    let value = format!("track-value-{}-MOOD", tab.id);
    wait_for_element(cx, tool_win, value.clone());
    cx.update_window(tool_win, |_, window, _| {
        let pane = window.within(format!("track-properties-pane-{}", tab.id));
        assert!(pane.find_all_by_role(Role::TextInput).is_empty());
        assert_eq!(painted_under(window, &value), "Bright; Warm");
    })
    .unwrap();
}

#[gpui_kit::test]
fn edit_properties_on_open_view_tab_switches_mode(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let ids = seed_tracks(&boot.state, cx);
    open_from_row_menu(&boot, cx, &ids[..1], "ctx-plugin-properties-view");
    let before = active_properties_tab(&boot, cx);
    assert_eq!(before.state["mode"], "view");
    let (tool_win, _) = open_pane::<SingleView>(cx, &boot.state, &before.id);
    open_from_row_menu(&boot, cx, &ids[..1], "ctx-plugin-properties-edit");
    let after = properties_tab_for_ids(&boot, cx, &ids[..1]);
    assert_eq!(properties_tabs(&boot, cx).len(), 1);
    assert_eq!(after.id, before.id);
    assert_eq!(after.state["mode"], "edit");
    render(cx, tool_win);
    wait_for_element(cx, tool_win, format!("track-field-{}-TITLE", after.id));

    open_from_row_menu(&boot, cx, &ids[..1], "ctx-plugin-properties-view");
    let view = properties_tab_for_ids(&boot, cx, &ids[..1]);
    assert_eq!(view.id, after.id);
    assert_eq!(view.state["mode"], "view");
}

#[gpui_kit::test]
fn view_request_keeps_dirty_edit_mode(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let ids = seed_tracks(&boot.state, cx);
    open_from_row_menu(&boot, cx, &ids[..1], "ctx-plugin-properties-edit");
    let tab = active_properties_tab(&boot, cx).id;
    let (tool_win, _) = open_pane::<SingleView>(cx, &boot.state, &tab);
    edit_title_in(tool_win, cx, &boot.state, &tab, "Draft");
    open_from_row_menu(&boot, cx, &ids[..1], "ctx-plugin-properties-view");
    let after = properties_tab_for_ids(&boot, cx, &ids[..1]);
    assert_eq!(after.id, tab);
    assert_eq!(after.state["mode"], "edit");
    assert_eq!(after.state["draft"]["fields"]["TITLE"], "Draft");
    render(cx, tool_win);
    assert_eq!(title_in_editor_in(tool_win, cx, &tab), "Draft");
}

#[gpui_kit::test]
fn properties_ignore_track_change_and_selection_change(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let ids = seed_tracks(&boot.state, cx);
    open_from_row_menu(&boot, cx, &ids[..1], "ctx-plugin-properties-edit");
    let tab = active_properties_tab(&boot, cx).id;
    let (tool_win, _) = open_pane::<SingleView>(cx, &boot.state, &tab);
    wait_for_element(cx, tool_win, format!("track-field-{tab}-TITLE"));
    cx.update_window(tool_win, |_, window, cx| {
        boot.state.update(cx, |state, cx| {
            let row = state.track_by_id(ids[1]).expect("Bravo").clone();
            state.set_playback_preview(
                PlayerStateSnapshot {
                    track_id: Some(ids[1]),
                    status: PlayerStatus::Playing,
                    title: "Bravo".into(),
                    ..Default::default()
                },
                Some(row),
                cx,
            );
            state.select_tracks(vec![ids[2]], cx);
        });
        window.render_frame(cx);
        assert!(window.try_find(format!("track-follow-{tab}")).is_none());
    })
    .unwrap();
    assert_eq!(
        active_properties_tab(&boot, cx).state["trackIds"],
        serde_json::json!([ids[0]])
    );
    assert_eq!(title_in_editor_in(tool_win, cx, &tab), "Alpha");
}

#[gpui_kit::test]
fn cmd_i_opens_view_and_cmd_e_opens_edit(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let ids = seed_tracks(&boot.state, cx);
    let modifier = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    wait_for_element(cx, boot.window, format!("track-row-{}", ids[0]));
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.click(format!("track-row-{}", ids[0]), cx);
        window.press(&format!("{modifier}-i"), cx);
    })
    .unwrap();
    let view = active_properties_tab(&boot, cx);
    assert_eq!(view.state["mode"], "view");
    cx.update_window(boot.window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[0]), cx);
        window.press(&format!("{modifier}-e"), cx);
    })
    .unwrap();
    let edit = active_properties_tab(&boot, cx);
    assert_eq!(edit.id, view.id);
    assert_eq!(edit.state["mode"], "edit");
}

#[gpui_kit::test]
fn batch_save_over_dirty_single_editor_keeps_draft(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let files = tempfile::tempdir().unwrap();
    let paths = ["alpha.wav", "bravo.wav"].map(|name| {
        let path = files.path().join(name);
        write_wav(&path);
        path.display().to_string()
    });
    import(cx, &boot.state, paths.into());
    let ids = track_ids(cx, &boot.state);
    assert_eq!(ids.len(), 2);
    open_from_row_menu(&boot, cx, &ids[..1], "ctx-plugin-properties-edit");
    let single = properties_tab_for_ids(&boot, cx, &ids[..1]).id;
    let (single_win, _) = open_pane::<SingleView>(cx, &boot.state, &single);
    edit_title_in(single_win, cx, &boot.state, &single, "Draft");

    open_from_row_menu(&boot, cx, &ids, "ctx-plugin-properties-edit");
    let batch = properties_tab_for_ids(&boot, cx, &ids).id;
    let (batch_win, _) = open_pane::<BatchView>(cx, &boot.state, &batch);
    wait_for_element(cx, batch_win, format!("track-field-{batch}-ARTIST"));
    cx.update_window(batch_win, |_, window, cx| {
        window.click(format!("track-field-{batch}-ARTIST"), cx);
        window.press("secondary-a", cx);
    })
    .unwrap();
    edit_text(cx, batch_win, "Batch Artist");
    let apply = format!("track-save-{batch}");
    until(cx, |cx| {
        cx.update_window(batch_win, |_, window, _| {
            window.find(apply.clone()).disabled() != Some(true)
        })
        .unwrap()
    });
    cx.update_window(batch_win, |_, window, cx| window.click(apply, cx))
        .unwrap();
    until(cx, |cx| {
        cx.read(|cx| boot.state.read(cx).last_edit_batch_id().is_some())
    });
    cx.read(|cx| {
        let tracks = boot
            .state
            .read(cx)
            .app()
            .get_tracks(&TrackIdsParams { ids: ids.clone() })
            .unwrap();
        assert!(
            tracks
                .iter()
                .all(|track| track.row.artist.as_deref() == Some("Batch Artist"))
        );
    });
    open_from_row_menu(&boot, cx, &ids[..1], "ctx-plugin-properties-edit");
    let after = properties_tab_for_ids(&boot, cx, &ids[..1]);
    assert_eq!(after.id, single);
    assert_eq!(after.state["draft"]["fields"]["TITLE"], "Draft");
    let artist = format!("track-field-{single}-ARTIST");
    until(cx, |cx| {
        cx.update_window(single_win, |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find(artist.clone())
                .is_some_and(|field| field.value() == Some("Batch Artist"))
        })
        .unwrap()
    });
    assert_eq!(title_in_editor_in(single_win, cx, &single), "Draft");
}

#[gpui_kit::test]
fn batch_form_layout_holds_in_rtl_and_narrow_pane(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let ids = seed_tracks(&boot.state, cx);
    open_from_row_menu(&boot, cx, &ids[..2], "ctx-plugin-properties-edit");
    let tab = active_properties_tab(&boot, cx).id;
    let (tool_win, _) = open_pane::<BatchView>(cx, &boot.state, &tab);
    let pane = format!("track-properties-pane-{tab}");
    let field = format!("track-field-{tab}-TITLE");
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.set_locale(Locale::Ar, cx))
    });
    wait_for_element(cx, tool_win, field.clone());
    cx.update_window(tool_win, |_, window, _| {
        assert_mirrored_order(
            window,
            true,
            &[
                format!("properties-table-col-name-{tab}"),
                format!("properties-table-col-value-{tab}"),
            ],
        );
        assert_mirrored_order(
            window,
            true,
            &[
                format!("properties-field-label-{tab}-TITLE"),
                format!("track-field-{tab}-TITLE"),
            ],
        );
        let title = window.find(format!("track-field-{tab}-TITLE")).bounds();
        let artist = window.find(format!("track-field-{tab}-ARTIST")).bounds();
        let album = window.find(format!("track-field-{tab}-ALBUM")).bounds();
        assert!(artist.top() > title.top() && album.top() > artist.top());
    })
    .unwrap();
    cx.simulate_window_resize(tool_win, size(px(340.), px(900.)));
    wait_for_element(cx, tool_win, field.clone());
    cx.update_window(tool_win, |_, window, _| {
        assert_no_unexpected_text_overlap(window, Some(&pane));
        assert_within_viewport(window, &[&field]);
        let pane_bounds = window.find(pane).bounds();
        let input = window.find(field).bounds();
        assert!(
            input.size.width > px(0.)
                && input.left() >= pane_bounds.left()
                && input.right() <= pane_bounds.right()
        );
    })
    .unwrap();
}

fn edit_title(boot: &Boot, cx: &mut TestAppContext, tab: &str, title: &str) {
    edit_title_in(boot.window, cx, &boot.state, tab, title);
}

fn title_in_editor_in(
    window: gpui_kit::AnyWindowHandle,
    cx: &mut TestAppContext,
    tab: &str,
) -> String {
    cx.update_window(window, |_, window, _| {
        window
            .find(format!("track-field-{tab}-TITLE"))
            .value()
            .expect("title field value")
            .to_owned()
    })
    .expect("properties window")
}

fn title_in_editor(boot: &Boot, cx: &mut TestAppContext, tab: &str) -> String {
    title_in_editor_in(boot.window, cx, tab)
}

#[gpui_kit::test]
fn batch_properties_view_shows_text_and_cover_and_keeps_a_pending_edit(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let ids = cx
        .update_window(boot.window, |_, window, cx| {
            boot.state.update(cx, |state, cx| {
                let mut first = sample_track(1, "Illustrated");
                first.has_cover = true;
                first.cover_hash = Some("album-art".into());
                let first_id = seed_one_track(state, cx, first);
                let ImageSource::Custom(load) = sized_image_source(48, 32)(&"fixture".into())
                else {
                    unreachable!("sized test image source");
                };
                let image = load(window, cx)
                    .expect("sized image")
                    .expect("render image");
                state.seed_cover_image(first_id, Some("album-art"), image, cx);
                [
                    first_id,
                    seed_one_track(state, cx, sample_track(2, "Plain")),
                ]
            })
        })
        .unwrap();
    open_from_row_menu(&boot, cx, &ids, "ctx-plugin-properties-view");
    let tab = active_properties_tab(&boot, cx);
    assert_eq!(tab.state["mode"], "view");
    let (tool_win, pane_entity) = open_pane::<BatchView>(cx, &boot.state, &tab.id);
    let pane = format!("track-properties-pane-{}", tab.id);
    let artist = format!("track-value-{}-ARTIST", tab.id);
    until(cx, |cx| {
        cx.update_window(tool_win, |_, window, _| {
            painted_under(window, &artist) == "Artist"
        })
        .unwrap()
    });
    cx.update_window(tool_win, |_, window, cx| {
        let scope = window.within(pane);
        assert!(scope.find_all_by_role(Role::TextInput).is_empty());
        assert!(scope.try_find(format!("track-save-{}", tab.id)).is_none());
        window.click(format!("properties-tab-cover-{}", tab.id), cx);
        window.render_frame(cx);
        assert!(
            window
                .try_find(format!("properties-cover-clear-{}", tab.id))
                .is_none()
        );
        assert!(
            window
                .try_find(format!("properties-cover-replace-{}", tab.id))
                .is_none()
        );
        assert!(
            painted_under(window, &format!("track-cover-pending-{}", tab.id))
                .contains(&boot.state.read(cx).t("properties.batch.cover.mixed"))
        );
    })
    .unwrap();

    open_properties_command(&boot, cx, &[ids[1], ids[0]], "edit");
    let edit = properties_tab_for_ids(&boot, cx, &ids);
    assert_eq!(edit.id, tab.id);
    assert_eq!(edit.state["mode"], "edit");
    render(cx, tool_win);
    cx.update(|cx| {
        pane_entity.update(cx, |pane, cx| {
            pane.set_field_text("ARTIST", "Pending".into(), cx)
        });
    });
    open_properties_command(&boot, cx, &ids, "view");
    let after = properties_tab_for_ids(&boot, cx, &ids);
    assert_eq!(properties_tabs(&boot, cx).len(), 1);
    assert_eq!(after.id, tab.id);
    assert_eq!(after.state["mode"], "edit");
    assert!(after.state["draft"].is_null());
    assert!(cx.read(|cx| boot.state.read(cx).tab_dirty_for_test(&tab.id, cx)));
}

/// A peer window's snapshot whose draft for `tab` is `fields` bound to `track_id`; `None`
/// sends the tab without a draft.
fn sync_draft(
    state: &Entity<WorkbenchState>,
    cx: &mut TestAppContext,
    tab: &str,
    draft: Option<(i64, &str)>,
) {
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut workspace = state.workspace().clone();
            let record = workspace.tabs.get_mut(tab).expect("synced tab");
            record.state["draft"] = draft.map_or(
                serde_json::Value::Null,
                |(track_id, title)| serde_json::json!({"trackId": track_id, "fields": {"TITLE": title}}),
            );
            state.apply_synced_workspace(workspace, "peer-window", cx);
        });
    });
}

fn assert_quit_guard(
    state: &Entity<WorkbenchState>,
    cx: &mut TestAppContext,
    tab: &str,
    guarded: bool,
    step: &str,
) {
    cx.read(|cx| {
        let state = state.read(cx);
        assert_eq!(
            state.tab_dirty_for_test(tab, cx),
            guarded,
            "tab dirty: {step}"
        );
        assert_eq!(state.quit_guard_state(cx).active, guarded, "guard: {step}");
        assert_eq!(
            state.app().quit_guard().is_active(),
            guarded,
            "service guard: {step}"
        );
    });
}

fn wait_for_title(boot: &Boot, cx: &mut TestAppContext, tab: &str, title: &str) {
    let field = format!("track-field-{tab}-TITLE");
    wait_for_element(cx, boot.window, field.clone());
    until(cx, |cx| {
        cx.update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find(field.clone())
                .is_some_and(|field| field.value() == Some(title))
        })
        .expect("properties window")
    });
}

#[gpui_kit::test]
fn rejected_restored_draft_needs_no_quit_confirmation(cx: &mut TestAppContext) {
    let boot = boot_properties_plugin(cx);
    let ids = seed_tracks(&boot.state, cx);
    // The draft arrives before the tab first mounts, with another tab on top.
    let other = "prop-rejected-other".to_owned();
    let tab =
        seed_workspace_properties_tab(&boot, cx, vec![ids[1]], "prop-rejected-tab", Some(&other));
    let activate = |cx: &mut TestAppContext, id: &str| {
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.activate_canvas_tab(id, cx));
        });
        render(cx, boot.window);
    };
    activate(cx, &other);
    sync_draft(&boot.state, cx, &tab, Some((ids[1], "Synced draft")));
    activate(cx, &tab);
    wait_for_title(&boot, cx, &tab, "Synced draft");
    assert_quit_guard(&boot.state, cx, &tab, true, "restored into the pane");
    activate(cx, &other);
    cx.read(|cx| {
        assert!(boot.view.read(cx).mounted_view_for_test(&tab).is_some());
        assert_eq!(
            boot.state.read(cx).tab_visibility_for_test(&tab),
            rv_plugin_api::TabVisibility::Hidden
        );
    });

    sync_draft(&boot.state, cx, &tab, Some((ids[0], "Synced draft")));
    assert_quit_guard(&boot.state, cx, &tab, false, "rejected while hidden");
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.sweep_tab_runtime_for_test(
                std::time::Instant::now() + std::time::Duration::from_secs(301),
                cx,
            );
        });
        assert!(boot.view.read(cx).mounted_view_for_test(&tab).is_none());
    });
    // Remounting must not bring the rejected draft back from the editor's cache.
    activate(cx, &tab);
    wait_for_title(&boot, cx, &tab, "Bravo");
    assert_quit_guard(&boot.state, cx, &tab, false, "remounted");

    // A mounted editor follows the record the same way.
    sync_draft(&boot.state, cx, &tab, Some((ids[1], "Second draft")));
    wait_for_title(&boot, cx, &tab, "Second draft");
    assert_quit_guard(&boot.state, cx, &tab, true, "restored while mounted");
    sync_draft(&boot.state, cx, &tab, Some((ids[0], "Second draft")));
    wait_for_title(&boot, cx, &tab, "Bravo");
    assert_quit_guard(&boot.state, cx, &tab, false, "rejected while mounted");
    assert!(
        cx.update(|cx| boot.state.update(cx, |state, cx| state.request_quit(cx))),
        "quit asked for confirmation with nothing to save"
    );
}

#[gpui_kit::test]
fn genuine_edit_keeps_the_quit_guard_through_replacements_and_restart(cx: &mut TestAppContext) {
    let boot = boot_properties_plugin(cx);
    let ids = seed_tracks(&boot.state, cx);
    let other = "prop-genuine-other".to_owned();
    let tab = seed_workspace_properties_tab(
        &boot,
        cx,
        ids[1..2].to_vec(),
        "prop-genuine-tab",
        Some(&other),
    );
    wait_for_title(&boot, cx, &tab, "Bravo");
    sync_draft(&boot.state, cx, &tab, Some((ids[1], "Peer draft")));
    wait_for_title(&boot, cx, &tab, "Peer draft");
    edit_title(&boot, cx, &tab, "Local edit");
    assert_quit_guard(&boot.state, cx, &tab, true, "mounted");

    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.activate_canvas_tab(&other, cx));
    });
    render(cx, boot.window);
    cx.read(|cx| {
        assert!(boot.view.read(cx).mounted_view_for_test(&tab).is_some());
        assert_eq!(
            boot.state.read(cx).tab_visibility_for_test(&tab),
            rv_plugin_api::TabVisibility::Hidden
        );
    });
    assert_quit_guard(&boot.state, cx, &tab, true, "hidden by switching tabs");

    sync_draft(&boot.state, cx, &tab, None);
    assert_quit_guard(&boot.state, cx, &tab, true, "replaced without the draft");
    sync_draft(&boot.state, cx, &tab, Some((ids[0], "Other track")));
    assert_quit_guard(
        &boot.state,
        cx,
        &tab,
        true,
        "replaced by another track's draft",
    );
    sync_draft(&boot.state, cx, &tab, Some((ids[1], "Peer text")));
    assert_quit_guard(&boot.state, cx, &tab, true, "replaced by a peer's draft");

    // Another writer stores a workspace without the draft; this window adopts it.
    let app = cx.read(|cx| boot.state.read(cx).app().clone());
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.flush_pending_settings_writes(cx));
    });
    let mut stored = app.get_settings().unwrap().workspace;
    stored.tabs.get_mut(&tab).unwrap().state["draft"] = serde_json::Value::Null;
    let next_mode = match stored.resize_mode {
        CanvasResizeMode::FollowNoOverflow => CanvasResizeMode::FixedScroll,
        CanvasResizeMode::FixedScroll => CanvasResizeMode::FollowNoOverflow,
    };
    stored.resize_mode = next_mode;
    app.set_settings(rv_core::SettingsPatch {
        workspace: Some(Some(stored)),
        ..Default::default()
    })
    .unwrap();
    until(cx, |cx| {
        cx.read(|cx| boot.state.read(cx).workspace().resize_mode == next_mode)
    });
    assert_quit_guard(&boot.state, cx, &tab, true, "adopted a stored workspace");
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.flush_pending_settings_writes(cx));
    });
    assert_eq!(
        app.get_settings().unwrap().workspace.tabs[&tab].state["draft"]["fields"]["TITLE"],
        "Local edit",
        "the persisted workspace lost the draft"
    );

    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.activate_canvas_tab(&tab, cx));
    });
    wait_for_title(&boot, cx, &tab, "Local edit");
    assert_quit_guard(&boot.state, cx, &tab, true, "remounted");

    // Restart from what was persisted.
    let tokio = cx.read(|cx| boot.state.read(cx).tokio_handle().clone());
    let (window_task, restarted) = cx.update(|cx| {
        let restarted = cx.new(|cx| WorkbenchState::new(app, tokio, cx));
        let window_task = rv_ui::GpuiShellRuntime::open_main(restarted.clone(), true, cx);
        (window_task, restarted)
    });
    let window =
        rv_ui_kit::test_support::resolve_test_task(cx, window_task).expect("restarted main window");
    assert_quit_guard(&restarted, cx, &tab, true, "restarted");
    sync_draft(&restarted, cx, &tab, None);
    assert_quit_guard(&restarted, cx, &tab, true, "replaced after restart");
    // The stored workspace may have another tab on top.
    cx.update(|cx| {
        restarted.update(cx, |state, cx| state.activate_canvas_tab(&tab, cx));
    });
    let field = format!("track-field-{tab}-TITLE");
    until(cx, |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find(field.clone())
                .is_some_and(|field| field.value() == Some("Local edit"))
        })
        .unwrap()
    });
    assert_quit_guard(&restarted, cx, &tab, true, "restored after restart");
    assert!(!cx.update(|cx| restarted.update(cx, |state, cx| state.request_quit(cx))));
}

fn restore_workbench(cx: &mut TestAppContext, app: Arc<AppService>) -> Entity<WorkbenchState> {
    let (_, tokio) = test_runtime(cx);
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        cx.new(|cx| WorkbenchState::new_with_library_loading(app, tokio, true, cx))
    })
}

fn flush_workspace(cx: &mut TestAppContext, state: &Entity<WorkbenchState>) {
    cx.update(|cx| state.update(cx, WorkbenchState::flush_pending_settings_writes));
}

#[gpui_kit::test]
fn competing_properties_drafts_stop_advancing_settings_revisions(
    cx: &mut TestAppContext,
    peer_cx: &mut TestAppContext,
) {
    let boot = boot_with(
        cx,
        BootOptions {
            start_bridges: false,
            ..Default::default()
        },
    );
    let ids = seed_tracks(&boot.state, cx);
    let tab = seed_workspace_properties_tab(&boot, cx, ids[1..2].to_vec(), "prop-competing", None);
    wait_for_title(&boot, cx, &tab, "Bravo");
    flush_workspace(cx, &boot.state);

    let app = cx.read(|cx| Arc::clone(boot.state.read(cx).app()));
    let peer = restore_workbench(peer_cx, Arc::clone(&app));
    let (peer_window, peer_pane) = open_pane::<SingleView>(peer_cx, &peer, &tab);
    wait_for_element(peer_cx, peer_window, format!("track-field-{tab}-TITLE"));
    edit_title(&boot, cx, &tab, "First writer");
    peer_cx.update(|cx| {
        peer_pane.update(cx, |pane, cx| {
            pane.set_field("TITLE", "Second writer".into(), cx)
        });
    });
    flush_workspace(cx, &boot.state);
    flush_workspace(peer_cx, &peer);
    let competing = app.settings_snapshot().unwrap();
    assert_eq!(
        competing.settings.workspace.tabs[&tab].state["draft"]["fields"]["TITLE"],
        "Second writer"
    );

    cx.update(|cx| boot.state.update(cx, WorkbenchState::start_bridges));
    until(cx, |cx| {
        cx.read(|cx| boot.state.read(cx).workspace_persist_pending())
    });
    flush_workspace(cx, &boot.state);
    let merged = app.settings_snapshot().unwrap();
    assert_eq!(merged.revision, competing.revision + 1);

    peer_cx.update(|cx| peer.update(cx, WorkbenchState::start_bridges));
    until(peer_cx, |cx| {
        cx.read(|cx| {
            let peer = peer.read(cx);
            peer.workspace() == &merged.settings.workspace || peer.workspace_persist_pending()
        })
    });
    for (writer, writer_cx) in [(&peer, &mut *peer_cx), (&boot.state, &mut *cx)] {
        writer_cx.update(|cx| {
            writer.update(cx, |state, cx| {
                state.apply_synced_workspace(merged.settings.workspace.clone(), "peer-window", cx);
            });
        });
        flush_workspace(writer_cx, writer);
        assert_eq!(
            app.settings_snapshot().unwrap().revision,
            merged.revision,
            "adopting the exchanged snapshot started another settings write"
        );
    }
    let stored = &merged.settings.workspace.tabs[&tab].state["draft"];
    let mut titles = [
        stored["fields"]["TITLE"].as_str(),
        stored["alternatives"][0]["fields"]["TITLE"].as_str(),
    ];
    titles.sort_unstable();
    assert_eq!(titles, [Some("First writer"), Some("Second writer")]);

    let peer_field = format!("track-field-{tab}-TITLE");
    wait_for_element(peer_cx, peer_window, peer_field.clone());
    peer_cx
        .update_window(peer_window, |_, window, _| {
            assert_eq!(window.find(peer_field).value(), Some("Second writer"));
        })
        .unwrap();
    wait_for_title(&boot, cx, &tab, "First writer");
    cx.update_window(boot.window, |_, window, cx| {
        assert_eq!(
            window.find("properties-dirty-badge").label(),
            Some("Multiple drafts")
        );
        window.click(format!("track-reset-{tab}"), cx);
    })
    .unwrap();
    wait_for_title(&boot, cx, &tab, "Second writer");
    assert_quit_guard(
        &boot.state,
        cx,
        &tab,
        true,
        "reset advanced to the other draft",
    );
}

#[gpui_kit::test]
fn cold_properties_restore_accepts_peer_discard(
    cx: &mut TestAppContext,
    cold_cx: &mut TestAppContext,
) {
    let boot = boot_properties_plugin(cx);
    let ids = seed_tracks(&boot.state, cx);
    let tab =
        seed_workspace_properties_tab(&boot, cx, ids[1..2].to_vec(), "prop-cold-restore", None);
    edit_title(&boot, cx, &tab, "Previous writer's draft");
    flush_workspace(cx, &boot.state);

    let app = cx.read(|cx| Arc::clone(boot.state.read(cx).app()));
    let authored = app.settings_snapshot().unwrap();
    let cold = restore_workbench(cold_cx, Arc::clone(&app));
    let (window, _) = open_pane::<SingleView>(cold_cx, &cold, &tab);
    let field = format!("track-field-{tab}-TITLE");
    wait_for_element(cold_cx, window, field.clone());
    cold_cx
        .update_window(window, |_, window, _| {
            assert_eq!(
                window.find(field.clone()).value(),
                Some("Previous writer's draft")
            );
        })
        .unwrap();
    assert_quit_guard(
        &cold,
        cold_cx,
        &tab,
        true,
        "restored another writer's draft",
    );
    flush_workspace(cold_cx, &cold);
    assert_eq!(app.settings_snapshot().unwrap().revision, authored.revision);
    let mut workspace = authored.settings.workspace;
    workspace.tabs.get_mut(&tab).unwrap().state["draft"] = serde_json::Value::Null;
    let discarded = app
        .set_settings(rv_core::SettingsPatch {
            workspace: Some(Some(workspace.clone())),
            ..Default::default()
        })
        .unwrap();
    cold_cx.update(|cx| {
        cold.update(cx, |state, cx| {
            state.apply_synced_workspace(workspace, "peer-window", cx)
        });
    });
    assert_quit_guard(
        &cold,
        cold_cx,
        &tab,
        false,
        "peer discarded the restored draft",
    );
    wait_for_element(cold_cx, window, field.clone());
    cold_cx
        .update_window(window, |_, window, _| {
            assert_eq!(window.find(field).value(), Some("Bravo"));
        })
        .unwrap();
    flush_workspace(cold_cx, &cold);
    assert_eq!(
        app.settings_snapshot().unwrap().revision,
        discarded.revision
    );
}

fn replace_draft_during_save(cx: &mut TestAppContext, replacement: Option<&str>) {
    let boot = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().expect("fixture directory");
    let source = dir.path().join("save-race.wav");
    write_wav(&source);
    import(cx, &boot.state, vec![source.display().to_string()]);
    let ids = track_ids(cx, &boot.state);
    let track_id = ids[0];
    let tab = seed_workspace_properties_tab(&boot, cx, ids, "prop-replace-save", None);
    wait_for_element(cx, boot.window, format!("track-field-{tab}-TITLE"));
    let baseline = title_in_editor(&boot, cx, &tab);
    sync_draft(&boot.state, cx, &tab, Some((track_id, "Submitted draft")));
    wait_for_title(&boot, cx, &tab, "Submitted draft");

    let (app, tokio, pane) = cx.read(|cx| {
        let state = boot.state.read(cx);
        (
            Arc::clone(state.app()),
            state.tokio_handle().clone(),
            boot.view
                .read(cx)
                .mounted_view_for_test(&tab)
                .expect("mounted Properties pane")
                .downcast::<SingleView>()
                .expect("single-track editor"),
        )
    });
    let detail = || {
        app.get_tracks(&TrackIdsParams {
            ids: vec![track_id],
        })
        .expect("read imported track")
        .pop()
        .expect("imported track detail")
    };
    let lock = tokio.block_on(GLOBAL_WRITE_GATE.acquire_paths([PathBuf::from(detail().row.path)]));
    cx.update(|cx| pane.update(cx, SingleView::save));
    assert!(cx.read(|cx| pane.read(cx).save_pending(cx)));
    sync_draft(
        &boot.state,
        cx,
        &tab,
        replacement.map(|title| (track_id, title)),
    );
    if replacement.is_none() {
        std::fs::remove_file(source).expect("remove the fixture before releasing the write gate");
    }
    drop(lock);
    until(cx, |cx| {
        cx.read(|cx| boot.state.read(cx).quit_guard_state(cx).active_long_tasks == 0)
    });

    if let Some(title) = replacement {
        assert_eq!(detail().row.title.as_deref(), Some("Submitted draft"));
        assert_quit_guard(
            &boot.state,
            cx,
            &tab,
            true,
            "successful Save left the newer draft",
        );
        wait_for_title(&boot, cx, &tab, title);
        flush_workspace(cx, &boot.state);
        assert_eq!(
            app.get_settings()
                .expect("read the stored workspace")
                .workspace
                .tabs[&tab]
                .state["draft"]["fields"]["TITLE"],
            title
        );
    } else {
        cx.read(|cx| {
            let state = boot.state.read(cx);
            assert!(
                state
                    .toasts()
                    .iter()
                    .any(|toast| toast.message == state.t("inspector.status.saveFailed"))
            );
        });
        assert_quit_guard(
            &boot.state,
            cx,
            &tab,
            false,
            "failed Save after peer discard",
        );
        wait_for_element(cx, boot.window, format!("track-field-{tab}-TITLE"));
        assert_eq!(
            title_in_editor(&boot, cx, &tab),
            baseline,
            "the pane kept a discarded edit with no quit guard"
        );
    }
}

#[gpui_kit::test]
fn successful_save_keeps_the_replacement_properties_draft(cx: &mut TestAppContext) {
    replace_draft_during_save(cx, Some("Replacement draft"));
}

#[gpui_kit::test]
fn failed_save_after_peer_discard_leaves_no_unguarded_properties_edit(cx: &mut TestAppContext) {
    replace_draft_during_save(cx, None);
}

#[gpui_kit::test]
fn single_properties_uncached_track_title_backfills_asynchronously(cx: &mut TestAppContext) {
    let boot = boot_properties_plugin(cx);
    let track_id = cx.read(|cx| {
        let track = sample_track(77, "Off-Page Properties Title");
        let key = track.track_key.clone();
        let repo = boot.state.read(cx).app().repo();
        let ids = repo.upsert_tracks(&[track]).expect("insert uncached track");
        ids.track_ids_by_key[&key]
    });
    assert!(cx.read(|cx| boot.state.read(cx).track_by_id(track_id).is_none()));

    open_properties_command(&boot, cx, &[track_id], "edit");
    let tab = active_properties_tab(&boot, cx).id;
    let (tool_win, _) = open_pane::<SingleView>(cx, &boot.state, &tab);
    assert_eq!(
        cx.read(|cx| boot
            .state
            .read(cx)
            .find_tab_record_for_test(&tab)
            .unwrap()
            .title
            .clone()),
        None,
        "uncached track opens with title=None instead of blocking the UI thread"
    );

    until(cx, |cx| {
        render(cx, tool_win);
        cx.read(|cx| {
            boot.state
                .read(cx)
                .find_tab_record_for_test(&tab)
                .unwrap()
                .title
                .as_deref()
                == Some("Off-Page Properties Title")
        })
    });
}

#[gpui_kit::test]
fn properties_atomic_write_commits_disk_sqlite_and_undo_after_tab_close(cx: &mut TestAppContext) {
    let boot = boot_properties_plugin(cx);
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("held-save.wav");
    write_wav(&source);
    import(cx, &boot.state, vec![source.display().to_string()]);
    let [track] = track_ids(cx, &boot.state).try_into().unwrap();
    open_properties_command(&boot, cx, &[track], "edit");
    let tab = active_properties_tab(&boot, cx).id;
    let (tool_win, _) = open_pane::<SingleView>(cx, &boot.state, &tab);
    wait_for_element(cx, tool_win, format!("track-field-{tab}-TITLE"));
    let (app, runtime) = cx.read(|cx| {
        let state = boot.state.read(cx);
        (state.app().clone(), state.tokio_handle().clone())
    });
    let detail = || {
        app.get_tracks(&TrackIdsParams { ids: vec![track] })
            .unwrap()
            .remove(0)
    };
    let original = detail();
    let bytes = std::fs::read(&source).unwrap();
    let lock =
        runtime.block_on(GLOBAL_WRITE_GATE.acquire_paths([PathBuf::from(&original.row.path)]));
    edit_title_in(tool_win, cx, &boot.state, &tab, "Saved after close");
    cx.update_window(tool_win, |_, window, cx| {
        window.click(format!("track-save-{tab}"), cx);
    })
    .unwrap();
    cx.dispatch_action(tool_win, rv_ui::actions::CloseWindow);
    render(cx, tool_win);
    cx.update_window(tool_win, |_, window, cx| {
        window.click("tool-window-discard-confirm", cx);
        let state = boot.state.read(cx);
        assert!(state.find_tab_record_for_test(&tab).is_none());
        assert_eq!(state.quit_guard_state(cx).active_long_tasks, 1);
        assert!(state.last_edit_batch_id().is_none());
    })
    .unwrap();
    assert!(app.quit_guard().is_active());
    assert_eq!(detail().row.title, original.row.title);
    assert_eq!(std::fs::read(&source).unwrap(), bytes);
    drop(lock);

    until(cx, |cx| {
        cx.read(|cx| boot.state.read(cx).quit_guard_state(cx).active_long_tasks == 0)
    });
    assert!(!app.quit_guard().is_active());
    assert_eq!(detail().row.title.as_deref(), Some("Saved after close"));
    let disk = std::fs::read(&source).unwrap();
    assert!(
        disk.windows(b"Saved after close".len())
            .any(|part| part == b"Saved after close")
    );
    let batch_id = cx.read(|cx| boot.state.read(cx).last_edit_batch_id().unwrap());
    let params = rv_core::UndoBatchParams { batch_id };
    let diff = app.batch_diff(&params).unwrap();
    assert_eq!(diff.items.len(), 1);
    assert_eq!(diff.items[0].track_id, track);
    runtime.block_on(app.undo_batch(&params)).unwrap();
    assert_eq!(detail().row.title, original.row.title);
    let disk = std::fs::read(&source).unwrap();
    assert!(
        !disk
            .windows(b"Saved after close".len())
            .any(|part| part == b"Saved after close")
    );
}

#[gpui_kit::test]
fn properties_single_or_multi_dedups_permuted_tracks_and_keeps_dirty_batch_draft(
    cx: &mut TestAppContext,
) {
    let module = rv_plugin_properties::module();
    assert_eq!(module.entries().len(), 1);
    let manifest = module.entries()[0].manifest();
    assert_eq!(
        manifest.selection,
        rv_plugin_api::SelectionScope::SingleOrMulti
    );
    assert!(manifest.launcher.is_none());

    let boot = boot_properties_plugin(cx);
    let ids = seed_tracks(&boot.state, cx);
    let (a, b, c) = (ids[0].min(ids[1]), ids[0].max(ids[1]), ids[2]);

    cx.update_window(boot.window, |_, window, cx| {
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("palette-add-properties").is_none(),
            "properties is a ToolWindow without launcher and must stay absent from Add Block"
        );
        window.press("escape", cx);
        window.click("titlebar-finish-editing", cx);
    })
    .expect("workbench");

    // SingleOrMulti keeps "properties" visible in both single-select and multi-select menus.
    wait_for_element(cx, boot.window, format!("track-row-{c}"));
    wait_for_element(cx, boot.window, format!("track-row-{a}"));
    cx.update_window(boot.window, |_, window, cx| {
        for selection in [vec![c], vec![a, b]] {
            let row_id = selection[0];
            boot.state
                .update(cx, |state, cx| state.select_tracks(selection, cx));
            window.render_frame(cx);
            window.right_click(format!("track-row-{row_id}"), cx);
            window.render_frame(cx);
            assert!(window.find("ctx-plugin-properties-view").visible());
            assert!(window.find("ctx-plugin-properties-edit").visible());
            window.press("escape", cx);
            window.render_frame(cx);
        }
    })
    .expect("workbench");

    // 1 track opens SingleView ToolWindow with canonical run_id "tracks:<id>".
    open_properties_command(&boot, cx, &[c], "view");
    let single_tab = properties_tab_for_ids(&boot, cx, &[c]);
    assert_eq!(single_tab.run_id, format!("tracks:{c}"));
    let (single_win, _single_pane) = open_pane::<SingleView>(cx, &boot.state, &single_tab.id);
    wait_for_element(
        cx,
        single_win,
        format!("track-properties-pane-{}", single_tab.id),
    );

    // >=2 tracks with permutations and duplicates opens BatchView ToolWindow with canonical "tracks:a,b".
    open_properties_command(&boot, cx, &[b, -1, a, b], "view");
    let batch_tab = properties_tab_for_ids(&boot, cx, &[a, b]);
    assert_eq!(batch_tab.run_id, format!("tracks:{a},{b}"));
    assert_eq!(properties_tabs(&boot, cx).len(), 2);
    let (batch_win, batch_pane) = open_pane::<BatchView>(cx, &boot.state, &batch_tab.id);
    let batch_field = format!("track-field-{}-TITLE", batch_tab.id);
    wait_for_element(
        cx,
        batch_win,
        format!("track-properties-pane-{}", batch_tab.id),
    );

    // Reopening with [a, b] in Edit mode focuses and reuses the exact same "tracks:a,b" ToolWindow.
    open_properties_command(&boot, cx, &[a, b], "edit");
    let reopened = properties_tab_for_ids(&boot, cx, &[a, b]);
    assert_eq!(reopened.id, batch_tab.id);
    assert_eq!(reopened.run_id, format!("tracks:{a},{b}"));
    assert_eq!(reopened.state["mode"], "edit");
    assert_eq!(properties_tabs(&boot, cx).len(), 2);
    render(cx, batch_win);
    wait_for_element(cx, batch_win, batch_field.clone());

    // Dirty batch Edit draft is preserved when reopened with "view" (Review Focus #4).
    cx.update(|cx| {
        batch_pane.update(cx, |pane, cx| {
            pane.set_field_text("TITLE", "Dirty batch draft".into(), cx);
        });
        assert!(boot.state.read(cx).tab_dirty_for_test(&batch_tab.id, cx));
    });
    open_properties_command(&boot, cx, &[b, a, b], "view");
    let preserved = properties_tab_for_ids(&boot, cx, &[a, b]);
    assert_eq!(preserved.id, batch_tab.id);
    assert_eq!(preserved.state["mode"], "edit");
    assert_eq!(properties_tabs(&boot, cx).len(), 2);
    cx.update_window(batch_win, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(batch_field).value(), Some("Dirty batch draft"));
    })
    .expect("workbench");
}
