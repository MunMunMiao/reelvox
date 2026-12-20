//! Level-4 Built-in Skill detail (`SkillSourceKind::Builtin`): strictly single-view read-only (zero tabs).

use super::*;

pub(super) fn render_builtin_detail(
    view: &mut SkillsPage,
    name: &str,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<SkillsPage>,
) -> AnyElement {
    let summary = view.skills.detail.as_ref().map(|d| &d.summary).or_else(|| {
        view.skills
            .items
            .iter()
            .find(|s| s.source == SkillSourceKind::Builtin && s.name == name)
    });
    let title = summary
        .and_then(|s| s.display_name.clone())
        .filter(|dn| !dn.trim().is_empty())
        .unwrap_or_else(|| name.to_owned());

    let readonly_badge = StatusBadge::new(
        "skill-builtin-readonly-badge",
        text("skills.readonlyBadge"),
        BadgeVariant::Neutral,
        *theme,
    );

    let body = if let Some(detail) = &view.skills.detail {
        let slug = entity_id_suffix(&detail.summary.name);
        let has_meta = !detail.summary.description.trim().is_empty()
            || !detail.summary.allowed_tools.is_empty();
        let mut content = div()
            .id("skill-builtin-preview")
            .test_support()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12);
        if has_meta {
            let mut meta_card = SurfaceCard::subtle(*theme)
                .id("skill-builtin-meta-header")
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
                    chips = chips.child(InlineCodeChip::new(tool.clone(), *theme).id(format!(
                        "skill-builtin-tool-{slug}-{}",
                        entity_id_suffix(tool)
                    )));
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
            content = content.child(meta_card);
        }
        content
            .child(MarkdownText::new(
                format!("skill-builtin-md-{slug}"),
                detail.body.clone(),
                *theme,
            ))
            .into_any_element()
    } else if let Some(err) = view.skills.error.clone() {
        err_banner("skill-builtin-error", err, theme)
    } else {
        LoadingRow::new("skill-builtin-loading", text("skills.loading"), *theme).into_any_element()
    };

    let back_entity = cx.entity();
    DetailPageScaffold::new(
        "skills-workbench",
        "skills-builtin-detail-back",
        text("skills.back"),
        title,
        "skill-builtin-scroll",
        view.skills.detail_scroll.clone(),
        *theme,
    )
    .title_badge(readonly_badge)
    .on_back(move |_, window, cx| {
        back_entity.update(cx, |this, cx| exit_skill_detail(this, window, cx));
    })
    .body_child(body)
    .into_any_element()
}
