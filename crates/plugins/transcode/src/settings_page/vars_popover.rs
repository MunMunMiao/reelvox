//! `变量与说明` `AnchoredPopover` for transcode preset naming templates.

use gpui_kit::assets::IconName;
use gpui_kit::base::LogicalStyledExt as _;
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, Pixels, SharedString, Styled, div, px,
};
use rv_components::{AnchoredPopover, ControlSize, MonoButton, MonoButtonVariant, PopoverAlign};
use rv_core::TRANSCODE_NAMING_VARIABLES;
use rv_plugin_api::pane::observed_text;
use rv_ui_kit::theme::{MonoTheme, metrics};

use super::TranscodePresetsSettingsView;

const VARS_POPOVER_WIDTH: Pixels = px(380.);

pub(super) fn render_variables_popover(
    view: &TranscodePresetsSettingsView,
    theme: MonoTheme,
    cx: &mut Context<TranscodePresetsSettingsView>,
) -> AnyElement {
    let mut popover_chips = div().flex_row_dir(cx).flex_wrap().gap(metrics::SPACE_4);
    for &var in TRANSCODE_NAMING_VARIABLES {
        let token = format!("{{{var}}}");
        let token_insert = token.clone();
        let view_chip = cx.entity();
        popover_chips = popover_chips.child(
            MonoButton::new(
                SharedString::from(format!("transcode-preset-chip-{var}")),
                token,
            )
            .variant(MonoButtonVariant::Secondary)
            .size(ControlSize::Compact)
            .build(&theme, cx)
            .on_click(move |_, _, cx| {
                let insert = token_insert.clone();
                view_chip.update(cx, |this, cx| {
                    this.synced_for = None;
                    this.mutate_selected(|p| p.naming_template.push_str(&insert), cx);
                });
            }),
        );
    }

    let vars_label = view.host.t("transcode.presets.variablesPopover", cx);
    let vars_body = view.host.t("transcode.presets.variableReferenceBody", cx);
    let view_vars_toggle = cx.entity();
    let view_vars_change = cx.entity();
    let vars_open = view.vars_open;
    let vars_trigger = MonoButton::new("transcode-preset-vars-trigger", vars_label.clone())
        .variant(MonoButtonVariant::Secondary)
        .size(ControlSize::Compact)
        .icon(IconName::Info)
        .active_toggle(vars_open)
        .theme(theme)
        .aria_expanded(vars_open)
        .on_press(move |_, cx| {
            view_vars_toggle.update(cx, |this, cx| {
                this.vars_open = !this.vars_open;
                cx.notify();
            });
        });

    AnchoredPopover::new("transcode-preset-vars-popover", theme)
        .accessibility_label(vars_label)
        .open(vars_open)
        .trigger(vars_trigger)
        .align(PopoverAlign::End)
        .toggle_on_trigger(false)
        .on_open_change(move |open, _, cx| {
            view_vars_change.update(cx, |this, cx| {
                if this.vars_open != open {
                    this.vars_open = open;
                    cx.notify();
                }
            });
        })
        .child(
            div()
                .w(VARS_POPOVER_WIDTH)
                .p(metrics::SPACE_12)
                .flex()
                .flex_col()
                .gap(metrics::SPACE_8)
                .child(popover_chips)
                .child(
                    div()
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(theme.fg_2)
                        .child(observed_text(vars_body)),
                ),
        )
        .into_any_element()
}
