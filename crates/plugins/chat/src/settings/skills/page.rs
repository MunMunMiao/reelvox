use super::*;
use crate::settings::{Navigation, focus_skill_item, focused_input, submit_on_enter};
use gpui_kit::component::input::InputEvent;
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
    _inputs: [Subscription; 2],
}

debug_non_exhaustive!(SkillsPage);

impl SkillsPage {
    pub(in crate::settings) fn new(
        host: PluginHost,
        focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let skills = SkillsPane::new(host.services().locale(cx), window, cx);
        let search = cx.subscribe(&skills.search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let install = cx.subscribe(&skills.install_path, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.skills.install_error = None;
                cx.notify();
            }
        });
        let mut view = Self {
            skills,
            navigation: Navigation::new(focus),
            host,
            pending_tab_focus: false,
            _inputs: [search, install],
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
        render(self, window, cx, self.navigation.narrow)
    }
}

impl SettingsPageView for SkillsPage {
    fn chrome(&mut self, narrow: bool, cx: &mut Context<Self>) -> SettingsPageChrome {
        self.navigation.narrow = narrow;
        let breadcrumb = if self.skills.installing {
            Some(self.host.t("skills.install.inlineTitle", cx))
        } else {
            self.skills.selected.as_ref().map(|(_, name)| name.clone())
        };
        SettingsPageChrome {
            breadcrumb,
            ..SettingsPageChrome::default()
        }
    }

    fn navigate(&mut self, item: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((source, name)) = item.and_then(focus_skill_item) {
            focus_skill(self, source, name.to_owned(), window, cx);
            self.navigation.pending_reveal.set(true);
        } else {
            self.navigation.reset();
            self.pending_tab_focus = false;
            self.skills.close_install();
            self.skills.generation += 1;
            self.skills.selected = None;
            self.skills.detail = None;
            self.skills.filter = SkillFilter::All;
            self.skills.clear_error();
            self.skills.remove_armed = false;
            for input in [&self.skills.search, &self.skills.install_path] {
                set_input_text(input, "", window, cx);
            }
        }
        cx.notify();
    }

    fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        focused_input([&self.skills.search, &self.skills.install_path], window, cx)
    }

    fn cancel_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let armed = std::mem::take(&mut self.skills.remove_armed);
        if armed {
            self.skills.remove_focus.focus(window, cx);
            cx.notify();
        }
        armed
    }
}
