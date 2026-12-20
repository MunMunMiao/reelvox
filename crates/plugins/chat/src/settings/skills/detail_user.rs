//! Level-4 User Skill detail (`SkillSourceKind::User`): editable (`概览与元数据 | 正文编辑 | 预览`).

use super::*;

const TOOL_PICKER_MENU_MAX: gpui_kit::Pixels = px(280.);

pub(super) fn render_user_detail(
    view: &mut SkillsPage,
    existing_name: Option<&str>,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<SkillsPage>,
) -> AnyElement {
    let header_title = if let Some(name) = existing_name {
        let display = input_text(&view.skills.user_display_name, cx);
        if display.trim().is_empty() {
            name.to_owned()
        } else {
            display.trim().to_owned()
        }
    } else {
        text("skills.action.new")
    };
    let busy = view.skills.mutation_pending;
    let armed = view.skills.remove_armed;
    let enabled = view.skills.user_enabled;
    let tab = view.skills.user_tab;
    let selected_ix = match tab {
        UserSkillTab::Overview => 0,
        UserSkillTab::Editor => 1,
        UserSkillTab::Preview => 2,
    };
    let entity_for_tabs = cx.entity();
    let back_entity = cx.entity();
    let existing_owned = existing_name.map(str::to_owned);
    let save_existing = existing_owned.clone();

    let body = match tab {
        UserSkillTab::Overview => render_user_overview(view, theme, text, cx),
        UserSkillTab::Editor => render_user_editor(view, theme, text),
        UserSkillTab::Preview => render_user_preview(view, theme, cx),
    };

    let mut scaffold = DetailPageScaffold::new(
        "skills-workbench",
        "skills-user-detail-back",
        text("skills.back"),
        header_title,
        "skill-user-scroll",
        view.skills.detail_scroll.clone(),
        *theme,
    )
    .on_back(move |_, window, cx| {
        back_entity.update(cx, |this, cx| exit_skill_detail(this, window, cx));
    });

    if let Some(name) = existing_name {
        let del_name = name.to_owned();
        scaffold = scaffold.header_action(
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
        );
    }

    scaffold
        .header_action(
            MonoButton::new("skill-user-save-btn", text("skills.action.save"))
                .variant(MonoButtonVariant::Primary)
                .size(ControlSize::Default)
                .build(theme, cx)
                .disabled(busy)
                .on_click(cx.listener(move |this, _, window, cx| {
                    save_user_skill(this, save_existing.clone(), window, cx);
                })),
        )
        .header_action(
            MonoSwitch::new("skill-user-enabled-switch", *theme)
                .checked(enabled)
                .disabled(busy)
                .accessibility_label(text("skills.enabled.toggle"))
                .on_click(cx.listener(move |this, checked, _, cx| {
                    this.skills.user_enabled = *checked;
                    if let Some(name) = existing_owned.as_deref() {
                        set_enabled(this, name, *checked, cx);
                    }
                    cx.notify();
                })),
        )
        .tabs(
            "skill-user-tabs",
            vec![
                UnderlineTab::new("skill-user-tab-overview", text("skills.tabs.userOverview")),
                UnderlineTab::new("skill-user-tab-editor", text("skills.tabs.userEditor")),
                UnderlineTab::new("skill-user-tab-preview", text("skills.tabs.userPreview")),
            ],
            selected_ix,
            move |ix, _, cx| {
                entity_for_tabs.update(cx, |this, cx| {
                    this.skills.user_tab = match ix {
                        0 => UserSkillTab::Overview,
                        1 => UserSkillTab::Editor,
                        _ => UserSkillTab::Preview,
                    };
                    cx.notify();
                });
            },
        )
        .body_child(body)
        .into_any_element()
}

fn render_user_overview(
    view: &mut SkillsPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<SkillsPage>,
) -> AnyElement {
    let busy = view.skills.mutation_pending;
    let error = view.skills.error.clone();
    let slug_input = view.skills.user_slug.clone();
    let display_input = view.skills.user_display_name.clone();
    let desc_input = view.skills.user_description.clone();
    let selected_tools = view.skills.user_allowed_tools.clone();
    let mcp_tools = view.skills.available_mcp_tools.clone();
    let locale = view.host.services().locale(cx);

    let mut available_tools: Vec<(String, String)> = rv_ai::tool_names()
        .iter()
        .map(|&name| {
            let label = crate::message_parts::resolve_tool_label(locale, name);
            let display = if label == name {
                name.to_owned()
            } else {
                format!("{name} ({label})")
            };
            (name.to_owned(), display)
        })
        .collect();
    for mcp_tool in mcp_tools {
        if !available_tools.iter().any(|(name, _)| name == &mcp_tool) {
            available_tools.push((mcp_tool.clone(), mcp_tool));
        }
    }

    let picker_entity = cx.entity();
    let selected_for_menu = selected_tools.clone();
    let menu_theme = *theme;
    let add_tool_dropdown =
        MonoButton::new("skill-user-add-tool-btn", text("skills.field.addTool"))
            .variant(MonoButtonVariant::Secondary)
            .size(ControlSize::Compact)
            .build(theme, cx)
            .dropdown_caret(true)
            .disabled(busy)
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                available_tools.iter().cloned().fold(
                    menu.max_w(TOOL_PICKER_MENU_MAX)
                        .max_h(TOOL_PICKER_MENU_MAX)
                        .scrollable(true),
                    |menu, (tool_name, display_label)| {
                        let is_checked = selected_for_menu.iter().any(|t| t == &tool_name);
                        let target = tool_name.clone();
                        let entity = picker_entity.clone();
                        menu.item(
                            MonoPopupMenuItem::new(
                                SharedString::from(format!(
                                    "skill-user-tool-opt-{}",
                                    entity_id_suffix(&tool_name)
                                )),
                                SharedString::from(display_label),
                                menu_theme,
                            )
                            .checked(is_checked)
                            .on_click(move |_, _, cx| {
                                entity.update(cx, |this, cx| {
                                    if let Some(pos) = this
                                        .skills
                                        .user_allowed_tools
                                        .iter()
                                        .position(|item| item == &target)
                                    {
                                        this.skills.user_allowed_tools.remove(pos);
                                    } else {
                                        this.skills.user_allowed_tools.push(target.clone());
                                    }
                                    cx.notify();
                                });
                            }),
                        )
                    },
                )
            });

    let mut tools_chips = div()
        .id("skill-user-tools-picker")
        .test_support()
        .flex_row_dir(cx)
        .flex_wrap()
        .items_center()
        .gap(metrics::SPACE_4);
    for tool in &selected_tools {
        let remove_tool = tool.clone();
        tools_chips = tools_chips.child(
            MonoTagChip::new(
                format!("skill-user-tool-chip-{}", entity_id_suffix(tool)),
                tool.clone(),
                *theme,
            )
            .on_close(
                format!("skill-user-tool-remove-{}", entity_id_suffix(tool)),
                format!("Remove {remove_tool}"),
                cx.listener(move |this, _, _, cx| {
                    this.skills
                        .user_allowed_tools
                        .retain(|item| item != &remove_tool);
                    cx.notify();
                }),
            ),
        );
    }
    tools_chips = tools_chips.child(add_tool_dropdown);

    div()
        .id("skill-user-overview-form")
        .test_support()
        .role(Role::Form)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_16)
        .children(error.map(|err| err_banner("skill-user-error", err, theme)))
        .child(labeled_input_required(
            "skill-user-slug",
            text("skills.field.slug"),
            &slug_input,
            false,
            true,
            Some(("skill-user-slug-error", &view.skills.user_errors[0])),
            theme,
        ))
        .child(labeled_input(
            "skill-user-display-name",
            text("skills.field.displayName"),
            &display_input,
            false,
            None,
            theme,
        ))
        .child(labeled_input_required(
            "skill-user-description",
            text("skills.field.description"),
            &desc_input,
            false,
            true,
            Some(("skill-user-description-error", &view.skills.user_errors[1])),
            theme,
        ))
        .child(
            FormField::new(text("skills.field.allowedTools"), *theme)
                .id("skill-user-allowed-tools-field")
                .control(tools_chips),
        )
        .into_any_element()
}

fn render_user_editor(
    view: &SkillsPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
) -> AnyElement {
    let editor = view.skills.user_body.clone();
    div()
        .id("skill-user-editor-pane")
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            MonoTextarea::new(&editor, *theme)
                .id("skill-user-body-editor")
                .aria_label(text("skills.tabs.userEditor"))
                .height(USER_EDITOR_MIN_H),
        )
        .into_any_element()
}

fn render_user_preview(view: &SkillsPage, theme: &MonoTheme, cx: &App) -> AnyElement {
    let live_markdown = view.skills.user_body.read(cx).value().to_string();
    div()
        .id("skill-user-preview-pane")
        .test_support()
        .w_full()
        .child(MarkdownText::new(
            "skill-user-live-markdown",
            live_markdown,
            *theme,
        ))
        .into_any_element()
}
