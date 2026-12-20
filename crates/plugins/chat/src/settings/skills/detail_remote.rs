//! Level-4 Remote Skill detail (`SkillSourceKind::Remote`): read-only content (`技能内容 (只读) | 同步与来源`).

use super::*;

const SCHEDULE_CHOICES: [SkillRefreshSchedule; 5] = [
    SkillRefreshSchedule::Manual,
    SkillRefreshSchedule::OnStartup,
    SkillRefreshSchedule::Every6Hours,
    SkillRefreshSchedule::Daily,
    SkillRefreshSchedule::Weekly,
];

pub(super) fn render_remote_detail(
    view: &mut SkillsPage,
    name: &str,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<SkillsPage>,
) -> AnyElement {
    let summary = view
        .skills
        .detail
        .as_ref()
        .map(|d| d.summary.clone())
        .or_else(|| {
            view.skills
                .items
                .iter()
                .find(|s| s.source == SkillSourceKind::Remote && s.name == name)
                .cloned()
        });
    let title = summary
        .as_ref()
        .and_then(|s| s.display_name.clone())
        .filter(|dn| !dn.trim().is_empty())
        .unwrap_or_else(|| name.to_owned());
    let enabled = summary.as_ref().is_none_or(|s| s.enabled);
    let busy = view.skills.mutation_pending;
    let armed = view.skills.remove_armed;
    let tab = view.skills.remote_tab;
    let selected_ix = match tab {
        RemoteSkillTab::Preview => 0,
        RemoteSkillTab::Sync => 1,
    };
    let entity_for_tabs = cx.entity();
    let back_entity = cx.entity();
    let toggle_name = name.to_owned();
    let sync_name = name.to_owned();
    let del_name = name.to_owned();

    let body = match tab {
        RemoteSkillTab::Preview => {
            if let Some(detail) = &view.skills.detail {
                let slug = entity_id_suffix(&detail.summary.name);
                let has_meta = !detail.summary.description.trim().is_empty()
                    || !detail.summary.allowed_tools.is_empty();
                let mut container = div()
                    .id("skill-remote-preview")
                    .test_support()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_12);
                if has_meta {
                    let mut meta_card = SurfaceCard::subtle(*theme)
                        .id("skill-remote-meta-header")
                        .p(metrics::SPACE_12)
                        .flex()
                        .flex_col()
                        .gap(metrics::SPACE_8);
                    if !detail.summary.description.trim().is_empty() {
                        meta_card = meta_card.child(
                            div()
                                .text_size(metrics::FONT_SIZE_SM)
                                .text_color(theme.fg_2)
                                .child(detail.summary.description.clone()),
                        );
                    }
                    if !detail.summary.allowed_tools.is_empty() {
                        let mut chips = div()
                            .flex_row_dir(cx)
                            .flex_wrap()
                            .items_center()
                            .gap(metrics::SPACE_6);
                        for tool in &detail.summary.allowed_tools {
                            chips = chips.child(InlineCodeChip::new(tool.clone(), *theme).id(
                                format!("skill-remote-tool-{slug}-{}", entity_id_suffix(tool)),
                            ));
                        }
                        meta_card = meta_card.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(metrics::SPACE_4)
                                .child(FieldLabel::new(text("skills.preview.allowedTools"), *theme))
                                .child(chips),
                        );
                    }
                    container = container.child(meta_card);
                }
                container
                    .child(MarkdownText::new(
                        format!("skill-remote-md-{slug}"),
                        detail.body.clone(),
                        *theme,
                    ))
                    .into_any_element()
            } else if let Some(err) = view.skills.error.clone() {
                err_banner("skill-remote-error", err, theme)
            } else {
                LoadingRow::new("skill-remote-loading", text("skills.loading"), *theme)
                    .into_any_element()
            }
        }
        RemoteSkillTab::Sync => {
            render_remote_sync_tab(view, name, summary.as_ref(), theme, text, cx)
        }
    };

    DetailPageScaffold::new(
        "skills-workbench",
        "skills-remote-detail-back",
        text("skills.back"),
        title,
        "skill-remote-scroll",
        view.skills.detail_scroll.clone(),
        *theme,
    )
    .on_back(move |_, window, cx| {
        back_entity.update(cx, |this, cx| exit_skill_detail(this, window, cx));
    })
    .header_action(
        MonoButton::new("skill-remote-sync-btn", text("skills.action.syncNow"))
            .variant(MonoButtonVariant::Secondary)
            .size(ControlSize::Compact)
            .icon(IconName::RefreshCw)
            .build(theme, cx)
            .disabled(busy)
            .on_click(cx.listener(move |this, _, _, cx| {
                sync_remote_now(this, sync_name.clone(), cx);
            })),
    )
    .header_action(
        InlineConfirm::new(
            "skill-remove-btn",
            text("skills.remove.body"),
            &view.skills.remove_focus,
            *theme,
        )
        .compact()
        .armed(armed)
        .disabled(busy)
        .trigger(
            text("skills.remove.action"),
            Some(format!("{} {name}", text("skills.remove.action")).into()),
        )
        .confirm_button(
            "skill-remove-confirm",
            text("skills.remove.confirm"),
            Some(format!("{} {name}", text("skills.remove.confirm")).into()),
        )
        .cancel_button("skill-remove-cancel", text("skills.install.cancel"))
        .on_arm(cx.listener(|this, _, _, cx| {
            this.skills.remove_armed = true;
            cx.notify();
        }))
        .on_confirm(cx.listener(move |this, _, window, cx| {
            remove_skill(this, del_name.clone(), window, cx);
        }))
        .on_cancel(cx.listener(|this, _, _, cx| {
            this.skills.remove_armed = false;
            cx.notify();
        })),
    )
    .header_action(
        MonoSwitch::new("skill-remote-enabled", *theme)
            .checked(enabled)
            .disabled(busy)
            .accessibility_label(format!("{} {name}", text("skills.enabled.toggle")))
            .on_click(cx.listener(move |this, checked, _, cx| {
                set_enabled(this, &toggle_name, *checked, cx);
            })),
    )
    .tabs(
        "skill-remote-tabs",
        vec![
            UnderlineTab::new(
                "skill-remote-tab-preview",
                text("skills.tabs.readonlyContent"),
            ),
            UnderlineTab::new("skill-remote-tab-sync", text("skills.tabs.remoteSync")),
        ],
        selected_ix,
        move |ix, _, cx| {
            entity_for_tabs.update(cx, |this, cx| {
                this.skills.remote_tab = if ix == 0 {
                    RemoteSkillTab::Preview
                } else {
                    RemoteSkillTab::Sync
                };
                cx.notify();
            });
        },
    )
    .body_child(body)
    .into_any_element()
}

fn render_remote_sync_tab(
    view: &mut SkillsPage,
    name: &str,
    summary: Option<&SkillSummary>,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<SkillsPage>,
) -> AnyElement {
    let remote_url = summary
        .and_then(|s| s.remote_url.clone())
        .unwrap_or_default();
    let current_schedule = summary
        .and_then(|s| s.refresh_schedule)
        .unwrap_or(SkillRefreshSchedule::Manual);
    let last_synced = summary
        .and_then(|s| s.last_synced_at.clone())
        .unwrap_or_else(|| text("skills.remote.neverSynced"));
    let last_error = summary.and_then(|s| s.last_error.clone());
    let error = view.skills.error.clone();

    let sched_entity = cx.entity();
    let sched_name = name.to_owned();
    let schedule_tabs = segmented_tabs_control(
        (
            "skill-remote-schedule-tabs",
            text("skills.remote.scheduleLabel"),
        ),
        SCHEDULE_CHOICES.map(|sched| {
            let id = match sched {
                SkillRefreshSchedule::Manual => "skill-remote-sched-manual",
                SkillRefreshSchedule::OnStartup => "skill-remote-sched-startup",
                SkillRefreshSchedule::Every6Hours => "skill-remote-sched-6h",
                SkillRefreshSchedule::Daily => "skill-remote-sched-daily",
                SkillRefreshSchedule::Weekly => "skill-remote-sched-weekly",
            };
            (id, schedule_label(sched, text), sched)
        }),
        current_schedule,
        theme,
        move |next_sched, cx| {
            let target = sched_name.clone();
            sched_entity.update(cx, |this, cx| {
                update_remote_schedule(this, target, next_sched, cx);
            });
        },
    );

    div()
        .id("skill-remote-sync-pane")
        .test_support()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_16)
        .children(error.map(|err| err_banner("skill-remote-sync-error", err, theme)))
        .children(last_error.map(|err| err_banner("skill-remote-last-error", err, theme)))
        .child(
            Panel::new(*theme)
                .flex()
                .flex_col()
                .gap(metrics::SPACE_8)
                .child(
                    div()
                        .flex_row_dir(cx)
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(metrics::SPACE_8)
                        .child(info_line(
                            text("skills.remote.urlLabel"),
                            remote_url.clone(),
                            theme,
                            cx,
                        ))
                        .when(!remote_url.is_empty(), |this| {
                            this.child(
                                MonoClipboard::new("skill-remote-copy-url", *theme)
                                    .value(remote_url),
                            )
                        }),
                )
                .child(info_line(
                    text("skills.remote.lastSynced"),
                    last_synced,
                    theme,
                    cx,
                )),
        )
        .child(
            FormField::new(text("skills.remote.scheduleLabel"), *theme)
                .id("skill-remote-schedule-field")
                .control(schedule_tabs),
        )
        .into_any_element()
}
