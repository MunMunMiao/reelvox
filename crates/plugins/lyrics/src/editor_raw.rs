//! Raw LRC / plain-text editing surface and the shared bottom save bar.

use rv_ui_kit::components::MonoTextarea;
use std::rc::Rc;

use gpui_kit::base::{Disableable as _, LogicalStyledExt};
use gpui_kit::component::input::TextareaState;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, IntoElement, ParentElement, Rems, SharedString, Styled, Window, div,
    px, rems,
};
use rv_media::lyrics::{LyricsSaveBlockReason, LyricsWritePlan};
use rv_plugin_api::PluginHost;
use rv_ui_kit::components::{
    AlertBanner, AlertTone, BadgeVariant, MonoButton, MonoButtonSize, MonoButtonVariant,
    StatusBadge,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

/// Keeps the editor usable when the dock pane is short.
const TEXTAREA_MIN_H: Rems = rems(120. / rv_core::REM_BASE_PX);

/// Callbacks for the raw editor's utility row.
pub(crate) struct TextEditorHandlers {
    pub on_import: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_export: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_sort: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_clear: Rc<dyn Fn(&mut Window, &mut App)>,
}

pub(crate) fn render_text_editor(
    textarea: &Entity<TextareaState>,
    synced: bool,
    handlers: TextEditorHandlers,
    theme: &MonoTheme,
    host: &PluginHost,
    cx: &App,
) -> AnyElement {
    let mut toolbar = div()
        .id("lyrics-raw-toolbar")
        .flex_row_dir(cx)
        .flex_wrap()
        .items_center()
        .gap(metrics::SPACE_4)
        .pb(metrics::SPACE_6)
        .child(
            MonoButton::new(
                if synced {
                    "lyrics-raw-import"
                } else {
                    "lyrics-plain-import"
                },
                host.t(
                    if synced {
                        "lyrics.editor.importLrc"
                    } else {
                        "lyrics.editor.importTxt"
                    },
                    cx,
                ),
            )
            .variant(MonoButtonVariant::Secondary)
            .size(MonoButtonSize::Xs)
            .build(theme, cx)
            .on_click({
                let handler = handlers.on_import.clone();
                move |_, window, cx| handler(window, cx)
            }),
        );
    if synced {
        toolbar = toolbar
            .child(
                MonoButton::new("lyrics-raw-export", host.t("lyrics.editor.exportLrc", cx))
                    .variant(MonoButtonVariant::Ghost)
                    .size(MonoButtonSize::Xs)
                    .build(theme, cx)
                    .on_click({
                        let handler = handlers.on_export.clone();
                        move |_, window, cx| handler(window, cx)
                    }),
            )
            .child(
                MonoButton::new("lyrics-raw-sort", host.t("lyrics.editor.sortByTime", cx))
                    .variant(MonoButtonVariant::Ghost)
                    .size(MonoButtonSize::Xs)
                    .build(theme, cx)
                    .on_click({
                        let handler = handlers.on_sort.clone();
                        move |_, window, cx| handler(window, cx)
                    }),
            );
    } else {
        toolbar = toolbar.child(
            MonoButton::new("lyrics-plain-clear", host.t("lyrics.editor.clearAll", cx))
                .variant(MonoButtonVariant::Ghost)
                .size(MonoButtonSize::Xs)
                .build(theme, cx)
                .on_click({
                    let handler = handlers.on_clear.clone();
                    move |_, window, cx| handler(window, cx)
                }),
        );
    }

    let mono = rv_ui_kit::theme::mono_font_family(cx);
    div()
        .id("lyrics-text-editor")
        .size_full()
        .flex()
        .flex_col()
        .child(toolbar)
        .child(
            MonoTextarea::new(textarea, *theme)
                .id("lyrics-editor-textarea")
                .aria_label(host.t("lyrics.name", cx))
                .flex_1()
                .min_h(TEXTAREA_MIN_H)
                .w_full()
                .when(synced, |editor| editor.font_family(mono)),
        )
        .into_any_element()
}

/// Bottom bar props: the pure write plan plus the editor's transient state.
pub(crate) struct SaveBarProps<'a> {
    pub plan: Option<&'a LyricsWritePlan>,
    pub dirty: bool,
    pub saving: bool,
}

pub(crate) struct SaveBarHandlers {
    pub on_revert: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_exit: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_save: Rc<dyn Fn(&mut Window, &mut App)>,
}

pub(crate) fn render_save_bar(
    props: SaveBarProps<'_>,
    handlers: SaveBarHandlers,
    theme: &MonoTheme,
    host: &PluginHost,
    cx: &App,
) -> AnyElement {
    let can_save = props.plan.is_some_and(|plan| plan.can_save);
    let blocked = props
        .plan
        .and_then(|plan| plan.block_reason)
        .map(|reason| host.t(block_reason_key(reason), cx));
    let target = props
        .plan
        .map_or_else(String::new, |plan| plan.target_badge.clone());
    let target_label = if target.is_empty() {
        host.t("lyrics.editor.targetClear", cx)
    } else {
        format!(
            "{} {target}",
            if gpui_kit::base::LayoutDirection::global(cx).is_rtl() {
                "←"
            } else {
                "→"
            }
        )
    };

    let mut bar = div()
        .id("lyrics-save-bar")
        .flex_row_dir(cx)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(metrics::SPACE_8)
        .pt(metrics::SPACE_8)
        .border_t(px(1.))
        .border_color(theme.border);
    bar = bar.child(StatusBadge::new(
        "lyrics-target-badge",
        target_label,
        if blocked.is_some() {
            BadgeVariant::Warn
        } else {
            BadgeVariant::Neutral
        },
        *theme,
    ));
    bar = bar.child(
        div()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_4)
            .child(
                MonoButton::new("lyrics-revert-btn", host.t("lyrics.editor.revert", cx))
                    .variant(MonoButtonVariant::Ghost)
                    .size(MonoButtonSize::Xs)
                    .build(theme, cx)
                    .disabled(!props.dirty)
                    .on_click({
                        let handler = handlers.on_revert.clone();
                        move |_, window, cx| handler(window, cx)
                    }),
            )
            .child(
                MonoButton::new("lyrics-exit-edit-btn", host.t("lyrics.editor.exit", cx))
                    .variant(MonoButtonVariant::Secondary)
                    .size(MonoButtonSize::Xs)
                    .build(theme, cx)
                    .on_click({
                        let handler = handlers.on_exit.clone();
                        move |_, window, cx| handler(window, cx)
                    }),
            )
            .child(
                MonoButton::new("lyrics-save-btn", host.t("lyrics.editor.save", cx))
                    .variant(MonoButtonVariant::Primary)
                    .size(MonoButtonSize::Xs)
                    .build(theme, cx)
                    .disabled(!props.dirty || !can_save || props.saving)
                    .on_click({
                        let handler = handlers.on_save.clone();
                        move |_, window, cx| handler(window, cx)
                    }),
            ),
    );

    if let Some(message) = blocked {
        div()
            .id("lyrics-save-bar-wrap")
            .flex()
            .flex_col()
            .gap(metrics::SPACE_4)
            .pt(metrics::SPACE_6)
            .child(
                AlertBanner::new(
                    "lyrics-save-blocked",
                    AlertTone::Warn,
                    message,
                    SharedString::default(),
                    *theme,
                )
                .inline()
                .w_full(),
            )
            .child(bar)
            .into_any_element()
    } else {
        bar.into_any_element()
    }
}

pub(crate) fn block_reason_key(reason: LyricsSaveBlockReason) -> &'static str {
    match reason {
        LyricsSaveBlockReason::MissingTimestamps => "lyrics.editor.blockMissingTimestamps",
        LyricsSaveBlockReason::SidecarRequiresSynced => "lyrics.editor.blockSidecarRequiresSynced",
        LyricsSaveBlockReason::CueRequiresSynced => "lyrics.editor.blockCueRequiresSynced",
    }
}
