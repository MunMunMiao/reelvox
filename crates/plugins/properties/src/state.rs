use std::collections::BTreeMap;

use rv_core::TabRecord;
use rv_plugin_api::decode_state;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub const PROPERTIES_PLUGIN: &str = "properties";

/// Unified 3-tab selector for the foobar2000-style Properties inspector (`元数据 | 文件详情 | 封面`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PropertiesSubTab {
    #[default]
    Metadata,
    FileDetails,
    Cover,
}

impl PropertiesSubTab {
    pub const fn index(self) -> usize {
        match self {
            Self::Metadata => 0,
            Self::FileDetails => 1,
            Self::Cover => 2,
        }
    }

    pub const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::FileDetails,
            2 => Self::Cover,
            _ => Self::Metadata,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PropertiesTabState {
    pub track_ids: Vec<i64>,
    pub worklist_id: Option<i64>,
    pub mode: PropertiesMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_tab: Option<PropertiesSubTab>,
    pub single_sub_tab: SingleSubTab,
    pub batch_sub_tab: BatchSubTab,
    #[serde(deserialize_with = "decode_draft")]
    pub draft: Option<PersistedTrackDraft>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedTrackDraft {
    track_id: i64,
    #[serde(flatten)]
    primary: TrackDraftVersion,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    alternatives: Vec<TrackDraftVersion>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct TrackDraftVersion {
    pub(crate) fields: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    edit: Option<DraftEdit>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct DraftEdit {
    writer: Uuid,
    version: Uuid,
}

impl TrackDraftVersion {
    pub(crate) fn edited(writer: Uuid, fields: BTreeMap<String, String>) -> Self {
        Self {
            fields,
            edit: Some(DraftEdit {
                writer,
                version: Uuid::new_v4(),
            }),
        }
    }

    fn writer(&self) -> Option<Uuid> {
        self.edit.as_ref().map(|edit| edit.writer)
    }
}

impl PersistedTrackDraft {
    fn versions(&self) -> impl Iterator<Item = &TrackDraftVersion> {
        std::iter::once(&self.primary).chain(&self.alternatives)
    }

    pub(crate) fn owned_by(&self, writer: Uuid) -> Option<&TrackDraftVersion> {
        self.versions().find(|draft| draft.writer() == Some(writer))
    }

    pub(crate) fn has_alternatives(&self) -> bool {
        !self.alternatives.is_empty()
    }

    pub(crate) fn has_edits(&self) -> bool {
        self.versions()
            .any(|draft| draft.edit.is_some() || !draft.fields.is_empty())
    }
}

fn decode_draft<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<PersistedTrackDraft>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).ok())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PropertiesMode {
    View,
    #[default]
    Edit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SingleSubTab {
    #[default]
    Common,
    AllTags,
    File,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BatchSubTab {
    #[default]
    Common,
    Cover,
    Rules,
}

impl PropertiesTabState {
    pub fn from_record(record: &TabRecord) -> Option<Self> {
        if record.plugin != PROPERTIES_PLUGIN {
            return None;
        }
        let state: Self = decode_state(&record.state);
        if state.track_ids.iter().any(|&id| id <= 0) || state.worklist_id.is_some_and(|id| id <= 0)
        {
            tracing::warn!(tab_id = %record.id, "invalid properties tab IDs");
            return Some(Self::default());
        }
        Some(state)
    }

    pub fn effective_sub_tab(&self) -> PropertiesSubTab {
        if let Some(sub) = self.sub_tab {
            return sub;
        }
        if self.single_track_id().is_some() {
            match self.single_sub_tab {
                SingleSubTab::File => PropertiesSubTab::FileDetails,
                SingleSubTab::Common | SingleSubTab::AllTags => PropertiesSubTab::Metadata,
            }
        } else {
            match self.batch_sub_tab {
                BatchSubTab::Cover => PropertiesSubTab::Cover,
                BatchSubTab::Common | BatchSubTab::Rules => PropertiesSubTab::Metadata,
            }
        }
    }

    pub fn set_effective_sub_tab(&mut self, sub: PropertiesSubTab) {
        self.sub_tab = Some(sub);
        self.single_sub_tab = match sub {
            PropertiesSubTab::Metadata | PropertiesSubTab::Cover => SingleSubTab::Common,
            PropertiesSubTab::FileDetails => SingleSubTab::File,
        };
        self.batch_sub_tab = match sub {
            PropertiesSubTab::Cover => BatchSubTab::Cover,
            PropertiesSubTab::Metadata | PropertiesSubTab::FileDetails => BatchSubTab::Common,
        };
    }

    pub(crate) fn single_track_id(&self) -> Option<i64> {
        let first = *self.track_ids.first()?;
        (first > 0 && self.track_ids.iter().all(|&id| id == first)).then_some(first)
    }

    pub(crate) fn bound_draft(&self) -> Option<&PersistedTrackDraft> {
        let track_id = self.single_track_id()?;
        self.draft
            .as_ref()
            .filter(|draft| draft.track_id == track_id)
    }

    pub(crate) fn selected_version(&self, writer: Uuid) -> Option<&TrackDraftVersion> {
        let draft = self.bound_draft()?;
        Some(draft.owned_by(writer).unwrap_or(&draft.primary))
    }

    pub(crate) fn replace_draft_version(
        &mut self,
        previous: Option<&TrackDraftVersion>,
        replacement: Option<TrackDraftVersion>,
    ) -> bool {
        let Some(track_id) = self.single_track_id() else {
            return false;
        };
        let mut versions = self
            .bound_draft()
            .into_iter()
            .flat_map(PersistedTrackDraft::versions)
            .cloned()
            .collect::<Vec<_>>();
        if let Some(previous) = previous {
            let Some(index) = versions.iter().position(|draft| draft == previous) else {
                return false;
            };
            versions.remove(index);
        }
        versions.extend(replacement);
        versions.sort_by_key(|draft| (draft.writer().is_none(), draft.writer()));
        let mut versions = versions.into_iter();
        self.draft = versions.next().map(|primary| PersistedTrackDraft {
            track_id,
            primary,
            alternatives: versions.collect(),
        });
        true
    }
}
