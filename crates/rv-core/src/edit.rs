//! Tag edits, batch rules, and transcode contracts.

use crate::audio::DitherMode;
use crate::ids::{
    BatchEditWarningKind, CaseMode, EditSource, TranscodeOutcomeStatus, TranscodePresetId,
};
use crate::wire::wire_structs;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SelectionSharedField {
    Same { value: String },
    Empty,
    Mixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SelectionCoverKind {
    Same,
    Mixed,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum FieldAction {
    Keep,
    Clear,
    Set { values: Vec<String> },
}

pub fn normalize_tag_key(raw: &str) -> String {
    let key = raw
        .trim_matches(crate::is_ecmascript_whitespace)
        .to_uppercase();
    match key.as_str() {
        "YEAR" => "DATE".into(),
        "ALBUM ARTIST" | "ALBUM_ARTIST" => "ALBUMARTIST".into(),
        "TOTALTRACKS" | "TRACK_TOTAL" => "TRACKTOTAL".into(),
        "TOTALDISCS" | "DISC_TOTAL" => "DISCTOTAL".into(),
        "TRACK_NO" => "TRACKNUMBER".into(),
        "DISC_NO" => "DISCNUMBER".into(),
        _ => key,
    }
}

fn edit_fields<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, FieldAction>, D::Error> {
    let raw = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
    let mut fields = BTreeMap::new();
    let mut aliases = HashMap::new();
    // Resolve conflicting aliases in JSON order before storing the unordered contract.
    for (name, value) in raw {
        let action = FieldAction::deserialize(value).map_err(serde::de::Error::custom)?;
        let key = normalize_tag_key(&name);
        if matches!(action, FieldAction::Keep) && aliases.contains_key(&key) {
            continue;
        }
        if let Some(previous) = aliases.insert(key, name.clone()) {
            fields.remove(&previous);
        }
        fields.insert(name, action);
    }
    Ok(fields)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum CoverEdit {
    #[serde(rename = "keep")]
    Keep,
    #[serde(rename = "clear")]
    Clear,
    #[serde(rename = "set_base64")]
    SetBase64 { base64: String },
    #[serde(rename = "set_file")]
    SetFile { path: String },
    #[serde(rename = "copy_from_track", rename_all = "camelCase")]
    CopyFromTrack { source_track_id: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum BatchRule {
    #[serde(rename = "auto_number", rename_all = "camelCase")]
    AutoNumber {
        start: i64,
        pad_width: i64,
        write_total: bool,
        reset_per_disc: bool,
    },
    #[serde(rename = "find_replace", rename_all = "camelCase")]
    FindReplace {
        fields: Vec<String>,
        pattern: String,
        replacement: String,
        regex: bool,
        case_sensitive: bool,
    },
    #[serde(rename = "text_cleanup", rename_all = "camelCase")]
    TextCleanup {
        fields: Vec<String>,
        trim: bool,
        collapse_spaces: bool,
        case_mode: CaseMode,
    },
    #[serde(rename = "filename_extract")]
    FilenameExtract { pattern: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TranscodeTargetBitDepth {
    Int16,
    Int24,
    Float32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TranscodeMasteringOptions {
    pub target_sample_rate_hz: Option<u32>,
    pub target_bit_depth: Option<TranscodeTargetBitDepth>,
    pub dither_mode: Option<DitherMode>,
    pub dsd_pcm_gain_db: i8,
    pub bake_active_dsp: bool,
}

impl Default for TranscodeMasteringOptions {
    fn default() -> Self {
        Self {
            target_sample_rate_hz: None,
            target_bit_depth: None,
            dither_mode: None,
            dsd_pcm_gain_db: 6,
            bake_active_dsp: false,
        }
    }
}

wire_structs! {
    camel eq pub struct SelectionCoverSummary {
        kind: SelectionCoverKind, @null sample_track_id: i64, @null preview_url: String,
    }
    camel eq pub struct SelectionSummary {
        count: i64, total_duration_ms: i64, by_container: BTreeMap<String, i64>,
        cover: SelectionCoverSummary, shared_fields: BTreeMap<String, SelectionSharedField>,
    }
    camel eq pub struct TrackEditPlan {
        track_id: i64,
        #[serde(deserialize_with = "edit_fields")] fields: BTreeMap<String, FieldAction>,
        @opt cover: CoverEdit,
    }
    plain eq pub struct UnsavedWarning { #[serde(rename = "trackId")] track_id: i64, fields: Vec<String> }
    camel eq pub struct ApplyEditsResult {
        batch_id: i64, updated_track_ids: Vec<i64>, unsaved_warnings: Vec<UnsavedWarning>,
    }
    plain eq pub struct FieldDiff { key: String, before: Vec<String>, after: Vec<String> }
    camel eq pub struct EditBatchDiffItem {
        track_id: i64, path: String, diffs: Vec<FieldDiff>, cover_changed: bool,
        /// The track's `TITLE` after the edit (before it, when the edit cleared it); `None` when
        /// the track has none.
        #[serde(default, skip_serializing_if = "Option::is_none")] title: Option<String>,
    }
    camel eq pub struct EditBatchDiff {
        batch_id: i64, source: EditSource, summary: String, created_at: String,
        @null undone_at: String, items: Vec<EditBatchDiffItem>,
    }
    camel eq pub struct BatchEditRequest {
        worklist_id: i64, track_ids: Vec<i64>,
        #[serde(deserialize_with = "edit_fields")] fields: BTreeMap<String, FieldAction>,
        rules: Vec<BatchRule>, @opt cover: CoverEdit, @opt summary: String,
    }
    plain eq pub struct BatchEditWarning {
        #[serde(rename = "trackId")] track_id: i64, kind: BatchEditWarningKind, message: String,
    }
    plain eq pub struct BatchEditPreview {
        items: Vec<EditBatchDiffItem>, warnings: Vec<BatchEditWarning>,
    }
    camel eq pub struct UpdateTagsInput {
        @opt source: EditSource, summary: String, edits: Vec<TrackEditPlan>,
    }
    camel eq pub struct SetCoverInput {
        @opt source: EditSource, summary: String, track_ids: Vec<i64>, cover: CoverEdit,
    }
    camel eq pub struct UndoBatchParams { batch_id: i64 }
    camel eq pub struct UndoBatchResult { batch_id: i64, restored_track_ids: Vec<i64> }
    camel eq pub struct TranscodePreset {
        id: TranscodePresetId, container: String, codec: String, extension: String,
        @null bitrate_kbps: i64, variable_bitrate: bool, lossless: bool, carries_cover: bool,
    }
    camel eq pub struct TranscodeOutcome {
        track_id: i64, source_path: String, @null output_path: String,
        status: TranscodeOutcomeStatus, @null error_message: String,
    }
    plain eq pub struct TranscodeTracksResult {
        completed: i64, failed: i64, skipped: i64, outcomes: Vec<TranscodeOutcome>,
    }
    camel eq pub struct TranscodeStartParams {
        worklist_id: i64, track_ids: Vec<i64>, preset_id: TranscodePresetId, @opt dest_dir: String,
        @opt mastering: TranscodeMasteringOptions,
    }
}
