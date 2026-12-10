//! Cover viewer: a native window plus an in-window fallback for headless tests.

use crate::actions::CloseWindow;
use crate::state::{Modal, WorkbenchState};
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Entity, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ObjectFit, ParentElement, PinchEvent, Pixels, Point, Rems, Render, RenderImage, ScrollEvent,
    SharedString, Styled, Subscription, WeakFocusHandle, Window, div, img, px, rems,
};
use rv_ui_kit::components::MonoButton;
use rv_ui_kit::components::focus_scope::FocusScope;
use rv_ui_kit::image_zoom::{
    DOUBLE_CLICK_ZOOM, MAX_ZOOM, MIN_ZOOM, anchor_zoom, fitted_image_box, wheel_zoom_factor,
};
use rv_ui_kit::theme::metrics;
use rv_ui_kit::theme::tabular_font_features;
use std::sync::Arc;

/// Wheel deltas reported in lines are converted at this line height.
const WHEEL_LINE_HEIGHT: Pixels = px(16.);
/// The floating zoom toolbar sits this far above the window's bottom edge.
const TOOLBAR_BOTTOM_OFFSET: Pixels = px(22.);
/// Title / subtitle truncation widths inside the zoom toolbar.
const TITLE_MAX_W: Pixels = px(180.);
const SUBTITLE_MAX_W: Pixels = px(120.);
/// The zoom percentage keeps its width while digits change.
const ZOOM_LABEL_MIN_W: Rems = rems(48. / rv_core::REM_BASE_PX);
/// Corner tools (reset, close) are 28 px circles.
const CORNER_TOOL_RADIUS: Pixels = px(14.);
/// Loading / missing-artwork glyph in an empty frame.
const PLACEHOLDER_ICON_SIZE: Rems = rems(36. / rv_core::REM_BASE_PX);

/// Fallback overlay and the view used by a dedicated viewer window.
pub struct ImageViewerWindow {
    state: Entity<WorkbenchState>,
    native: bool,
    backdrop_pressed: bool,
    drag_origin: Option<Point<Pixels>>,
    drag_pan: (f32, f32),
    focus: FocusScope,
    previous_focus: Option<WeakFocusHandle>,
    did_focus: bool,
    seen_revision: u64,
    _cover_watch: Subscription,
    _activation: Option<Subscription>,
}

impl std::fmt::Debug for ImageViewerWindow {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ImageViewerWindow")
            .finish_non_exhaustive()
    }
}

impl ImageViewerWindow {
    pub fn new(state: Entity<WorkbenchState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(state, false, window, cx)
    }

    /// Native viewer root. Closing the window closes the viewer model.
    pub fn new_native(
        state: Entity<WorkbenchState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // gpui exposes this only on macOS; other platforms have no native titlebar to hide.
        #[cfg(target_os = "macos")]
        window.set_native_titlebar_visibility(false);
        let state_for_close = state.clone();
        window.on_window_should_close(cx, move |_window, cx| {
            crate::app::note_image_viewer_user_close(cx);
            state_for_close.update(cx, |state, cx| state.close_image_viewer(cx));
            true
        });
        let mut view = Self::build(state, true, window, cx);
        view._activation = Some(cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() || !this.state.read(cx).image_viewer().open {
                return;
            }
            let state = this.state.clone();
            cx.defer(move |cx| {
                state.update(cx, |state, cx| state.drain_pending_events(cx));
            });
        }));
        view
    }

    fn build(
        state: Entity<WorkbenchState>,
        native: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = FocusScope::new(cx);
        if native {
            focus.root.focus(window, cx);
        }
        let cover_tick = state.read(cx).cover_tick().clone();
        let _cover_watch = cx.observe(&cover_tick, |_, _, cx| cx.notify());
        Self {
            state,
            native,
            backdrop_pressed: false,
            drag_origin: None,
            drag_pan: (0.0, 0.0),
            focus,
            previous_focus: None,
            did_focus: false,
            seen_revision: 0,
            _cover_watch,
            _activation: None,
        }
    }

    fn close_from_user(&mut self, cx: &mut Context<Self>) {
        let state = self.state.clone();
        cx.defer(move |cx| state.update(cx, |state, cx| state.close_image_viewer(cx)));
    }

    fn apply_zoom(&mut self, next: f32, pan_x: f32, pan_y: f32, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            state.set_image_transform(next, pan_x, pan_y, cx);
        });
    }

    fn zoom_by(
        &mut self,
        factor: f32,
        anchor: Option<Point<Pixels>>,
        reset_any_subunit: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let model = self.state.read(cx).image_viewer();
        let viewport = window.viewport_size();
        let (zoom, pan_x, pan_y) = if let Some(anchor) = anchor {
            anchor_zoom(
                model.zoom,
                model.pan_x,
                model.pan_y,
                model.zoom * factor,
                anchor.x.as_f32(),
                anchor.y.as_f32(),
                viewport.width.as_f32() / 2.0,
                viewport.height.as_f32() / 2.0,
                reset_any_subunit,
            )
        } else {
            let next = (model.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
            if next <= 1.001 && (reset_any_subunit || factor < 1.0) {
                (next, 0.0, 0.0)
            } else {
                (next, model.pan_x, model.pan_y)
            }
        };
        self.apply_zoom(zoom, pan_x, pan_y, cx);
    }

    fn toggle_double_zoom(&mut self, at: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let model = self.state.read(cx).image_viewer();
        if model.zoom > 1.05 {
            self.apply_zoom(1.0, 0.0, 0.0, cx);
            return;
        }
        let viewport = window.viewport_size();
        let (zoom, pan_x, pan_y) = anchor_zoom(
            model.zoom,
            model.pan_x,
            model.pan_y,
            DOUBLE_CLICK_ZOOM,
            at.x.as_f32(),
            at.y.as_f32(),
            viewport.width.as_f32() / 2.0,
            viewport.height.as_f32() / 2.0,
            true,
        );
        self.apply_zoom(zoom, pan_x, pan_y, cx);
    }
}

impl Render for ImageViewerWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.state.read(cx);
        let model = state.image_viewer();
        if !self.native && !state.allows_modal(Modal::ImageViewer) {
            return div().id("image-viewer-covered").into_any_element();
        }
        let visible = model.open
            && (self.native
                || (model.use_fallback
                    && state.viewer_origin_window() == Some(window.window_handle())));
        if self.seen_revision != state.viewer_revision() {
            self.seen_revision = state.viewer_revision();
            self.drag_origin = None;
            self.backdrop_pressed = false;
        }
        if !visible {
            self.focus
                .restore_focus(self.previous_focus.take(), window, cx);
            self.did_focus = false;
            self.drag_origin = None;
            self.backdrop_pressed = false;
            return div().id("image-viewer-closed").into_any_element();
        }
        if !self.did_focus {
            self.did_focus = true;
            if !self.native {
                self.previous_focus = window.focused(cx).map(|focus| focus.downgrade());
            }
            let focus = self.focus.root.clone();
            let state = self.state.clone();
            window.defer(cx, move |window, cx| {
                if state.read(cx).image_viewer().open
                    && state.read(cx).allows_modal(Modal::ImageViewer)
                {
                    focus.focus(window, cx);
                }
            });
        }
        if self.state.read(cx).image_viewer_needs_decode() {
            self.state
                .update(cx, |state, cx| state.ensure_image_viewer_image(cx));
        }
        self.paint(window, cx).into_any_element()
    }
}

impl ImageViewerWindow {
    fn paint(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.state.read(cx).image_viewer();
        let (zoom, pan_x, pan_y) = (model.zoom, model.pan_x, model.pan_y);
        let subtitle = model.subtitle.clone();
        let state = self.state.read(cx);
        let theme = state.mono_theme();
        let locale = model.locale.unwrap_or_else(|| state.locale());
        let viewer_label = rv_i18n::t(locale, "shell.viewer.label");
        let title = if model.title.is_empty() {
            viewer_label.to_owned()
        } else {
            model.title.clone()
        };
        let close_label = rv_i18n::t(locale, "shell.viewer.close");
        let zoom_in = rv_i18n::t(locale, "shell.viewer.zoomIn");
        let zoom_out = rv_i18n::t(locale, "shell.viewer.zoomOut");
        let reset_label = rv_i18n::t(locale, "shell.viewer.reset");
        let zoom_label = format!("{}%", (zoom * 100.0).round() as i32);
        let image = self.state.read(cx).image_viewer_image();
        let loading = self.state.read(cx).image_viewer_loading();
        let viewport = window.viewport_size();
        let native = self.native;
        let native_blur = native && cfg!(any(target_os = "macos", target_os = "windows"));
        let white = theme.viewer_fg;
        self.focus
            .track(div().id("image-viewer").test_support())
            .role(gpui_kit::Role::Dialog)
            .aria_label(viewer_label)
            .size_full()
            .when(!native, |this| this.absolute().inset_0())
            .flex()
            .flex_col()
            .bg(theme
                .viewer_backdrop
                .opacity(if native_blur { 0.24 } else { 0.78 }))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, window, _cx| {
                    this.backdrop_pressed = !window.default_prevented();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event, window, cx| {
                    if std::mem::take(&mut this.backdrop_pressed) && !window.default_prevented() {
                        this.close_from_user(cx);
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.backdrop_pressed = false;
                }),
            )
            .capture_key_down(
                cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                    this.focus.trap_tab(&event.keystroke, window, cx);
                    let key = event.keystroke.key.as_str();
                    match key {
                        "escape" => {
                            this.close_from_user(cx);
                            cx.stop_propagation();
                        }
                        "+" | "=" => {
                            this.zoom_by(1.25, None, false, window, cx);
                            cx.stop_propagation();
                        }
                        "-" | "_" => {
                            this.zoom_by(0.8, None, false, window, cx);
                            cx.stop_propagation();
                        }
                        "0" => {
                            this.apply_zoom(1.0, 0.0, 0.0, cx);
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &CloseWindow, _window, cx| {
                this.close_from_user(cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .id("image-viewer-stage")
                    .relative()
                    .flex_1()
                    .size_full()
                    .overflow_hidden()
                    .test_support()
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                        // GPUI scroll-up is positive; the zoom helper uses DOM wheel signs.
                        let delta_y = -event.delta.pixel_delta(WHEEL_LINE_HEIGHT).y.as_f32();
                        let factor = wheel_zoom_factor(delta_y, event.modifiers.control);
                        if (factor - 1.0).abs() < f32::EPSILON {
                            return;
                        }
                        this.zoom_by(factor, Some(event.position), false, window, cx);
                        cx.stop_propagation();
                    }))
                    .on_pinch(cx.listener(|this, event: &PinchEvent, window, cx| {
                        let factor = 1.0 + event.delta;
                        if factor <= 0.0 {
                            return;
                        }
                        this.zoom_by(factor, Some(event.position), true, window, cx);
                        cx.stop_propagation();
                    }))
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                        let Some(origin) = this.drag_origin else {
                            return;
                        };
                        let zoom = this.state.read(cx).image_viewer().zoom;
                        let dx = event.position.x.as_f32() - origin.x.as_f32();
                        let dy = event.position.y.as_f32() - origin.y.as_f32();
                        this.apply_zoom(zoom, this.drag_pan.0 + dx, this.drag_pan.1 + dy, cx);
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _event: &MouseUpEvent, _window, _cx| {
                            this.drag_origin = None;
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _event: &MouseUpEvent, _window, _cx| {
                            this.drag_origin = None;
                        }),
                    )
                    .child(stage_image(
                        image,
                        zoom,
                        pan_x,
                        pan_y,
                        viewport.width.as_f32(),
                        viewport.height.as_f32(),
                        loading,
                        self.drag_origin.is_some(),
                        title.clone(),
                        theme,
                        cx,
                    )),
            )
            .child(
                div()
                    .id("image-viewer-toolbar")
                    .test_support()
                    .absolute()
                    .bottom(TOOLBAR_BOTTOM_OFFSET)
                    .left(px(0.))
                    .right(px(0.))
                    .flex()
                    .justify_center()
                    .child(
                        gpui_kit::base::Toolbar::new("image-viewer-toolbar-items")
                            .axis(gpui_kit::Axis::Horizontal)
                            .flex()
                            .when(rv_core::is_rtl_locale(locale), |this| {
                                this.flex_row_reverse()
                            })
                            .items_center()
                            .gap_2()
                            .px_3()
                            .h(metrics::CONTROL_H_XL)
                            .rounded_full()
                            .bg(theme.viewer_surface.opacity(0.68))
                            // [DOMAIN_EXCEPTION] image viewer dark-chrome hairline
                            .border_1()
                            .border_color(white.opacity(0.16))
                            .text_color(white)
                            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                                cx.stop_propagation();
                            })
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.backdrop_pressed = false;
                                    cx.stop_propagation();
                                }),
                            )
                            .child(
                                div()
                                    .max_w(TITLE_MAX_W)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(metrics::FONT_SIZE_SM)
                                    .child(title.clone()),
                            )
                            .children(subtitle.map(|subtitle| {
                                div()
                                    .max_w(SUBTITLE_MAX_W)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .text_color(white.opacity(0.65))
                                    .child(subtitle)
                            }))
                            .child(
                                div()
                                    .w(px(1.))
                                    .h(metrics::ICON_SIZE_MD)
                                    .bg(white.opacity(0.15)),
                            )
                            .child(viewer_toolbar_tool(
                                "image-viewer-zoom-out",
                                IconName::ZoomOut,
                                zoom_out,
                                &theme,
                                cx,
                                cx.listener(|this, _event, window, cx| {
                                    cx.stop_propagation();
                                    this.zoom_by(0.8, None, false, window, cx);
                                }),
                            ))
                            .child(
                                div()
                                    .id("image-viewer-zoom")
                                    .text_size(metrics::FONT_SIZE_SM)
                                    .text_center()
                                    .min_w(ZOOM_LABEL_MIN_W)
                                    .font_features(tabular_font_features())
                                    .text_color(white)
                                    .aria_label(SharedString::from(zoom_label.clone()))
                                    .test_text(SharedString::from(zoom_label.clone()))
                                    .child(zoom_label)
                                    .test_support(),
                            )
                            .child(viewer_toolbar_tool(
                                "image-viewer-zoom-in",
                                IconName::ZoomIn,
                                zoom_in,
                                &theme,
                                cx,
                                cx.listener(|this, _event, window, cx| {
                                    cx.stop_propagation();
                                    this.zoom_by(1.25, None, false, window, cx);
                                }),
                            )),
                    )
                    .test_support(),
            )
            .child(
                div()
                    .absolute()
                    .top(metrics::SPACE_20)
                    .flex_row_dir(cx)
                    .items_center()
                    .gap_2()
                    .when(rv_core::is_rtl_locale(locale), |this| {
                        this.left(metrics::SPACE_20)
                    })
                    .when(!rv_core::is_rtl_locale(locale), |this| {
                        this.right(metrics::SPACE_20)
                    })
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.backdrop_pressed = false;
                            cx.stop_propagation();
                        }),
                    )
                    .child(viewer_tool(
                        "image-viewer-reset",
                        IconName::RotateCcw,
                        reset_label,
                        &theme,
                        cx,
                        cx.listener(|this, _event, _window, cx| {
                            cx.stop_propagation();
                            this.apply_zoom(1.0, 0.0, 0.0, cx);
                        }),
                    ))
                    .child(viewer_tool(
                        "image-viewer-close",
                        IconName::X,
                        close_label,
                        &theme,
                        cx,
                        cx.listener(|this, _event, _window, cx| {
                            cx.stop_propagation();
                            this.close_from_user(cx);
                        }),
                    )),
            )
    }
}

fn viewer_tool(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    theme: &rv_ui_kit::theme::MonoTheme,
    _cx: &gpui_kit::App,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> impl IntoElement {
    let white = theme.viewer_fg;
    let scrim = theme.viewer_surface;
    let theme = *theme;
    MonoButton::icon_only(id, icon, label)
        .build_base(&theme)
        .rounded(CORNER_TOOL_RADIUS)
        .bg(scrim.opacity(0.80))
        .text_color(white)
        .hover(move |style| style.bg(theme.viewer_control_hover.opacity(0.86)))
        .active(move |style| style.bg(theme.viewer_control_active.opacity(0.92)))
        // [DOMAIN_EXCEPTION] image viewer dark-chrome hairline
        .border_1()
        .border_color(white.opacity(0.16))
        .on_click(on_click)
}

fn viewer_toolbar_tool(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    theme: &rv_ui_kit::theme::MonoTheme,
    _cx: &gpui_kit::App,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> impl IntoElement {
    let white = theme.viewer_fg;
    let fg = white.opacity(0.86);
    MonoButton::icon_only(id, icon, label)
        .build_base(theme)
        .rounded(metrics::RADIUS_LG)
        .bg(gpui_kit::transparent_black())
        .text_color(fg)
        .hover(move |style| style.bg(white.opacity(0.15)))
        .active(move |style| style.bg(white.opacity(0.22)))
        .on_click(on_click)
}

#[expect(
    clippy::too_many_arguments,
    reason = "render helper fed the viewer's zoom, pan and viewport values from one render pass"
)]
fn stage_image(
    image: Option<Arc<RenderImage>>,
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
    viewport_w: f32,
    viewport_h: f32,
    loading: bool,
    dragging: bool,
    label: String,
    theme: rv_ui_kit::theme::MonoTheme,
    cx: &mut Context<ImageViewerWindow>,
) -> gpui_kit::AnyElement {
    let (source_w, source_h) = if let Some(image) = image.as_ref() {
        let size = image.size(0);
        (size.width.0.max(1) as f32, size.height.0.max(1) as f32)
    } else {
        (320.0, 320.0)
    };
    let (width, height) = fitted_image_box(source_w, source_h, viewport_w, viewport_h, zoom);
    let left = (viewport_w - width) / 2.0 + pan_x;
    let top = (viewport_h - height) / 2.0 + pan_y;
    let can_pan = image.is_some()
        && (zoom > 1.001
            || pan_x.abs() > 0.5
            || pan_y.abs() > 0.5
            || width > viewport_w
            || height > viewport_h);
    let white = theme.viewer_fg;
    let frame = div()
        .id("image-viewer-image")
        .test_support()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .h(px(height))
        .when(can_pan, |this| this.cursor_grab())
        .when(dragging && image.is_some(), |this| this.cursor_grabbing())
        .flex()
        .items_center()
        .justify_center()
        .rounded(metrics::RADIUS_LG)
        // [DOMAIN_EXCEPTION] image viewer dark-chrome hairline
        .border_1()
        .border_color(white.opacity(0.09))
        .shadow(rv_ui_kit::elevation::elevation_shadows(
            rv_core::ElevationLevel::ViewerStage,
            &theme,
        ))
        .overflow_hidden()
        .aria_label(SharedString::from(label))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                window.prevent_default();
                if event.click_count >= 2 {
                    this.drag_origin = None;
                    this.toggle_double_zoom(event.position, window, cx);
                    return;
                }
                let model = this.state.read(cx).image_viewer();
                this.drag_origin = Some(event.position);
                this.drag_pan = (model.pan_x, model.pan_y);
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.backdrop_pressed = false;
                this.drag_origin = None;
                cx.stop_propagation();
            }),
        );
    let frame = if let Some(image) = image {
        frame.child(img(image).size_full().object_fit(ObjectFit::Contain))
    } else {
        let icon = if loading {
            IconName::Disc3
        } else {
            IconName::ImageOff
        };
        frame.child(
            div()
                .text_color(theme.viewer_fg.opacity(0.55))
                .child(Icon::new(icon).size(PLACEHOLDER_ICON_SIZE)),
        )
    };
    frame.into_any_element()
}
