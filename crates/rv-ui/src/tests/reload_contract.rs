//! Reload, debounce, selection, and settings-write contracts of the workbench state.
//!
//! Bridges stay off in these tests so the only event consumer is the write completion itself;
//! `drain_pending_events` afterwards stands in for the bridge wake that follows each write.

use super::*;

fn reloads(cx: &mut TestAppContext, state: &Entity<WorkbenchState>) -> usize {
    cx.update(|cx| state.read(cx).track_reloads_started_for_test())
}

/// Runs `write`, lets it land, then replays the bridge wake; exactly one reload must follow.
fn assert_one_reload(
    cx: &mut TestAppContext,
    state: &Entity<WorkbenchState>,
    name: &str,
    write: impl FnOnce(&mut WorkbenchState, &mut gpui_kit::Context<WorkbenchState>),
) {
    let before = reloads(cx, state);
    cx.update(|cx| state.update(cx, write));
    assert_eq!(
        reloads(cx, state),
        before,
        "{name}: nothing reloads before the write lands"
    );
    cx.run_until_parked();
    assert_eq!(
        reloads(cx, state),
        before + 1,
        "{name}: one reload per write"
    );
    cx.update(|cx| state.update(cx, |state, cx| state.drain_pending_events(cx)));
    cx.run_until_parked();
    assert_eq!(
        reloads(cx, state),
        before + 1,
        "{name}: the write's own LibraryChanged echo is not reloaded again"
    );
    cx.update(|cx| assert_eq!(state.read(cx).library_writes_in_flight(), 0));
}

#[gpui_kit::test]
fn worklist_writes_reload_once_and_consume_their_own_echo(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let ids = seed_tracks(&state, cx);
    let (home, other, app) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let home = state.active_worklist_id().unwrap();
            let other = state
                .create_worklist_now(Some("Other".into()), None, cx)
                .unwrap()
                .id;
            state.select_worklist(home, cx);
            (home, other, state.app().clone())
        })
    });
    cx.update(|cx| state.update(cx, |state, cx| state.drain_pending_events(cx)));
    cx.run_until_parked();

    assert_one_reload(cx, &state, "add", |state, cx| {
        assert!(state.add_tracks_to_worklist(other, vec![ids[0]], cx));
    });
    assert_one_reload(cx, &state, "move", |state, cx| {
        assert!(state.move_tracks_between_worklists(home, other, vec![ids[1]], cx));
    });
    assert_one_reload(cx, &state, "remove", |state, cx| {
        state.remove_tracks_from_worklist(other, vec![ids[0]], cx);
    });
    let reversed = app
        .worklist_track_ids_blocking(home)
        .unwrap()
        .into_iter()
        .rev()
        .collect::<Vec<_>>();
    assert_one_reload(cx, &state, "exact reorder", |state, cx| {
        state.reorder_worklist_tracks(home, reversed.clone(), cx);
    });
    assert_eq!(app.worklist_track_ids_blocking(home).unwrap(), reversed);
    let visible = app.worklist_track_ids_blocking(home).unwrap();
    // A reorder that changes nothing emits no event and so reloads nothing.
    let before = reloads(cx, &state);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.reorder_worklist_tracks(home, visible.clone(), cx);
        })
    });
    cx.run_until_parked();
    assert_eq!(reloads(cx, &state), before);
}

/// Worklist CRUD runs off the GPUI thread like every other library write (decision 21):
/// nothing is stored when the call returns, the landed write reloads once, and its own echo
/// is drained rather than reloaded again.
#[gpui_kit::test]
fn worklist_crud_runs_off_the_gpui_thread_and_reloads_once(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let ids = seed_tracks(&state, cx);
    let (home, app) = cx.update(|cx| {
        let state = state.read(cx);
        (state.active_worklist_id().unwrap(), state.app().clone())
    });
    let names = |app: &rv_app::AppService| {
        app.list_worklists()
            .unwrap()
            .into_iter()
            .map(|list| list.name)
            .collect::<Vec<_>>()
    };

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.create_worklist(Some("Crate".into()), None, cx)
        })
    });
    assert!(
        !names(&app).contains(&"Crate".to_owned()),
        "create does not write on the GPUI thread"
    );
    cx.run_until_parked();
    let created = cx.update(|cx| {
        let state = state.read(cx);
        let created = state
            .worklists()
            .iter()
            .find(|list| list.name == "Crate")
            .expect("created worklist installed")
            .id;
        assert_eq!(state.active_worklist_id(), Some(created), "switches to it");
        created
    });
    cx.update(|cx| state.update(cx, |state, cx| state.drain_pending_events(cx)));
    cx.update(|cx| state.update(cx, |state, cx| state.select_worklist(home, cx)));
    cx.run_until_parked();

    assert_one_reload(cx, &state, "rename", |state, cx| {
        state.rename_worklist(created, "Renamed crate".into(), cx);
    });
    assert!(names(&app).contains(&"Renamed crate".to_owned()));
    assert_one_reload(cx, &state, "duplicate", |state, cx| {
        state.duplicate_worklist(home, "Home copy".into(), cx);
    });
    let copy = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    assert_ne!(copy, home, "the copy becomes active");
    assert_eq!(
        app.worklist_track_ids_blocking(copy).unwrap().len(),
        ids.len()
    );
    let reversed = cx.update(|cx| {
        state
            .read(cx)
            .worklists()
            .iter()
            .rev()
            .map(|list| list.id)
            .collect::<Vec<_>>()
    });
    assert_one_reload(cx, &state, "reorder worklists", |state, cx| {
        state.reorder_worklists(reversed.clone(), cx);
        let shown = state
            .worklists()
            .iter()
            .map(|list| list.id)
            .collect::<Vec<_>>();
        assert_eq!(shown, reversed, "the new order shows at once");
    });
    assert_eq!(
        app.list_worklists()
            .unwrap()
            .into_iter()
            .map(|list| list.id)
            .collect::<Vec<_>>(),
        reversed
    );
    assert_one_reload(cx, &state, "clear", |state, cx| {
        state.clear_worklist(copy, cx);
    });
    assert!(app.worklist_track_ids_blocking(copy).unwrap().is_empty());
    assert_one_reload(cx, &state, "delete", |state, cx| {
        state.delete_worklist(copy, cx);
    });
    cx.update(|cx| {
        let state = state.read(cx);
        assert!(state.worklists().iter().all(|list| list.id != copy));
        assert_ne!(
            state.active_worklist_id(),
            Some(copy),
            "falls back to another list"
        );
    });
}

#[gpui_kit::test]
fn settings_writes_apply_once_and_workspace_persists_after_a_pause(cx: &mut TestAppContext) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    cx.update(|cx| {
        state.update(cx, |state, _| {
            state.enable_debounced_workspace_persist_for_test()
        })
    });
    let applies =
        |cx: &mut TestAppContext| cx.update(|cx| state.read(cx).appearance_applies_for_test());
    let (theme_before, menu_before) = applies(cx);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_theme(rv_core::ThemePreference::Dark, cx);
            state.drain_pending_events(cx);
        })
    });
    cx.run_until_parked();
    assert_eq!(
        applies(cx),
        (theme_before + 1, menu_before + 1),
        "a theme write re-themes and rebuilds the menu once, echo included"
    );
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_column_width(ColumnId::Title, 300, cx);
            state.drain_pending_events(cx);
        })
    });
    cx.run_until_parked();
    assert_eq!(
        applies(cx),
        (theme_before + 1, menu_before + 1),
        "a column width changes neither the theme nor the menu"
    );

    let (app, stored_mode) = cx.update(|cx| {
        let state = state.read(cx);
        (state.app().clone(), state.workspace().resize_mode)
    });
    cx.update(|cx| state.update(cx, |state, cx| state.set_editing_layout(true, cx)));
    let (theme_editing, menu_editing) = applies(cx);
    for _ in 0..3 {
        cx.update(|cx| state.update(cx, |state, cx| state.toggle_canvas_resize_mode(cx)));
    }
    cx.update(|cx| {
        let state = state.read(cx);
        assert_ne!(state.workspace().resize_mode, stored_mode);
        assert!(state.workspace_persist_pending());
    });
    assert_eq!(
        app.get_settings().unwrap().workspace.resize_mode,
        stored_mode,
        "canvas changes are not written on the GPUI thread one by one"
    );
    cx.executor()
        .advance_clock(crate::state::WORKSPACE_PERSIST_DEBOUNCE);
    cx.run_until_parked();
    cx.update(|cx| assert!(!state.read(cx).workspace_persist_pending()));
    assert_ne!(
        app.get_settings().unwrap().workspace.resize_mode,
        stored_mode
    );
    assert_eq!(applies(cx), (theme_editing, menu_editing));
}

/// Production modules reach SQLite only through `AppService` methods: no raw connections,
/// transactions, or SQL text. Test modules (and trailing `#[cfg(test)]` sections) may seed
/// fixtures directly.
#[test]
fn production_sources_never_touch_sqlite_directly() {
    fn visit(dir: &std::path::Path, files: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name == "tests") {
                    continue;
                }
                visit(&path, files);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    visit(&root, &mut files);
    let forbidden = [
        ".db()",
        "with_conn(",
        "with_transaction(",
        "rusqlite",
        "\"SELECT ",
        "\"UPDATE ",
        "\"DELETE FROM",
        "\"INSERT ",
    ];
    let mut offenders = Vec::new();
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy();
        if name.ends_with("tests.rs") || name == "test_support.rs" || name == "fixtures.rs" {
            continue;
        }
        // `.gitattributes` checks `*.rs` out with LF everywhere, so the `\n` markers below match.
        let source = std::fs::read_to_string(&path).unwrap();
        let production = source
            .split("\n#[cfg(test)]\nmod ")
            .next()
            .unwrap()
            .split("\n#[cfg(test)]\n#[tokio::test]")
            .next()
            .unwrap();
        for needle in forbidden {
            if production.contains(needle) {
                offenders.push(format!("{}: {needle}", path.display()));
            }
        }
    }
    assert!(offenders.is_empty(), "direct SQLite access: {offenders:#?}");
}
