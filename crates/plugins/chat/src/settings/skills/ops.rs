//! Background RPC operations for the 4-level Skills settings page.

use super::*;

pub(super) fn reload(view: &mut SkillsPage, cx: &mut Context<SkillsPage>) {
    view.skills.list_loading = true;
    view.skills.list_generation += 1;
    let generation = view.skills.list_generation;
    let app = view.host.services().app(cx);
    spawn_blocking(
        &view.host,
        cx,
        move || {
            let skills = app.skills_list();
            let mcp_tools = app
                .mcp_tools(&McpToolsParams { id: None })
                .unwrap_or_default()
                .into_iter()
                .map(|t| t.qualified_name)
                .collect::<Vec<_>>();
            (skills, mcp_tools)
        },
        move |view, (result, mcp_tools), cx| {
            if view.skills.list_generation == generation {
                view.skills.available_mcp_tools = mcp_tools;
                apply_list(view, result, cx);
                cx.notify();
            }
        },
    );
}

pub(super) fn preload(view: &mut SkillsPage, cx: &mut Context<SkillsPage>) {
    if !view.skills.loaded && !view.skills.list_loading {
        reload(view, cx);
    }
}

fn apply_list(
    view: &mut SkillsPage,
    result: Result<Vec<SkillSummary>, RpcErrorPayload>,
    cx: &mut Context<SkillsPage>,
) {
    view.skills.loaded = true;
    view.skills.list_loading = false;
    match result {
        Ok(items) => {
            view.skills.items = items;
            view.skills.error = None;
        }
        Err(error) => {
            view.skills.error = Some(error.to_string());
            return;
        }
    }
    if let Some((source, name)) = view.skills.selected.clone() {
        load_detail(view, source, &name, cx);
    }
}

pub(super) fn load_detail(
    view: &mut SkillsPage,
    source: SkillSourceKind,
    name: &str,
    cx: &mut Context<SkillsPage>,
) {
    let app = view.host.services().app(cx);
    let overridden = view
        .skills
        .items
        .iter()
        .find(|skill| skill.source == source && skill.name == name)
        .map(|skill| skill.overridden);
    let Some(overridden) = overridden else {
        view.skills.error = Some(view.host.t("skills.preview.error", cx));
        return;
    };
    let name = name.to_owned();
    let generation = view.skills.generation;
    let list_generation = view.skills.list_generation;
    spawn_blocking(
        &view.host,
        cx,
        move || {
            let params = NameParams { name };
            if source == SkillSourceKind::Builtin {
                app.skills_get_builtin(&params)
            } else {
                app.skills_get(&params)
            }
            .map_err(|error| error.to_string())
        },
        move |view, result, cx| {
            if view.skills.generation != generation
                || view.skills.list_generation != list_generation
            {
                return;
            }
            match result {
                Ok(mut detail) if detail.summary.source == source => {
                    detail.summary.overridden = overridden;
                    if source == SkillSourceKind::User {
                        view.skills.pending_body_seed = Some(detail.body.clone());
                    }
                    view.skills.detail = Some(detail);
                }
                result => {
                    let text = view.host.t("skills.preview.error", cx);
                    view.skills.error = Some(match result {
                        Ok(_) => text,
                        Err(error) => format!("{text} {error}"),
                    });
                }
            }
            cx.notify();
        },
    );
}

fn mutate_skill<T: Send + 'static>(
    view: &mut SkillsPage,
    cx: &mut Context<SkillsPage>,
    work: impl FnOnce(&AppService) -> Result<T, RpcErrorPayload> + Send + 'static,
    apply: impl FnOnce(&mut SkillsPage, Result<T, RpcErrorPayload>, &mut Context<SkillsPage>) + 'static,
) {
    if view.skills.mutation_pending {
        return;
    }
    view.skills.mutation_pending = true;
    let generation = view.skills.generation;
    let app = view.host.services().app(cx);
    crate::settings::blocking_rpc(
        &view.host,
        cx,
        true,
        move || work(&app),
        move |view, result, cx| {
            view.skills.mutation_pending = false;
            let changed = result.is_ok();
            if view.skills.generation == generation {
                apply(view, result, cx);
            }
            if changed {
                view.host.services().bump_ai_catalog(cx);
                reload(view, cx);
            }
            cx.notify();
        },
    );
    cx.notify();
}

pub(super) fn set_enabled(
    view: &mut SkillsPage,
    name: &str,
    enabled: bool,
    cx: &mut Context<SkillsPage>,
) {
    let params = SetSkillEnabledParams {
        name: name.to_owned(),
        enabled,
    };
    mutate_skill(
        view,
        cx,
        move |app| app.skills_set_enabled(&params),
        |view, result, _| match result {
            Ok(_) => view.skills.clear_error(),
            Err(error) => view.skills.error = Some(error.to_string()),
        },
    );
}

pub(super) fn save_user_skill(
    view: &mut SkillsPage,
    original_name: Option<String>,
    window: &mut Window,
    cx: &mut Context<SkillsPage>,
) {
    if view.skills.mutation_pending {
        return;
    }
    let slug = input_text(&view.skills.user_slug, cx).trim().to_owned();
    let display_raw = input_text(&view.skills.user_display_name, cx)
        .trim()
        .to_owned();
    let description = input_text(&view.skills.user_description, cx)
        .trim()
        .to_owned();
    let _ = window;
    view.skills.user_errors[0] = slug
        .is_empty()
        .then(|| view.host.t("skills.field.slugRequired", cx));
    view.skills.user_errors[1] = description
        .is_empty()
        .then(|| view.host.t("skills.field.descriptionRequired", cx));
    if view.skills.user_errors.iter().any(Option::is_some) {
        view.skills.user_tab = UserSkillTab::Overview;
        cx.notify();
        return;
    }
    let markdown_body = view.skills.user_body.read(cx).value().to_string();
    let input = SaveUserSkillInput {
        original_name,
        name: slug,
        display_name: (!display_raw.is_empty()).then_some(display_raw),
        description,
        allowed_tools: view.skills.user_allowed_tools.clone(),
        markdown_body,
        enabled: view.skills.user_enabled,
    };
    mutate_skill(
        view,
        cx,
        move |app| app.save_user_skill_blocking(input),
        |view, result, cx| match result {
            Ok(detail) => {
                view.skills.clear_error();
                view.skills.creating_user = false;
                view.skills.selected = Some((SkillSourceKind::User, detail.summary.name.clone()));
                view.skills.detail = Some(detail);
                let message = view.host.t("skills.saved", cx);
                view.host.services().push_toast(message, ToastTone::Ok, cx);
            }
            Err(error) => {
                view.skills.error = Some(error.to_string());
            }
        },
    );
}

pub(super) fn remove_skill(
    view: &mut SkillsPage,
    name: String,
    window: &mut Window,
    cx: &mut Context<SkillsPage>,
) {
    if view.skills.mutation_pending || !view.skills.remove_armed {
        return;
    }
    view.navigation.focus.focus(window, cx);
    let params = NameParams { name };
    mutate_skill(
        view,
        cx,
        move |app| app.skills_remove(&params),
        |view, result, cx| match result {
            Ok(_) => {
                view.skills.clear_error();
                view.skills.selected = None;
                view.skills.creating_user = false;
                view.skills.detail = None;
                view.skills.remove_armed = false;
                view.pending_tab_focus = true;
                let message = view.host.t("skills.removed", cx);
                view.host.services().push_toast(message, ToastTone::Ok, cx);
            }
            Err(error) => view.skills.error = Some(error.to_string()),
        },
    );
}

pub(super) fn fetch_remote_skill(
    view: &mut SkillsPage,
    window: &mut Window,
    cx: &mut Context<SkillsPage>,
) {
    if !view.skills.remote_modal_open || view.skills.mutation_pending {
        return;
    }
    let url = input_text(&view.skills.remote_url_input, cx)
        .trim()
        .to_owned();
    if url.is_empty() {
        view.skills.remote_modal_error = Some(view.host.t("skills.remote.urlRequired", cx));
        cx.notify();
        return;
    }
    let input = FetchRemoteSkillInput {
        url,
        refresh_schedule: view.skills.remote_schedule,
    };
    view.skills.mutation_pending = true;
    view.skills.remote_modal_error = None;
    let generation = view.skills.generation;
    let app = view.host.services().app(cx);
    let _ = window;
    spawn_task(
        &view.host,
        cx,
        async move { app.add_remote_skill(input).await },
        move |view, result, cx| {
            view.skills.mutation_pending = false;
            if result.is_ok() {
                view.host.services().bump_ai_catalog(cx);
                reload(view, cx);
            }
            if view.skills.generation != generation {
                cx.notify();
                return;
            }
            match result {
                Ok(detail) => {
                    view.skills.remote_modal_open = false;
                    view.skills.remote_modal_error = None;
                    view.skills.creating_user = false;
                    view.skills.selected =
                        Some((SkillSourceKind::Remote, detail.summary.name.clone()));
                    view.skills.remote_tab = RemoteSkillTab::Preview;
                    view.skills.detail = Some(detail);
                    let message = view.host.t("skills.remote.syncedToast", cx);
                    view.host.services().push_toast(message, ToastTone::Ok, cx);
                }
                Err(error) => {
                    view.skills.remote_modal_error = Some(error.to_string());
                }
            }
            cx.notify();
        },
    );
    cx.notify();
}

pub(super) fn sync_remote_now(view: &mut SkillsPage, name: String, cx: &mut Context<SkillsPage>) {
    if view.skills.mutation_pending {
        return;
    }
    view.skills.mutation_pending = true;
    view.skills.error = None;
    let generation = view.skills.generation;
    let app = view.host.services().app(cx);
    spawn_task(
        &view.host,
        cx,
        async move { app.sync_remote_skill(&name).await },
        move |view, result, cx| {
            view.skills.mutation_pending = false;
            if result.is_ok() {
                view.host.services().bump_ai_catalog(cx);
                reload(view, cx);
            }
            if view.skills.generation == generation {
                match result {
                    Ok(detail) => {
                        view.skills.detail = Some(detail);
                        let message = view.host.t("skills.remote.syncedToast", cx);
                        view.host.services().push_toast(message, ToastTone::Ok, cx);
                    }
                    Err(error) => {
                        view.skills.error = Some(error.to_string());
                    }
                }
            }
            cx.notify();
        },
    );
    cx.notify();
}

pub(super) fn update_remote_schedule(
    view: &mut SkillsPage,
    name: String,
    refresh_schedule: SkillRefreshSchedule,
    cx: &mut Context<SkillsPage>,
) {
    let input = UpdateRemoteSkillSyncInput {
        name,
        refresh_schedule,
    };
    mutate_skill(
        view,
        cx,
        move |app| app.update_remote_skill_schedule_blocking(input),
        |view, result, _| match result {
            Ok(updated) => {
                if let Some(detail) = &mut view.skills.detail
                    && detail.summary.name == updated.name
                {
                    detail.summary.refresh_schedule = updated.refresh_schedule;
                }
                view.skills.clear_error();
            }
            Err(error) => view.skills.error = Some(error.to_string()),
        },
    );
}
