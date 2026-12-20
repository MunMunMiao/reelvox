use super::*;
use crate::settings::{
    ExitDetailCallback, Navigation, cancel_confirm, clear_masked_inputs, focused_input,
    submit_on_enter, subscribe_input_changes,
};
use gpui_kit::base::input::InputEvent;
use gpui_kit::{Focusable, Render, Subscription};
use rv_plugin_api::HostEvent;
use rv_plugin_api::settings::{SettingsPageChrome, SettingsPageView};

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "UI tests inspect the settings entity")
)]
pub struct McpPage {
    pub mcp: McpPane,
    pub(in crate::settings) navigation: Navigation,
    pub(in crate::settings) host: PluginHost,
    _subscriptions: Vec<Subscription>,
}

debug_non_exhaustive!(McpPage);

impl McpPage {
    pub(crate) fn new(
        host: PluginHost,
        focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mcp = McpPane::new(host.services().locale(cx), window, cx);
        let events = host.services().events(cx);
        let mut subscriptions = vec![
            cx.subscribe(&events, |this, _, event, cx| {
                if matches!(event, HostEvent::McpStatusChanged) {
                    reload(this, cx);
                }
            }),
            cx.observe(&mcp.oauth, |_, _, cx| cx.notify()),
            cx.subscribe(&mcp.oauth, |page, _, _: &OAuthFinished, cx| {
                reload(page, cx)
            }),
            cx.subscribe(
                &mcp.auth_select,
                |page, _, event: &SelectEvent<Vec<MonoSelectItem<McpAuthKind>>>, cx| {
                    if let SelectEvent::Confirm(Some(kind)) = event
                        && page.mcp.auth != *kind
                    {
                        page.mcp.generation += 1;
                        page.mcp.auth = *kind;
                        page.mcp.clear_auth_feedback();
                        cx.notify();
                    }
                },
            ),
        ];
        subscriptions.extend(subscribe_input_changes(
            [
                &mcp.search,
                &mcp.tool_search,
                &mcp.proxy_host,
                &mcp.proxy_port,
                &mcp.proxy_username,
                &mcp.proxy_password,
                &mcp.proxy_bypass,
            ],
            |this: &mut Self| {
                this.mcp.card_error = None;
            },
            cx,
        ));
        for (input, field, validate_on_blur) in [
            (&mcp.add_name, Some(0), false),
            (&mcp.edit_name, Some(0), false),
            (&mcp.add_url, Some(1), true),
            (&mcp.edit_url, Some(1), false),
            (&mcp.add_token, None, false),
            (&mcp.edit_token, None, false),
            (&mcp.client_id, None, false),
            (&mcp.edit_client_id, None, false),
            (&mcp.client_secret, None, false),
            (&mcp.edit_client_secret, None, false),
            (&mcp.header_name, None, false),
            (&mcp.header_value, None, false),
        ] {
            subscriptions.push(cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                match event {
                    InputEvent::Change => {
                        if let Some(index) = field {
                            this.mcp.field_errors[index] = None;
                        }
                        this.mcp.card_error = None;
                    }
                    InputEvent::Blur if validate_on_blur && this.mcp.adding => {
                        validate_add_url(this, cx);
                    }
                    _ => return,
                }
                cx.notify();
            }));
        }
        let mut view = Self {
            mcp,
            navigation: Navigation::new(focus),
            host,
            _subscriptions: subscriptions,
        };
        reload(&mut view, cx);
        view
    }

    pub(super) fn submit_on_enter(
        &self,
        action: &Enter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        !self.mcp.header_name.focus_handle(cx).is_focused(window)
            && !self.mcp.header_value.focus_handle(cx).is_focused(window)
            && submit_on_enter(action, self.focused_input(window, cx), window, cx)
    }
}

impl Render for McpPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.mcp
            .sync_placeholders(self.host.services().locale(cx), window, cx);
        render(self, cx)
    }
}

impl SettingsPageView for McpPage {
    fn chrome(&mut self, narrow: bool, cx: &mut Context<Self>) -> SettingsPageChrome {
        self.navigation.narrow = narrow;
        let selected_server = self
            .mcp
            .selected
            .and_then(|id| self.mcp.servers.iter().find(|server| server.id == id));
        let breadcrumb = selected_server.map(|server| server.name.clone());
        let on_exit_detail: Option<ExitDetailCallback> = self.mcp.selected.map(|_| {
            let entity = cx.entity();
            Box::new(move |window: &mut Window, cx: &mut App| {
                entity.update(cx, |this, cx| exit_server_detail(this, window, cx));
            }) as ExitDetailCallback
        });
        let theme = self.host.services().theme(cx);
        let modal = self
            .mcp
            .adding
            .then(|| render_add_mcp_modal(self, &theme, cx));
        SettingsPageChrome {
            breadcrumb,
            on_exit_detail,
            actions: None,
            modal,
        }
    }

    fn modal_open(&self) -> bool {
        self.mcp.adding
    }

    fn navigate(&mut self, item: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = item
            .and_then(|item| item.strip_prefix("mcp-"))
            .and_then(|id| id.parse().ok())
        {
            focus_server(self, id, window, cx);
            self.navigation.pending_reveal.set(true);
        } else {
            self.navigation.reset();
            self.mcp.reset_view();
            self.mcp.selected = None;
            self.mcp.adding = false;
            self.mcp.headers.clear();
            set_input_text(&self.mcp.search, "", window, cx);
            set_input_text(&self.mcp.tool_search, "", window, cx);
            clear_masked_inputs(
                [
                    &self.mcp.add_token,
                    &self.mcp.edit_token,
                    &self.mcp.client_secret,
                    &self.mcp.edit_client_secret,
                    &self.mcp.header_value,
                    &self.mcp.proxy_password,
                ],
                window,
                cx,
            );
        }
        cx.notify();
    }

    fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        let pane = &self.mcp;
        focused_input(
            [
                &pane.search,
                &pane.tool_search,
                &pane.add_name,
                &pane.add_url,
                &pane.add_token,
                &pane.header_name,
                &pane.header_value,
                &pane.client_id,
                &pane.client_secret,
                &pane.edit_name,
                &pane.edit_url,
                &pane.edit_token,
                &pane.edit_client_id,
                &pane.edit_client_secret,
                &pane.proxy_host,
                &pane.proxy_port,
                &pane.proxy_username,
                &pane.proxy_password,
                &pane.proxy_bypass,
            ],
            window,
            cx,
        )
    }

    fn cancel_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        cancel_confirm(
            &mut self.mcp.delete_armed,
            &self.mcp.delete_focus,
            window,
            cx,
        )
    }
}
