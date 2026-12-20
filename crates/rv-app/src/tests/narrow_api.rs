//! The narrow `AppService` methods the UI uses instead of engine handles, and the `app.*`
//! RPC handlers running their blocking work off the async worker.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use rv_ai::StoredMessage;
use rv_core::{RpcErrorCode, RpcErrorPayload};
use serde_json::json;

use super::support::open_app;
use crate::{AppService, AppServiceConfig, DesktopShellHooks, PlayerTransport};

/// Analyser plugins read the real-time tap through the transport, never an engine handle.
#[cfg(feature = "test-support")]
#[test]
fn transport_exposes_audio_tap_without_engine_handle() {
    use rv_audio::TapStreamState;

    let test = open_app();
    let tap = test.app.transport().audio_tap();
    let lease = tap.subscribe();
    assert_eq!(tap.active_consumer_count_for_test(), 1);
    tap.inject_test_samples(
        &[0.5, -0.5, 0.25, -0.25],
        2,
        48_000,
        1.0,
        7,
        9,
        TapStreamState::Active,
    );

    let mut snapshot = rv_audio::AudioTapSnapshot::default();
    tap.read_snapshot(rv_audio::TapPoint::PreFader, 2, &mut snapshot);
    assert_eq!(snapshot.samples, vec![0.5, -0.5, 0.25, -0.25]);
    assert_eq!((snapshot.channels, snapshot.sample_rate), (2, 48_000));
    assert_eq!((snapshot.voice_id, snapshot.generation), (7, 9));
    assert_eq!(snapshot.stream_state, TapStreamState::Active);
    assert_eq!(tap.stream_state(), TapStreamState::Active);
    tap.close_stream_for_test();
    assert_eq!(tap.stream_state(), TapStreamState::Closed);
    drop(lease);
    assert_eq!(tap.active_consumer_count_for_test(), 0);
}

/// Point playback and the seeded spectrogram are reachable without an engine handle.
#[test]
fn transport_and_spectrogram_are_narrow_without_engine_handles() {
    let test = open_app();
    let app = &test.app;
    let transport = app.transport();
    let _: fn(&PlayerTransport, rv_audio::AudioTrackSource, f64) -> bool =
        PlayerTransport::load_and_play_at;
    let _: fn(&PlayerTransport, rv_audio::AudioTrackSource) -> bool =
        PlayerTransport::load_and_play;
    let _: fn(&PlayerTransport, f64, u64) -> bool = PlayerTransport::seek_and_play_if_generation;
    // Nothing is loaded, so the generation-guarded seek is rejected rather than panicking.
    assert!(!transport.seek_and_play_if_generation(1.0, transport.playback_generation()));

    let data = Arc::new(rv_audio::compute_spectrogram_from_pcm(
        &vec![0.0f32; 8_192],
        48_000,
        1,
        2_048,
        rv_audio::WindowKind::Hann,
        64,
    ));
    app.seed_spectrogram_for_test(7, None, None, Arc::clone(&data));
    let cancel = rv_audio::DecodeCancelToken::new();
    let analyzed = app
        .analyze_spectrogram_blocking(7, 2_048, rv_audio::WindowKind::Hann, &cancel, |_| {})
        .unwrap();
    assert!(Arc::ptr_eq(&analyzed, &data));
}

#[tokio::test]
async fn narrow_methods_read_transcript_checkpoint_provider_and_cover_cache() {
    let test = open_app();
    let app = &test.app;
    let provider = app
        .dispatch(
            "providers.create",
            json!({
                "kind": "openai",
                "name": "Narrow",
                "apiUrl": "http://127.0.0.1:9"
            }),
        )
        .await
        .unwrap();
    let provider_id = provider["id"].as_i64().unwrap();
    let conversation = app
        .dispatch(
            "agent.conversationCreate",
            json!({ "providerId": provider_id, "model": "gpt-4o-mini" }),
        )
        .await
        .unwrap();
    let conversation_id = conversation["id"].as_i64().unwrap();

    let loaded_provider = app.providers_get(provider_id).await.unwrap();
    assert_eq!(loaded_provider.name, "Narrow");
    assert_eq!(loaded_provider.kind, rv_core::ProviderKind::Openai);
    assert_eq!(
        app.providers_get_blocking(provider_id + 1_000)
            .unwrap_err()
            .code,
        RpcErrorCode::NotFound
    );

    let message: StoredMessage =
        serde_json::from_value(json!({ "role": "user", "content": "hello" })).unwrap();
    app.persistence()
        .save_stored_messages(conversation_id, std::slice::from_ref(&message))
        .unwrap();
    let stored = app.agent_stored_messages(conversation_id).await.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].role, "user");
    assert_eq!(
        app.agent_stored_messages_blocking(conversation_id).unwrap(),
        stored
    );
    // No checkpoint is stored yet.
    assert_eq!(
        app.agent_portable_checkpoint(conversation_id, "strategy".into(), stored)
            .await,
        Ok(None)
    );

    let status = app.cover_cache_status().await.unwrap();
    assert_eq!((status.entries, status.bytes), (0, 0));
    app.cover_cache_clear().await.unwrap();
    assert_eq!(app.cover_cache_status_blocking().unwrap(), status);
}

/// Records the thread each reveal runs on.
#[derive(Default)]
struct RevealThreads(Mutex<Vec<ThreadId>>);

impl DesktopShellHooks for RevealThreads {
    fn reveal_in_file_manager(&self, _path: &Path) -> Result<(), RpcErrorPayload> {
        self.0
            .lock()
            .expect("reveal threads")
            .push(std::thread::current().id());
        Ok(())
    }

    fn open_external_url(&self, _url: &str) -> Result<(), RpcErrorPayload> {
        Ok(())
    }
}

#[tokio::test(flavor = "current_thread")]
async fn app_rpc_handlers_do_their_blocking_work_off_the_async_worker() {
    let dir = tempfile::tempdir().unwrap();
    let hooks = Arc::new(RevealThreads::default());
    let mut config = AppServiceConfig::in_memory_for_testing(dir.path());
    config.shell_hooks = Some(hooks.clone());
    let app = AppService::open(config).unwrap();
    let worker = std::thread::current().id();

    app.dispatch("app.revealDataDir", json!({})).await.unwrap();
    app.dispatch("app.revealLogsDir", json!({})).await.unwrap();
    let seen = hooks.0.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert!(
        seen.iter().all(|thread| *thread != worker),
        "reveals ran on the async worker"
    );
    // The other `app.*` handlers still answer through the blocking pool.
    for method in ["app.info", "app.logsStatus", "app.exportDiagnostics"] {
        app.dispatch(method, json!({})).await.unwrap();
    }
    app.dispatch(
        "app.logFrontend",
        json!({ "level": "info", "source": "ui", "message": "from a test", "detail": null }),
    )
    .await
    .unwrap();
}
