use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, IntoElement, ListSizingBehavior, Pixels, Rems, SharedString, WeakEntity, div, px,
    uniform_list,
};
use rv_plugin_api::PluginHost;
use rv_ui_kit::components::{CoverArt, CoverSize, MonoButton, cover_placeholder};
use rv_ui_kit::theme::metrics;

use crate::view::{CoverTrack, CoverViewerView};

const TILE: Pixels = px(rv_core::SPACE_32 * 3.);
const GAP: Rems = metrics::SPACE_8;

pub(super) fn gallery(
    id: SharedString,
    tracks: Rc<[CoverTrack]>,
    width: Pixels,
    host: PluginHost,
    view: WeakEntity<CoverViewerView>,
    rem_size: Pixels,
) -> impl IntoElement {
    let gap = GAP.to_pixels(rem_size);
    let inner_width = width - gap * 2.;
    let columns = (((inner_width + gap) / (TILE + gap)).floor() as usize).max(1);
    let cover_size = if inner_width < TILE {
        CoverSize::Md
    } else {
        CoverSize::Lg
    };
    let tile_width = TILE.min(inner_width.max(px(0.)));
    let count = tracks.len().div_ceil(columns);
    let mut list = uniform_list("cover-gallery", count, move |range, _, cx: &mut App| {
        let theme = host.services().theme(cx);
        range
            .map(|row| {
                let start = row * columns;
                let end = (start + columns).min(tracks.len());
                div()
                    .w_full()
                    .flex_row_dir(cx)
                    .gap(GAP)
                    .px(GAP)
                    .pt(GAP)
                    .children(tracks[start..end].iter().map(|track| {
                        let track_id = track.id;
                        let title = track.title(&host, cx);
                        let image = track
                            .has_cover
                            .then(|| {
                                host.services()
                                    .cover_thumbnail(track_id, track.hash.as_deref(), cx)
                            })
                            .flatten();
                        let art = match image {
                            Some(image) => CoverArt::new(track_id, Some(image), cover_size, theme)
                                .into_any_element(),
                            None => {
                                cover_placeholder(tile_width.as_f32(), IconName::Disc3, None, theme)
                            }
                        };
                        let view = view.clone();
                        let tile = MonoButton::bare(format!("{id}-tile-{track_id}"))
                            .focus_ring()
                            .on_press(move |window, cx| {
                                let _ =
                                    view.update(cx, |view, cx| view.expand(track_id, window, cx));
                            })
                            .build_base(&theme)
                            .accessibility_label(title.clone())
                            .flex()
                            .w_full()
                            .h(tile_width)
                            .items_center()
                            .justify_center()
                            .overflow_hidden()
                            .rounded(metrics::RADIUS_MD)
                            .child(art);
                        div()
                            .w(tile_width)
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .child(tile)
                            .child(tile_title(title, cx))
                    }))
            })
            .collect()
    });
    list.style().restrict_scroll_to_axis = Some(true);
    list.with_sizing_behavior(ListSizingBehavior::Auto)
        .size_full()
}

fn tile_title(title: String, cx: &App) -> impl IntoElement {
    div()
        .w_full()
        .px(metrics::SPACE_4)
        .text_start(cx)
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .test_text(title.clone())
        .child(title)
}
