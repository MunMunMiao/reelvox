//! LRC parsing, sidecar `.lrc` I/O, and the mutually exclusive lyrics write router.
//!
//! A track has exactly one lyrics document at a time: saving synced lyrics removes every
//! unsynced counterpart and vice versa. The write plan is a pure function so the editor can
//! render the same target badge and disabled reason that the save path will honour.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rv_core::{
    FieldAction, LrcFileEncoding, LrcTimestampPrecision, LyricsReadSource as CoreLyricsReadSource,
    LyricsSaveTarget as CoreLyricsSaveTarget, LyricsSettings, RpcErrorCode, RpcErrorPayload,
    SacdAreaKind, VirtualSubtrackLocator,
};
use rv_db::{LibraryDatabase, LibraryRepository};
use rv_taglib::{TaglibCallOptions, TaglibExecutor};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::metadata_edit::{EditError, apply_single_track_lyrics_edit};
use crate::support::path_to_string;
use crate::taglib_exec::default_taglib_executor;

/// Sidecar lyrics larger than this are rejected before any decode.
pub const MAX_LYRICS_FILE_BYTES: usize = 2 * 1024 * 1024;
/// `[offset:...]` headers are clamped to this range (milliseconds).
const MIN_LRC_OFFSET_MS: i64 = -600_000;
const MAX_LRC_OFFSET_MS: i64 = 600_000;
/// Parsed timestamps saturate here so hostile input never overflows `i64`.
const MAX_TIMESTAMP_MS: i64 = 599_999_999;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LyricsErrorCode {
    InvalidInput,
    NotFound,
    Io,
    TooLarge,
    UnsupportedEncoding,
    Edit,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct LyricsError {
    pub code: LyricsErrorCode,
    pub message: String,
}

impl LyricsError {
    pub fn new(code: LyricsErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new(LyricsErrorCode::InvalidInput, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(LyricsErrorCode::NotFound, message)
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self::new(LyricsErrorCode::Io, message)
    }

    pub fn too_large(message: impl Into<String>) -> Self {
        Self::new(LyricsErrorCode::TooLarge, message)
    }

    pub fn unsupported_encoding(message: impl Into<String>) -> Self {
        Self::new(LyricsErrorCode::UnsupportedEncoding, message)
    }

    pub fn to_rpc_code(&self) -> RpcErrorCode {
        match self.code {
            LyricsErrorCode::InvalidInput | LyricsErrorCode::TooLarge => {
                RpcErrorCode::InvalidArgument
            }
            LyricsErrorCode::NotFound => RpcErrorCode::NotFound,
            LyricsErrorCode::Io => RpcErrorCode::IoError,
            LyricsErrorCode::UnsupportedEncoding => RpcErrorCode::InvalidArgument,
            LyricsErrorCode::Edit => RpcErrorCode::WriteFailed,
        }
    }

    pub fn to_rpc_payload(&self) -> RpcErrorPayload {
        RpcErrorPayload::new(self.to_rpc_code(), self.message.clone(), None)
    }
}

impl From<EditError> for LyricsError {
    fn from(error: EditError) -> Self {
        Self::new(LyricsErrorCode::Edit, error.message)
    }
}

/// Whether a lyrics document carries a timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LyricsKind {
    #[default]
    Synced,
    Unsynced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LyricsSourceKind {
    Embedded,
    SidecarLrc,
}

/// Where a resolved lyrics document is read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LyricsReadSource {
    #[default]
    EmbeddedFirst,
    SidecarFirst,
    EmbeddedOnly,
    SidecarOnly,
}

/// Where a save writes to, independent of where the loaded lyrics were read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LyricsSaveTarget {
    #[default]
    EmbeddedOnly,
    SidecarOnly,
    EmbeddedAndSidecar,
}

impl From<CoreLyricsReadSource> for LyricsReadSource {
    fn from(value: CoreLyricsReadSource) -> Self {
        match value {
            CoreLyricsReadSource::EmbeddedFirstThenLrc => Self::EmbeddedFirst,
            CoreLyricsReadSource::LrcFirstThenEmbedded => Self::SidecarFirst,
            CoreLyricsReadSource::EmbeddedOnly => Self::EmbeddedOnly,
            CoreLyricsReadSource::ExternalLrcOnly => Self::SidecarOnly,
        }
    }
}

impl From<LyricsReadSource> for CoreLyricsReadSource {
    fn from(value: LyricsReadSource) -> Self {
        match value {
            LyricsReadSource::EmbeddedFirst => Self::EmbeddedFirstThenLrc,
            LyricsReadSource::SidecarFirst => Self::LrcFirstThenEmbedded,
            LyricsReadSource::EmbeddedOnly => Self::EmbeddedOnly,
            LyricsReadSource::SidecarOnly => Self::ExternalLrcOnly,
        }
    }
}

impl From<CoreLyricsSaveTarget> for LyricsSaveTarget {
    fn from(value: CoreLyricsSaveTarget) -> Self {
        match value {
            CoreLyricsSaveTarget::EmbeddedAndLrc => Self::EmbeddedAndSidecar,
            CoreLyricsSaveTarget::EmbeddedOnly => Self::EmbeddedOnly,
            CoreLyricsSaveTarget::ExternalLrcOnly => Self::SidecarOnly,
        }
    }
}

impl From<LyricsSaveTarget> for CoreLyricsSaveTarget {
    fn from(value: LyricsSaveTarget) -> Self {
        match value {
            LyricsSaveTarget::EmbeddedAndSidecar => Self::EmbeddedAndLrc,
            LyricsSaveTarget::EmbeddedOnly => Self::EmbeddedOnly,
            LyricsSaveTarget::SidecarOnly => Self::ExternalLrcOnly,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LyricsPluginSettings {
    pub read_source: LyricsReadSource,
    pub save_target: LyricsSaveTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LrcLine {
    pub time_ms: Option<i64>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LrcDisplayGroup {
    pub time_ms: Option<i64>,
    pub primary: String,
    pub translation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LrcDocument {
    pub meta_tags: Vec<(String, String)>,
    pub offset_ms: i64,
    pub lines: Vec<LrcLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadedLyrics {
    pub source: LyricsSourceKind,
    pub kind: LyricsKind,
    pub tag_label: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackLyricsSnapshot {
    pub track_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub container: String,
    pub codec: String,
    pub is_cue: bool,
    /// `true` when embedded tags cannot be written (e.g. `.iso` SACD, `.dff` DSDIFF, CUE,
    /// `shorten`, `.w64`, or OS read-only source).
    #[serde(default)]
    pub is_read_only_embedded: bool,
    pub sidecar_path: Option<PathBuf>,
    pub embedded: Option<LoadedLyrics>,
    pub sidecar: Option<LoadedLyrics>,
    /// Extra lyrics property keys found on disk (such as `LYRICS:<DESC>` from ID3v2 `USLT`
    /// frames with non-empty descriptions or literal `USLT`) so saving clears them cleanly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_embedded_keys: Vec<String>,
}

impl TrackLyricsSnapshot {
    /// The one document this track shows under `read_source`.
    ///
    /// CUE tracks never expose album-level embedded tags, so they always resolve to their
    /// own sidecar regardless of the configured read source.
    pub fn resolve(&self, read_source: LyricsReadSource) -> Option<&LoadedLyrics> {
        if self.is_cue {
            return self.sidecar.as_ref();
        }
        match read_source {
            LyricsReadSource::EmbeddedFirst => self.embedded.as_ref().or(self.sidecar.as_ref()),
            LyricsReadSource::SidecarFirst => self.sidecar.as_ref().or(self.embedded.as_ref()),
            LyricsReadSource::EmbeddedOnly => self.embedded.as_ref(),
            LyricsReadSource::SidecarOnly => self.sidecar.as_ref(),
        }
    }

    /// Resolves the active lyrics document using [`rv_core::LyricsSettings::read_source`].
    pub fn resolve_with_settings(&self, settings: &LyricsSettings) -> Option<&LoadedLyrics> {
        self.resolve(LyricsReadSource::from(settings.read_source))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LyricsSaveBlockReason {
    MissingTimestamps,
    SidecarRequiresSynced,
    CueRequiresSynced,
    ReadOnlyEmbeddedSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarWriteOp {
    Unchanged,
    Write(String),
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LyricsWritePlan {
    pub embedded_fields: BTreeMap<String, FieldAction>,
    pub sidecar_op: SidecarWriteOp,
    pub target_badge: String,
    pub can_save: bool,
    pub block_reason: Option<LyricsSaveBlockReason>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveLyricsResult {
    pub edit_batch_id: i64,
    pub target_badge: String,
    pub updated_embedded: bool,
    pub updated_sidecar: bool,
}

// --- LRC engine ---------------------------------------------------------------------------

struct LrcLines<'a> {
    rest: &'a str,
    has_cr: bool,
}

impl<'a> LrcLines<'a> {
    #[inline]
    fn new(raw: &'a str) -> Self {
        Self {
            rest: raw,
            has_cr: raw.contains('\r'),
        }
    }
}

impl<'a> Iterator for LrcLines<'a> {
    type Item = &'a str;

    #[inline]
    fn next(&mut self) -> Option<&'a str> {
        if self.rest.is_empty() {
            return None;
        }
        if !self.has_cr {
            return if let Some(pos) = self.rest.find('\n') {
                let line = &self.rest[..pos];
                self.rest = &self.rest[pos + 1..];
                Some(line)
            } else {
                Some(std::mem::take(&mut self.rest))
            };
        }
        let bytes = self.rest.as_bytes();
        if let Some(pos) = bytes.iter().position(|&b| b == b'\n' || b == b'\r') {
            let line = &self.rest[..pos];
            let next = if bytes[pos] == b'\r' && bytes.get(pos + 1) == Some(&b'\n') {
                pos + 2
            } else {
                pos + 1
            };
            self.rest = &self.rest[next..];
            Some(line)
        } else {
            Some(std::mem::take(&mut self.rest))
        }
    }
}

/// Parses LRC text into a document. Timed lines are stably sorted; untimed lines follow and
/// keep their original order.
pub fn parse_lyrics(raw: &str) -> LrcDocument {
    let mut meta_tags = Vec::new();
    let mut offset_ms = 0_i64;
    let mut timed: Vec<LrcLine> = Vec::with_capacity((raw.len() / 24).min(4_096));
    let mut untimed = Vec::new();
    let mut timestamps = Vec::with_capacity(4);
    let mut prev_ts = i64::MIN;
    let mut is_sorted = true;
    let has_word_ts = raw.contains('<');

    for line in LrcLines::new(raw) {
        let mut rest = line;
        timestamps.clear();
        let mut saw_tag = false;
        while rest.as_bytes().first() == Some(&b'[') {
            let after_open = &rest[1..];
            let Some(close) = after_open.find(']') else {
                break;
            };
            let content = &after_open[..close];
            if let Some(time_ms) = parse_timestamp_bytes(content.as_bytes()) {
                saw_tag = true;
                timestamps.push(time_ms);
                rest = &after_open[close + 1..];
                continue;
            }
            let Some((raw_key, value)) = content.split_once(':') else {
                break;
            };
            let key = raw_key.trim();
            // Only alphabetic headers (`ti`, `ar`, `offset`, …) are metadata; a numeric key
            // such as `[1:2.3456]` is malformed lyrics text, not a header to drop.
            if !key.bytes().next().is_some_and(|b| b.is_ascii_alphabetic()) {
                break;
            }
            saw_tag = true;
            if key.eq_ignore_ascii_case("offset") {
                if let Ok(parsed) = value.trim().parse::<i64>() {
                    offset_ms = parsed.clamp(MIN_LRC_OFFSET_MS, MAX_LRC_OFFSET_MS);
                }
            } else {
                meta_tags.push((key.to_ascii_lowercase(), value.to_owned()));
            }
            rest = &after_open[close + 1..];
        }

        let text = if has_word_ts {
            strip_word_timestamps(rest)
        } else {
            rest.to_owned()
        };
        match timestamps.as_slice() {
            [] => {
                if text.is_empty() && saw_tag {
                    continue;
                }
                untimed.push(LrcLine {
                    time_ms: None,
                    text,
                });
            }
            &[time_ms] => {
                if time_ms < prev_ts {
                    is_sorted = false;
                }
                prev_ts = time_ms;
                timed.push(LrcLine {
                    time_ms: Some(time_ms),
                    text,
                });
            }
            slice => {
                if let Some((&last, init)) = slice.split_last() {
                    for &time_ms in init {
                        if time_ms < prev_ts {
                            is_sorted = false;
                        }
                        prev_ts = time_ms;
                        timed.push(LrcLine {
                            time_ms: Some(time_ms),
                            text: text.clone(),
                        });
                    }
                    if last < prev_ts {
                        is_sorted = false;
                    }
                    prev_ts = last;
                    timed.push(LrcLine {
                        time_ms: Some(last),
                        text,
                    });
                }
            }
        }
    }

    if !is_sorted {
        timed.sort_by_key(|line| line.time_ms.unwrap_or(i64::MAX));
    }
    timed.extend(untimed);
    LrcDocument {
        meta_tags,
        offset_ms,
        lines: timed,
    }
}

/// Single-pass parser for `mm:ss`, `mm:ss.xx`, `mm:ss.xxx` and the `:` fraction variant.
#[inline]
fn parse_timestamp_bytes(bytes: &[u8]) -> Option<i64> {
    let mut i = 0;
    let len = bytes.len();
    let mut minutes = 0_i64;
    while i < len && bytes[i].is_ascii_digit() {
        minutes = minutes
            .saturating_mul(10)
            .saturating_add(i64::from(bytes[i] - b'0'));
        i += 1;
    }
    if i == 0 || i >= len || bytes[i] != b':' {
        return None;
    }
    i += 1;
    let sec_start = i;
    let mut seconds = 0_i64;
    while i < len && bytes[i].is_ascii_digit() {
        seconds = seconds
            .saturating_mul(10)
            .saturating_add(i64::from(bytes[i] - b'0'));
        i += 1;
    }
    if i == sec_start {
        return None;
    }
    let fraction_ms = if i == len {
        0
    } else if matches!(bytes[i], b'.' | b':') {
        i += 1;
        let frac_len = len - i;
        if !(1..=3).contains(&frac_len) {
            return None;
        }
        let mut frac = 0_i64;
        while i < len {
            if !bytes[i].is_ascii_digit() {
                return None;
            }
            frac = frac * 10 + i64::from(bytes[i] - b'0');
            i += 1;
        }
        match frac_len {
            1 => frac * 100,
            2 => frac * 10,
            _ => frac,
        }
    } else {
        return None;
    };
    let time_ms = minutes
        .saturating_mul(60_000)
        .saturating_add(seconds.saturating_mul(1_000))
        .saturating_add(fraction_ms);
    Some(time_ms.clamp(0, MAX_TIMESTAMP_MS))
}

#[inline]
fn is_meta_header_str(content: &str) -> bool {
    content
        .split_once(':')
        .and_then(|(key, _)| key.trim().bytes().next())
        .is_some_and(|b| b.is_ascii_alphabetic())
}

/// Removes inline enhanced-LRC word timestamps (`<00:12.34>`) so sentences stay readable.
fn strip_word_timestamps(text: &str) -> String {
    if !text.as_bytes().contains(&b'<') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.as_bytes().iter().position(|&b| b == b'<') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.as_bytes().iter().position(|&b| b == b'>')
            && parse_timestamp_bytes(&after_open.as_bytes()[..close]).is_some()
        {
            rest = &after_open[close + 1..];
            continue;
        }
        out.push('<');
        rest = after_open;
    }
    out.push_str(rest);
    out
}

/// True when the text has at least one parseable `[mm:ss]` timestamp.
pub fn has_valid_timestamps(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let mut pos = 0;
    while let Some(rel) = raw[pos..].find('[') {
        let idx = pos + rel;
        if idx > 0 && !matches!(bytes[idx - 1], b'\n' | b'\r') {
            pos = idx + 1;
            continue;
        }
        let mut cursor = idx;
        while cursor < bytes.len() && bytes[cursor] == b'[' {
            let after_open = cursor + 1;
            let Some(close_rel) = raw[after_open..].find([']', '\n', '\r']) else {
                return false;
            };
            let close = after_open + close_rel;
            if bytes[close] != b']' {
                cursor = close + 1;
                break;
            }
            if parse_timestamp_bytes(&bytes[after_open..close]).is_some() {
                return true;
            }
            if !is_meta_header_str(&raw[after_open..close]) {
                cursor = close + 1;
                break;
            }
            cursor = close + 1;
        }
        pos = cursor;
    }
    false
}

const TWO_DIGITS: [&str; 100] = [
    "00", "01", "02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12", "13", "14", "15",
    "16", "17", "18", "19", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29", "30", "31",
    "32", "33", "34", "35", "36", "37", "38", "39", "40", "41", "42", "43", "44", "45", "46", "47",
    "48", "49", "50", "51", "52", "53", "54", "55", "56", "57", "58", "59", "60", "61", "62", "63",
    "64", "65", "66", "67", "68", "69", "70", "71", "72", "73", "74", "75", "76", "77", "78", "79",
    "80", "81", "82", "83", "84", "85", "86", "87", "88", "89", "90", "91", "92", "93", "94", "95",
    "96", "97", "98", "99",
];

/// Serializes a document back to LRC. Millisecond precision is kept when `ms % 10 != 0`.
pub fn format_lrc(doc: &LrcDocument) -> String {
    use std::fmt::Write as _;

    let cap = doc
        .meta_tags
        .iter()
        .map(|(k, v)| k.len() + v.len() + 4)
        .sum::<usize>()
        + doc.lines.iter().map(|l| l.text.len() + 12).sum::<usize>()
        + 24;
    let mut out = String::with_capacity(cap);
    for (key, value) in &doc.meta_tags {
        out.push('[');
        out.push_str(key);
        out.push(':');
        out.push_str(value);
        out.push_str("]\n");
    }
    if doc.offset_ms != 0 {
        let _ = writeln!(out, "[offset:{:+}]", doc.offset_ms);
    }
    for line in &doc.lines {
        if let Some(time_ms) = line.time_ms {
            push_lrc_timestamp(&mut out, time_ms);
        }
        out.push_str(&line.text);
        out.push('\n');
    }
    out
}

#[inline]
fn push_lrc_timestamp(out: &mut String, time_ms: i64) {
    use std::fmt::Write as _;

    let time_ms = time_ms.max(0);
    let minutes = time_ms / 60_000;
    let seconds = ((time_ms / 1_000) % 60) as usize;
    let millis = (time_ms % 1_000) as usize;
    if minutes < 100 {
        out.push('[');
        out.push_str(TWO_DIGITS[minutes as usize]);
        out.push(':');
        out.push_str(TWO_DIGITS[seconds]);
        out.push('.');
        if millis.is_multiple_of(10) {
            out.push_str(TWO_DIGITS[millis / 10]);
        } else {
            out.push_str(TWO_DIGITS[millis / 10]);
            out.push(char::from(b'0' + (millis % 10) as u8));
        }
        out.push(']');
    } else if millis.is_multiple_of(10) {
        let _ = write!(out, "[{minutes:02}:{seconds:02}.{:02}]", millis / 10);
    } else {
        let _ = write!(out, "[{minutes:02}:{seconds:02}.{millis:03}]");
    }
}

/// Serializes an [`LrcDocument`] using explicit 2-digit (`[mm:ss.xx]`) or 3-digit (`[mm:ss.xxx]`)
/// timestamp precision from [`LrcTimestampPrecision`].
pub fn format_lrc_with_precision(doc: &LrcDocument, precision: LrcTimestampPrecision) -> String {
    use std::fmt::Write as _;

    let cap = doc
        .meta_tags
        .iter()
        .map(|(k, v)| k.len() + v.len() + 4)
        .sum::<usize>()
        + doc.lines.iter().map(|l| l.text.len() + 14).sum::<usize>()
        + 24;
    let mut out = String::with_capacity(cap);
    for (key, value) in &doc.meta_tags {
        out.push('[');
        out.push_str(key);
        out.push(':');
        out.push_str(value);
        out.push_str("]\n");
    }
    if doc.offset_ms != 0 {
        let _ = writeln!(out, "[offset:{:+}]", doc.offset_ms);
    }
    for line in &doc.lines {
        if let Some(time_ms) = line.time_ms {
            push_lrc_timestamp_with_precision(&mut out, time_ms, precision);
        }
        out.push_str(&line.text);
        out.push('\n');
    }
    out
}

#[inline]
fn push_lrc_timestamp_with_precision(
    out: &mut String,
    time_ms: i64,
    precision: LrcTimestampPrecision,
) {
    use std::fmt::Write as _;

    let time_ms = time_ms.max(0);
    let minutes = time_ms / 60_000;
    let seconds = ((time_ms / 1_000) % 60) as usize;
    let millis = (time_ms % 1_000) as usize;
    match precision {
        LrcTimestampPrecision::TwoDigits => {
            if minutes < 100 {
                out.push('[');
                out.push_str(TWO_DIGITS[minutes as usize]);
                out.push(':');
                out.push_str(TWO_DIGITS[seconds]);
                out.push('.');
                out.push_str(TWO_DIGITS[millis / 10]);
                out.push(']');
            } else {
                let _ = write!(out, "[{minutes:02}:{seconds:02}.{:02}]", millis / 10);
            }
        }
        LrcTimestampPrecision::ThreeDigits => {
            if minutes < 100 {
                out.push('[');
                out.push_str(TWO_DIGITS[minutes as usize]);
                out.push(':');
                out.push_str(TWO_DIGITS[seconds]);
                out.push('.');
                out.push_str(TWO_DIGITS[millis / 10]);
                out.push(char::from(b'0' + (millis % 10) as u8));
                out.push(']');
            } else {
                let _ = write!(out, "[{minutes:02}:{seconds:02}.{millis:03}]");
            }
        }
    }
}

/// Rewrites every leading `[mm:ss...]` timestamp in `raw` to `precision` (`[mm:ss.xx]` or
/// `[mm:ss.xxx]`), preserving line order, metadata headers, and trailing newline style.
pub fn rewrite_lrc_timestamps_precision(raw: &str, precision: LrcTimestampPrecision) -> String {
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let had_trailing_newline = raw.ends_with('\n') || raw.ends_with('\r');
    let mut out = String::with_capacity(raw.len() + 32);
    let mut first = true;
    for line in LrcLines::new(raw) {
        if !first {
            out.push('\n');
        }
        first = false;
        let mut rest = line;
        while rest.as_bytes().first() == Some(&b'[') {
            let after_open = &rest[1..];
            let Some(close) = after_open.find(']') else {
                break;
            };
            let content = &after_open[..close];
            if let Some(time_ms) = parse_timestamp_bytes(content.as_bytes()) {
                push_lrc_timestamp_with_precision(&mut out, time_ms, precision);
                rest = &after_open[close + 1..];
                continue;
            }
            if is_meta_header_str(content) {
                out.push('[');
                out.push_str(content);
                out.push(']');
                rest = &after_open[close + 1..];
                continue;
            }
            break;
        }
        out.push_str(rest);
    }
    if had_trailing_newline && !raw.is_empty() {
        out.push('\n');
    }
    out
}

/// Encodes `text` as `.lrc` file bytes according to [`LrcFileEncoding`] (`Utf8NoBom` vs
/// `Utf8WithBom` `[0xEF, 0xBB, 0xBF]`).
pub fn encode_lrc_bytes(text: &str, encoding: LrcFileEncoding) -> Vec<u8> {
    let clean = text.strip_prefix('\u{feff}').unwrap_or(text);
    match encoding {
        LrcFileEncoding::Utf8NoBom => clean.as_bytes().to_vec(),
        LrcFileEncoding::Utf8WithBom => {
            let mut out = Vec::with_capacity(3 + clean.len());
            out.extend_from_slice(&[0xef, 0xbb, 0xbf]);
            out.extend_from_slice(clean.as_bytes());
            out
        }
    }
}

fn encode_sidecar_text(text: &str, encoding: LrcFileEncoding) -> String {
    let clean = text.strip_prefix('\u{feff}').unwrap_or(text);
    match encoding {
        LrcFileEncoding::Utf8NoBom => clean.to_owned(),
        LrcFileEncoding::Utf8WithBom => format!("\u{feff}{clean}"),
    }
}

/// Joins the line texts without timestamps or headers.
pub fn format_plain_text(doc: &LrcDocument) -> String {
    doc.lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Folds `[offset:]` (plus an extra preview offset) into every timestamp and clears the header.
///
/// Effective display time is `(line_ms - total_offset).max(0)`, so baking with
/// `total_offset = doc.offset_ms + extra_offset_ms` leaves every effective time unchanged.
pub fn bake_offset_ms(doc: &mut LrcDocument, extra_offset_ms: i64) {
    let total_offset = doc.offset_ms.saturating_add(extra_offset_ms);
    for line in &mut doc.lines {
        if let Some(time_ms) = line.time_ms {
            line.time_ms = Some(time_ms.saturating_sub(total_offset).max(0));
        }
    }
    doc.offset_ms = 0;
    doc.meta_tags
        .retain(|(key, _)| !key.eq_ignore_ascii_case("offset"));
}

/// Stably sorts timed lines ascending; untimed lines end up last.
pub fn sort_lines_by_time(doc: &mut LrcDocument) {
    doc.lines
        .sort_by_key(|line| line.time_ms.unwrap_or(i64::MAX));
}

/// Turns a document into pure text with no headers or timestamps.
pub fn strip_timestamps(doc: &mut LrcDocument) {
    doc.meta_tags.clear();
    doc.offset_ms = 0;
    for line in &mut doc.lines {
        line.time_ms = None;
    }
}

/// Groups a document for display. With `show_bilingual`, exactly two consecutive lines that
/// share one timestamp merge into a primary/translation pair; runs of three or more stay apart.
pub fn build_display_groups(doc: &LrcDocument, show_bilingual: bool) -> Vec<LrcDisplayGroup> {
    let mut groups = Vec::new();
    let mut index = 0;
    while index < doc.lines.len() {
        let line = &doc.lines[index];
        let Some(time_ms) = line.time_ms else {
            groups.push(LrcDisplayGroup {
                time_ms: None,
                primary: line.text.clone(),
                translation: None,
            });
            index += 1;
            continue;
        };
        let mut end = index + 1;
        while end < doc.lines.len() && doc.lines[end].time_ms == Some(time_ms) {
            end += 1;
        }
        if show_bilingual && end - index == 2 {
            groups.push(LrcDisplayGroup {
                time_ms: Some(time_ms),
                primary: line.text.clone(),
                translation: Some(doc.lines[index + 1].text.clone()),
            });
        } else {
            for grouped in &doc.lines[index..end] {
                groups.push(LrcDisplayGroup {
                    time_ms: grouped.time_ms,
                    primary: grouped.text.clone(),
                    translation: None,
                });
            }
        }
        index = end;
    }
    groups
}

/// The last timed group whose effective time is at or before `play_ms`.
pub fn active_line_index(
    groups: &[LrcDisplayGroup],
    play_ms: i64,
    offset_ms: i64,
) -> Option<usize> {
    groups.iter().enumerate().rev().find_map(|(index, group)| {
        let time_ms = group.time_ms?;
        (time_ms.saturating_sub(offset_ms).max(0) <= play_ms).then_some(index)
    })
}

// --- Sidecar `.lrc` I/O ---------------------------------------------------------------

/// `<audio_stem>.lrc` for a normal file; `<cue_stem>.track<NN>.lrc` for a CUE track.
pub fn sidecar_lrc_path(
    audio_path: &Path,
    cue_path: Option<&Path>,
    cue_track_number: Option<i64>,
) -> PathBuf {
    sidecar_lrc_path_for_virtual(audio_path, cue_path, cue_track_number, None)
}

/// Computes the sidecar `.lrc` path for normal files, CUE virtual tracks, and `.iso / .dff`
/// virtual subtracks so multi-track disc containers never collide on a single `.lrc` file.
pub fn sidecar_lrc_path_for_virtual(
    audio_path: &Path,
    cue_path: Option<&Path>,
    cue_track_number: Option<i64>,
    subtrack: Option<VirtualSubtrackLocator>,
) -> PathBuf {
    if let (Some(cue_path), Some(track_number)) = (cue_path, cue_track_number) {
        let stem = cue_path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        let parent = cue_path.parent().unwrap_or_else(|| Path::new(""));
        return parent.join(format!("{stem}.track{track_number:02}.lrc"));
    }
    if let Some(subtrack) = subtrack {
        let stem = audio_path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        let parent = audio_path.parent().unwrap_or_else(|| Path::new(""));
        return match subtrack {
            VirtualSubtrackLocator::Sacd {
                area: SacdAreaKind::Multichannel,
                track_no,
            } => parent.join(format!("{stem}.mch.track{track_no:02}.lrc")),
            VirtualSubtrackLocator::Sacd { track_no, .. }
            | VirtualSubtrackLocator::DffTrack { track_no } => {
                parent.join(format!("{stem}.track{track_no:02}.lrc"))
            }
        };
    }
    audio_path.with_extension("lrc")
}

/// Decodes UTF-8, UTF-8 BOM, or UTF-16 LE/BE BOM bytes.
pub fn decode_lyrics_bytes(bytes: &[u8]) -> Result<String, LyricsError> {
    if bytes.len() > MAX_LYRICS_FILE_BYTES {
        return Err(LyricsError::too_large(format!(
            "Lyrics file exceeds {MAX_LYRICS_FILE_BYTES} bytes"
        )));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return decode_utf8(rest);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xff, 0xfe]) {
        return decode_utf16(rest, true);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xfe, 0xff]) {
        return decode_utf16(rest, false);
    }
    decode_utf8(bytes)
}

fn decode_utf8(bytes: &[u8]) -> Result<String, LyricsError> {
    String::from_utf8(bytes.to_vec())
        .map_err(|_| LyricsError::unsupported_encoding("Lyrics file is not valid UTF-8"))
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> Result<String, LyricsError> {
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if little_endian {
                u16::from_le_bytes(*pair)
            } else {
                u16::from_be_bytes(*pair)
            }
        })
        .collect::<Vec<_>>();
    String::from_utf16(&units)
        .map_err(|_| LyricsError::unsupported_encoding("Lyrics file is not valid UTF-16"))
}

/// Reads a sidecar `.lrc`; `Ok(None)` when it does not exist.
pub fn read_sidecar_lrc_bytes(path: &Path) -> Result<Option<Vec<u8>>, LyricsError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(LyricsError::io(format!(
                "Cannot read lyrics file ({}): {error}",
                path_to_string(path)
            )));
        }
    };
    if !metadata.is_file() {
        return Err(LyricsError::io(format!(
            "Lyrics path is not a regular file ({})",
            path_to_string(path)
        )));
    }
    if metadata.len() > MAX_LYRICS_FILE_BYTES as u64 {
        return Err(LyricsError::too_large(format!(
            "Lyrics file exceeds {MAX_LYRICS_FILE_BYTES} bytes"
        )));
    }
    match fs::read(path) {
        Ok(bytes) if bytes.len() > MAX_LYRICS_FILE_BYTES => Err(LyricsError::too_large(format!(
            "Lyrics file exceeds {MAX_LYRICS_FILE_BYTES} bytes"
        ))),
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(LyricsError::io(format!(
            "Cannot read lyrics file ({}): {error}",
            path_to_string(path)
        ))),
    }
}

/// Writes the sidecar next to its target through a fsynced sibling temp file and an atomic
/// rename, or deletes it when `bytes` is `None`.
pub(crate) fn write_sidecar_lrc_atomic(
    path: &Path,
    bytes: Option<&[u8]>,
) -> Result<(), LyricsError> {
    let Some(bytes) = bytes else {
        return match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(LyricsError::io(format!(
                "Failed to remove lyrics file ({}): {error}",
                path_to_string(path)
            ))),
        };
    };
    if bytes.len() > MAX_LYRICS_FILE_BYTES {
        return Err(LyricsError::too_large(format!(
            "Lyrics file exceeds {MAX_LYRICS_FILE_BYTES} bytes"
        )));
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temp_path = parent.join(format!(
        ".rv-lrc-{}-{}.lrc",
        std::process::id(),
        Uuid::new_v4()
    ));
    let result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp_path, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result.map_err(|error| {
        LyricsError::io(format!(
            "Failed to write lyrics file ({}): {error}",
            path_to_string(path)
        ))
    })
}

// --- Format families and embedded tag routing -------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormatFamily {
    Id3v2,
    Mp4,
    Asf,
    VorbisApe,
}

const ID3V2_CONTAINERS: &[&str] = &[
    "mp3",
    "mpeg",
    "wav",
    "riff",
    "aiff",
    "dsf",
    "tta",
    "trueaudio",
];
const ID3V2_CODECS: &[&str] = &["mp3", "tta", "dsd"];
const MP4_CONTAINERS: &[&str] = &["mp4", "m4a", "m4b", "alac"];
const ASF_CONTAINERS: &[&str] = &["asf", "wma"];
const ASF_CODECS: &[&str] = &["wma", "wmav1", "wmav2", "wmalossless", "wmapro"];

fn format_family(container: &str, codec: &str) -> FormatFamily {
    let container = container.trim().to_ascii_lowercase();
    let codec = codec.trim().to_ascii_lowercase();
    let matches = |list: &[&str], value: &str| list.contains(&value);
    if matches(ID3V2_CONTAINERS, &container) || matches(ID3V2_CODECS, &codec) {
        FormatFamily::Id3v2
    } else if matches(MP4_CONTAINERS, &container) {
        FormatFamily::Mp4
    } else if matches(ASF_CONTAINERS, &container) || matches(ASF_CODECS, &codec) {
        FormatFamily::Asf
    } else {
        FormatFamily::VorbisApe
    }
}

fn property_value<'a>(properties: &'a BTreeMap<String, Vec<String>>, key: &str) -> Option<&'a str> {
    properties
        .iter()
        .find(|(existing, _)| existing.eq_ignore_ascii_case(key))
        .and_then(|(_, values)| values.iter().find(|value| !value.trim().is_empty()))
        .map(String::as_str)
}

/// Matches `LYRICS:<DESC>` (TagLib ID3v2 described `USLT`) and `LYRICS-<LANG>` (FFmpeg
/// Vorbis/ID3 language-suffixed keys such as `lyrics-eng` / `lyrics-xxx`).
fn is_prefixed_lyrics_key(key: &str) -> bool {
    const COLON: &[u8] = b"LYRICS:";
    const HYPHEN: &[u8] = b"LYRICS-";
    let bytes = key.as_bytes();
    (bytes.len() > COLON.len() && bytes[..COLON.len()].eq_ignore_ascii_case(COLON))
        || (bytes.len() > HYPHEN.len() && bytes[..HYPHEN.len()].eq_ignore_ascii_case(HYPHEN))
}

fn prefixed_lyrics_value(properties: &BTreeMap<String, Vec<String>>) -> Option<&str> {
    properties
        .iter()
        .filter(|(key, _)| is_prefixed_lyrics_key(key))
        .find_map(|(_, values)| values.iter().find(|value| !value.trim().is_empty()))
        .map(String::as_str)
}

fn collect_extra_lyrics_keys(properties: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    properties
        .keys()
        .filter(|key| {
            let upper = key.to_ascii_uppercase();
            is_prefixed_lyrics_key(&upper)
                || matches!(
                    upper.as_str(),
                    "USLT"
                        | "SYNCED LYRICS"
                        | "UNSYNCED LYRICS"
                        | "UNSYNCHRONIZEDLYRICS"
                        | "SYNCHRONIZEDLYRICS"
                        | "SYNCHRONISEDLYRICS"
                )
        })
        .cloned()
        .collect()
}

fn loaded(kind: LyricsKind, tag_label: &str, text: &str) -> LoadedLyrics {
    LoadedLyrics {
        source: LyricsSourceKind::Embedded,
        kind,
        tag_label: tag_label.to_owned(),
        text: text.to_owned(),
    }
}

fn loaded_auto(tag_label: &str, text: &str) -> LoadedLyrics {
    let kind = if has_valid_timestamps(text) {
        LyricsKind::Synced
    } else {
        LyricsKind::Unsynced
    };
    loaded(kind, tag_label, text)
}

/// The embedded lyrics a file exposes, with synced tags preferred over unsynced ones.
fn extract_embedded_lyrics(
    container: &str,
    codec: &str,
    properties: &BTreeMap<String, Vec<String>>,
) -> Option<LoadedLyrics> {
    let synced = property_value(properties, "SYNCEDLYRICS")
        .or_else(|| property_value(properties, "SYNCED LYRICS"))
        .or_else(|| property_value(properties, "SYNCHRONIZEDLYRICS"))
        .or_else(|| property_value(properties, "SYNCHRONISEDLYRICS"));
    let lyrics = property_value(properties, "LYRICS");
    let lyrics_prefixed = prefixed_lyrics_value(properties);
    let literal_uslt = property_value(properties, "USLT");
    let unsynced = property_value(properties, "UNSYNCEDLYRICS")
        .or_else(|| property_value(properties, "UNSYNCED LYRICS"))
        .or_else(|| property_value(properties, "UNSYNCHRONISEDLYRICS"))
        .or_else(|| property_value(properties, "UNSYNCHRONIZEDLYRICS"));

    match format_family(container, codec) {
        FormatFamily::Id3v2 => {
            if let Some(text) = synced {
                return Some(loaded(LyricsKind::Synced, "SYLT", text));
            }
            if let Some(text) = lyrics.or(lyrics_prefixed).or(literal_uslt) {
                return Some(loaded_auto("USLT", text));
            }
            unsynced.map(|text| loaded_auto("UNSYNCEDLYRICS", text))
        }
        FormatFamily::VorbisApe => {
            if let Some(text) = synced {
                return Some(loaded(LyricsKind::Synced, "SYNCEDLYRICS", text));
            }
            if let Some(text) = lyrics.or(lyrics_prefixed)
                && has_valid_timestamps(text)
            {
                return Some(loaded(LyricsKind::Synced, "LYRICS", text));
            }
            if let Some(text) = literal_uslt
                && has_valid_timestamps(text)
            {
                return Some(loaded(LyricsKind::Synced, "USLT", text));
            }
            if let Some(text) = unsynced {
                return Some(loaded_auto("UNSYNCEDLYRICS", text));
            }
            if let Some(text) = literal_uslt {
                return Some(loaded(LyricsKind::Unsynced, "USLT", text));
            }
            lyrics
                .or(lyrics_prefixed)
                .map(|text| loaded(LyricsKind::Unsynced, "LYRICS", text))
        }
        FormatFamily::Mp4 => {
            if let Some(text) = synced {
                return Some(loaded_auto("SYNCEDLYRICS", text));
            }
            if let Some(text) = lyrics.or(lyrics_prefixed)
                && has_valid_timestamps(text)
            {
                return Some(loaded(LyricsKind::Synced, "©lyr", text));
            }
            if let Some(text) = literal_uslt
                && has_valid_timestamps(text)
            {
                return Some(loaded(LyricsKind::Synced, "USLT", text));
            }
            if let Some(text) = lyrics.or(lyrics_prefixed) {
                return Some(loaded(LyricsKind::Unsynced, "©lyr", text));
            }
            if let Some(text) = unsynced {
                return Some(loaded_auto("UNSYNCEDLYRICS", text));
            }
            literal_uslt.map(|text| loaded(LyricsKind::Unsynced, "USLT", text))
        }
        FormatFamily::Asf => {
            if let Some(text) = synced {
                return Some(loaded(LyricsKind::Synced, "WM/Lyrics_Synchronised", text));
            }
            if let Some(text) = lyrics.or(lyrics_prefixed) {
                return Some(loaded_auto("WM/Lyrics", text));
            }
            if let Some(text) = literal_uslt {
                return Some(loaded_auto("USLT", text));
            }
            unsynced.map(|text| loaded_auto("UNSYNCEDLYRICS", text))
        }
    }
}

// --- Write planning ---------------------------------------------------------------------

fn embedded_label(family: FormatFamily, kind: LyricsKind) -> &'static str {
    match (family, kind) {
        (FormatFamily::Id3v2, LyricsKind::Synced) => "SYLT",
        (FormatFamily::Id3v2, LyricsKind::Unsynced) => "USLT",
        (FormatFamily::VorbisApe, LyricsKind::Synced) => "LYRICS",
        (FormatFamily::VorbisApe, LyricsKind::Unsynced) => "UNSYNCEDLYRICS",
        (FormatFamily::Mp4, LyricsKind::Synced) => "SYNCEDLYRICS",
        (FormatFamily::Mp4, LyricsKind::Unsynced) => "©lyr",
        (FormatFamily::Asf, LyricsKind::Synced) => "WM/Lyrics_Synchronised",
        (FormatFamily::Asf, LyricsKind::Unsynced) => "WM/Lyrics",
    }
}

fn sidecar_badge(snapshot: &TrackLyricsSnapshot) -> String {
    if snapshot.is_cue || snapshot.is_read_only_embedded {
        return snapshot
            .sidecar_path
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".lrc".to_owned());
    }
    ".lrc".to_owned()
}

fn sync_value(family: FormatFamily, raw_text: &str) -> String {
    if matches!(family, FormatFamily::Id3v2 | FormatFamily::Asf) {
        let mut doc = parse_lyrics(raw_text);
        if doc.offset_ms != 0 {
            bake_offset_ms(&mut doc, 0);
            return format_lrc(&doc);
        }
    }
    raw_text.to_owned()
}

fn plain_unsynced_value(raw_text: &str) -> String {
    if has_valid_timestamps(raw_text) {
        let mut doc = parse_lyrics(raw_text);
        strip_timestamps(&mut doc);
        format_plain_text(&doc)
    } else {
        raw_text.to_owned()
    }
}

fn embedded_fields_for(
    family: FormatFamily,
    kind: LyricsKind,
    raw_text: &str,
    is_empty: bool,
) -> BTreeMap<String, FieldAction> {
    let mut fields = BTreeMap::new();
    let clear_keys: &[&str] = match family {
        FormatFamily::VorbisApe => &[
            "LYRICS",
            "UNSYNCEDLYRICS",
            "UNSYNCHRONISEDLYRICS",
            "SYNCEDLYRICS",
        ],
        FormatFamily::Id3v2 | FormatFamily::Asf | FormatFamily::Mp4 => {
            &["SYNCEDLYRICS", "LYRICS", "UNSYNCEDLYRICS"]
        }
    };
    for &key in clear_keys {
        fields.insert(key.to_owned(), FieldAction::Clear);
    }
    if is_empty {
        return fields;
    }
    let (target_key, value) = match (kind, family) {
        (LyricsKind::Synced, FormatFamily::Id3v2 | FormatFamily::Asf) => {
            ("SYNCEDLYRICS", sync_value(family, raw_text))
        }
        (LyricsKind::Synced, FormatFamily::VorbisApe) => ("LYRICS", raw_text.to_owned()),
        (LyricsKind::Synced, FormatFamily::Mp4) => ("SYNCEDLYRICS", raw_text.to_owned()),
        (LyricsKind::Unsynced, FormatFamily::VorbisApe) => {
            ("UNSYNCEDLYRICS", plain_unsynced_value(raw_text))
        }
        (LyricsKind::Unsynced, FormatFamily::Id3v2 | FormatFamily::Asf | FormatFamily::Mp4) => {
            ("LYRICS", plain_unsynced_value(raw_text))
        }
    };
    fields.insert(
        target_key.to_owned(),
        FieldAction::Set {
            values: vec![value],
        },
    );
    fields
}

fn sidecar_op_for(
    save_target: LyricsSaveTarget,
    kind: LyricsKind,
    raw_text: &str,
    is_empty: bool,
) -> SidecarWriteOp {
    match save_target {
        LyricsSaveTarget::EmbeddedOnly => SidecarWriteOp::Unchanged,
        LyricsSaveTarget::SidecarOnly | LyricsSaveTarget::EmbeddedAndSidecar => {
            if is_empty {
                SidecarWriteOp::Delete
            } else if kind == LyricsKind::Synced {
                SidecarWriteOp::Write(raw_text.to_owned())
            } else {
                SidecarWriteOp::Unchanged
            }
        }
    }
}

fn target_badge(
    snapshot: &TrackLyricsSnapshot,
    family: FormatFamily,
    kind: LyricsKind,
    save_target: LyricsSaveTarget,
    is_empty: bool,
) -> String {
    if is_empty {
        return String::new();
    }
    match save_target {
        LyricsSaveTarget::EmbeddedOnly => embedded_label(family, kind).to_owned(),
        LyricsSaveTarget::SidecarOnly => sidecar_badge(snapshot),
        LyricsSaveTarget::EmbeddedAndSidecar => {
            if kind == LyricsKind::Synced {
                format!(
                    "{} + {}",
                    embedded_label(family, kind),
                    sidecar_badge(snapshot)
                )
            } else {
                embedded_label(family, kind).to_owned()
            }
        }
    }
}

fn plan_cue_write(
    snapshot: &TrackLyricsSnapshot,
    kind: LyricsKind,
    raw_text: &str,
    is_empty: bool,
) -> LyricsWritePlan {
    let badge = sidecar_badge(snapshot);
    let blocked = |reason| LyricsWritePlan {
        embedded_fields: BTreeMap::new(),
        sidecar_op: SidecarWriteOp::Unchanged,
        target_badge: badge.clone(),
        can_save: false,
        block_reason: Some(reason),
    };
    if is_empty {
        return LyricsWritePlan {
            embedded_fields: BTreeMap::new(),
            sidecar_op: SidecarWriteOp::Delete,
            target_badge: String::new(),
            can_save: true,
            block_reason: None,
        };
    }
    if kind == LyricsKind::Unsynced {
        return blocked(LyricsSaveBlockReason::CueRequiresSynced);
    }
    if !has_valid_timestamps(raw_text) {
        return blocked(LyricsSaveBlockReason::MissingTimestamps);
    }
    LyricsWritePlan {
        embedded_fields: BTreeMap::new(),
        sidecar_op: SidecarWriteOp::Write(raw_text.to_owned()),
        target_badge: badge,
        can_save: true,
        block_reason: None,
    }
}

/// Builds the mutually exclusive write plan the editor renders and the save path executes.
pub fn plan_lyrics_write(
    snapshot: &TrackLyricsSnapshot,
    kind: LyricsKind,
    raw_text: &str,
    save_target: LyricsSaveTarget,
) -> LyricsWritePlan {
    plan_lyrics_write_internal(
        snapshot,
        kind,
        raw_text,
        save_target,
        None,
        LrcFileEncoding::Utf8NoBom,
    )
}

/// Builds a lyrics write plan honoring [`rv_core::LyricsSettings`] (`save_target`,
/// `timestamp_precision` 2-digit vs 3-digit formatting, and `lrc_encoding` UTF-8 vs UTF-8 BOM).
pub fn plan_lyrics_write_with_settings(
    snapshot: &TrackLyricsSnapshot,
    kind: LyricsKind,
    raw_text: &str,
    settings: &LyricsSettings,
) -> LyricsWritePlan {
    plan_lyrics_write_internal(
        snapshot,
        kind,
        raw_text,
        LyricsSaveTarget::from(settings.save_target),
        Some(settings.timestamp_precision),
        settings.lrc_encoding,
    )
}

fn plan_lyrics_write_internal(
    snapshot: &TrackLyricsSnapshot,
    kind: LyricsKind,
    raw_text: &str,
    save_target: LyricsSaveTarget,
    precision: Option<LrcTimestampPrecision>,
    lrc_encoding: LrcFileEncoding,
) -> LyricsWritePlan {
    let clean_raw = raw_text.strip_prefix('\u{feff}').unwrap_or(raw_text);
    let is_empty = clean_raw.trim().is_empty();
    let formatted_synced = if !is_empty && kind == LyricsKind::Synced {
        if let Some(prec) = precision {
            rewrite_lrc_timestamps_precision(clean_raw, prec)
        } else {
            clean_raw.to_owned()
        }
    } else {
        clean_raw.to_owned()
    };
    let effective_text = formatted_synced.as_str();

    if snapshot.is_cue {
        let mut plan = plan_cue_write(snapshot, kind, effective_text, is_empty);
        if let SidecarWriteOp::Write(text) = plan.sidecar_op {
            plan.sidecar_op = SidecarWriteOp::Write(encode_sidecar_text(&text, lrc_encoding));
        }
        return plan;
    }

    if snapshot.is_read_only_embedded {
        if save_target == LyricsSaveTarget::EmbeddedOnly {
            return LyricsWritePlan {
                embedded_fields: BTreeMap::new(),
                sidecar_op: SidecarWriteOp::Unchanged,
                target_badge: sidecar_badge(snapshot),
                can_save: false,
                block_reason: Some(LyricsSaveBlockReason::ReadOnlyEmbeddedSource),
            };
        }
        // For read-only embedded sources (e.g. `.iso`, `.dff`), `SidecarOnly` and
        // `EmbeddedAndSidecar` route exclusively to the external `.lrc` sidecar.
        let badge = sidecar_badge(snapshot);
        if is_empty {
            return LyricsWritePlan {
                embedded_fields: BTreeMap::new(),
                sidecar_op: SidecarWriteOp::Delete,
                target_badge: String::new(),
                can_save: true,
                block_reason: None,
            };
        }
        if kind == LyricsKind::Unsynced {
            return LyricsWritePlan {
                embedded_fields: BTreeMap::new(),
                sidecar_op: SidecarWriteOp::Unchanged,
                target_badge: badge,
                can_save: false,
                block_reason: Some(LyricsSaveBlockReason::SidecarRequiresSynced),
            };
        }
        if !has_valid_timestamps(effective_text) {
            return LyricsWritePlan {
                embedded_fields: BTreeMap::new(),
                sidecar_op: SidecarWriteOp::Unchanged,
                target_badge: badge,
                can_save: false,
                block_reason: Some(LyricsSaveBlockReason::MissingTimestamps),
            };
        }
        return LyricsWritePlan {
            embedded_fields: BTreeMap::new(),
            sidecar_op: SidecarWriteOp::Write(encode_sidecar_text(effective_text, lrc_encoding)),
            target_badge: badge,
            can_save: true,
            block_reason: None,
        };
    }

    let family = format_family(&snapshot.container, &snapshot.codec);
    let mut plan = LyricsWritePlan {
        embedded_fields: BTreeMap::new(),
        sidecar_op: SidecarWriteOp::Unchanged,
        target_badge: String::new(),
        can_save: true,
        block_reason: None,
    };
    if !is_empty {
        if kind == LyricsKind::Synced && !has_valid_timestamps(effective_text) {
            plan.can_save = false;
            plan.block_reason = Some(LyricsSaveBlockReason::MissingTimestamps);
        }
        if kind == LyricsKind::Unsynced && save_target == LyricsSaveTarget::SidecarOnly {
            plan.can_save = false;
            plan.block_reason = Some(LyricsSaveBlockReason::SidecarRequiresSynced);
        }
    }
    if matches!(
        save_target,
        LyricsSaveTarget::EmbeddedOnly | LyricsSaveTarget::EmbeddedAndSidecar
    ) {
        let mut embedded = embedded_fields_for(family, kind, effective_text, is_empty);
        if let Some(prec) = precision
            && kind == LyricsKind::Synced
            && !is_empty
            && let Some(FieldAction::Set { values }) = embedded.get_mut("SYNCEDLYRICS")
        {
            for val in values.iter_mut() {
                *val = rewrite_lrc_timestamps_precision(val, prec);
            }
        }
        plan.embedded_fields = embedded;
        for extra_key in &snapshot.extra_embedded_keys {
            plan.embedded_fields
                .entry(extra_key.clone())
                .or_insert(FieldAction::Clear);
        }
    }
    plan.sidecar_op = match sidecar_op_for(save_target, kind, effective_text, is_empty) {
        SidecarWriteOp::Write(text) => {
            SidecarWriteOp::Write(encode_sidecar_text(&text, lrc_encoding))
        }
        other => other,
    };
    plan.target_badge = target_badge(snapshot, family, kind, save_target, is_empty);
    plan
}

// --- Load / save service ----------------------------------------------------------------

fn load_track_lyrics_blocking(
    handle: &LibraryDatabase,
    track_id: i64,
    taglib: &dyn TaglibExecutor,
) -> Result<TrackLyricsSnapshot, LyricsError> {
    let repo = LibraryRepository::new(handle.clone());
    let detail = repo
        .get_tracks(&[track_id])
        .map_err(|error| LyricsError::io(error.message))?
        .into_iter()
        .next()
        .ok_or_else(|| LyricsError::not_found(format!("Track {track_id} not found")))?;
    let is_cue = detail.row.cue_path.is_some() && detail.row.cue_track_no.is_some();
    let subtrack = VirtualSubtrackLocator::from_track_key(&detail.track_key).map(|(_, loc)| loc);
    let is_read_only_container = matches!(
        detail.row.container.as_str(),
        "sacd-iso" | "dsdiff" | "shorten" | "w64"
    ) || subtrack.is_some();
    let is_read_only_embedded = is_cue || is_read_only_container || !detail.row.writable;
    let audio_path = Path::new(&detail.row.path);
    let cue_path = detail.row.cue_path.as_deref().map(Path::new);
    let sidecar_path =
        sidecar_lrc_path_for_virtual(audio_path, cue_path, detail.row.cue_track_no, subtrack);

    let mut container = detail.row.container.clone();
    let mut codec = detail.row.codec.clone();
    let mut embedded = None;
    let mut extra_embedded_keys = Vec::new();
    let mut audio_error = None;
    if !is_cue && !is_read_only_container {
        match taglib.read_tags_and_properties(audio_path, TaglibCallOptions::default()) {
            Ok(summary) => {
                container = summary.container;
                codec = summary.codec;
                extra_embedded_keys = collect_extra_lyrics_keys(&summary.properties);
                embedded = extract_embedded_lyrics(&container, &codec, &summary.properties);
            }
            Err(error) => audio_error = Some(error.to_string()),
        }
    } else if !is_cue && !detail.tags.is_empty() {
        embedded = extract_embedded_lyrics(&container, &codec, &detail.tags);
    }

    let sidecar = match read_sidecar_lrc_bytes(&sidecar_path)? {
        Some(bytes) => {
            let text = decode_lyrics_bytes(&bytes)?;
            let kind = if has_valid_timestamps(&text) {
                LyricsKind::Synced
            } else {
                LyricsKind::Unsynced
            };
            Some(LoadedLyrics {
                source: LyricsSourceKind::SidecarLrc,
                kind,
                tag_label: ".lrc".to_owned(),
                text,
            })
        }
        None => None,
    };

    if let Some(error) = audio_error
        && sidecar.is_none()
    {
        return Err(LyricsError::io(error));
    }

    Ok(TrackLyricsSnapshot {
        track_id,
        title: detail.row.title,
        container,
        codec,
        is_cue,
        is_read_only_embedded,
        sidecar_path: Some(sidecar_path),
        embedded,
        sidecar,
        extra_embedded_keys,
    })
}

/// Reads a track's embedded tags (fast summary read) and its sidecar `.lrc`.
pub async fn load_track_lyrics(
    handle: &LibraryDatabase,
    track_id: i64,
) -> Result<TrackLyricsSnapshot, LyricsError> {
    load_track_lyrics_with_taglib(handle, track_id, None).await
}

pub async fn load_track_lyrics_with_taglib(
    handle: &LibraryDatabase,
    track_id: i64,
    taglib: Option<Arc<dyn TaglibExecutor>>,
) -> Result<TrackLyricsSnapshot, LyricsError> {
    let handle = handle.clone();
    let taglib = taglib.unwrap_or_else(default_taglib_executor);
    tokio::task::spawn_blocking(move || {
        load_track_lyrics_blocking(&handle, track_id, taglib.as_ref())
    })
    .await
    .map_err(|error| LyricsError::io(format!("Lyrics load task failed: {error}")))?
}

fn block_reason_message(reason: Option<LyricsSaveBlockReason>) -> &'static str {
    match reason {
        Some(LyricsSaveBlockReason::MissingTimestamps) => {
            "Synced lyrics need at least one [mm:ss] timestamp"
        }
        Some(LyricsSaveBlockReason::SidecarRequiresSynced) => {
            "A sidecar .lrc only supports synced lyrics; add timestamps or save to the audio tag"
        }
        Some(LyricsSaveBlockReason::CueRequiresSynced) => {
            "CUE tracks only support synced sidecar .lrc lyrics"
        }
        Some(LyricsSaveBlockReason::ReadOnlyEmbeddedSource) => {
            "This audio source is read-only and cannot store embedded lyrics; save to an external .lrc file instead"
        }
        None => "The lyrics write plan cannot be saved",
    }
}

/// Plans and applies one track's lyrics write through the metadata edit journal.
pub async fn save_track_lyrics(
    handle: &LibraryDatabase,
    data_dir: &Path,
    track_id: i64,
    kind: LyricsKind,
    raw_text: &str,
    save_target: LyricsSaveTarget,
) -> Result<SaveLyricsResult, LyricsError> {
    save_track_lyrics_with_taglib(
        handle,
        data_dir,
        track_id,
        kind,
        raw_text,
        save_target,
        None,
    )
    .await
}

pub async fn save_track_lyrics_with_taglib(
    handle: &LibraryDatabase,
    data_dir: &Path,
    track_id: i64,
    kind: LyricsKind,
    raw_text: &str,
    save_target: LyricsSaveTarget,
    taglib: Option<Arc<dyn TaglibExecutor>>,
) -> Result<SaveLyricsResult, LyricsError> {
    let taglib = taglib.unwrap_or_else(default_taglib_executor);
    let snapshot =
        load_track_lyrics_with_taglib(handle, track_id, Some(Arc::clone(&taglib))).await?;
    let plan = plan_lyrics_write(&snapshot, kind, raw_text, save_target);
    if !plan.can_save {
        return Err(LyricsError::invalid_input(block_reason_message(
            plan.block_reason,
        )));
    }
    if plan.embedded_fields.is_empty() && matches!(plan.sidecar_op, SidecarWriteOp::Unchanged) {
        return Err(LyricsError::invalid_input(
            "The lyrics write plan contains no changes",
        ));
    }
    let sidecar_path = snapshot.sidecar_path.as_deref();
    if !matches!(plan.sidecar_op, SidecarWriteOp::Unchanged) && sidecar_path.is_none() {
        return Err(LyricsError::invalid_input(
            "This track has no sidecar .lrc path",
        ));
    }
    let batch_id = apply_single_track_lyrics_edit(
        handle,
        data_dir,
        track_id,
        &plan.embedded_fields,
        sidecar_path,
        &plan.sidecar_op,
        taglib,
    )
    .await?;
    Ok(SaveLyricsResult {
        edit_batch_id: batch_id,
        target_badge: plan.target_badge,
        updated_embedded: !plan.embedded_fields.is_empty(),
        updated_sidecar: !matches!(plan.sidecar_op, SidecarWriteOp::Unchanged),
    })
}

/// Plans and applies a track's lyrics write honoring [`rv_core::LyricsSettings`] (`save_target`,
/// `.lrc` UTF-8 / UTF-8-BOM encoding, and 2-digit / 3-digit timestamp precision).
pub async fn save_track_lyrics_with_settings(
    handle: &LibraryDatabase,
    data_dir: &Path,
    track_id: i64,
    kind: LyricsKind,
    raw_text: &str,
    settings: &LyricsSettings,
) -> Result<SaveLyricsResult, LyricsError> {
    save_track_lyrics_with_settings_and_taglib(
        handle, data_dir, track_id, kind, raw_text, settings, None,
    )
    .await
}

pub async fn save_track_lyrics_with_settings_and_taglib(
    handle: &LibraryDatabase,
    data_dir: &Path,
    track_id: i64,
    kind: LyricsKind,
    raw_text: &str,
    settings: &LyricsSettings,
    taglib: Option<Arc<dyn TaglibExecutor>>,
) -> Result<SaveLyricsResult, LyricsError> {
    let taglib = taglib.unwrap_or_else(default_taglib_executor);
    let snapshot =
        load_track_lyrics_with_taglib(handle, track_id, Some(Arc::clone(&taglib))).await?;
    let plan = plan_lyrics_write_with_settings(&snapshot, kind, raw_text, settings);
    if !plan.can_save {
        return Err(LyricsError::invalid_input(block_reason_message(
            plan.block_reason,
        )));
    }
    if plan.embedded_fields.is_empty() && matches!(plan.sidecar_op, SidecarWriteOp::Unchanged) {
        return Err(LyricsError::invalid_input(
            "The lyrics write plan contains no changes",
        ));
    }
    let sidecar_path = snapshot.sidecar_path.as_deref();
    if !matches!(plan.sidecar_op, SidecarWriteOp::Unchanged) && sidecar_path.is_none() {
        return Err(LyricsError::invalid_input(
            "This track has no sidecar .lrc path",
        ));
    }
    let batch_id = apply_single_track_lyrics_edit(
        handle,
        data_dir,
        track_id,
        &plan.embedded_fields,
        sidecar_path,
        &plan.sidecar_op,
        taglib,
    )
    .await?;
    Ok(SaveLyricsResult {
        edit_batch_id: batch_id,
        target_badge: plan.target_badge,
        updated_embedded: !plan.embedded_fields.is_empty(),
        updated_sidecar: !matches!(plan.sidecar_op, SidecarWriteOp::Unchanged),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_taglib::read_audio_metadata;

    use crate::metadata_edit::{get_edit_batch_diff, undo_edit_batch};
    use crate::tests::common::{
        Scratch, convert, dummy_track, ffmpeg_supports_encoder, open_db, write_sine_wav,
    };

    fn snapshot(container: &str, codec: &str) -> TrackLyricsSnapshot {
        TrackLyricsSnapshot {
            track_id: 1,
            title: None,
            container: container.to_owned(),
            codec: codec.to_owned(),
            is_cue: false,
            is_read_only_embedded: false,
            sidecar_path: Some(PathBuf::from("/music/song.lrc")),
            embedded: None,
            sidecar: None,
            extra_embedded_keys: Vec::new(),
        }
    }

    fn cue_snapshot() -> TrackLyricsSnapshot {
        TrackLyricsSnapshot {
            track_id: 2,
            title: None,
            container: "flac".to_owned(),
            codec: "flac".to_owned(),
            is_cue: true,
            is_read_only_embedded: true,
            sidecar_path: Some(PathBuf::from("/music/Album.track01.lrc")),
            embedded: None,
            sidecar: None,
            extra_embedded_keys: Vec::new(),
        }
    }

    fn set_value<'a>(plan: &'a LyricsWritePlan, key: &str) -> Option<&'a str> {
        match plan.embedded_fields.get(key) {
            Some(FieldAction::Set { values }) => values.first().map(String::as_str),
            _ => None,
        }
    }

    fn is_clear(plan: &LyricsWritePlan, key: &str) -> bool {
        matches!(plan.embedded_fields.get(key), Some(FieldAction::Clear))
    }

    // --- LRC engine ---

    #[test]
    fn parses_multiple_timestamps_and_strips_word_timestamps() {
        let doc = parse_lyrics(
            "[ti:Song]\n[offset:+500]\n[00:12.00][01:12.00]Chorus <00:12.34>hello\n[00:15.5]Line\nplain",
        );
        assert!(
            doc.meta_tags
                .contains(&("ti".to_owned(), "Song".to_owned()))
        );
        assert_eq!(doc.offset_ms, 500);
        let timed = doc
            .lines
            .iter()
            .filter(|line| line.time_ms.is_some())
            .collect::<Vec<_>>();
        assert_eq!(timed.len(), 3);
        assert_eq!(timed[0].time_ms, Some(12_000));
        assert_eq!(timed[0].text, "Chorus hello");
        assert_eq!(timed[1].time_ms, Some(15_500));
        assert_eq!(timed[2].time_ms, Some(72_000));
        assert_eq!(doc.lines.last().and_then(|line| line.time_ms), None);
        assert_eq!(
            doc.lines.last().map(|line| line.text.as_str()),
            Some("plain")
        );
        assert!(has_valid_timestamps("[00:01]x"));
        assert!(!has_valid_timestamps("just text"));
    }

    #[test]
    fn formats_lrc_keeping_millisecond_precision_and_offset() {
        let mut doc = parse_lyrics("[00:01.583]A\n[00:02.500]B\nplain");
        doc.offset_ms = 250;
        let text = format_lrc(&doc);
        assert!(text.contains("[00:01.583]A"));
        assert!(text.contains("[00:02.50]B"));
        assert!(text.contains("plain"));
        assert!(text.contains("[offset:+250]"));
        let reparsed = parse_lyrics(&text);
        assert_eq!(reparsed.lines[0].time_ms, Some(1_583));
        assert_eq!(reparsed.lines[1].time_ms, Some(2_500));
    }

    #[test]
    fn bakes_offsets_into_timestamps_and_clamps_at_zero() {
        let mut doc = parse_lyrics("[offset:+500]\n[00:01.00]A\n[00:02.00]B");
        bake_offset_ms(&mut doc, 0);
        assert_eq!(doc.offset_ms, 0);
        assert_eq!(doc.lines[0].time_ms, Some(500));
        assert_eq!(doc.lines[1].time_ms, Some(1_500));
        assert!(!doc.meta_tags.iter().any(|(key, _)| key == "offset"));

        let mut shifted = parse_lyrics("[00:02.00]A");
        bake_offset_ms(&mut shifted, -250);
        assert_eq!(shifted.lines[0].time_ms, Some(2_250));

        let mut clamped = parse_lyrics("[00:00.10]A");
        bake_offset_ms(&mut clamped, 500);
        assert_eq!(clamped.lines[0].time_ms, Some(0));
    }

    #[test]
    fn timestamp_parsing_saturates_instead_of_overflowing() {
        let doc = parse_lyrics("[999999999999999999999999999999:00]x");
        assert!(doc.lines[0].time_ms.is_some());
        assert!(doc.lines[0].time_ms.unwrap_or_default() <= MAX_TIMESTAMP_MS);

        let doc = parse_lyrics("[92233720368547758:00]x");
        assert_eq!(doc.lines[0].time_ms, Some(MAX_TIMESTAMP_MS));

        let doc = parse_lyrics("[1:2.3456]x");
        assert_eq!(doc.lines[0].time_ms, None);
        assert_eq!(doc.lines[0].text, "[1:2.3456]x");
    }

    #[test]
    fn sorts_timed_lines_stably_and_sorts_on_demand() {
        let doc = parse_lyrics("[00:05.00]B\n[00:01.00]A\n[00:05.00]B2\nplain");
        assert_eq!(doc.lines[0].text, "A");
        assert_eq!(doc.lines[1].text, "B");
        assert_eq!(doc.lines[2].text, "B2");
        assert_eq!(doc.lines[3].time_ms, None);

        let mut doc = LrcDocument {
            meta_tags: Vec::new(),
            offset_ms: 0,
            lines: vec![
                LrcLine {
                    time_ms: Some(5_000),
                    text: "B".into(),
                },
                LrcLine {
                    time_ms: None,
                    text: "plain".into(),
                },
                LrcLine {
                    time_ms: Some(1_000),
                    text: "A".into(),
                },
            ],
        };
        sort_lines_by_time(&mut doc);
        assert_eq!(doc.lines[0].text, "A");
        assert_eq!(doc.lines[1].text, "B");
        assert_eq!(doc.lines[2].time_ms, None);
    }

    #[test]
    fn strips_timestamps_and_headers() {
        let mut doc = parse_lyrics("[ti:Song]\n[offset:+500]\n[00:01.00]A");
        strip_timestamps(&mut doc);
        assert!(doc.meta_tags.is_empty());
        assert_eq!(doc.offset_ms, 0);
        assert!(doc.lines.iter().all(|line| line.time_ms.is_none()));
        assert_eq!(format_plain_text(&doc), "A");
    }

    #[test]
    fn display_groups_merge_only_bilingual_pairs() {
        let doc = LrcDocument {
            meta_tags: Vec::new(),
            offset_ms: 0,
            lines: vec![
                LrcLine {
                    time_ms: Some(1_000),
                    text: "A".into(),
                },
                LrcLine {
                    time_ms: Some(1_000),
                    text: "a".into(),
                },
                LrcLine {
                    time_ms: Some(2_000),
                    text: "B".into(),
                },
                LrcLine {
                    time_ms: Some(2_000),
                    text: "b".into(),
                },
                LrcLine {
                    time_ms: Some(2_000),
                    text: "b2".into(),
                },
                LrcLine {
                    time_ms: Some(3_000),
                    text: "C".into(),
                },
            ],
        };
        let bilingual = build_display_groups(&doc, true);
        assert_eq!(bilingual.len(), 5);
        assert_eq!(bilingual[0].primary, "A");
        assert_eq!(bilingual[0].translation.as_deref(), Some("a"));
        assert_eq!(bilingual[1].primary, "B");
        assert_eq!(bilingual[1].translation, None);

        let plain = build_display_groups(&doc, false);
        assert_eq!(plain.len(), 6);
        assert!(plain.iter().all(|group| group.translation.is_none()));
    }

    #[test]
    fn active_line_index_uses_the_effective_offset() {
        let groups = build_display_groups(
            &parse_lyrics("[00:00.00]A\n[00:05.00]B\n[00:10.00]C"),
            false,
        );
        assert_eq!(active_line_index(&groups, 6_000, 0), Some(1));
        assert_eq!(active_line_index(&groups, 6_000, 1_000), Some(1));
        assert_eq!(active_line_index(&groups, 6_000, -1_000), Some(1));
        assert_eq!(active_line_index(&groups, 100, 500), Some(0));
        assert_eq!(active_line_index(&groups, -1, 0), None);
    }

    // --- Encoding and sidecar I/O ---

    #[test]
    fn decodes_bom_variants_and_rejects_bad_input() {
        assert_eq!(decode_lyrics_bytes(b"plain").unwrap(), "plain");
        let mut utf8_bom = vec![0xef, 0xbb, 0xbf];
        utf8_bom.extend_from_slice("hello".as_bytes());
        assert_eq!(decode_lyrics_bytes(&utf8_bom).unwrap(), "hello");

        let mut le = vec![0xff, 0xfe];
        for unit in "hi".encode_utf16() {
            le.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_lyrics_bytes(&le).unwrap(), "hi");

        let mut be = vec![0xfe, 0xff];
        for unit in "hi".encode_utf16() {
            be.extend_from_slice(&unit.to_be_bytes());
        }
        assert_eq!(decode_lyrics_bytes(&be).unwrap(), "hi");

        assert_eq!(
            decode_lyrics_bytes(&[0xff, 0x00])
                .err()
                .map(|error| error.code),
            Some(LyricsErrorCode::UnsupportedEncoding)
        );
        assert_eq!(
            decode_lyrics_bytes(&vec![0_u8; MAX_LYRICS_FILE_BYTES + 1])
                .err()
                .map(|error| error.code),
            Some(LyricsErrorCode::TooLarge)
        );
    }

    #[test]
    fn sidecar_paths_follow_audio_and_cue_conventions() {
        assert_eq!(
            sidecar_lrc_path(Path::new("/music/song.mp3"), None, None),
            PathBuf::from("/music/song.lrc")
        );
        assert_eq!(
            sidecar_lrc_path(
                Path::new("/music/album.flac"),
                Some(Path::new("/music/Album.cue")),
                Some(1)
            ),
            PathBuf::from("/music/Album.track01.lrc")
        );
        assert_eq!(
            sidecar_lrc_path(
                Path::new("/music/album.flac"),
                Some(Path::new("/music/Album.cue")),
                Some(12)
            ),
            PathBuf::from("/music/Album.track12.lrc")
        );
    }

    #[test]
    fn writes_reads_and_deletes_sidecar_atomically() {
        let scratch = Scratch::new();
        let path = scratch.path("song.lrc");
        assert_eq!(read_sidecar_lrc_bytes(&path).unwrap(), None);
        write_sidecar_lrc_atomic(&path, Some(b"hello")).unwrap();
        assert_eq!(
            read_sidecar_lrc_bytes(&path).unwrap(),
            Some(b"hello".to_vec())
        );
        write_sidecar_lrc_atomic(&path, Some(b"next")).unwrap();
        assert_eq!(
            read_sidecar_lrc_bytes(&path).unwrap(),
            Some(b"next".to_vec())
        );
        write_sidecar_lrc_atomic(&path, None).unwrap();
        assert_eq!(read_sidecar_lrc_bytes(&path).unwrap(), None);
        write_sidecar_lrc_atomic(&path, None).unwrap();
    }

    #[test]
    fn read_sidecar_rejects_non_regular_and_oversized_files() {
        let scratch = Scratch::new();
        let dir = scratch.path("folder.lrc");
        fs::create_dir_all(&dir).unwrap();
        assert!(read_sidecar_lrc_bytes(&dir).is_err());

        let big = scratch.path("big.lrc");
        fs::write(&big, vec![0_u8; MAX_LYRICS_FILE_BYTES + 1]).unwrap();
        assert_eq!(
            read_sidecar_lrc_bytes(&big).err().map(|error| error.code),
            Some(LyricsErrorCode::TooLarge)
        );
    }

    // --- Write plan matrix ---

    #[test]
    fn plan_mp3_synced_matrix_is_mutually_exclusive() {
        let snap = snapshot("mp3", "mp3");
        let raw = "[00:01.00]A\n[00:02.00]B";

        let embedded = plan_lyrics_write(
            &snap,
            LyricsKind::Synced,
            raw,
            LyricsSaveTarget::EmbeddedOnly,
        );
        assert!(embedded.can_save);
        assert_eq!(embedded.target_badge, "SYLT");
        assert_eq!(set_value(&embedded, "SYNCEDLYRICS"), Some(raw));
        assert!(is_clear(&embedded, "LYRICS"));
        assert!(is_clear(&embedded, "UNSYNCEDLYRICS"));
        assert_eq!(embedded.sidecar_op, SidecarWriteOp::Unchanged);

        let sidecar = plan_lyrics_write(
            &snap,
            LyricsKind::Synced,
            raw,
            LyricsSaveTarget::SidecarOnly,
        );
        assert!(sidecar.can_save);
        assert_eq!(sidecar.target_badge, ".lrc");
        assert!(sidecar.embedded_fields.is_empty());
        assert_eq!(sidecar.sidecar_op, SidecarWriteOp::Write(raw.to_owned()));

        let both = plan_lyrics_write(
            &snap,
            LyricsKind::Synced,
            raw,
            LyricsSaveTarget::EmbeddedAndSidecar,
        );
        assert_eq!(both.target_badge, "SYLT + .lrc");
        assert_eq!(set_value(&both, "SYNCEDLYRICS"), Some(raw));
        assert_eq!(both.sidecar_op, SidecarWriteOp::Write(raw.to_owned()));
    }

    #[test]
    fn plan_mp3_unsynced_and_empty_matrix() {
        let snap = snapshot("mp3", "mp3");
        let raw = "[00:01.00]A\n[00:02.00]B";
        let unsynced = plan_lyrics_write(
            &snap,
            LyricsKind::Unsynced,
            raw,
            LyricsSaveTarget::EmbeddedOnly,
        );
        assert!(unsynced.can_save);
        assert_eq!(unsynced.target_badge, "USLT");
        assert_eq!(set_value(&unsynced, "LYRICS"), Some("A\nB"));
        assert!(is_clear(&unsynced, "SYNCEDLYRICS"));
        assert!(is_clear(&unsynced, "UNSYNCEDLYRICS"));

        let blocked = plan_lyrics_write(
            &snap,
            LyricsKind::Unsynced,
            "plain",
            LyricsSaveTarget::SidecarOnly,
        );
        assert!(!blocked.can_save);
        assert_eq!(
            blocked.block_reason,
            Some(LyricsSaveBlockReason::SidecarRequiresSynced)
        );

        let empty = plan_lyrics_write(
            &snap,
            LyricsKind::Synced,
            "   \n",
            LyricsSaveTarget::EmbeddedAndSidecar,
        );
        assert!(empty.can_save);
        assert_eq!(empty.target_badge, "");
        assert_eq!(empty.sidecar_op, SidecarWriteOp::Delete);
        assert!(is_clear(&empty, "SYNCEDLYRICS"));
        assert!(is_clear(&empty, "LYRICS"));
        assert!(is_clear(&empty, "UNSYNCEDLYRICS"));
    }

    #[test]
    fn plan_rejects_synced_text_without_timestamps() {
        let snap = snapshot("flac", "flac");
        let plan = plan_lyrics_write(
            &snap,
            LyricsKind::Synced,
            "no timestamps",
            LyricsSaveTarget::EmbeddedOnly,
        );
        assert!(!plan.can_save);
        assert_eq!(
            plan.block_reason,
            Some(LyricsSaveBlockReason::MissingTimestamps)
        );
    }

    #[test]
    fn plan_bakes_offsets_for_binary_synced_tags_only() {
        let raw = "[offset:+500]\n[00:01.00]A\n[00:02.00]B";
        let baked = "[00:00.50]A\n[00:01.50]B\n";

        let mp3 = plan_lyrics_write(
            &snapshot("mp3", "mp3"),
            LyricsKind::Synced,
            raw,
            LyricsSaveTarget::EmbeddedOnly,
        );
        assert_eq!(set_value(&mp3, "SYNCEDLYRICS"), Some(baked));

        let wma = plan_lyrics_write(
            &snapshot("asf", "wmav2"),
            LyricsKind::Synced,
            raw,
            LyricsSaveTarget::EmbeddedOnly,
        );
        assert_eq!(set_value(&wma, "SYNCEDLYRICS"), Some(baked));

        let flac = plan_lyrics_write(
            &snapshot("flac", "flac"),
            LyricsKind::Synced,
            raw,
            LyricsSaveTarget::EmbeddedOnly,
        );
        assert_eq!(set_value(&flac, "LYRICS"), Some(raw));
    }

    #[test]
    fn plan_covers_flac_m4a_and_wma_labels() {
        let raw = "[00:01.00]A";

        let flac_sync = plan_lyrics_write(
            &snapshot("flac", "flac"),
            LyricsKind::Synced,
            raw,
            LyricsSaveTarget::EmbeddedOnly,
        );
        assert_eq!(flac_sync.target_badge, "LYRICS");
        assert_eq!(set_value(&flac_sync, "LYRICS"), Some(raw));
        assert!(is_clear(&flac_sync, "SYNCEDLYRICS"));

        let flac_unsync = plan_lyrics_write(
            &snapshot("flac", "flac"),
            LyricsKind::Unsynced,
            "plain",
            LyricsSaveTarget::EmbeddedOnly,
        );
        assert_eq!(flac_unsync.target_badge, "UNSYNCEDLYRICS");
        assert_eq!(set_value(&flac_unsync, "UNSYNCEDLYRICS"), Some("plain"));
        assert!(is_clear(&flac_unsync, "LYRICS"));

        let m4a_sync = plan_lyrics_write(
            &snapshot("m4a", "aac"),
            LyricsKind::Synced,
            raw,
            LyricsSaveTarget::EmbeddedOnly,
        );
        assert_eq!(m4a_sync.target_badge, "SYNCEDLYRICS");
        assert_eq!(set_value(&m4a_sync, "SYNCEDLYRICS"), Some(raw));
        assert!(is_clear(&m4a_sync, "LYRICS"));
        assert!(is_clear(&m4a_sync, "UNSYNCEDLYRICS"));

        let m4a_unsync = plan_lyrics_write(
            &snapshot("m4a", "aac"),
            LyricsKind::Unsynced,
            "plain",
            LyricsSaveTarget::EmbeddedOnly,
        );
        assert_eq!(m4a_unsync.target_badge, "©lyr");
        assert_eq!(set_value(&m4a_unsync, "LYRICS"), Some("plain"));
        assert!(is_clear(&m4a_unsync, "SYNCEDLYRICS"));
        assert!(is_clear(&m4a_unsync, "UNSYNCEDLYRICS"));

        let wma = plan_lyrics_write(
            &snapshot("wma", "wmav2"),
            LyricsKind::Unsynced,
            "plain",
            LyricsSaveTarget::EmbeddedOnly,
        );
        assert_eq!(wma.target_badge, "WM/Lyrics");
        assert_eq!(set_value(&wma, "LYRICS"), Some("plain"));
        assert!(is_clear(&wma, "SYNCEDLYRICS"));
    }

    #[test]
    fn plan_cue_rules_are_sidecar_only() {
        let snap = cue_snapshot();
        let raw = "[00:01.00]A";

        let synced = plan_lyrics_write(
            &snap,
            LyricsKind::Synced,
            raw,
            LyricsSaveTarget::EmbeddedOnly,
        );
        assert!(synced.can_save);
        assert!(synced.embedded_fields.is_empty());
        assert_eq!(synced.sidecar_op, SidecarWriteOp::Write(raw.to_owned()));
        assert_eq!(synced.target_badge, "Album.track01.lrc");

        let unsynced = plan_lyrics_write(
            &snap,
            LyricsKind::Unsynced,
            "plain",
            LyricsSaveTarget::SidecarOnly,
        );
        assert!(!unsynced.can_save);
        assert_eq!(
            unsynced.block_reason,
            Some(LyricsSaveBlockReason::CueRequiresSynced)
        );
        assert_eq!(unsynced.sidecar_op, SidecarWriteOp::Unchanged);

        let missing = plan_lyrics_write(
            &snap,
            LyricsKind::Synced,
            "plain",
            LyricsSaveTarget::SidecarOnly,
        );
        assert!(!missing.can_save);
        assert_eq!(
            missing.block_reason,
            Some(LyricsSaveBlockReason::MissingTimestamps)
        );

        let empty = plan_lyrics_write(&snap, LyricsKind::Synced, "", LyricsSaveTarget::SidecarOnly);
        assert!(empty.can_save);
        assert_eq!(empty.sidecar_op, SidecarWriteOp::Delete);
    }

    #[test]
    fn resolve_respects_read_source_and_hides_embedded_for_cue() {
        let embedded = LoadedLyrics {
            source: LyricsSourceKind::Embedded,
            kind: LyricsKind::Synced,
            tag_label: "SYLT".into(),
            text: "[00:01.00]A".into(),
        };
        let sidecar = LoadedLyrics {
            source: LyricsSourceKind::SidecarLrc,
            kind: LyricsKind::Synced,
            tag_label: ".lrc".into(),
            text: "[00:01.00]B".into(),
        };
        let mut snap = snapshot("mp3", "mp3");
        snap.embedded = Some(embedded.clone());
        snap.sidecar = Some(sidecar.clone());
        assert_eq!(
            snap.resolve(LyricsReadSource::EmbeddedFirst)
                .map(|lyrics| &lyrics.text),
            Some(&embedded.text)
        );
        assert_eq!(
            snap.resolve(LyricsReadSource::SidecarFirst)
                .map(|lyrics| &lyrics.text),
            Some(&sidecar.text)
        );
        assert!(snap.resolve(LyricsReadSource::EmbeddedOnly).is_some());
        assert!(snap.resolve(LyricsReadSource::SidecarOnly).is_some());

        let mut cue = cue_snapshot();
        cue.embedded = Some(embedded);
        cue.sidecar = Some(sidecar.clone());
        assert_eq!(
            cue.resolve(LyricsReadSource::EmbeddedOnly)
                .map(|lyrics| &lyrics.text),
            Some(&sidecar.text)
        );
    }

    // --- Real-file end-to-end tests ---

    fn seed_track(db: &LibraryDatabase, path: &Path) -> i64 {
        let repo = LibraryRepository::new(db.clone());
        let track = dummy_track(&path_to_string(path));
        let ids = repo.upsert_tracks(std::slice::from_ref(&track)).unwrap();
        ids.track_ids_by_key[&track.track_key]
    }

    fn seed_cue_track(db: &LibraryDatabase, audio: &Path, cue: &Path) -> i64 {
        let repo = LibraryRepository::new(db.clone());
        let mut track = dummy_track(&path_to_string(audio));
        track.track_key = format!("cue:{}:1", path_to_string(cue));
        track.cue_path = Some(path_to_string(cue));
        track.cue_track_no = Some(1);
        let ids = repo.upsert_tracks(std::slice::from_ref(&track)).unwrap();
        ids.track_ids_by_key[&track.track_key]
    }

    fn make_mp3(scratch: &Scratch, name: &str) -> PathBuf {
        let wav = scratch.path("seed.wav");
        write_sine_wav(&wav, 44_100, 400);
        let output = scratch.path(name);
        convert(&wav, &output, &["-c:a", "libmp3lame", "-b:a", "128k"]);
        output
    }

    fn make_flac(scratch: &Scratch, name: &str) -> PathBuf {
        let wav = scratch.path("seed.wav");
        write_sine_wav(&wav, 44_100, 400);
        let output = scratch.path(name);
        convert(&wav, &output, &["-c:a", "flac"]);
        output
    }

    #[tokio::test]
    async fn mp3_sylt_switches_to_uslt_and_undo_restores_each_step() {
        let scratch = Scratch::new();
        let path = make_mp3(&scratch, "song.mp3");
        let db = open_db();
        let track_id = seed_track(&db, &path);

        let first = save_track_lyrics(
            &db,
            scratch.dir.path(),
            track_id,
            LyricsKind::Synced,
            "[00:01.00]A\n[00:02.00]B",
            LyricsSaveTarget::EmbeddedOnly,
        )
        .await
        .unwrap();
        let props = read_audio_metadata(&path).unwrap().properties;
        assert!(props.contains_key("SYNCEDLYRICS"));
        assert!(!props.contains_key("LYRICS"));

        let second = save_track_lyrics(
            &db,
            scratch.dir.path(),
            track_id,
            LyricsKind::Unsynced,
            "plain A\nplain B",
            LyricsSaveTarget::EmbeddedOnly,
        )
        .await
        .unwrap();
        let props = read_audio_metadata(&path).unwrap().properties;
        assert!(props.contains_key("LYRICS"));
        assert!(!props.contains_key("SYNCEDLYRICS"));

        undo_edit_batch(&db, second.edit_batch_id).await.unwrap();
        let props = read_audio_metadata(&path).unwrap().properties;
        assert!(props.contains_key("SYNCEDLYRICS"));
        assert!(!props.contains_key("LYRICS"));

        undo_edit_batch(&db, first.edit_batch_id).await.unwrap();
        let props = read_audio_metadata(&path).unwrap().properties;
        assert!(!props.contains_key("SYNCEDLYRICS"));
        assert!(!props.contains_key("LYRICS"));
    }

    #[tokio::test]
    async fn wma_synced_lyrics_save_and_undo_without_unsaved_fields() {
        if !ffmpeg_supports_encoder("wmav2") {
            return;
        }
        let scratch = Scratch::new();
        let wav = scratch.path("seed.wav");
        write_sine_wav(&wav, 44_100, 400);
        let path = scratch.path("song.wma");
        convert(&wav, &path, &["-c:a", "wmav2"]);
        let db = open_db();
        let track_id = seed_track(&db, &path);

        let saved = save_track_lyrics(
            &db,
            scratch.dir.path(),
            track_id,
            LyricsKind::Synced,
            "[00:01.00]A\n[00:02.00]B",
            LyricsSaveTarget::EmbeddedOnly,
        )
        .await
        .unwrap();
        let props = read_audio_metadata(&path).unwrap().properties;
        assert!(props.contains_key("SYNCEDLYRICS"));

        undo_edit_batch(&db, saved.edit_batch_id).await.unwrap();
        let props = read_audio_metadata(&path).unwrap().properties;
        assert!(!props.contains_key("SYNCEDLYRICS"));
        assert!(!props.contains_key("LYRICS"));
    }

    #[tokio::test]
    async fn sidecar_only_create_modify_delete_and_undo_restore_exact_bytes() {
        let scratch = Scratch::new();
        let path = make_flac(&scratch, "song.flac");
        let db = open_db();
        let track_id = seed_track(&db, &path);
        let sidecar = path.with_extension("lrc");

        let created = save_track_lyrics(
            &db,
            scratch.dir.path(),
            track_id,
            LyricsKind::Synced,
            "[00:01.00]A",
            LyricsSaveTarget::SidecarOnly,
        )
        .await
        .unwrap();
        assert_eq!(fs::read(&sidecar).unwrap(), b"[00:01.00]A");
        let diff = get_edit_batch_diff(&db, created.edit_batch_id).unwrap();
        assert!(
            diff.items[0]
                .diffs
                .iter()
                .any(|diff| diff.key == "SIDECAR_LRC")
        );

        let modified = save_track_lyrics(
            &db,
            scratch.dir.path(),
            track_id,
            LyricsKind::Synced,
            "[00:02.00]B",
            LyricsSaveTarget::SidecarOnly,
        )
        .await
        .unwrap();
        assert_eq!(fs::read(&sidecar).unwrap(), b"[00:02.00]B");

        undo_edit_batch(&db, modified.edit_batch_id).await.unwrap();
        assert_eq!(fs::read(&sidecar).unwrap(), b"[00:01.00]A");

        undo_edit_batch(&db, created.edit_batch_id).await.unwrap();
        assert!(!sidecar.exists());
    }

    #[tokio::test]
    async fn sidecar_only_modify_undo_restores_preexisting_bytes() {
        let scratch = Scratch::new();
        let path = make_flac(&scratch, "song.flac");
        let db = open_db();
        let track_id = seed_track(&db, &path);
        let sidecar = path.with_extension("lrc");
        fs::write(&sidecar, b"[00:09.00]old\n").unwrap();

        let saved = save_track_lyrics(
            &db,
            scratch.dir.path(),
            track_id,
            LyricsKind::Synced,
            "[00:01.00]new",
            LyricsSaveTarget::SidecarOnly,
        )
        .await
        .unwrap();
        assert_eq!(fs::read(&sidecar).unwrap(), b"[00:01.00]new");
        undo_edit_batch(&db, saved.edit_batch_id).await.unwrap();
        assert_eq!(fs::read(&sidecar).unwrap(), b"[00:09.00]old\n");
    }

    #[tokio::test]
    async fn embedded_and_sidecar_writes_both_and_undo_reverts_both() {
        let scratch = Scratch::new();
        let path = make_flac(&scratch, "song.flac");
        let db = open_db();
        let track_id = seed_track(&db, &path);
        let sidecar = path.with_extension("lrc");

        let saved = save_track_lyrics(
            &db,
            scratch.dir.path(),
            track_id,
            LyricsKind::Synced,
            "[00:01.00]A",
            LyricsSaveTarget::EmbeddedAndSidecar,
        )
        .await
        .unwrap();
        assert!(
            read_audio_metadata(&path)
                .unwrap()
                .properties
                .contains_key("LYRICS")
        );
        assert_eq!(fs::read(&sidecar).unwrap(), b"[00:01.00]A");

        undo_edit_batch(&db, saved.edit_batch_id).await.unwrap();
        assert!(
            !read_audio_metadata(&path)
                .unwrap()
                .properties
                .contains_key("LYRICS")
        );
        assert!(!sidecar.exists());
    }

    #[tokio::test]
    async fn read_sidecar_save_embedded_decouples_and_preserves_sidecar() {
        let scratch = Scratch::new();
        let path = make_flac(&scratch, "song.flac");
        let db = open_db();
        let track_id = seed_track(&db, &path);
        let sidecar = path.with_extension("lrc");
        let lrc = b"[00:05.00]from lrc";
        fs::write(&sidecar, lrc).unwrap();

        let loaded = load_track_lyrics(&db, track_id).await.unwrap();
        assert!(loaded.embedded.is_none());
        assert!(loaded.sidecar.is_some());
        assert!(
            loaded
                .resolve(LyricsReadSource::SidecarOnly)
                .is_some_and(|lyrics| lyrics.text == "[00:05.00]from lrc")
        );

        save_track_lyrics(
            &db,
            scratch.dir.path(),
            track_id,
            LyricsKind::Synced,
            "[00:01.00]embedded",
            LyricsSaveTarget::EmbeddedOnly,
        )
        .await
        .unwrap();
        assert!(
            read_audio_metadata(&path)
                .unwrap()
                .properties
                .contains_key("LYRICS")
        );
        assert_eq!(fs::read(&sidecar).unwrap(), lrc);
    }

    #[tokio::test]
    async fn read_embedded_save_sidecar_decouples_and_preserves_embedded() {
        let scratch = Scratch::new();
        let path = make_flac(&scratch, "song.flac");
        let db = open_db();
        let track_id = seed_track(&db, &path);

        save_track_lyrics(
            &db,
            scratch.dir.path(),
            track_id,
            LyricsKind::Synced,
            "[00:01.00]embedded",
            LyricsSaveTarget::EmbeddedOnly,
        )
        .await
        .unwrap();
        let before = read_audio_metadata(&path).unwrap().properties;

        save_track_lyrics(
            &db,
            scratch.dir.path(),
            track_id,
            LyricsKind::Synced,
            "[00:02.00]sidecar",
            LyricsSaveTarget::SidecarOnly,
        )
        .await
        .unwrap();
        let after = read_audio_metadata(&path).unwrap().properties;
        assert_eq!(before.get("LYRICS"), after.get("LYRICS"));
        assert_eq!(
            fs::read(path.with_extension("lrc")).unwrap(),
            b"[00:02.00]sidecar"
        );
    }

    #[tokio::test]
    async fn cue_track_reads_and_writes_its_own_sidecar_with_undo() {
        let scratch = Scratch::new();
        let audio = make_flac(&scratch, "album.flac");
        let cue = scratch.path("Album.cue");
        fs::write(&cue, b"FILE \"album.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"One\"\n    INDEX 01 00:00:00\n")
            .unwrap();
        let db = open_db();
        let track_id = seed_cue_track(&db, &audio, &cue);
        let sidecar = scratch.path("Album.track01.lrc");

        let loaded = load_track_lyrics(&db, track_id).await.unwrap();
        assert!(loaded.is_cue);
        assert!(loaded.embedded.is_none());
        assert_eq!(loaded.sidecar_path.as_deref(), Some(sidecar.as_path()));

        let saved = save_track_lyrics(
            &db,
            scratch.dir.path(),
            track_id,
            LyricsKind::Synced,
            "[00:01.00]A",
            LyricsSaveTarget::SidecarOnly,
        )
        .await
        .unwrap();
        assert_eq!(fs::read(&sidecar).unwrap(), b"[00:01.00]A");

        let unsynced = save_track_lyrics(
            &db,
            scratch.dir.path(),
            track_id,
            LyricsKind::Unsynced,
            "plain",
            LyricsSaveTarget::SidecarOnly,
        )
        .await;
        assert!(unsynced.is_err());

        undo_edit_batch(&db, saved.edit_batch_id).await.unwrap();
        assert!(!sidecar.exists());
    }

    #[tokio::test]
    async fn mp3_described_uslt_and_literal_uslt_keys_are_read_and_cleared_on_save() {
        let scratch = Scratch::new();
        let mp3 = make_mp3(&scratch, "described_uslt.mp3");
        // TagLib maps USLT frames with non-empty ASCII description (e.g. "ENG") to "LYRICS:ENG".
        rv_taglib::write_audio_metadata(
            &mp3,
            &rv_taglib::TaglibWriteOptions {
                properties: Some(BTreeMap::from([
                    ("TITLE".to_string(), vec!["Described USLT".to_string()]),
                    (
                        "LYRICS:ENG".to_string(),
                        vec!["[00:02.00]From described USLT".to_string()],
                    ),
                ])),
                pictures: None,
                id3v2_version: Some(4),
            },
        )
        .unwrap();

        let db = open_db();
        let track_id = seed_track(&db, &mp3);
        let loaded = load_track_lyrics(&db, track_id).await.unwrap();
        let embedded = loaded
            .embedded
            .as_ref()
            .expect("USLT with description should be read");
        assert_eq!(embedded.tag_label, "USLT");
        assert_eq!(embedded.kind, LyricsKind::Synced);
        assert_eq!(embedded.text, "[00:02.00]From described USLT");
        assert!(loaded.extra_embedded_keys.iter().any(|k| k == "LYRICS:ENG"));

        // Saving Synced migrates to SYLT and removes the old LYRICS:ENG USLT frame.
        save_track_lyrics(
            &db,
            scratch.dir.path(),
            track_id,
            LyricsKind::Synced,
            "[00:03.00]Now in SYLT",
            LyricsSaveTarget::EmbeddedOnly,
        )
        .await
        .unwrap();
        let props = read_audio_metadata(&mp3).unwrap().properties;
        assert!(props.contains_key("SYNCEDLYRICS"));
        assert!(!props.contains_key("LYRICS:ENG"));

        // Also check literal USLT / UNSYNCHRONIZEDLYRICS extraction on FLAC.
        let flac_props = BTreeMap::from([("USLT".to_string(), vec!["FLAC USLT line".to_string()])]);
        let flac_loaded = extract_embedded_lyrics("flac", "flac", &flac_props).unwrap();
        assert_eq!(flac_loaded.tag_label, "USLT");
        assert_eq!(flac_loaded.kind, LyricsKind::Unsynced);
        assert_eq!(flac_loaded.text, "FLAC USLT line");

        let us_spelled = BTreeMap::from([(
            "UNSYNCHRONIZEDLYRICS".to_string(),
            vec!["US spelling".to_string()],
        )]);
        let us_loaded = extract_embedded_lyrics("flac", "flac", &us_spelled).unwrap();
        assert_eq!(us_loaded.kind, LyricsKind::Unsynced);
        assert_eq!(us_loaded.text, "US spelling");

        // foo_openlyrics space-separated keys and FFmpeg hyphenated language keys.
        let space_unsync = BTreeMap::from([(
            "UNSYNCED LYRICS".to_string(),
            vec!["foobar plain".to_string()],
        )]);
        let loaded_space = extract_embedded_lyrics("flac", "flac", &space_unsync).unwrap();
        assert_eq!(loaded_space.kind, LyricsKind::Unsynced);
        assert_eq!(loaded_space.text, "foobar plain");

        let space_sync = BTreeMap::from([(
            "SYNCED LYRICS".to_string(),
            vec!["[00:04.00]foobar synced".to_string()],
        )]);
        let loaded_space_sync = extract_embedded_lyrics("flac", "flac", &space_sync).unwrap();
        assert_eq!(loaded_space_sync.kind, LyricsKind::Synced);
        assert_eq!(loaded_space_sync.text, "[00:04.00]foobar synced");

        let ffmpeg_lang = BTreeMap::from([(
            "LYRICS-ENG".to_string(),
            vec!["[00:05.00]ffmpeg transcode".to_string()],
        )]);
        let loaded_ffmpeg = extract_embedded_lyrics("flac", "flac", &ffmpeg_lang).unwrap();
        assert_eq!(loaded_ffmpeg.kind, LyricsKind::Synced);
        assert_eq!(loaded_ffmpeg.text, "[00:05.00]ffmpeg transcode");
        assert!(
            collect_extra_lyrics_keys(&ffmpeg_lang)
                .iter()
                .any(|k| k == "LYRICS-ENG")
        );
    }

    #[tokio::test]
    async fn load_track_lyrics_populates_track_title() {
        let scratch = Scratch::new();
        let wav = scratch.dir.path().join("titled.wav");
        write_sine_wav(&wav, 8_000, 1_000);

        let db = open_db();
        let repo = LibraryRepository::new(db.clone());
        let mut track = dummy_track(&path_to_string(&wav));
        track.title = Some("Snapshot Title".to_owned());
        let ids = repo.upsert_tracks(std::slice::from_ref(&track)).unwrap();
        let track_id = ids.track_ids_by_key[&track.track_key];

        let loaded = load_track_lyrics(&db, track_id).await.unwrap();
        assert_eq!(loaded.title.as_deref(), Some("Snapshot Title"));
    }

    #[test]
    fn has_valid_timestamps_matches_parse_lyrics_across_edge_cases() {
        let cases = [
            "",
            "\n\r\n\r",
            "plain line\r\nsecond line\rthird",
            "[ti:Song]\n[ar:Artist]\n[offset:+500]\njust untimed",
            "[ti:Song][00:01.23]inline header then ts",
            "[1:2.3456]bad fraction",
            "[00:01]short",
            "[00:01:50]colon fraction",
            "[bad]not a tag\r[01:02.345]cr line",
            "[00:01.00]<00:01.20>enhanced <00:01.50>word <not-ts>text",
        ];
        for raw in cases {
            let doc = parse_lyrics(raw);
            let expected = doc.lines.iter().any(|l| l.time_ms.is_some());
            assert_eq!(has_valid_timestamps(raw), expected, "case={raw:?}");
        }
    }

    #[test]
    #[ignore]
    fn bench_lrc_parse_detect_and_format() {
        use std::fmt::Write as _;
        use std::hint::black_box;
        use std::time::Instant;

        let mut synced =
            String::from("[ti:Benchmark Song]\n[ar:Benchmark Artist]\n[offset:+250]\n");
        for i in 0..200 {
            let m = (i * 2) / 60;
            let s = (i * 2) % 60;
            let _ = writeln!(
                synced,
                "[{m:02}:{s:02}.{:02}]Lyric line {i} with some words",
                (i * 7) % 100
            );
        }
        let mut unsynced = String::from("[ti:Plain Song]\n[ar:Artist]\n");
        for i in 0..200 {
            let _ = writeln!(
                unsynced,
                "Unsynced lyric line number {i} without any timestamps"
            );
        }
        let doc = parse_lyrics(&synced);

        let iters = 2_000;
        let t0 = Instant::now();
        for _ in 0..iters {
            black_box(parse_lyrics(black_box(&synced)));
        }
        let parse_us = t0.elapsed().as_micros();

        let t1 = Instant::now();
        for _ in 0..iters {
            black_box(has_valid_timestamps(black_box(&synced)));
            black_box(has_valid_timestamps(black_box(&unsynced)));
        }
        let detect_us = t1.elapsed().as_micros();

        let t2 = Instant::now();
        for _ in 0..iters {
            black_box(format_lrc(black_box(&doc)));
        }
        let format_us = t2.elapsed().as_micros();

        eprintln!(
            "=== LRC BENCH ({iters}x200 lines) === parse_us={parse_us} detect_us={detect_us} format_us={format_us}"
        );
    }

    #[test]
    fn has_valid_timestamps_and_parse_match_reference_on_fuzz_inputs() {
        fn ref_parse_ts(content: &str) -> Option<i64> {
            let (m_s, rest) = content.split_once(':')?;
            if m_s.is_empty() || !m_s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let (s_s, f_s) = match rest.split_once(['.', ':']) {
                Some((s, f)) => (s, Some(f)),
                None => (rest, None),
            };
            if s_s.is_empty() || !s_s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let sat = |t: &str| {
                t.bytes().fold(0_i64, |v, b| {
                    v.saturating_mul(10).saturating_add(i64::from(b - b'0'))
                })
            };
            let frac_ms = match f_s {
                None => 0,
                Some(f)
                    if !f.is_empty() && f.len() <= 3 && f.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    match f.len() {
                        1 => sat(f) * 100,
                        2 => sat(f) * 10,
                        _ => sat(f),
                    }
                }
                Some(_) => return None,
            };
            Some(
                sat(m_s)
                    .saturating_mul(60_000)
                    .saturating_add(sat(s_s).saturating_mul(1_000))
                    .saturating_add(frac_ms)
                    .clamp(0, MAX_TIMESTAMP_MS),
            )
        }
        fn ref_has_valid(raw: &str) -> bool {
            let mut rem = raw;
            while !rem.is_empty() {
                let bytes = rem.as_bytes();
                let line = if let Some(pos) = bytes.iter().position(|&b| b == b'\n' || b == b'\r') {
                    let l = &rem[..pos];
                    let next = if bytes[pos] == b'\r' && bytes.get(pos + 1) == Some(&b'\n') {
                        pos + 2
                    } else {
                        pos + 1
                    };
                    rem = &rem[next..];
                    l
                } else {
                    std::mem::take(&mut rem)
                };
                let mut rest = line;
                while let Some(after_open) = rest.strip_prefix('[') {
                    let Some(close) = after_open.find(']') else {
                        break;
                    };
                    let content = &after_open[..close];
                    if ref_parse_ts(content).is_some() {
                        return true;
                    }
                    let Some((key, _)) = content.split_once(':') else {
                        break;
                    };
                    if !key
                        .trim()
                        .bytes()
                        .next()
                        .is_some_and(|b| b.is_ascii_alphabetic())
                    {
                        break;
                    }
                    rest = &after_open[close + 1..];
                }
            }
            false
        }

        let toks: &[&str] = &[
            "[",
            "]",
            ":",
            ".",
            "<",
            ">",
            "\n",
            "\r",
            "\r\n",
            " ",
            "00",
            "01",
            "59",
            "999",
            "1234",
            "ti",
            "ar",
            "offset",
            "bad",
            "foo",
            "日本語",
            "a",
        ];
        let mut seed: u64 = 0xfeed_face_cafe_beef;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..3_000 {
            let len = (next() % 14) as usize;
            let mut s = String::new();
            for _ in 0..len {
                s.push_str(toks[(next() as usize) % toks.len()]);
            }
            assert_eq!(
                has_valid_timestamps(&s),
                ref_has_valid(&s),
                "has_valid_timestamps mismatch on {s:?}"
            );
            let doc = parse_lyrics(&s);
            assert_eq!(
                doc.lines.iter().any(|l| l.time_ms.is_some()),
                ref_has_valid(&s) && !doc.lines.is_empty()
                    || doc.lines.iter().any(|l| l.time_ms.is_some())
            );
        }
    }

    #[tokio::test]
    async fn lyrics_settings_enforce_read_priority_save_target_bom_encoding_timestamp_precision_and_readonly_virtual_subtracks()
     {
        use rv_codec::{AudioStreamEncoder, SampleBuffer, open_flac_encoder};
        use rv_core::{AudioSampleFormat, AudioStreamSpec};

        let scratch = Scratch::new();
        let db = open_db();
        let repo = LibraryRepository::new(db.clone());

        let flac_path = scratch.path("song.flac");
        let mut enc: Box<dyn AudioStreamEncoder> = open_flac_encoder(
            &flac_path,
            AudioStreamSpec {
                sample_rate: 44_100,
                channels: 2,
                bits_per_sample: Some(16),
                sample_format: AudioSampleFormat::S16,
            },
            5,
        )
        .unwrap();
        enc.write_block(&SampleBuffer::S16(vec![0_i16; 4_410 * 2]))
            .unwrap();
        enc.finalize().unwrap();
        let mut flac_row = dummy_track(flac_path.to_str().unwrap());
        flac_row.container = "flac".to_owned();
        flac_row.codec = "flac".to_owned();
        flac_row.writable = true;

        let iso_path = scratch.path("disc.iso");
        fs::write(&iso_path, b"SACD").unwrap();
        let mut iso_row = dummy_track(iso_path.to_str().unwrap());
        iso_row.track_key = VirtualSubtrackLocator::Sacd {
            area: SacdAreaKind::Stereo,
            track_no: 2,
        }
        .format_track_key(iso_path.to_str().unwrap());
        iso_row.container = "sacd-iso".to_owned();
        iso_row.codec = "dsd_msbf".to_owned();
        iso_row.writable = false;

        let up = repo.upsert_tracks(&[flac_row, iso_row]).unwrap();
        let flac_id = up.track_ids_by_key[&format!("file:{}", flac_path.display())];
        let iso_id = up.track_ids_by_key[&VirtualSubtrackLocator::Sacd {
            area: SacdAreaKind::Stereo,
            track_no: 2,
        }
        .format_track_key(iso_path.to_str().unwrap())];

        // 1. Save FLAC lyrics with EmbeddedAndLrc + Utf8WithBom + ThreeDigits precision.
        let settings_3digit_bom = LyricsSettings {
            read_source: CoreLyricsReadSource::LrcFirstThenEmbedded,
            save_target: CoreLyricsSaveTarget::EmbeddedAndLrc,
            lrc_encoding: LrcFileEncoding::Utf8WithBom,
            timestamp_precision: LrcTimestampPrecision::ThreeDigits,
        };
        let save_res = save_track_lyrics_with_settings(
            &db,
            &scratch.path("data"),
            flac_id,
            LyricsKind::Synced,
            "[00:01.20]First line\n[00:05.34]Second line",
            &settings_3digit_bom,
        )
        .await
        .unwrap();
        assert!(save_res.updated_embedded && save_res.updated_sidecar);

        let lrc_path = scratch.path("song.lrc");
        let raw_bytes = fs::read(&lrc_path).unwrap();
        assert!(
            raw_bytes.starts_with(&[0xef, 0xbb, 0xbf]),
            "expected UTF-8 BOM prefix on .lrc file"
        );
        let decoded_lrc = decode_lyrics_bytes(&raw_bytes).unwrap();
        assert_eq!(decoded_lrc, "[00:01.200]First line\n[00:05.340]Second line");

        // Embedded FLAC tag must NOT contain UTF-8 BOM, while honoring 3-digit precision.
        let flac_meta = read_audio_metadata(&flac_path).unwrap();
        assert_eq!(
            flac_meta.properties["LYRICS"][0],
            "[00:01.200]First line\n[00:05.340]Second line"
        );

        // 2. Save external LRC only with Utf8NoBom + TwoDigits precision -> read priority resolves LRC vs Embedded.
        let settings_2digit_lrc = LyricsSettings {
            read_source: CoreLyricsReadSource::LrcFirstThenEmbedded,
            save_target: CoreLyricsSaveTarget::ExternalLrcOnly,
            lrc_encoding: LrcFileEncoding::Utf8NoBom,
            timestamp_precision: LrcTimestampPrecision::TwoDigits,
        };
        save_track_lyrics_with_settings(
            &db,
            &scratch.path("data"),
            flac_id,
            LyricsKind::Synced,
            "[00:01.239]Sidecar updated",
            &settings_2digit_lrc,
        )
        .await
        .unwrap();
        let raw_nobom = fs::read(&lrc_path).unwrap();
        assert!(!raw_nobom.starts_with(&[0xef, 0xbb, 0xbf]));
        assert_eq!(
            std::str::from_utf8(&raw_nobom).unwrap(),
            "[00:01.23]Sidecar updated"
        );

        let loaded = load_track_lyrics(&db, flac_id).await.unwrap();
        assert_eq!(
            loaded
                .resolve_with_settings(&settings_2digit_lrc)
                .map(|l| l.source),
            Some(LyricsSourceKind::SidecarLrc)
        );
        let embedded_first = LyricsSettings {
            read_source: CoreLyricsReadSource::EmbeddedFirstThenLrc,
            ..settings_2digit_lrc
        };
        assert_eq!(
            loaded
                .resolve_with_settings(&embedded_first)
                .map(|l| l.source),
            Some(LyricsSourceKind::Embedded)
        );

        // 3. SACD `.iso` virtual subtrack is read-only for embedded tags (`EmbeddedOnly` rejected),
        //    while `EmbeddedAndLrc` / `ExternalLrcOnly` saves cleanly to `<stem>.track02.lrc`.
        let iso_snap = load_track_lyrics(&db, iso_id).await.unwrap();
        assert!(iso_snap.is_read_only_embedded);
        assert_eq!(
            iso_snap.sidecar_path.as_deref(),
            Some(scratch.path("disc.track02.lrc").as_path())
        );

        let blocked_embedded = plan_lyrics_write_with_settings(
            &iso_snap,
            LyricsKind::Synced,
            "[00:01.00]SACD line",
            &LyricsSettings {
                save_target: CoreLyricsSaveTarget::EmbeddedOnly,
                ..LyricsSettings::default()
            },
        );
        assert!(!blocked_embedded.can_save);
        assert_eq!(
            blocked_embedded.block_reason,
            Some(LyricsSaveBlockReason::ReadOnlyEmbeddedSource)
        );

        let iso_saved = save_track_lyrics_with_settings(
            &db,
            &scratch.path("data"),
            iso_id,
            LyricsKind::Synced,
            "[00:01.00]SACD sidecar line",
            &LyricsSettings::default(),
        )
        .await
        .unwrap();
        assert!(!iso_saved.updated_embedded && iso_saved.updated_sidecar);
        assert!(scratch.path("disc.track02.lrc").is_file());
    }
}
