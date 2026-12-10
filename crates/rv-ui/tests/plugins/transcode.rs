//! Integration tests for `rv-plugin-transcode` (`transcode.dispatch` ToolWindow + `transcode.queue` CanvasBlock).

use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, Entity, TestAppContext, px, size};
use rv_app::{EnqueueTranscodeInput, TranscodeJobPhase};
use rv_core::{Locale, TranscodePresetId};
use rv_media::{
    TranscodeTracksRequest, probe_audio_file, resolve_ffmpeg_binary, resolve_ffprobe_binary,
};
use rv_plugin_api::LaunchPlan;
use rv_plugin_transcode::test_support::{
    DISPATCH_ENTRY, QUEUE_ENTRY, TRANSCODE_PLUGIN, TranscodeDispatchView,
};
use rv_ui::WorkbenchState;
use rv_ui::test_support::{
    Boot, assert_mirrored_order, boot, create_worklist, edit_text, has_fill, import, open_pane,
    painted_under, render, require_media_tool, run_tool_command, sample_track, seed_one_track,
    seed_tracks, track_ids, until, wait_for_element, write_wav,
};
use serde_json::{Value, json};

fn dispatch_tab_id(cx: &mut TestAppContext, state: &Entity<WorkbenchState>) -> String {
    cx.read(|cx| {
        let mut tabs = state
            .read(cx)
            .tool_windows()
            .values()
            .filter(|rec| rec.entry_id == DISPATCH_ENTRY)
            .map(|rec| &rec.tab);
        let tab = tabs.next().expect("transcode dispatch tool window");
        assert!(tabs.next().is_none(), "only one transcode dispatch window");
        tab.id.clone()
    })
}

fn queue_tab_id(cx: &mut TestAppContext, state: &Entity<WorkbenchState>) -> String {
    cx.read(|cx| {
        let mut tabs = state
            .read(cx)
            .workspace()
            .tabs
            .values()
            .filter(|tab| tab.plugin == QUEUE_ENTRY);
        let tab = tabs.next().expect("transcode queue canvas block");
        assert!(tabs.next().is_none(), "only one transcode queue block");
        tab.id.clone()
    })
}

fn place_queue_block(cx: &mut TestAppContext, boot: &Boot) -> String {
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.close_canvas_tabs_by_id(
                &["tab-chat-new".to_owned(), "tab-lyrics-live".to_owned()],
                cx,
            );
            let tab = state
                .add_canvas_block(QUEUE_ENTRY, cx)
                .expect("mount transcode.queue block");
            state.set_editing_layout(false, cx);
            tab
        })
    })
}

fn write_wav_seconds(path: &Path, seconds: u32) {
    let sample_rate = 48_000_u32;
    let channels = 2_u16;
    let bits_per_sample = 16_u16;
    let byte_rate = sample_rate * u32::from(channels) * u32::from(bits_per_sample / 8);
    let block_align = channels * (bits_per_sample / 8);
    let data_len = seconds * byte_rate;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&byte_rate.to_le_bytes());
    bytes.extend_from_slice(&block_align.to_le_bytes());
    bytes.extend_from_slice(&bits_per_sample.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.resize(44 + data_len as usize, 0);
    std::fs::write(path, bytes).expect("write multi-second wav fixture");
}

fn write_sparse_slow_wav(path: &Path) {
    write_wav(path);
    let bytes = 512_u32 * 1024 * 1024;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open sparse wav");
    file.seek(SeekFrom::Start(4)).expect("seek riff size");
    file.write_all(&(36 + bytes).to_le_bytes())
        .expect("write riff size");
    file.seek(SeekFrom::Start(24)).expect("seek sample rate");
    file.write_all(&48_000_u32.to_le_bytes())
        .expect("write sample rate");
    file.write_all(&(48_000_u32 * 4).to_le_bytes())
        .expect("write byte rate");
    file.seek(SeekFrom::Start(40)).expect("seek data len");
    file.write_all(&bytes.to_le_bytes())
        .expect("write data len");
    file.set_len(u64::from(bytes) + 44)
        .expect("extend sparse wav");
}

#[gpui_kit::test]
fn corrupt_transcode_state_warns_once_per_tab_across_redraws(cx: &mut TestAppContext) {
    let log = tempfile::NamedTempFile::new().unwrap();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(std::sync::Mutex::new(log.reopen().unwrap()))
        .finish();
    let tabs = tracing::subscriber::with_default(subscriber, || {
        let Boot { state, .. } = boot(cx);
        [
            ("invalid-1", json!({"destDir": false})),
            ("invalid-2", json!({"targetTrackIds": [0]})),
        ]
        .map(|(run_id, invalid)| {
            let tab = cx.update(|cx| {
                state.update(cx, |state, cx| {
                    state.open_tool_window_for_tab(
                        DISPATCH_ENTRY,
                        LaunchPlan {
                            run_id: run_id.to_owned(),
                            state: invalid,
                            title: None,
                        },
                        None,
                        None,
                        size(px(520.), px(440.)),
                        cx,
                    )
                })
            });
            let (window, pane) = open_pane::<TranscodeDispatchView>(cx, &state, &tab);
            for _ in 0..3 {
                cx.update(|cx| pane.update(cx, |_, cx| cx.notify()));
                render(cx, window);
            }
            tab
        })
    });
    let log = std::fs::read_to_string(log.path()).unwrap();
    let warnings: Vec<_> = log
        .lines()
        .filter(|line| line.contains("invalid transcode tab state"))
        .collect();
    assert_eq!(warnings.len(), tabs.len(), "{warnings:?}");
    for tab in tabs {
        assert_eq!(
            warnings.iter().filter(|line| line.contains(&tab)).count(),
            1
        );
    }
}

#[gpui_kit::test]
fn transcode_dispatch_presets_targets_and_enqueue_flow(cx: &mut TestAppContext) {
    let boot_ctx = boot(cx);
    let Boot {
        window: root,
        state,
        ..
    } = &boot_ctx;
    render(cx, *root);
    let dir = tempfile::tempdir().expect("dir");
    let wav = dir.path().join("source.wav");
    let dest = dir.path().join("out");
    std::fs::create_dir_all(&dest).expect("dest");
    write_wav(&wav);
    import(cx, state, vec![wav.to_string_lossy().to_string()]);
    let ids = track_ids(cx, state);
    let source_worklist = cx.read(|cx| state.read(cx).active_worklist_id().unwrap());
    let stale_import_target = create_worklist(cx, state, "Other playlist");

    // Verify dispatch has no launcher and queue-launcher tests cover canvas placement.
    let module = rv_plugin_transcode::module();
    let dispatch_entry = module
        .entries()
        .iter()
        .find(|entry| entry.manifest().id == DISPATCH_ENTRY)
        .expect("dispatch entry");
    assert!(dispatch_entry.manifest().launcher.is_none());

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.set_import_worklist(stale_import_target, cx);
            state.select_tracks(ids.clone(), cx);
            run_tool_command(state, DISPATCH_ENTRY, "add", ids.clone(), cx);
        });
    });
    let tab = dispatch_tab_id(cx, state);
    let (dispatch_win, pane) = open_pane::<TranscodeDispatchView>(cx, state, &tab);
    render(cx, dispatch_win);
    wait_for_element(
        cx,
        dispatch_win,
        format!("transcode-dispatch-remove-{tab}-{}", ids[0]),
    );

    for preset in [
        "mp3-cbr-320",
        "mp3-vbr-0",
        "aac-256",
        "alac",
        "flac",
        "opus-160",
        "wav",
    ] {
        assert!(
            cx.update_window(dispatch_win, |_, window, _cx| {
                window
                    .try_find(format!("transcode-dispatch-preset-{tab}-{preset}"))
                    .is_some()
            })
            .unwrap(),
            "{preset}"
        );
    }
    cx.update_window(dispatch_win, |_, window, cx| {
        let vbr_label = window
            .find(format!("transcode-dispatch-preset-{tab}-mp3-vbr-0"))
            .label()
            .unwrap()
            .to_owned();
        assert!(
            !vbr_label.to_lowercase().contains("lossless"),
            "{vbr_label}"
        );
        // `gpui_kit::base::RadioGroup` is `RenderOnce` and cannot carry
        // `.test_support()`, so its `Role::RadioGroup` is only observable in the
        // native accessibility tree (see Decision #12).
        if window.is_a11y_active() && std::env::var("GPUI_A11Y_ACTIVE").as_deref() == Ok("1") {
            let tree: Value =
                serde_json::from_str(&window.debug_a11y_tree_json().expect("AccessKit tree"))
                    .expect("valid AccessKit tree JSON");
            let nodes = tree["nodes"].as_object().expect("AccessKit nodes");
            let presets_element = format!("Name(\"transcode-dispatch-presets-{tab}\")");
            let group = nodes
                .values()
                .find(|node| node["element_id"].as_str() == Some(presets_element.as_str()))
                .expect("transcode preset radio group node");
            assert_eq!(group["aria"]["role"], "RadioGroup");
            assert_eq!(group["aria"]["label"], "Target format & preset");
            let children = group["children"].as_array().expect("radio group children");
            assert!(!children.is_empty(), "preset radio group has children");
            for child in children {
                let node = nodes
                    .get(child.as_str().expect("child node id"))
                    .expect("child accessibility node");
                assert_eq!(node["aria"]["role"], "RadioButton");
            }
        }
        let cancel_id = format!("transcode-dispatch-cancel-{tab}");
        assert!(has_fill(
            window,
            cancel_id,
            state.read(cx).mono_theme().surface_button
        ));
        assert_ne!(
            window
                .find(format!("transcode-dispatch-start-{tab}"))
                .disabled(),
            Some(true)
        );
        // Removing the single target disables Start.
        window.click(format!("transcode-dispatch-remove-{tab}-{}", ids[0]), cx);
    })
    .unwrap();
    render(cx, dispatch_win);
    cx.update_window(dispatch_win, |_, window, _| {
        assert_eq!(
            window
                .find(format!("transcode-dispatch-start-{tab}"))
                .disabled(),
            Some(true)
        );
    })
    .unwrap();

    // Re-running command "add" refreshes targets inside the singleton dispatch ToolWindow.
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            run_tool_command(state, DISPATCH_ENTRY, "add", ids.clone(), cx);
        });
    });
    render(cx, dispatch_win);
    wait_for_element(
        cx,
        dispatch_win,
        format!("transcode-dispatch-target-{tab}-{}", ids[0]),
    );
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.set_preset(TranscodePresetId::Wav, cx);
            pane.set_dest(dest.to_string_lossy().to_string(), cx);
        });
    });
    render(cx, dispatch_win);
    cx.update_window(dispatch_win, |_, window, cx| {
        assert!(
            painted_under(
                window,
                &format!("transcode-dispatch-target-{tab}-{}", ids[0])
            )
            .contains("→ wav")
        );
        window.click(format!("transcode-dispatch-start-{tab}"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        assert!(state.read(cx).tool_windows().is_empty());
        let jobs = state.read(cx).app().transcode_jobs_snapshot();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].preset_id, TranscodePresetId::Wav);
        assert_eq!(jobs[0].worklist_id, Some(source_worklist));
        assert_eq!(jobs[0].track_ids, ids);
    });
}

#[gpui_kit::test]
fn library_right_click_dispatch_to_queue_end_to_end_reveal_and_import(cx: &mut TestAppContext) {
    require_media_tool("ffmpeg", resolve_ffmpeg_binary);
    let boot = boot(cx);
    let queue_tab = place_queue_block(cx, &boot);

    let dir = tempfile::tempdir().unwrap();
    let paths = [0_u32, 1, 2].map(|idx| {
        let p = dir.path().join(format!("e2e-{idx}.wav"));
        write_wav_seconds(&p, 4);
        p.display().to_string()
    });
    let dest = dir.path().join("transcoded");
    std::fs::create_dir(&dest).unwrap();
    import(cx, &boot.state, paths.to_vec());
    let ids = track_ids(cx, &boot.state);
    assert_eq!(ids.len(), 3);

    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, _| {
        assert!(
            window
                .find(format!("transcode-queue-empty-{queue_tab}"))
                .visible()
        );
    })
    .unwrap();

    // 1. Right-click selected tracks in library -> click "Transcode…"
    wait_for_element(cx, boot.window, format!("track-row-{}", ids[0]));
    cx.update_window(boot.window, |_, window, cx| {
        boot.state
            .update(cx, |state, cx| state.select_tracks(ids.clone(), cx));
        window.render_frame(cx);
        window.right_click(format!("track-row-{}", ids[0]), cx);
        window.render_frame(cx);
        window.click("ctx-plugin-transcode.dispatch-add", cx);
    })
    .unwrap();

    // 2. Verify transcode.dispatch ToolWindow opens.
    let dtab = dispatch_tab_id(cx, &boot.state);
    let (dispatch_win, dispatch_pane) = open_pane::<TranscodeDispatchView>(cx, &boot.state, &dtab);
    wait_for_element(
        cx,
        dispatch_win,
        format!("transcode-dispatch-preset-{dtab}-mp3-cbr-320"),
    );

    // 3. Select preset, configure destination folder, and click Start.
    cx.update_window(dispatch_win, |_, window, cx| {
        window.click(format!("transcode-dispatch-preset-{dtab}-mp3-cbr-320"), cx);
        assert_eq!(
            window
                .find(format!("transcode-dispatch-preset-{dtab}-mp3-cbr-320"))
                .checked(),
            Some(true)
        );
    })
    .unwrap();
    cx.update_window(dispatch_win, |_, window, cx| {
        window.click(format!("transcode-dispatch-output-dir-{dtab}"), cx);
    })
    .unwrap();
    edit_text(cx, dispatch_win, &dest.display().to_string());
    let _ = dispatch_pane;
    cx.update_window(dispatch_win, |_, window, cx| {
        window.click(format!("transcode-dispatch-start-{dtab}"), cx);
    })
    .unwrap();
    cx.run_until_parked();

    // 4. Verify transcode.dispatch ToolWindow closes automatically.
    cx.read(|cx| {
        assert!(boot.state.read(cx).tool_windows().is_empty());
        assert!(!cx.windows().contains(&dispatch_win));
    });

    // 5. Mounted transcode.queue block transitions Empty -> Running progress -> Completed output.
    let job_id = cx.read(|cx| boot.state.read(cx).app().transcode_jobs_snapshot()[0].job_id);
    let mut saw_running = false;
    let banner_id = format!("transcode-queue-result-banner-{queue_tab}-{job_id}");
    until(cx, |cx| {
        render(cx, boot.window);
        cx.update_window(boot.window, |_, window, _| {
            if window
                .try_find(format!("transcode-queue-progress-{queue_tab}-{job_id}"))
                .is_some_and(|el| {
                    el.visible() && el.role() == Some(gpui_kit::Role::ProgressIndicator)
                })
            {
                saw_running = true;
            }
            window.try_find(banner_id.clone()).is_some()
        })
        .unwrap()
    });
    assert!(
        saw_running
            || cx.read(|cx| {
                matches!(
                    boot.state.read(cx).app().transcode_jobs_snapshot()[0].phase,
                    TranscodeJobPhase::Completed(_)
                )
            })
    );
    assert!(
        saw_running,
        "expected transcode.queue block to render live running progress bar before completion"
    );

    let output_0 = cx.read(|cx| {
        let jobs = boot.state.read(cx).app().transcode_jobs_snapshot();
        let TranscodeJobPhase::Completed(result) = &jobs[0].phase else {
            panic!("expected completed job");
        };
        let path = result.outcomes[0]
            .output_path
            .as_deref()
            .expect("outcome 0 output path");
        rv_media::support::canonicalize(Path::new(path)).unwrap()
    });
    let reveal_btn = format!("transcode-reveal-{queue_tab}-{job_id}-0");
    let import_btn = format!("transcode-import-{queue_tab}-{job_id}-0");
    cx.update_window(boot.window, |_, window, cx| {
        assert_eq!(
            window
                .find(format!("transcode-outcome-badge-{queue_tab}-{job_id}-0"))
                .label(),
            Some("Completed")
        );
        assert!(window.find(reveal_btn.clone()).visible());
        assert!(window.find(import_btn.clone()).visible());
        window.click(reveal_btn, cx);
        window.click(import_btn, cx);
    })
    .unwrap();

    until(cx, |cx| {
        cx.read(|cx| {
            boot.state
                .read(cx)
                .tracks_page()
                .rows
                .iter()
                .any(|row| row.path == output_0.to_string_lossy())
        })
    });
    cx.read(|cx| {
        let state = boot.state.read(cx);
        let report = state.import_dialog().report.as_ref().unwrap();
        assert_eq!((report.added, report.updated, report.failed), (1, 0, 0));
        assert_eq!(state.quit_guard_state(cx).active_long_tasks, 0);
    });

    cx.update_window(boot.window, |_, window, cx| {
        window.click(format!("transcode-queue-clear-{queue_tab}"), cx);
        window.render_frame(cx);
        assert!(
            window
                .find(format!("transcode-queue-empty-{queue_tab}"))
                .visible()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn transcode_runs_all_presets_preserves_existing_files_and_reports_failure(
    cx: &mut TestAppContext,
) {
    let ffmpeg = require_media_tool("ffmpeg", resolve_ffmpeg_binary);
    let ffprobe = require_media_tool("ffprobe", resolve_ffprobe_binary);
    let boot = boot(cx);
    let queue_tab = place_queue_block(cx, &boot);

    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("fixture.wav");
    let source = dir.path().join("source.wav");
    let dest = dir.path().join("out");
    write_wav(&fixture);
    std::fs::create_dir(&dest).unwrap();
    let conversion = std::process::Command::new(ffmpeg)
        .args(["-loglevel", "error", "-i"])
        .arg(fixture)
        .args(["-ar", "44100", "-c:a", "pcm_s24le"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(conversion.status.success(), "{:?}", conversion.stderr);
    let original = std::fs::read(&source).unwrap();
    let collision = dest.join("source.wav");
    std::fs::write(&collision, b"existing output").unwrap();
    import(cx, &boot.state, vec![source.to_string_lossy().into_owned()]);
    let ids = track_ids(cx, &boot.state);
    assert_eq!(ids.len(), 1);
    let presets = cx.read(|cx| boot.state.read(cx).app().transcode_presets_list());
    let handle = cx.read(|cx| boot.state.read(cx).tokio_handle().clone());

    let mut output_paths = std::collections::BTreeSet::new();
    for (idx, preset) in presets.iter().enumerate() {
        cx.update(|cx| {
            boot.state.update(cx, |state, cx| {
                run_tool_command(state, DISPATCH_ENTRY, "add", ids.clone(), cx);
            });
        });
        let dtab = dispatch_tab_id(cx, &boot.state);
        let (dwin, dpane) = open_pane::<TranscodeDispatchView>(cx, &boot.state, &dtab);
        cx.update(|cx| {
            dpane.update(cx, |pane, cx| pane.set_dest(dest.display().to_string(), cx));
        });
        cx.update_window(dwin, |_, window, cx| {
            let control = format!("transcode-dispatch-preset-{dtab}-{}", preset.id.as_str());
            let card = window.find(control.clone());
            assert_eq!(card.role(), Some(gpui_kit::Role::RadioButton));
            window.click(control.clone(), cx);
            assert_eq!(window.find(control).checked(), Some(true));
            window.click(format!("transcode-dispatch-start-{dtab}"), cx);
        })
        .unwrap();
        let job_id = (idx + 1) as u64;
        wait_for_element(
            cx,
            boot.window,
            format!("transcode-queue-result-banner-{queue_tab}-{job_id}"),
        );
        let output = cx.read(|cx| {
            let jobs = boot.state.read(cx).app().transcode_jobs_snapshot();
            let job = jobs.iter().find(|j| j.job_id == job_id).unwrap();
            let TranscodeJobPhase::Completed(report) = &job.phase else {
                panic!("expected completed job {job_id}, got {:?}", job.phase);
            };
            assert_eq!((report.completed, report.failed, report.skipped), (1, 0, 0));
            assert_eq!(report.outcomes.len(), 1);
            PathBuf::from(report.outcomes[0].output_path.as_ref().unwrap())
                .canonicalize()
                .unwrap()
        });
        assert!(output_paths.insert(output.clone()));
        assert_eq!(
            output.parent(),
            Some(dest.canonicalize().unwrap().as_path())
        );
        assert_eq!(output.extension().unwrap(), preset.extension.as_str());
        let probe = handle
            .block_on(probe_audio_file(&output, Some(&ffprobe)))
            .unwrap();
        assert_eq!(probe.container, preset.container, "{:?}", preset.id);
        if preset.id == TranscodePresetId::Wav {
            assert_eq!(probe.codec, "pcm_s24le");
            assert_eq!(probe.bit_depth, Some(24));
        } else {
            assert_eq!(probe.codec, preset.codec, "{:?}", preset.id);
        }
        assert_eq!(probe.channels, Some(2));
        assert!(probe.duration_ms > 0);
        cx.update_window(boot.window, |_, window, cx| {
            assert_eq!(
                window
                    .find(format!("transcode-outcome-badge-{queue_tab}-{job_id}-0"))
                    .label(),
                Some("Completed"),
                "{:?}",
                preset.id
            );
            assert!(
                window
                    .find(format!("transcode-import-{queue_tab}-{job_id}-0"))
                    .visible()
            );
            assert_eq!(
                window
                    .find(format!(
                        "transcode-queue-result-banner-{queue_tab}-{job_id}"
                    ))
                    .label(),
                Some("Transcoded 1 tracks, 0 failed.")
            );
            assert_eq!(
                boot.state.read(cx).quit_guard_state(cx).active_long_tasks,
                0
            );
        })
        .unwrap();
        cx.update_window(boot.window, |_, window, cx| {
            window.click(format!("transcode-queue-clear-{queue_tab}"), cx);
        })
        .unwrap();
    }
    assert_eq!(presets.len(), 7);
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 8);
    assert_eq!(std::fs::read(&source).unwrap(), original);
    assert_eq!(std::fs::read(&collision).unwrap(), b"existing output");
    assert!(output_paths.contains(&dest.join("source (1).wav").canonicalize().unwrap()));

    std::fs::write(source, b"invalid WAV").unwrap();
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            run_tool_command(state, DISPATCH_ENTRY, "add", ids, cx);
        });
    });
    let dtab = dispatch_tab_id(cx, &boot.state);
    let (dwin, dpane) = open_pane::<TranscodeDispatchView>(cx, &boot.state, &dtab);
    cx.update(|cx| {
        dpane.update(cx, |pane, cx| pane.set_dest(dest.display().to_string(), cx));
    });
    cx.update_window(dwin, |_, window, cx| {
        window.click(format!("transcode-dispatch-start-{dtab}"), cx);
    })
    .unwrap();
    let fail_job = 8_u64;
    wait_for_element(
        cx,
        boot.window,
        format!("transcode-queue-result-banner-{queue_tab}-{fail_job}"),
    );
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(
            window
                .find(format!("transcode-outcome-badge-{queue_tab}-{fail_job}-0"))
                .label(),
            Some("Failed")
        );
        assert_eq!(
            window
                .find(format!(
                    "transcode-queue-result-banner-{queue_tab}-{fail_job}"
                ))
                .label(),
            Some("Transcoded 0 tracks, 1 failed.")
        );
        assert!(
            window
                .try_find(format!("transcode-import-{queue_tab}-{fail_job}-0"))
                .is_none()
        );
    })
    .unwrap();
    assert_eq!(std::fs::read_dir(dest).unwrap().count(), 8);
}

#[gpui_kit::test]
fn real_transcode_progress_and_cancel_survive_canvas_block_close_and_guards_quit(
    cx: &mut TestAppContext,
) {
    require_media_tool("ffmpeg", resolve_ffmpeg_binary);
    let boot = boot(cx);
    let mut queue_tab = place_queue_block(cx, &boot);

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("slow.wav");
    let dest = dir.path().join("output");
    std::fs::create_dir(&dest).unwrap();
    write_sparse_slow_wav(&source);
    let track = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let mut row = sample_track(1, "Sparse transcode");
            row.path = source.display().to_string();
            row.container = "wav".into();
            row.codec = "pcm_s16le".into();
            let id = seed_one_track(state, cx, row);
            run_tool_command(state, DISPATCH_ENTRY, "add", vec![id], cx);
            id
        })
    });
    let _ = track;
    let dtab = dispatch_tab_id(cx, &boot.state);
    let (dwin, dpane) = open_pane::<TranscodeDispatchView>(cx, &boot.state, &dtab);
    cx.update(|cx| {
        dpane.update(cx, |pane, cx| {
            pane.set_dest(dest.display().to_string(), cx);
            pane.set_preset(TranscodePresetId::Mp3Cbr320, cx);
        });
    });
    cx.update_window(dwin, |_, window, cx| {
        window.click(format!("transcode-dispatch-start-{dtab}"), cx);
    })
    .unwrap();

    let job_id = cx.read(|cx| boot.state.read(cx).app().transcode_jobs_snapshot()[0].job_id);
    let encoding = || {
        dest.read_dir().unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".rv-tmp-")
        })
    };
    until(cx, |_| encoding());

    let progress_id = format!("transcode-queue-progress-{queue_tab}-{job_id}");
    wait_for_element(cx, boot.window, progress_id.clone());
    cx.update_window(boot.window, |_, window, cx| {
        let bar = window.find(progress_id);
        assert_eq!(bar.role(), Some(gpui_kit::Role::ProgressIndicator));
        assert!(bar.bounds().size.width > px(0.));
        assert_eq!(bar.bounds().size.height, px(4.));
        assert_eq!(
            window
                .find(format!("transcode-queue-count-{queue_tab}-{job_id}"))
                .label(),
            Some("0 / 1 tracks")
        );
        assert!(
            window
                .find(format!("transcode-queue-current-{queue_tab}-{job_id}"))
                .visible()
        );
        assert_eq!(
            boot.state.read(cx).quit_guard_state(cx).active_long_tasks,
            1
        );
    })
    .unwrap();

    // Closing the monitor CanvasBlock does not abort AppService's background transcode queue
    // or clear the global quit guard.
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.close_canvas_tabs_by_id(std::slice::from_ref(&queue_tab), cx);
        });
    });
    render(cx, boot.window);
    cx.read(|cx| {
        let state = boot.state.read(cx);
        assert!(
            boot.view
                .read(cx)
                .mounted_view_for_test(&queue_tab)
                .is_none()
        );
        assert_eq!(state.quit_guard_state(cx).active_long_tasks, 1);
        assert!(encoding());
    });

    // Re-adding transcode.queue immediately reflects the live in-flight job and cancels it.
    queue_tab = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let tab = state
                .add_canvas_block(QUEUE_ENTRY, cx)
                .expect("re-add queue");
            state.set_editing_layout(false, cx);
            tab
        })
    });
    let cancel_id = format!("transcode-queue-cancel-{queue_tab}-{job_id}");
    wait_for_element(cx, boot.window, cancel_id.clone());
    cx.update_window(boot.window, |_, window, cx| {
        window.click(cancel_id, cx);
    })
    .unwrap();
    wait_for_element(
        cx,
        boot.window,
        format!("transcode-queue-cancelled-{queue_tab}-{job_id}"),
    );
    until(cx, |cx| {
        cx.read(|cx| boot.state.read(cx).quit_guard_state(cx).active_long_tasks == 0)
    });
    until(cx, |_| !encoding());
}

#[gpui_kit::test]
fn late_transcode_cancel_preserves_first_published_output_and_cleans_second_temp(
    cx: &mut TestAppContext,
) {
    require_media_tool("ffmpeg", resolve_ffmpeg_binary);
    let boot = boot(cx);
    let queue_tab = place_queue_block(cx, &boot);

    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.wav");
    let second = dir.path().join("second.wav");
    let dest = dir.path().join("transcoded");
    std::fs::create_dir(&dest).unwrap();
    write_wav(&first);
    write_sparse_slow_wav(&second);

    let ids = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let mut r1 = sample_track(1, "First quick");
            r1.path = first.display().to_string();
            r1.container = "wav".into();
            r1.codec = "pcm_s16le".into();
            let id1 = seed_one_track(state, cx, r1);
            let mut r2 = sample_track(2, "Second slow");
            r2.path = second.display().to_string();
            r2.container = "wav".into();
            r2.codec = "pcm_s16le".into();
            let id2 = seed_one_track(state, cx, r2);
            run_tool_command(state, DISPATCH_ENTRY, "add", vec![id1, id2], cx);
            [id1, id2]
        })
    });
    let _ = ids;
    let dtab = dispatch_tab_id(cx, &boot.state);
    let (dwin, dpane) = open_pane::<TranscodeDispatchView>(cx, &boot.state, &dtab);
    cx.update(|cx| {
        dpane.update(cx, |pane, cx| {
            pane.set_dest(dest.display().to_string(), cx);
            pane.set_preset(TranscodePresetId::Flac, cx);
        });
    });
    cx.update_window(dwin, |_, window, cx| {
        window.click(format!("transcode-dispatch-start-{dtab}"), cx);
    })
    .unwrap();
    let job_id = cx.read(|cx| boot.state.read(cx).app().transcode_jobs_snapshot()[0].job_id);
    let count_id = format!("transcode-queue-count-{queue_tab}-{job_id}");
    until(cx, |cx| {
        render(cx, boot.window);
        cx.update_window(boot.window, |_, window, _| {
            window
                .try_find(count_id.clone())
                .is_some_and(|count| count.label() == Some("1 / 2 tracks"))
        })
        .unwrap()
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.click(format!("transcode-queue-cancel-{queue_tab}-{job_id}"), cx);
    })
    .unwrap();
    wait_for_element(
        cx,
        boot.window,
        format!("transcode-queue-cancelled-{queue_tab}-{job_id}"),
    );
    until(cx, |cx| {
        cx.read(|cx| boot.state.read(cx).quit_guard_state(cx).active_long_tasks == 0)
    });
    assert!(dest.join("first.flac").exists());
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 1);
}

#[gpui_kit::test]
fn arabic_transcode_dispatch_and_queue_mirror_rtl(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let queue_tab = place_queue_block(cx, &boot);
    let ids = seed_tracks(&boot.state, cx);

    // Enqueue a synthetic missing-file job so TranscodeQueueView renders a finished job card
    // with status badge + Clear button without launching FFmpeg.
    let job_id = cx.read(|cx| {
        let app = boot.state.read(cx).app();
        app.transcode_enqueue(EnqueueTranscodeInput {
            preset_id: TranscodePresetId::Mp3Cbr320,
            dest_dir: None,
            worklist_id: None,
            track_ids: vec![ids[0]],
        })
        .unwrap()
    });
    wait_for_element(
        cx,
        boot.window,
        format!("transcode-queue-result-banner-{queue_tab}-{job_id}"),
    );

    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            run_tool_command(state, DISPATCH_ENTRY, "add", ids.clone(), cx);
        });
    });
    let dtab = dispatch_tab_id(cx, &boot.state);
    let (dwin, _) = open_pane::<TranscodeDispatchView>(cx, &boot.state, &dtab);
    cx.simulate_window_resize(dwin, size(px(1280.), px(2200.)));
    wait_for_element(
        cx,
        dwin,
        format!("transcode-dispatch-target-{dtab}-{}", ids[0]),
    );

    for locale in [Locale::EnUs, Locale::Ar] {
        let rtl = locale == Locale::Ar;
        cx.update_window(dwin, |_, window, cx| {
            boot.state
                .update(cx, |state, cx| state.set_locale(locale, cx));
            window.render_frame(cx);
            assert_mirrored_order(
                window,
                rtl,
                &[
                    format!("transcode-dispatch-cancel-{dtab}"),
                    format!("transcode-dispatch-start-{dtab}"),
                ],
            );
            let presets = boot.state.read(cx).app().transcode_presets_list();
            let preset_ids = presets
                .iter()
                .take(3)
                .map(|preset| format!("transcode-dispatch-preset-{dtab}-{}", preset.id.as_str()))
                .collect::<Vec<_>>();
            assert_mirrored_order(window, rtl, &preset_ids);
            let row = window
                .find(format!("transcode-dispatch-target-{dtab}-{}", ids[0]))
                .bounds();
            let remove = window
                .find(format!("transcode-dispatch-remove-{dtab}-{}", ids[0]))
                .bounds();
            assert!(if rtl {
                remove.center().x < row.center().x
            } else {
                remove.center().x > row.center().x
            });
            let text = painted_under(
                window,
                &format!("transcode-dispatch-target-{dtab}-{}", ids[0]),
            );
            assert!(text.contains(if rtl { '←' } else { '→' }));
        })
        .unwrap();

        render(cx, boot.window);
        cx.update_window(boot.window, |_, window, _| {
            let job_card = window
                .find(format!("transcode-queue-job-{queue_tab}-{job_id}"))
                .bounds();
            let badge = window
                .find(format!("transcode-queue-status-{queue_tab}-{job_id}"))
                .bounds();
            assert!(if rtl {
                badge.center().x < job_card.center().x
            } else {
                badge.center().x > job_card.center().x
            });
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn transcode_dispatch_replaces_targets_and_submenu_preselects(cx: &mut TestAppContext) {
    let Boot { window, state, .. } = boot(cx);
    let ids = seed_tracks(&state, cx);
    wait_for_element(cx, window, format!("track-row-{}", ids[0]));
    wait_for_element(cx, window, format!("track-row-{}", ids[1]));

    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("track-row-{}", ids[0]), cx);
        window.render_frame(cx);
        window.click("ctx-plugin-transcode.dispatch-add", cx);
    })
    .unwrap();
    let dtab = dispatch_tab_id(cx, &state);
    let (dwin, _) = open_pane::<TranscodeDispatchView>(cx, &state, &dtab);
    cx.read(|cx| {
        let rec = state.read(cx).find_tab_record_for_test(&dtab).unwrap();
        assert_eq!(rec.state["targetTrackIds"], json!([ids[0]]));
        assert_eq!(
            rec.state["worklistId"],
            json!(state.read(cx).active_worklist_id())
        );
    });

    // Reopening from another selection replaces targets inside the singleton ToolWindow.
    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, cx| state.select_tracks(vec![ids[1]], cx));
        window.render_frame(cx);
        window.right_click(format!("track-row-{}", ids[1]), cx);
        window.render_frame(cx);
        window.click("ctx-plugin-transcode.dispatch-add", cx);
    })
    .unwrap();
    assert_eq!(dispatch_tab_id(cx, &state), dtab);
    cx.read(|cx| {
        assert_eq!(
            state
                .read(cx)
                .find_tab_record_for_test(&dtab)
                .unwrap()
                .state["targetTrackIds"],
            json!([ids[1]])
        );
    });

    // Submenu lists all 7 presets and preselects the chosen preset in transcode.dispatch.
    let transcode_as_label = rv_i18n::t(rv_core::Locale::EnUs, "transcode.menu.transcodeAs");
    cx.update_window(window, |_, window, cx| {
        state.update(cx, |state, cx| state.select_tracks(ids[..2].to_vec(), cx));
        window.render_frame(cx);
        window.right_click(format!("track-row-{}", ids[0]), cx);
        window.render_frame(cx);
        let submenu_pos = window
            .within("library-row-menu-surface")
            .find_by_label(transcode_as_label)
            .bounds()
            .center();
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                position: submenu_pos,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        for preset in state.read(cx).app().transcode_presets_list() {
            let item = window.find(format!(
                "ctx-plugin-sub-transcode.dispatch-{}",
                preset.id.as_str()
            ));
            assert_eq!(item.label(), Some(preset.id.as_str()));
        }
        window.click("ctx-plugin-sub-transcode.dispatch-wav", cx);
    })
    .unwrap();
    render(cx, dwin);
    cx.update_window(dwin, |_, window, _| {
        assert_eq!(
            window
                .find(format!("transcode-dispatch-preset-{dtab}-wav"))
                .checked(),
            Some(true)
        );
    })
    .unwrap();

    cx.update_window(window, |_, window, cx| {
        window.right_click(format!("track-row-{}", ids[0]), cx);
        window.render_frame(cx);
        let submenu_pos = window
            .within("library-row-menu-surface")
            .find_by_label(transcode_as_label)
            .bounds()
            .center();
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                position: submenu_pos,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        window.click("ctx-plugin-sub-transcode.dispatch-flac", cx);
    })
    .unwrap();
    assert_eq!(dispatch_tab_id(cx, &state), dtab);
    render(cx, dwin);
    wait_for_element(
        cx,
        dwin,
        format!("transcode-dispatch-target-{dtab}-{}", ids[0]),
    );
    cx.update_window(dwin, |_, window, cx| {
        assert_eq!(
            window
                .find(format!("transcode-dispatch-preset-{dtab}-flac"))
                .checked(),
            Some(true)
        );
        let rec = state.read(cx).find_tab_record_for_test(&dtab).unwrap();
        assert_eq!(rec.state["targetTrackIds"], json!(ids[..2]));
        assert_eq!(rec.state["presetId"], json!(TranscodePresetId::Flac));
    })
    .unwrap();
}

#[tokio::test]
async fn transcode_reloads_updated_source_path_from_db() {
    let dir = tempfile::tempdir().unwrap();
    let old_source = dir.path().join("old/track.wav");
    let new_source = dir.path().join("moved/track.wav");
    let app = rv_app::AppService::open(rv_app::AppServiceConfig::in_memory_for_testing(dir.path()))
        .unwrap();
    let db = app.db();
    let worklist_id = db.default_worklist_id();
    let id = db
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO tracks (path, track_key, size, mtime, container, codec, duration_ms, added_at, updated_at)
                 VALUES (?1, 'track', 0, 0, 'wav', 'pcm_s16le', 0, '', '')",
                [old_source.to_str().unwrap()],
            )?;
            Ok(conn.last_insert_rowid())
        })
        .unwrap();
    rv_db::LibraryRepository::new(db.clone())
        .add_tracks_to_worklist(worklist_id, &[id])
        .unwrap();
    let update_path = |path: &Path| {
        db.with_conn(|conn| {
            conn.execute(
                "UPDATE tracks SET path = ?1 WHERE id = ?2",
                (path.to_str().unwrap(), id),
            )?;
            Ok(())
        })
        .unwrap();
    };

    for dest_dir in [None, Some(dir.path().join("explicit"))] {
        update_path(&old_source);
        let destination = dest_dir
            .clone()
            .unwrap_or_else(|| dir.path().join("moved/transcoded"));
        let request = TranscodeTracksRequest {
            taglib: None,
            worklist_id,
            track_ids: vec![id],
            preset_id: TranscodePresetId::Wav,
            dest_dir,
            cancel: None,
        };
        let (first, first_cancelled) = app
            .transcode_start_with_progress(&request, |_, _| {})
            .await
            .unwrap();
        assert!(!first_cancelled);
        assert_eq!(first.skipped, 1);
        assert_eq!(first.outcomes[0].source_path, old_source.to_str().unwrap());

        update_path(&new_source);
        let (report, cancelled) = app
            .transcode_start_with_progress(&request, |_, _| {})
            .await
            .unwrap();
        assert!(!cancelled);
        assert_eq!(report.skipped, 1);
        assert_eq!(report.outcomes[0].source_path, new_source.to_str().unwrap());
        assert!(!destination.exists());
    }
}

#[gpui_kit::test]
fn transcode_queue_launcher_lifecycle_and_dispatch_absence(cx: &mut TestAppContext) {
    let boot = boot(cx);
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.close_canvas_tabs_by_id(
                &["tab-chat-new".to_owned(), "tab-lyrics-live".to_owned()],
                cx,
            );
        });
    });
    render(cx, boot.window);

    // Edit Mode Add Block shows transcode.queue (not transcode.dispatch).
    cx.update_window(boot.window, |_, window, cx| {
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.try_find("palette-add-transcode.dispatch").is_none());
        assert!(window.find("palette-add-transcode.queue").visible());
        window.click("palette-add-transcode.queue", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();

    let tab = queue_tab_id(cx, &boot.state);
    cx.update_window(boot.window, |_, window, cx| {
        assert!(
            window
                .find(format!("transcode-queue-empty-{tab}"))
                .visible()
        );
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("palette-add-transcode.queue").is_none(),
            "open transcode.queue must hide from Add Block palette"
        );
        window.press("escape", cx);
        window.click("titlebar-finish-editing", cx);
    })
    .unwrap();

    // launch_default_entry reuses the singleton queue block.
    let focused = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.launch_default_entry(QUEUE_ENTRY, None, cx)
        })
    });
    assert_eq!(focused.as_deref(), Some(tab.as_str()));

    // Closing the queue block restores transcode.queue to the Add Block palette.
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.close_canvas_tabs_by_id(std::slice::from_ref(&tab), cx);
        });
    });
    cx.update_window(boot.window, |_, window, cx| {
        boot.state
            .update(cx, |state, cx| state.set_editing_layout(true, cx));
        window.render_frame(cx);
        window.click("titlebar-add-block", cx);
        window.render_frame(cx);
        assert!(window.find("palette-add-transcode.queue").visible());
        window.press("escape", cx);
    })
    .unwrap();

    // Cmd+T opens the singleton transcode.dispatch ToolWindow for selected track.
    let ids = seed_tracks(&boot.state, cx);
    let _ = TRANSCODE_PLUGIN;
    let transcode_shortcut = if cfg!(target_os = "macos") {
        "cmd-t"
    } else {
        "ctrl-t"
    };
    cx.update_window(boot.window, |_, window, cx| {
        window.click("titlebar-finish-editing", cx);
    })
    .unwrap();
    wait_for_element(cx, boot.window, format!("track-row-{}", ids[0]));
    cx.update_window(boot.window, |_, window, cx| {
        window.click(format!("track-row-{}", ids[0]), cx);
        window.press(transcode_shortcut, cx);
    })
    .unwrap();
    cx.run_until_parked();
    let dtab = dispatch_tab_id(cx, &boot.state);
    cx.read(|cx| {
        assert_eq!(
            boot.state
                .read(cx)
                .find_tab_record_for_test(&dtab)
                .unwrap()
                .state["targetTrackIds"],
            json!([ids[0]])
        );
    });
}

#[gpui_kit::test]
fn mp3_vbr0_label_and_queue_completion_mirrors_rtl_actions(cx: &mut TestAppContext) {
    require_media_tool("ffmpeg", resolve_ffmpeg_binary);
    let ffprobe = require_media_tool("ffprobe", resolve_ffprobe_binary);
    let boot = boot(cx);
    let queue_tab = place_queue_block(cx, &boot);

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("single.wav");
    let dest = dir.path().join("out");
    write_wav(&source);
    std::fs::create_dir(&dest).unwrap();
    import(cx, &boot.state, vec![source.display().to_string()]);
    let ids = track_ids(cx, &boot.state);
    assert_eq!(ids.len(), 1);

    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            run_tool_command(state, DISPATCH_ENTRY, "add", ids, cx);
        });
    });
    let dtab = dispatch_tab_id(cx, &boot.state);
    let (dwin, dpane) = open_pane::<TranscodeDispatchView>(cx, &boot.state, &dtab);
    cx.update(|cx| {
        dpane.update(cx, |pane, cx| pane.set_dest(dest.display().to_string(), cx));
    });
    cx.update_window(dwin, |_, window, cx| {
        let preset_id = format!("transcode-dispatch-preset-{dtab}-mp3-vbr-0");
        let label = window.find(preset_id.clone()).label().unwrap().to_owned();
        assert!(label.contains("VBR"), "{label}");
        assert!(!label.to_lowercase().contains("lossless"), "{label}");
        window.click(preset_id, cx);
        window.click(format!("transcode-dispatch-start-{dtab}"), cx);
    })
    .unwrap();

    wait_for_element(
        cx,
        boot.window,
        format!("transcode-queue-result-banner-{queue_tab}-1"),
    );
    let reveal_id = format!("transcode-reveal-{queue_tab}-1-0");
    let import_id = format!("transcode-import-{queue_tab}-1-0");
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.set_locale(Locale::EnUs, cx));
    });
    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, _| {
        assert_mirrored_order(window, false, &[reveal_id.clone(), import_id.clone()]);
    })
    .unwrap();

    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.set_locale(Locale::Ar, cx));
    });
    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, _| {
        assert_mirrored_order(window, true, &[reveal_id, import_id]);
    })
    .unwrap();

    let out_file = dest.join("single.mp3");
    let handle = cx.read(|cx| boot.state.read(cx).tokio_handle().clone());
    let probed = handle
        .block_on(probe_audio_file(&out_file, Some(&ffprobe)))
        .unwrap();
    assert_eq!(probed.codec, "mp3");
}
