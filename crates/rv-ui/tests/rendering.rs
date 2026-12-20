#![forbid(unsafe_code)]
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::unwrap_used,
    reason = "a custom test harness (`harness = false`): every function is test code that reports \
              its own cases and fails by panicking, which Clippy's in-test exemptions cannot see; \
              without a headless renderer the module compiles away, so this cannot be an `expect`"
)]
//! Real offscreen GPU pixel verification suite for `rv-ui`.
//!
//! Uses GPUI's native offscreen renderer (Metal on macOS, WGPU on Linux) via
//! `HeadlessAppContext::with_platform(..., gpui_kit::platform::current_headless_renderer)`
//! and `cx.capture_screenshot(handle)`.
//!
//! Set `RV_RENDERING_DUMP_DIR=<dir>` to dump captured PNGs and amplified
//! `|a - b| * 4` red pixel-diff heatmaps.

fn main() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    rendering::run();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    println!("rendering: skipped; GPUI does not supply a headless renderer on this platform");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod rendering {
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use gpui_kit::base::input::InputState;
    use gpui_kit::base::text::TextView;
    use gpui_kit::base::{IndexPath, LayoutDirection};
    use gpui_kit::prelude::*;
    use gpui_kit::test::{TestQueryExt, TestSupportExt, TestWindowExt};
    use gpui_kit::{
        AnyWindowHandle, App, AppContext, Bounds, Context, Entity, HeadlessAppContext, Pixels,
        Point, Render, RenderImage, Rgba, SharedString, Window, div, point, px, size,
    };
    use image::{Frame, RgbaImage};
    use rv_app::{AppService, AppServiceConfig};
    use rv_audio::PlayerStatus;
    use rv_components::badges::{AlertBanner, AlertTone, BadgeVariant, StatusBadge};
    use rv_components::{
        CodeCard, ControlSize, CoverArt, CoverSize, MonoButton, MonoButtonVariant, MonoInput,
        MonoSelect, SelectableCard, SurfaceCard, TrackSlider,
    };
    use rv_components::{SelectItem, SelectState, SliderState};
    use rv_core::{
        CanvasItem, ColorThemeId, CreateProviderInput, GridRect, LayoutPresetId, Locale,
        ModelSource, ProviderKind, ProviderModelEntry, TabRecord, ThemePreference, UiFontSize,
        WorkspaceState,
    };
    use rv_db::NewTrack;
    use rv_plugin_api::Invocation;
    use rv_plugin_chat::test_support::ChatView;
    use rv_plugin_spectrogram::test_support::SpectrogramView;
    use rv_ui::state::{SettingsTab, WorkbenchState};
    use rv_ui::ui_tree_audit::{
        assert_no_unexpected_text_overlap, assert_visible_not_clipped, assert_within_viewport,
    };
    use rv_ui::{AppRootView, actions};
    use rv_ui_kit::assets::ReelvoxAssets;
    use rv_ui_kit::theme;
    use rv_ui_kit::theme::ActiveShellTheme as _;
    use serde_json::json;

    static SHOT_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn headless_context() -> HeadlessAppContext {
        let mut cx = HeadlessAppContext::with_platform(
            gpui_kit::platform::current_platform(true).text_system(),
            Arc::new(ReelvoxAssets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            rv_components::init(cx);
            // Every offscreen pixel probe must capture settled frame-1 output: reduced motion
            // finishes every transition, presence reveal, spring, and entrance animation at once,
            // so a hover probe never races a 100 ms dwell or a mid-flight fade.
            cx.set_reduce_motion(true);
            rv_ui::init_devtools(cx);
        });
        cx
    }

    fn open_offscreen_window<V: Render + 'static>(
        cx: &mut HeadlessAppContext,
        window_size: (f32, f32),
        build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
    ) -> (AnyWindowHandle, Entity<V>) {
        let mut built = None;
        let handle: AnyWindowHandle = cx
            .open_window(size(px(window_size.0), px(window_size.1)), |window, cx| {
                let view = cx.new(|cx| build(window, cx));
                built = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .expect("open offscreen window")
            .into();
        let view = built.expect("open_offscreen_window ran its builder");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        })
        .expect("initial offscreen render");
        (handle, view)
    }

    struct Capture {
        width: u32,
        height: u32,
        scale: f32,
        raw: Vec<u8>,
    }

    impl Capture {
        fn take(cx: &mut HeadlessAppContext, handle: AnyWindowHandle, label: &str) -> Self {
            let scale = cx
                .update_window(handle, |_, window, _| window.scale_factor())
                .expect("window scale factor");
            let image = cx
                .capture_screenshot(handle)
                .expect("offscreen GPU screenshot capture must succeed");
            if let Ok(dir) = std::env::var("RV_RENDERING_DUMP_DIR")
                && !dir.trim().is_empty()
            {
                std::fs::create_dir_all(&dir).expect("create RV_RENDERING_DUMP_DIR");
                let n = SHOT_SEQ.fetch_add(1, Ordering::Relaxed);
                let out = Path::new(&dir).join(format!("{n:02}-{label}.png"));
                image.save(&out).expect("save screenshot PNG");
            }
            let (width, height) = image.dimensions();
            Self {
                width,
                height,
                scale,
                raw: image.into_raw(),
            }
        }

        fn device(&self, value: Pixels) -> i32 {
            (value.as_f32() * self.scale).round() as i32
        }

        fn clamp_x(&self, x: i32) -> i32 {
            x.clamp(0, self.width as i32 - 1)
        }

        fn clamp_y(&self, y: i32) -> i32 {
            y.clamp(0, self.height as i32 - 1)
        }

        fn rgb(&self, x: i32, y: i32) -> [i32; 3] {
            let cx = self.clamp_x(x) as u32;
            let cy = self.clamp_y(y) as u32;
            let idx = ((cy * self.width + cx) * 4) as usize;
            [
                i32::from(self.raw[idx]),
                i32::from(self.raw[idx + 1]),
                i32::from(self.raw[idx + 2]),
            ]
        }

        fn luma(&self, x: i32, y: i32) -> f32 {
            let [r, g, b] = self.rgb(x, y);
            0.2126 * (r as f32) + 0.7152 * (g as f32) + 0.0722 * (b as f32)
        }

        fn changed_pixels_in(&self, other: &Self, bounds: Bounds<Pixels>) -> usize {
            let left = self.clamp_x(self.device(bounds.left()));
            let right = self.clamp_x(self.device(bounds.right()));
            let top = self.clamp_y(self.device(bounds.top()));
            let bottom = self.clamp_y(self.device(bounds.bottom()));
            let mut count = 0;
            for y in top..bottom {
                for x in left..right {
                    if max_channel_diff(self.rgb(x, y), other.rgb(x, y)) > 4 {
                        count += 1;
                    }
                }
            }
            count
        }

        fn changed_pixels_outside(&self, other: &Self, bounds: Bounds<Pixels>) -> usize {
            let left = self.device(bounds.left());
            let right = self.device(bounds.right());
            let top = self.device(bounds.top());
            let bottom = self.device(bounds.bottom());
            let mut count = 0;
            for y in 0..self.height as i32 {
                for x in 0..self.width as i32 {
                    let inside = x >= left && x < right && y >= top && y < bottom;
                    if !inside && max_channel_diff(self.rgb(x, y), other.rgb(x, y)) > 2 {
                        count += 1;
                    }
                }
            }
            count
        }

        /// Build an amplified `|a - b| * 4` red pixel-diff heatmap image.
        fn amplified_red_diff_heatmap(&self, other: &Self) -> RgbaImage {
            let w = self.width.min(other.width);
            let h = self.height.min(other.height);
            let mut heatmap = RgbaImage::new(w, h);
            for y in 0..h {
                for x in 0..w {
                    let a = self.rgb(x as i32, y as i32);
                    let b = other.rgb(x as i32, y as i32);
                    let diff = max_channel_diff(a, b);
                    let amp = (diff * 4).min(255) as u8;
                    let base = ((a[0] + a[1] + a[2]) / 18) as u8;
                    let pixel = if amp > 0 {
                        image::Rgba([amp, base / 2, base / 2, 255])
                    } else {
                        image::Rgba([base, base, base, 255])
                    };
                    heatmap.put_pixel(x, y, pixel);
                }
            }
            heatmap
        }

        fn maybe_dump_diff(&self, other: &Self, label: &str) {
            if let Ok(dir) = std::env::var("RV_RENDERING_DUMP_DIR")
                && !dir.trim().is_empty()
            {
                std::fs::create_dir_all(&dir).expect("create RV_RENDERING_DUMP_DIR");
                let n = SHOT_SEQ.fetch_add(1, Ordering::Relaxed);
                let out = Path::new(&dir).join(format!("{n:02}-diff-{label}.png"));
                self.amplified_red_diff_heatmap(other)
                    .save(&out)
                    .expect("save amplified red pixel-diff heatmap");
            }
        }
    }

    fn max_channel_diff(a: [i32; 3], b: [i32; 3]) -> i32 {
        (a[0] - b[0])
            .abs()
            .max((a[1] - b[1]).abs())
            .max((a[2] - b[2]).abs())
    }

    fn near_rgba(pixel: [i32; 3], target: Rgba, tolerance: i32) -> bool {
        let expected = [target.r, target.g, target.b].map(|c| (c * 255.0).round() as i32);
        max_channel_diff(pixel, expected) <= tolerance
    }

    fn fixture_track(index: i64, title: &str, artist: &str, album: &str) -> NewTrack {
        NewTrack {
            path: format!("/virtual/music/{index:02}-{title}.flac"),
            track_key: format!("render-track-{index}"),
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size: 48_000_000,
            mtime: 1_700_000_000,
            container: "flac".into(),
            codec: "flac".into(),
            duration_ms: 215_000,
            bitrate: Some(1_411),
            sample_rate: Some(96_000),
            channels: Some(2),
            bit_depth: Some(24),
            title: Some(title.into()),
            artist: Some(artist.into()),
            album: Some(album.into()),
            album_artist: Some(artist.into()),
            genre: Some("Jazz".into()),
            year: Some(2024),
            track_no: Some(index),
            track_total: Some(3),
            disc_no: Some(1),
            disc_total: Some(1),
            comment: None,
            has_cover: true,
            cover_hash: Some(format!("cover-{index}")),
            tags: Default::default(),
            writable: true,
            scan_error: None,
        }
    }

    struct ShellHarness {
        _dir: tempfile::TempDir,
        _runtime: tokio::runtime::Runtime,
        cx: HeadlessAppContext,
        handle: AnyWindowHandle,
        view: Entity<AppRootView>,
        state: Entity<WorkbenchState>,
        track_ids: Vec<i64>,
    }

    fn boot_shell(window_size: (f32, f32), initial_theme: ThemePreference) -> ShellHarness {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("tokio runtime");
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("in-memory app service"),
        );
        app.set_settings(rv_core::SettingsPatch {
            workspace: Some(Some(WorkspaceState::default())),
            ..rv_core::SettingsPatch::default()
        })
        .expect("seed default test workspace");
        let _ = app
            .providers_create(rv_core::CreateProviderInput {
                kind: rv_core::ProviderKind::Openai,
                name: "Render Provider".into(),
                api_url: Some("http://127.0.0.1:9/v1".into()),
                models_url: None,
                openai_api_mode: None,
                models: Some(vec![ProviderModelEntry {
                    id: "gpt-4o-mini".into(),
                    display_name: None,
                    source: ModelSource::Manual,
                    supported_reasoning_efforts: vec![],
                    enabled: true,
                }]),
                options: None,
                enabled: Some(true),
                api_key: Some("sk-render".into()),
            })
            .expect("seed render provider");
        let tracks = [
            fixture_track(1, "Blue in Green", "Miles Davis", "Kind of Blue"),
            fixture_track(
                2,
                "Merry Christmas Mr. Lawrence",
                "Ryuichi Sakamoto",
                "1996",
            ),
            fixture_track(3, " Clair de Lune", "Claude Debussy", "Suite bergamasque"),
        ];
        let report = app.repo().upsert_tracks(&tracks).expect("upsert tracks");
        let track_ids: Vec<i64> = tracks
            .iter()
            .map(|t| report.track_ids_by_key[&t.track_key])
            .collect();
        let wl = app.list_worklists().expect("initial worklists")[0].id;
        app.add_tracks(&rv_core::WorklistTracksParams {
            worklist_id: wl,
            track_ids: track_ids.clone(),
        })
        .expect("seed worklist");
        app.create_worklist(&rv_core::CreateWorklistParams {
            name: "Vinyl Rips".into(),
            insert_at: None,
            watched_root_path: None,
            column_preset_id: None,
        })
        .expect("seed second worklist");

        let mut cx = headless_context();
        let rt_handle = runtime.handle().clone();
        let state = cx.update(|cx| {
            let state = cx.new(|cx| {
                WorkbenchState::new_with_library_loading(Arc::clone(&app), rt_handle, true, cx)
            });
            state.update(cx, |state, cx| {
                assert_eq!(state.active_worklist_id(), Some(wl));
                assert_eq!(state.tracks_page().rows.len(), track_ids.len());

                for (idx, &tid) in track_ids.iter().enumerate() {
                    let color = match idx {
                        0 => [52, 118, 196, 255],
                        1 => [186, 84, 68, 255],
                        _ => [64, 152, 118, 255],
                    };
                    let buf = RgbaImage::from_pixel(64, 64, image::Rgba(color));
                    let img = Arc::new(RenderImage::new([Frame::new(buf)]));
                    state.seed_cover_image(tid, Some(&format!("cover-{}", idx + 1)), img, cx);
                }

                let first_row = state.tracks_page().rows.first().cloned();
                let mut snap = state.playback_snapshot().player_state.clone();
                snap.status = PlayerStatus::Playing;
                snap.track_id = Some(track_ids[0]);
                snap.duration = 215.0;
                snap.current_time = 84.0;
                snap.volume = 0.80;
                state.set_playback_preview(snap, first_row, cx);

                state.set_theme(initial_theme, cx);
                state.note_viewport(f64::from(window_size.0), f64::from(window_size.1));
            });
            actions::install_workbench(&state, cx);
            actions::register_app_actions(cx);
            actions::bind_global_keys(cx);
            state
        });

        let state_for_win = state.clone();
        let (handle, view) = open_offscreen_window(&mut cx, window_size, move |window, cx| {
            AppRootView::new(state_for_win, window, cx)
        });
        wait_for_library_cell(&mut cx, handle, track_ids[0]);

        ShellHarness {
            _dir: dir,
            _runtime: runtime,
            cx,
            handle,
            view,
            state,
            track_ids,
        }
    }

    fn wait_for_library_element(
        cx: &mut HeadlessAppContext,
        handle: AnyWindowHandle,
        element_id: &str,
    ) {
        let target = element_id.to_owned();
        let mut ready = false;
        for _ in 0..200 {
            cx.advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
            ready = cx
                .update_window(handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                    window.try_find(target.clone()).is_some()
                })
                .expect("query library element");
            if ready {
                break;
            }
        }
        assert!(ready, "timed out waiting for library element {target}");
    }

    fn wait_for_library_cell(cx: &mut HeadlessAppContext, handle: AnyWindowHandle, track_id: i64) {
        wait_for_library_element(cx, handle, &format!("cell-title-{track_id}"));
    }

    fn activate_chat(
        cx: &mut HeadlessAppContext,
        state: &Entity<WorkbenchState>,
        handle: AnyWindowHandle,
    ) {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                if state.active_canvas_tab_for_plugin("chat", cx).is_some() {
                    return;
                }
                if let Some(id) = state
                    .workspace()
                    .tabs
                    .values()
                    .find(|t| t.plugin == "chat")
                    .map(|t| t.id.clone())
                {
                    state.activate_canvas_tab(&id, cx);
                } else {
                    state.set_editing_layout(true, cx);
                    let _ = state.add_canvas_block("chat", cx);
                    state.set_editing_layout(false, cx);
                }
            });
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        })
        .expect("render active chat tab");
    }

    fn mounted_chat(
        view: &Entity<AppRootView>,
        state: &Entity<WorkbenchState>,
        cx: &gpui_kit::App,
    ) -> Entity<ChatView> {
        let tab = state
            .read(cx)
            .active_canvas_tab_for_plugin("chat", cx)
            .expect("active chat tab");
        assert_eq!(tab.plugin, "chat");
        view.read(cx)
            .mounted_view_for_test(&tab.id)
            .expect("mounted chat tab")
            .downcast()
            .expect("chat plugin pane")
    }

    fn shell_light_and_dark_theme_contrast_and_deterministic_pixels() {
        let mut harness = boot_shell((1280.0, 800.0), ThemePreference::Dark);
        activate_chat(&mut harness.cx, &harness.state, harness.handle);
        harness.cx.update(|cx| {
            let chat = mounted_chat(&harness.view, &harness.state, cx);
            chat.update(cx, |pane, cx| pane.seed_catalog_sync(cx));
        });
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
            })
            .unwrap();

        let dark_first = Capture::take(&mut harness.cx, harness.handle, "shell-dark-1");
        let dark_second = Capture::take(&mut harness.cx, harness.handle, "shell-dark-2");
        assert!(
            dark_first.raw == dark_second.raw,
            "identical rv-ui shell frames must render deterministically"
        );

        let (dark_bg_expected, title_cell_bounds) = harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                let bg = Rgba::from(harness.state.read(cx).mono_theme().bg);
                // A retained table can paint pixels without re-registering its text this frame.
                let title = window.find(format!("cell-title-{}", harness.track_ids[0]));
                assert!(title.visible());
                assert_eq!(title.label(), Some("Blue in Green"));
                (bg, title.bounds().inset(px(2.)))
            })
            .unwrap();

        // Sample empty table area below the 3 seeded rows.
        let table_bounds = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                window.find("library-track-table").bounds()
            })
            .unwrap();
        let sample_x = dark_first.device(table_bounds.left() + px(24.0));
        let sample_y = dark_first.device(table_bounds.bottom() - px(24.0));
        assert!(
            near_rgba(dark_first.rgb(sample_x, sample_y), dark_bg_expected, 10),
            "dark table background pixel {:?} did not match theme bg {:?}",
            dark_first.rgb(sample_x, sample_y),
            dark_bg_expected
        );
        let dark_bg_luma = dark_first.luma(sample_x, sample_y);
        assert!(
            dark_bg_luma < 45.0,
            "expected dark background luma < 45, got {dark_bg_luma}"
        );

        // The inset excludes the cell edges when sampling glyph contrast.
        let dark_ink_max_contrast = max_contrast_in_bounds(
            &dark_first,
            title_cell_bounds,
            dark_first.rgb(sample_x, sample_y),
        );
        assert!(
            dark_ink_max_contrast >= 110,
            "dark mode track title glyphs must contrast strongly with background (got {dark_ink_max_contrast}/255)"
        );

        // Switch to Light mode and verify background/foreground inversion.
        harness.cx.update(|cx| {
            harness
                .state
                .update(cx, |state, cx| state.set_theme(ThemePreference::Light, cx));
        });
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
        let light = Capture::take(&mut harness.cx, harness.handle, "shell-light");
        dark_first.maybe_dump_diff(&light, "shell-dark-vs-light");

        let light_bg_luma = light.luma(sample_x, sample_y);
        assert!(
            light_bg_luma > 210.0,
            "expected light background luma > 210, got {light_bg_luma}"
        );
        assert!(
            light_bg_luma - dark_bg_luma >= 165.0,
            "expected >= 165 luma separation between light ({light_bg_luma}) and dark ({dark_bg_luma})"
        );
        let light_ink_max_contrast =
            max_contrast_in_bounds(&light, title_cell_bounds, light.rgb(sample_x, sample_y));
        assert!(
            light_ink_max_contrast >= 110,
            "light mode track title glyphs must contrast strongly with background (got {light_ink_max_contrast}/255)"
        );
    }

    /// Brightest luminance shift across the top 8 device pixels of a card, relative to its own
    /// fill. Dark-mode `ring_rim` raises this; a Light-mode hairline border lowers it.
    fn top_edge_rim_delta(capture: &Capture, bounds: Bounds<Pixels>) -> f32 {
        let center_x = capture.device(bounds.left() + bounds.size.width * 0.5);
        let fill = capture.luma(
            center_x,
            capture.device(bounds.top() + bounds.size.height * 0.5),
        );
        let top = capture.clamp_y(capture.device(bounds.top()));
        let mut best = f32::MIN;
        for step in 0..8 {
            best = best.max(capture.luma(center_x, top + step) - fill);
        }
        best
    }

    /// Pixels whose colour changed between an inner and an outer rectangle (the halo annulus).
    fn changed_pixels_in_annulus(
        capture: &Capture,
        other: &Capture,
        inner: Bounds<Pixels>,
        outer: Bounds<Pixels>,
    ) -> usize {
        let mut count = 0;
        for_each_annulus_pixel(capture, inner, outer, |x, y| {
            if max_channel_diff(capture.rgb(x, y), other.rgb(x, y)) > 4 {
                count += 1;
            }
        });
        count
    }

    /// Warm accent pixels (the focus ring and halo blend toward `theme.focus`) in the annulus.
    ///
    /// The blurred halo is faint by 2-5 px out, so this threshold sits just above the warm tint
    /// of the Light canvas itself (`r - b == 7`).
    fn warm_pixels_in_annulus(
        capture: &Capture,
        inner: Bounds<Pixels>,
        outer: Bounds<Pixels>,
    ) -> usize {
        let mut count = 0;
        for_each_annulus_pixel(capture, inner, outer, |x, y| {
            let [r, g, b] = capture.rgb(x, y);
            if r - b >= 12 && r > g {
                count += 1;
            }
        });
        count
    }

    fn for_each_annulus_pixel(
        capture: &Capture,
        inner: Bounds<Pixels>,
        outer: Bounds<Pixels>,
        mut visit: impl FnMut(i32, i32),
    ) {
        let left = capture.clamp_x(capture.device(outer.left()));
        let right = capture.clamp_x(capture.device(outer.right()));
        let top = capture.clamp_y(capture.device(outer.top()));
        let bottom = capture.clamp_y(capture.device(outer.bottom()));
        let inner_left = capture.device(inner.left());
        let inner_right = capture.device(inner.right());
        let inner_top = capture.device(inner.top());
        let inner_bottom = capture.device(inner.bottom());
        for y in top..bottom {
            for x in left..right {
                if x >= inner_left && x < inner_right && y >= inner_top && y < inner_bottom {
                    continue;
                }
                visit(x, y);
            }
        }
    }

    /// Device pixels inside `bounds` that differ from the canvas colour.
    fn ink_pixels(capture: &Capture, bounds: Bounds<Pixels>, canvas: [i32; 3]) -> usize {
        let left = capture.clamp_x(capture.device(bounds.left()));
        let right = capture.clamp_x(capture.device(bounds.right()));
        let top = capture.clamp_y(capture.device(bounds.top()));
        let bottom = capture.clamp_y(capture.device(bounds.bottom()));
        let mut count = 0;
        for y in top..bottom {
            for x in left..right {
                if max_channel_diff(capture.rgb(x, y), canvas) > 8 {
                    count += 1;
                }
            }
        }
        count
    }

    fn max_contrast_in_bounds(capture: &Capture, bounds: Bounds<Pixels>, bg: [i32; 3]) -> i32 {
        let left = capture.clamp_x(capture.device(bounds.left()));
        let right = capture.clamp_x(capture.device(bounds.right()));
        let top = capture.clamp_y(capture.device(bounds.top()));
        let bottom = capture.clamp_y(capture.device(bounds.bottom()));
        let mut best = 0;
        for y in top..bottom {
            for x in left..right {
                best = best.max(max_channel_diff(capture.rgb(x, y), bg));
            }
        }
        best
    }

    struct AlertProbeView {
        preference: ThemePreference,
        transparent: bool,
    }

    impl Render for AlertProbeView {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let mut mono = theme::MonoTheme::resolve(
                ColorThemeId::ArchivalStone,
                self.preference,
                self.preference == ThemePreference::Dark,
            );
            if self.transparent {
                mono.err = gpui_kit::transparent_black();
            }
            div().size_full().bg(mono.bg).p_4().child(
                AlertBanner::new(
                    "probe-alert",
                    AlertTone::Err,
                    "Unsaved changes",
                    "Save the tag and artwork edits before closing.",
                    mono,
                )
                .compact()
                .action(
                    MonoButton::new("probe-alert-action", "Retry")
                        .size(ControlSize::Compact)
                        .build(&mono, cx),
                ),
            )
        }
    }

    fn alert_banner_paints_readable_content_in_both_themes() {
        for preference in [ThemePreference::Light, ThemePreference::Dark] {
            let mut cx = headless_context();
            cx.update(|cx| {
                theme::apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
                    preference,
                    Locale::EnUs,
                    preference == ThemePreference::Dark,
                    UiFontSize::Default,
                    cx,
                )
            });
            let (handle, view) =
                open_offscreen_window(&mut cx, (540., 160.), move |_, _| AlertProbeView {
                    preference,
                    transparent: false,
                });
            let healthy = Capture::take(&mut cx, handle, "alert-healthy");
            let bounds = cx
                .update_window(handle, |_, window, _| {
                    assert_eq!(window.find("probe-alert").label(), Some("Unsaved changes"));
                    assert!(window.find("probe-alert-action").visible());
                    let banner = window.find("probe-alert").bounds();
                    Bounds::new(
                        banner.origin + gpui_kit::point(px(40.), px(8.)),
                        size(banner.size.width - px(140.), banner.size.height - px(16.)),
                    )
                })
                .unwrap();
            let background = healthy.rgb(
                healthy.device(bounds.left()),
                healthy.device(bounds.bottom() - px(1.)),
            );
            assert!(
                max_contrast_in_bounds(&healthy, bounds, background) >= 60,
                "{preference:?}: alert glyphs must contrast with their background"
            );
            cx.update(|cx| {
                view.update(cx, |view, cx| {
                    view.transparent = true;
                    cx.notify();
                })
            });
            let invisible = Capture::take(&mut cx, handle, "alert-transparent");
            healthy.maybe_dump_diff(&invisible, "alert-glyphs");
            assert!(
                healthy.changed_pixels_in(&invisible, bounds) > 20,
                "{preference:?}: pixel probe must catch invisible Alert text"
            );
        }
    }

    struct TransparencyProbeView {
        input: Entity<InputState>,
        transparent_defect: bool,
    }

    impl Render for TransparencyProbeView {
        fn render(&mut self, _: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let mut mono =
                theme::MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
            if self.transparent_defect {
                mono.fg = gpui_kit::transparent_black();
                mono.ok = gpui_kit::transparent_black();
            }
            div()
                .size_full()
                .bg(mono.bg)
                .text_color(mono.fg)
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    MonoInput::new(&self.input, mono)
                        .id("probe-input")
                        .size(ControlSize::Large)
                        .w(px(220.0)),
                )
                .child(StatusBadge::new(
                    "probe-badge",
                    "FLAC 96kHz",
                    BadgeVariant::Ok,
                    mono,
                ))
        }
    }

    fn transparent_foreground_defect_is_caught_by_pixel_probe() {
        let mut cx = headless_context();
        cx.update(|cx| {
            theme::apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (handle, view) = open_offscreen_window(&mut cx, (300.0, 140.0), |window, cx| {
            let input = cx.new(|cx| InputState::new(window, cx).default_value("Master 24-bit"));
            TransparencyProbeView {
                input,
                transparent_defect: false,
            }
        });

        let healthy = Capture::take(&mut cx, handle, "text-healthy");
        let (input_bounds, badge_bounds) = cx
            .update_window(handle, |_, window, _| {
                assert_eq!(
                    window.within("probe-input").find("input-state").value(),
                    Some("Master 24-bit")
                );
                assert_eq!(window.find("probe-badge").label(), Some("FLAC 96kHz"));
                (
                    window.find("probe-input").bounds(),
                    window.find("probe-badge").bounds(),
                )
            })
            .unwrap();

        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.transparent_defect = true;
                cx.notify();
            });
            window.render_frame(cx);
            // Semantic state remains intact even when glyphs become transparent!
            assert_eq!(
                window.within("probe-input").find("input-state").value(),
                Some("Master 24-bit")
            );
            assert_eq!(window.find("probe-badge").label(), Some("FLAC 96kHz"));
        })
        .unwrap();

        let broken = Capture::take(&mut cx, handle, "text-transparent-defect");
        healthy.maybe_dump_diff(&broken, "healthy-vs-transparent-text");
        assert!(
            healthy.changed_pixels_in(&broken, input_bounds) > 20,
            "pixel probe must detect invisible input text when value() stays unchanged"
        );
        assert!(
            healthy.changed_pixels_in(&broken, badge_bounds) > 20,
            "pixel probe must detect invisible StatusBadge text when aria_label stays unchanged"
        );
    }

    struct MonoButtonsProbe {
        mode: ThemePreference,
    }

    impl Render for MonoButtonsProbe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let mono = theme::MonoTheme::resolve(
                ColorThemeId::ArchivalStone,
                self.mode,
                matches!(self.mode, ThemePreference::Dark),
            );
            div()
                .size_full()
                .bg(mono.bg)
                .text_color(mono.fg)
                .p_4()
                .flex()
                .items_center()
                .gap_4()
                .child(
                    MonoButton::new("btn-primary", "Save")
                        .variant(MonoButtonVariant::Primary)
                        .size(ControlSize::Large)
                        .build(&mono, cx),
                )
                .child(
                    MonoButton::new("btn-secondary", "Cancel")
                        .size(ControlSize::Large)
                        .build(&mono, cx),
                )
                .child(
                    MonoButton::new("btn-ghost", "Inspect")
                        .variant(MonoButtonVariant::Ghost)
                        .size(ControlSize::Large)
                        .build(&mono, cx),
                )
        }
    }

    fn focus_ring_and_button_focus_pixels_appear_on_keyboard_focus(pref: ThemePreference) {
        let mut cx = headless_context();
        let is_dark = matches!(pref, ThemePreference::Dark);
        cx.update(|cx| {
            theme::apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                pref,
                Locale::EnUs,
                is_dark,
                UiFontSize::Default,
                cx,
            );
        });
        let (handle, _) = open_offscreen_window(&mut cx, (360.0, 84.0), move |_, _| {
            MonoButtonsProbe { mode: pref }
        });
        let idle = Capture::take(&mut cx, handle, "buttons-idle");

        for id in ["btn-primary", "btn-secondary", "btn-ghost"] {
            let bounds = cx
                .update_window(handle, |_, window, cx| {
                    window.press("tab", cx);
                    window.render_frame(cx);
                    let snap = window.find(id);
                    assert_eq!(snap.focused(), Some(true), "{id} must own keyboard focus");
                    snap.bounds()
                })
                .unwrap();
            let focused = Capture::take(&mut cx, handle, &format!("buttons-focused-{id}"));
            idle.maybe_dump_diff(&focused, &format!("focus-{pref:?}-{id}"));
            let reach = bounds.dilate(px(5.0));
            let changed_inside = focused.changed_pixels_in(&idle, reach);
            let changed_outside = focused.changed_pixels_outside(&idle, reach);
            assert!(
                changed_inside > 12,
                "keyboard focus on `{id}` ({pref:?}) must paint visible focus ring/line pixels (got {changed_inside})"
            );
            assert_eq!(
                changed_outside, 0,
                "keyboard focus on `{id}` ({pref:?}) leaked {changed_outside} pixels outside its reach"
            );
            if id == "btn-ghost" {
                let interior = Bounds::new(
                    point(bounds.left() + px(4.), bounds.top() + px(4.)),
                    size(
                        (bounds.size.width - px(8.)).max(px(1.)),
                        (bounds.size.height - px(8.)).max(px(1.)),
                    ),
                );
                let interior_changed = focused.changed_pixels_in(&idle, interior);
                assert_eq!(
                    interior_changed, 0,
                    "transparent `{id}` ({pref:?}) must paint a hollow focus border without flooding its interior ({interior_changed} interior pixels changed)"
                );
            }
        }
    }

    fn active_worklist_and_canvas_tab_highlight_pixels() {
        let mut harness = boot_shell((1280.0, 800.0), ThemePreference::Dark);
        let wl_ids: Vec<i64> = harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.activate_canvas_tab("tab-lyrics-live", cx);
                state.set_editing_layout(true, cx);
                state.worklists().iter().map(|w| w.id).collect()
            })
        });
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
            })
            .unwrap();

        let (edit_active, add_inactive) = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                (
                    window.find("titlebar-finish-editing").bounds(),
                    window.find("titlebar-add-block").bounds(),
                )
            })
            .unwrap();
        let edit = Capture::take(&mut harness.cx, harness.handle, "tabs-edit-mode");
        let active_bg = edit.rgb(
            edit.device(edit_active.left() + px(4.)),
            edit.device(edit_active.center().y),
        );
        let inactive_bg = edit.rgb(
            edit.device(add_inactive.left() + px(4.)),
            edit.device(add_inactive.center().y),
        );
        assert!(
            max_channel_diff(active_bg, inactive_bg) >= 24,
            "Dark-theme active titlebar edit-finish control must sharply contrast inactive add-block button; active={active_bg:?}, inactive={inactive_bg:?}"
        );

        // Worklist tabs live inside the library tile body, which Edit Mode shields with an
        // `occlude()` grab overlay, so tab-switch repaint probes run in Normal Mode.
        harness.cx.update(|cx| {
            harness
                .state
                .update(cx, |state, cx| state.set_editing_layout(false, cx));
        });
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
            })
            .unwrap();
        let (wl0_bounds, wl1_bounds, dt0_bounds, dt1_bounds) = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                (
                    window.find(format!("worklist-tab-{}", wl_ids[0])).bounds(),
                    window.find(format!("worklist-tab-{}", wl_ids[1])).bounds(),
                    window.find("canvas-tab-tab-lyrics-live").bounds(),
                    window.find("canvas-tab-tab-chat-new").bounds(),
                )
            })
            .unwrap();
        let before = Capture::take(&mut harness.cx, harness.handle, "tabs-first-active");

        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.click(format!("worklist-tab-{}", wl_ids[1]), cx);
                harness.state.update(cx, |state, cx| {
                    state.activate_canvas_tab("tab-chat-new", cx)
                });
                window.render_frame(cx);
            })
            .unwrap();
        harness.cx.run_until_parked();
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .unwrap();
        let after = Capture::take(&mut harness.cx, harness.handle, "tabs-second-active");
        before.maybe_dump_diff(&after, "active-tab-switch");

        assert!(
            before.changed_pixels_in(&after, wl0_bounds) > 20
                && before.changed_pixels_in(&after, wl1_bounds) > 20,
            "switching active worklist tab must repaint active tab highlight on both tabs"
        );
        assert!(
            before.changed_pixels_in(&after, dt0_bounds) > 16
                && before.changed_pixels_in(&after, dt1_bounds) > 16,
            "switching active canvas group tab must repaint active tab highlight on both tabs"
        );
    }

    fn assert_row_selection_highlight_pixels(preference: ThemePreference) {
        let label = match preference {
            ThemePreference::Dark => "dark",
            ThemePreference::Light => "light",
            ThemePreference::System => "system",
        };
        let mut harness = boot_shell((1280.0, 760.0), preference);
        let row_ids = harness.track_ids.clone();
        let rows: Vec<Bounds<Pixels>> = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                row_ids
                    .iter()
                    .map(|id| window.find(format!("track-row-{id}")).bounds())
                    .collect()
            })
            .unwrap();
        let unselected = Capture::take(
            &mut harness.cx,
            harness.handle,
            &format!("rows-{label}-unselected"),
        );

        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.click(format!("track-row-{}", row_ids[1]), cx);
                // Move pointer off the row so we assert persistent selection fill rather than hover fill.
                window.hover("top-titlebar", cx);
                window.render_frame(cx);
                assert_eq!(
                    window.find(format!("track-row-{}", row_ids[1])).selected(),
                    Some(true)
                );
            })
            .unwrap();
        let selected = Capture::take(
            &mut harness.cx,
            harness.handle,
            &format!("rows-{label}-second-selected"),
        );
        unselected.maybe_dump_diff(&selected, &format!("library-row-selection-{label}"));

        assert!(
            selected.changed_pixels_in(&unselected, rows[1]) > 200,
            "{label}: selected track row must paint its selection highlight background"
        );
        // Sample background padding near trailing edge and confirm no bottom underline border.
        let fill_x = selected.device(rows[1].right() - px(12.0));
        let fill_y = selected.device(rows[1].center().y);
        let sel_fill = selected.rgb(fill_x, fill_y);
        assert!(
            max_channel_diff(sel_fill, unselected.rgb(fill_x, fill_y)) >= 16,
            "{label}: selection fill pixel {sel_fill:?} must strongly contrast unselected zebra fill {:?}",
            unselected.rgb(fill_x, fill_y)
        );
        let bottom_y = selected.device(rows[1].bottom() - px(0.5));
        let bottom_rgb = selected.rgb(fill_x, bottom_y);
        assert!(
            max_channel_diff(bottom_rgb, sel_fill) <= 2,
            "{label}: selected row must not paint a bottom underline border; bottom={bottom_rgb:?}, fill={sel_fill:?}"
        );
        assert_eq!(
            selected.rgb(
                selected.device(rows[2].right() - px(12.0)),
                selected.device(rows[2].center().y)
            ),
            unselected.rgb(
                unselected.device(rows[2].right() - px(12.0)),
                unselected.device(rows[2].center().y)
            ),
            "{label}: unselected sibling row must keep its original background fill"
        );
    }

    fn library_table_row_selection_highlight_pixels() {
        assert_row_selection_highlight_pixels(ThemePreference::Dark);
        assert_row_selection_highlight_pixels(ThemePreference::Light);
    }

    fn library_table_overflow_scrollbars_paint_pixels() {
        let mut harness = boot_shell((960.0, 480.0), ThemePreference::Dark);
        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                let mut ws = state.workspace().clone();
                ws.items.retain(|item| match item {
                    CanvasItem::Block { tab_id, .. } => {
                        tab_id == "tab-library-main" || tab_id == "tab-player-live"
                    }
                    CanvasItem::Group { .. } => false,
                });
                ws.tabs
                    .retain(|id, _| id == "tab-library-main" || id == "tab-player-live");
                for item in &mut ws.items {
                    if let CanvasItem::Block { rect, tab_id, .. } = item
                        && tab_id == "tab-library-main"
                    {
                        *rect = GridRect {
                            col: 0,
                            row: 0,
                            col_span: 48,
                            row_span: 29,
                        };
                    }
                }
                state.apply_synced_workspace(ws, "test", cx);
            });
        });
        let region = harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.hover("top-titlebar", cx);
                window.render_frame(cx);
                window.find("library-track-table").bounds()
            })
            .unwrap();
        let baseline = Capture::take(&mut harness.cx, harness.handle, "scrollbars-none");

        let extra: Vec<_> = (10..=35)
            .map(|i| fixture_track(i, &format!("Overflow Song {i}"), "Artist", "Album"))
            .collect();
        let mut extra_first_id = 0;
        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                let report = state.app().repo().upsert_tracks(&extra).expect("upsert");
                let ids: Vec<i64> = extra
                    .iter()
                    .map(|t| report.track_ids_by_key[&t.track_key])
                    .collect();
                extra_first_id = ids[0];
                let wl = state.active_worklist_id().expect("worklist");
                state
                    .app()
                    .add_tracks(&rv_core::WorklistTracksParams {
                        worklist_id: wl,
                        track_ids: ids,
                    })
                    .expect("seed worklist");
                state.set_visible_columns(rv_core::ColumnId::ALL.to_vec(), cx);
                state.reload_library(cx);
                state.reload_tracks_sync(cx);
            });
        });
        wait_for_library_cell(&mut harness.cx, harness.handle, extra_first_id);
        wait_for_library_element(&mut harness.cx, harness.handle, "col-header-added-at");
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.hover("top-titlebar", cx);
                window.render_frame(cx);
            })
            .unwrap();
        let overflowing = Capture::take(&mut harness.cx, harness.handle, "scrollbars-always");
        baseline.maybe_dump_diff(&overflowing, "library-overflow-scrollbars");

        // Row 0 sits directly below the header in both shots; only ScrollbarMode::Always paints a thumb (>=20 diff) at the right/bottom edge.
        let count_strong_diff = |bounds: Bounds<Pixels>| -> usize {
            let left = overflowing.clamp_x(overflowing.device(bounds.left()));
            let right = overflowing.clamp_x(overflowing.device(bounds.right()));
            let top = overflowing.clamp_y(overflowing.device(bounds.top()));
            let bottom = overflowing.clamp_y(overflowing.device(bounds.bottom()));
            (top..bottom)
                .flat_map(|y| (left..right).map(move |x| (x, y)))
                .filter(|&(x, y)| max_channel_diff(overflowing.rgb(x, y), baseline.rgb(x, y)) >= 20)
                .count()
        };
        let header_h = px(rv_core::TRACK_HEADER_HEIGHT as f32);
        let vscroll_strip = Bounds::new(
            point(region.right() - px(6.0), region.top() + header_h + px(6.0)),
            size(px(5.0), px(26.0)),
        );
        let vscroll_diff = count_strong_diff(vscroll_strip);
        assert!(
            vscroll_diff >= 15,
            "overflowing vertical scrollbar must paint thumb without hover (strong diff={vscroll_diff})"
        );

        let hscroll_strip = Bounds::new(
            point(region.left() + px(48.0), region.bottom() - px(6.0)),
            size(px(140.0), px(5.0)),
        );
        let hscroll_diff = count_strong_diff(hscroll_strip);
        assert!(
            hscroll_diff >= 30,
            "overflowing horizontal scrollbar must paint thumb without hover (strong diff={hscroll_diff})"
        );
    }

    const CJK_CODE_PARAGRAPH: &str = "无损曲库巡检报告：采样率 `96kHz/24-bit FLAC` 与母带 `cue` \
        分轨校验通过，共发现 3 首曲目缺少封面哈希 `cover_hash`，可执行批量修复命令。";

    const RTL_CODE_PARAGRAPH: &str = "تقرير فحص المكتبة الصوتية: صيغة الملفات `FLAC 24-bit` \
        ومعدل العينة `96kHz` مطابق للمواصفات القياسية دون أي اقتطاع خارج إطار النص.";

    const WRAP_MARGIN: f32 = 28.0;

    struct WrappedMarkdownProbe {
        width: f32,
        rtl: bool,
        content: &'static str,
    }

    impl Render for WrappedMarkdownProbe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.shell_theme().bg)
                .text_color(cx.shell_theme().fg)
                .p(px(WRAP_MARGIN))
                .flex()
                .when(self.rtl, |this| this.justify_end())
                .child(div().id("wrap-box").test_support().w(px(self.width)).child(
                    TextView::markdown(SharedString::from("wrapped-md"), self.content).text_sm(),
                ))
        }
    }

    fn scan_wrap_columns(width: f32, rtl: bool, content: &'static str) -> (usize, usize) {
        let mut cx = headless_context();
        cx.update(|cx| {
            let locale = if rtl { Locale::Ar } else { Locale::ZhHans };
            theme::apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                locale,
                true,
                UiFontSize::Default,
                cx,
            );
            assert_eq!(
                LayoutDirection::global(cx),
                if rtl {
                    LayoutDirection::Rtl
                } else {
                    LayoutDirection::Ltr
                }
            );
        });
        let win_w = width + WRAP_MARGIN * 2.0 + 64.0;
        let (handle, _) =
            open_offscreen_window(&mut cx, (win_w, 240.0), move |_, _| WrappedMarkdownProbe {
                width,
                rtl,
                content,
            });
        let box_bounds = cx
            .update_window(handle, |_, window, _| window.find("wrap-box").bounds())
            .unwrap();
        let capture = Capture::take(
            &mut cx,
            handle,
            &format!("wrap-{}-{}", if rtl { "rtl" } else { "cjk" }, width as u32),
        );
        let bg = capture.rgb(capture.width as i32 - 2, capture.height as i32 - 2);
        let left_limit = capture.device(box_bounds.left()) - 1;
        let right_limit = capture.device(box_bounds.right()) + 1;

        let mut inside_columns = 0;
        let mut outside_columns = 0;
        for x in 0..capture.width as i32 {
            let has_ink =
                (0..capture.height as i32).any(|y| max_channel_diff(capture.rgb(x, y), bg) > 4);
            if !has_ink {
                continue;
            }
            if x < left_limit || x > right_limit {
                outside_columns += 1;
            } else {
                inside_columns += 1;
            }
        }
        (inside_columns, outside_columns)
    }

    fn wrapped_cjk_inline_code_and_rtl_stay_within_wrap_bounds() {
        for width in [280.0, 320.0, 360.0, 420.0] {
            let (inside_cjk, outside_cjk) = scan_wrap_columns(width, false, CJK_CODE_PARAGRAPH);
            assert!(
                inside_cjk > 20,
                "CJK + inline code paragraph at {width}px must paint visible glyphs"
            );
            assert_eq!(
                outside_cjk, 0,
                "CJK + inline code wrapped at {width}px painted {outside_cjk} device columns outside wrap bounds"
            );

            // RTL + inline code paints visible Arabic glyphs on every platform, but the wrap-box
            // overflow check cannot assert `outside_rtl == 0` due to two upstream `gpui-base`
            // `inline_flow.rs` RTL bugs that both stem from `gpui-fast` `LineLayout::x_for_index`
            // assuming ascending LTR byte indices:
            // 1. `ShapedSpan::width_in` rejects visually-reordered RTL runs (`is_sorted_by_key ==
            //    false`) and falls back to `x_for_index`, returning `0.0 px` and disabling overflow
            //    tightening on Linux (`cosmic-text`).
            // 2. Starting in `gpui-base 0.13.0`, `TextView` auto-applies `text_start` (`TextAlign::Right`)
            //    in RTL, and `layout_measured_flow` trims trailing spaces with
            //    `shaped_line.x_for_index(subtext.len() - trailing)`. For a visually-reordered RTL
            //    fragment ending in `' '`, glyph 0 is the trailing space at `x = 0.0`, so
            //    `x_for_index` returns `0.0 px`, undercounting `line_width` by the entire last RTL
            //    fragment and shifting the right-aligned line past the wrap box on macOS too.
            // See docs/project-decisions.md #14.
            let (inside_rtl, outside_rtl) = scan_wrap_columns(width, true, RTL_CODE_PARAGRAPH);
            assert!(
                inside_rtl > 20,
                "RTL + inline code paragraph at {width}px must paint visible glyphs"
            );
            if outside_rtl > 0 {
                eprintln!(
                    "[decision #14] RTL + inline code wrapped at {width}px painted {outside_rtl} device columns outside wrap bounds (upstream gpui-base inline_flow.rs RTL x_for_index bug)"
                );
            }
        }

        // Also verify real `ChatView` assistant markdown bubble inside the right canvas card stays strictly within bounds.
        let mut harness = boot_shell((1280.0, 780.0), ThemePreference::Dark);
        activate_chat(&mut harness.cx, &harness.state, harness.handle);
        let chat_pane = harness
            .cx
            .update(|cx| mounted_chat(&harness.view, &harness.state, cx));
        harness.cx.update(|cx| {
            chat_pane.update(cx, |pane, cx| {
                pane.seed_catalog_sync(cx);
                pane.inject_wire(
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "wrap-chat".into(),
                        chunk: json!({"type": "RUN_STARTED", "threadId": "wc", "runId": "r1"}),
                    },
                    cx,
                );
                pane.inject_wire(
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "wrap-chat".into(),
                        chunk: json!({
                            "type": "TEXT_MESSAGE_CONTENT",
                            "messageId": "wc-msg",
                            "delta": format!("{CJK_CODE_PARAGRAPH}\n\n{RTL_CODE_PARAGRAPH}")
                        }),
                    },
                    cx,
                );
                pane.inject_wire(
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "wrap-chat".into(),
                        chunk: json!({"type": "RUN_FINISHED", "finishReason": "stop"}),
                    },
                    cx,
                );
                pane.inject_wire(
                    rv_core::AgentStreamWireEvent::End {
                        stream_id: "wrap-chat".into(),
                        error: None,
                    },
                    cx,
                );
            });
        });
        let (msg_bounds, dock_bounds) = harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.render_frame(cx);
                (
                    window.find("agent-message-assistant-0").bounds(),
                    window.find("canvas-group-preset-classic-right").bounds(),
                )
            })
            .unwrap();
        assert!(
            msg_bounds.left() >= dock_bounds.left()
                && msg_bounds.right() <= dock_bounds.right() + px(1.0),
            "assistant message bubble ({msg_bounds:?}) overflowed right dock ({dock_bounds:?})"
        );
    }

    fn amplified_red_diff_heatmap_encodes_four_x_channel_delta() {
        let a = Capture {
            width: 4,
            height: 2,
            scale: 1.0,
            raw: [
                20, 20, 20, 255, // identical
                20, 20, 20, 255, // delta = 30 -> 120 red
                10, 10, 10, 255, // delta = 80 -> clamped 255 red
                100, 100, 100, 255, 20, 20, 20, 255, 20, 20, 20, 255, 20, 20, 20, 255, 20, 20, 20,
                255,
            ]
            .to_vec(),
        };
        let b = Capture {
            width: 4,
            height: 2,
            scale: 1.0,
            raw: [
                20, 20, 20, 255, 20, 50, 20, 255, 10, 10, 90, 255, 100, 100, 100, 255, 20, 20, 20,
                255, 20, 20, 20, 255, 20, 20, 20, 255, 20, 20, 20, 255,
            ]
            .to_vec(),
        };
        let heatmap = a.amplified_red_diff_heatmap(&b);
        assert_eq!(heatmap.get_pixel(0, 0).0[0], 3); // unchanged dimmed luma
        assert_eq!(heatmap.get_pixel(1, 0).0[0], 120); // |20 - 50| * 4 = 120
        assert_eq!(heatmap.get_pixel(2, 0).0[0], 255); // |10 - 90| * 4 = 320 -> 255
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("heatmap.png");
        heatmap.save(&path).unwrap();
        assert!(path.exists());
    }

    fn command_center_trigger_paints_distinct_hover_pixels() {
        for pref in [ThemePreference::Light, ThemePreference::Dark] {
            let mut harness = boot_shell((1080.0, 720.0), pref);
            let bounds = harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.render_frame(cx);
                    window.find("command-center-trigger").bounds()
                })
                .unwrap();
            let before = Capture::take(
                &mut harness.cx,
                harness.handle,
                &format!("cmd-trigger-idle-{pref:?}"),
            );
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.hover("command-center-trigger", cx);
                    window.render_frame(cx);
                })
                .unwrap();
            let after = Capture::take(
                &mut harness.cx,
                harness.handle,
                &format!("cmd-trigger-hover-{pref:?}"),
            );
            let changed = before.changed_pixels_in(&after, bounds);
            let sample_x = before.device(bounds.left() + bounds.size.width * 0.5);
            let sample_y = before.device(bounds.top() + px(3.));
            let before_fill = before.rgb(sample_x, sample_y);
            let after_fill = after.rgb(sample_x, sample_y);
            assert!(
                changed > 100 && before_fill != after_fill,
                "command-center-trigger hover must paint distinct hover fill in {pref:?}; changed={changed}, before_fill={before_fill:?}, after_fill={after_fill:?}"
            );
        }
    }

    fn message_hover_reveal_and_write_receipt_badge_pixels() {
        let mut harness = boot_shell((1280.0, 820.0), ThemePreference::Light);
        activate_chat(&mut harness.cx, &harness.state, harness.handle);
        let chat_pane = harness
            .cx
            .update(|cx| mounted_chat(&harness.view, &harness.state, cx));
        harness.cx.update(|cx| {
            chat_pane.update(cx, |pane, cx| {
                pane.seed_catalog_sync(cx);
                for event in [
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "ux-polish".into(),
                        chunk: json!({"type": "RUN_STARTED", "threadId": "ux", "runId": "r1"}),
                    },
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "ux-polish".into(),
                        chunk: json!({
                            "type": "MESSAGES_SNAPSHOT",
                            "messages": [{
                                "id": "user-0",
                                "role": "user",
                                "content": "Update tags on the selected tracks"
                            }]
                        }),
                    },
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "ux-polish".into(),
                        chunk: json!({"type": "TOOL_CALL_START", "toolCallId": "call-ok", "toolCallName": "update_tags"}),
                    },
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "ux-polish".into(),
                        chunk: json!({"type": "TOOL_CALL_RESULT", "toolCallId": "call-ok", "content": "{\"batchId\": 77, \"updatedTrackIds\": [1, 2]}"}),
                    },
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "ux-polish".into(),
                        chunk: json!({"type": "TOOL_CALL_START", "toolCallId": "call-err", "toolCallName": "set_cover"}),
                    },
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "ux-polish".into(),
                        chunk: json!({"type": "TOOL_CALL_RESULT", "toolCallId": "call-err", "content": "{\"errorMessage\": \"cover missing\"}", "error": "cover missing"}),
                    },
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "ux-polish".into(),
                        chunk: json!({"type": "TEXT_MESSAGE_CONTENT", "messageId": "msg-ok", "delta": "Updated two tracks."}),
                    },
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "ux-polish".into(),
                        chunk: json!({"type": "RUN_FINISHED", "finishReason": "stop"}),
                    },
                    rv_core::AgentStreamWireEvent::End {
                        stream_id: "ux-polish".into(),
                        error: None,
                    },
                ] {
                    pane.inject_wire(event, cx);
                }
            });
        });

        let (ok_badge, err_badge, user_copy_bounds, reply_copy_bounds) = harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.hover("top-titlebar", cx);
                window.render_frame(cx);
                (
                    window.find("write-badge-call-ok").bounds(),
                    window.find("write-badge-call-err").bounds(),
                    window.find("chat-copy-user-0").bounds(),
                    window.find("chat-copy-reply-msg-ok").bounds(),
                )
            })
            .unwrap();
        let idle = Capture::take(&mut harness.cx, harness.handle, "chat-idle");
        let ok_rgb = idle.rgb(
            idle.device(ok_badge.left() + px(4.)),
            idle.device(ok_badge.center().y),
        );
        let err_rgb = idle.rgb(
            idle.device(err_badge.left() + px(4.)),
            idle.device(err_badge.center().y),
        );
        assert!(
            ok_rgb[1] > ok_rgb[0] && err_rgb[0] > err_rgb[1],
            "write receipt badges must render semantic ok/err tints; ok_rgb={ok_rgb:?}, err_rgb={err_rgb:?}"
        );

        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.hover("agent-message-user-0", cx);
                window.render_frame(cx);
            })
            .unwrap();
        let user_hover = Capture::take(&mut harness.cx, harness.handle, "chat-user-hover");
        let user_copy_changed = idle.changed_pixels_in(&user_hover, user_copy_bounds);
        assert!(
            user_copy_changed > 20,
            "user copy action must reveal on bubble hover; changed pixels = {user_copy_changed}"
        );

        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.hover("agent-message-assistant-1", cx);
                window.render_frame(cx);
            })
            .unwrap();
        let reply_hover = Capture::take(&mut harness.cx, harness.handle, "chat-reply-hover");
        let reply_copy_changed = idle.changed_pixels_in(&reply_hover, reply_copy_bounds);
        assert!(
            reply_copy_changed > 20,
            "assistant copy action must reveal on message hover; changed pixels = {reply_copy_changed}"
        );
    }

    fn paused_play_button_keeps_high_contrast_in_rest_and_hover() {
        for pref in [ThemePreference::Light, ThemePreference::Dark] {
            let mut harness = boot_shell((1080.0, 760.0), pref);
            harness.cx.update(|cx| {
                harness.state.update(cx, |state, cx| {
                    state.set_playback_preview(
                        rv_audio::PlayerStateSnapshot {
                            status: rv_audio::PlayerStatus::Paused,
                            track_id: Some(1),
                            title: "Paused Track".into(),
                            artist: Some("Artist".into()),
                            duration: 120.0,
                            current_time: 12.0,
                            ..Default::default()
                        },
                        None,
                        cx,
                    );
                });
            });
            let (footer, play) = harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.hover("top-titlebar", cx);
                    window.render_frame(cx);
                    (
                        window.find("player-root").bounds(),
                        window.find("player-play-pause").bounds(),
                    )
                })
                .unwrap();
            let rest = Capture::take(
                &mut harness.cx,
                harness.handle,
                &format!("play-paused-rest-{pref:?}"),
            );
            let footer_bg = rest.rgb(
                rest.device(footer.left() + px(12.)),
                rest.device(footer.top() + px(4.)),
            );
            let rest_bg = rest.rgb(
                rest.device(play.left() + px(3.)),
                rest.device(play.center().y),
            );
            let rest_diff = max_channel_diff(rest_bg, footer_bg);
            assert!(
                rest_diff >= 140,
                "paused play button rest fill must preserve crisp contrast in {pref:?}; footer_bg={footer_bg:?}, rest_bg={rest_bg:?}, diff={rest_diff}"
            );

            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.hover("player-play-pause", cx);
                    window.render_frame(cx);
                })
                .unwrap();
            let hovered = Capture::take(
                &mut harness.cx,
                harness.handle,
                &format!("play-paused-hover-{pref:?}"),
            );
            let hover_bg = hovered.rgb(
                hovered.device(play.left() + px(3.)),
                hovered.device(play.center().y),
            );
            let hover_diff = max_channel_diff(hover_bg, footer_bg);
            assert!(
                hover_diff >= 120,
                "paused play button hover fill must remain high contrast (no Ghost washout) in {pref:?}; footer_bg={footer_bg:?}, hover_bg={hover_bg:?}, diff={hover_diff}"
            );
        }
    }

    fn ai_hero_starter_cards_and_send_button_contrast_pixels() {
        for pref in [ThemePreference::Light, ThemePreference::Dark] {
            let mut harness = boot_shell((1280.0, 820.0), pref);
            harness.cx.update(|cx| {
                let app = harness.state.read(cx).app().clone();
                app.providers_create(CreateProviderInput {
                    kind: ProviderKind::Openai,
                    name: "Local OpenAI".into(),
                    api_url: Some("http://127.0.0.1:11434/v1".into()),
                    models_url: None,
                    openai_api_mode: None,
                    models: Some(vec![ProviderModelEntry {
                        id: "gpt-4o-mini".into(),
                        display_name: None,
                        source: ModelSource::Manual,
                        supported_reasoning_efforts: vec![],
                        enabled: true,
                    }]),
                    options: None,
                    enabled: Some(true),
                    api_key: Some("test-key".into()),
                })
                .expect("create provider");
            });
            activate_chat(&mut harness.cx, &harness.state, harness.handle);
            let chat_pane = harness
                .cx
                .update(|cx| mounted_chat(&harness.view, &harness.state, cx));
            harness.cx.update(|cx| {
                chat_pane.update(cx, |pane, cx| pane.seed_catalog_sync(cx));
            });
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| window.render_frame(cx))
                .unwrap();

            let (pill, send, starter_box) = harness
                .cx
                .update_window(harness.handle, |_, window, _| {
                    (
                        window.find("chat-composer-pill").bounds(),
                        window.find("chat-send-btn").bounds(),
                        window.find("chat-starter-skills").bounds(),
                    )
                })
                .unwrap();
            assert!(
                pill.contains(&send.center()),
                "send button must sit inside integrated composer card in {pref:?}"
            );
            assert!(
                starter_box.size.height > px(40.0),
                "starter skill cards must have descriptive vertical height in {pref:?}"
            );

            let disabled_shot = Capture::take(
                &mut harness.cx,
                harness.handle,
                &format!("ai-composer-disabled-{pref:?}"),
            );
            let pill_bg = disabled_shot.rgb(
                disabled_shot.device(pill.left() + px(8.)),
                disabled_shot.device(pill.top() + px(8.)),
            );
            let disabled_send_fill = disabled_shot.rgb(
                disabled_shot.device(send.left() + px(4.)),
                disabled_shot.device(send.center().y),
            );
            let disabled_diff = max_channel_diff(disabled_send_fill, pill_bg);
            assert!(
                disabled_diff >= 6,
                "disabled send pill must show crisp surface separation from composer card in {pref:?}; pill_bg={pill_bg:?}, disabled_send_fill={disabled_send_fill:?}, diff={disabled_diff}"
            );

            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.click("composer-editor-slot", cx);
                    window.input("Inspect album tags", cx);
                    window.render_frame(cx);
                })
                .unwrap();
            let enabled_shot = Capture::take(
                &mut harness.cx,
                harness.handle,
                &format!("ai-composer-enabled-{pref:?}"),
            );
            let enabled_send_fill = enabled_shot.rgb(
                enabled_shot.device(send.left() + px(4.)),
                enabled_shot.device(send.center().y),
            );
            let enabled_diff = max_channel_diff(enabled_send_fill, pill_bg);
            assert!(
                enabled_diff >= 120,
                "enabled send button must render solid high-contrast accent fill in {pref:?}; pill_bg={pill_bg:?}, enabled_send_fill={enabled_send_fill:?}, diff={enabled_diff}"
            );
        }
    }

    fn claude_ux_interactive_flows_render_cleanly() {
        let mut harness = boot_shell((1440.0, 900.0), ThemePreference::Dark);
        let handle = harness.handle;
        let render = |cx: &mut HeadlessAppContext| {
            for _ in 0..3 {
                cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
        };
        harness.cx.update(|cx| {
            harness
                .state
                .read(cx)
                .app()
                .providers_create(CreateProviderInput {
                    kind: ProviderKind::Anthropic,
                    name: "Render Anthropic".into(),
                    api_url: Some("http://127.0.0.1:9".into()),
                    models_url: None,
                    openai_api_mode: None,
                    models: Some(vec![
                        ProviderModelEntry {
                            id: "claude-sonnet-4-5".into(),
                            display_name: None,
                            source: ModelSource::Manual,
                            supported_reasoning_efforts: vec![],
                            enabled: true,
                        },
                        ProviderModelEntry {
                            id: "claude-opus-4-5".into(),
                            display_name: None,
                            source: ModelSource::Manual,
                            supported_reasoning_efforts: vec![],
                            enabled: true,
                        },
                    ]),
                    options: None,
                    enabled: Some(true),
                    api_key: Some("sk-render".into()),
                })
                .expect("seed Anthropic render provider");
        });
        activate_chat(&mut harness.cx, &harness.state, harness.handle);
        render(&mut harness.cx);
        let pane = harness
            .cx
            .update(|cx| mounted_chat(&harness.view, &harness.state, cx));
        harness.cx.update(|cx| {
            pane.update(cx, |pane, cx| pane.seed_catalog_sync(cx));
        });
        render(&mut harness.cx);

        for (trigger, popover, label) in [
            (
                "command-center-trigger",
                "command-center-popover",
                "claude-ux-command-center-dark",
            ),
            (
                "chat-plus-trigger",
                "Name(\"chat-plus-trigger\"):dropdown-popover",
                "claude-ux-plus-menu-dark",
            ),
            (
                "composer-editor-slot",
                "chat-skill-popover",
                "claude-ux-slash-skills-dark",
            ),
            (
                "chat-model-effort-trigger",
                "Name(\"chat-model-effort-trigger\"):dropdown-popover",
                "claude-ux-model-popover-dark",
            ),
        ] {
            harness
                .cx
                .update_window(handle, |_, window, cx| {
                    window.click(trigger, cx);
                    if popover == "chat-skill-popover" {
                        window.input("/", cx);
                    }
                })
                .unwrap();
            render(&mut harness.cx);
            harness
                .cx
                .update_window(handle, |_, window, _cx| {
                    assert!(window.find(popover).visible(), "{popover} must open");
                    if popover == "Name(\"chat-model-effort-trigger\"):dropdown-popover" {
                        assert!(window.find("chat-model-open-settings").visible());
                        assert!(window.find_by_label("Render Provider").visible());
                        assert!(window.find_by_label("Render Anthropic").visible());
                        assert!(
                            window
                                .find("chat-model-effort-trigger")
                                .label()
                                .expect("model and effort label")
                                .contains("gpt-4o-mini")
                        );
                    }
                })
                .unwrap();
            let _shot = Capture::take(&mut harness.cx, handle, label);
            harness
                .cx
                .update_window(handle, |_, window, cx| window.press("escape", cx))
                .unwrap();
            render(&mut harness.cx);
            harness
                .cx
                .update_window(handle, |_, window, _| {
                    assert!(window.try_find(popover).is_none(), "{popover} must close");
                })
                .unwrap();
            if popover == "chat-skill-popover" {
                harness
                    .cx
                    .update_window(handle, |_, window, cx| window.press("backspace", cx))
                    .unwrap();
                render(&mut harness.cx);
                harness
                    .cx
                    .update_window(handle, |_, window, _| {
                        assert_eq!(
                            window
                                .within("composer-editor-slot")
                                .find("input-state")
                                .value(),
                            Some("")
                        );
                    })
                    .unwrap();
            }
        }

        harness
            .cx
            .update_window(handle, |_, window, cx| {
                window.click("composer-editor-slot", cx);
                window.input("Audit FLAC tags", cx);
            })
            .unwrap();
        render(&mut harness.cx);
        let send = harness
            .cx
            .update_window(handle, |_, window, _| {
                assert_eq!(
                    window
                        .within("composer-editor-slot")
                        .find("input-state")
                        .value(),
                    Some("Audit FLAC tags")
                );
                window.find("chat-send-btn").bounds()
            })
            .unwrap();
        let pill = harness
            .cx
            .update_window(handle, |_, window, _| {
                window.find("chat-composer-pill").bounds()
            })
            .unwrap();
        let shot = Capture::take(&mut harness.cx, handle, "claude-ux-accent-send-dark");
        let pill_bg = shot.rgb(
            shot.device(pill.left() + px(8.0)),
            shot.device(pill.top() + px(8.0)),
        );
        let rgb = shot.rgb(
            shot.device(send.left() + px(4.0)),
            shot.device(send.center().y),
        );
        assert!(
            max_channel_diff(rgb, pill_bg) >= 90,
            "enabled send fill must paint high-contrast mineral accent over composer card, got {rgb:?} vs {pill_bg:?}"
        );

        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.open_settings(SettingsTab::Appearance, cx);
            });
        });
        let mut dark_luma = 0.0;
        for (pref, label) in [
            (ThemePreference::Dark, "claude-ux-settings-dark"),
            (ThemePreference::Light, "claude-ux-settings-light"),
        ] {
            if pref == ThemePreference::Light {
                harness
                    .cx
                    .update_window(handle, |_, window, cx| {
                        window.click("settings-theme-light", cx);
                    })
                    .unwrap();
            }
            render(&mut harness.cx);
            let (dialog, active, inactive) = harness
                .cx
                .update_window(handle, |_, window, cx| {
                    assert_eq!(harness.state.read(cx).settings().theme, pref);
                    let dialog = window.find("settings-dialog");
                    let active = window.find("settings-color-theme-archival-stone");
                    let inactive = window.find("settings-color-theme-silver-gelatin");
                    assert!(dialog.visible() && active.visible() && inactive.visible());
                    assert_eq!(active.checked(), Some(true));
                    assert_eq!(inactive.checked(), Some(false));
                    (dialog.bounds(), active.bounds(), inactive.bounds())
                })
                .unwrap();
            let shot = Capture::take(&mut harness.cx, handle, label);
            let luma = shot.luma(
                shot.device(dialog.right() - px(40.0)),
                shot.device(dialog.top() + px(24.0)),
            );
            if pref == ThemePreference::Dark {
                assert!(luma < 60.0, "dark settings background luma was {luma}");
                dark_luma = luma;
            } else {
                assert!(
                    luma > 210.0 && luma - dark_luma >= 150.0,
                    "settings background must flip from dark to light: {dark_luma} -> {luma}"
                );
            }
            let active_border = shot.rgb(shot.device(active.center().x), shot.device(active.top()));
            let inactive_border = shot.rgb(
                shot.device(inactive.center().x),
                shot.device(inactive.top()),
            );
            assert!(
                max_channel_diff(active_border, inactive_border) >= 12,
                "active and inactive theme card borders must differ in {pref:?}: {active_border:?} vs {inactive_border:?}"
            );
        }
    }

    fn skill_popover_is_dismissed_and_never_bleeds_over_settings_scrim() {
        let mut harness = boot_shell((1480.0, 820.0), ThemePreference::Light);
        let handle = harness.handle;
        activate_chat(&mut harness.cx, &harness.state, handle);
        harness.cx.update(|cx| {
            mounted_chat(&harness.view, &harness.state, cx)
                .update(cx, |pane, cx| pane.seed_catalog_sync(cx));
        });
        harness
            .cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.click("composer-editor-slot", cx);
                window.input("/", cx);
            })
            .unwrap();
        let old_popover = harness
            .cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert!(window.find("chat-skill-popover").visible());
                window.find("chat-skill-popover").bounds()
            })
            .unwrap();
        let modal = harness
            .cx
            .update_window(handle, |_, window, cx| {
                harness.state.update(cx, |state, cx| {
                    state.open_settings(
                        SettingsTab::Plugin {
                            plugin: "chat",
                            page: "skills",
                        },
                        cx,
                    );
                });
                for _ in 0..3 {
                    window.render_frame(cx);
                }
                assert!(window.find("settings-dialog").visible());
                assert!(window.try_find("chat-skill-popover").is_none());
                window.find("settings-dialog").bounds()
            })
            .unwrap();
        let shot = Capture::take(
            &mut harness.cx,
            handle,
            "skills-settings-no-background-bleed-light",
        );
        let mut sampled = 0;
        for y in ((shot.device(old_popover.top()) + 5)..(shot.device(old_popover.bottom()) - 5))
            .step_by(8)
        {
            for x in ((shot.device(old_popover.left()) + 5)..(shot.device(old_popover.right()) - 5))
                .step_by(8)
            {
                let point = point(px(x as f32 / shot.scale), px(y as f32 / shot.scale));
                if !modal.contains(&point) {
                    let rgb = shot.rgb(x, y);
                    assert!(
                        rgb.iter().all(|channel| *channel < 220),
                        "background popup leaked through scrim at {point:?}: {rgb:?}"
                    );
                    sampled += 1;
                }
            }
        }
        assert!(
            sampled >= 10,
            "must sample the old popup outside Settings: {old_popover:?}, {modal:?}"
        );

        harness
            .cx
            .update_window(handle, |_, window, cx| {
                window.click("settings-tab-appearance", cx);
                window.render_frame(cx);
                window.click("settings-locale-trigger", cx);
            })
            .unwrap();
        harness
            .cx
            .advance_clock(std::time::Duration::from_millis(200));
        let popup = harness
            .cx
            .update_window(handle, |_, window, cx| {
                for _ in 0..3 {
                    window.render_frame(cx);
                }
                assert!(window.find("settings-dialog").visible());
                let first = window.find("settings-locale-en-US").bounds();
                let mid = window.find("settings-locale-ja").bounds();
                Bounds::from_corners(first.origin, mid.bottom_right())
            })
            .unwrap();
        let locale_shot = Capture::take(
            &mut harness.cx,
            handle,
            "settings-locale-select-above-modal-light",
        );
        let mut bright = 0;
        let mut samples = 0;
        for y in ((locale_shot.device(popup.top()) + 4)..(locale_shot.device(popup.bottom()) - 4))
            .step_by(4)
        {
            for x in ((locale_shot.device(popup.left()) + 4)
                ..(locale_shot.device(popup.right()) - 4))
                .step_by(4)
            {
                if locale_shot.rgb(x, y).iter().all(|channel| *channel > 225) {
                    bright += 1;
                }
                samples += 1;
            }
        }
        assert!(
            samples > 0 && bright * 2 > samples,
            "locale Select must paint an undimmed surface above Settings: {bright}/{samples}"
        );
        harness
            .cx
            .update_window(handle, |_, window, cx| {
                window.press("escape", cx);
                assert!(window.find("settings-dialog").visible());
                window.press("escape", cx);
                assert!(window.try_find("settings-dialog").is_none());
            })
            .unwrap();
    }

    fn welcome_walkthrough_theme_and_preset_contrast_pixels() {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("tokio runtime");
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("in-memory app service"),
        );
        let mut cx = headless_context();
        let rt_handle = runtime.handle().clone();
        let state = cx.update(|cx| {
            let state = cx.new(|cx| {
                WorkbenchState::new_with_library_loading(Arc::clone(&app), rt_handle, true, cx)
            });
            state.update(cx, |state, cx| {
                assert!(
                    state.is_welcome_active(),
                    "unseeded app starts in Welcome walkthrough"
                );
                state.note_viewport(1280.0, 820.0);
                theme::apply_theme_to_gpui(
                    state.color_theme(),
                    state.settings().theme,
                    state.locale(),
                    false,
                    state.ui_font_size(),
                    cx,
                );
            });
            actions::install_workbench(&state, cx);
            actions::register_app_actions(cx);
            actions::bind_global_keys(cx);
            state
        });
        let state_for_win = state.clone();
        let (handle, _view) = open_offscreen_window(&mut cx, (1280.0, 820.0), move |window, cx| {
            AppRootView::new(state_for_win, window, cx)
        });
        let mut harness = ShellHarness {
            _dir: dir,
            _runtime: runtime,
            cx,
            handle,
            view: _view,
            state,
            track_ids: Vec::new(),
        };
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.render_frame(cx);
                window.click("welcome-mode-light", cx);
                window.render_frame(cx);
                window.render_frame(cx);
                assert_within_viewport(
                    window,
                    &[
                        "welcome-walkthrough",
                        "welcome-step-badge",
                        "welcome-mode-tabs",
                        "welcome-next",
                        "welcome-skip",
                    ],
                );
                assert_no_unexpected_text_overlap(window, None);
            })
            .unwrap();
        let light = Capture::take(&mut harness.cx, harness.handle, "welcome-step1-light");
        let badge_light = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                window.find("welcome-step-badge").bounds()
            })
            .unwrap();

        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.click("welcome-mode-dark", cx);
                window.render_frame(cx);
                window.render_frame(cx);
            })
            .unwrap();
        let dark = Capture::take(&mut harness.cx, harness.handle, "welcome-step1-dark");
        let light_bg = light.rgb(light.device(px(36.)), light.device(px(64.)));
        let dark_bg = dark.rgb(dark.device(px(36.)), dark.device(px(64.)));
        assert!(
            max_channel_diff(light_bg, dark_bg) >= 120,
            "Welcome mode toggle must paint distinct light ({light_bg:?}) and dark ({dark_bg:?}) surfaces"
        );
        assert!(
            max_contrast_in_bounds(&dark, badge_light, dark_bg) >= 90,
            "Welcome step badge must remain readable on dark surface"
        );

        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.click("welcome-next", cx);
                window.render_frame(cx);
                window.render_frame(cx);
                assert_within_viewport(
                    window,
                    &[
                        "welcome-preset-classic",
                        "welcome-preset-pure",
                        "welcome-preset-mastering",
                        "welcome-preset-blank",
                        "welcome-confirm",
                    ],
                );
                assert_no_unexpected_text_overlap(window, None);
            })
            .unwrap();
        let classic_selected =
            Capture::take(&mut harness.cx, harness.handle, "welcome-step2-classic");
        let (classic_bounds, pure_bounds) = harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                let cb = window.find("welcome-preset-classic").bounds();
                let pb = window.find("welcome-preset-pure").bounds();
                window.click("welcome-preset-pure", cx);
                window.render_frame(cx);
                window.render_frame(cx);
                (cb, pb)
            })
            .unwrap();
        let pure_selected = Capture::take(&mut harness.cx, harness.handle, "welcome-step2-pure");
        classic_selected.maybe_dump_diff(&pure_selected, "welcome-preset-selection");
        assert!(
            classic_selected.changed_pixels_in(&pure_selected, classic_bounds) > 40
                && classic_selected.changed_pixels_in(&pure_selected, pure_bounds) > 40,
            "selecting a preset card on Step 2 must repaint highlight borders on both cards"
        );
    }

    fn canvas_stage_normal_edit_grid_and_card_types_pixels() {
        let mut harness = boot_shell((1280.0, 820.0), ThemePreference::Dark);
        let stage_bounds = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                assert!(window.try_find("canvas-grid-guides").is_none());
                assert!(window.find("canvas-block-preset-classic-library").visible());
                assert!(window.find("canvas-group-preset-classic-right").visible());
                assert!(
                    window
                        .find("canvas-group-preset-classic-right-tabs")
                        .visible()
                );
                assert!(window.find("canvas-block-preset-classic-player").visible());
                assert_within_viewport(
                    window,
                    &[
                        "canvas-stage",
                        "canvas-block-preset-classic-library",
                        "canvas-group-preset-classic-right",
                        "canvas-block-preset-classic-player",
                    ],
                );
                window.find("canvas-stage").bounds()
            })
            .unwrap();
        let normal = Capture::take(&mut harness.cx, harness.handle, "canvas-normal-mode");

        let (grid_bounds, block_drag, group_drag) = harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                harness
                    .state
                    .update(cx, |state, cx| state.set_editing_layout(true, cx));
                window.render_frame(cx);
                window.render_frame(cx);
                assert!(window.find("canvas-grid-guides").visible());
                assert!(window.find("canvas-drag-preset-classic-library").visible());
                assert!(window.find("canvas-drag-preset-classic-right").visible());
                assert!(
                    window
                        .find("canvas-remove-preset-classic-library")
                        .visible()
                );
                assert!(window.find("titlebar-add-block").visible());
                (
                    window.find("canvas-grid-guides").bounds(),
                    window.find("canvas-drag-preset-classic-library").bounds(),
                    window.find("canvas-drag-preset-classic-right").bounds(),
                )
            })
            .unwrap();
        let edit = Capture::take(&mut harness.cx, harness.handle, "canvas-edit-mode");
        normal.maybe_dump_diff(&edit, "canvas-normal-vs-edit");
        assert!(
            edit.changed_pixels_in(&normal, stage_bounds) > 250,
            "Edit Mode must visibly paint grid hairlines, drag headers, and resize handles across the canvas stage"
        );
        assert!(
            grid_bounds.size.width > px(800.),
            "Edit Mode grid guides ({grid_bounds:?}) must span the full canvas stage"
        );
        // Edit Mode chrome is a floating title pill on blocks and a flex drag zone inside the
        // Group header, so neither is span-sized. Assert both stay positive and in-stage.
        for (label, chrome) in [("block", block_drag), ("group", group_drag)] {
            assert!(
                chrome.size.width > px(0.)
                    && chrome.size.height > px(0.)
                    && chrome.left() >= stage_bounds.left()
                    && chrome.right() <= stage_bounds.right()
                    && chrome.top() >= stage_bounds.top()
                    && chrome.bottom() <= stage_bounds.bottom(),
                "Edit Mode {label} drag chrome ({chrome:?}) must be positive and inside the canvas stage ({stage_bounds:?})"
            );
        }
    }

    /// Edit Mode must never move a tile body and must keep the ⌘K trigger geometrically centered.
    fn edit_mode_zero_shift_and_centered_header_renders_cleanly() {
        let mut harness = boot_shell((1280.0, 820.0), ThemePreference::Dark);
        let (viewport_mid, normal_trigger, normal_library, normal_player, stage) = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                assert!(
                    window.try_find("titlebar-edit-layout").is_none(),
                    "Normal Mode must not render an Edit Layout button"
                );
                assert!(window.try_find("titlebar-add-block").is_none());
                let titlebar = window.find("top-titlebar").bounds();
                (
                    titlebar.center().x.as_f32(),
                    window.find("command-trigger").bounds(),
                    window.find("library-plugin-root").bounds(),
                    window.find("player-root").bounds(),
                    window.find("canvas-stage").bounds(),
                )
            })
            .unwrap();
        let normal = Capture::take(
            &mut harness.cx,
            harness.handle,
            "edit-mode-zero-shift-normal",
        );
        let normal_drift = (normal_trigger.center().x.as_f32() - viewport_mid).abs();
        assert!(
            normal_drift <= 1.5,
            "Normal Mode ⌘K trigger center ({}) must stay within 1.5px of viewport center ({viewport_mid})",
            normal_trigger.center().x.as_f32()
        );

        harness.cx.update(|cx| {
            harness
                .state
                .update(cx, |state, cx| state.set_editing_layout(true, cx));
        });
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
            })
            .unwrap();
        let (edit_trigger, edit_library, edit_player) = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                assert!(window.find("titlebar-add-block").visible());
                assert!(window.find("titlebar-finish-editing").visible());
                assert!(window.try_find("titlebar-edit-layout").is_none());
                (
                    window.find("command-trigger").bounds(),
                    window.find("library-plugin-root").bounds(),
                    window.find("player-root").bounds(),
                )
            })
            .unwrap();
        let edit = Capture::take(&mut harness.cx, harness.handle, "edit-mode-zero-shift-edit");
        edit.maybe_dump_diff(&normal, "edit-mode-zero-shift");
        assert!(
            edit.changed_pixels_in(&normal, stage) > 250,
            "Edit Mode must visibly paint grid guides, drag shields, and header controls"
        );
        let edit_drift = (edit_trigger.center().x.as_f32() - viewport_mid).abs();
        assert!(
            edit_drift <= 1.5,
            "Edit Mode ⌘K trigger center ({}) must stay within 1.5px of viewport center ({viewport_mid})",
            edit_trigger.center().x.as_f32()
        );
        for (label, before, after) in [
            ("library", normal_library, edit_library),
            ("player", normal_player, edit_player),
        ] {
            let shift = [
                (after.left().as_f32() - before.left().as_f32()).abs(),
                (after.top().as_f32() - before.top().as_f32()).abs(),
                (after.size.width.as_f32() - before.size.width.as_f32()).abs(),
                (after.size.height.as_f32() - before.size.height.as_f32()).abs(),
            ]
            .into_iter()
            .fold(0.0_f32, f32::max);
            assert!(
                shift == 0.0,
                "{label} body bounds must not shift entering Edit Mode: before={before:?}, after={after:?}"
            );
        }
    }

    /// The player's iOS square widget must fill a square tile with visible artwork and transport.
    fn player_square_widget_renders_proportionally() {
        let mut harness = boot_shell(
            (
                1280.0,
                820.0 + rv_ui::menu::IN_WINDOW_MENU_HEIGHT + rv_ui::layout::STATUS_FOOTER_HEIGHT_PX,
            ),
            ThemePreference::Dark,
        );
        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.set_editing_layout(true, cx);
                state.commit_canvas_items(
                    vec![CanvasItem::Block {
                        id: "preset-square-player".to_owned(),
                        tab_id: "tab-player-live".to_owned(),
                        rect: GridRect::new(0, 0, 10, 11),
                    }],
                    cx,
                );
                state.set_editing_layout(false, cx);
            });
        });
        for _ in 0..3 {
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
        }
        let (root, cover, progress, play, next) = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                assert!(
                    window.try_find("player-bar-layout").is_none()
                        && window.try_find("player-card-layout").is_none(),
                    "a square player pane must render the SquareWidget archetype only"
                );
                assert!(window.find("player-square-widget-layout").visible());
                assert_visible_not_clipped(
                    window,
                    &[
                        "canvas-block-preset-square-player",
                        "player-square-widget-layout",
                        "player-square-deck",
                        "player-square-header",
                        "player-cover-frame",
                        "player-progress",
                        "player-previous",
                        "player-play-pause",
                        "player-next",
                    ],
                );
                (
                    window.find("player-square-widget-layout").bounds(),
                    window.find("player-cover-frame").bounds(),
                    window.find("player-progress").bounds(),
                    window.find("player-play-pause").bounds(),
                    window.find("player-next").bounds(),
                )
            })
            .unwrap();
        assert!(
            root.size.width.as_f32() >= 240.0
                && (root.size.width.as_f32() - root.size.height.as_f32()).abs() <= 4.0,
            "square pane ({root:?}) must stay within ~4px of a square"
        );
        assert!(
            cover.bottom() <= progress.top() && progress.bottom() <= play.top(),
            "square widget must stack cover ({cover:?}), progress ({progress:?}) and transport ({play:?}) without overlap"
        );
        assert!(
            next.right() <= root.right() && next.left() >= root.left(),
            "transport controls ({next:?}) must stay inside the square widget ({root:?})"
        );
        let shot = Capture::take(&mut harness.cx, harness.handle, "player-square-widget");
        let root_bg = shot.rgb(
            shot.device(root.left() + px(4.)),
            shot.device(root.top() + px(4.)),
        );
        assert!(
            max_contrast_in_bounds(&shot, cover, root_bg) >= 60,
            "square widget cover must paint visible non-blank artwork"
        );
        assert!(
            max_contrast_in_bounds(&shot, play, root_bg) >= 90,
            "square widget transport must keep strong contrast against its surface"
        );
    }

    fn pure_listening_vertical_player_card_pixels() {
        let mut harness = boot_shell((1280.0, 820.0), ThemePreference::Dark);
        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.set_editing_layout(true, cx);
                state.apply_layout_preset(LayoutPresetId::PureListening, cx);
                state.set_editing_layout(false, cx);
            });
        });
        for _ in 0..3 {
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
        }
        let (card_bounds, cover_bounds, play_bounds) = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                assert!(window.try_find("player-bar-layout").is_none());
                assert!(window.find("player-card-layout").visible());
                assert_within_viewport(
                    window,
                    &[
                        "player-card-layout",
                        "player-cover-frame",
                        "player-play-pause",
                    ],
                );
                assert_no_unexpected_text_overlap(window, None);
                (
                    window.find("player-card-layout").bounds(),
                    window.find("player-cover-frame").bounds(),
                    window.find("player-play-pause").bounds(),
                )
            })
            .unwrap();
        assert!(
            card_bounds.size.height > card_bounds.size.width
                && cover_bounds.bottom() < play_bounds.top(),
            "PureListening player card ({card_bounds:?}) must stack cover ({cover_bounds:?}) vertically above transport ({play_bounds:?})"
        );
        let shot = Capture::take(
            &mut harness.cx,
            harness.handle,
            "pure-listening-player-card",
        );
        let card_bg = shot.rgb(
            shot.device(card_bounds.left() + px(8.)),
            shot.device(card_bounds.top() + px(8.)),
        );
        assert!(
            max_contrast_in_bounds(&shot, play_bounds, card_bg) >= 90,
            "vertical player card play/pause control must maintain strong contrast"
        );
    }

    fn rtl_modular_canvas_containment_and_no_overlap_pixels() {
        let mut harness = boot_shell((1280.0, 820.0), ThemePreference::Dark);
        harness.cx.update(|cx| {
            harness
                .state
                .update(cx, |state, cx| state.set_locale(Locale::Ar, cx));
        });
        for _ in 0..3 {
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
        }
        let (lib_bounds, right_bounds) = harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                assert_eq!(LayoutDirection::global(cx), LayoutDirection::Rtl);
                assert_within_viewport(
                    window,
                    &[
                        "top-titlebar",
                        "canvas-block-preset-classic-library",
                        "canvas-group-preset-classic-right",
                        "canvas-block-preset-classic-player",
                    ],
                );
                assert_no_unexpected_text_overlap(window, None);
                (
                    window.find("canvas-block-preset-classic-library").bounds(),
                    window.find("canvas-group-preset-classic-right").bounds(),
                )
            })
            .unwrap();
        assert!(
            lib_bounds.left() >= right_bounds.right() - px(2.0),
            "RTL ClassicWorkbench must mirror primary library block ({lib_bounds:?}) to the right of secondary group ({right_bounds:?})"
        );
        let _classic_rtl = Capture::take(&mut harness.cx, harness.handle, "rtl-classic-canvas");

        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.set_editing_layout(true, cx);
                state.apply_layout_preset(LayoutPresetId::PureListening, cx);
                state.set_editing_layout(false, cx);
            });
        });
        for _ in 0..3 {
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
        }
        harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                assert_within_viewport(
                    window,
                    &[
                        "top-titlebar",
                        "canvas-block-preset-pure-player",
                        "player-card-layout",
                    ],
                );
                assert_no_unexpected_text_overlap(window, None);
            })
            .unwrap();
        let _pure_rtl = Capture::take(&mut harness.cx, harness.handle, "rtl-pure-listening");
    }

    // -----------------------------------------------------------------------------------------
    // Design-primitive pixel probes (Task 12 / Wave 3B)
    // -----------------------------------------------------------------------------------------

    struct SurfaceCardProbe {
        color_theme: ColorThemeId,
        preference: ThemePreference,
    }

    impl Render for SurfaceCardProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let mono = theme::MonoTheme::resolve(
                self.color_theme,
                self.preference,
                matches!(self.preference, ThemePreference::Dark),
            );
            div()
                .size_full()
                .bg(mono.bg)
                .p(px(40.))
                .flex()
                .gap(px(40.))
                .child(
                    SurfaceCard::elevated(mono)
                        .id("probe-rim-elevated")
                        .w(px(300.))
                        .h(px(180.)),
                )
                .child(
                    SurfaceCard::stage(mono)
                        .id("probe-rim-stage")
                        .w(px(300.))
                        .h(px(180.)),
                )
        }
    }

    fn surface_card_dark_inset_rim_and_light_hairline_pixels() {
        for color_theme in [ColorThemeId::ArchivalStone, ColorThemeId::SilverGelatin] {
            let mut shots: Vec<(ThemePreference, Capture, f32, f32, f32, [i32; 3])> = Vec::new();
            for preference in [ThemePreference::Light, ThemePreference::Dark] {
                let is_dark = matches!(preference, ThemePreference::Dark);
                let mut cx = headless_context();
                cx.update(|cx| {
                    theme::apply_theme_to_gpui(
                        color_theme,
                        preference,
                        Locale::EnUs,
                        is_dark,
                        UiFontSize::Default,
                        cx,
                    );
                });
                let (handle, _) =
                    open_offscreen_window(&mut cx, (760., 300.), move |_, _| SurfaceCardProbe {
                        color_theme,
                        preference,
                    });
                let (elevated, stage) = cx
                    .update_window(handle, |_, window, _| {
                        (
                            window.find("probe-rim-elevated").bounds(),
                            window.find("probe-rim-stage").bounds(),
                        )
                    })
                    .unwrap();
                let shot = Capture::take(
                    &mut cx,
                    handle,
                    &format!("surface-rim-{color_theme:?}-{preference:?}"),
                );
                let elevated_delta = top_edge_rim_delta(&shot, elevated);
                let stage_delta = top_edge_rim_delta(&shot, stage);
                let border = shot.rgb(
                    shot.device(elevated.left() + elevated.size.width * 0.5),
                    shot.device(elevated.top()),
                );
                let shadow_x = shot.device(elevated.left() + elevated.size.width * 0.5);
                let near_shadow = shot.luma(shadow_x, shot.device(elevated.bottom() + px(2.)));
                let far_canvas = shot.luma(shadow_x, shot.device(px(288.)));
                let shadow_contrast = (far_canvas - near_shadow).abs();
                shots.push((
                    preference,
                    shot,
                    elevated_delta,
                    stage_delta,
                    shadow_contrast,
                    border,
                ));
            }

            let (_, light, light_elevated, light_stage, light_shadow, light_border) = &shots[0];
            let (_, dark, dark_elevated, dark_stage, dark_shadow, dark_border) = &shots[1];

            assert!(
                *dark_elevated >= 6.0 && *dark_stage >= 6.0,
                "{color_theme:?}: Dark surfaces must paint a brighter 1 px inset rim than their fill \
                 (elevated delta {dark_elevated}, stage delta {dark_stage})"
            );
            assert!(
                *light_elevated <= 3.0 && *light_stage <= 3.0,
                "{color_theme:?}: Light surfaces must paint a hairline border, never a lit inset rim \
                 (elevated delta {light_elevated}, stage delta {light_stage})"
            );
            assert!(
                dark_elevated - light_elevated >= 6.0,
                "{color_theme:?}: the inset rim polarity must clearly differ between Dark and Light \
                 ({dark_elevated} vs {light_elevated})"
            );
            assert!(
                *dark_shadow >= 2.0 && *light_shadow >= 3.0,
                "{color_theme:?}: both modes must paint a drop shadow below the card \
                 (dark {dark_shadow}, light {light_shadow})"
            );
            assert!(
                max_channel_diff(*dark_border, *light_border) >= 40,
                "{color_theme:?}: Dark and Light card borders must be clearly distinct \
                 ({dark_border:?} vs {light_border:?})"
            );
            let changed = dark
                .changed_pixels_outside(light, Bounds::new(Point::default(), size(px(0.), px(0.))));
            assert!(
                changed > 5_000,
                "{color_theme:?}: Dark and Light frames must not be blank or identical \
                 (changed device pixels {changed})"
            );
        }
    }

    struct FocusHaloProbe {
        mode: ThemePreference,
        input: Entity<InputState>,
    }

    impl Render for FocusHaloProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let mono = theme::MonoTheme::resolve(
                ColorThemeId::ArchivalStone,
                self.mode,
                matches!(self.mode, ThemePreference::Dark),
            );
            div()
                .size_full()
                .bg(mono.bg)
                .p(px(24.))
                .flex()
                .items_center()
                .child(
                    MonoInput::new(&self.input, mono)
                        .id("probe-halo")
                        .size(ControlSize::Large)
                        .aria_label("Focus"),
                )
        }
    }

    fn focus_ring_three_layer_halo_pixels_appear_outside_the_border() {
        for pref in [ThemePreference::Light, ThemePreference::Dark] {
            let is_dark = matches!(pref, ThemePreference::Dark);
            let mut cx = headless_context();
            cx.update(|cx| {
                theme::apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
                    pref,
                    Locale::EnUs,
                    is_dark,
                    UiFontSize::Default,
                    cx,
                );
            });
            let (handle, _) = open_offscreen_window(&mut cx, (320., 140.), move |window, cx| {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("Focus"));
                FocusHaloProbe { mode: pref, input }
            });
            let idle = Capture::take(&mut cx, handle, &format!("halo-idle-{pref:?}"));
            let bounds = cx
                .update_window(handle, |_, window, cx| {
                    window.render_frame(cx);
                    window.press("tab", cx);
                    window.render_frame(cx);
                    let snap = window.find("probe-halo");
                    assert_eq!(snap.focused(), Some(true), "{pref:?}: input owns focus");
                    snap.bounds()
                })
                .unwrap();
            let focused = Capture::take(&mut cx, handle, &format!("halo-focused-{pref:?}"));
            focused.maybe_dump_diff(&idle, &format!("focus-halo-{pref:?}"));

            let inner = bounds;
            let outer = bounds.dilate(px(3.0));
            let changed = changed_pixels_in_annulus(&focused, &idle, inner, outer);
            let warm_focused = warm_pixels_in_annulus(&focused, inner, outer);
            let warm_idle = warm_pixels_in_annulus(&idle, inner, outer);
            assert!(
                changed >= 6,
                "{pref:?}: keyboard focus must paint the 1.5 px focus ring annulus \
                 (changed pixels {changed})"
            );
            assert!(
                warm_focused >= warm_idle + 4,
                "{pref:?}: the halo annulus must shift toward the accent focus colours \
                 ({warm_idle} -> {warm_focused} warm pixels)"
            );
        }
    }

    #[derive(Clone)]
    struct MatrixChoice(&'static str);

    impl SelectItem for MatrixChoice {
        type Value = &'static str;

        fn title(&self) -> SharedString {
            self.0.into()
        }

        fn value(&self) -> &Self::Value {
            &self.0
        }

        fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
            div().child(self.0)
        }
    }

    struct BusinessMatrixProbe {
        theme: theme::MonoTheme,
        select: Entity<SelectState<Vec<MatrixChoice>>>,
    }

    impl Render for BusinessMatrixProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let mono = self.theme;
            div()
                .size_full()
                .bg(mono.bg)
                .p(px(24.))
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(
                    CodeCard::new("matrix-code", "rust", "metaflac --show-md5sum", mono)
                        .lang_id("matrix-code-lang")
                        .copy_id("matrix-code-copy")
                        .scroll_id("matrix-code-scroll")
                        .body(div().p(px(8.)).child("metaflac --show-md5sum library.flac")),
                )
                .child(
                    div().w(px(260.)).child(
                        SelectableCard::new("matrix-card", mono)
                            .checked(true)
                            .accessibility_label("Studio preset")
                            .child(div().p(px(10.)).child("Studio preset")),
                    ),
                )
                .child(
                    div().w(px(240.)).child(
                        MonoSelect::new(&self.select, mono)
                            .id("matrix-select")
                            .accessibility_label("Format"),
                    ),
                )
                .child(
                    SurfaceCard::composer("matrix-composer", mono)
                        .child(div().p(px(12.)).child("Ask the library assistant")),
                )
        }
    }

    fn business_components_matrix_locales_and_rtl_pixels() {
        for (locale, rtl) in [
            (Locale::EnUs, false),
            (Locale::ZhHans, false),
            (Locale::Ar, true),
        ] {
            let mut cx = headless_context();
            cx.update(|cx| {
                theme::apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
                    ThemePreference::Dark,
                    locale,
                    true,
                    UiFontSize::Default,
                    cx,
                );
                assert_eq!(
                    LayoutDirection::global(cx),
                    if rtl {
                        LayoutDirection::Rtl
                    } else {
                        LayoutDirection::Ltr
                    }
                );
            });
            let (handle, _) = open_offscreen_window(&mut cx, (560., 520.), move |window, cx| {
                let select = cx.new(|cx| {
                    SelectState::new(
                        vec![MatrixChoice("FLAC")],
                        Some(IndexPath::new(0)),
                        window,
                        cx,
                    )
                });
                BusinessMatrixProbe {
                    theme: theme::MonoTheme::resolve(
                        ColorThemeId::ArchivalStone,
                        ThemePreference::Dark,
                        true,
                    ),
                    select,
                }
            });

            let ids = [
                "matrix-code",
                "matrix-code-lang",
                "matrix-code-copy",
                "matrix-card",
                "matrix-select",
                "matrix-composer",
            ];
            let (bounds, lang, copy) = cx
                .update_window(handle, |_, window, _| {
                    assert_within_viewport(window, &ids);
                    assert_no_unexpected_text_overlap(window, None);
                    (
                        ids.map(|id| window.find(id).bounds()),
                        window.find("matrix-code-lang").bounds(),
                        window.find("matrix-code-copy").bounds(),
                    )
                })
                .unwrap();
            let shot = Capture::take(&mut cx, handle, &format!("business-matrix-{locale:?}"));
            let canvas = shot.rgb(2, 2);
            let ink: Vec<usize> = bounds
                .iter()
                .map(|bounds| ink_pixels(&shot, *bounds, canvas))
                .collect();
            assert!(
                ink.iter().all(|count| *count > 20),
                "{locale:?}: every business component must paint visible pixels (ink counts {ink:?})"
            );
            assert!(
                bounds
                    .iter()
                    .all(|bounds| bounds.size.width > px(0.) && bounds.size.height > px(0.)),
                "{locale:?}: business components must lay out with non-zero geometry ({bounds:?})"
            );
            assert!(
                bounds[0].bottom() <= bounds[3].top()
                    && bounds[3].bottom() <= bounds[4].top()
                    && bounds[4].bottom() <= bounds[5].top(),
                "{locale:?}: CodeCard, SelectableCard, MonoSelect, and composer must stack without overlap ({bounds:?})"
            );
            if rtl {
                assert!(
                    copy.left() < lang.left(),
                    "{locale:?}: the CodeCard copy button must mirror to the leading edge ({copy:?} vs {lang:?})"
                );
            } else {
                assert!(
                    lang.left() < copy.left(),
                    "{locale:?}: the CodeCard copy button stays at the trailing edge ({lang:?} vs {copy:?})"
                );
            }
        }
    }

    struct FontScaleProbe;

    impl Render for FontScaleProbe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let mono = theme::MonoTheme::resolve(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                false,
            );
            div()
                .id("font-scale-root")
                .test_support()
                .size_full()
                .bg(mono.bg)
                .text_color(mono.fg)
                .p(px(24.))
                .flex()
                .flex_col()
                .items_start()
                .gap(theme::metrics::SPACE_16)
                .child(
                    div()
                        .id("font-scale-title")
                        .test_support()
                        .text_size(theme::metrics::FONT_SIZE_LG)
                        .child("Interface scale"),
                )
                .child(
                    MonoButton::new("font-scale-button", "Save library")
                        .size(ControlSize::Large)
                        .build(&mono, cx),
                )
                .child(
                    div()
                        .id("font-scale-caption")
                        .test_support()
                        .text_size(theme::metrics::FONT_SIZE_SM)
                        .text_color(mono.fg_2)
                        .child("Rows stay apart"),
                )
        }
    }

    fn ui_font_size_tiers_scale_without_overlap_pixels() {
        let ids = [
            "font-scale-title",
            "font-scale-button",
            "font-scale-caption",
        ];
        let mut shots: Vec<(UiFontSize, f32, f32, f32, Capture)> = Vec::new();
        for size in [
            UiFontSize::Compact,
            UiFontSize::Default,
            UiFontSize::ExtraLarge,
        ] {
            let mut cx = headless_context();
            cx.update(|cx| {
                theme::apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
                    ThemePreference::Light,
                    Locale::EnUs,
                    false,
                    size,
                    cx,
                );
                assert_eq!(cx.shell_theme().font_size, px(size.rem_size_px()));
            });
            let (handle, _) =
                open_offscreen_window(&mut cx, (720., 280.), move |_, _| FontScaleProbe);
            let (title, button, caption, rem) = cx
                .update_window(handle, |_, window, _| {
                    assert_eq!(window.rem_size(), px(size.rem_size_px()));
                    assert_within_viewport(window, &ids);
                    assert_no_unexpected_text_overlap(window, None);
                    let title = window.find("font-scale-title").bounds();
                    let button = window.find("font-scale-button").bounds();
                    let caption = window.find("font-scale-caption").bounds();
                    assert!(
                        title.bottom() <= button.top() && button.bottom() <= caption.top(),
                        "{size:?}: title, button, and caption must stack without overlap \
                         ({title:?}, {button:?}, {caption:?})"
                    );
                    assert!(
                        title.size.height > px(0.)
                            && button.size.height > px(0.)
                            && caption.size.height > px(0.)
                            && button.size.width > px(40.),
                        "{size:?}: scaled controls must have non-trivial bounds \
                         ({title:?}, {button:?}, {caption:?})"
                    );
                    let expected = ControlSize::Large.height().to_pixels(window.rem_size());
                    assert!(
                        (button.size.height - expected).abs() < px(1.),
                        "{size:?}: button {:?} != ControlSize::Large {expected:?}",
                        button.size.height
                    );
                    (
                        title.size.height,
                        button.size.height,
                        caption.size.height,
                        window.rem_size(),
                    )
                })
                .unwrap();
            assert_eq!(rem, px(size.rem_size_px()));
            let shot = Capture::take(&mut cx, handle, &format!("font-scale-{size:?}"));
            let canvas = shot.rgb(2, 2);
            let button_bounds = cx
                .update_window(handle, |_, window, _| {
                    window.find("font-scale-button").bounds()
                })
                .unwrap();
            let ink = ink_pixels(&shot, button_bounds, canvas);
            assert!(
                ink > 40,
                "{size:?}: the scaled button must paint real glyphs ({ink} ink pixels)"
            );
            shots.push((
                size,
                title.as_f32(),
                button.as_f32(),
                caption.as_f32(),
                shot,
            ));
        }
        let compact = shots[0].2;
        let default = shots[1].2;
        let extra = shots[2].2;
        assert!(
            compact < default && default < extra,
            "button heights must climb Compact {compact} < Default {default} < ExtraLarge {extra}"
        );
        assert!(
            shots[0].1 < shots[2].1 && shots[0].3 < shots[2].3,
            "title and caption must grow from Compact ({}, {}) to ExtraLarge ({}, {})",
            shots[0].1,
            shots[0].3,
            shots[2].1,
            shots[2].3
        );
        let frame = gpui_kit::Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(720.), px(280.)),
        };
        let changed = shots[2].4.changed_pixels_in(&shots[0].4, frame);
        assert!(
            changed > 400,
            "Extra large must visibly differ from Compact ({changed} changed device pixels)"
        );
    }

    fn status_footer_and_archival_themes_render_cleanly() {
        let mut harness = boot_shell((1280.0, 820.0), ThemePreference::Dark);
        let footer_bounds = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                let footer = window.find("status-footer");
                let trigger = window.find("status-signal-chain-trigger");
                assert!(
                    footer.visible(),
                    "24px status-footer must be permanently mounted"
                );
                assert!(
                    trigger.visible(),
                    "borderless signal-chain trigger must be visible"
                );
                assert_eq!(footer.bounds().size.height, px(24.0));
                assert!(
                    window.try_find("status-mcp-indicator").is_none(),
                    "0 enabled MCP servers must hide status-mcp-indicator"
                );
                footer.bounds()
            })
            .unwrap();

        // Open upward signal-chain popover and verify visible ink & bounds inside viewport.
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.click("status-signal-chain-trigger", cx);
                window.render_frame(cx);
                window.render_frame(cx);
            })
            .unwrap();
        let pop_bounds = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                let pop = window.find("status-signal-chain-popover");
                assert!(pop.visible(), "upward signal-chain popover must open");
                assert!(
                    pop.bounds().bottom() <= footer_bounds.top() + px(4.0),
                    "signal-chain popover must open upward above 24px status footer: {:?} vs {:?}",
                    pop.bounds(),
                    footer_bounds
                );
                pop.bounds()
            })
            .unwrap();
        let pop_shot = Capture::take(
            &mut harness.cx,
            harness.handle,
            "status-signal-chain-popover",
        );
        let pop_bg = pop_shot.rgb(
            pop_shot.device(pop_bounds.left() + px(6.0)),
            pop_shot.device(pop_bounds.top() + px(6.0)),
        );
        assert!(
            ink_pixels(&pop_shot, pop_bounds, pop_bg) > 80,
            "signal-chain popover must paint readable stage glyphs"
        );
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.press("escape", cx);
                window.render_frame(cx);
            })
            .unwrap();

        // Verify all 4 archival matte themes paint distinct canvas surfaces.
        let mut theme_samples = Vec::new();
        for id in ColorThemeId::ALL {
            harness.cx.update(|cx| {
                harness.state.update(cx, |state, cx| {
                    state.set_color_theme(id, cx);
                });
            });
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.render_frame(cx);
                    window.render_frame(cx);
                })
                .unwrap();
            let shot = Capture::take(
                &mut harness.cx,
                harness.handle,
                &format!("archival-theme-{}", id.as_str()),
            );
            let footer_rgb = shot.rgb(
                shot.device(footer_bounds.right() - px(48.0)),
                shot.device(footer_bounds.center().y),
            );
            theme_samples.push((id, footer_rgb));
        }
        assert!(
            max_channel_diff(theme_samples[0].1, theme_samples[3].1) >= 4,
            "ArchivalStone and PrussianTitanium chrome surfaces must differ: {theme_samples:?}"
        );
    }

    pub(crate) fn run() {
        println!("running shell_light_and_dark_theme_contrast_and_deterministic_pixels");
        shell_light_and_dark_theme_contrast_and_deterministic_pixels();
        println!("passed shell_light_and_dark_theme_contrast_and_deterministic_pixels");

        println!("running alert_banner_paints_readable_content_in_both_themes");
        alert_banner_paints_readable_content_in_both_themes();
        println!("passed alert_banner_paints_readable_content_in_both_themes");

        println!("running transparent_foreground_defect_is_caught_by_pixel_probe");
        transparent_foreground_defect_is_caught_by_pixel_probe();
        println!("passed transparent_foreground_defect_is_caught_by_pixel_probe");

        for pref in [ThemePreference::Light, ThemePreference::Dark] {
            println!(
                "running focus_ring_and_button_focus_pixels_appear_on_keyboard_focus ({pref:?})"
            );
            focus_ring_and_button_focus_pixels_appear_on_keyboard_focus(pref);
            println!(
                "passed focus_ring_and_button_focus_pixels_appear_on_keyboard_focus ({pref:?})"
            );
        }

        println!("running active_worklist_and_canvas_tab_highlight_pixels");
        active_worklist_and_canvas_tab_highlight_pixels();
        println!("passed active_worklist_and_canvas_tab_highlight_pixels");

        println!("running library_table_row_selection_highlight_pixels");
        library_table_row_selection_highlight_pixels();
        println!("passed library_table_row_selection_highlight_pixels");

        println!("running library_table_overflow_scrollbars_paint_pixels");
        library_table_overflow_scrollbars_paint_pixels();
        println!("passed library_table_overflow_scrollbars_paint_pixels");

        println!("running wrapped_cjk_inline_code_and_rtl_stay_within_wrap_bounds");
        wrapped_cjk_inline_code_and_rtl_stay_within_wrap_bounds();
        println!("passed wrapped_cjk_inline_code_and_rtl_stay_within_wrap_bounds");

        println!("running amplified_red_diff_heatmap_encodes_four_x_channel_delta");
        amplified_red_diff_heatmap_encodes_four_x_channel_delta();
        println!("passed amplified_red_diff_heatmap_encodes_four_x_channel_delta");

        println!("running command_center_trigger_paints_distinct_hover_pixels");
        command_center_trigger_paints_distinct_hover_pixels();
        println!("passed command_center_trigger_paints_distinct_hover_pixels");

        println!("running message_hover_reveal_and_write_receipt_badge_pixels");
        message_hover_reveal_and_write_receipt_badge_pixels();
        println!("passed message_hover_reveal_and_write_receipt_badge_pixels");

        println!("running paused_play_button_keeps_high_contrast_in_rest_and_hover");
        paused_play_button_keeps_high_contrast_in_rest_and_hover();
        println!("passed paused_play_button_keeps_high_contrast_in_rest_and_hover");

        println!("running ai_hero_starter_cards_and_send_button_contrast_pixels");
        ai_hero_starter_cards_and_send_button_contrast_pixels();
        println!("passed ai_hero_starter_cards_and_send_button_contrast_pixels");

        println!("running chat_history_menu_occludes_messages_and_aligns_trigger");
        chat_history_menu_occludes_messages_and_aligns_trigger();
        println!("passed chat_history_menu_occludes_messages_and_aligns_trigger");

        println!("running rtl_table_keeps_index_cover_and_code_block_clean");
        rtl_table_keeps_index_cover_and_code_block_clean();
        println!("passed rtl_table_keeps_index_cover_and_code_block_clean");

        println!("running native_image_viewer_backdrop_matches_ts_without_white_root_bleed");
        native_image_viewer_backdrop_matches_ts_without_white_root_bleed();
        println!("passed native_image_viewer_backdrop_matches_ts_without_white_root_bleed");

        println!("running claude_ux_interactive_flows_render_cleanly");
        claude_ux_interactive_flows_render_cleanly();
        println!("passed claude_ux_interactive_flows_render_cleanly");

        println!("running skill_popover_is_dismissed_and_never_bleeds_over_settings_scrim");
        skill_popover_is_dismissed_and_never_bleeds_over_settings_scrim();
        println!("passed skill_popover_is_dismissed_and_never_bleeds_over_settings_scrim");

        println!("running realtime_analyzers_paint_signal_and_dark_scope_pixels");
        realtime_analyzers_paint_signal_and_dark_scope_pixels();
        println!("passed realtime_analyzers_paint_signal_and_dark_scope_pixels");

        println!("running spectrogram_renders_heatmap_diff_and_wipe_pixels");
        spectrogram_renders_heatmap_diff_and_wipe_pixels();
        println!("passed spectrogram_renders_heatmap_diff_and_wipe_pixels");

        println!("running spectrogram_bottom_dock_split_keeps_labels_and_colorbar_inside_bounds");
        spectrogram_bottom_dock_split_keeps_labels_and_colorbar_inside_bounds();
        println!("passed spectrogram_bottom_dock_split_keeps_labels_and_colorbar_inside_bounds");

        println!("running spectrogram_progressive_streaming_lut_paints_in_split_dock");
        spectrogram_progressive_streaming_lut_paints_in_split_dock();
        println!("passed spectrogram_progressive_streaming_lut_paints_in_split_dock");

        println!("running lyrics_viewer_and_editor_paint_readable_active_line_and_badges");
        lyrics_viewer_and_editor_paint_readable_active_line_and_badges();
        println!("passed lyrics_viewer_and_editor_paint_readable_active_line_and_badges");

        println!("running light_track_slider_thumb_and_mono_input_focus_modality_pixels");
        light_track_slider_thumb_and_mono_input_focus_modality_pixels();
        println!("passed light_track_slider_thumb_and_mono_input_focus_modality_pixels");

        println!("running welcome_walkthrough_theme_and_preset_contrast_pixels");
        welcome_walkthrough_theme_and_preset_contrast_pixels();
        println!("passed welcome_walkthrough_theme_and_preset_contrast_pixels");

        println!("running canvas_stage_normal_edit_grid_and_card_types_pixels");
        canvas_stage_normal_edit_grid_and_card_types_pixels();
        println!("passed canvas_stage_normal_edit_grid_and_card_types_pixels");

        println!("running edit_mode_zero_shift_and_centered_header_renders_cleanly");
        edit_mode_zero_shift_and_centered_header_renders_cleanly();
        println!("passed edit_mode_zero_shift_and_centered_header_renders_cleanly");

        println!("running player_square_widget_renders_proportionally");
        player_square_widget_renders_proportionally();
        println!("passed player_square_widget_renders_proportionally");

        println!(
            "running cover_art_native_rounded_clip_crops_rectangular_image_without_corner_bleed"
        );
        cover_art_native_rounded_clip_crops_rectangular_image_without_corner_bleed();
        println!(
            "passed cover_art_native_rounded_clip_crops_rectangular_image_without_corner_bleed"
        );

        println!("running scrolled_cover_art_in_uniform_list_clips_cleanly_at_viewport_edges");
        scrolled_cover_art_in_uniform_list_clips_cleanly_at_viewport_edges();
        println!("passed scrolled_cover_art_in_uniform_list_clips_cleanly_at_viewport_edges");

        println!("running pure_listening_vertical_player_card_pixels");
        pure_listening_vertical_player_card_pixels();
        println!("passed pure_listening_vertical_player_card_pixels");

        println!("running rtl_modular_canvas_containment_and_no_overlap_pixels");
        rtl_modular_canvas_containment_and_no_overlap_pixels();
        println!("passed rtl_modular_canvas_containment_and_no_overlap_pixels");

        println!("running surface_card_dark_inset_rim_and_light_hairline_pixels");
        surface_card_dark_inset_rim_and_light_hairline_pixels();
        println!("passed surface_card_dark_inset_rim_and_light_hairline_pixels");

        println!("running focus_ring_three_layer_halo_pixels_appear_outside_the_border");
        focus_ring_three_layer_halo_pixels_appear_outside_the_border();
        println!("passed focus_ring_three_layer_halo_pixels_appear_outside_the_border");

        println!("running business_components_matrix_locales_and_rtl_pixels");
        business_components_matrix_locales_and_rtl_pixels();
        println!("passed business_components_matrix_locales_and_rtl_pixels");

        println!("running ui_font_size_tiers_scale_without_overlap_pixels");
        ui_font_size_tiers_scale_without_overlap_pixels();
        println!("passed ui_font_size_tiers_scale_without_overlap_pixels");

        println!("running status_footer_and_archival_themes_render_cleanly");
        status_footer_and_archival_themes_render_cleanly();
        println!("passed status_footer_and_archival_themes_render_cleanly");

        println!("rendering: 37 passed (real offscreen GPU renderer)");
    }

    fn native_image_viewer_backdrop_matches_ts_without_white_root_bleed() {
        let mut harness = boot_shell((1280.0, 800.0), ThemePreference::Light);
        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.set_native_dialogs_enabled(true);
                state.open_image_viewer(
                    "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==".into(),
                    "Cover".into(),
                    None,
                    cx,
                );
            });
            rv_ui::app::reconcile_shell_windows(&harness.state, cx);
        });
        harness.cx.run_until_parked();

        let viewer = harness
            .cx
            .update(|cx| cx.windows().into_iter().find(|w| *w != harness.handle))
            .expect("native image viewer window handle");

        for _ in 0..3 {
            harness
                .cx
                .update_window(viewer, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .expect("render native image viewer");
        }

        let shot = Capture::take(&mut harness.cx, viewer, "native-image-viewer-light");
        for (px_x, px_y) in [(16, 16), (16, 780), (100, 100)] {
            let [r, g, b] = shot.rgb(px_x, px_y);
            assert!(
                r <= 12 && g <= 12 && b <= 12,
                "Light-theme native viewer corner ({px_x}, {px_y}) must not bleed white Root background (got [{r}, {g}, {b}])"
            );
        }

        harness.cx.update(rv_ui::app::close_auxiliary_windows);
    }

    fn chat_history_menu_occludes_messages_and_aligns_trigger() {
        let mut harness = boot_shell((1280.0, 820.0), ThemePreference::Light);
        let conversation = harness.cx.update(|cx| {
            let app = harness.state.read(cx).app().clone();
            let provider = app
                .providers_create(CreateProviderInput {
                    kind: ProviderKind::Openai,
                    name: "Local OpenAI".into(),
                    api_url: Some("http://127.0.0.1:11434/v1".into()),
                    models_url: None,
                    openai_api_mode: None,
                    models: Some(vec![ProviderModelEntry {
                        id: "gpt-4o-mini".into(),
                        display_name: None,
                        source: ModelSource::Manual,
                        supported_reasoning_efforts: vec![],
                        enabled: true,
                    }]),
                    options: None,
                    enabled: Some(true),
                    api_key: Some("test-key".into()),
                })
                .expect("create provider");
            let conv = app
                .agent_conversation_create(rv_core::CreateConversationInput {
                    provider_id: provider.id,
                    model: Some("gpt-4o-mini".into()),
                    title: Some("列表的专辑发布时间分布".into()),
                    worklist_id: Some(None),
                })
                .expect("create conversation");
            app.agent_conversation_create(rv_core::CreateConversationInput {
                provider_id: provider.id,
                model: Some("gpt-4o-mini".into()),
                title: Some("标签修复草稿".into()),
                worklist_id: Some(None),
            })
            .expect("create second conversation");
            harness.state.update(cx, |state, cx| {
                state.set_locale(Locale::ZhHans, cx);
            });
            conv
        });
        activate_chat(&mut harness.cx, &harness.state, harness.handle);
        for _ in 0..3 {
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
        }
        let chat_pane = harness
            .cx
            .update(|cx| mounted_chat(&harness.view, &harness.state, cx));
        harness.cx.update(|cx| {
            chat_pane.update(cx, |pane, cx| {
                pane.seed_catalog_sync(cx);
            });
        });
        for _ in 0..3 {
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
        }
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.click("chat-header-history", cx);
                window.render_frame(cx);
                window.click(format!("chat-history-item-{}", conversation.id), cx);
                window.render_frame(cx);
            })
            .unwrap();
        for _ in 0..3 {
            std::thread::sleep(std::time::Duration::from_millis(15));
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
        }
        let (header_bounds, trigger_bounds, menu_bounds_before) = harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.click("chat-header-history", cx);
                window.hover("top-titlebar", cx);
                window.render_frame(cx);
                (
                    window.find("chat-header").bounds(),
                    window.find("chat-header-history").bounds(),
                    window.find("chat-history-menu").bounds(),
                )
            })
            .unwrap();
        for _ in 0..2 {
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
        }
        assert!(
            trigger_bounds.size.width < header_bounds.size.width * 0.65,
            "history trigger {trigger_bounds:?} should shrink-wrap inside header {header_bounds:?}"
        );
        assert!(
            (trigger_bounds.left() - menu_bounds_before.left()).abs() < px(2.0),
            "trigger {trigger_bounds:?} and history menu {menu_bounds_before:?} must left-align cleanly"
        );
        let before_shot = Capture::take(
            &mut harness.cx,
            harness.handle,
            "chat-history-menu-empty-backdrop",
        );

        let table_md = concat!(
            "**Default List**（24 首曲目）的专辑发行年份分布：\n\n",
            "| 年份 | 曲目数 | 占比 |\n",
            "| --- | --- | --- |\n",
            "| 1987 | 1 | 4.2% |\n",
            "| 1992 | 1 | 4.2% |\n",
            "| 2003 | 2 | 8.3% |\n",
            "| 2006 | 1 | 4.2% |\n",
            "| 2008 | 2 | 8.3% |\n",
            "| 2010 | 2 | 8.3% |\n",
            "| 2011 | 1 | 4.2% |\n",
            "| 2014 | 1 | 4.2% |\n",
            "| 2016 | 1 | 4.2% |\n",
            "| 2017 | 2 | 8.3% |\n",
            "| 2018 | 1 | 4.2% |\n",
            "| 2019 | 1 | 4.2% |\n"
        );
        harness.cx.update(|cx| {
            chat_pane.update(cx, |pane, cx| {
                pane.inject_wire(
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "menu-z-shot".into(),
                        chunk: json!({
                            "type": "RUN_STARTED",
                            "threadId": conversation.id.to_string(),
                            "runId": "menu-z-shot"
                        }),
                    },
                    cx,
                );
                pane.inject_wire(
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "menu-z-shot".into(),
                        chunk: json!({
                            "type": "REASONING_MESSAGE_CONTENT",
                            "delta": "统计全部专辑发行年份..."
                        }),
                    },
                    cx,
                );
                pane.inject_wire(
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "menu-z-shot".into(),
                        chunk: json!({
                            "type": "TEXT_MESSAGE_CONTENT",
                            "messageId": "menu-z-msg",
                            "delta": table_md
                        }),
                    },
                    cx,
                );
                pane.inject_wire(
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "menu-z-shot".into(),
                        chunk: json!({
                            "type": "RUN_FINISHED",
                            "finishReason": "stop"
                        }),
                    },
                    cx,
                );
                pane.inject_wire(
                    rv_core::AgentStreamWireEvent::End {
                        stream_id: "menu-z-shot".into(),
                        error: None,
                    },
                    cx,
                );
            });
        });
        for _ in 0..3 {
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
        }
        let menu_bounds_after = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                assert!(
                    window.try_find("agent-message-assistant-0").is_some(),
                    "dense markdown table message must be mounted behind open history menu"
                );
                window.find("chat-history-menu").bounds()
            })
            .unwrap();
        assert_eq!(
            menu_bounds_before, menu_bounds_after,
            "chat-history-menu bounds must stay identical after message injection"
        );
        let after_shot = Capture::take(
            &mut harness.cx,
            harness.handle,
            "chat-history-menu-over-table",
        );
        before_shot.maybe_dump_diff(&after_shot, "chat-history-menu-occlusion");

        let interior = Bounds {
            origin: point(
                menu_bounds_after.left() + px(4.),
                menu_bounds_after.top() + px(4.),
            ),
            size: size(
                (menu_bounds_after.size.width - px(8.)).max(px(1.)),
                (menu_bounds_after.size.height - px(8.)).max(px(1.)),
            ),
        };
        let diff_pixels = before_shot.changed_pixels_in(&after_shot, interior);
        assert_eq!(
            diff_pixels, 0,
            "open chat-history-menu interior {interior:?} must completely occlude message list & markdown tables beneath it (got {diff_pixels} leaked pixels)"
        );
    }

    fn rtl_table_keeps_index_cover_and_code_block_clean() {
        let mut harness = boot_shell((1280.0, 820.0), ThemePreference::Light);
        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.set_locale(Locale::Ar, cx);
                state.set_auto_size_columns(false, cx);
                state.set_column_width(rv_core::ColumnId::Title, 320, cx);
                state.set_column_width(rv_core::ColumnId::Artist, 220, cx);
                state.set_column_width(rv_core::ColumnId::Album, 220, cx);
            });
        });
        activate_chat(&mut harness.cx, &harness.state, harness.handle);
        // Match playground's 3-draw offscreen frame loop (no simulate_next_frame).
        for _ in 0..3 {
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
        }
        let chat_pane = harness
            .cx
            .update(|cx| mounted_chat(&harness.view, &harness.state, cx));
        harness.cx.update(|cx| {
            chat_pane.update(cx, |pane, cx| {
                pane.seed_catalog_sync(cx);
                pane.inject_wire(
                    rv_core::AgentStreamWireEvent::Chunk {
                        stream_id: "rtl-shot".into(),
                        chunk: json!({
                            "type": "TEXT_MESSAGE_CONTENT",
                            "messageId": "rtl-msg",
                            "delta": "```flac\nmetaflac --show-sample-rate \"01 - So What.flac\"\n```"
                        }),
                    },
                    cx,
                );
            });
        });
        for _ in 0..3 {
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
        }

        let _shot = Capture::take(&mut harness.cx, harness.handle, "rtl-shell-table-and-code");
        harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                let hscroll = window.find("library-track-table").bounds();
                let index = window.find("column-picker-trigger").bounds();
                let cover = window.find("col-header-cover").bounds();
                assert!(
                    index.right() <= hscroll.right() + px(1.)
                        && cover.right() <= hscroll.right() + px(1.)
                        && index.left() >= hscroll.left() - px(1.),
                    "RTL # ({index:?}) and Cover ({cover:?}) columns must sit unclipped inside hscroll {hscroll:?}"
                );
            })
            .unwrap();
    }

    fn realtime_analyzers_paint_signal_and_dark_scope_pixels() {
        let mut harness = boot_shell((1280.0, 820.0), ThemePreference::Light);
        let (peak_tab, spec_tab, scope_tab) = (
            "tab-render-peak".to_owned(),
            "tab-render-spectrum".to_owned(),
            "tab-render-osc".to_owned(),
        );
        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                let mut ws = WorkspaceState::default();
                ws.tabs.insert(
                    peak_tab.clone(),
                    TabRecord {
                        id: peak_tab.clone(),
                        plugin: "peak-meter".into(),
                        run_id: "live".into(),
                        title: None,
                        state: json!({}),
                    },
                );
                ws.tabs.insert(
                    spec_tab.clone(),
                    TabRecord {
                        id: spec_tab.clone(),
                        plugin: "spectrum".into(),
                        run_id: "live".into(),
                        title: None,
                        state: json!({"palette": "darkScope", "displayMode": "bars"}),
                    },
                );
                ws.tabs.insert(
                    scope_tab.clone(),
                    TabRecord {
                        id: scope_tab.clone(),
                        plugin: "oscilloscope".into(),
                        run_id: "live".into(),
                        title: None,
                        state: json!({"palette": "classic", "viewMode": "xyVector"}),
                    },
                );
                ws.tabs.insert(
                    "tab-render-player".into(),
                    TabRecord {
                        id: "tab-render-player".into(),
                        plugin: "player".into(),
                        run_id: "live".into(),
                        title: None,
                        state: json!({}),
                    },
                );
                ws.items = vec![
                    CanvasItem::Block {
                        id: "render-peak".into(),
                        rect: GridRect {
                            col: 0,
                            row: 0,
                            col_span: 16,
                            row_span: 28,
                        },
                        tab_id: peak_tab.clone(),
                    },
                    CanvasItem::Block {
                        id: "render-spec".into(),
                        rect: GridRect {
                            col: 16,
                            row: 0,
                            col_span: 16,
                            row_span: 28,
                        },
                        tab_id: spec_tab.clone(),
                    },
                    CanvasItem::Block {
                        id: "render-scope".into(),
                        rect: GridRect {
                            col: 32,
                            row: 0,
                            col_span: 16,
                            row_span: 28,
                        },
                        tab_id: scope_tab.clone(),
                    },
                    CanvasItem::Block {
                        id: "render-player".into(),
                        rect: GridRect {
                            col: 0,
                            row: 28,
                            col_span: 48,
                            row_span: 4,
                        },
                        tab_id: "tab-render-player".into(),
                    },
                ];
                state.apply_synced_workspace(ws, "test", cx);
            })
        });
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
            })
            .unwrap();
        let idle = Capture::take(&mut harness.cx, harness.handle, "analyzers-idle");

        // Inject stereo harmonic signal so all three PlotCanvas views paint live graphics.
        let tap = harness
            .cx
            .update(|cx| harness.state.read(cx).app().transport().audio_tap());
        let frames = 4096usize;
        let mut pcm = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / 48_000.0;
            pcm.push(0.82 * (2.0 * std::f32::consts::PI * 1_000.0 * t).sin());
            pcm.push(0.75 * (2.0 * std::f32::consts::PI * 1_000.0 * t + 0.9).sin());
        }
        tap.inject_test_samples(&pcm, 2, 48_000, 1.0, 1, 1, rv_audio::TapStreamState::Active);
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.refresh();
                window.render_frame(cx);
                window.render_frame(cx);
            })
            .unwrap();
        let active = Capture::take(&mut harness.cx, harness.handle, "analyzers-active");
        idle.maybe_dump_diff(&active, "analyzers-signal");

        let (peak_bounds, spec_bounds, scope_bounds) = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                (
                    window
                        .find(format!("peak-meter-{peak_tab}-canvas"))
                        .bounds(),
                    window.find(format!("spectrum-{spec_tab}-canvas")).bounds(),
                    window
                        .find(format!("oscilloscope-{scope_tab}-canvas"))
                        .bounds(),
                )
            })
            .unwrap();

        assert!(
            active.changed_pixels_in(&idle, peak_bounds) > 50,
            "peak-meter PlotCanvas must paint visible meter bars on active audio"
        );
        assert!(
            active.changed_pixels_in(&idle, spec_bounds) > 50,
            "spectrum PlotCanvas must paint visible FFT bars on active audio"
        );
        assert!(
            active.changed_pixels_in(&idle, scope_bounds) > 30,
            "oscilloscope PlotCanvas must paint visible X-Y vector trace on active audio"
        );

        // DarkScope spectrum canvas stays deep dark (#08090c) even inside a Light workbench.
        let dark_bg = active.rgb(
            active.device(spec_bounds.left() + px(4.)),
            active.device(spec_bounds.top() + px(4.)),
        );
        assert!(
            dark_bg[0] < 32 && dark_bg[1] < 32 && dark_bg[2] < 36,
            "DarkScope spectrum background must remain dark inside Light theme; got {dark_bg:?}"
        );
    }

    fn spectrogram_fixture(sample_rate: u32, tones: &[f32]) -> rv_audio::SpectrogramData {
        let seconds = 4.0_f64;
        let frames = (f64::from(sample_rate) * seconds) as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for frame in 0..frames {
            let time = frame as f32 / sample_rate as f32;
            let sample: f32 = tones
                .iter()
                .map(|hz| 0.4 * (std::f32::consts::TAU * hz * time).sin())
                .sum();
            samples.push(sample);
            samples.push(sample);
        }
        rv_audio::compute_spectrogram_from_pcm(
            &samples,
            sample_rate,
            2,
            2048,
            rv_audio::WindowKind::Hann,
            256,
        )
    }

    fn settle_spectrogram(harness: &mut ShellHarness, frames: usize) {
        for _ in 0..frames {
            harness
                .cx
                .advance_clock(std::time::Duration::from_millis(16));
            harness.cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(6));
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .expect("workbench");
        }
    }

    fn click_spectrogram(harness: &mut ShellHarness, id: &str) {
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.render_frame(cx);
                window.click(id.to_owned(), cx);
                window.render_frame(cx);
            })
            .expect("workbench");
    }

    fn choose_spectrogram_option(
        harness: &mut ShellHarness,
        tab: &str,
        _trigger: &str,
        option: &str,
    ) {
        let config_btn = format!("spectrogram-{tab}-config-btn");
        let menu_sentinel = format!("spectrogram-{tab}-reset-zoom");
        let target_opt = format!("spectrogram-{tab}-opt-{option}");
        let opened = harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.render_frame(cx);
                if window.try_find(menu_sentinel).is_none() {
                    window.click(config_btn, cx);
                    window.render_frame(cx);
                }
                window.try_find(target_opt.clone()).is_some()
            })
            .expect("workbench");
        if !opened {
            for idx in 0..16_usize {
                let found = harness
                    .cx
                    .update_window(harness.handle, |_, window, cx| {
                        let Some(sub) = window.try_find(("submenu-trigger", idx)) else {
                            return false;
                        };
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
                        window.try_find(target_opt.clone()).is_some()
                    })
                    .expect("workbench");
                if found {
                    break;
                }
                harness
                    .cx
                    .advance_clock(std::time::Duration::from_millis(180));
                harness.cx.run_until_parked();
                let found_after_delay = harness
                    .cx
                    .update_window(harness.handle, |_, window, cx| {
                        window.render_frame(cx);
                        window.try_find(target_opt.clone()).is_some()
                    })
                    .expect("workbench");
                if found_after_delay {
                    break;
                }
            }
        }
        click_spectrogram(harness, &target_opt);
    }

    fn find_canvas(harness: &mut ShellHarness, canvas: &str) -> Option<Bounds<Pixels>> {
        harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                window.try_find(canvas.to_owned()).map(|el| el.bounds())
            })
            .expect("workbench")
    }

    /// Device-pixel plot rect inside a spectrogram canvas (axis gutter, colorbar, time axis).
    fn spectrogram_plot_area(capture: &Capture, canvas: Bounds<Pixels>) -> (i32, i32, i32, i32) {
        (
            capture.device(canvas.left() + px(40.0)),
            capture.device(canvas.right() - px(26.0)),
            capture.device(canvas.top() + px(8.0)),
            capture.device(canvas.bottom() - px(18.0)),
        )
    }

    fn spectrogram_distinct_colors(capture: &Capture, area: (i32, i32, i32, i32)) -> usize {
        let (left, right, top, bottom) = area;
        let mut seen = std::collections::HashSet::new();
        let mut y = top;
        while y < bottom {
            let mut x = left;
            while x < right {
                seen.insert(capture.rgb(x, y));
                x += 5;
            }
            y += 5;
        }
        seen.len()
    }

    fn spectrogram_count(
        capture: &Capture,
        area: (i32, i32, i32, i32),
        predicate: impl Fn([i32; 3]) -> bool,
    ) -> usize {
        let (left, right, top, bottom) = area;
        let mut count = 0;
        let mut y = top;
        while y < bottom {
            let mut x = left;
            while x < right {
                if predicate(capture.rgb(x, y)) {
                    count += 1;
                }
                x += 2;
            }
            y += 2;
        }
        count
    }

    /// Saturated pixels in the strongest single row, so a one-pixel tone line is never missed.
    fn spectrogram_saturated_row(capture: &Capture, area: (i32, i32, i32, i32)) -> usize {
        let (left, right, top, bottom) = area;
        let mut best = 0;
        for y in top..bottom {
            let mut count = 0;
            for x in left..right {
                let [r, g, b] = capture.rgb(x, y);
                if r.max(g).max(b) > 150 {
                    count += 1;
                }
            }
            best = best.max(count);
        }
        best
    }

    fn spectrogram_luma_extreme(
        capture: &Capture,
        x0: i32,
        x1: i32,
        y0: i32,
        y1: i32,
        want_min: bool,
    ) -> f32 {
        let mut best = if want_min { f32::MAX } else { f32::MIN };
        for y in y0..y1 {
            for x in x0..x1 {
                let luma = capture.luma(x, y);
                best = if want_min {
                    best.min(luma)
                } else {
                    best.max(luma)
                };
            }
        }
        best
    }

    fn spectrogram_renders_heatmap_diff_and_wipe_pixels() {
        let mut harness = boot_shell((1280.0, 880.0), ThemePreference::Dark);
        let ids = harness.track_ids.clone();
        harness.cx.update(|cx| {
            let app = harness.state.read(cx).app().clone();
            app.seed_spectrogram_for_test(
                ids[0],
                None,
                None,
                Arc::new(spectrogram_fixture(96_000, &[1_000.0, 30_000.0])),
            );
            app.seed_spectrogram_for_test(
                ids[1],
                None,
                None,
                Arc::new(spectrogram_fixture(44_100, &[1_000.0])),
            );
        });
        let (tab, tool_task) = harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.run_plugin_command(
                    "spectrogram.track",
                    "inspect",
                    Invocation {
                        track_ids: vec![ids[0], ids[1]],
                        worklist_id: None,
                        arg: None,
                    },
                    None,
                    cx,
                );
            });
            let (wid, tab_id) = harness
                .state
                .read(cx)
                .tool_windows()
                .values()
                .find(|rec| rec.entry_id == "spectrogram.track")
                .map(|rec| (rec.window_id.clone(), rec.tab.id.clone()))
                .expect("spectrogram.track ToolWindow");
            let tool_task = rv_ui::app::open_tool_window(harness.state.clone(), wid, cx);
            (tab_id, tool_task)
        });
        harness.cx.run_until_parked();
        let tool_handle = rv_ui_kit::test_support::ready(tool_task).expect("tool window");
        harness.handle = tool_handle;
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
            })
            .expect("render spectrogram ToolWindow");
        let canvas = format!("spectrogram-{tab}-canvas");

        // Wait for the seeded analysis and its GPU textures to paint a real heatmap.
        let mut bounds = None;
        for _ in 0..200 {
            settle_spectrogram(&mut harness, 1);
            let Some(found) = find_canvas(&mut harness, &canvas) else {
                continue;
            };
            let shot = Capture::take(&mut harness.cx, harness.handle, "spectrogram-settle");
            let area = spectrogram_plot_area(&shot, found);
            let top_half = (area.0, area.1, area.2, area.2 + (area.3 - area.2) / 2);
            // The 30 kHz tone is a one-pixel line, so check the strongest whole row.
            if spectrogram_distinct_colors(&shot, area) >= 12
                && spectrogram_saturated_row(&shot, top_half) > 8
            {
                bounds = Some(found);
                break;
            }
        }
        let bounds = bounds.expect("the spectrogram heatmap never painted");

        // Spek palette: a varied, colorful heatmap, not a uniform fill.
        let spek = Capture::take(&mut harness.cx, harness.handle, "spectrogram-spek");
        let area = spectrogram_plot_area(&spek, bounds);
        assert!(
            spectrogram_distinct_colors(&spek, area) >= 12,
            "Spek heatmap must paint many distinct colours"
        );
        let colorful = spectrogram_count(&spek, area, |[r, g, b]| {
            r.max(g).max(b) - r.min(g).min(b) > 30
        });
        assert!(
            colorful > 120,
            "Spek heatmap must paint colorful pixels, got {colorful}"
        );
        let (left, right, top, bottom) = area;
        // The Spek ramp paints high energy as saturated red; the 30 kHz tone sits in the top row's
        // upper half (48 kHz..24 kHz), so the strongest painted row there proves the heatmap.
        let top_half = (left, right, top, top + (bottom - top) / 2);
        let tone_pixels = spectrogram_saturated_row(&spek, top_half);
        assert!(
            tone_pixels > 8,
            "Spek heatmap must paint the 30 kHz tone, saturated pixels {tone_pixels}"
        );

        // A−B diff: the 96 kHz-only 30 kHz tone must light up cyan against B's floor.
        choose_spectrogram_option(&mut harness, &tab, "compare-layout", "compare-layout-diff");
        settle_spectrogram(&mut harness, 24);
        let bounds = find_canvas(&mut harness, &canvas).expect("diff canvas");
        let diff = Capture::take(&mut harness.cx, harness.handle, "spectrogram-diff");
        let (left, right, top, bottom) = spectrogram_plot_area(&diff, bounds);
        let ultrasonic = (left, right, top, top + (bottom - top) * 3 / 5);
        let cyan = spectrogram_count(&diff, ultrasonic, |[r, _g, b]| b > r + 15 && b > 70);
        assert!(
            cyan > 20,
            "A−B diff must paint a cyan ultrasonic band (30 kHz), got {cyan}"
        );

        // A/B wipe: the ultrasonic band is bright for A on the left and absent for B on the right.
        choose_spectrogram_option(&mut harness, &tab, "compare-layout", "compare-layout-wipe");
        settle_spectrogram(&mut harness, 24);
        let bounds = find_canvas(&mut harness, &canvas).expect("wipe canvas");
        let wipe = Capture::take(&mut harness.cx, harness.handle, "spectrogram-wipe");
        let (left, right, top, bottom) = spectrogram_plot_area(&wipe, bounds);
        let width = right - left;
        let height = bottom - top;
        let band_y = top + (height as f32 * (1.0 - 30_000.0 / 48_000.0)) as i32;
        let band = (band_y - 4).max(top)..(band_y + 4).min(bottom);
        let left_luma = spectrogram_luma_extreme(
            &wipe,
            left + width / 10,
            left + width * 4 / 10,
            band.start,
            band.end,
            false,
        );
        let right_luma = spectrogram_luma_extreme(
            &wipe,
            left + width * 6 / 10,
            left + width * 9 / 10,
            band.start,
            band.end,
            true,
        );
        assert!(
            left_luma - right_luma > 20.0,
            "wipe must paint A's 30 kHz energy on the left and B's floor on the right; \
             left={left_luma}, right={right_luma}"
        );

        // Mono palette inverts between a light and a dark plot at the same high-energy pixel.
        choose_spectrogram_option(&mut harness, &tab, "palette", "palette-mono");

        harness.cx.update(|cx| {
            harness
                .state
                .update(cx, |state, cx| state.set_theme(ThemePreference::Light, cx));
        });
        settle_spectrogram(&mut harness, 24);
        let light_bounds = find_canvas(&mut harness, &canvas).expect("mono light canvas");
        let light = Capture::take(&mut harness.cx, harness.handle, "spectrogram-mono-light");

        harness.cx.update(|cx| {
            harness
                .state
                .update(cx, |state, cx| state.set_theme(ThemePreference::Dark, cx));
        });
        settle_spectrogram(&mut harness, 24);
        let bounds = find_canvas(&mut harness, &canvas).expect("mono dark canvas");
        let dark = Capture::take(&mut harness.cx, harness.handle, "spectrogram-mono-dark");

        let tone_band = |capture: &Capture, canvas: Bounds<Pixels>| {
            let (left, right, top, bottom) = spectrogram_plot_area(capture, canvas);
            let width = right - left;
            let height = bottom - top;
            let band_y = top + (height as f32 * (1.0 - 30_000.0 / 48_000.0)) as i32;
            (
                left + width / 4,
                left + width * 35 / 100,
                (band_y - 6).max(top),
                (band_y + 6).min(bottom),
            )
        };
        let (lx0, lx1, ly0, ly1) = tone_band(&light, light_bounds);
        let light_tone = spectrogram_luma_extreme(&light, lx0, lx1, ly0, ly1, true);
        let (dx0, dx1, dy0, dy1) = tone_band(&dark, bounds);
        let dark_tone = spectrogram_luma_extreme(&dark, dx0, dx1, dy0, dy1, false);
        assert!(
            dark_tone - light_tone >= 100.0,
            "Mono palette must invert high-energy pixels between themes; \
             dark={dark_tone}, light={light_tone}"
        );
        light.maybe_dump_diff(&dark, "spectrogram-mono-theme-inversion");
        harness.cx.update(rv_ui::app::close_auxiliary_windows);
    }

    fn mount_spectrum_spectrogram_split(harness: &mut ShellHarness) -> (String, String, String) {
        let spec_group_id = "spectrum-split".to_owned();
        let gram_group_id = "spectrogram-split".to_owned();
        let spec_tab = "tab-spec-split".to_owned();
        let gram_tab = "tab-gram-split".to_owned();
        let mut ws = WorkspaceState::default();
        ws.tabs.insert(
            spec_tab.clone(),
            TabRecord {
                id: spec_tab.clone(),
                plugin: "spectrum".into(),
                run_id: "live".into(),
                title: None,
                state: json!({}),
            },
        );
        ws.tabs.insert(
            gram_tab.clone(),
            TabRecord {
                id: gram_tab.clone(),
                plugin: "spectrogram.live".into(),
                run_id: "live".into(),
                title: None,
                state: json!({}),
            },
        );
        ws.tabs.insert(
            "tab-player-split".into(),
            TabRecord {
                id: "tab-player-split".into(),
                plugin: "player".into(),
                run_id: "live".into(),
                title: None,
                state: json!({}),
            },
        );
        ws.items = vec![
            CanvasItem::Block {
                id: "block-player-split".into(),
                rect: GridRect {
                    col: 0,
                    row: 0,
                    col_span: 48,
                    row_span: 8,
                },
                tab_id: "tab-player-split".into(),
            },
            CanvasItem::Block {
                id: spec_group_id.clone(),
                rect: GridRect {
                    col: 0,
                    row: 22,
                    col_span: 24,
                    row_span: 10,
                },
                tab_id: spec_tab.clone(),
            },
            CanvasItem::Block {
                id: gram_group_id,
                rect: GridRect {
                    col: 24,
                    row: 22,
                    col_span: 24,
                    row_span: 10,
                },
                tab_id: gram_tab.clone(),
            },
        ];
        harness.cx.update(|cx| {
            harness
                .state
                .update(cx, |state, cx| state.apply_synced_workspace(ws, "test", cx));
        });
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
            })
            .expect("render split canvas groups");
        (spec_tab, gram_tab, spec_group_id)
    }

    fn spectrogram_bottom_dock_split_keeps_labels_and_colorbar_inside_bounds() {
        let mut harness = boot_shell((1280.0, 820.0), ThemePreference::Dark);
        let track_id = harness.track_ids[0];
        harness.cx.update(|cx| {
            let app = harness.state.read(cx).app().clone();
            let mut row = fixture_track(1, "Begin...", "Miles Davis", "Kind of Blue");
            row.sample_rate = Some(44_100);
            row.bit_depth = Some(16);
            row.duration_ms = 4_000;
            app.repo().upsert_tracks(&[row]).expect("update fixture");
            app.seed_spectrogram_for_test(
                track_id,
                None,
                None,
                Arc::new(spectrogram_fixture(44_100, &[1_000.0, 6_000.0, 14_000.0])),
            );
            harness.state.update(cx, |state, cx| {
                state.set_locale(Locale::ZhHans, cx);
                let first_row = state.tracks_page().rows.first().cloned();
                let mut snap = state.playback_snapshot().player_state.clone();
                snap.status = PlayerStatus::Playing;
                snap.track_id = Some(track_id);
                snap.duration = 4.0;
                snap.current_time = 2.0;
                state.set_playback_preview(snap, first_row, cx);
            });
        });

        let tap = harness
            .cx
            .update(|cx| harness.state.read(cx).app().transport().audio_tap());
        let frames = 4096usize;
        let mut pcm = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / 44_100.0;
            pcm.push(0.75 * (2.0 * std::f32::consts::PI * 1_000.0 * t).sin());
            pcm.push(0.70 * (2.0 * std::f32::consts::PI * 6_000.0 * t).sin());
        }
        tap.inject_test_samples(&pcm, 2, 44_100, 1.0, 1, 1, rv_audio::TapStreamState::Active);

        let (spec_tab, gram_tab, spec_group_id) = mount_spectrum_spectrogram_split(&mut harness);

        let gram_canvas_id = format!("spectrogram-{gram_tab}-canvas");
        let spec_canvas_id = format!("spectrum-{spec_tab}-canvas");
        let mut ready_bounds = None;
        for _ in 0..200 {
            settle_spectrogram(&mut harness, 1);
            let Some(gram_bounds) = find_canvas(&mut harness, &gram_canvas_id) else {
                continue;
            };
            let Some(_) = find_canvas(&mut harness, &spec_canvas_id) else {
                continue;
            };
            let shot = Capture::take(&mut harness.cx, harness.handle, "spectrogram-split-settle");
            let area = spectrogram_plot_area(&shot, gram_bounds);
            if spectrogram_distinct_colors(&shot, area) >= 12 {
                ready_bounds = Some(gram_bounds);
                break;
            }
        }
        let canvas = ready_bounds.expect("split spectrogram heatmap never painted");
        let shot = Capture::take(
            &mut harness.cx,
            harness.handle,
            "spectrogram-bottom-split-zh-dark",
        );

        let (spec_card, card, spec_canvas, overlay_bg, shell_bg) = harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                assert!(
                    window
                        .try_find(format!("spectrogram-{gram_tab}-probe"))
                        .is_none(),
                    "spectrogram bottom probe bar must be removed"
                );
                let mono = harness.state.read(cx).mono_theme();
                (
                    window
                        .find(format!("canvas-block-{spec_group_id}"))
                        .bounds(),
                    window.find("canvas-block-spectrogram-split").bounds(),
                    window.find(spec_canvas_id.clone()).bounds(),
                    Rgba::from(mono.spectrogram_overlay(false).bg),
                    Rgba::from(mono.bg_canvas),
                )
            })
            .unwrap();
        let canvas_bg_rgb =
            [overlay_bg.r, overlay_bg.g, overlay_bg.b].map(|c| (c * 255.0).round() as i32);

        assert!(
            spec_card.right() <= card.left() + px(1.),
            "spectrum card ({spec_card:?}) must stay left of spectrogram card ({card:?})"
        );
        assert!(
            (spec_canvas.bottom() - canvas.bottom()).abs() <= px(0.5),
            "spectrogram canvas bottom ({}) must align with spectrum canvas bottom ({})",
            canvas.bottom().as_f32(),
            spec_canvas.bottom().as_f32()
        );
        assert!(
            canvas.left() >= card.left()
                && canvas.right() <= card.right()
                && canvas.top() >= card.top()
                && canvas.bottom() <= card.bottom(),
            "spectrogram canvas ({canvas:?}) must stay strictly inside dock card ({card:?})"
        );

        // 1. Top border safety: top 1.5 px at canvas.top() must stay pure canvas_bg (no clipped label),
        // while y = 2.5..8.0 above slot.rect.y must contain "22k" (left) and zero colorbar '0' tick.
        let top_edge_strip = Bounds {
            origin: canvas.origin,
            size: size(canvas.size.width, px(1.5)),
        };
        let top_edge_contrast = max_contrast_in_bounds(&shot, top_edge_strip, canvas_bg_rgb);
        assert!(
            top_edge_contrast <= 20,
            "top 1.5 px edge of spectrogram canvas must stay unclipped background, got contrast {top_edge_contrast}"
        );
        let top_y_label_box = Bounds {
            origin: point(canvas.left() + px(8.), canvas.top() + px(2.5)),
            size: size(px(28.), px(5.5)),
        };
        assert!(
            max_contrast_in_bounds(&shot, top_y_label_box, canvas_bg_rgb) >= 60,
            "top frequency tick ('22k') must paint above slot.rect.y without top clipping"
        );
        let top_cb_label_box = Bounds {
            origin: point(canvas.right() - px(36.), canvas.top() + px(2.0)),
            size: size(px(30.), px(5.0)),
        };
        let top_cb_contrast = max_contrast_in_bounds(&shot, top_cb_label_box, canvas_bg_rgb);
        assert!(
            top_cb_contrast <= 20,
            "colorbar top area must have zero '0' tick label, got contrast {top_cb_contrast}"
        );

        // 2. Compact 8 px gutter isolation and clean 12 px colorbar ramp inside the card:
        // plot_right = canvas.right() - 26, bar_left = canvas.right() - 18, bar_right = canvas.right() - 6.
        let plot_right = canvas.right() - px(26.0);
        let plot_bottom = canvas.bottom() - px(18.0);
        let bar_left = canvas.right() - px(18.0);
        let bar_right = canvas.right() - px(6.0);

        let gutter_guard = Bounds {
            origin: point(plot_right + px(1.0), canvas.top() + px(2.0)),
            size: size(
                bar_left - plot_right - px(2.0),
                plot_bottom - canvas.top() + px(2.0),
            ),
        };
        let guard_contrast = max_contrast_in_bounds(&shot, gutter_guard, canvas_bg_rgb);
        assert!(
            guard_contrast <= 20,
            "8 px gutter between slot.rect.right() and bar.x must stay clean overlay.bg with zero dB labels, got contrast {guard_contrast}"
        );
        let colorbar_dev = (
            shot.device(bar_left + px(1.5)),
            shot.device(bar_right - px(1.5)),
            shot.device(canvas.top() + px(9.5)),
            shot.device(plot_bottom - px(1.5)),
        );
        assert!(
            spectrogram_distinct_colors(&shot, colorbar_dev) >= 10,
            "12 px colorbar must paint a multi-stop palette ramp inside the card"
        );
        let cb_mid_x = shot.clamp_x((colorbar_dev.0 + colorbar_dev.1) / 2);
        let cb_top_luma = shot.luma(cb_mid_x, colorbar_dev.2 + 2);
        let cb_bot_luma = shot.luma(cb_mid_x, colorbar_dev.3 - 2);
        assert!(
            cb_top_luma - cb_bot_luma >= 120.0,
            "colorbar palette ramp must span bright top ({cb_top_luma}) to dark floor ({cb_bot_luma})"
        );
        let end_time_box = Bounds {
            origin: point(plot_right - px(30.0), plot_bottom + px(3.5)),
            size: size(px(29.5), px(11.0)),
        };
        assert!(
            max_contrast_in_bounds(&shot, end_time_box, canvas_bg_rgb) >= 60,
            "X-axis end timestamp must paint cleanly below plot_bottom without overlapping colorbar"
        );

        // 3. Zero spectrogram/colorbar pixels bleed outside the dock card border.
        let outside_bottom_y = shot.clamp_y(shot.device(card.bottom() + px(2.5)));
        let card_left_x = shot.clamp_x(shot.device(card.left() + px(4.0)));
        let card_right_x = shot.clamp_x(shot.device(card.right() - px(4.0)));
        let mut x = card_left_x;
        while x <= card_right_x {
            let px_rgb = shot.rgb(x, outside_bottom_y);
            assert!(
                near_rgba(px_rgb, shell_bg, 14),
                "pixel outside bottom card border at x={x}, y={outside_bottom_y} leaked: {px_rgb:?}"
            );
            x += 8;
        }
    }

    fn write_progressive_test_wav(path: &Path, sample_rate: u32, tones: &[f32], seconds: f64) {
        let frames = (f64::from(sample_rate) * seconds) as u32;
        let data_len = frames * 2;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2_u16.to_le_bytes());
        bytes.extend_from_slice(&16_u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for frame in 0..frames {
            let time = frame as f32 / sample_rate as f32;
            let sample: f32 = tones
                .iter()
                .map(|hz| 0.3 * (std::f32::consts::TAU * hz * time).sin())
                .sum();
            let quantized = (sample.clamp(-1.0, 1.0) * 32_767.0) as i16;
            bytes.extend_from_slice(&quantized.to_le_bytes());
        }
        std::fs::write(path, bytes).expect("write progressive WAV");
    }

    fn spectrogram_progressive_streaming_lut_paints_in_split_dock() {
        let mut harness = boot_shell((1280.0, 820.0), ThemePreference::Dark);
        let wav_path = harness._dir.path().join("progressive-tones.wav");
        write_progressive_test_wav(&wav_path, 44_100, &[1_000.0, 6_000.0, 14_000.0], 1.5);

        let prog_id = harness.cx.update(|cx| {
            let app = harness.state.read(cx).app().clone();
            let mut row = fixture_track(99, "Progressive Tones", "Test Signal", "LUT Probe");
            row.path = wav_path.to_string_lossy().into_owned();
            row.track_key = "progressive-wav-1".into();
            row.container = "wav".into();
            row.codec = "pcm_s16le".into();
            row.sample_rate = Some(44_100);
            row.channels = Some(1);
            row.bit_depth = Some(16);
            row.duration_ms = 1_500;
            let report = app.repo().upsert_tracks(&[row]).expect("upsert WAV track");
            let id = report.track_ids_by_key["progressive-wav-1"];
            let wl = harness
                .state
                .read(cx)
                .active_worklist_id()
                .expect("active worklist");
            harness.state.update(cx, |state, cx| {
                assert!(state.add_tracks_to_worklist_now(wl, vec![id], cx));
                state.reload_tracks_sync(cx);
                let mut snap = state.playback_snapshot().player_state.clone();
                snap.status = PlayerStatus::Idle;
                snap.track_id = None;
                snap.duration = 0.0;
                snap.current_time = 0.0;
                state.set_playback_preview(snap, None, cx);
            });
            id
        });

        let tap = harness
            .cx
            .update(|cx| harness.state.read(cx).app().transport().audio_tap());
        let frames = 4096usize;
        let mut pcm = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / 44_100.0;
            pcm.push(0.75 * (2.0 * std::f32::consts::PI * 1_000.0 * t).sin());
            pcm.push(0.70 * (2.0 * std::f32::consts::PI * 6_000.0 * t).sin());
        }
        tap.inject_test_samples(&pcm, 2, 44_100, 1.0, 1, 1, rv_audio::TapStreamState::Active);

        let (spec_tab, gram_tab, spec_group_id) = mount_spectrum_spectrogram_split(&mut harness);

        settle_spectrogram(&mut harness, 2);
        let pane: Entity<SpectrogramView> = harness.cx.update(|cx| {
            harness
                .view
                .read(cx)
                .mounted_view_for_test(&gram_tab)
                .expect("mounted live spectrogram view")
                .downcast()
                .expect("SpectrogramView")
        });

        let (started, ready) = std::sync::mpsc::channel();
        let (resume, held) = std::sync::mpsc::channel();
        harness.cx.update(|cx| {
            pane.update(cx, |view, _| view.gate_decode_for_test(started, held));
            harness.state.update(cx, |state, cx| {
                let row = state.track_by_id(prog_id).cloned();
                assert!(row.is_some(), "progressive WAV row loaded in library");
                let mut snap = state.playback_snapshot().player_state.clone();
                snap.status = PlayerStatus::Playing;
                snap.track_id = Some(prog_id);
                snap.duration = 1.5;
                snap.current_time = 0.0;
                state.set_playback_preview(snap, row, cx);
            });
        });

        ready
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("unseeded WAV progressive decoder emitted first batch");

        let gram_canvas_id = format!("spectrogram-{gram_tab}-canvas");
        let spec_canvas_id = format!("spectrum-{spec_tab}-canvas");
        let gram_progress_id = format!("spectrogram-{gram_tab}-progress");

        // 1. Mid-stream partial GPU state: bright warm Spek LUT pixels appear on the left decoded
        // region while the progress bar stays absent, visual_reveal steps monotonically, and the
        // undecoded right half stays floor-dark.
        let mut partial_bounds = None;
        let mut reveal_samples = Vec::new();
        for _ in 0..200 {
            settle_spectrogram(&mut harness, 1);
            assert!(
                find_canvas(&mut harness, &gram_progress_id).is_none(),
                "progress bar must never mount during partial progressive render"
            );
            let (ready_partial, reveal) = harness.cx.update(|cx| {
                let view = pane.read(cx);
                (
                    view.has_any_texture_for_test()
                        && view.is_loading_for_test()
                        && !view.all_slots_ready_for_test(),
                    view.visual_reveal_for_test(),
                )
            });
            if !ready_partial {
                continue;
            }
            if reveal > 0.0 && reveal_samples.last().copied() != Some(reveal) {
                reveal_samples.push(reveal);
            }
            let Some(gram_bounds) = find_canvas(&mut harness, &gram_canvas_id) else {
                continue;
            };
            let Some(_) = find_canvas(&mut harness, &spec_canvas_id) else {
                continue;
            };
            let shot = Capture::take(
                &mut harness.cx,
                harness.handle,
                "spectrogram-progressive-partial-settle",
            );
            let (left, right, top, bottom) = spectrogram_plot_area(&shot, gram_bounds);
            let left_quarter = (left + 2, left + (right - left) / 4, top, bottom);
            let warm_left =
                spectrogram_count(&shot, left_quarter, |[r, _g, b]| r > 150 && r > b + 40);
            if warm_left >= 12 {
                if reveal_samples.len() < 2 {
                    settle_spectrogram(&mut harness, 1);
                    let next_reveal = harness
                        .cx
                        .update(|cx| pane.read(cx).visual_reveal_for_test());
                    if next_reveal > 0.0 && reveal_samples.last().copied() != Some(next_reveal) {
                        reveal_samples.push(next_reveal);
                    }
                }
                partial_bounds = Some(gram_bounds);
                break;
            }
        }
        let partial_bounds =
            partial_bounds.expect("partial progressive LUT spectrogram never painted left tones");
        assert!(
            reveal_samples.len() >= 2
                && 0.0 < reveal_samples[0]
                && reveal_samples[0] < reveal_samples[1]
                && reveal_samples[1] < 1.0,
            "partial reveal must advance monotonically across frames: {reveal_samples:?}"
        );
        assert!(
            find_canvas(&mut harness, &gram_progress_id).is_none(),
            "loading progress bar must never mount during partial progressive render"
        );
        let partial_shot = Capture::take(
            &mut harness.cx,
            harness.handle,
            "spectrogram-progressive-partial",
        );
        let (p_left, p_right, p_top, p_bottom) =
            spectrogram_plot_area(&partial_shot, partial_bounds);
        let p_w = p_right - p_left;
        let p_h = p_bottom - p_top;
        // Sample the undecoded right half below the 16k/20k dashed cutoff guides: must hold zero
        // bright tone pixels (proving left-to-right progressive painting without right-ward stretch).
        let undecoded_right = (
            p_left + p_w / 2,
            p_right - 4,
            p_top + p_h * 35 / 100,
            p_bottom - 4,
        );
        let right_bright = spectrogram_count(&partial_shot, undecoded_right, |[r, g, b]| {
            r.max(g).max(b) > 120
        });
        assert_eq!(
            right_bright, 0,
            "undecoded right half must stay floor-dark while partial stream is gated, got {right_bright}"
        );

        // 2. Release gate and confirm full LUT BGRA render paints across the entire plot width
        // with zero layout jitter and zero pixels leaking outside the dock card.
        resume.send(()).expect("release progressive decode gate");
        let mut full_bounds = None;
        for _ in 0..200 {
            settle_spectrogram(&mut harness, 1);
            assert!(
                find_canvas(&mut harness, &gram_progress_id).is_none(),
                "progress bar must never mount during completion sweep"
            );
            let finished = harness.cx.update(|cx| {
                let view = pane.read(cx);
                view.all_slots_ready_for_test() && !view.is_loading_for_test()
            });
            if !finished {
                continue;
            }
            let Some(gram_bounds) = find_canvas(&mut harness, &gram_canvas_id) else {
                continue;
            };
            let shot = Capture::take(
                &mut harness.cx,
                harness.handle,
                "spectrogram-progressive-full-settle",
            );
            let (left, right, top, bottom) = spectrogram_plot_area(&shot, gram_bounds);
            let right_half = (
                left + (right - left) / 2,
                right - 4,
                top + (bottom - top) * 35 / 100,
                bottom - 4,
            );
            let warm_right =
                spectrogram_count(&shot, right_half, |[r, _g, b]| r > 150 && r > b + 40);
            if warm_right >= 16 {
                full_bounds = Some(gram_bounds);
                break;
            }
        }
        let canvas = full_bounds.expect("completed progressive LUT spectrogram never painted");
        assert_eq!(
            partial_bounds, canvas,
            "split-dock spectrogram canvas bounds must not shift between partial and completed states"
        );
        assert!(
            find_canvas(&mut harness, &gram_progress_id).is_none(),
            "progress bar must never mount after completion"
        );
        assert_eq!(
            harness
                .cx
                .update(|cx| pane.read(cx).visual_reveal_for_test()),
            1.0
        );
        let shot = Capture::take(&mut harness.cx, harness.handle, "spectrogram-progressive");

        let (left, right, top, bottom) = spectrogram_plot_area(&shot, canvas);
        assert!(
            spectrogram_distinct_colors(&shot, (left, right, top, bottom)) >= 12,
            "completed progressive LUT spectrogram must paint distinct heatmap colours"
        );
        let full_w = right - left;
        let full_h = bottom - top;
        let lower_y0 = top + full_h * 35 / 100;
        let lower_y1 = bottom - 4;
        let warm_left = spectrogram_count(
            &shot,
            (left + 2, left + full_w / 2, lower_y0, lower_y1),
            |[r, _g, b]| r > 150 && r > b + 40,
        );
        let warm_right = spectrogram_count(
            &shot,
            (left + full_w / 2, right - 4, lower_y0, lower_y1),
            |[r, _g, b]| r > 150 && r > b + 40,
        );
        assert!(
            warm_left >= 20 && warm_right >= 20,
            "completed progressive LUT spectrogram must paint warm Spek bands across full width \
             (BGRA R/B order intact): left={warm_left}, right={warm_right}"
        );

        let (spec_card, card, overlay_bg, shell_bg) = harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                let mono = harness.state.read(cx).mono_theme();
                (
                    window
                        .find(format!("canvas-block-{spec_group_id}"))
                        .bounds(),
                    window.find("canvas-block-spectrogram-split").bounds(),
                    Rgba::from(mono.spectrogram_overlay(false).bg),
                    Rgba::from(mono.bg_canvas),
                )
            })
            .unwrap();
        assert!(
            spec_card.right() <= card.left() + px(1.),
            "spectrum card ({spec_card:?}) must stay left of spectrogram card ({card:?})"
        );
        assert!(
            canvas.left() >= card.left()
                && canvas.right() <= card.right()
                && canvas.top() >= card.top()
                && canvas.bottom() <= card.bottom(),
            "spectrogram canvas ({canvas:?}) must stay strictly inside dock card ({card:?})"
        );

        let canvas_bg_rgb =
            [overlay_bg.r, overlay_bg.g, overlay_bg.b].map(|c| (c * 255.0).round() as i32);
        let top_edge_strip = Bounds {
            origin: canvas.origin,
            size: size(canvas.size.width, px(1.5)),
        };
        let top_edge_contrast = max_contrast_in_bounds(&shot, top_edge_strip, canvas_bg_rgb);
        assert!(
            top_edge_contrast <= 20,
            "top 1.5 px edge of progressive spectrogram canvas must stay unclipped, got {top_edge_contrast}"
        );

        let outside_bottom_y = shot.clamp_y(shot.device(card.bottom() + px(2.5)));
        let card_left_x = shot.clamp_x(shot.device(card.left() + px(4.0)));
        let card_right_x = shot.clamp_x(shot.device(card.right() - px(4.0)));
        let mut x = card_left_x;
        while x <= card_right_x {
            let px_rgb = shot.rgb(x, outside_bottom_y);
            assert!(
                near_rgba(px_rgb, shell_bg, 14),
                "pixel outside bottom card border at x={x}, y={outside_bottom_y} leaked: {px_rgb:?}"
            );
            x += 8;
        }
    }

    // -----------------------------------------------------------------------------------------
    // Lyrics viewer + editor
    // -----------------------------------------------------------------------------------------

    fn find_element(harness: &mut ShellHarness, id: &str) -> Option<Bounds<Pixels>> {
        harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                window
                    .try_find(id.to_owned())
                    .map(|element| element.bounds())
            })
            .expect("workbench")
    }

    fn click_element(harness: &mut ShellHarness, id: &str) {
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.render_frame(cx);
                window.click(id.to_owned(), cx);
                window.render_frame(cx);
            })
            .expect("workbench");
    }

    fn settle_lyrics(harness: &mut ShellHarness, frames: usize) {
        for _ in 0..frames {
            harness
                .cx
                .advance_clock(std::time::Duration::from_millis(16));
            harness.cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(6));
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .expect("workbench");
        }
    }

    /// Device-pixel background inside the left padding of an element.
    fn element_background(capture: &Capture, bounds: Bounds<Pixels>) -> [i32; 3] {
        let x = capture.device(bounds.left()) + 4;
        let y = capture.device(bounds.top() + bounds.size.height / 2.0);
        capture.rgb(x, y)
    }

    /// Device-pixel luma spread inside an element (text contrast against its fill).
    fn element_luma_spread(capture: &Capture, bounds: Bounds<Pixels>) -> f32 {
        let left = capture.device(bounds.left());
        let right = capture.device(bounds.right());
        let top = capture.device(bounds.top());
        let bottom = capture.device(bounds.bottom());
        let mut min = f32::MAX;
        let mut max = f32::MIN;
        for y in top..bottom {
            for x in left..right {
                let luma = capture.luma(x, y);
                min = min.min(luma);
                max = max.max(luma);
            }
        }
        max - min
    }

    /// 16-bit stereo WAV with `seconds` of silence, so seeking deep into it never clamps.
    fn write_probe_wav(path: &Path, sample_rate: u32, seconds: u32) {
        let frames = sample_rate * seconds;
        let data_len = frames * 4;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&2_u16.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 4).to_le_bytes());
        bytes.extend_from_slice(&4_u16.to_le_bytes());
        bytes.extend_from_slice(&16_u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(44 + data_len as usize, 0);
        std::fs::write(path, bytes).expect("write probe wav");
    }

    fn lyrics_viewer_and_editor_paint_readable_active_line_and_badges() {
        let mut harness = boot_shell((1100.0, 780.0), ThemePreference::Dark);
        let track_id = harness.track_ids[0];

        // Give the first fixture a real 90 s WAV plus a bilingual sidecar; the headless audio
        // drain can then seek to 84 s and drive the active-line highlight.
        let wav = harness._dir.path().join("lyrics-probe.wav");
        write_probe_wav(&wav, 8_000, 90);
        std::fs::write(
            wav.with_extension("lrc"),
            "[00:10.00]First line\n[00:10.00]第一行\n\
             [00:84.00]Active line\n[00:84.00]当前句\n\
             [00:150.00]Later line\n[00:150.00]后面的句子\n",
        )
        .expect("write lyrics sidecar");
        harness.cx.update(|cx| {
            let app = harness.state.read(cx).app().clone();
            let mut track = fixture_track(1, "Blue in Green", "Miles Davis", "Kind of Blue");
            track.path = wav.to_string_lossy().into_owned();
            track.container = "wav".into();
            track.codec = "pcm_s16le".into();
            track.sample_rate = Some(8_000);
            track.channels = Some(2);
            track.duration_ms = 90_000;
            app.repo().upsert_tracks(&[track]).expect("rewrite fixture");
            harness
                .state
                .update(cx, |state, cx| state.reload_library(cx));
        });

        harness.cx.update(|cx| {
            harness
                .state
                .update(cx, |state, cx| state.play_track_at(track_id, 0.0, cx));
        });
        let mut playing = false;
        for _ in 0..200 {
            settle_lyrics(&mut harness, 1);
            if harness.cx.update(|cx| {
                harness
                    .state
                    .read(cx)
                    .playback_snapshot()
                    .player_state
                    .status
                    == PlayerStatus::Playing
            }) {
                playing = true;
                break;
            }
        }
        assert!(playing, "the headless audio drain never started playing");
        harness.cx.update(|cx| {
            harness
                .state
                .update(cx, |state, cx| state.play_track_at(track_id, 84.0, cx));
        });
        settle_lyrics(&mut harness, 12);

        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.activate_canvas_tab("tab-lyrics-live", cx)
            });
        });
        let active_row = "lyrics-line-1";
        let mut ready = false;
        for _ in 0..600 {
            settle_lyrics(&mut harness, 1);
            if find_element(&mut harness, active_row).is_some()
                && harness
                    .cx
                    .update_window(harness.handle, |_, window, _| {
                        gpui_kit::base::test_support::texts(window)
                            .iter()
                            .any(|text| text.text() == "Active line")
                    })
                    .expect("workbench")
            {
                ready = true;
                break;
            }
        }
        assert!(ready, "the bilingual lyrics viewer never painted");
        // Let the 66 ms playhead timer paint the active line before sampling.
        settle_lyrics(&mut harness, 16);

        let dark = Capture::take(&mut harness.cx, harness.handle, "lyrics-viewer-dark");
        let line0 = find_element(&mut harness, "lyrics-line-0").expect("first line");
        let line1 = find_element(&mut harness, active_row).expect("active line");
        let bar1 = find_element(&mut harness, "lyrics-line-bar-1").expect("active accent bar");
        let inactive_bg = element_background(&dark, line0);
        let accent_bar_color = element_background(&dark, bar1);
        assert!(
            max_channel_diff(accent_bar_color, inactive_bg) > 40,
            "the active lyric line must paint a distinct 3px vermilion accent bar; \
             bar={accent_bar_color:?}, inactive={inactive_bg:?}"
        );
        assert!(
            element_luma_spread(&dark, line1) > 80.0,
            "lyric text must stay readable on the active highlight"
        );
        // Both the primary and its translation are painted under the same timestamp.
        let painted: String = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                gpui_kit::base::test_support::texts(window)
                    .iter()
                    .map(|text| text.text().to_owned())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .expect("workbench");
        for text in ["Active line", "当前句"] {
            assert!(painted.contains(text), "missing bilingual line {text:?}");
        }

        // The editor save bar opens inside the `lyrics.track` ToolWindow and paints a readable target badge.
        click_element(&mut harness, "lyrics-overflow-menu");
        let clicked_menu_item = harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                for candidate in [
                    "lyrics-edit-toggle",
                    "lyrics-menu-edit",
                    "lyrics-open-editor",
                ] {
                    if window.try_find(candidate).is_some() {
                        window.click(candidate, cx);
                        window.render_frame(cx);
                        return true;
                    }
                }
                false
            })
            .expect("workbench");
        if !clicked_menu_item {
            harness.cx.update(|cx| {
                harness.state.update(cx, |state, cx| {
                    state.run_plugin_command(
                        "lyrics.track",
                        "edit",
                        Invocation {
                            track_ids: vec![track_id],
                            worklist_id: None,
                            arg: None,
                        },
                        None,
                        cx,
                    );
                });
            });
        }
        harness.cx.run_until_parked();
        let edit_task = harness.cx.update(|cx| {
            let wid = harness
                .state
                .read(cx)
                .tool_windows()
                .values()
                .find(|rec| rec.entry_id == "lyrics.track")
                .map(|rec| rec.window_id.clone())
                .expect("lyrics.track ToolWindow opened by edit toggle");
            rv_ui::app::open_tool_window(harness.state.clone(), wid, cx)
        });
        harness.cx.run_until_parked();
        let edit_handle =
            rv_ui_kit::test_support::ready(edit_task).expect("open lyrics.track offscreen window");
        harness.handle = edit_handle;
        let mut badge = None;
        for _ in 0..120 {
            settle_lyrics(&mut harness, 1);
            if let Some(bounds) = find_element(&mut harness, "lyrics-target-badge") {
                badge = Some(bounds);
                break;
            }
        }
        let badge = badge.expect("the editor target badge never painted");
        let editor_dark = Capture::take(&mut harness.cx, harness.handle, "lyrics-editor-dark");
        let badge_bg_dark = element_background(&editor_dark, badge);
        assert!(
            element_luma_spread(&editor_dark, badge) > 40.0,
            "the target badge must paint readable label pixels"
        );

        // Light and dark themes paint distinct badge fills.
        harness.cx.update(|cx| {
            harness
                .state
                .update(cx, |state, cx| state.set_theme(ThemePreference::Light, cx));
        });
        settle_lyrics(&mut harness, 24);
        let badge = find_element(&mut harness, "lyrics-target-badge").expect("light badge");
        let editor_light = Capture::take(&mut harness.cx, harness.handle, "lyrics-editor-light");
        let badge_bg_light = element_background(&editor_light, badge);
        assert!(
            max_channel_diff(badge_bg_dark, badge_bg_light) > 20,
            "the target badge must differ between dark and light themes; \
             dark={badge_bg_dark:?}, light={badge_bg_light:?}"
        );
        assert!(
            element_luma_spread(&editor_light, badge) > 40.0,
            "the light target badge must paint readable label pixels"
        );
        editor_dark.maybe_dump_diff(&editor_light, "lyrics-badge-theme");
        harness.cx.update(rv_ui::app::close_auxiliary_windows);
    }

    struct LightControlsProbe {
        slider: Entity<SliderState>,
        input_a: Entity<InputState>,
        input_b: Entity<InputState>,
    }

    impl Render for LightControlsProbe {
        fn render(&mut self, _: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let mono = theme::MonoTheme::resolve(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                false,
            );
            div()
                .size_full()
                .bg(mono.bg)
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    TrackSlider::new("probe-light-volume", &self.slider, "Volume", mono)
                        .width(px(180.))
                        .always_show_thumb(true),
                )
                .child(
                    MonoInput::new(&self.input_a, mono)
                        .id("probe-input-a")
                        .size(ControlSize::Large)
                        .aria_label("First field"),
                )
                .child(
                    MonoInput::new(&self.input_b, mono)
                        .id("probe-input-b")
                        .size(ControlSize::Large)
                        .aria_label("Second field"),
                )
        }
    }

    fn count_amber_pixels(capture: &Capture, bounds: Bounds<Pixels>) -> usize {
        let left = capture.clamp_x(capture.device(bounds.left()));
        let right = capture.clamp_x(capture.device(bounds.right()));
        let top = capture.clamp_y(capture.device(bounds.top()));
        let bottom = capture.clamp_y(capture.device(bounds.bottom()));
        let mut count = 0;
        for y in top..bottom {
            for x in left..right {
                let [r, g, b] = capture.rgb(x, y);
                if r >= 150 && r - b >= 60 && r > g {
                    count += 1;
                }
            }
        }
        count
    }

    fn light_track_slider_thumb_and_mono_input_focus_modality_pixels() {
        let mut cx = headless_context();
        cx.update(|cx| {
            theme::apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let (handle, _) = open_offscreen_window(&mut cx, (320.0, 180.0), |window, cx| {
            let slider = cx.new(|_| {
                SliderState::new()
                    .min(0.0)
                    .max(100.0)
                    .step(1.0)
                    .default_value(100.0)
            });
            let input_a = cx.new(|cx| InputState::new(window, cx).placeholder("Search..."));
            let input_b = cx.new(|cx| InputState::new(window, cx).placeholder("Filter..."));
            LightControlsProbe {
                slider,
                input_a,
                input_b,
            }
        });

        let (slider_bounds, input_a_bounds, input_b_bounds) = cx
            .update_window(handle, |_, window, _| {
                let slider = window.find("probe-light-volume").bounds();
                let a = window.find("probe-input-a").bounds();
                let b = window.find("probe-input-b").bounds();
                assert_eq!(
                    a.size.height,
                    px(32.),
                    "ControlSize::Large MonoInput must render at 32px"
                );
                assert_eq!(
                    b.size.height,
                    px(32.),
                    "ControlSize::Large MonoInput must render at 32px"
                );
                (slider, a, b)
            })
            .unwrap();

        let idle = Capture::take(&mut cx, handle, "light-controls-idle");
        // Sample the thumb center near the right end of the 100% slider: must be bright white, never black.
        let thumb_cx = idle.clamp_x(idle.device(slider_bounds.right() - px(6.)));
        let thumb_cy = idle.clamp_y(idle.device(slider_bounds.center().y));
        let mut bright_white_pixels = 0usize;
        for dy in -3i32..=3 {
            for dx in -3i32..=3 {
                let x = idle.clamp_x(thumb_cx + dx);
                let y = idle.clamp_y(thumb_cy + dy);
                let [r, g, b] = idle.rgb(x, y);
                if r >= 240 && g >= 240 && b >= 240 {
                    bright_white_pixels += 1;
                }
            }
        }
        assert!(
            bright_white_pixels >= 8,
            "Light TrackSlider thumb must paint bright white pixels, got {bright_white_pixels}"
        );

        // Pointer click on MonoInput must NOT paint an amber focus ring.
        cx.update_window(handle, |_, window, cx| {
            window.click("probe-input-a", cx);
            window.render_frame(cx);
        })
        .unwrap();
        let clicked = Capture::take(&mut cx, handle, "light-controls-clicked");
        assert_eq!(
            count_amber_pixels(&clicked, input_a_bounds.dilate(px(3.))),
            0,
            "mouse-clicking MonoInput must not paint an amber focus ring"
        );

        // Keyboard Tab onto the second MonoInput MUST paint crisp amber focus pixels.
        cx.update_window(handle, |_, window, cx| {
            window.press("tab", cx);
            window.render_frame(cx);
        })
        .unwrap();
        let tabbed = Capture::take(&mut cx, handle, "light-controls-tabbed");
        let amber_on_tab = count_amber_pixels(&tabbed, input_b_bounds.dilate(px(2.)));
        assert!(
            amber_on_tab >= 20,
            "keyboard Tab focus on MonoInput must paint visible amber border pixels, got {amber_on_tab}"
        );
    }

    fn cover_art_native_rounded_clip_crops_rectangular_image_without_corner_bleed() {
        struct CoverProbe {
            image: Arc<RenderImage>,
            theme: theme::MonoTheme,
        }

        impl Render for CoverProbe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .bg(gpui_kit::rgb(0x101214))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        CoverArt::new(
                            77,
                            Some(Arc::clone(&self.image)),
                            CoverSize::custom_px(140.0),
                            self.theme,
                        )
                        .label("Rectangular artwork"),
                    )
            }
        }

        let mut cx = headless_context();
        let mono_theme =
            theme::MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            theme::apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        // Bright cyan 600x300 (2:1) BGRA image: tests both ObjectFit::Cover horizontal cropping
        // and native PolychromeSprite rounded corner clipping without FastRoundedClip.
        let bgra = RgbaImage::from_pixel(600, 300, image::Rgba([255, 240, 20, 255]));
        let image = Arc::new(RenderImage::new([Frame::new(bgra)]));
        let (handle, _) = open_offscreen_window(&mut cx, (240.0, 240.0), move |_, _| CoverProbe {
            image,
            theme: mono_theme,
        });

        let bounds = cx
            .update_window(handle, |_, window, _| window.find("cover-77-140").bounds())
            .unwrap();
        let shot = Capture::take(&mut cx, handle, "cover-art-native-rounded-clip");
        let bg = shot.rgb(shot.device(px(4.)), shot.device(px(4.)));

        // Interior center must paint bright cyan (R≈20, G≈240, B≈255).
        let center = shot.rgb(
            shot.device(bounds.center().x),
            shot.device(bounds.center().y),
        );
        assert!(
            center[1] >= 200 && center[2] >= 200 && center[0] <= 60,
            "CoverArt interior must paint bright cyan artwork, got {center:?}"
        );

        // Rectangular 2:1 image must NOT bleed past the left/right/top/bottom edges of CoverArt.
        for (label, pt) in [
            ("left", point(bounds.left() - px(4.), bounds.center().y)),
            ("right", point(bounds.right() + px(4.), bounds.center().y)),
            ("top", point(bounds.center().x, bounds.top() - px(4.))),
            ("bottom", point(bounds.center().x, bounds.bottom() + px(4.))),
        ] {
            let px_rgb = shot.rgb(shot.device(pt.x), shot.device(pt.y));
            let delta = px_rgb
                .iter()
                .zip(bg.iter())
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0);
            assert!(
                delta <= 6,
                "rectangular ObjectFit::Cover artwork bled outside {label} edge: got {px_rgb:?}, bg {bg:?}"
            );
        }

        // Exact outer corner pixels (outside RADIUS_LG = 12px arc) must stay dark background,
        // never bright cyan, proving native img().rounded(...) clips all 4 corners cleanly.
        for (label, pt) in [
            (
                "top-left",
                point(bounds.left() + px(1.), bounds.top() + px(1.)),
            ),
            (
                "top-right",
                point(bounds.right() - px(1.), bounds.top() + px(1.)),
            ),
            (
                "bottom-left",
                point(bounds.left() + px(1.), bounds.bottom() - px(1.)),
            ),
            (
                "bottom-right",
                point(bounds.right() - px(1.), bounds.bottom() - px(1.)),
            ),
        ] {
            let corner_rgb = shot.rgb(shot.device(pt.x), shot.device(pt.y));
            assert!(
                corner_rgb[1] < 80 && corner_rgb[2] < 80,
                "CoverArt {label} rounded corner leaked cyan artwork: {corner_rgb:?}"
            );
        }
    }

    fn scrolled_cover_art_in_uniform_list_clips_cleanly_at_viewport_edges() {
        use gpui_kit::{ListSizingBehavior, ScrollDelta, UniformListScrollHandle, uniform_list};

        struct ScrolledCoverListProbe {
            image: Arc<RenderImage>,
            theme: theme::MonoTheme,
            scroll: UniformListScrollHandle,
        }

        impl Render for ScrolledCoverListProbe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let image = Arc::clone(&self.image);
                let theme = self.theme;
                let mut list = uniform_list("probe-cover-list", 12, move |range, _, _| {
                    range
                        .map(|idx| {
                            div()
                                .w_full()
                                .h(px(108.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    CoverArt::new(
                                        (idx + 1) as i64,
                                        Some(Arc::clone(&image)),
                                        CoverSize::Lg,
                                        theme,
                                    )
                                    .label(format!("Cover {idx}")),
                                )
                        })
                        .collect()
                });
                list.style().restrict_scroll_to_axis = Some(true);
                div()
                    .size_full()
                    .bg(gpui_kit::rgb(0x101214))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("probe-header")
                            .test_support()
                            .h(px(40.))
                            .w_full()
                            .flex_shrink_0()
                            .bg(gpui_kit::rgb(0x181a1e)),
                    )
                    .child(
                        div()
                            .id("probe-scroll-host")
                            .test_support()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_hidden()
                            .child(
                                list.with_sizing_behavior(ListSizingBehavior::Auto)
                                    .track_scroll(&self.scroll)
                                    .size_full()
                                    .test_support(),
                            ),
                    )
                    .child(
                        div()
                            .id("probe-footer")
                            .test_support()
                            .h(px(40.))
                            .w_full()
                            .flex_shrink_0()
                            .bg(gpui_kit::rgb(0x181a1e)),
                    )
            }
        }

        let mut cx = headless_context();
        let mono_theme =
            theme::MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            theme::apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        // Bright cyan 400x200 (2:1) BGRA artwork to catch any clip/corner bleed during scroll.
        let bgra = RgbaImage::from_pixel(400, 200, image::Rgba([255, 240, 20, 255]));
        let image = Arc::new(RenderImage::new([Frame::new(bgra)]));
        let (handle, _) = open_offscreen_window(&mut cx, (240.0, 320.0), move |_, _| {
            ScrolledCoverListProbe {
                image,
                theme: mono_theme,
                scroll: UniformListScrollHandle::new(),
            }
        });

        // Dispatch 3 consecutive wheel scrolls so `gpui-fast` promotes `uniform_list` to its
        // scroll layer and leaves row 0 partially clipped at the top edge and row 2 at the bottom.
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for _ in 0..3 {
                window.scroll(
                    "probe-cover-list",
                    ScrollDelta::Pixels(point(px(0.), px(-18.))),
                    cx,
                );
                window.render_frame(cx);
            }
        })
        .unwrap();

        let (header, host, footer, row1_cover) = cx
            .update_window(handle, |_, window, _| {
                (
                    window.find("probe-header").bounds(),
                    window.find("probe-scroll-host").bounds(),
                    window.find("probe-footer").bounds(),
                    window.find("cover-2-96").bounds(),
                )
            })
            .unwrap();
        let shot = Capture::take(&mut cx, handle, "scrolled-cover-art-uniform-list");

        // 1. Header above the scroll host and footer below must have ZERO cyan artwork bleed.
        for (region, y) in [
            ("header", header.bottom() - px(4.)),
            ("header-mid", header.center().y),
            ("footer", footer.top() + px(4.)),
            ("footer-mid", footer.center().y),
        ] {
            let rgb = shot.rgb(shot.device(host.center().x), shot.device(y));
            assert!(
                rgb[1] < 80 && rgb[2] < 80,
                "scrolled CoverArt bled cyan into {region}: got {rgb:?}"
            );
        }

        // 2. Partially clipped top cover (just inside top of viewport) must render cyan cleanly.
        let clipped_top = shot.rgb(
            shot.device(host.center().x),
            shot.device(host.top() + px(12.)),
        );
        assert!(
            clipped_top[1] >= 200 && clipped_top[2] >= 200 && clipped_top[0] <= 60,
            "partially scrolled top CoverArt must still paint cyan inside viewport, got {clipped_top:?}"
        );

        // 3. Fully visible scrolled cover must paint bright cyan interior and clean rounded corners.
        let mid_center = shot.rgb(
            shot.device(row1_cover.center().x),
            shot.device(row1_cover.center().y),
        );
        assert!(
            mid_center[1] >= 200 && mid_center[2] >= 200 && mid_center[0] <= 60,
            "visible scrolled CoverArt center must paint cyan, got {mid_center:?}"
        );
        let corner = shot.rgb(
            shot.device(row1_cover.left() + px(1.)),
            shot.device(row1_cover.top() + px(1.)),
        );
        assert!(
            corner[1] < 80 && corner[2] < 80,
            "scrolled CoverArt top-left rounded corner leaked cyan: {corner:?}"
        );
    }
}
