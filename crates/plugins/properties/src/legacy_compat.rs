//! Pure tag-delta, cover-export, and batch-rule helper functions preserved for workspace tests.

#[cfg(any(test, feature = "test-support"))]
use std::collections::BTreeMap;
use std::path::Path;
#[cfg(feature = "test-support")]
use std::time::Duration;

#[cfg(any(test, feature = "test-support"))]
use rv_core::FieldAction;
use rv_core::TrackDetail;
#[cfg(any(test, feature = "test-support"))]
use rv_core::js_trim;
#[cfg(feature = "test-support")]
use rv_core::{BatchRule, CaseMode, Locale};

#[cfg(any(test, feature = "test-support"))]
pub(crate) const LEGACY_STANDARD_KEYS: &[&str] = &[
    "TITLE",
    "ARTIST",
    "ALBUM",
    "ALBUMARTIST",
    "TRACKNUMBER",
    "TRACKTOTAL",
    "DISCNUMBER",
    "DISCTOTAL",
    "DATE",
    "GENRE",
    "COMPOSER",
    "LYRICIST",
    "BPM",
    "COMMENT",
];

pub(crate) const CUE_KEYS: &[&str] = &["TITLE", "ARTIST", "ALBUM", "ALBUMARTIST", "GENRE", "DATE"];

#[cfg(feature = "test-support")]
pub const PREVIEW_DEBOUNCE: Duration = Duration::new(0, 200_000_000);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FieldMode {
    #[default]
    Keep,
    Set,
    Clear,
}

#[cfg(feature = "test-support")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleDraft {
    Auto {
        start: String,
        pad: String,
        write_total: bool,
        reset_per_disc: bool,
    },
    Find {
        fields: Vec<String>,
        pattern: String,
        replacement: String,
        regex: bool,
        case_sensitive: bool,
    },
    Clean {
        fields: Vec<String>,
        trim: bool,
        collapse: bool,
        case_mode: CaseMode,
    },
    Extract {
        pattern: String,
    },
}

#[cfg(feature = "test-support")]
fn parse_auto(start: &str, pad: &str) -> Result<(i64, i64), ()> {
    let start = js_trim(start).parse::<i64>().map_err(|_| ())?;
    let pad = js_trim(pad).parse::<i64>().map_err(|_| ())?;
    rv_media::validate_auto_number(start, pad).map_err(|_| ())?;
    Ok((start, pad))
}

#[cfg(feature = "test-support")]
pub fn rule_error(draft: &RuleDraft, locale: Locale) -> Option<String> {
    let t = |key| rv_i18n::t(locale, key).to_owned();
    match draft {
        RuleDraft::Auto { start, pad, .. } => parse_auto(start, pad)
            .err()
            .map(|_| t("properties.batch.rule.autoNumberInvalid")),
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
        RuleDraft::Clean { fields, .. } => fields
            .is_empty()
            .then(|| t("properties.batch.rule.selectFieldError")),
        RuleDraft::Extract { pattern } => {
            (!pattern.contains('%')).then(|| t("properties.batch.rule.invalidTemplate"))
        }
    }
}

#[cfg(feature = "test-support")]
impl RuleDraft {
    pub(crate) fn to_rule(&self) -> Option<BatchRule> {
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
                pattern.contains('%').then(|| BatchRule::FilenameExtract {
                    pattern: pattern.clone(),
                })
            }
        }
    }
}

pub(crate) fn canonical_field_from_detail(track: &TrackDetail, key: &str) -> String {
    let row = &track.row;
    let opt = |v: &Option<String>| v.clone().unwrap_or_default();
    let num = |v: Option<i64>| v.map(|n| n.to_string());
    let raw_tag = |k: &str| {
        track
            .tags
            .get(k)
            .filter(|values| !values.is_empty())
            .map(|values| values.join("; "))
    };
    match key {
        "TITLE" => raw_tag("TITLE").unwrap_or_else(|| opt(&row.title)),
        "ARTIST" => raw_tag("ARTIST").unwrap_or_else(|| opt(&row.artist)),
        "ALBUM" => raw_tag("ALBUM").unwrap_or_else(|| opt(&row.album)),
        "ALBUMARTIST" => raw_tag("ALBUMARTIST").unwrap_or_else(|| opt(&row.album_artist)),
        "GENRE" => raw_tag("GENRE").unwrap_or_else(|| opt(&row.genre)),
        "DATE" => raw_tag("DATE")
            .or_else(|| num(row.year))
            .unwrap_or_default(),
        "TRACKNUMBER" => raw_tag("TRACKNUMBER")
            .or_else(|| num(row.track_no))
            .unwrap_or_default(),
        "TRACKTOTAL" => raw_tag("TRACKTOTAL")
            .or_else(|| num(row.track_total))
            .unwrap_or_default(),
        "DISCNUMBER" => raw_tag("DISCNUMBER")
            .or_else(|| num(row.disc_no))
            .unwrap_or_default(),
        "DISCTOTAL" => raw_tag("DISCTOTAL")
            .or_else(|| num(row.disc_total))
            .unwrap_or_default(),
        "COMMENT" => raw_tag("COMMENT").unwrap_or_else(|| opt(&track.comment)),
        "COMPOSER" => raw_tag("COMPOSER").unwrap_or_default(),
        "CONDUCTOR" => raw_tag("CONDUCTOR").unwrap_or_default(),
        "LYRICIST" => raw_tag("LYRICIST").unwrap_or_default(),
        "BPM" => raw_tag("BPM").unwrap_or_default(),
        other => raw_tag(other).unwrap_or_default(),
    }
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Used by plugin integration tests")
)]
pub fn write_exported_cover(source: &Path, destination: &Path) -> std::io::Result<()> {
    use std::io::Write as _;
    let bytes = std::fs::read(source)?;
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let staging = parent.join(format!(".rv-cover-{}", uuid::Uuid::new_v4()));
    let mut output = std::fs::File::create_new(&staging)?;
    let result = (|| {
        output.write_all(&bytes)?;
        output.sync_all()?;
        drop(output);
        std::fs::rename(&staging, destination)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&staging);
    }
    result
}

/// Changed tag map for one track. CUE sheets only emit the six writable keys.
#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Used by plugin integration tests")
)]
pub fn compute_fields_delta(
    baseline_fields: &BTreeMap<String, String>,
    fields: &BTreeMap<String, String>,
    baseline_tags: &BTreeMap<String, Vec<String>>,
    raw_tags: &BTreeMap<String, Vec<String>>,
    is_cue: bool,
) -> BTreeMap<String, FieldAction> {
    let mut delta = BTreeMap::new();
    for &key in LEGACY_STANDARD_KEYS {
        if is_cue && !CUE_KEYS.contains(&key) {
            continue;
        }
        let current = fields.get(key).map_or("", |value| js_trim(value));
        let original = baseline_fields.get(key).map_or("", |value| js_trim(value));
        if current != original {
            delta.insert(
                key.to_owned(),
                if current.is_empty() {
                    FieldAction::Clear
                } else {
                    FieldAction::Set {
                        values: vec![current.to_owned()],
                    }
                },
            );
        }
    }
    if is_cue {
        return delta;
    }
    for (key, values) in raw_tags {
        if values.join("\0")
            != baseline_tags
                .get(key)
                .map_or(String::new(), |v| v.join("\0"))
        {
            delta.insert(key.clone(), tag_action(tag_values(raw_tags, key)));
        }
    }
    for key in baseline_tags
        .keys()
        .filter(|key| !raw_tags.contains_key(*key))
    {
        delta.insert(key.clone(), FieldAction::Clear);
    }
    delta
}

#[cfg(any(test, feature = "test-support"))]
fn tag_action(values: Vec<String>) -> FieldAction {
    if values.is_empty() {
        FieldAction::Clear
    } else {
        FieldAction::Set { values }
    }
}

#[cfg(any(test, feature = "test-support"))]
fn tag_values(tags: &BTreeMap<String, Vec<String>>, key: &str) -> Vec<String> {
    tags.get(key)
        .into_iter()
        .flatten()
        .map(|value| js_trim(value))
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Parses pixel `(width, height)` from PNG, JPEG, or WebP header bytes without pulling `image`.
pub(crate) fn parse_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG: 8-byte signature + 4-byte length + "IHDR" + 4-byte BE width + 4-byte BE height
    if bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return (w > 0 && h > 0).then_some((w, h));
    }

    // WebP: RIFF....WEBP
    if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        match &bytes[12..16] {
            b"VP8 " if bytes[23..26] == [0x9D, 0x01, 0x2A] => {
                let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
                let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
                return (w > 0 && h > 0).then_some((w, h));
            }
            b"VP8L" if bytes[20] == 0x2F => {
                let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
                let w = (bits & 0x3FFF) + 1;
                let h = ((bits >> 14) & 0x3FFF) + 1;
                return Some((w, h));
            }
            b"VP8X" => {
                let w = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]) + 1;
                let h = u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]) + 1;
                return Some((w, h));
            }
            _ => {}
        }
    }

    // JPEG: SOI 0xFF 0xD8 followed by segments
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2usize;
        while i + 1 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let marker = bytes[i];
            i += 1;
            if matches!(marker, 0xD8 | 0xD9) || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
                continue;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            if matches!(
                marker,
                0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
            ) && seg_len >= 7
            {
                let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
                let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
                return (w > 0 && h > 0).then_some((w, h));
            }
            i += seg_len;
        }
    }

    None
}
