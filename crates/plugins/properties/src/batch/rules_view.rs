//! Rule list rendering and the per-rule toggle/text commands.
use rv_ui_kit::components::MonoButton;
use rv_ui_kit::components::{MonoInput, MonoInputSize};

use super::*;
use rv_ui_kit::theme::metrics;

impl BatchView {
    pub(super) fn render_rules(
        &self,
        tab_id: &str,
        theme: rv_ui_kit::theme::MonoTheme,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(self.draft.rules.iter().map(|rule| {
                let uid = rule.uid;
                let (id, label) = match rule.draft {
                    RuleDraft::Auto { .. } => ("auto", "properties.batch.rule.autoNumber"),
                    RuleDraft::Find { .. } => ("find", "properties.batch.rule.findReplace"),
                    RuleDraft::Clean { .. } => ("clean", "properties.batch.rule.textClean"),
                    RuleDraft::Extract { .. } => {
                        ("extract", "properties.batch.rule.filenameToTags")
                    }
                };
                div()
                    .id(SharedString::from(format!("multi-rule-{tab_id}-{uid}")))
                    .test_support()
                    .p_2()
                    .border_1()
                    .border_color(theme.border)
                    .rounded(px(theme.radius_sm))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(toggle_line(
                        &cx.entity(),
                        format!("multi-add-{id}-{tab_id}"),
                        self.host.t(label, cx),
                        rule.enabled,
                        theme,
                        cx,
                        move |this, cx| {
                            let rule = &mut this.draft.rules[uid as usize - 1];
                            rule.enabled = !rule.enabled;
                            this.note_edit(cx);
                        },
                    ))
                    .when(rule.enabled, |card| {
                        card.child(self.render_rule_body(tab_id, rule, theme, cx))
                    })
            }))
            .into_any_element()
    }

    fn render_rule_body(
        &self,
        tab_id: &str,
        rule: &RuleEntry,
        theme: rv_ui_kit::theme::MonoTheme,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let uid = rule.uid;
        match &rule.draft {
            RuleDraft::Auto {
                start,
                pad,
                write_total,
                reset_per_disc,
            } => {
                let valid = parse_auto(start, pad).is_ok();
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.host.t("properties.batch.rule.autoNumber", cx))
                    .child(self.rule_field(
                        uid,
                        "start",
                        &self.host.t("properties.batch.rule.autoNumberStart", cx),
                        theme,
                    ))
                    .child(self.rule_field(
                        uid,
                        "pad",
                        &self.host.t("properties.batch.rule.autoNumberPad", cx),
                        theme,
                    ))
                    .child(toggle_line(
                        &cx.entity(),
                        format!("multi-auto-total-{tab_id}-{uid}"),
                        self.host.t("properties.batch.rule.autoNumberTotal", cx),
                        *write_total,
                        theme,
                        cx,
                        move |this, cx| this.toggle_auto(uid, true, cx),
                    ))
                    .child(toggle_line(
                        &cx.entity(),
                        format!("multi-auto-disc-{tab_id}-{uid}"),
                        self.host.t("properties.batch.rule.autoNumberResetDisc", cx),
                        *reset_per_disc,
                        theme,
                        cx,
                        move |this, cx| this.toggle_auto(uid, false, cx),
                    ))
                    .when(!valid, |this| {
                        this.child(AlertBanner::new(
                            SharedString::from(format!("multi-auto-error-{tab_id}-{uid}")),
                            AlertTone::Err,
                            self.host.t("properties.batch.rule.autoNumberInvalid", cx),
                            "",
                            theme,
                        ))
                    })
                    .into_any_element()
            }
            RuleDraft::Find {
                fields,
                regex,
                case_sensitive,
                ..
            } => div()
                .flex()
                .flex_col()
                .gap_1()
                .child(self.host.t("properties.batch.rule.findReplace", cx))
                .child(self.field_toggles(uid, fields, "find", theme, cx))
                .child(self.rule_field(
                    uid,
                    "pattern",
                    &self.host.t("properties.batch.rule.findPattern", cx),
                    theme,
                ))
                .child(self.rule_field(
                    uid,
                    "replacement",
                    &self.host.t("properties.batch.rule.replaceWith", cx),
                    theme,
                ))
                .child(toggle_line(
                    &cx.entity(),
                    format!("multi-find-regex-{tab_id}-{uid}"),
                    self.host.t("properties.batch.rule.regex", cx),
                    *regex,
                    theme,
                    cx,
                    move |this, cx| this.toggle_find(uid, true, cx),
                ))
                .child(toggle_line(
                    &cx.entity(),
                    format!("multi-find-case-{tab_id}-{uid}"),
                    self.host.t("properties.batch.rule.caseSensitive", cx),
                    *case_sensitive,
                    theme,
                    cx,
                    move |this, cx| this.toggle_find(uid, false, cx),
                ))
                .into_any_element(),
            RuleDraft::Clean {
                fields,
                trim,
                collapse,
                case_mode,
            } => div()
                .flex()
                .flex_col()
                .gap_1()
                .child(self.host.t("properties.batch.rule.textClean", cx))
                .child(self.field_toggles(uid, fields, "clean", theme, cx))
                .child(toggle_line(
                    &cx.entity(),
                    format!("multi-clean-trim-{tab_id}-{uid}"),
                    self.host.t("properties.batch.rule.trimWhitespace", cx),
                    *trim && *collapse,
                    theme,
                    cx,
                    move |this, cx| this.toggle_clean(uid, cx),
                ))
                .child(self.case_modes(tab_id, uid, *case_mode, theme, cx))
                .into_any_element(),
            RuleDraft::Extract { .. } => {
                let pane = cx.entity();
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.host.t("properties.batch.rule.filenameToTags", cx))
                    .child(self.rule_field(
                        uid,
                        "pattern",
                        &self.host.t("properties.batch.rule.template", cx),
                        theme,
                    ))
                    .child(div().flex_row_dir(cx).gap_1().flex_wrap().children(
                        FILENAME_TOKENS.iter().map(|token| {
                            let pane = pane.clone();
                            let token = (*token).to_owned();
                            MonoButton::new(
                                SharedString::from(format!(
                                    "multi-token-{tab_id}-{uid}-{}",
                                    token.trim_matches('%')
                                )),
                                token.clone(),
                            )
                            .variant(MonoButtonVariant::Ghost)
                            .size(MonoButtonSize::Xs)
                            .build(&theme, cx)
                            .on_click(move |_e, _w, cx| {
                                let token = token.clone();
                                pane.update(cx, |this, cx| this.append_extract(uid, &token, cx));
                            })
                        }),
                    ))
                    .into_any_element()
            }
        }
    }

    fn rule_field(
        &self,
        uid: u64,
        field: &str,
        label: &str,
        theme: rv_ui_kit::theme::MonoTheme,
    ) -> gpui_kit::AnyElement {
        let slot = format!("{uid}:{field}");
        let input = self.rule_inputs.get(&slot).map(|(input, _)| input.clone());
        div()
            .flex()
            .flex_col()
            .gap_1()
            .min_w(px(0.))
            .child(
                div()
                    .text_size(metrics::FONT_SIZE_2XS)
                    .text_color(theme.fg_3)
                    .child(label.to_owned()),
            )
            .children(input.map(|input| {
                div().min_w(px(0.)).child(
                    MonoInput::new(&input, theme)
                        .size(MonoInputSize::Md)
                        .id(SharedString::from(format!("multi-rule-input-{slot}")))
                        .aria_label(SharedString::from(label.to_owned())),
                )
            }))
            .into_any_element()
    }

    fn field_toggles(
        &self,
        uid: u64,
        selected: &[String],
        kind: &str,
        _theme: rv_ui_kit::theme::MonoTheme,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let pane = cx.entity();
        div()
            .flex_row_dir(cx)
            .gap_1()
            .flex_wrap()
            .children(
                BATCH_FIELDS
                    .iter()
                    .filter(|(field, _, _)| *field != "DATE")
                    .map(|(field, _, label_key)| {
                        let pane = pane.clone();
                        let field_owned = (*field).to_owned();
                        let kind_owned = kind.to_owned();
                        let active = selected.iter().any(|item| item == field);
                        let label = self.host.t(label_key, cx);
                        Checkbox::new(SharedString::from(format!("multi-{kind}-{uid}-{field}")))
                            .xsmall()
                            .checked(active)
                            .accessibility_label(label.clone())
                            .cursor_pointer()
                            .child(observed_text(label))
                            .on_change(move |_, _w, cx| {
                                let field_owned = field_owned.clone();
                                let kind_owned = kind_owned.clone();
                                pane.update(cx, |this, cx| {
                                    this.toggle_target(uid, &kind_owned, &field_owned, cx)
                                });
                            })
                    }),
            )
            .into_any_element()
    }

    fn case_modes(
        &self,
        tab_id: &str,
        uid: u64,
        current: CaseMode,
        theme: rv_ui_kit::theme::MonoTheme,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let modes = [
            (
                CaseMode::None,
                "none",
                self.host.t("properties.batch.rule.caseKeep", cx),
            ),
            (
                CaseMode::Title,
                "title",
                self.host.t("properties.batch.rule.caseTitle", cx),
            ),
            (
                CaseMode::Upper,
                "upper",
                self.host.t("properties.batch.rule.caseUpper", cx),
            ),
            (
                CaseMode::Lower,
                "lower",
                self.host.t("properties.batch.rule.caseLower", cx),
            ),
        ];
        let pane = cx.entity();
        dock_segmented_tabs(
            format!("multi-case-{tab_id}-{uid}"),
            None,
            modes.map(|(mode, id, label)| {
                (
                    format!("multi-case-{tab_id}-{uid}-{id}").into(),
                    label,
                    mode,
                )
            }),
            current,
            theme,
            move |mode, cx| pane.update(cx, |this, cx| this.set_case(uid, mode, cx)),
        )
        .into_any_element()
    }

    fn toggle_auto(&mut self, uid: u64, total: bool, cx: &mut Context<Self>) {
        if let Some(rule) = self
            .draft
            .rules
            .iter_mut()
            .find(|rule| rule.enabled && rule.uid == uid)
            && let RuleDraft::Auto {
                write_total,
                reset_per_disc,
                ..
            } = &mut rule.draft
        {
            if total {
                *write_total = !*write_total;
            } else {
                *reset_per_disc = !*reset_per_disc;
            }
        }
        self.note_edit(cx);
    }

    fn toggle_find(&mut self, uid: u64, regex: bool, cx: &mut Context<Self>) {
        if let Some(rule) = self
            .draft
            .rules
            .iter_mut()
            .find(|rule| rule.enabled && rule.uid == uid)
            && let RuleDraft::Find {
                regex: flag,
                case_sensitive,
                ..
            } = &mut rule.draft
        {
            if regex {
                *flag = !*flag;
            } else {
                *case_sensitive = !*case_sensitive;
            }
        }
        self.note_edit(cx);
    }

    fn toggle_clean(&mut self, uid: u64, cx: &mut Context<Self>) {
        if let Some(rule) = self
            .draft
            .rules
            .iter_mut()
            .find(|rule| rule.enabled && rule.uid == uid)
            && let RuleDraft::Clean { trim, collapse, .. } = &mut rule.draft
        {
            *trim = !(*trim && *collapse);
            *collapse = *trim;
        }
        self.note_edit(cx);
    }

    fn set_case(&mut self, uid: u64, mode: CaseMode, cx: &mut Context<Self>) {
        if let Some(rule) = self
            .draft
            .rules
            .iter_mut()
            .find(|rule| rule.enabled && rule.uid == uid)
            && let RuleDraft::Clean { case_mode, .. } = &mut rule.draft
        {
            *case_mode = mode;
        }
        self.note_edit(cx);
    }

    fn toggle_target(&mut self, uid: u64, kind: &str, field: &str, cx: &mut Context<Self>) {
        if let Some(rule) = self
            .draft
            .rules
            .iter_mut()
            .find(|rule| rule.enabled && rule.uid == uid)
        {
            let fields = match &mut rule.draft {
                RuleDraft::Find { fields, .. } if kind == "find" => Some(fields),
                RuleDraft::Clean { fields, .. } if kind == "clean" => Some(fields),
                _ => None,
            };
            if let Some(fields) = fields {
                if let Some(index) = fields.iter().position(|item| item == field) {
                    fields.remove(index);
                } else {
                    fields.push(field.to_owned());
                }
            }
        }
        self.note_edit(cx);
    }

    fn append_extract(&mut self, uid: u64, token: &str, cx: &mut Context<Self>) {
        if let Some(rule) = self
            .draft
            .rules
            .iter_mut()
            .find(|rule| rule.enabled && rule.uid == uid)
            && let RuleDraft::Extract { pattern } = &mut rule.draft
        {
            pattern.push_str(token);
        }
        self.note_edit(cx);
    }
}
