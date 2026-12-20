//! 3-level AI model & thinking-effort cascading menu (`模型供应商 › 模型列表 › 思考等级`).

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestTextExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, Context, FontWeight, IntoElement, MouseButton, Window, div, px,
};
use rv_components::{
    ControlSize, Icon, MonoButton, MonoButtonVariant, MonoPopupMenuItem, MonoSubmenu,
    mono_popup_menu_header,
};
use rv_core::{
    ProviderKind, ProviderModelEntry, ProviderSummary, ReasoningEffort, clamp_reasoning_effort,
    resolve_default_reasoning_effort, resolve_supported_reasoning_efforts,
};
use rv_ui_kit::theme::metrics;

use super::ChatView;
use super::message_parts::effort_label;

const MENU_MIN_W: gpui_kit::Pixels = px(200.);
const MENU_MAX_W: gpui_kit::Pixels = px(280.);

impl ChatView {
    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn choose_model_with_effort(
        &mut self,
        provider_id: i64,
        kind: ProviderKind,
        model: String,
        effort: Option<ReasoningEffort>,
        cx: &mut Context<Self>,
    ) {
        if self.is_streaming() || self.busy_action {
            return;
        }
        let changed =
            self.chat.provider_id != Some(provider_id) || self.chat.model.as_ref() != Some(&model);
        self.chat.provider_id = Some(provider_id);
        let provider_entry = self
            .providers
            .iter()
            .find(|p| p.id == provider_id)
            .and_then(|p| p.models.iter().find(|m| m.id == model));
        self.chat.reasoning_effort = if let Some(entry) = provider_entry {
            clamp_effort_for_entry(kind, entry, effort)
        } else {
            effort.and_then(|requested| clamped_effort(kind, &model, Some(requested)))
        };
        self.chat.model = Some(model);
        self.model_open = false;
        self.write_chat(cx);
        if changed {
            self.conversation.context_override = None;
            self.conversation.persisted_context_tokens = 0;
            self.reload_messages(false, cx);
        }
        cx.notify();
    }
}

pub(crate) fn effective_effort_for_selection(
    provider: &ProviderSummary,
    model_id: &str,
    requested: Option<ReasoningEffort>,
) -> Option<ReasoningEffort> {
    if let Some(entry) = provider.models.iter().find(|m| m.id == model_id) {
        clamp_effort_for_entry(provider.kind, entry, requested)
    } else {
        clamped_effort(provider.kind, model_id, requested)
    }
}

fn clamp_effort_for_entry(
    kind: ProviderKind,
    entry: &ProviderModelEntry,
    requested: Option<ReasoningEffort>,
) -> Option<ReasoningEffort> {
    if entry.supported_reasoning_efforts.is_empty() {
        return None;
    }
    clamp_reasoning_effort(
        &entry.supported_reasoning_efforts,
        requested
            .or_else(|| resolve_default_reasoning_effort(kind, &entry.id))
            .or_else(|| entry.supported_reasoning_efforts.first().copied()),
    )
}

pub(crate) fn render_model_effort(
    pane: &ChatView,
    _window: &mut Window,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let theme = pane.theme(cx);
    let locale = pane.locale(cx);
    let selection = pane.effective_provider().map(|provider| {
        let model_id = pane.effective_model(provider).to_owned();
        let display = pane.effective_model_label(provider);
        let effort =
            effective_effort_for_selection(provider, &model_id, pane.chat.reasoning_effort);
        (provider.clone(), model_id, display, effort)
    });
    let placeholder = pane.t(cx, "agent.composer.modelPlaceholder");
    let display_label = selection
        .as_ref()
        .map(|(_, _, display, _)| display.as_str())
        .filter(|label| !label.is_empty())
        .unwrap_or(&placeholder)
        .to_owned();
    let effort = selection.as_ref().and_then(|(_, _, _, effort)| *effort);
    let streaming = pane.is_streaming();
    let enabled = !streaming && !pane.busy_action && !pane.enabled_providers().is_empty();
    let aria = if let Some(effort) = effort {
        format!(
            "{}, {}: {} · {}",
            pane.t(cx, "agent.composer.modelPickerLabel"),
            pane.t(cx, "agent.effort.label"),
            display_label,
            effort_label(locale, effort),
        )
    } else {
        format!(
            "{}: {}",
            pane.t(cx, "agent.composer.modelPickerLabel"),
            display_label
        )
    };

    let providers = pane.enabled_providers();
    let active_provider_id = selection.as_ref().map(|(p, _, _, _)| p.id);
    let active_model_id = selection
        .as_ref()
        .map(|(_, m, _, _)| m.clone())
        .unwrap_or_default();
    let selected_effort = effort;
    let effort_heading = pane.t(cx, "agent.effort.label");
    let settings_label = pane.t(cx, "agent.composer.modelOpenSettings");
    let pane_entity = cx.entity();

    let button_content = div()
        .min_w_0()
        .max_w_full()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_4)
        .text_size(metrics::FONT_SIZE_SM)
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(theme.fg)
                .font_weight(FontWeight::MEDIUM)
                .child(display_label.clone().test_text(display_label)),
        )
        .when_some(effort, |this, effort| {
            let suffix = format!(" · {}", effort_label(locale, effort));
            this.child(
                div()
                    .flex_shrink_0()
                    .text_color(theme.fg_3)
                    .child(suffix.clone().test_text(suffix)),
            )
        })
        .child(
            Icon::new(IconName::ChevronDown)
                .size(metrics::ICON_SIZE_SM)
                .text_color(theme.fg_3),
        );

    MonoButton::new("chat-model-effort-trigger", "")
        .variant(MonoButtonVariant::Ghost)
        .size(ControlSize::Default)
        .a11y_label(aria)
        .custom_content()
        .build(&theme, cx)
        .track_focus(&pane.model_focus)
        .disabled(!enabled)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(button_content)
        .dropdown_menu_with_anchor(Anchor::BottomRight, move |mut menu, _, _| {
            menu = menu.min_w(MENU_MIN_W).max_w(MENU_MAX_W).scrollable(true);

            for provider in &providers {
                let provider_id = provider.id;
                let kind = provider.kind;
                let is_active_provider = active_provider_id == Some(provider_id);
                let enabled_models: Vec<ProviderModelEntry> = provider
                    .models
                    .iter()
                    .filter(|entry| entry.enabled && !entry.id.trim().is_empty())
                    .cloned()
                    .collect();

                let mut provider_sub =
                    MonoSubmenu::new(provider.name.clone()).disabled(enabled_models.is_empty());
                if is_active_provider {
                    provider_sub = provider_sub.icon(IconName::Check);
                }

                for entry in enabled_models {
                    let model_id = entry.id.clone();
                    let model_label = entry.effective_label().to_owned();
                    let is_active_model = is_active_provider && active_model_id == model_id;
                    let efforts = entry.supported_reasoning_efforts.clone();

                    if efforts.len() > 1 {
                        let mut effort_sub = MonoSubmenu::new(model_label);
                        if is_active_model {
                            effort_sub = effort_sub.icon(IconName::Check);
                        }
                        effort_sub = effort_sub.item(mono_popup_menu_header(
                            format!("chat-model-effort-header-{provider_id}-{model_id}"),
                            effort_heading.clone(),
                            theme,
                        ));

                        for level in efforts {
                            let pane_for_click = pane_entity.clone();
                            let model_for_click = model_id.clone();
                            effort_sub = effort_sub.item(
                                MonoPopupMenuItem::new(
                                    format!(
                                        "chat-model-effort-item-{provider_id}-{model_id}-{}",
                                        level.as_str()
                                    ),
                                    effort_label(locale, level),
                                    theme,
                                )
                                .checked(is_active_model && selected_effort == Some(level))
                                .on_click(move |_, _, cx| {
                                    pane_for_click.update(cx, |pane, cx| {
                                        pane.choose_model_with_effort(
                                            provider_id,
                                            kind,
                                            model_for_click.clone(),
                                            Some(level),
                                            cx,
                                        );
                                    });
                                }),
                            );
                        }
                        provider_sub = provider_sub.submenu(effort_sub);
                    } else {
                        let single_effort = efforts.first().copied();
                        let pane_for_click = pane_entity.clone();
                        let model_for_click = model_id.clone();
                        provider_sub = provider_sub.item(
                            MonoPopupMenuItem::new(
                                format!("chat-model-item-{provider_id}-{model_id}"),
                                model_label,
                                theme,
                            )
                            .checked(is_active_model)
                            .on_click(move |_, _, cx| {
                                pane_for_click.update(cx, |pane, cx| {
                                    pane.choose_model_with_effort(
                                        provider_id,
                                        kind,
                                        model_for_click.clone(),
                                        single_effort,
                                        cx,
                                    );
                                });
                            }),
                        );
                    }
                }

                menu = menu.submenu(provider_sub);
            }

            let pane_for_settings = pane_entity.clone();
            menu.separator().item(
                MonoPopupMenuItem::new("chat-model-open-settings", settings_label.clone(), theme)
                    .icon(IconName::SlidersHorizontal)
                    .on_click(move |_, _, cx| {
                        pane_for_settings.update(cx, |pane, cx| {
                            pane.open_settings_tab("providers", cx);
                        });
                    }),
            )
        })
        .into_any_element()
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
pub fn clamped_effort(
    kind: ProviderKind,
    model: &str,
    requested: Option<ReasoningEffort>,
) -> Option<ReasoningEffort> {
    let supported = resolve_supported_reasoning_efforts(kind, model);
    if supported.is_empty() {
        return None;
    }
    clamp_reasoning_effort(
        supported,
        requested.or_else(|| resolve_default_reasoning_effort(kind, model)),
    )
}
