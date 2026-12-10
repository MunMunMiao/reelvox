//! 40px window chrome: symmetric three-column bar with a viewport-centered `⌘K` trigger,
//! the transcode pill, and Edit Mode controls.

use super::client_caption_controls::{client_caption_controls, titlebar_mouse_down};
use crate::canvas::PalettePopoverContent;
use crate::state::{CommandCenterMode, WorkbenchState};
use crate::welcome::{PRESET_CARDS, preset_menu_id};
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Entity, IntoElement, Keystroke, MouseButton,
    ParentElement, Pixels, Render, SharedString, Styled, Subscription, Window, WindowControlArea,
    div, px,
};
use rv_core::{CanvasResizeMode, SupportedPlatform, TOP_BAR_HEIGHT, current_platform};
use rv_ui_kit::components::{
    AnchoredPopover, MonoButton, MonoButtonSize, MonoButtonVariant, MonoKbd, MonoMenu,
    MonoPopupMenuItem, MonoProgress, MonoProgressSize, PopoverAlign,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

const TOP_BAR_H: Pixels = px(TOP_BAR_HEIGHT as f32);
const SEARCH_MIN_W: Pixels = px(140.);
const SEARCH_MAX_W: Pixels = px(460.);
/// Extra padding a wing needs on top of the bar's `SPACE_10` inset to clear the macOS
/// traffic lights (`MAC_TRAFFIC_LIGHTS_INSET_PX + SPACE_8 - SPACE_10`).
const TRAFFIC_EXTRA_INSET: Pixels =
    px(rv_core::MAC_TRAFFIC_LIGHTS_INSET_PX as f32 + rv_core::SPACE_8 - rv_core::SPACE_10);
/// Linux CSD caption controls are three 35px buttons; mirror their width with an invisible
/// counterweight so the `⌘K` column stays centered on `viewport_w / 2`.
const CAPTION_COUNTERWEIGHT_W: Pixels = px(3. * 35.);
const CAPTION_COUNTERWEIGHT_MIN_W: f32 = 640.;
/// Unclipped width the trailing wing needs for the icon-only Edit Mode variant below
/// `COMPACT_EDIT_WIDTH_THRESHOLD` (4 `CONTROL_H_SM` buttons + 4 gaps + buffer).
const WING_EDIT_COMPACT_W: f32 = 132.;
const TRANSCODE_PILL_MAX_W: Pixels = px(200.);
const TRANSCODE_PROGRESS_W: Pixels = px(44.);
const PRESETS_MENU_MIN_W: Pixels = px(248.);
const COMPACT_WIDTH_THRESHOLD: f32 = 360.;
const COMPACT_EDIT_WIDTH_THRESHOLD: f32 = 760.;

/// Conservative width estimate for the four full-label `MonoButtonSize::Sm` Edit Mode
/// controls so the trailing wing reserves enough width across every locale and font scale.
fn estimate_edit_buttons_width(labels: [&str; 4], rem_scale: f32) -> f32 {
    // 4 buttons × (2*SPACE_12 + 16px icon + 4px gap) + 4 row gaps (6px) + 4×2px borders + 12px buffer
    let chrome = (4.0 * 44.0 + 4.0 * 6.0) * rem_scale + 8.0 + 12.0;
    let text: f32 = labels
        .into_iter()
        .flat_map(str::chars)
        .map(|ch| {
            if matches!(
                ch as u32,
                0x3000..=0x30FF | 0x3400..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF
            ) {
                13.5
            } else {
                8.5
            }
        })
        .sum::<f32>()
        * rem_scale;
    chrome + text
}

/// Main window title bar entity (observes `WorkbenchState` only, never `CanvasLayoutSlice`).
pub struct TopTitlebar {
    state: Entity<WorkbenchState>,
    #[cfg(test)]
    pub(crate) render_count_for_test: usize,
    _subs: Vec<Subscription>,
}

impl std::fmt::Debug for TopTitlebar {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TopTitlebar")
            .finish_non_exhaustive()
    }
}

impl TopTitlebar {
    pub fn new(state: Entity<WorkbenchState>, cx: &mut Context<Self>) -> Self {
        let sub_state = cx.observe(&state, |_, _, cx| cx.notify());
        Self {
            state,
            #[cfg(test)]
            render_count_for_test: 0,
            _subs: vec![sub_state],
        }
    }

    #[cfg(test)]
    pub(crate) fn leading_padding(mac_traffic_lights: bool) -> f32 {
        if mac_traffic_lights {
            rv_core::MAC_TRAFFIC_LIGHTS_INSET_PX as f32
        } else {
            10.0
        }
    }
}

impl Render for TopTitlebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.render_count_for_test = self.render_count_for_test.saturating_add(1);
        }

        let close_state = self.state.clone();
        let caption = client_caption_controls(&self.state, window, cx, move |_, window, cx| {
            if crate::app::request_main_window_close_for_platform(
                &close_state,
                SupportedPlatform::Linux,
                cx,
            ) {
                window.remove_window();
            }
        })
        .map(IntoElement::into_any_element);

        let workbench = self.state.read(cx);
        let theme = workbench.mono_theme();
        let is_welcome = workbench.is_welcome_active();
        let editing = workbench.is_editing_layout();
        let resize_mode = workbench.workspace().resize_mode;
        let palette_open = workbench.block_palette_open();
        let presets_open = workbench.presets_popover_open();
        let transcode_summary = workbench.active_transcode_summary();
        let query = workbench
            .search_query()
            .map(ToString::to_string)
            .or_else(|| workbench.search_text().map(str::to_owned))
            .unwrap_or_default();
        let mac = current_platform() == SupportedPlatform::Darwin;
        let search_label = workbench.t("shell.commandCenter.placeholder");
        let rtl = workbench.is_rtl();
        let mac_traffic = mac && caption.is_none();
        let rtl_traffic = mac_traffic && rtl;
        let width = window.viewport_size().width.as_f32();
        let rem_px = window.rem_size();
        let rem_scale = f32::from(rem_px) / rv_core::REM_BASE_PX;
        let compact = caption.is_some() || width < COMPACT_WIDTH_THRESHOLD;
        let leading_traffic_inset = mac_traffic && !rtl;

        // Taffy never shrinks a fixed-width center sibling, so `⌘K` is sized from the wings'
        // unclipped requirements instead: both wings are `flex_1`, so they always split the
        // remaining width evenly and the trigger lands on `viewport_w / 2`.
        let counterweight_w =
            if !is_welcome && caption.is_some() && width >= CAPTION_COUNTERWEIGHT_MIN_W {
                f32::from(CAPTION_COUNTERWEIGHT_W)
            } else {
                0.0
            };
        let outer_pad_total = 2.0 * f32::from(metrics::SPACE_10.to_pixels(rem_px));
        let gap_px = f32::from(metrics::SPACE_8.to_pixels(rem_px));
        let column_gaps = 2.0 * gap_px;
        let caption_total = if counterweight_w > 0.0 {
            2.0 * (counterweight_w + gap_px)
        } else {
            0.0
        };
        let inner_w = (width - outer_pad_total - caption_total - column_gaps).max(0.0);
        let rtl_traffic_extra = if rtl_traffic {
            f32::from(TRAFFIC_EXTRA_INSET)
        } else {
            0.0
        };
        let expanded_edit_wing = if editing {
            let add_label = workbench.t("shell.layout.addBlock");
            let presets_label = workbench.t("shell.layout.presets");
            let done_label = workbench.t("shell.layout.finishEditing");
            let mode_label = workbench.t(match resize_mode {
                CanvasResizeMode::FollowNoOverflow => "shell.layout.resizeMode.follow",
                CanvasResizeMode::FixedScroll => "shell.layout.resizeMode.fixedScroll",
            });
            estimate_edit_buttons_width(
                [&add_label, &mode_label, &presets_label, &done_label],
                rem_scale,
            ) + rtl_traffic_extra
        } else {
            0.0
        };
        let compact_edit = editing
            && (width < COMPACT_EDIT_WIDTH_THRESHOLD
                || inner_w - 2.0 * expanded_edit_wing < f32::from(SEARCH_MIN_W));
        let edit_wing = if compact_edit {
            WING_EDIT_COMPACT_W * rem_scale + rtl_traffic_extra
        } else {
            expanded_edit_wing
        };
        let wing_needed = if is_welcome {
            0.0
        } else if editing {
            edit_wing
        } else {
            let pill = if transcode_summary.is_some() {
                f32::from(TRANSCODE_PILL_MAX_W)
            } else {
                0.0
            };
            pill + rtl_traffic_extra
        };
        let required_wing = wing_needed.max(if leading_traffic_inset {
            f32::from(TRAFFIC_EXTRA_INSET)
        } else {
            0.0
        });
        let search_w =
            (inner_w - 2.0 * required_wing).clamp(f32::from(SEARCH_MIN_W), f32::from(SEARCH_MAX_W));

        let trailing: AnyElement = if is_welcome {
            div()
                .id("titlebar-trailing")
                .test_support()
                .flex_shrink_0()
                .into_any_element()
        } else if editing {
            render_edit_controls(
                &self.state,
                palette_open,
                presets_open,
                resize_mode,
                compact || compact_edit,
                rtl_traffic,
                &theme,
                window,
                cx,
            )
            .into_any_element()
        } else {
            render_normal_controls(
                &self.state,
                transcode_summary,
                compact,
                rtl_traffic,
                &theme,
                cx,
            )
            .into_any_element()
        };

        let inner = if is_welcome {
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex_row_dir(cx)
                .items_center()
                .child(
                    div()
                        .id("titlebar-center")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .window_control_area(WindowControlArea::Drag),
                )
                .child(trailing)
        } else {
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex_row_dir(cx)
                .items_center()
                .gap_2()
                .child(selection_clear_drag_area(
                    "titlebar-leading",
                    leading_traffic_inset.then_some(TRAFFIC_EXTRA_INSET),
                    self.state.clone(),
                ))
                .child(
                    div()
                        .id("titlebar-center")
                        .test_support()
                        .flex_shrink_0()
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(command_trigger(
                            &theme,
                            &query,
                            &search_label,
                            mac,
                            compact || compact_edit,
                            px(search_w),
                            self.state.clone(),
                            cx,
                        )),
                )
                .child(trailing)
        };

        let mut bar = div()
            .id("top-titlebar")
            .h(TOP_BAR_H)
            .w_full()
            .flex_shrink_0()
            .flex_row_dir(cx)
            .items_center()
            .px(metrics::SPACE_10)
            .bg(theme.bg_chrome)
            .border_b(px(1.))
            .border_color(theme.border)
            .on_mouse_down(MouseButton::Left, titlebar_mouse_down)
            .on_mouse_down(MouseButton::Right, titlebar_mouse_down);
        if counterweight_w > 0.0 {
            bar = bar.child(
                div()
                    .w(CAPTION_COUNTERWEIGHT_W)
                    .h_full()
                    .flex_shrink_0()
                    .window_control_area(WindowControlArea::Drag),
            );
        }
        bar.child(inner).children(caption).test_support()
    }
}

/// Full-height window-drag area that clears the track selection on a plain left press.
fn selection_clear_drag_area(
    id: &'static str,
    min_w: Option<Pixels>,
    state: Entity<WorkbenchState>,
) -> impl IntoElement {
    div()
        .id(id)
        .flex_1()
        .min_w_0()
        .h_full()
        .window_control_area(WindowControlArea::Drag)
        .when_some(min_w, |this, min| this.min_w(min))
        .test_support()
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            if !ev.modifiers.shift
                && !ev.modifiers.platform
                && !ev.modifiers.control
                && !rv_ui_kit::components::has_active_popup(window, cx)
                && !rv_ui_kit::components::has_active_modal(window, cx)
            {
                state.update(cx, |s, cx| {
                    if !s.selected_track_ids().is_empty() {
                        s.select_tracks(Vec::new(), cx);
                    }
                });
            }
        })
}

fn render_normal_controls(
    state: &Entity<WorkbenchState>,
    transcode_summary: Option<(usize, usize)>,
    compact: bool,
    rtl_traffic: bool,
    theme: &MonoTheme,
    cx: &App,
) -> impl IntoElement {
    let workbench = state.read(cx);

    // Keep padding off the flex item itself so `#titlebar-trailing` and `#titlebar-leading`
    // share an identical zero flex basis in both LTR and RTL.
    let mut row = div()
        .size_full()
        .flex_row_dir(cx)
        .items_center()
        .justify_flex_end()
        .gap_1p5()
        .when(rtl_traffic, |this| this.pl(TRAFFIC_EXTRA_INSET))
        .child(selection_clear_drag_area(
            "titlebar-drag-trailing",
            None,
            state.clone(),
        ));

    if let Some((processed, total)) = transcode_summary {
        let proc_str = processed.to_string();
        let tot_str = total.to_string();
        let pill_text = workbench.t_args(
            "shell.layout.transcodePill",
            &[("processed", &proc_str), ("total", &tot_str)],
        );
        let pill_a11y = workbench.t_args(
            "shell.layout.transcodePillLabel",
            &[("processed", &proc_str), ("total", &tot_str)],
        );
        let pct = if total > 0 {
            ((processed as f32 / total as f32) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let state_pill = state.clone();
        row = row.child(
            MonoButton::bare("titlebar-transcode-pill")
                .variant(MonoButtonVariant::Subtle)
                .size(MonoButtonSize::Sm)
                .a11y_label(pill_a11y)
                .custom_content()
                .on_press(move |_, cx| {
                    state_pill.update(cx, |s, cx| {
                        let _ = s.focus_or_place_canvas_entry("transcode.queue", cx);
                    });
                })
                .build_base(theme)
                .flex_shrink_0()
                .max_w(TRANSCODE_PILL_MAX_W)
                .bg(theme.accent_soft.opacity(0.45))
                .border_color(theme.accent.opacity(0.35))
                .child(
                    div()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .truncate()
                                .text_size(metrics::FONT_SIZE_XS)
                                .text_color(theme.fg)
                                .child(pill_text),
                        )
                        .when(!compact, |this| {
                            this.child(
                                div().w(TRANSCODE_PROGRESS_W).child(
                                    MonoProgress::new("titlebar-transcode-progress", *theme)
                                        .value(pct)
                                        .size(MonoProgressSize::Xs),
                                ),
                            )
                        }),
                ),
        );
    }

    div()
        .id("titlebar-trailing")
        .test_support()
        .flex_1()
        .min_w_0()
        .when(rtl_traffic, |this| this.min_w(TRAFFIC_EXTRA_INSET))
        .h_full()
        .child(row)
}

#[derive(Default)]
struct PresetsMenuToggleState {
    suppress_next_open: bool,
    was_open: bool,
    session: u64,
}

#[expect(
    clippy::too_many_arguments,
    reason = "renders Edit Layout controls with palette and preset popovers"
)]
fn render_edit_controls(
    state: &Entity<WorkbenchState>,
    palette_open: bool,
    presets_open: bool,
    resize_mode: CanvasResizeMode,
    compact: bool,
    rtl_traffic: bool,
    theme: &MonoTheme,
    window: &mut Window,
    cx: &mut Context<TopTitlebar>,
) -> impl IntoElement {
    let workbench = state.read(cx);
    let add_label = workbench.t("shell.layout.addBlock");
    let presets_label = workbench.t("shell.layout.presets");
    let done_label = workbench.t("shell.layout.finishEditing");
    let done_a11y = workbench.t("shell.layout.finishEditingLabel");
    let mode_label = workbench.t(match resize_mode {
        CanvasResizeMode::FollowNoOverflow => "shell.layout.resizeMode.follow",
        CanvasResizeMode::FixedScroll => "shell.layout.resizeMode.fixedScroll",
    });
    let mode_desc = workbench.t(match resize_mode {
        CanvasResizeMode::FollowNoOverflow => "shell.layout.resizeMode.followDesc",
        CanvasResizeMode::FixedScroll => "shell.layout.resizeMode.fixedScrollDesc",
    });

    let btn_size = if compact {
        MonoButtonSize::Xs
    } else {
        MonoButtonSize::Sm
    };

    let state_palette_toggle = state.clone();
    let state_pick = state.clone();
    let palette_trigger = if compact {
        MonoButton::icon_only("titlebar-add-block", IconName::Plus, add_label)
    } else {
        MonoButton::new("titlebar-add-block", add_label).icon(IconName::Plus)
    }
    .variant(MonoButtonVariant::Secondary)
    .size(btn_size)
    .active_toggle(palette_open)
    .on_press(move |_, cx| {
        state_palette_toggle.update(cx, |s, cx| {
            let next = !s.block_palette_open();
            s.set_block_palette_open(next, cx);
        });
    })
    .build_base(theme)
    .flex_shrink_0();

    let state_palette_change = state.clone();
    let palette_body = PalettePopoverContent::render(
        state,
        theme,
        move |entry_id, _, cx| {
            state_pick.update(cx, |s, cx| {
                let _ = s.add_canvas_block(entry_id, cx);
            });
        },
        cx,
    );
    let palette_popover = AnchoredPopover::new("canvas-palette-popover", *theme)
        .open(palette_open)
        .align(PopoverAlign::End)
        .toggle_on_trigger(false)
        .trigger(palette_trigger)
        .on_open_change(move |open, _, cx| {
            state_palette_change.update(cx, |s, cx| s.set_block_palette_open(open, cx));
        })
        .child(palette_body);

    let state_mode = state.clone();
    let mode_icon = match resize_mode {
        CanvasResizeMode::FollowNoOverflow => IconName::Maximize2,
        CanvasResizeMode::FixedScroll => IconName::ScrollText,
    };
    let resize_mode_btn = if compact {
        MonoButton::icon_only("titlebar-resize-mode", mode_icon, mode_desc)
    } else {
        MonoButton::new("titlebar-resize-mode", mode_label)
            .icon(mode_icon)
            .a11y_label(mode_desc)
    }
    .variant(MonoButtonVariant::Ghost)
    .size(btn_size)
    .on_press(move |_, cx| {
        state_mode.update(cx, |s, cx| s.toggle_canvas_resize_mode(cx));
    })
    .build_base(theme)
    .flex_shrink_0();

    let presets_toggle_state =
        window.use_keyed_state("titlebar-presets-menu-toggle", cx, |_, _| {
            PresetsMenuToggleState::default()
        });
    let presets_session = presets_toggle_state.update(cx, |s, _| {
        if presets_open && !s.was_open {
            s.session = s.session.wrapping_add(1);
        }
        s.was_open = presets_open;
        s.session
    });
    let presets_mouse_state = presets_toggle_state.clone();
    let presets_click_state = presets_toggle_state;

    let state_presets_toggle = state.clone();
    let presets_trigger = if compact {
        MonoButton::icon_only(
            "titlebar-presets",
            IconName::LayoutGrid,
            presets_label.clone(),
        )
    } else {
        MonoButton::new("titlebar-presets", presets_label.clone()).icon(IconName::LayoutGrid)
    }
    .variant(MonoButtonVariant::Secondary)
    .size(btn_size)
    .active_toggle(presets_open)
    .build_base(theme)
    .flex_shrink_0()
    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
        presets_mouse_state.update(cx, |s, _| {
            s.suppress_next_open = presets_open;
        });
        cx.stop_propagation();
    })
    .on_click(move |event: &ClickEvent, _, cx| {
        let suppressed =
            presets_click_state.update(cx, |s, _| std::mem::take(&mut s.suppress_next_open));
        if !matches!(event, ClickEvent::Keyboard(_)) && suppressed {
            state_presets_toggle.update(cx, |s, cx| {
                if s.presets_popover_open() {
                    s.set_presets_popover_open(false, cx);
                }
            });
            return;
        }
        state_presets_toggle.update(cx, |s, cx| {
            let next = !s.presets_popover_open();
            s.set_presets_popover_open(next, cx);
        });
    });

    let state_presets_change = state.clone();
    let mut presets_popover =
        AnchoredPopover::popup_menu("canvas-presets-popover", presets_trigger, *theme)
            .open(presets_open)
            .align(PopoverAlign::End)
            .toggle_on_trigger(false)
            .on_open_change(move |open, _, cx| {
                state_presets_change.update(cx, |s, cx| s.set_presets_popover_open(open, cx));
            });
    if presets_open {
        presets_popover = presets_popover.child(render_presets_menu(
            state,
            presets_session,
            presets_label,
            theme,
            cx,
        ));
    }

    let state_done = state.clone();
    let done_btn = if compact {
        MonoButton::icon_only("titlebar-finish-editing", IconName::Check, done_a11y)
    } else {
        MonoButton::new("titlebar-finish-editing", done_label)
            .icon(IconName::Check)
            .a11y_label(done_a11y)
    }
    .variant(MonoButtonVariant::Accent)
    .size(btn_size)
    .on_press(move |_, cx| {
        state_done.update(cx, |s, cx| s.set_editing_layout(false, cx));
    })
    .build_base(theme)
    .flex_shrink_0();

    div()
        .id("titlebar-trailing")
        .test_support()
        .flex_1()
        .min_w_0()
        .when(rtl_traffic, |this| this.min_w(TRAFFIC_EXTRA_INSET))
        .h_full()
        .child(
            div()
                .size_full()
                .flex_row_dir(cx)
                .items_center()
                .justify_flex_end()
                .gap_1p5()
                .when(rtl_traffic, |this| this.pl(TRAFFIC_EXTRA_INSET))
                .child(selection_clear_drag_area(
                    "titlebar-drag-trailing",
                    None,
                    state.clone(),
                ))
                .child(palette_popover)
                .child(resize_mode_btn)
                .child(presets_popover)
                .child(done_btn),
        )
}

fn render_presets_menu(
    state: &Entity<WorkbenchState>,
    session: u64,
    aria_label: String,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let workbench = state.read(cx);
    let hint = workbench.t("shell.layout.presetsHint");
    let reset_label = workbench.t("shell.layout.reset");
    let welcome_label = workbench.t("shell.layout.welcomeWalkthrough");

    let state_reset = state.clone();
    let state_welcome = state.clone();
    let state_dismiss = state.clone();

    let mut menu = MonoMenu::new("canvas-presets-menu", *theme)
        .session(session)
        .min_w(PRESETS_MENU_MIN_W)
        .accessibility_label(aria_label)
        .on_dismiss(move |_, cx| {
            state_dismiss.update(cx, |s, cx| s.set_presets_popover_open(false, cx));
        })
        .section_label("preset-menu-hint", hint);

    for spec in PRESET_CARDS {
        let state_apply = state.clone();
        let preset_id = spec.id;
        menu = menu.item(
            MonoPopupMenuItem::new(
                preset_menu_id(preset_id),
                workbench.t(spec.name_key),
                *theme,
            )
            .on_click(move |_, _, cx| {
                state_apply.update(cx, |s, cx| s.apply_layout_preset(preset_id, cx));
            }),
        );
    }

    menu.separator()
        .item(
            MonoPopupMenuItem::new("preset-menu-reset", reset_label, *theme)
                .icon(IconName::RotateCcw)
                .on_click(move |_, _, cx| {
                    state_reset.update(cx, |s, cx| s.reset_workspace_layout(cx));
                }),
        )
        .item(
            MonoPopupMenuItem::new("preset-menu-welcome", welcome_label, *theme)
                .icon(IconName::Sparkles)
                .on_click(move |_, _, cx| {
                    state_welcome.update(cx, |s, cx| s.open_welcome_walkthrough(cx));
                }),
        )
        .into_any_element()
}

fn command_trigger(
    theme: &MonoTheme,
    query: &str,
    search_label: &str,
    mac: bool,
    compact: bool,
    width: Pixels,
    state: Entity<WorkbenchState>,
    cx: &App,
) -> impl IntoElement {
    let placeholder = query.is_empty();
    let shown = if placeholder {
        search_label.to_owned()
    } else {
        query.to_owned()
    };
    let clear_label = state.read(cx).t("library.search.clear");
    let open = state.clone();
    let clear = state;
    div()
        .id("command-trigger")
        .w(width)
        .max_w(width)
        .min_w(SEARCH_MIN_W)
        .flex_shrink(1.)
        // Keep traffic clearance and controls reachable below a 360px viewport.
        .when(compact, |this| this.min_w_0())
        .child(
            MonoButton::new("command-center-trigger", shown.clone())
                .variant(MonoButtonVariant::Field)
                .custom_content()
                .on_press(move |_window, cx| {
                    open.update(cx, |state, cx| {
                        state.open_command_center(CommandCenterMode::Search, cx);
                    });
                })
                .build_base(theme)
                .h(metrics::CONTROL_H_MD)
                .w_full()
                .rounded(metrics::RADIUS_MD)
                .px(metrics::SPACE_10)
                .child(
                    div()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_6)
                        .w_full()
                        .min_w(px(0.))
                        .child(
                            Icon::new(IconName::Search)
                                .size(metrics::ICON_SIZE_SM)
                                .flex_shrink_0()
                                .text_color(if placeholder { theme.fg_3 } else { theme.fg }),
                        )
                        .child(
                            div()
                                .id("command-trigger-text")
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_start(cx)
                                .text_size(metrics::FONT_SIZE_SM)
                                .text_color(if placeholder { theme.fg_3 } else { theme.fg })
                                .aria_label(SharedString::from(shown.clone()))
                                .test_text(SharedString::from(shown.clone()))
                                .child(shown)
                                .test_support(),
                        )
                        .when(!placeholder, |this| {
                            this.child(
                                MonoButton::icon_only(
                                    "titlebar-search-clear",
                                    IconName::X,
                                    clear_label,
                                )
                                .variant(MonoButtonVariant::Ghost)
                                .size(MonoButtonSize::Xs)
                                .on_press(move |_window, cx| {
                                    cx.stop_propagation();
                                    clear.update(cx, |state, cx| {
                                        state.set_search_query(None, cx);
                                        state.set_search_text("", cx);
                                    });
                                })
                                .build_base(theme)
                                .flex_shrink_0()
                                .w(metrics::CONTROL_H_XS)
                                .h(metrics::CONTROL_H_XS)
                                .text_color(theme.fg_3),
                            )
                        })
                        .when_some(
                            (!compact)
                                .then(|| {
                                    Keystroke::parse(if mac { "cmd-k" } else { "ctrl-k" }).ok()
                                })
                                .flatten(),
                            |this, ks| this.child(MonoKbd::new(ks, *theme)),
                        ),
                ),
        )
        .test_support()
}
