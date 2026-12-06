use super::*;
use rv_ui_kit::components::MonoSwitch;
use rv_ui_kit::theme::metrics;

/// Width of the skills list pane.
const LIST_PANE_W: gpui_kit::Pixels = px(300.);

pub(super) fn list_pane(
    view: &SkillsPage,
    items: &[SkillSummary],
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<SkillsPage>,
    narrow: bool,
) -> AnyElement {
    let selected = view.skills.selected.as_ref();
    let mut rows: Vec<AnyElement> = Vec::new();
    if let Some(error) = &view.skills.error {
        rows.push(
            retry_banner(
                "skills-list-error",
                error.clone(),
                String::new(),
                text("settings.retry"),
                theme,
                cx,
                cx.listener(|view, _, _, cx| {
                    reload(view, cx);
                    cx.notify();
                }),
            )
            .into_any_element(),
        );
    }
    if items.is_empty() {
        let empty = text(if view.skills.list_loading {
            "skills.loading"
        } else if view.skills.items.is_empty() {
            "skills.empty.body"
        } else {
            "skills.preview.noMatches"
        });
        rows.push(settings_empty_state(
            "skills-list-empty",
            IconName::BookOpen,
            empty,
            "",
            EmptyDensity::Compact,
            *theme,
        ));
    }
    for skill in items {
        let name = skill.name.clone();
        let source = skill.source;
        let slug = source_slug(source);
        let active = selected.is_some_and(|(selected_source, selected_name)| {
            *selected_source == source && selected_name == &name
        });
        view.navigation.reveal_row(active, rows.len());
        let enabled = skill.enabled;
        let warnings = skill.warnings.len();
        let badges = div()
            .flex_row_dir(cx)
            .flex_wrap()
            .gap_1()
            .child(StatusBadge::new(
                format!("skill-source-{slug}-{name}"),
                text(if skill.source == SkillSourceKind::Builtin {
                    "skills.source.builtin"
                } else {
                    "skills.source.user"
                }),
                BadgeVariant::Neutral,
                *theme,
            ))
            .when(skill.overridden, |this| {
                this.child(StatusBadge::new(
                    format!("skill-override-{slug}-{name}"),
                    text("skills.overrideBadge"),
                    BadgeVariant::Warn,
                    *theme,
                ))
            })
            .when(warnings > 0, |this| {
                this.child(StatusBadge::new(
                    format!("skill-warnings-{slug}-{name}"),
                    format!("{warnings} · {}", text("skills.diagnostic.warning")),
                    BadgeVariant::Warn,
                    *theme,
                ))
            });
        rows.push(
            rv_plugin_api::settings::settings_entity_row(
                rv_plugin_api::settings::EntityRow {
                    id: format!("skill-row-{slug}-{name}").into(),
                    title: skill.name.clone().into(),
                    subtitle: skill.description.clone().into(),
                    selected: active,
                    icon: Some(IconName::Zap),
                },
                theme,
                cx,
                badges,
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap_1()
                    .child(
                        MonoSwitch::new(
                            SharedString::from(format!("skill-toggle-{slug}-{name}")),
                            *theme,
                        )
                        .checked(enabled)
                        .disabled(view.skills.mutation_pending || view.skills.list_loading)
                        .accessibility_label(format!(
                            "{} {}",
                            text("skills.enabled.toggle"),
                            skill.name
                        ))
                        .on_click({
                            let name = name.clone();
                            cx.listener(move |this, checked, _window, cx| {
                                set_enabled(this, &name, *checked, cx)
                            })
                        }),
                    )
                    .child(
                        Icon::new(if gpui_kit::base::LayoutDirection::global(cx).is_rtl() {
                            IconName::ChevronLeft
                        } else {
                            IconName::ChevronRight
                        })
                        .size(metrics::ICON_SIZE_MD)
                        .text_color(theme.fg_3),
                    ),
                cx.listener(move |this, _event, _window, cx| {
                    select_skill(this, source, &name, cx);
                    cx.notify();
                }),
            )
            .into_any_element(),
        );
    }
    div()
        .id("skills-list")
        .role(Role::Group)
        .aria_label(text("skills.list.label"))
        .when(narrow, |list| list.flex_1())
        .when(!narrow, |list| {
            list.w(LIST_PANE_W).flex_shrink_0().border_e(px(1.), cx)
        })
        .h_full()
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .track_scroll(&view.navigation.scroll)
        .border_color(theme.border)
        .children(rows)
        .test_support()
        .into_any_element()
}
