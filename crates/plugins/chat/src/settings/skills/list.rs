//! Level-3 collection list for Skills (`技能管理`) and Remote Fetch modal.

use super::*;

const REMOTE_MODAL_W: gpui_kit::Pixels = px(480.);
const REMOTE_MODAL_MAX_H: gpui_kit::Pixels = px(420.);
const FILTER_INPUT_W: gpui_kit::Pixels = px(200.);

const REMOTE_SCHEDULES: [SkillRefreshSchedule; 5] = [
    SkillRefreshSchedule::Manual,
    SkillRefreshSchedule::OnStartup,
    SkillRefreshSchedule::Every6Hours,
    SkillRefreshSchedule::Daily,
    SkillRefreshSchedule::Weekly,
];

pub(super) fn render_skills_list(
    view: &mut SkillsPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<SkillsPage>,
) -> AnyElement {
    let query = view.skills.search.read(cx).value().trim().to_lowercase();
    let filter = view.skills.filter;
    let items: Vec<SkillSummary> = view
        .skills
        .items
        .iter()
        .filter(|skill| match filter {
            SkillFilter::All => true,
            SkillFilter::User => skill.source == SkillSourceKind::User,
            SkillFilter::Remote => skill.source == SkillSourceKind::Remote,
            SkillFilter::Builtin => skill.source == SkillSourceKind::Builtin,
        })
        .filter(|skill| {
            query.is_empty()
                || skill.name.to_lowercase().contains(&query)
                || skill
                    .display_name
                    .as_deref()
                    .is_some_and(|dn| dn.to_lowercase().contains(&query))
                || skill.description.to_lowercase().contains(&query)
        })
        .cloned()
        .collect();

    let mut rows: Vec<AnyElement> = Vec::new();
    let search = view.skills.search.clone();
    let entity = cx.entity();
    let add_entity = entity.clone();

    let fetch_remote_btn =
        MonoButton::new("skills-fetch-remote-btn", text("skills.action.fetchRemote"))
            .variant(MonoButtonVariant::Secondary)
            .size(ControlSize::Default)
            .build(theme, cx)
            .flex_shrink_0()
            .disabled(view.skills.mutation_pending)
            .on_click(cx.listener(|this, _, window, cx| {
                open_remote_fetch_modal(this, window, cx);
            }));

    let search_slot = div().w(FILTER_INPUT_W).min_w(px(0.)).flex_shrink_1().child(
        MonoInput::new(&search, *theme)
            .size(ControlSize::Default)
            .prefix(
                Icon::new(IconName::Search)
                    .size(metrics::ICON_SIZE_SM)
                    .text_color(theme.fg_3),
            )
            .id("skills-filter-input")
            .aria_label(text("skills.filterPlaceholder")),
    );

    let refresh_btn = MonoButton::icon_only(
        "skills-refresh-btn",
        IconName::RefreshCw,
        text("skills.action.refresh"),
    )
    .variant(MonoButtonVariant::Ghost)
    .size(ControlSize::Default)
    .build(theme, cx)
    .flex_shrink_0()
    .disabled(view.skills.list_loading)
    .on_click(cx.listener(|this, _, _, cx| {
        reload(this, cx);
        cx.notify();
    }));

    rows.push(
        CollectionToolbar::new(
            "skills-toolbar",
            "skills-primary-add",
            text("skills.action.new"),
            *theme,
        )
        .leading_extra(fetch_remote_btn)
        .trailing(search_slot)
        .trailing(refresh_btn)
        .on_add(move |_, window, cx| {
            add_entity.update(cx, |this, cx| begin_new_user_skill(this, window, cx));
        })
        .into_any_element(),
    );

    let filter_tabs = segmented_tabs_control(
        ("skills-filter-options", text("skills.filter.label")),
        [
            (
                "skills-filter-all",
                text("skills.filter.all"),
                SkillFilter::All,
            ),
            (
                "skills-filter-user",
                text("skills.filter.user"),
                SkillFilter::User,
            ),
            (
                "skills-filter-remote",
                text("skills.filter.remote"),
                SkillFilter::Remote,
            ),
            (
                "skills-filter-builtin",
                text("skills.filter.builtin"),
                SkillFilter::Builtin,
            ),
        ],
        filter,
        theme,
        move |next_filter, cx| {
            entity.update(cx, |this, cx| {
                this.skills.filter = next_filter;
                cx.notify();
            });
        },
    );
    rows.push(
        div()
            .w_full()
            .px(metrics::SPACE_24)
            .pb(metrics::SPACE_12)
            .flex_row_dir(cx)
            .items_center()
            .child(filter_tabs)
            .into_any_element(),
    );

    if let Some(error) = view.skills.error.clone() {
        rows.push(
            div()
                .w_full()
                .px(metrics::SPACE_24)
                .pb(metrics::SPACE_12)
                .child(retry_banner(
                    "skills-list-error",
                    text("skills.section"),
                    error,
                    text("settings.retry"),
                    theme,
                    cx,
                    cx.listener(|this, _, _, cx| {
                        reload(this, cx);
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        );
    }

    if view.skills.list_loading && !view.skills.loaded {
        rows.push(
            LoadingRow::new("skills-loading", text("skills.loading"), *theme).into_any_element(),
        );
    } else if items.is_empty() {
        rows.push(
            div()
                .w_full()
                .px(metrics::SPACE_24)
                .child(settings_empty_state(
                    "skills-empty",
                    IconName::Zap,
                    text("skills.preview.noMatches"),
                    "",
                    EmptyDensity::Compact,
                    *theme,
                ))
                .into_any_element(),
        );
    } else {
        let mut card = CollectionCard::new("skills-collection", *theme);
        for skill in &items {
            let source = skill.source;
            let slug = source_slug(source);
            let name = skill.name.clone();
            let row_key = format!("{slug}-{}", entity_id_suffix(&name));
            let title = skill
                .display_name
                .clone()
                .filter(|dn| !dn.trim().is_empty())
                .unwrap_or_else(|| skill.name.clone());
            let (badge_text, badge_variant) = source_badge_spec(source, text);

            let source_badge = StatusBadge::new(
                format!("skill-badge-{row_key}"),
                badge_text,
                badge_variant,
                *theme,
            );
            let click_entity = cx.entity();
            let click_name = name.clone();
            let mut row = EntityListRow::new(format!("skill-row-{row_key}"), title, *theme)
                .title_badge(source_badge)
                .subtitle(skill.description.clone())
                .on_click(move |_, window, cx| {
                    click_entity.update(cx, |this, cx| {
                        select_skill(this, source, &click_name, window, cx);
                        cx.notify();
                    });
                });

            if skill.overridden {
                row = row.trailing(StatusBadge::new(
                    format!("skill-override-{row_key}"),
                    text("skills.overrideBadge"),
                    BadgeVariant::Warn,
                    *theme,
                ));
            }
            // Builtin skills are strictly read-only and have NO toggle switch; all rows show trailing `>`.
            if source != SkillSourceKind::Builtin {
                let toggle_name = name.clone();
                row = row.trailing(
                    MonoSwitch::new(
                        SharedString::from(format!("skill-toggle-{row_key}")),
                        *theme,
                    )
                    .checked(skill.enabled)
                    .disabled(view.skills.mutation_pending)
                    .accessibility_label(format!("{} {}", text("skills.enabled.toggle"), name))
                    .on_click(cx.listener(move |this, checked, _, cx| {
                        set_enabled(this, &toggle_name, *checked, cx);
                    })),
                );
            }
            card = card.row(row);
        }
        rows.push(card.into_any_element());
    }

    div()
        .id("skills-workbench")
        .test_support()
        .flex_1()
        .w_full()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .child(full_width_list_shell(
            "skills-list",
            text("skills.list.label"),
            &view.navigation.scroll,
            rows,
        ))
        .into_any_element()
}

pub(in crate::settings) fn render_remote_fetch_modal(
    view: &mut SkillsPage,
    theme: &MonoTheme,
    cx: &mut Context<SkillsPage>,
) -> AnyElement {
    let locale = view.host.services().locale(cx);
    let text = |key: &str| rv_i18n::t(locale, key).to_owned();
    let title = text("skills.remote.modalTitle");
    let busy = view.skills.mutation_pending;
    let url_input = view.skills.remote_url_input.clone();
    let schedule = view.skills.remote_schedule;
    let modal_error = view.skills.remote_modal_error.clone();
    let entity = cx.entity();
    let close_entity = entity.clone();

    let schedule_tabs = segmented_tabs_control(
        (
            "skills-remote-schedule-options",
            text("skills.remote.scheduleLabel"),
        ),
        REMOTE_SCHEDULES.map(|sched| {
            let id = match sched {
                SkillRefreshSchedule::Manual => "skills-remote-sched-manual",
                SkillRefreshSchedule::OnStartup => "skills-remote-sched-startup",
                SkillRefreshSchedule::Every6Hours => "skills-remote-sched-6h",
                SkillRefreshSchedule::Daily => "skills-remote-sched-daily",
                SkillRefreshSchedule::Weekly => "skills-remote-sched-weekly",
            };
            (id, schedule_label(sched, &text), sched)
        }),
        schedule,
        theme,
        move |next_sched, cx| {
            entity.update(cx, |this, cx| {
                this.skills.remote_schedule = next_sched;
                cx.notify();
            });
        },
    );

    let body = div()
        .id("skills-remote-fetch-form")
        .test_support()
        .role(Role::Form)
        .aria_label(title.clone())
        .capture_action(cx.listener(|this, action: &Enter, window, cx| {
            if this.submit_on_enter(action, window, cx) {
                fetch_remote_skill(this, window, cx);
                cx.stop_propagation();
            }
        }))
        .flex()
        .flex_col()
        .gap(metrics::SPACE_12)
        .child(labeled_input_required(
            "skills-remote-url",
            text("skills.remote.urlLabel"),
            &url_input,
            false,
            true,
            None,
            theme,
        ))
        .child(
            FormField::new(text("skills.remote.scheduleLabel"), *theme)
                .id("skills-remote-schedule-field")
                .control(schedule_tabs),
        )
        .children(modal_error.map(|err| err_banner("skills-remote-error", err, theme)));

    let footer = ModalFooter::new()
        .child(
            MonoButton::new("skills-remote-cancel", text("skills.install.cancel"))
                .variant(MonoButtonVariant::Ghost)
                .build(theme, cx)
                .on_click(
                    cx.listener(|this, _, window, cx| close_remote_fetch_modal(this, window, cx)),
                ),
        )
        .child(
            MonoButton::new("skills-remote-submit", text("skills.action.fetchRemote"))
                .variant(MonoButtonVariant::Primary)
                .build(theme, cx)
                .disabled(busy)
                .on_click(cx.listener(|this, _, window, cx| fetch_remote_skill(this, window, cx))),
        );

    let initial_focus = url_input.read(cx).focus_handle(cx);
    ModalDialog::new("skills-remote-modal", *theme)
        .open(true)
        .stacked(true)
        .width(REMOTE_MODAL_W)
        .max_width(gpui_kit::relative(1.0))
        .max_height(REMOTE_MODAL_MAX_H)
        .focus_handle(view.skills.remote_modal_focus.clone())
        .initial_focus(initial_focus)
        .accessibility_label(title.clone())
        .header(ModalHeader::new(title, *theme))
        .footer(footer)
        .on_close(move |window, cx| {
            close_entity.update(cx, |this, cx| close_remote_fetch_modal(this, window, cx));
        })
        .child(body)
        .into_any_element()
}
