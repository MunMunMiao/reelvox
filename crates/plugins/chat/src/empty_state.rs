//! Provider gate and clean welcome hero with quick-prompt skill chips.

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, FontWeight, IntoElement, Rems, Role, SharedString, div, rems};
use rv_ui_kit::theme::metrics;

use super::ChatView;
use super::composer::render_composer;
use rv_components::{
    EmptyDensity, EmptyState, Icon, InteractiveSurface, MonoButton, MonoButtonVariant, SurfaceCard,
    disclosure_chevron,
};

/// Sparkles glyph beside the empty-state title.
const HERO_ICON_SIZE: Rems = rems(24. / rv_core::REM_BASE_PX);

pub(crate) fn render_provider_missing(pane: &ChatView, cx: &mut Context<ChatView>) -> AnyElement {
    let theme = pane.theme(cx);
    let title = pane.t(cx, "agent.provider.title");
    let body = pane.t(cx, "agent.provider.body");
    let link = pane.t(cx, "agent.provider.link");
    div()
        .flex_1()
        .w_full()
        .min_h_0()
        .max_w(super::TRANSCRIPT_MAX_W)
        .mx_auto()
        .p(metrics::SPACE_16)
        .child(
            EmptyState::new(
                "chat-provider-missing",
                IconName::SlidersHorizontal,
                title,
                body,
                theme,
            )
            .density(EmptyDensity::Compact)
            .action(
                MonoButton::new("chat-open-provider-settings", link)
                    .variant(MonoButtonVariant::Primary)
                    .build(&theme, cx)
                    .on_click(
                        cx.listener(|pane, _, _, cx| pane.open_settings_tab("providers", cx)),
                    ),
            ),
        )
        .into_any_element()
}

pub(crate) fn render_empty_hero(
    pane: &ChatView,
    window: &mut gpui_kit::Window,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let theme = pane.theme(cx);
    let title = pane.t(cx, "agent.empty.titleGlobal");
    let starters: Vec<_> = pane
        .effective_skills()
        .filter(|skill| !pane.chat.attached_skills.contains(&skill.name))
        .take(3)
        .cloned()
        .collect();
    div()
        .id("chat-empty-state")
        .test_support()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex()
        .flex_col()
        .aria_label(SharedString::from(title.clone()))
        .child(
            div()
                .id("chat-empty-hero-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .items_center()
                .px(metrics::SPACE_12)
                .py(metrics::SPACE_16)
                .child(
                    div()
                        .max_w(super::TRANSCRIPT_MAX_W)
                        .w_full()
                        .my_auto()
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(metrics::SPACE_16)
                        .child(
                            div()
                                .flex_row_dir(cx)
                                .items_center()
                                .justify_center()
                                .gap(metrics::SPACE_10)
                                .child(
                                    Icon::new(IconName::Sparkles)
                                        .size(HERO_ICON_SIZE)
                                        .text_color(theme.accent),
                                )
                                .child(
                                    div()
                                        .text_size(metrics::FONT_SIZE_2XL)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.fg)
                                        .text_center()
                                        .child(title.clone().test_text(title)),
                                ),
                        )
                        .child(render_composer(pane, window, cx))
                        .when(!starters.is_empty(), |this| {
                            this.child(
                                div()
                                    .id("chat-starter-skills")
                                    .test_support()
                                    .role(Role::Group)
                                    .aria_label(pane.t(cx, "agent.composer.slashLabel"))
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .gap(metrics::SPACE_6)
                                    .children(starters.into_iter().map(|skill| {
                                        let label = pane.t_args(
                                            cx,
                                            "agent.composer.skill",
                                            &[("name", &skill.name)],
                                        );
                                        let skill_name = skill.name.clone();
                                        InteractiveSurface::new(
                                            format!(
                                                "chat-starter-skill-{}",
                                                super::skill_key(&skill)
                                            ),
                                            theme,
                                        )
                                        .disabled(pane.busy_action)
                                        .w_full()
                                        .min_w_0()
                                        .rounded(metrics::RADIUS_MD)
                                        .accessibility_label(label)
                                        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(move |pane, _, window, cx| {
                                            cx.stop_propagation();
                                            pane.pick_skill(skill_name.clone(), cx);
                                            pane.composer
                                                .update(cx, |input, cx| input.focus(window, cx));
                                        }))
                                        .child(
                                            SurfaceCard::subtle(theme)
                                                .w_full()
                                                .px(metrics::SPACE_12)
                                                .py(metrics::SPACE_8)
                                                .flex_row_dir(cx)
                                                .items_center()
                                                .justify_between()
                                                .gap(metrics::SPACE_8)
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .flex_row_dir(cx)
                                                        .items_center()
                                                        .gap(metrics::SPACE_8)
                                                        .child(
                                                            Icon::new(IconName::Sparkles)
                                                                .small()
                                                                .text_color(theme.accent),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .text_size(metrics::FONT_SIZE_SM)
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(theme.fg)
                                                                .child(
                                                                    skill
                                                                        .name
                                                                        .clone()
                                                                        .test_text(skill.name),
                                                                ),
                                                        )
                                                        .when(!skill.description.is_empty(), |row| {
                                                            row.child(
                                                                div()
                                                                    .flex_1()
                                                                    .min_w_0()
                                                                    .overflow_hidden()
                                                                    .whitespace_nowrap()
                                                                    .text_ellipsis()
                                                                    .text_size(metrics::FONT_SIZE_XS)
                                                                    .text_color(theme.fg_3)
                                                                    .text_start(cx)
                                                                    .child(
                                                                        skill
                                                                            .description
                                                                            .clone()
                                                                            .test_text(
                                                                                skill.description,
                                                                            ),
                                                                    ),
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    Icon::new(disclosure_chevron(false, cx))
                                                        .xsmall()
                                                        .text_color(theme.fg_3),
                                                ),
                                        )
                                    })),
                            )
                        }),
                ),
        )
        .into_any_element()
}
