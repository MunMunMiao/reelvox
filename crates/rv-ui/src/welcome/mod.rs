//! Two-step Welcome Walkthrough (Appearance + Initial Layout Presets).

mod presets;

pub(crate) use presets::{PRESET_CARDS, preset_menu_id};

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, RadioGroup, TestSupportExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FocusHandle, IntoElement, ParentElement, Pixels, Render,
    SharedString, Styled, Window, div, px,
};
use rv_core::{ColorThemeId, LayoutPresetId, SUPPORTED_LOCALES, ThemePreference, ThemeTokens};
use rv_ui_kit::components::{
    BadgeVariant, BrandMark, MonoButton, MonoButtonSize, MonoButtonVariant, MonoSegmentedTab,
    MonoSegmentedTabs, Panel, StatusBadge, SurfaceCard,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::state::WorkbenchState;

const WELCOME_MAX_W: Pixels = px(780.);
const THEME_CARD_MIN_W: Pixels = px(176.);
const LOCALE_CHIP_MIN_W: Pixels = px(112.);

/// Full-window onboarding flow mounted under `ShellRoute::Welcome`.
pub struct WelcomeWalkthroughView {
    state: Entity<WorkbenchState>,
    focus: FocusHandle,
    last_step: u8,
    _sub: gpui_kit::Subscription,
}

impl std::fmt::Debug for WelcomeWalkthroughView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WelcomeWalkthroughView")
            .finish_non_exhaustive()
    }
}

impl WelcomeWalkthroughView {
    pub fn new(state: Entity<WorkbenchState>, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe(&state, |_, _, cx| cx.notify());
        let last_step = state.read(cx).welcome_step().clamp(1, 2);
        Self {
            state,
            focus: cx.focus_handle().tab_stop(false),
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
        let subtitle = workbench.t("shell.welcome.subtitle");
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
            .gap_3()
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap_3()
                    .child(BrandMark::new(metrics::CONTROL_H_MD, theme))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .flex_row_dir(cx)
                                    .items_center()
                                    .gap_2()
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
                            )
                            .child(
                                div()
                                    .text_size(metrics::FONT_SIZE_SM)
                                    .text_color(theme.fg_2)
                                    .child(subtitle),
                            ),
                    ),
            )
            .child(
                MonoButton::new("welcome-skip", skip_label)
                    .variant(MonoButtonVariant::Ghost)
                    .size(MonoButtonSize::Sm)
                    .on_press(move |_, cx| {
                        state_skip.update(cx, |s, cx| s.skip_welcome(cx));
                    })
                    .build_base(&theme),
            );

        let body: AnyElement = if step == 1 {
            render_step_one(
                &self.state,
                current_pref,
                current_color,
                current_locale,
                &theme,
                cx,
            )
        } else {
            render_step_two(&self.state, selected_preset, rtl, &theme, cx)
        };

        let footer = if step == 1 {
            let state_next = self.state.clone();
            div()
                .flex_row_dir(cx)
                .items_center()
                .justify_end()
                .gap_2()
                .child(
                    MonoButton::new("welcome-next", next_label)
                        .variant(MonoButtonVariant::Primary)
                        .size(MonoButtonSize::Md)
                        .icon(IconName::ArrowRight)
                        .on_press(move |_, cx| {
                            state_next.update(cx, |s, cx| s.set_welcome_step(2, cx));
                        })
                        .build_base(&theme),
                )
        } else {
            let state_back = self.state.clone();
            let state_start = self.state.clone();
            div()
                .flex_row_dir(cx)
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    MonoButton::new("welcome-back", back_label)
                        .variant(MonoButtonVariant::Secondary)
                        .size(MonoButtonSize::Md)
                        .icon(IconName::ArrowLeft)
                        .on_press(move |_, cx| {
                            state_back.update(cx, |s, cx| s.set_welcome_step(1, cx));
                        })
                        .build_base(&theme),
                )
                .child(
                    MonoButton::new("welcome-confirm", start_label)
                        .variant(MonoButtonVariant::Primary)
                        .size(MonoButtonSize::Md)
                        .icon(IconName::Check)
                        .on_press(move |_, cx| {
                            state_start.update(cx, |s, cx| {
                                let preset = s.welcome_preset();
                                s.complete_welcome_preset(preset, cx);
                            });
                        })
                        .build_base(&theme),
                )
        };

        div()
            .id("welcome-walkthrough")
            .test_support()
            .track_focus(&self.focus)
            .flex_1()
            .size_full()
            .bg(theme.bg_canvas)
            .overflow_y_scroll()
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
            )
    }
}

fn render_step_one(
    state: &Entity<WorkbenchState>,
    current_pref: ThemePreference,
    current_color: ColorThemeId,
    current_locale: rv_core::Locale,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let workbench = state.read(cx);
    let step_title = workbench.t("shell.welcome.step1.title");
    let step_desc = workbench.t("shell.welcome.step1.desc");
    let mode_label = workbench.t("shell.welcome.step1.modeLabel");
    let theme_label = workbench.t("shell.welcome.step1.themeLabel");
    let locale_label = workbench.t("shell.welcome.step1.localeLabel");

    let selected_idx = match current_pref {
        ThemePreference::Light => 0,
        ThemePreference::Dark => 1,
        ThemePreference::System => 2,
    };
    let state_mode = state.clone();
    let mode_tabs = MonoSegmentedTabs::new("welcome-mode-tabs", *theme)
        .selected_index(selected_idx)
        .tabs([
            MonoSegmentedTab::new(workbench.t("shell.theme.light")).id("welcome-mode-light"),
            MonoSegmentedTab::new(workbench.t("shell.theme.dark")).id("welcome-mode-dark"),
            MonoSegmentedTab::new(workbench.t("shell.theme.system")).id("welcome-mode-system"),
        ])
        .on_select(move |idx, _, cx| {
            let pref = match idx {
                0 => ThemePreference::Light,
                1 => ThemePreference::Dark,
                _ => ThemePreference::System,
            };
            state_mode.update(cx, |s, cx| s.set_theme(pref, cx));
        });

    let theme_cards = ColorThemeId::ALL.into_iter().map(|candidate| {
        let key_name = format!("settings.theme.{}.name", candidate.as_str());
        let label = workbench.t(&key_name);
        let selected = candidate == current_color;
        let resolved_tokens = ThemeTokens::for_theme(candidate, current_pref, theme.is_dark);
        let preview_theme = MonoTheme::from_tokens(resolved_tokens, theme.is_dark);
        let state_pick = state.clone();

        MonoButton::bare(SharedString::from(format!(
            "welcome-theme-{}",
            candidate.as_str()
        )))
        .variant(MonoButtonVariant::Secondary)
        .size(MonoButtonSize::Md)
        .a11y_label(label.clone())
        .custom_content()
        .on_press(move |_, cx| {
            state_pick.update(cx, |s, cx| s.set_color_theme(candidate, cx));
        })
        .build_base(theme)
        .min_w(THEME_CARD_MIN_W)
        .border_color(if selected { theme.accent } else { theme.border })
        .bg(if selected {
            theme.accent_soft.opacity(0.22)
        } else {
            theme.bg
        })
        .child(
            div()
                .flex_row_dir(cx)
                .items_center()
                .gap_2()
                .child(
                    SurfaceCard::subtle(*theme)
                        .id(SharedString::from(format!(
                            "welcome-theme-dot-{}",
                            candidate.as_str()
                        )))
                        .size(metrics::ICON_SIZE_MD)
                        .rounded_full()
                        .bg(preview_theme.accent)
                        .border_override(preview_theme.border_strong),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(theme.fg)
                        .child(label),
                ),
        )
        .into_any_element()
    });

    let locale_buttons = SUPPORTED_LOCALES.into_iter().map(|locale| {
        let selected = locale == current_locale;
        let state_locale = state.clone();
        MonoButton::new(
            SharedString::from(format!("welcome-locale-{}", locale.code())),
            locale.display_name().to_owned(),
        )
        .variant(if selected {
            MonoButtonVariant::Accent
        } else {
            MonoButtonVariant::Secondary
        })
        .size(MonoButtonSize::Sm)
        .on_press(move |_, cx| {
            state_locale.update(cx, |s, cx| s.set_locale(locale, cx));
        })
        .build_base(theme)
        .min_w(LOCALE_CHIP_MIN_W)
        .into_any_element()
    });

    Panel::new(*theme)
        .p(metrics::SPACE_16)
        .gap(metrics::SPACE_16)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_LG)
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme.fg)
                        .child(step_title),
                )
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(theme.fg_2)
                        .child(step_desc),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_SM)
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme.fg)
                        .child(mode_label),
                )
                .child(mode_tabs),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_SM)
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme.fg)
                        .child(theme_label),
                )
                .child(
                    div()
                        .flex_row_dir(cx)
                        .flex_wrap()
                        .gap_2()
                        .children(theme_cards),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_SM)
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme.fg)
                        .child(locale_label),
                )
                .child(
                    div()
                        .flex_row_dir(cx)
                        .flex_wrap()
                        .gap_1p5()
                        .children(locale_buttons),
                ),
        )
        .into_any_element()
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
    let step_desc = workbench.t("shell.welcome.step2.desc");
    let t = |key: &str| workbench.t(key);

    let total = PRESET_CARDS.len();
    let cards = PRESET_CARDS.into_iter().enumerate().map(|(index, spec)| {
        let state_pick = state.clone();
        presets::render_preset_card(
            spec,
            index,
            total,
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
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_LG)
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme.fg)
                        .child(step_title.clone()),
                )
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(theme.fg_2)
                        .child(step_desc),
                ),
        )
        .child(
            RadioGroup::new("welcome-presets-group")
                .aria_label(step_title)
                .flex_row_dir(cx)
                .flex_wrap()
                .gap_3()
                .children(cards),
        )
        .into_any_element()
}
