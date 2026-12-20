//! Batch rule preview and apply. Rule order matches the TypeScript evaluator.
//!
//! Find/replace runs the private `js_regex` module: ECMAScript non-Unicode RegExp semantics over
//! UTF-16 code units with `String.prototype.replace` substitutions, in literal and regex
//! mode alike, so every caller (UI, RPC) gets the same result for the same rule.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use regex::Regex;
use rv_core::{
    ApplyEditsResult, BatchEditPreview, BatchEditRequest, BatchEditWarning, BatchEditWarningKind,
    BatchRule, CaseMode, CoverEdit, EditBatchDiffItem, EditSource, FieldAction, TrackDetail,
    TrackEditPlan, VirtualSubtrackLocator, is_ecmascript_whitespace,
};
use rv_taglib::TaglibExecutor;

use crate::js_regex;
use crate::metadata_edit::{
    ApplyEditsRequest, EditError, EditErrorCode, apply_track_edits_with_progress,
    diff_property_maps, edited_title, normalize_tag_key,
};
use crate::scope::{ScopeError, load_tracks_in_worklist};
use crate::support::{parse_js_int, split_js_whitespace};
use rv_db::LibraryDatabase;

/// Widest zero padding an auto-number rule may request.
pub const MAX_PAD_WIDTH: i64 = 12;
const CUE_WRITABLE_KEYS: &[&str] = &["TITLE", "ARTIST", "ALBUM", "ALBUMARTIST", "GENRE", "DATE"];

struct CompiledFindReplace {
    keys: Vec<String>,
    /// Always global, like `new RegExp(source, "g" | "gi")` in the TypeScript evaluator.
    regex: js_regex::Regex,
    replacement: String,
}

/// Why an auto-number rule's start or padding is rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AutoNumberError {
    #[error("auto_number start must be >= 1, got {0}")]
    StartBelowOne(i64),
    #[error("auto_number padWidth must be 0..{MAX_PAD_WIDTH}")]
    PadWidthOutOfRange,
}

/// `start >= 1` (numbering is checked for overflow up to `i64::MAX`) and `pad_width` in
/// `0..=MAX_PAD_WIDTH`.
pub fn validate_auto_number(start: i64, pad_width: i64) -> Result<(), AutoNumberError> {
    if start < 1 {
        Err(AutoNumberError::StartBelowOne(start))
    } else if !(0..=MAX_PAD_WIDTH).contains(&pad_width) {
        Err(AutoNumberError::PadWidthOutOfRange)
    } else {
        Ok(())
    }
}

/// Why a batch rule list is rejected before any track is read. Callers map it to their own
/// wording (the RPC layer to its `field: message` form, the UI to a localized hint).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BatchRuleError {
    #[error(transparent)]
    AutoNumber(#[from] AutoNumberError),
    #[error("find_replace and text_cleanup rules need at least one field")]
    NoFields,
    #[error("find_replace and text_cleanup field names must be non-empty")]
    EmptyFieldName,
}

/// The one validator for batch rules: auto-number bounds and non-empty field lists. Preview
/// and apply run it before compiling; the RPC layer runs it on the parsed request.
pub fn validate_batch_rules(rules: &[BatchRule]) -> Result<(), BatchRuleError> {
    for rule in rules {
        match rule {
            BatchRule::AutoNumber {
                start, pad_width, ..
            } => validate_auto_number(*start, *pad_width)?,
            BatchRule::FindReplace { fields, .. } | BatchRule::TextCleanup { fields, .. } => {
                if fields.is_empty() {
                    return Err(BatchRuleError::NoFields);
                }
                if fields.iter().any(String::is_empty) {
                    return Err(BatchRuleError::EmptyFieldName);
                }
            }
            BatchRule::FilenameExtract { .. } => {}
        }
    }
    Ok(())
}

/// A find/replace pattern the ECMAScript grammar rejects. `detail` names the problem.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{detail}")]
pub struct InvalidFindPattern {
    pub detail: String,
}

/// Check a regex-mode find/replace pattern without evaluating it.
pub fn validate_find_pattern(pattern: &str) -> Result<(), InvalidFindPattern> {
    js_regex::Regex::new(pattern, true, true)
        .map(|_| ())
        .map_err(|detail| InvalidFindPattern { detail })
}

struct CompiledFilenameExtract {
    regex: Regex,
    group_keys: Vec<String>,
}

enum CompiledRule {
    AutoNumber {
        start: i64,
        pad_width: i64,
        write_total: bool,
        reset_per_disc: bool,
    },
    FindReplace(CompiledFindReplace),
    TextCleanup {
        fields: Vec<String>,
        trim: bool,
        collapse_spaces: bool,
        case_mode: CaseMode,
    },
    FilenameExtract(CompiledFilenameExtract),
}

struct EvaluatedTrack {
    track: TrackDetail,
    before: BTreeMap<String, Vec<String>>,
    after: BTreeMap<String, Vec<String>>,
}

pub async fn preview_batch_edit(
    handle: &LibraryDatabase,
    request: &BatchEditRequest,
) -> Result<BatchEditPreview, EditError> {
    let compiled = compile_rules(&request.rules)?;
    let details = load_scoped_off_thread(handle, request).await?;
    let evaluated = evaluate_off_thread(details, request.fields.clone(), compiled).await?;
    let cover_changed_requested = request
        .cover
        .as_ref()
        .is_some_and(|cover| !matches!(cover, CoverEdit::Keep));
    let mut warnings = Vec::new();
    let items = evaluated
        .into_iter()
        .map(|item| preview_item(item, cover_changed_requested, &mut warnings))
        .collect();
    Ok(BatchEditPreview { items, warnings })
}

pub async fn apply_batch_edit(
    handle: &LibraryDatabase,
    data_dir: &Path,
    request: &BatchEditRequest,
) -> Result<ApplyEditsResult, EditError> {
    apply_batch_edit_with_progress(handle, data_dir, request, None, None).await
}

/// Evaluates batch rules and reports progress as the resulting edits are applied.
pub async fn apply_batch_edit_with_progress(
    handle: &LibraryDatabase,
    data_dir: &Path,
    request: &BatchEditRequest,
    on_progress: Option<Arc<dyn Fn(usize, usize) + Send + Sync>>,
    taglib: Option<Arc<dyn TaglibExecutor>>,
) -> Result<ApplyEditsResult, EditError> {
    let cover_is_change = request
        .cover
        .as_ref()
        .is_some_and(|cover| !matches!(cover, CoverEdit::Keep));
    if request.fields.is_empty() && request.rules.is_empty() && !cover_is_change {
        return Err(EditError::invalid_input(
            "Batch edit request has no fields, rules, or cover changes",
        ));
    }
    let compiled = compile_rules(&request.rules)?;
    let details = load_scoped_off_thread(handle, request).await?;
    let evaluated = evaluate_off_thread(details, request.fields.clone(), compiled).await?;
    let edits = evaluated
        .into_iter()
        .map(|item| {
            let mut plan_fields = BTreeMap::new();
            let mut keys = item
                .before
                .keys()
                .chain(item.after.keys())
                .cloned()
                .collect::<Vec<_>>();
            keys.sort();
            keys.dedup();
            for key in keys {
                let before = item.before.get(&key).cloned().unwrap_or_default();
                let after = item.after.get(&key).cloned().unwrap_or_default();
                if after.is_empty() && !before.is_empty() {
                    plan_fields.insert(key, FieldAction::Clear);
                } else if before != after {
                    plan_fields.insert(key, FieldAction::Set { values: after });
                }
            }
            let is_external_cue = item.track.row.cue_path.is_some()
                && !crate::cue::is_embedded_cue_row(
                    &item.track.row.path,
                    item.track.row.cue_path.as_deref(),
                );
            let cover = if !is_external_cue {
                request.cover.clone()
            } else {
                None
            };
            TrackEditPlan {
                track_id: item.track.row.id,
                fields: plan_fields,
                cover,
            }
        })
        .collect::<Vec<_>>();
    // A UI batch stores no prose: readers render the localized summary from the batch's
    // source and item count. A caller-supplied summary is kept as given.
    let summary = request
        .summary
        .clone()
        .filter(|summary| !summary.trim_matches(is_ecmascript_whitespace).is_empty())
        .unwrap_or_default();
    apply_track_edits_with_progress(
        handle,
        &ApplyEditsRequest {
            taglib,
            source: EditSource::UiBatch,
            summary,
            data_dir: data_dir.to_path_buf(),
            edits,
        },
        on_progress,
    )
    .await
}

/// Raises the cancel flag of a running evaluation when dropped, so dropping the request future
/// stops its blocking work at the next matcher step.
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Starts evaluating one request on the blocking pool under `budget`. The returned guard
/// cancels it when dropped; the handle yields the result and the steps it spent.
fn spawn_evaluation(
    details: Vec<TrackDetail>,
    fields: BTreeMap<String, FieldAction>,
    rules: Vec<CompiledRule>,
    mut budget: js_regex::Budget,
    cancel: Arc<AtomicBool>,
) -> (
    CancelOnDrop,
    tokio::task::JoinHandle<(Result<Vec<EvaluatedTrack>, EditError>, u64)>,
) {
    let handle = tokio::task::spawn_blocking(move || {
        let result = evaluate_batch_tracks(&details, &fields, &rules, &mut budget);
        (result, budget.steps())
    });
    (CancelOnDrop(cancel), handle)
}

/// Find/replace is a backtracking matcher, so evaluation runs on the blocking pool under one
/// budget for the whole request ([`js_regex::BATCH_MAX_STEPS`], [`js_regex::BATCH_DEADLINE`]).
/// Dropping this future cancels the evaluation.
async fn evaluate_off_thread(
    details: Vec<TrackDetail>,
    fields: BTreeMap<String, FieldAction>,
    rules: Vec<CompiledRule>,
) -> Result<Vec<EvaluatedTrack>, EditError> {
    let cancel = Arc::new(AtomicBool::new(false));
    let budget = js_regex::Budget::for_batch(Arc::clone(&cancel));
    let (_cancel_on_drop, handle) = spawn_evaluation(details, fields, rules, budget, cancel);
    let (result, _) = handle
        .await
        .map_err(|error| EditError::io(format!("Batch rule evaluation failed: {error}")))?;
    result
}

/// Loads the request's tracks on the blocking pool: up to a whole worklist of rows.
async fn load_scoped_off_thread(
    handle: &LibraryDatabase,
    request: &BatchEditRequest,
) -> Result<Vec<TrackDetail>, EditError> {
    let handle = handle.clone();
    let (worklist_id, track_ids) = (request.worklist_id, request.track_ids.clone());
    tokio::task::spawn_blocking(move || load_scoped(&handle, worklist_id, &track_ids))
        .await
        .map_err(|error| EditError::io(format!("Batch track load failed: {error}")))?
}

fn load_scoped(
    handle: &LibraryDatabase,
    worklist_id: i64,
    track_ids: &[i64],
) -> Result<Vec<TrackDetail>, EditError> {
    load_tracks_in_worklist(handle, worklist_id, track_ids).map_err(|error| match error {
        ScopeError::Empty => EditError::invalid_input("trackIds must not be empty"),
        ScopeError::MissingTracks => {
            EditError::not_found("One or more requested tracks were not found")
        }
        ScopeError::NotMember {
            track_id,
            worklist_id,
        } => EditError::not_found(format!("Track {track_id} is not in worklist {worklist_id}")),
        ScopeError::Database(error) => EditError::from(error),
    })
}

fn preview_item(
    item: EvaluatedTrack,
    cover_changed_requested: bool,
    warnings: &mut Vec<BatchEditWarning>,
) -> EditBatchDiffItem {
    let track_id = item.track.row.id;
    if item.track.row.missing {
        warnings.push(warning(
            track_id,
            BatchEditWarningKind::Missing,
            format!("Missing file: {}", item.track.row.path),
        ));
    }
    if item.track.row.container == "shorten" {
        warnings.push(warning(
            track_id,
            BatchEditWarningKind::ShortenReadonly,
            "Shorten (.shn) is read-only",
        ));
    } else if !item.track.row.writable
        || matches!(item.track.row.container.as_str(), "sacd-iso" | "dsdiff")
        || VirtualSubtrackLocator::from_track_key(&item.track.track_key).is_some()
    {
        warnings.push(warning(
            track_id,
            BatchEditWarningKind::Readonly,
            format!("File is not writable: {}", item.track.row.path),
        ));
    }
    if item.track.row.container == "asf" && item.after.values().any(|values| values.len() > 1) {
        warnings.push(warning(
            track_id,
            BatchEditWarningKind::WmaMultiValue,
            "WMA/ASF containers may drop secondary multi-value entries",
        ));
    }
    let raw_diffs = diff_property_maps(&item.before, &item.after);
    let is_cue = item.track.row.cue_path.is_some();
    let is_external_cue = is_cue
        && !crate::cue::is_embedded_cue_row(
            &item.track.row.path,
            item.track.row.cue_path.as_deref(),
        );
    if is_cue {
        if is_external_cue && cover_changed_requested {
            warnings.push(warning(
                track_id,
                BatchEditWarningKind::CueCoverUnsupported,
                "CUE tracks do not support cover art updates",
            ));
        }
        if raw_diffs
            .iter()
            .any(|diff| !CUE_WRITABLE_KEYS.contains(&diff.key.as_str()))
        {
            warnings.push(warning(
                track_id,
                BatchEditWarningKind::CueFieldIgnored,
                "CUE sheets only persist TITLE, ARTIST, ALBUM, ALBUMARTIST, GENRE, and DATE",
            ));
        }
    }
    let diffs = if is_cue {
        raw_diffs
            .into_iter()
            .filter(|diff| CUE_WRITABLE_KEYS.contains(&diff.key.as_str()))
            .collect()
    } else {
        raw_diffs
    };
    EditBatchDiffItem {
        track_id,
        title: edited_title(&item.before, &item.after),
        path: item.track.row.path,
        diffs,
        cover_changed: cover_changed_requested && !is_external_cue,
    }
}

fn warning(
    track_id: i64,
    kind: BatchEditWarningKind,
    message: impl Into<String>,
) -> BatchEditWarning {
    BatchEditWarning {
        track_id,
        kind,
        message: message.into(),
    }
}

fn compile_rules(rules: &[BatchRule]) -> Result<Vec<CompiledRule>, EditError> {
    validate_batch_rules(rules).map_err(|error| EditError::invalid_input(error.to_string()))?;
    rules.iter().map(compile_rule).collect()
}

fn compile_rule(rule: &BatchRule) -> Result<CompiledRule, EditError> {
    match rule {
        BatchRule::AutoNumber {
            start,
            pad_width,
            write_total,
            reset_per_disc,
        } => {
            // Bounds were checked by `validate_batch_rules`.
            Ok(CompiledRule::AutoNumber {
                start: *start,
                pad_width: *pad_width,
                write_total: *write_total,
                reset_per_disc: *reset_per_disc,
            })
        }
        BatchRule::FindReplace {
            fields,
            pattern,
            replacement,
            regex,
            case_sensitive,
        } => compile_find_replace(fields, pattern, replacement, *regex, *case_sensitive)
            .map(CompiledRule::FindReplace),
        BatchRule::TextCleanup {
            fields,
            trim,
            collapse_spaces,
            case_mode,
        } => Ok(CompiledRule::TextCleanup {
            fields: fields
                .iter()
                .map(|field| normalize_tag_key(field))
                .collect(),
            trim: *trim,
            collapse_spaces: *collapse_spaces,
            case_mode: *case_mode,
        }),
        BatchRule::FilenameExtract { pattern } => {
            let compiled = compile_filename_extractor(pattern)?;
            Ok(CompiledRule::FilenameExtract(compiled))
        }
    }
}

fn compile_find_replace(
    fields: &[String],
    pattern: &str,
    replacement: &str,
    is_regex: bool,
    case_sensitive: bool,
) -> Result<CompiledFindReplace, EditError> {
    if pattern.is_empty() {
        return Err(EditError::invalid_input(
            "find_replace pattern must not be empty",
        ));
    }
    let compiled = js_regex::Regex::new(pattern, is_regex, case_sensitive)
        .map_err(|_| EditError::invalid_input(format!("Invalid find_replace regex: {pattern}")))?;
    Ok(CompiledFindReplace {
        keys: fields
            .iter()
            .map(|field| normalize_tag_key(field))
            .collect(),
        regex: compiled,
        replacement: replacement.to_owned(),
    })
}

fn compile_filename_extractor(pattern: &str) -> Result<CompiledFilenameExtract, EditError> {
    let trimmed = pattern.trim_matches(is_ecmascript_whitespace);
    if trimmed.is_empty() {
        return Err(EditError::invalid_input(
            "filename_extract pattern must not be empty",
        ));
    }
    let mut group_keys = Vec::new();
    let mut regex_src = String::from("^");
    let mut cursor = 0;
    while cursor < trimmed.len() {
        let Some(open_rel) = trimmed[cursor..].find('%') else {
            regex_src.push_str(&regex::escape(&trimmed[cursor..]));
            break;
        };
        let open = cursor + open_rel;
        if open > cursor {
            regex_src.push_str(&regex::escape(&trimmed[cursor..open]));
        }
        let Some(close_rel) = trimmed[open + 1..].find('%') else {
            return Err(EditError::invalid_input(format!(
                "Unclosed token in filename_extract pattern: {pattern}"
            )));
        };
        let close = open + 1 + close_rel;
        let raw_token = trimmed[open + 1..close].to_lowercase();
        let mapped = filename_token(&raw_token).ok_or_else(|| {
            EditError::invalid_input(format!(
                "Unsupported token %{raw_token}% in filename_extract pattern"
            ))
        })?;
        group_keys.push(mapped.to_owned());
        if matches!(raw_token.as_str(), "track" | "disc" | "year") {
            regex_src.push_str(r"([0-9]+)");
        } else {
            regex_src.push_str(r"([^\r\n\u{2028}\u{2029}]+?)");
        }
        cursor = close + 1;
    }
    regex_src.push('$');
    if group_keys.is_empty() {
        return Err(EditError::invalid_input(
            "filename_extract pattern must contain at least one placeholder",
        ));
    }
    let regex = Regex::new(&regex_src)
        .map_err(|error| EditError::new(EditErrorCode::InvalidInput, error.to_string()))?;
    Ok(CompiledFilenameExtract { regex, group_keys })
}

fn filename_token(token: &str) -> Option<&'static str> {
    Some(match token {
        "artist" => "ARTIST",
        "album" => "ALBUM",
        "title" => "TITLE",
        "track" => "TRACKNUMBER",
        "disc" => "DISCNUMBER",
        "year" => "DATE",
        "genre" => "GENRE",
        "albumartist" => "ALBUMARTIST",
        _ => return None,
    })
}

fn evaluate_batch_tracks(
    details: &[TrackDetail],
    fields: &BTreeMap<String, FieldAction>,
    rules: &[CompiledRule],
    budget: &mut js_regex::Budget,
) -> Result<Vec<EvaluatedTrack>, EditError> {
    let mut states = details
        .iter()
        .map(|track| {
            let before = normalize_track_props(&track.tags);
            let mut after = before.clone();
            for (raw_key, action) in fields {
                let key = normalize_tag_key(raw_key);
                match action {
                    FieldAction::Keep => {}
                    FieldAction::Clear => {
                        after.remove(&key);
                    }
                    FieldAction::Set { values } => {
                        let clean = values
                            .iter()
                            .filter(|value| !value.is_empty())
                            .cloned()
                            .collect::<Vec<_>>();
                        if clean.is_empty() {
                            after.remove(&key);
                        } else {
                            after.insert(key, clean);
                        }
                    }
                }
            }
            EvaluatedTrack {
                track: track.clone(),
                before,
                after,
            }
        })
        .collect::<Vec<_>>();

    for rule in rules {
        match rule {
            CompiledRule::AutoNumber {
                start,
                pad_width,
                write_total,
                reset_per_disc,
            } => {
                let pad = |value: i64| -> String {
                    if *pad_width > 0 {
                        format!("{:0width$}", value, width = *pad_width as usize)
                    } else {
                        value.to_string()
                    }
                };
                let range_error = || EditError::invalid_input("auto_number range exceeds i64::MAX");
                let number_at = |offset| start.checked_add(offset).map(pad).ok_or_else(range_error);
                if !reset_per_disc {
                    let last =
                        i64::try_from(states.len().saturating_sub(1)).map_err(|_| range_error())?;
                    let total = number_at(last)?;
                    for (index, item) in states.iter_mut().enumerate() {
                        let number = number_at(index as i64)?;
                        item.after.insert(
                            "TRACKNUMBER".to_owned(),
                            vec![if *write_total {
                                format!("{number}/{total}")
                            } else {
                                number
                            }],
                        );
                        if *write_total {
                            item.after
                                .insert("TRACKTOTAL".to_owned(), vec![total.clone()]);
                        }
                    }
                } else {
                    let mut disc_counts = HashMap::<i64, i64>::new();
                    for item in &states {
                        let disc = parse_disc_key(&item.after);
                        *disc_counts.entry(disc).or_insert(0) += 1;
                    }
                    let mut disc_offsets = HashMap::<i64, i64>::new();
                    for item in &mut states {
                        let disc = parse_disc_key(&item.after);
                        let position = disc_offsets.get(&disc).copied().unwrap_or(0);
                        disc_offsets.insert(disc, position + 1);
                        let number = number_at(position)?;
                        let total_count = disc_counts.get(&disc).copied().unwrap_or(1);
                        let total = number_at(total_count - 1)?;
                        item.after.insert(
                            "TRACKNUMBER".to_owned(),
                            vec![if *write_total {
                                format!("{number}/{total}")
                            } else {
                                number
                            }],
                        );
                        if *write_total {
                            item.after.insert("TRACKTOTAL".to_owned(), vec![total]);
                        }
                    }
                }
            }
            CompiledRule::FindReplace(rule) => {
                // Tracks share most values (album, artist), and each distinct one is matched once.
                let mut replaced = HashMap::<String, String>::new();
                for item in &mut states {
                    for key in &rule.keys {
                        let Some(values) = item.after.get(key).cloned() else {
                            continue;
                        };
                        let mut next = Vec::with_capacity(values.len());
                        for value in values {
                            let after = match replaced.get(&value) {
                                Some(after) => after.clone(),
                                None => {
                                    let after = rule
                                        .regex
                                        .replace_within(&value, &rule.replacement, budget)
                                        .map_err(EditError::invalid_input)?;
                                    replaced.insert(value, after.clone());
                                    after
                                }
                            };
                            if !after.is_empty() {
                                next.push(after);
                            }
                        }
                        if next.is_empty() {
                            item.after.remove(key);
                        } else {
                            item.after.insert(key.clone(), next);
                        }
                    }
                }
            }
            CompiledRule::TextCleanup {
                fields,
                trim,
                collapse_spaces,
                case_mode,
            } => {
                for item in &mut states {
                    for key in fields {
                        let Some(values) = item.after.get(key).cloned() else {
                            continue;
                        };
                        let next = values
                            .iter()
                            .map(|value| {
                                let mut text = value.clone();
                                if *trim {
                                    text = text.trim_matches(is_ecmascript_whitespace).to_owned();
                                }
                                if *collapse_spaces {
                                    text = split_js_whitespace(&text).join(" ");
                                }
                                transform_case(&text, *case_mode)
                            })
                            .filter(|value| !value.is_empty())
                            .collect::<Vec<_>>();
                        if next.is_empty() {
                            item.after.remove(key);
                        } else {
                            item.after.insert(key.clone(), next);
                        }
                    }
                }
            }
            CompiledRule::FilenameExtract(rule) => {
                for item in &mut states {
                    let stem = file_stem(&item.track.row.path);
                    let Some(captures) = rule.regex.captures(&stem) else {
                        continue;
                    };
                    for (index, key) in rule.group_keys.iter().enumerate() {
                        let value = captures
                            .get(index + 1)
                            .map(|value| value.as_str().trim_matches(is_ecmascript_whitespace))
                            .unwrap_or("");
                        if !value.is_empty() {
                            item.after.insert(key.clone(), vec![value.to_owned()]);
                        }
                    }
                }
            }
        }
    }
    Ok(states)
}

fn normalize_track_props(raw: &BTreeMap<String, Vec<String>>) -> BTreeMap<String, Vec<String>> {
    let mut normalized = BTreeMap::new();
    for (key, values) in raw {
        let canonical = normalize_tag_key(key);
        let clean = values
            .iter()
            .filter(|value| !value.is_empty())
            .cloned()
            .collect::<Vec<_>>();
        if clean.is_empty() {
            continue;
        }
        match normalized.entry(canonical) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(clean);
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                let existing = entry.get_mut();
                for item in clean {
                    if !existing.contains(&item) {
                        existing.push(item);
                    }
                }
            }
        }
    }
    normalized
}

fn parse_disc_key(props: &BTreeMap<String, Vec<String>>) -> i64 {
    let raw = props
        .get("DISCNUMBER")
        .and_then(|values| values.first())
        .map(String::as_str)
        .unwrap_or("");
    let left = raw.split('/').next().unwrap_or("");
    parse_js_int(left).filter(|value| *value > 0).unwrap_or(0)
}

fn transform_case(text: &str, mode: CaseMode) -> String {
    match mode {
        CaseMode::None => text.to_owned(),
        CaseMode::Upper => text.to_uppercase(),
        CaseMode::Lower => text.to_lowercase(),
        CaseMode::Title => split_js_whitespace(text)
            .into_iter()
            .map(capitalize_first_unit)
            .collect::<Vec<_>>()
            .join(" "),
        CaseMode::Sentence => capitalize_first_unit(text),
    }
}

fn capitalize_first_unit(text: &str) -> String {
    let mut chars = text.chars();
    let Some(ch) = chars.next() else {
        return String::new();
    };
    let first = if ch.len_utf16() == 1 {
        ch.to_uppercase().collect::<String>()
    } else {
        ch.to_string()
    };
    format!("{first}{}", chars.as_str().to_lowercase())
}

fn file_stem(path: &str) -> String {
    let path = Path::new(path);
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn detail(id: i64, title: &str) -> TrackDetail {
        serde_json::from_value(serde_json::json!({
            "id": id, "title": title, "artist": null, "album": null, "albumArtist": null,
            "codec": "flac", "container": "flac", "durationMs": 0, "bitrate": null,
            "sampleRate": null, "bitDepth": null, "channels": null, "genre": null,
            "hasCover": false, "coverHash": null, "missing": false, "scanError": false,
            "year": null, "trackNo": null, "trackTotal": null, "discNo": null,
            "discTotal": null, "cuePath": null, "cueTrackNo": null, "cueStartMs": null,
            "cueEndMs": null, "sizeBytes": 0, "mtime": 0, "addedAt": "", "writable": true,
            "path": format!("/music/{id}.flac"), "trackKey": format!("k{id}"),
            "artistKey": null, "artistId": null, "albumKey": null, "albumId": null,
            "comment": null, "tags": { "TITLE": [title] }, "scanErrorMessage": null,
            "updatedAt": ""
        }))
        .expect("track detail")
    }

    /// `count` distinct titles on which `^(a+)+$` backtracks through ~2^24 paths each.
    fn pathological_tracks(count: i64) -> Vec<TrackDetail> {
        (0..count)
            .map(|id| detail(id, &format!("{}b{id}", "a".repeat(24))))
            .collect()
    }

    fn catastrophic_rule() -> Vec<CompiledRule> {
        compile_rules(&[BatchRule::FindReplace {
            fields: vec!["title".to_owned()],
            pattern: "^(a+)+$".to_owned(),
            replacement: "x".to_owned(),
            regex: true,
            case_sensitive: true,
        }])
        .expect("rule")
    }

    fn far_deadline() -> Instant {
        Instant::now() + Duration::from_secs(3600)
    }

    #[test]
    fn a_pathological_rule_over_many_values_stops_at_the_request_cap() {
        const CAP: u64 = 200_000;
        let tracks = pathological_tracks(64);
        let mut budget = js_regex::Budget::new(CAP, far_deadline(), Arc::default());
        let error =
            evaluate_batch_tracks(&tracks, &BTreeMap::new(), &catastrophic_rule(), &mut budget)
                .err()
                .expect("the request runs out of steps");
        assert_eq!(error.message, js_regex::STEP_LIMIT_ERROR);
        assert_eq!(
            budget.steps(),
            CAP,
            "64 values share one cap instead of 64 per-value allowances"
        );

        let benign = compile_rules(&[BatchRule::FindReplace {
            fields: vec!["title".to_owned()],
            pattern: "b".to_owned(),
            replacement: "c".to_owned(),
            regex: false,
            case_sensitive: true,
        }])
        .unwrap();
        let mut budget = js_regex::Budget::new(CAP, far_deadline(), Arc::default());
        let evaluated = evaluate_batch_tracks(&tracks, &BTreeMap::new(), &benign, &mut budget)
            .expect("a linear rule fits");
        assert_eq!(
            evaluated[3].after["TITLE"],
            [format!("{}c3", "a".repeat(24))]
        );
        assert!(budget.steps() < CAP);
    }

    #[test]
    fn a_cancelled_evaluation_stops_at_the_next_step() {
        const CANCEL_AT: u64 = 12_345;
        let cancel = Arc::new(AtomicBool::new(false));
        let mut budget = js_regex::Budget::new(u64::MAX, far_deadline(), Arc::clone(&cancel))
            .cancel_at(CANCEL_AT);
        let error = evaluate_batch_tracks(
            &pathological_tracks(64),
            &BTreeMap::new(),
            &catastrophic_rule(),
            &mut budget,
        )
        .err()
        .expect("cancelled");
        assert_eq!(error.message, js_regex::CANCELLED_ERROR);
        assert!(cancel.load(Ordering::Relaxed));
        assert_eq!(
            budget.steps(),
            CANCEL_AT,
            "no step runs after the flag is raised"
        );
    }

    /// The guard is what the request future owns: dropping it (as dropping the future does)
    /// stops blocking work that would otherwise run for 64 × ~2^24 steps.
    #[tokio::test]
    async fn dropping_the_request_guard_cancels_its_blocking_evaluation() {
        let cancel = Arc::new(AtomicBool::new(false));
        let budget = js_regex::Budget::new(u64::MAX, far_deadline(), Arc::clone(&cancel));
        let (guard, handle) = spawn_evaluation(
            pathological_tracks(64),
            BTreeMap::new(),
            catastrophic_rule(),
            budget,
            Arc::clone(&cancel),
        );
        drop(guard);
        let (result, steps) = handle.await.expect("evaluation task");
        assert_eq!(
            result.err().expect("cancelled").message,
            js_regex::CANCELLED_ERROR
        );
        assert!(steps < 64 << 24, "stopped long before finishing: {steps}");
    }

    fn apply(pattern: &str, replacement: &str, is_regex: bool, haystack: &str) -> String {
        compile_find_replace(&["title".to_owned()], pattern, replacement, is_regex, true)
            .expect("pattern")
            .regex
            .replace(haystack, replacement)
            .expect("replace")
    }

    #[test]
    fn auto_number_rejects_out_of_range_values() {
        assert_eq!(validate_auto_number(1, 0), Ok(()));
        assert_eq!(validate_auto_number(1, MAX_PAD_WIDTH), Ok(()));
        assert_eq!(
            validate_auto_number(0, 2),
            Err(AutoNumberError::StartBelowOne(0))
        );
        assert_eq!(
            validate_auto_number(-1, 2),
            Err(AutoNumberError::StartBelowOne(-1))
        );
        assert_eq!(
            validate_auto_number(1, 13),
            Err(AutoNumberError::PadWidthOutOfRange)
        );
        assert_eq!(
            validate_auto_number(1, -1),
            Err(AutoNumberError::PadWidthOutOfRange)
        );
        assert_eq!(validate_auto_number(i64::MAX, 0), Ok(()));
    }

    #[test]
    fn batch_rule_validator_checks_auto_number_and_field_lists() {
        let auto = |start, pad_width| BatchRule::AutoNumber {
            start,
            pad_width,
            write_total: false,
            reset_per_disc: false,
        };
        let find = |fields: &[&str]| BatchRule::FindReplace {
            fields: fields.iter().map(|field| (*field).to_owned()).collect(),
            pattern: "a".into(),
            replacement: "b".into(),
            regex: false,
            case_sensitive: true,
        };
        assert_eq!(
            validate_batch_rules(&[auto(1, 2), find(&["TITLE"])]),
            Ok(())
        );
        assert_eq!(
            validate_batch_rules(&[find(&["TITLE"]), auto(0, 2)]),
            Err(BatchRuleError::AutoNumber(AutoNumberError::StartBelowOne(
                0
            )))
        );
        assert_eq!(
            validate_batch_rules(&[auto(1, 13)]),
            Err(BatchRuleError::AutoNumber(
                AutoNumberError::PadWidthOutOfRange
            ))
        );
        assert_eq!(
            validate_batch_rules(&[find(&[])]),
            Err(BatchRuleError::NoFields)
        );
        assert_eq!(
            validate_batch_rules(&[BatchRule::TextCleanup {
                fields: vec![String::new()],
                trim: true,
                collapse_spaces: false,
                case_mode: CaseMode::None,
            }]),
            Err(BatchRuleError::EmptyFieldName)
        );
    }

    #[test]
    fn literal_search_expands_ecmascript_replacement_sequences() {
        assert_eq!(apply("cat", "$1", false, "cat"), "$1");
        assert_eq!(apply("cat", "$$", false, "cat"), "$");
        assert_eq!(apply("cat", "$&", false, "cat"), "cat");
        assert_eq!(apply("cat", "$foo", false, "cat"), "$foo");
        assert_eq!(apply(".", "$1", false, "a.b"), "a$1b");
        assert_eq!(apply("a", "$1", false, "banana"), "b$1n$1n$1");
        assert_eq!(apply("ab", "$& $$", false, "ab ab"), "ab $ ab $");
    }

    #[test]
    fn regex_replacement_follows_ecmascript_get_substitution() {
        let haystack = "preMATCHpost";
        assert_eq!(apply("MATCH", "$$", true, haystack), "pre$post");
        assert_eq!(apply("MATCH", "$&", true, haystack), "preMATCHpost");
        assert_eq!(apply("MATCH", "$`", true, haystack), "preprepost");
        assert_eq!(apply("MATCH", "$'", true, haystack), "prepostpost");
        assert_eq!(apply("(MATCH)", "$1", true, haystack), "preMATCHpost");
        assert_eq!(apply("MATCH", "$foo", true, haystack), "pre$foopost");
        assert_eq!(apply("MATCH", "end$", true, haystack), "preend$post");
        assert_eq!(apply("(a)|(b)", "[$1]", true, "b"), "[]");
        assert_eq!(apply("(a+)", "$9", true, "aaa"), "$9");
        assert_eq!(apply("(a+)", "$0", true, "aaa"), "$0");
        assert_eq!(apply("(a+)", "$01", true, "aaa"), "aaa");
        assert_eq!(apply("(a+)", "$<unknown>", true, "aaa"), "$<unknown>");

        assert_eq!(apply("(.)(.)", "$12", true, "ab"), "a2");
        assert_eq!(apply("(.)(.)(.)", "$12", true, "abc"), "a2");
        let twelve = "(.)".repeat(12);
        assert_eq!(apply(&twelve, "$12", true, "abcdefghijkl"), "l");
        assert_eq!(apply(&twelve, "$10", true, "abcdefghijkl"), "j");
        assert_eq!(apply(&twelve, "$1", true, "abcdefghijkl"), "a");
        assert_eq!(apply("(.)", "$12", true, "ab"), "a2b2");

        assert_eq!(apply("a", "$&!", true, "banana"), "ba!na!na!");
        assert_eq!(apply("(a)", "[$1]", true, "aa"), "[a][a]");
        assert_eq!(
            apply("ab", "$$-$&-$`-$'", true, "ab ab"),
            "$-ab-- ab $-ab-ab -"
        );

        assert_eq!(
            apply(
                "(?<first>ab)?(?<second>cd)",
                "[$<first>][$<second>][$<nope>]",
                true,
                "cd"
            ),
            "[][cd][]"
        );
        // `(?P<name>…)` is Python/Rust syntax, not ECMAScript.
        assert!(validate_find_pattern("(?P<word>foo)").is_err());
    }

    #[test]
    fn regex_uses_javascript_ascii_classes_line_terminators_and_empty_matches() {
        assert_eq!(apply(r"[\d]", "x", true, "1٢"), "x٢");
        assert_eq!(apply(r"\w", "x", true, "é_"), "éx");
        assert_eq!(apply(r"\s", "x", true, "\u{feff}\u{0085}"), "x\u{0085}");
        assert_eq!(apply(".", "x", true, "a\r\u{2028}"), "x\r\u{2028}");
        assert_eq!(apply(r"\bcat\b", "dog", true, "écaté"), "édogé");
        assert_eq!(apply(r"[\b]", "x", true, "a\u{0008}"), "ax");
        assert_eq!(apply("a*", "x", true, "a"), "xx");
    }

    #[test]
    fn regex_supports_ecmascript_lookaround_backreferences_and_utf16_units() {
        assert_eq!(apply(r"(?<=a)b", "#", true, "ab cb"), "a# cb");
        assert_eq!(apply(r"([\w])\1", "[$1]", true, "aabbéé"), "[a][b]éé");
        assert_eq!(apply(r"\uD83D", "#", true, "😀"), "#\u{fffd}");
        assert!(validate_find_pattern("[").is_err());
        assert!(validate_find_pattern(r"(?<n>a)\k<n>").is_ok());
    }

    #[test]
    fn batch_filename_and_text_use_ecmascript_character_classes() {
        let rule = compile_filename_extractor("\u{feff}%track% - %title%").unwrap();
        assert!(rule.regex.is_match("01 - 标题"));
        assert!(!rule.regex.is_match("٠١ - 标题"));
        assert!(!rule.regex.is_match("01 - title\u{2028}continued"));
        assert_eq!(
            transform_case("alpha\u{feff}BETA\u{0085}GAMMA", CaseMode::Title),
            "Alpha Beta\u{0085}gamma"
        );
        assert_eq!(transform_case("𐐨TITLE", CaseMode::Sentence), "𐐨title");
    }

    #[test]
    fn batch_normalization_keeps_multiplicity_in_the_first_tag() {
        let raw = BTreeMap::from([
            (
                "ALBUM ARTIST".into(),
                vec!["A".into(), "A".into(), "".into()],
            ),
            (
                "ALBUMARTIST".into(),
                vec!["A".into(), "B".into(), "B".into()],
            ),
        ]);
        assert_eq!(normalize_track_props(&raw)["ALBUMARTIST"], ["A", "A", "B"]);
    }
}
