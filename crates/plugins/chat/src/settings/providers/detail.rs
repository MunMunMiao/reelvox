//! Provider detail card, edit form, model catalog, and reasoning controls.
use rv_ui_kit::components::MonoSwitch;
use rv_ui_kit::components::{FieldLabel, InlineConfirm, MonoButton, SectionHeader};
use rv_ui_kit::components::{MonoInput, MonoInputSize};

use super::reasoning::reasoning_section;
use super::*;
use rv_ui_kit::theme::metrics;

pub(super) fn provider_detail(
    view: &mut ProvidersPage,
    provider: &ProviderSummary,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    state: &PluginHost,
    cx: &mut Context<ProvidersPage>,
) -> AnyElement {
    let id = provider.id;
    let editing = view.providers.editing;
    let test_message = view.providers.test_message.clone();
    let error = view.providers.error.clone();
    let busy = view.providers.busy();
    let test_busy = view.providers.probe_for(id) == Some(ProviderProbe::TestConnection);
    let mut body: Vec<AnyElement> = Vec::new();
    body.push(
        div()
            .flex_row_dir(cx)
            .flex_wrap()
            .gap_1()
            .child(
                MonoButton::new(
                    "provider-test-btn",
                    text(if test_busy {
                        "providers.test.running"
                    } else {
                        "providers.test.action"
                    }),
                )
                .build(theme, cx)
                .disabled(busy)
                .on_click(
                    cx.listener(move |this, _event, _window, cx| test_connection(this, id, cx)),
                ),
            )
            .child(
                MonoButton::new(
                    "provider-set-default-btn",
                    text("providers.default.setAction"),
                )
                .variant(MonoButtonVariant::Ghost)
                .build(theme, cx)
                .disabled(busy || provider.is_default || !provider.enabled)
                .on_click(cx.listener(move |view, _event, _window, cx| {
                    if view.providers.busy() {
                        return;
                    }
                    let app = view.host.services().app(cx);
                    run_action(
                        view,
                        move || app.providers_set_default(&IdParams { id }),
                        cx,
                    );
                })),
            )
            .child(
                MonoButton::new("provider-edit-btn", text("providers.edit"))
                    .variant(MonoButtonVariant::Ghost)
                    .build(theme, cx)
                    .accessibility_label(format!("{} {}", text("providers.edit"), provider.name))
                    .disabled(busy)
                    .aria_expanded(editing)
                    .on_click(cx.listener(move |this, _event, window, cx| {
                        begin_edit(this, id, window, cx);
                    })),
            )
            .into_any_element(),
    );
    match if test_busy {
        Some(Ok(text("providers.test.running")))
    } else {
        test_message
    } {
        Some(Ok(message)) => body.push(
            AlertBanner::new(
                "provider-test-result",
                if test_busy {
                    AlertTone::Info
                } else {
                    AlertTone::Ok
                },
                message,
                "",
                *theme,
            )
            .compact()
            .into_any_element(),
        ),
        Some(Err(error)) => body.push(
            AlertBanner::new("provider-test-result", AlertTone::Err, error, "", *theme)
                .compact()
                .into_any_element(),
        ),
        None => {}
    }
    if let Some(error) = error {
        body.push(
            AlertBanner::new("provider-detail-error", AlertTone::Err, error, "", *theme)
                .compact()
                .into_any_element(),
        );
    }
    if editing {
        body.push(edit_form(view, provider, theme, text, state, cx));
    }
    body.push(key_section(view, provider, theme, text, state, cx));
    body.push(models_section(view, provider, theme, text, cx));
    body.push(reasoning_section(provider, theme, text, cx));
    body.push(delete_section(view, provider, theme, text, cx));
    let content = div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w_full()
        .gap_3()
        .p(metrics::SPACE_24)
        .child(
            div()
                .text_size(metrics::FONT_SIZE_2XL)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg)
                .child(provider.name.clone()),
        )
        .child(
            div()
                .flex_row_dir(cx)
                .justify_between()
                .items_center()
                .gap_2()
                .child(provider_badges(
                    "provider-detail",
                    provider,
                    theme,
                    state.services().locale(cx),
                    cx,
                ))
                .child(enabled_switch(
                    format!("provider-detail-enabled-{id}"),
                    provider,
                    busy,
                    text,
                    theme,
                    cx,
                )),
        )
        .children(effective_endpoint(provider).map(|endpoint| {
            let endpoint = endpoint.to_owned();
            div()
                .id("provider-effective-base-url")
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg_3)
                .aria_label(endpoint.clone())
                .child(endpoint)
                .test_support()
        }))
        .child(div().h(px(1.)).bg(theme.border))
        .children(body);
    div()
        .id(SharedString::from(format!("provider-detail-{id}")))
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .overflow_y_scroll()
        .track_scroll(&view.providers.detail_scroll)
        .child(content)
        .test_support()
        .into_any_element()
}

fn delete_section(
    view: &ProvidersPage,
    provider: &ProviderSummary,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<ProvidersPage>,
) -> AnyElement {
    let id = provider.id;
    let busy = view.providers.busy();
    let armed = view.providers.delete_armed;
    let action = text("providers.delete.action");
    let description = text("providers.delete.body");
    let confirm = InlineConfirm::new(
        "provider-delete-btn",
        description.clone(),
        &view.providers.delete_focus,
        *theme,
    )
    .armed(armed)
    .disabled(busy)
    .trigger(action.clone(), None)
    .confirm_button(
        "provider-delete-confirm",
        action,
        Some(format!("{} {}", text("providers.delete"), provider.name).into()),
    )
    .cancel_button("provider-delete-cancel", text("providers.cancel"))
    .on_arm(cx.listener(|this, _event, _window, cx| {
        if !this.providers.busy() {
            this.providers.delete_armed = true;
            this.providers.detail_scroll.scroll_to_bottom();
            cx.notify();
        }
    }))
    .on_confirm(cx.listener(move |this, _event, window, cx| delete_provider(this, id, window, cx)))
    .on_cancel(cx.listener(|this, _event, _window, cx| {
        this.providers.delete_armed = false;
        cx.notify();
    }));
    div()
        .id("provider-delete-section")
        .test_support()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap_1()
        .child(div().mx(-metrics::SPACE_24).child(SectionHeader::new(
            "provider-delete-title",
            text("providers.delete.title"),
            *theme,
        )))
        .child(
            div()
                .flex_row_dir(cx)
                .items_center()
                .gap_3()
                .when(!armed, |row| {
                    row.child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg_2)
                            .child(description.clone().test_text(description)),
                    )
                })
                .child(div().flex_shrink_0().child(confirm)),
        )
        .into_any_element()
}

fn begin_edit(
    view: &mut ProvidersPage,
    id: i64,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    let Some(provider) = provider_by_id(&view.providers.items, id).cloned() else {
        return;
    };
    view.providers.editing = !view.providers.editing;
    view.providers.error = None;
    if view.providers.editing {
        view.providers.kind = provider.kind;
        view.providers.dialect = stored_dialect(&provider);
        view.providers.allow_insecure = allow_flag(&provider);
        view.providers.edit_visible = provider.visible_models.clone();
        set_text(&view.providers.edit_name, &provider.name, window, cx);
        set_text(&view.providers.edit_url, &provider.base_url, window, cx);
        set_text(
            &view.providers.edit_model,
            &provider.default_model,
            window,
            cx,
        );
        set_text(&view.providers.custom_model, "", window, cx);
    }
    cx.notify();
}

fn edit_form(
    view: &mut ProvidersPage,
    provider: &ProviderSummary,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    state: &PluginHost,
    cx: &mut Context<ProvidersPage>,
) -> AnyElement {
    let id = provider.id;
    let kind = provider.kind;
    let dialect = view.providers.dialect;
    let allow = view.providers.allow_insecure;
    let name = view.providers.edit_name.clone();
    let url = view.providers.edit_url.clone();
    let model = view.providers.edit_model.clone();
    let custom = view.providers.custom_model.clone();
    let visible = view.providers.edit_visible.clone();
    let state = state.clone();
    let save_state = state.clone();
    let mut suggestions = visible.clone();
    for model in view
        .providers
        .discovered
        .iter()
        .map(String::as_str)
        .chain(model_suggestions(kind).iter().copied())
    {
        if !suggestions.iter().any(|value| value == model) {
            suggestions.push(model.to_owned());
        }
    }
    div()
        .id("provider-edit-form")
        .role(Role::Form)
        .aria_label(text("providers.edit"))
        .capture_action(cx.listener(move |this, action: &Enter, window, cx| {
            if this.submit_on_enter(action, window, cx) {
                if this
                    .providers
                    .custom_model
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                {
                    add_custom_model(this, window, cx);
                } else {
                    save_edit(this, &save_state, id, kind, cx);
                }
                cx.stop_propagation();
            }
        }))
        .flex()
        .flex_col()
        .gap_2()
        .child(FieldLabel::new(text("providers.form.name.label"), *theme))
        .child(
            MonoInput::new(&name, *theme)
                .size(MonoInputSize::Lg)
                .id("provider-edit-name")
                .aria_label(text("providers.form.name.label")),
        )
        .child(FieldLabel::new(
            text("providers.form.baseUrl.label"),
            *theme,
        ))
        .child(
            MonoInput::new(&url, *theme)
                .size(MonoInputSize::Lg)
                .id("provider-edit-url")
                .aria_label(text("providers.form.baseUrl.label")),
        )
        .child(FieldLabel::new(text("providers.form.model.label"), *theme))
        .child(
            MonoInput::new(&model, *theme)
                .size(MonoInputSize::Lg)
                .id("provider-edit-model")
                .aria_label(text("providers.form.model.label")),
        )
        .child(suggestion_chips(suggestions, model.clone(), theme, cx))
        .when(supports_api_dialect(kind), |this| {
            this.child(dialect_chips(dialect, text, theme, cx))
        })
        .child(
            MonoSwitch::new("provider-edit-insecure", *theme)
                .checked(allow)
                .label(text("providers.form.allowInsecureHttp"))
                .on_click(cx.listener(|this, checked, _window, cx| {
                    this.providers.allow_insecure = *checked;
                    this.providers.error = None;
                    cx.notify();
                })),
        )
        .child(
            div()
                .flex_row_dir(cx)
                .flex_wrap()
                .gap_1()
                .children(visible.iter().enumerate().map(|(index, model_id)| {
                    let model_id = model_id.clone();
                    let remove_label = format!("{} {model_id}", text("providers.delete"));
                    let is_default = text_of(&model, cx) == model_id;
                    let chip = MonoTagChip::new(
                        format!("provider-edit-visible-{index}"),
                        model_id.clone(),
                        *theme,
                    )
                    .mono(true);
                    if is_default {
                        chip.variant(BadgeVariant::Cue)
                    } else {
                        chip.on_close(
                            format!("provider-edit-remove-{index}"),
                            remove_label,
                            cx.listener(move |this, _event, _window, cx| {
                                this.providers.edit_visible.retain(|item| item != &model_id);
                                cx.notify();
                            }),
                        )
                    }
                })),
        )
        .child(
            MonoInput::new(&custom, *theme)
                .size(MonoInputSize::Lg)
                .id("provider-custom-model")
                .aria_label(text("providers.models.addPlaceholder")),
        )
        .child(
            MonoButton::new(
                "provider-custom-model-add",
                text("providers.models.addAction"),
            )
            .variant(MonoButtonVariant::Ghost)
            .build(theme, cx)
            .on_click(cx.listener(|this, _event, window, cx| {
                add_custom_model(this, window, cx);
            })),
        )
        .child(
            div()
                .flex_row_dir(cx)
                .gap_2()
                .child(
                    MonoButton::new("provider-edit-save", text("providers.edit.save"))
                        .variant(MonoButtonVariant::Primary)
                        .build(theme, cx)
                        .disabled(view.providers.busy())
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            save_edit(this, &state, id, kind, cx);
                        })),
                )
                .child(
                    MonoButton::new("provider-edit-cancel", text("providers.cancel"))
                        .variant(MonoButtonVariant::Ghost)
                        .build(theme, cx)
                        .on_click(cx.listener(|this, _event, _window, cx| {
                            this.providers.editing = false;
                            this.providers.error = None;
                            cx.notify();
                        })),
                ),
        )
        .test_support()
        .into_any_element()
}

fn add_custom_model(
    view: &mut ProvidersPage,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    let model = text_of(&view.providers.custom_model, cx).trim().to_owned();
    if !model.is_empty() && !view.providers.edit_visible.contains(&model) {
        view.providers.edit_visible.push(model);
    }
    set_text(&view.providers.custom_model, "", window, cx);
    view.providers.error = None;
    cx.notify();
}

fn key_section(
    view: &mut ProvidersPage,
    provider: &ProviderSummary,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    state: &PluginHost,
    cx: &mut Context<ProvidersPage>,
) -> AnyElement {
    let id = provider.id;
    let has_key = provider.has_api_key;
    let clear_armed = view.providers.clear_key_armed;
    let busy = view.providers.busy();
    let key = view.providers.key.clone();
    let state_clear = state.clone();
    div()
        .id("provider-key-section")
        .capture_action(cx.listener(move |this, action: &Enter, window, cx| {
            if this.submit_on_enter(action, window, cx) {
                save_api_key(this, id, window, cx);
                cx.stop_propagation();
            }
        }))
        .flex()
        .flex_col()
        .gap_1()
        .child(FieldLabel::new(text("providers.form.key.label"), *theme))
        .child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(text("providers.form.key.hintEdit")),
        )
        .child(
            MonoInput::new(&key, *theme)
                .size(MonoInputSize::Lg)
                .id("provider-key-input")
                .aria_label(text("providers.form.key.label"))
                .mask_toggle(),
        )
        .child(
            div()
                .flex_row_dir(cx)
                .flex_wrap()
                .gap_1()
                .child(
                    MonoButton::new("provider-save-key-btn", text("providers.key.saveAction"))
                        .variant(MonoButtonVariant::Primary)
                        .build(theme, cx)
                        .disabled(busy || key.read(cx).value().trim().is_empty())
                        .on_click(cx.listener(move |this, _event, window, cx| {
                            save_api_key(this, id, window, cx);
                        })),
                )
                .when(has_key, |this| {
                    this.child(
                        InlineConfirm::new(
                            "provider-clear-key-btn",
                            rv_i18n::t(state.services().locale(cx), "providers.key.clearPrompt"),
                            &view.providers.clear_key_focus,
                            *theme,
                        )
                        .armed(clear_armed)
                        .disabled(busy)
                        .trigger(text("providers.key.clearInput"), None)
                        .confirm_button(
                            "provider-clear-key-confirm",
                            text("providers.key.clearInput"),
                            None,
                        )
                        .cancel_button("provider-clear-key-cancel", text("providers.cancel"))
                        .on_arm(cx.listener(|this, _event, _window, cx| {
                            this.providers.clear_key_armed = true;
                            cx.notify();
                        }))
                        .on_confirm(cx.listener(move |this, _event, window, cx| {
                            if this.providers.busy() {
                                return;
                            }
                            let app = state_clear.services().app(cx);
                            let generation = this.providers.generation;
                            this.providers.saving = true;
                            crate::settings::blocking_rpc_in(
                                &this.host,
                                window,
                                cx,
                                move || app.providers_clear_api_key(&IdParams { id }),
                                move |this, result, window, cx| {
                                    this.providers.saving = false;
                                    if result.is_ok() {
                                        reload(this, cx);
                                        this.host.services().bump_ai_catalog(cx);
                                    }
                                    if this.providers.generation == generation {
                                        match result {
                                            Ok(_) => {
                                                this.providers.error = None;
                                                this.providers.clear_key_armed = false;
                                                set_text(&this.providers.key, "", window, cx);
                                            }
                                            Err(error) => {
                                                this.providers.error =
                                                    Some(provider_error(this, &error, cx))
                                            }
                                        }
                                    }
                                    cx.notify();
                                },
                            );
                            cx.notify();
                        }))
                        .on_cancel(cx.listener(
                            |this, _event, _window, cx| {
                                this.providers.clear_key_armed = false;
                                cx.notify();
                            },
                        )),
                    )
                }),
        )
        .test_support()
        .into_any_element()
}

fn models_section(
    view: &mut ProvidersPage,
    provider: &ProviderSummary,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<ProvidersPage>,
) -> AnyElement {
    let id = provider.id;
    let filter = text_of(&view.providers.model_filter, cx).to_lowercase();
    let mut models = Vec::new();
    let mut push = |name: &str| {
        if !name.is_empty() && !models.iter().any(|item: &String| item == name) {
            models.push(name.to_owned());
        }
    };
    push(&provider.default_model);
    for model in &provider.visible_models {
        push(model);
    }
    for model in &view.providers.discovered {
        push(model);
    }
    let visible = provider.visible_models.clone();
    let default_model = provider.default_model.clone();
    let busy = view.providers.busy();
    let fetching = view.providers.probe_for(id) == Some(ProviderProbe::FetchModels);
    let fetched_empty = view.providers.fetched_empty;
    let model_filter = view.providers.model_filter.clone();
    div()
        .id("provider-models")
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(metrics::FONT_SIZE_MD)
                .text_color(theme.fg)
                .child(text("providers.models.sectionTitle")),
        )
        .child(
            MonoButton::new(
                "provider-fetch-models-btn",
                if fetching {
                    text("providers.form.models.fetching")
                } else {
                    text("providers.form.models.fetch")
                },
            )
            .build(theme, cx)
            .disabled(busy)
            .on_click(cx.listener(move |this, _event, _window, cx| fetch_models(this, id, cx))),
        )
        .when(fetched_empty, |this| {
            this.child(settings_empty_state(
                "provider-models-empty",
                IconName::Cpu,
                text("providers.form.models.empty"),
                "",
                EmptyDensity::Compact,
                *theme,
            ))
        })
        .child(
            MonoInput::new(&model_filter, *theme)
                .size(MonoInputSize::Lg)
                .id("provider-model-filter")
                .aria_label(text("providers.models.sectionTitle")),
        )
        .children(
            models
                .into_iter()
                .filter(|model| filter.is_empty() || model.to_lowercase().contains(&filter))
                .map(|model| {
                    let shown = visible.iter().any(|item| item == &model) || model == default_model;
                    let starred = model == default_model;
                    let model_for_star = model.clone();
                    let model_for_switch = model.clone();
                    let slug = entity_id_suffix(&model);
                    settings_entity_row(
                        EntityRow {
                            id: format!("provider-model-item-{slug}").into(),
                            title: model.clone().into(),
                            subtitle: "".into(),
                            selected: false,
                            icon: None,
                        },
                        theme,
                        cx,
                        div().when(starred, |this| {
                            this.child(StatusBadge::new(
                                format!("provider-model-default-{slug}"),
                                text("providers.default.badge"),
                                BadgeVariant::Ok,
                                *theme,
                            ))
                        }),
                        div()
                            .flex_row_dir(cx)
                            .items_center()
                            .gap_1()
                            .child(
                                MonoButton::icon_only(
                                    format!("provider-model-star-{slug}"),
                                    if starred {
                                        IconName::StarFill
                                    } else {
                                        IconName::Star
                                    },
                                    format!("{}: {model}", text("providers.models.starDefault")),
                                )
                                .variant(if starred {
                                    MonoButtonVariant::Secondary
                                } else {
                                    MonoButtonVariant::Ghost
                                })
                                .build(theme, cx)
                                .disabled(busy || starred)
                                .on_click(cx.listener(
                                    move |this, _event, _window, cx| {
                                        update_model(
                                            this,
                                            id,
                                            &model_for_star,
                                            ModelAction::Default,
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                MonoSwitch::new(
                                    SharedString::from(format!("provider-model-visible-{slug}")),
                                    *theme,
                                )
                                .checked(shown)
                                .disabled(busy || starred)
                                .accessibility_label(format!(
                                    "{}: {model}",
                                    text("providers.models.visibleToggle")
                                ))
                                .on_click(cx.listener(
                                    move |this, checked, _window, cx| {
                                        update_model(
                                            this,
                                            id,
                                            &model_for_switch,
                                            ModelAction::Visible(*checked),
                                            cx,
                                        );
                                    },
                                )),
                            ),
                        cx.listener(move |this, _event, _window, cx| {
                            if !busy && !starred {
                                update_model(this, id, &model, ModelAction::Default, cx);
                            }
                        }),
                    )
                }),
        )
        .test_support()
        .into_any_element()
}

enum ModelAction {
    Default,
    Visible(bool),
}

fn update_model(
    view: &mut ProvidersPage,
    id: i64,
    model: &str,
    action: ModelAction,
    cx: &mut Context<ProvidersPage>,
) {
    if view.providers.busy() {
        return;
    }
    let items = view.providers.items.clone();
    let Some(provider) = provider_by_id(&items, id) else {
        view.providers.error = Some(provider_error(
            view,
            &RpcErrorPayload::new(RpcErrorCode::NotFound, "", None),
            cx,
        ));
        cx.notify();
        return;
    };
    let mut visible = provider.visible_models.clone();
    let mut update = empty_update(id);
    match action {
        ModelAction::Default => {
            update.default_model = Some(model.to_owned());
            if !visible.iter().any(|item| item == model) {
                visible.push(model.to_owned());
            }
        }
        ModelAction::Visible(true) => {
            if !visible.iter().any(|item| item == model) {
                visible.push(model.to_owned());
            }
        }
        ModelAction::Visible(false) => {
            if provider.default_model == model {
                return;
            }
            visible.retain(|item| item != model);
        }
    }
    update.visible_models = Some(visible);
    update_provider(view, update, cx);
}
