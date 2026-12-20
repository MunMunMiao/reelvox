//! Background RPC operations for the 4-level Providers settings page.

use super::*;
use crate::settings::blocking_rpc;
use rv_plugin_api::tasks::spawn_task;

pub(in crate::settings) fn reload(view: &mut ProvidersPage, cx: &mut Context<ProvidersPage>) {
    let app = view.host.services().app(cx);
    view.providers.list_generation += 1;
    let generation = view.providers.list_generation;
    view.providers.loading = true;
    blocking_rpc(
        &view.host,
        cx,
        false,
        move || app.providers_list(),
        move |view, result, cx| {
            if view.providers.list_generation != generation {
                return;
            }
            view.providers.loading = false;
            match result {
                Ok(items) => {
                    view.providers.items = items;
                    view.providers.list_error = None;
                }
                Err(error) => view.providers.list_error = Some(provider_error(view, &error, cx)),
            }
            cx.notify();
        },
    );
}

pub(in crate::settings) fn validate_add_url(
    view: &mut ProvidersPage,
    cx: &mut Context<ProvidersPage>,
) {
    let locale = view.host.services().locale(cx);
    let url = input_text(&view.providers.add_url, cx);
    view.providers.add_errors[1] = validate_base_url_input(
        view.providers.kind,
        &url,
        view.providers.allow_insecure,
        |key| rv_i18n::t(locale, key).to_owned(),
    );
}

pub(in crate::settings) fn update_provider(
    view: &mut ProvidersPage,
    input: UpdateProviderInput,
    cx: &mut Context<ProvidersPage>,
) {
    if view.providers.busy() || view.providers.probes.contains_key(&input.id) {
        return;
    }
    let app = view.host.services().app(cx);
    run_blocking_mutation(
        view,
        cx,
        None,
        move || app.providers_update(input),
        |_, _| {},
    );
}

fn run_blocking_mutation<T: Send + 'static>(
    view: &mut ProvidersPage,
    cx: &mut Context<ProvidersPage>,
    toast_key: Option<&'static str>,
    work: impl FnOnce() -> Result<T, RpcErrorPayload> + Send + 'static,
    on_ok: impl FnOnce(&mut ProvidersPage, T) + 'static,
) {
    let state = view.host.clone();
    view.providers.saving = true;
    let generation = view.providers.generation;
    blocking_rpc(&view.host, cx, true, work, move |view, result, cx| {
        view.providers.saving = false;
        if result.is_ok() {
            view.host.services().bump_ai_catalog(cx);
            reload(view, cx);
        }
        if view.providers.generation == generation {
            match result {
                Ok(value) => {
                    on_ok(view, value);
                    if let Some(key) = toast_key {
                        let message = state.t(key, cx);
                        state.services().push_toast(message, ToastTone::Ok, cx);
                    }
                }
                Err(error) => view.providers.error = Some(provider_error(view, &error, cx)),
            }
        }
        cx.notify();
    });
    cx.notify();
}

fn run_window_mutation<T: Send + 'static>(
    view: &mut ProvidersPage,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
    toast_key: Option<&'static str>,
    work: impl FnOnce() -> Result<T, RpcErrorPayload> + Send + 'static,
    on_ok: impl FnOnce(&mut ProvidersPage, T, &mut Window, &mut Context<ProvidersPage>) + 'static,
) {
    let state = view.host.clone();
    let generation = view.providers.generation;
    view.providers.saving = true;
    crate::settings::blocking_rpc_in(
        &view.host,
        window,
        cx,
        work,
        move |view, result, window, cx| {
            view.providers.saving = false;
            if view.providers.generation != generation {
                if result.is_ok() {
                    view.host.services().bump_ai_catalog(cx);
                    reload(view, cx);
                }
                cx.notify();
                return;
            }
            match result {
                Ok(value) => {
                    on_ok(view, value, window, cx);
                    reload(view, cx);
                    state.services().bump_ai_catalog(cx);
                    if let Some(key) = toast_key {
                        let message = state.t(key, cx);
                        state.services().push_toast(message, ToastTone::Ok, cx);
                    }
                }
                Err(error) => view.providers.error = Some(provider_error(view, &error, cx)),
            }
            cx.notify();
        },
    );
    cx.notify();
}

pub(in crate::settings) fn save_provider(
    view: &mut ProvidersPage,
    state: &PluginHost,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    if !view.providers.adding || view.providers.busy() {
        return;
    }
    let locale = state.services().locale(cx);
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
    let name = input_text(&view.providers.add_name, cx).trim().to_owned();
    let url = input_text(&view.providers.add_url, cx);
    let key = input_text(&view.providers.add_key, cx);
    view.providers.error = None;
    view.providers.add_errors[0] = name
        .is_empty()
        .then(|| text("providers.form.name.required"));
    validate_add_url(view, cx);
    if view.providers.add_errors.iter().any(Option::is_some) {
        cx.notify();
        return;
    }
    let options = with_options(&BTreeMap::new(), view.providers.allow_insecure);
    let openai_api_mode =
        (view.providers.kind == ProviderKind::Openai).then_some(view.providers.add_openai_mode);
    let input = CreateProviderInput {
        kind: view.providers.kind,
        name,
        api_url: (!url.trim().is_empty()).then(|| url.trim().to_owned()),
        models_url: None,
        openai_api_mode,
        models: None,
        options: Some(options),
        enabled: Some(true),
        api_key: (!key.trim().is_empty()).then(|| key.trim().to_owned()),
    };
    let app = view.host.services().app(cx);
    run_window_mutation(
        view,
        window,
        cx,
        Some("providers.saved"),
        move || app.providers_create(input),
        |view, created, window, cx| {
            clear_masked_inputs([&view.providers.add_key, &view.providers.key], window, cx);
            view.providers.adding = false;
            view.providers.reset_view();
            view.providers.detail_tab = ProviderDetailTab::Overview;
            view.providers.selected = Some(created.id);
            seed_overview_fields(&mut view.providers, &created, window, cx);
            view.providers.placeholders_for = None;
            view.navigation.focus.focus(window, cx);
        },
    );
}

pub(in crate::settings) fn save_overview(
    view: &mut ProvidersPage,
    state: &PluginHost,
    id: i64,
    kind: ProviderKind,
    cx: &mut Context<ProvidersPage>,
) {
    if view.providers.selected != Some(id) || view.providers.busy() {
        return;
    }
    let locale = state.services().locale(cx);
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
    let name = input_text(&view.providers.edit_name, cx).trim().to_owned();
    let api_url_raw = input_text(&view.providers.edit_api_url, cx);
    let models_url_raw = input_text(&view.providers.edit_models_url, cx);
    if name.is_empty() {
        view.providers.error = Some(text("providers.form.name.required"));
        cx.notify();
        return;
    }
    if let Some(error) =
        validate_base_url_input(kind, &api_url_raw, view.providers.allow_insecure, text)
    {
        view.providers.error = Some(error);
        cx.notify();
        return;
    }
    if let Some(error) =
        validate_base_url_input(kind, &models_url_raw, view.providers.allow_insecure, text)
    {
        view.providers.error = Some(error);
        cx.notify();
        return;
    }
    let base = provider_by_id(&view.providers.items, id)
        .map(|item| item.options.clone())
        .unwrap_or_default();
    let options = with_options(&base, view.providers.allow_insecure);
    let api_url_patch =
        Some((!api_url_raw.trim().is_empty()).then(|| api_url_raw.trim().to_owned()));
    let models_url_patch =
        Some((!models_url_raw.trim().is_empty()).then(|| models_url_raw.trim().to_owned()));
    let openai_api_mode = (kind == ProviderKind::Openai).then_some(view.providers.edit_openai_mode);
    let app = view.host.services().app(cx);
    run_blocking_mutation(
        view,
        cx,
        Some("providers.saved"),
        move || {
            app.providers_update(UpdateProviderInput {
                id,
                name: Some(name),
                api_url: api_url_patch,
                models_url: models_url_patch,
                openai_api_mode,
                options: Some(options),
                enabled: None,
            })
        },
        |view, _| {
            view.providers.error = None;
        },
    );
}

pub(in crate::settings) fn save_api_key(
    view: &mut ProvidersPage,
    id: i64,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    let api_key = input_text(&view.providers.key, cx).trim().to_owned();
    if view.providers.selected != Some(id) || view.providers.busy() || api_key.is_empty() {
        return;
    }
    let app = view.host.services().app(cx);
    run_window_mutation(
        view,
        window,
        cx,
        Some("providers.keySaved"),
        move || app.providers_set_api_key(&SetApiKeyParams { id, api_key }),
        |view, _, window, cx| {
            view.providers.error = None;
            view.providers.clear_key_armed = false;
            clear_masked_input(&view.providers.key, window, cx);
        },
    );
}

pub(super) fn clear_api_key(
    view: &mut ProvidersPage,
    state: &PluginHost,
    id: i64,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    if view.providers.busy() {
        return;
    }
    let app = state.services().app(cx);
    run_window_mutation(
        view,
        window,
        cx,
        None,
        move || app.providers_clear_api_key(&IdParams { id }),
        |view, _, window, cx| {
            view.providers.error = None;
            view.providers.clear_key_armed = false;
            set_input_text(&view.providers.key, "", window, cx);
        },
    );
}

pub(in crate::settings) fn delete_provider(
    view: &mut ProvidersPage,
    id: i64,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    if view.providers.busy() || !view.providers.delete_armed || view.providers.selected != Some(id)
    {
        return;
    }
    let app = view.host.services().app(cx);
    run_window_mutation(
        view,
        window,
        cx,
        Some("providers.deleted"),
        move || app.providers_delete(&IdParams { id }),
        |view, _, window, cx| {
            view.providers.selected = None;
            view.providers.reset_view();
            set_input_text(&view.providers.key, "", window, cx);
            view.navigation.focus.focus(window, cx);
        },
    );
}

pub(in crate::settings) fn test_connection(
    view: &mut ProvidersPage,
    id: i64,
    cx: &mut Context<ProvidersPage>,
) {
    if view.providers.selected != Some(id) || view.providers.busy() {
        return;
    }
    let generation = view.providers.generation;
    let app = view.host.services().app(cx);
    view.providers
        .probes
        .insert(id, (generation, ProviderProbe::TestConnection));
    view.providers.error = None;
    view.providers.test_message = None;
    spawn_task(
        &view.host,
        cx,
        async move { app.providers_test_connection(&IdParams { id }).await },
        move |view, result, cx| {
            let current = view.providers.finish_probe(id, generation);
            if !current {
                cx.notify();
                return;
            }
            let state = &view.host;
            view.providers.test_message = Some(match result {
                Ok(ok) => Ok(format!(
                    "{} {:.0} ms · {}",
                    state.t("providers.test.success", cx),
                    ok.latency_ms,
                    model_count_label(state.services().locale(cx), ok.model_count)
                )),
                Err(error) => Err(format!(
                    "{} {}",
                    state.t("providers.test.failure", cx),
                    provider_error(view, &error, cx)
                )),
            });
            cx.notify();
        },
    );
    cx.notify();
}

pub(in crate::settings) fn auto_fetch_models(
    view: &mut ProvidersPage,
    id: i64,
    cx: &mut Context<ProvidersPage>,
) {
    if view.providers.selected != Some(id) || view.providers.busy() {
        return;
    }
    let generation = view.providers.generation;
    view.providers
        .probes
        .insert(id, (generation, ProviderProbe::FetchModels));
    view.providers.error = None;
    view.providers.fetched_empty = false;
    let app = view.host.services().app(cx);
    spawn_task(
        &view.host,
        cx,
        async move { app.fetch_provider_models(id).await },
        move |view, result, cx| {
            let current = view.providers.finish_probe(id, generation);
            if result.is_ok() {
                view.host.services().bump_ai_catalog(cx);
                reload(view, cx);
            }
            if !current {
                cx.notify();
                return;
            }
            match result {
                Ok(models) => {
                    view.providers.fetched_empty = models.is_empty();
                    view.providers.error = None;
                }
                Err(error) => {
                    view.providers.fetched_empty = false;
                    view.providers.error = Some(provider_error(view, &error, cx));
                }
            }
            cx.notify();
        },
    );
    cx.notify();
}

pub(in crate::settings) fn save_manual_model(
    view: &mut ProvidersPage,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    let Some(provider_id) = view.providers.selected else {
        return;
    };
    if !view.providers.manual_modal_open || view.providers.busy() {
        return;
    }
    let model_id = input_text(&view.providers.manual_model_id, cx)
        .trim()
        .to_owned();
    if model_id.is_empty() {
        view.providers.manual_error = Some(view.host.t("providers.models.modelIdRequired", cx));
        cx.notify();
        return;
    }
    let original_id = view.providers.manual_original_id.clone();
    let duplicate = provider_by_id(&view.providers.items, provider_id).is_some_and(|provider| {
        provider.models.iter().any(|existing| {
            existing.id == model_id && original_id.as_deref() != Some(existing.id.as_str())
        })
    });
    if duplicate {
        view.providers.manual_error = Some(view.host.t("providers.models.modelIdConflict", cx));
        cx.notify();
        return;
    }
    let display_raw = input_text(&view.providers.manual_display_name, cx)
        .trim()
        .to_owned();
    let original_for_apply = original_id.clone();
    let input = UpsertProviderModelInput {
        provider_id,
        original_model_id: original_id,
        id: model_id,
        display_name: (!display_raw.is_empty()).then_some(display_raw),
        supported_reasoning_efforts: view.providers.manual_efforts.clone(),
        enabled: view.providers.manual_enabled,
    };
    let app = view.host.services().app(cx);
    let state = view.host.clone();
    let generation = view.providers.generation;
    view.providers.saving = true;
    crate::settings::blocking_rpc_in(
        &view.host,
        window,
        cx,
        move || app.upsert_provider_model_blocking(input),
        move |view, result, window, cx| {
            view.providers.saving = false;
            if let Ok(saved) = &result {
                if let Some(provider) = view
                    .providers
                    .items
                    .iter_mut()
                    .find(|item| item.id == provider_id)
                {
                    let match_id = original_for_apply.as_deref().unwrap_or(saved.id.as_str());
                    if let Some(slot) = provider.models.iter_mut().find(|m| m.id == match_id) {
                        *slot = saved.clone();
                    } else {
                        provider.models.push(saved.clone());
                    }
                }
                state.services().bump_ai_catalog(cx);
                reload(view, cx);
            }
            if view.providers.generation != generation {
                cx.notify();
                return;
            }
            match result {
                Ok(_) => {
                    close_manual_model_modal(view, window, cx);
                }
                Err(error) => {
                    view.providers.manual_error = if error.code == RpcErrorCode::AlreadyExists {
                        Some(state.t("providers.models.modelIdConflict", cx))
                    } else {
                        Some(provider_error(view, &error, cx))
                    };
                }
            }
            cx.notify();
        },
    );
    cx.notify();
}

pub(in crate::settings) fn toggle_model_enabled(
    view: &mut ProvidersPage,
    provider_id: i64,
    entry: &ProviderModelEntry,
    enabled: bool,
    cx: &mut Context<ProvidersPage>,
) {
    if view.providers.busy() {
        return;
    }
    let input = UpsertProviderModelInput {
        provider_id,
        original_model_id: Some(entry.id.clone()),
        id: entry.id.clone(),
        display_name: entry.display_name.clone(),
        supported_reasoning_efforts: entry.supported_reasoning_efforts.clone(),
        enabled,
    };
    let app = view.host.services().app(cx);
    run_blocking_mutation(
        view,
        cx,
        None,
        move || app.upsert_provider_model_blocking(input),
        |_, _| {},
    );
}

pub(in crate::settings) fn delete_manual_model(
    view: &mut ProvidersPage,
    provider_id: i64,
    model_id: String,
    cx: &mut Context<ProvidersPage>,
) {
    if view.providers.busy() {
        return;
    }
    let params = DeleteProviderModelParams {
        provider_id,
        model_id,
    };
    let app = view.host.services().app(cx);
    run_blocking_mutation(
        view,
        cx,
        None,
        move || app.delete_provider_model_blocking(&params),
        |_, _| {},
    );
}
