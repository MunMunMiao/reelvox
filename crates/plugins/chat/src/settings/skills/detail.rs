use super::*;
use rv_ui_kit::components::MonoSwitch;
use rv_ui_kit::components::{InlineConfirm, MonoButton, Panel};
use rv_ui_kit::theme::metrics;

pub(super) fn preview(
    view: &mut SkillsPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    state: &PluginHost,
    cx: &mut Context<SkillsPage>,
) -> AnyElement {
    let error = view.skills.error.clone().map(|error| {
        retry_banner(
            "skills-detail-error",
            error,
            String::new(),
            text("settings.retry"),
            theme,
            cx,
            cx.listener(|view, _, _, cx| {
                reload(view, cx);
                cx.notify();
            }),
        )
    });
    let Some(detail) = view.skills.detail.clone() else {
        return div()
            .id("skill-preview-panel")
            .flex_1()
            .min_w(px(0.))
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .children(error)
            .child(settings_empty_state(
                "skill-preview-empty",
                IconName::BookOpen,
                text("skills.preview.empty"),
                "",
                EmptyDensity::Panel,
                *theme,
            ))
            .test_support()
            .into_any_element();
    };
    let summary = &detail.summary;
    let user = summary.source == SkillSourceKind::User;
    let armed = view.skills.remove_armed;
    let show_raw = view.skills.show_raw;
    let name = summary.name.clone();
    let enabled = summary.enabled;
    let state = state.clone();
    let body = detail.body;
    let source = source_slug(summary.source);
    let key = format!("{source}-{name}");
    let locale = state.services().locale(cx);
    let body_view = if show_raw {
        SelectableText::new(
            SharedString::from(format!("skill-body-raw-{key}")),
            body.clone(),
        )
        .text_style(TextStyleRefinement {
            font_family: Some(mono_font_family(cx)),
            font_size: Some(metrics::FONT_SIZE_SM.into()),
            color: Some(theme.fg),
            ..Default::default()
        })
        .into_any_element()
    } else {
        TextView::markdown(
            SharedString::from(format!("skill-body-rendered-{key}")),
            body.clone(),
        )
        .selectable(true)
        .style(TextViewStyle {
            is_dark: theme.is_dark,
            heading_base_font_size: metrics::FONT_SIZE_LG,
            ..TextViewStyle::default()
        })
        .into_any_element()
    };
    div()
        .id("skill-preview-panel")
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap_3()
        .p(metrics::SPACE_24)
        .overflow_y_scroll()
        .children(error)
        .child(
            div()
                .text_size(metrics::FONT_SIZE_2XL)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg)
                .child(summary.name.clone()),
        )
        .child(
            div()
                .flex_row_dir(cx)
                .flex_wrap()
                .gap_1()
                .items_center()
                .child(StatusBadge::new(
                    "skill-preview-source",
                    text(if user {
                        "skills.source.user"
                    } else {
                        "skills.source.builtin"
                    }),
                    BadgeVariant::Neutral,
                    *theme,
                ))
                .when(summary.overridden, |this| {
                    this.child(StatusBadge::new(
                        "skill-preview-override",
                        text("skills.overrideBadge"),
                        BadgeVariant::Warn,
                        *theme,
                    ))
                })
                .child(
                    MonoSwitch::new("skill-preview-enabled", *theme)
                        .checked(enabled)
                        .disabled(view.skills.mutation_pending)
                        .label(text(if enabled {
                            "skills.enabled.on"
                        } else {
                            "skills.enabled.off"
                        }))
                        .accessibility_label(format!("{} {name}", text("skills.enabled.toggle")))
                        .on_click({
                            let name = name.clone();
                            cx.listener(move |this, checked, _window, cx| {
                                set_enabled(this, &name, *checked, cx)
                            })
                        }),
                )
                .when(user, |this| {
                    this.child(
                        InlineConfirm::new(
                            "skill-remove-btn",
                            text("skills.remove.body"),
                            &view.skills.remove_focus,
                            *theme,
                        )
                        .armed(armed)
                        .disabled(view.skills.mutation_pending)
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
                        .on_arm(cx.listener(|this, _event, _window, cx| {
                            this.skills.remove_armed = true;
                            cx.notify();
                        }))
                        .on_confirm({
                            cx.listener(move |this, _event, _window, cx| {
                                let params = NameParams { name: name.clone() };
                                mutate_skill(
                                    this,
                                    cx,
                                    move |app| app.skills_remove(&params),
                                    |this, result, cx| match result {
                                        Ok(_) => {
                                            this.skills.clear_error();
                                            this.skills.selected = None;
                                            this.skills.detail = None;
                                            this.skills.remove_armed = false;
                                            this.pending_tab_focus = true;
                                            let message = this.host.t("skills.removed", cx);
                                            this.host.services().push_toast(
                                                message,
                                                ToastTone::Ok,
                                                cx,
                                            );
                                        }
                                        Err(error) => this.skills.error = Some(error.to_string()),
                                    },
                                );
                            })
                        })
                        .on_cancel(cx.listener(
                            |this, _event, _window, cx| {
                                this.skills.remove_armed = false;
                                cx.notify();
                            },
                        )),
                    )
                }),
        )
        .child(
            Panel::new(*theme)
                .flex_shrink_0()
                .children(meta_row(
                    "license",
                    text("skills.preview.license"),
                    summary.license.clone(),
                    theme,
                    cx,
                ))
                .children(meta_row(
                    "compatibility",
                    text("skills.preview.compatibility"),
                    summary.compatibility.clone(),
                    theme,
                    cx,
                ))
                .children(meta_row(
                    "allowed-tools",
                    text("skills.preview.allowedTools"),
                    (!summary.allowed_tools.is_empty()).then(|| summary.allowed_tools.join(", ")),
                    theme,
                    cx,
                ))
                .children(meta_row(
                    "resources",
                    text("skills.preview.resources"),
                    (!summary.resources.is_empty()).then(|| summary.resources.join(", ")),
                    theme,
                    cx,
                ))
                .children(summary.dir_path.clone().map(|dir| {
                    let state = state.clone();
                    div()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap_2()
                        .child(meta_line(
                            text("skills.preview.dirPath"),
                            dir.clone(),
                            theme,
                            cx,
                        ))
                        .child(
                            MonoButton::new("skill-reveal-dir", text("skills.revealDir"))
                                .variant(MonoButtonVariant::Ghost)
                                .size(MonoButtonSize::Xs)
                                .build(theme, cx)
                                .on_click(move |_event, _window, cx| {
                                    let app = state.services().app(cx);
                                    if let Err(error) =
                                        app.shell_hooks().reveal_in_file_manager(Path::new(&dir))
                                    {
                                        state.services().push_toast(
                                            error.to_string(),
                                            ToastTone::Err,
                                            cx,
                                        );
                                    }
                                }),
                        )
                })),
        )
        .children(summary.warnings.iter().enumerate().map(|(ix, warning)| {
            AlertBanner::new(
                format!("skill-warning-{key}-{ix}"),
                AlertTone::Warn,
                text("skills.diagnostic.warning"),
                warning.clone(),
                *theme,
            )
            .compact()
        }))
        .child({
            let toggle_view = cx.entity().downgrade();
            let raw_label = rv_i18n::t(locale, "skills.preview.showRaw").to_owned();
            let rendered_label = rv_i18n::t(locale, "skills.preview.showRendered").to_owned();
            segmented_tabs_control(
                (
                    "skill-body-toggle",
                    format!("{raw_label} / {rendered_label}"),
                ),
                [
                    ("skill-body-raw", raw_label, true),
                    ("skill-body-rendered", rendered_label, false),
                ],
                show_raw,
                theme,
                move |next_raw, cx| {
                    let _ = toggle_view.update(cx, |this, cx| {
                        this.skills.show_raw = next_raw;
                        cx.notify();
                    });
                },
            )
        })
        .child(
            div()
                .id("skill-body")
                .flex_shrink_0()
                .p_2()
                .rounded(metrics::RADIUS_MD)
                .bg(theme.surface_code)
                .border_1()
                .border_color(theme.border)
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg)
                .when(show_raw, |this| this.aria_label(body))
                .child(body_view)
                .test_support(),
        )
        .test_support()
        .into_any_element()
}

fn meta_row(
    id: &str,
    label: String,
    value: Option<String>,
    theme: &MonoTheme,
    cx: &gpui_kit::App,
) -> Option<AnyElement> {
    value.map(|value| {
        div()
            .id(SharedString::from(format!("skill-meta-{id}")))
            .aria_label(label.clone())
            .child(meta_line(label, value, theme, cx))
            .test_support()
            .into_any_element()
    })
}

fn meta_line(
    label: String,
    value: String,
    theme: &MonoTheme,
    cx: &gpui_kit::App,
) -> impl IntoElement {
    div()
        .flex_row_dir(cx)
        .gap_2()
        .text_size(metrics::FONT_SIZE_SM)
        .child(div().text_color(theme.fg_2).child(label))
        .child(div().text_color(theme.fg).child(value))
}
