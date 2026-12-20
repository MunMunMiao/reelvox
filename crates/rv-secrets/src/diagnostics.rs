//! Frontend log files and redacted diagnostics export.

use chrono::{DateTime, Datelike, SecondsFormat, Timelike, Utc};
use regex::Regex;
use rv_core::{AppSettings, DiagnosticsExport, FrontendLogEntry, LogsStatus};
use serde::Serialize;
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub const DEFAULT_RETENTION_DAYS: i64 = 14;
pub const MS_PER_DAY: i64 = 86_400_000;

static BEARER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?-u:\b)Bearer\s+[A-Za-z0-9._\-~+/]+=*").expect("bearer regex")
});
static KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?-u:\b)(?:sk-ant-[A-Za-z0-9_-]{8,}|sk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{12,}|AIza[0-9A-Za-z_-]{16,})(?-u:\b)",
    )
    .expect("key regex")
});
static HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
    let key = r"(?-u:\b)(?:(?:[a-z0-9]+[_-])*?(?:proxy[_-]?)?authorization|x-api-key|(?:[a-z0-9]+[_-])*?(?:api[_-]?key|password|(?:access|refresh|id|session|auth)[_-]?token|client[_-]?secret|token|private[_-]?key|secret[_-]?key))";
    let quoted = r#""(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'"#;
    let scheme = r"(?:(?:Basic|Bearer)[ \t]+)?";
    // Stop at a URL fragment boundary so the next field can be redacted independently.
    Regex::new(&format!(
        r#"(?i)(?:([?&#]{key}=)(?:{quoted}|{scheme}[^\s#,;&"']+)|({key}\s*["']?\s*[:=]\s*)(?:{quoted}|{scheme}[^\s,;&"']+))"#
    ))
    .expect("header regex")
});
#[cfg(test)]
static QUERY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[?&#]([^=?&#\s"'<>]+)="#).expect("query regex"));
static AUTH_SCHEME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?-u:\b)((?:proxy-)?authorization[ \t]*[:=][ \t]*)(?:Digest|OAuth)[ \t]+[^\r\n]+",
    )
    .expect("authorization scheme regex")
});
static URL_CREDENTIALS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)([a-z][a-z0-9+.\-]*://)[^/\s?#"'<>]*@"#).expect("URL credentials regex")
});
static COOKIE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?-u:\b)((?:set-)?cookie[ \t]*:[ \t]*)[^\r\n]+").expect("cookie regex")
});
static VAULT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u:\b)(?:v1:safe:[A-Za-z0-9+/_=-]+|v[12]:aes:[A-Za-z0-9+/_=-]+:[A-Za-z0-9+/_=-]+:[A-Za-z0-9+/_=-]*)")
        .expect("vault envelope regex")
});
static LOG_FILE_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^app-(\d{4})-(\d{2})-(\d{2})\.jsonl$").expect("log file regex"));

const TRIGGER_LUT: [u8; 256] = {
    let mut lut = [0u8; 256];
    lut[b':' as usize] = 1;
    lut[b'=' as usize] = 1;
    lut[b'{' as usize] = 1;
    lut[b'[' as usize] = 1;
    lut[b'-' as usize] = 2; // sk-
    lut[b'I' as usize] = 3; // AIza
    lut[b'b' as usize] = 4; // bearer
    lut[b'B' as usize] = 4;
    lut
};

#[inline]
fn is_ascii_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[inline]
fn is_regex_ascii_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

#[inline]
fn swar_has_byte(word: u64, byte: u8) -> u64 {
    let x = word ^ u64::from_ne_bytes([byte; 8]);
    x.wrapping_sub(0x0101_0101_0101_0101) & !x & 0x8080_8080_8080_8080
}

#[inline]
fn find_ascii_trigger(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    while i + 8 <= bytes.len() {
        let w = u64::from_le_bytes(bytes[i..i + 8].try_into().expect("8 bytes"));
        let w_lo = w | 0x2020_2020_2020_2020;
        let b_mask = swar_has_byte(w_lo, b'b');
        let e_mask = swar_has_byte(w_lo, b'e');
        let hit = swar_has_byte(w, b':')
            | swar_has_byte(w, b'=')
            | swar_has_byte(w_lo, b'{')
            | swar_has_byte(w, b'-')
            | swar_has_byte(w, b'I')
            | (b_mask & (e_mask >> 8))
            | (b_mask & 0x8000_0000_0000_0000);
        if hit != 0 {
            let end = i + 8;
            while i < end {
                if let Some(found) = check_ascii_trigger_at(bytes, i) {
                    return Some(found);
                }
                i += 1;
            }
            continue;
        }
        i += 8;
    }
    while i < bytes.len() {
        if let Some(found) = check_ascii_trigger_at(bytes, i) {
            return Some(found);
        }
        i += 1;
    }
    None
}

#[inline]
fn check_ascii_trigger_at(bytes: &[u8], i: usize) -> Option<usize> {
    match TRIGGER_LUT[bytes[i] as usize] {
        1 => Some(i),
        2 if i >= 2 && bytes[i - 2] == b's' && bytes[i - 1] == b'k' => Some(i),
        3 if i >= 1 && bytes[i - 1] == b'A' && bytes.get(i + 1..i + 3) == Some(b"za") => Some(i),
        4 if bytes
            .get(i + 1..i + 6)
            .is_some_and(|s| s.eq_ignore_ascii_case(b"earer")) =>
        {
            Some(i)
        }
        _ => None,
    }
}

fn redact_bearer_ascii(input: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    let bytes = input.as_bytes();
    let mut out = String::new();
    let mut copied = 0usize;
    let mut i = 0usize;
    while i + 7 < bytes.len() {
        if matches!(bytes[i], b'b' | b'B')
            && (i == 0 || !is_ascii_word(bytes[i - 1]))
            && bytes[i + 1..i + 6].eq_ignore_ascii_case(b"earer")
            && is_regex_ascii_space(bytes[i + 6])
        {
            let mut j = i + 7;
            while j < bytes.len() && is_regex_ascii_space(bytes[j]) {
                j += 1;
            }
            let tok_start = j;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric()
                    || matches!(bytes[j], b'.' | b'_' | b'-' | b'~' | b'+' | b'/'))
            {
                j += 1;
            }
            if j > tok_start {
                while j < bytes.len() && bytes[j] == b'=' {
                    j += 1;
                }
                if &input[i..j] != "Bearer [REDACTED]" {
                    out.push_str(&input[copied..i]);
                    out.push_str("Bearer [REDACTED]");
                    copied = j;
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
    if copied == 0 {
        Cow::Borrowed(input)
    } else {
        out.push_str(&input[copied..]);
        Cow::Owned(out)
    }
}

fn prefix_matches_segments(prefix: &[u8], start_is_word_boundary: bool, whole: bool) -> bool {
    if prefix.is_empty() {
        return start_is_word_boundary;
    }
    let mut end = prefix.len();
    loop {
        let sep = prefix[end - 1];
        if !matches!(sep, b'_' | b'-') {
            return false;
        }
        if !whole && sep == b'-' {
            // `-` is a non-word character, so `(?-u:\b)` matches right after `-`.
            return true;
        }
        let seg_end = end - 1;
        let mut seg_start = seg_end;
        while seg_start > 0 && prefix[seg_start - 1].is_ascii_alphanumeric() {
            seg_start -= 1;
        }
        if seg_start == seg_end {
            return false;
        }
        if seg_start == 0 {
            return start_is_word_boundary;
        }
        end = seg_start;
    }
}

fn matches_header_key_ascii(word: &[u8], start_is_word_boundary: bool, whole: bool) -> bool {
    // `access_token`, `proxy_authorization`, `x-api-key`, etc. are subsumed by their base
    // suffix (`token`, `authorization`, `api-key`) via `prefix_matches_segments`.
    const SUFFIXES: &[&[u8]] = &[
        b"authorization",
        b"proxyauthorization",
        b"api_key",
        b"api-key",
        b"apikey",
        b"password",
        b"token",
        b"accesstoken",
        b"refreshtoken",
        b"idtoken",
        b"sessiontoken",
        b"authtoken",
        b"client_secret",
        b"client-secret",
        b"clientsecret",
        b"private_key",
        b"private-key",
        b"privatekey",
        b"secret_key",
        b"secret-key",
        b"secretkey",
    ];
    SUFFIXES.iter().any(|&suffix| {
        word.len() >= suffix.len()
            && word[word.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
            && prefix_matches_segments(
                &word[..word.len() - suffix.len()],
                start_is_word_boundary,
                whole,
            )
    })
}

fn scan_header_value_ascii(bytes: &[u8], start: usize, stop_on_hash: bool) -> Option<usize> {
    let &first = bytes.get(start)?;
    if matches!(first, b'"' | b'\'') {
        let mut j = start + 1;
        while j < bytes.len() {
            if bytes[j] == b'\\' {
                if bytes.get(j + 1) == Some(&b'\n') {
                    return None;
                }
                j += 2;
                continue;
            }
            if bytes[j] == first {
                return Some(j + 1);
            }
            j += 1;
        }
        return None;
    }
    let is_val = |b: u8| {
        !is_regex_ascii_space(b)
            && !matches!(b, b',' | b';' | b'&' | b'"' | b'\'')
            && !(stop_on_hash && b == b'#')
    };
    let mut v = start;
    // Optional `(?:Basic|Bearer)[ \t]+` prefix if followed by a non-delim value char.
    let scheme_len = [b"basic".as_slice(), b"bearer".as_slice()]
        .into_iter()
        .find(|s| {
            bytes
                .get(v..v + s.len())
                .is_some_and(|w| w.eq_ignore_ascii_case(s))
        })
        .map(<[u8]>::len);
    if let Some(slen) = scheme_len {
        let mut after = v + slen;
        if matches!(bytes.get(after), Some(b' ' | b'\t')) {
            while matches!(bytes.get(after), Some(b' ' | b'\t')) {
                after += 1;
            }
            if bytes.get(after).is_some_and(|&b| is_val(b)) {
                v = after;
            }
        }
    }
    let val_start = v;
    while v < bytes.len() && is_val(bytes[v]) {
        v += 1;
    }
    (v > val_start).then_some(v)
}

#[inline]
fn scan_key_word_back(bytes: &[u8], mut k: usize, floor: usize) -> usize {
    while k > floor && (bytes[k - 1].is_ascii_alphanumeric() || matches!(bytes[k - 1], b'_' | b'-'))
    {
        k -= 1;
    }
    k
}

fn redact_header_ascii(input: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    let bytes = input.as_bytes();
    let mut out = String::new();
    let mut copied = 0usize;
    let mut scan_pos = 0usize;
    let mut sep = 0usize;
    while sep < bytes.len() {
        let b = bytes[sep];
        if b != b':' && b != b'=' {
            sep += 1;
            continue;
        }
        // Branch 1: `[?&#]{key}=`
        let mut matched: Option<(usize, usize)> = None;
        if b == b'=' {
            let k = scan_key_word_back(bytes, sep, scan_pos);
            if k > scan_pos
                && matches!(bytes[k - 1], b'?' | b'&' | b'#')
                && k < sep
                && matches_header_key_ascii(&bytes[k..sep], true, true)
                && let Some(val_end) = scan_header_value_ascii(bytes, sep + 1, true)
            {
                matched = Some((sep + 1, val_end));
            }
        }
        // Branch 2: `{key}\s*["']?\s*[:=]\s*`
        if matched.is_none() {
            let mut k_end = sep;
            while k_end > scan_pos && is_regex_ascii_space(bytes[k_end - 1]) {
                k_end -= 1;
            }
            if k_end > scan_pos && matches!(bytes[k_end - 1], b'"' | b'\'') {
                k_end -= 1;
                while k_end > scan_pos && is_regex_ascii_space(bytes[k_end - 1]) {
                    k_end -= 1;
                }
            }
            let k_start = scan_key_word_back(bytes, k_end, scan_pos);
            if k_start < k_end
                && matches_header_key_ascii(
                    &bytes[k_start..k_end],
                    k_start == 0 || !is_ascii_word(bytes[k_start - 1]),
                    false,
                )
            {
                let mut val_start = sep + 1;
                while val_start < bytes.len() && is_regex_ascii_space(bytes[val_start]) {
                    val_start += 1;
                }
                if let Some(val_end) = scan_header_value_ascii(bytes, val_start, false) {
                    matched = Some((val_start, val_end));
                }
            }
        }
        if let Some((val_start, val_end)) = matched {
            if &input[val_start..val_end] != REDACTED {
                out.push_str(&input[copied..val_start]);
                out.push_str(REDACTED);
                copied = val_end;
            }
            scan_pos = val_end;
            sep = val_end;
            continue;
        }
        sep += 1;
    }
    if copied == 0 {
        Cow::Borrowed(input)
    } else {
        out.push_str(&input[copied..]);
        Cow::Owned(out)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DiagnosticsError {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Zip(#[from] zip::result::ZipError),
}

impl DiagnosticsError {
    pub fn to_rpc_error(&self) -> rv_core::RpcErrorPayload {
        let code = match self {
            Self::Io(_) => rv_core::RpcErrorCode::IoError,
            Self::Json(_) => rv_core::RpcErrorCode::Internal,
            Self::Zip(_) => rv_core::RpcErrorCode::IoError,
        };
        rv_core::RpcErrorPayload::new(code, redact_sensitive_text(&self.to_string()), None)
    }
}

const REDACTED: &str = "[REDACTED]";

/// Redact credentials in text and structured diagnostics records.
pub fn redact_sensitive_text(input: &str) -> String {
    redact_sensitive_cow(input).into_owned()
}

fn redact_sensitive_cow(input: &str) -> std::borrow::Cow<'_, str> {
    redact_sensitive_cow_inner(input, input.is_ascii(), false)
}

fn redact_sensitive_cow_inner(
    input: &str,
    is_ascii: bool,
    known_triggered: bool,
) -> std::borrow::Cow<'_, str> {
    if matches!(input.trim_start().as_bytes().first(), Some(b'{' | b'['))
        && let Ok(mut value) = serde_json::from_str(input)
    {
        redact_value(&mut value);
        return std::borrow::Cow::Owned(value.to_string());
    }
    redact_plain_cow(input, is_ascii, known_triggered)
}

fn contains_ascii_icase(haystack: &str, needle_lower: &[u8]) -> bool {
    let bytes = haystack.as_bytes();
    let Some((&first, rest)) = needle_lower.split_first() else {
        return true;
    };
    let upper = first.to_ascii_uppercase();
    let Some(limit) = bytes.len().checked_sub(needle_lower.len()) else {
        return false;
    };
    let mut i = 0;
    while i <= limit {
        let b = bytes[i];
        if (b == first || b == upper) && bytes[i + 1..i + 1 + rest.len()].eq_ignore_ascii_case(rest)
        {
            return true;
        }
        i += 1;
    }
    false
}

fn redact_plain_text(input: &str) -> String {
    redact_plain_cow(input, input.is_ascii(), false).into_owned()
}

fn redact_plain_cow(
    input: &str,
    is_ascii: bool,
    known_triggered: bool,
) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    let bytes = input.as_bytes();
    if is_ascii && !known_triggered && find_ascii_trigger(bytes, 0).is_none() {
        return Cow::Borrowed(input);
    }
    let mut mask = 0u8;
    for &b in bytes {
        mask |= match b {
            b':' => 1,
            b'=' => 2,
            b'@' => 4,
            b'?' | b'&' | b'#' => 8,
            b'b' | b'B' => 16,
            b'-' | b'I' => 32,
            _ => 0,
        };
    }
    let (has_colon, has_eq, has_at, has_qmark_amp_hash) =
        (mask & 1 != 0, mask & 2 != 0, mask & 4 != 0, mask & 8 != 0);
    let has_kv = has_colon || has_eq;
    let has_bearer = mask & 16 != 0 && contains_ascii_icase(input, b"bearer");
    let has_key_prefix = mask & 32 != 0 && (input.contains("sk-") || input.contains("AIza"));
    if !has_kv && !has_bearer && !has_key_prefix {
        return Cow::Borrowed(input);
    }

    let apply_re = |cond: bool, cur: &mut Cow<'_, str>, re: &Regex, rep: &str| {
        if cond && let Cow::Owned(replaced) = re.replace_all(cur, rep) {
            *cur = Cow::Owned(replaced);
        }
    };
    let apply_noexp = |cond: bool, cur: &mut Cow<'_, str>, re: &Regex, rep: &str| {
        if cond && let Cow::Owned(replaced) = re.replace_all(cur, regex::NoExpand(rep)) {
            *cur = Cow::Owned(replaced);
        }
    };
    let mut cur: Cow<'_, str> = Cow::Borrowed(input);
    apply_re(
        has_kv
            && contains_ascii_icase(&cur, b"authorization")
            && (!is_ascii
                || contains_ascii_icase(&cur, b"digest")
                || contains_ascii_icase(&cur, b"oauth")),
        &mut cur,
        &AUTH_SCHEME_RE,
        "${1}[REDACTED]",
    );
    if has_bearer {
        if is_ascii {
            if let Cow::Owned(r) = redact_bearer_ascii(&cur) {
                cur = Cow::Owned(r);
            }
        } else {
            apply_noexp(true, &mut cur, &BEARER_RE, "Bearer [REDACTED]");
        }
    }
    apply_noexp(has_key_prefix, &mut cur, &KEY_RE, "[REDACTED_KEY]");
    if has_kv {
        if is_ascii {
            if let Cow::Owned(r) = redact_header_ascii(&cur) {
                cur = Cow::Owned(r);
            }
        } else {
            apply_re(true, &mut cur, &HEADER_RE, "${1}${2}[REDACTED]");
        }
    }
    if has_eq && has_qmark_amp_hash {
        let mut without_query = String::new();
        let mut copied_through = 0;
        let cur_bytes = cur.as_bytes();
        let mut idx = 0;
        while idx < cur_bytes.len() {
            if matches!(cur_bytes[idx], b'?' | b'&' | b'#') {
                let key_start = idx + 1;
                let mut key_end = key_start;
                while key_end < cur_bytes.len() {
                    let b = cur_bytes[key_end];
                    if b < 0x80 {
                        if b == b'='
                            || matches!(b, b'?' | b'&' | b'#' | b'"' | b'\'' | b'<' | b'>')
                            || is_regex_ascii_space(b)
                        {
                            break;
                        }
                        key_end += 1;
                    } else {
                        let Some(ch) = cur[key_end..].chars().next() else {
                            break;
                        };
                        if ch.is_whitespace() {
                            break;
                        }
                        key_end += ch.len_utf8();
                    }
                }
                if key_end > key_start && cur_bytes.get(key_end) == Some(&b'=') {
                    let param_end = key_end + 1;
                    let raw_key = &cur[key_start..key_end];
                    let key = decode_query_key_cow(raw_key);
                    if sensitive_key(&key)
                        || [
                            "code",
                            "signature",
                            "sig",
                            "x-amz-signature",
                            "x-amz-credential",
                            "x-amz-security-token",
                        ]
                        .iter()
                        .any(|candidate| key.eq_ignore_ascii_case(candidate))
                    {
                        let value = &cur[param_end..];
                        let len = value
                            .find(|ch: char| {
                                ch.is_whitespace()
                                    || matches!(ch, '&' | '#' | '"' | '\'' | '<' | '>')
                            })
                            .unwrap_or(value.len());
                        if len > 0 && &value[..len] != REDACTED {
                            without_query.push_str(&cur[copied_through..param_end]);
                            without_query.push_str(REDACTED);
                            copied_through = param_end + len;
                        }
                        idx = param_end + len;
                        continue;
                    }
                    idx = param_end;
                    continue;
                }
                idx = key_end.max(idx + 1);
                continue;
            }
            idx += 1;
        }
        if copied_through > 0 {
            without_query.push_str(&cur[copied_through..]);
            cur = Cow::Owned(without_query);
        }
    }
    apply_re(
        has_colon && has_at && cur.contains("://"),
        &mut cur,
        &URL_CREDENTIALS_RE,
        "${1}[REDACTED]@",
    );
    apply_re(
        has_colon && (!is_ascii || contains_ascii_icase(&cur, b"cookie")),
        &mut cur,
        &COOKIE_RE,
        "${1}[REDACTED]",
    );
    apply_noexp(
        has_colon && (cur.contains("v1:") || cur.contains("v2:")),
        &mut cur,
        &VAULT_RE,
        REDACTED,
    );
    cur
}

#[cfg(test)]
fn decode_query_key(key: &str) -> String {
    decode_query_key_cow(key).into_owned()
}

fn decode_query_key_cow(key: &str) -> std::borrow::Cow<'_, str> {
    if !key.as_bytes().contains(&b'%') {
        return std::borrow::Cow::Borrowed(key);
    }
    let mut decoded = Vec::with_capacity(key.len());
    let mut input = key.as_bytes();
    while let Some((&byte, rest)) = input.split_first() {
        if byte == b'%'
            && let [a, b, tail @ ..] = rest
            && let (Some(hi), Some(lo)) = (char::from(*a).to_digit(16), char::from(*b).to_digit(16))
        {
            decoded.push((hi * 16 + lo) as u8);
            input = tail;
        } else {
            decoded.push(byte);
            input = rest;
        }
    }
    std::borrow::Cow::Owned(String::from_utf8_lossy(&decoded).into_owned())
}

fn sensitive_key(key: &str) -> bool {
    let mut stack = [0u8; 64];
    let mut len = 0usize;
    let mut heap = None::<String>;
    for byte in key.bytes().filter(u8::is_ascii_alphanumeric) {
        let lower = byte.to_ascii_lowercase();
        if let Some(buf) = &mut heap {
            buf.push(char::from(lower));
        } else if len < stack.len() {
            stack[len] = lower;
            len += 1;
        } else {
            let mut s = String::with_capacity(key.len());
            s.push_str(std::str::from_utf8(&stack[..len]).expect("ascii"));
            s.push(char::from(lower));
            heap = Some(s);
        }
    }
    let normalized = match &heap {
        Some(s) => s.as_str(),
        None => std::str::from_utf8(&stack[..len]).expect("ascii"),
    };
    matches!(
        normalized,
        "headers"
            | "requestheaders"
            | "responseheaders"
            | "mcpheaders"
            | "env"
            | "mcpenv"
            | "environment"
            | "authorization"
            | "proxyauthorization"
            | "cookie"
            | "cookies"
            | "setcookie"
            | "token"
            | "bearer"
            | "secret"
            | "secrets"
            | "mcpsecret"
            | "mcpsecrets"
            | "encryptedsecrets"
            | "vault"
            | "ciphertext"
            | "credentials"
    ) || [
        "apikey",
        "password",
        "accesstoken",
        "refreshtoken",
        "idtoken",
        "sessiontoken",
        "authtoken",
        "bearertoken",
        "clientsecret",
        "privatekey",
        "masterkey",
        "secretkey",
    ]
    .iter()
    .any(|suffix| normalized.ends_with(suffix))
}

fn redact_value(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (key, mut value) in std::mem::take(object) {
                if sensitive_key(&key) && !value.is_null() {
                    value = Value::String(REDACTED.to_owned());
                } else {
                    redact_value(&mut value);
                }
                object.insert(redact_plain_text(&key), value);
            }
        }
        Value::Array(values) => values.iter_mut().for_each(redact_value),
        Value::String(text) => *text = redact_sensitive_text(text),
        _ => {}
    }
}

fn redact_log_lines(text: &str) -> String {
    if text.is_ascii() {
        let bytes = text.as_bytes();
        let mut output = String::with_capacity(text.len());
        let mut copied = 0usize;
        while let Some(pos) = find_ascii_trigger(bytes, copied) {
            let line_start = text[copied..pos]
                .rfind('\n')
                .map_or(copied, |rel| copied + rel + 1);
            let line_end = text[pos..]
                .find('\n')
                .map_or(text.len(), |rel| pos + rel + 1);
            if line_start > copied {
                output.push_str(&text[copied..line_start]);
            }
            let line = &text[line_start..line_end];
            let content = line.trim_end_matches(['\r', '\n']);
            output.push_str(&redact_sensitive_cow_inner(content, true, true));
            output.push_str(&line[content.len()..]);
            copied = line_end;
        }
        if copied < text.len() {
            output.push_str(&text[copied..]);
        }
        return output;
    }
    let mut output = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let content = line.trim_end_matches(['\r', '\n']);
        output.push_str(&redact_sensitive_cow(content));
        output.push_str(&line[content.len()..]);
    }
    output
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogFileSummary {
    pub name: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub day_ms: i64,
}

#[derive(Debug)]
pub struct AppLogger {
    logs_dir: PathBuf,
    retention_days: i64,
}

impl AppLogger {
    pub fn new(logs_dir: impl AsRef<Path>) -> Self {
        Self::with_retention(logs_dir, DEFAULT_RETENTION_DAYS)
    }

    pub fn with_retention(logs_dir: impl AsRef<Path>, retention_days: i64) -> Self {
        Self {
            logs_dir: resolve_path(logs_dir.as_ref()),
            retention_days: retention_days.max(1),
        }
    }

    pub fn logs_dir(&self) -> &Path {
        &self.logs_dir
    }

    pub fn retention_days(&self) -> i64 {
        self.retention_days
    }

    pub fn write(
        &self,
        entry: &FrontendLogEntry,
        now: DateTime<Utc>,
    ) -> Result<(), DiagnosticsError> {
        fs::create_dir_all(&self.logs_dir)?;
        if !fs::symlink_metadata(&self.logs_dir)?.is_dir() {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "Invalid log directory").into(),
            );
        }
        let path = self
            .logs_dir
            .join(format!("app-{}.jsonl", now.format("%Y-%m-%d")));
        let record = LogRecord {
            ts: now.to_rfc3339_opts(SecondsFormat::Millis, true),
            level: entry.level,
            source: redact_sensitive_text(&entry.source),
            message: redact_sensitive_text(&entry.message),
            detail: entry.detail.as_deref().map(redact_sensitive_text),
        };
        let mut line = serde_json::to_string(&record)?;
        line.push('\n');
        let mut file = open_log_file(&path, true)?;
        file.write_all(line.as_bytes())?;
        Ok(())
    }

    pub fn write_now(&self, entry: &FrontendLogEntry) -> Result<(), DiagnosticsError> {
        self.write(entry, Utc::now())
    }

    pub fn list_files(&self) -> Vec<LogFileSummary> {
        if !fs::symlink_metadata(&self.logs_dir).is_ok_and(|meta| meta.is_dir()) {
            return Vec::new();
        }
        let entries = match fs::read_dir(&self.logs_dir) {
            Ok(entries) => entries,
            Err(_) => return Vec::new(),
        };
        let mut files = Vec::new();
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().into_string().ok() else {
                continue;
            };
            let Some(day_ms) = parse_log_day_ms(&name) else {
                continue;
            };
            let full_path = self.logs_dir.join(&name);
            let Ok(meta) = fs::symlink_metadata(&full_path) else {
                continue;
            };
            if !is_regular_log_file(&meta) {
                continue;
            }
            files.push(LogFileSummary {
                name,
                path: full_path,
                size_bytes: meta.len(),
                day_ms,
            });
        }
        files.sort_by(|a, b| b.name.cmp(&a.name));
        files
    }

    pub fn prune_logs(&self, now: DateTime<Utc>) -> usize {
        self.prune_expired(now, false)
            .expect("non-strict prune logs warnings instead of failing")
    }

    pub fn prune_logs_now(&self) -> usize {
        self.prune_logs(Utc::now())
    }

    /// Deletes expired log files and returns how many were removed.
    ///
    /// A file that disappears first (`NotFound`) is skipped. Every other
    /// remove error is returned.
    pub fn try_prune_logs(&self, now: DateTime<Utc>) -> Result<usize, DiagnosticsError> {
        self.prune_expired(now, true)
    }

    fn prune_expired(&self, now: DateTime<Utc>, strict: bool) -> Result<usize, DiagnosticsError> {
        let cutoff_ms = now.timestamp_millis() - self.retention_days * MS_PER_DAY;
        let mut removed = 0usize;
        for file in self.list_files() {
            if file.day_ms + MS_PER_DAY >= cutoff_ms {
                continue;
            }
            match remove_log_file(&file.path) {
                Ok(()) => removed += 1,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) if !strict => {
                    tracing::warn!("failed to prune log file {}: {error}", file.path.display());
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(removed)
    }

    pub fn get_status(&self, settings: &AppSettings) -> LogsStatus {
        let files = self.list_files();
        let total_bytes = files
            .iter()
            .fold(0i64, |acc, file| acc + file.size_bytes as i64);
        LogsStatus {
            dir: path_to_string(&self.logs_dir),
            retention_days: self.retention_days,
            file_count: files.len() as i64,
            total_bytes,
            log_level: settings.diagnostics.log_level,
        }
    }
}

fn is_regular_log_file(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.is_file() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
    #[cfg(not(windows))]
    metadata.is_file()
}

/// Returns `O_NOFOLLOW | O_NONBLOCK` for `OpenOptionsExt::custom_flags` across Unix targets,
/// matching the Linux kernel UAPI (`asm-generic/fcntl.h` and per-arch overrides) as well as
/// Apple/BSD `fcntl.h` without relying on x86-only hardcoded values.
#[cfg(unix)]
const fn unix_nofollow_nonblock_flags() -> i32 {
    #[cfg(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd",
        target_os = "openbsd",
    ))]
    {
        // O_NOFOLLOW (0x0100) | O_NONBLOCK (0x0004)
        0x0100 | 0x0004
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        #[cfg(any(
            target_arch = "arm",
            target_arch = "aarch64",
            target_arch = "powerpc",
            target_arch = "powerpc64",
            target_arch = "m68k",
        ))]
        const O_NOFOLLOW: i32 = 0o100000; // 0x8000
        #[cfg(not(any(
            target_arch = "arm",
            target_arch = "aarch64",
            target_arch = "powerpc",
            target_arch = "powerpc64",
            target_arch = "m68k",
        )))]
        const O_NOFOLLOW: i32 = 0o400000; // 0x20000 (asm-generic: x86, x86_64, riscv64, loongarch64, s390x, mips, sparc)

        #[cfg(any(
            target_arch = "mips",
            target_arch = "mips32r6",
            target_arch = "mips64",
            target_arch = "mips64r6",
        ))]
        const O_NONBLOCK: i32 = 0x0080;
        #[cfg(any(target_arch = "sparc", target_arch = "sparc64"))]
        const O_NONBLOCK: i32 = 0x4000;
        #[cfg(not(any(
            target_arch = "mips",
            target_arch = "mips32r6",
            target_arch = "mips64",
            target_arch = "mips64r6",
            target_arch = "sparc",
            target_arch = "sparc64",
        )))]
        const O_NONBLOCK: i32 = 0o4000; // 0x800

        O_NOFOLLOW | O_NONBLOCK
    }
    #[cfg(not(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "linux",
        target_os = "android",
    )))]
    {
        0
    }
}

fn open_log_file(path: &Path, append: bool) -> io::Result<File> {
    let invalid_file = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Log path must be a regular file",
        )
    };
    let _before = match fs::symlink_metadata(path) {
        Ok(metadata) if is_regular_log_file(&metadata) => Some(metadata),
        Ok(_) => return Err(invalid_file()),
        Err(error) if append && error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut options = OpenOptions::new();
    options.read(!append).append(append).create(append);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let flags = unix_nofollow_nonblock_flags();
        if flags != 0 {
            options.custom_flags(flags);
        }
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let opened = file.metadata()?;
    if !is_regular_log_file(&opened) {
        return Err(invalid_file());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if _before.is_some_and(|meta| (meta.dev(), meta.ino()) != (opened.dev(), opened.ino())) {
            return Err(invalid_file());
        }
        if append && opened.permissions().mode() & 0o7777 != 0o600 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(file)
}

pub struct DiagnosticsExportOptions<'a> {
    pub output_dir: &'a Path,
    pub logger: &'a AppLogger,
    pub settings: &'a AppSettings,
    pub system_info: &'a serde_json::Value,
    pub now: Option<DateTime<Utc>>,
}

impl std::fmt::Debug for DiagnosticsExportOptions<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DiagnosticsExportOptions")
            .field("output_dir", &self.output_dir)
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}

pub fn export_diagnostics_zip(
    options: &DiagnosticsExportOptions<'_>,
) -> Result<DiagnosticsExport, DiagnosticsError> {
    let now = options.now.unwrap_or_else(Utc::now);
    let output_dir = resolve_path(options.output_dir);
    fs::create_dir_all(&output_dir)?;

    let mut system_payload = serde_json::json!({
        "exportedAt": now.to_rfc3339_opts(SecondsFormat::Millis, true),
        "settings": options.settings,
        "system": options.system_info,
    });
    redact_value(&mut system_payload);
    let system_json = serde_json::to_vec_pretty(&system_payload)?;
    let log_files: Vec<LogFileSummary> = options.logger.list_files().into_iter().take(10).collect();
    let mut entries = vec![ZipEntryInput {
        name: "system-info.json".to_owned(),
        data: system_json,
    }];
    for file in &log_files {
        let mut bytes = Vec::new();
        open_log_file(&file.path, false)?.read_to_end(&mut bytes)?;
        let redacted = redact_log_lines(&String::from_utf8_lossy(&bytes));
        entries.push(ZipEntryInput {
            name: format!("logs/{}", file.name),
            data: redacted.into_bytes(),
        });
    }
    let zip_bytes = build_zip_archive(&entries, now)?;

    let stamp = now.format("%Y%m%d-%H%M%S");
    let id = uuid::Uuid::new_v4().to_string();
    let filename = format!("diagnostics-{stamp}-{}.zip", &id[..8]);
    let path = output_dir.join(filename);
    let mut file_options = OpenOptions::new();
    file_options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut file_options, 0o600);
    file_options.open(&path)?.write_all(&zip_bytes)?;

    Ok(DiagnosticsExport {
        path: path_to_string(&path),
        size_bytes: i64::try_from(zip_bytes.len()).unwrap_or(i64::MAX),
        log_file_count: i64::try_from(log_files.len()).unwrap_or(i64::MAX),
    })
}

#[derive(Serialize)]
struct LogRecord {
    ts: String,
    level: rv_core::FrontendLogLevel,
    source: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

fn resolve_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    match std::env::current_dir() {
        Ok(cwd) => cwd.join(path),
        Err(_) => path.to_path_buf(),
    }
}

fn path_to_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn parse_log_day_ms(file_name: &str) -> Option<i64> {
    let caps = LOG_FILE_NAME_RE.captures(file_name)?;
    let year: i32 = caps.get(1)?.as_str().parse().ok()?;
    let month: u32 = caps.get(2)?.as_str().parse().ok()?;
    let day: u32 = caps.get(3)?.as_str().parse().ok()?;
    let date = chrono::NaiveDate::from_ymd_opt(year, month, day)?;
    Some(date.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis())
}

fn zip_modified(now: DateTime<Utc>) -> zip::DateTime {
    let naive = now.naive_utc();
    let Ok(year) = u16::try_from(naive.year().max(1980)) else {
        return zip::DateTime::default();
    };
    let Ok(month) = u8::try_from(naive.month()) else {
        return zip::DateTime::default();
    };
    let Ok(day) = u8::try_from(naive.day()) else {
        return zip::DateTime::default();
    };
    let Ok(hour) = u8::try_from(naive.hour()) else {
        return zip::DateTime::default();
    };
    let Ok(minute) = u8::try_from(naive.minute()) else {
        return zip::DateTime::default();
    };
    let Ok(second) = u8::try_from(naive.second()) else {
        return zip::DateTime::default();
    };
    zip::DateTime::from_date_and_time(year, month, day, hour, minute, second).unwrap_or_default()
}

/// One file written into a diagnostics archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntryInput {
    pub name: String,
    pub data: Vec<u8>,
}

/// Builds a ZIP, keeping Deflate only when the compressed entry is smaller.
pub fn build_zip_archive(
    entries: &[ZipEntryInput],
    now: DateTime<Utc>,
) -> Result<Vec<u8>, DiagnosticsError> {
    let modified = zip_modified(now);
    let mut output = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    for entry in entries {
        if let Some(deflated) = deflated_when_smaller(entry, modified)? {
            let mut archive = zip::ZipArchive::new(io::Cursor::new(deflated))?;
            let file = archive.by_index(0)?;
            output.raw_copy_file(file)?;
        } else {
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored)
                .last_modified_time(modified);
            write_zip_entry(&mut output, &entry.name, &entry.data, options)?;
        }
    }
    Ok(output.finish()?.into_inner())
}

fn deflated_when_smaller(
    entry: &ZipEntryInput,
    modified: zip::DateTime,
) -> Result<Option<Vec<u8>>, DiagnosticsError> {
    let mut temp = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(modified);
    write_zip_entry(&mut temp, &entry.name, &entry.data, options)?;
    let bytes = temp.finish()?.into_inner();
    let compressed = {
        let mut archive = zip::ZipArchive::new(io::Cursor::new(bytes.clone()))?;
        archive.by_index(0)?.compressed_size()
    };
    if compressed < entry.data.len() as u64 {
        Ok(Some(bytes))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
type RemoveLogHook = fn(&Path) -> io::Result<()>;

#[cfg(test)]
thread_local! {
    static REMOVE_LOG_HOOK: std::cell::Cell<Option<RemoveLogHook>> =
        const { std::cell::Cell::new(None) };
}

fn remove_log_file(path: &Path) -> io::Result<()> {
    #[cfg(test)]
    {
        if let Some(hook) = REMOVE_LOG_HOOK.with(|hook| hook.get()) {
            return hook(path);
        }
    }
    fs::remove_file(path)
}

fn write_zip_entry<W: io::Write + io::Seek>(
    zip: &mut zip::ZipWriter<W>,
    name: &str,
    bytes: &[u8],
    options: zip::write::SimpleFileOptions,
) -> Result<(), DiagnosticsError> {
    zip.start_file(name, options)?;
    zip.write_all(bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, TimeZone};
    use rv_core::{FrontendLogLevel, LogLevel};
    use std::fs::File;
    use std::io::Read;

    fn utc(year: i32, month: u32, day: u32, hour: u32, min: u32, sec: u32) -> DateTime<Utc> {
        NaiveDate::from_ymd_opt(year, month, day)
            .unwrap()
            .and_hms_opt(hour, min, sec)
            .unwrap()
            .and_utc()
    }

    fn entry(
        level: FrontendLogLevel,
        source: &str,
        message: &str,
        detail: Option<&str>,
    ) -> FrontendLogEntry {
        FrontendLogEntry {
            level,
            source: source.to_owned(),
            message: message.to_owned(),
            detail: detail.map(str::to_owned),
        }
    }

    #[test]
    fn redact_sensitive_text_matches_typescript_rules() {
        let cases = [
            ("Bearer eyJhbGciOiJIUzI1NiJ9.abc", "Bearer [REDACTED]"),
            ("bearer ABC.def=", "Bearer [REDACTED]"),
            (
                "using sk-ant-1234567890abcdef and AIzaSyA1234567890abcdef",
                "using [REDACTED_KEY] and [REDACTED_KEY]",
            ),
            ("sk-proj-secret1234567890", "[REDACTED_KEY]"),
            ("sk-svcacct-123456789012", "[REDACTED_KEY]"),
            ("sk-123456789012", "[REDACTED_KEY]"),
            ("sk-ant-1234567", "sk-ant-1234567"),
            ("sk-12345678901", "sk-12345678901"),
            ("AIza123456789012345", "AIza123456789012345"),
            ("AIza1234567890123456", "[REDACTED_KEY]"),
            (
                "x-api-key=secret-token&url=https://h?token=abc123",
                "x-api-key=[REDACTED]&url=https://h?token=[REDACTED]",
            ),
            (
                r#"authorization: "super-secret""#,
                "authorization: [REDACTED]",
            ),
            ("Password: hunter2", "Password: [REDACTED]"),
            ("x-api-key: abc#123", "x-api-key: [REDACTED]"),
            (
                "?foo=1&api_key=opaque#password:sample-secret",
                "?foo=1&api_key=[REDACTED]#password:[REDACTED]",
            ),
            (
                "?foo=1&api_key=opaque#token=xyz",
                "?foo=1&api_key=[REDACTED]#token=[REDACTED]",
            ),
            (
                "?foo=1&api_key=opaque#authorization=Bearer sample-secret",
                "?foo=1&api_key=[REDACTED]#authorization=[REDACTED]",
            ),
            (
                "https://x.test/?api_key=opaque#access_token=second&visible=1",
                "https://x.test/?api_key=[REDACTED]#access_token=[REDACTED]&visible=1",
            ),
            (
                "authorization: Basic encoded#suffix",
                "authorization: [REDACTED]",
            ),
            ("password='hunter2'", "password=[REDACTED]"),
            (
                "api_key=abc api-key: def apikey=zzz",
                "api_key=[REDACTED] api-key: [REDACTED] apikey=[REDACTED]",
            ),
            (
                "access_token=abc refresh_token=def refresh-token: ghi",
                "access_token=[REDACTED] refresh_token=[REDACTED] refresh-token: [REDACTED]",
            ),
            (
                "client_secret=abc client-secret: 'zzz'",
                "client_secret=[REDACTED] client-secret: [REDACTED]",
            ),
            (
                "https://x.test/cb?api_key=a&token=b&access_token=c&secret=d&client_secret=e&password=f&code=g",
                "https://x.test/cb?api_key=[REDACTED]&token=[REDACTED]&access_token=[REDACTED]&secret=[REDACTED]&client_secret=[REDACTED]&password=[REDACTED]&code=[REDACTED]",
            ),
            ("?CODE=abc", "?CODE=[REDACTED]"),
            (
                "https://x.test/?%61pi%5Fkey=opaque#access_token=fragment-token&visible=1",
                "https://x.test/?%61pi%5Fkey=[REDACTED]#access_token=[REDACTED]&visible=1",
            ),
            (
                r#"Authorization: Digest username="person", response="opaque""#,
                "Authorization: [REDACTED]",
            ),
            ("hello world", "hello world"),
            (
                "无效密钥sk-proj-123456789012请重试",
                "无效密钥[REDACTED_KEY]请重试",
            ),
            ("令牌Bearer abc123def", "令牌Bearer [REDACTED]"),
            ("密码password=hunter2", "密码password=[REDACTED]"),
            ("مفتاحsk-proj-123456789012نهاية", "مفتاح[REDACTED_KEY]نهاية"),
            ("رمزBearer abc123def", "رمزBearer [REDACTED]"),
            ("سرpassword=hunter2", "سرpassword=[REDACTED]"),
            ("ключsk-proj-123456789012конец", "ключ[REDACTED_KEY]конец"),
            ("токенBearer abc123def", "токенBearer [REDACTED]"),
            ("парольpassword=hunter2", "парольpassword=[REDACTED]"),
        ];
        for (input, expected) in cases {
            assert_eq!(redact_sensitive_text(input), expected, "{input}");
        }
    }

    #[test]
    fn redact_sensitive_text_masks_nested_url_queries() {
        for (input, expected) in [
            (
                "?redirect=https://callback.example/?code=opaque",
                "?redirect=https://callback.example/?code=[REDACTED]",
            ),
            (
                "?next=https://relay.example/?next=https://callback.example/?%63ode=opaque&token=sample&view=grid#signature=example",
                "?next=https://relay.example/?next=https://callback.example/?%63ode=[REDACTED]&token=[REDACTED]&view=grid#signature=[REDACTED]",
            ),
            (
                "?redirect=https://callback.example/?mode=login&view=grid",
                "?redirect=https://callback.example/?mode=login&view=grid",
            ),
            (
                "?code=opaque?literal-suffix&view=grid",
                "?code=[REDACTED]&view=grid",
            ),
        ] {
            assert_eq!(redact_sensitive_text(input), expected, "{input}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn log_writes_secure_existing_files_and_reject_symlink_swaps() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let logger = AppLogger::new(dir.path());
        let now = utc(2026, 11, 24, 5, 0, 0);
        let record = entry(FrontendLogLevel::Info, "renderer", "new line", None);
        let path = dir.path().join("app-2026-11-24.jsonl");
        fs::write(&path, "previous line\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        logger.write(&record, now).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
            0o600
        );
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .starts_with("previous line\n")
        );

        let listed = logger.list_files().pop().unwrap();
        fs::remove_file(&path).unwrap();
        let target = dir.path().join("outside-log");
        fs::write(&target, "protected content").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        symlink(&target, &path).unwrap();
        assert!(open_log_file(&listed.path, false).is_err());
        assert!(logger.write(&record, now).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "protected content");
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o7777,
            0o644
        );
        let export = export_diagnostics_zip(&DiagnosticsExportOptions {
            output_dir: dir.path(),
            logger: &logger,
            settings: &AppSettings::default(),
            system_info: &Value::Null,
            now: Some(now),
        })
        .unwrap();
        assert_eq!(export.log_file_count, 0);
    }

    #[test]
    fn logger_writes_redacted_jsonl_and_lists_real_log_files() {
        let dir = tempfile::tempdir().unwrap();
        let logger = AppLogger::new(dir.path());
        assert_eq!(logger.retention_days(), DEFAULT_RETENTION_DAYS);
        assert_eq!(logger.logs_dir(), dir.path());
        assert!(logger.list_files().is_empty());

        let today = utc(2026, 11, 24, 5, 0, 0);
        logger
            .write(
                &entry(
                    FrontendLogLevel::Error,
                    "sk-ant-1234567890abcdef",
                    "Failed auth Authorization: Bearer top-secret-jwt",
                    Some("sk-proj-secret1234567890"),
                ),
                today,
            )
            .unwrap();
        logger
            .write(
                &entry(FrontendLogLevel::Info, "renderer", "plain", None),
                today,
            )
            .unwrap();

        let path = dir.path().join("app-2026-11-24.jsonl");
        let raw = fs::read_to_string(&path).unwrap();
        let mut lines = raw.lines();
        let first: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert_eq!(first["ts"], "2026-11-24T05:00:00.000Z");
        assert_eq!(first["level"], "error");
        assert_eq!(first["source"], "[REDACTED_KEY]");
        assert!(first["message"].as_str().unwrap().contains("[REDACTED]"));
        assert!(
            !first["message"]
                .as_str()
                .unwrap()
                .contains("top-secret-jwt")
        );
        assert_eq!(first["detail"], "[REDACTED_KEY]");
        let second = lines.next().unwrap();
        assert!(!second.contains("detail"));
        let parsed: serde_json::Value = serde_json::from_str(second).unwrap();
        assert_eq!(parsed["message"], "plain");
        assert!(parsed.get("detail").is_none());

        fs::create_dir(dir.path().join("app-2026-11-24.jsonl.dir")).unwrap();
        fs::create_dir(dir.path().join("app-2026-11-19.jsonl")).unwrap();
        fs::write(dir.path().join("notes.txt"), "ignore-me").unwrap();
        fs::write(dir.path().join("app-2026-99-99.jsonl"), "bad-date").unwrap();
        fs::write(dir.path().join("app-2026-11-20.jsonl"), "older").unwrap();
        fs::write(dir.path().join("app-2026-11-22.jsonl"), "mid").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&path, dir.path().join("app-2026-11-18.jsonl")).unwrap();

        let names: Vec<_> = logger
            .list_files()
            .into_iter()
            .map(|file| file.name)
            .collect();
        assert_eq!(
            names,
            vec![
                "app-2026-11-24.jsonl".to_owned(),
                "app-2026-11-22.jsonl".to_owned(),
                "app-2026-11-20.jsonl".to_owned(),
            ]
        );
    }

    #[test]
    fn prune_logs_uses_retention_window_and_exact_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let logger = AppLogger::with_retention(dir.path(), 14);
        fs::write(dir.path().join("app-2026-11-08.jsonl"), "gone").unwrap();
        fs::write(dir.path().join("app-2026-11-09.jsonl"), "keep-boundary").unwrap();
        fs::write(dir.path().join("app-2026-11-24.jsonl"), "today").unwrap();
        fs::write(dir.path().join("notes.txt"), "ignore").unwrap();

        let removed = logger.prune_logs(utc(2026, 11, 24, 0, 0, 0));
        assert_eq!(removed, 1);
        assert!(!dir.path().join("app-2026-11-08.jsonl").exists());
        let names: Vec<_> = logger
            .list_files()
            .into_iter()
            .map(|file| file.name)
            .collect();
        assert_eq!(
            names,
            vec![
                "app-2026-11-24.jsonl".to_owned(),
                "app-2026-11-09.jsonl".to_owned(),
            ]
        );
        assert_eq!(logger.prune_logs(utc(2026, 11, 24, 0, 0, 0)), 0);

        let custom = tempfile::tempdir().unwrap();
        let short = AppLogger::with_retention(custom.path(), 7);
        assert_eq!(short.retention_days(), 7);
        fs::write(custom.path().join("app-2000-01-01.jsonl"), "stale").unwrap();
        fs::write(custom.path().join("app-2026-11-24.jsonl"), "fresh").unwrap();
        assert_eq!(short.prune_logs(utc(2026, 11, 24, 5, 0, 0)), 1);
        assert_eq!(short.list_files().len(), 1);

        let clamped = tempfile::tempdir().unwrap();
        let one_day = AppLogger::with_retention(clamped.path(), 0);
        assert_eq!(one_day.retention_days(), 1);
        assert_eq!(
            AppLogger::with_retention(clamped.path(), -4).retention_days(),
            1
        );
        fs::write(clamped.path().join("app-2026-11-21.jsonl"), "old").unwrap();
        fs::write(clamped.path().join("app-2026-11-22.jsonl"), "boundary").unwrap();
        fs::write(clamped.path().join("app-2026-11-24.jsonl"), "fresh").unwrap();
        assert_eq!(one_day.prune_logs(utc(2026, 11, 24, 0, 0, 0)), 1);
        let kept: Vec<_> = one_day
            .list_files()
            .into_iter()
            .map(|file| file.name)
            .collect();
        assert_eq!(
            kept,
            vec![
                "app-2026-11-24.jsonl".to_owned(),
                "app-2026-11-22.jsonl".to_owned(),
            ]
        );
    }

    #[test]
    fn get_status_reports_directory_totals_and_log_level() {
        let dir = tempfile::tempdir().unwrap();
        let missing = AppLogger::new(dir.path().join("missing"));
        assert!(missing.list_files().is_empty());
        assert_eq!(missing.prune_logs_now(), 0);

        let logger = AppLogger::new(dir.path());
        let mut settings = AppSettings::default();
        let empty = logger.get_status(&settings);
        assert_eq!(empty.dir, dir.path().to_string_lossy());
        assert_eq!(empty.retention_days, 14);
        assert_eq!(empty.file_count, 0);
        assert_eq!(empty.total_bytes, 0);
        assert_eq!(empty.log_level, LogLevel::Info);

        logger
            .write(
                &entry(FrontendLogLevel::Warn, "ui", "hello", None),
                utc(2026, 11, 24, 5, 0, 0),
            )
            .unwrap();
        logger
            .write_now(&entry(FrontendLogLevel::Info, "ui", "now", None))
            .unwrap();
        settings.diagnostics.log_level = LogLevel::Debug;
        let files = logger.list_files();
        let expected: i64 = files.iter().map(|file| file.size_bytes as i64).sum();
        let status = logger.get_status(&settings);
        assert_eq!(status.file_count, files.len() as i64);
        assert_eq!(status.total_bytes, expected);
        assert!(status.total_bytes > 0);
        assert_eq!(status.log_level, LogLevel::Debug);
        assert_eq!(status.dir, logger.logs_dir().to_string_lossy());
    }

    #[test]
    fn relative_logs_dir_resolves_against_current_dir() {
        let logger = AppLogger::new("rv-secrets-relative-logs");
        assert!(logger.logs_dir().is_absolute());
        assert!(logger.logs_dir().ends_with("rv-secrets-relative-logs"));
    }

    #[test]
    fn export_diagnostics_zip_keeps_ten_newest_logs_and_redacts() {
        let logs = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let logger = AppLogger::new(logs.path());
        for day in 1..=12 {
            logger
                .write(
                    &entry(
                        FrontendLogLevel::Info,
                        "test",
                        &format!("day-{day:02} sk-proj-secret1234567890"),
                        None,
                    ),
                    utc(2026, 1, day, 5, 0, 0),
                )
                .unwrap();
        }
        let now = utc(2026, 1, 12, 5, 0, 0);
        let system_info = serde_json::json!({
            "apiKey": "sk-proj-secret1234567890",
            "platform": "darwin",
            "note": "Bearer abc.def.ghi",
            "url": "https://example.test/cb?api_key=a&token=b&access_token=c&secret=d&client_secret=e&password=f&code=g&end=1"
        });
        let settings = AppSettings::default();
        let exported = export_diagnostics_zip(&DiagnosticsExportOptions {
            output_dir: output.path(),
            logger: &logger,
            settings: &settings,
            system_info: &system_info,
            now: Some(now),
        })
        .unwrap();

        assert_eq!(exported.log_file_count, 10);
        let file_name = Path::new(&exported.path)
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        let name_re = Regex::new(r"^diagnostics-20260112-050000-[0-9a-f]{8}\.zip$").unwrap();
        assert!(name_re.is_match(file_name), "{file_name}");
        assert_eq!(Path::new(&exported.path).parent().unwrap(), output.path());
        let meta = fs::metadata(&exported.path).unwrap();
        assert_eq!(exported.size_bytes, i64::try_from(meta.len()).unwrap());

        let file = File::open(&exported.path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        assert_eq!(archive.len(), 11);
        let mut names = Vec::new();
        for index in 0..archive.len() {
            let entry = archive.by_index(index).unwrap();
            names.push(entry.name().unwrap().into_owned());
        }
        assert!(names.contains(&"system-info.json".to_owned()));
        for day in 3..=12 {
            assert!(names.contains(&format!("logs/app-2026-01-{day:02}.jsonl")));
        }
        assert!(!names.iter().any(|name| name.contains("app-2026-01-01")));
        assert!(!names.iter().any(|name| name.contains("app-2026-01-02")));

        let system = zip_text(&mut archive, "system-info.json");
        assert!(!system.contains("sk-proj-secret1234567890"));
        assert!(!system.contains("abc.def.ghi"));
        assert!(!system.contains("client_secret=e"));
        let system_json: serde_json::Value = serde_json::from_str(&system).unwrap();
        assert_eq!(system_json["exportedAt"], "2026-01-12T05:00:00.000Z");
        assert!(system_json.get("settings").is_some());
        assert_eq!(system_json["settings"]["diagnostics"]["logLevel"], "info");
        assert_eq!(system_json["system"]["platform"], "darwin");
        assert_eq!(system_json["system"]["apiKey"], "[REDACTED]");
        assert_eq!(system_json["system"]["note"], "Bearer [REDACTED]");
        assert_eq!(
            system_json["system"]["url"],
            "https://example.test/cb?api_key=[REDACTED]&token=[REDACTED]&access_token=[REDACTED]&secret=[REDACTED]&client_secret=[REDACTED]&password=[REDACTED]&code=[REDACTED]&end=1"
        );

        let newest = zip_text(&mut archive, "logs/app-2026-01-12.jsonl");
        let row: serde_json::Value = serde_json::from_str(newest.trim_end()).unwrap();
        assert_eq!(row["ts"], "2026-01-12T05:00:00.000Z");
        assert_eq!(row["level"], "info");
        assert_eq!(row["source"], "test");
        assert_eq!(row["message"], "day-12 [REDACTED_KEY]");
        assert!(row.get("detail").is_none());
        assert!(!newest.contains("sk-proj-secret1234567890"));

        let oldest_kept = zip_text(&mut archive, "logs/app-2026-01-03.jsonl");
        assert!(oldest_kept.contains("day-03 [REDACTED_KEY]"));
    }

    #[test]
    fn diagnostics_error_rpc_payload_redacts_io_text() {
        let err =
            DiagnosticsError::from(io::Error::new(io::ErrorKind::NotFound, "password=secret"));
        let payload = err.to_rpc_error();
        assert_eq!(payload.code, rv_core::RpcErrorCode::IoError);
        assert!(payload.message.contains("password=[REDACTED]"));
        assert!(!payload.message.contains("=secret"));
        assert!(payload.detail.is_none());

        let json_err =
            DiagnosticsError::from(serde_json::from_str::<serde_json::Value>("{").unwrap_err());
        assert_eq!(
            json_err.to_rpc_error().code,
            rv_core::RpcErrorCode::Internal
        );
    }

    #[test]
    fn diagnostics_redacts_structured_credentials_and_legacy_log_lines() {
        let logs = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let logger = AppLogger::new(logs.path());
        let now = utc(2026, 6, 1, 1, 2, 3);
        let jsonl = serde_json::json!({
            "ts":"2026-06-01T01:02:03.000Z",
            "fields":{
                "apiKey":"key with \"quotes\"",
                "access_token":"arbitrary auth token",
                "headers":{"X-Custom":"header secret"},
                "mcpEnv":{"CUSTOM":"environment secret"},
                "vault":{"record":"vault secret"},
                "url":"https://name:credential@example.test/?refreshToken=refresh-secret&end=1"
            },
            "detail":"{\"clientSecret\":\"escaped secret\"}",
            "ok":true
        });
        fs::write(
            logs.path().join("app-2026-06-01.jsonl"),
            format!("{jsonl}\r\nProxy-Authorization: Basic dXNlcjpwYXNz\nCookie: session=sample-cookie; other=opaque-cookie\nv1:safe:Y2lwaGVydGV4dA==\nv1:aes:QUFBQUFBQUFBQUFB:QkJCQkJCQkJCQkJCQkJCQg==:Y2lwaGVyMQ==\nv2:aes:Q0NDQ0NDQ0NDQ0ND:RERERERERERERERERERERA==:Y2lwaGVyMg==\n"),
        ).unwrap();
        let settings = AppSettings::default();
        let exported = export_diagnostics_zip(&DiagnosticsExportOptions {
            output_dir: output.path(),
            logger: &logger,
            settings: &settings,
            system_info: &jsonl,
            now: Some(now),
        })
        .unwrap();
        let mut archive = zip::ZipArchive::new(File::open(&exported.path).unwrap()).unwrap();
        let system = zip_text(&mut archive, "system-info.json");
        let log = zip_text(&mut archive, "logs/app-2026-06-01.jsonl");
        for raw in [&system, &log] {
            for secret in [
                "key with",
                "arbitrary auth token",
                "header secret",
                "environment secret",
                "vault secret",
                "name:credential",
                "refresh-secret",
                "escaped secret",
                "dXNlcjpwYXNz",
                "sample-cookie",
                "opaque-cookie",
                "Y2lwaGVydGV4dA==",
                "Y2lwaGVyMQ==",
                "Y2lwaGVyMg==",
            ] {
                assert!(!raw.contains(secret), "leaked {secret}");
            }
        }
        let system: Value = serde_json::from_str(&system).unwrap();
        let first: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
        assert_eq!(system["system"], first);
        assert_eq!(first["ok"], true);
        assert!(log.contains("\r\nProxy-Authorization: [REDACTED]\n"));

        logger
            .write(
                &entry(FrontendLogLevel::Info, "test", "hi", None),
                utc(2026, 6, 2, 0, 0, 0),
            )
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in [
                PathBuf::from(exported.path),
                logs.path().join("app-2026-06-02.jsonl"),
            ] {
                assert_eq!(
                    fs::metadata(path).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        }
    }

    fn zip_text(archive: &mut zip::ZipArchive<File>, name: &str) -> String {
        let mut file = archive.by_name(name).unwrap();
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        text
    }

    #[test]
    fn zip_modified_clamps_years_before_1980() {
        let early = Utc.with_ymd_and_hms(1970, 1, 2, 3, 4, 5).unwrap();
        let stamped = zip_modified(early);
        assert_eq!(stamped.year(), 1980);
    }

    #[test]
    fn export_diagnostics_zip_redacts_invalid_utf8_logs() {
        let logs = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let logger = AppLogger::new(logs.path());
        let mut raw = vec![0xff, 0xfe];
        raw.extend_from_slice(b" sk-proj-123456789012 tail");
        fs::write(logs.path().join("app-2026-06-01.jsonl"), raw).unwrap();
        let settings = AppSettings::default();
        let exported = export_diagnostics_zip(&DiagnosticsExportOptions {
            output_dir: output.path(),
            logger: &logger,
            settings: &settings,
            system_info: &serde_json::json!({"ok": true}),
            now: Some(utc(2026, 6, 1, 1, 2, 3)),
        })
        .unwrap();
        let file = File::open(&exported.path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let text = zip_text(&mut archive, "logs/app-2026-06-01.jsonl");
        assert!(text.contains("[REDACTED_KEY]"));
        assert!(text.contains('\u{FFFD}'));
        assert!(!text.contains("sk-proj-123456789012"));
    }

    #[test]
    fn build_zip_archive_stores_incompressible_and_deflates_compressible() {
        let now = utc(2026, 1, 2, 3, 4, 5);
        let bytes = build_zip_archive(
            &[
                ZipEntryInput {
                    name: "empty.bin".to_owned(),
                    data: Vec::new(),
                },
                ZipEntryInput {
                    name: "tiny.txt".to_owned(),
                    data: b"xyz".to_vec(),
                },
                ZipEntryInput {
                    name: "zeros.bin".to_owned(),
                    data: vec![b'a'; 8_000],
                },
            ],
            now,
        )
        .unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(
            archive.by_name("empty.bin").unwrap().compression(),
            zip::CompressionMethod::Stored
        );
        assert_eq!(
            archive.by_name("tiny.txt").unwrap().compression(),
            zip::CompressionMethod::Stored
        );
        assert_eq!(
            archive.by_name("zeros.bin").unwrap().compression(),
            zip::CompressionMethod::Deflated
        );
        let mut text = String::new();
        archive
            .by_name("tiny.txt")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "xyz");
    }

    #[test]
    #[cfg(unix)]
    fn try_prune_logs_propagates_permission_denied_and_ignores_not_found() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let logger = AppLogger::with_retention(dir.path(), 1);
        let stale = dir.path().join("app-2000-01-01.jsonl");
        fs::write(&stale, b"old").unwrap();
        let now = utc(2026, 11, 24, 0, 0, 0);

        struct Restore(std::path::PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
                REMOVE_LOG_HOOK.with(|hook| hook.set(None));
            }
        }
        let _restore = Restore(dir.path().to_path_buf());

        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
        assert_eq!(logger.prune_logs(now), 0);
        match logger.try_prune_logs(now) {
            Err(DiagnosticsError::Io(error)) => {
                assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            }
            other => panic!("expected permission denied, got {other:?}"),
        }
        assert!(stale.exists());
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();

        fn missing(_: &Path) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::NotFound, "already gone"))
        }
        REMOVE_LOG_HOOK.with(|hook| hook.set(Some(missing)));
        assert_eq!(logger.try_prune_logs(now).unwrap(), 0);
        assert!(stale.exists());
    }

    #[test]
    fn redact_plain_text_handles_unicode_case_folded_cookie() {
        let input = "Coo\u{212a}ie: session=secret_token_123";
        assert_eq!(redact_sensitive_text(input), "Coo\u{212a}ie: [REDACTED]");
    }

    #[test]
    fn ascii_fast_paths_match_regex_on_adversarial_inputs() {
        let cases = [
            "Authorization: Bearer tok_1234567890",
            "authorization: Basic dXNlcjpwYXNz",
            "Proxy-Authorization: Bearer abc.def_ghi-jkl~+/==",
            "x-api-key: secret_val",
            "_x-api-key: keep_me",
            "foo-x-api-key: secret_val",
            "foo_api_key=\"escaped \\\"quote\\\" value\" ok=1",
            "foo__token: keep_me",
            "foo--token: secret_val",
            "monkey: keep_me",
            "mytoken: keep_me",
            "accesstoken=abc123",
            "session_token='single quoted' & next=2",
            "unclosed token=\"abc",
            "Authorization: Bearer ",
            "GET https://api.example.com/v1?api_key=secret#frag&token=t2",
            "GET https://api.example.com/v1?foo--api_key=secret#frag",
            "Bearer tok1 and bearer\ttok2== and notBearer tok3",
            "\"api_key\" : \"secret_json_style\"",
            "client-secret=abc; private_key=def, secretkey=ghi",
        ];
        for case in cases {
            let re_bearer = BEARER_RE.replace_all(case, "Bearer [REDACTED]");
            assert_eq!(
                redact_bearer_ascii(case).as_ref(),
                re_bearer.as_ref(),
                "bearer mismatch on {case:?}"
            );
            let re_header = HEADER_RE.replace_all(case, "${1}${2}[REDACTED]");
            assert_eq!(
                redact_header_ascii(case).as_ref(),
                re_header.as_ref(),
                "header mismatch on {case:?}"
            );
        }
    }

    #[test]
    fn fuzz_and_adversarial_redaction_parity() {
        fn redact_plain_ref(input: &str) -> String {
            let a = AUTH_SCHEME_RE.replace_all(input, "${1}[REDACTED]");
            let b = BEARER_RE.replace_all(&a, "Bearer [REDACTED]");
            let c = KEY_RE.replace_all(&b, "[REDACTED_KEY]");
            let d = HEADER_RE.replace_all(&c, "${1}${2}[REDACTED]");
            let mut e = String::new();
            let mut copied = 0;
            for cap in QUERY_RE.captures_iter(&d) {
                let p = cap.get(0).expect("query match");
                if p.start() < copied {
                    continue;
                }
                let key = decode_query_key(&cap[1]);
                if sensitive_key(&key)
                    || [
                        "code",
                        "signature",
                        "sig",
                        "x-amz-signature",
                        "x-amz-credential",
                        "x-amz-security-token",
                    ]
                    .iter()
                    .any(|cand| key.eq_ignore_ascii_case(cand))
                {
                    let val = &d[p.end()..];
                    let len = val
                        .find(|ch: char| {
                            ch.is_whitespace() || matches!(ch, '&' | '#' | '"' | '\'' | '<' | '>')
                        })
                        .unwrap_or(val.len());
                    if len > 0 {
                        e.push_str(&d[copied..p.end()]);
                        e.push_str(REDACTED);
                        copied = p.end() + len;
                    }
                }
            }
            e.push_str(&d[copied..]);
            let f = URL_CREDENTIALS_RE.replace_all(&e, "${1}[REDACTED]@");
            let g = COOKIE_RE.replace_all(&f, "${1}[REDACTED]");
            VAULT_RE.replace_all(&g, REDACTED).into_owned()
        }

        let targeted = [
            "https://example.com/?caf\u{00e9}=1",
            "https://example.com/?\u{65e5}\u{672c}\u{8a9e}=abc&token=secret",
            "https://example.com/?a\u{00a0}token=secret",
            "Authorization: Dige\u{017f}t username=foo, realm=bar",
            "Proxy-Authorization: Dige\u{017f}t realm=x",
            "?x\x0btoken=secret",
            "?x\x0bcode=secret",
            "?x\x0bsig=secret",
            "api_key=\"a\\\nb\" ok=1",
            "api_key='a\\\nb' ok=1",
            "api_key=\"a\nb\" ok=1",
            "token=\"a\\\\\" ok=1",
            "token=\"a\\\"b\" ok=1",
            "token=\"\" ok=1",
            "?token=Basic #frag",
            "?token=Basic#frag",
            "?token=#secret",
            "?token=  secret",
            "?foo--bar_token=secret#frag",
            "?foo__bar_token=secret#frag",
            "?a_x-api-key=secret#frag",
            "?a-x-api-key=secret#frag",
            "?_x-api-key=secret#frag",
            "?a_proxyauthorization=secret#frag",
            "?a_proxy_authorization=secret#frag",
            "Bearer\x0btok123",
            "token\x0b=\x0bsecret",
            "token=\"a\"password=secret",
            "token: \"unclosed=api_key=secret",
            "token:=secret",
            "token==secret",
            "?code=[REDACTED]&sig=abc",
            "sk-123456789012",
            "AIza0123456789abcdef",
            "https://user:pass@host/path",
            "v1:safe:abc+def/ghi==",
            "v2:aes:a:b:c",
        ];
        let mut failures = Vec::new();
        for case in targeted {
            let expected = redact_plain_ref(case);
            let actual = std::panic::catch_unwind(|| redact_plain_text(case));
            match actual {
                Err(_) => failures.push(format!("PANIC on {case:?}")),
                Ok(act) if act != expected => {
                    failures.push(format!(
                        "MISMATCH on {case:?}:\n  expected: {expected:?}\n  actual:   {act:?}"
                    ));
                }
                Ok(_) => {}
            }
        }
        // Deterministic pseudo-random fuzzing over ASCII + Unicode adversarial tokens
        let tokens: &[&str] = &[
            "a",
            "x",
            "0",
            "-",
            "_",
            "--",
            "__",
            ":",
            "=",
            "?",
            "&",
            "#",
            "\"",
            "'",
            "\\",
            "\n",
            "\r",
            "\t",
            "\x0b",
            "\x0c",
            " ",
            ",",
            ";",
            "@",
            "/",
            "{",
            "[",
            "]",
            "}",
            "Bearer",
            "bearer",
            "Basic",
            "Digest",
            "Dige\u{017f}t",
            "OAuth",
            "token",
            "api_key",
            "api-key",
            "x-api-key",
            "authorization",
            "proxy",
            "password",
            "code",
            "sig",
            "cookie",
            "Coo\u{212a}ie",
            "sk-123456789012",
            "AIza0123456789abcdef",
            "v1:safe:abc",
            "[REDACTED]",
            "secret",
            "caf\u{00e9}",
            "%20",
            "://",
        ];
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next_u64 = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..4_000 {
            let len = (next_u64() % 10 + 1) as usize;
            let mut s = String::new();
            for _ in 0..len {
                let tok = tokens[(next_u64() as usize) % tokens.len()];
                s.push_str(tok);
            }
            let expected = redact_plain_ref(&s);
            let actual = std::panic::catch_unwind(|| redact_plain_text(&s));
            match actual {
                Err(_) => {
                    failures.push(format!("FUZZ PANIC on {s:?}"));
                    if failures.len() >= 20 {
                        break;
                    }
                }
                Ok(act) if act != expected => {
                    failures.push(format!(
                        "FUZZ MISMATCH on {s:?}:\n  expected: {expected:?}\n  actual:   {act:?}"
                    ));
                    if failures.len() >= 20 {
                        break;
                    }
                }
                Ok(_) => {}
            }
        }
        // Pure-ASCII fuzzing (exercises ASCII fast paths without non-ASCII panic short-circuiting)
        let ascii_tokens: &[&str] = &[
            "a",
            "x",
            "0",
            "-",
            "_",
            "--",
            "__",
            ":",
            "=",
            "?",
            "&",
            "#",
            "\"",
            "'",
            "\\",
            "\n",
            "\r",
            "\t",
            "\x0b",
            "\x0c",
            " ",
            ",",
            ";",
            "@",
            "/",
            "{",
            "[",
            "]",
            "}",
            "Bearer",
            "bearer",
            "Basic",
            "Digest",
            "OAuth",
            "token",
            "api_key",
            "api-key",
            "x-api-key",
            "authorization",
            "proxy",
            "password",
            "code",
            "sig",
            "cookie",
            "sk-123456789012",
            "AIza0123456789abcdef",
            "v1:safe:abc",
            "[REDACTED]",
            "secret",
            "%20",
            "://",
            "key",
            "client",
            "access",
        ];
        for _ in 0..10_000 {
            let len = (next_u64() % 12 + 1) as usize;
            let mut s = String::new();
            for _ in 0..len {
                let tok = ascii_tokens[(next_u64() as usize) % ascii_tokens.len()];
                s.push_str(tok);
            }
            let expected = redact_plain_ref(&s);
            let actual = redact_plain_text(&s);
            if actual != expected {
                failures.push(format!(
                    "ASCII FUZZ MISMATCH on {s:?}:\n  expected: {expected:?}\n  actual:   {actual:?}"
                ));
                if failures.len() >= 30 {
                    break;
                }
            }
            // Also check redact_log_lines parity on multi-line ASCII input
            let expected_lines: String = s
                .split_inclusive('\n')
                .map(|line| {
                    let content = line.trim_end_matches(['\r', '\n']);
                    format!(
                        "{}{}",
                        if matches!(content.trim_start().as_bytes().first(), Some(b'{' | b'['))
                            && serde_json::from_str::<Value>(content).is_ok()
                        {
                            let mut v: Value = serde_json::from_str(content).unwrap();
                            redact_value(&mut v);
                            v.to_string()
                        } else {
                            redact_plain_ref(content)
                        },
                        &line[content.len()..]
                    )
                })
                .collect();
            let actual_lines = redact_log_lines(&s);
            if actual_lines != expected_lines {
                failures.push(format!(
                    "LOG_LINES MISMATCH on {s:?}:\n  expected: {expected_lines:?}\n  actual:   {actual_lines:?}"
                ));
                if failures.len() >= 30 {
                    break;
                }
            }
        }
        assert!(
            failures.is_empty(),
            "Found {} redaction parity failures:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    #[ignore = "benchmark: measures log line redaction throughput vs unguarded regex cascade"]
    fn bench_redact_log_lines_10k() {
        use std::time::Instant;
        fn redact_plain_unguarded(input: &str) -> String {
            let a = AUTH_SCHEME_RE.replace_all(input, "${1}[REDACTED]");
            let b = BEARER_RE.replace_all(&a, "Bearer [REDACTED]");
            let c = KEY_RE.replace_all(&b, "[REDACTED_KEY]");
            let d = HEADER_RE.replace_all(&c, "${1}${2}[REDACTED]");
            let mut e = String::new();
            let mut copied = 0;
            for cap in QUERY_RE.captures_iter(&d) {
                let p = cap.get(0).expect("query match");
                if p.start() < copied {
                    continue;
                }
                let key = decode_query_key(&cap[1]);
                if sensitive_key(&key)
                    || [
                        "code",
                        "signature",
                        "sig",
                        "x-amz-signature",
                        "x-amz-credential",
                        "x-amz-security-token",
                    ]
                    .iter()
                    .any(|cand| key.eq_ignore_ascii_case(cand))
                {
                    let val = &d[p.end()..];
                    let len = val
                        .find(|ch: char| {
                            ch.is_whitespace() || matches!(ch, '&' | '#' | '"' | '\'' | '<' | '>')
                        })
                        .unwrap_or(val.len());
                    if len > 0 {
                        e.push_str(&d[copied..p.end()]);
                        e.push_str(REDACTED);
                        copied = p.end() + len;
                    }
                }
            }
            e.push_str(&d[copied..]);
            let f = URL_CREDENTIALS_RE.replace_all(&e, "${1}[REDACTED]@");
            let g = COOKIE_RE.replace_all(&f, "${1}[REDACTED]");
            VAULT_RE.replace_all(&g, REDACTED).into_owned()
        }

        let lines: Vec<String> = (0..10_000)
            .map(|i| match i % 20 {
                0 => format!("GET https://api.example.com/v1?api_key=secret_{i}&ok=1"),
                1 => format!("Authorization: Bearer tok_{i}_abcdefghijkl"),
                2 => format!("Track {i}: loaded /music/Artist/Album/track_{i:04}.flac in 1.2ms"),
                _ => format!("Playback frame {i} rendered cleanly at 48000Hz stereo"),
            })
            .collect();
        let corpus = lines.join("\n");
        let t0 = Instant::now();
        let expected: String = lines
            .iter()
            .map(|l| redact_plain_unguarded(l))
            .collect::<Vec<_>>()
            .join("\n");
        let ref_us = t0.elapsed().as_micros();

        let t1 = Instant::now();
        let out = redact_log_lines(&corpus);
        let fast_us = t1.elapsed().as_micros();
        assert_eq!(out, expected);
        println!(
            "\n=== RV-SECRETS REDACT BENCHMARK ===\n\
             redact_10k_lines_ref_us={ref_us} fast_us={fast_us} speedup={:.2}x",
            ref_us as f64 / fast_us.max(1) as f64
        );
    }

    #[cfg(unix)]
    #[test]
    fn open_log_file_rejects_symlinks_with_nofollow_flags() {
        assert_ne!(unix_nofollow_nonblock_flags(), 0);
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        fs::write(&target, "sensitive").unwrap();
        let link = dir.path().join("app-2026-12-13.jsonl");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert!(open_log_file(&link, true).is_err());
        assert!(open_log_file(&link, false).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "sensitive");
    }
}
