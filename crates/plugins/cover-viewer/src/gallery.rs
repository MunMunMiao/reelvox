use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, Scrollbar, ScrollbarMode, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, IntoElement, ListSizingBehavior, Pixels, Rems, SharedString, UniformListScrollHandle,
    WeakEntity, div, px, uniform_list,
};
use rv_components::{CoverArt, CoverSize, InteractiveSurface, SurfaceCard, cover_placeholder};
use rv_plugin_api::PluginHost;
use rv_ui_kit::theme::metrics;

use crate::view::{CoverTrack, CoverViewerView};

/// Width of the right-side vertical thumbnail gallery strip in multi-track split mode.
pub(super) const STRIP_WIDTH: Pixels = px(124.);
const THUMB_SIDE: Pixels = px(88.);
const GAP: Rems = metrics::SPACE_8;
const ROW_PAD_Y: Rems = metrics::SPACE_4;

pub(super) fn gallery_strip(
    id: SharedString,
    tracks: Rc<[CoverTrack]>,
    active_track_id: Option<i64>,
    scroll_handle: &UniformListScrollHandle,
    pending_covers: Rc<Cell<bool>>,
    host: PluginHost,
    view: WeakEntity<CoverViewerView>,
) -> impl IntoElement {
    let cover_size = CoverSize::custom_px(THUMB_SIDE.as_f32());
    let count = tracks.len();
    let list_id = SharedString::from(format!("{id}-gallery"));
    let vscroll_id = SharedString::from(format!("{id}-gallery-vscroll"));
    let mut list = uniform_list(list_id, count, move |range, _, cx: &mut App| {
        let theme = host.services().theme(cx);
        range
            .map(|row| {
                let track = &tracks[row];
                let track_id = track.id;
                let selected = active_track_id == Some(track_id);
                let title = track.title(&host, cx);
                let image = track
                    .has_cover
                    .then(|| {
                        let loaded =
                            host.services()
                                .cover_thumbnail(track_id, track.hash.as_deref(), cx);
                        if loaded.is_none() {
                            pending_covers.set(true);
                        }
                        loaded
                    })
                    .flatten();
                let art = match image {
                    Some(image) => {
                        CoverArt::new(track_id, Some(image), cover_size, theme).into_any_element()
                    }
                    None => cover_placeholder(THUMB_SIDE.as_f32(), IconName::Disc3, None, theme),
                };
                let view = view.clone();
                let tile_btn = InteractiveSurface::new(format!("{id}-tile-{track_id}"), theme)
                    .selected(selected)
                    .when(selected, |s| s.bg(theme.accent_soft))
                    .hover(|s| s.bg(theme.surface_menu_hover))
                    .active(|s| s.bg(theme.surface_button_active))
                    .on_press(move |window, cx| {
                        let _ = view.update(cx, |view, cx| view.expand(track_id, window, cx));
                    })
                    .accessibility_label(title.clone())
                    .flex()
                    .w(THUMB_SIDE)
                    .h(THUMB_SIDE)
                    .items_center()
                    .justify_center()
                    .rounded(metrics::RADIUS_SM)
                    .child(art);

                let frame = SurfaceCard::subtle(theme)
                    .border_override(if selected { theme.accent } else { theme.border })
                    .rounded(metrics::RADIUS_MD)
                    .p(metrics::SPACE_4)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(metrics::SPACE_4)
                    .child(tile_btn)
                    .child(tile_title(title, selected, theme, cx));

                div()
                    .w_full()
                    .px(GAP)
                    .py(ROW_PAD_Y)
                    .flex()
                    .justify_center()
                    .child(frame)
            })
            .collect()
    });
    list.style().restrict_scroll_to_axis = Some(true);
    div()
        .relative()
        .size_full()
        .overflow_hidden()
        .child(
            list.with_sizing_behavior(ListSizingBehavior::Auto)
                .track_scroll(scroll_handle)
                .size_full()
                .test_support(),
        )
        .child(
            div().absolute().inset_0().child(
                Scrollbar::vertical(scroll_handle)
                    .id(vscroll_id)
                    .mode(ScrollbarMode::Always)
                    .viewport_from_layout(),
            ),
        )
}

fn tile_title(
    title: String,
    selected: bool,
    theme: rv_ui_kit::theme::MonoTheme,
    cx: &App,
) -> impl IntoElement {
    div()
        .w(THUMB_SIDE)
        .px(metrics::SPACE_2)
        .text_size(metrics::FONT_SIZE_2XS)
        .text_color(if selected { theme.fg } else { theme.fg_2 })
        .text_start(cx)
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .test_text(title.clone())
        .child(title)
}
