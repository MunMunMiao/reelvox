//! Multi-level AI model and thinking-effort cascading menu (`PopupMenu`).

use gpui_kit::assets::IconName;
use gpui_kit::base::actions::Cancel;
use gpui_kit::base::{FocusTrapElement as _, LogicalStyledExt, TestTextExt};
use gpui_kit::component::Icon;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, ClickEvent, Context, DismissEvent, Entity, Focusable as _, IntoElement,
    MouseButton, Subscription, div, px,
};
use rv_core::{
    ProviderKind, ProviderSummary, ReasoningEffort, clamp_reasoning_effort,
    resolve_default_reasoning_effort, resolve_supported_reasoning_efforts,
};
use rv_ui_kit::theme::metrics;

use super::ChatView;
use super::message_parts::{effort_description, effort_label, short_model_name};
use rv_ui_kit::components::{
    AnchoredPopover, MonoButton, MonoButtonVariant, MonoPopupMenuItem, PopoverAlign,
    mono_popup_menu_header,
};

/// The model picker shrinks with the window but never below / above these heights.
const PICKER_MIN_HEIGHT: gpui_kit::Pixels = px(120.);
const PICKER_MAX_HEIGHT: gpui_kit::Pixels = px(360.);
/// Width range of the model and effort submenus.
const SUBMENU_MIN_W: gpui_kit::Pixels = px(180.);
const SUBMENU_MAX_W: gpui_kit::Pixels = px(260.);

#[derive(Default)]
struct ModelMenuState {
    menu: Option<Entity<PopupMenu>>,
    _dismiss_sub: Option<Subscription>,
    suppress_next_open: bool,
}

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
        self.chat.reasoning_effort =
            effort.and_then(|requested| clamped_effort(kind, &model, Some(requested)));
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

pub(crate) fn render_model_effort(
    pane: &ChatView,
    window: &mut gpui_kit::Window,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let theme = pane.theme(cx);
    let selection = pane.effective_provider().map(|provider| {
        let model = pane.effective_model(provider);
        let effort = clamped_effort(provider.kind, model, pane.chat.reasoning_effort);
        (provider, model, effort)
    });
    let placeholder = pane.t(cx, "agent.composer.modelPlaceholder");
    let model = selection
        .map(|(_, model, _)| model)
        .filter(|model| !model.is_empty())
        .unwrap_or(&placeholder);
    let short = short_model_name(model);
    let effort = selection.and_then(|(_, _, effort)| effort);
    let streaming = pane.is_streaming();
    let enabled = !streaming && !pane.busy_action && selection.is_some();
    let is_open = enabled && pane.model_open;
    let locked = pane.t(cx, "agent.composer.modelLockedWhileRunning");
    let aria = if let Some(effort) = effort {
        format!(
            "{}, {}: {short} · {}",
            pane.t(cx, "agent.composer.modelPickerLabel"),
            pane.t(cx, "agent.effort.label"),
            effort_label(pane.locale(cx), effort),
        )
    } else {
        format!("{}: {short}", pane.t(cx, "agent.composer.modelPickerLabel"))
    };

    let menu_state = window.use_keyed_state("chat-model-effort-menu", cx, |_, _| {
        ModelMenuState::default()
    });

    if !is_open && menu_state.read(cx).menu.is_some() {
        menu_state.update(cx, |state, _| {
            state.menu = None;
            state._dismiss_sub = None;
        });
    }

    let trigger_mouse_state = menu_state.clone();
    let trigger_click_state = menu_state.clone();
    let trigger = MonoButton::bare("chat-model-effort-trigger")
        .variant(MonoButtonVariant::Subtle)
        .build_base(&theme)
        .track_focus(&pane.model_focus)
        .disabled(!enabled)
        .selected(is_open)
        .aria_expanded(is_open)
        .h(metrics::CONTROL_H_MD)
        .min_w_0()
        .max_w_full()
        .rounded(metrics::RADIUS_MD)
        .bg(if is_open {
            theme.surface_button_hover
        } else {
            gpui_kit::transparent_black()
        })
        .hover(move |style| style.bg(theme.bg_hover))
        .active(move |style| style.bg(theme.bg_sel))
        .px(metrics::SPACE_8)
        .flex_row_dir(cx)
        .items_center()
        .gap_1()
        .text_size(metrics::FONT_SIZE_SM)
        .accessibility_label(aria)
        .when(streaming, move |this| {
            this.tooltip(move |window, cx| Tooltip::new(locked.clone()).build(window, cx))
        })
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            trigger_mouse_state.update(cx, |state, _| {
                state.suppress_next_open = is_open;
            });
            cx.stop_propagation();
        })
        .on_click(cx.listener(move |pane, event: &ClickEvent, window, cx| {
            let suppressed = trigger_click_state
                .update(cx, |state, _| std::mem::take(&mut state.suppress_next_open));
            if !matches!(event, ClickEvent::Keyboard(_)) && suppressed {
                if pane.model_open {
                    pane.dismiss_popovers(window, cx);
                }
                return;
            }
            pane.toggle_model_popover(window, cx);
        }))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(theme.fg)
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .child(short.clone().test_text(short)),
        )
        .when_some(effort, |this, effort| {
            let label = format!(" · {}", effort_label(pane.locale(cx), effort));
            this.child(
                div()
                    .text_color(theme.fg_3)
                    .child(label.clone().test_text(label)),
            )
        })
        .child(
            Icon::new(IconName::ChevronDown)
                .size(metrics::ICON_SIZE_SM)
                .text_color(theme.fg_3),
        );

    let active_menu = selection
        .filter(|_| is_open)
        .map(|sel| ensure_model_menu(pane, sel, &menu_state, window, cx));

    let width = if is_open {
        pane.clamped_popover_width(320.0, 16.0, window, cx)
    } else {
        320.0
    };
    let popover_focus = window
        .use_keyed_state("chat-model-effort-popover-focus", cx, |_, cx| {
            cx.focus_handle().tab_stop(false)
        })
        .read(cx)
        .clone();
    AnchoredPopover::popup_menu("chat-model-effort-popover", trigger, theme)
        .open(is_open)
        .prefer_above(true)
        .align(PopoverAlign::End)
        .max_w(px(width))
        .max_height(PICKER_MAX_HEIGHT)
        .focus_handle(popover_focus)
        .trap_tab(true)
        .close_on_escape(true)
        .on_close({
            let pane_for_close = cx.entity();
            let state_for_close = menu_state.clone();
            move |window, cx| {
                state_for_close.update(cx, |state, _| {
                    state.menu = None;
                    state._dismiss_sub = None;
                });
                pane_for_close.update(cx, |pane, cx| {
                    pane.dismiss_popovers(window, cx);
                });
            }
        })
        .when_some(active_menu, |this, menu| {
            let state_for_cancel = menu_state.clone();
            this.child(
                div()
                    .w_full()
                    .min_w_0()
                    .capture_action(cx.listener(move |pane, _: &Cancel, window, cx| {
                        state_for_cancel.update(cx, |state, _| {
                            state.menu = None;
                            state._dismiss_sub = None;
                        });
                        pane.dismiss_popovers(window, cx);
                        cx.stop_propagation();
                    }))
                    .child(menu)
                    .focus_trap("chat-model-effort-trap", &pane.model_menu_focus),
            )
        })
        .into_any_element()
}

fn ensure_model_menu(
    pane: &ChatView,
    (active_provider, active_model, selected_effort): (
        &ProviderSummary,
        &str,
        Option<ReasoningEffort>,
    ),
    menu_state: &Entity<ModelMenuState>,
    window: &mut gpui_kit::Window,
    cx: &mut Context<ChatView>,
) -> Entity<PopupMenu> {
    if let Some(existing) = menu_state.read(cx).menu.clone() {
        return existing;
    }

    let pane_entity = cx.entity();
    let theme = pane.theme(cx);
    let locale = pane.locale(cx);
    let width = pane.clamped_popover_width(320.0, 16.0, window, cx);
    let min_width = width.min(200.0);
    let max_h = (window.viewport_size().height * 0.55).clamp(PICKER_MIN_HEIGHT, PICKER_MAX_HEIGHT);
    let providers = pane.enabled_providers();
    let effort_section_label = pane.t(cx, "agent.effort.label");
    let settings_label = pane.t(cx, "agent.composer.modelOpenSettings");
    let trigger_focus = pane.model_focus.clone();
    let active_provider_id = active_provider.id;
    let active_provider_kind = active_provider.kind;
    let active_model_name = active_model.to_owned();

    let menu = PopupMenu::build(window, cx, move |mut menu, window, cx| {
        menu = menu
            .action_context(trigger_focus.clone())
            .min_w(px(min_width))
            .max_w(px(width))
            .max_h(max_h)
            .scrollable(true);

        for (provider_idx, provider) in providers.iter().enumerate() {
            let provider_id = provider.id;
            let kind = provider.kind;
            if provider_idx > 0 {
                menu = menu.separator();
            }
            menu = menu.item(mono_popup_menu_header(
                format!("chat-model-provider-header-{provider_id}"),
                provider.name.clone(),
                theme,
            ));

            for model in provider_models(provider) {
                let is_active_model =
                    active_provider_id == provider_id && active_model_name == model;
                let supported = resolve_supported_reasoning_efforts(kind, &model);

                if supported.is_empty() {
                    let item_id = format!("chat-model-item-{provider_id}-{model}");
                    let model_for_click = model.clone();
                    let pane_for_click = pane_entity.clone();
                    menu = menu.item(
                        MonoPopupMenuItem::new(item_id, model.clone(), theme)
                            .subtitle(provider.name.clone())
                            .checked(is_active_model)
                            .on_click(move |_, _, cx| {
                                pane_for_click.update(cx, |pane, cx| {
                                    pane.choose_model_with_effort(
                                        provider_id,
                                        kind,
                                        model_for_click.clone(),
                                        None,
                                        cx,
                                    );
                                });
                            }),
                    );
                } else {
                    let supported_efforts = supported.to_vec();
                    let effort_heading = effort_section_label.clone();
                    let model_for_sub = model.clone();
                    let pane_for_sub = pane_entity.clone();
                    let submenu_max_h = max_h;
                    menu = menu.submenu_with_icon(
                        is_active_model.then(|| Icon::new(IconName::Check)),
                        model.clone(),
                        window,
                        cx,
                        move |mut sub, _, _| {
                            sub = sub
                                .min_w(SUBMENU_MIN_W)
                                .max_w(SUBMENU_MAX_W)
                                .max_h(submenu_max_h)
                                .scrollable(true)
                                .item(mono_popup_menu_header(
                                    format!(
                                        "chat-model-effort-header-{provider_id}-{model_for_sub}"
                                    ),
                                    effort_heading.clone(),
                                    theme,
                                ));

                            for effort in &supported_efforts {
                                let effort = *effort;
                                let is_selected_effort =
                                    is_active_model && selected_effort == Some(effort);
                                let item_id = format!(
                                    "chat-model-effort-item-{provider_id}-{model_for_sub}-{}",
                                    effort.as_str()
                                );
                                let label = effort_label(locale, effort);
                                let desc = effort_description(locale, effort);
                                let model_for_click = model_for_sub.clone();
                                let pane_for_click = pane_for_sub.clone();
                                sub = sub.item(
                                    MonoPopupMenuItem::new(item_id, label, theme)
                                        .subtitle(desc)
                                        .checked(is_selected_effort)
                                        .on_click(move |_, _, cx| {
                                            pane_for_click.update(cx, |pane, cx| {
                                                pane.choose_model_with_effort(
                                                    provider_id,
                                                    kind,
                                                    model_for_click.clone(),
                                                    Some(effort),
                                                    cx,
                                                );
                                            });
                                        }),
                                );
                            }
                            sub
                        },
                    );
                }
            }
        }

        if let Some(effort) = selected_effort {
            let supported =
                resolve_supported_reasoning_efforts(active_provider_kind, &active_model_name)
                    .to_vec();
            let model = active_model_name.clone();
            let pane_for_effort = pane_entity.clone();
            let heading = effort_section_label.clone();
            menu = menu.separator().submenu_with_icon(
                None,
                format!("{} · {}", heading, effort_label(locale, effort)),
                window,
                cx,
                move |mut sub, _, _| {
                    sub = sub
                        .min_w(SUBMENU_MIN_W)
                        .max_w(SUBMENU_MAX_W)
                        .max_h(max_h)
                        .scrollable(true)
                        .item(mono_popup_menu_header(
                            "chat-active-effort-header",
                            heading.clone(),
                            theme,
                        ));
                    for option in &supported {
                        let option = *option;
                        let model = model.clone();
                        let pane = pane_for_effort.clone();
                        sub = sub.item(
                            MonoPopupMenuItem::new(
                                format!("chat-active-effort-item-{}", option.as_str()),
                                effort_label(locale, option),
                                theme,
                            )
                            .subtitle(effort_description(locale, option))
                            .checked(option == effort)
                            .on_click(move |_, _, cx| {
                                pane.update(cx, |pane, cx| {
                                    pane.choose_model_with_effort(
                                        active_provider_id,
                                        active_provider_kind,
                                        model.clone(),
                                        Some(option),
                                        cx,
                                    );
                                })
                            }),
                        );
                    }
                    sub
                },
            );
        }
        menu = menu.separator();
        let pane_for_settings = pane_entity.clone();
        menu.item(
            MonoPopupMenuItem::new("chat-model-open-settings", settings_label, theme)
                .icon(IconName::SlidersHorizontal)
                .on_click(move |_, _, cx| {
                    pane_for_settings.update(cx, |pane, cx| {
                        pane.open_settings_tab("providers", cx);
                    });
                }),
        )
    });

    menu.focus_handle(cx).focus(window, cx);

    let state_weak = menu_state.downgrade();
    let sub = cx.subscribe(&menu, move |pane, _, _: &DismissEvent, cx| {
        _ = state_weak.update(cx, |state, _| {
            state.menu = None;
            state._dismiss_sub = None;
        });
        pane.model_open = false;
        cx.notify();
    });

    menu_state.update(cx, |state, _| {
        state.menu = Some(menu.clone());
        state._dismiss_sub = Some(sub);
    });

    menu
}

pub(crate) fn provider_models(provider: &ProviderSummary) -> Vec<String> {
    let mut models = Vec::new();
    if !provider.default_model.trim().is_empty() {
        models.push(provider.default_model.clone());
    }
    for model in &provider.visible_models {
        if !model.trim().is_empty() && !models.iter().any(|existing| existing == model) {
            models.push(model.clone());
        }
    }
    models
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
