//! Step `1 · 写词` full-area write-first lyrics surface and the shared bottom save bar.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LayoutDirection, LogicalStyledExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, IntoElement, ParentElement, Rems, SharedString, Styled, Window, div,
    px, rems,
};
use rv_components::{
    AlertBanner, AlertTone, BadgeVariant, ControlSize, Divider, DividerTone, Icon, MonoButton,
    MonoButtonVariant, MonoTextarea, StatusBadge, TextareaState,
};
use rv_media::lyrics::{LyricsSaveBlockReason, LyricsWritePlan};
use rv_plugin_api::PluginHost;
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family};

/// Keeps the editor usable when the tool window or pane is short.
const TEXTAREA_MIN_H: Rems = rems(140. / rv_core::REM_BASE_PX);

/// Callbacks for Step `1 · 写词`'s utility row.
pub(crate) struct WriteStepHandlers {
    pub on_import: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_clean_blank_lines: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_export: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_enter_sync: Rc<dyn Fn(&mut Window, &mut App)>,
}

pub(crate) fn render_write_step(
    textarea: &Entity<TextareaState>,
    has_timestamps: bool,
    handlers: WriteStepHandlers,
    theme: &MonoTheme,
    host: &PluginHost,
    cx: &App,
) -> AnyElement {
    let mut left_actions = div()
        .flex_row_dir(cx)
        .flex_wrap()
        .items_center()
        .gap(metrics::SPACE_4)
        .child(
            MonoButton::new("lyrics-write-import", host.t("lyrics.editor.importLrc", cx))
                .variant(MonoButtonVariant::Secondary)
                .size(ControlSize::Compact)
                .icon(IconName::FolderOpen)
                .build(theme, cx)
                .on_click({
                    let handler = handlers.on_import.clone();
                    move |_, window, cx| handler(window, cx)
                }),
        )
        .child(
            MonoButton::new(
                "lyrics-write-clean-lines",
                host.t("lyrics.editor.cleanBlankLines", cx),
            )
            .variant(MonoButtonVariant::Ghost)
            .size(ControlSize::Compact)
            .build(theme, cx)
            .on_click({
                let handler = handlers.on_clean_blank_lines.clone();
                move |_, window, cx| handler(window, cx)
            }),
        );

    if has_timestamps {
        left_actions = left_actions.child(
            MonoButton::new("lyrics-raw-export", host.t("lyrics.editor.exportLrc", cx))
                .variant(MonoButtonVariant::Ghost)
                .size(ControlSize::Compact)
                .build(theme, cx)
                .on_click({
                    let handler = handlers.on_export.clone();
                    move |_, window, cx| handler(window, cx)
                }),
        );
    }

    let enter_sync_label = host
        .t("lyrics.editor.enterSync", cx)
        .trim_end_matches(['→', '←', ' '])
        .to_owned();
    let enter_arrow = if LayoutDirection::global(cx).is_rtl() {
        IconName::ArrowLeft
    } else {
        IconName::ArrowRight
    };
    let enter_sync = MonoButton::new("lyrics-enter-sync", enter_sync_label)
        .variant(MonoButtonVariant::Secondary)
        .size(ControlSize::Compact)
        .build(theme, cx)
        .child(Icon::new(enter_arrow).xsmall())
        .on_click({
            let handler = handlers.on_enter_sync;
            move |_, window, cx| handler(window, cx)
        });

    let toolbar = div()
        .id("lyrics-write-toolbar")
        .flex_row_dir(cx)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(metrics::SPACE_6)
        .pb(metrics::SPACE_6)
        .child(left_actions)
        .child(enter_sync);

    let mono = mono_font_family(cx);
    div()
        .id("lyrics-text-editor")
        .flex_1()
        .min_h(px(0.))
        .w_full()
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
                .when(has_timestamps, |editor| editor.font_family(mono)),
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
    let badge_variant = if blocked.is_some() {
        BadgeVariant::Warn
    } else {
        BadgeVariant::Neutral
    };
    let target_indicator: AnyElement = if target.is_empty() {
        StatusBadge::new(
            "lyrics-target-badge",
            host.t("lyrics.editor.targetClear", cx),
            badge_variant,
            *theme,
        )
        .into_any_element()
    } else {
        let arrow_icon = if LayoutDirection::global(cx).is_rtl() {
            IconName::ArrowLeft
        } else {
            IconName::ArrowRight
        };
        div()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_4)
            .child(Icon::new(arrow_icon).xsmall().text_color(theme.fg_3))
            .child(StatusBadge::new(
                "lyrics-target-badge",
                target,
                badge_variant,
                *theme,
            ))
            .into_any_element()
    };

    let bar = div()
        .id("lyrics-save-bar")
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(Divider::horizontal(*theme).tone(DividerTone::Default))
        .child(
            div()
                .w_full()
                .flex_row_dir(cx)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(metrics::SPACE_8)
                .child(target_indicator)
                .child(
                    div()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_4)
                        .child(
                            MonoButton::new(
                                "lyrics-revert-btn",
                                host.t("lyrics.editor.revert", cx),
                            )
                            .variant(MonoButtonVariant::Ghost)
                            .size(ControlSize::Compact)
                            .build(theme, cx)
                            .disabled(!props.dirty)
                            .on_click({
                                let handler = handlers.on_revert.clone();
                                move |_, window, cx| handler(window, cx)
                            }),
                        )
                        .child(
                            MonoButton::new(
                                "lyrics-exit-edit-btn",
                                host.t("lyrics.editor.exit", cx),
                            )
                            .variant(MonoButtonVariant::Secondary)
                            .size(ControlSize::Compact)
                            .build(theme, cx)
                            .on_click({
                                let handler = handlers.on_exit.clone();
                                move |_, window, cx| handler(window, cx)
                            }),
                        )
                        .child(
                            MonoButton::new("lyrics-save-btn", host.t("lyrics.editor.save", cx))
                                .variant(MonoButtonVariant::Primary)
                                .size(ControlSize::Compact)
                                .build(theme, cx)
                                .disabled(!props.dirty || !can_save || props.saving)
                                .on_click({
                                    let handler = handlers.on_save.clone();
                                    move |_, window, cx| handler(window, cx)
                                }),
                        ),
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
        LyricsSaveBlockReason::ReadOnlyEmbeddedSource => "lyrics.editor.blockReadOnlyEmbedded",
    }
}
