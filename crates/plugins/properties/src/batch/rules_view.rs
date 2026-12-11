//! Rule list rendering and the per-rule toggle/text commands.
use rv_ui_kit::components::MonoButton;
use rv_ui_kit::components::{MonoInput, MonoInputSize, SurfaceCard};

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
                SurfaceCard::subtle(theme)
                    .id(SharedString::from(format!("multi-rule-{tab_id}-{uid}")))
                    .p_2()
                    .rounded(metrics::RADIUS_SM)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(toggle_line(
                        &cx.entity(),
                        format!("multi-add-{id}-{tab_id}"),
                        self.host.t(label, cx),
                        rule.enabled,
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
        let pane = cx.entity();
        let t = |key: &str| self.host.t(key, cx);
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
                    .child(t("properties.batch.rule.autoNumber"))
                    .child(self.rule_field(
                        uid,
                        "start",
                        &t("properties.batch.rule.autoNumberStart"),
                        theme,
                    ))
                    .child(self.rule_field(
                        uid,
                        "pad",
                        &t("properties.batch.rule.autoNumberPad"),
                        theme,
                    ))
                    .child(toggle_line(
                        &pane,
                        format!("multi-auto-total-{tab_id}-{uid}"),
                        t("properties.batch.rule.autoNumberTotal"),
                        *write_total,
                        move |this, cx| {
                            this.edit_rule(uid, cx, |draft| {
                                if let RuleDraft::Auto { write_total, .. } = draft {
                                    *write_total = !*write_total;
                                }
                            });
                        },
                    ))
                    .child(toggle_line(
                        &pane,
                        format!("multi-auto-disc-{tab_id}-{uid}"),
                        t("properties.batch.rule.autoNumberResetDisc"),
                        *reset_per_disc,
                        move |this, cx| {
                            this.edit_rule(uid, cx, |draft| {
                                if let RuleDraft::Auto { reset_per_disc, .. } = draft {
                                    *reset_per_disc = !*reset_per_disc;
                                }
                            });
                        },
                    ))
                    .when(!valid, |this| {
                        this.child(AlertBanner::new(
                            SharedString::from(format!("multi-auto-error-{tab_id}-{uid}")),
                            AlertTone::Err,
                            t("properties.batch.rule.autoNumberInvalid"),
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
                .child(t("properties.batch.rule.findReplace"))
                .child(self.field_toggles(&pane, uid, fields, "find", cx))
                .child(self.rule_field(
                    uid,
                    "pattern",
                    &t("properties.batch.rule.findPattern"),
                    theme,
                ))
                .child(self.rule_field(
                    uid,
                    "replacement",
                    &t("properties.batch.rule.replaceWith"),
                    theme,
                ))
                .child(toggle_line(
                    &pane,
                    format!("multi-find-regex-{tab_id}-{uid}"),
                    t("properties.batch.rule.regex"),
                    *regex,
                    move |this, cx| {
                        this.edit_rule(uid, cx, |draft| {
                            if let RuleDraft::Find { regex, .. } = draft {
                                *regex = !*regex;
                            }
                        });
                    },
                ))
                .child(toggle_line(
                    &pane,
                    format!("multi-find-case-{tab_id}-{uid}"),
                    t("properties.batch.rule.caseSensitive"),
                    *case_sensitive,
                    move |this, cx| {
                        this.edit_rule(uid, cx, |draft| {
                            if let RuleDraft::Find { case_sensitive, .. } = draft {
                                *case_sensitive = !*case_sensitive;
                            }
                        });
                    },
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
                .child(t("properties.batch.rule.textClean"))
                .child(self.field_toggles(&pane, uid, fields, "clean", cx))
                .child(toggle_line(
                    &pane,
                    format!("multi-clean-trim-{tab_id}-{uid}"),
                    t("properties.batch.rule.trimWhitespace"),
                    *trim && *collapse,
                    move |this, cx| {
                        this.edit_rule(uid, cx, |draft| {
                            if let RuleDraft::Clean { trim, collapse, .. } = draft {
                                *trim = !(*trim && *collapse);
                                *collapse = *trim;
                            }
                        });
                    },
                ))
                .child(self.case_modes(tab_id, uid, *case_mode, theme, cx))
                .into_any_element(),
            RuleDraft::Extract { .. } => div()
                .flex()
                .flex_col()
                .gap_1()
                .child(t("properties.batch.rule.filenameToTags"))
                .child(self.rule_field(uid, "pattern", &t("properties.batch.rule.template"), theme))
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
                            pane.update(cx, |this, cx| {
                                this.edit_rule(uid, cx, |draft| {
                                    if let RuleDraft::Extract { pattern } = draft {
                                        pattern.push_str(&token);
                                    }
                                });
                            });
                        })
                    }),
                ))
                .into_any_element(),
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
        pane: &Entity<Self>,
        uid: u64,
        selected: &[String],
        kind: &'static str,
        cx: &App,
    ) -> gpui_kit::AnyElement {
        div()
            .flex_row_dir(cx)
            .gap_1()
            .flex_wrap()
            .children(
                BATCH_FIELDS
                    .iter()
                    .filter(|(field, _, _)| *field != "DATE")
                    .map(|&(field, _, label_key)| {
                        toggle_line(
                            pane,
                            format!("multi-{kind}-{uid}-{field}"),
                            self.host.t(label_key, cx),
                            selected.iter().any(|item| item == field),
                            move |this, cx| {
                                this.edit_rule(uid, cx, |draft| {
                                    let fields = match draft {
                                        RuleDraft::Find { fields, .. } if kind == "find" => fields,
                                        RuleDraft::Clean { fields, .. } if kind == "clean" => {
                                            fields
                                        }
                                        _ => return,
                                    };
                                    if let Some(i) = fields.iter().position(|item| item == field) {
                                        fields.remove(i);
                                    } else {
                                        fields.push(field.to_owned());
                                    }
                                });
                            },
                        )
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
            (CaseMode::None, "none", "properties.batch.rule.caseKeep"),
            (CaseMode::Title, "title", "properties.batch.rule.caseTitle"),
            (CaseMode::Upper, "upper", "properties.batch.rule.caseUpper"),
            (CaseMode::Lower, "lower", "properties.batch.rule.caseLower"),
        ];
        let pane = cx.entity();
        dock_segmented_tabs(
            format!("multi-case-{tab_id}-{uid}"),
            None,
            modes.map(|(mode, id, key)| {
                (
                    format!("multi-case-{tab_id}-{uid}-{id}").into(),
                    self.host.t(key, cx),
                    mode,
                )
            }),
            current,
            theme,
            move |mode, cx| {
                pane.update(cx, |this, cx| {
                    this.edit_rule(uid, cx, |draft| {
                        if let RuleDraft::Clean { case_mode, .. } = draft {
                            *case_mode = mode;
                        }
                    });
                });
            },
        )
        .into_any_element()
    }

    fn edit_rule(&mut self, uid: u64, cx: &mut Context<Self>, edit: impl FnOnce(&mut RuleDraft)) {
        if let Some(rule) = self
            .draft
            .rules
            .iter_mut()
            .find(|rule| rule.enabled && rule.uid == uid)
        {
            edit(&mut rule.draft);
        }
        self.note_edit(cx);
    }
}
