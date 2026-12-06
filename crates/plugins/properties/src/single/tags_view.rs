//! Raw tag list section.
use rv_ui_kit::components::MonoButton;
use rv_ui_kit::components::{MonoInput, MonoInputSize};

use super::*;
use crate::view_mode;
use rv_ui_kit::theme::metrics;

impl SingleView {
    pub(super) fn render_tags(
        &self,
        tab_id: &str,
        theme: rv_ui_kit::theme::MonoTheme,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let viewing = self.mode == PropertiesMode::View;
        let tags = if viewing {
            &self.draft.baseline_tags
        } else {
            &self.draft.raw_tags
        };
        let mut list = div().flex().flex_col().gap_2();
        if self.is_cue() {
            list = list.child(AlertBanner::new(
                SharedString::from(format!("track-cue-tags-{tab_id}")),
                AlertTone::Cue,
                self.host.t("inspector.cue.tagsNotice", cx),
                "",
                theme,
            ));
        }
        if tags.is_empty() {
            list = list.child(
                div()
                    .text_color(theme.fg_3)
                    .child(self.host.t("inspector.tags.empty", cx)),
            );
        }
        if viewing {
            return list
                .children(tags.iter().map(|(key, values)| {
                    view_mode::field(
                        format!("track-raw-value-{tab_id}-{key}"),
                        key.clone(),
                        values.join("; "),
                        theme,
                        cx,
                    )
                }))
                .into_any_element();
        }
        for key in tags.keys() {
            let input = self.raw_inputs.get(key).map(|(input, _)| input.clone());
            let label = self
                .host
                .t_args("inspector.tags.keyLabel", &[("key", key)], cx);
            let remove_label = self
                .host
                .t_args("inspector.tags.removeKey", &[("key", key)], cx);
            let pane = cx.entity();
            let remove_key = key.clone();
            list = list.child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(super::FIELD_LABEL_W)
                            .font_family(rv_ui_kit::theme::mono_font_family(cx))
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg_2)
                            .child(key.clone()),
                    )
                    .children(input.map(|input| {
                        MonoInput::new(&input, theme)
                            .size(MonoInputSize::Sm)
                            .id(SharedString::from(format!("track-raw-{tab_id}-{key}")))
                            .disabled(disabled)
                            .font_family(rv_ui_kit::theme::mono_font_family(cx))
                            .aria_label(SharedString::from(label.clone()))
                    }))
                    .when(!disabled, |row| {
                        row.child(
                            MonoButton::icon_only(
                                SharedString::from(format!("track-raw-delete-{tab_id}-{key}")),
                                IconName::Trash,
                                remove_label,
                            )
                            .variant(MonoButtonVariant::DangerSoft)
                            .size(MonoButtonSize::Xs)
                            .build(&theme, cx)
                            .on_click(move |_event, _window, cx| {
                                let remove_key = remove_key.clone();
                                pane.update(cx, |this, cx| this.remove_tag(&remove_key, cx));
                            }),
                        )
                    }),
            );
        }
        if !disabled {
            let pane = cx.entity();
            list = list.child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap_2()
                    .child(
                        MonoInput::new(&self.new_key, theme)
                            .size(MonoInputSize::Sm)
                            .id(SharedString::from(format!("track-new-key-{tab_id}")))
                            .font_family(rv_ui_kit::theme::mono_font_family(cx))
                            .aria_label(SharedString::from(
                                self.host.t("inspector.tags.newKey", cx),
                            )),
                    )
                    .child(
                        MonoInput::new(&self.new_value, theme)
                            .size(MonoInputSize::Sm)
                            .id(SharedString::from(format!("track-new-value-{tab_id}")))
                            .font_family(rv_ui_kit::theme::mono_font_family(cx))
                            .aria_label(SharedString::from(
                                self.host.t("inspector.tags.valuePlaceholder", cx),
                            )),
                    )
                    .child(
                        MonoButton::new(
                            SharedString::from(format!("track-add-tag-{tab_id}")),
                            self.host.t("inspector.tags.addKey", cx),
                        )
                        .size(MonoButtonSize::Xs)
                        .build(&theme, cx)
                        .icon(Icon::new(IconName::Plus))
                        .disabled(js_trim(&self.new_key.read(cx).value()).is_empty())
                        .on_click(move |_event, window, cx| {
                            pane.update(cx, |this, cx| this.add_tag_in(window, cx));
                        }),
                    ),
            );
        }
        list.into_any_element()
    }
}
