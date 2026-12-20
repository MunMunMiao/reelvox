//! Process-wide application service: database, capabilities, playback, agent, telemetry, and shell.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, UNIX_EPOCH};

use rv_ai::{
    AgentService, ChatPersistence, LibraryToolsDeps, McpManager, ProvidersRepository,
    SkillsService, wire_end,
};
use rv_audio::{
    AudioPlayer, AudioPlayerConfig, AudioTrackSource, CoverCache, PlaybackCache, TrackResolveError,
};
use rv_core::{
    AgentStreamStartParams, AgentStreamWireEvent, AppCapabilities, AppInfo,
    AudioOutputCapabilities, BackendEvent, CacheStatus, ImageViewerHidePayload,
    ImageViewerShowPayload, InvocationMetricsRegistry, LibraryChangeReason, LibraryChangedPayload,
    LocateTrackPayload, MetricOp, PlayableInfo, QuitGuardState, QuitRequestedPayload,
    ResolvedAudio, ResolvedCover, RpcErrorCode, RpcErrorPayload, SettingsKey, SkillRefreshSchedule,
    SkillSourceKind, SupportedPlatform, TelemetrySnapshot, TrackDetail, TranscodeConflictPolicy,
    TranscodePresetConfig, TranscodeTargetFormat, WindowDecorationsMode, WorklistSummary,
    WorkspaceChangedPayload,
};
use rv_db::{
    ColumnPresetsService, LibraryDatabase, LibraryRepository, SettingsService,
    SettingsUpdateResult, TrackQueryOptions,
};
use rv_media::{ToolVersions, WatchedFolderWatcher};
use rv_secrets::{AesGcmCipher, AppLogger, OsKeyringCipher, SecretCipher, SecretStore};
use rv_taglib::TaglibExecutor;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::error::{internal_error, invalid_argument, map_domain_error_to_rpc, not_found, rpc};
use crate::forensics_queue::{ForensicsQueueService, SidecarOverrides};
use crate::library_session::LibrarySession;
use crate::logging::{init_tracing, write_frontend_log};
use crate::media_ops::{AppMediaOps, MediaOperations, MediaProgress};
use crate::playback_controller::PlaybackController;
use crate::shell::{
    DesktopShellHooks, HeadlessDesktopShellHooks, ProductionDesktopShellHooks, QuitGuard,
    is_safe_external_url,
};
use crate::spectrogram_ops::SpectrogramCache;
use crate::transcode_queue::{EnqueueTranscodeInput, TranscodeJobRecord, TranscodeQueueService};
use crate::transport::PlayerTransport;
use crate::validate::stream_params;
use crate::worker::{
    WorkerCounts, WorkerExecutable, WorkerMode, WorkerPoolConfig, WorkerSupervisor,
};

const QUIT_ACK_TIMEOUT: Duration = Duration::from_millis(2_000);

/// Cipher used by a real desktop process. Tests pass [`AesGcmCipher`] instead.
pub fn desktop_secret_cipher() -> Arc<dyn SecretCipher> {
    Arc::new(OsKeyringCipher::new())
}

/// Pure Wayland Client-Side Decorations (CSD) vs Server-Side Decorations (SSD) detector.
///
/// On Linux, Wayland sessions (`WAYLAND_DISPLAY` non-empty or `XDG_SESSION_TYPE=wayland`)
/// default to `WindowDecorationsMode::Client` unless overridden by runtime compositor negotiation,
/// whereas X11, macOS, and Windows default to `WindowDecorationsMode::Server`.
pub fn detect_window_decorations_mode_from_env(
    platform: SupportedPlatform,
    wayland_display: Option<&str>,
    xdg_session_type: Option<&str>,
) -> WindowDecorationsMode {
    match platform {
        SupportedPlatform::Linux => {
            let has_wayland_display = wayland_display.is_some_and(|val| !val.trim().is_empty());
            let is_wayland_session =
                xdg_session_type.is_some_and(|val| val.trim().eq_ignore_ascii_case("wayland"));
            let is_explicit_x11 =
                xdg_session_type.is_some_and(|val| val.trim().eq_ignore_ascii_case("x11"));
            if has_wayland_display || (is_wayland_session && !is_explicit_x11) {
                WindowDecorationsMode::Client
            } else {
                WindowDecorationsMode::Server
            }
        }
        SupportedPlatform::Darwin | SupportedPlatform::Win32 => WindowDecorationsMode::Server,
    }
}

fn detect_host_window_decorations_mode(platform: SupportedPlatform) -> WindowDecorationsMode {
    let wayland_display = std::env::var("WAYLAND_DISPLAY").ok();
    let xdg_session_type = std::env::var("XDG_SESSION_TYPE").ok();
    detect_window_decorations_mode_from_env(
        platform,
        wayland_display.as_deref(),
        xdg_session_type.as_deref(),
    )
}

/// How [`AppService::open`] wires the process.
pub struct AppServiceConfig {
    pub db_path: Option<PathBuf>,
    pub data_dir: PathBuf,
    pub logs_dir: Option<PathBuf>,
    pub diagnostics_dir: Option<PathBuf>,
    pub app_version: String,
    pub secret_cipher: Option<Arc<dyn SecretCipher>>,
    pub shell_hooks: Option<Arc<dyn DesktopShellHooks>>,
    pub capabilities_override: Option<AppCapabilities>,
    pub headless_audio: bool,
    pub worker_mode: WorkerMode,
    pub worker_executable: Option<WorkerExecutable>,
    pub worker_pool_config: WorkerPoolConfig,
}

rv_core::impl_debug_non_exhaustive!(
    AppServiceConfig,
    db_path,
    data_dir,
    logs_dir,
    diagnostics_dir,
    app_version,
    capabilities_override,
    headless_audio,
    worker_mode,
    worker_pool_config
);

impl AppServiceConfig {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        Self {
            db_path: Some(data_dir.join("library.db")),
            data_dir,
            logs_dir: None,
            diagnostics_dir: None,
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            secret_cipher: None,
            shell_hooks: None,
            capabilities_override: None,
            headless_audio: false,
            worker_mode: WorkerMode::Subprocess,
            worker_executable: None,
            worker_pool_config: WorkerPoolConfig::default(),
        }
    }

    pub fn for_testing(data_dir: impl Into<PathBuf>) -> Self {
        let mut config = Self::new(data_dir);
        config.secret_cipher = Some(Arc::new(AesGcmCipher::generate()));
        config.shell_hooks = Some(Arc::new(HeadlessDesktopShellHooks::default()));
        config.headless_audio = true;
        if std::env::var_os("RV_WORKER_PATH").is_none() {
            config.worker_mode = WorkerMode::InProcess;
        }
        config
    }

    pub fn in_memory_for_testing(data_dir: impl Into<PathBuf>) -> Self {
        let mut config = Self::for_testing(data_dir);
        config.db_path = None;
        config
    }
}

/// One queued event. `LibraryChanged` keeps a running id set so merging N events with M ids
/// in total costs O(M), not O(N·M).
enum QueuedEvent {
    Library {
        reason: LibraryChangeReason,
        track_ids: Vec<i64>,
        /// `None` until a second event merges in, then every id in `track_ids`.
        seen: Option<HashSet<i64>>,
    },
    /// Boxed: `BackendEvent` is several hundred bytes, the library variant a few dozen.
    Other(Box<BackendEvent>),
}

impl QueuedEvent {
    fn into_event(self) -> BackendEvent {
        match self {
            Self::Library {
                reason, track_ids, ..
            } => BackendEvent::LibraryChanged(LibraryChangedPayload { reason, track_ids }),
            Self::Other(event) => *event,
        }
    }
}

/// Events waiting for the outermost batch scope to end. Slots of superseded workspace
/// updates become `None`, so the indexes below stay valid and every merge is O(1).
#[derive(Default)]
struct EventBatchState {
    depth: usize,
    queued: Vec<Option<QueuedEvent>>,
    library_slots: HashMap<LibraryChangeReason, usize>,
    settings_slot: Option<usize>,
    workspace_slots: HashMap<String, usize>,
}

impl EventBatchState {
    fn push(&mut self, event: QueuedEvent) -> usize {
        self.queued.push(Some(event));
        self.queued.len() - 1
    }

    fn drain(&mut self) -> Vec<BackendEvent> {
        self.library_slots.clear();
        self.settings_slot = None;
        self.workspace_slots.clear();
        self.queued
            .drain(..)
            .flatten()
            .map(QueuedEvent::into_event)
            .collect()
    }
}

struct EventBatcher {
    fast_depth: AtomicUsize,
    state: Mutex<EventBatchState>,
}

impl EventBatcher {
    fn new() -> Self {
        Self {
            fast_depth: AtomicUsize::new(0),
            state: Mutex::new(EventBatchState::default()),
        }
    }

    fn enter(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.depth += 1;
        self.fast_depth.store(state.depth, Ordering::Release);
    }

    fn exit_and_flush(
        &self,
        tx: &broadcast::Sender<BackendEvent>,
        telemetry: &InvocationMetricsRegistry,
    ) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.depth = state.depth.saturating_sub(1);
        if state.depth == 0 {
            let events = state.drain();
            if !events.is_empty() {
                let count = events.len() as u64;
                for event in events {
                    let _ = tx.send(event);
                }
                telemetry.record_event_emitted(count);
                telemetry.record_event_batch_flush();
            }
            self.fast_depth.store(0, Ordering::Release);
        } else {
            self.fast_depth.store(state.depth, Ordering::Release);
        }
    }

    fn dispatch_or_coalesce(
        &self,
        tx: &broadcast::Sender<BackendEvent>,
        event: BackendEvent,
        telemetry: &InvocationMetricsRegistry,
    ) {
        if self.fast_depth.load(Ordering::Acquire) == 0 {
            let _ = tx.send(event);
            telemetry.record_event_emitted(1);
            return;
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if state.depth == 0 {
            drop(state);
            let _ = tx.send(event);
            telemetry.record_event_emitted(1);
            return;
        }
        Self::coalesce_into(&mut state, event, telemetry);
    }

    fn coalesce_into(
        state: &mut EventBatchState,
        event: BackendEvent,
        telemetry: &InvocationMetricsRegistry,
    ) {
        match event {
            BackendEvent::LibraryChanged(incoming) => {
                let slot = state.library_slots.get(&incoming.reason).copied();
                if let Some(Some(QueuedEvent::Library {
                    track_ids, seen, ..
                })) = slot.and_then(|slot| state.queued.get_mut(slot))
                {
                    // An empty list means "refresh everything" and absorbs any later ids.
                    if track_ids.is_empty() || incoming.track_ids.is_empty() {
                        track_ids.clear();
                        *seen = None;
                    } else {
                        let seen = seen.get_or_insert_with(|| track_ids.iter().copied().collect());
                        for id in incoming.track_ids {
                            if seen.insert(id) {
                                track_ids.push(id);
                            }
                        }
                    }
                    telemetry.record_event_coalesced(1);
                    return;
                }
                let reason = incoming.reason;
                let slot = state.push(QueuedEvent::Library {
                    reason,
                    track_ids: incoming.track_ids,
                    seen: None,
                });
                state.library_slots.insert(reason, slot);
            }
            BackendEvent::SettingsChanged(incoming) => {
                if let Some(Some(QueuedEvent::Other(event))) = state
                    .settings_slot
                    .and_then(|slot| state.queued.get_mut(slot))
                    && let BackendEvent::SettingsChanged(existing) = event.as_mut()
                {
                    // At most one key per `SettingsKey` variant, so `contains` stays tiny.
                    for key in incoming.keys {
                        if !existing.keys.contains(&key) {
                            existing.keys.push(key);
                        }
                    }
                    existing.revision = existing.revision.max(incoming.revision);
                    telemetry.record_event_coalesced(1);
                    return;
                }
                let slot = state.push(QueuedEvent::Other(Box::new(BackendEvent::SettingsChanged(
                    incoming,
                ))));
                state.settings_slot = Some(slot);
            }
            BackendEvent::WorkspaceChanged(incoming) => {
                if let Some(previous) = state.workspace_slots.get(&incoming.sender_window_id) {
                    // Keep causal order: the newest update moves behind other windows' updates.
                    state.queued[*previous] = None;
                    telemetry.record_event_coalesced(1);
                }
                let sender = incoming.sender_window_id.clone();
                let slot = state.push(QueuedEvent::Other(Box::new(
                    BackendEvent::WorkspaceChanged(incoming),
                )));
                state.workspace_slots.insert(sender, slot);
            }
            other => {
                state.push(QueuedEvent::Other(Box::new(other)));
            }
        }
    }
}

/// RAII scope guard that coalesces bulk `BackendEvent` emissions until dropped.
///
/// While active, repeated `LibraryChanged` events sharing the same `reason`, repeated
/// `SettingsChanged` updates, and repeated `WorkspaceChanged` updates from the same window
/// are merged in-memory and flushed once on exit, preventing UI bridge channel floods.
#[derive(Debug)]
pub struct EventBatchGuard<'a> {
    service: &'a AppService,
}

impl Drop for EventBatchGuard<'_> {
    fn drop(&mut self) {
        self.service.exit_event_batch();
    }
}

pub(crate) struct SettingsGuardState {
    pub(crate) revision: u64,
    pub(crate) cached: Option<(u64, rv_core::SettingsSnapshot, bool)>,
}

pub(crate) struct AppInner {
    db: LibraryDatabase,
    repo: LibraryRepository,
    column_presets: ColumnPresetsService,
    settings: SettingsService,
    /// Serializes settings reads and writes; holds the settings revision and a
    /// `db.data_revision()`-keyed parsed snapshot cache.
    settings_lock: Mutex<SettingsGuardState>,
    secrets: SecretStore,
    logger: AppLogger,
    cover_cache: CoverCache,
    playback_cache: PlaybackCache,
    workers: WorkerSupervisor,
    media_operations: Arc<MediaOperations>,
    watched_folder_watcher: Mutex<Option<WatchedFolderWatcher>>,
    transport: PlayerTransport,
    playback: PlaybackController,
    library_session: LibrarySession,
    transcode_queue: TranscodeQueueService,
    forensics_queue: ForensicsQueueService,
    /// Bounded LRU of analyzed spectrograms keyed by track, file stamp and FFT settings.
    spectrogram_cache: Mutex<SpectrogramCache>,
    providers: ProvidersRepository,
    skills: SkillsService,
    persistence: ChatPersistence,
    mcp: Arc<McpManager>,
    agent: Arc<AgentService>,
    quit_guard: QuitGuard,
    shell: Arc<dyn DesktopShellHooks>,
    capabilities_override: Mutex<Option<AppCapabilities>>,
    capabilities_cache: Mutex<Option<AppCapabilities>>,
    window_decorations_override: Mutex<Option<WindowDecorationsMode>>,
    data_dir: PathBuf,
    logs_dir: PathBuf,
    diagnostics_dir: PathBuf,
    app_version: String,
    telemetry: Arc<InvocationMetricsRegistry>,
    event_batcher: Arc<EventBatcher>,
    event_tx: broadcast::Sender<BackendEvent>,
    stream_tx: broadcast::Sender<AgentStreamWireEvent>,
    tool_versions: OnceLock<ToolVersions>,
    stream_tasks: Mutex<HashMap<String, StreamTask>>,
}

struct StreamTask {
    conversation_id: i64,
    cancel: Arc<AtomicBool>,
    join: JoinHandle<()>,
}

/// Shared handle to the desktop backend. Cloning is cheap.
#[derive(Clone)]
pub struct AppService {
    inner: Arc<AppInner>,
}

rv_core::impl_debug_non_exhaustive!(AppService);

/// Engine handles: `pub(crate)` in a production build, so callers outside `rv-app` go through
/// `AppService`'s narrow methods; `pub` with the `test-support` feature (and in this crate's
/// tests), so tests can seed and inspect the engines directly. `test_only` handles have no
/// production caller and exist only in those builds.
macro_rules! engine_handles {
    (
        shared { $($(#[$doc:meta])* $name:ident: $ty:ty = $($field:ident).+;)* }
        test_only { $($(#[$test_doc:meta])* $test_name:ident: $test_ty:ty = $($test_field:ident).+;)* }
    ) => {
        impl AppService {
            $(
                $(#[$doc])*
                #[cfg(any(test, feature = "test-support"))]
                pub fn $name(&self) -> &$ty {
                    &self.inner.$($field).+
                }

                $(#[$doc])*
                #[cfg(not(any(test, feature = "test-support")))]
                pub(crate) fn $name(&self) -> &$ty {
                    &self.inner.$($field).+
                }
            )*
            $(
                $(#[$test_doc])*
                #[cfg(any(test, feature = "test-support"))]
                pub fn $test_name(&self) -> &$test_ty {
                    &self.inner.$($test_field).+
                }
            )*
        }
    };
}

engine_handles! {
    shared {
        db: LibraryDatabase = db;
        repo: LibraryRepository = repo;
        column_presets: ColumnPresetsService = column_presets;
        settings_service: SettingsService = settings;
        secrets: SecretStore = secrets;
        logger: AppLogger = logger;
        cover_cache: CoverCache = cover_cache;
        providers: ProvidersRepository = providers;
        skills: SkillsService = skills;
        persistence: ChatPersistence = persistence;
        mcp: McpManager = mcp;
        agent: AgentService = agent;
    }
    test_only {
        playback_cache: PlaybackCache = playback_cache;
        quit_guard: QuitGuard = quit_guard;
    }
}

impl AppService {
    pub(crate) fn from_inner(inner: Arc<AppInner>) -> Self {
        Self { inner }
    }

    /// The audio engine behind [`Self::transport`].
    #[cfg(any(test, feature = "test-support"))]
    pub fn audio_player(&self) -> &AudioPlayer {
        self.inner.transport.engine()
    }

    #[cfg(not(any(test, feature = "test-support")))]
    pub(crate) fn audio_player(&self) -> &AudioPlayer {
        self.inner.transport.engine()
    }
}

impl AppService {
    pub fn open(config: AppServiceConfig) -> Result<Self, RpcErrorPayload> {
        init_tracing();
        let workers = rpc(WorkerSupervisor::open(
            config.worker_mode,
            config.worker_executable,
            config.worker_pool_config,
        ))?;
        let data_dir = absolutize(&config.data_dir);
        let logs_dir = config
            .logs_dir
            .as_deref()
            .map(absolutize)
            .unwrap_or_else(|| data_dir.join("logs"));
        let diagnostics_dir = config
            .diagnostics_dir
            .as_deref()
            .map(absolutize)
            .unwrap_or_else(|| data_dir.join("diagnostics"));
        std::fs::create_dir_all(&data_dir).map_err(map_domain_error_to_rpc)?;
        std::fs::create_dir_all(&logs_dir).map_err(map_domain_error_to_rpc)?;
        std::fs::create_dir_all(&diagnostics_dir).map_err(map_domain_error_to_rpc)?;
        std::fs::create_dir_all(data_dir.join("cache/covers")).map_err(map_domain_error_to_rpc)?;
        std::fs::create_dir_all(data_dir.join("cache/playback"))
            .map_err(map_domain_error_to_rpc)?;

        let db = if let Some(path) = config.db_path.as_ref() {
            let path = absolutize(path);
            if let Some(parent) = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                std::fs::create_dir_all(parent).map_err(map_domain_error_to_rpc)?;
            }
            rpc(LibraryDatabase::open(path))?
        } else {
            rpc(LibraryDatabase::open_in_memory())?
        };
        let telemetry = Arc::clone(db.telemetry());
        let cipher = config.secret_cipher.unwrap_or_else(desktop_secret_cipher);
        let secrets =
            SecretStore::with_telemetry(db.connection().clone(), cipher, Arc::clone(&telemetry));
        let repo = LibraryRepository::new(db.clone());
        let column_presets = ColumnPresetsService::new(db.clone());
        let settings = SettingsService::new(db.clone());
        let logger = AppLogger::new(&logs_dir);
        let cover_dir = data_dir.join("cache/covers");
        let cover_cache = match workers.taglib_executor() {
            Some(taglib) => CoverCache::with_taglib(cover_dir, taglib),
            None => CoverCache::new(cover_dir),
        };
        let playback_cache = PlaybackCache::new(data_dir.join("cache/playback"));
        // The FFmpeg/ffprobe sidecars are looked up once, in rv-media's documented order, and
        // injected into the player for sidecar decoding and stream probing.
        let audio = AudioPlayer::with_config(AudioPlayerConfig {
            taglib: workers.taglib_executor(),
            headless: config.headless_audio,
            ffmpeg_path: rv_media::resolve_ffmpeg_binary().ok(),
            ffprobe_path: rv_media::resolve_ffprobe_binary().ok(),
        });
        audio.set_playback_cache(playback_cache.clone());
        let playback = rpc(settings.get_playback())?;
        sync_playback_settings(&audio, &playback_cache, &cover_cache, &playback);
        let resolver_repo = repo.clone();
        audio.set_track_resolver(Some(Arc::new(move |item| {
            let tracks = resolver_repo
                .get_tracks_with_options(&[item.id], TrackQueryOptions::table())
                .map_err(|error| TrackResolveError::Lookup(Box::new(error)))?;
            let detail = tracks
                .into_iter()
                .next()
                .ok_or(TrackResolveError::NotFound(item.id))?;
            let mut source = AudioTrackSource::from_track_detail(&detail);
            source.integrated_lufs = resolver_repo
                .get_track_forensics(item.id)
                .ok()
                .flatten()
                .and_then(|report| report.integrated_lufs);
            Ok(source)
        })));

        let (event_tx, _) = broadcast::channel(1024);
        let (stream_tx, _) = broadcast::channel(4096);
        let event_batcher = Arc::new(EventBatcher::new());
        let emit_tx = event_tx.clone();
        let emit_batcher = Arc::clone(&event_batcher);
        let emit_telemetry = Arc::clone(&telemetry);
        let emit: Arc<dyn Fn(BackendEvent) + Send + Sync> = Arc::new(move |event| {
            emit_batcher.dispatch_or_coalesce(&emit_tx, event, &emit_telemetry);
        });
        let shell = config.shell_hooks.unwrap_or_else(|| {
            Arc::new(ProductionDesktopShellHooks::default()) as Arc<dyn DesktopShellHooks>
        });
        let shell_for_url = Arc::clone(&shell);
        let open_external: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |url| {
            if is_safe_external_url(&url) {
                let _ = shell_for_url.open_external_url(&url);
            }
        });
        let mcp = Arc::new(McpManager::new(
            db.clone(),
            secrets.clone(),
            Arc::clone(&emit),
            open_external,
        ));
        let media_operations = Arc::new(MediaOperations::new(
            Arc::clone(&telemetry),
            workers.taglib_executor(),
        ));
        let quit_guard = QuitGuard::new();
        let transcode_queue = TranscodeQueueService::new(
            db.clone(),
            Arc::clone(&telemetry),
            workers.taglib_executor(),
            Arc::clone(&emit),
            quit_guard.clone(),
        );
        let app_weak_slot: Arc<OnceLock<Weak<AppInner>>> = Arc::new(OnceLock::new());
        let forensics_app_weak = Arc::clone(&app_weak_slot);
        let forensics_queue = ForensicsQueueService::new(
            db.clone(),
            Arc::clone(&telemetry),
            Arc::clone(&emit),
            quit_guard.clone(),
            audio.clone(),
            Arc::new(move || {
                forensics_app_weak
                    .get()
                    .and_then(Weak::upgrade)
                    .map(|inner| AppService::from_inner(inner).forensics_sidecar_overrides())
                    .unwrap_or((None, None))
            }),
        );
        let media = Arc::new(AppMediaOps {
            db: db.clone(),
            data_dir: data_dir.clone(),
            cover_cache: cover_cache.clone(),
            playback_cache: playback_cache.clone(),
            emit: Arc::clone(&emit),
            operations: media_operations.clone(),
            player: audio.clone(),
            app_weak: Arc::clone(&app_weak_slot),
        });
        let agent_playback_cache = playback_cache.clone();
        let providers = ProvidersRepository::new(db.clone(), secrets.clone());
        let skills = SkillsService::with_secrets(db.clone(), secrets.clone(), Some(&data_dir));
        let persistence = ChatPersistence::new(db.clone());
        let agent = Arc::new(AgentService::new(
            db.clone(),
            providers.clone(),
            skills.clone(),
            persistence.clone(),
            Arc::clone(&mcp),
            Arc::clone(&emit),
            LibraryToolsDeps {
                db: db.clone(),
                default_worklist_id: Some(db.default_worklist_id()),
                media,
                emit,
                on_edit: Arc::new(move |receipt| {
                    agent_playback_cache.invalidate_tracks(&receipt.track_ids);
                }),
            },
        ));

        let has_watched_worklists = repo
            .list_worklists()
            .is_ok_and(|list| list.iter().any(WorklistSummary::is_watched_folder));
        let startup_remote_skills_due = tokio::runtime::Handle::try_current().is_ok()
            && skills.list().is_ok_and(|list| {
                list.iter().any(|skill| {
                    skill.enabled
                        && skill.source == SkillSourceKind::Remote
                        && skill.refresh_schedule != Some(SkillRefreshSchedule::Manual)
                })
            });

        let service = Self {
            inner: Arc::new_cyclic(|weak| AppInner {
                db,
                repo: repo.clone(),
                column_presets,
                settings: settings.clone(),
                settings_lock: Mutex::new(SettingsGuardState {
                    revision: 0,
                    cached: None,
                }),
                secrets,
                logger,
                cover_cache,
                playback_cache,
                workers,
                media_operations,
                watched_folder_watcher: Mutex::new(None),
                playback: PlaybackController::new(Weak::clone(weak), audio.clone(), repo, settings),
                library_session: LibrarySession::new(Weak::clone(weak)),
                transcode_queue,
                forensics_queue,
                transport: PlayerTransport::new(audio),
                spectrogram_cache: Mutex::new(SpectrogramCache::default()),
                providers,
                skills,
                persistence,
                mcp,
                agent,
                quit_guard,
                shell,
                capabilities_override: Mutex::new(config.capabilities_override),
                capabilities_cache: Mutex::new(None),
                window_decorations_override: Mutex::new(None),
                data_dir,
                logs_dir,
                diagnostics_dir,
                app_version: config.app_version,
                telemetry: Arc::clone(&telemetry),
                event_batcher,
                event_tx,
                stream_tx,
                tool_versions: OnceLock::new(),
                stream_tasks: Mutex::new(HashMap::new()),
            }),
        };
        let _ = app_weak_slot.set(Arc::downgrade(&service.inner));
        if has_watched_worklists {
            let _ = service.reconcile_all_watched_folders_blocking();
            service.sync_watched_folder_watcher();
        }
        // Reset startup bootstrap queries so user/test snapshots begin clean from open().
        telemetry.reset();
        if startup_remote_skills_due && let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let skills_for_sync = service.skills().clone();
            runtime.spawn(async move {
                let _ = skills_for_sync.sync_due_remote_skills(true).await;
            });
        }
        Ok(service)
    }

    // -------------------------------------------------------------------------
    // Cross-Platform AppCapabilities & Wayland CSD
    // -------------------------------------------------------------------------

    /// Returns cached (or overridden) host OS, window decorations, media codec, audio output,
    /// and secret-storage capabilities for platform-aware UI pruning.
    pub fn app_capabilities(&self) -> AppCapabilities {
        if let Some(overridden) =
            lock_unpoisoned(&self.inner.capabilities_override, "capabilities override").clone()
        {
            return overridden;
        }
        if let Some(cached) =
            lock_unpoisoned(&self.inner.capabilities_cache, "capabilities cache").clone()
        {
            return cached;
        }
        self.refresh_app_capabilities()
    }

    /// Re-probes host media sidecars, audio output devices, and secret backend capabilities,
    /// updating the in-memory capability cache (unless an explicit test override is installed).
    pub fn refresh_app_capabilities(&self) -> AppCapabilities {
        if let Some(overridden) =
            lock_unpoisoned(&self.inner.capabilities_override, "capabilities override").clone()
        {
            return overridden;
        }
        let probed = self.probe_host_capabilities();
        *lock_unpoisoned(&self.inner.capabilities_cache, "capabilities cache") =
            Some(probed.clone());
        probed
    }

    /// Updates the runtime window decorations mode (e.g. after GPUI compositor negotiation)
    /// and invalidates the cached [`AppCapabilities`].
    pub fn set_window_decorations_mode(&self, mode: Option<WindowDecorationsMode>) {
        *lock_unpoisoned(
            &self.inner.window_decorations_override,
            "window decorations override",
        ) = mode;
        *lock_unpoisoned(&self.inner.capabilities_cache, "capabilities cache") = None;
    }

    /// Installs or clears a deterministic [`AppCapabilities`] override for cross-platform UI tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_app_capabilities_override(&self, capabilities: Option<AppCapabilities>) {
        *lock_unpoisoned(&self.inner.capabilities_override, "capabilities override") = capabilities;
        *lock_unpoisoned(&self.inner.capabilities_cache, "capabilities cache") = None;
    }

    fn probe_host_capabilities(&self) -> AppCapabilities {
        let platform = current_supported_platform();
        let arch = std::env::consts::ARCH.to_owned();
        let window_decorations = lock_unpoisoned(
            &self.inner.window_decorations_override,
            "window decorations override",
        )
        .unwrap_or_else(|| detect_host_window_decorations_mode(platform));
        let ffmpeg = rv_media::resolve_ffmpeg_binary().ok();
        let ffprobe = rv_media::resolve_ffprobe_binary().ok();
        let media_codecs = rv_codec::probe_media_codec_capabilities(
            platform,
            ffprobe.as_deref(),
            ffmpeg.as_deref(),
        );
        let devices = AudioPlayer::list_output_devices();
        let audio_output = AudioOutputCapabilities {
            supports_wasapi_transport_choice: platform == SupportedPlatform::Win32,
            supports_native_dsd_platform: platform == SupportedPlatform::Win32,
            devices,
        };
        let secrets = self.inner.secrets.probe_secret_backend_capabilities();
        AppCapabilities {
            platform,
            arch,
            window_decorations,
            audio_output,
            media_codecs,
            secrets,
        }
    }

    pub(crate) fn forensics_sidecar_overrides(&self) -> SidecarOverrides {
        let Some(overridden) =
            lock_unpoisoned(&self.inner.capabilities_override, "capabilities override").clone()
        else {
            return (None, None);
        };
        let ffmpeg = (!overridden.media_codecs.ffmpeg_present).then_some(None);
        let ffprobe = (!overridden.media_codecs.ffprobe_present).then_some(None);
        (ffmpeg, ffprobe)
    }

    pub(crate) fn sync_watched_folder_watcher(&self) {
        let has_watched = self
            .inner
            .repo
            .list_worklists()
            .is_ok_and(|list| list.iter().any(WorklistSummary::is_watched_folder));
        let mut guard =
            lock_unpoisoned(&self.inner.watched_folder_watcher, "watched folder watcher");
        if has_watched {
            if let Some(existing) = guard.as_ref() {
                existing.refresh_watches();
                return;
            }
            let sacd_area_preference = self
                .get_settings()
                .map(|s| s.library.sacd_area_preference)
                .unwrap_or_default();
            let weak = Arc::downgrade(&self.inner);
            let on_synced: Arc<dyn Fn(rv_media::WatchedFolderSyncEvent) + Send + Sync> =
                Arc::new(move |_event| {
                    if let Some(inner) = weak.upgrade() {
                        AppService::from_inner(inner)
                            .library_changed(LibraryChangeReason::Scan, Vec::new());
                    }
                });
            let cfg = rv_media::WatchedFolderConfig {
                sacd_area_preference,
                on_synced: Some(on_synced),
                ..rv_media::WatchedFolderConfig::default()
            };
            if let Ok(watcher) = WatchedFolderWatcher::start(self.inner.db.clone(), cfg) {
                *guard = Some(watcher);
            }
        } else if let Some(mut watcher) = guard.take() {
            drop(guard);
            watcher.stop();
        }
    }

    /// The transport controls the UI drives (queue, load, play/pause, seek, speed, volume).
    pub fn transport(&self) -> &PlayerTransport {
        &self.inner.transport
    }

    /// Physical audio output devices available on the host, excluding virtual `"null"` sinks.
    pub fn list_audio_output_devices(&self) -> Vec<rv_core::AudioOutputDeviceInfo> {
        AudioPlayer::list_output_devices()
    }

    /// Headless playback coordinator synchronized with [`Self::transport`] and settings.
    pub fn playback(&self) -> &PlaybackController {
        &self.inner.playback
    }

    /// Revision-ordered library query session and atomic worklist write coordinator.
    pub fn library_session(&self) -> &LibrarySession {
        &self.inner.library_session
    }

    /// Enqueues a background batch transcode job independent of any open UI pane.
    pub fn transcode_enqueue(&self, input: EnqueueTranscodeInput) -> Result<u64, RpcErrorPayload> {
        self.inner.transcode_queue.enqueue(input)
    }

    /// Returns all persisted [`TranscodePresetConfig`] entries from `AppSettings.transcode_presets`.
    pub fn transcode_presets(&self) -> Result<Vec<TranscodePresetConfig>, RpcErrorPayload> {
        Ok(self.get_settings()?.transcode_presets)
    }

    /// Returns persisted [`TranscodePresetConfig`] entries flagged with `show_in_context_menu`.
    pub fn context_menu_transcode_presets(
        &self,
    ) -> Result<Vec<TranscodePresetConfig>, RpcErrorPayload> {
        Ok(self
            .transcode_presets()?
            .into_iter()
            .filter(|preset| preset.show_in_context_menu)
            .collect())
    }

    /// Returns `true` when `preset`'s target output format is supported by pure-Rust encoders
    /// (`FLAC`, `WAV`, `AIFF`) or the currently available external `ffmpeg` encoder.
    pub fn is_transcode_preset_available(&self, preset: &TranscodePresetConfig) -> bool {
        let codecs = self.app_capabilities().media_codecs;
        let has_enc =
            |name: &str| codecs.ffmpeg_present && codecs.ffmpeg_encoders.iter().any(|e| e == name);
        match preset.format {
            TranscodeTargetFormat::Flac => codecs.pure_rust_flac_encoder || has_enc("flac"),
            TranscodeTargetFormat::WavRf64
            | TranscodeTargetFormat::Aiff
            | TranscodeTargetFormat::Wave64 => codecs.pure_rust_pcm_encoder,
            TranscodeTargetFormat::Dsf => codecs.pure_rust_dsf_encoder,
            TranscodeTargetFormat::Alac => has_enc("alac"),
            TranscodeTargetFormat::WavPack => has_enc("wavpack"),
            TranscodeTargetFormat::Aac => {
                codecs.platform_aac_encoder.is_some()
                    || has_enc("aac")
                    || has_enc("aac_at")
                    || has_enc("libfdk_aac")
            }
            TranscodeTargetFormat::Opus => has_enc("libopus") || has_enc("opus"),
            TranscodeTargetFormat::Mp3 => has_enc("libmp3lame") || has_enc("mp3_mf"),
        }
    }

    /// Looks up `preset_id` in `AppSettings.transcode_presets` and enqueues a batch transcode job.
    pub fn transcode_enqueue_preset(
        &self,
        preset_id: &str,
        track_ids: Vec<i64>,
        worklist_id: Option<i64>,
        dest_dir_override: Option<PathBuf>,
        conflict_policy: TranscodeConflictPolicy,
    ) -> Result<u64, RpcErrorPayload> {
        let preset = self
            .transcode_presets()?
            .into_iter()
            .find(|p| p.id == preset_id)
            .ok_or_else(|| not_found(format!("Transcode preset '{preset_id}' not found"), None))?;
        self.transcode_enqueue(EnqueueTranscodeInput::from_preset(
            preset,
            track_ids,
            worklist_id,
            dest_dir_override,
            Some(conflict_policy),
        ))
    }

    /// Renders a live relative output path preview for `track_id` using `template` and `preset`
    /// across all 13 template variables (`{artist}`, `{album}`, `{track_no}`, `{title}`, etc.).
    pub fn render_track_transcode_relative_path(
        &self,
        track_id: i64,
        template: &str,
        preset: &TranscodePresetConfig,
    ) -> Result<PathBuf, RpcErrorPayload> {
        if template.trim().is_empty() {
            return Err(invalid_argument("namingTemplate: must not be empty"));
        }
        let detail = self.track_detail(track_id)?;
        let mut overridden = preset.clone();
        overridden.naming_template = template.to_owned();
        Ok(rv_media::render_track_transcode_relative_path(
            &detail,
            &overridden,
            "Unknown Artist",
            "Unknown Album",
        ))
    }

    /// Returns `true` when rendering `preset` into `dest_dir` (or the source track's parent folder)
    /// would collide with `track_id`'s own source audio file on disk.
    pub fn would_transcode_self_overwrite(
        &self,
        track_id: i64,
        dest_dir: Option<&Path>,
        preset: &TranscodePresetConfig,
    ) -> Result<bool, RpcErrorPayload> {
        let detail = self.track_detail(track_id)?;
        let source_path = Path::new(&detail.row.path);
        let base_dir = dest_dir
            .map(Path::to_path_buf)
            .or_else(|| crate::transcode_queue::output_dir_from_policy(&preset.output_dir))
            .or_else(|| source_path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        let rel = rv_media::render_track_transcode_relative_path(
            &detail,
            preset,
            "Unknown Artist",
            "Unknown Album",
        );
        let candidate = base_dir.join(rel);
        let source_norm =
            std::fs::canonicalize(source_path).unwrap_or_else(|_| source_path.to_path_buf());
        let candidate_norm =
            std::fs::canonicalize(&candidate).unwrap_or_else(|_| absolutize(&candidate));
        Ok(source_norm == candidate_norm)
    }

    /// Returns a point-in-time snapshot of all queued, running, and retained finished transcode jobs.
    pub fn transcode_jobs_snapshot(&self) -> Vec<TranscodeJobRecord> {
        self.inner.transcode_queue.jobs_snapshot()
    }

    /// Cooperatively cancels a queued or running transcode job. Returns `true` if a live job was cancelled.
    pub fn transcode_cancel(&self, job_id: u64) -> bool {
        self.inner.transcode_queue.cancel(job_id)
    }

    /// Removes finished (`Completed`, `Cancelled`, `Failed`) records from the transcode queue.
    pub fn transcode_clear_finished(&self) {
        self.inner.transcode_queue.clear_finished();
    }
    pub fn shell_hooks(&self) -> Arc<dyn DesktopShellHooks> {
        Arc::clone(&self.inner.shell)
    }
    pub fn data_dir(&self) -> &Path {
        &self.inner.data_dir
    }
    pub fn logs_dir(&self) -> &Path {
        &self.inner.logs_dir
    }
    pub fn diagnostics_dir(&self) -> &Path {
        &self.inner.diagnostics_dir
    }

    /// Shared lock-free invocation metrics registry covering RPC, service, selection, media, and SQLite.
    pub fn telemetry(&self) -> &Arc<InvocationMetricsRegistry> {
        &self.inner.telemetry
    }

    /// Capture a point-in-time snapshot of all recorded invocation latencies, counts, and SQLite gauges.
    pub fn telemetry_snapshot(&self) -> TelemetrySnapshot {
        self.inner.telemetry.snapshot()
    }

    /// Reset all recorded invocation metrics, histograms, and gauges to zero.
    pub fn reset_telemetry(&self) {
        self.inner.telemetry.reset();
    }

    /// Configure the slow-call threshold (`Duration::ZERO` disables slow-call `tracing::warn!` logs).
    pub fn set_slow_call_threshold(&self, threshold: Duration) {
        self.inner.telemetry.set_slow_call_threshold(threshold);
    }

    /// Enter a coalesced event batch scope; events flush atomically when the returned guard drops.
    pub fn batch_events(&self) -> EventBatchGuard<'_> {
        self.inner.event_batcher.enter();
        EventBatchGuard { service: self }
    }

    /// Execute `f` inside a coalesced event batch scope so bulk operations do not flood UI subscribers.
    pub fn with_batched_events<R>(&self, f: impl FnOnce() -> R) -> R {
        let _guard = self.batch_events();
        f()
    }

    fn exit_event_batch(&self) {
        self.inner
            .event_batcher
            .exit_and_flush(&self.inner.event_tx, &self.inner.telemetry);
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<BackendEvent> {
        self.inner.event_tx.subscribe()
    }

    pub fn subscribe_agent_stream(&self) -> broadcast::Receiver<AgentStreamWireEvent> {
        self.inner.stream_tx.subscribe()
    }

    pub fn subscribe_media_progress(&self) -> broadcast::Receiver<MediaProgress> {
        self.inner.media_operations.subscribe()
    }

    pub fn cancel_media_operation(&self, operation_id: &str) -> bool {
        self.inner.media_operations.cancel(operation_id)
    }

    pub(crate) fn media_operations(&self) -> &MediaOperations {
        &self.inner.media_operations
    }

    pub(crate) fn forensics_queue(&self) -> &ForensicsQueueService {
        &self.inner.forensics_queue
    }

    pub(crate) fn taglib_executor(&self) -> Option<Arc<dyn TaglibExecutor>> {
        self.media_operations().taglib_executor()
    }

    pub(crate) fn workers(&self) -> &WorkerSupervisor {
        &self.inner.workers
    }

    /// Snapshot of the worker children managed by this service.
    pub fn worker_counts(&self) -> WorkerCounts {
        self.workers().worker_counts()
    }

    /// The spectrogram LRU, locked. Poisoning is ignored: the cache holds no invariant across
    /// the lock, so a panic in one analysis must not disable later ones.
    pub(crate) fn spectrogram_cache(&self) -> MutexGuard<'_, SpectrogramCache> {
        self.inner
            .spectrogram_cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub async fn scan_root(
        &self,
        root: &Path,
        worklist_id: Option<i64>,
        full: bool,
    ) -> Result<rv_core::ScanReport, RpcErrorPayload> {
        let span = self.inner.telemetry.begin_op(MetricOp::ServiceScanRoot);
        let sacd_area_preference = self
            .get_settings()
            .map(|settings| settings.library.sacd_area_preference)
            .unwrap_or_default();
        let result = self
            .media_operations()
            .scan(
                self.db(),
                Some(root),
                &[],
                worklist_id,
                full,
                sacd_area_preference,
            )
            .await
            .map_err(map_domain_error_to_rpc);
        if result.is_ok() {
            self.library_changed(LibraryChangeReason::Scan, Vec::new());
        }
        span.finish_result(&result);
        result
    }

    pub fn start_agent_stream(
        &self,
        params: AgentStreamStartParams,
    ) -> Result<String, RpcErrorPayload> {
        Ok(self.start_agent_stream_with_channel(params)?.0)
    }

    pub fn start_agent_stream_with_channel(
        &self,
        params: AgentStreamStartParams,
    ) -> Result<(String, mpsc::UnboundedReceiver<AgentStreamWireEvent>), RpcErrorPayload> {
        self.inner
            .telemetry
            .observe_op(MetricOp::ServiceStartAgentStream, || {
                stream_params(&params)?;
                self.reap_streams();
                let stream_id = Uuid::new_v4().to_string();
                let (tx, rx) = mpsc::unbounded_channel();
                let agent = Arc::clone(&self.inner.agent);
                let broadcast_tx = self.inner.stream_tx.clone();
                let id = stream_id.clone();
                let conversation_id = params.conversation_id;
                let cancel = Arc::new(AtomicBool::new(false));
                let task_cancel = cancel.clone();
                let runtime = tokio::runtime::Handle::try_current()
                    .map_err(|_| internal_error("agent stream requires a Tokio runtime"))?;
                let join = runtime.spawn(async move {
                    let mut sent_end = false;
                    let result = if task_cancel.load(Ordering::SeqCst) {
                        Ok(())
                    } else {
                        agent
                            .stream_chat_wire(&id, params, |event| {
                                if matches!(event, AgentStreamWireEvent::End { .. }) {
                                    sent_end = true;
                                } else if task_cancel.load(Ordering::SeqCst) {
                                    agent.cancel_stream(&id);
                                }
                                let _ = broadcast_tx.send(event.clone());
                                let _ = tx.send(event);
                            })
                            .await
                    };
                    if !sent_end {
                        let error = if task_cancel.load(Ordering::SeqCst) {
                            Some(RpcErrorPayload::new(
                                RpcErrorCode::Cancelled,
                                "Agent response was cancelled",
                                None,
                            ))
                        } else {
                            result.err().map(map_domain_error_to_rpc)
                        };
                        let end = wire_end(&id, error);
                        let _ = broadcast_tx.send(end.clone());
                        let _ = tx.send(end);
                    }
                });
                lock_map(&self.inner.stream_tasks).insert(
                    stream_id.clone(),
                    StreamTask {
                        conversation_id,
                        cancel,
                        join,
                    },
                );
                Ok((stream_id, rx))
            })
    }

    pub fn cancel_agent_stream(&self, stream_id: &str) -> bool {
        let pending = lock_map(&self.inner.stream_tasks)
            .get(stream_id)
            .is_some_and(|task| {
                if task.join.is_finished() {
                    return false;
                }
                task.cancel.store(true, Ordering::SeqCst);
                true
            });
        self.inner.agent.cancel_stream(stream_id) || pending
    }

    pub(crate) fn cancel_conversation_streams(&self, conversation_id: i64) {
        for task in lock_map(&self.inner.stream_tasks).values() {
            if task.conversation_id == conversation_id {
                task.cancel.store(true, Ordering::SeqCst);
            }
        }
        self.inner.agent.cancel_conversation(conversation_id);
    }

    pub fn app_info(&self) -> AppInfo {
        let versions = self
            .inner
            .tool_versions
            .get_or_init(rv_media::get_tool_versions);
        let mut info = AppInfo::new(
            self.inner.app_version.clone(),
            rv_taglib::taglib_version(),
            rv_db::sqlite_version(),
            path_text(&self.inner.data_dir),
            path_text(&self.inner.logs_dir),
        );
        info.ffmpeg_version = versions.ffmpeg.clone();
        info.ffprobe_version = versions.ffprobe.clone();
        info
    }

    /// Runtime encoders and muxers supported by the resolved `ffmpeg` binary, if present.
    pub fn ffmpeg_capabilities(&self) -> Option<Arc<rv_media::FfmpegCapabilities>> {
        rv_media::probe_ffmpeg_capabilities(None)
    }

    /// Returns `true` when the resolved `ffmpeg` binary advertises audio encoder `name`.
    pub fn has_ffmpeg_encoder(&self, name: &str) -> bool {
        self.ffmpeg_capabilities()
            .is_some_and(|caps| caps.encoders.contains(name))
    }

    /// Returns `true` when the resolved `ffmpeg` binary advertises output muxer `name`.
    pub fn has_ffmpeg_muxer(&self, name: &str) -> bool {
        self.ffmpeg_capabilities()
            .is_some_and(|caps| caps.muxers.contains(name))
    }

    pub fn selection_summary(
        &self,
        track_ids: &[i64],
    ) -> Result<rv_core::SelectionSummary, RpcErrorPayload> {
        self.inner
            .telemetry
            .observe_op(MetricOp::SelectionSummary, || {
                rpc(self.inner.repo.summarize_selection(track_ids))
            })
    }

    pub fn worklist_selection_summary(
        &self,
        worklist_id: i64,
        track_ids: &[i64],
    ) -> Result<rv_core::SelectionSummary, RpcErrorPayload> {
        self.inner
            .telemetry
            .observe_op(MetricOp::WorklistSelectionSummary, || {
                rpc(self
                    .inner
                    .repo
                    .summarize_worklist_selection(worklist_id, track_ids))
            })
    }

    pub fn request_quit(&self) -> bool {
        let shell = Arc::clone(&self.inner.shell);
        let events = self.inner.event_tx.clone();
        let telemetry = Arc::clone(&self.inner.telemetry);
        let allow_shell = Arc::clone(&self.inner.shell);
        self.inner.quit_guard.request_quit(
            move |request_id| {
                let _ = events.send(BackendEvent::QuitRequested(QuitRequestedPayload {
                    request_id: request_id.to_owned(),
                }));
                telemetry.record_event_emitted(1);
                shell.on_quit_requested(request_id);
            },
            move |request_id| allow_shell.on_confirm_quit(request_id, true),
            QUIT_ACK_TIMEOUT,
        )
    }

    pub fn set_quit_guard(&self, active: bool) -> QuitGuardState {
        self.inner.quit_guard.set_active(active);
        QuitGuardState {
            active: self.inner.quit_guard.is_active(),
        }
    }

    pub fn quit_ack(&self, request_id: &str) -> bool {
        let acked = self.inner.quit_guard.ack(request_id);
        if acked {
            self.inner.shell.on_quit_ack(request_id);
        }
        acked
    }

    pub fn confirm_quit(&self, request_id: &str, allow: bool) -> bool {
        let confirmed = self.inner.quit_guard.confirm(request_id, allow);
        if confirmed && !allow {
            self.inner.shell.on_confirm_quit(request_id, false);
        }
        confirmed
    }

    pub async fn dispose(&self) {
        if let Some(mut watcher) =
            lock_unpoisoned(&self.inner.watched_folder_watcher, "watched folder watcher").take()
        {
            watcher.stop();
        }
        self.inner.media_operations.cancel_all();
        self.inner.transcode_queue.dispose().await;
        self.inner.forensics_queue.dispose().await;
        let mut tasks = std::mem::take(&mut *lock_map(&self.inner.stream_tasks));
        for task in tasks.values() {
            task.cancel.store(true, Ordering::SeqCst);
        }
        self.inner.agent.dispose();
        if let Err(error) = self
            .run_blocking(|app| {
                app.workers().shutdown();
                Ok(())
            })
            .await
        {
            tracing::warn!(message = %error.message, "Failed to shut down workers");
        }
        let joined = futures::future::join_all(tasks.values_mut().map(|task| &mut task.join));
        if tokio::time::timeout(Duration::from_secs(2), joined)
            .await
            .is_err()
        {
            for task in tasks.values() {
                task.join.abort();
            }
        }
        self.inner.mcp.dispose().await;
        self.inner.playback.dispose();
        self.audio_player().stop();
        self.inner.quit_guard.dispose();
    }

    pub(crate) fn emit(&self, event: BackendEvent) {
        self.inner.event_batcher.dispatch_or_coalesce(
            &self.inner.event_tx,
            event,
            &self.inner.telemetry,
        );
    }

    pub(crate) fn library_changed(&self, reason: LibraryChangeReason, track_ids: Vec<i64>) {
        let _ = self.library_changed_with_revision(reason, track_ids);
    }

    pub(crate) fn library_changed_with_revision(
        &self,
        reason: LibraryChangeReason,
        track_ids: Vec<i64>,
    ) -> u64 {
        let track_ids = rv_core::dedup_ids(&track_ids);
        if matches!(
            reason,
            LibraryChangeReason::Edit | LibraryChangeReason::Undo
        ) {
            self.inner.playback_cache.invalidate_tracks(&track_ids);
            let _ = self.inner.cover_cache.invalidate_tracks(&track_ids);
        }
        self.inner.playback.on_library_changed(reason, &track_ids);
        let revision = self.inner.library_session.bump_write_revision();
        self.emit(BackendEvent::LibraryChanged(LibraryChangedPayload {
            reason,
            track_ids,
        }));
        revision
    }

    /// The settings lock. Holds the settings revision and cached parsed snapshot.
    pub(crate) fn lock_settings(&self) -> MutexGuard<'_, SettingsGuardState> {
        self.inner
            .settings_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub(crate) fn invalidate_settings_cache(&self) {
        self.lock_settings().cached = None;
    }

    /// Runs a settings write under the settings lock and, once it committed, bumps the settings
    /// revision and refreshes the revision-keyed snapshot cache.
    pub(crate) fn update_settings(
        &self,
        update: impl FnOnce() -> Result<(SettingsUpdateResult, Option<String>), RpcErrorPayload>,
    ) -> Result<(SettingsUpdateResult, u64), RpcErrorPayload> {
        let mut state = self.lock_settings();
        let (mut updated, raw_workspace) = update()?;
        state.revision += 1;
        let revision = state.revision;
        if updated.changed_keys.contains(&SettingsKey::Playback) {
            sync_playback_settings(
                self.audio_player(),
                &self.inner.playback_cache,
                &self.inner.cover_cache,
                &updated.settings.playback,
            );
        }
        if let Some(raw_workspace) = raw_workspace {
            updated.settings.workspace =
                Self::try_parse_workspace_setting(Some(&raw_workspace)).unwrap_or_default();
        }
        state.cached = None;
        Ok((updated, revision))
    }

    pub(crate) fn logger_mut_write(
        &self,
        entry: &rv_core::FrontendLogEntry,
    ) -> Result<(), RpcErrorPayload> {
        write_frontend_log(&self.inner.logger, entry).map_err(map_domain_error_to_rpc)
    }

    pub fn playable_info(&self, track_id: i64) -> Result<PlayableInfo, RpcErrorPayload> {
        self.inner
            .telemetry
            .observe_op(MetricOp::ServicePlayableInfo, || {
                let track = self.track_detail(track_id)?;
                let available = !track.row.missing && readable_file(Path::new(&track.row.path));
                if !available {
                    return Ok(PlayableInfo {
                        track_id: track.row.id,
                        container: track.row.container,
                        codec: track.row.codec,
                        mime: None,
                        direct_url: None,
                        transcode_url: None,
                        duration_ms: track.row.duration_ms,
                        cue_start_ms: track.row.cue_start_ms,
                        cue_end_ms: track.row.cue_end_ms,
                        unplayable: Some(crate::error::redact_rpc_payload(RpcErrorPayload::new(
                            RpcErrorCode::MediaUnavailable,
                            "Source audio file is missing or unreadable",
                            Some(track.row.path),
                        ))),
                    });
                }
                let native = native_for_track(&track);
                Ok(PlayableInfo {
                    track_id: track.row.id,
                    container: track.row.container.clone(),
                    codec: track.row.codec.clone(),
                    mime: Some(native.unwrap_or("audio/wav").to_owned()),
                    direct_url: native.map(|_| format!("rv-media://audio/{}", track.row.id)),
                    transcode_url: Some(format!("rv-media://stream/{}", track.row.id)),
                    duration_ms: track.row.duration_ms,
                    cue_start_ms: track.row.cue_start_ms,
                    cue_end_ms: track.row.cue_end_ms,
                    unplayable: None,
                })
            })
    }

    pub fn resolve_cover(&self, track_id: i64) -> Result<Option<ResolvedCover>, RpcErrorPayload> {
        self.inner
            .telemetry
            .observe_op(MetricOp::ServiceResolveCover, || {
                let Some(track) = rpc(self.inner.repo.get_track_cover_source(track_id))? else {
                    return Ok(None);
                };
                if track.missing {
                    return Ok(None);
                }
                let path = Path::new(&track.path);
                let Ok(meta) = std::fs::metadata(path) else {
                    return Ok(None);
                };
                if !path.is_absolute() || !meta.is_file() {
                    return Ok(None);
                }
                let (size, mtime) = file_stamp_from_meta(&meta);
                if !track.has_cover && track.size == size && track.mtime == mtime {
                    return Ok(None);
                }
                let cached = self
                    .inner
                    .cover_cache
                    .get_cover_file_with_hash(
                        track_id,
                        path,
                        size,
                        mtime,
                        track.cover_hash.as_deref(),
                    )
                    .map_err(map_domain_error_to_rpc)?;
                Ok(cached.map(|cached| ResolvedCover {
                    file_path: path_text(&cached.file_path),
                    mime: cached.mime,
                    version: cached.version,
                }))
            })
    }

    pub fn resolve_audio(&self, track_id: i64) -> Result<Option<ResolvedAudio>, RpcErrorPayload> {
        self.inner
            .telemetry
            .observe_op(MetricOp::ServiceResolveAudio, || {
                let Some(track) = self.track_detail_optional(track_id)? else {
                    return Ok(None);
                };
                let path = Path::new(&track.row.path);
                if track.row.missing || !readable_file(path) {
                    return Ok(None);
                }
                let (size, _) = file_stamp(path)?;
                let mime = native_audio_mime(&track.row.container, &track.row.codec)
                    .unwrap_or("application/octet-stream");
                Ok(Some(ResolvedAudio {
                    file_path: track.row.path,
                    mime: mime.to_owned(),
                    container: track.row.container,
                    codec: track.row.codec,
                    cue_start_ms: track.row.cue_start_ms,
                    cue_end_ms: track.row.cue_end_ms,
                    duration_ms: track.row.duration_ms,
                    size_bytes: size,
                }))
            })
    }

    /// Status of the decoded PCM playback cache (`playback.cacheStatus`).
    pub fn playback_cache_status(&self) -> Result<CacheStatus, RpcErrorPayload> {
        self.inner
            .telemetry
            .observe_op(MetricOp::ServicePlaybackCacheStatus, || {
                let limit = self.get_settings()?.playback.cache_limit_bytes.unwrap_or(0);
                self.inner
                    .playback_cache
                    .status(limit)
                    .map_err(map_domain_error_to_rpc)
            })
    }

    /// Clears the decoded PCM playback cache (`playback.cacheClear`) without touching extracted cover art.
    pub fn playback_cache_clear(&self) -> Result<CacheStatus, RpcErrorPayload> {
        self.inner
            .telemetry
            .observe_op(MetricOp::ServicePlaybackCacheClear, || {
                let limit = self.get_settings()?.playback.cache_limit_bytes.unwrap_or(0);
                self.inner
                    .playback_cache
                    .clear(limit)
                    .map_err(map_domain_error_to_rpc)
            })
    }

    /// Alias of [`Self::playback_cache_clear`] paired with [`Self::clear_cover_cache`].
    pub fn clear_playback_cache(&self) -> Result<CacheStatus, RpcErrorPayload> {
        self.playback_cache_clear()
    }

    /// Status of the extracted cover-art cache (`playback.coverCacheStatus`), independent of playback PCM cache.
    pub fn cover_art_cache_status(&self) -> Result<CacheStatus, RpcErrorPayload> {
        let limit = self
            .get_settings()?
            .playback
            .cover_cache_limit_bytes
            .unwrap_or(0)
            .max(0);
        let status = self
            .inner
            .cover_cache
            .status()
            .map_err(map_domain_error_to_rpc)?;
        Ok(CacheStatus {
            bytes: i64::try_from(status.bytes).unwrap_or(i64::MAX),
            files: i64::try_from(status.entries).unwrap_or(i64::MAX),
            limit_bytes: limit,
        })
    }

    /// Clears only the extracted cover-art cache (`playback.coverCacheClear`) without touching playback PCM cache.
    pub fn clear_cover_cache(&self) -> Result<CacheStatus, RpcErrorPayload> {
        let limit = self
            .get_settings()?
            .playback
            .cover_cache_limit_bytes
            .unwrap_or(0)
            .max(0);
        self.inner
            .cover_cache
            .clear()
            .map_err(map_domain_error_to_rpc)?;
        let status = self
            .inner
            .cover_cache
            .status()
            .map_err(map_domain_error_to_rpc)?;
        Ok(CacheStatus {
            bytes: i64::try_from(status.bytes).unwrap_or(i64::MAX),
            files: i64::try_from(status.entries).unwrap_or(i64::MAX),
            limit_bytes: limit,
        })
    }

    pub(crate) fn emit_workspace(&self, workspace: rv_core::WorkspaceState, sender: &str) {
        self.emit(BackendEvent::WorkspaceChanged(WorkspaceChangedPayload {
            workspace,
            sender_window_id: sender.to_owned(),
        }));
    }

    pub(crate) fn emit_image_show(&self, input: &rv_core::OpenImageViewerInput) {
        self.emit(BackendEvent::ImageViewerShow(ImageViewerShowPayload {
            src: input.src.clone(),
            title: input.title.clone(),
            subtitle: input
                .subtitle
                .as_deref()
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            locale: input.locale.or_else(|| {
                self.settings_service()
                    .get()
                    .ok()
                    .map(|settings| settings.locale)
            }),
            vibrancy: None,
        }));
    }

    pub(crate) fn emit_image_hide(&self) {
        self.emit(BackendEvent::ImageViewerHide(ImageViewerHidePayload {}));
    }

    pub(crate) fn emit_locate(&self, track_id: i64, worklist_id: Option<i64>) {
        self.emit(BackendEvent::WindowsLocateTrack(LocateTrackPayload {
            track_id,
            worklist_id,
        }));
    }

    pub(crate) fn track_detail(&self, track_id: i64) -> Result<TrackDetail, RpcErrorPayload> {
        self.track_detail_optional(track_id)?
            .ok_or_else(|| not_found(format!("Track {track_id} not found"), None))
    }

    fn track_detail_optional(&self, track_id: i64) -> Result<Option<TrackDetail>, RpcErrorPayload> {
        let mut tracks = rpc(self
            .inner
            .repo
            .get_tracks_with_options(&[track_id], TrackQueryOptions::table()))?;
        Ok(tracks.pop())
    }

    fn reap_streams(&self) {
        lock_map(&self.inner.stream_tasks).retain(|_, task| !task.join.is_finished());
    }
}

fn current_supported_platform() -> SupportedPlatform {
    #[cfg(target_os = "macos")]
    {
        SupportedPlatform::Darwin
    }
    #[cfg(target_os = "windows")]
    {
        SupportedPlatform::Win32
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        SupportedPlatform::Linux
    }
}

fn cover_cache_budget_bytes(limit: Option<i64>) -> u64 {
    match limit {
        Some(bytes) => u64::try_from(bytes.max(0)).unwrap_or(0),
        None => u64::MAX,
    }
}

fn sync_playback_settings(
    player: &AudioPlayer,
    playback_cache: &PlaybackCache,
    cover_cache: &CoverCache,
    playback: &rv_core::PlaybackSettings,
) {
    playback_cache.set_limit(playback.cache_limit_bytes.unwrap_or(0));
    cover_cache.set_max_bytes(cover_cache_budget_bytes(playback.cover_cache_limit_bytes));
    player.set_output_device(playback.output_device_id.clone());
    player.set_pause_on_device_disconnect(playback.pause_on_device_disconnect);
    player.set_seamless_playback(playback.seamless);
    player.set_resampler_phase(playback.resampler_phase);
    player.set_dither_mode(playback.dither_mode);
    player.set_decoder_preferences(playback.decoder_preferences);
    player.set_output_access_mode(playback.output_access_mode);
    player.set_hardware_buffer_duration(playback.hardware_buffer_duration);
    player.set_exclusive_release_policy(playback.exclusive_release_policy);
    player.set_wasapi_exclusive_transport(playback.wasapi_exclusive_transport);
    player.set_max_hardware_sample_rate(playback.max_hardware_sample_rate);
    player.set_max_hardware_bit_depth(playback.max_hardware_bit_depth);
    player.set_dsd_transport_mode(playback.dsd_transport_mode);
    player.set_dsd_to_pcm_gain(playback.dsd_to_pcm_gain_db);
    player.set_volume_control_mode(playback.volume_control_mode);
    player.set_dac_rate_switch_delay_ms(playback.dac_rate_switch_delay_ms);
    player.set_multichannel_policy(playback.multichannel_policy);
    player.set_mqa_passthrough(playback.mqa_passthrough);
    player.set_dsp_workspace(playback.dsp.clone());
    player.set_volume_preserving_mute(playback.volume);
    player.set_mode(playback.mode);
}

pub(crate) fn native_audio_mime(container: &str, codec: &str) -> Option<&'static str> {
    let container = container.trim().to_ascii_lowercase();
    if !matches!(
        container.as_str(),
        "mp3" | "flac" | "ogg" | "oga" | "opus" | "wav" | "m4a" | "mp4" | "aac"
    ) {
        return None;
    }
    match codec.trim().to_ascii_lowercase().as_str() {
        "mp3" => Some("audio/mpeg"),
        "flac" => Some("audio/flac"),
        "vorbis" | "opus" => Some("audio/ogg"),
        "pcm_u8" | "pcm_s16le" | "pcm_s24le" | "pcm_f32le" => Some("audio/wav"),
        "aac" => Some("audio/mp4"),
        _ => None,
    }
}

fn native_for_track(track: &TrackDetail) -> Option<&'static str> {
    if track.row.cue_path.is_some() {
        None
    } else {
        native_audio_mime(&track.row.container, &track.row.codec)
    }
}

pub(crate) fn readable_file(path: &Path) -> bool {
    path.is_absolute() && path.is_file() && std::fs::File::open(path).is_ok()
}

fn file_stamp_from_meta(meta: &std::fs::Metadata) -> (i64, i64) {
    let size = i64::try_from(meta.len()).unwrap_or(i64::MAX);
    let mtime = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    (size, mtime)
}

pub(crate) fn file_stamp(path: &Path) -> Result<(i64, i64), RpcErrorPayload> {
    let meta = std::fs::metadata(path).map_err(map_domain_error_to_rpc)?;
    Ok(file_stamp_from_meta(&meta))
}

fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub(crate) fn lock_unpoisoned<'a, T>(
    mutex: &'a Mutex<T>,
    name: &'static str,
) -> std::sync::MutexGuard<'a, T> {
    mutex.lock().unwrap_or_else(|poison| {
        tracing::warn!(mutex = name, "recovering poisoned mutex");
        poison.into_inner()
    })
}

fn lock_map(
    mutex: &Mutex<HashMap<String, StreamTask>>,
) -> std::sync::MutexGuard<'_, HashMap<String, StreamTask>> {
    lock_unpoisoned(mutex, "stream tasks")
}

#[cfg(test)]
mod event_batcher_tests {
    use std::collections::HashSet;
    use std::sync::{Arc, Barrier};

    use rv_core::{BackendEvent, LibraryChangeReason, WorkspaceState};

    use super::{AppService, AppServiceConfig};

    #[test]
    fn coalescing_preserves_full_refresh_and_multi_window_causal_order() {
        let dir = tempfile::tempdir().unwrap();
        let app = AppService::open(AppServiceConfig::in_memory_for_testing(dir.path())).unwrap();
        let mut rx = app.subscribe_events();
        app.reset_telemetry();

        // 1) [1, 2] + [] must preserve empty `track_ids` (full refresh).
        app.with_batched_events(|| {
            app.library_changed(LibraryChangeReason::Import, vec![1, 2]);
            app.library_changed(LibraryChangeReason::Import, Vec::new());
        });
        match rx.try_recv().unwrap() {
            BackendEvent::LibraryChanged(payload) => {
                assert_eq!(payload.reason, LibraryChangeReason::Import);
                assert!(
                    payload.track_ids.is_empty(),
                    "full refresh [] must win over partial IDs: {:?}",
                    payload.track_ids
                );
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(rx.try_recv().is_err());

        // 2) [] + [3] must NOT narrow full refresh down to [3].
        app.with_batched_events(|| {
            app.library_changed(LibraryChangeReason::Edit, Vec::new());
            app.library_changed(LibraryChangeReason::Edit, vec![3]);
        });
        match rx.try_recv().unwrap() {
            BackendEvent::LibraryChanged(payload) => {
                assert_eq!(payload.reason, LibraryChangeReason::Edit);
                assert!(
                    payload.track_ids.is_empty(),
                    "subsequent partial IDs must not narrow full refresh []: {:?}",
                    payload.track_ids
                );
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(rx.try_recv().is_err());

        // 3) win1(W1) -> win2(W2) -> win1(W3) must flush [win2(W2), win1(W3)] in causal order.
        app.with_batched_events(|| {
            let w1 = WorkspaceState {
                active_worklist_id: Some(1),
                ..WorkspaceState::default()
            };
            app.emit_workspace(w1, "win1");

            let w2 = WorkspaceState {
                active_worklist_id: Some(2),
                ..WorkspaceState::default()
            };
            app.emit_workspace(w2, "win2");

            let w3 = WorkspaceState {
                active_worklist_id: Some(3),
                ..WorkspaceState::default()
            };
            app.emit_workspace(w3, "win1");
        });
        let first = rx.try_recv().unwrap();
        let second = rx.try_recv().unwrap();
        assert!(rx.try_recv().is_err());
        match (first, second) {
            (BackendEvent::WorkspaceChanged(p1), BackendEvent::WorkspaceChanged(p2)) => {
                assert_eq!(p1.sender_window_id, "win2");
                assert_eq!(p1.workspace.active_worklist_id, Some(2));
                assert_eq!(p2.sender_window_id, "win1");
                assert_eq!(p2.workspace.active_worklist_id, Some(3));
            }
            other => panic!("unexpected workspace sequence: {other:?}"),
        }
    }

    #[test]
    fn concurrent_batch_scopes_and_direct_emits_never_strand_events() {
        let dir = tempfile::tempdir().unwrap();
        let app = AppService::open(AppServiceConfig::in_memory_for_testing(dir.path())).unwrap();
        let mut rx = app.subscribe_events();
        app.reset_telemetry();

        let batch_threads = 4_i64;
        let emit_threads = 4_i64;
        let per_thread = 100_i64;
        let total_expected = (batch_threads + emit_threads) * per_thread;

        let barrier = Arc::new(Barrier::new((batch_threads + emit_threads) as usize));
        let mut handles = Vec::new();

        for t in 0..batch_threads {
            let svc = app.clone();
            let bar = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                bar.wait();
                for i in 0..per_thread {
                    let id = t * per_thread + i + 1;
                    svc.with_batched_events(|| {
                        svc.emit_locate(id, None);
                    });
                }
            }));
        }

        for t in 0..emit_threads {
            let svc = app.clone();
            let bar = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                bar.wait();
                for i in 0..per_thread {
                    let id = (batch_threads + t) * per_thread + i + 1;
                    svc.emit_locate(id, Some(t));
                }
            }));
        }

        for handle in handles {
            handle.join().unwrap();
        }

        let mut seen = HashSet::with_capacity(total_expected as usize);
        while let Ok(event) = rx.try_recv() {
            if let BackendEvent::WindowsLocateTrack(payload) = event {
                assert!(
                    seen.insert(payload.track_id),
                    "duplicate locate event id {}",
                    payload.track_id
                );
            }
        }
        assert_eq!(
            seen.len(),
            total_expected as usize,
            "some events were stranded in EventBatcher queue!"
        );
        let snap = app.telemetry_snapshot();
        assert_eq!(snap.events.emitted_count, total_expected as u64);
    }
}
