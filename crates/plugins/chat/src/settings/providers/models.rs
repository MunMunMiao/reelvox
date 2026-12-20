//! Level-4 Provider `模型列表` tab: auto-fetch, manual add/edit/delete, search, and clean flat rows.

use super::*;

pub(super) fn render_models_tab(
    view: &mut ProvidersPage,
    provider: &ProviderSummary,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<ProvidersPage>,
) -> AnyElement {
    let provider_id = provider.id;
    let busy = view.providers.busy();
    let fetching = view.providers.probe_for(provider_id) == Some(ProviderProbe::FetchModels);
    let error = view.providers.error.clone();
    let fetched_empty = view.providers.fetched_empty;
    let query = view
        .providers
        .model_filter
        .read(cx)
        .value()
        .trim()
        .to_lowercase();

    let filtered: Vec<ProviderModelEntry> = provider
        .models
        .iter()
        .filter(|entry| {
            query.is_empty()
                || entry.id.to_lowercase().contains(&query)
                || entry
                    .display_name
                    .as_deref()
                    .is_some_and(|dn| dn.to_lowercase().contains(&query))
        })
        .cloned()
        .collect();

    let fetch_label = if fetching {
        text("providers.form.models.fetching")
    } else {
        text("providers.models.autoFetch")
    };
    let add_manual_label = text("providers.models.addManual");
    let search_input = view.providers.model_filter.clone();

    let mut content = div()
        .id("provider-models-tab")
        .test_support()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_12);

    content = content.child(
        div()
            .flex_row_dir(cx)
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_8)
            .child(
                div()
                    .flex_row_dir(cx)
                    .flex_wrap()
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(
                        MonoButton::new("provider-fetch-models-btn", fetch_label)
                            .variant(MonoButtonVariant::Secondary)
                            .icon(IconName::RefreshCw)
                            .build(theme, cx)
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                auto_fetch_models(this, provider_id, cx);
                            })),
                    )
                    .child(
                        MonoButton::new("provider-add-manual-model-btn", add_manual_label)
                            .variant(MonoButtonVariant::Primary)
                            .build(theme, cx)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                open_manual_model_modal(this, None, window, cx);
                            })),
                    ),
            )
            .child(
                div().flex_1().min_w(px(0.)).child(
                    MonoInput::new(&search_input, *theme)
                        .size(ControlSize::Default)
                        .prefix(
                            Icon::new(IconName::Search)
                                .size(metrics::ICON_SIZE_SM)
                                .text_color(theme.fg_3),
                        )
                        .id("provider-model-search")
                        .aria_label(text("providers.models.searchPlaceholder")),
                ),
            ),
    );

    if let Some(error) = error {
        content = content.child(err_banner("provider-models-error", error, theme));
    }

    if fetched_empty {
        content = content.child(
            AlertBanner::new(
                "provider-models-fetched-empty",
                AlertTone::Info,
                text("providers.form.models.empty"),
                "",
                *theme,
            )
            .compact()
            .into_any_element(),
        );
    }

    if filtered.is_empty() {
        content = content.child(settings_empty_state(
            "provider-models-empty",
            IconName::Cpu,
            text("providers.models.empty"),
            "",
            EmptyDensity::Compact,
            *theme,
        ));
        return content.into_any_element();
    }

    let mut list = CollectionCard::new("provider-models-list", *theme).inset_x(metrics::SPACE_0);

    for entry in filtered {
        let model_id = entry.id.clone();
        let slug = entity_id_suffix(&model_id);
        let title = entry.effective_label().to_owned();
        let has_distinct_display = title != model_id;
        let is_manual = entry.source == ModelSource::Manual;
        let entry_for_toggle = entry.clone();
        let entry_for_edit = entry.clone();
        let id_for_delete = model_id.clone();

        let edit_btn = MonoButton::icon_only(
            format!("provider-model-edit-{slug}"),
            IconName::Pencil,
            text("providers.edit"),
        )
        .variant(MonoButtonVariant::Ghost)
        .size(ControlSize::Compact)
        .build(theme, cx)
        .disabled(busy)
        .on_click(cx.listener(move |this, _, window, cx| {
            open_manual_model_modal(this, Some(&entry_for_edit), window, cx);
        }));

        let toggle = MonoSwitch::new(
            SharedString::from(format!("provider-model-toggle-{slug}")),
            *theme,
        )
        .checked(entry.enabled)
        .disabled(busy)
        .accessibility_label(format!(
            "{} {}",
            text("providers.models.visibleToggle"),
            model_id
        ))
        .on_click(cx.listener(move |this, checked, _, cx| {
            toggle_model_enabled(this, provider_id, &entry_for_toggle, *checked, cx);
        }));

        // Strictly ZERO thinking-level badges, duplicate model IDs, or source-badge clutter.
        let mut row = EntityListRow::new(format!("provider-model-row-{slug}"), title, *theme)
            .show_chevron(false)
            .trailing(edit_btn);
        if has_distinct_display {
            row = row.subtitle(model_id);
        }
        if is_manual {
            let delete_btn = MonoButton::icon_only(
                format!("provider-model-delete-{slug}"),
                IconName::Trash,
                text("providers.delete"),
            )
            .variant(MonoButtonVariant::DangerGhost)
            .size(ControlSize::Compact)
            .build(theme, cx)
            .disabled(busy)
            .on_click(cx.listener(move |this, _, _, cx| {
                delete_manual_model(this, provider_id, id_for_delete.clone(), cx);
            }));
            row = row.trailing(delete_btn);
        }
        row = row.trailing(toggle);
        list = list.row(row);
    }

    content.child(list).into_any_element()
}
