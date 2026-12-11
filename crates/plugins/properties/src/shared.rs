use std::future::Future;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui_kit::{App, SharedString};
use rv_app::{MediaOperation, MediaPhase};
use rv_core::{RpcErrorCode, RpcErrorPayload, TrackRow};
use rv_plugin_api::{DEFAULT_KEEP_ALIVE_TTL, PluginHost, tasks::spawn_atomic_write};
use rv_ui_kit::components::{CoverArt, CoverSize, ToastTone};
use tokio::sync::{broadcast::error::RecvError, oneshot};

pub(crate) fn read_cover_file(path: &Path) -> Option<(Vec<u8>, &'static str)> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(16 * 1024 * 1024 + 1).read_to_end(&mut bytes))
        .ok()?;
    let mime = rv_media::detect_image_mime(&bytes)?;
    Some((bytes, mime))
}

pub(crate) fn pick_cover_file(filter_name: &str) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter(filter_name, &["jpg", "jpeg", "png", "webp"])
        .pick_file()
}

pub(crate) fn finish_undo_result(host: &PluginHost, batch_id: i64, success: bool, cx: &mut App) {
    let services = host.services();
    if success {
        if services.last_edit_batch_id(cx) == Some(batch_id) {
            services.set_last_edit_batch_id(None, cx);
        }
        services.push_toast(host.t("library.bulk.undoDone", cx), ToastTone::Ok, cx);
        services.reload_after_write(cx);
    } else {
        services.push_toast(
            host.t("inspector.status.undoFailed", cx),
            ToastTone::Err,
            cx,
        );
    }
}

pub(crate) fn encode_cover(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub(crate) fn cover_art(
    host: &PluginHost,
    row: Option<&TrackRow>,
    size: CoverSize,
    cleared: bool,
    cx: &mut App,
) -> CoverArt {
    let services = host.services();
    let id = row.map_or(0, |row| row.id);
    let visible = row.is_some_and(|row| row.has_cover) && !cleared;
    let image = visible
        .then(|| services.cover_thumbnail(id, row.and_then(|row| row.cover_hash.as_deref()), cx))
        .flatten();
    let title = row
        .and_then(|row| row.title.as_ref())
        .filter(|title| !title.is_empty())
        .cloned()
        .unwrap_or_else(|| host.t("library.table.untitled", cx));
    let art = CoverArt::new(id, image, size, services.theme(cx))
        .cleared(cleared)
        .label(title.clone());
    if row.is_none() {
        return art;
    }
    let subtitle = row
        .and_then(|row| row.artist.clone())
        .filter(|artist| !artist.is_empty());
    let label = host.t("shell.viewer.previewCover", cx);
    let host = host.clone();
    art.on_preview(label, visible, move |window, cx| {
        host.services()
            .open_cover_lightbox(id, title.clone(), subtitle.clone(), window, cx);
    })
}

/// Finish the receipt after unmount and allow draft updates only until the tab is retired.
pub(crate) fn spawn_write<T: Send + 'static>(
    host: &PluginHost,
    tab_id: SharedString,
    cx: &mut App,
    future: impl Future<Output = Result<T, RpcErrorPayload>> + Send + 'static,
    complete: impl FnOnce(&PluginHost, Result<T, RpcErrorPayload>, bool, &mut App) + 'static,
) {
    let mut progress = host.services().app(cx).subscribe_media_progress();
    let (finished, mut completion) = oneshot::channel();
    let lease = spawn_atomic_write(host, tab_id, cx, future, move |host, result, alive, cx| {
        let _ = finished.send(());
        let result = result.unwrap_or_else(|error| {
            Err(RpcErrorPayload::new(
                RpcErrorCode::Internal,
                error.to_string(),
                None,
            ))
        });
        complete(host, result, alive, cx);
    });
    let host = host.clone();
    cx.spawn(async move |cx| {
        loop {
            let event = tokio::select! {
                biased;
                _ = &mut completion => break,
                event = progress.recv() => event,
            };
            match event {
                Ok(event)
                    if event.phase == MediaPhase::Processing
                        && matches!(
                            event.operation,
                            MediaOperation::Edit
                                | MediaOperation::Cover
                                | MediaOperation::BatchEdit
                                | MediaOperation::Undo
                        ) =>
                {
                    if !cx.update(|cx| {
                        host.services()
                            .renew_keep_alive(lease, DEFAULT_KEEP_ALIVE_TTL, cx)
                    }) {
                        break;
                    }
                }
                Err(RecvError::Closed) => break,
                _ => {}
            }
        }
    })
    .detach();
}
