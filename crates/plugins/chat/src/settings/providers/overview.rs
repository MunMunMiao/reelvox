//! Level-4 Provider detail (`DetailPageScaffold` + `UnderlineTabs`) and `接口配置` tab.

use super::*;

pub(super) fn render_provider_detail(
    view: &mut ProvidersPage,
    provider: &ProviderSummary,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<ProvidersPage>,
) -> AnyElement {
    let id = provider.id;
    let tab = view.providers.detail_tab;
    let selected_ix = match tab {
        ProviderDetailTab::Overview => 0,
        ProviderDetailTab::Models => 1,
    };
    let busy = view.providers.busy();
    let testing = view.providers.probe_for(id) == Some(ProviderProbe::TestConnection);
    let delete_armed = view.providers.delete_armed;
    let entity_for_tabs = cx.entity();
    let back_entity = cx.entity();

    let test_label = if testing {
        text("providers.test.running")
    } else {
        text("providers.test.action")
    };

    let test_btn = MonoButton::new("provider-test-btn", test_label)
        .variant(MonoButtonVariant::Secondary)
        .size(ControlSize::Compact)
        .build(theme, cx)
        .disabled(busy)
        .on_click(cx.listener(move |this, _, _, cx| {
            test_connection(this, id, cx);
        }));

    let delete_confirm = InlineConfirm::new(
        "provider-delete-btn",
        text("providers.delete.body"),
        &view.providers.delete_focus,
        *theme,
    )
    .compact()
    .armed(delete_armed)
    .disabled(busy)
    .trigger(
        text("providers.delete"),
        Some(format!("{} {}", text("providers.delete"), provider.name).into()),
    )
    .confirm_button(
        "provider-delete-confirm",
        text("providers.delete.action"),
        Some(format!("{} {}", text("providers.delete.action"), provider.name).into()),
    )
    .cancel_button("provider-delete-cancel", text("providers.cancel"))
    .on_arm(cx.listener(|this, _, _, cx| {
        this.providers.delete_armed = true;
        cx.notify();
    }))
    .on_confirm(cx.listener(move |this, _, window, cx| {
        delete_provider(this, id, window, cx);
    }))
    .on_cancel(cx.listener(|this, _, _, cx| {
        this.providers.delete_armed = false;
        cx.notify();
    }));

    let enabled_switch = MonoSwitch::new(
        SharedString::from(format!("provider-detail-toggle-{id}")),
        *theme,
    )
    .checked(provider.enabled)
    .disabled(busy)
    .accessibility_label(format!(
        "{} {}",
        text("providers.enabled.toggle"),
        provider.name
    ))
    .on_click(cx.listener(move |view, checked, _window, cx| {
        update_provider(
            view,
            UpdateProviderInput {
                enabled: Some(*checked),
                ..empty_update(id)
            },
            cx,
        );
    }));

    let body = match tab {
        ProviderDetailTab::Overview => render_overview_tab(view, provider, theme, text, cx),
        ProviderDetailTab::Models => models::render_models_tab(view, provider, theme, text, cx),
    };

    DetailPageScaffold::new(
        "providers-workbench",
        "providers-detail-back",
        text("providers.back"),
        provider.name.clone(),
        "provider-detail-scroll",
        view.providers.detail_scroll.clone(),
        *theme,
    )
    .on_back(move |_, window, cx| {
        back_entity.update(cx, |this, cx| exit_provider_detail(this, window, cx));
    })
    .header_action(test_btn)
    .header_action(delete_confirm)
    .header_action(enabled_switch)
    .tabs(
        "providers-detail-tabs",
        vec![
            UnderlineTab::new("providers-tab-overview", text("providers.tabs.config")),
            UnderlineTab::new("providers-tab-models", text("providers.tabs.models")),
        ],
        selected_ix,
        move |ix, _, cx| {
            entity_for_tabs.update(cx, |this, cx| {
                this.providers.detail_tab = if ix == 0 {
                    ProviderDetailTab::Overview
                } else {
                    ProviderDetailTab::Models
                };
                cx.notify();
            });
        },
    )
    .body_child(body)
    .into_any_element()
}

fn render_overview_tab(
    view: &mut ProvidersPage,
    provider: &ProviderSummary,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<ProvidersPage>,
) -> AnyElement {
    let id = provider.id;
    let kind = provider.kind;
    let locale = view.host.services().locale(cx);
    let busy = view.providers.busy();
    let error = view.providers.error.clone();
    let test_message = view.providers.test_message.clone();
    let allow_insecure = view.providers.allow_insecure;
    let openai_mode = view.providers.edit_openai_mode;
    let clear_key_armed = view.providers.clear_key_armed;
    let has_typed_key = !input_text(&view.providers.key, cx).trim().is_empty();

    let edit_name = view.providers.edit_name.clone();
    let edit_api_url = view.providers.edit_api_url.clone();
    let edit_models_url = view.providers.edit_models_url.clone();
    let key_input = view.providers.key.clone();
    let state = view.host.clone();
    let save_state = state.clone();

    let mut form = div()
        .id("provider-overview-form")
        .test_support()
        .role(Role::Form)
        .aria_label(provider.name.clone())
        .capture_action(cx.listener(move |this, action: &Enter, window, cx| {
            if this.submit_on_enter(action, window, cx) {
                save_overview(this, &save_state, id, kind, cx);
                cx.stop_propagation();
            }
        }))
        .flex()
        .flex_col()
        .gap(metrics::SPACE_16);

    if let Some(error) = error {
        form = form.child(err_banner("provider-detail-error", error, theme));
    }

    if let Some(msg) = test_message {
        let (tone, content) = match msg {
            Ok(ok) => (AlertTone::Ok, ok),
            Err(err) => (AlertTone::Err, err),
        };
        form = form.child(
            AlertBanner::new("provider-test-result", tone, content, "", *theme)
                .compact()
                .into_any_element(),
        );
    }

    let key_row = div()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .flex_row_dir(cx)
                .items_center()
                .justify_between()
                .gap(metrics::SPACE_8)
                .child(FieldLabel::new(text("providers.form.key.label"), *theme))
                .child(
                    StatusBadge::new(
                        format!("provider-detail-key-badge-{id}"),
                        t(locale, key_badge_key(provider)),
                        if provider.has_api_key {
                            BadgeVariant::Ok
                        } else {
                            BadgeVariant::Warn
                        },
                        *theme,
                    )
                    .dot(true),
                ),
        )
        .child(
            div()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_8)
                .child(
                    div().flex_1().min_w(px(0.)).child(
                        MonoInput::new(&key_input, *theme)
                            .size(ControlSize::Default)
                            .id("provider-key-input")
                            .aria_label(text("providers.form.key.label"))
                            .mask_toggle(),
                    ),
                )
                .child(
                    MonoButton::new("provider-key-save", text("providers.key.saveAction"))
                        .variant(MonoButtonVariant::Secondary)
                        .build(theme, cx)
                        .disabled(busy || !has_typed_key)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            save_api_key(this, id, window, cx);
                        })),
                ),
        )
        .when(provider.has_api_key, |this| {
            let clear_state = state.clone();
            this.child(
                InlineConfirm::new(
                    "provider-key-clear",
                    text("providers.key.clearPrompt"),
                    &view.providers.clear_key_focus,
                    *theme,
                )
                .armed(clear_key_armed)
                .disabled(busy)
                .trigger(text("providers.key.clearInput"), None)
                .confirm_button(
                    "provider-key-clear-confirm",
                    text("providers.key.clearInput"),
                    None,
                )
                .cancel_button("provider-key-clear-cancel", text("providers.cancel"))
                .on_arm(cx.listener(|this, _, _, cx| {
                    this.providers.clear_key_armed = true;
                    cx.notify();
                }))
                .on_confirm(cx.listener(move |this, _, window, cx| {
                    clear_api_key(this, &clear_state, id, window, cx);
                }))
                .on_cancel(cx.listener(|this, _, _, cx| {
                    this.providers.clear_key_armed = false;
                    cx.notify();
                })),
            )
        });

    let config_card = SurfaceCard::subtle(*theme)
        .id("provider-config-card")
        .p(metrics::SPACE_16)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_16)
        .child(
            div()
                .flex_row_dir(cx)
                .items_center()
                .justify_between()
                .gap(metrics::SPACE_8)
                .child(FieldLabel::new(text("providers.protocol.label"), *theme))
                .child(StatusBadge::new(
                    format!("provider-detail-kind-{id}"),
                    kind_label(kind, locale),
                    BadgeVariant::Cue,
                    *theme,
                )),
        )
        .when(kind == ProviderKind::Openai, |this| {
            let entity = cx.entity();
            this.child(
                FormField::new(text("providers.openaiMode.label"), *theme).control(
                    segmented_tabs_control(
                        (
                            "provider-openai-mode-options",
                            text("providers.openaiMode.label"),
                        ),
                        [
                            (
                                "provider-openai-mode-responses",
                                openai_mode_label(OpenaiApiMode::Responses, locale).to_owned(),
                                OpenaiApiMode::Responses,
                            ),
                            (
                                "provider-openai-mode-chat",
                                openai_mode_label(OpenaiApiMode::ChatCompletions, locale)
                                    .to_owned(),
                                OpenaiApiMode::ChatCompletions,
                            ),
                        ],
                        openai_mode,
                        theme,
                        move |mode, cx| {
                            entity.update(cx, |this, cx| {
                                this.providers.edit_openai_mode = mode;
                                cx.notify();
                            });
                        },
                    ),
                ),
            )
        })
        .child(labeled_input_required(
            "provider-edit-name",
            text("providers.field.name"),
            &edit_name,
            false,
            true,
            None,
            theme,
        ))
        .child(key_row)
        .child(labeled_input(
            "provider-edit-api-url",
            text("providers.field.apiUrl"),
            &edit_api_url,
            false,
            None,
            theme,
        ))
        .child(labeled_input(
            "provider-edit-models-url",
            text("providers.field.modelsUrl"),
            &edit_models_url,
            false,
            None,
            theme,
        ))
        .child(
            MonoSwitch::new("provider-edit-allow-insecure", *theme)
                .checked(allow_insecure)
                .disabled(busy)
                .label(text("providers.form.allowInsecureHttp"))
                .on_click(cx.listener(|this, checked, _, cx| {
                    this.providers.allow_insecure = *checked;
                    this.providers.error = None;
                    cx.notify();
                })),
        );

    let save_label = if view.providers.saving {
        text("providers.form.saving")
    } else {
        text("providers.edit.save")
    };
    let save_overview_state = state;

    form = form.child(config_card).child(
        div()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_8)
            .child(
                MonoButton::new("provider-overview-save", save_label)
                    .variant(MonoButtonVariant::Primary)
                    .build(theme, cx)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        save_overview(this, &save_overview_state, id, kind, cx);
                    })),
            ),
    );

    form.into_any_element()
}
