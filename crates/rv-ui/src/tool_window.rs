//! Ephemeral standalone OS window root for `SurfaceKind::ToolWindow` plugins.

use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, FocusHandle, IntoElement, MouseButton, ParentElement, Pixels, Render,
    SharedString, Styled, Subscription, Window, WindowControlArea, div, px,
};
use rv_components::{ConfirmDialog, Divider, DividerTone, MonoButtonVariant};
use rv_core::{SupportedPlatform, TOP_BAR_HEIGHT};
use rv_ui_kit::theme::metrics;

use crate::actions::CloseWindow;
use crate::app::capture_window_geometry;
use crate::layout::client_caption_controls::{client_caption_controls, titlebar_mouse_down};
use crate::plugins::PluginRegistry;
use crate::state::WorkbenchState;

const TOP_BAR_H: Pixels = px(TOP_BAR_HEIGHT as f32);
const TRAFFIC_CLEARANCE: Pixels =
    px(rv_core::MAC_TRAFFIC_LIGHTS_INSET_PX as f32 + rv_core::SPACE_8);
const LEADING_TRAFFIC_CLEARANCE: Pixels =
    px(rv_core::MAC_TRAFFIC_LIGHTS_INSET_PX as f32 + rv_core::SPACE_4);

fn resolve_tool_window_title(
    workbench: &WorkbenchState,
    window_id: &str,
    tab_id: &str,
    entry_id: &str,
    cx: &App,
) -> (Option<rv_core::TabRecord>, String) {
    let tab = workbench
        .tool_window_tab(window_id)
        .cloned()
        .or_else(|| workbench.workspace().tabs.get(tab_id).cloned());
    let title = tab.as_ref().map_or_else(
        || {
            PluginRegistry::global(cx).entry(entry_id).map_or_else(
                || entry_id.to_owned(),
                |entry| workbench.t(entry.manifest().name_key),
            )
        },
        |record| workbench.tab_title(record, cx),
    );
    (tab, title)
}

/// Standalone window host for tool-window plugins (`properties`, `transcode.dispatch`, etc.).
#[derive(Debug)]
pub struct ToolWindowView {
    state: Entity<WorkbenchState>,
    window_id: String,
    tab_id: String,
    entry_id: String,
    last_title: String,
    focus: FocusHandle,
    confirm_discard_open: bool,
    closing_confirmed: bool,
    _subs: Vec<Subscription>,
}

impl ToolWindowView {
    pub fn new(
        state: Entity<WorkbenchState>,
        window_id: String,
        tab_id: String,
        entry_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let sub_state = cx.observe(&state, |_, _, cx| cx.notify());

        let state_bounds = state.clone();
        let entry_for_bounds = entry_id.clone();
        let sub_bounds = cx.observe_window_bounds(window, move |_, window, cx| {
            let (bounds, display) = capture_window_geometry(window, cx);
            state_bounds.update(cx, |s, cx| {
                s.note_tool_window_bounds(&entry_for_bounds, bounds, display, cx);
            });
        });

        let view_entity = cx.entity().downgrade();
        let state_close = state.clone();
        let wid_close = window_id.clone();
        window.on_window_should_close(cx, move |_window, cx| {
            let confirmed = view_entity
                .read_with(cx, |this, _| this.closing_confirmed)
                .unwrap_or(true);
            if confirmed {
                state_close.update(cx, |s, cx| s.finish_close_tool_window(&wid_close, cx));
                return true;
            }
            let can_close = state_close.update(cx, |s, cx| {
                if s.tool_window_requires_confirm(&wid_close, cx) {
                    false
                } else {
                    s.finish_close_tool_window(&wid_close, cx);
                    true
                }
            });
            if !can_close {
                let _ = view_entity.update(cx, |this, cx| {
                    this.confirm_discard_open = true;
                    cx.notify();
                });
            }
            can_close
        });

        let (_, last_title) =
            resolve_tool_window_title(state.read(cx), &window_id, &tab_id, &entry_id, cx);
        window.set_window_title(&last_title);

        let focus = cx.focus_handle();
        focus.focus(window, cx);

        Self {
            state,
            window_id,
            tab_id,
            entry_id,
            last_title,
            focus,
            confirm_discard_open: false,
            closing_confirmed: false,
            _subs: vec![sub_state, sub_bounds],
        }
    }

    pub(crate) fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .state
            .read(cx)
            .tool_window_requires_confirm(&self.window_id, cx)
        {
            self.confirm_discard_open = true;
            cx.notify();
            return;
        }
        self.confirm_discard_and_close(window, cx);
    }

    fn confirm_discard_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_discard_open = false;
        self.closing_confirmed = true;
        let wid = self.window_id.clone();
        self.state
            .update(cx, |s, cx| s.finish_close_tool_window(&wid, cx));
        window.remove_window();
    }
}

impl Render for ToolWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (
            theme,
            rtl,
            mac,
            tab,
            title,
            discard_title,
            discard_body,
            discard_confirm,
            discard_cancel,
        ) = {
            let workbench = self.state.read(cx);
            let theme = workbench.mono_theme();
            let rtl = workbench.is_rtl();
            let mac = workbench.app().app_capabilities().platform == SupportedPlatform::Darwin;
            let (tab, title) = resolve_tool_window_title(
                workbench,
                &self.window_id,
                &self.tab_id,
                &self.entry_id,
                cx,
            );
            let discard_title = workbench.t("shell.layout.toolWindow.unsavedTitle");
            let discard_body = workbench.t_args(
                "shell.layout.toolWindow.unsavedBody",
                &[("title", title.as_str())],
            );
            let discard_confirm = workbench.t("shell.layout.toolWindow.unsavedDiscard");
            let discard_cancel = workbench.t("shell.layout.toolWindow.unsavedCancel");
            (
                theme,
                rtl,
                mac,
                tab,
                title,
                discard_title,
                discard_body,
                discard_confirm,
                discard_cancel,
            )
        };
        if title != self.last_title {
            window.set_window_title(&title);
            self.last_title = title.clone();
        }

        let body = tab
            .as_ref()
            .and_then(|record| WorkbenchState::ensure_tab_view(&self.state, record, window, cx));

        let view_close = cx.entity().clone();
        let caption = client_caption_controls(&self.state, window, cx, move |_, window, cx| {
            view_close.update(cx, |this, cx| this.request_close(window, cx));
        });

        let mac_traffic = mac && caption.is_none();
        let rtl_traffic = mac_traffic && rtl;
        let leading_traffic_inset = mac_traffic && !rtl;

        let view_cancel = cx.entity().clone();
        let view_confirm = cx.entity().clone();
        let wid = self.window_id.clone();

        let is_compact_dsp = self.entry_id == rv_plugin_dsp::WINDOW_ID;
        let titlebar = if is_compact_dsp {
            // Standalone DSP already owns its integrated PaneHeader (`DSP` master switch + presets),
            // so keep a compact 28px chrome drag / traffic-light / CSD caption strip with a subtle
            // hairline separation (matching standalone Properties window chrome).
            div()
                .id("tool-window-titlebar")
                .h(metrics::MENU_BAR_H)
                .w_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .bg(theme.bg_chrome)
                .on_mouse_down(MouseButton::Left, titlebar_mouse_down)
                .on_mouse_down(MouseButton::Right, titlebar_mouse_down)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex_row_dir(cx)
                        .items_center()
                        .px(metrics::SPACE_10)
                        .when(leading_traffic_inset, |this| {
                            this.ps(LEADING_TRAFFIC_CLEARANCE, cx)
                        })
                        .when(rtl_traffic, |this| this.pl(TRAFFIC_CLEARANCE))
                        .child(
                            div()
                                .id("tool-window-title")
                                .window_control_area(WindowControlArea::Drag)
                                .flex_1()
                                .h_full()
                                .aria_label(SharedString::from(title))
                                .test_support(),
                        )
                        .children(caption),
                )
                .child(Divider::horizontal(theme).tone(DividerTone::Subtle))
                .test_support()
        } else {
            div()
                .id("tool-window-titlebar")
                .h(TOP_BAR_H)
                .w_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .bg(theme.bg_chrome)
                .on_mouse_down(MouseButton::Left, titlebar_mouse_down)
                .on_mouse_down(MouseButton::Right, titlebar_mouse_down)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_8)
                        .px(metrics::SPACE_10)
                        .when(leading_traffic_inset, |this| {
                            this.ps(LEADING_TRAFFIC_CLEARANCE, cx)
                        })
                        .when(rtl_traffic, |this| this.pl(TRAFFIC_CLEARANCE))
                        .child(
                            div()
                                .id("tool-window-title")
                                .window_control_area(WindowControlArea::Drag)
                                .flex_1()
                                .h_full()
                                .flex()
                                .items_center()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_start(cx)
                                .text_size(metrics::FONT_SIZE_SM)
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(theme.fg)
                                .aria_label(SharedString::from(title.clone()))
                                .test_text(SharedString::from(title.clone()))
                                .child(title)
                                .test_support(),
                        )
                        .children(caption),
                )
                .child(Divider::horizontal(theme).tone(DividerTone::Default))
                .test_support()
        };

        div()
            .id(SharedString::from(format!("tool-window-{wid}")))
            .test_support()
            .track_focus(&self.focus)
            .role(gpui_kit::Role::Window)
            .key_context("ToolWindow")
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| {
                cx.stop_propagation();
                this.request_close(window, cx);
            }))
            .relative()
            .size_full()
            .bg(theme.bg)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(titlebar)
            .when_some(body, |this, view| {
                this.child(
                    div()
                        .id("tool-window-body")
                        .test_support()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .child(view),
                )
            })
            .child(ConfirmDialog {
                id: "tool-window-discard-dialog",
                cancel_id: "tool-window-discard-cancel",
                confirm_id: "tool-window-discard-confirm",
                open: self.confirm_discard_open,
                title: discard_title,
                description: discard_body,
                cancel_label: discard_cancel,
                confirm_label: discard_confirm,
                confirm_variant: MonoButtonVariant::Danger,
                theme,
                on_cancel: std::rc::Rc::new(move |_, cx| {
                    view_cancel.update(cx, |this, cx| {
                        this.confirm_discard_open = false;
                        cx.notify();
                    });
                }),
                on_confirm: std::rc::Rc::new(move |window, cx| {
                    view_confirm.update(cx, |this, cx| {
                        this.confirm_discard_and_close(window, cx);
                    });
                }),
            })
    }
}
