use super::*;

/// Chat dock pane bound to the tab that was mounting when it was created.
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "The pane is exposed to plugin integration tests"
    )
)]
pub struct ChatView {
    pub(super) host: PluginHost,
    pub(super) app: Arc<AppService>,
    pub(super) tab_id: Option<SharedString>,
    pub chat: ChatTabState,
    pub tab_title: String,
    pub(super) providers: Vec<ProviderSummary>,
    pub skills: Vec<SkillSummary>,
    pub mcp: Vec<McpServerStatus>,
    pub(super) mcp_tools: Vec<rv_core::McpToolInfo>,
    pub conversations: Vec<ConversationSummary>,
    pub conversation: ConversationView,
    pub(super) conversations_epoch: u64,
    pub catalog_loaded: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub(super) render_count: usize,
    pub(super) run_generation: u64,
    pub local_runs: HashMap<Option<i64>, LocalRun>,
    pub(super) observed_streams: HashMap<String, i64>,
    pub(super) retry_creation: Option<AgentStreamStartParams>,
    #[cfg(any(test, feature = "test-support"))]
    pub start_gate: Option<tokio::sync::oneshot::Receiver<()>>,
    #[cfg(any(test, feature = "test-support"))]
    pub rename_gate: Option<tokio::sync::oneshot::Receiver<()>>,
    /// Streams this pane started through `start_agent_stream_with_channel`.
    /// Broadcast copies of those streams are ignored once the id is known.
    pub(super) direct_streams: HashSet<String>,
    pub(super) ended_streams: HashSet<String>,
    pub(super) running: Vec<i64>,
    pub(super) error_copied: bool,
    pub(super) queue_seq: u64,
    pub attach_selected_tracks: bool,
    pub attach_playing_track: bool,
    pub attach_worklist_summary: bool,
    pub attached_files: Vec<AttachedFile>,
    pub(super) busy_action: bool,
    pub(super) compacting: bool,
    pub history_open: bool,
    pub history_focus: FocusHandle,
    pub chat_focus: FocusHandle,
    pub(super) history_menu_focus: FocusHandle,
    /// Cancel of the armed delete confirmation, focused when the row arms.
    pub(super) delete_cancel_focus: FocusHandle,
    pub(super) history_scroll: ScrollHandle,
    pub(super) rename_form_focus: FocusHandle,
    pub(super) model_focus: FocusHandle,
    pub(super) model_menu_focus: FocusHandle,
    pub(super) plus_focus: FocusHandle,
    pub transcript_focus: FocusHandle,
    pub(super) delete_armed: bool,
    pub rename_open: bool,
    pub plus_open: bool,
    pub model_open: bool,
    pub(super) force_skill_picker: bool,
    pub(super) slash_dismissed: bool,
    pub(super) skill_cursor: usize,
    pub(super) skill_scroll: ScrollHandle,
    pub(super) diff_state: HashMap<i64, DiffFetch>,
    pub(super) diff_rev: u64,
    pub(super) locating_track: Option<LocateTrack>,
    pub(super) undone_batches: HashSet<i64>,
    pub(super) undo_busy: HashSet<i64>,
    pub composer: Entity<TextareaState>,
    pub rename: Entity<InputState>,
    pub(super) composer_ime: Composition,
    pub(super) rename_ime: Composition,
    pub(super) composer_focused: bool,
    pub(super) rename_focused: bool,
    pub(super) suppress_draft: bool,
    pub(super) pending_composer: Option<String>,
    pub(super) pending_rename: Option<String>,
    pub(super) draft_dirty: bool,
    pub(super) draft_save_seq: u64,
    pub(super) restore_history_focus: bool,
    pub(super) catalog_gen: u64,
    pub(super) copied_reply: Option<String>,
    pub(super) copied_user: Option<String>,
    pub(super) copied_code: HashMap<String, Instant>,
    pub(super) copy_generation: u64,
    pub(super) pane_width: std::rc::Rc<std::cell::Cell<Option<f32>>>,
    pub(super) markdown_image_source: Option<MarkdownImageSource>,
    pub(super) _host_events: Subscription,
    pub(super) _composer_sub: Subscription,
    pub(super) _rename_sub: Subscription,
    pub(super) _composer_ime: Subscription,
    pub(super) _rename_ime: Subscription,
    pub(super) _escape_keys: Subscription,
    pub(super) _release: Subscription,
}

rv_core::impl_debug_non_exhaustive!(ChatView);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LocateTrack {
    ResolvingWorklist(i64),
    LocatingInLibrary(i64),
}

/// A follow-up waiting for the active run to finish.
#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Inspected by plugin integration tests")
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedPrompt {
    pub id: u64,
    pub text: String,
}

/// An image or text file attached to the next prompt from the composer `+` menu.
#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Inspected by plugin integration tests")
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachedFile {
    pub name: String,
    pub path: String,
    pub content_snippet: Option<String>,
    pub is_image: bool,
}
