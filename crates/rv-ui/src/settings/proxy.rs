//! Proxy tab: 3-mode global network proxy (Direct / System default / Custom HTTP·HTTPS·SOCKS5),
//! organized into 3 clean `SettingsCard`s in Custom mode with password visibility toggle,
//! bypass list, connectivity test, and explicit Save button. Zero "出厂默认" badge or scope card.

use gpui_kit::base::input::{InputEvent, InputState};
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, Focusable, Role, SharedString, Subscription, Window, div, px,
};
use rv_app::ProxyTestInput;
use rv_components::{
    ControlSize, FieldRow, ModalFooter, MonoButton, MonoButtonVariant, MonoInput, MonoSegmentedTab,
    MonoSegmentedTabs, MonoSpinner, MonoSwitch, SectionHeader, SettingsCard, StatusDot, ToastTone,
};
use rv_core::{CustomProxyConfig, CustomProxyProtocol, NetworkProxySettings, SettingsPatch};
use rv_plugin_api::settings::segmented_tabs_control;
use rv_ui_kit::theme::metrics;

use crate::state::WorkbenchState;

use super::{SettingsDialogView, settings_bottom_spacer, settings_inset_x};

const PROXY_INPUT_W: gpui_kit::Pixels = px(240.);
const PROXY_PORT_W: gpui_kit::Pixels = px(112.);

pub(super) struct ProxyPane {
    pub host: Entity<InputState>,
    pub port: Entity<InputState>,
    pub username: Entity<InputState>,
    pub password: Entity<InputState>,
    pub bypass: Entity<InputState>,
    pub testing: bool,
    pub test_status: Option<Result<String, String>>,
    synced_custom: Option<CustomProxyConfig>,
}

impl ProxyPane {
    pub(super) fn new(
        proxy: &NetworkProxySettings,
        _state: &Entity<WorkbenchState>,
        window: &mut Window,
        cx: &mut Context<SettingsDialogView>,
    ) -> Self {
        let custom = custom_from_settings(proxy);
        let host = cx.new(|cx| InputState::new(window, cx).default_value(custom.host.clone()));
        let port = cx.new(|cx| InputState::new(window, cx).default_value(custom.port.to_string()));
        let username =
            cx.new(|cx| InputState::new(window, cx).default_value(custom.username.clone()));
        let password = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_masked(true, window, cx);
            input
        });
        let bypass =
            cx.new(|cx| InputState::new(window, cx).default_value(custom.bypass_list.clone()));
        Self {
            host,
            port,
            username,
            password,
            bypass,
            testing: false,
            test_status: None,
            synced_custom: Some(custom),
        }
    }

    pub(super) fn subscriptions(&self, cx: &mut Context<SettingsDialogView>) -> Vec<Subscription> {
        let s_host = cx.subscribe(&self.host, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                this.commit_proxy_inputs(cx);
            }
        });
        let s_port = cx.subscribe(&self.port, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                this.commit_proxy_inputs(cx);
            }
        });
        let s_user = cx.subscribe(&self.username, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                this.commit_proxy_inputs(cx);
            }
        });
        let s_pass = cx.subscribe(&self.password, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                let raw = input.read(cx).value().to_string();
                if !raw.is_empty() {
                    let app = this.state.read(cx).app().clone();
                    if let Err(err) = app.set_global_proxy_password(&raw) {
                        this.state.update(cx, |s, cx| {
                            s.push_toast(err.to_string(), ToastTone::Err, cx);
                        });
                    }
                }
            }
        });
        let s_bypass = cx.subscribe(&self.bypass, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                this.commit_proxy_inputs(cx);
            }
        });
        vec![s_host, s_port, s_user, s_pass, s_bypass]
    }

    pub(super) fn reset_session(&mut self) {
        self.testing = false;
        self.test_status = None;
        self.synced_custom = None;
    }

    pub(super) fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        for input in [
            &self.host,
            &self.port,
            &self.username,
            &self.password,
            &self.bypass,
        ] {
            if input.read(cx).focus_handle(cx).is_focused(window) {
                return Some(input.clone());
            }
        }
        None
    }

    fn sync_from_settings(
        &mut self,
        proxy: &NetworkProxySettings,
        window: &mut Window,
        cx: &mut App,
    ) {
        let custom = custom_from_settings(proxy);
        if self.synced_custom.as_ref() == Some(&custom) {
            return;
        }
        self.synced_custom = Some(custom.clone());
        if !self.host.read(cx).focus_handle(cx).is_focused(window) {
            let val = custom.host.clone();
            self.host.update(cx, |i, cx| i.set_value(val, window, cx));
        }
        if !self.port.read(cx).focus_handle(cx).is_focused(window) {
            let val = custom.port.to_string();
            self.port.update(cx, |i, cx| i.set_value(val, window, cx));
        }
        if !self.username.read(cx).focus_handle(cx).is_focused(window) {
            let val = custom.username.clone();
            self.username
                .update(cx, |i, cx| i.set_value(val, window, cx));
        }
        if !self.bypass.read(cx).focus_handle(cx).is_focused(window) {
            let val = custom.bypass_list;
            self.bypass.update(cx, |i, cx| i.set_value(val, window, cx));
        }
    }
}

impl SettingsDialogView {
    fn commit_proxy_inputs(&mut self, cx: &mut Context<Self>) {
        let current = self.state.read(cx).settings().proxy.clone();
        let NetworkProxySettings::Custom(mut custom) = current else {
            return;
        };
        custom.host = self.proxy.host.read(cx).value().trim().to_owned();
        if let Ok(parsed) = self.proxy.port.read(cx).value().trim().parse::<u16>()
            && parsed > 0
        {
            custom.port = parsed;
        }
        custom.username = self.proxy.username.read(cx).value().trim().to_owned();
        custom.bypass_list = self.proxy.bypass.read(cx).value().trim().to_owned();
        self.proxy.synced_custom = Some(custom.clone());
        patch_proxy(&self.state, NetworkProxySettings::Custom(custom), cx);
    }

    fn save_proxy_config(&mut self, cx: &mut Context<Self>) {
        self.commit_proxy_inputs(cx);
        let raw_pw = self.proxy.password.read(cx).value().to_string();
        if !raw_pw.is_empty() {
            let app = self.state.read(cx).app().clone();
            if let Err(err) = app.set_global_proxy_password(&raw_pw) {
                self.state.update(cx, |s, cx| {
                    s.push_toast(err.to_string(), ToastTone::Err, cx);
                });
                return;
            }
        }
        let saved_msg = self.state.read(cx).t("settings.proxy.saved");
        self.state
            .update(cx, |s, cx| s.push_toast(saved_msg, ToastTone::Ok, cx));
    }
}

fn custom_from_settings(proxy: &NetworkProxySettings) -> CustomProxyConfig {
    match proxy {
        NetworkProxySettings::Custom(cfg) => cfg.clone(),
        NetworkProxySettings::Direct | NetworkProxySettings::System => CustomProxyConfig::default(),
    }
}

fn patch_proxy(state: &Entity<WorkbenchState>, proxy: NetworkProxySettings, cx: &mut App) {
    state.update(cx, |state, cx| {
        state.patch_settings(
            SettingsPatch {
                proxy: Some(Some(proxy)),
                ..SettingsPatch::default()
            },
            cx,
        );
    });
}

pub(super) fn render_rows(
    view: &mut SettingsDialogView,
    dialog_width: f32,
    window: &mut Window,
    cx: &mut Context<SettingsDialogView>,
) -> Vec<AnyElement> {
    let state = view.state.clone();
    let (theme, locale, proxy) = {
        let snapshot = state.read(cx);
        (
            snapshot.mono_theme(),
            snapshot.locale(),
            snapshot.settings().proxy.clone(),
        )
    };
    view.proxy.sync_from_settings(&proxy, window, cx);

    let inset_x = settings_inset_x(dialog_width);
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
    let highlighted = view.highlighted_item.clone();
    let mark = |id: &str| highlighted.as_deref() == Some(id);
    let mut rows = Vec::new();

    view.reveal_row(&view.scroll, "proxy", rows.len());
    rows.push(
        SectionHeader::new("settings-proxy-header", text("settings.nav.proxy"), theme)
            .highlighted(mark("proxy"))
            .into_any_element(),
    );

    let mode_idx = match &proxy {
        NetworkProxySettings::Direct => 0,
        NetworkProxySettings::System => 1,
        NetworkProxySettings::Custom(_) => 2,
    };
    let mode_state = state.clone();
    let existing_custom = custom_from_settings(&proxy);
    let mode_tabs = MonoSegmentedTabs::new("settings-proxy-mode-options", theme)
        .size(ControlSize::Default)
        .selected_index(mode_idx)
        .tabs([
            MonoSegmentedTab::new(text("settings.proxy.direct")).id("settings-proxy-mode-direct"),
            MonoSegmentedTab::new(text("settings.proxy.system")).id("settings-proxy-mode-system"),
            MonoSegmentedTab::new(text("settings.proxy.custom")).id("settings-proxy-mode-custom"),
        ])
        .on_select(move |idx, _, cx| {
            let next_proxy = match idx {
                0 => NetworkProxySettings::Direct,
                2 => NetworkProxySettings::Custom(existing_custom.clone()),
                _ => NetworkProxySettings::System,
            };
            patch_proxy(&mode_state, next_proxy, cx);
        });

    let mode_row = FieldRow::new("proxy-mode", text("settings.proxy.mode"), theme)
        .highlighted(mark("proxy-mode"))
        .control(mode_tabs);

    let testing = view.proxy.testing;
    let status = view.proxy.test_status.clone();
    let test_control = div()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_8)
        .when(testing, |row| {
            row.child(MonoSpinner::new("proxy-test-spinner").color(theme.fg_2))
        })
        .when_some(status, |row, outcome| {
            let (msg, color) = match outcome {
                Ok(ok) => (ok, theme.ok),
                Err(err) => (err, theme.err),
            };
            row.child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_6)
                    .child(StatusDot::new("settings-proxy-test-dot", color))
                    .child(
                        div()
                            .id("settings-proxy-test-status")
                            .role(Role::Status)
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(color)
                            .aria_label(SharedString::from(msg.clone()))
                            .child(msg.clone().test_text(msg))
                            .test_support(),
                    ),
            )
        })
        .child(
            MonoButton::new("settings-proxy-test", text("settings.proxy.test"))
                .variant(MonoButtonVariant::Secondary)
                .size(ControlSize::Default)
                .build(&theme, cx)
                .disabled(testing)
                .on_click(cx.listener(|this, _event, _window, cx| {
                    this.commit_proxy_inputs(cx);
                    if this.proxy.testing {
                        return;
                    }
                    this.proxy.testing = true;
                    this.proxy.test_status = None;
                    let app = this.state.read(cx).app().clone();
                    let proxy_cfg = this.state.read(cx).settings().proxy.clone();
                    let pw = this.proxy.password.read(cx).value().to_string();
                    let input = ProxyTestInput {
                        proxy: Some(proxy_cfg),
                        password_override: (!pw.is_empty()).then_some(pw),
                        target_url: None,
                    };
                    let session = this.session_generation;
                    this.spawn_service(
                        cx,
                        async move { app.test_proxy_connectivity(&input).await },
                        move |view, result, cx| {
                            if !view.session_open || view.session_generation != session {
                                return;
                            }
                            view.proxy.testing = false;
                            view.proxy.test_status = Some(match result {
                                Ok(res) => Ok(view.state.read(cx).t_args(
                                    "settings.proxy.connected",
                                    &[("ms", &res.latency_ms.to_string())],
                                )),
                                Err(err) => Err(err.to_string()),
                            });
                            cx.notify();
                        },
                    );
                    cx.notify();
                })),
        );

    let test_row =
        FieldRow::new("proxy-test", text("settings.proxy.test"), theme).control(test_control);

    view.reveal_row(&view.scroll, "proxy-mode", rows.len());
    match &proxy {
        NetworkProxySettings::System => {
            let status_text = text("settings.proxy.systemStatusValue");
            rows.push(
                SettingsCard::new("settings-proxy-card", theme)
                    .inset_x(inset_x)
                    .field_rows([
                        mode_row,
                        FieldRow::new(
                            "proxy-system-status",
                            text("settings.proxy.systemStatusLabel"),
                            theme,
                        )
                        .control(
                            div()
                                .id("settings-proxy-system-status")
                                .text_size(metrics::FONT_SIZE_SM)
                                .text_color(theme.fg_2)
                                .aria_label(status_text.clone())
                                .child(status_text.clone().test_text(status_text))
                                .test_support(),
                        ),
                        test_row,
                    ])
                    .into_any_element(),
            );
        }
        NetworkProxySettings::Direct => {
            let status_text = text("settings.proxy.directStatusValue");
            rows.push(
                SettingsCard::new("settings-proxy-card", theme)
                    .inset_x(inset_x)
                    .field_rows([
                        mode_row,
                        FieldRow::new(
                            "proxy-direct-status",
                            text("settings.proxy.directStatusLabel"),
                            theme,
                        )
                        .control(
                            div()
                                .id("settings-proxy-direct-status")
                                .text_size(metrics::FONT_SIZE_SM)
                                .text_color(theme.fg_2)
                                .aria_label(status_text.clone())
                                .child(status_text.clone().test_text(status_text))
                                .test_support(),
                        ),
                        test_row,
                    ])
                    .into_any_element(),
            );
        }
        NetworkProxySettings::Custom(custom) => {
            // Card 1: Network Proxy (Mode, Protocol, Host, Port)
            let proto_state = state.clone();
            let custom_for_proto = custom.clone();
            let proto_control = segmented_tabs_control(
                (
                    "settings-proxy-protocol-options",
                    text("settings.proxy.protocol"),
                ),
                [
                    (
                        "settings-proxy-protocol-http",
                        "HTTP".to_owned(),
                        CustomProxyProtocol::Http,
                    ),
                    (
                        "settings-proxy-protocol-https",
                        "HTTPS".to_owned(),
                        CustomProxyProtocol::Https,
                    ),
                    (
                        "settings-proxy-protocol-socks5",
                        "SOCKS5".to_owned(),
                        CustomProxyProtocol::Socks5,
                    ),
                ],
                custom.protocol,
                &theme,
                move |protocol, cx| {
                    let mut next = custom_for_proto.clone();
                    next.protocol = protocol;
                    patch_proxy(&proto_state, NetworkProxySettings::Custom(next), cx);
                },
            );
            rows.push(
                SettingsCard::new("settings-proxy-card", theme)
                    .inset_x(inset_x)
                    .field_rows([
                        mode_row,
                        FieldRow::new("proxy-protocol", text("settings.proxy.protocol"), theme)
                            .control(proto_control),
                        FieldRow::new("proxy-host", text("settings.proxy.host"), theme).control(
                            MonoInput::new(&view.proxy.host, theme)
                                .id("settings-proxy-host")
                                .size(ControlSize::Default)
                                .aria_label(text("settings.proxy.host"))
                                .w(PROXY_INPUT_W),
                        ),
                        FieldRow::new("proxy-port", text("settings.proxy.port"), theme).control(
                            MonoInput::new(&view.proxy.port, theme)
                                .id("settings-proxy-port")
                                .size(ControlSize::Default)
                                .aria_label(text("settings.proxy.port"))
                                .w(PROXY_PORT_W),
                        ),
                    ])
                    .into_any_element(),
            );

            // Card 2: Authentication
            rows.push(
                SectionHeader::new(
                    "settings-proxy-auth-header",
                    text("settings.proxy.authGroup"),
                    theme,
                )
                .into_any_element(),
            );
            let auth_enabled = custom.auth_enabled;
            let auth_state = state;
            let custom_for_auth = custom.clone();
            let username_entity = view.proxy.username.clone();
            let mut auth_rows = vec![
                FieldRow::new("proxy-auth", text("settings.proxy.auth"), theme).control(
                    MonoSwitch::new("settings-proxy-auth", theme)
                        .checked(auth_enabled)
                        .accessibility_label(text("settings.proxy.auth"))
                        .on_click(move |checked, _window, cx| {
                            let mut next = custom_for_auth.clone();
                            next.auth_enabled = *checked;
                            if *checked {
                                next.username = username_entity.read(cx).value().trim().to_owned();
                            } else {
                                let _ = auth_state.read(cx).app().clear_global_proxy_password();
                            }
                            patch_proxy(&auth_state, NetworkProxySettings::Custom(next), cx);
                        }),
                ),
            ];
            if auth_enabled {
                auth_rows.push(
                    FieldRow::new("proxy-username", text("settings.proxy.username"), theme)
                        .control(
                            MonoInput::new(&view.proxy.username, theme)
                                .id("settings-proxy-username")
                                .size(ControlSize::Default)
                                .aria_label(text("settings.proxy.username"))
                                .w(PROXY_INPUT_W),
                        ),
                );
                auth_rows.push(
                    FieldRow::new("proxy-password", text("settings.proxy.password"), theme)
                        .control(
                            MonoInput::new(&view.proxy.password, theme)
                                .id("settings-proxy-password")
                                .size(ControlSize::Default)
                                .mask_toggle()
                                .aria_label(text("settings.proxy.password"))
                                .w(PROXY_INPUT_W),
                        ),
                );
            }
            rows.push(
                SettingsCard::new("settings-proxy-auth-card", theme)
                    .inset_x(inset_x)
                    .field_rows(auth_rows)
                    .into_any_element(),
            );

            // Card 3: Bypass & Connectivity Test
            rows.push(
                SectionHeader::new(
                    "settings-proxy-bypass-header",
                    text("settings.proxy.bypassGroup"),
                    theme,
                )
                .into_any_element(),
            );
            rows.push(
                SettingsCard::new("settings-proxy-bypass-card", theme)
                    .inset_x(inset_x)
                    .field_rows([
                        FieldRow::new("proxy-bypass", text("settings.proxy.bypass"), theme)
                            .control(
                                MonoInput::new(&view.proxy.bypass, theme)
                                    .id("settings-proxy-bypass")
                                    .size(ControlSize::Default)
                                    .aria_label(text("settings.proxy.bypass"))
                                    .w(PROXY_INPUT_W),
                            ),
                        test_row,
                    ])
                    .into_any_element(),
            );

            // Bottom-right vermilion Save button
            rows.push(
                div()
                    .w_full()
                    .px(inset_x)
                    .pt(metrics::SPACE_12)
                    .flex_shrink_0()
                    .child(
                        ModalFooter::new().child(
                            MonoButton::new("settings-proxy-save", text("settings.proxy.save"))
                                .variant(MonoButtonVariant::Primary)
                                .size(ControlSize::Default)
                                .build(&theme, cx)
                                .on_click(cx.listener(|this, _event, _window, cx| {
                                    this.save_proxy_config(cx);
                                })),
                        ),
                    )
                    .into_any_element(),
            );
        }
    }
    rows.push(settings_bottom_spacer());

    rows
}
