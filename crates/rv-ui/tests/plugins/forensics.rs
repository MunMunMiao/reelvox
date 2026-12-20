//! Integration tests for `rv-plugin-forensics` (`forensics.inspector`) and `Settings -> General`
//! `auto-forensics-on-import`.
//!
//! Synthesizes pure-Rust FLAC fixtures via `rv_codec::encoder::open_flac_encoder` — never FFmpeg /
//! `require_media_tool`, keeping tests parallel under `nextest`.

use std::path::Path;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use rv_app::ForensicsJobPhase;
use rv_codec::SampleBuffer;
use rv_codec::encoder::open_flac_encoder;
use rv_core::{AudioSampleFormat, AudioStreamSpec, ForensicsVerdict, LayoutPresetId, Locale};
use rv_plugin_forensics::test_support::{
    ForensicsInspectorView, ID as FORENSICS_PLUGIN, INSPECTOR_ID,
};
use rv_ui::test_support::{Boot, boot, import, open_pane, render, until, wait_for_element};
use rv_ui::ui_tree_audit::{assert_no_unexpected_text_overlap, assert_visible_not_clipped};

fn write_synthetic_s24_flac(path: &Path, padded_16_in_24: bool) {
    let sample_rate = 48_000_u32;
    let channels = 2_u16;
    let frames = sample_rate as usize / 2; // 0.5 s = 24,000 frames
    let spec = AudioStreamSpec {
        sample_rate,
        channels,
        sample_format: AudioSampleFormat::S24,
        bits_per_sample: Some(24),
    };
    let mut enc = open_flac_encoder(path, spec, 0).expect("open pure-rust FLAC encoder");
    let mut samples = Vec::with_capacity(frames * usize::from(channels));
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    for f in 0..frames {
        let t = f as f64 / f64::from(sample_rate);
        // Wideband multi-tone reaching 22.5 kHz so it classifies cleanly as lossless (no 16k brickwall).
        let mut val = 0.0_f64;
        for k in 1..=90 {
            let hz = f64::from(k) * 250.0;
            val += (std::f64::consts::TAU * hz * t).sin() / 120.0;
        }
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let rand_unit = ((seed >> 40) as f64 / 16_777_216.0) - 0.5;
        let sample_i32 = if padded_16_in_24 {
            let s16 = (val * 28_000.0).round().clamp(-32_768.0, 32_767.0) as i16;
            i32::from(s16) << 8
        } else {
            ((val * 7_500_000.0 + rand_unit * 48.0).round() as i32).clamp(-8_388_608, 8_388_607)
        };
        samples.push(sample_i32);
        samples.push(sample_i32);
    }
    enc.write_block(&SampleBuffer::S24(samples))
        .expect("write S24 FLAC block");
    enc.finalize().expect("finalize FLAC");
}

fn write_synthetic_brickwall_s16_flac(path: &Path) {
    let sample_rate = 44_100_u32;
    let channels = 2_u16;
    let frames = sample_rate as usize / 2; // 0.5 s
    let spec = AudioStreamSpec {
        sample_rate,
        channels,
        sample_format: AudioSampleFormat::S16,
        bits_per_sample: Some(16),
    };
    let mut enc = open_flac_encoder(path, spec, 0).expect("open pure-rust S16 FLAC encoder");
    let mut samples = Vec::with_capacity(frames * usize::from(channels));
    for f in 0..frames {
        let t = f as f64 / f64::from(sample_rate);
        // Dense spectrum strictly below 15.5 kHz, zero energy above -> 16 kHz brickwall cliff.
        let mut val = 0.0_f64;
        for k in 1..=62 {
            let hz = f64::from(k) * 250.0;
            val += (std::f64::consts::TAU * hz * t).sin() / 90.0;
        }
        let s16 = (val * 26_000.0).round().clamp(-32_768.0, 32_767.0) as i16;
        samples.push(s16);
        samples.push(s16);
    }
    enc.write_block(&SampleBuffer::S16(samples))
        .expect("write S16 FLAC block");
    enc.finalize().expect("finalize S16 FLAC");
}

#[gpui_kit::test]
fn forensics_inspector_audits_padded_and_suspect_tracks_renders_bit_monitor_opens_spectrogram_and_chat_and_passes_rtl_geometry(
    cx: &mut TestAppContext,
) {
    let Boot { window, state, .. } = boot(cx);
    render(cx, window);

    // 1. Synthesize pure-Rust 24-bit wideband FLAC, 16-in-24 zero-padded FLAC, and 16 kHz brickwall FLAC.
    let dir = tempfile::tempdir().expect("tempdir");
    let true24_path = dir.path().join("01_true24.flac");
    let padded_path = dir.path().join("02_padded16in24.flac");
    let suspect_path = dir.path().join("03_brickwall16k.flac");
    write_synthetic_s24_flac(&true24_path, false);
    write_synthetic_s24_flac(&padded_path, true);
    write_synthetic_brickwall_s16_flac(&suspect_path);

    import(
        cx,
        &state,
        vec![
            true24_path.to_string_lossy().into_owned(),
            padded_path.to_string_lossy().into_owned(),
            suspect_path.to_string_lossy().into_owned(),
        ],
    );
    until(cx, |cx| {
        cx.read(|cx| state.read(cx).tracks_page().rows.len() == 3)
    });
    let (true24_id, padded_id, suspect_id) = cx.read(|cx| {
        let rows = &state.read(cx).tracks_page().rows;
        let t24 = rows
            .iter()
            .find(|r| r.path.ends_with("01_true24.flac"))
            .expect("true24 row")
            .id;
        let pad = rows
            .iter()
            .find(|r| r.path.ends_with("02_padded16in24.flac"))
            .expect("padded row")
            .id;
        let sus = rows
            .iter()
            .find(|r| r.path.ends_with("03_brickwall16k.flac"))
            .expect("suspect row")
            .id;
        (t24, pad, sus)
    });

    // 3. Mount forensics.inspector on Blank preset and open its pane.
    assert_eq!(FORENSICS_PLUGIN, "forensics");
    let tab_id = cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            state.apply_layout_preset(LayoutPresetId::Blank, cx);
            let tab = state
                .add_canvas_block(INSPECTOR_ID, cx)
                .expect("mount forensics.inspector canvas block");
            state.set_editing_layout(false, cx);
            tab
        })
    });
    let (pane_win, pane) = open_pane::<ForensicsInspectorView>(cx, &state, &tab_id);
    wait_for_element(cx, pane_win, "forensics-analyze-worklist-btn".to_owned());

    // 4. Trigger worklist audit and wait for completion.
    cx.update_window(pane_win, |_, window, cx| {
        window.click("forensics-analyze-worklist-btn", cx);
        window.render_frame(cx);
    })
    .unwrap();
    until(cx, |cx| {
        cx.read(|cx| {
            let jobs = state.read(cx).app().forensics_jobs_snapshot();
            !jobs.is_empty()
                && jobs
                    .iter()
                    .all(|j| matches!(j.phase, ForensicsJobPhase::Completed(_)))
        })
    });
    render(cx, pane_win);

    // Verify verdicts in DB and rendered rows + Bit-Monitor & Spectrum Curve canvases.
    let reports = cx.read(|cx| {
        state
            .read(cx)
            .app()
            .get_track_forensics_batch(&[true24_id, padded_id, suspect_id])
            .expect("forensics batch")
    });
    assert_eq!(
        reports[&true24_id].verdict,
        ForensicsVerdict::VerifiedLossless
    );
    assert_eq!(
        reports[&padded_id].verdict,
        ForensicsVerdict::PaddedBitDepth
    );
    assert_eq!(reports[&padded_id].effective_bit_depth, Some(16));
    assert_eq!(reports[&padded_id].zero_lsb_count, 8);
    assert_eq!(
        reports[&suspect_id].verdict,
        ForensicsVerdict::SuspectLossyTranscode
    );

    wait_for_element(cx, pane_win, format!("forensics-row-{padded_id}"));
    cx.update_window(pane_win, |_, window, cx| {
        assert!(window.find(format!("forensics-row-{true24_id}")).visible());
        assert!(window.find(format!("forensics-row-{padded_id}")).visible());
        assert!(window.find(format!("forensics-row-{suspect_id}")).visible());
        window.click(format!("forensics-row-{padded_id}"), cx);
        window.render_frame(cx);
        assert!(window.find("forensics-bit-monitor-canvas").visible());
        assert!(window.find("forensics-spectrum-curve").visible());
        assert!(window.find("forensics-open-spectrogram-btn").visible());
        assert!(window.find("forensics-ask-ai-btn").visible());
    })
    .unwrap();

    // 5. Filter tabs: Padded shows only padded track; Suspect shows brickwall track; All restores all.
    cx.update_window(pane_win, |_, window, cx| {
        window.click("forensics-filter-padded", cx);
        window.render_frame(cx);
        assert!(window.find(format!("forensics-row-{padded_id}")).visible());
        assert!(
            window
                .try_find(format!("forensics-row-{true24_id}"))
                .is_none()
        );

        window.click("forensics-filter-suspect", cx);
        window.render_frame(cx);
        assert!(window.find(format!("forensics-row-{suspect_id}")).visible());
        assert!(
            window
                .try_find(format!("forensics-row-{padded_id}"))
                .is_none()
        );

        window.click("forensics-filter-all", cx);
        window.render_frame(cx);
        assert!(window.find(format!("forensics-row-{true24_id}")).visible());
        window.click(format!("forensics-row-{padded_id}"), cx);
        window.render_frame(cx);
    })
    .unwrap();

    // 6. Click "Open Spectrogram" -> opens spectrogram.track tool window.
    cx.update_window(pane_win, |_, window, cx| {
        window.click("forensics-open-spectrogram-btn", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        assert!(
            state
                .read(cx)
                .tool_windows()
                .values()
                .any(|tw| tw.entry_id == "spectrogram.track"),
            "Open Spectrogram must open spectrogram.track tool window"
        );
    });

    // 7. Click "Ask AI" -> opens standalone chat tool window with forensics prompt without mutating canvas.
    cx.update_window(pane_win, |_, window, cx| {
        window.click("forensics-ask-ai-btn", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        let s = state.read(cx);
        assert!(
            s.workspace().tabs.values().all(|t| t.plugin != "chat"),
            "Ask AI must keep locked canvas unchanged"
        );
        let chat_tab = &s
            .tool_windows()
            .values()
            .find(|tw| tw.entry_id == "chat")
            .expect("Ask AI must open chat tool window")
            .tab;
        assert!(
            chat_tab
                .state
                .get("draft")
                .and_then(|v| v.as_str())
                .is_some_and(|s| s.contains("PaddedBitDepth") && s.contains("zero_lsbs=8")),
            "chat draft must include forensics summary, got {:?}",
            chat_tab.state
        );
    });

    // 8. Layout & RTL geometry audit across en-US, zh-Hans, and ar.
    let scope_id = format!("forensics-inspector-pane-{tab_id}");
    for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
        cx.update(|cx| {
            state.update(cx, |state, cx| state.set_locale(locale, cx));
        });
        cx.update_window(pane_win, |_, window, cx| {
            window.render_frame(cx);
            let _ = pane.read(cx);
            assert_visible_not_clipped(
                window,
                &[
                    scope_id.as_str(),
                    "forensics-toolbar",
                    "forensics-filter-tabs",
                    "forensics-results-list",
                    "forensics-bit-monitor-canvas",
                    "forensics-spectrum-curve",
                    "forensics-open-spectrogram-btn",
                    "forensics-ask-ai-btn",
                ],
            );
            assert_no_unexpected_text_overlap(window, Some(&scope_id));
        })
        .unwrap();
    }
}
