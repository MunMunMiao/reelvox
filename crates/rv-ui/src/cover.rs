//! Connects track artwork to the workbench's cover cache and image viewer.

#[cfg(test)]
use crate::state::WorkbenchState;
#[cfg(test)]
use gpui_kit::{App, Entity, SharedString};
#[cfg(test)]
use rv_ui_kit::components::{CoverArt, CoverSize};

#[cfg(test)]
#[derive(Debug)]
pub(crate) struct TrackCover {
    pub track_id: i64,
    pub cover_hash: Option<SharedString>,
    pub has_cover: bool,
    pub cleared: bool,
    pub size: CoverSize,
    pub preview: bool,
    pub title: Option<SharedString>,
    pub subtitle: Option<SharedString>,
}

pub(crate) fn cover_source(track_id: i64, cover_hash: Option<&str>) -> String {
    let mut src = format!("rv-media://cover/{track_id}");
    if let Some(hash) = cover_hash {
        let version = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("v", hash)
            .finish();
        src.push('?');
        src.push_str(&version);
    }
    src
}

#[cfg(test)]
pub(crate) fn track_cover(
    state: &Entity<WorkbenchState>,
    cover: TrackCover,
    cx: &mut App,
) -> CoverArt {
    let track_id = cover.track_id;
    let cover_hash = cover.cover_hash;
    let has_artwork = cover.has_cover && !cover.cleared;
    let image = if has_artwork {
        let hash = cover_hash.as_deref();
        state
            .read(cx)
            .cached_cover_image(track_id, hash)
            .unwrap_or_else(|| {
                state.update(cx, |state, cx| {
                    state.resolve_cover_image(track_id, hash, cx)
                })
            })
    } else {
        None
    };
    let snapshot = state.read(cx);
    let locale = snapshot.locale();
    let title = cover.title;
    let label = title
        .clone()
        .unwrap_or_else(|| rv_i18n::t(locale, "library.table.untitled").into());
    let art = CoverArt::new(track_id, image, cover.size, snapshot.mono_theme())
        .cleared(cover.cleared)
        .label(label);
    if !cover.preview {
        return art;
    }

    let state = state.clone();
    let subtitle = cover.subtitle;
    art.on_preview(
        rv_i18n::t(locale, "shell.viewer.previewCover"),
        has_artwork && track_id > 0,
        move |window, cx| {
            let src = cover_source(track_id, cover_hash.as_deref());
            let snapshot = state.read(cx);
            let title = title
                .as_deref()
                .filter(|title| !title.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    snapshot
                        .track_by_id(track_id)
                        .and_then(|row| row.title.clone())
                })
                .unwrap_or_else(|| snapshot.t("library.table.untitled"));
            let subtitle = subtitle
                .as_deref()
                .filter(|subtitle| !subtitle.is_empty())
                .map(str::to_owned);
            state.update(cx, |state, cx| {
                state.open_image_viewer_at(src, title, subtitle, Some(window.window_handle()), cx)
            });
        },
    )
}
