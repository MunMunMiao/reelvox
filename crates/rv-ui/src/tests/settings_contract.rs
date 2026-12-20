//! Settings and workspace writes: shown locally first, written off the GPUI thread by one
//! writer, and reconciled by settings revision rather than by guessing at echoes.
//!
//! Bridges stay off, so a test decides when queued backend events are drained.

use super::*;
use rv_core::{SettingsChangedPayload, SettingsKey, ThemePreference};

fn refreshes(cx: &mut TestAppContext, state: &Entity<WorkbenchState>) -> usize {
    cx.update(|cx| state.read(cx).settings_refreshes_started_for_test())
}

fn settings_changed(keys: Vec<SettingsKey>, revision: u64) -> BackendEvent {
    BackendEvent::SettingsChanged(SettingsChangedPayload { keys, revision })
}

fn boot_debounced(cx: &mut TestAppContext) -> (Entity<WorkbenchState>, Arc<rv_app::AppService>) {
    let Boot { state, .. } = boot_with(cx, BootOptions::NO_BRIDGES);
    let app = cx.update(|cx| {
        state.update(cx, |state, _| {
            state.enable_debounced_workspace_persist_for_test();
            state.app().clone()
        })
    });
    (state, app)
}

#[gpui_kit::test]
fn own_settings_writes_never_trigger_a_reread(cx: &mut TestAppContext) {
    let (state, app) = boot_debounced(cx);
    let stored = app.get_settings().unwrap().theme;
    let target = if stored == ThemePreference::Dark {
        ThemePreference::Light
    } else {
        ThemePreference::Dark
    };
    let next = app.settings_snapshot().unwrap().revision + 1;
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_theme(target, cx);
            assert_eq!(state.settings().theme, target, "shown before it is written");
            // The write's echo can reach the state before the write's own completion does.
            state
                .apply_backend_event_for_test(settings_changed(vec![SettingsKey::Theme], next), cx);
        })
    });
    assert_eq!(
        app.get_settings().unwrap().theme,
        stored,
        "nothing is written on the GPUI thread"
    );
    cx.run_until_parked();
    assert_eq!(app.get_settings().unwrap().theme, target);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert_eq!(state.settings_revision_for_test(), next);
            // The real echo, queued by the write, is at the applied revision.
            state.drain_pending_events(cx);
            state.set_column_width(ColumnId::Title, 280, cx);
        })
    });
    cx.run_until_parked();
    cx.update(|cx| state.update(cx, |state, cx| state.drain_pending_events(cx)));
    cx.run_until_parked();
    assert_eq!(refreshes(cx, &state), 0, "an own write is never re-read");
    cx.update(|cx| {
        let state = state.read(cx);
        assert_eq!(state.settings().theme, target);
        assert_eq!(state.column_widths().get("title"), Some(&280));
        assert_eq!(state.settings_revision_for_test(), next + 1);
    });
}

#[gpui_kit::test]
fn another_writers_settings_change_is_applied_once(cx: &mut TestAppContext) {
    let (state, app) = boot_debounced(cx);
    let applies =
        |cx: &mut TestAppContext| cx.update(|cx| state.read(cx).appearance_applies_for_test());
    let (themes_before, _) = applies(cx);
    let written = app
        .set_settings(SettingsPatch {
            theme: Some(Some(ThemePreference::Dark)),
            ..SettingsPatch::default()
        })
        .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.drain_pending_events(cx);
            // The same change reported again while the re-read runs starts no second one.
            state.apply_backend_event_for_test(
                settings_changed(vec![SettingsKey::Theme], written.revision),
                cx,
            );
        })
    });
    assert_eq!(refreshes(cx, &state), 1);
    cx.run_until_parked();
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert_eq!(state.settings().theme, ThemePreference::Dark);
            assert_eq!(state.settings_revision_for_test(), written.revision);
            state.apply_backend_event_for_test(
                settings_changed(vec![SettingsKey::Theme], written.revision),
                cx,
            );
        })
    });
    cx.run_until_parked();
    assert_eq!(
        refreshes(cx, &state),
        1,
        "an applied revision is not re-read"
    );
    assert_eq!(applies(cx).0, themes_before + 1, "re-themed exactly once");
}

#[gpui_kit::test]
fn an_older_settings_read_finishing_after_a_newer_write_is_discarded(cx: &mut TestAppContext) {
    let (state, app) = boot_debounced(cx);
    let (release, gate) = futures::channel::oneshot::channel();
    cx.update(|cx| state.update(cx, |state, _| state.gate_settings_refresh_for_test(gate)));
    let other = app
        .set_settings(SettingsPatch {
            theme: Some(Some(ThemePreference::Light)),
            ..SettingsPatch::default()
        })
        .unwrap();
    cx.update(|cx| state.update(cx, |state, cx| state.drain_pending_events(cx)));
    // The re-read has read `other` and is held before applying it.
    cx.run_until_parked();
    assert_eq!(refreshes(cx, &state), 1);
    cx.update(|cx| state.update(cx, |state, cx| state.set_theme(ThemePreference::Dark, cx)));
    cx.run_until_parked();
    let newer = cx.update(|cx| state.read(cx).settings_revision_for_test());
    assert!(newer > other.revision);
    release.send(()).unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let state = state.read(cx);
        assert_eq!(
            state.settings().theme,
            ThemePreference::Dark,
            "not regressed"
        );
        assert_eq!(state.settings_revision_for_test(), newer);
    });
    assert_eq!(app.get_settings().unwrap().theme, ThemePreference::Dark);
}

#[gpui_kit::test]
fn a_failed_settings_write_rolls_back_and_toasts(cx: &mut TestAppContext) {
    let (state, app) = boot_debounced(cx);
    let before = cx.update(|cx| state.read(cx).settings().library.clone());
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            // Out of the service's 1..=1000 range: shown, then rejected.
            state.set_column_weight(ColumnId::Title, 5_000, cx);
            assert_eq!(state.column_weights().get("title"), Some(&5_000));
            // A later write queued behind it still lands.
            state.set_theme(ThemePreference::Dark, cx);
        })
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let state = state.read(cx);
        assert_eq!(state.settings().library, before, "rolled back");
        assert_eq!(state.settings().theme, ThemePreference::Dark);
        assert!(
            state.toasts().iter().any(
                |toast| toast.tone == ToastTone::Err && toast.message.contains("columnWeights")
            ),
            "{:?}",
            state.toasts()
        );
    });
    let stored = app.get_settings().unwrap();
    assert_eq!(stored.library, before);
    assert_eq!(stored.theme, ThemePreference::Dark);
}

/// The old race: a window-bounds save wrote the stored workspace directly and then installed
/// it, dropping a canvas workspace change still waiting for its debounce.
#[gpui_kit::test]
fn window_bounds_and_a_pending_workspace_change_both_persist(cx: &mut TestAppContext) {
    let (state, app) = boot_debounced(cx);
    let stored_mode = app.get_settings().unwrap().workspace.resize_mode;
    let bounds = rv_core::WindowBounds {
        x: 40,
        y: 50,
        width: 1100,
        height: 700,
    };
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            state.toggle_canvas_resize_mode(cx);
            state.set_editing_layout(false, cx);
            state.set_main_window_bounds(bounds.clone(), cx);
            let workspace = state.workspace();
            assert_ne!(workspace.resize_mode, stored_mode);
            assert_eq!(workspace.main_window_bounds.as_ref(), Some(&bounds));
            assert!(state.workspace_persist_pending());
        })
    });
    let stored = app.get_settings().unwrap().workspace;
    assert_eq!(
        stored.resize_mode, stored_mode,
        "no write on the GPUI thread"
    );
    assert_ne!(stored.main_window_bounds.as_ref(), Some(&bounds));

    cx.executor()
        .advance_clock(crate::state::WORKSPACE_PERSIST_DEBOUNCE);
    cx.run_until_parked();
    cx.update(|cx| state.update(cx, |state, cx| state.drain_pending_events(cx)));
    cx.run_until_parked();
    let stored = app.get_settings().unwrap().workspace;
    assert_ne!(
        stored.resize_mode, stored_mode,
        "the canvas change survives"
    );
    assert_eq!(
        stored.main_window_bounds.as_ref(),
        Some(&bounds),
        "so do the bounds"
    );
    cx.update(|cx| {
        let state = state.read(cx);
        assert!(!state.workspace_persist_pending());
        assert_ne!(state.workspace().resize_mode, stored_mode);
        assert_eq!(state.workspace().main_window_bounds.as_ref(), Some(&bounds));
    });
    assert_eq!(refreshes(cx, &state), 0);
}

/// Quit cannot wait for a debounce or a background write: the flush writes what is queued,
/// what is running, and the pending workspace, and the late completion changes nothing.
#[gpui_kit::test]
fn the_quit_flush_writes_every_pending_settings_write(cx: &mut TestAppContext) {
    let (state, app) = boot_debounced(cx);
    let stored = app.get_settings().unwrap();
    let bounds = rv_core::WindowBounds {
        x: 10,
        y: 20,
        width: 900,
        height: 640,
    };
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_theme(ThemePreference::Light, cx);
            state.set_locale(rv_core::Locale::Ja, cx);
            state.set_editing_layout(true, cx);
            state.toggle_canvas_resize_mode(cx);
            state.set_editing_layout(false, cx);
            state.set_main_window_bounds(bounds.clone(), cx);
            state.flush_pending_settings_writes(cx);
            assert!(!state.workspace_persist_pending());
        })
    });
    let flushed = app.get_settings().unwrap();
    assert_eq!(flushed.theme, ThemePreference::Light);
    assert_eq!(flushed.locale, rv_core::Locale::Ja);
    assert_ne!(flushed.workspace.resize_mode, stored.workspace.resize_mode);
    assert_eq!(flushed.workspace.main_window_bounds.as_ref(), Some(&bounds));
    let revision = app.settings_snapshot().unwrap().revision;
    cx.executor()
        .advance_clock(crate::state::WORKSPACE_PERSIST_DEBOUNCE);
    cx.run_until_parked();
    assert_eq!(
        app.settings_snapshot().unwrap().revision,
        revision,
        "the superseded background write did not write again"
    );
    cx.update(|cx| {
        let state = state.read(cx);
        assert_eq!(state.settings().theme, ThemePreference::Light);
        assert_eq!(state.settings().locale, rv_core::Locale::Ja);
        assert_eq!(state.settings_revision_for_test(), revision);
    });
    assert_eq!(refreshes(cx, &state), 0);
}

/// During the first-launch Welcome walkthrough (`!has_persisted_workspace`), window-geometry
/// updates stay local without writing an incomplete workspace, and persist cleanly once the
/// initial workspace is committed.
#[gpui_kit::test]
fn first_launch_welcome_window_bounds_stay_local_until_workspace_commits(cx: &mut TestAppContext) {
    let Boot { state, .. } = crate::test_support::boot_first_run(cx);
    let app = cx.update(|cx| {
        state.update(cx, |state, _| {
            state.enable_debounced_workspace_persist_for_test();
            state.app().clone()
        })
    });
    let revision_before = app.settings_snapshot().unwrap().revision;
    let bounds = rv_core::WindowBounds {
        x: 30,
        y: 40,
        width: 1000,
        height: 700,
    };
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            assert!(state.is_welcome_active(), "first launch enters Welcome");
            state.set_main_window_bounds(bounds.clone(), cx);
            assert!(!state.workspace_persist_pending());
            assert_eq!(state.workspace().main_window_bounds.as_ref(), Some(&bounds));
        })
    });
    cx.executor()
        .advance_clock(crate::state::WORKSPACE_PERSIST_DEBOUNCE);
    cx.run_until_parked();
    assert_eq!(
        app.settings_snapshot().unwrap().revision,
        revision_before,
        "welcome window resize must not persist an unseeded workspace"
    );

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.skip_welcome(cx);
            state.set_main_window_bounds(bounds.clone(), cx);
            state.flush_pending_settings_writes(cx);
        })
    });
    assert_eq!(
        app.get_settings()
            .unwrap()
            .workspace
            .main_window_bounds
            .as_ref(),
        Some(&bounds)
    );
}
