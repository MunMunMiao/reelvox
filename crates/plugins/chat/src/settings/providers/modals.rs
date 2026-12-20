//! Modals for Providers settings: clean 2-field Add Provider modal and Model Add/Edit modal.

use super::*;

const MODAL_WIDTH: gpui_kit::Pixels = px(480.);
const MODAL_MAX_H: gpui_kit::Pixels = px(540.);
const ADD_KIND_TRIGGER_W: gpui_kit::Pixels = px(440.);

const MANUAL_MODEL_EFFORTS: [ReasoningEffort; 5] = [
    ReasoningEffort::Off,
    ReasoningEffort::Low,
    ReasoningEffort::Medium,
    ReasoningEffort::High,
    ReasoningEffort::Max,
];

const DEFAULT_REASONING_EFFORTS: [ReasoningEffort; 3] = [
    ReasoningEffort::Low,
    ReasoningEffort::Medium,
    ReasoningEffort::High,
];

pub(in crate::settings) fn render_add_provider_modal(
    view: &mut ProvidersPage,
    theme: &MonoTheme,
    cx: &mut Context<ProvidersPage>,
) -> AnyElement {
    let locale = view.host.services().locale(cx);
    let text = |key: &str| rv_i18n::t(locale, key).to_owned();
    let title = text("providers.form.addTitle");
    let kind = view.providers.kind;
    let error = view.providers.error.clone();
    let name_input = view.providers.add_name.clone();
    let saving = view.providers.saving;
    let state = view.host.clone();
    let save_state = state.clone();
    let enter_state = state;
    let entity = cx.entity();
    let close_entity = entity.clone();

    let kind_options = vec![
        SelectOption::new(
            "provider-kind-anthropic",
            kind_label(ProviderKind::Anthropic, locale),
            ProviderKind::Anthropic,
            kind == ProviderKind::Anthropic,
        ),
        SelectOption::new(
            "provider-kind-openai",
            kind_label(ProviderKind::Openai, locale),
            ProviderKind::Openai,
            kind == ProviderKind::Openai,
        ),
        SelectOption::new(
            "provider-kind-google",
            kind_label(ProviderKind::Google, locale),
            ProviderKind::Google,
            kind == ProviderKind::Google,
        ),
    ];

    let kind_select = MonoDropdownSelect::new(
        "provider-kind-options",
        kind_label(kind, locale),
        kind_options,
        *theme,
    )
    .size(ControlSize::Default)
    .trigger_width(ADD_KIND_TRIGGER_W)
    .min_menu_width(ADD_KIND_TRIGGER_W)
    .aria_label(text("providers.protocol.label"))
    .disabled(saving)
    .on_select(move |next_kind, _, cx| {
        entity.update(cx, |this, cx| {
            this.providers.kind = next_kind;
            this.providers.add_errors[1] = None;
            this.providers.placeholders_for = None;
            cx.notify();
        });
    });

    let body = div()
        .id("provider-add-form")
        .test_support()
        .role(Role::Form)
        .aria_label(title.clone())
        .capture_action(cx.listener(move |this, action: &Enter, window, cx| {
            if this.submit_on_enter(action, window, cx) {
                save_provider(this, &enter_state, window, cx);
                cx.stop_propagation();
            }
        }))
        .flex()
        .flex_col()
        .gap(metrics::SPACE_12)
        .child(labeled_input_required(
            "provider-add-name",
            text("providers.field.name"),
            &name_input,
            false,
            true,
            Some(("provider-add-name-error", &view.providers.add_errors[0])),
            theme,
        ))
        .child(
            FormField::new(text("providers.protocol.label"), *theme)
                .id("provider-add-kind-field")
                .required(true)
                .control(kind_select),
        )
        .children(error.map(|err| err_banner("provider-add-error", err, theme)));

    let name_empty = input_text(&name_input, cx).trim().is_empty();
    let footer = ModalFooter::new()
        .child(
            MonoButton::new("provider-add-cancel", text("providers.cancel"))
                .variant(MonoButtonVariant::Ghost)
                .build(theme, cx)
                .on_click(cx.listener(|this, _, window, cx| close_add_modal(this, window, cx))),
        )
        .child(
            MonoButton::new(
                "provider-add-save",
                text(if saving {
                    "providers.form.saving"
                } else {
                    "providers.form.save"
                }),
            )
            .variant(MonoButtonVariant::Primary)
            .build(theme, cx)
            .disabled(saving || name_empty)
            .on_click(cx.listener(move |this, _, window, cx| {
                save_provider(this, &save_state, window, cx);
            })),
        );

    let initial_focus = name_input.read(cx).focus_handle(cx);
    ModalDialog::new("provider-add-modal", *theme)
        .open(true)
        .stacked(true)
        .width(MODAL_WIDTH)
        .max_width(gpui_kit::relative(1.0))
        .max_height(MODAL_MAX_H)
        .focus_handle(view.providers.add_modal_focus.clone())
        .initial_focus(initial_focus)
        .accessibility_label(title.clone())
        .header(ModalHeader::new(title, *theme))
        .footer(footer)
        .on_close(move |window, cx| {
            close_entity.update(cx, |this, cx| close_add_modal(this, window, cx));
        })
        .child(body)
        .into_any_element()
}

pub(in crate::settings) fn render_manual_model_modal(
    view: &mut ProvidersPage,
    theme: &MonoTheme,
    cx: &mut Context<ProvidersPage>,
) -> AnyElement {
    let locale = view.host.services().locale(cx);
    let text = |key: &str| rv_i18n::t(locale, key).to_owned();
    let is_edit = view.providers.manual_original_id.is_some();
    let title = text(if is_edit {
        "providers.models.editTitle"
    } else {
        "providers.models.addManual"
    });
    let saving = view.providers.saving;
    let model_id_input = view.providers.manual_model_id.clone();
    let display_name_input = view.providers.manual_display_name.clone();
    let selected_efforts = view.providers.manual_efforts.clone();
    let reasoning_enabled = view.providers.manual_reasoning_enabled || !selected_efforts.is_empty();
    let manual_error = view.providers.manual_error.clone();
    let close_entity = cx.entity();

    let mut efforts_row = div()
        .id("provider-manual-efforts-group")
        .test_support()
        .flex_row_dir(cx)
        .flex_wrap()
        .items_center()
        .gap(metrics::SPACE_6);

    for effort in MANUAL_MODEL_EFFORTS {
        let checked = selected_efforts.contains(&effort);
        let label = crate::message_parts::effort_label(locale, effort);
        efforts_row = efforts_row.child(
            MonoToggleChip::new(format!("provider-manual-effort-{}", effort.as_str()), label)
                .theme(*theme)
                .size(ControlSize::Compact)
                .selected(checked)
                .disabled(saving || !reasoning_enabled)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.providers.manual_reasoning_enabled = true;
                    if let Some(pos) = this
                        .providers
                        .manual_efforts
                        .iter()
                        .position(|&e| e == effort)
                    {
                        this.providers.manual_efforts.remove(pos);
                    } else {
                        this.providers.manual_efforts.push(effort);
                    }
                    cx.notify();
                })),
        );
    }

    let is_auto = view.providers.manual_is_auto;
    let reasoning_section = div()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .flex_row_dir(cx)
                .items_center()
                .justify_between()
                .gap(metrics::SPACE_8)
                .child(FieldLabel::new(text("agent.effort.label"), *theme))
                .child(
                    MonoSwitch::new("provider-manual-reasoning-toggle", *theme)
                        .checked(reasoning_enabled)
                        .disabled(saving)
                        .accessibility_label(text("agent.effort.label"))
                        .on_click(cx.listener(|this, checked, _, cx| {
                            this.providers.manual_reasoning_enabled = *checked;
                            if *checked {
                                if this.providers.manual_efforts.is_empty() {
                                    this.providers.manual_efforts =
                                        DEFAULT_REASONING_EFFORTS.to_vec();
                                }
                            } else {
                                this.providers.manual_efforts.clear();
                            }
                            cx.notify();
                        })),
                ),
        )
        .child(efforts_row);

    let body = div()
        .id("provider-manual-model-form")
        .test_support()
        .role(Role::Form)
        .aria_label(title.clone())
        .capture_action(cx.listener(|this, action: &Enter, window, cx| {
            if this.submit_on_enter(action, window, cx) {
                save_manual_model(this, window, cx);
                cx.stop_propagation();
            }
        }))
        .flex()
        .flex_col()
        .gap(metrics::SPACE_12)
        .child(
            FormField::new(text("providers.models.modelId"), *theme)
                .id("provider-manual-model-id-field")
                .required(!is_auto)
                .control(
                    MonoInput::new(&model_id_input, *theme)
                        .size(ControlSize::Default)
                        .id("provider-manual-model-id")
                        .disabled(is_auto)
                        .aria_label(text("providers.models.modelId")),
                ),
        )
        .child(labeled_input(
            "provider-manual-model-display-name",
            text("providers.field.displayName"),
            &display_name_input,
            false,
            None,
            theme,
        ))
        .child(reasoning_section)
        .children(manual_error.map(|err| err_banner("provider-manual-model-error", err, theme)));

    let footer = ModalFooter::new()
        .child(
            MonoButton::new("provider-manual-model-cancel", text("providers.cancel"))
                .variant(MonoButtonVariant::Ghost)
                .build(theme, cx)
                .on_click(
                    cx.listener(|this, _, window, cx| close_manual_model_modal(this, window, cx)),
                ),
        )
        .child(
            MonoButton::new(
                "provider-manual-model-save",
                text(if saving {
                    "providers.form.saving"
                } else if is_edit {
                    "providers.edit.save"
                } else {
                    "providers.models.addAction"
                }),
            )
            .variant(MonoButtonVariant::Primary)
            .build(theme, cx)
            .disabled(saving)
            .on_click(cx.listener(|this, _, window, cx| save_manual_model(this, window, cx))),
        );

    let initial_focus = if is_auto {
        display_name_input.read(cx).focus_handle(cx)
    } else {
        model_id_input.read(cx).focus_handle(cx)
    };
    ModalDialog::new("provider-manual-model-modal", *theme)
        .open(true)
        .stacked(true)
        .width(MODAL_WIDTH)
        .max_width(gpui_kit::relative(1.0))
        .max_height(MODAL_MAX_H)
        .focus_handle(view.providers.model_modal_focus.clone())
        .initial_focus(initial_focus)
        .accessibility_label(title.clone())
        .header(ModalHeader::new(title, *theme))
        .footer(footer)
        .on_close(move |window, cx| {
            close_entity.update(cx, |this, cx| close_manual_model_modal(this, window, cx));
        })
        .child(body)
        .into_any_element()
}
