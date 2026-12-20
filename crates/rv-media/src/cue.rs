//! CUE sheet decode, parse, safe path resolution, and lossless text rewrite.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use encoding_rs::{BIG5, GB18030, SHIFT_JIS};
use rv_core::is_ecmascript_whitespace;
use rv_db::NewTrack;
use rv_taglib::{TaglibErrorKind, TaglibExecutor, TaglibPriority};

use crate::probe::probe_audio_file;
use crate::support::{
    canonicalize, ordinary_path, path_to_string, positive_i32, read_regular_file,
    require_regular_file, year_in_text,
};

pub use crate::flac_cuesheet::{
    FlacBinaryCueSheet, FlacBinaryCueTrack, read_flac_binary_cuesheet,
    synthesize_cue_text_from_flac_block5,
};

fn is_windows_drive_prefix(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

fn split_ascii_digits_and_ws(s: &str) -> Option<(&str, &str)> {
    let digits_end = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits_end == 0 {
        return None;
    }
    let after = &s[digits_end..];
    let rest = after.trim_start_matches(is_ecmascript_whitespace);
    (rest.len() < after.len() && !rest.is_empty()).then_some((&s[..digits_end], rest))
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CueErrorCode {
    PathEscape,
    Io,
    InvalidEncoding,
    Parse,
    InvalidPatch,
    Probe,
}

impl CueErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PathEscape => "path-escape",
            Self::Io => "io",
            Self::InvalidEncoding => "invalid-encoding",
            Self::Parse => "parse",
            Self::InvalidPatch => "invalid-patch",
            Self::Probe => "probe",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct CueError {
    pub code: CueErrorCode,
    pub message: String,
}

impl CueError {
    pub fn new(code: CueErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CueFieldPatch {
    Keep,
    Set(String),
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CueTrackPatch {
    pub title: Option<CueFieldPatch>,
    pub artist: Option<CueFieldPatch>,
    pub album: Option<CueFieldPatch>,
    pub album_artist: Option<CueFieldPatch>,
    pub genre: Option<CueFieldPatch>,
    pub year: Option<CueFieldPatch>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueTrack {
    pub track_no: i64,
    pub backing_path: String,
    pub backing_size: i64,
    pub backing_mtime: i64,
    pub container: String,
    pub codec: String,
    pub duration_ms: i64,
    pub bitrate: Option<i64>,
    pub sample_rate: Option<i64>,
    pub channels: Option<i64>,
    pub bit_depth: Option<i64>,
    pub has_cover: bool,
    pub cover_hash: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub track_performer: Option<String>,
    pub isrc: Option<String>,
    pub start_ms: i64,
    pub end_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueSheet {
    pub cue_path: String,
    pub encoding: String,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub date: Option<String>,
    pub year: Option<i64>,
    pub comment: Option<String>,
    pub tracks: Vec<CueTrack>,
    pub backing_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedCueText {
    pub text: String,
    pub encoding: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedCueAudioMeta {
    pub duration_ms: i64,
    pub container: String,
    pub codec: String,
    pub bitrate: Option<i64>,
    pub sample_rate: Option<i64>,
    pub channels: Option<i64>,
    pub bit_depth: Option<i64>,
    pub has_cover: bool,
    pub cover_hash: Option<String>,
}

pub fn is_embedded_cue_row(path: &str, cue_path: Option<&str>) -> bool {
    cue_path == Some(path)
}

#[derive(Debug, Clone)]
struct ParsedRawTrack {
    track_no: i64,
    backing_rel_path: String,
    title: Option<String>,
    track_performer: Option<String>,
    isrc: Option<String>,
    index01_ms: Option<i64>,
}

#[derive(Debug, Clone)]
pub(crate) struct CachedBackingAudio {
    pub size: i64,
    pub mtime: i64,
    pub duration_ms: i64,
    pub container: String,
    pub codec: String,
    pub bitrate: Option<i64>,
    pub sample_rate: Option<i64>,
    pub channels: Option<i64>,
    pub bit_depth: Option<i64>,
    pub has_cover: bool,
    pub cover_hash: Option<String>,
}

struct BackingMeta {
    path: String,
    size: i64,
    mtime: i64,
    duration_ms: i64,
    container: String,
    codec: String,
    bitrate: Option<i64>,
    sample_rate: Option<i64>,
    channels: Option<i64>,
    bit_depth: Option<i64>,
    has_cover: bool,
    cover_hash: Option<String>,
}

struct ScoredText {
    text: String,
    encoding: &'static str,
    score: i64,
}

#[derive(Debug, Clone)]
struct RawCueLine {
    body: String,
    eol: String,
}

struct CueInsertion {
    index: usize,
    body: String,
}

pub fn decode_cue_buffer(bytes: &[u8]) -> Result<DecodedCueText, CueError> {
    let has_utf8_bom = bytes.len() >= 3 && bytes[0] == 0xef && bytes[1] == 0xbb && bytes[2] == 0xbf;
    if let Ok(text) = std::str::from_utf8(bytes) {
        let text = if has_utf8_bom {
            let decoded = &text[3..];
            format!(
                "\u{feff}{}",
                decoded.strip_prefix('\u{feff}').unwrap_or(decoded)
            )
        } else {
            text.to_owned()
        };
        return Ok(DecodedCueText {
            text,
            encoding: "utf-8".to_owned(),
        });
    }

    let mut best: Option<ScoredText> = None;
    for (encoding, label) in [
        (GB18030, "gb18030"),
        (SHIFT_JIS, "shift_jis"),
        (BIG5, "big5"),
    ] {
        let Some(decoded) = encoding.decode_without_bom_handling_and_without_replacement(bytes)
        else {
            continue;
        };
        let score = score_decoded_cjk_text(&decoded, label);
        if score == i64::MIN {
            continue;
        }
        if best.as_ref().is_none_or(|current| score > current.score) {
            best = Some(ScoredText {
                text: decoded.into_owned(),
                encoding: label,
                score,
            });
        }
    }
    best.map(|winner| DecodedCueText {
        text: winner.text,
        encoding: winner.encoding.to_owned(),
    })
    .ok_or_else(|| {
        CueError::new(
            CueErrorCode::InvalidEncoding,
            "CUE file could not be decoded as UTF-8, GB18030, Shift-JIS, or Big5",
        )
    })
}

pub fn parse_cue_timestamp_ms(mmssff: &str) -> Result<i64, CueError> {
    let parts: Vec<&str> = mmssff
        .trim_matches(is_ecmascript_whitespace)
        .split(':')
        .collect();
    if parts.len() != 3 {
        return Err(CueError::new(
            CueErrorCode::Parse,
            format!("Invalid CUE timestamp: {mmssff}"),
        ));
    }
    let mins = parse_decimal_int(parts[0]);
    let secs = parse_decimal_int(parts[1]);
    let frames = parse_decimal_int(parts[2]);
    if mins < 0 || !(0..60).contains(&secs) || !(0..75).contains(&frames) {
        return Err(CueError::new(
            CueErrorCode::Parse,
            format!("Out-of-range CUE timestamp: {mmssff}"),
        ));
    }
    let frame_ms = ((frames as f64) * 1000.0 / 75.0).round() as i64;
    mins.checked_mul(60_000)
        .and_then(|minutes| minutes.checked_add(secs * 1000 + frame_ms))
        .ok_or_else(|| {
            CueError::new(
                CueErrorCode::Parse,
                format!("Out-of-range CUE timestamp: {mmssff}"),
            )
        })
}

pub fn validate_cue_file_path(cue_path: &Path) -> Result<PathBuf, CueError> {
    match canonicalize(cue_path) {
        Ok(canonical) => match fs::symlink_metadata(&canonical) {
            Ok(meta) if meta.is_file() => Ok(canonical),
            Ok(_) => Err(CueError::new(
                CueErrorCode::Io,
                format!(
                    "CUE path is not a regular file: {}",
                    path_to_string(cue_path)
                ),
            )),
            Err(error) => Err(access_error(cue_path, &error)),
        },
        Err(error) => Err(access_error(cue_path, &error)),
    }
}

pub fn resolve_safe_backing_path(
    cue_dir_canonical: &Path,
    raw_file_ref: &str,
) -> Result<PathBuf, CueError> {
    let cleaned = raw_file_ref.trim_matches(is_ecmascript_whitespace);
    if cleaned.is_empty() {
        return Err(CueError::new(
            CueErrorCode::PathEscape,
            "Empty CUE FILE reference",
        ));
    }
    if cleaned.starts_with('/') || is_windows_drive_prefix(cleaned) || cleaned.contains('\\') {
        return Err(CueError::new(
            CueErrorCode::PathEscape,
            format!("Disallowed absolute or Windows-style CUE FILE path: {raw_file_ref}"),
        ));
    }
    if cleaned
        .split('/')
        .any(|segment| segment.is_empty() || segment == "..")
    {
        return Err(CueError::new(
            CueErrorCode::PathEscape,
            format!("Disallowed traversal segment in CUE FILE path: {raw_file_ref}"),
        ));
    }
    let cue_dir = ordinary_path(cue_dir_canonical.to_owned());
    let candidate = cue_dir.join(cleaned);
    if !cue_path_is_inside(&cue_dir, &candidate) {
        return Err(CueError::new(
            CueErrorCode::PathEscape,
            format!("CUE FILE escapes sheet directory: {raw_file_ref}"),
        ));
    }
    let canonical_backing = canonicalize(&candidate).map_err(|error| {
        CueError::new(
            CueErrorCode::Io,
            format!(
                "Backing audio file does not exist ({}): {error}",
                path_to_string(&candidate)
            ),
        )
    })?;
    if !cue_path_is_inside(&cue_dir, &canonical_backing) {
        return Err(CueError::new(
            CueErrorCode::PathEscape,
            format!("Backing audio symlink escapes CUE directory: {raw_file_ref}"),
        ));
    }
    Ok(canonical_backing)
}

fn cue_path_is_inside(directory: &Path, path: &Path) -> bool {
    path.strip_prefix(directory).is_ok_and(|relative| {
        !relative.as_os_str().is_empty() && !relative.to_string_lossy().starts_with("..")
    })
}

pub async fn parse_cue_sheet(cue_path: &Path) -> Result<CueSheet, CueError> {
    parse_cue_sheet_with_taglib(cue_path, crate::taglib_exec::default_taglib_executor()).await
}

pub(crate) async fn parse_cue_sheet_with_taglib(
    cue_path: &Path,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<CueSheet, CueError> {
    parse_cue_sheet_with_cache(cue_path, None, taglib).await
}

pub(crate) async fn parse_cue_sheet_with_cache(
    cue_path: &Path,
    cached_backing: Option<&HashMap<String, CachedBackingAudio>>,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<CueSheet, CueError> {
    let cue_path_owned = cue_path.to_path_buf();
    let (canonical_cue, raw_bytes) = tokio::task::spawn_blocking(move || {
        let canonical_cue = validate_cue_file_path(&cue_path_owned)?;
        let raw_bytes = read_regular_file(&canonical_cue)
            .map_err(|error| access_error(&canonical_cue, &error))?;
        Ok::<_, CueError>((canonical_cue, raw_bytes))
    })
    .await
    .map_err(|error| {
        CueError::new(CueErrorCode::Io, format!("CUE read worker failed: {error}"))
    })??;
    // The parent of a canonical path is already canonical; no second realpath is needed.
    let cue_dir = canonical_cue
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let decoded = decode_cue_buffer(&raw_bytes)?;
    let cue_label = path_to_string(&canonical_cue);
    let parsed = parse_cue_text_body(&decoded.text, &cue_label, true)?;

    let mut distinct_refs = Vec::new();
    let mut seen_refs: HashSet<&str> = HashSet::new();
    for raw_track in &parsed.raw_tracks {
        if seen_refs.insert(raw_track.backing_rel_path.as_str()) {
            distinct_refs.push(raw_track.backing_rel_path.clone());
        }
    }
    drop(seen_refs);

    // Every TRACK under one FILE shares its reference: resolve (canonicalize) and stat each
    // distinct reference once on the blocking pool instead of stalling a Tokio worker.
    let resolved_backing = tokio::task::spawn_blocking(move || {
        let mut out = Vec::with_capacity(distinct_refs.len());
        for rel in distinct_refs {
            let resolved = resolve_safe_backing_path(&cue_dir, &rel)?;
            let stat = fs::symlink_metadata(&resolved)
                .and_then(require_regular_file)
                .map_err(|error| {
                    CueError::new(
                        CueErrorCode::Io,
                        format!(
                            "Cannot stat CUE backing file ({}): {error}",
                            path_to_string(&resolved)
                        ),
                    )
                })?;
            let size = i64::try_from(stat.len()).unwrap_or(i64::MAX);
            let mtime = crate::support::mtime_unix_secs(&stat);
            out.push((rel, resolved, size, mtime));
        }
        Ok::<_, CueError>(out)
    })
    .await
    .map_err(|error| {
        CueError::new(
            CueErrorCode::Io,
            format!("CUE backing resolve worker failed: {error}"),
        )
    })??;

    let mut meta_cache: HashMap<String, BackingMeta> = HashMap::new();
    let mut ordered_backing_paths = Vec::new();
    let mut resolved_refs: HashMap<String, String> = HashMap::with_capacity(resolved_backing.len());
    for (rel, resolved, size, mtime) in resolved_backing {
        let key = path_to_string(&resolved);
        if !meta_cache.contains_key(&key) {
            let meta = read_backing_audio_meta(
                &resolved,
                size,
                mtime,
                cached_backing,
                Arc::clone(&taglib),
            )
            .await?;
            meta_cache.insert(key.clone(), meta);
            ordered_backing_paths.push(key.clone());
        }
        resolved_refs.insert(rel, key);
    }
    let mut track_backing_keys = Vec::with_capacity(parsed.raw_tracks.len());
    for raw_track in &parsed.raw_tracks {
        if let Some(key) = resolved_refs.get(&raw_track.backing_rel_path) {
            track_backing_keys.push(key.clone());
        }
    }
    drop(resolved_refs);

    let mut tracks_by_file: HashMap<String, Vec<ParsedRawTrack>> = HashMap::new();
    for (raw_track, key) in parsed.raw_tracks.into_iter().zip(track_backing_keys) {
        tracks_by_file.entry(key).or_default().push(raw_track);
    }

    let mut finalized = Vec::new();
    for backing_path in &ordered_backing_paths {
        let Some(meta) = meta_cache.get(backing_path) else {
            continue;
        };
        let Some(group) = tracks_by_file.remove(backing_path) else {
            continue;
        };
        finalize_tracks_for_backing(group, meta, parsed.album_artist.as_deref(), &mut finalized);
    }
    finalized.sort_by_key(|track| track.track_no);

    Ok(CueSheet {
        cue_path: cue_label,
        encoding: decoded.encoding,
        album: parsed.album,
        album_artist: parsed.album_artist,
        genre: parsed.genre,
        date: parsed.date.clone(),
        year: parsed.date.as_deref().and_then(year_in_text),
        comment: parsed.comment,
        tracks: finalized,
        backing_paths: ordered_backing_paths,
    })
}

/// Parses an embedded `CUESHEET` text block against the single parent audio file's metadata.
pub fn parse_embedded_cue_sheet(
    audio_path: &Path,
    audio_size: i64,
    audio_mtime: i64,
    audio_meta: &EmbeddedCueAudioMeta,
    cue_text: &str,
) -> Result<CueSheet, CueError> {
    let path_str = path_to_string(audio_path);
    let parsed = parse_cue_text_body(cue_text, &path_str, false)?;
    let meta = BackingMeta {
        path: path_str.clone(),
        size: audio_size,
        mtime: audio_mtime,
        duration_ms: audio_meta.duration_ms.max(0),
        container: audio_meta.container.clone(),
        codec: audio_meta.codec.clone(),
        bitrate: audio_meta.bitrate,
        sample_rate: audio_meta.sample_rate,
        channels: audio_meta.channels,
        bit_depth: audio_meta.bit_depth,
        has_cover: audio_meta.has_cover,
        cover_hash: audio_meta.cover_hash.clone(),
    };
    let mut finalized = Vec::with_capacity(parsed.raw_tracks.len());
    finalize_tracks_for_backing(
        parsed.raw_tracks,
        &meta,
        parsed.album_artist.as_deref(),
        &mut finalized,
    );
    finalized.sort_by_key(|track| track.track_no);

    Ok(CueSheet {
        cue_path: path_str.clone(),
        encoding: "utf-8".to_owned(),
        album: parsed.album,
        album_artist: parsed.album_artist,
        genre: parsed.genre,
        date: parsed.date.clone(),
        year: parsed.date.as_deref().and_then(year_in_text),
        comment: parsed.comment,
        tracks: finalized,
        backing_paths: vec![path_str],
    })
}

struct ParsedCueBody {
    album: Option<String>,
    album_artist: Option<String>,
    genre: Option<String>,
    date: Option<String>,
    comment: Option<String>,
    raw_tracks: Vec<ParsedRawTrack>,
}

fn parse_cue_text_body(
    raw_text: &str,
    cue_label: &str,
    require_file_before_track: bool,
) -> Result<ParsedCueBody, CueError> {
    let body = raw_text.strip_prefix('\u{feff}').unwrap_or(raw_text);
    let (mut album, mut album_artist, mut genre, mut date, mut comment) =
        (None, None, None, None, None);
    let mut current_file_ref: Option<String> = None;
    let mut current_track: Option<ParsedRawTrack> = None;
    let mut raw_tracks = Vec::new();

    for line in body.split('\n').map(|s| s.strip_suffix('\r').unwrap_or(s)) {
        let Some((keyword, rest)) =
            parse_keywords_and_rest(line.trim_matches(is_ecmascript_whitespace))
        else {
            continue;
        };
        if keyword == "FILE" {
            raw_tracks.extend(current_track.take());
            current_file_ref = Some(parse_file_directive(rest)?);
            continue;
        }
        if keyword == "TRACK" {
            let file_ref = match current_file_ref.clone() {
                Some(file_ref) => file_ref,
                None if !require_file_before_track => String::new(),
                None => {
                    return Err(CueError::new(
                        CueErrorCode::Parse,
                        "TRACK encountered before FILE directive in CUE sheet",
                    ));
                }
            };
            raw_tracks.extend(current_track.take());
            let Some((num_s, mode_s)) =
                split_ascii_digits_and_ws(rest.trim_matches(is_ecmascript_whitespace))
                    .filter(|(_, m)| m.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'/'))
            else {
                return Err(CueError::new(
                    CueErrorCode::Parse,
                    format!(
                        "Malformed TRACK line: {}",
                        line.trim_matches(is_ecmascript_whitespace)
                    ),
                ));
            };
            let track_no = parse_decimal_int(num_s);
            if !mode_s.eq_ignore_ascii_case("AUDIO") || track_no <= 0 {
                current_track = None;
                continue;
            }
            current_track = Some(ParsedRawTrack {
                track_no,
                backing_rel_path: file_ref,
                title: None,
                track_performer: None,
                isrc: None,
                index01_ms: None,
            });
            continue;
        }
        if let Some(track) = current_track.as_mut() {
            match keyword.as_str() {
                "TITLE" => track.title = Some(unquote_cue_token(rest)),
                "PERFORMER" => track.track_performer = Some(unquote_cue_token(rest)),
                "ISRC" => track.isrc = Some(unquote_cue_token(rest)),
                "INDEX" => {
                    let Some((idx_s, ts_s)) =
                        split_ascii_digits_and_ws(rest.trim_matches(is_ecmascript_whitespace))
                            .filter(|(_, ts)| !ts.chars().any(is_ecmascript_whitespace))
                    else {
                        return Err(CueError::new(
                            CueErrorCode::Parse,
                            format!(
                                "Malformed INDEX line: {}",
                                line.trim_matches(is_ecmascript_whitespace)
                            ),
                        ));
                    };
                    if parse_decimal_int(idx_s) == 1 {
                        track.index01_ms = Some(parse_cue_timestamp_ms(ts_s)?);
                    }
                }
                _ => {}
            }
        } else {
            match keyword.as_str() {
                "TITLE" => album = Some(unquote_cue_token(rest)),
                "PERFORMER" => album_artist = Some(unquote_cue_token(rest)),
                "REM" => {
                    if let Some((rem_key, rem_rest)) =
                        parse_keywords_and_rest(rest.trim_matches(is_ecmascript_whitespace))
                    {
                        match rem_key.as_str() {
                            "GENRE" => genre = Some(unquote_cue_token(rem_rest)),
                            "DATE" => date = Some(unquote_cue_token(rem_rest)),
                            "COMMENT" => comment = Some(unquote_cue_token(rem_rest)),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(track) = current_track {
        raw_tracks.push(track);
    }
    if raw_tracks.is_empty() {
        return Err(CueError::new(
            CueErrorCode::Parse,
            format!("CUE sheet contains no AUDIO tracks: {cue_label}"),
        ));
    }
    for raw_track in &raw_tracks {
        if raw_track.index01_ms.is_none() {
            return Err(CueError::new(
                CueErrorCode::Parse,
                format!("Track {} is missing INDEX 01", raw_track.track_no),
            ));
        }
    }

    Ok(ParsedCueBody {
        album,
        album_artist,
        genre,
        date,
        comment,
        raw_tracks,
    })
}

fn finalize_tracks_for_backing(
    group: Vec<ParsedRawTrack>,
    meta: &BackingMeta,
    album_artist: Option<&str>,
    finalized: &mut Vec<CueTrack>,
) {
    let next_starts = group
        .iter()
        .skip(1)
        .map(|next| next.index01_ms)
        .chain([None])
        .collect::<Vec<_>>();
    for (current, next_start) in group.into_iter().zip(next_starts) {
        let Some(index01) = current.index01_ms else {
            continue;
        };
        let start_ms = index01.min(meta.duration_ms);
        let raw_end = next_start.unwrap_or(meta.duration_ms);
        let end_ms = start_ms.max(raw_end.min(meta.duration_ms));
        finalized.push(CueTrack {
            track_no: current.track_no,
            backing_path: meta.path.clone(),
            backing_size: meta.size,
            backing_mtime: meta.mtime,
            container: meta.container.clone(),
            codec: meta.codec.clone(),
            duration_ms: (end_ms - start_ms).max(0),
            bitrate: meta.bitrate,
            sample_rate: meta.sample_rate,
            channels: meta.channels,
            bit_depth: meta.bit_depth,
            has_cover: meta.has_cover,
            cover_hash: meta.cover_hash.clone(),
            artist: current
                .track_performer
                .clone()
                .or_else(|| album_artist.map(str::to_owned)),
            title: current.title,
            track_performer: current.track_performer,
            isrc: current.isrc,
            start_ms,
            end_ms,
        });
    }
}

pub fn cue_sheet_to_new_tracks(sheet: &CueSheet) -> Vec<NewTrack> {
    let track_total = i64::try_from(sheet.tracks.len()).unwrap_or(i64::MAX);
    sheet
        .tracks
        .iter()
        .map(|track| {
            let mut props: BTreeMap<String, Vec<String>> = BTreeMap::new();
            push_prop(&mut props, "TITLE", track.title.as_deref());
            push_prop(&mut props, "ARTIST", track.artist.as_deref());
            push_prop(&mut props, "ALBUM", sheet.album.as_deref());
            push_prop(&mut props, "ALBUMARTIST", sheet.album_artist.as_deref());
            push_prop(&mut props, "GENRE", sheet.genre.as_deref());
            push_prop(&mut props, "DATE", sheet.date.as_deref());
            push_prop(&mut props, "COMMENT", sheet.comment.as_deref());
            props.insert("TRACKNUMBER".to_owned(), vec![track.track_no.to_string()]);
            props.insert("TRACKTOTAL".to_owned(), vec![track_total.to_string()]);
            if let Some(isrc) = &track.isrc {
                props.insert("ISRC".to_owned(), vec![isrc.clone()]);
            }
            NewTrack {
                path: track.backing_path.clone(),
                track_key: format!("cue:{}#{}", sheet.cue_path, track.track_no),
                cue_path: Some(sheet.cue_path.clone()),
                cue_track_no: Some(track.track_no),
                cue_start_ms: Some(track.start_ms),
                cue_end_ms: Some(track.end_ms),
                size: track.backing_size,
                mtime: track.backing_mtime,
                container: track.container.clone(),
                codec: track.codec.clone(),
                duration_ms: track.duration_ms,
                bitrate: track.bitrate,
                sample_rate: track.sample_rate,
                channels: track.channels,
                bit_depth: track.bit_depth,
                title: track.title.clone(),
                artist: track.artist.clone(),
                album: sheet.album.clone(),
                album_artist: sheet.album_artist.clone(),
                genre: sheet.genre.clone(),
                year: sheet.year,
                track_no: Some(track.track_no),
                track_total: Some(track_total),
                disc_no: None,
                disc_total: None,
                comment: sheet.comment.clone(),
                has_cover: track.has_cover,
                cover_hash: track.cover_hash.clone(),
                tags: props,
                writable: true,
                scan_error: None,
            }
        })
        .collect()
}

pub fn rewrite_cue_text(
    text: &str,
    track_no: i64,
    patch: &CueTrackPatch,
) -> Result<String, CueError> {
    for (name, field) in [
        ("title", &patch.title),
        ("artist", &patch.artist),
        ("album", &patch.album),
        ("albumArtist", &patch.album_artist),
        ("genre", &patch.genre),
        ("year", &patch.year),
    ] {
        validate_patch_value(name, field.as_ref())?;
    }

    let has_bom = text.starts_with('\u{feff}');
    let body_text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = split_raw_lines(body_text);
    let default_eol = lines
        .iter()
        .find(|line| !line.eol.is_empty())
        .map(|line| line.eol.clone())
        .unwrap_or_else(|| "\n".to_owned());
    let first_track_idx = lines.iter().position(|line| {
        parse_keywords_and_rest(line.body.trim_matches(is_ecmascript_whitespace))
            .is_some_and(|(key, _)| key == "TRACK")
    });
    let header_end = first_track_idx.unwrap_or(lines.len());

    let mut header_rem_genre_idx = None;
    let mut header_rem_date_idx = None;
    let mut header_last_rem_idx = None;
    let mut header_performer_idx = None;
    let mut header_title_idx = None;
    let mut header_file_idx = None;
    for index in 0..header_end {
        let Some((keyword, rest)) = parse_keywords_and_rest(
            line_body(&lines, index).trim_matches(is_ecmascript_whitespace),
        ) else {
            continue;
        };
        if keyword == "REM" {
            header_last_rem_idx = Some(index);
            if let Some((rem_key, _)) =
                parse_keywords_and_rest(rest.trim_matches(is_ecmascript_whitespace))
            {
                if rem_key == "GENRE" {
                    header_rem_genre_idx = Some(index);
                } else if rem_key == "DATE" {
                    header_rem_date_idx = Some(index);
                }
            }
        } else if keyword == "PERFORMER" {
            header_performer_idx = Some(index);
        } else if keyword == "TITLE" {
            header_title_idx = Some(index);
        } else if keyword == "FILE" && header_file_idx.is_none() {
            header_file_idx = Some(index);
        }
    }

    let mut target_track_start = None;
    let mut target_track_end = lines.len();
    for index in header_end..lines.len() {
        let Some((keyword, rest)) = parse_keywords_and_rest(
            line_body(&lines, index).trim_matches(is_ecmascript_whitespace),
        ) else {
            continue;
        };
        if keyword == "TRACK" {
            let trimmed_rest = rest.trim_matches(is_ecmascript_whitespace);
            let digits_end = trimmed_rest.bytes().take_while(u8::is_ascii_digit).count();
            let parsed_num = if digits_end > 0 {
                parse_decimal_int(&trimmed_rest[..digits_end])
            } else {
                i64::MIN
            };
            if target_track_start.is_some() {
                target_track_end = index;
                break;
            }
            if parsed_num == track_no {
                target_track_start = Some(index);
            }
        }
    }
    let Some(target_track_start) = target_track_start else {
        return Err(CueError::new(
            CueErrorCode::Parse,
            format!("Track {track_no} not found in CUE sheet"),
        ));
    };

    let track_indent = leading_whitespace(line_body(&lines, target_track_start));
    let mut detected_prop_indent = None;
    let mut track_title_idx = None;
    let mut track_performer_idx = None;
    let mut first_index_idx = None;
    let mut index = target_track_start + 1;
    while index < target_track_end {
        let body = line_body(&lines, index);
        let Some((keyword, _)) =
            parse_keywords_and_rest(body.trim_matches(is_ecmascript_whitespace))
        else {
            index += 1;
            continue;
        };
        if keyword == "FILE" {
            target_track_end = index;
            break;
        }
        if keyword == "TITLE" {
            track_title_idx = Some(index);
            detected_prop_indent = Some(leading_whitespace(body));
        } else if keyword == "PERFORMER" {
            track_performer_idx = Some(index);
            detected_prop_indent = Some(leading_whitespace(body));
        } else if keyword == "INDEX" && first_index_idx.is_none() {
            first_index_idx = Some(index);
        }
        index += 1;
    }
    let prop_indent = detected_prop_indent.unwrap_or_else(|| format!("{track_indent}  "));
    let header_sample_idx = header_performer_idx
        .or(header_title_idx)
        .or(header_rem_genre_idx)
        .or(header_rem_date_idx);
    let header_indent = header_sample_idx
        .map(|index| leading_whitespace(line_body(&lines, index)))
        .unwrap_or_default();

    let mut deleted = vec![false; lines.len()];
    let mut insertions = Vec::new();
    let patch_specs: [(Option<usize>, Option<&CueFieldPatch>, String, bool, usize); 6] = [
        (
            header_rem_genre_idx,
            patch.genre.as_ref(),
            format!("{header_indent}REM GENRE "),
            true,
            first_defined(
                header_end,
                &[
                    header_rem_date_idx,
                    header_last_rem_idx.map(|v| v + 1),
                    header_performer_idx,
                    header_title_idx,
                    header_file_idx,
                ],
            ),
        ),
        (
            header_rem_date_idx,
            patch.year.as_ref(),
            format!("{header_indent}REM DATE "),
            false,
            first_defined(
                header_end,
                &[
                    header_last_rem_idx.map(|v| v + 1),
                    header_performer_idx,
                    header_title_idx,
                    header_file_idx,
                ],
            ),
        ),
        (
            header_performer_idx,
            patch.album_artist.as_ref(),
            format!("{header_indent}PERFORMER "),
            true,
            first_defined(header_end, &[header_title_idx, header_file_idx]),
        ),
        (
            header_title_idx,
            patch.album.as_ref(),
            format!("{header_indent}TITLE "),
            true,
            first_defined(header_end, &[header_file_idx]),
        ),
        (
            track_title_idx,
            patch.title.as_ref(),
            format!("{prop_indent}TITLE "),
            true,
            first_defined(target_track_end, &[track_performer_idx, first_index_idx]),
        ),
        (
            track_performer_idx,
            patch.artist.as_ref(),
            format!("{prop_indent}PERFORMER "),
            true,
            first_defined(target_track_end, &[first_index_idx]),
        ),
    ];
    for (existing_idx, field_patch, prefix, quoted, insert_pos) in patch_specs {
        apply_cue_line_patch(
            &mut lines,
            &mut deleted,
            existing_idx,
            field_patch,
            &prefix,
            quoted,
            insert_pos,
            &mut insertions,
        );
    }

    let mut out_lines = Vec::new();
    for index in 0..lines.len() {
        for insertion in insertions
            .iter()
            .filter(|insertion| insertion.index == index)
        {
            out_lines.push(RawCueLine {
                body: insertion.body.clone(),
                eol: default_eol.clone(),
            });
        }
        if !deleted[index] {
            out_lines.push(lines[index].clone());
        }
    }
    for insertion in insertions
        .iter()
        .filter(|insertion| insertion.index >= lines.len())
    {
        if let Some(previous) = out_lines.last_mut()
            && previous.eol.is_empty()
        {
            previous.eol = default_eol.clone();
        }
        out_lines.push(RawCueLine {
            body: insertion.body.clone(),
            eol: default_eol.clone(),
        });
    }

    let mut output = if has_bom {
        String::from("\u{feff}")
    } else {
        String::new()
    };
    for line in out_lines {
        output.push_str(&line.body);
        output.push_str(&line.eol);
    }
    Ok(output)
}

pub fn rewrite_cue_track(
    cue_path: &Path,
    track_no: i64,
    patch: &CueTrackPatch,
) -> Result<String, CueError> {
    let canonical = validate_cue_file_path(cue_path)?;
    rewrite_validated_cue_track(&canonical, track_no, patch)
}

fn rewrite_validated_cue_track(
    canonical: &Path,
    track_no: i64,
    patch: &CueTrackPatch,
) -> Result<String, CueError> {
    let bytes = read_regular_file(canonical).map_err(|error| access_error(canonical, &error))?;
    let decoded = decode_cue_buffer(&bytes)?;
    rewrite_cue_text(&decoded.text, track_no, patch)
}

#[cfg(all(test, unix))]
#[test]
fn rewrite_cue_track_rejects_a_fifo_replaced_after_validation() {
    let dir = tempfile::tempdir().unwrap();
    let cue = dir.path().join("album.cue");
    let original = "FILE \"disc.wav\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n";
    fs::write(&cue, original).unwrap();
    let patch = CueTrackPatch::default();
    assert_eq!(rewrite_cue_track(&cue, 1, &patch).unwrap(), original);
    let canonical = validate_cue_file_path(&cue).unwrap();
    fs::remove_file(&cue).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&cue)
            .status()
            .unwrap()
            .success()
    );

    let (send, receive) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        send.send(rewrite_validated_cue_track(&canonical, 1, &patch))
            .unwrap();
    });
    // Hang guard: a read that blocked on the FIFO would never return.
    let error = receive
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("CUE rewrite must not block on a FIFO")
        .unwrap_err();
    reader.join().unwrap();
    assert_eq!(error.code, CueErrorCode::Io);
    assert!(error.message.contains("not a regular file"));
}

pub fn is_cue_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cue"))
}

fn score_decoded_cjk_text(text: &str, encoding: &str) -> i64 {
    let mut kana_count = 0_i64;
    let mut han_count = 0_i64;
    let mut halfwidth_kana_count = 0_i64;
    for ch in text.chars() {
        let code = ch as u32;
        if code == 0xfffd {
            return i64::MIN;
        }
        if (0x3040..=0x30ff).contains(&code) {
            kana_count += 1;
        } else if (0xff65..=0xff9f).contains(&code) {
            halfwidth_kana_count += 1;
        } else if (0x4e00..=0x9fff).contains(&code) {
            han_count += 1;
        }
    }
    let mut score = han_count * 2 + kana_count * 4 - halfwidth_kana_count * 10;
    if encoding == "shift_jis" && kana_count > 0 {
        score += 50;
    }
    if encoding == "gb18030" && kana_count == 0 && han_count > 0 {
        score += 10;
    }
    score
}

fn split_raw_lines(body_text: &str) -> Vec<RawCueLine> {
    let mut result = Vec::new();
    let mut start = 0;
    let bytes = body_text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
            result.push(RawCueLine {
                body: body_text[start..index].to_owned(),
                eol: "\r\n".to_owned(),
            });
            index += 2;
            start = index;
        } else if bytes[index] == b'\n' {
            result.push(RawCueLine {
                body: body_text[start..index].to_owned(),
                eol: "\n".to_owned(),
            });
            index += 1;
            start = index;
        } else {
            index += 1;
        }
    }
    if start < body_text.len() {
        result.push(RawCueLine {
            body: body_text[start..].to_owned(),
            eol: String::new(),
        });
    }
    result
}

fn parse_keywords_and_rest(trimmed: &str) -> Option<(String, &str)> {
    let kw_end = trimmed.bytes().take_while(u8::is_ascii_alphabetic).count();
    if kw_end == 0 {
        return None;
    }
    let after = &trimmed[kw_end..];
    let rest = if after.is_empty() {
        ""
    } else {
        let skipped = after.trim_start_matches(is_ecmascript_whitespace);
        if skipped.len() == after.len()
            || skipped
                .chars()
                .any(|c| matches!(c, '\r' | '\n' | '\u{2028}' | '\u{2029}'))
        {
            return None;
        }
        skipped.trim_matches(is_ecmascript_whitespace)
    };
    Some((trimmed[..kw_end].to_ascii_uppercase(), rest))
}

fn parse_file_directive(rest: &str) -> Result<String, CueError> {
    let trimmed = rest.trim_matches(is_ecmascript_whitespace);
    if let Some(stripped) = trimmed.strip_prefix('"') {
        let Some(close) = stripped.find('"') else {
            return Err(CueError::new(
                CueErrorCode::Parse,
                format!("Unterminated quoted FILE path: {rest}"),
            ));
        };
        if close == 0 {
            return Err(CueError::new(
                CueErrorCode::Parse,
                format!("Unterminated quoted FILE path: {rest}"),
            ));
        }
        return Ok(stripped[..close].to_owned());
    }
    let token = trimmed.split(is_ecmascript_whitespace).next().unwrap_or("");
    Ok(token.to_owned())
}

fn unquote_cue_token(raw: &str) -> String {
    let trimmed = raw.trim_matches(is_ecmascript_whitespace);
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed[1..trimmed.len() - 1].to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn parse_decimal_int(raw: &str) -> i64 {
    crate::support::parse_js_int(raw).unwrap_or(i64::MIN)
}

fn quote_cue_string(value: &str) -> String {
    format!("\"{value}\"")
}

fn validate_patch_value(field_name: &str, patch: Option<&CueFieldPatch>) -> Result<(), CueError> {
    if let Some(CueFieldPatch::Set(value)) = patch
        && value
            .chars()
            .any(|ch| matches!(ch, '\r' | '\n' | '\0' | '"'))
    {
        return Err(CueError::new(
            CueErrorCode::InvalidPatch,
            format!("CUE {field_name} value contains forbidden newline, NUL, or quote characters"),
        ));
    }
    Ok(())
}

fn leading_whitespace(line_body: &str) -> String {
    line_body
        .chars()
        .take_while(|ch| is_ecmascript_whitespace(*ch))
        .collect()
}

fn line_body(lines: &[RawCueLine], index: usize) -> &str {
    lines
        .get(index)
        .map(|line| line.body.as_str())
        .unwrap_or("")
}

fn first_defined(fallback: usize, candidates: &[Option<usize>]) -> usize {
    candidates
        .iter()
        .find_map(|value| *value)
        .unwrap_or(fallback)
}

fn apply_cue_line_patch(
    lines: &mut [RawCueLine],
    deleted: &mut [bool],
    existing_idx: Option<usize>,
    patch: Option<&CueFieldPatch>,
    prefix: &str,
    quoted: bool,
    insert_pos: usize,
    insertions: &mut Vec<CueInsertion>,
) {
    let Some(patch) = patch else {
        return;
    };
    match patch {
        CueFieldPatch::Keep => {}
        CueFieldPatch::Clear => {
            if let Some(index) = existing_idx {
                deleted[index] = true;
            }
        }
        CueFieldPatch::Set(value) => {
            let formatted = if quoted {
                format!("{prefix}{}", quote_cue_string(value))
            } else {
                format!("{prefix}{value}")
            };
            if let Some(index) = existing_idx {
                if let Some(existing) = lines.get_mut(index) {
                    existing.body = formatted;
                }
            } else {
                insertions.push(CueInsertion {
                    index: insert_pos,
                    body: formatted,
                });
            }
        }
    }
}

fn push_prop(props: &mut BTreeMap<String, Vec<String>>, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        props.insert(key.to_owned(), vec![value.to_owned()]);
    }
}

fn access_error(path: &Path, error: &std::io::Error) -> CueError {
    CueError::new(
        CueErrorCode::Io,
        format!("Cannot access CUE file ({}): {error}", path_to_string(path)),
    )
}

async fn read_backing_audio_meta(
    backing_path: &Path,
    size: i64,
    mtime: i64,
    cached_backing: Option<&HashMap<String, CachedBackingAudio>>,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<BackingMeta, CueError> {
    let path_key = path_to_string(backing_path);
    if let Some(cached) = cached_backing.and_then(|map| map.get(&path_key))
        && cached.size == size
        && cached.mtime == mtime
        && cached.duration_ms > 0
    {
        return Ok(BackingMeta {
            path: path_key,
            size,
            mtime,
            duration_ms: cached.duration_ms,
            container: cached.container.clone(),
            codec: cached.codec.clone(),
            bitrate: cached.bitrate,
            sample_rate: cached.sample_rate,
            channels: cached.channels,
            bit_depth: cached.bit_depth,
            has_cover: cached.has_cover,
            cover_hash: cached.cover_hash.clone(),
        });
    }
    let blocking_path = backing_path.to_path_buf();
    let taglib_result = tokio::task::spawn_blocking(move || {
        taglib.read_summary_with_cover_hash(&blocking_path, TaglibPriority::Background)
    })
    .await;
    match taglib_result {
        Ok(Ok((meta, streamed_hash))) => {
            return Ok(BackingMeta {
                path: path_key,
                size,
                mtime,
                duration_ms: meta.length_ms.max(0),
                container: meta.container,
                codec: meta.codec,
                bitrate: positive_i32(meta.bitrate),
                sample_rate: positive_i32(meta.sample_rate),
                channels: positive_i32(meta.channels),
                bit_depth: positive_i32(meta.bits_per_sample),
                has_cover: meta.has_pictures,
                cover_hash: streamed_hash,
            });
        }
        Ok(Err(error))
            if size == 0
                || matches!(
                    error.kind(),
                    TaglibErrorKind::Io
                        | TaglibErrorKind::InvalidInput
                        | TaglibErrorKind::Crashed
                        | TaglibErrorKind::Timeout
                ) =>
        {
            return Err(CueError::new(
                CueErrorCode::Probe,
                format!("Failed to probe CUE backing file {path_key}: {error}"),
            ));
        }
        _ => {}
    }
    match probe_audio_file(backing_path, None).await {
        Ok(probed) => Ok(BackingMeta {
            path: path_key,
            size,
            mtime,
            duration_ms: probed.duration_ms,
            container: probed.container,
            codec: probed.codec,
            bitrate: probed.bitrate,
            sample_rate: probed.sample_rate,
            channels: probed.channels,
            bit_depth: probed.bit_depth,
            has_cover: false,
            cover_hash: None,
        }),
        Err(error) => Err(CueError::new(
            CueErrorCode::Probe,
            format!(
                "Failed to probe CUE backing file {path_key}: {}",
                error.message
            ),
        )),
    }
}
