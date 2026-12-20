//! Backend push events. Wire shape is `{ "topic", "payload" }`.

use crate::ids::{LibraryChangeReason, McpConnectionState, SettingsKey};
use crate::locale::Locale;
use crate::menu_action::MenuAction;
use crate::wire::wire_structs;
use crate::workspace::WorkspaceState;
use serde::{Deserialize, Serialize};

wire_structs! {
    camel eq pub struct LibraryChangedPayload { reason: LibraryChangeReason, track_ids: Vec<i64> }
    plain eq pub struct SettingsChangedPayload {
        keys: Vec<SettingsKey>,
        /// [`crate::SettingsSnapshot::revision`] of the write that changed `keys`.
        #[serde(default)] revision: u64,
    }
    camel eq pub struct WorkspaceChangedPayload { workspace: WorkspaceState, sender_window_id: String }
    camel eq pub struct QuitRequestedPayload { request_id: String }
    camel eq pub struct McpStatusPayload {
        server_id: i64, state: McpConnectionState, tool_count: i64, @null last_error: String,
    }
    camel eq pub struct AgentStatusPayload { active_streams: i64, running_conversation_ids: Vec<i64> }
    plain eq pub struct MenuActionPayload { action: MenuAction }
    plain eq pub struct ImageViewerShowPayload {
        src: String, title: String, @opt subtitle: String, @opt locale: Locale, @opt vibrancy: bool,
    }
    #[derive(Default)]
    plain eq pub struct ImageViewerHidePayload {}
    camel eq pub struct LocateTrackPayload { track_id: i64, @opt worklist_id: i64 }
    #[derive(Default)]
    plain eq pub struct TranscodeQueueChangedPayload {}
    #[derive(Default)]
    plain eq pub struct ForensicsQueueChangedPayload {}
}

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
    #[serde(rename = "forensics:queueChanged")]
    ForensicsQueueChanged(ForensicsQueueChangedPayload),
}
