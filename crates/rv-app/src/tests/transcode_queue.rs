use std::path::PathBuf;
use std::time::Duration;

use rv_core::{BackendEvent, RpcErrorCode, TranscodePresetId};

use crate::{EnqueueTranscodeInput, TranscodeJobPhase};

use super::support::open_app;

#[tokio::test]
async fn transcode_queue_validates_inputs_handles_missing_tracks_and_clears_finished() {
    let test = open_app();
    let app = &test.app;

    assert_eq!(
        app.transcode_enqueue(EnqueueTranscodeInput {
            preset_id: TranscodePresetId::Flac,
            track_ids: Vec::new(),
            ..EnqueueTranscodeInput::default()
        })
        .unwrap_err()
        .code,
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(
        app.transcode_enqueue(EnqueueTranscodeInput {
            preset_id: TranscodePresetId::Flac,
            worklist_id: Some(0),
            track_ids: vec![1],
            ..EnqueueTranscodeInput::default()
        })
        .unwrap_err()
        .code,
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(
        app.transcode_enqueue(EnqueueTranscodeInput {
            preset_id: TranscodePresetId::Flac,
            dest_dir: Some(PathBuf::from("")),
            track_ids: vec![1],
            ..EnqueueTranscodeInput::default()
        })
        .unwrap_err()
        .code,
        RpcErrorCode::InvalidArgument
    );

    assert!(!app.transcode_cancel(999));

    let mut events = app.subscribe_events();
    let job_id = app
        .transcode_enqueue(EnqueueTranscodeInput {
            preset_id: TranscodePresetId::Flac,
            track_ids: vec![888_888],
            ..EnqueueTranscodeInput::default()
        })
        .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(job) = app
            .transcode_jobs_snapshot()
            .into_iter()
            .find(|job| job.job_id == job_id)
            && matches!(job.phase, TranscodeJobPhase::Failed(_))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "job did not fail cleanly"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    assert!(!app.quit_guard().is_active());
    assert!(!app.transcode_cancel(job_id));
    assert!(
        std::iter::from_fn(|| events.try_recv().ok())
            .any(|ev| { matches!(ev, BackendEvent::TranscodeQueueChanged(_)) })
    );

    app.transcode_clear_finished();
    assert!(app.transcode_jobs_snapshot().is_empty());
}
