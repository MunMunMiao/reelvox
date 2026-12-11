use super::*;
use crate::settings::{Navigation, focused_input, submit_on_enter};
use gpui_kit::component::input::InputEvent;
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
    pub(in crate::settings) fn new(
        host: PluginHost,
        focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let providers = ProviderPane::new(host.services().locale(cx), window, cx);
        let mut inputs = Vec::new();
        for input in [&providers.model_filter, &providers.key] {
            inputs.push(cx.subscribe(input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }));
        }
        for input in [
            &providers.edit_name,
            &providers.edit_url,
            &providers.edit_model,
        ] {
            inputs.push(cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.providers.error = None;
                    cx.notify();
                }
            }));
        }
        for (index, input) in [
            &providers.add_name,
            &providers.add_url,
            &providers.add_model,
            &providers.add_key,
        ]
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
                        validate_add_url(this, cx)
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
        render(self, cx, self.navigation.narrow)
    }
}

impl SettingsPageView for ProvidersPage {
    fn chrome(&mut self, narrow: bool, cx: &mut Context<Self>) -> SettingsPageChrome {
        self.navigation.narrow = narrow;
        let label = self.host.t("providers.form.addTitle", cx);
        let breadcrumb = if self.providers.adding {
            Some(label.clone())
        } else {
            self.providers
                .selected
                .and_then(|id| provider_by_id(&self.providers.items, id))
                .map(|provider| provider.name.clone())
        };
        let theme = self.host.services().theme(cx);
        let actions = self.providers.selected.map(|_| {
            MonoButton::icon_only("providers-add-btn", IconName::Plus, label.clone())
                .variant(MonoButtonVariant::Ghost)
                .build(&theme, cx)
                .accessibility_label(label)
                .on_click(cx.listener(|this, _, window, cx| {
                    begin_add(this, window, cx);
                    cx.notify();
                }))
                .into_any_element()
        });
        SettingsPageChrome {
            breadcrumb,
            actions,
            modal: None,
        }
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
            self.providers.editing = false;
            for input in [&self.providers.add_key, &self.providers.key] {
                clear_masked_input(input, window, cx);
            }
            set_input_text(&self.providers.model_filter, "", window, cx);
        }
        cx.notify();
    }

    fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        let pane = &self.providers;
        focused_input(
            [
                &pane.add_name,
                &pane.add_url,
                &pane.add_model,
                &pane.add_key,
                &pane.edit_name,
                &pane.edit_url,
                &pane.edit_model,
                &pane.custom_model,
                &pane.key,
                &pane.model_filter,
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
