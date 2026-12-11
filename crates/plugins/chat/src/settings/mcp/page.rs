use super::*;
use crate::settings::{Navigation, focused_input, submit_on_enter};
use gpui_kit::component::input::InputEvent;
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
    pub(in crate::settings) fn new(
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
        ];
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
                        validate_add_url(this, cx)
                    }
                    _ => return,
                }
                cx.notify();
            }));
        }
        subscriptions.push(
            cx.subscribe(&mcp.import_text, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.mcp.import_error = None;
                    cx.notify();
                }
            }),
        );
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
        render(self, cx, self.navigation.narrow)
    }
}

impl SettingsPageView for McpPage {
    fn chrome(&mut self, narrow: bool, cx: &mut Context<Self>) -> SettingsPageChrome {
        self.navigation.narrow = narrow;
        let breadcrumb = if self.mcp.adding {
            Some(self.host.t("mcp.form.addTitle", cx))
        } else {
            self.mcp
                .selected
                .and_then(|id| self.mcp.servers.iter().find(|server| server.id == id))
                .map(|server| server.name.clone())
        };
        let label = self.host.t("mcp.add", cx);
        let import = mcp_helpers::import_action(self.host.services().locale(cx));
        let theme = self.host.services().theme(cx);
        let actions = div()
            .flex_row_dir(cx)
            .gap_1()
            .when(self.mcp.selected.is_some(), |bar| {
                bar.child(
                    MonoButton::icon_only("mcp-add-btn", IconName::Plus, label.clone())
                        .variant(MonoButtonVariant::Ghost)
                        .build(&theme, cx)
                        .accessibility_label(label)
                        .on_click(cx.listener(|this, _, window, cx| {
                            open_add(this, window, cx);
                            cx.notify();
                        })),
                )
            })
            .child(
                MonoButton::icon_only("mcp-import-json-btn", IconName::FileText, import)
                    .variant(MonoButtonVariant::Ghost)
                    .build(&theme, cx)
                    .accessibility_label(import)
                    .track_focus(&self.mcp.import_trigger)
                    .on_click(cx.listener(|this, _, window, cx| open_import(this, window, cx))),
            )
            .into_any_element();
        let modal = self.modal_open().then(|| import_modal(self, &theme, cx));
        SettingsPageChrome {
            breadcrumb,
            actions: Some(actions),
            modal,
        }
    }

    fn modal_open(&self) -> bool {
        self.mcp.importing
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
            self.mcp.editing = false;
            self.mcp.importing = false;
            self.mcp.clear_import_preview();
            self.mcp.import_error = None;
            self.mcp.headers.clear();
            for input in [
                &self.mcp.add_token,
                &self.mcp.edit_token,
                &self.mcp.client_secret,
                &self.mcp.edit_client_secret,
                &self.mcp.header_value,
            ] {
                clear_masked_input(input, window, cx);
            }
            self.mcp
                .import_text
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        let pane = &self.mcp;
        focused_input(
            [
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
            ],
            window,
            cx,
        )
    }

    fn cancel_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let armed = std::mem::take(&mut self.mcp.delete_armed);
        if armed {
            self.mcp.delete_focus.focus(window, cx);
            cx.notify();
        }
        armed
    }
}
