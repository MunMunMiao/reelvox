//! [`LibraryToolMediaOps`] backed by the media crate and the cover cache.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use rv_ai::{BoxFuture, LibraryToolMediaOps};
use rv_audio::{AudioPlayer, CoverCache, PlaybackCache};
use rv_core::{
    ApplyEditsResult, BackendEvent, DspPreset, DspWorkspaceSettings, EditSource,
    ForensicsQueueChangedPayload, InvocationMetricsRegistry, LibraryChangeReason,
    LibraryChangedPayload, MetricOp, SacdAreaPreference, ScanReport, TrackEditPlan,
    TrackForensicsReport, TranscodeConflictPolicy, TranscodeStartParams, TranscodeTracksResult,
    UndoBatchResult,
};
use rv_db::{LibraryDatabase, LibraryRepository, SettingsService};
use rv_media::scope::{ScopeError, load_tracks_in_worklist};
use rv_media::{
    ApplyEditsRequest, ForensicsBatchRequest, PartialEditCommit, ScanError, ScanOptions,
    TranscodeError, TranscodeTracksRequest, apply_track_edits_with_progress, import_library_paths,
    run_forensics_batch, scan_library_root, transcode_loaded_tracks_with_progress,
    undo_edit_batch_with_progress,
};
use rv_taglib::TaglibExecutor;

use crate::forensics_queue::SidecarOverrides;
use crate::service::AppInner;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MediaOperation {
    Scan,
    Import,
    Transcode,
    Edit,
    Cover,
    BatchEdit,
    Undo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MediaPhase {
    Started,
    Processing,
    Finished,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaProgress {
    pub operation_id: String,
    pub operation: MediaOperation,
    pub phase: MediaPhase,
    pub processed: i64,
    pub total: i64,
    pub added: i64,
    pub updated: i64,
    pub completed: i64,
    pub skipped: i64,
    pub failed: i64,
    pub current_dir: Option<String>,
}

impl MediaOperation {
    pub(crate) const fn metric_op(self) -> MetricOp {
        match self {
            Self::Scan => MetricOp::MediaScan,
            Self::Import => MetricOp::MediaImport,
            Self::Transcode => MetricOp::MediaTranscode,
            Self::Edit => MetricOp::MediaEdit,
            Self::Cover => MetricOp::MediaCover,
            Self::BatchEdit => MetricOp::MediaBatchEdit,
            Self::Undo => MetricOp::MediaUndo,
        }
    }
}

pub(crate) struct MediaOperations {
    active: Mutex<HashMap<String, Arc<AtomicBool>>>,
    events: tokio::sync::broadcast::Sender<MediaProgress>,
    telemetry: Arc<InvocationMetricsRegistry>,
    taglib: Option<Arc<dyn TaglibExecutor>>,
}

impl MediaOperations {
    pub(crate) fn new(
        telemetry: Arc<InvocationMetricsRegistry>,
        taglib: Option<Arc<dyn TaglibExecutor>>,
    ) -> Self {
        Self {
            active: Mutex::default(),
            events: tokio::sync::broadcast::channel(256).0,
            telemetry,
            taglib,
        }
    }

    pub(crate) fn taglib_executor(&self) -> Option<Arc<dyn TaglibExecutor>> {
        self.taglib.clone()
    }

    pub(crate) fn subscribe(&self) -> tokio::sync::broadcast::Receiver<MediaProgress> {
        self.events.subscribe()
    }

    pub(crate) fn cancel(&self, id: &str) -> bool {
        let active = crate::service::lock_unpoisoned(&self.active, "media operations");
        if let Some(operation) = active.get(id) {
            operation.store(true, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    pub(crate) fn cancel_all(&self) {
        for operation in crate::service::lock_unpoisoned(&self.active, "media operations").values()
        {
            operation.store(true, Ordering::Relaxed);
        }
    }

    fn begin(
        &self,
        operation: MediaOperation,
        total: i64,
        cancellable: bool,
    ) -> ActiveMediaOperation<'_> {
        let operation_id = uuid::Uuid::new_v4().to_string();
        let cancel = Arc::new(AtomicBool::new(false));
        if cancellable {
            crate::service::lock_unpoisoned(&self.active, "media operations")
                .insert(operation_id.clone(), cancel.clone());
        }
        let progress = MediaProgress {
            operation_id,
            operation,
            phase: MediaPhase::Started,
            processed: 0,
            total,
            added: 0,
            updated: 0,
            completed: 0,
            skipped: 0,
            failed: 0,
            current_dir: None,
        };
        let _ = self.events.send(progress.clone());
        ActiveMediaOperation {
            manager: self,
            progress,
            cancel,
        }
    }

    pub(crate) async fn scan(
        &self,
        db: &LibraryDatabase,
        root: Option<&Path>,
        paths: &[PathBuf],
        worklist_id: Option<i64>,
        full: bool,
        sacd_area_preference: SacdAreaPreference,
    ) -> Result<ScanReport, ScanError> {
        let operation = if root.is_some() {
            MediaOperation::Scan
        } else {
            MediaOperation::Import
        };
        let metric_span = self.telemetry.begin_op(operation.metric_op());
        let mut run = self.begin(operation, 0, true);
        let initial = run.progress.clone();
        let events = self.events.clone();
        let options = ScanOptions {
            taglib: self.taglib_executor(),
            worklist_id,
            full,
            sacd_area_preference,
            cancel: Some(run.cancel.clone()),
            on_progress: Some(Arc::new(move |progress| {
                let _ = events.send(MediaProgress {
                    phase: MediaPhase::Processing,
                    processed: progress.processed,
                    total: progress.total,
                    added: progress.added,
                    updated: progress.updated,
                    skipped: progress.skipped,
                    failed: progress.failed,
                    current_dir: progress.current_dir,
                    ..initial.clone()
                });
            })),
            ..ScanOptions::default()
        };
        let result = match root {
            Some(root) => scan_library_root(db, root, &options).await,
            None => import_library_paths(db, paths, &options).await,
        };
        match &result {
            Ok(report) => {
                run.progress.total = report.total_files;
                run.progress.added = report.added;
                run.progress.updated = report.updated;
                run.progress.skipped = report.skipped;
                run.progress.failed = report.failed;
                run.progress.processed = if report.cancelled {
                    (report.added + report.updated + report.skipped + report.failed)
                        .min(report.total_files)
                } else {
                    report.total_files
                };
                run.progress.phase = if report.cancelled {
                    MediaPhase::Cancelled
                } else {
                    MediaPhase::Finished
                };
            }
            Err(_) => run.progress.phase = MediaPhase::Failed,
        }
        metric_span.finish_result(&result);
        result
    }

    pub(crate) async fn transcode(
        &self,
        db: &LibraryDatabase,
        params: &TranscodeStartParams,
    ) -> Result<TranscodeTracksResult, TranscodeError> {
        let metric_span = self.telemetry.begin_op(MetricOp::MediaTranscode);
        let result = self.transcode_inner(db, params).await;
        metric_span.finish_result(&result);
        result
    }

    async fn transcode_inner(
        &self,
        db: &LibraryDatabase,
        params: &TranscodeStartParams,
    ) -> Result<TranscodeTracksResult, TranscodeError> {
        if let Some(mastering) = &params.mastering
            && let Err(error) = crate::validate::validate_transcode_mastering(mastering)
        {
            return Err(TranscodeError::invalid_input(error.message));
        }
        let (loaded, playback) = {
            // Up to a whole worklist of rows: load them on the blocking pool.
            let (db, worklist_id, track_ids) =
                (db.clone(), params.worklist_id, params.track_ids.clone());
            tokio::task::spawn_blocking(move || {
                let loaded = load_tracks_in_worklist(&db, worklist_id, &track_ids);
                let playback = SettingsService::new(db).get_playback().unwrap_or_default();
                (loaded, playback)
            })
            .await
            .map_err(|error| TranscodeError::io(format!("Transcode track load failed: {error}")))?
        };
        let tracks = loaded.map_err(|error| match error {
            ScopeError::Empty => TranscodeError::invalid_input("trackIds must not be empty"),
            ScopeError::MissingTracks => {
                TranscodeError::io("One or more requested tracks do not exist in library")
            }
            ScopeError::NotMember {
                track_id,
                worklist_id,
            } => TranscodeError::io(format!("Track {track_id} is not in worklist {worklist_id}")),
            ScopeError::Database(error) => TranscodeError::from(error),
        })?;
        let mut run = self.begin(MediaOperation::Transcode, tracks.len() as i64, true);
        let mastering = params.mastering.unwrap_or_default();
        let dsp_nodes = if mastering.bake_active_dsp && playback.dsp.enabled {
            playback.dsp.nodes
        } else {
            Vec::new()
        };
        let request = TranscodeTracksRequest {
            taglib: self.taglib_executor(),
            worklist_id: params.worklist_id,
            track_ids: params.track_ids.clone(),
            dest_dir: params.dest_dir.as_ref().map(PathBuf::from),
            preset_id: params.preset_id,
            preset_config: None,
            conflict_policy: TranscodeConflictPolicy::default(),
            cancel: Some(Arc::clone(&run.cancel)),
            mastering,
            encoder_preferences: playback.encoder_preferences,
            decoder_preferences: playback.decoder_preferences,
            dsp_nodes,
            dsp_presets: playback.dsp.presets,
            unknown_artist_fallback: None,
            unknown_album_fallback: None,
        };
        let (result, cancelled) =
            transcode_loaded_tracks_with_progress(tracks, &request, |update| {
                if !update.finished_item {
                    return;
                }
                run.progress.completed = update.completed as i64;
                run.progress.skipped = update.skipped as i64;
                run.progress.failed = update.failed as i64;
                run.progress.processed = update.processed as i64;
                run.progress.phase = MediaPhase::Processing;
                let _ = self.events.send(run.progress.clone());
            })
            .await?;
        // Close the cancellation window under the same lock used by cancel().
        crate::service::lock_unpoisoned(&self.active, "media operations")
            .remove(&run.progress.operation_id);
        if cancelled || run.cancel.load(Ordering::Relaxed) {
            run.progress.phase = MediaPhase::Cancelled;
            return Err(TranscodeError::cancelled("Batch transcode aborted"));
        }
        run.progress.phase = MediaPhase::Finished;
        Ok(result)
    }

    pub(crate) async fn observe_mutation<T, E, F: Future<Output = Result<T, E>>>(
        &self,
        operation: MediaOperation,
        total: i64,
        work: impl FnOnce(Arc<dyn Fn(usize, usize) + Send + Sync>) -> F,
        outcomes: impl FnOnce(&T) -> (i64, i64, i64),
    ) -> Result<T, E> {
        let metric_span = self.telemetry.begin_op(operation.metric_op());
        let mut run = self.begin(operation, total, false);
        let initial = run.progress.clone();
        let events = self.events.clone();
        let result = work(Arc::new(move |processed, total| {
            let _ = events.send(MediaProgress {
                phase: MediaPhase::Processing,
                processed: i64::try_from(processed).unwrap_or(i64::MAX),
                total: i64::try_from(total).unwrap_or(i64::MAX),
                ..initial.clone()
            });
        }))
        .await;
        match &result {
            Ok(report) => {
                let (completed, skipped, failed) = outcomes(report);
                run.progress.processed = completed + skipped + failed;
                run.progress.total = total.max(run.progress.processed);
                run.progress.completed = completed;
                run.progress.skipped = skipped;
                run.progress.failed = failed;
                run.progress.phase = MediaPhase::Finished;
            }
            Err(_) => run.progress.phase = MediaPhase::Failed,
        }
        metric_span.finish_result(&result);
        result
    }
}

pub(crate) fn edit_outcomes(total: i64, result: &ApplyEditsResult) -> (i64, i64, i64) {
    let completed = result.updated_track_ids.len() as i64;
    (completed, total.saturating_sub(completed).max(0), 0)
}

pub(crate) fn undo_outcomes(result: &UndoBatchResult) -> (i64, i64, i64) {
    (result.restored_track_ids.len() as i64, 0, 0)
}

struct ActiveMediaOperation<'a> {
    manager: &'a MediaOperations,
    progress: MediaProgress,
    cancel: Arc<AtomicBool>,
}

impl Drop for ActiveMediaOperation<'_> {
    fn drop(&mut self) {
        let cancellable = crate::service::lock_unpoisoned(&self.manager.active, "media operations")
            .remove(&self.progress.operation_id)
            .is_some();
        if matches!(
            self.progress.phase,
            MediaPhase::Started | MediaPhase::Processing
        ) {
            self.cancel.store(true, Ordering::Relaxed);
            self.progress.phase = if cancellable {
                MediaPhase::Cancelled
            } else {
                MediaPhase::Failed
            };
        }
        let _ = self.manager.events.send(self.progress.clone());
    }
}

/// Media mutations the agent tools are allowed to perform.
pub struct AppMediaOps {
    pub db: LibraryDatabase,
    pub data_dir: PathBuf,
    pub cover_cache: CoverCache,
    pub(crate) playback_cache: PlaybackCache,
    pub(crate) emit: Arc<dyn Fn(BackendEvent) + Send + Sync>,
    pub(crate) operations: Arc<MediaOperations>,
    pub(crate) player: AudioPlayer,
    pub(crate) app_weak: Arc<OnceLock<Weak<AppInner>>>,
}

impl AppMediaOps {
    fn notify_partial_library_change(&self, reason: LibraryChangeReason, track_ids: &[i64]) {
        let track_ids = rv_core::dedup_ids(track_ids);
        self.playback_cache.invalidate_tracks(&track_ids);
        let _ = self.cover_cache.invalidate_tracks(&track_ids);
        (self.emit)(BackendEvent::LibraryChanged(LibraryChangedPayload {
            reason,
            track_ids,
        }));
    }

    fn sidecar_overrides(&self) -> SidecarOverrides {
        if let Some(app) = self.app_weak.get().and_then(Weak::upgrade) {
            return crate::AppService::from_inner(app).forensics_sidecar_overrides();
        }
        (None, None)
    }
}

rv_core::impl_debug_non_exhaustive!(AppMediaOps);

impl LibraryToolMediaOps for AppMediaOps {
    fn apply_track_edits<'a>(
        &'a self,
        summary: &'a str,
        edits: &'a [TrackEditPlan],
    ) -> BoxFuture<'a, Result<ApplyEditsResult, String>> {
        Box::pin(async move {
            let total = edits.len() as i64;
            let request = ApplyEditsRequest {
                taglib: self.operations.taglib_executor(),
                source: EditSource::Agent,
                summary: summary.to_owned(),
                data_dir: self.data_dir.clone(),
                edits: edits.to_vec(),
            };
            let operation = if edits
                .iter()
                .all(|edit| edit.fields.is_empty() && edit.cover.is_some())
            {
                MediaOperation::Cover
            } else {
                MediaOperation::Edit
            };
            let result = match self
                .operations
                .observe_mutation(
                    operation,
                    total,
                    |progress| apply_track_edits_with_progress(&self.db, &request, Some(progress)),
                    |result| edit_outcomes(total, result),
                )
                .await
            {
                Ok(result) => result,
                Err(error) => {
                    if let Some(PartialEditCommit::Apply {
                        batch_id,
                        updated_track_ids,
                        ..
                    }) = &error.partial
                    {
                        self.notify_partial_library_change(
                            LibraryChangeReason::Edit,
                            updated_track_ids,
                        );
                        return Err(format!(
                            "{error} (partial commit: batchId={batch_id}, updatedTracks={})",
                            updated_track_ids.len()
                        ));
                    }
                    return Err(error.to_string());
                }
            };
            let _ = self
                .cover_cache
                .invalidate_tracks(&result.updated_track_ids);
            Ok(result)
        })
    }

    fn undo_edit_batch<'a>(
        &'a self,
        batch_id: i64,
    ) -> BoxFuture<'a, Result<UndoBatchResult, String>> {
        Box::pin(async move {
            let result = match self
                .operations
                .observe_mutation(
                    MediaOperation::Undo,
                    0,
                    |progress| {
                        undo_edit_batch_with_progress(
                            &self.db,
                            batch_id,
                            &self.data_dir,
                            Some(progress),
                            self.operations.taglib_executor(),
                        )
                    },
                    undo_outcomes,
                )
                .await
            {
                Ok(result) => result,
                Err(error) => {
                    if let Some(PartialEditCommit::Undo {
                        batch_id,
                        restored_track_ids,
                    }) = &error.partial
                    {
                        self.notify_partial_library_change(
                            LibraryChangeReason::Undo,
                            restored_track_ids,
                        );
                        return Err(format!(
                            "{error} (partial undo: batchId={batch_id}, restoredTracks={})",
                            restored_track_ids.len()
                        ));
                    }
                    return Err(error.to_string());
                }
            };
            let _ = self
                .cover_cache
                .invalidate_tracks(&result.restored_track_ids);
            Ok(result)
        })
    }

    fn import_library_paths<'a>(
        &'a self,
        paths: &'a [String],
        worklist_id: i64,
    ) -> BoxFuture<'a, Result<ScanReport, String>> {
        Box::pin(async move {
            let db_for_guard = self.db.clone();
            tokio::task::spawn_blocking(move || {
                crate::worklist_ops::ensure_mutable_custom_worklist(
                    &LibraryRepository::new(db_for_guard),
                    worklist_id,
                )
                .map_err(|err| err.message)
            })
            .await
            .map_err(|error| format!("Worklist validation task failed: {error}"))??;

            let paths = paths.iter().map(PathBuf::from).collect::<Vec<_>>();
            let sacd_area_preference = SettingsService::new(self.db.clone())
                .get()
                .map(|settings| settings.library.sacd_area_preference)
                .unwrap_or_default();
            let report = self
                .operations
                .scan(
                    &self.db,
                    None,
                    &paths,
                    Some(worklist_id),
                    false,
                    sacd_area_preference,
                )
                .await
                .map_err(|error| error.to_string())?;
            Ok(report)
        })
    }

    fn transcode_tracks<'a>(
        &'a self,
        params: &'a TranscodeStartParams,
    ) -> BoxFuture<'a, Result<TranscodeTracksResult, String>> {
        Box::pin(async move {
            self.operations
                .transcode(&self.db, params)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn analyze_audio_forensics<'a>(
        &'a self,
        track_ids: &'a [i64],
        force_reanalyze: bool,
    ) -> BoxFuture<'a, Result<Vec<TrackForensicsReport>, String>> {
        Box::pin(async move {
            let db = self.db.clone();
            let ids = track_ids.to_vec();
            let (ffmpeg_path_override, ffprobe_path_override) = self.sidecar_overrides();
            let metric = self.operations.telemetry.begin_op(MetricOp::MediaForensics);
            let result = tokio::task::spawn_blocking(move || {
                let decoder_preferences = SettingsService::new(db.clone())
                    .get_playback()
                    .unwrap_or_default()
                    .decoder_preferences;
                run_forensics_batch(
                    &db,
                    &ForensicsBatchRequest {
                        track_ids: ids,
                        force_reanalyze,
                        concurrency: None,
                        decoder_preferences,
                        ffmpeg_path_override,
                        ffprobe_path_override,
                        cancel: None,
                        on_progress: None,
                    },
                )
            })
            .await
            .map_err(|error| format!("Forensics task failed: {error}"))
            .and_then(|res| res);
            metric.finish_result(&result);
            if let Ok(reports) = &result {
                if let Some(active_id) = self.player.state().track_id
                    && let Some(active_report) = reports.iter().find(|r| r.track_id == active_id)
                {
                    self.player
                        .set_track_r128_lufs(active_id, active_report.integrated_lufs);
                }
                (self.emit)(BackendEvent::ForensicsQueueChanged(
                    ForensicsQueueChangedPayload {},
                ));
            }
            result
        })
    }

    fn compare_track_masterings<'a>(
        &'a self,
        track_ids: &'a [i64],
    ) -> BoxFuture<'a, Result<Vec<TrackForensicsReport>, String>> {
        self.analyze_audio_forensics(track_ids, false)
    }

    fn get_dsp_chain<'a>(&'a self) -> BoxFuture<'a, Result<DspWorkspaceSettings, String>> {
        Box::pin(async move {
            if let Some(app) = self.app_weak.get().and_then(Weak::upgrade) {
                return Ok(crate::AppService::from_inner(app).dsp_workspace_settings());
            }
            SettingsService::new(self.db.clone())
                .get_playback()
                .map(|playback| playback.dsp)
                .map_err(|error| error.message)
        })
    }

    fn apply_dsp_preset<'a>(
        &'a self,
        preset: DspPreset,
        activate: bool,
    ) -> BoxFuture<'a, Result<DspWorkspaceSettings, String>> {
        Box::pin(async move {
            let Some(app) = self.app_weak.get().and_then(Weak::upgrade) else {
                return Err("Application service is unavailable".to_owned());
            };
            crate::AppService::from_inner(app)
                .apply_ai_dsp_preset(preset, activate)
                .map_err(|error| error.message)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_operations_recover_after_poisoned_active_mutex() {
        let operations = MediaOperations::new(Arc::new(InvocationMetricsRegistry::new()), None);
        let active = operations.begin(MediaOperation::Scan, 1, true);
        let op_id = active.progress.operation_id.clone();

        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = operations.active.lock().unwrap();
            panic!("poison media operations mutex");
        }));
        assert!(operations.active.is_poisoned());

        assert!(operations.cancel(&op_id));
        assert!(active.cancel.load(Ordering::Relaxed));
        operations.cancel_all();
        // Dropping the active guard must recover from the poisoned mutex without aborting.
        drop(active);
        assert!(!operations.cancel(&op_id));
    }
}
