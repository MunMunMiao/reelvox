//! `+ Add Block` palette popover content for Edit Layout mode.

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, IntoElement, ParentElement, SharedString, Styled, div, px,
};
use rv_plugin_api::SurfaceKind;
use rv_ui_kit::components::{BadgeVariant, EmptyDensity, EmptyState, MonoMenuRow, StatusBadge};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::plugins::PluginRegistry;
use crate::state::WorkbenchState;

const PALETTE_MIN_W: gpui_kit::Pixels = px(260.);
const PALETTE_MAX_W: gpui_kit::Pixels = px(340.);
const PALETTE_LIST_MAX_H: gpui_kit::Pixels = px(320.);

/// Renders the `+ Add Block` launcher list inside an `AnchoredPopover`.
pub(crate) struct PalettePopoverContent;

impl PalettePopoverContent {
    pub(crate) fn render(
        state: &Entity<WorkbenchState>,
        theme: &MonoTheme,
        on_pick: impl Fn(&'static str, &mut gpui_kit::Window, &mut App) + Clone + 'static,
        cx: &App,
    ) -> AnyElement {
        let workbench = state.read(cx);
        let locale = workbench.locale();
        let launchers = PluginRegistry::global(cx).available_launchers(workbench.workspace());
        let empty_label = workbench.t("shell.layout.addBlockEmpty");

        let list = if launchers.is_empty() {
            div()
                .p(metrics::SPACE_16)
                .child(
                    EmptyState::new(
                        "palette-empty",
                        IconName::LayoutGrid,
                        empty_label,
                        SharedString::default(),
                        *theme,
                    )
                    .density(EmptyDensity::Compact),
                )
                .into_any_element()
        } else {
            div()
                .id("palette-launcher-list")
                .max_h(PALETTE_LIST_MAX_H)
                .overflow_y_scroll()
                .p(metrics::SPACE_4)
                .flex()
                .flex_col()
                .gap_0p5()
                .children(launchers.into_iter().map(|entry| {
                    let manifest = entry.manifest();
                    let entry_id = manifest.id;
                    let title = rv_i18n::t(locale, manifest.name_key).to_owned();
                    let span = match manifest.surface {
                        SurfaceKind::CanvasBlock { default_span } => default_span,
                        SurfaceKind::ToolWindow { .. } => (8, 6),
                    };
                    let span_label = format!("{}×{}", span.0, span.1);
                    let on_pick = on_pick.clone();
                    MonoMenuRow::new(
                        SharedString::from(format!("palette-add-{entry_id}")),
                        title,
                        *theme,
                    )
                    .icon(manifest.icon)
                    .trailing(
                        StatusBadge::new(
                            SharedString::from(format!("palette-span-{entry_id}")),
                            span_label,
                            BadgeVariant::Neutral,
                            *theme,
                        )
                        .into_any_element(),
                    )
                    .on_click(move |_, window, cx| {
                        on_pick(entry_id, window, cx);
                    })
                }))
                .test_support()
                .into_any_element()
        };

        div()
            .id("palette-popover-body")
            .min_w(PALETTE_MIN_W)
            .max_w(PALETTE_MAX_W)
            .flex()
            .flex_col()
            .bg(theme.bg_elev)
            .rounded(metrics::RADIUS_MD)
            .child(list)
            .test_support()
            .into_any_element()
    }
}
