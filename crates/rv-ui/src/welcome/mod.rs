//! Two-step description-free Welcome Walkthrough (Appearance + Initial Layout Presets).

mod presets;

pub(crate) use presets::{PRESET_CARDS, preset_menu_id};

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, RadioGroup, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FocusHandle, IntoElement, ParentElement, Pixels, Render,
    ScrollHandle, SharedString, Styled, Window, div, px,
};
use rv_components::{
    BadgeVariant, BrandMark, ControlSize, FieldRow, Icon, ModalFooter, MonoButton,
    MonoButtonVariant, MonoSegmentedTab, MonoSegmentedTabs, Panel, ScrollArea, SelectableCard,
    StatusBadge, SurfaceCard, ThemePreviewCard,
};
use rv_core::{ColorThemeId, LayoutPresetId, SUPPORTED_LOCALES, ThemePreference};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::state::WorkbenchState;

const WELCOME_MAX_W: Pixels = px(780.);
const THEME_GRID_COLS: usize = 2;
const LOCALE_GRID_COLS: usize = 5;
const PRESET_GRID_COLS: usize = 2;

/// Localized label for the 4 archival color themes (`rv_i18n::color_theme_label`).
pub(crate) fn archival_theme_label(locale: rv_core::Locale, id: ColorThemeId) -> String {
    rv_i18n::color_theme_label(locale, id).to_owned()
}

/// Full-window onboarding flow mounted under `ShellRoute::Welcome`.
pub struct WelcomeWalkthroughView {
    state: Entity<WorkbenchState>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    last_step: u8,
    _sub: gpui_kit::Subscription,
}

crate::impl_debug_non_exhaustive!(WelcomeWalkthroughView);

impl WelcomeWalkthroughView {
    pub fn new(state: Entity<WorkbenchState>, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe(&state, |_, _, cx| cx.notify());
        let last_step = state.read(cx).welcome_step().clamp(1, 2);
        Self {
            state,
            focus: cx.focus_handle().tab_stop(false),
            scroll: ScrollHandle::new(),
            last_step,
            _sub,
        }
    }
}

impl Render for WelcomeWalkthroughView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let step = self.state.read(cx).welcome_step().clamp(1, 2);
        if step != self.last_step {
            self.last_step = step;
            self.focus.focus(window, cx);
        }
        let workbench = self.state.read(cx);
        let theme = workbench.mono_theme();
        let rtl = workbench.is_rtl();
        let selected_preset = workbench.welcome_preset();
        let current_pref = workbench.settings().theme;
        let current_color = workbench.color_theme();
        let current_locale = workbench.locale();
        let step_text = workbench.t_args(
            "shell.welcome.stepIndicator",
            &[("step", &step.to_string()), ("total", "2")],
        );
        let title = workbench.t("shell.welcome.title");
        let skip_label = workbench.t("shell.welcome.skip");
        let back_label = workbench.t("shell.welcome.back");
        let next_label = workbench.t("shell.welcome.next");
        let start_label = workbench.t(if selected_preset == LayoutPresetId::Blank {
            "shell.welcome.startBlank"
        } else {
            "shell.welcome.start"
        });

        let state_skip = self.state.clone();
        let header = div()
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_12)
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_12)
                    .child(BrandMark::new(metrics::CONTROL_H_MD, theme))
                    .child(
                        div()
                            .flex_row_dir(cx)
                            .items_center()
                            .gap(metrics::SPACE_8)
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_XL)
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(theme.fg)
                                    .child(title),
                            )
                            .child(
                                StatusBadge::new(
                                    "welcome-step-badge",
                                    step_text,
                                    BadgeVariant::Neutral,
                                    theme,
                                )
                                .into_any_element(),
                            ),
                    ),
            )
            .child(
                MonoButton::new("welcome-skip", skip_label)
                    .variant(MonoButtonVariant::Ghost)
                    .size(ControlSize::Default)
                    .on_press(move |_, cx| {
                        state_skip.update(cx, |s, cx| s.skip_welcome(cx));
                    })
                    .build(&theme, cx),
            );

        let body: AnyElement = if step == 1 {
            render_step_one(
                &self.state,
                current_pref,
                current_color,
                current_locale,
                rtl,
                &theme,
                cx,
            )
        } else {
            render_step_two(&self.state, selected_preset, rtl, &theme, cx)
        };

        let footer = if step == 1 {
            let state_next = self.state.clone();
            let next_arrow = if rtl {
                IconName::ArrowLeft
            } else {
                IconName::ArrowRight
            };
            ModalFooter::new().child(
                MonoButton::new("welcome-next", next_label.clone())
                    .variant(MonoButtonVariant::Primary)
                    .size(ControlSize::Large)
                    .custom_content()
                    .on_press(move |_, cx| {
                        state_next.update(cx, |s, cx| s.set_welcome_step(2, cx));
                    })
                    .build(&theme, cx)
                    .child(
                        div()
                            .flex_row_dir(cx)
                            .items_center()
                            .gap(metrics::SPACE_6)
                            .child(
                                div()
                                    .id("welcome-next-label")
                                    .test_support()
                                    .test_text(next_label.clone())
                                    .child(next_label),
                            )
                            .child(
                                div()
                                    .id("welcome-next-arrow")
                                    .test_support()
                                    .flex()
                                    .items_center()
                                    .child(Icon::new(next_arrow).size(metrics::ICON_SIZE_SM)),
                            ),
                    ),
            )
        } else {
            let state_back = self.state.clone();
            let state_start = self.state.clone();
            let back_arrow = if rtl {
                IconName::ArrowRight
            } else {
                IconName::ArrowLeft
            };
            ModalFooter::new()
                .justify_between()
                .child(
                    MonoButton::new("welcome-back", back_label)
                        .variant(MonoButtonVariant::Secondary)
                        .size(ControlSize::Large)
                        .icon(back_arrow)
                        .on_press(move |_, cx| {
                            state_back.update(cx, |s, cx| s.set_welcome_step(1, cx));
                        })
                        .build(&theme, cx),
                )
                .child(
                    MonoButton::new("welcome-confirm", start_label)
                        .variant(MonoButtonVariant::Primary)
                        .size(ControlSize::Large)
                        .icon(IconName::Check)
                        .on_press(move |_, cx| {
                            state_start.update(cx, |s, cx| {
                                let preset = s.welcome_preset();
                                s.complete_welcome_preset(preset, cx);
                            });
                        })
                        .build(&theme, cx),
                )
        };

        div()
            .id("welcome-walkthrough")
            .test_support()
            .track_focus(&self.focus)
            .flex_1()
            .size_full()
            .bg(theme.bg_canvas)
            .flex()
            .flex_col()
            .child(
                ScrollArea::new("welcome-scroll", self.scroll.clone())
                    .theme(theme)
                    .flex()
                    .flex_col()
                    .items_center()
                    .p(metrics::SPACE_24)
                    .child(
                        div()
                            .w_full()
                            .max_w(WELCOME_MAX_W)
                            .flex()
                            .flex_col()
                            .gap(metrics::SPACE_16)
                            .child(header)
                            .child(body)
                            .child(footer),
                    ),
            )
    }
}

fn render_step_one(
    state: &Entity<WorkbenchState>,
    current_pref: ThemePreference,
    current_color: ColorThemeId,
    current_locale: rv_core::Locale,
    rtl: bool,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let workbench = state.read(cx);
    let step_title = workbench.t("shell.welcome.step1.title");
    let mode_label = workbench.t("shell.welcome.step1.modeLabel");
    let theme_label = workbench.t("shell.welcome.step1.themeLabel");
    let locale_label = workbench.t("shell.welcome.step1.localeLabel");

    let selected_idx = match current_pref {
        ThemePreference::System => 0,
        ThemePreference::Light => 1,
        ThemePreference::Dark => 2,
    };
    let state_mode = state.clone();
    let mode_tabs = MonoSegmentedTabs::new("welcome-mode-tabs", *theme)
        .selected_index(selected_idx)
        .tabs([
            MonoSegmentedTab::new(workbench.t("shell.theme.system")).id("welcome-mode-system"),
            MonoSegmentedTab::new(workbench.t("shell.theme.light")).id("welcome-mode-light"),
            MonoSegmentedTab::new(workbench.t("shell.theme.dark")).id("welcome-mode-dark"),
        ])
        .on_select(move |idx, _, cx| {
            let pref = match idx {
                1 => ThemePreference::Light,
                2 => ThemePreference::Dark,
                _ => ThemePreference::System,
            };
            state_mode.update(cx, |s, cx| s.set_theme(pref, cx));
        });

    let default_badge_label = workbench.t("settings.appearance.defaultBadge");
    let total_themes = ColorThemeId::ALL.len();
    let theme_cards = ColorThemeId::ALL
        .into_iter()
        .enumerate()
        .map(|(index, candidate)| {
            let label = archival_theme_label(current_locale, candidate);
            let selected = candidate == current_color;
            let state_pick = state.clone();
            let col = index % THEME_GRID_COLS;
            let col_start = if rtl {
                (THEME_GRID_COLS - col) as i16
            } else {
                col as i16 + 1
            };
            let row_start = (index / THEME_GRID_COLS) as i16 + 1;

            let mut card = ThemePreviewCard::new(
                SharedString::from(format!("welcome-theme-{}", candidate.as_str())),
                label,
                candidate,
                *theme,
            )
            .checked(selected)
            .preview_dark(theme.is_dark)
            .show_preview(false)
            .set_position(index + 1, total_themes)
            .on_select(move |_, cx| {
                state_pick.update(cx, |s, cx| s.set_color_theme(candidate, cx));
            });
            if candidate == ColorThemeId::ArchivalStone {
                card =
                    card.default_badge("welcome-theme-default-badge", default_badge_label.clone());
            }

            div()
                .col_start(col_start)
                .row_start(row_start)
                .w_full()
                .min_w(px(0.))
                .child(card)
                .into_any_element()
        });

    let total_locales = SUPPORTED_LOCALES.len();
    let locale_cards = SUPPORTED_LOCALES
        .into_iter()
        .enumerate()
        .map(|(index, locale)| {
            let selected = locale == current_locale;
            let state_locale = state.clone();
            let col = index % LOCALE_GRID_COLS;
            let col_start = if rtl {
                (LOCALE_GRID_COLS - col) as i16
            } else {
                col as i16 + 1
            };
            let row_start = (index / LOCALE_GRID_COLS) as i16 + 1;
            let display_name = locale.display_name().to_owned();
            SelectableCard::new(
                SharedString::from(format!("welcome-locale-{}", locale.code())),
                *theme,
            )
            .checked(selected)
            .set_position(index + 1, total_locales)
            .accessibility_label(SharedString::from(display_name.clone()))
            .on_change(move |_, _, cx| {
                state_locale.update(cx, |s, cx| s.set_locale(locale, cx));
            })
            .col_start(col_start)
            .row_start(row_start)
            .w_full()
            .min_w(px(0.))
            .px(metrics::SPACE_8)
            .py(metrics::SPACE_8)
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .truncate()
                    .text_size(metrics::FONT_SIZE_SM)
                    .font_weight(if selected {
                        gpui_kit::FontWeight::SEMIBOLD
                    } else {
                        gpui_kit::FontWeight::MEDIUM
                    })
                    .text_color(if selected { theme.accent } else { theme.fg })
                    .child(display_name),
            )
            .into_any_element()
        });

    let mode_row = SurfaceCard::subtle(*theme)
        .id("welcome-mode-card")
        .w_full()
        .overflow_hidden()
        .child(
            FieldRow::new("welcome-mode-row", mode_label, *theme)
                .in_card()
                .divider(false)
                .control(mode_tabs),
        );

    Panel::new(*theme)
        .p(metrics::SPACE_16)
        .gap(metrics::SPACE_16)
        .child(step_header(step_title, theme))
        .child(mode_row)
        .child(step_section(
            theme_label.clone(),
            RadioGroup::new("welcome-themes-group")
                .aria_label(theme_label)
                .w_full()
                .grid()
                .grid_cols(THEME_GRID_COLS as u16)
                .gap(metrics::SPACE_8)
                .children(theme_cards),
            theme,
        ))
        .child(step_section(
            locale_label.clone(),
            RadioGroup::new("welcome-locale-grid")
                .aria_label(locale_label)
                .w_full()
                .grid()
                .grid_cols(LOCALE_GRID_COLS as u16)
                .gap(metrics::SPACE_8)
                .children(locale_cards),
            theme,
        ))
        .into_any_element()
}

fn step_header(title: String, theme: &MonoTheme) -> impl IntoElement {
    div()
        .text_size(metrics::FONT_SIZE_LG)
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(theme.fg)
        .child(title)
}

fn step_section(label: String, content: impl IntoElement, theme: &MonoTheme) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .text_size(metrics::FONT_SIZE_SM)
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(theme.fg)
                .child(label),
        )
        .child(content)
}

fn render_step_two(
    state: &Entity<WorkbenchState>,
    selected_preset: LayoutPresetId,
    rtl: bool,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let workbench = state.read(cx);
    let step_title = workbench.t("shell.welcome.step2.title");
    let t = |key: &str| workbench.t(key);

    let total = PRESET_CARDS.len();
    let cards = PRESET_CARDS.into_iter().enumerate().map(|(index, spec)| {
        let state_pick = state.clone();
        presets::render_preset_card(
            spec,
            index,
            total,
            PRESET_GRID_COLS,
            spec.id == selected_preset,
            rtl,
            theme,
            &t,
            move |preset, confirm_now, cx| {
                state_pick.update(cx, |s, cx| {
                    if confirm_now {
                        s.complete_welcome_preset(preset, cx);
                    } else {
                        s.set_welcome_preset(preset, cx);
                    }
                });
            },
            cx,
        )
    });

    Panel::new(*theme)
        .p(metrics::SPACE_16)
        .gap(metrics::SPACE_16)
        .child(step_header(step_title.clone(), theme))
        .child(
            RadioGroup::new("welcome-presets-group")
                .aria_label(step_title)
                .w_full()
                .grid()
                .grid_cols(PRESET_GRID_COLS as u16)
                .gap(metrics::SPACE_12)
                .children(cards),
        )
        .into_any_element()
}
