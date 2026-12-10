use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Entity, IntoElement, ParentElement, Styled, div};
use rv_core::{LibraryQuery, LibraryView};
use rv_i18n::t;
use rv_plugin_api::PluginHost;
use rv_ui_kit::components::{
    EmptyDensity, EmptyState, MonoButton, MonoButtonSize, MonoButtonVariant,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::state::LibraryState;

pub(super) struct EmptyOverlayPaint<'a> {
    pub(super) state: &'a Entity<LibraryState>,
    pub(super) host: &'a PluginHost,
    pub(super) theme: &'a MonoTheme,
    pub(super) locale: rv_core::Locale,
    pub(super) is_loading: bool,
    pub(super) error: Option<&'a str>,
    pub(super) query: &'a LibraryQuery,
    pub(super) active_worklist_id: Option<i64>,
}

pub(super) fn render_empty_or_state_overlay(
    paint: EmptyOverlayPaint<'_>,
    cx: &gpui_kit::App,
) -> AnyElement {
    let EmptyOverlayPaint {
        state,
        host,
        theme,
        locale,
        is_loading,
        error,
        query,
        active_worklist_id,
    } = paint;
    if is_loading {
        let label = t(locale, "library.table.loading");
        return div()
            .id("library-loading-state")
            .size_full()
            .flex_row_dir(cx)
            .items_center()
            .justify_center()
            .child(
                EmptyState::new("library-empty-loading", IconName::Music, label, "", *theme)
                    .density(EmptyDensity::Compact),
            )
            .test_support()
            .into_any_element();
    }

    if let Some(err) = error {
        let state_retry = state.clone();
        return div()
            .id("library-error-state")
            .size_full()
            .flex_row_dir(cx)
            .items_center()
            .justify_center()
            .child(
                EmptyState::new(
                    "library-empty-error",
                    IconName::TriangleAlert,
                    t(locale, "library.error.title"),
                    format!("{}\n{err}", t(locale, "library.error.body")),
                    *theme,
                )
                .density(EmptyDensity::Compact)
                .action(
                    MonoButton::new("library-retry-btn", t(locale, "library.error.retry"))
                        .variant(MonoButtonVariant::Secondary)
                        .size(MonoButtonSize::Xs)
                        .build_base(theme)
                        .on_click(move |_, _, cx| {
                            state_retry.update(cx, LibraryState::reload);
                        }),
                ),
            )
            .test_support()
            .into_any_element();
    }

    let search_active = query
        .text
        .as_deref()
        .is_some_and(|text| !text.trim().is_empty());
    let has_filter_fields = query
        .filters
        .as_ref()
        .is_some_and(|f| f.has_cover.is_some() || f.format.is_some());
    let view_filtered = matches!(
        query.view,
        Some(LibraryView::NeedsAttention | LibraryView::RecentlyAdded)
    );

    if search_active || has_filter_fields || view_filtered {
        let (title, mut body) = if search_active {
            (
                t(locale, "library.empty.search.title"),
                t(locale, "library.empty.search.body").to_owned(),
            )
        } else if matches!(query.view, Some(LibraryView::NeedsAttention)) {
            (
                t(locale, "library.empty.view.title"),
                t(locale, "library.empty.view.attention").to_owned(),
            )
        } else if matches!(query.view, Some(LibraryView::RecentlyAdded)) {
            (
                t(locale, "library.empty.view.title"),
                t(locale, "library.empty.view.recent").to_owned(),
            )
        } else {
            (
                t(locale, "library.empty.view.title"),
                t(locale, "library.empty.view.filtered").to_owned(),
            )
        };
        if search_active {
            let quoted = query.text.as_deref().unwrap_or("").trim();
            body = format!("{body} \"{quoted}\"");
        }
        let mut actions = Vec::new();
        if search_active {
            let host_search = host.clone();
            let state_search = state.clone();
            actions.push(
                MonoButton::new(
                    "library-clear-search-btn",
                    t(locale, "library.empty.clearSearch"),
                )
                .variant(MonoButtonVariant::Secondary)
                .size(MonoButtonSize::Xs)
                .build_base(theme)
                .on_click(move |_, _, cx| {
                    host_search.services().set_search_query(None, cx);
                    state_search.update(cx, LibraryState::clear_filters);
                })
                .into_any_element(),
            );
        }
        if has_filter_fields {
            let state_clear = state.clone();
            actions.push(
                MonoButton::new(
                    "library-clear-filters-btn",
                    t(locale, "library.empty.clearFilters"),
                )
                .variant(MonoButtonVariant::Secondary)
                .size(MonoButtonSize::Xs)
                .build_base(theme)
                .on_click(move |_, _, cx| {
                    state_clear.update(cx, LibraryState::clear_filters);
                })
                .into_any_element(),
            );
        }

        let _ = "".test_text("");
        return div()
            .id("library-no-matches-state")
            .size_full()
            .flex_row_dir(cx)
            .items_center()
            .justify_center()
            .child(
                EmptyState::new(
                    "library-empty-no-matches",
                    if search_active {
                        IconName::SearchX
                    } else {
                        IconName::Music
                    },
                    title,
                    body,
                    *theme,
                )
                .density(EmptyDensity::Compact)
                .action(
                    div()
                        .w_full()
                        .flex_row_dir(cx)
                        .flex_wrap()
                        .justify_center()
                        .gap(metrics::SPACE_8)
                        .children(actions),
                ),
            )
            .test_support()
            .into_any_element();
    }

    let host_files = host.clone();
    let host_folder = host.clone();
    let actions = div()
        .w_full()
        .flex_row_dir(cx)
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(metrics::SPACE_8)
        .child(
            MonoButton::new(
                "library-import-files-btn",
                t(locale, "library.import.addFiles"),
            )
            .variant(MonoButtonVariant::Primary)
            .size(MonoButtonSize::Xs)
            .build_base(theme)
            .on_click(move |_, _, cx| {
                host_files
                    .services()
                    .open_import_files_dialog(active_worklist_id, cx);
            }),
        )
        .child(
            MonoButton::new(
                "library-import-folder-btn",
                t(locale, "library.import.addFolder"),
            )
            .variant(MonoButtonVariant::Secondary)
            .size(MonoButtonSize::Xs)
            .build_base(theme)
            .on_click(move |_, _, cx| {
                host_folder
                    .services()
                    .open_import_folder_dialog(active_worklist_id, cx);
            }),
        );

    div()
        .id("library-empty-state")
        .size_full()
        .flex_row_dir(cx)
        .items_center()
        .justify_center()
        .child(
            EmptyState::new(
                "library-empty-view",
                IconName::Music,
                t(locale, "library.import.title"),
                t(locale, "library.import.body"),
                *theme,
            )
            .action(actions),
        )
        .test_support()
        .into_any_element()
}
