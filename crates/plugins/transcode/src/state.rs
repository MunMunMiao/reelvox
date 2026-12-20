use gpui_kit::App;
use rv_core::{TabRecord, TranscodeConflictPolicy, TranscodeMasteringOptions, TranscodePresetId};
use rv_plugin_api::{PluginHost, tab_store::tab_store};
use serde::{Deserialize, Serialize};

struct WarnedInvalidState;

/// Persisted state for the standalone `transcode.dispatch` tool window.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TranscodeDispatchState {
    pub preset_id: TranscodePresetId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_config_id: Option<String>,
    #[serde(default)]
    pub conflict_policy: TranscodeConflictPolicy,
    pub dest_dir: String,
    pub target_track_ids: Vec<i64>,
    pub worklist_id: Option<i64>,
    pub mastering: TranscodeMasteringOptions,
    pub mastering_open: bool,
}

impl TranscodeDispatchState {
    pub(crate) fn from_record(record: &TabRecord, host: &PluginHost, cx: &mut App) -> Self {
        if record.state.is_null() {
            return Self::default();
        }
        if let Ok(state) = Self::deserialize(&record.state)
            && state.target_track_ids.iter().all(|&id| id > 0)
            && state.worklist_id.is_none_or(|id| id > 0)
        {
            return state;
        }
        let warnings = tab_store::<WarnedInvalidState>(host, cx);
        if !warnings.read(cx).entries.contains_key(record.id.as_str()) {
            tracing::warn!(tab_id = %record.id, "invalid transcode tab state, using defaults");
            warnings.update(cx, |warnings, _| {
                warnings
                    .entries
                    .insert(record.id.clone().into(), WarnedInvalidState);
            });
        }
        Self::default()
    }
}
