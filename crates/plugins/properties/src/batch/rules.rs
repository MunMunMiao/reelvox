//! Rule drafts: form parsing, inline validation and conversion to batch rules.
//!
//! `rv-media` owns rule semantics (ECMAScript find/replace, auto-number limits) and
//! evaluates them for preview and apply; this module only reports why a draft is invalid.

use super::*;

pub(super) fn parse_auto(start: &str, pad: &str) -> Result<(i64, i64), ()> {
    let start = js_trim(start).parse::<i64>().map_err(|_| ())?;
    let pad = js_trim(pad).parse::<i64>().map_err(|_| ())?;
    rv_media::validate_auto_number(start, pad).map_err(|_| ())?;
    Ok((start, pad))
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Used by plugin integration tests")
)]
pub fn rule_error(draft: &RuleDraft, locale: rv_core::Locale) -> Option<String> {
    let t = |key| rv_i18n::t(locale, key).to_owned();
    match draft {
        RuleDraft::Auto { start, pad, .. } => {
            if parse_auto(start, pad).is_err() {
                Some(t("properties.batch.rule.autoNumberInvalid"))
            } else {
                None
            }
        }
        RuleDraft::Find {
            fields,
            pattern,
            regex,
            ..
        } => {
            if fields.is_empty() {
                Some(t("properties.batch.rule.selectFieldError"))
            } else if pattern.is_empty() {
                Some(t("properties.batch.rule.emptyPattern"))
            } else if *regex && let Err(error) = rv_media::validate_find_pattern(pattern) {
                Some(rv_i18n::t_args(
                    locale,
                    "properties.batch.rule.invalidRegex",
                    &[("detail", &error.detail)],
                ))
            } else {
                None
            }
        }
        RuleDraft::Clean { fields, .. } => {
            if fields.is_empty() {
                Some(t("properties.batch.rule.selectFieldError"))
            } else {
                None
            }
        }
        RuleDraft::Extract { pattern } => {
            if !pattern.contains('%') {
                Some(t("properties.batch.rule.invalidTemplate"))
            } else {
                None
            }
        }
    }
}

impl RuleDraft {
    pub(super) fn uid(&self) -> u64 {
        match self {
            Self::Auto { .. } => 1,
            Self::Find { .. } => 2,
            Self::Clean { .. } => 3,
            Self::Extract { .. } => 4,
        }
    }

    pub(super) fn to_rule(&self) -> Option<BatchRule> {
        match self {
            Self::Auto {
                start,
                pad,
                write_total,
                reset_per_disc,
            } => {
                let (start, pad_width) = parse_auto(start, pad).ok()?;
                Some(BatchRule::AutoNumber {
                    start,
                    pad_width,
                    write_total: *write_total,
                    reset_per_disc: *reset_per_disc,
                })
            }
            Self::Find {
                fields,
                pattern,
                replacement,
                regex,
                case_sensitive,
            } => {
                if fields.is_empty() || pattern.is_empty() {
                    return None;
                }
                Some(BatchRule::FindReplace {
                    fields: fields.clone(),
                    pattern: pattern.clone(),
                    replacement: replacement.clone(),
                    regex: *regex,
                    case_sensitive: *case_sensitive,
                })
            }
            Self::Clean {
                fields,
                trim,
                collapse,
                case_mode,
            } => {
                if fields.is_empty() {
                    return None;
                }
                Some(BatchRule::TextCleanup {
                    fields: fields.clone(),
                    trim: *trim,
                    collapse_spaces: *collapse,
                    case_mode: *case_mode,
                })
            }
            Self::Extract { pattern } => {
                if !pattern.contains('%') {
                    return None;
                }
                Some(BatchRule::FilenameExtract {
                    pattern: pattern.clone(),
                })
            }
        }
    }

    pub(super) fn text_slots(&self, uid: u64) -> Vec<(String, String)> {
        match self {
            Self::Auto { start, pad, .. } => vec![
                (format!("{uid}:start"), start.clone()),
                (format!("{uid}:pad"), pad.clone()),
            ],
            Self::Find {
                pattern,
                replacement,
                ..
            } => vec![
                (format!("{uid}:pattern"), pattern.clone()),
                (format!("{uid}:replacement"), replacement.clone()),
            ],
            Self::Clean { .. } => Vec::new(),
            Self::Extract { pattern } => vec![(format!("{uid}:pattern"), pattern.clone())],
        }
    }

    pub(super) fn set_text(&mut self, field: &str, value: String) -> bool {
        let slot = match (self, field) {
            (Self::Auto { start, .. }, "start") => start,
            (Self::Auto { pad, .. }, "pad") => pad,
            (Self::Find { pattern, .. }, "pattern") => pattern,
            (Self::Find { replacement, .. }, "replacement") => replacement,
            (Self::Extract { pattern }, "pattern") => pattern,
            _ => return false,
        };
        if *slot == value {
            return false;
        }
        *slot = value;
        true
    }
}
