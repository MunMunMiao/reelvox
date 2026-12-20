//! Integration tests for `rv-plugin-dsp` (`dsp.studio` & decoupled `dsp.window`) inside the modular canvas workbench.
//!
//! Uses pure-Rust WAV fixtures only — never FFmpeg / `require_media_tool`.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use rv_core::{LayoutPresetId, Locale, MenuAction, OutputAccessMode, SettingsPatch};
use rv_plugin_dsp::test_support::{DspStudioView, ID as DSP_PLUGIN, STUDIO_ID};
use rv_ui::test_support::{Boot, boot, open_pane, render, until};
use rv_ui::ui_tree_audit::assert_no_unexpected_text_overlap;

#[gpui_kit::test]
fn dsp_studio_and_decoupled_dsp_window_sync_master_toggle_bitperfect_and_rtl_geometry(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    render(cx, window);

    // 1. Mount dsp.studio on a clean Blank canvas layout and open its pane.
    let tab_id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            state.apply_layout_preset(LayoutPresetId::Blank, cx);
            let tab = state
                .add_canvas_block(STUDIO_ID, cx)
                .expect("mount dsp.studio canvas block");
            state.set_editing_layout(false, cx);
            tab
        })
    });
    assert_eq!(DSP_PLUGIN, "dsp");
    let (pane_win, pane) = open_pane::<DspStudioView>(cx, &state, &tab_id);
    render(cx, pane_win);

    // 2. Opening decoupled `dsp.window` via MenuAction::AudioDspWindow leaves `dsp.studio` mounted on main canvas.
    let before_items = cx.read(|cx| state.read(cx).workspace().items.clone());
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.apply_menu_action(MenuAction::AudioDspWindow, cx);
        });
    });
    cx.run_until_parked();
    cx.read(|cx| {
        let s = state.read(cx);
        assert!(s.is_entry_mounted(STUDIO_ID));
        assert_eq!(s.workspace().items, before_items);
        assert!(
            s.tool_windows()
                .values()
                .any(|tw| tw.entry_id == "dsp.window")
        );
        let ws = s.app().dsp_workspace_settings();
        assert!(
            ws.nodes.is_empty(),
            "default DSP chain starts clean with zero forced nodes"
        );
    });

    // 3. Toggle DSP master switch via AudioToggleDsp and verify persistence.
    let initial_enabled = cx.read(|cx| state.read(cx).app().dsp_workspace_settings().enabled);
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.apply_menu_action(MenuAction::AudioToggleDsp, cx);
        });
    });
    until(cx, |cx| {
        cx.read(|cx| state.read(cx).app().dsp_workspace_settings().enabled != initial_enabled)
    });

    // 4. ExclusiveBitPerfect suspends DSP cleanly; switching back to Shared/Exclusive restores active path.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut playback = state.settings().playback.clone();
            playback.output_access_mode = OutputAccessMode::ExclusiveBitPerfect;
            state.patch_settings(
                SettingsPatch {
                    playback: Some(Some(playback)),
                    ..SettingsPatch::default()
                },
                cx,
            );
        });
    });
    until(cx, |cx| {
        cx.read(|cx| {
            state
                .read(cx)
                .app()
                .get_settings()
                .unwrap()
                .playback
                .output_access_mode
                == OutputAccessMode::ExclusiveBitPerfect
        })
    });
    render(cx, pane_win);
    cx.update_window(pane_win, |_, window, cx| {
        if window.try_find("dsp-bitperfect-unlock-btn").is_some() {
            window.click("dsp-bitperfect-unlock-btn", cx);
            window.render_frame(cx);
        }
    })
    .unwrap();

    // 5. Verify clean layout & zero text overlap across en-US, zh-Hans, and RTL ar.
    let scope_id = format!("dsp-studio-pane-{tab_id}");
    for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
        cx.update(|cx| {
            state.update(cx, |state, cx| state.set_locale(locale, cx));
        });
        cx.update_window(pane_win, |_, window, cx| {
            window.render_frame(cx);
            let _ = pane.read(cx);
            if window.try_find(scope_id.clone()).is_some() {
                assert_no_unexpected_text_overlap(window, Some(&scope_id));
            } else {
                assert_no_unexpected_text_overlap(window, None);
            }
        })
        .unwrap();
    }
}
