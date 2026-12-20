use super::*;
use crate::settings::{
    ExitDetailCallback, Navigation, clear_masked_inputs, focused_input, submit_on_enter,
    subscribe_input_changes,
};
use gpui_kit::base::input::InputEvent;
use gpui_kit::{Render, Subscription};
use rv_plugin_api::settings::{SettingsPageChrome, SettingsPageView};

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "UI tests inspect the settings entity")
)]
pub struct ProvidersPage {
    pub providers: ProviderPane,
    pub(in crate::settings) navigation: Navigation,
    pub(in crate::settings) host: PluginHost,
    _inputs: Vec<Subscription>,
}

debug_non_exhaustive!(ProvidersPage);

impl ProvidersPage {
    pub(crate) fn new(
        host: PluginHost,
        focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let providers = ProviderPane::new(host.services().locale(cx), window, cx);
        let mut inputs = subscribe_input_changes(
            [&providers.search, &providers.model_filter, &providers.key],
            |_| {},
            cx,
        );
        inputs.extend(subscribe_input_changes(
            [
                &providers.edit_name,
                &providers.edit_api_url,
                &providers.edit_models_url,
            ],
            |this: &mut Self| {
                this.providers.error = None;
                this.providers.placeholders_for = None;
            },
            cx,
        ));
        inputs.extend(subscribe_input_changes(
            [&providers.manual_model_id, &providers.manual_display_name],
            |this: &mut Self| {
                this.providers.manual_error = None;
            },
            cx,
        ));
        for (index, input) in [&providers.add_name, &providers.add_url, &providers.add_key]
            .into_iter()
            .enumerate()
        {
            inputs.push(cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                match event {
                    InputEvent::Change => {
                        if let Some(error) = this.providers.add_errors.get_mut(index) {
                            *error = None;
                        }
                        this.providers.error = None;
                    }
                    InputEvent::Blur if index == 1 && this.providers.adding => {
                        validate_add_url(this, cx);
                    }
                    _ => return,
                }
                cx.notify();
            }));
        }
        let mut view = Self {
            providers,
            navigation: Navigation::new(focus),
            host,
            _inputs: inputs,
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
        submit_on_enter(action, self.focused_input(window, cx), window, cx)
    }
}

impl Render for ProvidersPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.providers
            .sync_placeholders(self.host.services().locale(cx), window, cx);
        render(self, cx)
    }
}

impl SettingsPageView for ProvidersPage {
    fn chrome(&mut self, narrow: bool, cx: &mut Context<Self>) -> SettingsPageChrome {
        self.navigation.narrow = narrow;
        let selected_provider = self
            .providers
            .selected
            .and_then(|id| provider_by_id(&self.providers.items, id));
        let breadcrumb = selected_provider.map(|provider| provider.name.clone());
        let on_exit_detail: Option<ExitDetailCallback> = self.providers.selected.map(|_| {
            let entity = cx.entity();
            Box::new(move |window: &mut Window, cx: &mut App| {
                entity.update(cx, |this, cx| exit_provider_detail(this, window, cx));
            }) as ExitDetailCallback
        });
        let theme = self.host.services().theme(cx);
        let modal = if self.providers.adding {
            Some(render_add_provider_modal(self, &theme, cx))
        } else if self.providers.manual_modal_open {
            Some(render_manual_model_modal(self, &theme, cx))
        } else {
            None
        };
        SettingsPageChrome {
            breadcrumb,
            on_exit_detail,
            actions: None,
            modal,
        }
    }

    fn modal_open(&self) -> bool {
        self.providers.adding || self.providers.manual_modal_open
    }

    fn navigate(&mut self, item: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = item
            .and_then(|item| item.strip_prefix("provider-"))
            .and_then(|id| id.parse().ok())
        {
            select_provider(self, id, window, cx);
            self.navigation.pending_reveal.set(true);
        } else {
            self.navigation.reset();
            self.providers.reset_view();
            self.providers.selected = None;
            self.providers.adding = false;
            clear_masked_inputs([&self.providers.add_key, &self.providers.key], window, cx);
            set_input_text(&self.providers.model_filter, "", window, cx);
            set_input_text(&self.providers.search, "", window, cx);
        }
        cx.notify();
    }

    fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        let pane = &self.providers;
        focused_input(
            [
                &pane.search,
                &pane.add_name,
                &pane.add_url,
                &pane.add_key,
                &pane.edit_name,
                &pane.edit_api_url,
                &pane.edit_models_url,
                &pane.key,
                &pane.model_filter,
                &pane.manual_model_id,
                &pane.manual_display_name,
            ],
            window,
            cx,
        )
    }

    fn cancel_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let delete = std::mem::take(&mut self.providers.delete_armed);
        let clear_key = std::mem::take(&mut self.providers.clear_key_armed);
        let focus = if clear_key && (!delete || self.providers.clear_key_focus.is_focused(window)) {
            Some(&self.providers.clear_key_focus)
        } else {
            delete.then_some(&self.providers.delete_focus)
        };
        if let Some(focus) = focus {
            focus.focus(window, cx);
            cx.notify();
        }
        focus.is_some()
    }
}
