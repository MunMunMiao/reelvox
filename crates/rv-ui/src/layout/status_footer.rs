//! Permanent 24px bottom status bar: borderless live unified signal chain on the left
//! and 3-color aggregate MCP connection health indicator on the right.

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, Hsla, IntoElement, ParentElement, Pixels, Render,
    ScrollHandle, SharedString, Styled, Subscription, Window, div, px,
};
use rv_audio::PlayerStatus;
use rv_components::{
    AnchoredPopover, BadgeVariant, ControlSize, Divider, DividerTone, Icon, InteractiveSurface,
    MonoButton, MonoButtonVariant, PopoverAlign, ScrollArea, StatusBadge, StatusBarTrigger,
};
use rv_core::{
    McpAggregateHealth, McpConnectionState, OutputAccessMode, SignalChainSnapshot,
    SignalChainStage, SignalChainStageKind, SignalQualityTier,
};
use rv_plugin_api::HostEvent;
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

use crate::state::{SettingsTab, WorkbenchState};

/// Fixed pixel height of the permanent main-window bottom status bar.
pub const STATUS_FOOTER_HEIGHT_PX: f32 = 24.;
const STATUS_FOOTER_H: Pixels = px(STATUS_FOOTER_HEIGHT_PX);
const SIGNAL_POPOVER_W: Pixels = px(416.);
const SIGNAL_POPOVER_MAX_H: Pixels = px(340.);
const STAGE_CONNECTOR_H: Pixels = px(8.);

/// Permanent 24px workbench bottom status bar (`AppRootView` only; never mounted in `ToolWindowView`).
pub struct StatusFooter {
    state: Entity<WorkbenchState>,
    popover_open: bool,
    stage_scroll: ScrollHandle,
    mcp_health: McpAggregateHealth,
    mcp_tooltip: String,
    _subs: Vec<Subscription>,
}

crate::impl_debug_non_exhaustive!(StatusFooter);

impl StatusFooter {
    pub fn new(state: Entity<WorkbenchState>, cx: &mut Context<Self>) -> Self {
        let bus = state.read(cx).plugin_host(None).services().events(cx);
        let sub_state = cx.observe(&state, |this, _, cx| {
            this.refresh_mcp_health(cx);
            cx.notify();
        });
        let sub_events = cx.subscribe(&bus, |this, _, event, cx| {
            if matches!(
                event,
                HostEvent::McpStatusChanged
                    | HostEvent::AiCatalogChanged
                    | HostEvent::DspSettingsChanged
                    | HostEvent::PlayerChanged(_)
            ) {
                if matches!(
                    event,
                    HostEvent::McpStatusChanged | HostEvent::AiCatalogChanged
                ) {
                    this.refresh_mcp_health(cx);
                }
                cx.notify();
            }
        });
        let mut footer = Self {
            state,
            popover_open: false,
            stage_scroll: ScrollHandle::new(),
            mcp_health: McpAggregateHealth::Hidden,
            mcp_tooltip: String::new(),
            _subs: vec![sub_state, sub_events],
        };
        footer.refresh_mcp_health(cx);
        footer
    }

    fn refresh_mcp_health(&mut self, cx: &App) {
        let workbench = self.state.read(cx);
        let app = workbench.app();
        let health = app
            .mcp_aggregate_health()
            .unwrap_or(McpAggregateHealth::Hidden);
        let summary = match health {
            McpAggregateHealth::Hidden => String::new(),
            McpAggregateHealth::Healthy { enabled_count } => workbench.t_args(
                "shell.statusFooter.mcpHealthy",
                &[("count", &enabled_count.to_string())],
            ),
            McpAggregateHealth::Degraded {
                healthy_count,
                enabled_count,
            } => workbench.t_args(
                "shell.statusFooter.mcpDegraded",
                &[
                    ("healthy", &healthy_count.to_string()),
                    ("total", &enabled_count.to_string()),
                ],
            ),
            McpAggregateHealth::AllFailed { enabled_count } => workbench.t_args(
                "shell.statusFooter.mcpFailed",
                &[("count", &enabled_count.to_string())],
            ),
        };
        let mut lines = Vec::new();
        if !summary.is_empty() {
            lines.push(summary);
        }
        if !matches!(health, McpAggregateHealth::Hidden)
            && let Ok(servers) = app.mcp_list()
        {
            let statuses = app.mcp_statuses().unwrap_or_default();
            for server in servers.into_iter().filter(|s| s.enabled) {
                let st = statuses
                    .iter()
                    .find(|item| item.server_id == server.id)
                    .map(|item| item.state)
                    .unwrap_or(McpConnectionState::Disconnected);
                let state_text = match st {
                    McpConnectionState::Connected => "OK",
                    McpConnectionState::Connecting => "…",
                    McpConnectionState::Error => "Err",
                    McpConnectionState::Disconnected => "Off",
                    _ => "Auth",
                };
                lines.push(format!("• {} [{}]", server.name, state_text));
            }
        }
        self.mcp_health = health;
        self.mcp_tooltip = lines.join("\n");
    }

    fn set_popover_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.popover_open != open {
            self.popover_open = open;
            cx.notify();
        }
    }
}

impl Render for StatusFooter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, chain, player_status, idle_summary, footer_a11y) = {
            let workbench = self.state.read(cx);
            let theme = workbench.mono_theme();
            let player_state = &workbench.playback_snapshot().player_state;
            let chain = workbench.app().signal_chain_snapshot().or_else(|| {
                player_state
                    .signal_path
                    .as_ref()
                    .map(|sp| sp.build_signal_chain(&workbench.settings().playback.dsp))
            });
            let idle_summary = idle_signal_summary(workbench);
            let footer_a11y = workbench.t("shell.footer.label");
            (theme, chain, player_state.status, idle_summary, footer_a11y)
        };

        let summary_line = chain
            .as_ref()
            .map(|snap| snap.footer_line.trim())
            .filter(|line| !line.is_empty())
            .map_or_else(|| idle_summary.clone(), str::to_owned);
        let dot_color = signal_dot_color(chain.as_ref(), player_status, &theme);

        let popover_open = self.popover_open;
        let view_toggle = cx.entity();
        let view_change = cx.entity();
        let trigger = StatusBarTrigger::new(
            "status-signal-chain-trigger",
            "status-signal-chain-dot",
            dot_color,
            "status-signal-chain-text",
            summary_line.clone(),
            theme,
        )
        .a11y_label(summary_line)
        .text_color(if chain.is_some() {
            theme.fg_2
        } else {
            theme.fg_3
        })
        .truncate(true)
        .on_press(move |_, cx| {
            view_toggle.update(cx, |this, cx| {
                let next = !this.popover_open;
                this.set_popover_open(next, cx);
            });
        });

        let signal_slot: AnyElement = if popover_open {
            AnchoredPopover::new("status-signal-chain-popover", theme)
                .open(true)
                .align(PopoverAlign::Start)
                .toggle_on_trigger(false)
                .trigger(trigger)
                .on_open_change(move |open, _, cx| {
                    view_change.update(cx, |this, cx| this.set_popover_open(open, cx));
                })
                .child(render_signal_chain_popover(
                    &self.state,
                    cx.entity(),
                    self.stage_scroll.clone(),
                    chain.as_ref(),
                    &idle_summary,
                    &theme,
                    cx,
                ))
                .into_any_element()
        } else {
            trigger.into_any_element()
        };

        let mcp_indicator =
            render_mcp_indicator(&self.state, self.mcp_health, &self.mcp_tooltip, &theme, cx);

        div()
            .id("status-footer")
            .role(gpui_kit::Role::Status)
            .aria_label(footer_a11y)
            .h(STATUS_FOOTER_H)
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(theme.bg_chrome)
            .child(Divider::horizontal(theme).tone(DividerTone::Default))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_between()
                    .gap(metrics::SPACE_12)
                    .px(metrics::SPACE_10)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex_row_dir(cx)
                            .items_center()
                            .child(signal_slot),
                    )
                    .children(mcp_indicator),
            )
            .test_support()
    }
}

fn signal_dot_color(
    chain: Option<&SignalChainSnapshot>,
    status: PlayerStatus,
    theme: &MonoTheme,
) -> Hsla {
    if status != PlayerStatus::Playing {
        return theme.fg_3;
    }
    let Some(snap) = chain else {
        return theme.fg_3;
    };
    let has_active_dsp = snap
        .stages
        .iter()
        .any(|stage| matches!(stage.kind, SignalChainStageKind::Dsp { .. }));
    if has_active_dsp {
        theme.accent
    } else {
        theme.ok
    }
}

fn idle_signal_summary(workbench: &WorkbenchState) -> String {
    let idle = workbench.t("shell.statusFooter.idleSignal");
    let playback = &workbench.settings().playback;
    let access = match playback.output_access_mode {
        OutputAccessMode::Shared => workbench.t("settings.playback.outputAccessOption.shared"),
        OutputAccessMode::Exclusive => {
            workbench.t("settings.playback.outputAccessOption.exclusive")
        }
        OutputAccessMode::ExclusiveBitPerfect => workbench.t("shell.statusFooter.bitPerfect"),
    };
    format!("{idle}  ·  {access}")
}

fn render_signal_chain_popover(
    state: &Entity<WorkbenchState>,
    footer_view: Entity<StatusFooter>,
    stage_scroll: ScrollHandle,
    chain: Option<&SignalChainSnapshot>,
    idle_summary: &str,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let workbench = state.read(cx);
    let title = workbench.t("shell.statusFooter.signalChainTitle");
    let configure_label = workbench.t("shell.statusFooter.configureDsp");
    let bit_perfect = chain.map_or(
        workbench.settings().playback.output_access_mode == OutputAccessMode::ExclusiveBitPerfect,
        |snap| snap.quality == SignalQualityTier::BitPerfect,
    );
    let (quality_text, quality_variant) = if bit_perfect {
        (
            workbench.t("shell.statusFooter.bitPerfect"),
            BadgeVariant::Ok,
        )
    } else {
        (workbench.t("shell.statusFooter.float64"), BadgeVariant::Cue)
    };

    let state_dsp = state.clone();
    let footer_close = footer_view.clone();
    let configure_btn = MonoButton::new("status-configure-dsp-btn", configure_label)
        .variant(MonoButtonVariant::Secondary)
        .size(ControlSize::Compact)
        .icon(IconName::SlidersHorizontal)
        .on_press(move |_, cx| {
            footer_close.update(cx, |this, cx| this.set_popover_open(false, cx));
            state_dsp.update(cx, |s, cx| {
                let _ = s.launch_default_entry("dsp.window", None, cx);
            });
        })
        .build(theme, cx);

    let stages: Vec<SignalChainStage> = match chain {
        Some(snap) if !snap.stages.is_empty() => snap.stages.clone(),
        _ => fallback_idle_stages(workbench, idle_summary),
    };

    let mut stage_elements: Vec<AnyElement> = Vec::with_capacity(stages.len() * 2);
    for (idx, stage) in stages.iter().enumerate() {
        if idx > 0 {
            stage_elements.push(
                div()
                    .ps(metrics::SPACE_12, cx)
                    .h(STAGE_CONNECTOR_H)
                    .flex_row_dir(cx)
                    .items_center()
                    .child(Divider::vertical(*theme).tone(DividerTone::Strong))
                    .into_any_element(),
            );
        }
        stage_elements.push(render_stage_row(
            idx,
            stage,
            state,
            &footer_view,
            workbench,
            theme,
            cx,
        ));
    }

    div()
        .id("status-signal-chain-popover-body")
        .w(SIGNAL_POPOVER_W)
        .flex()
        .flex_col()
        .child(
            div()
                .px(metrics::SPACE_12)
                .py(metrics::SPACE_10)
                .flex_row_dir(cx)
                .items_center()
                .justify_between()
                .gap(metrics::SPACE_8)
                .child(
                    div()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_8)
                        .min_w(px(0.))
                        .child(
                            div()
                                .text_size(metrics::FONT_SIZE_SM)
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(theme.fg)
                                .child(title),
                        )
                        .child(
                            StatusBadge::new(
                                "status-signal-quality-badge",
                                quality_text,
                                quality_variant,
                                *theme,
                            )
                            .dot(true),
                        ),
                )
                .child(configure_btn),
        )
        .child(Divider::horizontal(*theme).tone(DividerTone::Default))
        .child(
            ScrollArea::new("status-signal-stage-list", stage_scroll)
                .max_height(SIGNAL_POPOVER_MAX_H)
                .theme(*theme)
                .p(metrics::SPACE_10)
                .flex()
                .flex_col()
                .children(stage_elements),
        )
        .test_support()
        .into_any_element()
}

fn fallback_idle_stages(workbench: &WorkbenchState, idle_summary: &str) -> Vec<SignalChainStage> {
    let playback = &workbench.settings().playback;
    let device_name = playback
        .output_device_id
        .clone()
        .unwrap_or_else(|| workbench.t("settings.playback.outputDeviceSystemDefault"));
    vec![
        SignalChainStage {
            kind: SignalChainStageKind::Source,
            title: workbench.t("shell.statusFooter.stageSource"),
            detail: idle_summary.to_owned(),
        },
        SignalChainStage {
            kind: SignalChainStageKind::Decoder,
            title: workbench.t("shell.statusFooter.stageDecoder"),
            detail: workbench.t("settings.playback.decoderOption.auto"),
        },
        SignalChainStage {
            kind: SignalChainStageKind::Output,
            title: workbench.t("shell.statusFooter.stageOutput"),
            detail: device_name,
        },
    ]
}

fn render_stage_row(
    idx: usize,
    stage: &SignalChainStage,
    state: &Entity<WorkbenchState>,
    footer_view: &Entity<StatusFooter>,
    workbench: &WorkbenchState,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let icon = match stage.kind {
        SignalChainStageKind::Source => IconName::Music,
        SignalChainStageKind::Decoder => IconName::Disc3,
        SignalChainStageKind::Dsp { .. } => IconName::SlidersHorizontal,
        SignalChainStageKind::Quantizer => IconName::Activity,
        SignalChainStageKind::Output => IconName::Volume2,
    };
    let stage_title = if stage.title.trim().is_empty() {
        match stage.kind {
            SignalChainStageKind::Source => workbench.t("shell.statusFooter.stageSource"),
            SignalChainStageKind::Decoder => workbench.t("shell.statusFooter.stageDecoder"),
            SignalChainStageKind::Dsp { .. } => workbench.t("shell.statusFooter.configureDsp"),
            SignalChainStageKind::Quantizer => workbench.t("shell.statusFooter.stageQuantizer"),
            SignalChainStageKind::Output => workbench.t("shell.statusFooter.stageOutput"),
        }
    } else {
        stage.title.clone()
    };
    let dsp_node_id = match &stage.kind {
        SignalChainStageKind::Dsp { node_id, .. } => Some(node_id.clone()),
        _ => None,
    };
    let is_dsp = dsp_node_id.is_some();
    let row_content = div()
        .w_full()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_8)
        .child(
            Icon::new(icon)
                .size(metrics::ICON_SIZE_SM)
                .flex_shrink_0()
                .text_color(if is_dsp { theme.accent } else { theme.fg_2 }),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_start(cx)
                        .text_size(metrics::FONT_SIZE_SM)
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme.fg)
                        .truncate()
                        .child(stage_title.clone()),
                )
                .when(!stage.detail.trim().is_empty(), |col| {
                    col.child(
                        div()
                            .text_start(cx)
                            .font_features(tabular_font_features())
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg_2)
                            .truncate()
                            .child(stage.detail.clone()),
                    )
                }),
        )
        .when(is_dsp, |row| {
            row.child(StatusBadge::new(
                SharedString::from(format!("status-signal-stage-dsp-badge-{idx}")),
                "DSP",
                BadgeVariant::Cue,
                *theme,
            ))
        });

    if let Some(node_id) = dsp_node_id {
        let state_dsp = state.clone();
        let footer_close = footer_view.clone();
        InteractiveSurface::new(
            SharedString::from(format!("status-signal-stage-dsp-{idx}")),
            *theme,
        )
        .accessibility_label(format!("{stage_title} · {}", stage.detail))
        .hover(|s| s.bg(theme.bg_hover))
        .active(|s| s.bg(theme.bg_subtle))
        .w_full()
        .px(metrics::SPACE_8)
        .py(metrics::SPACE_6)
        .rounded(metrics::RADIUS_SM)
        .on_press(move |_, cx| {
            footer_close.update(cx, |this, cx| this.set_popover_open(false, cx));
            let target = state_dsp.update(cx, |s, cx| {
                let tab_id = s.launch_default_entry(rv_plugin_dsp::WINDOW_ID, None, cx)?;
                s.update_tab_state(
                    &tab_id,
                    serde_json::json!({ "selectedNodeId": node_id }),
                    cx,
                );
                Some((
                    s.app().clone(),
                    s.plugin_host(Some(SharedString::from(tab_id))),
                ))
            });
            if let Some((app, host)) = target {
                let model = rv_plugin_dsp::DspSharedModel::obtain(app, &host, cx);
                model.update(cx, |dsp, cx| {
                    let _ = dsp.select_node_if_exists(&node_id, cx);
                });
            }
        })
        .child(row_content)
        .into_any_element()
    } else {
        div()
            .id(SharedString::from(format!("status-signal-stage-{idx}")))
            .w_full()
            .px(metrics::SPACE_8)
            .py(metrics::SPACE_6)
            .rounded(metrics::RADIUS_SM)
            .child(row_content)
            .test_support()
            .into_any_element()
    }
}

fn render_mcp_indicator(
    state: &Entity<WorkbenchState>,
    health: McpAggregateHealth,
    tooltip_text: &str,
    theme: &MonoTheme,
    cx: &App,
) -> Option<AnyElement> {
    let workbench = state.read(cx);
    let mcp_label = workbench.t("shell.statusFooter.mcpLabel");
    let (dot_color, text) = match health {
        McpAggregateHealth::Hidden => return None,
        McpAggregateHealth::Healthy { enabled_count } => (
            theme.ok,
            format!("{mcp_label} {enabled_count}/{enabled_count}"),
        ),
        McpAggregateHealth::Degraded {
            healthy_count,
            enabled_count,
        } => (
            theme.warn,
            format!("{mcp_label} {healthy_count}/{enabled_count}"),
        ),
        McpAggregateHealth::AllFailed { enabled_count } => {
            (theme.err, format!("{mcp_label} 0/{enabled_count}"))
        }
    };
    let a11y = if tooltip_text.is_empty() {
        text.clone()
    } else {
        format!("{text} — {}", tooltip_text.replace('\n', " · "))
    };
    let state_open = state.clone();
    Some(
        StatusBarTrigger::new(
            "status-mcp-indicator",
            "status-mcp-dot",
            dot_color,
            "status-mcp-text",
            text,
            *theme,
        )
        .a11y_label(a11y.clone())
        .tooltip(a11y)
        .on_press(move |_, cx| {
            state_open.update(cx, |s, cx| {
                s.open_settings(
                    SettingsTab::Plugin {
                        plugin: "chat",
                        page: "mcp",
                    },
                    cx,
                );
            });
        })
        .into_any_element(),
    )
}
