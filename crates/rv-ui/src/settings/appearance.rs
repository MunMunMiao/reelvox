//! Appearance & Language tab: regionless language selector, light/dark mode, UI font size,
//! and the 4 swatchless archival color themes.

use gpui_kit::base::RadioGroup;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, IntoElement, SharedString, Window, div, px};
use rv_components::{
    ControlSize, FieldRow, MonoSelect, MonoSelectItem, SectionHeader, SettingsCard,
    ThemePreviewCard,
};
use rv_core::{ColorThemeId, ThemePreference, UiFontSize};
use rv_plugin_api::settings::segmented_tabs_control;
use rv_ui_kit::theme::metrics;

use super::SettingsDialogView;

const THEME_GRID_TWO_COL_MIN_W: f32 = 640.;
const LOCALE_SELECT_W: gpui_kit::Pixels = px(196.);

pub(super) type LocaleChoice = MonoSelectItem<rv_core::Locale>;

pub(super) fn locale_choice(locale: rv_core::Locale) -> LocaleChoice {
    LocaleChoice::new(
        format!("settings-locale-{}", locale.code()),
        locale.display_name(),
        locale,
    )
}

fn theme_grid_cols(dialog_width: f32) -> u16 {
    if dialog_width >= THEME_GRID_TWO_COL_MIN_W {
        2
    } else {
        1
    }
}

pub(super) fn render_rows(
    view: &mut SettingsDialogView,
    dialog_width: f32,
    window: &mut Window,
    cx: &mut Context<SettingsDialogView>,
) -> Vec<AnyElement> {
    let state = view.state.clone();
    let (theme, locale, settings_theme, active_color_theme, active_font_size, rtl) = {
        let snapshot = state.read(cx);
        (
            snapshot.mono_theme(),
            snapshot.locale(),
            snapshot.settings().theme,
            snapshot.color_theme(),
            snapshot.ui_font_size(),
            snapshot.is_rtl(),
        )
    };
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
    let highlighted = view.highlighted_item.clone();
    let mark = |id: &str| highlighted.as_deref() == Some(id);
    let mut rows = Vec::new();

    view.reveal_row(&view.scroll, "appearance", rows.len());
    rows.push(
        SectionHeader::new(
            "settings-appearance-mode",
            text("settings.general.appearanceGroup"),
            theme,
        )
        .highlighted(mark("appearance"))
        .into_any_element(),
    );

    if view.locale_select.read(cx).selected_value() != Some(&locale) {
        view.locale_select.update(cx, |select, cx| {
            select.set_selected_value(&locale, window, cx);
        });
    }
    let locale_control = MonoSelect::new(&view.locale_select, theme)
        .id("settings-locale-trigger")
        .size(ControlSize::Default)
        .accessibility_label(text("settings.general.language"))
        .w(LOCALE_SELECT_W);
    let language_row = FieldRow::new("language", text("settings.general.language"), theme)
        .highlighted(mark("language"))
        .control(locale_control);

    let mode_state = state.clone();
    let appearance = segmented_tabs_control(
        (
            "settings-theme-options",
            text("settings.general.appearance"),
        ),
        [
            (
                "settings-theme-system",
                text("shell.theme.system"),
                ThemePreference::System,
            ),
            (
                "settings-theme-light",
                text("shell.theme.light"),
                ThemePreference::Light,
            ),
            (
                "settings-theme-dark",
                text("shell.theme.dark"),
                ThemePreference::Dark,
            ),
        ],
        settings_theme,
        &theme,
        move |pref, cx| mode_state.update(cx, |state, cx| state.set_theme(pref, cx)),
    );
    let theme_row = FieldRow::new("theme", text("settings.general.appearance"), theme)
        .highlighted(mark("theme"))
        .control(appearance);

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
    let font_size_row = FieldRow::new("font-size", text("settings.appearance.fontSize"), theme)
        .highlighted(mark("font-size"))
        .control(font_size_control);

    view.reveal_row(&view.scroll, "language", rows.len());
    view.reveal_row(&view.scroll, "theme", rows.len());
    view.reveal_row(&view.scroll, "font-size", rows.len());
    rows.push(
        SettingsCard::new("settings-appearance-card", theme)
            .inset_x(super::settings_inset_x(dialog_width))
            .field_rows([language_row, theme_row, font_size_row])
            .into_any_element(),
    );

    let any_theme_highlighted = mark("color-themes")
        || ColorThemeId::ALL
            .iter()
            .any(|candidate| mark(&format!("color-theme-{}", candidate.as_str())));
    view.reveal_row(&view.scroll, "color-themes", rows.len());
    rows.push(
        SectionHeader::new(
            "settings-appearance-themes",
            text("settings.appearance.themesGroup"),
            theme,
        )
        .highlighted(any_theme_highlighted)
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
        let name = rv_i18n::color_theme_label(locale, candidate).to_owned();
        let is_default = candidate == ColorThemeId::ArchivalStone;
        let col = index % usize::from(cols);
        let col_start = if rtl {
            (usize::from(cols) - col) as i16
        } else {
            col as i16 + 1
        };
        let row_start = (index / usize::from(cols)) as i16 + 1;
        let card_state = state.clone();

        let mut card = ThemePreviewCard::new(
            SharedString::from(format!("settings-color-theme-{}", candidate.as_str())),
            name,
            candidate,
            theme,
        )
        .checked(selected)
        .preview_dark(theme.is_dark)
        .show_preview(false)
        .set_position(index + 1, ColorThemeId::ALL.len())
        .on_select(move |_, cx| {
            card_state.update(cx, |state, cx| state.set_color_theme(candidate, cx));
        });
        if is_default {
            card = card.default_badge(
                "settings-color-theme-default-badge",
                text("settings.appearance.defaultBadge"),
            );
        }

        grid = grid.child(
            div()
                .col_start(col_start)
                .row_start(row_start)
                .w_full()
                .min_w(px(0.))
                .child(card),
        );
    }

    rows.push(
        div()
            .px(super::settings_inset_x(dialog_width))
            .pt(metrics::SPACE_12)
            .pb(metrics::SPACE_24)
            .w_full()
            .child(grid)
            .into_any_element(),
    );

    rows
}
