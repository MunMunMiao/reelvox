//! Level-3 collection list for Model Providers (`模型供应商`).

use super::*;

const SEARCH_INPUT_W: gpui_kit::Pixels = px(240.);

pub(super) fn render_provider_list(
    view: &mut ProvidersPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<ProvidersPage>,
) -> AnyElement {
    let locale = view.host.services().locale(cx);
    let query = view.providers.search.read(cx).value().trim().to_lowercase();
    let items: Vec<ProviderSummary> = view
        .providers
        .items
        .iter()
        .filter(|provider| {
            query.is_empty()
                || provider.name.to_lowercase().contains(&query)
                || kind_label(provider.kind, locale)
                    .to_lowercase()
                    .contains(&query)
                || effective_endpoint(provider).to_lowercase().contains(&query)
        })
        .cloned()
        .collect();

    let mut rows: Vec<AnyElement> = Vec::new();
    let search = view.providers.search.clone();
    let search_slot = div().w(SEARCH_INPUT_W).min_w(px(0.)).flex_shrink_1().child(
        MonoInput::new(&search, *theme)
            .size(ControlSize::Default)
            .prefix(
                Icon::new(IconName::Search)
                    .size(metrics::ICON_SIZE_SM)
                    .text_color(theme.fg_3),
            )
            .id("providers-search-input")
            .aria_label(text("providers.search.placeholder")),
    );

    let add_entity = cx.entity();
    rows.push(
        CollectionToolbar::new(
            "providers-toolbar",
            "providers-primary-add",
            text("providers.form.addTitle"),
            *theme,
        )
        .trailing(search_slot)
        .on_add(move |_, window, cx| {
            add_entity.update(cx, |this, cx| {
                begin_add(this, window, cx);
                cx.notify();
            });
        })
        .into_any_element(),
    );

    if let Some(error) = view
        .providers
        .list_error
        .as_ref()
        .or(view.providers.error.as_ref())
    {
        rows.push(
            div()
                .w_full()
                .px(metrics::SPACE_24)
                .pb(metrics::SPACE_12)
                .child(retry_banner(
                    "provider-list-error",
                    text("providers.section"),
                    error.clone(),
                    text("settings.retry"),
                    theme,
                    cx,
                    cx.listener(|view, _, _, cx| {
                        reload(view, cx);
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        );
    }

    if view.providers.loading {
        rows.push(
            LoadingRow::new("providers-loading", text("providers.loading"), *theme)
                .into_any_element(),
        );
    }

    if items.is_empty() && !view.providers.loading {
        rows.push(
            div()
                .w_full()
                .px(metrics::SPACE_24)
                .child(settings_empty_state(
                    "providers-empty",
                    IconName::Server,
                    text("providers.empty.title"),
                    "",
                    EmptyDensity::Compact,
                    *theme,
                ))
                .into_any_element(),
        );
    } else if !items.is_empty() {
        let mut card = CollectionCard::new("providers-collection", *theme);
        for provider in &items {
            let id = provider.id;
            let dot_color = if !provider.enabled {
                theme.fg_3
            } else if provider.has_api_key {
                theme.ok
            } else {
                theme.warn
            };
            let kind_badge = StatusBadge::new(
                format!("provider-kind-{id}"),
                kind_label(provider.kind, locale),
                BadgeVariant::Cue,
                *theme,
            );
            let key_badge = StatusBadge::new(
                format!("provider-key-{id}"),
                t(locale, key_badge_key(provider)),
                if provider.has_api_key {
                    BadgeVariant::Ok
                } else {
                    BadgeVariant::Warn
                },
                *theme,
            )
            .dot(true);
            let busy = view.providers.loading
                || view.providers.saving
                || view.providers.probes.contains_key(&id);
            let switch =
                MonoSwitch::new(SharedString::from(format!("provider-toggle-{id}")), *theme)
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
            let click_entity = cx.entity();
            card = card.row(
                EntityListRow::new(format!("provider-row-{id}"), provider.name.clone(), *theme)
                    .title_badge(kind_badge)
                    .title_indicator(StatusDot::new(
                        SharedString::from(format!("provider-dot-{id}")),
                        dot_color,
                    ))
                    .subtitle(effective_endpoint(provider).to_owned())
                    .trailing(key_badge)
                    .trailing(switch)
                    .on_click(move |_, window, cx| {
                        click_entity.update(cx, |this, cx| {
                            select_provider(this, id, window, cx);
                            cx.notify();
                        });
                    }),
            );
        }
        rows.push(card.into_any_element());
    }

    div()
        .id("providers-workbench")
        .test_support()
        .flex_1()
        .w_full()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .child(full_width_list_shell(
            "providers-list",
            text("providers.list.label"),
            &view.navigation.scroll,
            rows,
        ))
        .into_any_element()
}
