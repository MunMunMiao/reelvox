//! Backend push events. Wire shape is `{ "topic", "payload" }`.

use crate::ids::{LibraryChangeReason, McpConnectionState, SettingsKey};
use crate::locale::Locale;
use crate::menu_action::MenuAction;
use crate::workspace::WorkspaceState;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryChangedPayload {
    pub reason: LibraryChangeReason,
    pub track_ids: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsChangedPayload {
    pub keys: Vec<SettingsKey>,
    /// [`crate::SettingsSnapshot::revision`] of the write that changed `keys`. A reader that
    /// has already applied this revision (or a newer one) has nothing to re-read.
    #[serde(default)]
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceChangedPayload {
    pub workspace: WorkspaceState,
    pub sender_window_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuitRequestedPayload {
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpStatusPayload {
    pub server_id: i64,
    pub state: McpConnectionState,
    pub tool_count: i64,
    #[serde(deserialize_with = "Option::deserialize")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatusPayload {
    pub active_streams: i64,
    pub running_conversation_ids: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuActionPayload {
    pub action: MenuAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageViewerShowPayload {
    pub src: String,
    pub title: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::wire::present"
    )]
    pub subtitle: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::wire::present"
    )]
    pub locale: Option<Locale>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::wire::present"
    )]
    pub vibrancy: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ImageViewerHidePayload {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocateTrackPayload {
    pub track_id: i64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::wire::present"
    )]
    pub worklist_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TranscodeQueueChangedPayload {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "topic", content = "payload")]
pub enum BackendEvent {
    #[serde(rename = "library:changed")]
    LibraryChanged(LibraryChangedPayload),
    #[serde(rename = "settings:changed")]
    SettingsChanged(SettingsChangedPayload),
    #[serde(rename = "workspace:changed")]
    WorkspaceChanged(WorkspaceChangedPayload),
    #[serde(rename = "quit:requested")]
    QuitRequested(QuitRequestedPayload),
    #[serde(rename = "mcp:status")]
    McpStatus(McpStatusPayload),
    #[serde(rename = "agent:status")]
    AgentStatus(AgentStatusPayload),
    #[serde(rename = "menu:action")]
    MenuAction(MenuActionPayload),
    #[serde(rename = "image-viewer:show")]
    ImageViewerShow(ImageViewerShowPayload),
    #[serde(rename = "image-viewer:hide")]
    ImageViewerHide(ImageViewerHidePayload),
    #[serde(rename = "windows:locateTrack")]
    WindowsLocateTrack(LocateTrackPayload),
    #[serde(rename = "transcode:queueChanged")]
    TranscodeQueueChanged(TranscodeQueueChangedPayload),
}
