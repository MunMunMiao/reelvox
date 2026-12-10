//! Appearance tab: light/dark mode, UI font size, and the 10 built-in color themes.

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, RadioGroup, TestSupportExt};
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, FontWeight, IntoElement, Pixels, SharedString, div, px};
use rv_core::{ColorThemeId, ThemePreference, UiFontSize};
use rv_plugin_api::settings::{segmented_tabs_control, segmented_tabs_with_icons};
use rv_ui_kit::components::badges::{BadgeVariant, StatusBadge};
use rv_ui_kit::components::{FieldRow, SectionHeader, SelectableCard};
use rv_ui_kit::theme::{MonoTheme, metrics};

use super::SettingsDialogView;

/// Dialog width breakpoint at or above which the color-theme picker uses two columns.
const THEME_GRID_TWO_COL_MIN_W: f32 = 640.;
/// Width of the miniature live workbench swatch inside each theme card.
const SWATCH_W: Pixels = px(48.);
/// Height of the miniature live workbench swatch inside each theme card.
const SWATCH_H: Pixels = px(34.);
/// Height of the top chrome strip inside the miniature workbench swatch.
const SWATCH_CHROME_H: Pixels = px(8.);
/// Diameter of the accent indicator dot inside the swatch chrome strip.
const SWATCH_DOT_SIZE: Pixels = px(4.);
/// Width of the left sidebar pane inside the miniature swatch's 3-pane bento body.
const SWATCH_SIDE_W: Pixels = px(11.);
/// Width of the accent pill pane inside the miniature swatch's 3-pane bento body.
const SWATCH_ACCENT_W: Pixels = px(10.);

fn theme_grid_cols(dialog_width: f32) -> u16 {
    if dialog_width >= THEME_GRID_TWO_COL_MIN_W {
        2
    } else {
        1
    }
}

/// Rows for the Appearance tab: mode, font size, and the 10 built-in color themes.
pub(super) fn render_rows(
    view: &mut SettingsDialogView,
    dialog_width: f32,
    cx: &mut Context<SettingsDialogView>,
) -> Vec<AnyElement> {
    let state = view.state.clone();
    let (theme, settings_theme, active_color_theme, active_font_size, is_dark, rtl) = {
        let snapshot = state.read(cx);
        (
            snapshot.mono_theme(),
            snapshot.settings().theme,
            snapshot.color_theme(),
            snapshot.ui_font_size(),
            snapshot.is_dark(),
            snapshot.is_rtl(),
        )
    };
    let locale = state.read(cx).locale();
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
    let highlighted = view.highlighted_item.clone();
    let mark = |id: &str| highlighted.as_deref() == Some(id);
    let mut rows = Vec::new();

    view.reveal_row(&view.scroll, "appearance", rows.len());
    rows.push(
        SectionHeader::new(
            "settings-appearance-mode",
            text("settings.appearance.modeGroup"),
            theme,
        )
        .highlighted(mark("appearance"))
        .into_any_element(),
    );

    view.reveal_row(&view.scroll, "theme", rows.len());
    let mode_state = state.clone();
    let appearance = segmented_tabs_with_icons(
        (
            "settings-theme-options",
            text("settings.general.appearance"),
        ),
        [
            (
                "settings-theme-system",
                text("shell.theme.system"),
                ThemePreference::System,
                Some(IconName::Monitor),
            ),
            (
                "settings-theme-light",
                text("shell.theme.light"),
                ThemePreference::Light,
                Some(IconName::Sun),
            ),
            (
                "settings-theme-dark",
                text("shell.theme.dark"),
                ThemePreference::Dark,
                Some(IconName::Moon),
            ),
        ],
        settings_theme,
        &theme,
        move |pref, cx| mode_state.update(cx, |state, cx| state.set_theme(pref, cx)),
    );
    rows.push(
        FieldRow::new("theme", text("settings.general.appearance"), theme)
            .hint(Some(text("settings.general.appearanceHint").into()))
            .highlighted(mark("theme"))
            .control(appearance)
            .into_any_element(),
    );

    view.reveal_row(&view.scroll, "font-size", rows.len());
    let font_state = state.clone();
    let font_size_control = segmented_tabs_control(
        (
            "settings-font-size-options",
            text("settings.appearance.fontSize"),
        ),
        [
            (
                "settings-font-size-compact",
                text("settings.appearance.fontSize.compact"),
                UiFontSize::Compact,
            ),
            (
                "settings-font-size-default",
                text("settings.appearance.fontSize.default"),
                UiFontSize::Default,
            ),
            (
                "settings-font-size-large",
                text("settings.appearance.fontSize.large"),
                UiFontSize::Large,
            ),
            (
                "settings-font-size-extra-large",
                text("settings.appearance.fontSize.extraLarge"),
                UiFontSize::ExtraLarge,
            ),
        ],
        active_font_size,
        &theme,
        move |size, cx| font_state.update(cx, |state, cx| state.set_ui_font_size(size, cx)),
    );
    rows.push(
        FieldRow::new("font-size", text("settings.appearance.fontSize"), theme)
            .hint(Some(text("settings.appearance.fontSizeHint").into()))
            .highlighted(mark("font-size"))
            .control(font_size_control)
            .into_any_element(),
    );

    view.reveal_row(&view.scroll, "color-themes", rows.len());
    rows.push(
        SectionHeader::new(
            "settings-appearance-themes",
            text("settings.appearance.themesGroup"),
            theme,
        )
        .highlighted(mark("color-themes"))
        .into_any_element(),
    );
    rows.push(
        div()
            .id("settings-appearance-themes-hint")
            .px(metrics::SPACE_24)
            .pt(metrics::SPACE_4)
            .pb(metrics::SPACE_10)
            .text_start(cx)
            .text_size(metrics::FONT_SIZE_SM)
            .text_color(theme.fg_3)
            .child(text("settings.appearance.themesHint"))
            .test_support()
            .into_any_element(),
    );

    for candidate in ColorThemeId::ALL {
        view.reveal_row(
            &view.scroll,
            &format!("color-theme-{}", candidate.as_str()),
            rows.len(),
        );
    }

    let cols = theme_grid_cols(dialog_width);
    let mut grid = RadioGroup::new("settings-color-theme-grid")
        .aria_label(text("settings.appearance.themesGroup"))
        .w_full()
        .grid()
        .grid_cols(cols)
        .gap(metrics::SPACE_10);

    for (index, candidate) in ColorThemeId::ALL.into_iter().enumerate() {
        let selected = candidate == active_color_theme;
        let item_id = format!("color-theme-{}", candidate.as_str());
        let search_matched = mark(&item_id) || mark("color-themes");
        let preview = MonoTheme::resolve(candidate, settings_theme, is_dark);
        let name = text(&format!("settings.theme.{}.name", candidate.as_str()));
        let desc = text(&format!("settings.theme.{}.desc", candidate.as_str()));
        let is_default = candidate == ColorThemeId::StudioStone;
        let default_badge = is_default.then(|| text("settings.appearance.defaultBadge"));
        let a11y_label = match &default_badge {
            Some(badge) => format!("{name} ({badge}) · {desc}"),
            None => format!("{name} · {desc}"),
        };
        let col = index % usize::from(cols);
        let col_start = if rtl {
            (usize::from(cols) - col) as i16
        } else {
            col as i16 + 1
        };
        let row_start = (index / usize::from(cols)) as i16 + 1;
        let card_state = state.clone();

        let swatch = div()
            .id(SharedString::from(format!(
                "settings-theme-swatch-{}",
                candidate.as_str()
            )))
            .w(SWATCH_W)
            .h(SWATCH_H)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(metrics::RADIUS_SM)
            .bg(preview.bg_canvas)
            // [DOMAIN_EXCEPTION] miniature theme preview swatch
            .border_1()
            .border_color(preview.card_border)
            .child(
                div()
                    .h(SWATCH_CHROME_H)
                    .w_full()
                    .flex_row_dir(cx)
                    .items_center()
                    .px(metrics::SPACE_4)
                    .bg(preview.bg_chrome)
                    .border_b(px(1.))
                    .border_color(preview.border)
                    .child(
                        div()
                            .size(SWATCH_DOT_SIZE)
                            .rounded_full()
                            .bg(preview.accent_fill),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .p(metrics::SPACE_2)
                    .flex_row_dir(cx)
                    .gap(metrics::SPACE_2)
                    .child(
                        div()
                            .w(SWATCH_SIDE_W)
                            .h_full()
                            .rounded(metrics::RADIUS_2XS)
                            .bg(preview.bg)
                            // [DOMAIN_EXCEPTION] miniature theme preview swatch
                            .border_1()
                            .border_color(preview.card_border),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .rounded(metrics::RADIUS_2XS)
                            .bg(preview.bg)
                            // [DOMAIN_EXCEPTION] miniature theme preview swatch
                            .border_1()
                            .border_color(preview.card_border),
                    )
                    .child(
                        div()
                            .w(SWATCH_ACCENT_W)
                            .h_full()
                            .rounded(metrics::RADIUS_2XS)
                            .bg(preview.accent_fill),
                    ),
            )
            .test_support();

        grid = grid.child(
            SelectableCard::new(
                SharedString::from(format!("settings-color-theme-{}", candidate.as_str())),
                theme,
            )
            .col_start(col_start)
            .row_start(row_start)
            .text_start(cx)
            .checked(selected)
            .highlighted(search_matched)
            .set_position(index + 1, ColorThemeId::ALL.len())
            .accessibility_label(a11y_label)
            .w_full()
            .min_w(px(0.))
            .overflow_hidden()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_12)
            .p(metrics::SPACE_12)
            .on_change(move |_, _, cx| {
                card_state.update(cx, |state, cx| state.set_color_theme(candidate, cx));
            })
            .child(swatch)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .when(rtl, |this| this.items_end())
                    .when(!rtl, |this| this.items_start())
                    .gap(metrics::SPACE_2)
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.))
                            .flex_row_dir(cx)
                            .flex_wrap()
                            .items_center()
                            .gap(metrics::SPACE_6)
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .text_start(cx)
                                    .text_size(metrics::FONT_SIZE_MD)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.fg)
                                    .child(name),
                            )
                            .when_some(default_badge, |row, badge| {
                                row.child(StatusBadge::new(
                                    "settings-color-theme-default-badge",
                                    badge,
                                    BadgeVariant::Ok,
                                    theme,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.))
                            .text_start(cx)
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(if search_matched && !selected {
                                theme.fg_2
                            } else {
                                theme.fg_3
                            })
                            .child(desc),
                    ),
            )
            .when(selected, |card| {
                card.child(
                    Icon::new(IconName::Check)
                        .size(metrics::ICON_SIZE_SM)
                        .flex_shrink_0()
                        .text_color(theme.accent),
                )
            }),
        );
    }

    rows.push(
        div()
            .px(metrics::SPACE_24)
            .pb(metrics::SPACE_24)
            .w_full()
            .child(grid)
            .into_any_element(),
    );

    rows
}
