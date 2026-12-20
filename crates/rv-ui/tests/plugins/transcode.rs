//! UI v2 integration tests for `rv-plugin-transcode`:
//! compact `transcode.queue` real-time monitor block, `Transcode > <preset>` library row submenu,
//! streamlined `transcode.dispatch` quick-launch ToolWindow, 4-level `Transcode Presets` settings
//! integration, real FFmpeg/FFprobe multi-preset encoding, cancellation, and LTR/RTL geometry.

use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use gpui_kit::test::{TestQueryExt, TestWindowExt};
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
use rv_ui::state::SettingsTab;
use rv_ui::test_support::{
    Boot, assert_mirrored_order, boot, create_worklist, has_fill, import, open_pane, render,
    require_media_tool, run_tool_command, sample_track, seed_one_track, seed_tracks, track_ids,
    until, wait_for_element, write_wav,
};
use rv_ui::ui_tree_audit::{assert_no_unexpected_text_overlap, assert_within_viewport};
use serde_json::json;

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
            state.set_editing_layout(true, cx);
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
fn transcode_dispatch_presets_destination_manage_settings_and_enqueue_flow(
    cx: &mut TestAppContext,
) {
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

    // Verify dispatch has no canvas launcher (only `transcode.queue` mounts on canvas).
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
    wait_for_element(cx, dispatch_win, format!("transcode-dispatch-start-{tab}"));

    cx.update_window(dispatch_win, |_, window, cx| {
        // UI v2 contract: no inline mastering disclosure and no hand-typed output-dir text input!
        assert!(window.try_find("transcode-mastering-disclosure").is_none());
        assert!(
            window
                .try_find(format!("transcode-dispatch-output-dir-{tab}"))
                .is_none()
        );
        assert!(
            window
                .find(format!("transcode-dispatch-choose-{tab}"))
                .visible()
        );
        assert!(
            window
                .find(format!("transcode-dispatch-manage-{tab}"))
                .visible()
        );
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
    })
    .unwrap();

    // Clicking "Manage Presets" opens `Settings > Batch Transcode > Transcode Presets`.
    cx.update_window(dispatch_win, |_, window, cx| {
        window.click(format!("transcode-dispatch-manage-{tab}"), cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.read(|cx| {
        assert!(state.read(cx).settings_open());
        assert_eq!(
            state.read(cx).settings_tab(),
            SettingsTab::Plugin {
                plugin: "transcode",
                page: "presets",
            }
        );
    });
    cx.update(|cx| state.update(cx, |s, cx| s.close_settings(cx)));

    // Set destination and enqueue job with the default `flac-archival` user preset.
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.set_dest(dest.to_string_lossy().to_string(), cx);
        });
    });
    render(cx, dispatch_win);
    cx.update_window(dispatch_win, |_, window, cx| {
        window.click(format!("transcode-dispatch-start-{tab}"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        assert!(state.read(cx).tool_windows().is_empty());
        let jobs = state.read(cx).app().transcode_jobs_snapshot();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].preset_id, TranscodePresetId::Flac);
        assert_eq!(jobs[0].worklist_id, Some(source_worklist));
        assert_eq!(jobs[0].track_ids, ids);
    });
}

#[gpui_kit::test]
fn library_right_click_transcode_submenu_and_queue_end_to_end(cx: &mut TestAppContext) {
    require_media_tool("ffmpeg", resolve_ffmpeg_binary);
    let boot = boot(cx);
    let queue_tab = place_queue_block(cx, &boot);

    let dir = tempfile::tempdir().unwrap();
    let paths = [0_u32, 1].map(|idx| {
        let p = dir.path().join(format!("e2e-{idx}.wav"));
        write_wav_seconds(&p, 2);
        p.display().to_string()
    });
    let dest = dir.path().join("transcoded");
    std::fs::create_dir(&dest).unwrap();
    import(cx, &boot.state, paths.to_vec());
    let ids = track_ids(cx, &boot.state);
    assert_eq!(ids.len(), 2);

    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, _| {
        assert!(
            window
                .find(format!("transcode-queue-empty-{queue_tab}"))
                .visible()
        );
    })
    .unwrap();

    // 1. Right-click selected tracks in library -> verify retired `ctx-plugin-transcode.dispatch-add`
    //    is absent and `Transcode > <enabled preset>` cascading submenu opens!
    wait_for_element(cx, boot.window, format!("track-row-{}", ids[0]));
    cx.update_window(boot.window, |_, window, cx| {
        boot.state
            .update(cx, |state, cx| state.select_tracks(ids.clone(), cx));
        window.render_frame(cx);
        window.right_click(format!("track-row-{}", ids[0]), cx);
        window.render_frame(cx);
        assert!(
            window
                .try_find("ctx-plugin-transcode.dispatch-add")
                .is_none()
        );

        // Hover/click the Transcode submenu trigger inside `library-row-menu-surface`.
        let mut opened_sub = false;
        for idx in 0..30_usize {
            if let Some(sub) = window.try_find(("submenu-trigger", idx)) {
                let center = sub.bounds().center();
                window.dispatch_event(
                    gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                        position: center,
                        ..Default::default()
                    }),
                    cx,
                );
                window.click(("submenu-trigger", idx), cx);
                window.render_frame(cx);
                let has_transcode_sub = window.elements().iter().any(|el| {
                    el.path()
                        .iter()
                        .any(|seg| seg.to_string().contains("ctx-plugin-sub-transcode"))
                });
                if has_transcode_sub {
                    opened_sub = true;
                    break;
                }
            }
        }
        assert!(
            opened_sub,
            "Transcode cascading submenu must expose enabled presets"
        );
        window.press("escape", cx);
        window.press("escape", cx);
        window.render_frame(cx);
    })
    .unwrap();

    // 2. Enqueue job into `dest` and verify `transcode.queue` transitions Empty -> Job card -> Completed!
    let job_id = cx.read(|cx| {
        boot.state
            .read(cx)
            .app()
            .transcode_enqueue(EnqueueTranscodeInput {
                preset_id: TranscodePresetId::Mp3Cbr320,
                dest_dir: Some(dest.clone()),
                conflict_policy: Default::default(),
                preset_config: None,
                worklist_id: boot.state.read(cx).active_worklist_id(),
                track_ids: ids.clone(),
                mastering: Default::default(),
            })
            .expect("enqueue transcode job")
    });

    until(cx, |cx| {
        render(cx, boot.window);
        cx.read(|cx| {
            boot.state
                .read(cx)
                .app()
                .transcode_jobs_snapshot()
                .iter()
                .find(|j| j.job_id == job_id)
                .is_some_and(|j| matches!(j.phase, TranscodeJobPhase::Completed(_)))
        })
    });
    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, cx| {
        assert!(
            window
                .find(format!("transcode-queue-job-{queue_tab}-{job_id}"))
                .visible()
        );
        assert!(
            window
                .find(format!("transcode-queue-status-{queue_tab}-{job_id}"))
                .visible()
        );
        assert_eq!(
            boot.state.read(cx).quit_guard_state(cx).active_long_tasks,
            0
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
    let conversion = std::process::Command::new(&ffmpeg)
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
    let ffmpeg_supports_wavpack = rv_media::probe_ffmpeg_capabilities(Some(&ffmpeg))
        .is_some_and(|caps| caps.muxers.contains("wv") && caps.encoders.contains("wavpack"));
    let handle = cx.read(|cx| boot.state.read(cx).tokio_handle().clone());

    let mut output_paths = std::collections::BTreeSet::new();
    for preset in &presets {
        let job_id = cx.read(|cx| {
            boot.state
                .read(cx)
                .app()
                .transcode_enqueue(EnqueueTranscodeInput {
                    preset_id: preset.id,
                    dest_dir: Some(dest.clone()),
                    conflict_policy: Default::default(),
                    preset_config: None,
                    worklist_id: boot.state.read(cx).active_worklist_id(),
                    track_ids: ids.clone(),
                    mastering: Default::default(),
                })
                .expect("enqueue preset")
        });
        until(cx, |cx| {
            render(cx, boot.window);
            cx.read(|cx| {
                boot.state
                    .read(cx)
                    .app()
                    .transcode_jobs_snapshot()
                    .iter()
                    .find(|j| j.job_id == job_id)
                    .is_some_and(|j| matches!(j.phase, TranscodeJobPhase::Completed(_)))
            })
        });
        render(cx, boot.window);
        cx.update_window(boot.window, |_, window, _| {
            assert!(
                window
                    .try_find(format!("transcode-queue-job-{queue_tab}-{job_id}"))
                    .is_some()
            );
        })
        .unwrap();

        let expect_failure = preset.id == TranscodePresetId::Dsf
            || (preset.id == TranscodePresetId::WavPack && !ffmpeg_supports_wavpack);
        if expect_failure {
            cx.read(|cx| {
                let jobs = boot.state.read(cx).app().transcode_jobs_snapshot();
                let job = jobs.iter().find(|j| j.job_id == job_id).unwrap();
                let TranscodeJobPhase::Completed(report) = &job.phase else {
                    panic!("expected completed job {job_id}, got {:?}", job.phase);
                };
                assert_eq!((report.completed, report.failed, report.skipped), (0, 1, 0));
            });
            let has_temp_files = std::fs::read_dir(&dest).unwrap().any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains(".rv-tmp-")
            });
            assert!(!has_temp_files, "failed preset left temp files in dest");
            continue;
        }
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
        match preset.id {
            TranscodePresetId::Wav | TranscodePresetId::W64 => {
                assert_eq!(probe.codec, "pcm_s24le", "{:?}", preset.id);
                assert_eq!(probe.bit_depth, Some(24), "{:?}", preset.id);
            }
            TranscodePresetId::Aiff => {
                assert_eq!(probe.codec, "pcm_s24be", "{:?}", preset.id);
                assert_eq!(probe.bit_depth, Some(24), "{:?}", preset.id);
            }
            _ => {
                assert_eq!(probe.codec, preset.codec, "{:?}", preset.id);
            }
        }
        assert_eq!(probe.channels, Some(2));
        assert!(probe.duration_ms > 0);
    }
    assert_eq!(presets.len(), 11);
    let expected_dest_count = 1 + output_paths.len();
    assert_eq!(
        std::fs::read_dir(&dest).unwrap().count(),
        expected_dest_count
    );
    assert_eq!(std::fs::read(&source).unwrap(), original);
    assert_eq!(std::fs::read(&collision).unwrap(), b"existing output");
    assert!(output_paths.contains(&dest.join("source (1).wav").canonicalize().unwrap()));

    // Corrupt WAV reports failure cleanly without leaving temp files.
    std::fs::write(source, b"invalid WAV").unwrap();
    let fail_job = cx.read(|cx| {
        boot.state
            .read(cx)
            .app()
            .transcode_enqueue(EnqueueTranscodeInput {
                preset_id: TranscodePresetId::Flac,
                dest_dir: Some(dest.clone()),
                conflict_policy: Default::default(),
                preset_config: None,
                worklist_id: boot.state.read(cx).active_worklist_id(),
                track_ids: ids,
                mastering: Default::default(),
            })
            .expect("enqueue corrupt wav")
    });
    until(cx, |cx| {
        render(cx, boot.window);
        cx.read(|cx| {
            boot.state
                .read(cx)
                .app()
                .transcode_jobs_snapshot()
                .iter()
                .find(|j| j.job_id == fail_job)
                .is_some_and(|j| matches!(j.phase, TranscodeJobPhase::Completed(_)))
        })
    });
    assert_eq!(
        std::fs::read_dir(dest).unwrap().count(),
        expected_dest_count
    );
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
            seed_one_track(state, cx, row)
        })
    });
    let job_id = cx.read(|cx| {
        boot.state
            .read(cx)
            .app()
            .transcode_enqueue(EnqueueTranscodeInput {
                preset_id: TranscodePresetId::Mp3Cbr320,
                dest_dir: Some(dest.clone()),
                conflict_policy: Default::default(),
                preset_config: None,
                worklist_id: None,
                track_ids: vec![track],
                mastering: Default::default(),
            })
            .expect("enqueue slow job")
    });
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

    // Closing the monitor CanvasBlock (in Edit Layout mode) does not abort AppService's background
    // transcode queue or clear the global quit guard.
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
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
            state.set_editing_layout(true, cx);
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
    until(cx, |cx| {
        render(cx, boot.window);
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
            vec![id1, id2]
        })
    });
    let job_id = cx.read(|cx| {
        boot.state
            .read(cx)
            .app()
            .transcode_enqueue(EnqueueTranscodeInput {
                preset_id: TranscodePresetId::Flac,
                dest_dir: Some(dest.clone()),
                conflict_policy: Default::default(),
                preset_config: None,
                worklist_id: None,
                track_ids: ids,
                mastering: Default::default(),
            })
            .expect("enqueue 2-track batch")
    });
    until(cx, |cx| {
        render(cx, boot.window);
        dest.join("first.flac").exists()
    });
    wait_for_element(
        cx,
        boot.window,
        format!("transcode-queue-cancel-{queue_tab}-{job_id}"),
    );
    cx.update_window(boot.window, |_, window, cx| {
        window.click(format!("transcode-queue-cancel-{queue_tab}-{job_id}"), cx);
    })
    .unwrap();
    until(cx, |cx| {
        render(cx, boot.window);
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
    // with status badge without launching FFmpeg.
    let job_id = cx.read(|cx| {
        let app = boot.state.read(cx).app();
        app.transcode_enqueue(EnqueueTranscodeInput {
            preset_id: TranscodePresetId::Mp3Cbr320,
            dest_dir: None,
            conflict_policy: Default::default(),
            preset_config: None,
            worklist_id: None,
            track_ids: vec![ids[0]],
            mastering: Default::default(),
        })
        .unwrap()
    });
    wait_for_element(
        cx,
        boot.window,
        format!("transcode-queue-status-{queue_tab}-{job_id}"),
    );

    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            run_tool_command(state, DISPATCH_ENTRY, "add", ids.clone(), cx);
        });
    });
    let dtab = dispatch_tab_id(cx, &boot.state);
    let (dwin, _) = open_pane::<TranscodeDispatchView>(cx, &boot.state, &dtab);
    wait_for_element(cx, dwin, format!("transcode-dispatch-start-{dtab}"));

    for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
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
            let pane_id = format!("transcode-dispatch-pane-{dtab}");
            assert_within_viewport(window, &[pane_id.as_str()]);
            assert_no_unexpected_text_overlap(window, Some(&pane_id));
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
            let queue_pane = format!("transcode-queue-pane-{queue_tab}");
            assert_no_unexpected_text_overlap(window, Some(&queue_pane));
        })
        .unwrap();
    }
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
            ..Default::default()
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
            state.set_editing_layout(true, cx);
            state.close_canvas_tabs_by_id(
                &["tab-chat-new".to_owned(), "tab-lyrics-live".to_owned()],
                cx,
            );
            state.set_editing_layout(false, cx);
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

    // add_canvas_block deduplicates the singleton queue block in Edit Mode, while
    // launch_default_entry opens and deduplicates a standalone ToolWindow without altering canvas.
    let (focused_canvas, first_win, second_win, ws_tabs) = cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
            let focused_canvas = state.add_canvas_block(QUEUE_ENTRY, cx);
            state.set_editing_layout(false, cx);
            let first_win = state.launch_default_entry(QUEUE_ENTRY, None, cx);
            let second_win = state.launch_default_entry(QUEUE_ENTRY, None, cx);
            let ws_tabs = state.workspace().tabs.len();
            (focused_canvas, first_win, second_win, ws_tabs)
        })
    });
    assert_eq!(focused_canvas.as_deref(), Some(tab.as_str()));
    assert!(first_win.is_some());
    assert_ne!(first_win.as_deref(), Some(tab.as_str()));
    assert_eq!(first_win, second_win);
    assert!(cx.read(|cx| boot.state.read(cx).workspace().tabs.contains_key(&tab)));
    assert_eq!(
        cx.read(|cx| {
            boot.state
                .read(cx)
                .tool_windows()
                .values()
                .filter(|tw| tw.entry_id == QUEUE_ENTRY)
                .count()
        }),
        1
    );
    let _ = ws_tabs;

    // Closing the queue block restores transcode.queue to the Add Block palette.
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_editing_layout(true, cx);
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

    // Cmd+T / Ctrl+T opens the singleton transcode.dispatch ToolWindow for selected track.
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
fn transcode_user_preset_naming_template_and_sample_rate_end_to_end(cx: &mut TestAppContext) {
    let _ffmpeg = require_media_tool("ffmpeg", resolve_ffmpeg_binary);
    let ffprobe = require_media_tool("ffprobe", resolve_ffprobe_binary);
    let boot = boot(cx);
    let queue_tab = place_queue_block(cx, &boot);

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("aria.wav");
    let dest = dir.path().join("out");
    std::fs::create_dir(&dest).unwrap();
    write_wav_seconds(&source, 1);
    import(cx, &boot.state, vec![source.display().to_string()]);
    let ids = track_ids(cx, &boot.state);
    assert_eq!(ids.len(), 1);

    let (app, handle) = cx.read(|cx| {
        let state = boot.state.read(cx);
        (state.app().clone(), state.tokio_handle().clone())
    });
    handle
        .block_on(app.update_tags(rv_core::UpdateTagsInput {
            source: Some(rv_core::EditSource::UiSingle),
            summary: "tag for naming template".into(),
            edits: vec![rv_core::TrackEditPlan {
                track_id: ids[0],
                fields: std::collections::BTreeMap::from([
                    (
                        "ARTIST".into(),
                        rv_core::FieldAction::Set {
                            values: vec!["Glenn Gould".into()],
                        },
                    ),
                    (
                        "ALBUM".into(),
                        rv_core::FieldAction::Set {
                            values: vec!["Goldberg".into()],
                        },
                    ),
                    (
                        "TITLE".into(),
                        rv_core::FieldAction::Set {
                            values: vec!["Aria".into()],
                        },
                    ),
                    (
                        "TRACKNUMBER".into(),
                        rv_core::FieldAction::Set {
                            values: vec!["1".into()],
                        },
                    ),
                ]),
                cover: None,
            }],
        }))
        .expect("seed tags");

    let mut preset = rv_core::TranscodePresetConfig::builtin_defaults()
        .into_iter()
        .next()
        .expect("default flac preset");
    preset.id = "custom-naming-flac".into();
    preset.name = "Custom Naming FLAC".into();
    preset.format = rv_core::TranscodeTargetFormat::Flac;
    preset.target_sample_rate_hz = Some(44_100);
    preset.naming_template = "{artist}/{album}/{track}. {title}".into();
    preset.output_dir = rv_core::TranscodeOutputDirPolicy::CustomDir {
        path: dest.display().to_string(),
    };

    let job_id = cx.read(|cx| {
        boot.state
            .read(cx)
            .app()
            .transcode_enqueue(EnqueueTranscodeInput {
                preset_id: TranscodePresetId::Flac,
                dest_dir: Some(dest.clone()),
                conflict_policy: preset.conflict_policy,
                preset_config: Some(preset),
                worklist_id: boot.state.read(cx).active_worklist_id(),
                track_ids: ids.clone(),
                mastering: Default::default(),
            })
            .expect("enqueue custom-named transcode job")
    });

    until(cx, |cx| {
        render(cx, boot.window);
        cx.read(|cx| {
            boot.state
                .read(cx)
                .app()
                .transcode_jobs_snapshot()
                .iter()
                .find(|j| j.job_id == job_id)
                .is_some_and(|j| matches!(j.phase, TranscodeJobPhase::Completed(_)))
        })
    });
    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, _| {
        assert!(
            window
                .find(format!("transcode-queue-job-{queue_tab}-{job_id}"))
                .visible()
        );
    })
    .unwrap();

    let expected = dest
        .join("Glenn Gould")
        .join("Goldberg")
        .join("01. Aria.flac");
    assert!(
        expected.is_file(),
        "expected templated output at {}",
        expected.display()
    );
    let probed = handle
        .block_on(probe_audio_file(&expected, Some(&ffprobe)))
        .expect("probe templated flac output");
    assert_eq!(probed.container, "flac");
    assert_eq!(probed.sample_rate, Some(44_100));
}
