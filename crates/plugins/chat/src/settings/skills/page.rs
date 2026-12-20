use super::*;
use crate::settings::{
    ExitDetailCallback, Navigation, cancel_confirm, clear_inputs, focus_skill_item, focused_input,
    submit_on_enter, subscribe_input_changes,
};
use gpui_kit::{Render, Subscription};
use rv_plugin_api::settings::{SettingsPageChrome, SettingsPageView};

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "UI tests inspect the settings entity")
)]
pub struct SkillsPage {
    pub skills: SkillsPane,
    pub(in crate::settings) navigation: Navigation,
    pub(in crate::settings) host: PluginHost,
    pub(super) pending_tab_focus: bool,
    _inputs: Vec<Subscription>,
}

debug_non_exhaustive!(SkillsPage);

impl SkillsPage {
    pub(crate) fn new(
        host: PluginHost,
        focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let skills = SkillsPane::new(host.services().locale(cx), window, cx);
        let mut inputs = subscribe_input_changes([&skills.search], |_| {}, cx);
        inputs.extend(subscribe_input_changes(
            [
                &skills.user_slug,
                &skills.user_display_name,
                &skills.user_description,
            ],
            |this: &mut Self| {
                this.skills.user_errors = Default::default();
                this.skills.error = None;
            },
            cx,
        ));
        inputs.extend(subscribe_input_changes(
            [&skills.remote_url_input],
            |this: &mut Self| {
                this.skills.remote_modal_error = None;
            },
            cx,
        ));
        let mut view = Self {
            skills,
            navigation: Navigation::new(focus),
            host,
            pending_tab_focus: false,
            _inputs: inputs,
        };
        preload(&mut view, cx);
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

impl Render for SkillsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.pending_tab_focus) {
            self.navigation.focus.focus(window, cx);
        }
        self.skills
            .sync_placeholders(self.host.services().locale(cx), window, cx);
        render(self, cx)
    }
}

impl SettingsPageView for SkillsPage {
    fn chrome(&mut self, narrow: bool, cx: &mut Context<Self>) -> SettingsPageChrome {
        self.navigation.narrow = narrow;
        let in_detail = self.skills.creating_user || self.skills.selected.is_some();
        let breadcrumb = if self.skills.creating_user {
            Some(self.host.t("skills.action.new", cx))
        } else {
            self.skills.selected.as_ref().map(|(source, name)| {
                self.skills
                    .items
                    .iter()
                    .find(|s| s.source == *source && &s.name == name)
                    .and_then(|s| s.display_name.clone())
                    .unwrap_or_else(|| name.clone())
            })
        };
        let on_exit_detail: Option<ExitDetailCallback> = in_detail.then(|| {
            let entity = cx.entity();
            Box::new(move |window: &mut Window, cx: &mut App| {
                entity.update(cx, |this, cx| exit_skill_detail(this, window, cx));
            }) as ExitDetailCallback
        });
        let theme = self.host.services().theme(cx);
        let modal = self
            .skills
            .remote_modal_open
            .then(|| render_remote_fetch_modal(self, &theme, cx));
        SettingsPageChrome {
            breadcrumb,
            on_exit_detail,
            actions: None,
            modal,
        }
    }

    fn modal_open(&self) -> bool {
        self.skills.remote_modal_open
    }

    fn navigate(&mut self, item: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((source, name)) = item.and_then(focus_skill_item) {
            focus_skill(self, source, name.to_owned(), window, cx);
            self.navigation.pending_reveal.set(true);
        } else {
            self.navigation.reset();
            self.pending_tab_focus = false;
            self.skills.remote_modal_open = false;
            self.skills.creating_user = false;
            self.skills.generation += 1;
            self.skills.selected = None;
            self.skills.detail = None;
            self.skills.filter = SkillFilter::All;
            self.skills.clear_error();
            self.skills.remove_armed = false;
            clear_inputs(
                [&self.skills.search, &self.skills.remote_url_input],
                window,
                cx,
            );
        }
        cx.notify();
    }

    fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        let pane = &self.skills;
        focused_input(
            [
                &pane.search,
                &pane.user_slug,
                &pane.user_display_name,
                &pane.user_description,
                &pane.remote_url_input,
            ],
            window,
            cx,
        )
    }

    fn cancel_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        cancel_confirm(
            &mut self.skills.remove_armed,
            &self.skills.remove_focus,
            window,
            cx,
        )
    }
}
