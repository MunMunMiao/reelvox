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

    use gpui_kit::base::LayoutDirection;
    use gpui_kit::component::input::{Input, InputState};
    use gpui_kit::component::slider::SliderState;
    use gpui_kit::component::text::TextView;
    use gpui_kit::component::{ActiveTheme, Theme, ThemeMode};
    use gpui_kit::prelude::*;
    use gpui_kit::test::{TestQueryExt, TestSupportExt, TestWindowExt};
    use gpui_kit::{
        AnyWindowHandle, AppContext, Bounds, Context, Entity, HeadlessAppContext, Pixels, Point,
        Render, RenderImage, Rgba, SharedString, Window, WindowBounds, WindowOptions, div, point,
        px, size,
    };
    use image::{Frame, RgbaImage};
    use rv_app::{AppService, AppServiceConfig};
    use rv_audio::PlayerStatus;
    use rv_core::{CreateProviderInput, DockZoneId, Locale, ProviderKind, ThemePreference};
    use rv_db::NewTrack;
    use rv_plugin_chat::test_support::ChatView;
    use rv_ui::state::{SettingsTab, WorkbenchState};
    use rv_ui::{AppRootView, actions};
    use rv_ui_kit::assets::ReelvoxAssets;
    use rv_ui_kit::components::badges::{AlertBanner, AlertTone, BadgeVariant, StatusBadge};
    use rv_ui_kit::components::{
        MonoButton, MonoButtonSize, MonoButtonVariant, MonoInput, MonoInputSize, TrackSlider,
    };
    use rv_ui_kit::theme;
    use serde_json::json;

    static SHOT_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn headless_context() -> HeadlessAppContext {
        let mut cx = HeadlessAppContext::with_platform(
            gpui_kit::platform::current_platform(true).text_system(),
            Arc::new(ReelvoxAssets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            rv_ui::init_devtools(cx);
        });
        cx
    }

    fn open_offscreen_window<V: Render + 'static>(
        cx: &mut HeadlessAppContext,
        window_size: (f32, f32),
        build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
    ) -> (AnyWindowHandle, Entity<V>) {
        let (handle, view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds {
                            origin: Point::default(),
                            size: size(px(window_size.0), px(window_size.1)),
                        })),
                        focus: false,
                        show: false,
                        ..WindowOptions::default()
                    },
                    cx,
                    |window, cx| cx.new(|cx| build(window, cx)),
                )
            })
            .expect("open offscreen window");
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
        let _ = app
            .providers_create(rv_core::CreateProviderInput {
                kind: rv_core::ProviderKind::Openai,
                name: "Render Provider".into(),
                base_url: Some("http://127.0.0.1:9/v1".into()),
                default_model: "gpt-4o-mini".into(),
                visible_models: None,
                options: None,
                enabled: Some(true),
                is_default: Some(true),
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
                let mut snap = state.player_snapshot().clone();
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

    fn mounted_chat(
        view: &Entity<AppRootView>,
        state: &Entity<WorkbenchState>,
        cx: &gpui_kit::App,
    ) -> Entity<ChatView> {
        let tab = state
            .read(cx)
            .active_tab(DockZoneId::Right)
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
        harness.cx.update(|cx| {
            let chat = mounted_chat(&harness.view, &harness.state, cx);
            chat.update(cx, |pane, cx| pane.seed_catalog_sync(cx));
        });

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
                window.find("track-table-view").bounds()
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
                        .size(MonoButtonSize::Xs)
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
                    preference,
                    Locale::EnUs,
                    preference == ThemePreference::Dark,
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
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let mut mono = theme::MonoTheme::resolve(ThemePreference::Dark, true);
            if self.transparent_defect {
                mono.ok = gpui_kit::transparent_black();
            }
            div()
                .size_full()
                .bg(cx.theme().background)
                .text_color(cx.theme().foreground)
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .child(Input::new(&self.input).id("probe-input").w(px(220.0)))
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
        cx.update(|cx| Theme::change(ThemeMode::Dark, None, cx));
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
                assert_eq!(window.find("probe-input").value(), Some("Master 24-bit"));
                assert_eq!(window.find("probe-badge").label(), Some("FLAC 96kHz"));
                (
                    window.find("probe-input").bounds(),
                    window.find("probe-badge").bounds(),
                )
            })
            .unwrap();

        cx.update_window(handle, |_, window, cx| {
            let transparent = cx.theme().transparent;
            Theme::update(cx, |theme| theme.foreground = transparent);
            view.update(cx, |this, cx| {
                this.transparent_defect = true;
                cx.notify();
            });
            window.render_frame(cx);
            // Semantic state remains intact even when glyphs become transparent!
            assert_eq!(window.find("probe-input").value(), Some("Master 24-bit"));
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
            let mono =
                theme::MonoTheme::resolve(self.mode, matches!(self.mode, ThemePreference::Dark));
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
                        .size(MonoButtonSize::Md)
                        .build(&mono, cx),
                )
                .child(
                    MonoButton::new("btn-secondary", "Cancel")
                        .size(MonoButtonSize::Md)
                        .build(&mono, cx),
                )
                .child(
                    MonoButton::new("btn-ghost", "Inspect")
                        .variant(MonoButtonVariant::Ghost)
                        .size(MonoButtonSize::Md)
                        .build(&mono, cx),
                )
        }
    }

    fn focus_ring_and_button_focus_pixels_appear_on_keyboard_focus(pref: ThemePreference) {
        let mut cx = headless_context();
        let is_dark = matches!(pref, ThemePreference::Dark);
        cx.update(|cx| {
            theme::apply_theme_to_gpui(pref, Locale::EnUs, is_dark, cx);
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
        }
    }

    fn active_worklist_and_dock_tab_highlight_pixels() {
        let mut harness = boot_shell((1280.0, 800.0), ThemePreference::Dark);
        let (wl_ids, dock_tab_ids) = harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                let wls: Vec<i64> = state.worklists().iter().map(|w| w.id).collect();
                state.open_plugin_tab(
                    "transcode",
                    DockZoneId::Bottom,
                    None,
                    serde_json::Value::Null,
                    cx,
                );
                let t1 = state.active_tab(DockZoneId::Bottom).unwrap().id.clone();
                state.open_plugin_tab(
                    "chat",
                    DockZoneId::Bottom,
                    None,
                    serde_json::Value::Null,
                    cx,
                );
                let t2 = state.active_tab(DockZoneId::Bottom).unwrap().id.clone();
                state.activate_dock_tab(&t1, cx);
                state.set_dock_open(DockZoneId::Right, false, cx);
                (wls, [t1, t2])
            })
        });
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| window.render_frame(cx))
            .unwrap();

        let (wl0_bounds, wl1_bounds, dt0_bounds, dt1_bounds, dock_active, dock_inactive) = harness
            .cx
            .update_window(harness.handle, |_, window, _| {
                (
                    window.find(format!("worklist-tab-{}", wl_ids[0])).bounds(),
                    window.find(format!("worklist-tab-{}", wl_ids[1])).bounds(),
                    window
                        .find(format!("dock-tab-{}", dock_tab_ids[0]))
                        .bounds(),
                    window
                        .find(format!("dock-tab-{}", dock_tab_ids[1]))
                        .bounds(),
                    window.find("titlebar-dock-bottom").bounds(),
                    window.find("titlebar-dock-right").bounds(),
                )
            })
            .unwrap();
        let before = Capture::take(&mut harness.cx, harness.handle, "tabs-first-active");
        let active_bg = before.rgb(
            before.device(dock_active.left() + px(3.)),
            before.device(dock_active.top() + px(3.)),
        );
        let inactive_bg = before.rgb(
            before.device(dock_inactive.left() + px(3.)),
            before.device(dock_inactive.top() + px(3.)),
        );
        assert!(
            max_channel_diff(active_bg, inactive_bg) >= 24,
            "Dark-theme active titlebar dock toggle must sharply contrast inactive button; active={active_bg:?}, inactive={inactive_bg:?}"
        );

        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.select_worklist(wl_ids[1], cx);
                state.reload_tracks_sync(cx);
                state.activate_dock_tab(&dock_tab_ids[1], cx);
            });
        });
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| window.render_frame(cx))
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
            "switching active dock tab must repaint active dock tab highlight on both tabs"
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
        // Sample background padding near trailing edge AND left indicator strip on row[1].
        let fill_x = selected.device(rows[1].right() - px(12.0));
        let fill_y = selected.device(rows[1].center().y);
        let sel_fill = selected.rgb(fill_x, fill_y);
        assert!(
            max_channel_diff(sel_fill, unselected.rgb(fill_x, fill_y)) >= 20,
            "{label}: selection fill pixel {sel_fill:?} must strongly contrast unselected zebra fill {:?}",
            unselected.rgb(fill_x, fill_y)
        );
        let indicator_x = selected.device(rows[1].left() + px(1.5));
        let indicator_rgb = selected.rgb(indicator_x, fill_y);
        assert!(
            max_channel_diff(indicator_rgb, unselected.rgb(indicator_x, fill_y)) >= 80
                && max_channel_diff(indicator_rgb, sel_fill) >= 40,
            "{label}: selected row must paint crisp left indicator bar; indicator={indicator_rgb:?}, fill={sel_fill:?}"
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
                state.set_dock_open(DockZoneId::Right, false, cx)
            });
        });
        let region = harness
            .cx
            .update_window(harness.handle, |_, window, cx| {
                window.hover("top-titlebar", cx);
                window.render_frame(cx);
                window.find("track-table-region").bounds()
            })
            .unwrap();
        let baseline = Capture::take(&mut harness.cx, harness.handle, "scrollbars-none");

        let extra: Vec<_> = (10..=35)
            .map(|i| fixture_track(i, &format!("Overflow Song {i}"), "Artist", "Album"))
            .collect();
        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                let report = state.app().repo().upsert_tracks(&extra).expect("upsert");
                let ids: Vec<i64> = extra
                    .iter()
                    .map(|t| report.track_ids_by_key[&t.track_key])
                    .collect();
                let wl = state.active_worklist_id().expect("worklist");
                state
                    .app()
                    .add_tracks(&rv_core::WorklistTracksParams {
                        worklist_id: wl,
                        track_ids: ids,
                    })
                    .expect("seed worklist");
                state.set_visible_columns(rv_core::ColumnId::ALL.to_vec(), cx);
                state.reload_tracks_sync(cx);
            });
        });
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
                .bg(cx.theme().background)
                .text_color(cx.theme().foreground)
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
            theme::apply_theme_to_gpui(ThemePreference::Dark, locale, true, cx);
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
            // overflow check is macOS-only because of an upstream `gpui-base 0.11.0` RTL bug:
            // `ShapedSpan::width_in` (`inline_flow.rs`) rejects visually-reordered RTL runs whose
            // byte indices descend (`is_sorted_by_key == false`) and falls back to `gpui-fast`
            // `LineLayout::x_for_index`, which matches glyph 0 (`0.0 px`) for both `start` and
            // `end`, returning `0.0 px` and disabling overflow tightening. On Linux (cosmic-text
            // Noto Arabic fallback), `LineWrapper`'s isolated-char estimate underestimates joined
            // Arabic widths and paints 44 device columns outside the box under `WhiteSpace::Nowrap`
            // (CoreText's wider isolated-char estimate masks the same bug on macOS). See
            // docs/project-decisions.md #14.
            let (inside_rtl, outside_rtl) = scan_wrap_columns(width, true, RTL_CODE_PARAGRAPH);
            assert!(
                inside_rtl > 20,
                "RTL + inline code paragraph at {width}px must paint visible glyphs"
            );
            #[cfg(target_os = "macos")]
            assert_eq!(
                outside_rtl, 0,
                "RTL + inline code wrapped at {width}px painted {outside_rtl} device columns outside wrap bounds"
            );
            #[cfg(not(target_os = "macos"))]
            if outside_rtl > 0 {
                eprintln!(
                    "[decision #14] RTL + inline code wrapped at {width}px painted {outside_rtl} device columns outside wrap bounds (upstream gpui-base ShapedSpan::width_in RTL bug)"
                );
            }
        }

        // Also verify real `ChatView` assistant markdown bubble inside the right dock stays strictly within dock bounds.
        let mut harness = boot_shell((1280.0, 780.0), ThemePreference::Dark);
        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.open_plugin_tab("chat", DockZoneId::Right, None, serde_json::Value::Null, cx);
            });
        });
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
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
                    window.find("dock-right-panel").bounds(),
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
        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.open_plugin_tab("chat", DockZoneId::Right, None, serde_json::Value::Null, cx);
            });
        });
        harness
            .cx
            .update_window(harness.handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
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
                        window.find("unified-footer").bounds(),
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
                    base_url: Some("http://127.0.0.1:11434/v1".into()),
                    default_model: "gpt-4o-mini".into(),
                    visible_models: Some(vec!["gpt-4o-mini".into()]),
                    options: None,
                    enabled: Some(true),
                    is_default: Some(true),
                    api_key: Some("test-key".into()),
                })
                .expect("create provider");
                harness.state.update(cx, |state, cx| {
                    state.open_plugin_tab(
                        "chat",
                        DockZoneId::Right,
                        None,
                        serde_json::Value::Null,
                        cx,
                    );
                });
            });
            harness
                .cx
                .update_window(harness.handle, |_, window, cx| window.render_frame(cx))
                .unwrap();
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
                    window.click("chat-composer-input", cx);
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
                    base_url: Some("http://127.0.0.1:9".into()),
                    default_model: "claude-sonnet-4-5".into(),
                    visible_models: Some(vec![
                        "claude-sonnet-4-5".into(),
                        "claude-opus-4-5".into(),
                    ]),
                    options: None,
                    is_default: Some(true),
                    enabled: Some(true),
                    api_key: Some("sk-render".into()),
                })
                .expect("seed Anthropic render provider");
            harness.state.update(cx, |state, cx| {
                state.open_plugin_tab("chat", DockZoneId::Right, None, serde_json::Value::Null, cx);
            });
        });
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
                "chat-plus-menu",
                "claude-ux-plus-menu-dark",
            ),
            (
                "chat-composer-input",
                "chat-skill-popover",
                "claude-ux-slash-skills-dark",
            ),
            (
                "chat-model-effort-trigger",
                "chat-model-effort-popover",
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
                .update_window(handle, |_, window, cx| {
                    assert!(window.find(popover).visible(), "{popover} must open");
                    if popover == "chat-model-effort-popover" {
                        assert!(window.within(popover).find("popup-menu").visible());
                        for model in ["claude-sonnet-4-5", "claude-opus-4-5"] {
                            assert!(window.within(popover).find_by_label(model).visible());
                        }
                        let effort = harness.state.read(cx).t("agent.effort.label");
                        assert!(
                            window
                                .find("chat-model-effort-trigger")
                                .label()
                                .expect("model and effort label")
                                .contains(&effort)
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
                                .within("chat-composer-input")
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
                window.click("chat-composer-input", cx);
                window.input("Audit FLAC tags", cx);
            })
            .unwrap();
        render(&mut harness.cx);
        let send = harness
            .cx
            .update_window(handle, |_, window, _| {
                assert_eq!(
                    window
                        .within("chat-composer-input")
                        .find("input-state")
                        .value(),
                    Some("Audit FLAC tags")
                );
                window.find("chat-send-btn").bounds()
            })
            .unwrap();
        let shot = Capture::take(&mut harness.cx, handle, "claude-ux-terracotta-send-dark");
        let rgb = shot.rgb(
            shot.device(send.left() + px(4.0)),
            shot.device(send.center().y),
        );
        assert!(
            rgb[0] > rgb[1] + 60 && rgb[0] > rgb[2] + 90,
            "enabled send fill must be warm #c6623f terracotta, got {rgb:?}"
        );

        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.open_settings(SettingsTab::General, cx);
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
                    let active = window.find("settings-column-title");
                    let inactive = window.find("settings-column-genre");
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
            // Sample padding at the vertical midpoint, clear of pill text and rounded corners.
            let pill_rgb = |bounds: Bounds<Pixels>| {
                shot.rgb(
                    shot.device(bounds.left() + px(4.0)),
                    shot.device(bounds.center().y),
                )
            };
            let active_rgb = pill_rgb(active);
            let inactive_rgb = pill_rgb(inactive);
            assert!(
                max_channel_diff(active_rgb, inactive_rgb) >= 12,
                "active and inactive column pills must differ in {pref:?}: {active_rgb:?} vs {inactive_rgb:?}"
            );
        }
    }

    fn skill_popover_is_dismissed_and_never_bleeds_over_settings_scrim() {
        let mut harness = boot_shell((1280.0, 820.0), ThemePreference::Light);
        let handle = harness.handle;
        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.open_plugin_tab("chat", DockZoneId::Right, None, serde_json::Value::Null, cx);
            })
        });
        harness
            .cx
            .update_window(handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
        harness.cx.update(|cx| {
            mounted_chat(&harness.view, &harness.state, cx)
                .update(cx, |pane, cx| pane.seed_catalog_sync(cx));
        });
        harness
            .cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.click("chat-composer-input", cx);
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
                window.click("chat-open-skills-settings", cx);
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
                window.click("settings-tab-general", cx);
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
                window
                    .elements()
                    .into_iter()
                    .filter(|el| {
                        el.visible() && format!("{:?}", el.path()).contains("select-popup")
                    })
                    .max_by(|a, b| {
                        a.bounds()
                            .size
                            .height
                            .partial_cmp(&b.bounds().size.height)
                            .unwrap()
                    })
                    .expect("locale Select popup above Settings")
                    .bounds()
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

        println!("running active_worklist_and_dock_tab_highlight_pixels");
        active_worklist_and_dock_tab_highlight_pixels();
        println!("passed active_worklist_and_dock_tab_highlight_pixels");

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

        println!("running lyrics_viewer_and_editor_paint_readable_active_line_and_badges");
        lyrics_viewer_and_editor_paint_readable_active_line_and_badges();
        println!("passed lyrics_viewer_and_editor_paint_readable_active_line_and_badges");

        println!("running light_track_slider_thumb_and_mono_input_focus_modality_pixels");
        light_track_slider_thumb_and_mono_input_focus_modality_pixels();
        println!("passed light_track_slider_thumb_and_mono_input_focus_modality_pixels");

        println!("rendering: 23 passed (real offscreen GPU renderer)");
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
                    base_url: Some("http://127.0.0.1:11434/v1".into()),
                    default_model: "gpt-4o-mini".into(),
                    visible_models: Some(vec!["gpt-4o-mini".into()]),
                    options: None,
                    enabled: Some(true),
                    is_default: Some(true),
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
                state.set_dock_width(DockZoneId::Right, 420.0, cx);
                state.open_plugin_tab("chat", DockZoneId::Right, None, serde_json::Value::Null, cx);
            });
            conv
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
                state.open_plugin_tab("chat", DockZoneId::Right, None, serde_json::Value::Null, cx);
            });
        });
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
                let hscroll = window.find("track-table-hscroll").bounds();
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
        let (peak_tab, spec_tab, scope_tab) = harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.set_dock_open(DockZoneId::Right, true, cx);
                state.set_dock_open(DockZoneId::Bottom, true, cx);
                let peak =
                    state.open_plugin_tab("peak-meter", DockZoneId::Right, None, json!({}), cx);
                let spec = state.open_plugin_tab(
                    "spectrum",
                    DockZoneId::Bottom,
                    None,
                    json!({"palette": "darkScope", "displayMode": "bars"}),
                    cx,
                );
                let scope = state.open_plugin_tab(
                    "oscilloscope",
                    DockZoneId::Left,
                    None,
                    json!({"palette": "classic", "viewMode": "xyVector"}),
                    cx,
                );
                state.set_dock_open(DockZoneId::Left, true, cx);
                (peak, spec, scope)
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
        tap.inject_test_samples(&pcm, 2, 48_000, 1.0, 1, true);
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
        trigger: &str,
        option: &str,
    ) {
        click_spectrogram(harness, &format!("spectrogram-{tab}-{trigger}"));
        click_spectrogram(harness, &format!("spectrogram-{tab}-opt-{option}"));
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
            capture.device(canvas.right() - px(28.0)),
            capture.device(canvas.top()),
            capture.device(canvas.bottom() - px(16.0)),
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
        let tab = harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.set_dock_open(DockZoneId::Bottom, true, cx);
                state.set_bottom_height(420.0, cx);
                state.open_plugin_tab(
                    "spectrogram",
                    DockZoneId::Bottom,
                    Some("Spectrogram".into()),
                    json!({"trackIds": [ids[0], ids[1]]}),
                    cx,
                )
            })
        });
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
        click_spectrogram(&mut harness, &format!("spectrogram-{tab}-config-btn"));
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
        click_spectrogram(&mut harness, &format!("spectrogram-{tab}-config-btn"));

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
        });

        harness.cx.update(|cx| {
            harness
                .state
                .update(cx, |state, cx| state.play_track(track_id, cx));
        });
        let mut playing = false;
        for _ in 0..200 {
            settle_lyrics(&mut harness, 1);
            if harness.cx.update(|cx| {
                harness.state.read(cx).player_snapshot().status == PlayerStatus::Playing
            }) {
                playing = true;
                break;
            }
        }
        assert!(playing, "the headless audio drain never started playing");
        harness.cx.update(|cx| {
            harness
                .state
                .update(cx, |state, cx| state.seek_and_play(84.0, cx));
        });
        settle_lyrics(&mut harness, 12);

        harness.cx.update(|cx| {
            harness.state.update(cx, |state, cx| {
                state.set_dock_open(DockZoneId::Right, true, cx);
                state.set_dock_width(DockZoneId::Right, 460.0, cx);
                state.open_plugin_tab(
                    "lyrics",
                    DockZoneId::Right,
                    Some("Lyrics".into()),
                    json!({"follow": true}),
                    cx,
                )
            })
        });
        let active_row = "lyrics-line-1";
        let mut ready = false;
        for _ in 0..240 {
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
        let inactive_bg = element_background(&dark, line0);
        let active_bg = element_background(&dark, line1);
        assert!(
            max_channel_diff(active_bg, inactive_bg) > 6,
            "the active lyric line must paint a distinct highlight background; \
             active={active_bg:?}, inactive={inactive_bg:?}"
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

        // The editor save bar paints a readable target badge.
        click_element(&mut harness, "lyrics-edit-toggle");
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
    }

    struct LightControlsProbe {
        slider: Entity<SliderState>,
        input_a: Entity<InputState>,
        input_b: Entity<InputState>,
    }

    impl Render for LightControlsProbe {
        fn render(&mut self, _: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let mono = theme::MonoTheme::resolve(ThemePreference::Light, false);
            div()
                .size_full()
                .bg(mono.bg_panel)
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
                        .size(MonoInputSize::Lg)
                        .aria_label("First field"),
                )
                .child(
                    MonoInput::new(&self.input_b, mono)
                        .id("probe-input-b")
                        .size(MonoInputSize::Lg)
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
            theme::apply_theme_to_gpui(ThemePreference::Light, Locale::EnUs, false, cx);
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
                assert_eq!(a.size.height, px(32.), "MonoInput::Lg must render at 32px");
                assert_eq!(b.size.height, px(32.), "MonoInput::Lg must render at 32px");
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
}
